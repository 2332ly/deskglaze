//! 单独按一下 Win 键、双击修饰键（Ctrl/Alt/Shift/Win）当全局快捷键用，
//! 以及接管 Alt+Tab / Alt+Shift+Tab 窗口切换（配置里写 alt_tab=1），Alt+Ctrl+Tab 仍交给系统切换器。
//! 单按 Win 只在「按下 Win、没碰别的键就松开」时介入，Win+D、Win+E 这些组合键原样放行。
//! 双击修饰键（double+ctrl / double+alt / double+shift / double+win）绝不拦截或吞掉按键本身，
//! 仅在两次干净短按间隔不超过 DOUBLE_MS 时向主窗口投递 WM_HOTKEY。
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
    FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 补发的键：0xE8 在 Windows 里未分配（单按 Win）；0xE9..=0xEC 用作双击修饰键；0xED 用作 Alt+Tab 替代热键，避免冲突
pub const TAP: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
pub const ALT_TAP: VIRTUAL_KEY = VIRTUAL_KEY(0xED);
pub fn double_vk(m: u8) -> VIRTUAL_KEY { VIRTUAL_KEY(0xE9 + m as u16) }
/// 注册时要带的修饰键：双击 Win 的键是在 Win 还按着时补发的，不写上就对不上；其他的都在松开之后才补发
pub fn double_mod(m: u8) -> HOT_KEY_MODIFIERS { if m == 3 { MOD_WIN } else { HOT_KEY_MODIFIERS(0) } }
/// 自己补发的按键带上这个记号，钩子见到就放行
const MARK: usize = 0x4447_574B;
/// 双击修饰键的单次按下上限和两次松开最大间隔（毫秒）
const TAP_MS: u64 = 350;
const DOUBLE_MS: u64 = 400;

/// 钩子线程的编号，0 表示没开
static THREAD: AtomicU32 = AtomicU32::new(0);
static WIN_SOLO: AtomicBool = AtomicBool::new(false);
static DOUBLE_UI: AtomicIsize = AtomicIsize::new(0);
static DOUBLE_IDS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static DOUBLE_SIG: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static DOUBLE_VIA_HK: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
static DOUBLE_GEN: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
static ALTTAB_ON: AtomicBool = AtomicBool::new(false);
static SKIP_FULL: AtomicBool = AtomicBool::new(false);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static ALT_GEN: AtomicUsize = AtomicUsize::new(0);
static IS_HELPER: AtomicBool = AtomicBool::new(false);
static LAST_SESSION: AtomicU64 = AtomicU64::new(0);
static RECENT_CANCELS: std::sync::Mutex<[u64; 16]> = std::sync::Mutex::new([0; 16]);
static CANCEL_POS: AtomicUsize = AtomicUsize::new(0);
static SHARED: std::sync::OnceLock<SharedBridge> = std::sync::OnceLock::new();

pub const SHARED_ABI: u64 = 2;
const FLAG_ENABLED: u64 = 1 << 0;

#[repr(C)]
struct SharedAltTab {
    abi_version: AtomicU64,
    struct_size: AtomicU64,
    flags: AtomicU64,
    cur_session: AtomicU64,
    ended_session: AtomicU64,
    next_seq: AtomicU64,
    /// 主进程与助手各自独享独立的取消游标与 4 槽环形数组，避免跨进程互相覆盖
    host_cancel_seq: AtomicU64,
    helper_cancel_seq: AtomicU64,
    host_cancels: [AtomicU64; 4],
    helper_cancels: [AtomicU64; 4],
}

impl SharedAltTab {
    fn store_cancel(&self, is_helper: bool, sid: u64) {
        if sid == 0 { return; }
        if is_helper {
            let idx = (self.helper_cancel_seq.fetch_add(1, SeqCst) as usize) & 3;
            self.helper_cancels[idx].store(sid, SeqCst);
        } else {
            let idx = (self.host_cancel_seq.fetch_add(1, SeqCst) as usize) & 3;
            self.host_cancels[idx].store(sid, SeqCst);
        }
    }

    fn has_cancel(&self, sid: u64) -> bool {
        sid != 0 && self.host_cancels.iter().chain(&self.helper_cancels).any(|c| c.load(SeqCst) == sid)
    }
}

struct SharedBridge {
    handle: HANDLE,
    ptr: *const SharedAltTab,
}

unsafe impl Send for SharedBridge {}
unsafe impl Sync for SharedBridge {}

impl SharedBridge {
    fn create_named(name: &str) -> Option<Self> {
        unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size_of::<SharedAltTab>() as u32,
                &HSTRING::from(name),
            ).ok()?;
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            let addr = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<SharedAltTab>());
            if addr.Value.is_null() {
                let _ = CloseHandle(h);
                return None;
            }
            if !existed {
                std::ptr::write_bytes(addr.Value as *mut u8, 0, size_of::<SharedAltTab>());
                let s = &*(addr.Value as *const SharedAltTab);
                s.struct_size.store(size_of::<SharedAltTab>() as u64, SeqCst);
                s.abi_version.store(SHARED_ABI, SeqCst);
            } else {
                let s = &*(addr.Value as *const SharedAltTab);
                if s.abi_version.load(SeqCst) != SHARED_ABI || s.struct_size.load(SeqCst) != size_of::<SharedAltTab>() as u64 {
                    let _ = UnmapViewOfFile(addr);
                    let _ = CloseHandle(h);
                    return None;
                }
            }
            Some(Self { handle: h, ptr: addr.Value as *const SharedAltTab })
        }
    }

    fn open_named(name: &str) -> Option<Self> {
        unsafe {
            let h = OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, &HSTRING::from(name)).ok()?;
            let addr = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<SharedAltTab>());
            if addr.Value.is_null() {
                let _ = CloseHandle(h);
                return None;
            }
            let s = &*(addr.Value as *const SharedAltTab);
            if s.abi_version.load(SeqCst) != SHARED_ABI || s.struct_size.load(SeqCst) != size_of::<SharedAltTab>() as u64 {
                let _ = UnmapViewOfFile(addr);
                let _ = CloseHandle(h);
                return None;
            }
            Some(Self { handle: h, ptr: addr.Value as *const SharedAltTab })
        }
    }

    fn state(&self) -> &SharedAltTab {
        unsafe { &*self.ptr }
    }
}

impl Drop for SharedBridge {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr as *mut _ });
            let _ = CloseHandle(self.handle);
        }
    }
}

fn shared_name(pid: u32) -> String { format!("Local\\DeskGlazeAltTab_v{SHARED_ABI}_{pid}") }
fn shared_state() -> Option<&'static SharedAltTab> { SHARED.get().map(|b| b.state()) }
fn shared_enabled() -> bool { shared_state().is_some_and(|s| (s.flags.load(SeqCst) & FLAG_ENABLED) != 0) }
fn shared_cur_session() -> u64 { shared_state().map_or(0, |s| s.cur_session.load(SeqCst)) }
fn shared_ended_session() -> u64 { shared_state().map_or(0, |s| s.ended_session.load(SeqCst)) }

fn set_shared_flag(bit: u64, on: bool) {
    if let Some(s) = shared_state() {
        if on {
            s.flags.fetch_or(bit, SeqCst);
        } else {
            s.flags.fetch_and(!bit, SeqCst);
        }
    }
}

fn publish_shared_session(sid: u64) {
    if let Some(s) = shared_state() {
        s.cur_session.store(sid, SeqCst);
    }
}

fn end_shared_session(sid: u64) {
    if let Some(s) = shared_state() {
        s.ended_session.store(sid, SeqCst);
        let _ = s.cur_session.compare_exchange(sid, 0, SeqCst, SeqCst);
    }
}

fn record_shared_cancel(sid: u64) {
    if let Some(s) = shared_state() {
        s.store_cancel(IS_HELPER.load(SeqCst), sid);
    }
}

fn shared_session_live(shared_cur: u64, shared_ended: u64, local_ended: u64, shared_cur_cancelled: bool) -> bool {
    shared_cur != 0
        && shared_cur != shared_ended
        && shared_cur != local_ended
        && !shared_cur_cancelled
}

fn reconcile_local_session(
    mode: AltMode,
    cur_session: u64,
    local_ended: u64,
    has_shared: bool,
    shared_cur: u64,
    shared_ended: u64,
    cur_cancelled: bool,
) -> (AltMode, u64, u64) {
    if mode != AltMode::Custom {
        return (mode, cur_session, local_ended);
    }
    let stale_cur = cur_session == 0
        || cur_session == local_ended
        || cur_cancelled
        || (has_shared && (cur_session == shared_ended || shared_cur != cur_session));
    if stale_cur {
        let next_ended = if cur_session != 0 { cur_session } else { local_ended };
        return (AltMode::Idle, 0, next_ended);
    }
    (mode, cur_session, local_ended)
}

fn local_session_valid(
    cur_session: u64,
    local_ended: u64,
    has_shared: bool,
    shared_cur: u64,
    shared_ended: u64,
    cur_cancelled: bool,
) -> bool {
    cur_session != 0
        && cur_session != local_ended
        && !cur_cancelled
        && (!has_shared || (cur_session != shared_ended && shared_cur == cur_session))
}

/// 主程序启动时创建跨进程 Alt+Tab 协调共享内存（先于管理员助手启动）
pub fn init_shared_host() {
    if let Some(b) = SharedBridge::create_named(&shared_name(std::process::id())) {
        let _ = SHARED.set(b);
    }
}

/// 管理员助手验证可信主进程后连接到对应共享内存；失败时助手钩子保持安全放行
pub fn attach_shared_helper(main_pid: u32) {
    if let Some(b) = SharedBridge::open_named(&shared_name(main_pid)) {
        let _ = SHARED.set(b);
    }
}

thread_local! {
    static SOLO: Cell<bool> = const { Cell::new(false) };
    static TAPS: std::cell::RefCell<[TapState; 4]> = const { std::cell::RefCell::new([TapState { down_at: None, up_at: None, dirty: false }; 4]) };
    static SEEN_GEN: Cell<[u32; 4]> = const { Cell::new([0; 4]) };
    static ALT_SEEN_GEN: Cell<usize> = const { Cell::new(0) };
    static ALT_MODE: Cell<AltMode> = const { Cell::new(AltMode::Idle) };
    static TAB_KEY: Cell<TabKey> = const { Cell::new(TabKey::Idle) };
    static CUR_SESSION: Cell<u64> = const { Cell::new(0) };
    static ENDED_SESSION: Cell<u64> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AltMode { Idle, Custom, System }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabKey { Idle, Owned, Passthrough }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AltDo { Pass, Tap, Swallow, Commit, Cancel }

/// 解析双击修饰键：0=ctrl 1=alt 2=shift 3=win
pub fn parse_double(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "double+ctrl" => Some(0),
        "double+alt" => Some(1),
        "double+shift" => Some(2),
        "double+win" => Some(3),
        _ => None,
    }
}
fn mod_of(vk: VIRTUAL_KEY) -> Option<usize> {
    match vk {
        VK_LCONTROL | VK_RCONTROL | VK_CONTROL => Some(0),
        VK_LMENU | VK_RMENU | VK_MENU => Some(1),
        VK_LSHIFT | VK_RSHIFT | VK_SHIFT => Some(2),
        VK_LWIN | VK_RWIN => Some(3),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct TapState { down_at: Option<u64>, up_at: Option<u64>, dirty: bool }

fn sync_gen(states: &mut [TapState; 4], seen: &mut [u32; 4], gens: [u32; 4]) {
    for i in 0..4 {
        if seen[i] != gens[i] {
            states[i] = TapState::default();
            seen[i] = gens[i];
        }
    }
}

/// 双击修饰键纯状态机：返回触发的修饰键序号（0..4）
fn step_double(states: &mut [TapState; 4], m: Option<usize>, down: bool, held: bool, other_mods: bool, now: u64, mask: u8) -> Option<u8> {
    let Some(m) = m else {
        if down { for s in states.iter_mut() { s.dirty = true; s.up_at = None; } }
        return None;
    };
    if down {
        if held { states[m].dirty = true; states[m].up_at = None; return None; }
        for (i, s) in states.iter_mut().enumerate() {
            if i != m { s.dirty = true; s.up_at = None; }
        }
        states[m].down_at = Some(now);
        states[m].dirty = other_mods;
        if other_mods { states[m].up_at = None; }
        return None;
    }
    let t0 = states[m].down_at.take()?;
    if (mask & (1 << m)) == 0 || states[m].dirty || now.saturating_sub(t0) > TAP_MS {
        states[m].up_at = None;
        return None;
    }
    if states[m].up_at.is_some_and(|prev| now.saturating_sub(prev) <= DOUBLE_MS) {
        states[m] = TapState::default();
        Some(m as u8)
    } else {
        states[m].up_at = Some(now);
        None
    }
}

/// 收到一个按键后：(是否仍算单独按着 Win, 这一下是不是单按 Win 后松开)。
/// held：这个键之前就按着（长按时的重复）；mods：另有 Ctrl、Alt、Shift 或另一个 Win 按着
fn step(solo: bool, win: bool, down: bool, held: bool, mods: bool) -> (bool, bool) {
    match (win, down) {
        (true, true) => (if held { solo } else { !mods }, false),
        (true, false) => (false, solo),
        (false, true) => (false, false),
        (false, false) => (solo, false),
    }
}

fn pair_of(vk: VIRTUAL_KEY) -> Option<VIRTUAL_KEY> {
    match vk {
        VK_LCONTROL => Some(VK_RCONTROL), VK_RCONTROL => Some(VK_LCONTROL),
        VK_LMENU => Some(VK_RMENU), VK_RMENU => Some(VK_LMENU),
        VK_LSHIFT => Some(VK_RSHIFT), VK_RSHIFT => Some(VK_LSHIFT),
        VK_LWIN => Some(VK_RWIN), VK_RWIN => Some(VK_LWIN),
        _ => None,
    }
}

/// Alt+Tab 状态机：以单个物理 Tab 周期锁定 Owned/Passthrough 保证 Down/Up 对称，并以 AltMode 锁定整轮全屏退让或自研接管。
fn alt_step(
    mode: AltMode,
    tab: TabKey,
    alt_on: bool,
    switch_open: bool,
    skip_full: bool,
    vk: VIRTUAL_KEY,
    down: bool,
    alt_down: bool,
    other_alt_down: bool,
    ctrl_or_win: bool,
    tab_down_now: bool,
) -> (AltMode, TabKey, AltDo) {
    if vk == VK_TAB {
        if down {
            return match tab {
                TabKey::Owned => {
                    if alt_on && alt_down && !ctrl_or_win && mode == AltMode::Custom {
                        (AltMode::Custom, TabKey::Owned, AltDo::Tap)
                    } else {
                        (mode, TabKey::Owned, AltDo::Swallow)
                    }
                }
                TabKey::Passthrough => (mode, TabKey::Passthrough, AltDo::Pass),
                TabKey::Idle => {
                    if tab_down_now || !alt_on || !alt_down || ctrl_or_win || mode == AltMode::System {
                        (mode, TabKey::Passthrough, AltDo::Pass)
                    } else if mode == AltMode::Idle && !switch_open && skip_full {
                        (AltMode::System, TabKey::Passthrough, AltDo::Pass)
                    } else {
                        (AltMode::Custom, TabKey::Owned, AltDo::Tap)
                    }
                }
            };
        }
        let next_mode = if alt_down { mode } else { AltMode::Idle };
        return if tab == TabKey::Owned {
            (next_mode, TabKey::Idle, AltDo::Swallow)
        } else {
            (next_mode, TabKey::Idle, AltDo::Pass)
        };
    }
    if vk == VK_LMENU || vk == VK_RMENU {
        if !down {
            if other_alt_down {
                return (mode, tab, AltDo::Pass);
            }
            if mode == AltMode::Custom || (mode == AltMode::Idle && alt_on && switch_open) {
                return (AltMode::Idle, tab, AltDo::Commit);
            }
            return (AltMode::Idle, tab, AltDo::Pass);
        }
        // 新物理 Alt 从全松变为按下时同步复位遗留模式（System/Custom），同时保留 Tab 归属确保 Down/Up 对称
        let next_mode = if !alt_down { AltMode::Idle } else { mode };
        return (next_mode, tab, AltDo::Pass);
    }
    if vk == VK_ESCAPE && down && alt_on && alt_down && (mode == AltMode::Custom || (mode == AltMode::Idle && switch_open)) {
        return (AltMode::Idle, tab, AltDo::Cancel);
    }
    if !alt_down {
        let next_tab = if tab_down_now { tab } else { TabKey::Idle };
        return (AltMode::Idle, next_tab, AltDo::Pass);
    }
    (mode, tab, AltDo::Pass)
}

fn looks_fullscreen(
    d3d_fs: bool,
    is_shell: bool,
    visible: bool,
    iconic: bool,
    zoomed: bool,
    has_caption: bool,
    r: RECT,
    mon: RECT,
) -> bool {
    if d3d_fs { return true; }
    if is_shell || !visible || iconic { return false; }
    let covers = r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom;
    covers && (!zoomed || !has_caption)
}

fn is_fg_fullscreen() -> bool {
    if matches!(unsafe { SHQueryUserNotificationState() }, Ok(QUNS_RUNNING_D3D_FULL_SCREEN)) {
        return true;
    }
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() { return false; }
    let mut fg_pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)); }
    let target = TARGET.load(SeqCst);
    let own_pid = if target != 0 {
        let mut p = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(target as _), Some(&mut p)); }
        p
    } else {
        std::process::id()
    };
    if own_pid != 0 && fg_pid == own_pid { return false; }
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(fg, &mut buf) } as usize;
    let cls = String::from_utf16_lossy(&buf[..n]);
    let is_shell = crate::view::is_shell(&cls);
    let (visible, iconic, zoomed, has_caption) = unsafe {
        (
            IsWindowVisible(fg).as_bool(),
            IsIconic(fg).as_bool(),
            IsZoomed(fg).as_bool(),
            (GetWindowLongW(fg, GWL_STYLE) as u32 & WS_CAPTION.0) != 0,
        )
    };
    let mut r = RECT::default();
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetWindowRect(fg, &mut r).is_err() } { return false; }
    if !unsafe { GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
        return false;
    }
    looks_fullscreen(false, is_shell, visible, iconic, zoomed, has_caption, r, mi.rcMonitor)
}

/// 代际切换时复位模式，同时根据系统当前 Tab 按下状态保留 Owned 或建立 Passthrough，防止吞掉释放事件
fn alt_sync_gen(tab: TabKey, tab_down_now: bool) -> (AltMode, TabKey) {
    let next_tab = if !tab_down_now {
        TabKey::Idle
    } else if tab == TabKey::Owned {
        TabKey::Owned
    } else {
        TabKey::Passthrough
    };
    (AltMode::Idle, next_tab)
}

/// 打包/解包 WM_ALTTAB_STEP 的 wParam（bit0=Shift 反向，bit1=是否新周期）
pub fn pack_step_wp(shift: bool, is_new: bool) -> usize {
    usize::from(shift) | (usize::from(is_new) << 1)
}

pub fn unpack_step_wp(wp: usize) -> (isize, bool) {
    (if wp & 1 != 0 { -1 } else { 1 }, (wp & 2) != 0)
}

fn next_session_id() -> u64 {
    if let Some(s) = shared_state() {
        return s.next_seq.fetch_add(1, SeqCst).saturating_add(1);
    }
    let role = u64::from(IS_HELPER.load(SeqCst));
    let now = unsafe { GetTickCount64() };
    let base = (now.max(1) << 16) | role;
    let mut cur = LAST_SESSION.load(SeqCst);
    loop {
        let step = if cur == 0 { base } else { (((cur >> 1) + 1) << 1) | role };
        let next = base.max(step);
        match LAST_SESSION.compare_exchange_weak(cur, next, SeqCst, SeqCst) {
            Ok(_) => return next,
            Err(v) => cur = v,
        }
    }
}

fn resolve_tap_session(
    prev_mode: AltMode,
    cur_session: u64,
    local_ended: u64,
    has_shared: bool,
    shared_cur: u64,
    shared_ended: u64,
    cur_cancelled: bool,
    shared_cur_cancelled: bool,
    alloc_id: impl FnOnce() -> u64,
) -> (u64, bool) {
    if prev_mode == AltMode::Custom
        && local_session_valid(cur_session, local_ended, has_shared, shared_cur, shared_ended, cur_cancelled)
    {
        return (cur_session, false);
    }
    if shared_session_live(shared_cur, shared_ended, local_ended, shared_cur_cancelled) {
        return (shared_cur, false);
    }
    (alloc_id(), true)
}

fn resolve_end_session(
    cur_session: u64,
    local_ended: u64,
    has_shared: bool,
    shared_cur: u64,
    shared_ended: u64,
    cur_cancelled: bool,
    shared_cur_cancelled: bool,
) -> u64 {
    if local_session_valid(cur_session, local_ended, has_shared, shared_cur, shared_ended, cur_cancelled) {
        return cur_session;
    }
    if shared_session_live(shared_cur, shared_ended, local_ended, shared_cur_cancelled) {
        return shared_cur;
    }
    0
}

fn record_cancel(sid: u64) {
    if sid == 0 { return; }
    let mut buf = RECENT_CANCELS.lock().unwrap();
    let idx = CANCEL_POS.fetch_add(1, SeqCst) % buf.len();
    buf[idx] = sid;
}

fn post_alttab_msg(msg: u32, wp: usize, sid: u64) -> bool {
    let t = TARGET.load(SeqCst);
    if t == 0 { return false; }
    let target = HWND(t as _);
    unsafe {
        if IS_HELPER.load(SeqCst) && msg == crate::WM_ALTTAB_STEP {
            let _ = AllowSetForegroundWindow(crate::taskbar::pid_of(target));
        }
        PostMessageW(Some(target), msg, WPARAM(wp), LPARAM(sid as isize)).is_ok()
    }
}

/// 当前是否仍有任一侧 Alt 键处于按下状态
pub fn alt_still_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LMENU.0 as i32) < 0 || GetAsyncKeyState(VK_RMENU.0 as i32) < 0 }
}

/// 指定会话 ID 是否曾被同进程或共享内存记录为 Alt+Esc 取消
pub fn is_session_cancelled(sid: u64) -> bool {
    if sid == 0 { return false; }
    if RECENT_CANCELS.lock().unwrap().contains(&sid) { return true; }
    shared_state().is_some_and(|s| s.has_cancel(sid))
}

pub fn set_helper_mode(on: bool) { IS_HELPER.store(on, SeqCst); }
unsafe extern "system" fn hook(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != MARK {
            let vk = VIRTUAL_KEY(k.vkCode as u16);
            // 钩子先于系统更新按键状态，所以这里读到的是按下之前的
            let on = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let held = down && on(vk);
            let ui = DOUBLE_UI.load(SeqCst);
            let mask = (0..4).fold(0u8, |m, i| if DOUBLE_IDS[i].load(SeqCst) != 0 { m | (1 << i) } else { m });
            if mask != 0 && ui != 0 {
                let m = mod_of(vk);
                let other_down = pair_of(vk).is_some_and(on);
                let other_mods = down && !held && m.is_some_and(|cur| {
                    other_down || [(0, VK_CONTROL), (1, VK_MENU), (2, VK_SHIFT), (3, VK_LWIN), (3, VK_RWIN)]
                        .into_iter()
                        .any(|(idx, kv)| idx != cur && on(kv))
                });
                let gens = [DOUBLE_GEN[0].load(SeqCst), DOUBLE_GEN[1].load(SeqCst), DOUBLE_GEN[2].load(SeqCst), DOUBLE_GEN[3].load(SeqCst)];
                let hit = TAPS.with(|s| {
                    let mut st = s.borrow_mut();
                    let mut seen = SEEN_GEN.get();
                    sync_gen(&mut st, &mut seen, gens);
                    SEEN_GEN.set(seen);
                    step_double(&mut st, m, down, held, other_mods, GetTickCount64(), mask)
                });
                if let Some(idx) = hit {
                    let i = idx as usize;
                    let (id, via_hk) = (DOUBLE_IDS[i].load(SeqCst), DOUBLE_VIA_HK[i].load(SeqCst));
                    if via_hk && !other_down {
                        let ext = (k.flags.0 & LLKHF_EXTENDED.0) != 0;
                        // Win 键必须先发未分配键再松开 Win，避免系统弹出开始菜单并重置 SOLO
                        let ok = if idx == 3 {
                            let ok = tap_before_up(vk, ext, double_vk(idx));
                            if ok { SOLO.set(false); }
                            ok
                        } else {
                            tap_after_up(vk, ext, double_vk(idx))
                        };
                        if ok { return LRESULT(1); }
                    }
                    if id != 0 { let _ = PostMessageW(Some(HWND(ui as _)), WM_HOTKEY, WPARAM(id), LPARAM(0)); }
                }
            }
            if WIN_SOLO.load(SeqCst) {
                let win = vk == VK_LWIN || vk == VK_RWIN;
                let press = win && down;
                let other = if vk == VK_LWIN { VK_RWIN } else { VK_LWIN };
                let (solo, tap) = step(SOLO.get(), win, down, held, press && [VK_CONTROL, VK_MENU, VK_SHIFT, other].into_iter().any(on));
                SOLO.set(solo);
                // 没能补发时放行原来的松开，绝不让 Win 键卡在按下状态
                if tap && release(vk) { return LRESULT(1); }
            }
            // 助手钩子实时受主程序共享内存 FLAG_ENABLED 门控，不依赖助手 UI 消息线程
            let alt_on = ALTTAB_ON.load(SeqCst) && (!IS_HELPER.load(SeqCst) || shared_enabled());
            let gen = ALT_GEN.load(SeqCst);
            let tab_down_now = on(VK_TAB);
            if ALT_SEEN_GEN.get() != gen {
                ALT_SEEN_GEN.set(gen);
                let (nm, nt) = alt_sync_gen(TAB_KEY.get(), tab_down_now);
                ALT_MODE.set(nm);
                TAB_KEY.set(nt);
                CUR_SESSION.set(0);
            }
            if alt_on || TAB_KEY.get() != TabKey::Idle {
                let alt_down = on(VK_LMENU) || on(VK_RMENU);
                // 新一轮物理 Alt 从松开变为按下时同步复位遗留模式并清理残留周期，避免丢 Alt Up 后跨轮串号或误退让
                if (vk == VK_LMENU || vk == VK_RMENU) && down && !alt_down {
                    ALT_MODE.set(AltMode::Idle);
                    let old = CUR_SESSION.replace(0);
                    let shared_old = shared_cur_session();
                    if old != 0 {
                        ENDED_SESSION.set(old);
                        end_shared_session(old);
                    }
                    if shared_old != 0 && shared_old != old {
                        ENDED_SESSION.set(shared_old);
                        end_shared_session(shared_old);
                    }
                }
                let other_alt_down = if vk == VK_LMENU { on(VK_RMENU) } else if vk == VK_RMENU { on(VK_LMENU) } else { false };
                let ctrl_or_win = [VK_LCONTROL, VK_RCONTROL, VK_LWIN, VK_RWIN].into_iter().any(on);
                let has_shared = shared_state().is_some();
                let shared_cur = shared_cur_session();
                let shared_ended = shared_ended_session();
                let cur_local = CUR_SESSION.get();
                let cur_cancelled = is_session_cancelled(cur_local);
                let shared_cur_cancelled = is_session_cancelled(shared_cur);
                let (rec_mode, rec_cur, rec_ended) = reconcile_local_session(
                    ALT_MODE.get(),
                    cur_local,
                    ENDED_SESSION.get(),
                    has_shared,
                    shared_cur,
                    shared_ended,
                    cur_cancelled,
                );
                ALT_MODE.set(rec_mode);
                CUR_SESSION.set(rec_cur);
                ENDED_SESSION.set(rec_ended);
                let prev_mode = ALT_MODE.get();
                let prev_tab = TAB_KEY.get();
                let physical_live = shared_session_live(shared_cur, shared_ended, ENDED_SESSION.get(), shared_cur_cancelled);
                let skip_full = alt_on
                    && SKIP_FULL.load(SeqCst)
                    && vk == VK_TAB
                    && down
                    && alt_down
                    && !ctrl_or_win
                    && prev_mode == AltMode::Idle
                    && prev_tab == TabKey::Idle
                    && !physical_live
                    && is_fg_fullscreen();
                let (nm, nt, act) = alt_step(
                    prev_mode,
                    prev_tab,
                    alt_on,
                    physical_live,
                    skip_full,
                    vk,
                    down,
                    alt_down,
                    other_alt_down,
                    ctrl_or_win,
                    tab_down_now,
                );
                ALT_MODE.set(nm);
                TAB_KEY.set(nt);
                match act {
                    AltDo::Pass => {
                        if prev_mode == AltMode::Custom && nm == AltMode::Idle {
                            CUR_SESSION.set(0);
                        }
                    }
                    AltDo::Tap => {
                        let sc = shared_cur_session();
                        let se = shared_ended_session();
                        let cl = CUR_SESSION.get();
                        let (sid, is_new) = resolve_tap_session(
                            prev_mode,
                            cl,
                            ENDED_SESSION.get(),
                            has_shared,
                            sc,
                            se,
                            is_session_cancelled(cl),
                            is_session_cancelled(sc),
                            next_session_id,
                        );
                        let shift = on(VK_LSHIFT) || on(VK_RSHIFT);
                        if alt_tap() && post_alttab_msg(crate::WM_ALTTAB_STEP, pack_step_wp(shift, is_new), sid) {
                            CUR_SESSION.set(sid);
                            publish_shared_session(sid);
                            return LRESULT(1);
                        }
                        // 投递失败：首次按下回退 Passthrough 放行物理 Tab；已接管重复按键保持 Owned 维持 Down/Up 对称
                        if prev_tab == TabKey::Idle {
                            ALT_MODE.set(prev_mode);
                            TAB_KEY.set(TabKey::Passthrough);
                        } else {
                            ALT_MODE.set(prev_mode);
                            TAB_KEY.set(TabKey::Owned);
                            return LRESULT(1);
                        }
                    }
                    AltDo::Swallow => return LRESULT(1),
                    AltDo::Cancel => {
                        let cur = CUR_SESSION.replace(0);
                        let sc = shared_cur_session();
                        let se = shared_ended_session();
                        let sid = resolve_end_session(
                            cur,
                            ENDED_SESSION.get(),
                            has_shared,
                            sc,
                            se,
                            is_session_cancelled(cur),
                            is_session_cancelled(sc),
                        );
                        if sid == 0 {
                            return CallNextHookEx(None, n, wp, lp);
                        }
                        ENDED_SESSION.set(sid);
                        record_cancel(sid);
                        record_shared_cancel(sid);
                        end_shared_session(sid);
                        let _ = post_alttab_msg(crate::WM_ALTTAB_CANCEL, 0, sid);
                        return LRESULT(1);
                    }
                    // 绝不吞掉 Alt 松开，以免修饰键卡住
                    AltDo::Commit => {
                        let cur = CUR_SESSION.replace(0);
                        let sc = shared_cur_session();
                        let se = shared_ended_session();
                        let sid = resolve_end_session(
                            cur,
                            ENDED_SESSION.get(),
                            has_shared,
                            sc,
                            se,
                            is_session_cancelled(cur),
                            is_session_cancelled(sc),
                        );
                        if sid != 0 {
                            ENDED_SESSION.set(sid);
                            end_shared_session(sid);
                            let _ = post_alttab_msg(crate::WM_ALTTAB_UP, 0, sid);
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(None, n, wp, lp)
}

/// 先补发修饰键松开，再发送带记号的未分配虚拟键以触发真实 WM_HOTKEY
fn tap_after_up(mod_vk: VIRTUAL_KEY, ext: bool, vk: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let up = KEYEVENTF_KEYUP | if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let v = [mk(mod_vk, up), mk(vk, KEYBD_EVENT_FLAGS(0)), mk(vk, KEYEVENTF_KEYUP)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// Win 双击专用：在 Win 松开之前先发送虚拟键，避免触发开始菜单
fn tap_before_up(mod_vk: VIRTUAL_KEY, ext: bool, vk: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let up = KEYEVENTF_KEYUP | if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let v = [mk(vk, KEYBD_EVENT_FLAGS(0)), mk(vk, KEYEVENTF_KEYUP), mk(mod_vk, up)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// 在 Win 松开之前插进 TAP 键
fn release(win: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let v = [mk(TAP, KEYBD_EVENT_FLAGS(0)), mk(TAP, KEYEVENTF_KEYUP), mk(win, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// 注入带记号的 ALT_TAP 按下与松开，保留当前的 Alt/Shift 状态触发全局热键
fn alt_tap() -> bool {
    let mk = |f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: ALT_TAP, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let v = [mk(KEYBD_EVENT_FLAGS(0)), mk(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

fn sync_hook(quiet: bool) {
    let want = WIN_SOLO.load(SeqCst) || DOUBLE_IDS.iter().any(|id| id.load(SeqCst) != 0) || ALTTAB_ON.load(SeqCst);
    let id = THREAD.load(SeqCst);
    if want == (id != 0) { return; }
    if !want {
        THREAD.store(0, SeqCst);
        unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); }
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        SOLO.set(false);
        ALT_SEEN_GEN.set(ALT_GEN.load(SeqCst));
        ALT_MODE.set(AltMode::Idle);
        TAB_KEY.set(if GetAsyncKeyState(VK_TAB.0 as i32) < 0 { TabKey::Passthrough } else { TabKey::Idle });
        CUR_SESSION.set(0);
        ENDED_SESSION.set(0);
        let h = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) {
            Ok(h) => h,
            Err(e) => { if !quiet { crate::config::log(&format!("无法接管键盘快捷键: {e}")); } let _ = tx.send(0); return; }
        };
        let mut m = MSG::default();
        // 先建好消息队列，再告诉外面可以发 WM_QUIT 了
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let _ = tx.send(GetCurrentThreadId());
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        SOLO.set(false);
        ALT_SEEN_GEN.set(ALT_GEN.load(SeqCst));
        ALT_MODE.set(AltMode::Idle);
        TAB_KEY.set(TabKey::Idle);
        CUR_SESSION.set(0);
        ENDED_SESSION.set(0);
        let _ = UnhookWindowsHookEx(h);
    });
    THREAD.store(rx.recv().unwrap_or(0), SeqCst);
}
/// 开关单按 Win 监听（管理员助手复用）。
pub fn set(on: bool, quiet: bool) {
    WIN_SOLO.store(on, SeqCst);
    sync_hook(quiet);
}
/// 配置单按 Win 与双击修饰键监听（主程序使用）；sig 用于识别原位改绑 target/args
pub fn configure(win: bool, ui: isize, doubles: &[(u8, usize, bool, u64)], quiet: bool) {
    WIN_SOLO.store(win, SeqCst);
    DOUBLE_UI.store(ui, SeqCst);
    let mut ids = [0usize; 4];
    let mut sigs = [0u64; 4];
    let mut via = [false; 4];
    for &(m, id, via_hk, sig) in doubles { if (m as usize) < 4 { ids[m as usize] = id; via[m as usize] = via_hk; sigs[m as usize] = sig; } }
    for i in 0..4 {
        let old_id = DOUBLE_IDS[i].swap(ids[i], SeqCst);
        let old_via = DOUBLE_VIA_HK[i].swap(via[i], SeqCst);
        let old_sig = DOUBLE_SIG[i].swap(sigs[i], SeqCst);
        if old_id != ids[i] || old_via != via[i] || old_sig != sigs[i] { DOUBLE_GEN[i].fetch_add(1, SeqCst); }
    }
    sync_hook(quiet);
}

/// 开关 Alt+Tab 窗口切换监听
pub fn set_alt_tab(on: bool, quiet: bool) {
    if !on && !IS_HELPER.load(SeqCst) {
        set_shared_flag(FLAG_ENABLED, false);
    }
    let prev = ALTTAB_ON.swap(on, SeqCst);
    if prev != on {
        ALT_GEN.fetch_add(1, SeqCst);
    }
    if on && !IS_HELPER.load(SeqCst) {
        set_shared_flag(FLAG_ENABLED, true);
    }
    sync_hook(quiet);
}

pub fn set_alt_tab_skip_full(on: bool) { SKIP_FULL.store(on, SeqCst); }
pub fn set_target(ctl: HWND) { TARGET.store(ctl.0 as isize, SeqCst); }

/// 退出前关闭所有监听并结束钩子线程
pub fn stop() {
    if !IS_HELPER.load(SeqCst) {
        set_shared_flag(FLAG_ENABLED, false);
    }
    WIN_SOLO.store(false, SeqCst);
    for i in 0..4 {
        DOUBLE_IDS[i].store(0, SeqCst);
        DOUBLE_VIA_HK[i].store(false, SeqCst);
        DOUBLE_SIG[i].store(0, SeqCst);
        DOUBLE_GEN[i].fetch_add(1, SeqCst);
    }
    ALTTAB_ON.store(false, SeqCst);
    ALT_GEN.fetch_add(1, SeqCst);
    sync_hook(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 依次送入 (是不是 Win, 按下, 已按着, 有修饰键)，数出触发了几次
    fn taps(v: &[(bool, bool, bool, bool)]) -> usize {
        let mut s = false;
        v.iter().filter(|e| { let (n, t) = step(s, e.0, e.1, e.2, e.3); s = n; t }).count()
    }
    const DOWN: (bool, bool, bool, bool) = (true, true, false, false);
    const UP: (bool, bool, bool, bool) = (true, false, false, false);
    const KEY: (bool, bool, bool, bool) = (false, true, false, false);
    const KEY_UP: (bool, bool, bool, bool) = (false, false, false, false);

    #[test]
    fn only_a_lone_win_counts() {
        assert_eq!(taps(&[DOWN, UP, DOWN, UP]), 2);
        // 长按时系统会重复发送按下
        assert_eq!(taps(&[DOWN, (true, true, true, false), UP]), 1);
        assert_eq!(taps(&[DOWN, KEY, KEY_UP, UP]), 0);
        assert_eq!(taps(&[DOWN, KEY, KEY_UP, (true, true, true, false), UP]), 0);
        assert_eq!(taps(&[(true, true, false, true), UP]), 0);
        // 别的键先按着，之后才松开
        assert_eq!(taps(&[KEY, DOWN, KEY_UP, UP]), 1);
        // Win+L 锁屏后收不到松开，回来再按仍然有效
        assert_eq!(taps(&[DOWN, KEY, DOWN, UP]), 1);
    }
    #[test]
    fn double_tap_rules() {
        assert_eq!((parse_double("double+ctrl"), parse_double("DOUBLE+SHIFT"), parse_double("ctrl+a")), (Some(0), Some(2), None));
        let run = |seq: &[(Option<usize>, bool, bool, u64)], mask: u8| -> Vec<u8> {
            let mut st = [TapState::default(); 4];
            seq.iter().filter_map(|&(m, d, h, t)| step_double(&mut st, m, d, h, false, t, mask)).collect()
        };
        // 组合键中的 Ctrl 短按（如 Shift↓ → Ctrl↓ → Ctrl↑ → Shift↑ → Ctrl↓ → Ctrl↑）不触发双击
        {
            let mut st = [TapState::default(); 4];
            assert!(step_double(&mut st, Some(2), true, false, false, 0, 1).is_none());
            assert!(step_double(&mut st, Some(0), true, false, true, 10, 1).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 40, 1).is_none());
            assert!(step_double(&mut st, Some(2), false, false, false, 50, 1).is_none());
            assert!(step_double(&mut st, Some(0), true, false, false, 100, 1).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 140, 1).is_none());
        }
        // 槽位重配代次变化只清除对应槽位的双击候选，不影响其他槽位
        {
            let mut st = [TapState::default(); 4];
            let mut seen = [0u32; 4];
            assert!(step_double(&mut st, Some(0), true, false, false, 0, 3).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 50, 3).is_none());
            assert!(step_double(&mut st, Some(1), true, false, false, 60, 3).is_none());
            assert!(step_double(&mut st, Some(1), false, false, false, 90, 3).is_none());
            sync_gen(&mut st, &mut seen, [1, 0, 0, 0]);
            assert!(st[0].up_at.is_none() && st[1].up_at == Some(90) && seen == [1, 0, 0, 0]);
        }
        assert_eq!([0, 1, 2, 3].map(double_mod), [HOT_KEY_MODIFIERS(0), HOT_KEY_MODIFIERS(0), HOT_KEY_MODIFIERS(0), MOD_WIN]);
        // 正常双击 Ctrl
        assert_eq!(run(&[(Some(0), true, false, 100), (Some(0), false, false, 150), (Some(0), true, false, 260), (Some(0), false, false, 310)], 1), [0]);
        // 间隔过久 / 长按 / 中间按了别的键 / 自动重复 / 未启用
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (Some(0), true, false, 500), (Some(0), false, false, 550)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 400), (Some(0), true, false, 450), (Some(0), false, false, 500)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (None, true, false, 20), (Some(0), false, false, 40), (Some(0), true, false, 100), (Some(0), false, false, 150)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (None, true, false, 100), (Some(0), true, false, 150), (Some(0), false, false, 200)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), true, true, 30), (Some(0), false, false, 50), (Some(0), true, false, 120), (Some(0), false, false, 170)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (Some(0), true, false, 120), (Some(0), false, false, 170)], 0).is_empty());
        // 连按四次触发两次
        assert_eq!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 40), (Some(0), true, false, 100), (Some(0), false, false, 140), (Some(0), true, false, 200), (Some(0), false, false, 240), (Some(0), true, false, 300), (Some(0), false, false, 340)], 1), [0, 0]);
        // Ctrl 后接 Alt 不触发
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 40), (Some(1), true, false, 100), (Some(1), false, false, 140)], 0b11).is_empty());
    }

    #[test]
    fn alt_tab_state_machine() {
        let run = |seq: &[(VIRTUAL_KEY, bool, bool, bool, bool)], switch_open: bool| {
            let (mut m, mut t) = (AltMode::Idle, TabKey::Idle);
            seq.iter()
                .map(|&(vk, down, alt_down, other_alt, ctrl_win)| {
                    let (nm, nt, act) = alt_step(m, t, true, switch_open, false, vk, down, alt_down, other_alt, ctrl_win, false);
                    (m, t) = (nm, nt);
                    act
                })
                .collect::<Vec<_>>()
        };
        // 普通 Alt+Tab 与按住连续 Tab
        assert_eq!(
            run(&[
                (VK_LMENU, true, false, false, false),
                (VK_TAB, true, true, false, false),
                (VK_TAB, false, true, false, false),
                (VK_TAB, true, true, false, false),
                (VK_TAB, false, true, false, false),
                (VK_LMENU, false, true, false, false),
            ], false),
            vec![AltDo::Pass, AltDo::Tap, AltDo::Swallow, AltDo::Tap, AltDo::Swallow, AltDo::Commit]
        );
        // Alt+Shift+Tab（Shift 不在 ctrl_win 里）
        assert_eq!(
            run(&[
                (VK_LMENU, true, false, false, false),
                (VK_LSHIFT, true, true, false, false),
                (VK_TAB, true, true, false, false),
                (VK_TAB, false, true, false, false),
                (VK_LMENU, false, true, false, false),
            ], false),
            vec![AltDo::Pass, AltDo::Pass, AltDo::Tap, AltDo::Swallow, AltDo::Commit]
        );
        // Ctrl+Alt+Tab / Win+Tab / Alt+F 原样放行
        assert_eq!(
            run(&[
                (VK_TAB, true, true, false, true),
                (VK_TAB, false, true, false, true),
                (VK_F, true, true, false, false),
                (VK_F, false, true, false, false),
            ], false),
            vec![AltDo::Pass, AltDo::Pass, AltDo::Pass, AltDo::Pass]
        );
        // Alt+Esc 取消
        assert_eq!(
            run(&[
                (VK_TAB, true, true, false, false),
                (VK_ESCAPE, true, true, false, false),
                (VK_TAB, false, true, false, false),
            ], false),
            vec![AltDo::Tap, AltDo::Cancel, AltDo::Swallow]
        );
        // 切换器已开着时按 Alt+Esc 仍可取消
        assert_eq!(alt_step(AltMode::Idle, TabKey::Idle, true, true, false, VK_ESCAPE, true, true, false, false, false).2, AltDo::Cancel);
        // 左右 Alt 同时按下再依次松开：仅最后一个松开时 Commit
        assert_eq!(
            run(&[
                (VK_TAB, true, true, false, false),
                (VK_TAB, false, true, false, false),
                (VK_LMENU, false, true, true, false),
                (VK_RMENU, false, true, false, false),
            ], false),
            vec![AltDo::Tap, AltDo::Swallow, AltDo::Pass, AltDo::Commit]
        );
        // 丢失 Alt 松开后，下一次非 Alt 事件自动复位
        let (m, t, act1) = alt_step(AltMode::Custom, TabKey::Owned, true, false, false, VK_F, true, false, false, false, false);
        assert_eq!((m, t, act1), (AltMode::Idle, TabKey::Idle, AltDo::Pass));
        // Tab 仍按着且归属 Owned 时遇到 Tab Up，必须对称吞掉并复位
        let (m, t, act2) = alt_step(AltMode::Custom, TabKey::Owned, true, false, false, VK_TAB, false, false, false, false, true);
        assert_eq!((m, t, act2), (AltMode::Idle, TabKey::Idle, AltDo::Swallow));
    }

    #[test]
    fn tab_down_up_symmetry_under_repeat_and_modifier_changes() {
        // Alt+Tab 后按住 Ctrl 继续触发 Tab 自动重复：绝不能把首帧已吞的周期中途放给系统
        let (m, t, a1) = alt_step(AltMode::Idle, TabKey::Idle, true, false, false, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, a1), (AltMode::Custom, TabKey::Owned, AltDo::Tap));
        let (m, t, a2) = alt_step(m, t, true, false, false, VK_TAB, true, true, false, true, true);
        assert_eq!((m, t, a2), (AltMode::Custom, TabKey::Owned, AltDo::Swallow));
        let (m, t, a3) = alt_step(m, t, true, false, false, VK_TAB, false, true, false, true, true);
        assert_eq!((m, t, a3), (AltMode::Custom, TabKey::Idle, AltDo::Swallow));

        // 普通 Tab 先按下再按下 Alt 触发重复：已放行的周期必须全程放行
        let (m, t, b1) = alt_step(AltMode::Idle, TabKey::Idle, true, false, false, VK_TAB, true, false, false, false, false);
        assert_eq!((m, t, b1), (AltMode::Idle, TabKey::Passthrough, AltDo::Pass));
        let (m, t, b2) = alt_step(m, t, true, false, false, VK_TAB, true, true, false, false, true);
        assert_eq!((m, t, b2), (AltMode::Idle, TabKey::Passthrough, AltDo::Pass));
        let (m, t, b3) = alt_step(m, t, true, false, false, VK_TAB, false, true, false, false, true);
        assert_eq!((m, t, b3), (AltMode::Idle, TabKey::Idle, AltDo::Pass));

        // 先松 Alt 再松 Tab：Commit 仍保留 TabKey::Owned，随后 Tab Up 对称吞掉
        let (m, t, c1) = alt_step(AltMode::Idle, TabKey::Idle, true, false, false, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, c1), (AltMode::Custom, TabKey::Owned, AltDo::Tap));
        let (m, t, c2) = alt_step(m, t, true, false, false, VK_LMENU, false, true, false, false, true);
        assert_eq!((m, t, c2), (AltMode::Idle, TabKey::Owned, AltDo::Commit));
        let (m, t, c3) = alt_step(m, t, true, false, false, VK_TAB, false, false, false, false, true);
        assert_eq!((m, t, c3), (AltMode::Idle, TabKey::Idle, AltDo::Swallow));
    }

    #[test]
    fn fullscreen_yield_locks_entire_alt_cycle() {
        // 首次全屏退让后，即使前台变化使 skip_full 变 false，连按 Tab / Esc 仍全放行直到最后一个 Alt 松开
        let (m, t, a1) = alt_step(AltMode::Idle, TabKey::Idle, true, false, true, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, a1), (AltMode::System, TabKey::Passthrough, AltDo::Pass));
        let (m, t, a2) = alt_step(m, t, true, false, false, VK_TAB, false, true, false, false, true);
        assert_eq!((m, t, a2), (AltMode::System, TabKey::Idle, AltDo::Pass));
        let (m, t, a3) = alt_step(m, t, true, false, false, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, a3), (AltMode::System, TabKey::Passthrough, AltDo::Pass));
        let (m, t, a4) = alt_step(m, t, true, false, false, VK_ESCAPE, true, true, false, false, true);
        assert_eq!((m, t, a4), (AltMode::System, TabKey::Passthrough, AltDo::Pass));
        // 同轮未松 Alt 时再按 Tab 应重新进入正常周期前，先测试另一条连续系统退让后再松 Alt
        let (m, t, b1) = alt_step(AltMode::System, TabKey::Idle, true, false, false, VK_LMENU, false, true, true, false, false);
        assert_eq!((m, t, b1), (AltMode::System, TabKey::Idle, AltDo::Pass));
        let (m, t, b2) = alt_step(m, t, true, false, false, VK_RMENU, false, true, false, false, false);
        assert_eq!((m, t, b2), (AltMode::Idle, TabKey::Idle, AltDo::Pass));
        let (m, t, b3) = alt_step(m, t, true, false, false, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, b3), (AltMode::Custom, TabKey::Owned, AltDo::Tap));
    }

    #[test]
    fn toggle_generation_resets_mode_without_sticking_tab() {
        // 已停用 Alt+Tab（alt_on=false），但之前的 Tab 仍处于 Owned 按下态时，Tab Up 仍应被对称吞掉
        let (m, t, a1) = alt_step(AltMode::Idle, TabKey::Owned, false, false, false, VK_TAB, false, false, false, false, true);
        assert_eq!((m, t, a1), (AltMode::Idle, TabKey::Idle, AltDo::Swallow));
        // 停用期间新的 Tab Down 不被拦截
        let (m, t, a2) = alt_step(m, t, false, false, false, VK_TAB, true, true, false, false, false);
        assert_eq!((m, t, a2), (AltMode::Idle, TabKey::Passthrough, AltDo::Pass));
    }

    #[test]
    fn sync_gen_and_preheld_tab_never_steal_passthrough() {
        assert_ne!(ALT_TAP, TAP);
        assert!((0..4).all(|m| double_vk(m) != ALT_TAP));
        assert_eq!(alt_sync_gen(TabKey::Idle, false), (AltMode::Idle, TabKey::Idle));
        assert_eq!(alt_sync_gen(TabKey::Idle, true), (AltMode::Idle, TabKey::Passthrough));
        assert_eq!(alt_sync_gen(TabKey::Passthrough, true), (AltMode::Idle, TabKey::Passthrough));
        assert_eq!(alt_sync_gen(TabKey::Passthrough, false), (AltMode::Idle, TabKey::Idle));
        assert_eq!(alt_sync_gen(TabKey::Owned, true), (AltMode::Idle, TabKey::Owned));
        assert_eq!(alt_sync_gen(TabKey::Owned, false), (AltMode::Idle, TabKey::Idle));

        // 启用钩子或代际切换前已按住 Tab：即使在 Idle 收到 Alt+Tab repeat，也必须全程 Passthrough 不吞 Up
        let (m, t, a1) = alt_step(AltMode::Idle, TabKey::Idle, true, false, false, VK_TAB, true, true, false, false, true);
        assert_eq!((m, t, a1), (AltMode::Idle, TabKey::Passthrough, AltDo::Pass));
        let (m, t, a2) = alt_step(m, t, true, false, false, VK_TAB, false, true, false, false, true);
        assert_eq!((m, t, a2), (AltMode::Idle, TabKey::Idle, AltDo::Pass));
        // 代际重置后已处于 Passthrough 的周期仍全程放行
        let (m, t) = alt_sync_gen(TabKey::Passthrough, true);
        let (m, t, b1) = alt_step(m, t, true, false, false, VK_TAB, true, true, false, false, true);
        assert_eq!((m, t, b1), (AltMode::Idle, TabKey::Passthrough, AltDo::Pass));
        let (m, t, b2) = alt_step(m, t, true, false, false, VK_TAB, false, true, false, false, true);
        assert_eq!((m, t, b2), (AltMode::Idle, TabKey::Idle, AltDo::Pass));
    }

    #[test]
    fn tap_session_isolates_cycles_and_bridges_cross_process() {
        // 同轮连续按 Tab 复用 cur_session，is_new = false
        assert_eq!(resolve_tap_session(AltMode::Custom, 100, 0, true, 100, 0, false, false, || 200), (100, false));
        // 上一轮已结束（shared_ended 或 local_ended 等于 shared_cur），必须开新周期
        assert_eq!(resolve_tap_session(AltMode::Idle, 0, 0, true, 100, 100, false, false, || 202), (202, true));
        assert_eq!(resolve_tap_session(AltMode::Idle, 0, 100, true, 100, 0, false, false, || 202), (202, true));
        // 双向跨进程接力（含首步尚未被 UI 消费）：只要共享活跃周期未结束且未取消，继续按 Tab 复用 shared_cur
        assert_eq!(resolve_tap_session(AltMode::Idle, 0, 0, true, 101, 0, false, false, || 202), (101, false));
        // 普通全新周期
        assert_eq!(resolve_tap_session(AltMode::Idle, 0, 0, true, 0, 0, false, false, || 300), (300, true));
        // wParam 打包往返一致
        for (shift, is_new) in [(false, false), (true, false), (false, true), (true, true)] {
            let expected_delta = if shift { -1 } else { 1 };
            assert_eq!(unpack_step_wp(pack_step_wp(shift, is_new)), (expected_delta, is_new));
        }
    }

    #[test]
    fn reconcile_invalidates_stale_local_custom_and_hands_off_newer_shared() {
        // 跨进程取消后本地仍残留 Custom + S1，必须复位为 Idle 且标记 ended=S1，避免复活已取消会话
        assert_eq!(reconcile_local_session(AltMode::Custom, 10, 0, true, 0, 10, true), (AltMode::Idle, 0, 10));
        assert_eq!(resolve_tap_session(AltMode::Custom, 10, 0, true, 0, 10, true, false, || 11), (11, true));
        // 共享区已存在更新的有效会话 12，本地遗留 Custom + 10 被校正并优先接力 12
        assert_eq!(reconcile_local_session(AltMode::Custom, 10, 0, true, 12, 10, false), (AltMode::Idle, 0, 10));
        assert_eq!(resolve_tap_session(AltMode::Custom, 10, 0, true, 12, 10, false, false, || 13), (12, false));
        assert_eq!(resolve_end_session(10, 0, true, 12, 10, false, false), 12);
        // 共享活动会话已被取消时，不接力也不误取消
        assert!(!shared_session_live(12, 0, 0, true));
        assert_eq!(resolve_end_session(12, 0, true, 12, 0, true, true), 0);
        // 新物理周期无任何活动会话时返回 0，不误取消上一轮
        assert_eq!(resolve_end_session(0, 10, true, 0, 10, false, false), 0);
    }

    #[test]
    fn new_alt_down_resets_stale_mode_and_preserves_tab() {
        // 遗留 System / Custom 在新物理 Alt 按下（!alt_down）时复位为 Idle，但保留 Tab 归属
        assert_eq!(alt_step(AltMode::System, TabKey::Idle, true, false, false, VK_LMENU, true, false, false, false, false), (AltMode::Idle, TabKey::Idle, AltDo::Pass));
        assert_eq!(alt_step(AltMode::Custom, TabKey::Owned, true, false, false, VK_RMENU, true, false, false, false, true), (AltMode::Idle, TabKey::Owned, AltDo::Pass));
        // 另一个 Alt 仍按着时不复位模式
        assert_eq!(alt_step(AltMode::System, TabKey::Passthrough, true, false, false, VK_RMENU, true, true, true, false, true), (AltMode::System, TabKey::Passthrough, AltDo::Pass));
        // AltMode::System 即使 switch_open 为真也不误发 Cancel/Commit
        assert_eq!(alt_step(AltMode::System, TabKey::Idle, true, true, false, VK_ESCAPE, true, true, false, false, false).2, AltDo::Pass);
        assert_eq!(alt_step(AltMode::System, TabKey::Idle, true, true, false, VK_LMENU, false, true, false, false, false).2, AltDo::Pass);
    }

    #[test]
    fn shared_bridge_roundtrips_flags_sessions_and_cancels() {
        let name = format!("Local\\DeskGlazeAltTab_v{SHARED_ABI}_Test_{}", std::process::id());
        let host = SharedBridge::create_named(&name).expect("create shared bridge");
        let helper = SharedBridge::open_named(&name).expect("open shared bridge");
        assert_eq!(helper.state().abi_version.load(SeqCst), SHARED_ABI);
        assert_eq!(helper.state().struct_size.load(SeqCst), size_of::<SharedAltTab>() as u64);
        host.state().flags.fetch_or(FLAG_ENABLED, SeqCst);
        assert_eq!(helper.state().flags.load(SeqCst) & FLAG_ENABLED, FLAG_ENABLED);
        let id1 = host.state().next_seq.fetch_add(1, SeqCst) + 1;
        let id2 = helper.state().next_seq.fetch_add(1, SeqCst) + 1;
        assert_eq!((id1, id2), (1, 2));
        host.state().cur_session.store(id1, SeqCst);
        assert!(shared_session_live(helper.state().cur_session.load(SeqCst), helper.state().ended_session.load(SeqCst), 0, false));
        // 两个进程各自写入独立取消槽位，互不覆盖
        host.state().store_cancel(false, id1);
        helper.state().store_cancel(true, id2);
        assert!(host.state().has_cancel(id2));
        assert!(helper.state().has_cancel(id1));
        helper.state().ended_session.store(id1, SeqCst);
        let _ = helper.state().cur_session.compare_exchange(id1, 0, SeqCst, SeqCst);
        assert!(!shared_session_live(host.state().cur_session.load(SeqCst), host.state().ended_session.load(SeqCst), 0, false));
        // ABI 版本或结构尺寸不匹配时拒绝映射
        host.state().abi_version.store(SHARED_ABI + 1, SeqCst);
        assert!(SharedBridge::open_named(&name).is_none());
        host.state().abi_version.store(SHARED_ABI, SeqCst);
        host.state().struct_size.store(size_of::<SharedAltTab>() as u64 + 8, SeqCst);
        assert!(SharedBridge::open_named(&name).is_none());
    }

    #[test]
    fn fullscreen_detection_distinguishes_games_and_maximized() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let exact = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let max_over = RECT { left: -8, top: -8, right: 1928, bottom: 1088 };
        let part = RECT { left: 100, top: 100, right: 1600, bottom: 900 };
        // 独占 D3D/Vulkan 全屏
        assert!(looks_fullscreen(true, false, false, true, false, true, part, mon));
        // 无边框全屏游戏/视频
        assert!(looks_fullscreen(false, false, true, false, false, false, exact, mon));
        // 浏览器/播放器 F11 全屏（可能带 zoomed，但无标题栏）
        assert!(looks_fullscreen(false, false, true, false, true, false, exact, mon));
        // 普通最大化窗口（即使因自动隐藏无占位外扩覆盖整屏，只要有标题栏就不是全屏）
        assert!(!looks_fullscreen(false, false, true, false, true, true, max_over, mon));
        // 桌面/开始菜单外壳窗口不算全屏
        assert!(!looks_fullscreen(false, true, true, false, false, false, exact, mon));
        // 隐藏、最小化、未铺满屏幕
        assert!(!looks_fullscreen(false, false, false, false, false, false, exact, mon));
        assert!(!looks_fullscreen(false, false, true, true, false, false, exact, mon));
        assert!(!looks_fullscreen(false, false, true, false, false, false, part, mon));
    }

    /// 真的按一下 Win 键，会影响当前桌面，只手动运行：cargo test live_tap -- --ignored
    #[test]
    #[ignore]
    fn live_tap() {
        unsafe {
            RegisterHotKey(None, 1, MOD_WIN | MOD_NOREPEAT, TAP.0 as u32).unwrap();
            set(true, false);
            assert_ne!(THREAD.load(SeqCst), 0);
            let hits = || {
                let (mut n, mut m) = (0, MSG::default());
                for _ in 0..60 {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { if m.message == WM_HOTKEY { n += 1; } }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                n
            };
            let before = GetForegroundWindow();
            crate::tasks::keys(&[VK_LWIN]);
            let one = hits();
            let front = GetForegroundWindow();
            // F24 没有对应的系统组合键
            crate::tasks::keys(&[VK_LWIN, VK_F24]);
            let combo = hits();
            let stuck = GetAsyncKeyState(VK_LWIN.0 as i32) < 0;
            set(false, false);
            let _ = UnregisterHotKey(None, 1);
            println!("前台 {before:?} -> {front:?} {}", crate::tasks::class_of(front));
            assert_eq!((one, combo, stuck), (1, 0, false));
            assert_eq!(before, front, "开始菜单仍然弹出了");
        }
    }
}
