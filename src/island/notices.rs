//! 收起胶囊与展开页底部共用一个通知队列。关闭预览不删除通知中心的记录。
use super::*;
use notify::Note;
use std::time::Duration;

const LIMIT: usize = 32;
const WAIT: Duration = Duration::from_secs(30);

#[derive(Default, Clone, Copy, Debug, PartialEq)]
enum Mode {
    #[default]
    Sequence,
    Merge,
    Stack,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Policy {
    mode: Mode,
    time: Option<Duration>,
    hover: bool,
    count: bool,
    glow: bool,
}

struct Entry {
    note: Note,
    count: usize,
    at: Instant,
}

#[derive(Clone, Copy)]
enum Clock {
    Manual(bool),
    Until(Instant),
    Held(Duration),
}

impl Clock {
    fn start(p: Policy, now: Instant) -> Self {
        p.time.map_or(Self::Manual(false), |t| Self::Until(now + t))
    }
    fn hold(&mut self, over: bool, now: Instant) -> bool {
        *self = match (*self, over) {
            (Self::Manual(old), _) if old != over => Self::Manual(over),
            (Self::Until(end), true) => Self::Held(end.saturating_duration_since(now)),
            (Self::Held(left), false) => Self::Until(now + left.max(Duration::from_millis(1500))),
            _ => return false,
        };
        true
    }
}

#[derive(Default)]
pub(super) struct Inbox {
    policy: Policy,
    // 正在显示时第一个就是当前预览。重要提示或拖放临时占用时保留首条。
    entries: Vec<Entry>,
    clock: Option<Clock>,
    started: Option<Instant>,
}

impl Inbox {
    pub(super) fn active(&self) -> bool {
        self.clock.is_some()
    }
    pub(super) fn suspend(&mut self) {
        self.clock = None;
        self.started = None;
    }
    pub(super) fn finish(&mut self) {
        if self.clock.take().is_some() && !self.entries.is_empty() {
            self.entries.remove(0);
        }
        self.started = None;
    }
    fn push(&mut self, note: Note, now: Instant) {
        let held = matches!(self.clock, Some(Clock::Held(_) | Clock::Manual(true)));
        let start = usize::from(held);
        let mut entry = Entry { note, count: 1, at: now };
        if self.policy.mode != Mode::Sequence {
            let n = &entry.note;
            if let Some(index) = self.entries.iter().enumerate().skip(start).find_map(|(k, e)| {
                (center::group_key(&e.note) == center::group_key(n) && e.note.pid == n.pid && e.note.title == n.title)
                    .then_some(k)
            }) {
                let old = self.entries.remove(index);
                entry.count = old.count.saturating_add(1);
                if self.policy.mode == Mode::Merge || index == 0 {
                    self.entries.insert(index, entry);
                    if index == 0 {
                        if let (Some(Clock::Until(end)), Some(started), Some(time)) =
                            (&mut self.clock, self.started, self.policy.time)
                        {
                            *end = (*end).max((now + Duration::from_millis(1500)).min(started + time * 2));
                        }
                    }
                    return;
                }
            }
        }
        if self.policy.mode == Mode::Stack {
            self.entries.insert(start, entry);
            if !held {
                self.suspend();
            }
            self.entries.truncate(LIMIT);
        } else {
            if self.entries.len() == LIMIT {
                self.entries.remove(usize::from(self.active()));
            }
            self.entries.push(entry);
        }
    }
    fn begin(&mut self, now: Instant) {
        if self.active() {
            return;
        }
        if self.policy.time.is_some() {
            self.entries.retain(|e| now.duration_since(e.at) <= WAIT);
        }
        if !self.entries.is_empty() {
            self.clock = Some(Clock::start(self.policy, now));
            self.started = Some(now);
        }
    }
    pub(super) fn decor(&self) -> Decor {
        if !self.active() {
            return Decor::default();
        }
        let count = if self.policy.count { self.entries.iter().map(|e| e.count).sum() } else { 0 };
        let layers = if self.policy.mode == Mode::Stack { self.entries.len().saturating_sub(1).min(2) } else { 0 };
        Decor { close: true, count, layers, glow: self.policy.glow }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Decor {
    close: bool,
    count: usize,
    layers: usize,
    glow: bool,
}

impl Decor {
    pub(super) fn width(self) -> f32 {
        if !self.close {
            0.
        } else if self.count > 1 {
            68.
        } else {
            32.
        }
    }
    pub(super) fn extra(self) -> f32 {
        self.layers as f32 * 5.
    }
    pub(super) fn paint(self, g: &Gfx, r: R, tip: bool, c: C, hits: &mut Vec<(R, Do)>) -> R {
        if !self.close {
            return r;
        }
        let extra = if tip { 0. } else { self.extra() };
        let front = R::new(r.x, r.y, r.w, (r.h - extra).max(1.));
        if extra > 0. {
            for n in (1..=self.layers).rev() {
                let dx = 10. * n as f32;
                g.fill(
                    R::new(r.x + dx, r.y + 6., (r.w - dx * 2.).max(1.), (front.h - 6. + 5. * n as f32).max(1.)),
                    14.,
                    rgba(0xffffff, 0.13),
                );
            }
            g.fill(front, 15., rgba(0x14151B, 1.));
        }
        if self.glow && front.w > 20. && front.h > 20. {
            for (inset, alpha) in [(3.5, 0.13), (2., 0.28), (1., 0.85)] {
                let mut tint = c;
                tint.a = alpha;
                g.stroke(front.inset(inset), (front.h / 2.).min(17.) - inset, tint, 1.5);
            }
        }
        let close = R::new(front.x + front.w - 32., front.y + (front.h - 28.) / 2., 28., 28.);
        g.fill(close.inset(4.), 10., rgba(0xffffff, 0.13));
        g.glyph(0xE711, close, 10., rgba(0xffffff, 0.92));
        hits.push((close, Do::Dismiss));
        if self.count > 1 {
            let badge = R::new(close.x - 34., close.y, 34., 28.);
            g.fill(badge.inset(3.), 11., c);
            let text = if self.count > 99 { "99+".into() } else { self.count.to_string() };
            g.text(&text, badge, 10.5, true, Al::C, rgba(0xffffff, 1.));
            hits.push((badge, Do::Inbox));
        }
        R::new(front.x, front.y, (front.w - self.width()).max(1.), front.h)
    }
}

impl App {
    pub(crate) fn island_queue(&self) -> bool {
        self.island.is_some()
            && self.feat_note()
            && matches!(self.isle_option("note_mode"), "stack" | "merge" | "sequence")
            && self.plugins.isle().is_some_and(|p| p.may("island") && p.may("notifications"))
    }

    fn notice_policy(&self) -> Policy {
        let time = match self.isle_option("note_time") {
            "manual" => None,
            value => Some(Duration::from_secs_f32(
                value.parse::<u32>().ok().filter(|v| (1..=180).contains(v)).map_or(self.cfg.toast_secs, |v| v as f32),
            )),
        };
        Policy {
            mode: match self.isle_option("note_mode") {
                "stack" => Mode::Stack,
                "merge" => Mode::Merge,
                _ => Mode::Sequence,
            },
            time,
            hover: self.feat("note_hover"),
            count: self.feat("note_count"),
            glow: self.feat("note_glow"),
        }
    }

    pub(super) fn enqueue_notice(&mut self, n: &Note) {
        let policy = self.notice_policy();
        let Some(i) = self.island.as_mut() else { return };
        i.inbox.policy = policy;
        let showing = i.inbox.active();
        i.inbox.push(n.clone(), Instant::now());
        if showing || !i.busy() {
            self.present_notice();
        }
    }

    pub(super) fn present_notice(&mut self) {
        let Some(i) = self.island.as_mut() else { return };
        if i.over.is_some() || self.full || (!i.busy() && (i.drag.is_some() || i.slide.is_some())) {
            return;
        }
        let now = Instant::now();
        i.inbox.begin(now);
        let Some(entry) = self.island.as_ref().and_then(|i| i.inbox.entries.first()) else { return };
        let n = &entry.note;
        let body = n.body.lines().next().filter(|s| !s.is_empty()).unwrap_or(t!("island.note.open")).to_owned();
        let title = t!("island.note", n.app, n.title);
        let action = n.act();
        let f = Flash::Msg(self.note_icon(n), 0x0A84FF, title, body, Some(action));
        let i = self.island.as_mut().unwrap();
        let slot = if i.open { &mut i.tip } else { &mut i.flash };
        *slot = Some((f, i.inbox.started.unwrap_or(now)));
        if self.notice_hover() {
            if let Some(clock) = self.island.as_mut().and_then(|i| i.inbox.clock.as_mut()) {
                clock.hold(true, now);
            }
        }
        self.arm_notice();
        self.island_update();
        self.draw_bar();
    }

    fn arm_notice(&self) {
        self.untimer(T_FLASH);
        if let Some(Clock::Until(end)) = self.island.as_ref().and_then(|i| i.inbox.clock) {
            self.timer(T_FLASH, end.saturating_duration_since(Instant::now()).as_millis().max(1) as u32);
        }
    }

    fn notice_hover(&self) -> bool {
        self.island.as_ref().is_some_and(|i| {
            i.inbox.active()
                && i.inbox.policy.hover
                && i.mouse.is_some_and(|m| !i.open || matches!(i.hit(m), Some(Do::Go | Do::Dismiss | Do::Inbox)))
        })
    }

    pub(super) fn hold_notice(&mut self) {
        let hold = self.notice_hover();
        if let Some(clock) = self.island.as_mut().and_then(|i| i.inbox.clock.as_mut()) {
            if clock.hold(hold, Instant::now()) {
                self.arm_notice();
            }
        }
    }

    pub(crate) fn flash_timer(&mut self) {
        // KillTimer 不会撤回已入队的 WM_TIMER。
        if let Some(clock) = self.island.as_ref().and_then(|i| i.inbox.clock) {
            if !matches!(clock,Clock::Until(end) if Instant::now() >= end) {
                return self.arm_notice();
            }
        }
        self.isle_flash_end();
    }

    pub(super) fn reset_notices(&mut self) {
        let Some(i) = &mut self.island else { return };
        if std::mem::take(&mut i.inbox).active() {
            i.flash = None;
            i.tip = None;
            self.untimer(T_FLASH);
        }
    }

    pub(super) fn sync_notices(&mut self) {
        if !self.island_queue() || self.full || self.cfg.dnd {
            return self.reset_notices();
        }
        let policy = self.notice_policy();
        let Some(i) = &mut self.island else { return };
        if i.inbox.policy != policy {
            i.inbox.policy = policy;
            if i.inbox.active() {
                i.inbox.suspend();
                self.present_notice();
            }
        }
        self.prune_notices();
    }

    pub(crate) fn prune_notices(&mut self) {
        let Some(i) = self.island.as_ref().filter(|i| !i.inbox.entries.is_empty()) else { return };
        let gone: Vec<_> = {
            let list = notify::LIST.lock().unwrap();
            i.inbox
                .entries
                .iter()
                .map(|e| &e.note)
                .filter(|n| {
                    self.cfg.mutes.iter().any(|m| m == center::group_key(n))
                        || if let Some(id) = n.plug() {
                            !self.plugins.list.iter().any(|p| p.on && p.id == id)
                        } else {
                            !popup::banner_enabled(n, &self.cfg)
                                || (n.is_system() || n.is_local()) && !list.iter().any(|live| live.id == n.id)
                        }
                })
                .map(|n| (n.id, n.aumid.clone()))
                .collect()
        };
        if !gone.is_empty() {
            self.remove_notices(|n| gone.iter().any(|(id, app)| *id == n.id && app == &n.aumid));
        }
    }

    pub(crate) fn remove_notices(&mut self, remove: impl Fn(&Note) -> bool) {
        let Some(i) = &mut self.island else { return };
        if i.inbox.entries.is_empty() {
            return;
        }
        let active = i.inbox.active();
        let gone = active && remove(&i.inbox.entries[0].note);
        let len = i.inbox.entries.len();
        i.inbox.entries.retain(|e| !remove(&e.note));
        if gone {
            i.inbox.suspend();
            self.untimer(T_FLASH);
            self.isle_flash_end();
        } else if active && len != i.inbox.entries.len() {
            self.island_update();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn note(id: u32, title: &str) -> Note {
        Note {
            id,
            pid: 0,
            app: "Sample".into(),
            aumid: "App".into(),
            title: title.into(),
            body: format!("Message {id}"),
            time: id as i64,
        }
    }
    fn inbox(mode: Mode) -> Inbox {
        Inbox {
            policy: Policy { mode, time: Some(Duration::from_secs(5)), count: true, ..Default::default() },
            ..Default::default()
        }
    }
    #[test]
    fn manual_sequence_never_expires_or_drops_the_front() {
        let mut q = inbox(Mode::Sequence);
        q.policy.time = None;
        let now = Instant::now();
        for id in 0..40 {
            q.push(note(id, "Room"), now);
            q.begin(now);
        }
        assert!(matches!(q.clock, Some(Clock::Manual(false))));
        assert_eq!((q.entries[0].note.id, q.entries.len()), (0, LIMIT));
        q.finish();
        q.begin(now + Duration::from_secs(600));
        assert_eq!(q.entries[0].note.id, 9);
        assert!(q.active());
    }
    #[test]
    fn stacked_newest_first_three_layers_and_manual_hover() {
        let mut q = inbox(Mode::Stack);
        let now = Instant::now();
        q.policy.time = None;
        for (id, room) in ["a", "b", "c", "a", "d"].into_iter().enumerate() {
            q.push(note(id as u32, room), now);
            q.begin(now);
        }
        assert_eq!((q.entries.len(), q.decor().extra(), q.decor().count), (4, 10., 5));
        assert_eq!(q.entries[0].note.id, 4);
        q.clock.as_mut().unwrap().hold(true, now);
        q.push(note(5, "a"), now);
        assert_eq!(q.entries[0].note.id, 4);
        q.finish();
        q.begin(now);
        assert_eq!((q.entries[0].note.id, q.entries[0].count), (5, 3));
    }
    #[test]
    fn merge_uses_app_process_and_title_and_extends_only_briefly() {
        let mut q = inbox(Mode::Merge);
        let now = Instant::now();
        q.push(note(1, "Room"), now);
        q.begin(now);
        q.push(Note { pid: 4, ..note(2, "Room") }, now);
        q.push(Note { aumid: "Other".into(), ..note(3, "Room") }, now);
        q.push(note(4, "Other"), now);
        for k in 4..=9 {
            q.push(note(k + 1, "Room"), now + Duration::from_secs(k.into()));
        }
        assert_eq!((q.entries.len(), q.entries[0].count, q.entries[0].note.id), (4, 7, 10));
        assert!(matches!(q.clock,Some(Clock::Until(end)) if end==now+Duration::from_secs(10)));
        q.finish();
        q.begin(now + WAIT + Duration::from_secs(1));
        assert!(!q.active() && q.entries.is_empty());
    }
    #[test]
    fn hover_preserves_remaining_time_and_protects_click() {
        let t = Instant::now();
        let mut q = inbox(Mode::Stack);
        q.push(note(1, "a"), t);
        q.begin(t);
        q.clock.as_mut().unwrap().hold(true, t + Duration::from_secs(3));
        q.push(note(2, "b"), t + Duration::from_secs(4));
        assert_eq!(q.entries[0].note.id, 1);
        let back = t + Duration::from_secs(8);
        q.clock.as_mut().unwrap().hold(false, back);
        assert!(matches!(q.clock,Some(Clock::Until(end)) if end==back+Duration::from_secs(2)));
        q.suspend();
        q.begin(back);
        assert_eq!(q.entries[0].note.id, 1);
    }
}
