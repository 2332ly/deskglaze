use super::{Device, Do, Panel};
use crate::{app::App, gear, gfx::*, popup::*};

const ROW: f32 = 46.0;
const RED: u32 = 0xFF453A;

fn icon(d: &Device, audio: bool) -> u32 {
    match d.category.as_str() {
        "Input.Mouse" => 0xE962,
        "Input.Keyboard" => 0xE92E,
        "Audio.Speaker" => 0xE7F5,
        "Communication.Headset.Bluetooth" => 0xE95B,
        _ if audio => 0xE7F6,
        _ => gear::icon(&d.name),
    }
}

impl App {
    pub fn bluetooth(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, panel: &Panel) -> (f32, f32, f32) {
        let st = panel.state.lock().unwrap().clone();
        let loading = st.devices.is_none();
        let devices = st.devices.unwrap_or_default();
        let (x, w) = (M + 12.0, RADIO_WIDTH - 24.0);
        let (fg, sub) = (g.fg(), g.fg2());
        let idle = st.busy.is_none();
        let power = devices.on.filter(|_| idle).map_or(Act::None, |on| Act::Bluetooth(Do::Power(!on)));
        self.radio_header(g, p, hits, t!("ctl.bt"), loading || !idle, Act::Bluetooth(Do::Back), (devices.on, power));

        let (mut y, mut max) = (M + 46.0, 0.0);
        if matches!(st.failed, Some(Do::Power(_))) {
            g.text(t!("bt.power_failed"), R::new(x + 8.0, y, w - 16.0, 24.0), 12.0, false, Al::L, rgba(RED, 1.0));
            y += 26.0;
        }
        if loading || devices.on != Some(true) || devices.rows.is_empty() {
            let msg = match devices.on {
                None if loading => t!("bt.scan"),
                None => t!("bt.none"),
                Some(false) => t!("bt.off"),
                Some(true) => t!("bt.empty"),
            };
            g.text(msg, R::new(x + 6.0, y, w - 12.0, 20.0), 12.0, false, Al::L, sub);
            y += 28.0;
        } else {
            g.text(t!("bt.devices"), R::new(x + 8.0, y, w - 16.0, 22.0), 11.0, true, Al::L, sub);
            y += 24.0;
            let total = devices.rows.len() as f32 * ROW;
            let sh = (self.screen.bottom - self.screen.top) as f32 / self.scale;
            let visible = total.min((sh - 280.0).clamp(120.0, 380.0));
            max = total - visible;
            let area = R::new(x, y, w, visible);
            let over = |r: R| area.has(p.mouse.0, p.mouse.1) && r.has(p.mouse.0, p.mouse.1);
            g.clip(Some(area));
            let mut q = y - p.scroll.clamp(0.0, max);
            for d in &devices.rows {
                let row = R::new(x, q, w, ROW);
                q += ROW;
                if q <= y || row.y >= y + visible { continue; }
                let id = d.id.filter(|id| devices.audio.contains(id));
                let action = id.map(|id| Do::Audio(id, !d.connected));
                let busy = action.is_some() && action == st.busy;
                let failed = action.is_some() && action == st.failed;
                let join = id.is_some() && !d.connected;
                p.hover(g, row, g.soft(9.0), idle && join && over(row));
                g.circle(x + 20.0, row.y + ROW / 2.0, 13.0, if d.connected { g.accent } else { g.track() });
                g.glyph(icon(d, id.is_some()), R::new(x + 7.0, row.y + 10.0, 26.0, 26.0), 13.0,
                    if d.connected { rgba(0xFFFFFF, 1.0) } else { fg });

                let label = if failed { t!("bt.retry") } else if join { t!("bt.connect") } else { t!("bt.disconnect") };
                let bw = (g.width(label, 12.0, false) + 24.0).max(52.0);
                let side = if id.is_some() && !busy { bw + 12.0 } else { 8.0 };
                let name_w = w - 42.0 - side;
                let name = radio_label(&d.name, |v| g.width(v, 13.0, d.connected) <= name_w);
                g.text(&name, R::new(x + 42.0, row.y + 5.0, name_w, 19.0), 13.0, d.connected, Al::L, fg);
                let status = if busy { if join { t!("wifi.joining") } else { t!("bt.leaving") } }
                    else if failed { if join { t!("bt.failed") } else { t!("bt.leave_failed") } }
                    else if d.connected { t!("state.net.on") }
                    else if matches!(d.category.as_str(), "Input.Keyboard" | "Input.Mouse") { t!("bt.wake") }
                    else { t!("state.net.off") };
                let text = R::new(x + 42.0, row.y + 24.0, name_w, 17.0);
                g.text(status, text, 11.0, false, Al::L, if failed { rgba(RED, 1.0) } else { sub });
                if let Some(pct) = d.pct.filter(|_| d.connected && !busy && !failed) {
                    let bx = text.x + g.width(status, 11.0, false) + 9.0;
                    let track = R::new(bx, text.y + 6.5, 38.0, 4.0);
                    g.fill(track, 2.0, g.track());
                    g.fill(R { w: (track.w * pct as f32 / 100.0).max(3.0), ..track }, 2.0,
                        rgba(if pct <= 20 { RED } else { 0x30D158 }, 1.0));
                    g.text(&format!("{pct}%"), R::new(bx + 44.0, text.y, 40.0, text.h), 11.0, false, Al::L, sub);
                }
                if let Some(a) = action.filter(|_| !busy) {
                    let button = R::new(x + w - bw - 4.0, row.y + 11.0, bw, 24.0);
                    let target = if join { row } else { button };
                    g.fill(button, 12.0, blend(g.card(), g.hover(), p.hover_amount(g, button, idle && over(target))));
                    g.text(label, button, 12.0, false, Al::C, if idle { fg } else { sub });
                    let top = target.y.max(area.y);
                    let bottom = (target.y + target.h).min(area.y + area.h);
                    if idle && bottom > top {
                        hits.push((R { y: top, h: bottom - top, ..target }, Act::Bluetooth(a)));
                    }
                }
            }
            g.clip(None);
            y += visible + 6.0;
        }
        g.fill(R::new(x + 4.0, y, w - 8.0, 1.0), 0.0, g.line());
        y += 5.0;
        p.radio_link(g, &mut y, hits, t!("bt.settings"), "ms-settings:bluetooth");
        (RADIO_WIDTH, y + 8.0 - M, max)
    }
}
