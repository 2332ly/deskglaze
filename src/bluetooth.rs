//! 控制中心的蓝牙二级面板。面板关闭后发送端随之释放，停止轮询。
mod audio;
pub mod headsets;
mod view;

use crate::{app, gear, popup::*, sys, *};
use gear::Device;
use std::sync::{Arc, Mutex, mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender}};
use std::time::{Duration, Instant};
use windows::core::GUID;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do { Open, Back, Power(bool), Audio(GUID, bool) }

#[derive(Clone, Debug, Default, PartialEq)]
struct Devices {
    on: Option<bool>,
    rows: Vec<Device>,
    audio: Vec<GUID>,
}

impl Devices {
    fn read() -> Self {
        let on = sys::radios().1;
        if on != Some(true) { return Self { on, ..Default::default() }; }
        let mut rows = gear::devices(true);
        let audio = audio::available(&mut rows);
        Self { on, rows, audio }.ordered()
    }

    fn ordered(mut self) -> Self {
        // 先显示已连接设备，再把能点击连接的耳机放在待唤醒的键鼠前面。
        self.rows.sort_by_key(|d| (!d.connected, !d.id.is_some_and(|id| self.audio.contains(&id))));
        self
    }

    fn reached(&self, action: Do) -> bool {
        match action {
            Do::Power(on) => self.on == Some(on),
            Do::Audio(id, connect) => self.audio.contains(&id) && self.rows.iter().any(|d| d.id == Some(id) && d.connected == connect),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    devices: Option<Devices>,
    busy: Option<Do>,
    failed: Option<Do>,
}

impl State {
    fn update(&mut self, now: Devices, timeout: bool) {
        if let Some(action) = self.busy {
            if now.reached(action) { self.busy = None; }
            else if timeout || matches!(action, Do::Audio(..)) && now.on != Some(true) {
                self.failed = self.busy.take();
            }
        }
        if let Some(action) = self.failed {
            if now.reached(action) || matches!(action, Do::Audio(..)) && now.on != Some(true) { self.failed = None; }
        }
        self.devices = Some(now);
    }
}

#[derive(Clone, Debug)]
pub struct Panel {
    state: Arc<Mutex<State>>,
    tx: SyncSender<Do>,
}

impl Panel {
    fn start(ui: HWND) -> Self {
        let (tx, rx) = sync_channel(1);
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, ui) = (state.clone(), ui.0 as isize);
        let spawn = std::thread::Builder::new().name("bluetooth".into()).spawn(move || {
            let show = |s: &State| {
                let mut prev = shared.lock().unwrap();
                if *prev == *s { return; }
                *prev = s.clone();
                drop(prev);
                unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_BLUETOOTH), LPARAM(0)); }
            };
            if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                return show(&State { devices: Some(Devices::default()), ..Default::default() });
            }
            work(rx, show);
            unsafe { CoUninitialize(); }
        });
        if spawn.is_err() { state.lock().unwrap().devices = Some(Devices::default()); }
        Self { state, tx }
    }
}

fn work(rx: Receiver<Do>, show: impl Fn(&State)) {
    let mut state = State { devices: Some(Devices::read()), ..Default::default() };
    let mut since = Instant::now();
    loop {
        show(&state);
        let interval = if state.busy.is_some() { 400 } else { 2200 };
        let mut rejected = false;
        match rx.recv_timeout(Duration::from_millis(interval)) {
            Ok(action) => {
                if state.busy.is_some() || state.devices.as_ref().is_some_and(|d| d.reached(action)) { continue; }
                state.failed = None;
                state.busy = Some(action);
                show(&state);
                since = Instant::now();
                match action {
                    Do::Power(on) => sys::set_radio(false, on),
                    Do::Audio(id, connect) => rejected = !audio::request(id, connect),
                    _ => unreachable!(),
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // 成功提交只代表驱动收到了请求；重新读取后才能显示「已连接」。
        state.update(Devices::read(), rejected || since.elapsed() >= Duration::from_secs(12));
    }
}

impl app::App {
    pub fn bluetooth_do(&mut self, action: Do) {
        match action {
            Do::Open | Do::Back => {
                let right = (self.screen.right - self.screen.left) as f32 / self.scale;
                let at = self.pop.as_ref().map_or(At::BelowRight(right - 8.0), |p| p.at);
                self.close_pop();
                if action == Do::Back { return self.open_control(at); }
                self.toggle(Kind::Bluetooth(Panel::start(self.ctl)), at);
            }
            _ => if let Some(Popup { kind: Kind::Bluetooth(panel), .. }) = &self.pop {
                if panel.state.lock().unwrap().busy.is_none() { let _ = panel.tx.try_send(action); }
            }
        }
    }
}

#[cfg(feature = "shot")]
impl Panel {
    /// 离线绘制时不启动工作线程，也不向设备发命令。
    pub fn sample(scene: &str) -> Self {
        let make = |num, name: &str, category: &str, connected, pct| Device {
            id: Some(GUID::from_u128(num)), name: name.into(), category: category.into(), connected, pct, apple: false,
        };
        let mut rows = vec![
            make(1, "Travel Mouse", "Input.Mouse", true, Some(46)),
            make(2, "Studio Buds", "Audio.Headphone", scene == "connected", (scene == "connected").then_some(80)),
            make(3, "K99 Keyboard", "Input.Keyboard", false, None),
            make(4, "Stereo Headset", "Communication.Headset.Bluetooth", false, None),
            make(5, "Pebble Keyboard", "Input.Keyboard", false, None),
        ];
        let mut audio = vec![GUID::from_u128(2), GUID::from_u128(4)];
        if scene == "many" {
            for i in 6..=20 {
                rows.push(make(i, &format!("Headset {i} – Long device name for testing truncation"), "Audio.Headphone", false, None));
                audio.push(GUID::from_u128(i));
            }
        }
        if scene == "empty" { rows.clear(); }
        let on = (scene != "none").then_some(scene != "off");
        let action = Do::Audio(GUID::from_u128(2), true);
        let state = State { devices: Some(Devices { on, rows, audio }.ordered()),
            busy: (scene == "busy").then_some(action), failed: (scene == "fail").then_some(action) };
        Self { tx: sync_channel(1).0, state: Arc::new(Mutex::new(state)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_quick_connect_above_sleeping_input_devices() {
        let id = GUID::from_u128(1);
        let row = |name: &str, id, connected| Device { name: name.into(), id, connected, ..Default::default() };
        let rows = vec![row("Keyboard", None, false), row("Mouse", None, true), row("Headphones", Some(id), false)];
        let devices = Devices { on: Some(true), rows, audio: vec![id] }.ordered();
        assert_eq!(devices.rows.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Mouse", "Headphones", "Keyboard"]);
    }

    #[test]
    fn waits_for_selected_audio_endpoint_and_recovers_after_timeout() {
        let (a, b) = (GUID::from_u128(1), GUID::from_u128(2));
        let row = |id, connected| Device { id: Some(id), name: "Headset".into(), connected, ..Default::default() };
        let scan = |connected| Devices { on: Some(true), rows: vec![row(b, true), row(a, connected)], audio: vec![a, b] };
        let mut s = State { busy: Some(Do::Audio(a, true)), ..Default::default() };
        s.update(scan(false), false);
        assert!(s.busy.is_some());
        s.update(scan(false), true);
        assert_eq!((s.busy, s.failed), (None, Some(Do::Audio(a, true))));
        s.update(scan(true), false);
        assert!(s.failed.is_none());
        s.busy = Some(Do::Audio(a, false));
        s.update(scan(false), false);
        assert_eq!((s.busy, s.failed), (None, None));
    }

    #[test]
    fn radio_reports_observed_state() {
        let mut s = State { busy: Some(Do::Power(true)), ..Default::default() };
        s.update(Devices { on: Some(false), ..Default::default() }, true);
        assert_eq!(s.failed, Some(Do::Power(true)));
        s.update(Devices { on: Some(true), ..Default::default() }, false);
        assert_eq!((s.busy, s.failed), (None, None));
    }
}
