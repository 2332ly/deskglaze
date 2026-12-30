//! 仅展开时在独立的 MTA 线程持有音频会话。界面和工作线程通过应用键通信，
//! 列表重排不影响拖动中的目标，释放面板即可断开通道、归还会话。
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM, S_OK};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub key: String,
    pub path: String,
    pub name: String,
    pub level: f32,
    pub muted: bool,
}

#[derive(Clone, Copy)]
pub enum Change { Volume(f32), Mute(bool) }
impl Row {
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
}

impl Mixer {
    #[cfg(feature = "shot")]
    pub fn sample() -> Self {
        let (tx, _) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        let rows = [("Music", 0.30, false), ("Game", 0.8, true), ("Browser", 0.5, false)].into_iter()
            .map(|(name, level, muted)| Row { key: name.into(), name: name.into(), path: String::new(), level, muted }).collect();
        Self { tx, rx, rows, state: "", serial: 0 }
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
        Self { tx, rx, serial: 0, rows: vec![], state: if spawn.is_ok() { t!("control.mixer_loading") } else { t!("control.mixer_failed") } }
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
            if !info.GetState().is_ok_and(|s| s != AudioSessionStateExpired) { continue; }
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
                g.row.muted &= mute.as_bool();
                g.row.level = g.row.level.max(level);
                g.controls.push(control);
            } else {
                let row = Row { key, path, name, level, muted: mute.as_bool() };
                groups.push(Group { row, controls: vec![control] });
            }
        }
    }
    groups.sort_by(|a,b| a.row.name.cmp(&b.row.name).then(a.row.key.cmp(&b.row.key)));
    Some(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let row = |key: &str| Row { key: key.into(), name: key.into(), path: String::new(), muted: true, level: 0.8 };
        let (tx, commands) = mpsc::channel();
        let (push, rx) = mpsc::channel();
        let mut mix = Mixer { tx, rx, serial: 0, state: "", rows: vec![row("game"), row("music")] };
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
