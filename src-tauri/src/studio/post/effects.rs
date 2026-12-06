//! Built-in effects (milestone E6c): compressor, delay and reverb, in that fixed order.
//!
//! They run in the editor's edit list (`{"op":"fx", ...}`) and on mixer tracks (`tracks[].fx`,
//! after the EQ), so preview and export use this one implementation. Each effect is optional;
//! an absent one costs nothing. Delay and reverb add their wet signal to the untouched dry
//! signal (`mix` scales the wet part only), and their tails stop where the audio they run on
//! ends: they do not make a track longer.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Effects {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressor: Option<Compressor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<Delay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<Reverb>,
}

/// Feed-forward, stereo-linked compressor on a short RMS level, with a soft knee.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compressor {
    /// dBFS RMS where compression starts (centre of the knee).
    pub threshold_db: f64,
    pub ratio: f64,
    #[serde(default = "d_attack")]
    pub attack_ms: f64,
    #[serde(default = "d_release")]
    pub release_ms: f64,
    #[serde(default = "d_knee")]
    pub knee_db: f64,
    /// Gain after compression.
    #[serde(default)]
    pub makeup_db: f64,
}

/// Echo: a stereo delay line with feedback, a low-pass in the feedback path and optional
/// ping-pong (echoes alternate left and right).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delay {
    pub time_ms: f64,
    /// Share of each echo fed back, 0 .. 0.9.
    #[serde(default = "d_feedback")]
    pub feedback: f64,
    /// Level of the echoes, 0 .. 1.
    #[serde(default = "d_mix")]
    pub mix: f64,
    #[serde(default)]
    pub ping_pong: bool,
    /// Low-pass corner in the feedback path, Hz; 0 = off.
    #[serde(default = "d_delay_cut")]
    pub high_cut_hz: f64,
}

/// Room reverb: Schroeder–Moorer (Freeverb) network of 8 damped combs and 4 all-passes per
/// channel, right channel detuned for width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reverb {
    /// Room size 0 .. 1 (longer decay).
    pub size: f64,
    /// High-frequency damping 0 .. 1 (darker tail).
    #[serde(default = "d_damping")]
    pub damping: f64,
    /// Level of the reverb, 0 .. 1.
    #[serde(default = "d_mix")]
    pub mix: f64,
    #[serde(default)]
    pub predelay_ms: f64,
    /// Stereo width of the tail, 0 (mono) .. 1.
    #[serde(default = "d_width")]
    pub width: f64,
}

fn d_attack() -> f64 {
    10.0
}
fn d_release() -> f64 {
    150.0
}
fn d_knee() -> f64 {
    6.0
}
fn d_feedback() -> f64 {
    0.35
}
fn d_mix() -> f64 {
    0.25
}
fn d_delay_cut() -> f64 {
    6000.0
}
fn d_damping() -> f64 {
    0.5
}
fn d_width() -> f64 {
    1.0
}

fn within(name: &str, x: f64, lo: f64, hi: f64) -> Result<(), String> {
    if x.is_finite() && x >= lo && x <= hi { Ok(()) } else { Err(format!("{name} {x} is outside {lo}..{hi}")) }
}

impl Effects {
    pub fn is_active(&self) -> bool {
        self.compressor.is_some() || self.delay.is_some() || self.reverb.is_some()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(c) = &self.compressor {
            within("compressor threshold (dB)", c.threshold_db, -60.0, 0.0)?;
            within("compressor ratio", c.ratio, 1.0, 20.0)?;
            within("compressor attack (ms)", c.attack_ms, 0.1, 200.0)?;
            within("compressor release (ms)", c.release_ms, 10.0, 2000.0)?;
            within("compressor knee (dB)", c.knee_db, 0.0, 24.0)?;
            within("compressor makeup (dB)", c.makeup_db, 0.0, 24.0)?;
        }
        if let Some(d) = &self.delay {
            within("delay time (ms)", d.time_ms, 1.0, 2000.0)?;
            within("delay feedback", d.feedback, 0.0, 0.9)?;
            within("delay mix", d.mix, 0.0, 1.0)?;
            if d.high_cut_hz != 0.0 {
                within("delay high cut (Hz)", d.high_cut_hz, 200.0, 20000.0)?;
            }
        }
        if let Some(r) = &self.reverb {
            within("reverb size", r.size, 0.0, 1.0)?;
            within("reverb damping", r.damping, 0.0, 1.0)?;
            within("reverb mix", r.mix, 0.0, 1.0)?;
            within("reverb pre-delay (ms)", r.predelay_ms, 0.0, 200.0)?;
            within("reverb width", r.width, 0.0, 1.0)?;
        }
        Ok(())
    }
}

/// Run the chain over `frames` in place.
pub fn apply_frames(frames: &mut [[f32; 2]], sr: u32, fx: &Effects) {
    if let Some(c) = &fx.compressor {
        compress(frames, sr, c);
    }
    if let Some(d) = &fx.delay {
        delay(frames, sr, d);
    }
    if let Some(r) = &fx.reverb {
        reverb(frames, sr, r);
    }
}

fn coef(ms: f64, sr: u32) -> f64 {
    (-1.0 / (ms / 1000.0 * sr as f64).max(1.0)).exp()
}

/// Gain reduction (dB, >= 0) for a level `over` dB above the threshold.
fn reduction(over: f64, ratio: f64, knee: f64) -> f64 {
    let slope = 1.0 - 1.0 / ratio;
    let k = knee / 2.0;
    if over <= -k {
        0.0
    } else if over >= k || k == 0.0 {
        slope * over.max(0.0)
    } else {
        slope * (over + k).powi(2) / (4.0 * k)
    }
}

/// Returns the largest gain reduction applied, in dB.
pub fn compress(frames: &mut [[f32; 2]], sr: u32, c: &Compressor) -> f64 {
    let rms_c = coef(5.0, sr);
    let (att, rel) = (coef(c.attack_ms, sr), coef(c.release_ms, sr));
    let makeup = 10f64.powf(c.makeup_db / 20.0);
    let (mut ms, mut gr, mut most) = (0.0f64, 0.0f64, 0.0f64);
    for f in frames.iter_mut() {
        let x = ((f[0] as f64).powi(2) + (f[1] as f64).powi(2)) / 2.0;
        ms = rms_c * ms + (1.0 - rms_c) * x;
        // dB of the RMS relative to a full-scale sine (whose mean square is 0.5)
        let level = 10.0 * (2.0 * ms + 1e-12).log10();
        let want = reduction(level - c.threshold_db, c.ratio, c.knee_db);
        let k = if want > gr { att } else { rel };
        gr = k * gr + (1.0 - k) * want;
        most = most.max(gr);
        let g = 10f64.powf(-gr / 20.0) * makeup;
        f[0] = (f[0] as f64 * g) as f32;
        f[1] = (f[1] as f64 * g) as f32;
    }
    most
}

/// One-pole low-pass coefficient for a corner frequency (0 Hz = pass everything).
fn lowpass_coef(hz: f64, sr: u32) -> f32 {
    if hz <= 0.0 { 0.0 } else { (-std::f64::consts::TAU * hz / sr as f64).exp() as f32 }
}

pub fn delay(frames: &mut [[f32; 2]], sr: u32, d: &Delay) {
    let n = ((d.time_ms / 1000.0 * sr as f64).round() as usize).max(1);
    let (fb, mix, lp) = (d.feedback as f32, d.mix as f32, lowpass_coef(d.high_cut_hz, sr));
    let mut line = vec![[0f32; 2]; n];
    let mut state = [0f32; 2];
    let mut i = 0;
    for f in frames.iter_mut() {
        let out = line[i];
        // low-pass what goes round again, so repeats get darker like tape or analogue echoes
        for c in 0..2 {
            state[c] = out[c] + lp * (state[c] - out[c]);
        }
        let back = state;
        line[i] = if d.ping_pong {
            // mono input enters on the left; each pass swaps sides
            [(f[0] + f[1]) * 0.5 + back[1] * fb, back[0] * fb]
        } else {
            [f[0] + back[0] * fb, f[1] + back[1] * fb]
        };
        f[0] += out[0] * mix;
        f[1] += out[1] * mix;
        i = (i + 1) % n;
    }
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;
const FIXED_GAIN: f32 = 0.015;
const WET_SCALE: f32 = 3.0;

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    fn tick(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct AllPass {
    buf: Vec<f32>,
    i: usize,
}

impl AllPass {
    fn tick(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

fn tuned(len: usize, sr: u32) -> usize {
    ((len as f64 * sr as f64 / 44_100.0).round() as usize).max(1)
}

pub fn reverb(frames: &mut [[f32; 2]], sr: u32, r: &Reverb) {
    let feedback = (r.size * 0.28 + 0.7) as f32;
    let damp = (r.damping * 0.4) as f32;
    let wet = r.mix as f32 * WET_SCALE;
    let (wet1, wet2) = (wet * (r.width as f32 / 2.0 + 0.5), wet * ((1.0 - r.width as f32) / 2.0));
    let chan = |extra: usize| {
        let combs: Vec<Comb> = COMBS.iter().map(|l| Comb { buf: vec![0.0; tuned(l + extra, sr)], i: 0, store: 0.0 }).collect();
        let aps: Vec<AllPass> = ALLPASSES.iter().map(|l| AllPass { buf: vec![0.0; tuned(l + extra, sr)], i: 0 }).collect();
        (combs, aps)
    };
    let (mut lc, mut la) = chan(0);
    let (mut rc, mut ra) = chan(SPREAD);
    let pre = (r.predelay_ms / 1000.0 * sr as f64).round() as usize;
    let mut pre_line = vec![0f32; pre.max(1)];
    let mut pi = 0;
    for f in frames.iter_mut() {
        let mut x = (f[0] + f[1]) * FIXED_GAIN;
        if pre > 0 {
            let y = pre_line[pi];
            pre_line[pi] = x;
            pi = (pi + 1) % pre;
            x = y;
        }
        let mut ol: f32 = lc.iter_mut().map(|c| c.tick(x, feedback, damp)).sum();
        let mut or: f32 = rc.iter_mut().map(|c| c.tick(x, feedback, damp)).sum();
        for a in la.iter_mut() {
            ol = a.tick(ol);
        }
        for a in ra.iter_mut() {
            or = a.tick(or);
        }
        f[0] += ol * wet1 + or * wet2;
        f[1] += or * wet1 + ol * wet2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn impulse(secs: f64) -> Vec<[f32; 2]> {
        let mut v = vec![[0.0f32; 2]; (secs * SR as f64) as usize];
        v[0] = [1.0, 1.0];
        v
    }

    fn sine(amp: f32, secs: f64) -> Vec<[f32; 2]> {
        (0..(secs * SR as f64) as usize)
            .map(|i| {
                let v = amp * (std::f64::consts::TAU * 440.0 * i as f64 / SR as f64).sin() as f32;
                [v, v]
            })
            .collect()
    }

    fn peak(f: &[[f32; 2]]) -> f32 {
        f.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))
    }

    fn energy(f: &[[f32; 2]]) -> f64 {
        f.iter().map(|x| (x[0] as f64).powi(2) + (x[1] as f64).powi(2)).sum()
    }

    #[test]
    fn nothing_active_changes_nothing_and_serde_skips_absent_effects() {
        let mut a = sine(0.5, 0.1);
        let before = a.clone();
        apply_frames(&mut a, SR, &Effects::default());
        assert_eq!(a, before);
        assert!(!Effects::default().is_active());
        let fx: Effects = serde_json::from_value(serde_json::json!({"reverb": {"size": 0.5}})).unwrap();
        let r = fx.reverb.as_ref().unwrap();
        assert_eq!((r.damping, r.mix, r.width, r.predelay_ms), (0.5, 0.25, 1.0, 0.0));
        assert_eq!(serde_json::to_value(&fx).unwrap().as_object().unwrap().len(), 1);
    }

    #[test]
    fn compressor_follows_threshold_and_ratio() {
        // a -6 dBFS sine (0.5) through -20 dB threshold, 4:1, hard knee: 14 dB over → 10.5 dB less
        let c = Compressor { threshold_db: -20.0, ratio: 4.0, attack_ms: 1.0, release_ms: 50.0, knee_db: 0.0, makeup_db: 0.0 };
        let mut a = sine(0.5, 1.0);
        let most = compress(&mut a, SR, &c);
        assert!((most - 10.5).abs() < 0.3, "reduction {most}");
        let settled = peak(&a[SR as usize / 2..]);
        let want = 0.5 * 10f32.powf(-10.5 / 20.0);
        assert!((settled - want).abs() / want < 0.06, "{settled} vs {want}");
        // below the threshold only the makeup gain applies
        let mut q = sine(0.01, 0.5);
        compress(&mut q, SR, &Compressor { makeup_db: 6.0206, ..c });
        assert!((peak(&q[SR as usize / 4..]) - 0.02).abs() < 0.0005);
    }

    #[test]
    fn delay_repeats_at_its_time_and_dies_by_the_feedback() {
        let d = Delay { time_ms: 100.0, feedback: 0.5, mix: 1.0, ping_pong: false, high_cut_hz: 0.0 };
        let mut a = impulse(0.5);
        delay(&mut a, SR, &d);
        let n = 4800;
        assert_eq!(a[0], [1.0, 1.0], "dry kept");
        assert_eq!(a[n], [1.0, 1.0], "first echo at full mix");
        assert_eq!(a[2 * n], [0.5, 0.5], "second echo at the feedback");
        assert_eq!(a[n + 1], [0.0, 0.0]);
    }

    #[test]
    fn ping_pong_alternates_sides_and_high_cut_darkens_repeats() {
        let d = Delay { time_ms: 50.0, feedback: 0.5, mix: 1.0, ping_pong: true, high_cut_hz: 0.0 };
        let mut a = impulse(0.3);
        delay(&mut a, SR, &d);
        let n = 2400;
        assert!(a[n][0] > 0.0 && a[n][1] == 0.0, "first echo left {:?}", a[n]);
        assert!(a[2 * n][1] > 0.0 && a[2 * n][0] == 0.0, "second echo right {:?}", a[2 * n]);
        let mut dark = impulse(0.3);
        delay(&mut dark, SR, &Delay { high_cut_hz: 2000.0, ..d });
        assert_eq!(dark[n], a[n], "the first echo is not filtered");
        assert!(dark[2 * n][1] < a[2 * n][1] * 0.8, "a repeat through the low-pass is smeared, not a full spike");
    }

    #[test]
    fn reverb_leaves_a_decaying_stereo_tail_that_grows_with_size() {
        let r = Reverb { size: 0.5, damping: 0.5, mix: 0.3, predelay_ms: 20.0, width: 1.0 };
        let mut a = impulse(3.0);
        reverb(&mut a, SR, &r);
        let pre = 960;
        assert!(a[1..pre].iter().all(|f| *f == [0.0, 0.0]), "nothing before the pre-delay ends");
        let early = energy(&a[pre..SR as usize / 2]);
        let late = energy(&a[2 * SR as usize..]);
        assert!(early > 0.0 && late < early / 10.0, "tail decays: {early} then {late}");
        assert!(a[SR as usize / 4][0] != a[SR as usize / 4][1], "left and right differ");
        let mut big = impulse(3.0);
        reverb(&mut big, SR, &Reverb { size: 0.95, ..r });
        assert!(energy(&big[2 * SR as usize..]) > late * 2.0, "a bigger room rings longer");
        let mut mono = impulse(1.0);
        reverb(&mut mono, SR, &Reverb { width: 0.0, ..r });
        assert!(mono.iter().all(|f| (f[0] - f[1]).abs() < 1e-6), "width 0 is mono");
    }

    #[test]
    fn bad_settings_are_refused() {
        let bad = [
            Effects { compressor: Some(Compressor { threshold_db: 5.0, ratio: 2.0, attack_ms: 10.0, release_ms: 100.0, knee_db: 6.0, makeup_db: 0.0 }), ..Default::default() },
            Effects { delay: Some(Delay { time_ms: 100.0, feedback: 1.2, mix: 0.3, ping_pong: false, high_cut_hz: 0.0 }), ..Default::default() },
            Effects { delay: Some(Delay { time_ms: 100.0, feedback: 0.2, mix: 0.3, ping_pong: false, high_cut_hz: 50.0 }), ..Default::default() },
            Effects { reverb: Some(Reverb { size: f64::NAN, damping: 0.5, mix: 0.2, predelay_ms: 0.0, width: 1.0 }), ..Default::default() },
        ];
        for fx in bad {
            assert!(fx.validate().is_err(), "{fx:?}");
        }
    }
}
