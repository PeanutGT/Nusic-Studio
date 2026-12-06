//! Metronome click for the mixer preview (milestone E6b). Only the preview gets it: export and
//! stems never do, and the mix's loudness readout is measured before it is added.

use super::audio::Audio;

/// Click level, linear (about -10 dBFS): audible over a mastered mix without masking it.
pub const LEVEL: f32 = 0.3;
const CLICK_SECS: f64 = 0.03;
const BAR_HZ: f64 = 1500.0;
const BEAT_HZ: f64 = 1000.0;

/// Add a short decaying sine on every beat from `offset` (bar starts higher pitched).
pub fn add_clicks(a: &mut Audio, bpm: f64, beats_per_bar: u32, offset: f64) {
    if !(bpm.is_finite() && bpm > 0.0) || a.is_empty() {
        return;
    }
    let sr = a.sr as f64;
    let beat = 60.0 / bpm;
    let n = (CLICK_SECS * sr) as usize;
    // first beat at or after 0, counting bars from `offset`
    let first = (-offset / beat).ceil() as i64;
    let mut k = first;
    loop {
        let t = offset + k as f64 * beat;
        let at = (t * sr).round() as usize;
        if at >= a.len() {
            break;
        }
        let hz = if k.rem_euclid(beats_per_bar.max(1) as i64) == 0 { BAR_HZ } else { BEAT_HZ };
        for i in 0..n.min(a.len() - at) {
            let x = i as f64 / sr;
            let v = LEVEL * ((std::f64::consts::TAU * hz * x).sin() * (-x / (CLICK_SECS / 5.0)).exp()) as f32;
            a.frames[at + i][0] += v;
            a.frames[at + i][1] += v;
        }
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence(secs: f64) -> Audio {
        Audio { sr: 8000, frames: vec![[0.0, 0.0]; (secs * 8000.0) as usize] }
    }

    #[test]
    fn clicks_land_on_beats_from_the_offset() {
        let mut a = silence(2.0);
        add_clicks(&mut a, 120.0, 4, 0.25);
        // beats every 0.5 s from 0.25 s: 0.25, 0.75, 1.25, 1.75
        let starts: Vec<usize> = (0..a.len()).filter(|&i| a.frames[i][0] == 0.0 && i + 1 < a.len() && a.frames[i + 1][0] != 0.0).collect();
        assert_eq!(starts, vec![2000, 6000, 10000, 14000]);
    }

    #[test]
    fn a_large_offset_still_clicks_from_the_start_and_bad_tempo_is_ignored() {
        let mut a = silence(1.0);
        add_clicks(&mut a, 60.0, 4, 3.5);
        assert!(a.frames[4000][0] != 0.0 || a.frames[4001][0] != 0.0, "beat at 0.5 s");
        let mut b = silence(1.0);
        add_clicks(&mut b, 0.0, 4, 0.0);
        add_clicks(&mut b, f64::NAN, 4, 0.0);
        assert!(b.frames.iter().all(|f| f[0] == 0.0));
    }

    #[test]
    fn downbeats_are_higher_than_other_beats() {
        // zero crossings in the first 5 ms of a click are proportional to its pitch
        let mut a = silence(2.0);
        add_clicks(&mut a, 120.0, 4, 0.0);
        let crossings = |from: usize| (from..from + 40).filter(|&i| (a.frames[i][0] >= 0.0) != (a.frames[i + 1][0] >= 0.0)).count();
        assert!(crossings(0) > crossings(4000), "bar start {} vs beat {}", crossings(0), crossings(4000));
    }
}
