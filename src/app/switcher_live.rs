//! Runs only on explicit opt-in, in its own test process on an unlocked desktop.
//! The six targets are tool windows in three disposable processes with separate input queues.
use super::*;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use windows::core::HSTRING;
use windows::Win32::System::{ProcessStatus::*, Threading::*};

const FIXTURE: PCWSTR = w!("DGSwitcherTestOnly");
const MODES: [&str; 10] = [
    "quick", "reverse", "burst", "hold", "cycle", "cancel", "left", "back", "restore", "right",
];
fn title(i: usize) -> HSTRING {
    HSTRING::from(format!("DeskGlaze Alt+Tab test {} / {}", std::process::id(), i))
}
fn fg() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}
fn panel() -> isize {
    crate::switcher::HWND_NOW.load(SeqCst)
}
fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(k.0 as i32) < 0 }
}
fn host() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap().into() }
}
unsafe fn register(name: PCWSTR, proc: WNDPROC) {
    assert_ne!(
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: host(),
            lpszClassName: name,
            ..Default::default()
        }),
        0
    );
}
unsafe extern "system" fn fixture_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_ACTIVATE && w.0 & 0xffff != 0 {
        if let Ok(c) = GetWindow(h, GW_CHILD) {
            let _ = SetFocus(Some(c));
        }
        return LRESULT(0);
    }
    if m == WM_SYSCOMMAND && w.0 & 0xfff0 == SC_KEYMENU as usize {
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}
#[test]
#[ignore = "child windows of switcher_keyboard_soak only"]
fn switcher_fixture_process() {
    let Ok(parent) = std::env::var("DG_TEST_PARENT") else { return };
    let ctl = tasks::hw(parent.parse().unwrap());
    let first: usize = std::env::var("DG_TEST_INDEX").unwrap().parse().unwrap();
    unsafe {
        register(FIXTURE, Some(fixture_proc));
        for i in first..first + 2 {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                FIXTURE,
                &title(i),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                45 + (i % 3) as i32 * 274,
                54 + (i / 3) as i32 * 157,
                265,
                145,
                None,
                None,
                Some(host()),
                None,
            )
            .unwrap();
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                &title(i),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                265,
                145,
                Some(h),
                None,
                Some(host()),
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        let start = Instant::now();
        let mut m = MSG::default();
        while IsWindow(Some(ctl)).as_bool() && start.elapsed().as_secs() < 3900 {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 250, QS_ALLINPUT);
        }
    }
}

// Preserve the real queue, hotkeys, window procedures and timers without starting
// shell integration, global window enumeration or the user's configured plugins.
unsafe extern "system" fn control(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_ALTTAB
        || m == WM_HOTKEY
        || (m == WM_TIMER && matches!(w.0, T_SWITCH | T_SWITCH_SHOW | T_SWITCH_OLD | T_SWITCH_GPU | T_TRIM | T_SLIM))
    {
        return crate::ctl_proc(h, m, w, l);
    }
    DefWindowProcW(h, m, w, l)
}
unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

fn app<T>(f: impl FnOnce(&mut App) -> T) -> T {
    crate::APP.with(|a| f(a.borrow_mut().as_mut().unwrap()))
}
fn pump(ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    unsafe {
        loop {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            winkey::ui_heartbeat();
            let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
            if left == 0 {
                break;
            }
            MsgWaitForMultipleObjects(None, false, left.min(15), QS_ALLINPUT);
        }
    }
}
fn focus(h: isize) -> bool {
    if h == 0 || fg() != h {
        return false;
    }
    let mut g = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetGUIThreadInfo(0, &mut g).is_ok()
            && g.hwndActive == tasks::hw(h)
            && (if panel() == h {
                g.hwndFocus == g.hwndActive
            } else {
                GetWindow(g.hwndActive, GW_CHILD).is_ok_and(|child| g.hwndFocus == child)
            })
    }
}
fn label(h: isize, ids: &[isize]) -> i32 {
    if h == 0 {
        -1
    } else if h == panel() {
        -2
    } else {
        ids.iter().position(|&x| x == h).map_or(-3, |i| i as i32)
    }
}
fn quiet_keys() -> bool {
    ![
        VK_MENU, VK_SHIFT, VK_CONTROL, VK_LWIN, VK_RWIN, VK_TAB, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
    ]
    .into_iter()
    .any(down)
}
fn input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if matches!(key, VK_LEFT | VK_RIGHT) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
struct Desktop {
    original: isize,
    windows: Vec<isize>,
    children: Vec<Child>,
    cursor: POINT,
    alt: bool,
    shift: bool,
    ctl: HWND,
    sent: usize,
}
impl Drop for Desktop {
    fn drop(&mut self) {
        self.release();
        winkey::stop();
        let ours = self.windows.contains(&fg()) || (panel() != 0 && fg() == panel());
        crate::APP.with(|a| drop(a.borrow_mut().take()));
        unsafe {
            if ours && IsWindow(Some(tasks::hw(self.original))).as_bool() {
                let _ = SetForegroundWindow(tasks::hw(self.original));
            }
            let _ = DestroyWindow(self.ctl);
        }
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
impl Desktop {
    fn fixtures(&mut self) {
        for i in [0, 2, 4] {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::switcher_live::switcher_fixture_process",
                    "--ignored",
                    "--test-threads=1",
                ])
                .env("DG_TEST_PARENT", (self.ctl.0 as isize).to_string())
                .env("DG_TEST_INDEX", i.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let id = child.id();
            self.children.push(child);
            for j in i..i + 2 {
                let name = HSTRING::from(format!("DeskGlaze Alt+Tab test {id} / {j}"));
                let start = Instant::now();
                loop {
                    unsafe {
                        if let Ok(h) = FindWindowW(FIXTURE, &name) {
                            if crate::taskbar::pid_of(h) == id && IsWindowVisible(h).as_bool() {
                                self.windows.push(h.0 as isize);
                                break;
                            }
                        }
                    }
                    assert!(start.elapsed().as_secs() < 5, "fixture not available");
                    pump(16);
                }
            }
        }
    }
    fn guard(&self) {
        let mut p = POINT::default();
        unsafe {
            GetCursorPos(&mut p).unwrap();
        }
        assert!(
            (p.x - self.cursor.x).abs() <= 20
                && (p.y - self.cursor.y).abs() <= 20
                && ![VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_CONTROL, VK_LWIN, VK_RWIN]
                    .into_iter()
                    .any(down),
            "user input, ending test"
        );
        assert!(winkey::test_hook_ready(), "hook unavailable");
    }
    fn send(&mut self, to: isize, keys: &[(VIRTUAL_KEY, bool)]) {
        self.guard();
        assert!(
            to != 0 && (self.windows.contains(&to) || to == panel()) && fg() == to,
            "foreign focus, ending test"
        );
        let data: Vec<_> = keys.iter().map(|&(k, up)| input(k, up)).collect();
        let n = unsafe { SendInput(&data, size_of::<INPUT>() as i32) } as usize;
        for &(key, up) in &keys[..n] {
            if key == VK_LMENU {
                self.alt = !up;
            }
            if key == VK_LSHIFT {
                self.shift = !up;
            }
        }
        self.sent += n;
        assert_eq!(n, keys.len(), "partial input");
    }
    fn release(&mut self) {
        let mut keys = Vec::new();
        if std::mem::take(&mut self.shift) {
            keys.push(input(VK_LSHIFT, true));
        }
        if std::mem::take(&mut self.alt) {
            keys.push(input(VK_LMENU, true));
        }
        if !keys.is_empty() {
            unsafe {
                SendInput(&keys, size_of::<INPUT>() as i32);
            }
        }
    }
}

fn sample(start: Instant, n: usize, stage: &str) {
    if !matches!(stage, "visible" | "active") {
        crate::gfx::switcher_handles::memory(stage);
    }
    unsafe {
        let p = GetCurrentProcess();
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let mut handles = 0;
        GetProcessMemoryInfo(p, &mut m as *mut _ as _, size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32).unwrap();
        GetProcessHandleCount(p, &mut handles).unwrap();
        let (gpu, cached, shots) = app(|a| {
            (
                a.g.test_gpu_bytes().unwrap(),
                a.switcher_cache.is_some(),
                a.switcher.cache.shot_bmps.borrow().len(),
            )
        });
        println!("RES {:.3} {n} {stage} private={} ws={} gpu={} shared={} handles={handles} gdi={} user={} cached={} shots={shots}",
            start.elapsed().as_secs_f64(),m.PrivateUsage/1024,m.WorkingSetSize/1024,gpu.0/1024,gpu.1/1024,
            GetGuiResources(p,GR_GDIOBJECTS),GetGuiResources(p,GR_USEROBJECTS),cached as usize);
    }
}
fn cycle(d: &mut Desktop, order: &mut Vec<isize>, n: usize, start: Instant) -> bool {
    let which = n % MODES.len();
    let mode = MODES[which];
    let source = order[0];
    let reverse = matches!(mode, "reverse" | "back" | "restore");
    let show = which >= 3;
    assert!(focus(source) && quiet_keys() && panel() == 0, "not idle at {n}");
    if mode == "restore" {
        let h = tasks::hw(*order.last().unwrap());
        unsafe {
            let _ = ShowWindowAsync(h, SW_SHOWMINNOACTIVE);
        }
        pump(70);
        assert!(unsafe { IsIconic(h) }.as_bool());
    }
    let want = match mode {
        "quick" | "hold" => order[1],
        "burst" | "cycle" => order[3],
        "right" => order[2],
        "reverse" | "back" | "restore" => *order.last().unwrap(),
        _ => source,
    };
    let t = Instant::now();
    let mut keys = vec![(VK_LMENU, false)];
    if reverse {
        keys.push((VK_LSHIFT, false));
    }
    for _ in 0..if mode == "burst" { 3 } else { 1 } {
        keys.extend([(VK_TAB, false), (VK_TAB, true)]);
    }
    if reverse {
        keys.push((VK_LSHIFT, true));
    }
    if !show {
        keys.push((VK_LMENU, true));
    }
    d.send(source, &keys);
    let mut panel_ms = 0;
    let mut selection = true;
    if show {
        while !focus(panel()) && t.elapsed().as_millis() < 1300 {
            pump(4);
        }
        let h = panel();
        assert!(
            h != 0 && focus(h),
            "panel focus failed n={n} mode={mode} fg={} panel={h}",
            label(fg(), &d.windows)
        );
        panel_ms = t.elapsed().as_millis();
        let extra: &[VIRTUAL_KEY] = match mode {
            "cycle" => &[VK_TAB, VK_TAB],
            "left" => &[VK_LEFT],
            "right" => &[VK_RIGHT],
            _ => &[],
        };
        for &key in extra {
            pump(24);
            d.send(h, &[(key, false), (key, true)]);
        }
        pump(38);
        assert!(focus(h), "lost panel keyboard focus at {n}");
        let selected = app(|a| a.switcher.items[a.switcher.sel].hwnd);
        selection = selected == if mode == "cancel" { order[1] } else { want };
        if n % 50 == 8 {
            sample(start, n, "visible");
        }
        if mode == "cancel" {
            d.send(h, &[(VK_ESCAPE, false), (VK_ESCAPE, true)]);
        }
    }
    let release = Instant::now();
    if show {
        d.send(panel(), &[(VK_LMENU, true)]);
    }
    let mut first = None;
    while release.elapsed().as_millis() < 800 {
        pump(3);
        if panel() == 0 && !app(|a| a.switcher.pending_show) && quiet_keys() && focus(want) {
            first = Some(release.elapsed().as_micros());
            break;
        }
    }
    pump(64);
    let got = fg();
    let stable = focus(want) && panel() == 0 && !app(|a| a.switcher.pending_show) && quiet_keys();
    let ok = first.is_some() && stable && selection;
    println!(
        "KEY {n} {mode} src={} expected={} got={} sel={} panel_ms={panel_ms} focus_us={} stable={} ok={}",
        label(source, &d.windows),
        label(want, &d.windows),
        label(got, &d.windows),
        selection as u8,
        first.unwrap_or(0),
        stable as u8,
        ok as u8
    );
    assert!(d.windows.contains(&got) && focus(got) && panel() == 0, "focus left fixtures");
    order.retain(|&x| x != got);
    order.insert(0, got);
    // Only feed back the foreground observed by Windows, as normally done on a shell event.
    app(|a| {
        a.fg = got;
        a.touch_mru(got);
    });
    ok
}
#[test]
#[ignore = "takes foreground and sends real Windows input; use an idle, unlocked desktop"]
fn switcher_keyboard_soak() {
    let seconds: u64 = std::env::var("DG_KEYBOARD_SOAK_SECONDS")
        .expect("explicit opt-in required")
        .parse()
        .unwrap();
    assert!((1..=3600).contains(&seconds));
    unsafe {
        windows::Win32::System::Ole::OleInitialize(None).unwrap();
        register(CTL_CLASS, Some(control));
        register(SURF_CLASS, Some(crate::surf_proc));
        register(GLASS_CLASS, Some(plain));
    }
    let ctl = ctl_window(w!("keyboard-test")).unwrap();
    let mut d = Desktop {
        ctl,
        original: fg(),
        windows: vec![],
        children: vec![],
        cursor: POINT::default(),
        alt: false,
        shift: false,
        sent: 0,
    };
    let mut cfg = Config::default();
    cfg.bar = false;
    cfg.alt_tab = true;
    cfg.genie_min = false;
    cfg.panel_style = 2;
    crate::lang::set(0);
    let mut a = App::build_views(
        ctl,
        ctl_window(w!("keyboard-top")).unwrap(),
        ctl_window(w!("keyboard-bottom")).unwrap(),
        cfg,
        Default::default(),
    )
    .unwrap();
    a.rest.clear();
    a.mask();
    d.fixtures();
    let mut order = d.windows.clone();
    let icon = a.g.bitmap(64, &[240; 64 * 64 * 4]).unwrap();
    for (i, &hwnd) in order.iter().enumerate() {
        let key = format!("Test{i}");
        a.icons.map.borrow_mut().insert(key.clone(), Some(icon.clone()));
        a.wins.push(Win {
            hwnd,
            mon: a.mon,
            title: format!("Alt+Tab test {}", i + 1),
            exe: key.clone(),
            key,
            ..Default::default()
        });
        tasks::seed_preview(hwnd, 448, 252, vec![240; 448 * 252 * 4]);
    }
    a.mru = order.clone();
    a.tasks.z_order = order.clone();
    a.fg = order[0];
    println!(
        "SETUP pid={} backend={} scale={} seconds={seconds}",
        std::process::id(),
        a.g.kind,
        a.scale
    );
    crate::APP.with(|cell| *cell.borrow_mut() = Some(a));
    assert!(quiet_keys());
    winkey::set_target(ctl);
    app(|a| {
        a.sync_alt_tab_hotkeys();
        assert!(a.alt_tab_reg && winkey::test_hook_ready(), "hotkey in use");
    });
    unsafe {
        GetCursorPos(&mut d.cursor).unwrap();
        let _ = SetForegroundWindow(tasks::hw(order[0]));
    }
    pump(350);
    assert!(
        focus(order[0]),
        "could not acquire initial foreground; no keys sent, fg={}",
        label(fg(), &d.windows)
    );
    let start = Instant::now();
    let mut n = 0;
    let mut errors = 0;
    let mut next = 10;
    let mut pause = 1;
    let detail = std::env::var_os("DG_SWITCHER_MEMORY").is_some();
    sample(start, 0, "before");
    while start.elapsed().as_secs() < seconds || n % 10 != 0 {
        if !cycle(&mut d, &mut order, n, start) {
            errors += 1;
        }
        n += 1;
        if detail && matches!(n, 3 | 4 | 5 | 9 | 10) {
            sample(start, n, MODES[n - 1]);
        }
        if start.elapsed().as_secs() >= next {
            sample(start, n, "active");
            next += 10;
        }
        if seconds >= 180 && pause <= 2 && start.elapsed().as_secs() >= seconds * pause / 3 {
            sample(start, n, "pause");
            pump(13000);
            sample(start, n, "idle");
            pause += 1;
        }
        assert!(errors < 5, "repeated focus failures");
    }
    sample(start, n, "end");
    println!(
        "DONE sessions={n} keys={} errors={errors} seconds={:.2}",
        d.sent,
        start.elapsed().as_secs_f64()
    );
    // Leave the cache intact through the normal reclamation timers. The hook is
    // no longer needed once the final sequence has finished.
    app(|a| {
        a.cfg.alt_tab = false;
        a.sync_alt_tab_hotkeys();
    });
    if detail {
        pump(5500);
        sample(start, n, "after-5s");
        pump(5000);
        sample(start, n, "after-10s");
        pump(2500);
    } else {
        pump(13000);
    }
    sample(start, n, "released");
    assert!(app(|a| a.switcher_cache.is_none()));
    assert_eq!(errors, 0);
    if detail {
        drop(d);
        crate::gfx::switcher_handles::memory("app-dropped");
    }
}
