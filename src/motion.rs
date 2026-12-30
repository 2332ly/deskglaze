//! Shared timing and response for the Dock, bar, island and popups.
//! Keep spring velocity between steps, including when a target reverses mid-flight.
#[derive(Clone, Copy)]
pub struct Profile {
    rate: f32,
    pub damping: f32,
    pub bounce: f32,
    pub press: f32,
    pub travel: f32,
    pub panel_time: f32,
    pub spring_strength: f32,
}
pub fn profile(style: u8) -> Profile {
    match style {
        1 => Profile {
            rate: 1.0,
            damping: 0.60,
            bounce: 1.38,
            press: 0.09,
            travel: 1.55,
            panel_time: 1.34,
            spring_strength: 9.,
        },
        2 => Profile {
            rate: 1.28,
            damping: 1.,
            bounce: 0.,
            press: 0.012,
            travel: 0.,
            panel_time: 0.72,
            spring_strength: 0.,
        },
        _ => Profile {
            rate: 1.,
            damping: 0.76,
            bounce: 1.,
            press: 0.045,
            travel: 1.,
            panel_time: 1.,
            spring_strength: 7.,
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
/// Position and slope on the island's normalized animation clock. The two
/// spring curves stay inside its 8% overshoot margin. Subtle has no overshoot.
pub fn island_response(t: f32, strength: f32) -> (f32, f32) {
    let u = 1. - t;
    if strength == 0. {
        return (1. - u.powi(3), 3. * u * u);
    }
    let q = 1. + t * (2. - strength * t);
    (
        1. - u.powi(3) * q,
        u * u * (3. * q - u * (2. - 2. * strength * t)),
    )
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
    fn island_profiles_have_distinct_bounded_peaks() {
        let peak = |style| {
            let strength = profile(style).spring_strength;
            let curve = |t| island_response(t, strength);
            assert_eq!(curve(0.).0, 0.);
            assert_eq!(curve(1.), (1., 0.));
            (0..=1000)
                .map(|i| curve(i as f32 / 1000.).0)
                .fold(0., f32::max)
        };
        assert_eq!(peak(2), 1.);
        assert!((1.02..1.04).contains(&peak(0)));
        assert!((1.06..1.08).contains(&peak(1)));
    }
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
