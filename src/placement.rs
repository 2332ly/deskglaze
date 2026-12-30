//! 按应用记住普通窗口。只在首次发现新句柄时安排一次定位，拖动结束后仅更新记录。
use crate::app::{App, T_PLACEMENT};
use crate::{taskbar, tasks, view};
use std::collections::HashMap;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    Center,
    Remember(Option<Saved>),
}

/// 以显示器左上角为原点，允许调整屏幕的相对位置。
#[derive(Clone, Debug, PartialEq)]
pub struct Saved { monitor: String, x: i32, y: i32, w: i32, h: i32 }

impl Rule {
    pub fn mode(&self) -> u8 { match self { Self::Remember(_) => 1, Self::Center => 2 } }

    pub fn parse(s: &str) -> Option<(&str, Self)> {
        // 网页应用的归组键本身包含竖线。
        let (spec, key) = s.split_once('|')?;
        if key.is_empty() { return None; }
        let rule = match spec {
            "center" => Self::Center,
            "remember" => Self::Remember(None),
            _ => {
                let mut parts = spec.split(',');
                if parts.next()? != "remember" { return None; }
                let monitor = parts.next()?.to_owned();
                let mut number = || parts.next()?.parse::<i32>().ok().filter(|n| (-1_000_000..=1_000_000).contains(n));
                let (x, y, w, h) = (number()?, number()?, number()?, number()?);
                if w < 48 || h < 48 || parts.next().is_some() { return None; }
                Self::Remember(Some(Saved { monitor, x, y, w, h }))
            }
        };
        Some((key, rule))
    }

    pub fn encode(&self) -> String {
        match self {
            Self::Center => "center".into(),
            Self::Remember(None) => "remember".into(),
            Self::Remember(Some(s)) => format!("remember,{},{},{},{},{}", s.monitor, s.x, s.y, s.w, s.h),
        }
    }
}

struct Display { tag: String, mon: isize, screen: RECT, work: RECT, system: RECT }

impl Display {
    fn capture(&self, r: RECT) -> Saved {
        Saved { monitor: self.tag.clone(), x: r.left - self.screen.left, y: r.top - self.screen.top,
            w: r.right - r.left, h: r.bottom - r.top }
    }
}

fn target(screens: &[Display], here: usize, rule: &Rule, current: RECT, resize: bool) -> (usize, RECT) {
    let width = current.right - current.left;
    let height = current.bottom - current.top;
    let saved = match rule { Rule::Remember(s) => s.as_ref(), Rule::Center => None };
    if let Some(s) = saved {
        if let Some((i, d)) = screens.iter().enumerate().find(|(_, d)| d.tag == s.monitor) {
            let (left, top) = (d.screen.left + s.x, d.screen.top + s.y);
            let (w, h) = if resize { (s.w, s.h) } else { (width, height) };
            if left >= d.work.left && top >= d.work.top && left + w <= d.work.right && top + h <= d.work.bottom {
                return (i, RECT { left, top, right: left + w, bottom: top + h });
            }
        }
    }
    let a = screens[here].work;
    let (aw, ah) = (a.right - a.left, a.bottom - a.top);
    let (w, h) = if resize {
        (saved.map_or(width, |s| s.w).min(aw), saved.map_or(height, |s| s.h).min(ah))
    } else { (width, height) };
    // 不能调整大小的窗口过大时，优先露出标题栏右侧的关闭按钮。
    let left = if w > aw { a.right - w } else { a.left + (aw - w) / 2 };
    let top = a.top + (ah - h).max(0) / 2;
    (here, RECT { left, top, right: left + w, bottom: top + h })
}

#[derive(Default)]
pub struct Tracker {
    started: bool,
    // 托盘隐藏或切换虚拟桌面后，同一个窗口不能再居中。
    seen: HashMap<isize, (u32, String)>,
    pending: Vec<isize>,
}

impl Tracker {
    pub fn watching(&self, h: isize) -> bool { self.seen.contains_key(&h) }

    fn observe(&mut self, h: isize, pid: u32, key: &str, new: bool) {
        if self.seen.get(&h).is_some_and(|(p, k)| *p == pid && k == key) { return; }
        self.seen.insert(h, (pid, key.into()));
        if self.started && new { self.pending.push(h); }
    }
}

impl App {
    pub fn set_placement(&mut self, key: &str, mode: u8) {
        if key.is_empty() || key.contains(['\r', '\n']) || self.cfg.placement.get(key).map_or(0, Rule::mode) == mode { return; }
        match mode {
            1 => { self.cfg.placement.insert(key.into(), Rule::Remember(None)); }
            2 => { self.cfg.placement.insert(key.into(), Rule::Center); }
            _ => { self.cfg.placement.remove(key); }
        }
        self.track_placement(false);
        self.save_cfg();
    }

    pub fn track_placement(&mut self, new: bool) {
        let t = &mut self.placement;
        let rules = &self.cfg.placement;
        t.seen.retain(|h, (_, k)| rules.contains_key(k) && tasks::is_window(*h));
        t.pending.retain(|h| t.seen.contains_key(h));
        let before = t.pending.len();
        if !rules.is_empty() {
            for w in self.wins.iter().filter(|w| rules.contains_key(&w.key)) {
                let pid = taskbar::pid_of(tasks::hw(w.hwnd));
                if pid != 0 { t.observe(w.hwnd, pid, &w.key, new && !w.away); }
            }
        }
        t.started = true;
        if t.pending.len() != before || !new && !t.seen.is_empty() { self.timer(T_PLACEMENT, 300); }
    }

    pub fn place_windows(&mut self) {
        self.untimer(T_PLACEMENT);
        let pending = std::mem::take(&mut self.placement.pending);
        if self.placement.seen.is_empty() { return; }
        let mut displays = vec![];
        self.each(|a| {
            let Some(system) = view::work_of(a.mon) else { return };
            let screen = a.screen;
            let [l,t,r,b] = a.edges();
            let upper = t.max((a.cfg.bar_top() * a.scale).ceil() as i32);
            let work = RECT { left: system.left.max(screen.left + l), top: system.top.max(screen.top + upper),
                right: system.right.min(screen.right - r), bottom: system.bottom.min(screen.bottom - b) };
            if work.right - work.left >= 48 && work.bottom - work.top >= 48 {
                displays.push(Display { tag: view::tag(&a.id), mon: a.mon, screen, work, system });
            }
        });
        let mut changed = false;
        // 同一应用有多个普通窗口时只记最近使用的一个。
        let mut captured = std::collections::HashSet::new();
        for w in &self.wins {
            let Some(rule) = self.cfg.placement.get_mut(&w.key) else { continue };
            let opening = pending.contains(&w.hwnd);
            if !opening && (matches!(rule, Rule::Center) || captured.contains(&w.key)
                || self.mru.iter().find(|h| self.wins.iter().any(|i| i.key == w.key && i.hwnd == **h)).is_some_and(|h| *h != w.hwnd)) { continue; }
            let h = tasks::hw(w.hwnd);
            if !self.placement.seen.get(&w.hwnd).is_some_and(|(pid, key)| *key == w.key && *pid == taskbar::pid_of(h)) { continue; }
            if let Some(normal) = place(h, &displays, rule, opening) {
                captured.insert(&w.key);
                if let Rule::Remember(s) = rule {
                    if s.as_ref() != Some(&normal) { *s = Some(normal); changed = true; }
                }
            }
        }
        if !pending.is_empty() && self.cfg.placement.values().any(|m| m.mode() == 1) {
            // 有的应用在后台打开，不会触发前台窗口的位置事件。
            self.timer(T_PLACEMENT, 450);
        }
        if changed { self.save_cfg(); }
    }
}

fn place(h: HWND, screens: &[Display], rule: &Rule, opening: bool) -> Option<Saved> {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || IsHungAppWindow(h).as_bool()
            || tasks::cloaked(h) != 0 || GetWindow(h, GW_OWNER).is_ok() || tasks::class_of(h) == "#32770" { return None; }
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        let resize = style & WS_THICKFRAME.0 != 0;
        let mon = view::mon_of(h.0 as isize);
        let here = screens.iter().position(|d| d.mon == mon)?;
        let d = &screens[here];
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let zoomed = IsZoomed(h).as_bool();
        // 不移动全屏游戏、启动画面、最小化过渡帧。
        if r.right - r.left < 48 || r.bottom - r.top < 48
            || view::covers(r, d.screen, false) && (!zoomed || style & WS_CAPTION.0 == 0) { return None; }
        if !opening { return (!zoomed).then(|| d.capture(r)); }
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if zoomed {
            GetWindowPlacement(h, &mut placement).ok()?;
            let normal = placement.rcNormalPosition;
            if normal.right - normal.left < 48 || normal.bottom - normal.top < 48 { return None; }
            r = normal;
        }
        let (i, dest) = target(screens, here, rule, r, resize);
        let to = &screens[i];
        if zoomed {
            let (dx,dy) = (to.system.left - to.screen.left, to.system.top - to.screen.top);
            placement.rcNormalPosition = RECT { left: dest.left - dx, top: dest.top - dy, right: dest.right - dx, bottom: dest.bottom - dy };
            placement.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            placement.flags = WPF_ASYNCWINDOWPLACEMENT;
            SetWindowPlacement(h, &placement).ok()?;
        } else if dest != r {
            SetWindowPos(h, None, dest.left, dest.top, dest.right - dest.left, dest.bottom - dest.top,
                SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER).ok()?;
        }
        // 异步定位成功后由窗口位置事件记下应用最终接受的尺寸。
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen(left: i32) -> Display {
        let screen = RECT { left, top: 0, right: left + 1200, bottom: 900 };
        Display { tag: left.to_string(), mon: 1, work: RECT { top: 60, bottom: 860, ..screen }, system: screen, screen }
    }
    #[test]
    fn placement_restore_or_center() {
        let displays = [screen(0), screen(-1200)];
        let rect = RECT { left: -1150, top: 90, right: -350, bottom: 690 };
        let rule = Rule::Remember(Some(displays[1].capture(rect)));
        let cur = RECT { left: 0, top: 0, right: 380, bottom: 280 };
        assert_eq!(target(&displays, 0, &rule, cur, true), (1, rect));
        assert_eq!(target(&displays[..1], 0, &rule, cur, true).1, RECT { left: 200, top: 160, right: 1000, bottom: 760 });
        assert_eq!(target(&displays, 0, &Rule::Center, cur, true).1.top, 320);
        assert_eq!(target(&displays, 0, &rule, cur, false).1.right, -770);
        let big = RECT { right: 2200, bottom: 1200, ..cur };
        assert_eq!(target(&displays, 0, &Rule::Remember(None), big, true).1, displays[0].work);
    }
    #[test]
    fn placement_only_on_new_window() {
        let mut t = Tracker::default();
        t.observe(1, 42, "k", true);
        t.started = true;
        t.observe(1, 42, "k", true);
        assert!(t.pending.is_empty());
        t.observe(2, 45, "k", true);
        t.observe(2, 45, "k", true);
        assert_eq!(t.pending, [2]);
    }
    #[test]
    fn placement_config_roundtrip() {
        let c = crate::config::Config::parse("placement=remember,one,3,4,500,600|browser|profile\nplacement=center|a\nplacement=bad|b");
        assert_eq!(c.placement.len(), 2);
        assert_eq!(crate::config::Config::parse(&c.text()).placement, c.placement);
    }
}
