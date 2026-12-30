//! Drag a live preview. Only the outline moves until a valid drop is confirmed.
use crate::{
    app::App,
    gfx::{rgba, Surface, R},
    popup::{Act, Kind},
    tasks, view, SURF_CLASS,
};
use windows::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
pub const TIMER: usize = 109;

pub struct Drag {
    pub owner: isize,
    target: isize,
    pid: u32,
    start: POINT,
    size: (i32, i32),
    monitor: isize,
    resizable: bool,
    moving: bool,
    hint: Option<Surface>,
}

fn landing(w: RECT, p: POINT, size: (i32, i32), resize: bool, edge: i32) -> RECT {
    let (width, height) = (w.right - w.left, w.bottom - w.top);
    let (x, y) = (p.x, p.y);
    if resize && (x <= w.left + edge || x >= w.right - edge) {
        let mid = w.left + width / 2;
        let (left, right) = if x <= w.left + edge {
            (w.left, mid)
        } else {
            (mid, w.right)
        };
        let (top, bottom) = if y <= w.top + edge * 3 {
            (w.top, w.top + height / 2)
        } else if y >= w.bottom - edge * 3 {
            (w.top + height / 2, w.bottom)
        } else {
            (w.top, w.bottom)
        };
        return RECT {
            left,
            top,
            right,
            bottom,
        };
    }
    let (a, b) = if resize {
        (size.0.min(width), size.1.min(height))
    } else {
        size
    };
    let left = (x - a / 2).clamp(w.left, (w.right - a).max(w.left));
    let top = (y - b / 2).clamp(w.top, (w.bottom - b).max(w.top));
    RECT {
        left,
        top,
        right: left + a,
        bottom: top + b,
    }
}

fn cursor() -> Option<POINT> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok().map(|_| pt)
}

impl App {
    pub fn haul_begin(&mut self, h: isize, x: i32, y: i32) -> bool {
        let Some(p) = self
            .pop
            .as_mut()
            .filter(|p| p.surf.hwnd.0 as isize == h && matches!(p.kind, Kind::Preview(_)))
        else {
            return false;
        };
        p.mouse = p.surf.to_logical(x, y);
        let Some(Act::Activate(target)) = p.hit_act() else {
            return false;
        };
        let Some(start) = cursor() else { return false };
        let win = tasks::hw(target);
        let mut r = RECT::default();
        let mut pid = 0;
        unsafe {
            if GetWindowThreadProcessId(win, Some(&mut pid)) == 0
                || GetWindowRect(win, &mut r).is_err()
            {
                return false;
            }
            if IsIconic(win).as_bool() || IsZoomed(win).as_bool() {
                let mut placement = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as _,
                    ..Default::default()
                };
                if GetWindowPlacement(win, &mut placement).is_ok() {
                    r = placement.rcNormalPosition;
                }
            }
            self.haul = Some(Drag {
                owner: h,
                target,
                pid,
                start,
                size: ((r.right - r.left).max(1), (r.bottom - r.top).max(1)),
                monitor: crate::view::mon_at(
                    r.left + (r.right - r.left) / 2,
                    r.top + (r.bottom - r.top) / 2,
                ),
                resizable: GetWindowLongW(win, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0,
                moving: false,
                hint: None,
            });
            (p.glance, p.glancing) = (None, 0);
            SetCapture(p.surf.hwnd);
        }
        self.timer(TIMER, 16);
        true
    }
    pub fn haul_cancel(&mut self) {
        self.untimer(TIMER);
        if let Some(d) = self.haul.take() {
            unsafe {
                if GetCapture() == tasks::hw(d.owner) {
                    let _ = ReleaseCapture();
                }
            }
        }
        self.timer(crate::app::T_LEAVE, 220);
    }
    pub fn haul_poll(&mut self, up: bool) {
        let Some(d) = self.haul.as_mut() else {
            return self.untimer(TIMER);
        };
        let Some(p) = cursor() else {
            return self.haul_cancel();
        };
        let win = tasks::hw(d.target);
        let mut pid = 0;
        if unsafe {
            GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0
                || GetWindowThreadProcessId(win, Some(&mut pid)) == 0
                || pid != d.pid
        } {
            self.haul_cancel();
            self.close_pop_ex(false);
            return;
        }
        let release = up || unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 };
        d.moving |=
            (p.x - d.start.x).abs().max((p.y - d.start.y).abs()) >= (6. * self.scale) as i32;
        let target = d.target;
        if !d.moving {
            if release {
                self.haul_cancel();
                if self
                    .pop
                    .as_ref()
                    .is_some_and(|p| matches!(p.hit_act(),Some(Act::Activate(w)) if w==target))
                {
                    self.run(Act::Activate(target));
                }
            }
            return;
        }
        let mon = view::mon_at(p.x, p.y);
        let Some(work) = view::work_of(mon).filter(|r| r.right > r.left && r.bottom > r.top) else {
            return self.haul_cancel();
        };
        let back = self.pop.as_ref().is_some_and(|pop| pop.under_cursor())
            || self.bar.cursor_over()
            || self.dock.cursor_over();
        let dpi = |m| {
            if self.mon == m {
                self.scale
            } else {
                self.rest
                    .iter()
                    .find(|v| v.mon == m)
                    .map_or(self.scale, |v| v.scale)
            }
        };
        let k = if d.resizable {
            dpi(mon) / dpi(d.monitor).max(0.25)
        } else {
            1.
        };
        let rect = landing(
            work,
            p,
            (
                (d.size.0 as f32 * k).round() as i32,
                (d.size.1 as f32 * k).round() as i32,
            ),
            d.resizable,
            (18. * dpi(mon)) as i32,
        );
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if release {
            self.haul_cancel();
            self.close_pop_ex(false);
            if !back {
                unsafe {
                    if IsIconic(win).as_bool() || IsZoomed(win).as_bool() {
                        let _ = ShowWindowAsync(win, SW_RESTORE);
                    }
                    let _ = SetWindowPos(
                        win,
                        None,
                        rect.left,
                        rect.top,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                    );
                    self.win_show(target);
                }
            }
            return;
        }
        if back {
            if let Some(s) = &d.hint {
                s.show(false);
            }
            return;
        }
        if d.hint.is_none() {
            d.hint = Surface::bare(SURF_CLASS, false, 1.).ok();
            if let Some(s) = &d.hint {
                s.pass();
            }
        }
        if let Some(s) = d.hint.as_mut() {
            if (s.w, s.h) != (width, height) {
                s.place(rect.left, rect.top, width, height);
                s.draw(&self.g, |g| {
                    let r = R::new(1.5, 1.5, width as f32 - 3., height as f32 - 3.);
                    g.fill(r, 10., rgba(0x478EFF, 0.14));
                    g.stroke(r, 10., rgba(0x559BFF, 0.96), 2.5);
                });
            } else if (s.x, s.y) != (rect.left, rect.top) {
                s.shift(rect.left, rect.top);
            }
            if !s.shown.get() {
                s.show(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_screen_and_snap() {
        let w = RECT {
            left: -1600,
            top: 40,
            right: 0,
            bottom: 1040,
        };
        let at = |x, y| landing(w, POINT { x, y }, (600, 400), true, 16);
        assert_eq!(at(-1599, 500), RECT { right: -800, ..w });
        assert_eq!(
            at(-1, 1000),
            RECT {
                left: -800,
                top: 540,
                ..w
            }
        );
        assert_eq!(
            at(-500, 200),
            RECT {
                left: -800,
                top: 40,
                right: -200,
                bottom: 440
            }
        );
        assert_eq!(
            landing(w, POINT { x: -10, y: 30 }, (800, 600), false, 20).left,
            -800
        );
    }
}
