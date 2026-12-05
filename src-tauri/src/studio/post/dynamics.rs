//! Dynamics for the opt-in "punch" master style (milestone E2): a gentle stereo-linked compressor
//! and a look-ahead peak limiter. The default "natural" style never calls these: it stays one
//! linear gain (see `ops::loudnorm`).

use super::audio::Audio;
use std::collections::VecDeque;

pub const COMP_RATIO: f64 = 2.0;
pub const COMP_KNEE_DB: f64 = 6.0;
const COMP_ATTACK_S: f64 = 0.02;
const COMP_RELEASE_S: f64 = 0.25;
const RMS_WINDOW_S: f64 = 0.05;
const LIMIT_LOOKAHEAD_S: f64 = 0.005;
const LIMIT_RELEASE_S: f64 = 0.08;

/// One-pole smoothing coefficient for a time constant.
fn coef(secs: f64, sr: u32) -> f64 {
    (-1.0 / (secs * sr as f64).max(1.0)).exp()
}

/// Gain reduction in dB (>= 0) for a level `over` dB above the threshold, with a soft knee.
fn reduction(over: f64) -> f64 {
    let slope = 1.0 - 1.0 / COMP_RATIO;
    let k = COMP_KNEE_DB / 2.0;
    if over <= -k {
        0.0
    } else if over >= k {
        slope * over
    } else {
        slope * (over + k).powi(2) / (4.0 * k)
    }
}

/// Feed-forward compressor on the RMS level of both channels (linked, so the stereo image holds).
/// `threshold_db` is in dBFS RMS. Returns the largest gain reduction applied, in dB.
pub fn compress(a: &mut Audio, threshold_db: f64) -> f64 {
    let (rms_c, att, rel) = (coef(RMS_WINDOW_S, a.sr), coef(COMP_ATTACK_S, a.sr), coef(COMP_RELEASE_S, a.sr));
    let (mut ms, mut gr, mut most) = (0.0f64, 0.0f64, 0.0f64);
    for f in a.frames.iter_mut() {
        let x = ((f[0] as f64).powi(2) + (f[1] as f64).powi(2)) / 2.0;
        ms = rms_c * ms + (1.0 - rms_c) * x;
        let want = reduction(10.0 * (ms + 1e-12).log10() - threshold_db);
        let c = if want > gr { att } else { rel };
        gr = c * gr + (1.0 - c) * want;
        most = most.max(gr);
        let g = 10f64.powf(-gr / 20.0);
        f[0] = (f[0] as f64 * g) as f32;
        f[1] = (f[1] as f64 * g) as f32;
    }
    most
}

/// Minimum of `v` over `[i - r, i + r]` (clamped to the slice) for every `i`.
fn sliding_min(v: &[f32], r: usize) -> Vec<f32> {
    let n = v.len();
    let mut out = Vec::with_capacity(n);
    let mut q: VecDeque<usize> = VecDeque::new();
    let mut next = 0;
    for i in 0..n {
        let hi = (i + r).min(n - 1);
        while next <= hi {
            while q.back().is_some_and(|&b| v[b] >= v[next]) {
                q.pop_back();
            }
            q.push_back(next);
            next += 1;
        }
        while q.front().is_some_and(|&f| f + r < i) {
            q.pop_front();
        }
        out.push(v[q[0]]);
    }
    out
}

/// Look-ahead peak limiter: no sample ends up above `ceiling` (linear, > 0).
/// The gain each sample needs is spread over the look-ahead window both ways (a minimum, then a
/// moving average of the same width, which can only go lower), so the gain is already down when a
/// peak arrives and never steps; it then recovers with a short release.
/// Returns the largest gain reduction applied, in dB.
pub fn limit(a: &mut Audio, ceiling: f32) -> f64 {
    let n = a.len();
    if n == 0 {
        return 0.0;
    }
    let r = ((LIMIT_LOOKAHEAD_S * a.sr as f64) as usize).max(1);
    let need: Vec<f32> = a
        .frames
        .iter()
        .map(|f| {
            let p = f[0].abs().max(f[1].abs());
            if p > ceiling { ceiling / p } else { 1.0 }
        })
        .collect();
    let low = sliding_min(&need, r);
    let mut sum = vec![0.0f64; n + 1];
    for (i, g) in low.iter().enumerate() {
        sum[i + 1] = sum[i] + *g as f64;
    }
    let rel = coef(LIMIT_RELEASE_S, a.sr);
    let (mut g, mut least) = (1.0f64, 1.0f64);
    for (i, f) in a.frames.iter_mut().enumerate() {
        let (lo, hi) = (i.saturating_sub(r), (i + r).min(n - 1));
        let smooth = (sum[hi + 1] - sum[lo]) / (hi + 1 - lo) as f64;
        g = (1.0 - (1.0 - g) * rel).min(smooth).min(need[i] as f64);
        least = least.min(g);
        f[0] = (f[0] as f64 * g) as f32;
        f[1] = (f[1] as f64 * g) as f32;
    }
    -20.0 * least.log10() + 0.0 // no "-0.0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sr: u32, secs: f64, amp: f32, hz: f64) -> Audio {
        let frames = (0..(secs * sr as f64) as usize)
            .map(|i| {
                let v = amp * (i as f64 / sr as f64 * hz * std::f64::consts::TAU).sin() as f32;
                [v, v]
            })
            .collect();
        Audio { sr, frames }
    }

    fn peak(a: &Audio) -> f32 {
        a.frames.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn knee_is_continuous_and_follows_the_ratio_above_it() {
        assert_eq!(reduction(-10.0), 0.0);
        assert!((reduction(3.0) - 1.5).abs() < 1e-12);
        assert!((reduction(10.0) - 5.0).abs() < 1e-12);
        assert!(reduction(0.0) > 0.0 && reduction(0.0) < 1.5);
    }

    #[test]
    fn quiet_material_is_left_alone_by_the_compressor() {
        let mut a = sine(8000, 2.0, 0.05, 220.0);
        let before = a.clone();
        assert_eq!(compress(&mut a, -6.0), 0.0);
        assert_eq!(a, before);
    }

    #[test]
    fn loud_material_is_reduced_by_about_the_ratio() {
        // RMS of a 0.5 sine is about -9 dBFS; 12 dB over a -21 dB threshold at 2:1 is ~6 dB of reduction.
        let mut a = sine(8000, 3.0, 0.5, 220.0);
        let most = compress(&mut a, -21.0);
        assert!((most - 6.0).abs() < 0.3, "reduction {most}");
        let tail = &a.frames[a.len() - 800..];
        let p = tail.iter().fold(0.0f32, |m, f| m.max(f[0].abs()));
        assert!((20.0 * (p as f64 / 0.5).log10() + 6.0).abs() < 0.3);
    }

    #[test]
    fn limiter_holds_the_ceiling_and_leaves_quiet_parts_alone() {
        let mut a = sine(8000, 1.0, 0.2, 110.0);
        for f in &mut a.frames[4000..4400] {
            f[0] *= 5.0;
            f[1] *= 5.0;
        }
        let most = limit(&mut a, 0.5);
        assert!(peak(&a) <= 0.5 + 1e-6, "peak {}", peak(&a));
        assert!((most - 20.0 * (1.0f64 / 0.5).log10()).abs() < 0.1, "reduction {most}");
        assert_eq!(a.frames[100], sine(8000, 1.0, 0.2, 110.0).frames[100]);
    }

    #[test]
    fn limiter_gain_has_no_jumps() {
        let mut a = Audio { sr: 8000, frames: vec![[0.1, 0.1]; 8000] };
        a.frames[4000] = [1.0, 1.0];
        limit(&mut a, 0.5);
        let steps = a.frames.windows(2).filter(|w| w[0][0] > 0.0 && w[1][0] > 0.0 && (w[1][0] - w[0][0]).abs() > 0.01).count();
        // only the spike itself (in and out) moves fast; the gain around it ramps
        assert!(steps <= 2, "{steps} jumps");
    }

    #[test]
    fn sliding_min_covers_both_sides() {
        assert_eq!(sliding_min(&[5.0, 4.0, 3.0, 9.0, 9.0, 9.0, 1.0], 1), vec![4.0, 3.0, 3.0, 3.0, 9.0, 1.0, 1.0]);
    }
}
