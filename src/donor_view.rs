//! 支持作者页。收款码随程序提供，公开的捐赠记录单独更新。
use super::*;
use crate::donors::{self, Gift};

const PREVIEW: usize = 10;
const PAY_WECHAT: &[u8] = include_bytes!("../assets/pay-wechat.png");
const PAY_ALIPAY: &[u8] = include_bytes!("../assets/pay-alipay.png");
const QR: f32 = 200.0;

#[derive(Default, Clone, Copy, Debug)]
pub struct DonorView { pub recent: bool, pub all: bool }

#[derive(Clone, Debug)]
pub enum DonorAction { Show(DonorView), Refresh }

fn name(d: &Gift) -> &str { d.name.as_deref().unwrap_or_else(|| t!("donors.anonymous")) }

impl App {
    pub(super) fn tab_support(&self, r: &mut Rows, intro: &str, view: DonorView) {
        let g = r.g;
        let width = r.w - 36.0;
        let intro = crate::panel::wrap_kept(g, intro, 12.5, width - 36.0, usize::MAX);
        let note = crate::panel::wrap_kept(g, t!("about.donate.how"), 11.5, width - 36.0, usize::MAX);
        let y = r.y + 8.0;
        let qr_y = y + 68.0 + intro.len() as f32 * 19.0;
        let note_y = qr_y + QR + 46.0;
        let card = R::new(r.cx + 18.0, y, width, note_y - y + note.len() as f32 * 17.0 + 15.0);
        r.seen_in(card, t!("about.donate"), t!("about.donate.more"));
        if !g.dry.get() && card.y + card.h > r.top && card.y < r.bot {
            let mid = card.x + width / 2.0;
            let orange = TABS[SUPPORT].2;
            plate(g, card, 15.0);
            g.wash(card, 15.0, &[rgba(orange, 0.15), rgba(0xFFB452, 0.05), rgba(orange, 0.025)]);
            g.stroke(card.inset(0.5), 14.5, rgba(orange, 0.24), 1.0);
            let title = t!("support.thanks");
            let tw = g.width(title, PAGE_TITLE, true).ceil();
            let x = mid - (tw + 32.0) / 2.0;
            g.glyph(TABS[SUPPORT].1, R::new(x, y + 14.0, 24.0, 30.0), PAGE_TITLE, rgba(orange, 1.0));
            g.text(title, R::new(x + 32.0, y + 14.0, tw + 4.0, 30.0), PAGE_TITLE, true, Al::L, g.fg());
            for (i, text) in intro.iter().enumerate() {
                g.text(text, R::new(card.x, y + 47.0 + i as f32 * 19.0, width, 19.0), 12.5, false, Al::C, g.fg2());
            }
            // 保持原图大小和白色静区，宽窗口上限制两个码之间的距离。
            let offset = (width / 4.0).min(148.0);
            for (cx, label, color, key, png) in [
                (mid - offset, t!("about.wechat"), 0x07C160, "wechat", PAY_WECHAT),
                (mid + offset, t!("about.alipay"), 0x1677FF, "alipay", PAY_ALIPAY),
            ] {
                let q = R::new((cx - QR / 2.0).round(), qr_y, QR, QR);
                g.fill(q.inset(-8.0), 14.0, rgba(0xFFFFFF, 1.0));
                g.stroke(q.inset(-8.0), 14.0, rgba(color, 0.8), 1.5);
                if q.y < r.bot && q.y + q.h > r.top {
                    if let Some(b) = self.icons.art(g, key, png, (QR * self.scale).round() as i32) { g.image(&b, q, 1.0); }
                }
                let w = g.width(label, LABEL_SIZE, true).ceil();
                g.circle(cx - w / 2.0 - 4.0, qr_y + QR + 26.0, 3.5, rgba(color, 1.0));
                g.text(label, R::new(cx - w / 2.0 + 6.0, qr_y + QR + 15.0, w + 4.0, 22.0), LABEL_SIZE, true, Al::L, g.fg());
            }
            for (i, text) in note.iter().enumerate() {
                g.text(text, R::new(card.x, note_y + i as f32 * 17.0, width, 17.0), 11.5, false, Al::C, g.fg2());
            }
        }
        r.y = card.y + card.h + 10.0;
        self.donor_board(r, view);
    }

    fn donor_board(&self, r: &mut Rows, view: DonorView) {
        let g = r.g;
        if r.log.is_some() {
            r.head(t!("donors.title"));
            r.seen(t!("donors.title"), t!("donors.history"));
            r.more(t!("donors.ranked"));
            r.more(t!("donors.recent"));
            r.y += 38.0;
            return;
        }
        let state = donors::get();
        let board = &state.board;
        r.head_badge(t!("donors.title"), &t!("donors.count", board.recent.len()));
        let status = if state.loading { t!("donors.loading").to_owned() }
            else if state.failed { t!("donors.failed").to_owned() }
            else { t!("donors.updated", board.updated) };
        let refresh = R::new(r.e() - 57.0, r.y - 29.0, 66.0, 24.0);
        g.text(&status, R::new(refresh.x - 200.0, refresh.y, 190.0, refresh.h), 11.0, false, Al::R, g.fg2());
        if !state.loading {
            r.btn(refresh, t!("donors.refresh"), g.accent, Act::Donors(DonorAction::Refresh));
        }
        if board.recent.is_empty() { return r.note(t!("donors.empty")); }

        r.seen(t!("donors.title"), "");
        r.seg(t!("donors.by"), r.l(), &[t!("donors.ranked"), t!("donors.recent")],
            Some(usize::from(view.recent)), |i| Act::Donors(DonorAction::Show(DonorView { recent: i == 1, all: false })));
        r.end();
        let rows = if view.recent { &board.recent } else { &board.ranked };
        let top = if view.recent { 0 } else { rows.len().min(3) };
        if top > 0 {
            let w = (r.w - 36.0 - (top - 1) as f32 * 9.0) / top as f32;
            let height = if rows[..top].iter().any(|d| d.message.is_some()) { 154.0 } else { 118.0 };
            for (i, d) in rows[..top].iter().enumerate() {
                let col = if top == 3 { [1, 0, 2][i] } else { i };
                let down = if i == 0 { 0.0 } else { 6.0 };
                let q = R::new(r.cx + 18.0 + col as f32 * (w + 9.0), r.y + down, w, height - down);
                if !g.dry.get() && q.y + q.h > r.top && q.y < r.bot { self.donor_card(r, q, i, d); }
            }
            r.y += height + 9.0;
        }
        let n = if view.all { rows.len() } else { PREVIEW.min(rows.len()) };
        for (i, d) in rows.iter().enumerate().take(n).skip(top) {
            r.row();
            let h = if d.message.is_some() { 70.0 } else { 52.0 };
            let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, h);
            if !g.dry.get() && r.y + h > r.top && r.y < r.bot {
                self.donor_row(r, q, (!view.recent).then_some(i + 1), d);
            }
            r.y += h;
        }
        r.end();
        if rows.len() > PREVIEW {
            let label = if view.all { t!("donors.less").into() } else { t!("donors.all", rows.len()) };
            r.btns(vec![(&label, g.accent, Act::Donors(DonorAction::Show(DonorView { all: !view.all, ..view })))]);
        } else if !view.recent {
            let label = t!("donors.history");
            let w = g.width(label, 12.5, false).ceil() + 48.0;
            let q = R::new(r.cx + (r.w - w) / 2.0, r.y, w, 28.0);
            if r.over(q) { g.fill(q, 14.0, g.hover()); }
            g.text(label, R::new(q.x, q.y, w - 16.0, q.h), 12.5, false, Al::C, g.accent);
            g.glyph(0xE76C, R::new(q.x + w - 28.0, q.y, 12.0, q.h), 10.0, g.accent);
            r.hit(q, Act::Donors(DonorAction::Show(DonorView { recent: true, all: true })));
            r.y += q.h;
        }
    }

    fn donor_face(&self, r: &mut Rows, q: R, face: R, d: &Gift) {
        let file = d.github.as_deref().and_then(|login| {
            if r.over(q) { r.g.fill(q.inset(2.0), 10.0, r.g.hover()); }
            r.hit(q, Act::Launch(format!("https://github.com/{login}"), String::new()));
            donors::avatar(login, self.ctl.0 as isize)
        });
        // 脱敏昵称 *L、*鹏 等用可见的首字代替星号。
        let label = name(d).trim_start_matches('*');
        self.face(r, face, if label.is_empty() { "?" } else { label }, file.as_deref());
    }

    fn donor_card(&self, r: &mut Rows, q: R, i: usize, d: &Gift) {
        let g = r.g;
        let tone = [0xF5AA18, 0x8496B1, 0xD5804A][i];
        let ink = if g.dark { [0xFFCF61, 0xBCCEE9, 0xFFB989] } else { [0x935900, 0x455D80, 0x984812] };
        let color = rgba(ink[i], 1.0);
        plate(g, q, 12.0);
        g.wash(q, 12.0, &[rgba(tone, 0.19), rgba(tone, 0.045)]);
        g.stroke(q.inset(0.5), 11.5, rgba(tone, 0.45), 1.0);
        let rank = R::new(q.x + 10.0, q.y + 10.0, 24.0, 20.0);
        g.fill(rank, 7.0, rgba(tone, 0.22));
        g.text(&(i + 1).to_string(), rank, 12.0, true, Al::C, color);
        let cx = q.x + q.w / 2.0;
        let size = if i == 0 { 42.0 } else { 36.0 };
        let face = R::new(cx - size / 2.0, q.y + 14.0, size, size);
        g.stroke(face.inset(-3.0), size / 2.0 + 3.0, rgba(tone, 0.68), 1.5);
        self.donor_face(r, q, face, d);
        let line = |y, h| R::new(q.x + 8.0, face.y + size + y, q.w - 16.0, h);
        let label = crate::panel::wrap_kept(g, name(d), LABEL_SIZE + 0.5, q.w - 20.0, 1);
        g.text(&label[0], line(6.0, 19.0), LABEL_SIZE, true, Al::C, g.fg());
        let price = d.price();
        let size = GROUP_TITLE.min(GROUP_TITLE * (q.w - 18.0) / g.width(&price, GROUP_TITLE, true).max(1.0));
        g.text(&price, line(26.0, 22.0), size, true, Al::C, color);
        if let Some(msg) = &d.message {
            for (i, text) in crate::panel::wrap_kept(g, msg, 11.5, q.w - 20.0, 2).iter().enumerate() {
                g.text(text, line(54.0 + i as f32 * 16.0, 16.0), 11.5, false, Al::C, g.fg2());
            }
        } else if q.h > 120.0 {
            let meta = if d.count > 1 { t!("donors.count", d.count) } else { d.date.clone() };
            g.text(&meta, line(54.0, 16.0), 11.5, false, Al::C, g.fg2());
        }
    }

    fn donor_row(&self, r: &mut Rows, q: R, rank: Option<usize>, d: &Gift) {
        let g = r.g;
        let mut x = r.x();
        if let Some(n) = rank {
            g.text(&format!("{n:02}"), R::new(x, q.y, 38.0, q.h), 11.5, true, Al::L, g.fg2());
            x += 40.0;
        }
        self.donor_face(r, q, R::new(x, q.y + (q.h - 32.0) / 2.0, 32.0, 32.0), d);
        x += 43.0;
        let price = d.price();
        let pw = g.width(&price, GROUP_TITLE, true).ceil() + 4.0;
        let width = r.e() - x - pw - 10.0;
        let meta = if d.count > 1 { t!("donors.count", d.count) } else { d.date.clone() };
        let label = crate::panel::wrap_kept(g, name(d), LABEL_SIZE + 0.5, width - 6.0, 1);
        g.text(&label[0], R::new(x, q.y + 6.0, width, 20.0), LABEL_SIZE, true, Al::L, g.fg());
        g.text(&meta, R::new(x, q.y + 26.0, width, 18.0), 11.0, false, Al::L, g.fg2());
        g.text(&price, R::new(r.e() - pw, q.y, pw, q.h), GROUP_TITLE, true, Al::R, g.fg());
        if let Some(msg) = &d.message {
            let line = crate::panel::wrap_kept(g, msg, 11.5, width - 4.0, 1);
            g.text(&line[0], R::new(x, q.y + 44.0, width, 18.0), 11.5, false, Al::L, g.fg2());
        }
    }
}
