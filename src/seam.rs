//! 有些自绘标题栏的程序（如 125% 缩放下的 PyCharm）最大化后内容往下错了一像素，
//! 顶上露出一行系统标题栏的浅色底，紧贴着顶栏像一条白线。
//! 在这一行上盖一条自己的小窗口，里面用系统缩略图实时映出内容的第一行：不截屏，也不动别人的窗口。
use crate::tasks::hw;
use std::cell::{Cell, RefCell};
use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 露出来的最多几像素。真正的系统标题栏至少有二十多像素，不会误伤
const MOST: i32 = 2;

/// 要盖住的那一行，屏幕坐标。frame 是窗口看得见的范围，inner 是内容区
fn strip(frame: RECT, inner: RECT) -> Option<RECT> {
    let r = RECT { left: inner.left.max(frame.left), top: frame.top, right: inner.right.min(frame.right), bottom: inner.top };
    ((1..=MOST).contains(&(r.bottom - r.top)) && r.right > r.left && inner.bottom > inner.top).then_some(r)
}
fn gap_of(h: HWND) -> Option<RECT> {
    let (mut f, mut c, mut p) = (RECT::default(), RECT::default(), POINT::default());
    unsafe {
        if !IsZoomed(h).as_bool() || IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() { return None; }
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut _ as _, size_of::<RECT>() as u32).ok()?;
        GetClientRect(h, &mut c).ok()?;
        if !ClientToScreen(h, &mut p).as_bool() { return None; }
    }
    strip(f, RECT { left: p.x, top: p.y, right: p.x + c.right, bottom: p.y + c.bottom })
}
fn topmost(h: HWND) -> bool { unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 } }

/// 这块屏上最靠前的最大化窗口；再后面的都被它挡着
fn front(mon: isize) -> Option<HWND> {
    let mut h = unsafe { GetTopWindow(None) }.ok();
    while let Some(w) = h {
        let big = unsafe { IsZoomed(w).as_bool() && IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() };
        if big && crate::view::mon_of(w.0 as isize) == mon && crate::tasks::cloaked(w) == 0 { return Some(w); }
        h = unsafe { GetWindow(w, GW_HWNDNEXT) }.ok();
    }
    None
}

struct Seam { mon: isize, win: isize, hwnd: HWND, thumb: isize, at: RECT }
impl Drop for Seam {
    fn drop(&mut self) { unsafe { if self.thumb != 0 { let _ = DwmUnregisterThumbnail(self.thumb); } let _ = DestroyWindow(self.hwnd); } }
}
impl Seam {
    fn new(mon: isize, win: HWND) -> Result<Seam> {
        unsafe {
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
            let hwnd = CreateWindowExW(ex, crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 1, 1, None, None, None, None)?;
            let mut s = Seam { mon, win: win.0 as isize, hwnd, thumb: 0, at: RECT::default() };
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            let on: i32 = 1;
            for k in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] { let _ = DwmSetWindowAttribute(hwnd, k, &on as *const _ as _, 4); }
            s.thumb = DwmRegisterThumbnail(hwnd, win)?;
            Ok(s)
        }
    }
    /// 盖到 r 上，紧贴在目标窗口上方：挡在它前面的窗口也照样挡住这一条
    fn place(&mut self, r: RECT) -> Result<()> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        unsafe {
            if self.at != r {
                let row = RECT { left: 0, top: 0, right: w, bottom: h };
                DwmUpdateThumbnailProperties(self.thumb, &DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                    rcDestination: row, rcSource: row, opacity: 255, fVisible: true.into(), fSourceClientAreaOnly: true.into(),
                })?;
            }
            let prev = GetWindow(hw(self.win), GW_HWNDPREV).ok();
            if self.at == r && prev == Some(self.hwnd) { return Ok(()); }
            // 前一个是置顶窗口时不能跟在它后面，那样自己也会变成置顶
            let above = prev.filter(|p| *p != self.hwnd && !topmost(*p)).unwrap_or(HWND_TOP);
            SetWindowPos(self.hwnd, Some(above), r.left, r.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
        }
        self.at = r;
        Ok(())
    }
}

thread_local! {
    static MONS: RefCell<Vec<isize>> = const { RefCell::new(vec![]) };
    static SEAMS: RefCell<Vec<Seam>> = const { RefCell::new(vec![]) };
    /// 一直听着的：切换前台、最小化和还原
    static HOOKS: Cell<[isize; 2]> = const { Cell::new([0; 2]) };
    /// 只听前台窗口那个线程的位置变化：(线程, 钩子)
    static NEAR: Cell<(u32, isize)> = const { Cell::new((0, 0)) };
}

fn unhook(k: isize) { if k != 0 { unsafe { let _ = UnhookWinEvent(HWINEVENTHOOK(k as _)); } } }
fn hook(a: u32, b: u32, pid: u32, tid: u32) -> isize { unsafe { SetWinEventHook(a, b, None, Some(on_event), pid, tid, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) }.0 as isize }

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if h.0.is_null() || obj != 0 || child != 0 { return; }
    // 拖动窗口、移动控件时一秒来上百次，只管最大化着的和正盖着的
    if ev == EVENT_OBJECT_LOCATIONCHANGE && !unsafe { IsZoomed(h) }.as_bool() && !SEAMS.with(|s| s.try_borrow().is_ok_and(|s| s.iter().any(|s| s.win == h.0 as isize))) { return; }
    refresh();
}

/// 哪些屏需要：顶栏开着、在上面、没有全屏程序。都不需要时什么也不监听
pub fn sync(mons: Vec<isize>) {
    if cfg!(feature = "shot") { return; }
    let (on, k) = (!mons.is_empty(), HOOKS.get());
    MONS.set(mons);
    if on && k == [0; 2] {
        HOOKS.set([hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0, 0), hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, 0, 0)]);
    } else if !on && k != [0; 2] {
        for h in k { unhook(h); }
        HOOKS.set([0; 2]);
        unhook(NEAR.replace((0, 0)).1);
    }
    refresh();
}

/// 最大化没有专门的通知，靠前台窗口的位置变化发现
fn follow() {
    if HOOKS.get() == [0; 2] { return; }
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    if tid == 0 || pid == std::process::id() || tid == NEAR.get().0 { return; }
    unhook(NEAR.replace((tid, hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, pid, tid))).1);
}

fn refresh() {
    follow();
    let mons = MONS.with(|m| m.borrow().clone());
    // 建、挪窗口时系统可能又送来事件，正忙着就算了
    SEAMS.with(|s| {
        let Ok(mut v) = s.try_borrow_mut() else { return };
        v.retain(|s| mons.contains(&s.mon));
        for m in mons {
            let want = front(m).filter(|h| !topmost(*h)).and_then(|h| gap_of(h).map(|r| (h, r)));
            v.retain(|s| s.mon != m || want.is_some_and(|w| w.0 == hw(s.win)));
            let Some((h, r)) = want else { continue };
            let i = match v.iter().position(|s| s.mon == m) {
                Some(i) => i,
                None => { let Ok(s) = Seam::new(m, h) else { continue }; v.push(s); v.len() - 1 }
            };
            if v[i].place(r).is_err() { v.remove(i); }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    const fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT { RECT { left, top, right, bottom } }
    #[test]
    fn only_thin_strips() {
        let f = rc(0, 38, 2560, 1529);
        // PyCharm 125% 缩放的实测值
        assert_eq!(strip(f, rc(0, 39, 2560, 1529)), Some(rc(0, 38, 2560, 39)));
        // 内容顶到头的、有正常标题栏的都不用管
        assert_eq!(strip(f, rc(0, 38, 2560, 1529)), None);
        assert_eq!(strip(f, rc(0, 29, 2560, 1529)), None);
        assert_eq!(strip(f, rc(0, 69, 2560, 1529)), None);
        assert_eq!(strip(f, rc(0, 39, 0, 39)), None);
        // 副屏在左边，坐标是负的
        assert_eq!(strip(rc(-1920, 30, 0, 1023), rc(-1920, 31, 0, 1023)), Some(rc(-1920, 30, 0, 31)));
    }

    /// 真的建一个最大化的窗口（会在屏幕上闪一下），只动自己的窗口：cargo test live_seam -- --ignored --nocapture
    #[test] #[ignore]
    fn live_seam() {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::UI::HiDpi::*;
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
            // 照着 PyCharm：去掉系统标题栏，最大化时多留一像素；左半红右半绿
            unsafe extern "system" fn odd(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                unsafe {
                    if m == WM_NCCALCSIZE && w.0 != 0 {
                        let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
                        let (top, dpi) = (p.rgrc[0].top, GetDpiForWindow(h));
                        let r = DefWindowProcW(h, m, w, l);
                        let pad = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                        p.rgrc[0].top = top + if IsZoomed(h).as_bool() { pad + 1 } else { 0 };
                        return r;
                    }
                    if m == WM_PAINT {
                        let (mut ps, mut c) = (PAINTSTRUCT::default(), RECT::default());
                        let dc = BeginPaint(h, &mut ps);
                        let _ = GetClientRect(h, &mut c);
                        for (l, r, k) in [(0, c.right / 2, 0x2020C0), (c.right / 2, c.right, 0x20A020)] {
                            let b = CreateSolidBrush(COLORREF(k));
                            FillRect(dc, &RECT { left: l, right: r, ..c }, b);
                            let _ = DeleteObject(b.into());
                        }
                        let _ = EndPaint(h, &ps);
                        return LRESULT(0);
                    }
                    DefWindowProcW(h, m, w, l)
                }
            }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), lpszClassName: crate::GLASS_CLASS, ..Default::default() });
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(odd), lpszClassName: w!("DGSeamSrc"), ..Default::default() });
            let pump = |ms| { let e = std::time::Instant::now(); let mut m = MSG::default(); while e.elapsed().as_millis() < ms { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } std::thread::sleep(std::time::Duration::from_millis(5)); } };
            let src = CreateWindowExW(Default::default(), w!("DGSeamSrc"), w!("seam"), WS_OVERLAPPEDWINDOW, 300, 200, 600, 400, None, None, None, None).unwrap();
            let _ = ShowWindow(src, SW_SHOWMAXIMIZED);
            let _ = SetWindowPos(src, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
            pump(700);
            let r = gap_of(src).expect("没有露出一行");
            let mon = crate::view::mon_of(src.0 as isize);
            let px = |x, y| { let dc = GetDC(None); let c = GetPixel(dc, x, y).0; ReleaseDC(None, dc); c };
            let (a, b) = (r.left + (r.right - r.left) / 4, r.left + (r.right - r.left) * 3 / 4);
            println!("露出 {r:?}，盖之前 {:06X} {:06X}，内容 {:06X} {:06X}", px(a, r.top), px(b, r.top), px(a, r.bottom), px(b, r.bottom));
            sync(vec![mon]);
            pump(300);
            println!("盖之后 {:06X} {:06X}", px(a, r.top), px(b, r.top));
            assert_eq!((px(a, r.top), px(b, r.top)), (0x2020C0, 0x20A020));
            let own = SEAMS.with(|s| s.borrow()[0].hwnd);
            assert!(!topmost(own) && GetWindow(src, GW_HWNDPREV).ok() == Some(own));
            // 鼠标穿过去，还是点到原来的窗口
            assert_eq!(WindowFromPoint(POINT { x: a, y: r.top }), src);
            // 还原后撤掉，不留在原处
            let _ = ShowWindow(src, SW_RESTORE);
            refresh();
            assert!(!IsWindow(Some(own)).as_bool());
            sync(vec![]);
            let _ = DestroyWindow(src);
        }
    }
}
