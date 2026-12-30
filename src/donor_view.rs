//! 关于页底部的捐赠感谢榜。只在可见行绘制头像和留言。
use super::*;
use crate::donors::{self, Gift};

const PREVIEW: usize = 10;

#[derive(Default, Clone, Copy)]
pub struct DonorView { pub recent: bool, pub all: bool }

#[derive(Clone, Debug)]
pub enum DonorAction { Recent(bool), Expand, Refresh }

fn name(d: &Gift) -> &str { d.name.as_deref().unwrap_or_else(|| t!("donors.anonymous")) }

impl App {
    pub(super) fn donor_board(&self, r: &mut Rows, view: DonorView) {
        let g = r.g;
        if r.log.is_some() {
            r.head(t!("donors.title"));
            r.seen(t!("donors.title"), t!("about.donate.more"));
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
            Some(usize::from(view.recent)), |i| Act::Donors(DonorAction::Recent(i == 1)));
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
            r.btns(vec![(&label, g.accent, Act::Donors(DonorAction::Expand))]);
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
        let label = crate::panel::wrap_kept(g, name(d), 13.5, q.w - 20.0, 1);
        g.text(&label[0], line(6.0, 19.0), 13.0, true, Al::C, g.fg());
        let price = d.price();
        let size = 16.0_f32.min(16.0 * (q.w - 18.0) / g.width(&price, 16.0, true).max(1.0));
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
        let pw = g.width(&price, 13.5, true).ceil() + 4.0;
        let width = r.e() - x - pw - 10.0;
        let meta = if d.count > 1 { t!("donors.count", d.count) } else { d.date.clone() };
        let label = crate::panel::wrap_kept(g, name(d), 13.5, width - 6.0, 1);
        g.text(&label[0], R::new(x, q.y + 6.0, width, 20.0), 13.0, true, Al::L, g.fg());
        g.text(&meta, R::new(x, q.y + 26.0, width, 18.0), 11.0, false, Al::L, g.fg2());
        g.text(&price, R::new(r.e() - pw, q.y, pw, q.h), 13.5, true, Al::R, g.fg());
        if let Some(msg) = &d.message {
            let line = crate::panel::wrap_kept(g, msg, 11.5, width - 4.0, 1);
            g.text(&line[0], R::new(x, q.y + 44.0, width, 18.0), 11.5, false, Al::L, g.fg2());
        }
    }
}
