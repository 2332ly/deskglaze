//! 插件的图层：JS 插件用 desk.layer(名字, { x, y, w, h, draw, hit, level, glass, near }) 在屏幕任意位置放一块透明画布，之后只写要改的几项。
//! 主程序只管放在哪、画什么、把鼠标和周围的布局告诉插件；怎么动、动成什么样都由插件自己决定。
//! 坐标是主位那块屏的逻辑坐标，左上角是 0,0。画布上全透明的地方鼠标会穿过去。
//! level 写 'desktop' 就贴在桌面上，在所有窗口下面，适合小组件；glass 是毛玻璃底板的圆角，和 Dock 一样的材质。
//! near 写一个距离：鼠标离画布这么近时收到 type 为 near 的 layer 事件（带鼠标位置），走远了收到一次 far。
use crate::app::*;
use crate::canvas::{self, Op};
use crate::gfx::*;
use crate::popup;
use std::cell::Cell;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 一个插件最多几块
const MOST: usize = 16;
/// 多久看一次鼠标附近与顶栏/Dock/窗口布局（毫秒）
const LOOK: u32 = 120;
/// 窗口受击动画步进（毫秒）
const SHAKE_MS: u32 = 22;
const SHAKE_K: [f32; 5] = [1.0, -0.72, 0.44, -0.22, 0.0];
const RAMP_K: [f32; 5] = [0.35, 0.72, 0.96, 1.06, 1.0];

/// 被重度应用破坏挪动/挤缩前的原貌快照，关闭破坏或点击修复时一键还原
pub struct WinSnap {
    pub plug: String,
    pub orig: RECT,
    pub last: RECT,
    pub was_zoomed: bool,
    pub hits: u8,
}

/// 窗口受击微震（kind=0）或平滑撞飞/挤缩（kind=1）动画状态
pub struct WinAnim {
    hwnd: isize,
    from: RECT,
    to: RECT,
    last: RECT,
    kind: u8,
    amp: (f32, f32),
    step: usize,
    until: Instant,
}

/// 要改的几项；gone 是拿掉
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Put { pub name: String, pub x: Option<f32>, pub y: Option<f32>, pub w: Option<f32>, pub h: Option<f32>, pub draw: Option<Vec<Op>>, pub hit: Option<bool>, /** 贴着桌面 */ pub deep: Option<bool>, /** 毛玻璃底板的圆角，负数是不要 */ pub glass: Option<f32>, /** 鼠标离多近时告诉插件，0 是不用 */ pub near: Option<f32>, pub gone: bool }
impl Put {
    /// 界面还没来得及处理时，后来的盖在前面的上；有一方是拿掉就不能合并
    pub fn join(&mut self, n: &mut Put) -> bool {
        if self.name != n.name || self.gone || n.gone { return false; }
        macro_rules! over { ($($k:ident)*) => { $(if n.$k.is_some() { self.$k = n.$k.take(); })* } }
        over!(x y w h draw hit deep glass near);
        true
    }
}

pub struct Layer {
    plug: String, pub name: String, pub surf: Surface, pub at: (f32, f32), size: (f32, f32), draw: Vec<Op>, hit: bool, deep: bool, glass: Option<f32>, near: f32,
    /// 上次告诉插件的鼠标位置，不在附近时为空
    met: Option<(f32, f32)>,
    /// 要重画：内容变了，或者图片还没读好
    dirty: bool, down: bool, over: bool, moved: Instant, down_at: Instant,
}
impl Layer {
    /// 样子变了就换一个窗口：穿透、玻璃都是建窗口时定下的
    fn window(g: &Gfx, scale: f32, hit: bool, deep: bool, glass: bool) -> Option<Surface> {
        let s = if glass { Surface::new(g, crate::SURF_CLASS, false, scale) } else { Surface::bare(crate::SURF_CLASS, false, scale) }.ok()?;
        if !hit { s.pass(); }
        if deep { s.sink(); }
        Some(s)
    }
    /// 窗口的高度；贴着桌面的不会盖在顶栏上
    fn high(&self, s: f32, tall: i32) -> i32 { ((self.size.1 * s).ceil() as i32).max(if self.deep { 0 } else { tall }) }
    fn renew(&mut self, g: &Gfx, scale: f32) { if let Some(s) = Self::window(g, scale, self.hit, self.deep, self.glass.is_some()) { (self.surf, self.dirty) = (s, true); } }
    fn new(g: &Gfx, plug: &str, name: &str, scale: f32) -> Option<Layer> {
        let now = Instant::now();
        Some(Layer { plug: plug.into(), name: name.into(), surf: Self::window(g, scale, true, false, false)?, at: (0.0, 0.0), size: (0.0, 0.0), draw: vec![], hit: true, deep: false, glass: None, near: 0.0, met: None, dirty: true, down: false, over: false, moved: now, down_at: now })
    }
}

/// 有的任务栏小工具（X-Battery）会避开盖在任务栏上的小窗，把它托管进顶栏时，灵动岛和图层一挡，它就挪开，
/// 我们再把它拉回原位，就会来回跳。它只认比任务栏高不出 16 像素的窗口，所以这时把我们的小窗都加高到超过这个数；
/// 多出来的部分全透明，看不见，鼠标也会穿过去
const TALLER: i32 = 24;
fn tall(slots: bool, bar: f32, scale: f32) -> i32 { if slots { (bar * scale).ceil() as i32 + TALLER } else { 0 } }

fn rect(x: f32, y: f32, w: f32, h: f32) -> String { format!("\"x\":{x:.0},\"y\":{y:.0},\"w\":{w:.0},\"h\":{h:.0}") }

impl App {
    /// 顶栏上的小窗至少要多高（物理像素），0 是不限
    pub fn slot_tall(&self) -> i32 { tall(self.cfg.tray_host && self.cfg.bar_on() && self.plugins.has_slots(), self.cfg.bar_h, self.scale) }
    /// 有插件要用图层时才定时看布局；都关了就收掉
    pub fn layer_sync(&mut self) {
        if self.plugins.layered() { self.timer(T_LAYER, LOOK); self.layer_tick(); } else { self.untimer(T_LAYER); self.layers.clear(); }
    }
    pub fn layer_tick(&mut self) {
        if self.away() { return self.home(|a| a.layer_tick()); }
        self.layer_clean();
        let (full, scale, tall) = (self.full, self.scale, self.slot_tall());
        // 换了缩放：窗口按新的比例重建
        for l in &mut self.layers {
            if l.surf.scale != scale { l.renew(&self.g, scale); }
            l.surf.follow();
            // 开关了插槽插件，或者顶栏换了高度
            if l.surf.shown.get() && l.surf.h != l.high(scale, tall) { l.dirty = true; }
            if full && l.surf.shown.get() { l.surf.show(false); l.dirty = true; }
        }
        let now = self.space();
        let wins = if self.plugins.wants_layout() { self.space_wins() } else { String::new() };
        self.plugins.space(&now, &wins);
        self.layer_near();
        self.layer_draw();
    }
    /// 关掉的、重新载入的插件，它的图层都收掉，同时还原它挪动过的窗口并释放旧图缓存
    fn layer_clean(&mut self) {
        let born = std::mem::take(&mut self.plugins.born);
        let before = self.layers.len();
        self.layers.retain(|l| !born.contains(&l.plug) && self.plugins.list.iter().any(|p| p.on && p.id == l.plug));
        let gone_plugs: Vec<String> = self.win_snaps.values()
            .filter(|s| born.contains(&s.plug) || !self.plugins.list.iter().any(|p| p.on && p.id == s.plug))
            .map(|s| s.plug.clone())
            .collect();
        for plug in gone_plugs { self.restore_hit_windows(Some(&plug)); }
        if (self.layers.len() < before || !born.is_empty()) && !matches!(self.pop, Some(crate::popup::Popup { kind: crate::popup::Kind::Panel(_), .. })) {
            let live = self.live_pics();
            self.icons.drop_pics(self.prefs.is_some(), &live);
            self.timer(T_TRIM, 5000);
        }
    }

    /// 周围的布局。看不见的不写：全屏、自动隐藏收起了的
    fn space(&self) -> String {
        let (s, q, c) = (self.scale, self.screen, &self.cfg);
        let (sw, sh) = ((q.right - q.left) as f32 / s, (q.bottom - q.top) as f32 / s);
        let mut o = format!("\"w\":{sw:.0},\"h\":{sh:.0},\"scale\":{s},\"hz\":{},\"full\":{},\"saver\":{},\"idle\":{}", self.hz, self.full, crate::sys::saver(), crate::sys::last_input().1 > 300_000);
        if self.full { return o; }
        if c.bar_on() && self.bar.hide < 0.02 {
            let a = self.bar_area();
            let y = if c.low() { sh - c.bar_gap - c.bar_h } else { c.bar_gap };
            // 有内容的几段：图标、文字、插件。空着的地方插件可以用
            let used = busy(self.bar.hits.iter().filter(|h| h.1 != crate::bar::Hit::Gap).map(|h| (h.0.x, h.0.x + h.0.w)).collect());
            let used: Vec<String> = used.iter().map(|(a, b)| format!("{{\"x\":{:.0},\"w\":{:.0}}}", a.floor(), (b - a).ceil())).collect();
            o += &format!(",\"bar\":{{{},\"low\":{},\"items\":[{}]}}", rect((a.left - q.left) as f32 / s, y, (a.right - a.left) as f32 / s, c.bar_h), c.low(), used.join(","));
        }
        if c.dock_on() && self.dock.risen() {
            let a = self.dock_area();
            // 底边的 Dock 用底板真正的上沿：占用的高度里还包含间隙
            let top = if c.dock_pos == 0 { (self.dock.surf.y - q.top) as f32 / s + self.dock.plate.y } else { (a.top - q.top) as f32 / s };
            o += &format!(",\"dock\":{{{},\"pos\":{}}}", rect((a.left - q.left) as f32 / s, top, (a.right - a.left) as f32 / s, (a.bottom - q.top) as f32 / s - top), c.dock_pos);
        }
        if let Some(i) = self.island.as_ref().filter(|i| i.visible()) {
            let (w, h) = i.size();
            o += &format!(",\"island\":{{{},\"open\":{}}}", rect((sw - w) / 2.0, (i.surf.y - q.top) as f32 / s, w, h), i.open || i.flash.is_some());
        }
        o
    }
    /// 看得见的窗口的位置，没有标题和程序名。去掉系统留的隐形边框；按真实屏幕从前到后（Z 序）排列，并过滤被前方单窗或多窗完全盖住的后台窗
    fn space_wins(&self) -> String {
        let (s, q) = (self.scale, self.screen);
        let z_rank = win_z_ranks();
        let mut ordered: Vec<(usize, isize, RECT)> = self.wins.iter().filter_map(|w| {
            let (h, mut r) = (crate::tasks::hw(w.hwnd), RECT::default());
            unsafe {
                if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || crate::tasks::cloaked(h) != 0 { return None; }
                if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).is_err() { GetWindowRect(h, &mut r).ok()?; }
            }
            if r.right <= q.left || r.left >= q.right || r.bottom <= q.top || r.top >= q.bottom || r.right <= r.left || r.bottom <= r.top { return None; }
            Some((z_rank.get(&w.hwnd).copied().unwrap_or(usize::MAX), w.hwnd, r))
        }).collect();
        ordered.sort_by_key(|(rank, hwnd, _)| (*rank, *hwnd));

        let mut front_rects: Vec<RECT> = Vec::with_capacity(ordered.len());
        let mut out: Vec<String> = Vec::with_capacity(ordered.len().min(64));
        for (_, hwnd, r) in ordered {
            if out.len() >= 64 { break; }
            if rect_covered_by_front(r, &front_rects) { continue; }
            front_rects.push(r);
            out.push(format!("{{\"id\":\"{:x}\",{}}}", hwnd, rect((r.left - q.left) as f32 / s, (r.top - q.top) as f32 / s, (r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s)));
        }
        out.join(",")
    }

    /// 插件改了图层
    pub fn layer_put(&mut self) {
        if self.away() { return self.home(|a| a.layer_put()); }
        self.layer_clean();
        let q = self.screen;
        let (sw, sh) = ((q.right - q.left) as f32 / self.scale, (q.bottom - q.top) as f32 / self.scale);
        for (plug, p) in std::mem::take(&mut self.plugins.puts) {
            let k = self.layers.iter().position(|l| l.plug == plug && l.name == p.name);
            if p.gone { if let Some(k) = k { self.layers.remove(k); } continue; }
            let k = match k {
                Some(k) => k,
                None => {
                    if self.layers.iter().filter(|l| l.plug == plug).count() >= MOST { continue; }
                    let Some(l) = Layer::new(&self.g, &plug, &p.name, self.scale) else { continue };
                    self.layers.push(l);
                    self.layers.len() - 1
                }
            };
            let l = &mut self.layers[k];
            let (at, size) = (l.at, l.size);
            l.at = (p.x.unwrap_or(at.0), p.y.unwrap_or(at.1));
            l.size = (p.w.unwrap_or(size.0).clamp(0.0, sw), p.h.unwrap_or(size.1).clamp(0.0, sh));
            let was = (l.hit, l.deep, l.glass);
            (l.hit, l.deep) = (p.hit.unwrap_or(l.hit), p.deep.unwrap_or(l.deep));
            if let Some(r) = p.glass { l.glass = Some(r).filter(|r| *r >= 0.0).map(|r| r.min(100.0)); }
            if (was.0, was.1, was.2.is_some()) != (l.hit, l.deep, l.glass.is_some()) { l.renew(&self.g, self.scale); }
            l.dirty |= was.2 != l.glass;
            l.near = p.near.unwrap_or(l.near).clamp(0.0, 4000.0);
            if let Some(d) = p.draw.filter(|d| *d != l.draw) { (l.draw, l.dirty) = (d, true); }
            l.dirty |= l.size != size;
            // 只是挪动就不重画
            if !l.dirty && l.at != at { let (x, y) = pos(q, self.scale, l.at); l.surf.shift(x, y); }
        }
        self.layer_draw();
    }
    /// 画布重建后全部重画
    pub fn layer_redraw(&mut self) { for l in &mut self.layers { l.dirty = true; } self.layer_draw(); }
    pub fn layer_draw(&mut self) {
        if self.full || !self.layers.iter().any(|l| l.dirty) { return; }
        let (s, q, tall) = (self.scale, self.screen, self.slot_tall());
        let mut v = std::mem::take(&mut self.layers);
        let mut newly_shown_top = Vec::new();
        for l in v.iter_mut().filter(|l| l.dirty) {
            if l.size.0 < 1.0 || l.size.1 < 1.0 || l.draw.is_empty() && l.glass.is_none() { if l.surf.shown.get() { l.surf.show(false); } l.dirty = false; continue; }
            let Some(p) = self.plugins.list.iter().find(|p| p.id == l.plug) else { continue };
            let pic = |f: &str, n: i32| crate::panel::pic_file(&p.id, &p.dir, f).and_then(|f| self.icons.pic(&f.to_string_lossy(), n));
            // 图片没读好就留着上一帧，读好了再画，不会闪
            let wait = Cell::new(false);
            for (f, n) in canvas::pics(&l.draw, 1.0, s) { if pic(f, n).is_none() { wait.set(true); } }
            if wait.get() && l.surf.shown.get() { continue; }
            let was_shown = l.surf.shown.get();
            let (x, y) = pos(q, s, l.at);
            l.surf.place(x, y, (l.size.0 * s).ceil() as i32, l.high(s, tall));
            let (full, look) = (R::new(0.0, 0.0, l.size.0, l.size.1), (self.cfg.style, self.cfg.alpha));
            let glass = l.glass.map(|r| r.min(full.w.min(full.h) / 2.0));
            if let Some(r) = glass {
                l.surf.liquid.set(look.0 == crate::config::LIQUID);
                l.surf.glass((look.0 < crate::config::CLEAR).then_some(full), r, self.cfg.blur);
            }
            l.surf.draw(&self.g, |g| { if let Some(r) = glass { g.plate(full, r, look); } canvas::draw(g, full, 1.0, s, &l.draw, pic); });
            if !was_shown && l.surf.shown.get() && !l.deep {
                newly_shown_top.push(crate::app::Obstruction::new(&l.surf));
            }
            l.dirty = wait.get();
        }
        self.layers = v;
        if !newly_shown_top.is_empty() { self.raise_sensors(newly_shown_top); }
    }
    /// 保持非桌面插件图层（如桌面宠物）位于刚提顶的顶栏/Dock 之上
    pub(crate) fn raise_top_layers(&self, chrome: &crate::gfx::Surface, raised: &mut Vec<crate::app::Obstruction>) {
        let cb = chrome.bounds();
        for l in &self.layers {
            if !l.deep && l.surf.shown.get() && crate::gfx::overlaps(cb, l.surf.bounds())
                && l.surf.coverage(l.surf.bounds(), |h, _| h == chrome.hwnd) == crate::gfx::Coverage::Covered
            {
                l.surf.raise();
                raised.push(crate::app::Obstruction::new(&l.surf));
            }
        }
    }
    /// 图层正在用的图片
    pub fn layer_pics(&self) -> Vec<String> {
        self.layers.iter().filter_map(|l| Some((l, self.plugins.list.iter().find(|p| p.id == l.plug)?)))
            .flat_map(|(l, p)| canvas::pics(&l.draw, 1.0, 1.0).filter_map(|(f, _)| crate::panel::pic_file(&p.id, &p.dir, f))).map(|f| f.to_string_lossy().into_owned()).collect()
    }
    /// 岛和图层正在用的图片，清理缓存时要留着
    pub fn live_pics(&mut self) -> Vec<String> { self.home(|a| { let mut v = a.isle_pics(); v.extend(a.layer_pics()); v }) }

    /// 鼠标到了要留意的图层附近：动了才说，走远了说一次；同时自愈跨进程截图/钩子导致的按下捕获残留
    fn layer_near(&mut self) {
        if self.layers.iter().any(|l| l.down) && !crate::dock::button_down() {
            let mut c = POINT::default();
            let _ = unsafe { GetCursorPos(&mut c) };
            let (x, y) = ((c.x - self.screen.left) as f32 / self.scale, (c.y - self.screen.top) as f32 / self.scale);
            let mut lost = Vec::new();
            for l in &mut self.layers {
                if l.down {
                    let cap_lost = unsafe { GetCapture() } != l.surf.hwnd;
                    let grace = if cap_lost { Duration::from_millis(80) } else { Duration::from_millis(220) };
                    if l.down_at.elapsed() >= grace {
                        l.down = false;
                        unsafe {
                            if GetCapture() == l.surf.hwnd { let _ = ReleaseCapture(); }
                        }
                        lost.push((l.plug.clone(), l.name.clone()));
                    }
                }
            }
            for (plug, name) in lost {
                self.plugins.layer_event(&plug, &format!("{{\"name\":{},\"type\":\"cancel\",\"x\":{x:.1},\"y\":{y:.1},\"button\":0}}", crate::live::quote(&name)));
            }
        }
        let mut c = POINT::default();
        if !self.layers.iter().any(|l| l.near > 0.0 || l.met.is_some()) || unsafe { GetCursorPos(&mut c) }.is_err() { return; }
        let m = in_rect(c, self.screen).then(|| ((c.x - self.screen.left) as f32 / self.scale, (c.y - self.screen.top) as f32 / self.scale));
        for l in &mut self.layers {
            // 按住拖拽期间不发出伪造的 far，松手或取消后再恢复邻近检测
            if l.down { continue; }
            let now = m.filter(|m| l.near > 0.0 && l.surf.shown.get() && gap(*m, l.at, l.size) <= l.near);
            if now == l.met { continue; }
            // 移到别的屏时只发一次 far，沿用上次在主位屏上的坐标。
            let Some((x, y)) = m.or(l.met) else { continue };
            l.met = now;
            let what = if now.is_some() { "near" } else { "far" };
            self.plugins.layer_event(&l.plug, &format!("{{\"name\":{},\"type\":\"{what}\",\"x\":{x:.0},\"y\":{y:.0}}}", crate::live::quote(&l.name)));
        }
    }
    /// 滚轮：delta 是格数，往上为正
    pub fn layer_wheel(&mut self, h: isize, d: i32) -> bool {
        let Some(l) = self.layers.iter().find(|l| l.surf.hwnd.0 as isize == h) else { return false };
        self.plugins.layer_event(&l.plug.clone(), &format!("{{\"name\":{},\"type\":\"wheel\",\"delta\":{}}}", crate::live::quote(&l.name), d as f32 / 120.0));
        true
    }
    /// 图层上的鼠标：按下之后一直跟到松开。不是图层返回假
    pub fn layer_mouse(&mut self, h: isize, what: &str, b: u8) -> bool {
        let Some(k) = self.layers.iter().position(|l| l.surf.hwnd.0 as isize == h) else { return false };
        let mut c = POINT::default();
        unsafe { let _ = GetCursorPos(&mut c); }
        let (x, y) = ((c.x - self.screen.left) as f32 / self.scale, (c.y - self.screen.top) as f32 / self.scale);
        let pace = (1000 / self.hz.max(60)).saturating_sub(1).clamp(3, 15) as u128;
        let l = &mut self.layers[k];
        let mut say = what;
        match what {
            "down" if b == 0 => { l.down = true; l.down_at = Instant::now(); l.moved = l.down_at; unsafe { SetCapture(l.surf.hwnd); } }
            "up" if b == 0 => { if !std::mem::take(&mut l.down) { return true; } unsafe { let _ = ReleaseCapture(); } }
            // 按着时被系统打断，也当作取消/松开
            "cancel" => {
                if !std::mem::take(&mut l.down) { return true; }
                unsafe { if GetCapture() == l.surf.hwnd { let _ = ReleaseCapture(); } }
                say = "cancel";
            }
            "leave" => {
                let stale = l.down && !crate::dock::button_down() && l.down_at.elapsed() >= if unsafe { GetCapture() } != l.surf.hwnd { Duration::from_millis(80) } else { Duration::from_millis(220) };
                if stale {
                    l.down = false;
                    l.over = false;
                    unsafe { if GetCapture() == l.surf.hwnd { let _ = ReleaseCapture(); } }
                    say = "cancel";
                } else if l.down || !std::mem::take(&mut l.over) {
                    return true;
                }
            }
            "move" => {
                let stale = l.down && !crate::dock::button_down() && l.down_at.elapsed() >= if unsafe { GetCapture() } != l.surf.hwnd { Duration::from_millis(80) } else { Duration::from_millis(220) };
                if stale {
                    l.down = false;
                    unsafe { if GetCapture() == l.surf.hwnd { let _ = ReleaseCapture(); } }
                    say = "cancel";
                } else if !std::mem::replace(&mut l.over, true) && !l.down {
                    say = "enter";
                }
                // 没按着时不必事事告诉插件；按着时跟随屏幕刷新率节流
                else if !l.down || l.moved.elapsed().as_millis() < pace {
                    return true;
                }
                l.moved = Instant::now();
            }
            _ => {}
        }
        let (plug, name) = (l.plug.clone(), l.name.clone());
        if what == "up" && b == 1 {
            if let Some(i) = self.plugins.list.iter().position(|p| p.id == plug) { let m = self.plugin_menu(i); self.toggle(popup::Kind::Menu(m), popup::At::Point(x, y)); }
        }
        self.plugins.layer_event(&plug, &format!("{{\"name\":{},\"type\":\"{say}\",\"x\":{x:.1},\"y\":{y:.1},\"button\":{b}}}", crate::live::quote(&name)));
        true
    }
    /// 安全校验目标窗口：绝不碰 DeskGlaze 自身、置顶窗（WS_EX_TOPMOST）、隐藏/最小化窗，且鼠标按键按下时不操作
    fn can_hit_window(&self, hwnd_isize: isize) -> Option<HWND> {
        if self.full || crate::dock::button_down() { return None; }
        if !self.wins.iter().any(|w| w.hwnd == hwnd_isize) { return None; }
        let h = crate::tasks::hw(hwnd_isize);
        if crate::taskbar::pid_of(h) == std::process::id() { return None; }
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || crate::tasks::cloaked(h) != 0 { return None; }
            if (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0 { return None; }
        }
        Some(h)
    }
    /// 一键复原某插件（或全部）撞歪/挤缩/震脱最大化的窗口；绝不改 Z-order 或强行弹窗
    pub fn restore_hit_windows(&mut self, plug: Option<&str>) {
        let targets: Vec<isize> = self.win_snaps.iter()
            .filter(|(_, s)| plug.is_none_or(|p| s.plug == p))
            .map(|(k, _)| *k)
            .collect();
        for hwnd_isize in targets {
            let Some(snap) = self.win_snaps.remove(&hwnd_isize) else { continue };
            self.shakes.retain(|a| a.hwnd != hwnd_isize);
            let h = crate::tasks::hw(hwnd_isize);
            let mut cur = RECT::default();
            unsafe {
                if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() { continue; }
                if (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0 { continue; }
                if GetWindowRect(h, &mut cur).is_err() { continue; }
                if snap.was_zoomed {
                    if !IsZoomed(h).as_bool() {
                        let _ = ShowWindowAsync(h, SW_MAXIMIZE);
                    }
                } else if !IsZoomed(h).as_bool() {
                    // 仅在窗口仍处于我们上次挪动的位置附近（未被人手动大幅拖走）时精确复原
                    let moved_by_user = (cur.left - snap.last.left).abs() > 80 || (cur.top - snap.last.top).abs() > 80;
                    if !moved_by_user {
                        let ow = (snap.orig.right - snap.orig.left).max(200);
                        let oh = (snap.orig.bottom - snap.orig.top).max(160);
                        let _ = SetWindowPos(h, None, snap.orig.left, snap.orig.top, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                    }
                }
            }
        }
        if !self.shakes.iter().any(|a| a.step < 5) { self.untimer(T_SHAKE); }
    }
    /// 可选高档位「重度应用破坏」：安全受控地撞歪、夹缩、震脱最大化或轰塌收进 Dock，全过程绝不改 Z-order 且可一键复原
    pub fn layer_win_hit(&mut self) {
        if self.away() { return self.home(|a| a.layer_win_hit()); }
        let items = std::mem::take(&mut self.plugins.win_hits);
        if items.is_empty() { return; }
        let now = Instant::now();
        let (s, q) = (self.scale, self.screen);
        let (sw, sh) = (q.right - q.left, q.bottom - q.top);
        let top_pad = if self.cfg.bar_on() && !self.cfg.low() { ((self.cfg.bar_gap + self.cfg.bar_h) * s).ceil() as i32 + 4 } else { 8 };
        let bot_pad = if self.cfg.bar_on() && self.cfg.low() { ((self.cfg.bar_gap + self.cfg.bar_h) * s).ceil() as i32 + 4 } else { 44 };

        for (plug, win_hex, mode, dx, dy) in items {
            if mode == "restore" {
                self.restore_hit_windows(Some(&plug));
                continue;
            }
            if self.full { continue; }
            let Ok(hwnd_val) = usize::from_str_radix(&win_hex, 16) else { continue };
            let hwnd_isize = hwnd_val as isize;
            let Some(h) = self.can_hit_window(hwnd_isize) else { continue };
            if self.shakes.iter().any(|a| a.hwnd == hwnd_isize && (a.step < 5 || now < a.until)) { continue; }

            let mut r = RECT::default();
            let (zoomed, style) = unsafe {
                if GetWindowRect(h, &mut r).is_err() { continue; }
                (IsZoomed(h).as_bool(), GetWindowLongW(h, GWL_STYLE) as u32)
            };
            // 跳过覆盖整屏的独占/无边框全屏窗（非标准最大化窗）
            if !zoomed && r.right - r.left >= sw - 4 && r.bottom - r.top >= sh - 4 { continue; }

            // 记录或同步快照（如果用户手动拖走过窗口，更新 orig 以尊重用户的新位置）
            let snap = self.win_snaps.entry(hwnd_isize).or_insert_with(|| WinSnap {
                plug: plug.clone(), orig: r, last: r, was_zoomed: zoomed, hits: 0,
            });
            if !zoomed && ((r.left - snap.last.left).abs() > 36 || (r.top - snap.last.top).abs() > 36) {
                snap.orig = r;
                snap.last = r;
                snap.was_zoomed = false;
            }
            snap.hits = snap.hits.saturating_add(1);
            let hits_now = snap.hits;

            // 1) 终结技 collapse：把窗口轰塌收进 Dock（6 秒冷却，且不在用户正在打字/点鼠标的瞬间触发）
            if mode == "collapse" {
                if now.duration_since(self.last_collapse) >= Duration::from_secs(6) && crate::sys::last_input().1 >= 350 {
                    self.last_collapse = now;
                    self.win_min(hwnd_isize);
                }
                continue;
            }

            // 2) 轻量微震 shake（仅限浮动窗，末步精确归位）
            if mode == "shake" {
                if zoomed { continue; }
                let (ax, ay) = (dx.clamp(-18.0, 18.0) * s, dy.clamp(-18.0, 18.0) * s);
                if ax.abs() < 1.0 && ay.abs() < 1.0 { continue; }
                self.shakes.retain(|a| a.hwnd != hwnd_isize);
                self.shakes.push(WinAnim { hwnd: hwnd_isize, from: r, to: r, last: r, kind: 0, amp: (ax, ay), step: 0, until: now + Duration::from_millis(240) });
                continue;
            }

            // 3) 挤压/啃缩窗口尺寸 squeeze（仅限可调大小 WS_THICKFRAME 的浮动窗）
            if mode == "squeeze" {
                if zoomed || (style & WS_THICKFRAME.0) == 0 { continue; }
                let min_w = (500.0 * s).round() as i32;
                let min_h = (360.0 * s).round() as i32;
                let (ww, wh) = (r.right - r.left, r.bottom - r.top);
                let mut to = r;
                let cut_x = (dx.abs().clamp(24.0, 48.0) * s).round() as i32;
                let cut_y = (dy.abs().clamp(20.0, 40.0) * s).round() as i32;
                if dx.abs() >= dy.abs() && ww > min_w + 12 {
                    let shrink = cut_x.min(ww - min_w);
                    if dx >= 0.0 { to.left += shrink; } else { to.right -= shrink; }
                } else if wh > min_h + 12 {
                    let shrink = cut_y.min(wh - min_h);
                    if dy >= 0.0 { to.top = (to.top + shrink).min(q.bottom - bot_pad - min_h); }
                    else { to.bottom -= shrink; }
                } else {
                    continue;
                }
                if to == r { continue; }
                self.shakes.retain(|a| a.hwnd != hwnd_isize);
                self.shakes.push(WinAnim { hwnd: hwnd_isize, from: r, to, last: r, kind: 1, amp: (0.0, 0.0), step: 0, until: now + Duration::from_millis(260) });
                continue;
            }

            // 4) 撞歪/引力牵引/震脱最大化（shove / pull / unmax）
            if zoomed {
                if mode == "pull" || (mode == "shove" && hits_now < 2) { continue; }
                // SW_SHOWNOACTIVATE (4) 解除最大化但不抢焦点、不改置顶！
                unsafe { let _ = ShowWindow(h, SW_SHOWNOACTIVATE); }
                let nw = ((sw as f32 * 0.84).round() as i32).max((560.0 * s).round() as i32);
                let nh = ((sh as f32 * 0.82).round() as i32).max((400.0 * s).round() as i32);
                let base_x = q.left + (sw - nw) / 2;
                let base_y = q.top + top_pad + ((sh - top_pad - bot_pad - nh).max(0)) / 2;
                let (ox, oy) = ((dx.clamp(-96.0, 96.0) * s).round() as i32, (dy.clamp(-72.0, 72.0) * s).round() as i32);
                let tx = (base_x + ox).clamp(q.left + 12, (q.right - nw - 12).max(q.left + 12));
                let ty = (base_y + oy).clamp(q.top + top_pad, (q.bottom - bot_pad - 96).max(q.top + top_pad));
                let from = RECT { left: base_x, top: base_y, right: base_x + nw, bottom: base_y + nh };
                let to = RECT { left: tx, top: ty, right: tx + nw, bottom: ty + nh };
                unsafe { let _ = SetWindowPos(h, None, from.left, from.top, nw, nh, SWP_NOZORDER | SWP_NOACTIVATE); }
                if let Some(sn) = self.win_snaps.get_mut(&hwnd_isize) { sn.last = from; }
                self.shakes.retain(|a| a.hwnd != hwnd_isize);
                self.shakes.push(WinAnim { hwnd: hwnd_isize, from, to, last: from, kind: 1, amp: (0.0, 0.0), step: 0, until: now + Duration::from_millis(320) });
                continue;
            }

            // 浮动窗真实物理推歪/滑移：严格限制在主屏可见范围内，绝不推丢出屏幕！
            let (ww, wh) = (r.right - r.left, r.bottom - r.top);
            let (px_dx, px_dy) = ((dx.clamp(-110.0, 110.0) * s).round() as i32, (dy.clamp(-90.0, 90.0) * s).round() as i32);
            if px_dx.abs() < 3 && px_dy.abs() < 3 { continue; }
            let min_x = q.left - (ww / 6).min((140.0 * s) as i32);
            let max_x = (q.right - ww + (ww / 6).min((140.0 * s) as i32)).max(min_x);
            let min_y = q.top + top_pad;
            let max_y = (q.bottom - bot_pad - (wh.min((220.0 * s) as i32))).max(min_y);
            let tx = (r.left + px_dx).clamp(min_x, max_x);
            let ty = (r.top + px_dy).clamp(min_y, max_y);
            let to = RECT { left: tx, top: ty, right: tx + ww, bottom: ty + wh };
            if to == r { continue; }
            self.shakes.retain(|a| a.hwnd != hwnd_isize);
            self.shakes.push(WinAnim { hwnd: hwnd_isize, from: r, to, last: r, kind: 1, amp: (0.0, 0.0), step: 0, until: now + Duration::from_millis(220) });
        }

        if self.shakes.iter().any(|a| a.step < 5) {
            self.timer(T_SHAKE, SHAKE_MS);
            self.shake_tick();
        }
    }
    pub fn shake_tick(&mut self) {
        if self.away() { return self.home(|a| a.shake_tick()); }
        let now = Instant::now();
        let mut active = false;
        let btn_down = crate::dock::button_down();
        for a in &mut self.shakes {
            if a.step >= 5 { continue; }
            if btn_down { a.step = 5; continue; }
            let h = crate::tasks::hw(a.hwnd);
            let mut r = RECT::default();
            let ok = unsafe {
                IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && !IsZoomed(h).as_bool()
                    && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) == 0
                    && GetWindowRect(h, &mut r).is_ok()
            };
            // 若期间用户手动拖走了窗口（偏离上次目标 > 24px），立刻停止并不覆盖用户位置
            if !ok || (r.left - a.last.left).abs() > 24 || (r.top - a.last.top).abs() > 24 {
                a.step = 5;
                continue;
            }
            let next = if a.kind == 0 {
                let k = SHAKE_K[a.step];
                let nx = a.from.left + (a.amp.0 * k).round() as i32;
                let ny = a.from.top + (a.amp.1 * k).round() as i32;
                RECT { left: nx, top: ny, right: nx + (a.from.right - a.from.left), bottom: ny + (a.from.bottom - a.from.top) }
            } else {
                let k = RAMP_K[a.step];
                let lerp = |u: i32, v: i32| u + ((v - u) as f32 * k).round() as i32;
                RECT { left: lerp(a.from.left, a.to.left), top: lerp(a.from.top, a.to.top), right: lerp(a.from.right, a.to.right), bottom: lerp(a.from.bottom, a.to.bottom) }
            };
            let resized = (next.right - next.left) != (a.from.right - a.from.left) || (next.bottom - next.top) != (a.from.bottom - a.from.top);
            let flags = if resized { SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS } else { SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS };
            unsafe {
                let _ = SetWindowPos(h, None, next.left, next.top, next.right - next.left, next.bottom - next.top, flags);
            }
            a.last = next;
            if let Some(sn) = self.win_snaps.get_mut(&a.hwnd) { sn.last = next; }
            a.step += 1;
            if a.step < 5 { active = true; }
            else { a.until = now + Duration::from_millis(200); }
        }
        self.shakes.retain(|a| a.step < 5 || now < a.until);
        if !active { self.untimer(T_SHAKE); }
    }
}
/// 遍历 Win32 顶层窗口链表，返回从最前（0）到最后的实时 Z 序排名
fn win_z_ranks() -> std::collections::HashMap<isize, usize> {
    let mut map = std::collections::HashMap::with_capacity(128);
    unsafe {
        let mut cur = GetTopWindow(None).unwrap_or_default();
        let mut rank = 0usize;
        while !cur.0.is_null() && rank < 2048 {
            if map.insert(cur.0 as isize, rank).is_none() {
                rank += 1;
            } else {
                break;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    map
}
/// 判断目标窗口矩形（向内缩 4px 忽略阴影/边框误差）是否已被前方窗口集合 front 的 2D 并集完全盖住
fn rect_covered_by_front(target: RECT, front: &[RECT]) -> bool {
    let inner = RECT {
        left: target.left + 4,
        top: target.top + 4,
        right: target.right - 4,
        bottom: target.bottom - 4,
    };
    if inner.right <= inner.left || inner.bottom <= inner.top { return true; }
    let mut pieces = vec![inner];
    for f in front {
        if pieces.is_empty() { return true; }
        let mut next = Vec::with_capacity(pieces.len() + 3);
        for p in pieces {
            if f.right <= p.left || f.left >= p.right || f.bottom <= p.top || f.top >= p.bottom {
                next.push(p);
                continue;
            }
            if f.top > p.top {
                next.push(RECT { left: p.left, top: p.top, right: p.right, bottom: f.top });
            }
            if f.bottom < p.bottom {
                next.push(RECT { left: p.left, top: f.bottom, right: p.right, bottom: p.bottom });
            }
            let mid_top = p.top.max(f.top);
            let mid_bot = p.bottom.min(f.bottom);
            if mid_bot > mid_top {
                if f.left > p.left {
                    next.push(RECT { left: p.left, top: mid_top, right: f.left, bottom: mid_bot });
                }
                if f.right < p.right {
                    next.push(RECT { left: f.right, top: mid_top, right: p.right, bottom: mid_bot });
                }
            }
        }
        next.retain(|q| q.right - q.left >= 12 && q.bottom - q.top >= 12);
        pieces = next;
        if pieces.len() > 128 { break; }
    }
    pieces.is_empty()
}
/// 点到矩形的距离，在里面是 0
fn gap(m: (f32, f32), at: (f32, f32), size: (f32, f32)) -> f32 { (at.0 - m.0).max(m.0 - at.0 - size.0).max(0.0).hypot((at.1 - m.1).max(m.1 - at.1 - size.1).max(0.0)) }
/// 挨得很近的几段并成一段
fn busy(mut v: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    v.retain(|r| r.1 > r.0);
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().fold(vec![], |mut o: Vec<(f32, f32)>, r| { match o.last_mut() { Some(l) if r.0 <= l.1 + 12.0 => l.1 = l.1.max(r.1), _ => o.push(r) } o })
}
fn pos(q: RECT, s: f32, at: (f32, f32)) -> (i32, i32) { (q.left + (at.0 * s).round() as i32, q.top + (at.1 * s).round() as i32) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn home_monitor_bounds() {
        let r = RECT { left: -1920, top: -80, right: 0, bottom: 1000 };
        let inside = |x, y| in_rect(POINT { x, y }, r);
        assert!(inside(-1920, -80) && inside(-1, 999));
        assert!(!inside(-1921, 0) && !inside(0, 0));
        assert!(!inside(-1, -81) && !inside(-1, 1000));
    }
    #[test]
    fn taller_than_bar() {
        // 任务栏小工具按「高出任务栏 16 像素以上」来忽略窗口，各种缩放下都要超过
        for s in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] { for bar in [24.0f32, 30.0, 33.0, 48.0] { assert!(tall(true, bar, s) > (bar * s).round() as i32 + 17); } }
        assert_eq!(tall(false, 30.0, 1.5), 0);
    }
    #[test]
    fn gaps() {
        assert_eq!(busy(vec![(100.0, 130.0), (0.0, 20.0), (25.0, 60.0), (30.0, 40.0), (70.0, 70.0)]), [(0.0, 60.0), (100.0, 130.0)]);
        assert_eq!((gap((5.0, 5.0), (0.0, 0.0), (10.0, 10.0)), gap((13.0, 14.0), (0.0, 0.0), (10.0, 10.0))), (0.0, 5.0));
    }
    #[test]
    fn joins() {
        let mut a = Put { name: "a".into(), x: Some(1.0), y: Some(2.0), ..Default::default() };
        assert!(a.join(&mut Put { name: "a".into(), x: Some(5.0), hit: Some(false), ..Default::default() }));
        assert_eq!((a.x, a.y, a.hit), (Some(5.0), Some(2.0), Some(false)));
        // 别的图层、拿掉的不合并
        assert!(!a.join(&mut Put { name: "b".into(), ..Default::default() }) && !a.join(&mut Put { name: "a".into(), gone: true, ..Default::default() }));
    }
    #[test]
    fn z_occlusion_single_and_union() {
        let rc = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let agy = rc(100, 325, 1820, 1080);
        let notepad = rc(648, 186, 1828, 786);
        let chrome_hidden = rc(150, 350, 1650, 1050);
        let wechat_union_hidden = rc(700, 220, 1600, 820);
        let thin_sliver = rc(95, 325, 1820, 1080); // 仅左侧露出 5px（扣掉 4px 仅剩 1px < 12px）

        // 单窗完全覆盖后台窗
        assert!(rect_covered_by_front(chrome_hidden, &[agy]));
        // 前台窗未盖住的部分（记事本上方露出 139px）保留
        assert!(!rect_covered_by_front(notepad, &[agy]));
        // 二者叠加（Antigravity + Notepad 联合覆盖 WeChat）判定为完全遮挡
        assert!(rect_covered_by_front(wechat_union_hidden, &[agy, notepad]));
        // 两个左右并排前景窗联合覆盖后台窗
        assert!(rect_covered_by_front(rc(200, 150, 1700, 900), &[rc(0, 0, 965, 1080), rc(955, 0, 1920, 1080)]));
        // 极细边框缝隙忽略
        assert!(rect_covered_by_front(thin_sliver, &[agy]));
    }
}
