//! 自研 Alt+Tab 窗口切换器（含 DeskGlaze 设置窗口）。
//! 视觉复用 Kind::Preview 的毛玻璃/液态玻璃预览卡片网格，排序基于真实 MRU + Z 序。
use crate::app::*;
use crate::dock::flat;
use crate::gfx::*;
use crate::popup::{Act, At, Kind, Popup, M};
use crate::tasks;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicIsize, Ordering::SeqCst};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetForegroundWindow, GetWindow, IsIconic, PeekMessageW, GA_ROOT, GA_ROOTOWNER, GW_OWNER, MSG, PM_NOREMOVE, PM_REMOVE};

/// 当前开着的切换器窗口句柄，供 surf_proc 决定是否处理 WM_SYSKEYDOWN / WM_SYSKEYUP
pub static HWND_NOW: AtomicIsize = AtomicIsize::new(0);

const HEAD: f32 = 28.0;
const PAD: f32 = 8.0;
const OUT: f32 = 12.0;
const FOOT: f32 = 28.0;
const PENDING_POLL_MS: u32 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstStepAction { ShowNow, Delay, CommitNow }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenOutcome {
    #[default]
    Shown,
    Cancelled,
    DeferCommit,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingStepAct { StepAndKeepHidden, StepAndReveal }

/// 待显示/无界面快切会话收到同轮后续 Step 时，决定继续保持隐藏累计步进还是立即亮屏
pub fn pending_step_act(hidden_commit: bool, alt_held: bool) -> PendingStepAct {
    if hidden_commit || !alt_held { PendingStepAct::StepAndKeepHidden } else { PendingStepAct::StepAndReveal }
}

/// 首次按下 Alt+Tab 时的显示决策：离屏截图模式直接显示；Alt 已松开则直接切窗；否则按开关决定延迟或立即显示
pub fn first_step_action(shot_mode: bool, delay_on: bool, alt_held: bool) -> FirstStepAction {
    if shot_mode { FirstStepAction::ShowNow }
    else if !alt_held { FirstStepAction::CommitNow }
    else if delay_on { FirstStepAction::Delay }
    else { FirstStepAction::ShowNow }
}

/// 切换器独立的窗口归属过滤（不依赖 Dock 是否在该屏启用或列出任务图标）
pub fn switcher_lists_win(away: bool, win_mon: isize, view_mon: isize, wins_here: bool) -> bool {
    !away && (!wins_here || win_mon == view_mon)
}

/// 判断收到的 Alt+Tab 步进事件是否属于新的物理 Alt 周期
pub fn should_start_new_session(cur_sid: u64, incoming_sid: u64, is_new: bool) -> bool {
    incoming_sid != 0 && cur_sid != incoming_sid && (is_new || cur_sid != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseTarget { Pick(Entry), Close(Entry) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MousePress {
    pub button: u8,
    pub target: MouseTarget,
}

/// 在鼠标按下时锁定卡片/关闭按钮对应的真实条目身份，防止列表刷新重定向释放动作
pub fn resolve_mouse_press(b: u8, hit: Option<&Act>, items: &[Item]) -> Option<MousePress> {
    let target = match (b, hit) {
        (0, Some(Act::SwitchPick(i))) => MouseTarget::Pick(items.get(*i)?.entry),
        (0, Some(Act::SwitchClose(i))) => MouseTarget::Close(items.get(*i)?.entry),
        (2, Some(Act::SwitchPick(i) | Act::SwitchClose(i))) => MouseTarget::Close(items.get(*i)?.entry),
        _ => return None,
    };
    Some(MousePress { button: b, target })
}

/// 在鼠标释放时核实当前命中位置仍对应按下时的同一条目与动作类型
pub fn confirm_mouse_release(press: Option<MousePress>, b: u8, hit: Option<&Act>, items: &[Item]) -> Option<(MouseTarget, usize)> {
    let p = press?;
    if p.button != b { return None; }
    let idx = match (b, p.target, hit) {
        (0, MouseTarget::Pick(entry), Some(Act::SwitchPick(i))) if items.get(*i).map(|x| x.entry) == Some(entry) => *i,
        (0, MouseTarget::Close(entry), Some(Act::SwitchClose(i))) if items.get(*i).map(|x| x.entry) == Some(entry) => *i,
        (2, MouseTarget::Close(entry), Some(Act::SwitchPick(i) | Act::SwitchClose(i))) if items.get(*i).map(|x| x.entry) == Some(entry) => *i,
        _ => return None,
    };
    Some((p.target, idx))
}

/// 沿前台窗口及其 owner 链查找第一个可切换候选窗口身份（设置窗口或候选列表项）
pub fn resolve_fg_candidate(chain: &[isize], prefs_hwnd: Option<isize>, candidates: &[isize]) -> isize {
    for &h in chain {
        if h == 0 { continue; }
        if prefs_hwnd == Some(h) || candidates.contains(&h) {
            return h;
        }
    }
    0
}

fn fg_owner_chain(live_raw: HWND) -> Vec<isize> {
    let mut chain = Vec::with_capacity(6);
    if live_raw.0.is_null() { return chain; }
    let push = |v: &mut Vec<isize>, h: HWND| {
        let id = h.0 as isize;
        if id != 0 && !v.contains(&id) { v.push(id); }
    };
    push(&mut chain, live_raw);
    let root = unsafe { GetAncestor(live_raw, GA_ROOT) };
    push(&mut chain, root);
    let mut cur = if !root.0.is_null() { root } else { live_raw };
    for _ in 0..8 {
        let owner = unsafe { GetWindow(cur, GW_OWNER) }.unwrap_or_default();
        if owner.0.is_null() || owner == cur { break; }
        push(&mut chain, owner);
        let owner_root = unsafe { GetAncestor(owner, GA_ROOT) };
        push(&mut chain, owner_root);
        cur = if !owner_root.0.is_null() { owner_root } else { owner };
    }
    push(&mut chain, unsafe { GetAncestor(live_raw, GA_ROOTOWNER) });
    chain
}

/// 滚轮整行对齐滚动，防止半行越界覆盖底部标题与命中区
pub fn wheel_scroll_row(cur_scroll: f32, max_scroll: f32, row_step: f32, wheel_delta: i32) -> f32 {
    if max_scroll <= 0.0 || row_step <= 0.0 || wheel_delta == 0 {
        return cur_scroll.clamp(0.0, max_scroll.max(0.0));
    }
    let cur_row = (cur_scroll / row_step).round();
    let max_row = (max_scroll / row_step).ceil().max(0.0);
    let next_row = (cur_row - wheel_delta.signum() as f32).clamp(0.0, max_row);
    (next_row * row_step).clamp(0.0, max_scroll)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosingWin {
    pub req_id: u16,
    pub hwnd: isize,
    pub at: std::time::Instant,
}

/// 分配一个非零且未在当前在途列表中占用的关闭请求令牌
pub fn alloc_close_req_id(cur: &mut u16, active: &[ClosingWin]) -> u16 {
    for _ in 0..u16::MAX {
        *cur = cur.wrapping_add(1);
        if *cur == 0 { *cur = 1; }
        if !active.iter().any(|r| r.req_id == *cur) {
            return *cur;
        }
    }
    1
}

pub fn is_closing_hwnd(closing: &[ClosingWin], hwnd: isize) -> bool {
    closing.iter().any(|r| r.hwnd == hwnd)
}

/// 按精确 req_id 结算关闭请求：成功时才删除正式 MRU，失败时保持正式 MRU 原序不变
pub fn finish_close_req(closing: &mut Vec<ClosingWin>, mru: &mut Vec<isize>, req_id: u16, ok: bool) -> Option<ClosingWin> {
    if req_id == 0 { return None; }
    let pos = closing.iter().position(|r| r.req_id == req_id)?;
    let rec = closing.remove(pos);
    if ok {
        mru.retain(|x| *x != rec.hwnd);
    }
    Some(rec)
}

/// 清理已超时的在途关闭记录并返回过期列表，由调用方触发受控刷新校正
pub fn expire_closing_wins(closing: &mut Vec<ClosingWin>, max_age: std::time::Duration, now: std::time::Instant) -> Vec<ClosingWin> {
    let mut expired = Vec::new();
    let mut i = 0;
    while i < closing.len() {
        if now.saturating_duration_since(closing[i].at) >= max_age {
            expired.push(closing.remove(i));
        } else {
            i += 1;
        }
    }
    expired
}

/// 同步刷新时在保留当前选中项的前提下剔除已消失条目
pub fn sync_selection(items: &[Entry], prev_sel: Option<Entry>) -> usize {
    if items.is_empty() { return 0; }
    prev_sel.and_then(|e| items.iter().position(|x| *x == e)).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub card_w: f32,
    pub card_h: f32,
    pub gap: f32,
    pub max_cols: usize,
    pub max_rows: usize,
}

impl Default for Layout {
    fn default() -> Self {
        Self::from_opts(&crate::config::Opts::default(), 1920.0, 1080.0)
    }
}

impl Layout {
    /// 卡片宽度由配置决定，缩略图高度跟随屏幕宽高比（夹在 4:3..=16:9）自动计算，避免拉伸
    pub fn from_opts(o: &crate::config::Opts, sw: f32, sh: f32) -> Self {
        let card_w = o.switcher_w.clamp(140.0, 320.0);
        let aspect = if sw > 0.0 && sh > 0.0 {
            (sw / sh).clamp(4.0 / 3.0, 16.0 / 9.0)
        } else {
            16.0 / 10.0
        };
        let thumb_w = (card_w - 2.0 * PAD).max(60.0);
        let thumb_h = (thumb_w / aspect).round().max(60.0);
        let card_h = HEAD + thumb_h + PAD;
        Self {
            card_w,
            card_h,
            gap: o.switcher_gap.clamp(4.0, 24.0),
            max_cols: (o.switcher_cols.round() as usize).clamp(2, 8),
            max_rows: (o.switcher_rows.round() as usize).clamp(1, 6),
        }
    }
    pub fn thumb_h(&self) -> f32 {
        (self.card_h - HEAD - PAD).max(60.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry { Win(isize), Prefs }

#[derive(Clone, Debug)]
pub struct Item {
    pub entry: Entry,
    pub hwnd: isize,
    pub title: String,
    pub app: String,
    pub key: String,
    pub exe: String,
    pub aumid: String,
    pub iconic: bool,
}

#[derive(Debug, Default)]
pub struct State {
    pub items: Vec<Item>,
    pub sel: usize,
    pub cols: usize,
    pub mouse_origin: Option<(f32, f32)>,
    pub mouse_active: bool,
    pub hover_card: Option<usize>,
    pub hover_close: Option<usize>,
    pub pending_show: bool,
    pub hidden_commit: bool,
    pub pending_view: Option<usize>,
    pub session_id: u64,
    pub cancelled_sessions: RefCell<VecDeque<u64>>,
    pub completed_sessions: RefCell<VecDeque<u64>>,
    pub next_close_req: u16,
    pub closing_wins: Vec<ClosingWin>,
    pub mouse_press: Option<MousePress>,
    pub draw_failed: Cell<bool>,
    pub prev_fg: isize,
    pub open_outcome: Cell<OpenOutcome>,
    pub dirty_rects: RefCell<Option<Vec<R>>>,
    pub paint_clip: Cell<Option<R>>,
    pub want_hits: Cell<bool>,
    pub shot_bmps: RefCell<HashMap<isize, Option<ID2D1Bitmap>>>,
    pub icon_bmps: RefCell<HashMap<isize, ID2D1Bitmap>>,
}

impl State {
    pub fn clear_bitmaps(&self) {
        self.shot_bmps.borrow_mut().clear();
        self.icon_bmps.borrow_mut().clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub vis_rows: usize,
    pub w: f32,
    pub h: f32,
    pub view_h: f32,
    pub max_scroll: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavDir { Left, Right, Up, Down, Home, End }

/// 排序切换器条目：非最小化在前，最小化在后；组内按 (mru_rank, z_rank) 排；实际前台强置第 0 项。
pub fn order_entries(items: &mut Vec<(Entry, isize, bool)>, fg_id: Option<isize>, mru: &[isize], z_order: &[isize]) {
    let rank = |list: &[isize], h: isize| list.iter().position(|x| *x == h).unwrap_or(usize::MAX);
    items.sort_by_key(|x| (x.2, rank(mru, x.1), rank(z_order, x.1)));
    if let Some(fid) = fg_id {
        if let Some(pos) = items.iter().position(|x| x.1 == fid) {
            let it = items.remove(pos);
            items.insert(0, it);
        }
    }
}

/// 计算网格尺寸与滚动范围（按配置上限并受屏幕尺寸钳制）
pub fn grid_metrics(count: usize, sw: f32, sh: f32, lay: &Layout) -> Grid {
    if count == 0 {
        return Grid { cols: 1, rows: 0, vis_rows: 0, w: 320.0, h: 96.0, view_h: 44.0, max_scroll: 0.0 };
    }
    let avail_w = (sw - 48.0 - 2.0 * OUT).max(lay.card_w);
    let fit_cols = (((avail_w + lay.gap) / (lay.card_w + lay.gap)).floor() as usize).clamp(1, lay.max_cols);
    let cols = count.min(fit_cols).max(1);
    let rows = count.div_ceil(cols);
    let avail_h = (sh - 48.0 - 2.0 * OUT - FOOT).max(lay.card_h);
    let fit_rows = (((avail_h + lay.gap) / (lay.card_h + lay.gap)).floor() as usize).clamp(1, lay.max_rows);
    let vis_rows = rows.min(fit_rows).max(1);
    let grid_w = cols as f32 * lay.card_w + (cols - 1) as f32 * lay.gap;
    let total_h = rows as f32 * lay.card_h + (rows - 1) as f32 * lay.gap;
    let view_h = vis_rows as f32 * lay.card_h + (vis_rows - 1) as f32 * lay.gap;
    Grid {
        cols,
        rows,
        vis_rows,
        w: grid_w + 2.0 * OUT,
        h: view_h + 2.0 * OUT + FOOT,
        view_h,
        max_scroll: (total_h - view_h).max(0.0),
    }
}

/// 初始选中项：仅当第 0 项为当前可见前台窗口时正向 Alt+Tab 才跳过它选中第 1 项
pub fn initial_sel(len: usize, first_is_fg: bool, delta: isize) -> usize {
    if len <= 1 { 0 } else if delta >= 0 { usize::from(first_is_fg) } else { len - 1 }
}

/// 关闭某个卡片后重新计算键盘选中项下标（列表为空返回 None）
pub fn close_sel_after(sel: usize, closed: usize, len_before: usize) -> Option<usize> {
    let after = len_before.checked_sub(1)?;
    if after == 0 { return None; }
    let next = if closed < sel { sel - 1 } else { sel };
    Some(next.min(after - 1))
}

/// 二维网格键盘导航
pub fn nav_index(sel: usize, len: usize, cols: usize, dir: NavDir) -> usize {
    if len == 0 { return 0; }
    let cols = cols.max(1);
    let sel = sel.min(len - 1);
    match dir {
        NavDir::Left => (sel + len - 1) % len,
        NavDir::Right => (sel + 1) % len,
        NavDir::Home => 0,
        NavDir::End => len - 1,
        NavDir::Up => {
            if sel >= cols {
                sel - cols
            } else {
                let col = sel % cols;
                let last_row = (len - 1) / cols;
                let cand = last_row * cols + col;
                if cand < len { cand } else if last_row > 0 { (last_row - 1) * cols + col } else { sel }
            }
        }
        NavDir::Down => {
            if sel + cols < len { sel + cols } else { sel % cols }
        }
    }
}

/// 计算切换器鼠标移动后的悬停状态与是否需要重绘（对齐 Windows：永不修改键盘选中项 sel）
pub fn mouse_move_plan(
    origin: Option<(f32, f32)>,
    active: bool,
    m: (f32, f32),
    sel: usize,
    hover_card: Option<usize>,
    hover_close: Option<usize>,
    hit: Option<Act>,
    len: usize,
) -> (Option<(f32, f32)>, bool, Option<usize>, Option<usize>, bool) {
    let origin = origin.or(Some(m));
    let active = active || origin.is_some_and(|(ox, oy)| (m.0 - ox).hypot(m.1 - oy) > 4.0);
    let new_hover_card = if active {
        match hit {
            Some(Act::SwitchPick(i) | Act::SwitchClose(i)) if i < len => Some(i),
            _ => None,
        }
    } else {
        None
    };
    let new_hover_close = match hit {
        Some(Act::SwitchClose(i)) if i < len && (i == sel || Some(i) == new_hover_card) => Some(i),
        _ => None,
    };
    let need_redraw = new_hover_card != hover_card || new_hover_close != hover_close;
    (origin, active, new_hover_card, new_hover_close, need_redraw)
}

pub fn rects_overlap(a: R, b: R) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

/// 第 idx 张卡片在窗口逻辑坐标中的脏矩形（严格夹在 plate 内侧，不触及圆角描边与阴影）
pub fn card_rect(idx: usize, grid: &Grid, lay: &Layout, scroll: f32) -> Option<R> {
    if grid.cols == 0 || grid.view_h <= 0.0 { return None; }
    let row = idx / grid.cols;
    let col = idx % grid.cols;
    let cx = M + OUT + col as f32 * (lay.card_w + lay.gap);
    let cy = M + OUT + row as f32 * (lay.card_h + lay.gap) - scroll;
    let x0 = (cx - 1.0).max(M + OUT - 1.0);
    let y0 = (cy - 1.0).max(M + OUT - 1.0);
    let x1 = (cx + lay.card_w + 1.0).min(M + grid.w - OUT + 1.0);
    let y1 = (cy + lay.card_h + 1.0).min(M + OUT + grid.view_h + 1.0);
    (x1 > x0 && y1 > y0).then(|| R::new(x0, y0, x1 - x0, y1 - y0))
}

/// 底部标题栏在窗口逻辑坐标中的脏矩形（严格位于 plate 内侧）
pub fn footer_rect(grid: &Grid) -> R {
    let fy = M + OUT + grid.view_h + 6.0;
    R::new(M + OUT - 1.0, fy - 1.0, (grid.w - 2.0 * OUT + 2.0).max(0.0), 22.0)
}

/// 合并相交矩形或同一行的相邻卡片矩形（不把卡片与底部标题栏合并成整窗包围盒）
pub fn merge_dirty(rects: Vec<R>) -> Vec<R> {
    let mut out: Vec<R> = rects.into_iter().filter(|r| r.w > 0.0 && r.h > 0.0).collect();
    let should_merge = |a: R, b: R| -> bool {
        if rects_overlap(a, b) { return true; }
        let same_row = (a.y - b.y).abs() < 2.0 && (a.h - b.h).abs() < 2.0;
        if !same_row { return false; }
        let gap = (a.x - (b.x + b.w)).max(b.x - (a.x + a.w));
        gap <= 32.0
    };
    let union = |a: R, b: R| -> R {
        let x0 = a.x.min(b.x);
        let y0 = a.y.min(b.y);
        let x1 = (a.x + a.w).max(b.x + b.w);
        let y1 = (a.y + a.h).max(b.y + b.h);
        R::new(x0, y0, x1 - x0, y1 - y0)
    };
    loop {
        let mut merged = false;
        let mut i = 0;
        while i < out.len() {
            let mut j = i + 1;
            while j < out.len() {
                if should_merge(out[i], out[j]) {
                    out[i] = union(out[i], out[j]);
                    out.remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        if !merged { break; }
    }
    out
}

fn exe_stem(path: &str) -> String {
    let base = path.rsplit(['\\', '/']).next().unwrap_or(path);
    base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base).to_string()
}

impl App {
    pub fn switcher_open_view(&mut self) -> Option<Option<usize>> {
        self.home(|a| {
            if matches!(a.pop, Some(Popup { kind: Kind::Switcher, .. })) {
                Some(None)
            } else {
                a.rest.iter().position(|v| matches!(v.pop, Some(Popup { kind: Kind::Switcher, .. }))).map(Some)
            }
        })
    }

    fn switcher_collect(&self) -> (Vec<Item>, bool, isize) {
        let mut raw = Vec::new();
        let mut keys = Vec::new();
        for w in &self.wins {
            if !switcher_lists_win(w.away, w.mon, self.mon, self.cfg.wins_here) { continue; }
            if is_closing_hwnd(&self.switcher.closing_wins, w.hwnd) { continue; }
            let iconic = unsafe { IsIconic(tasks::hw(w.hwnd)) }.as_bool();
            let app = flat(&self.dock.items)
                .chain(&self.dock.others)
                .find(|i| i.key == w.key && !i.name.is_empty())
                .map(|i| i.name.clone())
                .unwrap_or_else(|| exe_stem(&w.exe));
            keys.push((Entry::Win(w.hwnd), w.hwnd, iconic));
            raw.push(Item {
                entry: Entry::Win(w.hwnd),
                hwnd: w.hwnd,
                title: w.title.clone(),
                app,
                key: w.key.clone(),
                exe: w.exe.clone(),
                aumid: w.aumid.clone(),
                iconic,
            });
        }
        let prefs_hwnd = self.prefs.as_ref().map(|p| p.surf.hwnd.0 as isize);
        if let Some(p) = &self.prefs {
            if self.rest.is_empty() || !self.cfg.wins_here || !self.away() {
                let ph = p.surf.hwnd.0 as isize;
                let iconic = p.min || !p.surf.shown.get();
                keys.push((Entry::Prefs, ph, iconic));
                raw.push(Item {
                    entry: Entry::Prefs,
                    hwnd: ph,
                    title: t!("dock.settings").to_string(),
                    app: "DeskGlaze".to_string(),
                    key: "deskglaze:settings".to_string(),
                    exe: String::new(),
                    aumid: String::new(),
                    iconic,
                });
            }
        }
        let live_raw = unsafe { GetForegroundWindow() };
        let chain = fg_owner_chain(live_raw);
        let raw_hwnds: Vec<isize> = raw.iter().map(|it| it.hwnd).collect();
        let live_fg = resolve_fg_candidate(&chain, prefs_hwnd, &raw_hwnds);
        let fg_id = if live_fg != 0 {
            Some(live_fg)
        } else if self.fg != 0 {
            Some(self.fg)
        } else {
            None
        };
        let prev_fg = if !live_raw.0.is_null() && live_raw.0 as isize != HWND_NOW.load(SeqCst) {
            live_raw.0 as isize
        } else {
            self.fg
        };
        order_entries(&mut keys, fg_id, &self.mru, &self.tasks.z_order);
        let items: Vec<Item> = keys.into_iter()
            .filter_map(|(entry, _, _)| raw.iter().find(|it| it.entry == entry).cloned())
            .collect();
        let first_is_fg = items.first().is_some_and(|it| !it.iconic && live_fg != 0 && it.hwnd == live_fg);
        (items, first_is_fg, prev_fg)
    }

    fn switcher_activate(&mut self, entry: Entry) {
        match entry {
            Entry::Prefs => self.home(|a| a.open_prefs()),
            Entry::Win(h) => self.home(|a| {
                if !tasks::is_window(h) { return; }
                a.win_show(h);
                // 仅在同步确认目标确实取得前台时更新 MRU，避免失败或异步路径污染排序
                if tasks::is_fg_for(h) {
                    a.touch_mru(h);
                }
            }),
        }
    }

    fn record_cancelled_session(&self, sid: u64) {
        if sid == 0 { return; }
        let mut q = self.switcher.cancelled_sessions.borrow_mut();
        if !q.contains(&sid) {
            if q.len() >= 16 { q.pop_front(); }
            q.push_back(sid);
        }
    }

    fn record_completed_session(&self, sid: u64) {
        if sid == 0 { return; }
        let mut q = self.switcher.completed_sessions.borrow_mut();
        if !q.contains(&sid) {
            if q.len() >= 16 { q.pop_front(); }
            q.push_back(sid);
        }
    }

    fn drain_alttab_cancels(&self) -> bool {
        let mut any_zero = false;
        let mut m = MSG::default();
        unsafe {
            while PeekMessageW(&mut m, Some(self.ctl), crate::WM_ALTTAB_CANCEL, crate::WM_ALTTAB_CANCEL, PM_REMOVE).as_bool() {
                let sid = m.lParam.0 as u64;
                if sid == 0 {
                    any_zero = true;
                } else {
                    self.record_cancelled_session(sid);
                }
            }
        }
        any_zero
    }

    pub(crate) fn switcher_session_cancelled(&self, sid: u64) -> bool {
        let any_zero = self.drain_alttab_cancels();
        if any_zero { return true; }
        sid != 0 && (self.switcher.cancelled_sessions.borrow().contains(&sid) || crate::winkey::is_session_cancelled(sid))
    }

    pub(crate) fn switcher_cancelled_pending(&self) -> bool {
        self.switcher_session_cancelled(self.switcher.session_id)
    }

    pub(crate) fn switcher_up_queued(&self, sid: u64) -> bool {
        let mut m = MSG::default();
        if !unsafe { PeekMessageW(&mut m, Some(self.ctl), crate::WM_ALTTAB_UP, crate::WM_ALTTAB_UP, PM_NOREMOVE) }.as_bool() {
            return false;
        }
        let queued = m.lParam.0 as u64;
        queued == 0 || queued == sid
    }

    fn switcher_queue_dirty(&self, cards: &[usize], footer: bool) {
        let len = self.switcher.items.len();
        let Some(p) = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Switcher)) else {
            *self.switcher.dirty_rects.borrow_mut() = None;
            return;
        };
        if len == 0 {
            *self.switcher.dirty_rects.borrow_mut() = None;
            return;
        }
        let (sw, sh) = (
            (self.screen.right - self.screen.left) as f32 / self.scale,
            (self.screen.bottom - self.screen.top) as f32 / self.scale,
        );
        let lay = Layout::from_opts(&self.cfg.o, sw, sh);
        let grid = grid_metrics(len, sw, sh, &lay);
        let mut seen = Vec::with_capacity(cards.len());
        let mut rects = Vec::with_capacity(cards.len() + usize::from(footer));
        for &idx in cards {
            if idx < len && !seen.contains(&idx) {
                seen.push(idx);
                if let Some(r) = card_rect(idx, &grid, &lay, p.scroll) {
                    rects.push(r);
                }
            }
        }
        if footer {
            rects.push(footer_rect(&grid));
        }
        let merged = merge_dirty(rects);
        *self.switcher.dirty_rects.borrow_mut() = (!merged.is_empty()).then_some(merged);
    }

    fn switcher_step_in_open(&mut self, delta: isize) {
        let n = self.switcher.items.len();
        if n > 0 {
            let old_sel = self.switcher.sel;
            let old_hc = self.switcher.hover_card;
            let old_hx = self.switcher.hover_close;
            self.switcher.sel = (self.switcher.sel as isize + delta).rem_euclid(n as isize) as usize;
            let new_sel = self.switcher.sel;
            self.switcher.mouse_active = false;
            self.switcher.hover_card = None;
            self.switcher.hover_close = None;
            let scrolled = self.switcher_ensure_visible();
            if !scrolled && (new_sel != old_sel || old_hc.is_some() || old_hx.is_some()) {
                let mut changed = vec![old_sel, new_sel];
                if let Some(i) = old_hc { changed.push(i); }
                if let Some(i) = old_hx { changed.push(i); }
                self.switcher_queue_dirty(&changed, new_sel != old_sel);
            } else {
                *self.switcher.dirty_rects.borrow_mut() = None;
            }
            self.draw_pop();
        }
    }

    pub fn switcher_step_session(&mut self, delta: isize, sid: u64, is_new: bool) {
        if sid != 0 && (self.switcher_session_cancelled(sid) || self.switcher.completed_sessions.borrow().contains(&sid)) {
            return;
        }
        let open_view = self.switcher_open_view();
        if open_view.is_some() || self.switcher.pending_show {
            if should_start_new_session(self.switcher.session_id, sid, is_new) {
                let old_sid = self.switcher.session_id;
                if old_sid != 0 && self.switcher_session_cancelled(old_sid) {
                    if self.switcher.pending_show {
                        self.switcher_clear_state();
                    } else if let Some(v) = open_view {
                        self.at_view(v, |a| a.switcher_cancel());
                    }
                } else if self.switcher.pending_show {
                    self.switcher_commit_pending();
                } else if let Some(v) = open_view {
                    self.at_view(v, |a| a.switcher_commit());
                }
            } else if let Some(view) = open_view {
                self.at_view(view, |a| a.switcher_step_in_open(delta));
                return;
            } else {
                if self.switcher_cancelled_pending() {
                    self.switcher_clear_state();
                    return;
                }
                let n = self.switcher.items.len();
                if n > 0 {
                    self.switcher.sel = (self.switcher.sel as isize + delta).rem_euclid(n as isize) as usize;
                }
                match pending_step_act(self.switcher.hidden_commit, crate::winkey::alt_still_down()) {
                    PendingStepAct::StepAndKeepHidden => {
                        self.switcher.hidden_commit = true;
                        self.untimer(T_SWITCH_SHOW);
                        self.timer(T_SWITCH, PENDING_POLL_MS);
                    }
                    PendingStepAct::StepAndReveal => self.switcher_reveal_pending(),
                }
                return;
            }
        }
        let fg = unsafe { GetForegroundWindow() };
        let to = if !fg.0.is_null() {
            let mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) }.0 as isize;
            self.view_on(mon)
        } else {
            self.mouse_view()
        };
        self.at_view(to, |a| {
            let (items, first_is_fg, prev_fg) = a.switcher_collect();
            let len = items.len();
            let (sw, sh) = (
                (a.screen.right - a.screen.left) as f32 / a.scale,
                (a.screen.bottom - a.screen.top) as f32 / a.scale,
            );
            let lay = Layout::from_opts(&a.cfg.o, sw, sh);
            let cols = grid_metrics(len, sw, sh, &lay).cols;
            let sel = initial_sel(len, first_is_fg, delta);
            let alt_held = crate::winkey::alt_still_down();
            match first_step_action(cfg!(feature = "shot"), a.cfg.switcher_delay_on, alt_held) {
                FirstStepAction::CommitNow => {
                    if sid == 0 {
                        if !a.switcher_session_cancelled(sid) {
                            if let Some(entry) = items.get(sel).map(|it| it.entry) {
                                a.switcher_activate(entry);
                            }
                        }
                    } else if !a.switcher_session_cancelled(sid) {
                        // 无界面快切缓冲态：先保留同轮候选与进度，等后续同轮 Step/Up 统一单次提交
                        let cancelled_sessions = std::mem::take(&mut a.switcher.cancelled_sessions);
                        let completed_sessions = std::mem::take(&mut a.switcher.completed_sessions);
                        let next_close_req = a.switcher.next_close_req;
                        let closing_wins = std::mem::take(&mut a.switcher.closing_wins);
                        a.switcher = State {
                            items,
                            sel,
                            cols,
                            pending_show: true,
                            hidden_commit: true,
                            pending_view: to,
                            session_id: sid,
                            cancelled_sessions,
                            completed_sessions,
                            next_close_req,
                            closing_wins,
                            prev_fg,
                            want_hits: Cell::new(true),
                            ..Default::default()
                        };
                        a.timer(T_SWITCH, PENDING_POLL_MS);
                    }
                }
                FirstStepAction::Delay => {
                    let delay_ms = (a.cfg.switcher_delay.round() as u32).clamp(50, 500);
                    let cancelled_sessions = std::mem::take(&mut a.switcher.cancelled_sessions);
                    let completed_sessions = std::mem::take(&mut a.switcher.completed_sessions);
                    let next_close_req = a.switcher.next_close_req;
                    let closing_wins = std::mem::take(&mut a.switcher.closing_wins);
                    a.switcher = State {
                        items,
                        sel,
                        cols,
                        pending_show: true,
                        hidden_commit: false,
                        pending_view: to,
                        session_id: sid,
                        cancelled_sessions,
                        completed_sessions,
                        next_close_req,
                        closing_wins,
                        prev_fg,
                        want_hits: Cell::new(true),
                        ..Default::default()
                    };
                    a.timer(T_SWITCH, PENDING_POLL_MS);
                    a.timer(T_SWITCH_SHOW, delay_ms);
                }
                FirstStepAction::ShowNow => {
                    let cancelled_sessions = std::mem::take(&mut a.switcher.cancelled_sessions);
                    let completed_sessions = std::mem::take(&mut a.switcher.completed_sessions);
                    let next_close_req = a.switcher.next_close_req;
                    let closing_wins = std::mem::take(&mut a.switcher.closing_wins);
                    a.switcher = State {
                        items,
                        sel,
                        cols,
                        session_id: sid,
                        cancelled_sessions,
                        completed_sessions,
                        next_close_req,
                        closing_wins,
                        prev_fg,
                        want_hits: Cell::new(true),
                        ..Default::default()
                    };
                    a.open(Kind::Switcher, At::Center);
                    a.switcher_cleanup_if_aborted();
                }
            }
        });
    }

    pub fn switcher_show_due(&mut self) {
        self.untimer(T_SWITCH_SHOW);
        if !self.switcher.pending_show || self.switcher.hidden_commit { return; }
        if self.switcher_cancelled_pending() {
            self.switcher_clear_state();
            return;
        }
        if !crate::winkey::alt_still_down() {
            self.switcher_commit_pending();
            return;
        }
        self.switcher_reveal_pending();
    }

    /// 离屏绘制完成前发现 Alt 已松开或 Up 已入队：保持隐藏，转入无界面缓冲等待排在 Up 前面的同轮 Step 消费完毕
    pub(crate) fn switcher_defer_commit_hidden(&mut self) {
        if let Some(p) = self.pop.take() {
            self.stash_switcher(p);
        }
        HWND_NOW.store(0, SeqCst);
        self.untimer(T_SWITCH_SHOW);
        self.switcher.pending_show = true;
        self.switcher.hidden_commit = true;
        self.switcher.pending_view = self.at;
        self.switcher.open_outcome.set(OpenOutcome::Shown);
        self.timer(T_SWITCH, PENDING_POLL_MS);
    }

    fn switcher_prune_dead(&mut self) -> bool {
        let prev_sel = self.switcher.items.get(self.switcher.sel).map(|it| it.entry);
        let prefs_alive = self.prefs.is_some();
        self.switcher.items.retain(|it| match it.entry {
            Entry::Win(h) => tasks::is_window(h),
            Entry::Prefs => prefs_alive,
        });
        if self.switcher.items.is_empty() {
            self.switcher.sel = 0;
            return false;
        }
        let entries: Vec<Entry> = self.switcher.items.iter().map(|it| it.entry).collect();
        self.switcher.sel = sync_selection(&entries, prev_sel);
        true
    }

    pub fn switcher_sync_pending(&mut self) {
        if !self.switcher.pending_show { return; }
        let rest_len = self.home(|a| a.rest.len());
        let to = self.switcher.pending_view.filter(|&i| i < rest_len);
        let prev_sel = self.switcher.items.get(self.switcher.sel).map(|it| it.entry);
        let (items, cols) = self.at_view(to, |a| {
            let (items, _, _) = a.switcher_collect();
            let (sw, sh) = (
                (a.screen.right - a.screen.left) as f32 / a.scale,
                (a.screen.bottom - a.screen.top) as f32 / a.scale,
            );
            let lay = Layout::from_opts(&a.cfg.o, sw, sh);
            let cols = grid_metrics(items.len(), sw, sh, &lay).cols;
            (items, cols)
        });
        if items.is_empty() {
            self.switcher_clear_state();
            return;
        }
        let entries: Vec<Entry> = items.iter().map(|it| it.entry).collect();
        self.switcher.sel = sync_selection(&entries, prev_sel);
        self.switcher.items = items;
        self.switcher.cols = cols;
    }

    fn switcher_cleanup_if_aborted(&mut self) {
        if self.switcher_open_view().is_none() && !self.switcher.pending_show && !self.switcher.items.is_empty() {
            self.switcher_clear_state();
        }
    }

    fn switcher_reveal_pending(&mut self) {
        self.untimer(T_SWITCH_SHOW);
        if !self.switcher.pending_show { return; }
        if self.switcher_cancelled_pending() {
            self.switcher_clear_state();
            return;
        }
        if !self.switcher_prune_dead() {
            self.switcher_clear_state();
            return;
        }
        self.switcher.pending_show = false;
        let rest_len = self.home(|a| a.rest.len());
        let to = self.switcher.pending_view.take().filter(|&i| i < rest_len);
        self.at_view(to, |a| {
            a.open(Kind::Switcher, At::Center);
        });
        self.switcher_cleanup_if_aborted();
    }

    fn switcher_commit_pending(&mut self) {
        self.record_completed_session(self.switcher.session_id);
        let cancelled = self.switcher_cancelled_pending();
        let prefs_alive = self.prefs.is_some();
        let picked = (!cancelled)
            .then(|| self.switcher.items.get(self.switcher.sel).map(|it| it.entry))
            .flatten()
            .filter(|&e| match e {
                Entry::Win(h) => tasks::is_window(h),
                Entry::Prefs => prefs_alive,
            });
        self.switcher_clear_state();
        if let Some(entry) = picked {
            self.switcher_activate(entry);
        }
    }

    pub(crate) fn switcher_handle_draw_failed(&mut self) {
        let prev_fg = self.switcher.prev_fg;
        let old = self.pop.take();
        self.switcher_cache = None;
        drop(old);
        HWND_NOW.store(0, SeqCst);
        self.untimer(T_SWITCH_SHOW);
        if self.switcher_cancelled_pending() {
            self.switcher_clear_state();
            if tasks::is_window(prev_fg) && !cfg!(feature = "shot") {
                unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(tasks::hw(prev_fg)); }
            }
            return;
        }
        if self.switcher.session_id != 0 {
            // 销毁不可信绘制资源后转入无界面累计提交路径，由统一终止逻辑记录完成状态并单次激活
            self.switcher.pending_show = true;
            self.switcher.hidden_commit = true;
            self.switcher.pending_view = self.at;
            self.switcher.draw_failed.set(false);
            self.switcher.open_outcome.set(OpenOutcome::Shown);
            self.timer(T_SWITCH, PENDING_POLL_MS);
            return;
        }
        let alt_down = crate::winkey::alt_still_down();
        let picked = (!alt_down)
            .then(|| self.switcher.items.get(self.switcher.sel).map(|it| it.entry))
            .flatten();
        self.switcher_clear_state();
        if let Some(entry) = picked {
            self.switcher_activate(entry);
        } else if tasks::is_window(prev_fg) && !cfg!(feature = "shot") {
            unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(tasks::hw(prev_fg)); }
        }
    }

    pub fn switcher_clear_state(&mut self) {
        HWND_NOW.store(0, SeqCst);
        self.untimer(T_SWITCH);
        self.untimer(T_SWITCH_SHOW);
        self.switcher.items.clear();
        self.switcher.sel = 0;
        self.switcher.mouse_origin = None;
        self.switcher.mouse_active = false;
        self.switcher.hover_card = None;
        self.switcher.hover_close = None;
        self.switcher.pending_show = false;
        self.switcher.hidden_commit = false;
        self.switcher.pending_view = None;
        self.switcher.session_id = 0;
        self.switcher.mouse_press = None;
        self.switcher.draw_failed.set(false);
        self.switcher.prev_fg = 0;
        self.switcher.open_outcome.set(OpenOutcome::Shown);
        *self.switcher.dirty_rects.borrow_mut() = None;
        self.switcher.paint_clip.set(None);
        self.switcher.want_hits.set(true);
        self.switcher.clear_bitmaps();
    }

    pub(crate) fn switcher_ensure_visible(&mut self) -> bool {
        let len = self.switcher.items.len();
        if len == 0 { return false; }
        let (sw, sh) = (
            (self.screen.right - self.screen.left) as f32 / self.scale,
            (self.screen.bottom - self.screen.top) as f32 / self.scale,
        );
        let lay = Layout::from_opts(&self.cfg.o, sw, sh);
        let grid = grid_metrics(len, sw, sh, &lay);
        self.switcher.cols = grid.cols;
        let row = self.switcher.sel.min(len - 1) / grid.cols;
        let row_top = row as f32 * (lay.card_h + lay.gap);
        let row_bot = row_top + lay.card_h;
        if let Some(p) = &mut self.pop {
            if matches!(p.kind, Kind::Switcher) {
                let was = p.scroll;
                if row_top < p.scroll {
                    p.scroll = row_top;
                } else if row_bot > p.scroll + grid.view_h {
                    p.scroll = (row_bot - grid.view_h).min(grid.max_scroll);
                }
                p.scroll = p.scroll.clamp(0.0, grid.max_scroll);
                return (p.scroll - was).abs() > 0.01;
            }
        }
        false
    }

    pub fn switcher_mouse_move(&mut self, m: (f32, f32)) {
        let len = self.switcher.items.len();
        let Some(p) = &mut self.pop else { return };
        p.mouse = m;
        let hit = p.hit_act();
        let old_hc = self.switcher.hover_card;
        let old_hx = self.switcher.hover_close;
        let (origin, active, hover_card, hover_close, redraw) = mouse_move_plan(
            self.switcher.mouse_origin,
            self.switcher.mouse_active,
            m,
            self.switcher.sel,
            old_hc,
            old_hx,
            hit,
            len,
        );
        self.switcher.mouse_origin = origin;
        self.switcher.mouse_active = active;
        self.switcher.hover_card = hover_card;
        self.switcher.hover_close = hover_close;
        if redraw {
            let mut changed = Vec::with_capacity(4);
            for idx in [old_hc, hover_card, old_hx, hover_close].into_iter().flatten() {
                changed.push(idx);
            }
            self.switcher_queue_dirty(&changed, false);
            self.draw_pop();
        }
    }

    pub fn switcher_mouse_leave(&mut self) {
        if let Some(p) = &mut self.pop { p.mouse = (-1.0, -1.0); }
        let old_hc = self.switcher.hover_card.take();
        let old_hx = self.switcher.hover_close.take();
        if old_hc.is_some() || old_hx.is_some() {
            let mut changed = Vec::with_capacity(2);
            if let Some(i) = old_hc { changed.push(i); }
            if let Some(i) = old_hx { changed.push(i); }
            self.switcher_queue_dirty(&changed, false);
            self.draw_pop();
        }
    }

    pub fn switcher_key(&mut self, k: u16) {
        let vk = VIRTUAL_KEY(k);
        let len = self.switcher.items.len();
        let cols = self.switcher.cols.max(1);
        match vk {
            VK_ESCAPE => self.switcher_cancel(),
            VK_RETURN => self.switcher_commit(),
            VK_DELETE if len > 0 => self.switcher_close_at(self.switcher.sel.min(len - 1)),
            VK_TAB => {
                let shift = unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } < 0;
                self.switcher_step_in_open(if shift { -1 } else { 1 });
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END if len > 0 => {
                let dir = match vk {
                    VK_LEFT => NavDir::Left,
                    VK_RIGHT => NavDir::Right,
                    VK_UP => NavDir::Up,
                    VK_DOWN => NavDir::Down,
                    VK_HOME => NavDir::Home,
                    _ => NavDir::End,
                };
                let old_sel = self.switcher.sel;
                let old_hc = self.switcher.hover_card;
                let old_hx = self.switcher.hover_close;
                self.switcher.sel = nav_index(self.switcher.sel, len, cols, dir);
                let new_sel = self.switcher.sel;
                self.switcher.mouse_active = false;
                self.switcher.hover_card = None;
                self.switcher.hover_close = None;
                let scrolled = self.switcher_ensure_visible();
                if !scrolled && (new_sel != old_sel || old_hc.is_some() || old_hx.is_some()) {
                    let mut changed = vec![old_sel, new_sel];
                    if let Some(i) = old_hc { changed.push(i); }
                    if let Some(i) = old_hx { changed.push(i); }
                    self.switcher_queue_dirty(&changed, new_sel != old_sel);
                } else {
                    *self.switcher.dirty_rects.borrow_mut() = None;
                }
                self.draw_pop();
            }
            _ => {}
        }
    }

    pub fn switcher_commit(&mut self) {
        if !matches!(self.pop, Some(Popup { kind: Kind::Switcher, .. })) { return; }
        self.record_completed_session(self.switcher.session_id);
        let picked = self.switcher.items.get(self.switcher.sel).map(|it| it.entry);
        let empty = picked.is_none();
        self.switcher_clear_state();
        self.close_pop_ex(empty);
        if let Some(entry) = picked {
            self.switcher_activate(entry);
        }
    }

    pub fn switcher_cancel(&mut self) {
        if !matches!(self.pop, Some(Popup { kind: Kind::Switcher, .. })) { return; }
        self.switcher_clear_state();
        self.close_pop();
    }

    pub fn switcher_wheel(&mut self, d: i32) {
        let len = self.switcher.items.len();
        if len == 0 { return; }
        let (sw, sh) = (
            (self.screen.right - self.screen.left) as f32 / self.scale,
            (self.screen.bottom - self.screen.top) as f32 / self.scale,
        );
        let lay = Layout::from_opts(&self.cfg.o, sw, sh);
        let grid = grid_metrics(len, sw, sh, &lay);
        let row_step = lay.card_h + lay.gap;
        let mut moved = false;
        if let Some(p) = &mut self.pop {
            if matches!(p.kind, Kind::Switcher) {
                let next = wheel_scroll_row(p.scroll, grid.max_scroll, row_step, d);
                if (next - p.scroll).abs() > 0.01 {
                    p.scroll = next;
                    moved = true;
                }
            }
        }
        if moved {
            *self.switcher.dirty_rects.borrow_mut() = None;
            self.draw_pop();
        }
    }

    pub fn switcher_commit_any(&mut self, sid: u64) {
        if sid != 0 {
            if !self.switcher.pending_show && self.switcher_open_view().is_none() { return; }
            if self.switcher.session_id != sid { return; }
            if self.switcher_session_cancelled(sid) {
                self.switcher_cancel_any(sid);
                return;
            }
        } else {
            if crate::winkey::alt_still_down() { return; }
            if self.switcher_cancelled_pending() {
                self.switcher_cancel_any(0);
                return;
            }
        }
        if self.switcher.pending_show {
            self.switcher_commit_pending();
            return;
        }
        if let Some(v) = self.switcher_open_view() {
            self.at_view(v, |a| a.switcher_commit());
        }
    }

    pub fn switcher_cancel_any(&mut self, sid: u64) {
        if sid != 0 {
            self.record_cancelled_session(sid);
            if self.switcher.session_id != sid { return; }
        }
        if self.switcher.pending_show {
            let prev_fg = self.switcher.prev_fg;
            let was_hidden = self.switcher.hidden_commit;
            self.switcher_clear_state();
            if was_hidden && tasks::is_window(prev_fg) && !cfg!(feature = "shot") {
                let fg = unsafe { GetForegroundWindow() };
                if fg.0.is_null() || crate::taskbar::pid_of(fg) == std::process::id() {
                    unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(tasks::hw(prev_fg)); }
                }
            }
            return;
        }
        if let Some(v) = self.switcher_open_view() {
            self.at_view(v, |a| a.switcher_cancel());
        }
    }

    pub fn switcher_poll_any(&mut self) {
        if self.switcher.pending_show || self.switcher_open_view().is_some() {
            if self.switcher_cancelled_pending() {
                self.switcher_cancel_any(0);
                return;
            }
            if !crate::winkey::alt_still_down() {
                self.switcher_commit_any(0);
            }
        } else {
            self.switcher_clear_state();
        }
    }

    pub fn switcher_sync_live(&mut self) {
        if !matches!(self.pop, Some(Popup { kind: Kind::Switcher, .. })) { return; }
        let prev_sel = self.switcher.items.get(self.switcher.sel).map(|it| it.entry);
        let prev_entries: Vec<(Entry, bool)> = self.switcher.items.iter().map(|it| (it.entry, it.iconic)).collect();
        let (items, _, prev_fg) = self.switcher_collect();
        let next_entries: Vec<(Entry, bool)> = items.iter().map(|it| (it.entry, it.iconic)).collect();
        if prev_entries == next_entries { return; }
        if items.is_empty() {
            self.switcher_cancel();
            return;
        }
        let entries: Vec<Entry> = items.iter().map(|it| it.entry).collect();
        let sel = sync_selection(&entries, prev_sel);
        self.switcher.items = items;
        self.switcher.sel = sel;
        if self.switcher.prev_fg == 0 { self.switcher.prev_fg = prev_fg; }
        self.switcher.hover_card = None;
        self.switcher.hover_close = None;
        *self.switcher.dirty_rects.borrow_mut() = None;
        let _ = self.switcher_ensure_visible();
        self.draw_pop();
    }

    pub fn switcher_close_at(&mut self, idx: usize) {
        let len_before = self.switcher.items.len();
        if idx >= len_before { return; }
        let entry = self.switcher.items[idx].entry;
        match entry {
            Entry::Prefs => {
                if let Some(p) = self.prefs.take() {
                    let h = p.surf.hwnd.0 as isize;
                    self.mru.retain(|x| *x != h);
                }
                self.home(|a| a.sync_dock());
            }
            Entry::Win(h) => {
                if !tasks::is_window(h) {
                    self.mru.retain(|x| *x != h);
                } else {
                    let req_id = alloc_close_req_id(&mut self.switcher.next_close_req, &self.switcher.closing_wins);
                    let use_fx = !unsafe { IsIconic(tasks::hw(h)) }.as_bool() && self.genie_ok() && tasks::can_direct_close(h);
                    if use_fx && crate::fx::send(crate::fx::Cmd::Close(h, self.spot_here(h), req_id)).is_ok() {
                        self.switcher.closing_wins.push(ClosingWin { req_id, hwnd: h, at: std::time::Instant::now() });
                    } else {
                        match tasks::try_close_req(h, req_id) {
                            tasks::CloseStatus::DirectOk => self.mru.retain(|x| *x != h),
                            tasks::CloseStatus::HelperSent => {
                                self.switcher.closing_wins.push(ClosingWin { req_id, hwnd: h, at: std::time::Instant::now() });
                            }
                            tasks::CloseStatus::Failed => return,
                        }
                    }
                }
            }
        }
        let it = self.switcher.items.remove(idx);
        self.switcher.shot_bmps.borrow_mut().remove(&it.hwnd);
        self.switcher.icon_bmps.borrow_mut().remove(&it.hwnd);
        let Some(next_sel) = close_sel_after(self.switcher.sel, idx, len_before) else {
            self.switcher_cancel();
            return;
        };
        self.switcher.sel = next_sel;
        self.switcher.hover_card = None;
        self.switcher.hover_close = None;
        *self.switcher.dirty_rects.borrow_mut() = None;
        let _ = self.switcher_ensure_visible();
        self.draw_pop();
    }

    /// 按精确请求令牌结算异步关闭：仅成功时移除正式 MRU；失败时复用统一 refresh() 校正而不破坏 Dock 基线
    pub fn switcher_close_done(&mut self, req_id: u16, ok: bool) {
        let Some(_rec) = finish_close_req(&mut self.switcher.closing_wins, &mut self.mru, req_id, ok) else { return };
        if ok { return; }
        self.home(|a| a.refresh());
        if let Some(v) = self.switcher_open_view() {
            self.at_view(v, |a| a.switcher_sync_live());
        } else if self.switcher.pending_show {
            self.switcher_sync_pending();
        }
    }

    /// 清理超时的在途关闭记录，并通过统一 refresh() 受控校正界面与切换器
    pub fn switcher_expire_closing(&mut self) {
        let expired = expire_closing_wins(&mut self.switcher.closing_wins, std::time::Duration::from_secs(3), std::time::Instant::now());
        if expired.is_empty() { return; }
        self.home(|a| a.refresh());
        if let Some(v) = self.switcher_open_view() {
            self.at_view(v, |a| a.switcher_sync_live());
        } else if self.switcher.pending_show {
            self.switcher_sync_pending();
        }
    }

    pub fn switcher_content(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, thumbs: &mut Vec<(isize, R, bool)>) -> (f32, f32, f32) {
        let (fg, fg2) = (g.fg(), g.fg2());
        let white = rgba(0xFFFFFF, 1.0);
        let s = self.scale;
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / s, (self.screen.bottom - self.screen.top) as f32 / s);
        let items = &self.switcher.items;
        let lay = Layout::from_opts(&self.cfg.o, sw, sh);
        let grid = grid_metrics(items.len(), sw, sh, &lay);
        if g.dry.get() {
            return (grid.w, grid.h, grid.max_scroll);
        }
        if items.is_empty() {
            g.text(t!("switcher.empty"), R::new(M, M, grid.w, grid.h), 13.5, false, Al::C, fg2);
            return (grid.w, grid.h, 0.0);
        }
        let paint_clip = self.switcher.paint_clip.get();
        let want_hits = self.switcher.want_hits.get();
        let liquid = self.pop_look(&p.kind).0 == crate::config::LIQUID;
        let (rad_card, rad_img) = if liquid { (10.0, 6.0) } else { (8.0, 5.0) };
        let edge = if g.dark { rgba(0xFFFFFF, 0.14) } else { rgba(0x000000, 0.10) };
        let soft_hover = C { a: g.hover().a * 0.72, ..g.hover() };
        let thumb_h = lay.thumb_h();
        let clip_r = R::new(M + OUT, M + OUT, grid.w - 2.0 * OUT, grid.view_h);
        g.clip(Some(clip_r));
        for (i, it) in items.iter().enumerate() {
            let row = i / grid.cols;
            let col = i % grid.cols;
            let cx = M + OUT + col as f32 * (lay.card_w + lay.gap);
            let cy = M + OUT + row as f32 * (lay.card_h + lay.gap) - p.scroll;
            if cy < clip_r.y - 1.0 || cy + lay.card_h > clip_r.y + clip_r.h + 1.0 { continue; }
            let r = R::new(cx, cy, lay.card_w, lay.card_h);
            let selected = i == self.switcher.sel;
            let hovered = self.switcher.hover_card == Some(i);
            let show_close = selected || hovered;
            let c = R::new(r.x + lay.card_w - 24.0, r.y + 4.0, 20.0, 20.0);
            if want_hits {
                hits.push((r, Act::SwitchPick(i)));
                if show_close { hits.push((c, Act::SwitchClose(i))); }
            }
            if paint_clip.is_some_and(|dr| !rects_overlap(r, dr)) { continue; }
            if selected {
                g.fill(r, rad_card, g.hover());
                g.stroke(r.inset(1.0), (rad_card - 1.0).max(2.0), g.accent, 2.0);
            } else if hovered {
                g.fill(r, rad_card, soft_hover);
                g.stroke(r.inset(0.5), (rad_card - 0.5).max(2.0), edge, 1.0);
            }
            let ir = R::new(r.x + PAD, r.y + (HEAD - 16.0) / 2.0, 16.0, 16.0);
            let app_icon = if it.entry == Entry::Prefs {
                crate::dock::prefs_icon(g, ir);
                None
            } else {
                let cached = self.switcher.icon_bmps.borrow().get(&it.hwnd).cloned();
                let ic = cached.or_else(|| {
                    let loaded = flat(&self.dock.items)
                        .chain(&self.dock.others)
                        .find(|x| x.key == it.key)
                        .and_then(|d| {
                            let target = if d.icon.is_empty() { &d.target } else { &d.icon };
                            self.icons.get(&d.icon_key(), target, it.hwnd, 64)
                        })
                        .or_else(|| {
                            let target = if it.exe.is_empty() { &it.aumid } else { &it.exe };
                            self.icons.get(&it.key, target, it.hwnd, 64)
                        });
                    if let Some(b) = &loaded {
                        self.switcher.icon_bmps.borrow_mut().insert(it.hwnd, b.clone());
                    }
                    loaded
                });
                if let Some(b) = &ic { g.image(b, ir, 1.0); }
                ic
            };
            let title_w = lay.card_w - PAD * 2.0 - 22.0 - if show_close { 22.0 } else { 0.0 };
            g.text(&it.title, R::new(r.x + PAD + 22.0, r.y + 3.0, title_w, 22.0), 12.0, selected, Al::L, fg);
            if show_close {
                let hot = self.switcher.hover_close == Some(i);
                g.circle(c.x + 10.0, c.y + 10.0, 8.5, if hot { rgba(0xFF5F57, 1.0) } else { g.hover() });
                g.glyph(0xE711, c, 8.0, if hot { white } else { fg });
            }
            let t = R::new(r.x + PAD, r.y + HEAD, lay.card_w - 2.0 * PAD, thumb_h);
            let draw_fallback = |slot: R, show_min: bool| {
                g.fill(slot, rad_img, g.card());
                g.stroke(slot.inset(0.4), rad_img, edge, 0.8);
                let sz = 32.0;
                let ir_big = R::new(slot.x + (slot.w - sz) / 2.0, slot.y + (slot.h - sz - if show_min { 20.0 } else { 0.0 }) / 2.0, sz, sz);
                if it.entry == Entry::Prefs {
                    crate::dock::prefs_icon(g, ir_big);
                } else if let Some(ic) = &app_icon {
                    g.image(ic, ir_big, 0.92);
                }
                if show_min {
                    g.text(t!("preview.minimized"), R::new(slot.x + 4.0, slot.y + (slot.h + sz - 12.0) / 2.0, slot.w - 8.0, 18.0), 11.5, false, Al::C, fg2);
                }
            };
            match it.entry {
                Entry::Prefs => {
                    if it.iconic {
                        draw_fallback(t, true);
                    } else {
                        // 设置窗口自身是半透明玻璃底，先垫 card() 背景避免穿透杂乱
                        g.fill(t, rad_img, g.card());
                        g.stroke(t.inset(0.4), rad_img, edge, 0.8);
                        if paint_clip.is_none() { thumbs.push((it.hwnd, t, false)); }
                    }
                }
                Entry::Win(hwnd) => {
                    if !it.iconic {
                        if paint_clip.is_none() { thumbs.push((hwnd, t, false)); }
                    } else {
                        let cached = self.switcher.shot_bmps.borrow().get(&hwnd).cloned();
                        let shot_bmp = match cached {
                            Some(b) => b,
                            None => {
                                let loaded = tasks::shot(hwnd, |pw, ph, px| g.bitmap_wh(pw, ph, px)).flatten();
                                self.switcher.shot_bmps.borrow_mut().insert(hwnd, loaded.clone());
                                loaded
                            }
                        };
                        if let Some(b) = shot_bmp {
                            let sz = unsafe { b.GetPixelSize() };
                            let (pw, ph) = (sz.width as f32, sz.height as f32);
                            if pw > 0.0 && ph > 0.0 {
                                let k = (t.w / pw).min(t.h / ph);
                                let (iw, ih) = (pw * k, ph * k);
                                let img = R::new(t.x + (t.w - iw) / 2.0, t.y + (t.h - ih) / 2.0, iw, ih);
                                g.image_round(&b, img, rad_img);
                                g.stroke(img.inset(0.4), rad_img, edge, 0.8);
                            } else {
                                draw_fallback(t, true);
                            }
                        } else {
                            draw_fallback(t, true);
                            if paint_clip.is_none() { thumbs.push((hwnd, t, true)); }
                        }
                    }
                }
            }
        }
        g.clip(None);
        if grid.max_scroll > 0.0 {
            let track_h = grid.view_h;
            let total_h = grid.view_h + grid.max_scroll;
            let bar_h = (track_h * track_h / total_h).max(24.0);
            let bar_y = clip_r.y + (track_h - bar_h) * (p.scroll / grid.max_scroll);
            let bar_r = R::new(M + grid.w - 6.0, bar_y, 3.0, bar_h);
            if paint_clip.is_none_or(|dr| rects_overlap(bar_r, dr)) {
                g.fill(bar_r, 1.5, if g.dark { rgba(0xFFFFFF, 0.28) } else { rgba(0x000000, 0.22) });
            }
        }
        let fr = footer_rect(&grid);
        if paint_clip.is_none_or(|dr| rects_overlap(fr, dr)) {
            if let Some(it) = items.get(self.switcher.sel) {
                let mut label = if it.entry == Entry::Prefs {
                    format!("DeskGlaze · {}", it.title)
                } else if it.app.is_empty() || it.app == it.title {
                    it.title.clone()
                } else {
                    format!("{} · {}", it.title, it.app)
                };
                if it.iconic {
                    label.push_str(&format!(" · {}", t!("preview.minimized")));
                }
                let fy = M + OUT + grid.view_h + 6.0;
                g.text(&label, R::new(M + OUT, fy, grid.w - 2.0 * OUT, 20.0), 12.5, false, Al::C, fg);
            }
        }
        (grid.w, grid.h, grid.max_scroll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_puts_live_before_iconic_and_fg_first() {
        let mut items = vec![
            (Entry::Win(10), 10, true),
            (Entry::Win(20), 20, false),
            (Entry::Prefs, 99, false),
            (Entry::Win(30), 30, false),
            (Entry::Win(40), 40, true),
        ];
        order_entries(&mut items, Some(30), &[20, 40], &[30, 99, 20, 10]);
        let ids: Vec<isize> = items.iter().map(|x| x.1).collect();
        // 30 是前台强置第 0；接着非最小化里 20 在 MRU 中，99 在 z_order 中；最小化里 40 在 MRU 中，10 在 z_order 中
        assert_eq!(ids, vec![30, 20, 99, 40, 10]);
    }

    #[test]
    fn grid_layout_caps_cols_and_rows_with_scroll() {
        let lay = Layout::default();
        let empty = grid_metrics(0, 1920.0, 1080.0, &lay);
        assert_eq!((empty.cols, empty.max_scroll), (1, 0.0));
        let three = grid_metrics(3, 1920.0, 1080.0, &lay);
        assert_eq!((three.cols, three.rows, three.vis_rows, three.max_scroll), (3, 1, 1, 0.0));
        let twenty = grid_metrics(20, 1920.0, 1080.0, &lay);
        assert_eq!((twenty.cols, twenty.rows, twenty.vis_rows), (5, 4, 3));
        assert!(twenty.max_scroll > 0.0);
        // 自定义大卡片与多列配置仍受屏幕尺寸钳制
        let big = Layout { card_w: 300.0, card_h: 200.0, gap: 16.0, max_cols: 8, max_rows: 4 };
        let fitted = grid_metrics(12, 1024.0, 768.0, &big);
        assert!(fitted.cols <= 3 && fitted.vis_rows <= 3);
        assert!(fitted.w <= 1024.0 && fitted.h <= 768.0);
    }

    #[test]
    fn grid_nav_wraps_and_moves_vertically() {
        // 7 项，每行 3 列：[0,1,2] [3,4,5] [6]
        assert_eq!(nav_index(0, 7, 3, NavDir::Left), 6);
        assert_eq!(nav_index(6, 7, 3, NavDir::Right), 0);
        assert_eq!(nav_index(1, 7, 3, NavDir::Down), 4);
        assert_eq!(nav_index(4, 7, 3, NavDir::Down), 1);
        assert_eq!(nav_index(0, 7, 3, NavDir::Up), 6);
        assert_eq!(nav_index(1, 7, 3, NavDir::Up), 4);
        assert_eq!(nav_index(3, 7, 3, NavDir::Home), 0);
        assert_eq!(nav_index(3, 7, 3, NavDir::End), 6);
    }

    #[test]
    fn initial_selection_matches_windows() {
        assert_eq!(initial_sel(0, false, 1), 0);
        assert_eq!(initial_sel(1, true, 1), 0);
        // 前台窗口在列表第 0 项：正向默认选第 1 项，反向选末尾
        assert_eq!(initial_sel(4, true, 1), 1);
        assert_eq!(initial_sel(4, true, -1), 3);
        // 在桌面或所有窗口都最小化：正向默认选第 0 项
        assert_eq!(initial_sel(4, false, 1), 0);
    }

    #[test]
    fn layout_height_follows_clamped_aspect_ratio() {
        let o = crate::config::Opts::default();
        // 16:9 屏幕：192 / (16/9) = 108 -> card_h = 28 + 108 + 8 = 144
        assert_eq!(Layout::from_opts(&o, 1920.0, 1080.0).card_h, 144.0);
        // 16:10 屏幕：192 / 1.6 = 120 -> card_h = 156
        assert_eq!(Layout::from_opts(&o, 1920.0, 1200.0).card_h, 156.0);
        // 3:2 屏幕：192 / 1.5 = 128 -> card_h = 164
        assert_eq!(Layout::from_opts(&o, 1500.0, 1000.0).card_h, 164.0);
        // 超宽屏 21:9 钳制到 16:9
        assert_eq!(Layout::from_opts(&o, 3440.0, 1440.0).card_h, 144.0);
        // 竖屏 9:16 钳制到 4:3：192 / (4/3) = 144 -> card_h = 180
        assert_eq!(Layout::from_opts(&o, 1080.0, 1920.0).card_h, 180.0);
    }

    #[test]
    fn close_card_preserves_selected_window() {
        assert_eq!(close_sel_after(2, 0, 4), Some(1));
        assert_eq!(close_sel_after(2, 2, 4), Some(2));
        assert_eq!(close_sel_after(3, 3, 4), Some(2));
        assert_eq!(close_sel_after(1, 3, 4), Some(1));
        assert_eq!(close_sel_after(0, 0, 1), None);
    }

    #[test]
    fn mouse_hover_never_changes_sel_and_avoids_redundant_redraws() {
        // 首次记录起点不激活悬停、不重绘
        let (o, act, hv, hc, rd) = mouse_move_plan(None, false, (10.0, 10.0), 1, None, None, Some(Act::SwitchPick(2)), 4);
        assert_eq!((o, act, hv, hc, rd), (Some((10.0, 10.0)), false, None, None, false));
        // 微动不超过 4px 不激活悬停、不重绘
        let (_, act, hv, hc, rd) = mouse_move_plan(o, false, (12.0, 12.0), 1, None, None, Some(Act::SwitchPick(2)), 4);
        assert_eq!((act, hv, hc, rd), (false, None, None, false));
        // 超过 4px 移入其他卡片仅更新 hover_card 触发重绘，不改 sel
        let (_, act, hv, hc, rd) = mouse_move_plan(o, false, (20.0, 10.0), 1, None, None, Some(Act::SwitchPick(2)), 4);
        assert_eq!((act, hv, hc, rd), (true, Some(2), None, true));
        // 同卡内继续移动不重绘
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (28.0, 12.0), 1, Some(2), None, Some(Act::SwitchPick(2)), 4);
        assert_eq!((hv, hc, rd), (Some(2), None, false));
        // 滑进卡片缝隙清除 hover_card 并触发重绘，再次停在空白处不重绘
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (35.0, 12.0), 1, Some(2), None, None, 4);
        assert_eq!((hv, hc, rd), (None, None, true));
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (36.0, 12.0), 1, None, None, None, 4);
        assert_eq!((hv, hc, rd), (None, None, false));
        // 移入悬停卡或选中卡的关闭按钮触发重绘，留在按钮上不重绘，移出关闭按钮触发重绘
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (40.0, 12.0), 1, Some(2), None, Some(Act::SwitchClose(2)), 4);
        assert_eq!((hv, hc, rd), (Some(2), Some(2), true));
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (41.0, 12.0), 1, Some(2), Some(2), Some(Act::SwitchClose(2)), 4);
        assert_eq!((hv, hc, rd), (Some(2), Some(2), false));
        let (_, _, hv, hc, rd) = mouse_move_plan(o, true, (50.0, 12.0), 1, Some(2), Some(2), Some(Act::SwitchPick(2)), 4);
        assert_eq!((hv, hc, rd), (Some(2), None, true));
    }

    #[test]
    fn dirty_rects_stay_inside_plate_and_merge_neighbors() {
        let lay = Layout::default();
        let grid = grid_metrics(20, 1920.0, 1080.0, &lay);
        let first = card_rect(0, &grid, &lay, 0.0).unwrap();
        let last_vis = card_rect(grid.cols * grid.vis_rows - 1, &grid, &lay, 0.0).unwrap();
        for r in [first, last_vis] {
            assert!(r.x >= M + 10.0 && r.y >= M + 10.0);
            assert!(r.x + r.w <= M + grid.w - 10.0);
            assert!(r.y + r.h <= M + grid.h - 10.0);
        }
        // 滚出可视区域的行返回 None
        assert!(card_rect(19, &grid, &lay, 0.0).is_none());
        // 底部标题条同样安全位于 plate 内
        let fr = footer_rect(&grid);
        assert!(fr.x >= M + 10.0 && fr.y + fr.h <= M + grid.h - 10.0);
        // 同一行相邻两张卡片合并，但不与底部标题条合并
        let second = card_rect(1, &grid, &lay, 0.0).unwrap();
        let merged = merge_dirty(vec![first, fr, second]);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|r| (r.w - ((second.x + second.w) - first.x)).abs() < 0.01));
        assert!(merged.iter().any(|r| (r.y - fr.y).abs() < 0.01));
        // 不同行的卡片不合并
        let next_row = card_rect(grid.cols, &grid, &lay, 0.0).unwrap();
        assert_eq!(merge_dirty(vec![first, next_row]).len(), 2);
    }

    #[test]
    fn first_step_commits_immediately_when_alt_already_released() {
        assert_eq!(first_step_action(true, true, false), FirstStepAction::ShowNow);
        assert_eq!(first_step_action(true, false, true), FirstStepAction::ShowNow);
        assert_eq!(first_step_action(false, true, true), FirstStepAction::Delay);
        assert_eq!(first_step_action(false, true, false), FirstStepAction::CommitNow);
        assert_eq!(first_step_action(false, false, true), FirstStepAction::ShowNow);
        assert_eq!(first_step_action(false, false, false), FirstStepAction::CommitNow);
    }

    #[test]
    fn switcher_filters_by_monitor_and_separates_sessions() {
        assert!(switcher_lists_win(false, 2, 2, true));
        assert!(!switcher_lists_win(false, 1, 2, true));
        assert!(switcher_lists_win(false, 1, 2, false));
        assert!(!switcher_lists_win(true, 2, 2, true));
        assert!(should_start_new_session(100, 102, true));
        assert!(should_start_new_session(100, 102, false));
        assert!(!should_start_new_session(100, 100, false));
        assert!(should_start_new_session(0, 100, true));
        assert!(!should_start_new_session(0, 100, false));
        assert!(!should_start_new_session(100, 0, true));
    }

    #[test]
    fn mouse_press_locks_entry_across_live_reorder() {
        let mk = |entry| Item {
            entry,
            hwnd: match entry { Entry::Win(h) => h, Entry::Prefs => 999 },
            title: String::new(),
            app: String::new(),
            key: String::new(),
            exe: String::new(),
            aumid: String::new(),
            iconic: false,
        };
        let before = vec![mk(Entry::Win(1)), mk(Entry::Win(2)), mk(Entry::Win(3))];
        let reordered = vec![mk(Entry::Win(2)), mk(Entry::Win(3))];
        // 中键按下索引 1（窗口 2），刷新后索引 1 变为窗口 3 -> 必须取消
        let p_mid = resolve_mouse_press(2, Some(&Act::SwitchPick(1)), &before);
        assert_eq!(confirm_mouse_release(p_mid, 2, Some(&Act::SwitchPick(1)), &reordered), None);
        // 索引跟着窗口 2 移到 0 -> 仍可安全关闭窗口 2
        assert_eq!(
            confirm_mouse_release(p_mid, 2, Some(&Act::SwitchPick(0)), &reordered),
            Some((MouseTarget::Close(Entry::Win(2)), 0))
        );
        // 左键卡片按下，滑到关闭按钮或换按钮释放 -> 取消
        let p_pick = resolve_mouse_press(0, Some(&Act::SwitchPick(1)), &before);
        assert_eq!(confirm_mouse_release(p_pick, 0, Some(&Act::SwitchClose(1)), &before), None);
        assert_eq!(confirm_mouse_release(p_pick, 2, Some(&Act::SwitchPick(1)), &before), None);
        assert_eq!(
            confirm_mouse_release(p_pick, 0, Some(&Act::SwitchPick(1)), &before),
            Some((MouseTarget::Pick(Entry::Win(2)), 1))
        );
        // 左键关闭按钮按下与释放匹配
        let p_close = resolve_mouse_press(0, Some(&Act::SwitchClose(2)), &before);
        assert_eq!(
            confirm_mouse_release(p_close, 0, Some(&Act::SwitchClose(2)), &before),
            Some((MouseTarget::Close(Entry::Win(3)), 2))
        );
    }

    #[test]
    fn fg_candidate_walks_owner_chain_for_modal_dialogs() {
        // 模态对话框 500 由主窗口 200 拥有，candidates 中仅含 [100, 200, 300]
        assert_eq!(resolve_fg_candidate(&[500, 200, 100], Some(999), &[100, 200, 300]), 200);
        // 前台为设置窗口的子弹窗，owner 链命中 prefs_hwnd
        assert_eq!(resolve_fg_candidate(&[700, 999], Some(999), &[100, 200]), 999);
        // 无 owner 的桌面/外壳窗口不匹配任何候选
        assert_eq!(resolve_fg_candidate(&[800, 801], Some(999), &[100, 200]), 0);
    }

    #[test]
    fn wheel_scroll_snaps_to_rows_and_sync_preserves_selection() {
        let step = 154.0;
        let max = 308.0;
        assert_eq!(wheel_scroll_row(0.0, max, step, -120), 154.0);
        assert_eq!(wheel_scroll_row(154.0, max, step, -120), 308.0);
        assert_eq!(wheel_scroll_row(308.0, max, step, -120), 308.0);
        assert_eq!(wheel_scroll_row(154.0, max, step, 120), 0.0);
        // 即使原本处于半行偏移，滚轮后也会对齐到整行
        assert_eq!(wheel_scroll_row(80.0, max, step, -120), 308.0);
        assert_eq!(sync_selection(&[Entry::Win(1), Entry::Win(3), Entry::Prefs], Some(Entry::Win(3))), 1);
        assert_eq!(sync_selection(&[Entry::Win(1), Entry::Prefs], Some(Entry::Win(2))), 0);
        assert_eq!(sync_selection(&[], Some(Entry::Win(1))), 0);
    }

    #[test]
    fn pending_step_keeps_hidden_when_committing_or_alt_released() {
        assert_eq!(pending_step_act(true, true), PendingStepAct::StepAndKeepHidden);
        assert_eq!(pending_step_act(true, false), PendingStepAct::StepAndKeepHidden);
        assert_eq!(pending_step_act(false, false), PendingStepAct::StepAndKeepHidden);
        assert_eq!(pending_step_act(false, true), PendingStepAct::StepAndReveal);
    }

    #[test]
    fn closing_wins_isolate_req_ids_and_preserve_mru_order() {
        let now = std::time::Instant::now();
        let mut mru = vec![10, 20, 30, 40];
        let mut cur = 0u16;
        let mut closing = Vec::new();

        let r1 = alloc_close_req_id(&mut cur, &closing);
        assert_eq!(r1, 1);
        closing.push(ClosingWin { req_id: r1, hwnd: 20, at: now });
        let r2 = alloc_close_req_id(&mut cur, &closing);
        assert_eq!(r2, 2);
        closing.push(ClosingWin { req_id: r2, hwnd: 30, at: now });

        // 异步关闭尚未确认前，正式 MRU 原序不变，仅对切换器候选屏蔽
        assert_eq!(mru, vec![10, 20, 30, 40]);
        assert!(is_closing_hwnd(&closing, 20));
        assert!(is_closing_hwnd(&closing, 30));

        // 令牌 0 或不匹配的令牌绝不消费在途记录
        assert_eq!(finish_close_req(&mut closing, &mut mru, 0, true), None);
        assert_eq!(finish_close_req(&mut closing, &mut mru, 99, true), None);
        assert_eq!(closing.len(), 2);

        // 先失败 r2 再失败 r1（乱序），正式 MRU 100% 保持原序 [10, 20, 30, 40]
        assert_eq!(finish_close_req(&mut closing, &mut mru, r2, false).map(|r| r.hwnd), Some(30));
        assert_eq!(finish_close_req(&mut closing, &mut mru, r1, false).map(|r| r.hwnd), Some(20));
        assert_eq!(mru, vec![10, 20, 30, 40]);
        assert!(closing.is_empty());

        // 仅在精确 req_id 确认成功时才删除正式 MRU
        let r3 = alloc_close_req_id(&mut cur, &closing);
        closing.push(ClosingWin { req_id: r3, hwnd: 20, at: now });
        assert_eq!(finish_close_req(&mut closing, &mut mru, r3, true).map(|r| r.hwnd), Some(20));
        assert_eq!(mru, vec![10, 30, 40]);

        // 令牌分配跳过 0 和仍在途的 req_id
        let active = vec![ClosingWin { req_id: 1, hwnd: 30, at: now }];
        let mut wrap = u16::MAX;
        assert_eq!(alloc_close_req_id(&mut wrap, &active), 2);

        // 超时清理淘汰过期记录并保留未过期记录；过期后迟到旧回执被忽略
        let old = now - std::time::Duration::from_secs(4);
        let fresh = now - std::time::Duration::from_secs(1);
        let mut mix = vec![
            ClosingWin { req_id: 10, hwnd: 30, at: old },
            ClosingWin { req_id: 11, hwnd: 40, at: fresh },
        ];
        let expired = expire_closing_wins(&mut mix, std::time::Duration::from_secs(3), now);
        assert_eq!(expired.iter().map(|r| r.req_id).collect::<Vec<_>>(), vec![10]);
        assert_eq!(mix.iter().map(|r| r.req_id).collect::<Vec<_>>(), vec![11]);
        assert_eq!(finish_close_req(&mut mix, &mut mru, 10, true), None);
        assert_eq!(mru, vec![10, 30, 40]);
    }
}
