//! Drum hits from an isolated kit piece (milestone E7d), and how well a list of hits lines up
//! with the onsets in the audio.
//!
//! DrumSep (E6g) has already decided *what* each stem is (kick, snare, …), so transcribing it
//! only needs *when* and *how loud*. That is an energy onset detector:
//!
//! 1. Mono; energy in 10 ms windows every 5 ms, in dB.
//! 2. A window is an onset candidate when its energy is at least [`RISE_DB`] above the loudest
//!    of the four windows before it (the previous 20 ms) — a new hit, not the decay of the last.
//! 3. The hit's peak is the largest sample in the [`PEAK_MS`] after the candidate; the hit time is
//!    the first sample there that reaches half that peak (finer than the 5 ms hop).
//! 4. Hits quieter than [`RANGE_DB`] below the loudest hit of the stem (DrumSep's bleed from the
//!    other pieces) or under [`FLOOR_DB`] are dropped; hits closer than [`MIN_GAP_MS`] are one.
//! 5. Velocity is linear in dB over that range: the loudest hit 127, `RANGE_DB` below it 1.

use super::audio::Audio;
use serde::Serialize;

pub const HOP_MS: f64 = 5.0;
pub const RISE_DB: f64 = 6.0;
pub const PEAK_MS: f64 = 50.0;
pub const RANGE_DB: f64 = 30.0;
pub const FLOOR_DB: f64 = -60.0;
pub const MIN_GAP_MS: f64 = 30.0;
/// ±50 ms counts as the same onset (the usual onset-detection evaluation window, MIREX).
pub const MATCH_S: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// Seconds from the start.
    pub time: f64,
    /// Largest sample in the first `PEAK_MS`, dBFS.
    pub peak_db: f64,
}

/// The hits of an isolated drum sound, in time order.
pub fn detect(a: &Audio) -> Vec<Hit> {
    let sr = a.sr as f64;
    let hop = ((sr * HOP_MS / 1000.0).round() as usize).max(1);
    let mono: Vec<f32> = a.frames.iter().map(|f| 0.5 * (f[0] + f[1])).collect();
    if mono.len() < 2 * hop {
        return vec![];
    }
    let frames = (mono.len() - 2 * hop) / hop + 1;
    let level: Vec<f64> = (0..frames)
        .map(|k| {
            let w = &mono[k * hop..k * hop + 2 * hop];
            let ms = w.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / w.len() as f64;
            10.0 * (ms + 1e-15).log10()
        })
        .collect();
    let peak_len = (sr * PEAK_MS / 1000.0) as usize;
    let gap = (sr * MIN_GAP_MS / 1000.0) as usize;
    let mut hits: Vec<(usize, f64)> = vec![];
    let mut next_ok = 0usize;
    for k in 0..frames {
        if k * hop < next_ok {
            continue;
        }
        let before = level[k.saturating_sub(4)..k].iter().copied().fold(-150.0f64, f64::max);
        if level[k] - before < RISE_DB {
            continue;
        }
        let from = (k * hop).saturating_sub(hop);
        let to = (k * hop + peak_len).min(mono.len());
        let peak = mono[from..to].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        if peak <= 0.0 {
            continue;
        }
        let at = from + mono[from..to].iter().position(|x| x.abs() >= 0.5 * peak).unwrap_or(0);
        if let Some(last) = hits.last()
            && at < last.0 + gap
        {
            continue;
        }
        hits.push((at, 20.0 * (peak as f64).log10()));
        next_ok = at + gap;
    }
    let loudest = hits.iter().map(|h| h.1).fold(f64::NEG_INFINITY, f64::max);
    hits.into_iter()
        .filter(|h| h.1 >= FLOOR_DB && h.1 >= loudest - RANGE_DB)
        .map(|(at, peak_db)| Hit { time: at as f64 / sr, peak_db })
        .collect()
}

/// MIDI velocity of each hit: linear in dB over the `RANGE_DB` below the loudest.
pub fn velocities(hits: &[Hit]) -> Vec<u8> {
    let loudest = hits.iter().map(|h| h.peak_db).fold(f64::NEG_INFINITY, f64::max);
    hits.iter().map(|h| (1.0 + 126.0 * (h.peak_db - (loudest - RANGE_DB)) / RANGE_DB).round().clamp(1.0, 127.0) as u8).collect()
}

/// How a transcription's hits line up with the onsets found in the stem's audio.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alignment {
    /// Hits after merging those within `MIN_GAP_MS` (a kick and a hi-hat together are one onset).
    pub hits: usize,
    pub onsets: usize,
    /// Share of hits within `MATCH_S` of an onset; none without hits.
    pub precision: Option<f64>,
    /// Share of onsets with a hit within `MATCH_S`; none without onsets.
    pub recall: Option<f64>,
    /// Harmonic mean of the two; none when either is missing.
    pub f1: Option<f64>,
}

/// Match hits to onsets one to one (both in seconds, any order), within `tol`.
pub fn alignment(hits: &[f64], onsets: &[f64], tol: f64) -> Alignment {
    let merge = |xs: &[f64]| {
        let mut v: Vec<f64> = xs.iter().copied().filter(|x| x.is_finite()).collect();
        v.sort_by(f64::total_cmp);
        let mut out: Vec<f64> = vec![];
        for x in v {
            if out.last().is_none_or(|l| x - l >= MIN_GAP_MS / 1000.0) {
                out.push(x);
            }
        }
        out
    };
    let (h, o) = (merge(hits), merge(onsets));
    let (mut i, mut j, mut matched) = (0, 0, 0usize);
    while i < h.len() && j < o.len() {
        if (h[i] - o[j]).abs() <= tol {
            matched += 1;
            i += 1;
            j += 1;
        } else if h[i] < o[j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let precision = (!h.is_empty()).then(|| matched as f64 / h.len() as f64);
    let recall = (!o.is_empty()).then(|| matched as f64 / o.len() as f64);
    let f1 = match (precision, recall) {
        (Some(p), Some(r)) if p + r > 0.0 => Some(2.0 * p * r / (p + r)),
        (Some(_), Some(_)) => Some(0.0),
        _ => None,
    };
    Alignment { hits: h.len(), onsets: o.len(), precision: precision.map(r3), recall: recall.map(r3), f1: f1.map(r3) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: usize = 48_000;

    /// Decaying noise bursts (a snare-like hit) at `(seconds, amplitude)`, plus a 60 Hz kick-like
    /// decaying sine where `sine` is set.
    fn hits_audio(secs: f64, at: &[(f64, f32)], decay_ms: f64, sine: bool) -> Audio {
        let mut frames = vec![[0.0f32; 2]; (secs * SR as f64) as usize];
        let mut seed = 12345u32;
        for &(t, amp) in at {
            let s = (t * SR as f64) as usize;
            for i in 0..(SR as f64 * decay_ms * 5.0 / 1000.0) as usize {
                if s + i >= frames.len() {
                    break;
                }
                let env = amp * (-(i as f32) / (SR as f32 * decay_ms as f32 / 1000.0)).exp();
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let v = if sine { (2.0 * std::f32::consts::PI * 60.0 * i as f32 / SR as f32).sin() } else { (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0 };
                frames[s + i][0] += env * v;
                frames[s + i][1] += env * v;
            }
        }
        Audio { sr: SR as u32, frames }
    }

    #[test]
    fn finds_each_hit_on_time_with_its_level() {
        let at = [(0.5, 1.0), (1.0, 0.5), (1.5, 0.1), (2.0, 0.02), (2.5, 0.9)];
        let h = detect(&hits_audio(3.0, &at, 40.0, false));
        // 0.02 is 34 dB under the loudest: bleed, dropped
        assert_eq!(h.len(), 4, "{h:?}");
        for (got, want) in h.iter().zip([0.5, 1.0, 1.5, 2.5]) {
            assert!((got.time - want).abs() < 0.002, "{got:?} vs {want}");
        }
        let v = velocities(&h);
        assert_eq!(v[0], 127);
        assert!(v[0] > v[3] && v[3] > v[1] && v[1] > v[2] && v[2] >= 1, "{v:?}");
        // 0.5 is 6 dB under: 127 − 126·6/30 ≈ 102 (noise peaks differ a little)
        assert!((v[1] as i32 - 102).abs() <= 3, "{v:?}");
    }

    #[test]
    fn kick_like_sines_and_fast_hihats() {
        let kicks: Vec<(f64, f32)> = (0..8).map(|i| (0.25 + i as f64 * 0.5, 0.8)).collect();
        let h = detect(&hits_audio(4.5, &kicks, 120.0, true));
        assert_eq!(h.len(), 8, "{h:?}");
        assert!(h.iter().zip(&kicks).all(|(g, w)| (g.time - w.0).abs() < 0.006), "{h:?}");
        // sixteenths at 150 BPM (100 ms apart), short decay, alternating accents
        let hats: Vec<(f64, f32)> = (0..32).map(|i| (0.1 + i as f64 * 0.1, if i % 2 == 0 { 0.4 } else { 0.2 })).collect();
        let h = detect(&hits_audio(3.5, &hats, 15.0, false));
        assert_eq!(h.len(), 32, "{h:?}");
        let v = velocities(&h);
        assert!(v.iter().step_by(2).all(|&x| x > 110) && v.iter().skip(1).step_by(2).all(|&x| x < 110 && x > 70), "{v:?}");
    }

    #[test]
    fn a_long_cymbal_is_one_hit_and_silence_is_none() {
        let h = detect(&hits_audio(4.0, &[(0.3, 0.7)], 600.0, false));
        assert_eq!(h.len(), 1, "{h:?}");
        assert!(detect(&Audio { sr: SR as u32, frames: vec![[0.0; 2]; SR] }).is_empty());
        assert!(detect(&Audio { sr: SR as u32, frames: vec![] }).is_empty());
        // everything under -60 dBFS
        assert!(detect(&hits_audio(1.0, &[(0.2, 0.0005)], 40.0, false)).is_empty());
    }

    #[test]
    fn alignment_counts_hits_on_onsets() {
        let onsets = [0.5, 1.0, 1.5, 2.0];
        let a = alignment(&onsets, &onsets, MATCH_S);
        assert_eq!((a.hits, a.onsets, a.precision, a.recall, a.f1), (4, 4, Some(1.0), Some(1.0), Some(1.0)));
        // 30 ms late: still the same onsets; 100 ms late: none
        assert_eq!(alignment(&[0.53, 1.03, 1.53, 2.03], &onsets, MATCH_S).f1, Some(1.0));
        assert_eq!(alignment(&[0.6, 1.1, 1.6, 2.1], &onsets, MATCH_S).f1, Some(0.0));
        // two extra hits, one onset missed: precision 3/5, recall 3/4
        let a = alignment(&[0.5, 0.8, 1.0, 1.5, 2.3], &onsets, MATCH_S);
        assert_eq!((a.precision, a.recall), (Some(0.6), Some(0.75)));
        assert_eq!(a.f1, Some(0.667));
        // a kick and a hi-hat together (and in any order) are one onset
        let a = alignment(&[1.0, 0.5, 0.505, 1.5, 2.0], &onsets, MATCH_S);
        assert_eq!((a.hits, a.f1), (4, Some(1.0)));
        // one hit cannot count for two onsets
        let a = alignment(&[1.0], &[0.98, 1.02], MATCH_S);
        assert_eq!((a.onsets, a.recall), (2, Some(0.5)));
        let none = alignment(&[], &onsets, MATCH_S);
        assert_eq!((none.precision, none.recall, none.f1), (None, Some(0.0), None));
    }

    #[test]
    fn detected_hits_align_with_themselves_and_adtof_like_offsets_are_measured() {
        let at: Vec<(f64, f32)> = (0..10).map(|i| (0.2 + i as f64 * 0.3, 0.6)).collect();
        let a = hits_audio(3.5, &at, 40.0, false);
        let onsets: Vec<f64> = detect(&a).iter().map(|h| h.time).collect();
        // a frame-based transcriber (100 fps) reports times up to 10 ms off: still aligned
        let frame_hits: Vec<f64> = at.iter().map(|x| (x.0 * 100.0).ceil() / 100.0).collect();
        assert_eq!(alignment(&frame_hits, &onsets, MATCH_S).f1, Some(1.0));
    }
}
