//! Motion helpers for the native UI: springs, CSS-style easing curves and
//! short time helpers. The original Electron UI gets its "liquid" feel from
//! Framer Motion springs and CSS `linear()` curves; these are the same
//! physics, written out so every animated value can be stepped per frame.

use std::sync::OnceLock;
use std::time::Instant;

/// Seconds since the process started. Monotonic and cheap.
pub fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

pub fn clamp01(t: f64) -> f64 {
    t.clamp(0.0, 1.0)
}

pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Normalised progress of `t` through the window `[start, start + dur]`.
pub fn progress(t: f64, start: f64, dur: f64) -> f64 {
    if dur <= 0.0 {
        if t >= start { 1.0 } else { 0.0 }
    } else {
        clamp01((t - start) / dur)
    }
}

/// CSS cubic-bezier easing: solve x(s) = t, return y(s).
pub fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    let t = clamp01(t);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |s: f64| ((ax * s + bx) * s + cx) * s;
    let sample_dx = |s: f64| (3.0 * ax * s + 2.0 * bx) * s + cx;
    let mut s = t;
    for _ in 0..8 {
        let x = sample_x(s) - t;
        if x.abs() < 1e-6 {
            break;
        }
        let d = sample_dx(s);
        if d.abs() < 1e-6 {
            break;
        }
        s -= x / d;
    }
    if !(0.0..=1.0).contains(&s) || (sample_x(s) - t).abs() > 1e-4 {
        let (mut lo, mut hi) = (0.0, 1.0);
        s = t;
        for _ in 0..30 {
            let x = sample_x(s);
            if (x - t).abs() < 1e-6 {
                break;
            }
            if x < t {
                lo = s;
            } else {
                hi = s;
            }
            s = (lo + hi) * 0.5;
        }
    }
    ((ay * s + by) * s + cy) * s
}

/// `--ease-out: cubic-bezier(0.22, 1, 0.36, 1)`
pub fn ease_out(t: f64) -> f64 {
    bezier(0.22, 1.0, 0.36, 1.0, t)
}
/// `--ease-spring: cubic-bezier(0.34, 1.56, 0.64, 1)`
pub fn ease_spring(t: f64) -> f64 {
    bezier(0.34, 1.56, 0.64, 1.0, t)
}
/// Fast-in, linear-out (content veil close).
pub fn ease_in(t: f64) -> f64 {
    bezier(0.4, 0.0, 1.0, 1.0, t)
}
/// Smooth in-out for loops and pulses.
pub fn ease_in_out(t: f64) -> f64 {
    bezier(0.4, 0.0, 0.2, 1.0, t)
}
/// Flyout open curve.
pub fn ease_flyout(t: f64) -> f64 {
    bezier(0.16, 1.0, 0.3, 1.0, t)
}

/// Preview flyout open spring (`--pf-spring` in previewFlyout.css): 41
/// samples of a soft spring with about 0.5% overshoot.
const PF_SPRING: [f32; 41] = [
    0.0, 0.0172, 0.0616, 0.1238, 0.1968, 0.275, 0.3545, 0.4322, 0.5062, 0.5751, 0.6381, 0.6948, 0.7453,
    0.7896, 0.828, 0.8611, 0.8892, 0.9128, 0.9326, 0.9488, 0.9621, 0.9728, 0.9813, 0.988, 0.9932,
    0.9971, 1.0, 1.002, 1.0034, 1.0043, 1.0048, 1.005, 1.005, 1.0048, 1.0045, 1.0042, 1.0038,
    1.0034, 1.003, 1.0026, 1.0,
];

/// Spring progress for the preview flyout's open/swap animation.
pub fn preview_spring(t: f64) -> f32 {
    let t = clamp01(t) as f32;
    let x = t * (PF_SPRING.len() - 1) as f32;
    let i = (x.floor() as usize).min(PF_SPRING.len() - 2);
    let f = x - i as f32;
    PF_SPRING[i] + (PF_SPRING[i + 1] - PF_SPRING[i]) * f
}

pub fn smoothstep(t: f64) -> f64 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

/// Damped harmonic spring on one axis (Framer Motion uses the same equation).
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f64,
    pub v: f64,
    pub target: f64,
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

impl Spring {
    /// Default UI spring: stiffness 480, damping 40, mass 0.5.
    pub fn new(x: f64) -> Self {
        Self {
            x,
            v: 0.0,
            target: x,
            stiffness: 480.0,
            damping: 40.0,
            mass: 0.5,
        }
    }

    pub fn cfg(x: f64, stiffness: f64, damping: f64, mass: f64) -> Self {
        Self {
            x,
            v: 0.0,
            target: x,
            stiffness,
            damping,
            mass,
        }
    }

    /// Critically damped spring with the given response time (seconds).
    pub fn response(x: f64, response: f64) -> Self {
        let w = std::f64::consts::TAU / response.max(0.01);
        Self::cfg(x, w * w, 2.0 * w, 1.0)
    }

    /// Spring with a response time and damping ratio (1 = critical, >1 overdamped, <1 bouncy).
    pub fn bounce(x: f64, response: f64, ratio: f64) -> Self {
        let w = std::f64::consts::TAU / response.max(0.01);
        Self::cfg(x, w * w, 2.0 * ratio * w, 1.0)
    }

    pub fn set_target(&mut self, target: f64) {
        self.target = target;
    }

    pub fn snap(&mut self, x: f64) {
        self.x = x;
        self.v = 0.0;
        self.target = x;
    }

    pub fn at_target(&self) -> bool {
        (self.x - self.target).abs() < 0.0006 && self.v.abs() < 0.004
    }

    /// Advances the spring by `dt` seconds. Returns `true` once settled.
    pub fn step(&mut self, dt: f64) -> bool {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return self.at_target();
        }
        // Semi-implicit Euler with small substeps stays stable for stiff springs.
        let mut remaining = dt;
        let m = self.mass.max(0.0001);
        while remaining > 1e-9 {
            let h = remaining.min(1.0 / 360.0);
            remaining -= h;
            let a = (-self.stiffness * (self.x - self.target) - self.damping * self.v) / m;
            self.v += a * h;
            self.x += self.v * h;
        }
        if self.at_target() {
            self.x = self.target;
            self.v = 0.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_ends() {
        assert!((ease_out(0.0)).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!((ease_flyout(0.5) - 0.86).abs() < 0.1);
    }

    #[test]
    fn spring_settles() {
        let mut s = Spring::new(0.0);
        s.set_target(1.0);
        let mut t = 0.0;
        let mut settled = false;
        for _ in 0..2000 {
            settled = s.step(1.0 / 120.0);
            t += 1.0 / 120.0;
            if settled {
                break;
            }
        }
        assert!(settled && (s.x - 1.0).abs() < 0.01, "t={t} x={} v={}", s.x, s.v);
    }
}
