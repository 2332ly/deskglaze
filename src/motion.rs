//! Shared timing and response for the Dock, bar, island and popups.
//! Keep spring velocity between steps, including when a target reverses mid-flight.
#[derive(Clone, Copy)]
pub struct Profile {
    rate: f32,
    pub damping: f32,
    pub bounce: f32,
    pub press: f32,
    pub travel: f32,
}
pub fn profile(style: u8) -> Profile {
    match style {
        1 => Profile {
            rate: 1.12,
            damping: 0.64,
            bounce: 1.18,
            press: 0.065,
            travel: 1.18,
        },
        2 => Profile {
            rate: 1.20,
            damping: 1.,
            bounce: 0.,
            press: 0.018,
            travel: 0.38,
        },
        _ => Profile {
            rate: 1.,
            damping: 0.76,
            bounce: 1.,
            press: 0.045,
            travel: 1.,
        },
    }
}
impl crate::config::Opts {
    pub fn motion(&self) -> Profile {
        profile(self.motion_style)
    }
    pub fn rate(&self) -> f32 {
        (self.speed * self.motion().rate).clamp(0.5, 2.)
    }
}
pub fn ease(k: f32) -> f32 {
    1. - (1. - k.clamp(0., 1.)).powi(3)
}
/// 弹簧：z 小于 1 时略微冲过头再回来
pub fn spring(x: &mut f32, v: &mut f32, to: f32, dt: f32, z: f32, w: f32) {
    // 小步积分，掉帧时也不会发散
    let n = (dt / 0.004).ceil().max(1.0);
    for _ in 0..n as i32 {
        *v += (w * w * (to - *x) - 2.0 * z * w * *v) * dt / n;
        *x += *v * dt / n;
    }
    if (to - *x).abs() < 0.5 && v.abs() < 12.0 {
        (*x, *v) = (to, 0.0);
    }
    *x = x.max(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn styles_reverse_and_settle() {
        for hz in [60., 120., 240.] {
            for style in 0..=2 {
                let p = profile(style);
                let mut x = 0.;
                let mut v = 0.;
                let dt = p.rate / hz;
                for _ in 0..(hz / 18.) as u32 {
                    spring(&mut x, &mut v, 120., dt, p.damping, 32.);
                }
                assert!(x > 0. && v > 0.);
                for _ in 0..hz as u32 {
                    spring(&mut x, &mut v, 12., dt, p.damping, 32.);
                }
                assert_eq!((x, v), (12., 0.));
            }
        }
        assert_eq!(profile(2).bounce, 0.);
        assert!(profile(1).travel > profile(0).travel);
    }
}
