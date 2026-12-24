//! UI sound design for the native build, ported 1:1 from the Electron app's
//! Web Audio engine (`src/lib/soundEffects.ts`).
//!
//! Every sound is built from the same three ingredients, so the app speaks
//! with one voice:
//!   - touch: a very short band-passed noise tick (a fingertip on glass)
//!   - body:  a damped sine, like a small struck piece of wood or glass
//!   - air:   a soft filtered-noise swell for things that move (the shelf)
//! All pitches come from one scale (D major pentatonic), every attack eases in
//! over a millisecond or two, and everything goes through one bus with a
//! gentle high cut (low-pass at 7 kHz). The sounds are synthesised offline into
//! small 16-bit mono WAV buffers, cached for the life of the process, and
//! played through `PlaySoundW` from memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snd {
    Dial,
    Toggle(bool),
    Tap,
    Delete,
    Expand(bool),
    CardExpand(bool),
    Retract,
    Beacon,
    EdgeExpand,
}

// ── Scale (D major pentatonic) ─────────────────────────────────────────────
const D4: f64 = 293.66;
const A4: f64 = 440.0;
const D5: f64 = 587.33;
const E5: f64 = 659.26;
const FS5: f64 = 739.99;
const A5: f64 = 880.0;
const B5: f64 = 987.77;
const D6: f64 = 1174.66;
const A6: f64 = 1760.0;

const SR: f64 = 48_000.0;
const PI: f64 = std::f64::consts::PI;
/// The Web Audio engine schedules every sound 4 ms ahead of the context clock.
const PRE: f64 = 0.004;

// ── Engine state ───────────────────────────────────────────────────────────

static ENABLED: AtomicBool = AtomicBool::new(true);

struct Engine {
    wavs: [Option<&'static [u8]>; 12],
    last: [Option<Instant>; 12],
    rng: u64,
}

static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();

fn engine() -> &'static Mutex<Engine> {
    ENGINE.get_or_init(|| {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
            | 1;
        Mutex::new(Engine {
            wavs: [None; 12],
            last: [None; 12],
            rng: seed ^ 0x2545_f491_4f6c_dd1d,
        })
    })
}

/// Enables or disables all UI sounds (the `soundEffects` setting).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

// ── Sound variants ─────────────────────────────────────────────────────────

fn variant(snd: Snd) -> usize {
    match snd {
        Snd::Dial => 0,
        Snd::Toggle(true) => 1,
        Snd::Toggle(false) => 2,
        Snd::Tap => 3,
        Snd::Delete => 4,
        Snd::Expand(true) => 5,
        Snd::Expand(false) => 6,
        Snd::CardExpand(true) => 7,
        Snd::CardExpand(false) => 8,
        Snd::Retract => 9,
        Snd::Beacon => 10,
        Snd::EdgeExpand => 11,
    }
}

/// Synthesises and caches every sound ahead of time. Call from a worker
/// thread at startup so the first shelf open never waits on audio rendering.
pub fn prewarm() {
    let mut eng = match engine().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    for key in 0..12 {
        if eng.wavs[key].is_none() {
            let bytes = render_variant(key, &mut eng.rng);
            let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
            eng.wavs[key] = Some(leaked);
        }
    }
}

/// Minimum gap between repeats of the same sound, in seconds (from `play`).
const MIN_GAP: [f64; 12] = [
    0.025, 0.03, 0.03, 0.03, 0.04, 0.05, 0.05, 0.05, 0.05, 0.1, 0.1, 0.1,
];

/// Plays a sound (respects the enabled flag and the repeat guard).
pub fn play(snd: Snd) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let key = variant(snd);
    let gap = Duration::from_secs_f64(MIN_GAP[key]);
    let wav: &'static [u8] = {
        let mut eng = match engine().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let now = Instant::now();
        if let Some(prev) = eng.last[key] {
            if now.duration_since(prev) < gap {
                return;
            }
        }
        eng.last[key] = Some(now);
        if eng.wavs[key].is_none() {
            let bytes = render_variant(key, &mut eng.rng);
            let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
            eng.wavs[key] = Some(leaked);
        }
        eng.wavs[key].unwrap_or(&[])
    };
    if wav.is_empty() {
        return;
    }
    play_wav(wav);
}

#[cfg(windows)]
fn play_wav(wav: &'static [u8]) {
    use windows_sys::Win32::Media::Audio::{
        PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT,
    };
    unsafe {
        PlaySoundW(
            wav.as_ptr() as *const u16,
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

#[cfg(not(windows))]
fn play_wav(_wav: &'static [u8]) {}

// ── Events and synthesis ───────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Ev {
    Touch {
        at: f64,
        freq: f64,
        level: f64,
        decay: f64,
        q: f64,
    },
    Body {
        at: f64,
        freq: f64,
        level: f64,
        decay: f64,
        attack: f64,
        glide: f64,
        partial: Option<(f64, f64)>,
    },
    Air {
        at: f64,
        from: f64,
        to: f64,
        level: f64,
        dur: f64,
    },
}

impl Ev {
    fn end(&self) -> f64 {
        match *self {
            Ev::Touch { at, decay, .. } => at + 0.0008 + decay + 0.02,
            Ev::Body { at, decay, attack, .. } => at + attack + decay + 0.02,
            Ev::Air { at, dur, .. } => at + dur + 0.02,
        }
    }
}

fn touch(at: f64, freq: f64, level: f64, decay: f64, q: f64) -> Ev {
    Ev::Touch { at: PRE + at, freq, level, decay, q }
}

fn body(at: f64, freq: f64, level: f64, decay: f64) -> Ev {
    Ev::Body {
        at: PRE + at,
        freq,
        level,
        decay,
        attack: 0.0015,
        glide: 1.0,
        partial: None,
    }
}

fn body_opts(
    at: f64,
    freq: f64,
    level: f64,
    decay: f64,
    attack: f64,
    glide: f64,
    partial: Option<(f64, f64)>,
) -> Ev {
    Ev::Body {
        at: PRE + at,
        freq,
        level,
        decay,
        attack,
        glide,
        partial,
    }
}

fn air(at: f64, from: f64, to: f64, level: f64, dur: f64) -> Ev {
    Ev::Air { at: PRE + at, from, to, level, dur }
}

/// Returns `(master level, events)` for a sound variant. Matches the `play`
/// calls and sound definitions in `soundEffects.ts`.
fn spec(key: usize) -> (f64, Vec<Ev>) {
    match key {
        0 => (
            0.42,
            vec![
                touch(0.0, 3600.0, 0.62, 0.009, 1.4),
                body(0.0, A6, 0.14, 0.018),
            ],
        ),
        1 => (
            0.42,
            vec![
                touch(0.0, 2800.0, 0.36, 0.014, 1.0),
                body_opts(0.0, B5, 0.19, 0.05, 0.0015, 1.0, Some((2.76, 0.25))),
            ],
        ),
        2 => (
            0.42,
            vec![
                touch(0.0, 2200.0, 0.36, 0.014, 1.0),
                body_opts(0.0, FS5, 0.18, 0.05, 0.0015, 1.0, Some((2.76, 0.25))),
            ],
        ),
        3 => (
            0.4,
            vec![
                touch(0.0, 2600.0, 0.56, 0.012, 1.0),
                body(0.0, A5, 0.23, 0.03),
            ],
        ),
        4 => (
            0.55,
            vec![
                touch(0.0, 1500.0, 0.27, 0.022, 0.8),
                body_opts(0.0, D5, 0.16, 0.09, 0.0015, 0.8, None),
                air(0.0, 2400.0, 500.0, 0.047, 0.12),
            ],
        ),
        5 => (
            1.42,
            vec![
                touch(0.0, 2400.0, 0.07, 0.012, 1.0),
                body_opts(0.0, D5, 0.042, 0.06, 0.0015, 1.0, Some((2.0, 0.2))),
                body_opts(0.045, A5, 0.042, 0.08, 0.004, 1.0, Some((2.0, 0.2))),
            ],
        ),
        6 => (
            1.42,
            vec![
                touch(0.0, 2400.0, 0.07, 0.012, 1.0),
                body_opts(0.0, A5, 0.042, 0.06, 0.0015, 1.0, Some((2.0, 0.2))),
                body_opts(0.045, D5, 0.042, 0.08, 0.004, 1.0, Some((2.0, 0.2))),
            ],
        ),
        7 => (
            1.39,
            vec![
                touch(0.0, 2400.0, 0.066, 0.014, 1.0),
                body_opts(0.0, E5, 0.038, 0.07, 0.0015, 1.0, Some((2.0, 0.25))),
                body_opts(0.05, B5, 0.038, 0.12, 0.004, 1.0, Some((2.0, 0.25))),
                air(0.0, 700.0, 2600.0, 0.012, 0.12),
            ],
        ),
        8 => (
            1.39,
            vec![
                touch(0.0, 2400.0, 0.066, 0.014, 1.0),
                body_opts(0.0, B5, 0.038, 0.07, 0.0015, 1.0, Some((2.0, 0.25))),
                body_opts(0.05, E5, 0.038, 0.09, 0.004, 1.0, Some((2.0, 0.25))),
                air(0.0, 2600.0, 700.0, 0.01, 0.1),
            ],
        ),
        9 => (
            1.8,
            vec![
                air(0.0, 2200.0, 380.0, 0.037, 0.2),
                touch(0.15, 1200.0, 0.05, 0.016, 0.8),
                body_opts(0.15, D4, 0.08, 0.09, 0.0015, 1.0, Some((2.0, 0.15))),
            ],
        ),
        10 => (
            0.77,
            vec![body_opts(0.0, D6, 0.037, 0.2, 0.004, 1.0, Some((2.0, 0.3)))],
        ),
        11 => (
            0.55,
            vec![
                touch(0.0, 1400.0, 0.16, 0.016, 0.8),
                body_opts(0.0, A4, 0.2, 0.08, 0.0015, 1.0, Some((2.0, 0.15))),
                air(0.0, 380.0, 2200.0, 0.12, 0.2),
            ],
        ),
        _ => (0.0, Vec::new()),
    }
}

struct Rng(u64);

impl Rng {
    fn next_unit(&mut self) -> f64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((v >> 11) as f64) / ((1u64 << 53) as f64)
    }
    /// Uniform noise in [-1, 1).
    fn noise(&mut self) -> f64 {
        self.next_unit() * 2.0 - 1.0
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn empty() -> Self {
        Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }

    fn norm(freq: f64, q: f64) -> (f64, f64, f64) {
        let f = freq.clamp(10.0, SR * 0.45);
        let w0 = 2.0 * PI * f / SR;
        let cos = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.0001));
        (w0, cos, alpha)
    }

    fn lowpass(&mut self, freq: f64, q_db: f64) {
        // Web Audio interprets Q for low-pass/high-pass filters in dB.
        let q = 10f64.powf(q_db / 20.0);
        let (_w0, cos, alpha) = Self::norm(freq, q);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 - cos) * 0.5) / a0;
        self.b1 = (1.0 - cos) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn bandpass(&mut self, freq: f64, q: f64) {
        let (_w0, cos, alpha) = Self::norm(freq, q);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Web Audio envelope: 0.0001 at `at`, linear ramp to `peak` over `attack`,
/// then exponential decay back to 0.0001 over `decay`.
#[inline]
fn env_web(u: f64, peak: f64, attack: f64, decay: f64) -> f64 {
    if u < 0.0 {
        return 0.0;
    }
    if u < attack {
        let k = if attack > 0.0 { u / attack } else { 1.0 };
        return 0.0001 + (peak - 0.0001) * k;
    }
    let d = u - attack;
    if d < decay {
        return peak * (0.0001 / peak.max(1e-9)).powf(d / decay);
    }
    0.0
}

fn render_variant(key: usize, rng_seed: &mut u64) -> Vec<u8> {
    let (level, events) = spec(key);
    if events.is_empty() {
        return Vec::new();
    }
    let mut end = 0.0f64;
    for e in &events {
        end = end.max(e.end());
    }
    let total = (end + 0.02).max(0.05);
    let n = (total * SR).ceil() as usize;
    let mut buf = vec![0.0f64; n];
    let mut rng = Rng(rng_seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1);

    for ev in &events {
        match *ev {
            Ev::Touch { at, freq, level: peak, decay, q } => {
                // vary(freq, 0.04)
                let f = freq * (1.0 + (rng.next_unit() * 2.0 - 1.0) * 0.04);
                let mut band = Biquad::empty();
                band.bandpass(f, q);
                let i0 = (at * SR).round().max(0.0) as usize;
                let len = ((0.0008 + decay + 0.02) * SR).ceil() as usize;
                for i in 0..len {
                    let idx = i0 + i;
                    if idx >= n {
                        break;
                    }
                    let u = i as f64 / SR;
                    let x = rng.noise();
                    let y = band.process(x);
                    buf[idx] += y * env_web(u, peak, 0.0008, decay);
                }
            }
            Ev::Body { at, freq, level: peak, decay, attack, glide, partial } => {
                let mut voice = |pitch: f64, p_peak: f64, p_decay: f64| {
                    let i0 = (at * SR).round().max(0.0) as usize;
                    let len = ((attack + p_decay + 0.02) * SR).ceil() as usize;
                    let tg = attack + p_decay * 0.5;
                    let mut phase = 0.0f64;
                    for i in 0..len {
                        let idx = i0 + i;
                        if idx >= n {
                            break;
                        }
                        let u = i as f64 / SR;
                        // Frequency: constant until `at`, exponential glide to
                        // pitch*glide over the first half of the decay, then held.
                        let f = if u < tg && (glide - 1.0).abs() > 1e-9 {
                            pitch * glide.powf(u / tg)
                        } else if (glide - 1.0).abs() > 1e-9 {
                            pitch * glide
                        } else {
                            pitch
                        };
                        phase += 2.0 * PI * f / SR;
                        let s = phase.sin() * env_web(u, p_peak, attack, p_decay);
                        buf[idx] += s;
                    }
                };
                voice(freq, peak, decay);
                if let Some((ratio, p_level)) = partial {
                    voice(freq * ratio, peak * p_level, decay * 0.45);
                }
            }
            Ev::Air { at, from, to, level: peak, dur } => {
                let mut lp = Biquad::empty();
                lp.lowpass(from, 0.7);
                let i0 = (at * SR).round().max(0.0) as usize;
                let len = ((dur + 0.02) * SR).ceil() as usize;
                let ratio = (to / from).max(1e-6);
                for i in 0..len {
                    let idx = i0 + i;
                    if idx >= n {
                        break;
                    }
                    let u = i as f64 / SR;
                    if i % 16 == 0 {
                        let f = if u >= dur {
                            to
                        } else {
                            from * ratio.powf(u / dur)
                        };
                        lp.lowpass(f, 0.7);
                    }
                    let x = rng.noise();
                    let y = lp.process(x);
                    // Gain: 0.0001 -> level (linear, 40% of dur) -> 0.0001 (exp, at dur).
                    let env = if u < dur * 0.4 {
                        0.0001 + (peak - 0.0001) * (u / (dur * 0.4))
                    } else if u < dur {
                        peak * (0.0001 / peak.max(1e-9)).powf((u - dur * 0.4) / (dur * 0.6))
                    } else {
                        0.0001
                    };
                    buf[idx] += y * env;
                }
            }
        }
    }

    // Shared output chain: one gentle high cut at 7 kHz (Q 0.5), then the
    // per-sound master gain from the `play` call.
    let mut bus = Biquad::empty();
    bus.lowpass(7000.0, 0.5);
    let n = buf.len();
    for v in buf.iter_mut() {
        *v = bus.process(*v) * level;
    }

    // Tiny fades at both ends so the WAV can never click, and clamp to [-1, 1].
    let fade = ((0.0015 * SR) as usize).min(n / 2);
    for i in 0..fade {
        let k = i as f64 / fade as f64;
        buf[i] *= k;
        buf[n - 1 - i] *= k;
    }
    let mut pcm: Vec<i16> = Vec::with_capacity(n);
    let mut peak_abs = 0.0f64;
    for v in &buf {
        let c = v.clamp(-1.0, 1.0);
        peak_abs = peak_abs.max(c.abs());
        pcm.push((c * 32767.0).round() as i16);
    }
    // Guard against a silent buffer (should never happen for a real sound).
    if peak_abs < 1e-5 {
        return Vec::new();
    }

    // WAV container: RIFF/WAVE, PCM, mono, 16-bit.
    let data_len = (pcm.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&(SR as u32).to_le_bytes());
    wav.extend_from_slice(&((SR as u32) * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for s in &pcm {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

/// Keeps the per-variant cache inspectable for tests.
#[cfg(test)]
fn cached_count() -> usize {
    engine()
        .lock()
        .map(|e| e.wavs.iter().filter(|w| w.is_some()).count())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_wav(wav: &[u8]) -> (u32, u16, u16, usize) {
        assert!(wav.len() > 44, "wav too short");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        let fmt = u32::from_le_bytes(wav[16..20].try_into().unwrap());
        assert_eq!(fmt, 16);
        let audio_format = u16::from_le_bytes(wav[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(wav[22..24].try_into().unwrap());
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
        let bits = u16::from_le_bytes(wav[34..36].try_into().unwrap());
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(audio_format, 1);
        assert_eq!(channels, 1);
        assert_eq!(bits, 16);
        assert_eq!(rate as f64, SR);
        assert_eq!(wav.len(), 44 + data_len, "data length matches file size");
        let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_len, 36 + data_len);
        (rate, channels, bits, data_len)
    }

    #[test]
    fn every_variant_renders_valid_audio() {
        for key in 0..12usize {
            let mut seed = 0x1234_5678u64 + key as u64;
            let wav = render_variant(key, &mut seed);
            let (_rate, _ch, _bits, data_len) = parse_wav(&wav);
            assert!(data_len > 400, "variant {key} too short: {data_len}");
            let samples: Vec<i16> = wav[44..]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            let energy: f64 = samples.iter().map(|s| (*s as f64).powi(2)).sum();
            assert!(peak > 100, "variant {key} near silent (peak {peak})");
            assert!(peak < 32767, "variant {key} clipped (peak {peak})");
            assert!(energy > 0.0);
            // No large click at the boundaries.
            assert!(samples[0].unsigned_abs() < 300);
            assert!(samples[samples.len() - 1].unsigned_abs() < 300);
        }
    }

    #[test]
    fn enabled_flag_and_gap_guard() {
        set_enabled(false);
        play(Snd::Tap);
        set_enabled(true);
        // First call fills the cache, a second immediate call is guarded.
        play(Snd::Tap);
        assert!(cached_count() >= 1);
        play(Snd::Tap);
        assert_eq!(cached_count(), 1);
        play(Snd::Toggle(true));
        assert!(cached_count() >= 2);
    }
}
