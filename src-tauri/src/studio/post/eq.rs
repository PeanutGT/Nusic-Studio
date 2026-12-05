//! EQ and tone presets (milestone E4).
//!
//! One EQ is a fixed, small chain: low cut, low shelf, a bell in the middle, high shelf, high cut.
//! Each stage is a second-order (biquad) filter from the RBJ audio-EQ cookbook; a stage at 0 dB,
//! or a cut set to 0 Hz, is left out. The settings carry their own frequencies and gains, so an
//! edit list or a mix keeps sounding the same if the presets in the config change later.
//!
//! Presets live in `postprocess.tone_presets` (id -> label and settings). `postprocess.dull_fix_tone`
//! names the preset the master view offers when the automatic check finds the track `dull`.

use super::audio::Audio;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::f64::consts::PI;

/// Shelf and bell gains, dB.
pub const GAIN_DB: (f64, f64) = (-12.0, 12.0);
pub const LOW_CUT_HZ: (f64, f64) = (20.0, 1000.0);
pub const LOW_HZ: (f64, f64) = (30.0, 1000.0);
pub const MID_HZ: (f64, f64) = (100.0, 10000.0);
pub const HIGH_HZ: (f64, f64) = (1000.0, 16000.0);
pub const HIGH_CUT_HZ: (f64, f64) = (1000.0, 20000.0);
/// Width of the middle bell (about 1.4 octaves).
pub const MID_Q: f64 = 1.0;
/// Butterworth: the cuts are flat up to the corner, 12 dB per octave beyond it.
pub const CUT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqSettings {
    /// The preset these settings came from, for display; `None` once the person changes a value.
    #[serde(default)]
    pub preset: Option<String>,
    /// High-pass corner, Hz; 0 = off.
    #[serde(default)]
    pub low_cut_hz: f64,
    #[serde(default)]
    pub low_db: f64,
    #[serde(default = "default_low_hz")]
    pub low_hz: f64,
    #[serde(default)]
    pub mid_db: f64,
    #[serde(default = "default_mid_hz")]
    pub mid_hz: f64,
    #[serde(default)]
    pub high_db: f64,
    #[serde(default = "default_high_hz")]
    pub high_hz: f64,
    /// Low-pass corner, Hz; 0 = off.
    #[serde(default)]
    pub high_cut_hz: f64,
}

fn default_low_hz() -> f64 {
    200.0
}
fn default_mid_hz() -> f64 {
    1000.0
}
fn default_high_hz() -> f64 {
    5000.0
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            preset: None,
            low_cut_hz: 0.0,
            low_db: 0.0,
            low_hz: default_low_hz(),
            mid_db: 0.0,
            mid_hz: default_mid_hz(),
            high_db: 0.0,
            high_hz: default_high_hz(),
            high_cut_hz: 0.0,
        }
    }
}

fn within(x: f64, (lo, hi): (f64, f64)) -> bool {
    x.is_finite() && x >= lo && x <= hi
}

impl EqSettings {
    /// Whether any stage changes the sound.
    pub fn is_active(&self) -> bool {
        self.low_cut_hz > 0.0 || self.low_db != 0.0 || self.mid_db != 0.0 || self.high_db != 0.0 || self.high_cut_hz > 0.0
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, db) in [("low", self.low_db), ("mid", self.mid_db), ("high", self.high_db)] {
            if !within(db, GAIN_DB) {
                return Err(format!("EQ {name} gain {db} dB is outside {}..{} dB", GAIN_DB.0, GAIN_DB.1));
            }
        }
        let hz = [
            ("low cut", self.low_cut_hz, LOW_CUT_HZ, true),
            ("low", self.low_hz, LOW_HZ, false),
            ("mid", self.mid_hz, MID_HZ, false),
            ("high", self.high_hz, HIGH_HZ, false),
            ("high cut", self.high_cut_hz, HIGH_CUT_HZ, true),
        ];
        for (name, f, range, can_be_off) in hz {
            if !(within(f, range) || (can_be_off && f == 0.0)) {
                return Err(format!("EQ {name} frequency {f} Hz is outside {}..{} Hz", range.0, range.1));
            }
        }
        Ok(())
    }
}

/// One second-order section, normalised so a0 = 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    pub b: [f64; 3],
    pub a: [f64; 2],
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    HighPass,
    LowShelf,
    Bell,
    HighShelf,
    LowPass,
}

impl Biquad {
    fn design(kind: Kind, f0: f64, db: f64, q: f64, sr: f64) -> Self {
        let w0 = 2.0 * PI * f0 / sr;
        let (cos, sin) = (w0.cos(), w0.sin());
        let a = 10f64.powf(db / 40.0);
        let (b, aa) = match kind {
            Kind::HighPass | Kind::LowPass => {
                let alpha = sin / (2.0 * q);
                let (b0, b1) = match kind {
                    Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos)),
                    _ => ((1.0 - cos) / 2.0, 1.0 - cos),
                };
                ([b0, b1, b0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
            }
            Kind::Bell => {
                let alpha = sin / (2.0 * q);
                ([1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a])
            }
            Kind::LowShelf | Kind::HighShelf => {
                // shelf slope S = 1: the steepest without a bump
                let k = 2.0 * a.sqrt() * sin / 2.0 * std::f64::consts::SQRT_2;
                let (ap, am) = (a + 1.0, a - 1.0);
                if matches!(kind, Kind::LowShelf) {
                    (
                        [a * (ap - am * cos + k), 2.0 * a * (am - ap * cos), a * (ap - am * cos - k)],
                        [ap + am * cos + k, -2.0 * (am + ap * cos), ap + am * cos - k],
                    )
                } else {
                    (
                        [a * (ap + am * cos + k), -2.0 * a * (am + ap * cos), a * (ap + am * cos - k)],
                        [ap - am * cos + k, 2.0 * (am - ap * cos), ap - am * cos - k],
                    )
                }
            }
        };
        Self { b: [b[0] / aa[0], b[1] / aa[0], b[2] / aa[0]], a: [aa[1] / aa[0], aa[2] / aa[0]] }
    }

    /// Gain in dB at `f` Hz.
    pub fn response_db(&self, f: f64, sr: f64) -> f64 {
        let w = 2.0 * PI * f / sr;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let (nr, ni) = (self.b[0] + self.b[1] * c1 + self.b[2] * c2, -(self.b[1] * s1 + self.b[2] * s2));
        let (dr, di) = (1.0 + self.a[0] * c1 + self.a[1] * c2, -(self.a[0] * s1 + self.a[1] * s2));
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }
}

/// The active stages for a sample rate. Corners are kept below 0.45 x the sample rate; a low cut
/// that high would remove everything and a high cut that high does nothing, so those are left out.
pub fn sections(eq: &EqSettings, sr: u32) -> Vec<Biquad> {
    let sr = sr as f64;
    let top = 0.45 * sr;
    let mut out = vec![];
    if eq.low_cut_hz > 0.0 && eq.low_cut_hz < top {
        out.push(Biquad::design(Kind::HighPass, eq.low_cut_hz, 0.0, CUT_Q, sr));
    }
    if eq.low_db != 0.0 {
        out.push(Biquad::design(Kind::LowShelf, eq.low_hz.min(top), eq.low_db, 0.0, sr));
    }
    if eq.mid_db != 0.0 {
        out.push(Biquad::design(Kind::Bell, eq.mid_hz.min(top), eq.mid_db, MID_Q, sr));
    }
    if eq.high_db != 0.0 {
        out.push(Biquad::design(Kind::HighShelf, eq.high_hz.min(top), eq.high_db, 0.0, sr));
    }
    if eq.high_cut_hz > 0.0 && eq.high_cut_hz < top {
        out.push(Biquad::design(Kind::LowPass, eq.high_cut_hz, 0.0, CUT_Q, sr));
    }
    out
}

/// Run the EQ over `frames` in place (transposed direct form II, f64 state per channel).
pub fn apply_frames(frames: &mut [[f32; 2]], sr: u32, eq: &EqSettings) {
    for s in sections(eq, sr) {
        let [b0, b1, b2] = s.b;
        let [a1, a2] = s.a;
        for c in 0..2 {
            let (mut z1, mut z2) = (0.0f64, 0.0f64);
            for f in frames.iter_mut() {
                let x = f[c] as f64;
                let y = b0 * x + z1;
                z1 = b1 * x - a1 * y + z2;
                z2 = b2 * x - a2 * y;
                f[c] = y as f32;
            }
        }
    }
}

pub fn apply(a: &mut Audio, eq: &EqSettings) {
    let sr = a.sr;
    apply_frames(&mut a.frames, sr, eq);
}

/// Total response in dB at each of `freqs` (for tests and tools; the app draws its own curve).
pub fn response_db(eq: &EqSettings, sr: u32, freqs: &[f64]) -> Vec<f64> {
    let s = sections(eq, sr);
    freqs.iter().map(|f| s.iter().map(|b| b.response_db(*f, sr as f64)).sum()).collect()
}

/// `postprocess.tone_presets` as (id, label, settings), in config order. Bad entries are skipped.
pub fn presets(cfg: &Value) -> Vec<(String, String, EqSettings)> {
    cfg["postprocess"]["tone_presets"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !k.starts_with('_'))
        .filter_map(|(k, v)| {
            let mut eq: EqSettings = serde_json::from_value(v.clone()).ok()?;
            eq.validate().ok()?;
            eq.preset = Some(k.clone());
            Some((k.clone(), v["label"].as_str().unwrap_or(k).to_string(), eq))
        })
        .collect()
}

/// The presets as a list for pickers.
pub fn presets_view(cfg: &Value) -> Vec<Value> {
    presets(cfg).into_iter().map(|(id, label, eq)| json!({"id": id, "label": label, "eq": eq})).collect()
}

/// The preset offered when a track is `dull` (`postprocess.dull_fix_tone`, default "bright").
pub fn dull_fix(cfg: &Value) -> Option<EqSettings> {
    let id = cfg["postprocess"]["dull_fix_tone"].as_str().unwrap_or("bright");
    presets(cfg).into_iter().find(|(k, _, _)| k == id).map(|(_, _, eq)| eq)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48000;

    fn sine(f: f64, secs: f64) -> Audio {
        let n = (secs * SR as f64) as usize;
        Audio { sr: SR, frames: (0..n).map(|i| [(2.0 * PI * f * i as f64 / SR as f64).sin() as f32 * 0.5; 2]).collect() }
    }

    /// RMS gain in dB of a steady sine through the EQ, ignoring the first 0.2 s while it settles.
    fn measured_db(eq: &EqSettings, f: f64) -> f64 {
        let mut a = sine(f, 1.0);
        let rms = |a: &Audio| (a.frames[9600..].iter().map(|x| (x[0] as f64).powi(2)).sum::<f64>() / (a.len() - 9600) as f64).sqrt();
        let before = rms(&a);
        apply(&mut a, eq);
        20.0 * (rms(&a) / before).log10()
    }

    #[test]
    fn flat_settings_do_nothing() {
        let eq = EqSettings::default();
        assert!(!eq.is_active());
        assert!(sections(&eq, SR).is_empty());
        let mut a = sine(440.0, 0.1);
        let before = a.frames.clone();
        apply(&mut a, &eq);
        assert_eq!(a.frames, before);
    }

    #[test]
    fn shelves_reach_their_gain_far_from_the_corner_and_half_at_it() {
        let low = EqSettings { low_db: 6.0, low_hz: 200.0, ..Default::default() };
        assert!((measured_db(&low, 40.0) - 6.0).abs() < 0.3);
        assert!(measured_db(&low, 4000.0).abs() < 0.1);
        assert!((response_db(&low, SR, &[200.0])[0] - 3.0).abs() < 0.05, "half the gain at the corner");
        let high = EqSettings { high_db: -6.0, high_hz: 4000.0, ..Default::default() };
        assert!((measured_db(&high, 15000.0) + 6.0).abs() < 0.3);
        assert!(measured_db(&high, 200.0).abs() < 0.1);
    }

    #[test]
    fn the_bell_peaks_at_its_frequency() {
        let eq = EqSettings { mid_db: -4.0, mid_hz: 300.0, ..Default::default() };
        assert!((measured_db(&eq, 300.0) + 4.0).abs() < 0.1);
        assert!(measured_db(&eq, 5000.0).abs() < 0.2);
    }

    #[test]
    fn cuts_are_3_db_down_at_the_corner_and_steep_beyond() {
        let eq = EqSettings { low_cut_hz: 100.0, high_cut_hz: 8000.0, ..Default::default() };
        let r = response_db(&eq, SR, &[100.0, 25.0, 1000.0, 8000.0, 16000.0]);
        assert!((r[0] + 3.0).abs() < 0.1, "{r:?}");
        assert!(r[1] < -22.0, "two octaves below a 12 dB/octave cut: {r:?}");
        assert!(r[2].abs() < 0.1, "{r:?}");
        assert!((r[3] + 3.0).abs() < 0.2, "{r:?}");
        assert!(r[4] < -10.0, "{r:?}");
        assert!((measured_db(&eq, 1000.0)).abs() < 0.1);
    }

    #[test]
    fn the_curve_matches_what_the_filter_does() {
        let eq = EqSettings { low_cut_hz: 40.0, low_db: 3.0, mid_db: -2.0, mid_hz: 400.0, high_db: 4.0, high_hz: 6000.0, ..Default::default() };
        for f in [60.0, 400.0, 2500.0, 12000.0] {
            let want = response_db(&eq, SR, &[f])[0];
            assert!((measured_db(&eq, f) - want).abs() < 0.15, "{f} Hz: {want}");
        }
    }

    #[test]
    fn corners_above_the_sample_rate_are_tamed() {
        let eq = EqSettings { high_cut_hz: 20000.0, high_db: 3.0, high_hz: 16000.0, ..Default::default() };
        let s = sections(&eq, 22050);
        assert_eq!(s.len(), 1, "a 20 kHz high cut does nothing at 22.05 kHz");
        let mut a = Audio { sr: 22050, frames: vec![[0.5, 0.5]; 2000] };
        apply(&mut a, &eq);
        assert!(a.frames.iter().all(|f| f[0].is_finite()));
    }

    #[test]
    fn out_of_range_settings_are_refused() {
        assert!(EqSettings { low_db: 13.0, ..Default::default() }.validate().is_err());
        assert!(EqSettings { mid_hz: 50.0, ..Default::default() }.validate().is_err());
        assert!(EqSettings { low_cut_hz: 5.0, ..Default::default() }.validate().is_err());
        assert!(EqSettings { high_db: f64::NAN, ..Default::default() }.validate().is_err());
        assert!(EqSettings { low_cut_hz: 0.0, high_cut_hz: 0.0, ..Default::default() }.validate().is_ok());
    }

    #[test]
    fn presets_come_from_the_config_and_name_themselves() {
        let cfg = json!({"postprocess": {"tone_presets": {
            "_doc": "x",
            "bright": {"label": "明亮", "high_db": 4.0, "high_hz": 3500.0},
            "broken": {"label": "壞", "low_db": 40.0},
        }}});
        let p = presets(&cfg);
        assert_eq!(p.len(), 1, "out-of-range presets are skipped");
        assert_eq!(p[0].0, "bright");
        assert_eq!(p[0].2.preset.as_deref(), Some("bright"));
        assert_eq!(p[0].2.low_hz, 200.0, "unset fields take the defaults");
        assert_eq!(dull_fix(&cfg).map(|e| e.high_db), Some(4.0));
    }
}
