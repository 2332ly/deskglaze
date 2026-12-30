//! 插件市场的图标和推荐横幅。使用逻辑坐标绘制，按窗口宽度缩放。
use super::*;

pub(super) fn storefront(g: &Gfx, x: f32, y: f32, ink: C) {
    g.poly(&[(x - 6.5, y + 1.0), (x - 6.5, y + 7.0), (x + 6.5, y + 7.0), (x + 6.5, y + 1.0)], ink, 1.5);
    let point = |(dx, dy): (f32, f32)| (x + dx, y + dy);
    let roof = [(-8., -1.), (-5.5, -7.), (5.5, -7.), (8., -1.), (7., 0.5), (5.5, 1.), (4., 0.5), (2.7, -1.),
                (1.5, 0.5), (0., 1.), (-1.5, 0.5), (-2.7, -1.), (-4., 0.5), (-5.5, 1.), (-7., 0.5), (-8., -1.)];
    g.poly(&roof.map(point), ink, 1.5);
}

pub(super) fn backdrop(g: &Gfx, c: R) {
    if g.dry.get() { return; }
    g.gradient(c, 14.0, &[rgba(0x080A4C, 1.0), rgba(0x173BCA, 1.0), rgba(0x1757F0, 1.0)], (c.x + c.w, c.y));
    g.wash(c, 14.0, &[rgba(0x020646, 0.40), rgba(0x448AFF, 0.0), rgba(0x3E02B5, 0.68)]);
    // 波纹只在右侧亮起，左侧留给标题和说明。
    let Some(mask) = g.round(c, 14.0) else { return };
    g.layer(c, &mask, 1.0);
    for (angle, tint) in [(0.0, 0x43E8FF), (0.72, 0xC195FF)] {
        let wave: [_; 77] = std::array::from_fn(|i| {
            let u = i as f32 / 76.0;
            let v = 0.81 - 0.72 * u.powi(3) + 0.18 * (u * 9.0 + angle).sin() + 0.32 * angle;
            (c.x + c.w * (0.17 + u * 0.86), c.y + c.h * v)
        });
        for (w, a) in [(44.0, 0.06), (22.0, 0.10), (10.0, 0.17), (4.0, 0.34), (1.5, 0.90)] {
            g.poly(&wave, rgba(tint, a), w);
        }
        g.poly(&wave, rgba(0xFFFFFF, 0.82), 0.8);
    }
    g.unlayer();
    g.gradient(c, 14.0, &[rgba(0x070846, 1.0), rgba(0x10127A, 0.85), rgba(0x112080, 0.0)], (c.x + c.w * 0.67, c.y));
}

/// 灵动岛推荐位的播放示意。其他推荐插件使用清单中的预览图。
pub(super) fn island(g: &Gfx, q: R) {
    if g.dry.get() { return; }
    let (x, y) = (q.x + q.w / 2.0, q.y + q.h / 2.0);
    g.zoom((x, y), (q.w / 280.0).min(q.h / 82.0), || {
        let pill = R::new(x - 134.0, y - 34.0, 268.0, 68.0);
        for i in 1..=12 {
            let d = i as f32 * 1.5;
            g.fill(pill.inset(-d), 34.0 + d, rgba(0x52CBFF, 0.19 / i as f32));
        }
        g.wash(pill, 34.0, &[rgba(0x15182B, 1.0), rgba(0x02030B, 1.0), rgba(0x050517, 1.0)]);
        g.stroke(pill, 34.0, rgba(0xAFFDFF, 0.94), 1.2);
        let art = R::new(x - 117.0, y - 22.0, 44.0, 44.0);
        g.gradient(art, 9.0, &[rgba(0x5934E8, 1.0), rgba(0xFC83AC, 1.0), rgba(0xFFCA68, 1.0)], (art.x + 36.0, art.y + 42.0));
        g.glyph(0xE8D6, art, 23.0, rgba(0xFFFFFF, 1.0));
        for (i, h) in [9., 14., 22., 12., 27., 36., 21., 13., 19., 7., 5., 10., 22., 27., 15., 10., 5.].into_iter().enumerate() {
            let color = mix(rgba(0x16EFD0, 1.0), rgba(0x4C8EFF, 1.0), i as f32 / 16.0);
            g.fill(R::new(x - 53.0 + i as f32 * 7.0, y - h / 2.0, 3.6, h), 1.8, color);
        }
        for dx in [91.0, 101.0] { g.fill(R::new(x + dx, y - 11.0, 5.0, 22.0), 2.5, rgba(0xFFFFFF, 0.98)); }
    });
}
