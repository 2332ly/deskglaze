//! 仅展开时在独立的 MTA 线程持有音频会话。界面和工作线程通过应用键通信，
//! 列表重排不影响拖动中的目标，释放面板即可断开通道、归还会话。
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM, S_OK};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const ROW_H: f32 = 51.0;

/// 其余模块排完后分配整行。最少留一行，空间仍不足时由控制中心滚动。
pub fn list_height(count: usize, room: f32) -> f32 {
    if count == 0 { return 36.0; }
    (room / ROW_H).floor().clamp(1.0, 4.0).min(count as f32) * ROW_H
}

#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub key: String,
    pub path: String,
    pub name: String,
    pub level: f32,
    pub muted: bool,
    pub active: bool,
}

#[derive(Clone, Copy)]
pub enum Change { Volume(f32), Mute(bool) }
impl Row {
    fn merge(&mut self, active: bool, muted: bool, level: f32) {
        self.active |= active;
        self.muted &= muted;
        self.level = self.level.max(level);
    }

    fn order(&self, other: &Self) -> std::cmp::Ordering {
        other.active.cmp(&self.active).then_with(|| self.name.cmp(&other.name)).then_with(|| self.key.cmp(&other.key))
    }

    fn change(&mut self, action: Change) {
        match action {
            Change::Volume(v) => {
                self.level = v.clamp(0.0, 1.0);
                if self.level > 0.0 { self.muted = false; }
            }
            Change::Mute(m) => self.muted = m,
        }
    }
}

type Command = (u64, String, Change);
type Snapshot = (u64, Option<Vec<Row>>);
pub struct Mixer {
    tx: Sender<Command>,
    rx: Receiver<Snapshot>,
    serial: u64,
    pub rows: Vec<Row>,
    pub state: &'static str,
    /// 内层列表的滚动位置保存在 rail.at，随合成器关闭或切换设备一起清空。
    pub list: Box<crate::glide::Glide>,
}

impl Mixer {
    #[cfg(any(test, feature = "shot"))]
    pub fn sample() -> Self {
        let (tx, _) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        let rows = [("Music", 0.30, false), ("Game", 0.8, true), ("Browser", 0.5, false)].into_iter()
            .map(|(name, level, muted)| Row { key: name.into(), name: name.into(), path: String::new(), level, muted, active: true }).collect();
        Self { tx, rx, rows, state: "", serial: 0, list: Default::default() }
    }

    pub fn open(ui: HWND) -> Self {
        let (tx, commands) = mpsc::channel();
        let (push, rx) = mpsc::channel();
        let hwnd = ui.0 as isize;
        let spawn = std::thread::Builder::new().name("audio sessions".into()).spawn(move || {
            let ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            let notify = |s| {
                if push.send(s).is_err() { return false; }
                unsafe { PostMessageW(Some(HWND(hwnd as _)), crate::WM_NOTE, WPARAM(crate::NOTE_MIXER), LPARAM(0)).is_ok() }
            };
            if ready {
                run(commands, notify);
                unsafe { CoUninitialize(); }
            } else { notify((0, None)); }
        });
        Self { tx, rx, serial: 0, rows: vec![], list: Default::default(), state: if spawn.is_ok() { t!("control.mixer_loading") } else { t!("control.mixer_failed") } }
    }

    pub fn layout(&self, view: crate::gfx::R) -> Option<crate::launcher::Rail> {
        let max = self.rows.len() as f32 * ROW_H - view.h;
        let rail = (max > 0.0).then(|| crate::launcher::Rail {
            x: view.x + view.w - 9.0, top: view.y, bot: view.y + view.h,
            at: self.list.rail.get().map_or(0.0, |r| r.at.min(max)), max,
        });
        if rail.is_none() { self.list.cancel_wheel(); }
        self.list.rail.set(rail);
        rail
    }

    pub fn wheel(&self, (x, y): (f32, f32), delta: i32) -> bool {
        let Some(r) = self.list.rail.get() else { return false };
        if !self.list.view.get().is_some_and(|v| v.has(x, y)) { return false; }
        if delta > 0 && r.at <= 0.0 || delta < 0 && r.at >= r.max { return false; }
        self.list.wheel_input_by(r.at, r.max, delta, ROW_H);
        true
    }

    pub fn step(&self, still: bool) {
        if let Some(mut r) = self.list.rail.get() {
            self.list.still.set(still);
            r.at = self.list.wheel_step(r.at, r.max);
            self.list.rail.set(Some(r));
        }
    }

    pub fn change(&mut self, key: &str, action: Change) {
        let Some(row) = self.rows.iter_mut().find(|r| r.key == key) else { return };
        row.change(action);
        self.serial += 1;
        let _ = self.tx.send((self.serial, key.into(), action));
    }

    pub fn refresh(&mut self) {
        if let Some((_, rows)) = self.rx.try_iter().filter(|s| s.0 == self.serial).last() {
            self.state = if rows.is_some() { t!("control.no_sessions") } else { t!("control.mixer_failed") };
            self.rows = rows.unwrap_or_default();
        }
    }
}

struct Group { row: Row, controls: Vec<ISimpleAudioVolume> }

fn run(rx: Receiver<Command>, notify: impl Fn(Snapshot) -> bool) {
    let Some(devices) = crate::sys::enumerator() else { notify((0, None)); return };
    let mut sent = None;
    let mut serial = 0;
    loop {
        let mut sessions = enumerate(&devices);
        let rows = sessions.as_ref().map(|v| v.iter().map(|g| g.row.clone()).collect());
        let snap = (serial, rows);
        if sent.as_ref() != Some(&snap) {
            if !notify(snap.clone()) { break; }
            sent = Some(snap);
        }
        loop {
            let (seq, key, action) = match rx.recv_timeout(Duration::from_millis(900)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(_) => return,
            };
            serial = seq;
            let Some(group) = sessions.iter_mut().flatten().find(|g| g.row.key == key) else { continue };
            for control in &group.controls {
                unsafe {
                    let ctx = std::ptr::null();
                    match action {
                        Change::Volume(v) => {
                            if control.SetMasterVolume(v.clamp(0.0, 1.0), ctx).is_ok() && v > 0.0 {
                                let _ = control.SetMute(false, ctx);
                            }
                        }
                        Change::Mute(m) => { let _ = control.SetMute(m, ctx); }
                    }
                }
            }
        }
    }
}

fn enumerate(devices: &IMMDeviceEnumerator) -> Option<Vec<Group>> {
    let mut groups = Vec::<Group>::new();
    unsafe {
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let sessions = manager.GetSessionEnumerator().ok()?;
        for i in 0..sessions.GetCount().ok()? {
            let Ok(base) = sessions.GetSession(i) else { continue };
            let Ok(info) = base.cast::<IAudioSessionControl2>() else { continue };
            let Ok(state) = info.GetState() else { continue };
            if state == AudioSessionStateExpired { continue; }
            let active = state == AudioSessionStateActive;
            let Ok(control) = base.cast::<ISimpleAudioVolume>() else { continue };
            let (Ok(level), Ok(mute)) = (control.GetMasterVolume(), control.GetMute()) else { continue };
            let (key, path, name) = if info.IsSystemSoundsSession() == S_OK {
                ("system".into(), String::new(), t!("control.system_sounds").into())
            } else {
                let Ok(pid) = info.GetProcessId() else { continue };
                let Some(path) = crate::tasks::exe_of(pid) else { continue };
                let name = crate::tasks::display_name(&path).filter(|s| !s.is_empty())
                    .unwrap_or_else(|| crate::iconset::stem(&path));
                (path.to_lowercase(), path, name)
            };
            if let Some(g) = groups.iter_mut().find(|g| g.row.key == key) {
                g.row.merge(active, mute.as_bool(), level);
                g.controls.push(control);
            } else {
                let row = Row { key, path, name, level, muted: mute.as_bool(), active };
                groups.push(Group { row, controls: vec![control] });
            }
        }
    }
    groups.sort_by(|a,b| a.row.order(&b.row));
    Some(groups)
}

/// Called from the plugin MTA worker. Opaque ids avoid disclosing executable paths.
pub(crate) fn plugin(arg:&str)->Result<serde_json::Value,String>{
    use serde_json::{json,Value};
    let req:Value=serde_json::from_str(arg).map_err(|_|"mixer request")?;
    let groups=enumerate(&crate::sys::enumerator().ok_or("audio unavailable")?).ok_or("sessions unavailable")?;
    let id=|g:&Group|crate::dock::tag_of(&g.row.key);
    if let Some(key)=req["id"].as_u64(){
        let g=groups.iter().find(|g|id(g) as u64==key).ok_or("session ended")?;
        let volume=req["volume"].as_f64().filter(|v|(0.0..=1.0).contains(v));
        let mute=req["mute"].as_bool();
        if volume.is_none() && mute.is_none(){return Err("volume or mute required".into());}
        for c in &g.controls {unsafe{
            if let Some(v)=volume{ c.SetMasterVolume(v as f32,std::ptr::null()).map_err(|e|e.to_string())?;}
            if let Some(v)=mute{ c.SetMute(v,std::ptr::null()).map_err(|e|e.to_string())?;}
        }}
        return Ok(json!(true))
    }
    Ok(Value::Array(groups.iter().take(128).map(|g|json!({"id":id(g),"name":g.row.name,"volume":g.row.level,"mute":g.row.muted,"active":g.row.active})).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_keeps_whole_rows_and_caps_at_four() {
        assert_eq!(list_height(0, 400.0), 36.0);
        assert_eq!(list_height(3, 400.0), 3.0 * ROW_H);
        assert_eq!(list_height(100, 400.0), 4.0 * ROW_H);
        assert_eq!(list_height(10, 3.0 * ROW_H - 0.5), 2.0 * ROW_H);
        assert_eq!(list_height(10, -100.0), ROW_H);
    }

    #[test]
    fn mixer_prioritizes_any_active_session_without_dropping_muted_or_paused_apps() {
        let mut mix = Mixer::sample();
        for r in &mut mix.rows { r.active = false; }
        mix.rows[0].merge(true, true, 0.2);
        mix.rows[0].merge(false, true, 0.7);
        mix.rows[1].merge(true, true, 0.6);
        mix.rows.sort_by(Row::order);
        assert_eq!(mix.rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["Game", "Music", "Browser"]);
        assert!(mix.rows[0].muted);
        assert_eq!((mix.rows[1].active, mix.rows[1].muted, mix.rows[1].level), (true, false, 0.7));
        assert!(!mix.rows[2].active);
    }

    #[test]
    fn mixer_wheel_obeys_clip_edges_and_session_changes() {
        use crate::gfx::R;
        let mut mix = Mixer::sample();
        let view = R::new(10.0, 40.0, 300.0, ROW_H);
        mix.layout(view);
        mix.list.view.set(Some(R { h: 30.0, ..view }));
        let mouse = (100.0, 50.0);
        assert!(!mix.wheel((100.0, 75.0), -120));
        assert!(!mix.wheel(mouse, 120));
        assert!(mix.wheel(mouse, -120));
        mix.step(true);
        assert_eq!(mix.layout(view).unwrap().at, ROW_H);
        assert!(mix.wheel(mouse, -60));
        mix.step(false);
        assert_eq!(mix.layout(view).unwrap().at, 1.5 * ROW_H);
        assert!(mix.wheel(mouse, -120));
        mix.step(true);
        assert!(!mix.wheel(mouse, -120));
        mix.rows.truncate(2);
        assert_eq!(mix.layout(view).unwrap().at, ROW_H);
        assert!(mix.wheel(mouse, 120));
        mix.rows.truncate(1);
        assert!(mix.layout(view).is_none());
        assert!(!mix.list.moving());
        assert!(!mix.wheel(mouse, 120));
    }

    #[test]
    #[ignore = "requires a Windows audio output, read-only"]
    fn read_live_sessions() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap(); }
        {
            let en = crate::sys::enumerator().unwrap();
            let groups = enumerate(&en).unwrap();
            for group in &groups {
                assert!(!group.row.key.is_empty() && (0.0..=1.0).contains(&group.row.level));
                assert!(!group.controls.is_empty());
            }
            eprintln!("{} session groups", groups.len());
        }
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn mixer_only_changes_selected_app() {
        let row = |key: &str| Row { key: key.into(), name: key.into(), path: String::new(), muted: true, level: 0.8, active: true };
        let (tx, commands) = mpsc::channel();
        let (push, rx) = mpsc::channel();
        let mut mix = Mixer { tx, rx, serial: 0, state: "", rows: vec![row("game"), row("music")], list: Default::default() };
        push.send((0, Some(vec![row("other")]))).unwrap();
        mix.change("music", Change::Volume(0.3));
        mix.refresh();
        assert_eq!(mix.rows[0], row("game"));
        assert_eq!((mix.rows[1].level, mix.rows[1].muted), (0.3, false));
        assert_eq!(commands.recv().unwrap().1, "music");
        mix.change("music", Change::Mute(true));
        assert_eq!((mix.rows[1].level, mix.rows[1].muted), (0.3, true));
        mix.change("music", Change::Volume(0.0));
        assert!(mix.rows[1].muted);
    }
}
