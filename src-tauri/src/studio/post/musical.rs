//! Tempo, beat grid and key detection (milestone E5).
//!
//! Tempo: spectral-flux onset strength, autocorrelated over 50–220 BPM with a mild preference for
//! tempos near 120 BPM (halving and doubling are the usual mistakes; the prior breaks the tie).
//! The beat grid is the phase that lines the most onset energy up with that period.
//! Key: a chroma vector (energy per pitch class, 65 Hz–2.1 kHz) correlated with the
//! Krumhansl–Kessler major and minor profiles in all 24 keys.
//!
//! Generated music keeps a steady tempo, so one tempo and one key for the whole track is enough.

use super::audio::Audio;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

/// Analysis rate: the source is averaged down to about 24 kHz (48 kHz / 2) first.
const TARGET_SR: u32 = 24_000;
const ONSET_FRAME: usize = 2048;
const ONSET_HOP: usize = 512;
const CHROMA_FRAME: usize = 8192;
const CHROMA_HOP: usize = 4096;
pub const BPM_RANGE: (f64, f64) = (50.0, 220.0);
/// Tracks shorter than this give no reading.
const MIN_SECONDS: f64 = 4.0;

const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyGuess {
    /// ACE-Step style name: "A minor", "Eb Major".
    pub key: String,
    /// Pearson correlation with the key profile, -1..1.
    pub r: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Musical {
    pub bpm: Option<f64>,
    /// Autocorrelation at the beat period relative to lag 0 (0..1): how regular the pulse is.
    pub beat_strength: Option<f64>,
    /// Beat times in seconds, from the first beat to the end.
    pub beats: Vec<f64>,
    /// Best key first, then the runner-up.
    pub keys: Vec<KeyGuess>,
}

/// Mono at about `TARGET_SR` (pairs averaged: a crude low-pass, plenty for onsets and chroma).
fn mono_down(a: &Audio) -> (Vec<f32>, u32) {
    let m = a.mono();
    let k = (a.sr / TARGET_SR).max(1) as usize;
    if k == 1 {
        return (m, a.sr);
    }
    (m.chunks(k).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect(), a.sr / k as u32)
}

/// Magnitude spectra of Hann-windowed frames: `frames[t][bin]`, bins 0..=n/2.
fn stft(x: &[f32], n: usize, hop: usize) -> Vec<Vec<f32>> {
    if x.len() < n {
        return vec![];
    }
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()).collect();
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    (0..=(x.len() - n) / hop)
        .map(|t| {
            for (i, b) in buf.iter_mut().enumerate() {
                *b = Complex::new(x[t * hop + i] * win[i], 0.0);
            }
            fft.process(&mut buf);
            buf[..=n / 2].iter().map(|c| c.norm()).collect()
        })
        .collect()
}

/// Onset strength per hop: positive change of log magnitude, minus a 1 s moving average.
fn onset_envelope(spec: &[Vec<f32>], sr: u32) -> Vec<f64> {
    let top = ((8000.0 / sr as f64) * ONSET_FRAME as f64) as usize;
    let logm: Vec<Vec<f32>> = spec.iter().map(|f| f[..top.min(f.len())].iter().map(|m| (1.0 + 100.0 * m).ln()).collect()).collect();
    let mut flux = vec![0.0f64; logm.len()];
    for t in 1..logm.len() {
        flux[t] = logm[t].iter().zip(&logm[t - 1]).map(|(a, b)| (a - b).max(0.0) as f64).sum();
    }
    let w = ((sr as f64 / ONSET_HOP as f64) / 2.0) as usize; // half a second each side
    let mut prefix = vec![0.0; flux.len() + 1];
    for (i, v) in flux.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v;
    }
    (0..flux.len())
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(w), (i + w + 1).min(flux.len()));
            (flux[i] - (prefix[hi] - prefix[lo]) / (hi - lo) as f64).max(0.0)
        })
        .collect()
}

fn autocorr(o: &[f64], lag: usize) -> f64 {
    if lag >= o.len() {
        return 0.0;
    }
    o.iter().zip(&o[lag..]).map(|(a, b)| a * b).sum::<f64>() / (o.len() - lag) as f64
}

/// (bpm, strength, beat period in hops) from an onset envelope at `fps` hops per second.
fn tempo(o: &[f64], fps: f64) -> Option<(f64, f64, f64)> {
    let ac0 = autocorr(o, 0);
    if ac0 <= 1e-12 {
        return None;
    }
    let lag_of = |bpm: f64| 60.0 * fps / bpm;
    let (lo, hi) = (lag_of(BPM_RANGE.1).floor() as usize, lag_of(BPM_RANGE.0).ceil() as usize);
    let ac: Vec<f64> = (0..=hi + 1).map(|l| if l >= lo.saturating_sub(1) { autocorr(o, l) } else { 0.0 }).collect();
    let prior = |lag: f64| {
        let bpm = 60.0 * fps / lag;
        (-0.5 * ((bpm / 120.0).log2() / 1.0).powi(2)).exp()
    };
    let best = (lo.max(1)..=hi).filter(|&l| ac[l] >= ac[l - 1] && ac[l] >= ac[l + 1]).max_by(|&a, &b| {
        (ac[a] * prior(a as f64)).total_cmp(&(ac[b] * prior(b as f64)))
    })?;
    // parabolic interpolation around the peak
    let (y0, y1, y2) = (ac[best - 1], ac[best], ac[best + 1]);
    let den = y0 - 2.0 * y1 + y2;
    let shift = if den.abs() > 1e-12 { (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5) } else { 0.0 };
    let period = best as f64 + shift;
    Some((60.0 * fps / period, (y1 / ac0).clamp(0.0, 1.0), period))
}

/// Beat phase: the offset (in hops) whose comb of `period` collects the most onset strength.
fn beat_phase(o: &[f64], period: f64) -> f64 {
    let steps = period.ceil() as usize;
    (0..steps.max(1))
        .map(|p| {
            let mut s = 0.0;
            let mut t = p as f64;
            while (t.round() as usize) < o.len() {
                s += o[t.round() as usize];
                t += period;
            }
            (p as f64, s)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(p, _)| p)
        .unwrap_or(0.0)
}

fn pearson(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let (ma, mb) = (a.iter().sum::<f64>() / 12.0, b.iter().sum::<f64>() / 12.0);
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        num += (a[i] - ma) * (b[i] - mb);
        da += (a[i] - ma).powi(2);
        db += (b[i] - mb).powi(2);
    }
    if da <= 0.0 || db <= 0.0 { 0.0 } else { num / (da * db).sqrt() }
}

/// Energy per pitch class (C = 0), summed over the track.
fn chroma(x: &[f32], sr: u32) -> [f64; 12] {
    let mut c = [0.0f64; 12];
    let n = CHROMA_FRAME;
    let pc: Vec<Option<usize>> = (0..=n / 2)
        .map(|k| {
            let f = k as f64 * sr as f64 / n as f64;
            (65.0..=2100.0).contains(&f).then(|| ((12.0 * (f / 440.0).log2()).round() as i64 + 9).rem_euclid(12) as usize)
        })
        .collect();
    for frame in stft(x, n, CHROMA_HOP) {
        let total: f32 = frame.iter().sum();
        if total <= 1e-9 {
            continue;
        }
        for (k, m) in frame.iter().enumerate() {
            if let Some(p) = pc[k] {
                c[p] += (*m / total) as f64; // per-frame normalised: loud passages do not dominate
            }
        }
    }
    c
}

/// 12 pitch-class energies per frame (65 Hz–2.1 kHz, each frame normalised to sum 1; silent
/// frames all zero), and the seconds between frames. Used to compare a transcription with its audio.
pub fn chroma_frames(a: &Audio) -> (Vec<[f64; 12]>, f64) {
    let (x, sr) = mono_down(a);
    let n = CHROMA_FRAME / 2;
    let hop = CHROMA_HOP / 2;
    let pc: Vec<Option<usize>> = (0..=n / 2)
        .map(|k| {
            let f = k as f64 * sr as f64 / n as f64;
            (65.0..=2100.0).contains(&f).then(|| ((12.0 * (f / 440.0).log2()).round() as i64 + 9).rem_euclid(12) as usize)
        })
        .collect();
    let frames = stft(&x, n, hop)
        .into_iter()
        .map(|frame| {
            let mut c = [0.0f64; 12];
            for (k, m) in frame.iter().enumerate() {
                if let Some(p) = pc[k] {
                    c[p] += *m as f64;
                }
            }
            let total: f64 = c.iter().sum();
            if total > 1e-9 {
                c.iter_mut().for_each(|v| *v /= total);
            }
            c
        })
        .collect();
    // frame t covers [t·hop, t·hop + n): its centre is where it is heard
    (frames, hop as f64 / sr as f64)
}

/// The two best keys for a pitch-class energy vector (C = 0).
pub fn key_guesses(c: &[f64; 12]) -> Vec<KeyGuess> {
    keys(c)
}

fn keys(c: &[f64; 12]) -> Vec<KeyGuess> {
    if c.iter().all(|v| *v <= 0.0) {
        return vec![];
    }
    let mut all: Vec<KeyGuess> = (0..12)
        .flat_map(|tonic| {
            let rot = |p: &[f64; 12]| -> [f64; 12] { std::array::from_fn(|i| p[(i + 12 - tonic) % 12]) };
            [
                KeyGuess { key: format!("{} Major", NAMES[tonic]), r: pearson(c, &rot(&MAJOR)) },
                KeyGuess { key: format!("{} minor", NAMES[tonic]), r: pearson(c, &rot(&MINOR)) },
            ]
        })
        .collect();
    all.sort_by(|a, b| b.r.total_cmp(&a.r));
    all.truncate(2);
    for k in &mut all {
        k.r = (k.r * 1000.0).round() / 1000.0;
    }
    all
}

pub fn analyze(a: &Audio) -> Musical {
    let empty = Musical { bpm: None, beat_strength: None, beats: vec![], keys: vec![] };
    if a.seconds() < MIN_SECONDS {
        return empty;
    }
    let (x, sr) = mono_down(a);
    let (o, c) = std::thread::scope(|s| {
        let c = s.spawn(|| chroma(&x, sr));
        let o = onset_envelope(&stft(&x, ONSET_FRAME, ONSET_HOP), sr);
        (o, c.join().expect("chroma thread"))
    });
    let fps = sr as f64 / ONSET_HOP as f64;
    let mut out = Musical { keys: keys(&c), ..empty };
    if let Some((bpm, strength, period)) = tempo(&o, fps) {
        let phase = beat_phase(&o, period);
        // onset frame t compares the frame starting at t*hop with the one before: its centre
        let to_sec = |hops: f64| (hops * ONSET_HOP as f64 + ONSET_FRAME as f64 / 2.0) / sr as f64;
        let dur = a.seconds();
        let mut t = phase;
        while to_sec(t) < dur {
            out.beats.push((to_sec(t) * 1000.0).round() / 1000.0);
            t += period;
        }
        out.bpm = Some((bpm * 10.0).round() / 10.0);
        out.beat_strength = Some((strength * 100.0).round() / 100.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Short noise-like bursts on every beat over a quiet sine bed.
    fn clicks(bpm: f64, secs: f64) -> Audio {
        let n = (secs * SR as f64) as usize;
        let period = 60.0 / bpm * SR as f64;
        let mut seed = 1u32;
        let mut frames = vec![[0.0f32; 2]; n];
        for (i, f) in frames.iter_mut().enumerate() {
            let bed = 0.05 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / SR as f32).sin();
            let since = (i as f64 % period) / SR as f64;
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = ((seed >> 16) as f32 / 32768.0) - 1.0;
            let click = if since < 0.03 { noise * 0.8 * (1.0 - since as f32 / 0.03) } else { 0.0 };
            *f = [bed + click; 2];
        }
        Audio { sr: SR, frames }
    }

    /// Triads, two seconds each, with a little of each note's octave.
    fn chords(prog: &[[f64; 3]], reps: usize) -> Audio {
        let per = 2 * SR as usize;
        let mut frames = vec![];
        for _ in 0..reps {
            for ch in prog {
                for i in 0..per {
                    let t = i as f64 / SR as f64;
                    let v: f64 = ch.iter().map(|f| 0.2 * (2.0 * std::f64::consts::PI * f * t).sin() + 0.05 * (4.0 * std::f64::consts::PI * f * t).sin()).sum();
                    frames.push([v as f32; 2]);
                }
            }
        }
        Audio { sr: SR, frames }
    }

    fn hz(midi: i32) -> f64 {
        440.0 * 2f64.powf((midi - 69) as f64 / 12.0)
    }

    #[test]
    fn finds_the_tempo_of_a_click_track() {
        for bpm in [72.0, 100.0, 128.0, 150.0] {
            let m = analyze(&clicks(bpm, 30.0));
            let got = m.bpm.expect("a reading");
            assert!((got - bpm).abs() < 1.0, "{bpm} BPM read as {got}");
            assert!(m.beat_strength.unwrap() > 0.2);
        }
    }

    #[test]
    fn the_beat_grid_lands_on_the_clicks() {
        let m = analyze(&clicks(120.0, 20.0));
        assert!(m.beats.len() >= 38, "{}", m.beats.len());
        for b in &m.beats {
            let off = (b % 0.5).min(0.5 - b % 0.5);
            assert!(off < 0.05, "beat at {b} is {off} s off the clicks");
        }
    }

    #[test]
    fn finds_a_minor_and_c_major() {
        // Am F C G (vi IV I V) leans minor when it starts and lingers on A; i-iv-v is unambiguous
        let a_minor = chords(&[[hz(57), hz(60), hz(64)], [hz(62), hz(65), hz(69)], [hz(64), hz(68), hz(71)], [hz(57), hz(60), hz(64)]], 3);
        let m = analyze(&a_minor);
        assert_eq!(m.keys[0].key, "A minor", "{:?}", m.keys);
        let c_major = chords(&[[hz(60), hz(64), hz(67)], [hz(65), hz(69), hz(72)], [hz(67), hz(71), hz(74)], [hz(60), hz(64), hz(67)]], 3);
        let m = analyze(&c_major);
        assert_eq!(m.keys[0].key, "C Major", "{:?}", m.keys);
        assert_eq!(m.keys.len(), 2);
        assert!(m.keys[0].r >= m.keys[1].r);
    }

    #[test]
    fn silence_and_short_clips_give_no_reading() {
        let silent = Audio { sr: SR, frames: vec![[0.0; 2]; 10 * SR as usize] };
        let m = analyze(&silent);
        assert_eq!((m.bpm, m.keys.len(), m.beats.len()), (None, 0, 0));
        assert_eq!(analyze(&clicks(120.0, 2.0)).bpm, None);
    }
}

#[cfg(test)]
mod real {
    #[test]
    #[ignore]
    fn print_real_track() {
        let p = std::env::var("MUSICAL_FILE").unwrap();
        let a = super::super::audio::decode(std::path::Path::new(&p)).unwrap();
        let t = std::time::Instant::now();
        let m = super::analyze(&a);
        eprintln!("{:?} bpm {:?} strength {:?} keys {:?} beats {:?}", t.elapsed(), m.bpm, m.beat_strength, m.keys, &m.beats[..6.min(m.beats.len())]);
    }
}
