//! 管理员助手：普通权限的程序无权控制以管理员身份运行的窗口（UIPI），由一个很小的提权进程代劳。
//! 首次启用时经 UAC 确认一次，把自身复制到 Program Files 并登记计划任务，之后由任务直接启动。
//!
//! 安全约束，修改时务必保持：
//! - 任务只能指向 Program Files 里的副本。指向用户可写的目录，等于让任何程序都能替换它来提权
//! - 任何程序都能给助手发消息，所以只接受下面几个固定的操作，不转发 WM_COMMAND 等任意消息
//! - 替主程序接管 Win 键时只处理「单按 Win」，补发的键是写死的，不把按键内容交给任何人
//! - 提权进程不写日志、不读配置、不信环境变量：这些都受普通权限的程序控制
use crate::config::log;
use crate::tasks::hw;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 原有消息的含义变了就改这个类名，避免和已安装的旧助手混用
const CLASS: PCWSTR = w!("DeskGlazeAdmin1");
/// 只是多了操作、或助手一侧的行为有变化时改这个（窗口标题）：旧助手照常用，不认识的操作它会忽略。
/// 助手不会自己更新，改了这里，老用户升级后才会收到提醒
const VER: PCWSTR = w!("7");
const WM_DO: u32 = WM_APP + 1;
const EXE: &str = "deskglaze-admin.exe";
const VER_FILE: &str = "ver.txt";
const T_ALTTAB_RETRY: usize = 1;
const T_ALTTAB_WATCH: usize = 2;
const MAX_QUERY_RETRIES: u32 = 10;
const MAX_WATCH_MISSES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op { Quit = 0, Min = 1, Max = 2, Restore = 3, Close = 4, /** 单按 Win 键由助手接管 */ Keys = 5, NoKeys = 6, /** 关掉 / 恢复系统给这个窗口的过渡动画 */ Calm = 7, Uncalm = 8, /** Alt+Tab 窗口切换由助手接管 */ AltTab = 9, NoAltTab = 10, /** 全屏窗口时 Alt+Tab 交还系统 */ AltTabSkipFull = 11, NoAltTabSkipFull = 12, /** 切换器关闭请求并按请求令牌回传结果 */ CloseAck = 13 }
impl Op {
    fn from(n: usize) -> Option<Op> { [Op::Quit, Op::Min, Op::Max, Op::Restore, Op::Close, Op::Keys, Op::NoKeys, Op::Calm, Op::Uncalm, Op::AltTab, Op::NoAltTab, Op::AltTabSkipFull, Op::NoAltTabSkipFull, Op::CloseAck].into_iter().find(|o| *o as usize == n) }
}

const OP_MASK: usize = 0xFFFF;
fn pack_do_wp(op: Op, req_id: u16) -> usize {
    (op as usize) | ((req_id as usize) << 16)
}
fn unpack_do_wp(wp: usize) -> (Option<Op>, u16) {
    (Op::from(wp & OP_MASK), ((wp >> 16) & 0xFFFF) as u16)
}

static ON: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
/// 要不要助手接管 Win 键
static KEYS: AtomicBool = AtomicBool::new(false);
/// 要不要助手接管 Alt+Tab
static ALTTAB: AtomicBool = AtomicBool::new(false);
/// 全屏应用在前台时要不要交还系统 Alt+Tab
static ALTTAB_SKIP_FULL: AtomicBool = AtomicBool::new(false);
/// 助手进程绑定的已验证主程序控制窗口句柄与 PID（用于反向核实 Alt+Tab 注册状态）
static MAIN_CTL: AtomicIsize = AtomicIsize::new(0);
static MAIN_PID: AtomicU32 = AtomicU32::new(0);
static MAIN_TRUSTED: AtomicBool = AtomicBool::new(false);
static ALTTAB_RETRIES: AtomicU32 = AtomicU32::new(0);
static WATCH_MISSES: AtomicU32 = AtomicU32::new(0);
static VER_CACHE: std::sync::Mutex<Option<(u64, std::time::SystemTime, u64, std::time::SystemTime, bool)>> = std::sync::Mutex::new(None);

fn find() -> Option<HWND> { unsafe { FindWindowW(CLASS, None).ok().filter(|h| !h.0.is_null()) } }
fn find_ver() -> Option<HWND> { unsafe { FindWindowW(CLASS, VER).ok().filter(|h| !h.0.is_null()) } }

fn format_ver_marker(version: &str, len: u64, sha: &str) -> String {
    format!("{version} {len} {sha}")
}

fn parse_ver_marker(content: &str) -> Option<(&str, u64, &str)> {
    let mut it = content.split_whitespace();
    let v = it.next()?;
    let len = it.next()?.parse::<u64>().ok()?;
    let sha = it.next()?;
    if it.next().is_some() || sha.len() != 64 { return None; }
    Some((v, len, sha))
}

/// 校验 Program Files 中 ver.txt 与同目录 deskglaze-admin.exe 的长度和 SHA-256 摘要，防降级覆盖遗留旧标记
fn installed_ver_ok() -> bool {
    let Some(dir) = folder() else { return false };
    let (ver_path, exe_path) = (dir.join(VER_FILE), dir.join(EXE));
    let (Ok(vm), Ok(em)) = (std::fs::metadata(&ver_path), std::fs::metadata(&exe_path)) else { return false };
    let (Ok(vt), Ok(et)) = (vm.modified(), em.modified()) else { return false };
    let (vlen, elen) = (vm.len(), em.len());
    if let Some((cvlen, cvt, celen, cet, ok)) = *VER_CACHE.lock().unwrap() {
        if (cvlen, cvt, celen, cet) == (vlen, vt, elen, et) {
            return ok;
        }
    }
    let ok = (|| {
        let txt = std::fs::read_to_string(&ver_path).ok()?;
        let (v, expected_len, expected_sha) = parse_ver_marker(&txt)?;
        if v != ver() || elen != expected_len { return Some(false); }
        let bytes = std::fs::read(&exe_path).ok()?;
        let digest = crate::store::sha(&bytes);
        Some(!digest.is_empty() && digest == expected_sha)
    })().unwrap_or(false);
    *VER_CACHE.lock().unwrap() = Some((vlen, vt, elen, et, ok));
    ok
}

/// 助手回报就绪时再次核实实际运行版本；发现旧协议立即受控退出并拒绝启用
pub fn verify_running_helper() -> bool {
    if find_ver().is_some() { return true; }
    if find().is_some() {
        ON.store(false, SeqCst);
        quit();
    }
    false
}

// ---------- 普通权限的主程序一侧 ----------

fn try_send_to_req(a: HWND, op: Op, req_id: u16, h: isize) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(crate::taskbar::pid_of(a));
        PostMessageW(Some(a), WM_DO, WPARAM(pack_do_wp(op, req_id)), LPARAM(h)).is_ok()
    }
}

/// 请助手操作窗口并返回投递是否成功；未启用或助手不在时返回 false
pub fn try_send(op: Op, h: isize) -> bool {
    if !ON.load(SeqCst) { return false; }
    let Some(a) = find() else { return false };
    try_send_to_req(a, op, 0, h)
}

/// 仅向当前 VER 协议一致的助手发送带请求令牌的操作；未启用或版本不匹配时返回 false
pub fn try_send_ver_req(op: Op, req_id: u16, h: isize) -> bool {
    if !ON.load(SeqCst) { return false; }
    let Some(a) = find_ver() else { return false };
    try_send_to_req(a, op, req_id, h)
}

/// 请助手操作窗口；未启用或助手不在时什么也不做
pub fn send(op: Op, h: isize) { let _ = try_send(op, h); }

/// 仅向与当前 VER 协议一致的助手发送消息，避免向旧助手开启不兼容的新行为
fn send_ver(op: Op, h: isize) {
    if !ON.load(SeqCst) { return; }
    let Some(a) = find_ver() else { return };
    let _ = try_send_to_req(a, op, 0, h);
}

/// 请助手关掉 / 恢复一个窗口的系统过渡动画，好播我们自己的。返回助手在不在、会不会
pub fn calm(h: isize, on: bool) -> bool {
    if !ON.load(SeqCst) || find_ver().is_none() { return false; }
    send_ver(if on { Op::Calm } else { Op::Uncalm }, h);
    true
}

/// 单按 Win 键打开应用面板：以管理员身份运行的窗口（很多游戏都是）在前台时，得由助手来接管
pub fn keys(on: bool) { if KEYS.swap(on, SeqCst) || on { keys_again(); } }
/// 助手刚启动，把要不要接管告诉它
pub fn keys_again() { send(if KEYS.load(SeqCst) { Op::Keys } else { Op::NoKeys }, 0); }

/// Alt+Tab 窗口切换：启用时仅通知当前版本助手；停用时同步等待确认，返回是否确认已停用（无助手视为已停用）
pub fn alt_tab(on: bool) -> bool {
    ALTTAB.store(on, SeqCst);
    if !on {
        if let Some(a) = find() {
            return unsafe {
                SendMessageTimeoutW(
                    a,
                    WM_DO,
                    WPARAM(Op::NoAltTab as usize),
                    LPARAM(crate::winkey::SHARED_ABI as isize),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    150,
                    None,
                ).0 != 0
            };
        }
        return true;
    }
    alt_tab_again();
    true
}
pub fn alt_tab_again() {
    if ALTTAB.load(SeqCst) {
        send_ver(Op::AltTab, 0);
    } else {
        send(Op::NoAltTab, 0);
    }
}
/// 全屏应用在前台时交还系统 Alt+Tab
pub fn alt_tab_skip_full(on: bool) { if ALTTAB_SKIP_FULL.swap(on, SeqCst) || on { alt_tab_skip_full_again(); } }
pub fn alt_tab_skip_full_again() { send_ver(if ALTTAB_SKIP_FULL.load(SeqCst) { Op::AltTabSkipFull } else { Op::NoAltTabSkipFull }, 0); }
pub fn ver() -> String { unsafe { VER.to_string() }.unwrap_or_default() }
/// 正在运行的助手版本不匹配，或已安装副本的协议版本标记与当前不符
pub fn stale() -> bool {
    (find().is_some() && find_ver().is_none()) || (installed() && !installed_ver_ok())
}
/// 助手升级并回报就绪后恢复主程序向助手发消息的开关
pub fn mark_on() { ON.store(true, SeqCst); }

/// 用「以管理员身份运行」单独提权了，资源管理器等仍是普通权限。UAC 关掉时大家权限一样，不算
pub fn raised() -> bool { elevation() == Some(TokenElevationTypeFull) }
/// 只有「管理员账户 + 未提权」才需要助手：已提权时用不上，标准账户提权后是另一个用户
pub fn useful() -> bool { elevation() == Some(TokenElevationTypeLimited) }
fn elevation() -> Option<TOKEN_ELEVATION_TYPE> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        let (mut k, mut n) = (TOKEN_ELEVATION_TYPE::default(), 0);
        let r = GetTokenInformation(t, TokenElevationType, Some(&mut k as *mut _ as _), size_of_val(&k) as u32, &mut n);
        let _ = CloseHandle(t);
        r.ok().map(|_| k)
    }
}

/// 启动助手，没装过就先请求安装。检测到旧协议版本助手时主动使其退出并拒绝自动启动，等待用户更新
pub fn start(ui: HWND) {
    if cfg!(feature = "shot") || !useful() { return; }
    if find().is_some() && find_ver().is_none() {
        quit();
    }
    if installed() && !installed_ver_ok() {
        log("检测到旧版管理员助手，已停止自动启动，请在设置中更新");
        ON.store(false, SeqCst);
        return;
    }
    ON.store(true, SeqCst);
    if BUSY.swap(true, SeqCst) { return; }
    let ui = ui.0 as isize;
    let r = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        let ok = run_task() || (elevate("--admin-install") && run_task());
        BUSY.store(false, SeqCst);
        if !ok {
            log("管理员助手未启用：安装被取消或失败");
            unsafe { let _ = PostMessageW(Some(hw(ui)), crate::WM_NOTE, WPARAM(crate::NOTE_ADMIN), LPARAM(0)); }
        } else if !ON.load(SeqCst) { quit(); }
    });
    if r.is_err() { BUSY.store(false, SeqCst); }
}
pub fn stop() {
    ON.store(false, SeqCst);
    quit();
}
fn quit() { if let Some(a) = find() { unsafe { let _ = PostMessageW(Some(a), WM_DO, WPARAM(Op::Quit as usize), LPARAM(0)); } } }

pub fn installed() -> bool { folder().is_some_and(|d| d.join(EXE).exists()) }

fn run_task() -> bool { installed() && installed_ver_ok() && task_name().is_some_and(|n| schtasks(&["/run", "/tn", &n])) }

/// 经 UAC 以管理员身份运行自己并等待结果
fn elevate(arg: &str) -> bool {
    let Ok(e) = std::env::current_exe() else { return false };
    let (e, a) = (HSTRING::from(e.as_os_str()), HSTRING::from(arg));
    unsafe {
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"), lpFile: PCWSTR(e.as_ptr()), lpParameters: PCWSTR(a.as_ptr()), nShow: SW_HIDE.0, ..Default::default()
        };
        if ShellExecuteExW(&mut i).is_err() || i.hProcess.is_invalid() { return false; }
        WaitForSingleObject(i.hProcess, INFINITE);
        let mut c = 1;
        let r = GetExitCodeProcess(i.hProcess, &mut c);
        let _ = CloseHandle(i.hProcess);
        r.is_ok() && c == 0
    }
}
pub fn remove() { elevate("--admin-uninstall"); }
/// 换成当前版本的助手。取消了也没关系，旧的还在
pub fn update() { if elevate("--admin-install") { run_task(); } }

// ---------- 路径与计划任务 ----------

/// 路径一律问系统要，不用环境变量
fn folder() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(|s| PathBuf::from(s).join("DeskGlaze"))
    }
}

fn schtasks(args: &[&str]) -> bool {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    if n == 0 || n > b.len() { return false; }
    let exe = PathBuf::from(String::from_utf16_lossy(&b[..n])).join("schtasks.exe");
    std::process::Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW.0).output().is_ok_and(|o| o.status.success())
}

pub fn user_sid() -> Option<String> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        // TOKEN_USER 需要按指针对齐
        let (mut b, mut n) = ([0usize; 32], 0);
        let r = GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr() as _), size_of_val(&b) as u32, &mut n);
        let _ = CloseHandle(t);
        r.ok()?;
        let mut s = PWSTR::null();
        ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s).ok()?;
        let v = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as _)));
        v
    }
}
/// 每个用户一个任务
fn task_name() -> Option<String> { user_sid().map(|s| format!("DeskGlaze Admin Helper {s}")) }

fn task_xml(sid: &str, exe: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // 默认设置会在用电池时不启动、三天后强制结束，都要改掉
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>DeskGlaze: control windows that run as administrator</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{exe}"</Command><Arguments>--admin-helper</Arguments></Exec></Actions>
</Task>
"#)
}

// ---------- 提权进程一侧 ----------

/// 处理提权进程的参数；不是则返回 None。必须在接触配置目录和日志之前调用
pub fn entry(arg: &str) -> Option<i32> {
    match arg {
        "--admin-install" => Some(install().is_none() as i32),
        "--admin-uninstall" => Some(uninstall().is_none() as i32),
        "--admin-helper" => { let _ = unsafe { serve() }; Some(0) }
        _ => None,
    }
}

/// 助手运行时文件被占用，先请它退出再重试
fn retry(mut f: impl FnMut() -> std::io::Result<()>) -> Option<()> {
    quit();
    for _ in 0..30 {
        if f().is_ok() { return Some(()); }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn install() -> Option<()> {
    let (dir, me) = (folder()?, std::env::current_exe().ok()?);
    std::fs::create_dir_all(&dir).ok()?;
    let exe = dir.join(EXE);
    retry(|| std::fs::copy(&me, &exe).map(|_| ()))?;
    let bytes = std::fs::read(&exe).ok()?;
    let digest = crate::store::sha(&bytes);
    if digest.is_empty() { return None; }
    std::fs::write(dir.join(VER_FILE), format_ver_marker(&ver(), bytes.len() as u64, &digest)).ok()?;
    let xml = dir.join("task.xml");
    let b: Vec<u8> = task_xml(&user_sid()?, &exe.to_string_lossy()).encode_utf16().fold(vec![0xFF, 0xFE], |mut v, c| { v.extend(c.to_le_bytes()); v });
    std::fs::write(&xml, b).ok()?;
    let ok = schtasks(&["/create", "/f", "/tn", &task_name()?, "/xml", &xml.to_string_lossy()]);
    let _ = std::fs::remove_file(xml);
    ok.then_some(())
}

fn uninstall() -> Option<()> {
    let dir = folder()?;
    schtasks(&["/delete", "/f", "/tn", &task_name()?]);
    let exe = dir.join(EXE);
    if exe.exists() { retry(|| std::fs::remove_file(&exe))?; }
    let _ = std::fs::remove_file(dir.join(VER_FILE));
    // 只删空目录
    let _ = std::fs::remove_dir(dir);
    Some(())
}

/// 关掉了系统过渡的窗口，助手退出前全部恢复
static CALMED: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());
unsafe fn transitions(h: HWND, off: bool) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
    let v = windows::core::BOOL::from(off);
    let ok = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const _ as _, 4).is_ok();
    let mut c = CALMED.lock().unwrap();
    c.retain(|x| *x != h.0 as isize && IsWindow(Some(hw(*x))).as_bool());
    if off && ok { c.push(h.0 as isize); }
}
fn uncalm_all() { let v = CALMED.lock().unwrap().clone(); for h in v { unsafe { transitions(hw(h), false); } } }

unsafe fn notify_close_result(req_id: u16, ok: bool) {
    if req_id == 0 { return; }
    let m = MAIN_CTL.load(SeqCst);
    if m != 0 {
        let _ = PostMessageW(Some(hw(m)), crate::WM_CLOSE_DONE, WPARAM(req_id as usize), LPARAM(isize::from(ok)));
    }
}

unsafe fn act(op: Op, req_id: u16, h: HWND) {
    // 只操作可见的顶层窗口
    if !IsWindowVisible(h).as_bool() || GetAncestor(h, GA_ROOT) != h {
        if op == Op::CloseAck && req_id != 0 { notify_close_result(req_id, false); }
        return;
    }
    let c = match op {
        Op::Quit | Op::Keys | Op::NoKeys | Op::AltTab | Op::NoAltTab | Op::AltTabSkipFull | Op::NoAltTabSkipFull => return,
        Op::Calm | Op::Uncalm => return transitions(h, op == Op::Calm),
        Op::Min => SC_MINIMIZE,
        Op::Max => SC_MAXIMIZE,
        Op::Restore => SC_RESTORE,
        Op::Close | Op::CloseAck => SC_CLOSE,
    };
    let ok = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)).is_ok();
    if op == Op::CloseAck && req_id != 0 { notify_close_result(req_id, ok); }
    if op == Op::Restore { let _ = SetForegroundWindow(h); }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Query { Yes, No, Timeout }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelperAct { EnableAndWatch, DisableAndStop, FastRetry(u32), SlowRetry }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchAct { KeepWatching, DisableAndStop, BackoffToRetry }

fn alttab_query_step(q: Query, retries: u32) -> HelperAct {
    match q {
        Query::Yes => HelperAct::EnableAndWatch,
        Query::No => HelperAct::DisableAndStop,
        Query::Timeout => {
            if retries < MAX_QUERY_RETRIES {
                HelperAct::FastRetry(retries.saturating_add(1))
            } else {
                HelperAct::SlowRetry
            }
        }
    }
}

fn alttab_watch_step(q: Query, misses: u32) -> (WatchAct, u32) {
    match q {
        Query::Yes => (WatchAct::KeepWatching, 0),
        Query::No => (WatchAct::DisableAndStop, 0),
        Query::Timeout => {
            let next = misses.saturating_add(1);
            if next >= MAX_WATCH_MISSES { (WatchAct::BackoffToRetry, 0) } else { (WatchAct::KeepWatching, next) }
        }
    }
}

unsafe fn token_user_sid(tok: HANDLE) -> Option<String> {
    let (mut b, mut n) = ([0usize; 32], 0);
    GetTokenInformation(tok, TokenUser, Some(b.as_mut_ptr() as _), size_of_val(&b) as u32, &mut n).ok()?;
    let mut s = PWSTR::null();
    ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s).ok()?;
    let v = s.to_string().ok();
    let _ = LocalFree(Some(HLOCAL(s.0 as _)));
    v
}

/// 仅通过内核进程对象与令牌验证身份（无路径重开 TOCTOU），并保持同协议版本小升级兼容
unsafe fn verify_main_process(proc: HANDLE, pid: u32, helper_sid: &str, helper_session: u32) -> bool {
    let mut sess = 0u32;
    if ProcessIdToSessionId(pid, &mut sess).is_err() || sess != helper_session { return false; }
    let mut tok = HANDLE::default();
    if OpenProcessToken(proc, TOKEN_QUERY, &mut tok).is_err() { return false; }
    let ok = (|| {
        if token_user_sid(tok).as_deref() != Some(helper_sid) { return false; }
        let (mut is_ac, mut n) = (0u32, 0u32);
        if GetTokenInformation(tok, TokenIsAppContainer, Some(&mut is_ac as *mut _ as _), size_of_val(&is_ac) as u32, &mut n).is_err() || is_ac != 0 {
            return false;
        }
        let mut label_buf = [0usize; 32];
        if GetTokenInformation(tok, TokenIntegrityLevel, Some(label_buf.as_mut_ptr() as _), size_of_val(&label_buf) as u32, &mut n).is_err() {
            return false;
        }
        let sid = (*(label_buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        if sid.0.is_null() { return false; }
        let cnt = *GetSidSubAuthorityCount(sid);
        if cnt == 0 { return false; }
        let rid = *GetSidSubAuthority(sid, (cnt - 1) as u32);
        rid >= SECURITY_MANDATORY_MEDIUM_RID as u32
    })();
    let _ = CloseHandle(tok);
    ok
}

unsafe fn find_trusted_main() -> Option<(HWND, u32, HANDLE)> {
    struct Search<'a> {
        helper_sid: &'a str,
        helper_session: u32,
        found: Option<(HWND, u32, HANDLE)>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let s = &mut *(lp.0 as *mut Search<'_>);
        if crate::tasks::class_of(h) != "DeskGlazeCtl" || crate::tasks::title_of(h) != "main" {
            return true.into();
        }
        let pid = crate::taskbar::pid_of(h);
        if pid == 0 { return true.into(); }
        let Ok(proc) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true.into();
        };
        if verify_main_process(proc, pid, s.helper_sid, s.helper_session) {
            s.found = Some((h, pid, proc));
            return false.into();
        }
        let _ = CloseHandle(proc);
        true.into()
    }
    let helper_sid = user_sid()?;
    let mut helper_session = 0u32;
    ProcessIdToSessionId(std::process::id(), &mut helper_session).ok()?;
    let mut search = Search { helper_sid: &helper_sid, helper_session, found: None };
    let _ = EnumWindows(Some(cb), LPARAM(&mut search as *mut _ as isize));
    search.found
}

/// 向已验证且持续绑定的主程序控制窗口发起带魔数的双向握手核实，区分明确关闭、超时与身份失效
unsafe fn main_wants_alttab() -> Query {
    if !MAIN_TRUSTED.load(SeqCst) { return Query::No; }
    let m = MAIN_CTL.load(SeqCst);
    let expected_pid = MAIN_PID.load(SeqCst);
    if m == 0 || expected_pid == 0 { return Query::No; }
    let target = hw(m);
    if !IsWindow(Some(target)).as_bool() || crate::taskbar::pid_of(target) != expected_pid || crate::tasks::class_of(target) != "DeskGlazeCtl" {
        return Query::No;
    }
    let mut ans: usize = 0;
    let ok = SendMessageTimeoutW(
        target,
        crate::WM_ALTTAB_QUERY,
        WPARAM(crate::ALTTAB_QUERY_MAGIC),
        LPARAM(crate::winkey::SHARED_ABI as isize),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        150,
        Some(&mut ans),
    ).0 != 0;
    if ok {
        if ans as isize == crate::ALTTAB_QUERY_ACK { Query::Yes } else { Query::No }
    } else if IsWindow(Some(target)).as_bool() && crate::taskbar::pid_of(target) == expected_pid {
        Query::Timeout
    } else {
        Query::No
    }
}

unsafe fn stop_alttab_helper(h: HWND) {
    ALTTAB_RETRIES.store(0, SeqCst);
    WATCH_MISSES.store(0, SeqCst);
    let _ = KillTimer(Some(h), T_ALTTAB_RETRY);
    let _ = KillTimer(Some(h), T_ALTTAB_WATCH);
    crate::winkey::set_alt_tab(false, true);
}

unsafe fn apply_alttab_query(h: HWND, retries: u32) {
    match alttab_query_step(main_wants_alttab(), retries) {
        HelperAct::EnableAndWatch => {
            ALTTAB_RETRIES.store(0, SeqCst);
            WATCH_MISSES.store(0, SeqCst);
            let _ = KillTimer(Some(h), T_ALTTAB_RETRY);
            SetTimer(Some(h), T_ALTTAB_WATCH, 1000, None);
            crate::winkey::set_alt_tab(true, true);
        }
        HelperAct::DisableAndStop => stop_alttab_helper(h),
        HelperAct::FastRetry(next) => {
            ALTTAB_RETRIES.store(next, SeqCst);
            WATCH_MISSES.store(0, SeqCst);
            let _ = KillTimer(Some(h), T_ALTTAB_WATCH);
            crate::winkey::set_alt_tab(false, true);
            SetTimer(Some(h), T_ALTTAB_RETRY, 300, None);
        }
        HelperAct::SlowRetry => {
            // 耗尽快速重试后保持安全放行，降为低频重查，避免主程序恢复后永久失效
            ALTTAB_RETRIES.store(MAX_QUERY_RETRIES, SeqCst);
            WATCH_MISSES.store(0, SeqCst);
            let _ = KillTimer(Some(h), T_ALTTAB_WATCH);
            crate::winkey::set_alt_tab(false, true);
            SetTimer(Some(h), T_ALTTAB_RETRY, 3000, None);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_TIMER {
        if wp.0 == T_ALTTAB_RETRY {
            apply_alttab_query(h, ALTTAB_RETRIES.load(SeqCst));
        } else if wp.0 == T_ALTTAB_WATCH {
            let (act, next_misses) = alttab_watch_step(main_wants_alttab(), WATCH_MISSES.load(SeqCst));
            WATCH_MISSES.store(next_misses, SeqCst);
            match act {
                WatchAct::KeepWatching => {}
                WatchAct::DisableAndStop => stop_alttab_helper(h),
                WatchAct::BackoffToRetry => {
                    let _ = KillTimer(Some(h), T_ALTTAB_WATCH);
                    crate::winkey::set_alt_tab(false, true);
                    ALTTAB_RETRIES.store(1, SeqCst);
                    SetTimer(Some(h), T_ALTTAB_RETRY, 300, None);
                }
            }
        }
        return LRESULT(0);
    }
    let (op, req_id) = unpack_do_wp(wp.0);
    match (m, op) {
        (WM_DO, Some(Op::Quit)) => PostQuitMessage(0),
        (WM_DO, Some(k @ (Op::Keys | Op::NoKeys))) => crate::winkey::set(k == Op::Keys, true),
        (WM_DO, Some(Op::AltTab)) => apply_alttab_query(h, 0),
        (WM_DO, Some(Op::NoAltTab)) => stop_alttab_helper(h),
        (WM_DO, Some(k @ (Op::AltTabSkipFull | Op::NoAltTabSkipFull))) => crate::winkey::set_alt_tab_skip_full(k == Op::AltTabSkipFull),
        (WM_DO, Some(op)) => act(op, req_id, hw(lp.0)),
        (WM_DO, None) => {}
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

/// 主程序退出时跟着退出
unsafe fn serve() -> windows::core::Result<()> {
    let Some((main, main_pid, main_proc)) = find_trusted_main() else { return Ok(()) };
    let p = main_proc.0 as isize;
    std::thread::spawn(move || {
        WaitForSingleObject(HANDLE(p as _), INFINITE);
        crate::winkey::stop();
        uncalm_all();
        std::process::exit(0);
    });
    MAIN_PID.store(main_pid, SeqCst);
    MAIN_CTL.store(main.0 as isize, SeqCst);
    MAIN_TRUSTED.store(true, SeqCst);
    crate::winkey::set_helper_mode(true);
    crate::winkey::attach_shared_helper(main_pid);
    crate::winkey::set_target(main);
    let hi: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi, lpszClassName: CLASS, ..Default::default() });
    let h = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, VER, WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None)?;
    ChangeWindowMessageFilterEx(h, WM_DO, MSGFLT_ALLOW, None)?;
    let _ = PostMessageW(Some(main), crate::WM_NOTE, WPARAM(crate::NOTE_HELPER), LPARAM(0));
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    crate::winkey::stop();
    uncalm_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ops() {
        for o in [Op::Quit, Op::Min, Op::Max, Op::Restore, Op::Close, Op::Keys, Op::NoKeys, Op::Calm, Op::Uncalm, Op::AltTab, Op::NoAltTab, Op::AltTabSkipFull, Op::NoAltTabSkipFull, Op::CloseAck] { assert_eq!(Op::from(o as usize), Some(o)); }
        // 加了操作就要改 VER，再改这里：不改的话老用户的助手一直是旧的，也没有提醒
        assert_eq!((Op::from(14), ver().as_str()), (None, "7"));
        assert_eq!(Op::from(usize::MAX), None);
    }
    #[test]
    fn do_wp_packs_op_and_req_id() {
        assert_eq!(unpack_do_wp(Op::Close as usize), (Some(Op::Close), 0));
        for req_id in [0u16, 1, 42, u16::MAX] {
            let packed = pack_do_wp(Op::CloseAck, req_id);
            assert_eq!(unpack_do_wp(packed), (Some(Op::CloseAck), req_id));
        }
        assert_eq!(unpack_do_wp(99 | (7 << 16)), (None, 7));
    }
    #[test]
    fn ver_marker_matches_protocol() {
        let sha = "a".repeat(64);
        let txt = format_ver_marker("7", 1234, &sha);
        assert_eq!(parse_ver_marker(&txt), Some(("7", 1234, sha.as_str())));
        assert_eq!(parse_ver_marker(&format!("{txt}\r\n")), Some(("7", 1234, sha.as_str())));
        assert_eq!(parse_ver_marker("7"), None);
        assert_eq!(parse_ver_marker("7 1234 short"), None);
        assert_eq!(parse_ver_marker(&format!("7 bad {sha}")), None);
        assert_eq!(parse_ver_marker(&format!("7 1234 {sha} extra")), None);
        assert_ne!(parse_ver_marker(&format!("6 1234 {sha}")).map(|x| x.0), Some("7"));
    }
    #[test]
    fn alttab_helper_state_machine() {
        assert_eq!(alttab_query_step(Query::Yes, 5), HelperAct::EnableAndWatch);
        assert_eq!(alttab_query_step(Query::No, 0), HelperAct::DisableAndStop);
        assert_eq!(alttab_query_step(Query::Timeout, 0), HelperAct::FastRetry(1));
        assert_eq!(alttab_query_step(Query::Timeout, MAX_QUERY_RETRIES - 1), HelperAct::FastRetry(MAX_QUERY_RETRIES));
        assert_eq!(alttab_query_step(Query::Timeout, MAX_QUERY_RETRIES), HelperAct::SlowRetry);
        assert_eq!(alttab_query_step(Query::Yes, MAX_QUERY_RETRIES), HelperAct::EnableAndWatch);

        assert_eq!(alttab_watch_step(Query::Yes, 2), (WatchAct::KeepWatching, 0));
        assert_eq!(alttab_watch_step(Query::No, 1), (WatchAct::DisableAndStop, 0));
        assert_eq!(alttab_watch_step(Query::Timeout, 0), (WatchAct::KeepWatching, 1));
        assert_eq!(alttab_watch_step(Query::Timeout, MAX_WATCH_MISSES - 1), (WatchAct::BackoffToRetry, 0));
    }
    #[test]
    fn task() {
        assert!(user_sid().unwrap().starts_with("S-1-"));
        assert!(folder().unwrap().is_absolute());
        let x = task_xml("S-1-5-21-1", r"C:\A & B\x.exe");
        assert!(x.contains(r#"<Command>"C:\A &amp; B\x.exe"</Command>"#) && x.contains("<UserId>S-1-5-21-1</UserId>"));
        // 供手动校验：DESKGLAZE_TASK_XML=路径
        if let Some(p) = std::env::var_os("DESKGLAZE_TASK_XML") { std::fs::write(p, task_xml(&user_sid().unwrap(), &folder().unwrap().join(EXE).to_string_lossy())).unwrap(); }
    }
}
