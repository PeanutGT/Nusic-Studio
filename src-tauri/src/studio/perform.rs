//! Score → AI performance (milestone G1): a MIDI track of a mix is rendered with its SoundFont and
//! sent to ACE-Step `cover` with the user's description, once per chosen strength. Each result is a
//! new take; when its job finishes it goes on a new track of the same mix, starting at 0 s like
//! the MIDI render it came from. The MIDI track itself is never changed.
//!
//! Between submitting and finishing, the mix keeps a `pending` entry per job, so the result finds
//! its way back even if the mixer was closed or the app restarted.

use super::mix::{Clip, MAX_TRACKS, Mix, Tempo, Track};
use super::post::audio::Audio;
use super::post::musical;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const MAX_VERSIONS: usize = 3;
pub const STRENGTH_RANGE: (f64, f64) = (0.1, 1.0);
/// Shortest render worth covering (and the shortest the BPM/key analysis reads).
pub const MIN_SECONDS: f64 = 4.0;
/// ACE-Step's longest audio.
pub const MAX_SECONDS: f64 = 600.0;
/// Measurement file kept in the result take's folder.
pub const REPORT_FILE: &str = "perform.json";
/// How far the start-offset search looks either way, seconds.
const MAX_LAG_SECS: f64 = 2.0;
const ENV_HOP_SECS: f64 = 0.01;

#[derive(Debug, Clone, Deserialize)]
pub struct PerformInput {
    pub mix: Mix,
    /// Index of the MIDI track.
    pub track: usize,
    /// What the performance should sound like (ACE-Step caption).
    pub caption: String,
    /// One version per strength (ACE-Step `audio_cover_strength`, how closely it follows the render).
    pub strengths: Vec<f64>,
    #[serde(default)]
    pub seed: Option<i64>,
}

/// A queued performance waiting to become a track of the mix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub job: String,
    /// Name of the track it will become.
    pub name: String,
    pub strength: f64,
    /// An added instrument (G2) rather than a performance of a MIDI track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<super::addtrack::AddPending>,
    /// A complete accompaniment (G3): its stems become several tracks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accomp: Option<super::accomp::AccompPending>,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Name of a MIDI track for titles: its own, or "MIDI n".
fn track_label(mix: &Mix, track: usize) -> String {
    let name = mix.tracks.get(track).map_or("", |t| t.name.trim());
    if name.is_empty() { format!("MIDI {}", track + 1) } else { name.to_string() }
}

pub fn result_name(source: &str, strength: f64) -> String {
    format!("{source}（AI 演奏 {strength:.2}）")
}

/// Check the request before rendering anything. Returns the strengths rounded to 0.01.
pub fn check(input: &PerformInput) -> Result<Vec<f64>, String> {
    let t = input.mix.tracks.get(input.track).ok_or_else(|| format!("the mix has no track {}", input.track + 1))?;
    let part = t.midi.as_ref().ok_or("only a MIDI track can be performed")?;
    if part.notes.is_empty() {
        return Err("the MIDI track has no notes".into());
    }
    if input.caption.trim().is_empty() {
        return Err("describe how it should sound (instrument, style)".into());
    }
    if input.strengths.is_empty() || input.strengths.len() > MAX_VERSIONS {
        return Err(format!("choose 1..{MAX_VERSIONS} strengths"));
    }
    let mut out: Vec<f64> = vec![];
    for &s in &input.strengths {
        if !(s.is_finite() && (STRENGTH_RANGE.0..=STRENGTH_RANGE.1).contains(&s)) {
            return Err(format!("strength {s} is outside {}..{}", STRENGTH_RANGE.0, STRENGTH_RANGE.1));
        }
        let s = round2(s);
        if out.contains(&s) {
            return Err(format!("strength {s:.2} is chosen twice"));
        }
        out.push(s);
    }
    let used = input.mix.tracks.len() + input.mix.pending.len();
    if used + out.len() > MAX_TRACKS {
        return Err(format!(
            "a mix holds {MAX_TRACKS} tracks: it has {} and {} on the way, so at most {} more",
            input.mix.tracks.len(),
            input.mix.pending.len(),
            MAX_TRACKS.saturating_sub(used)
        ));
    }
    Ok(out)
}

pub fn check_length(seconds: f64) -> Result<(), String> {
    if seconds < MIN_SECONDS {
        return Err(format!("the MIDI render is {seconds:.1} s; at least {MIN_SECONDS} s is needed"));
    }
    if seconds > MAX_SECONDS {
        return Err(format!("the MIDI render is {seconds:.0} s; at most {MAX_SECONDS} s"));
    }
    Ok(())
}

/// The queue spec for one version. `src_file` is the SoundFont render (`pipeline::prepare` moves
/// it into the new take as `source.wav`).
pub fn build_spec(input: &PerformInput, strength: f64, seconds: f64, src_file: &Path) -> Value {
    let tempo = super::mix::tempo_or_default(&input.mix);
    let source = track_label(&input.mix, input.track);
    let caption: String = input.caption.trim().chars().take(1000).collect();
    json!({
        "title": result_name(&source, strength),
        "caption": caption,
        "duration": (seconds * 10.0).round() / 10.0,
        "variants": 1,
        "seed": input.seed.unwrap_or(-1),
        "bpm": tempo.bpm.round() as i64,
        "time_signature": tempo.beats_per_bar.to_string(),
        "instrumental": true,
        "task": {
            "type": "cover",
            "strength": strength,
            "source": {"midi": true, "mix": input.mix.id, "track": input.track, "title": source},
            "src_file": src_file.to_string_lossy(),
        },
    })
}

/// Where a queued performance stands.
#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Waiting,
    Done { take: String, variant: i64 },
    /// Failed, cancelled or lost; the reason is shown.
    Gone(String),
    /// G3: the accompaniment `full` (take, variant) is done. `stems`: its separation's take and
    /// the (stem, variant) pairs to place, one track each; None when the mix had no room for
    /// them (`wanted` tracks), so the full accompaniment goes on one track.
    Accomp { full: (String, i64), stems: Option<(String, Vec<(String, i64)>)>, wanted: usize },
}

/// What became of one pending entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Settled {
    pub job: String,
    pub name: String,
    pub strength: f64,
    /// The new track, when the job finished and the mix had room.
    pub track: Option<Track>,
    pub take: Option<String>,
    /// Why there is no track.
    pub reason: Option<String>,
    /// Filled in by the caller once the result's audio is measured.
    pub measures: Option<Measures>,
    /// The same for an added instrument (G2).
    pub added: Option<super::addtrack::AddMeasures>,
    /// G2: the added instrument, as queued.
    pub add: Option<super::addtrack::AddPending>,
    /// G3: more tracks placed with `track` (the stems after the first).
    pub more: Vec<Track>,
    /// G3: the accompaniment, as queued.
    pub accomp: Option<super::accomp::AccompPending>,
    /// G3: stems were wanted but the mix had no room for all of them: the full accompaniment
    /// went on one track instead.
    pub full_only: bool,
    /// G3: measurements, filled in by the caller.
    pub accomp_measures: Option<super::accomp::AccompMeasures>,
}

fn clip_track(name: String, take: &str, variant: i64) -> Track {
    let clip = Clip { take: take.into(), variant, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
    Track { name, clips: vec![clip], ..Default::default() }
}

/// Settle the finished or failed entries of `pending`; waiting ones are left out. `free` is how
/// many tracks the mix can still take; `state` is told how many are left when it is asked.
pub fn settle(pending: &[Pending], mut free: usize, mut state: impl FnMut(&Pending, usize) -> JobState) -> Vec<Settled> {
    let mut out = vec![];
    let no_room = || format!("the mix already has {MAX_TRACKS} tracks; the result stays in the library");
    for p in pending {
        let s = |track, take, reason| Settled {
            job: p.job.clone(),
            name: p.name.clone(),
            strength: p.strength,
            track,
            take,
            reason,
            measures: None,
            added: None,
            add: p.add.clone(),
            more: vec![],
            accomp: p.accomp.clone(),
            full_only: false,
            accomp_measures: None,
        };
        match state(p, free) {
            JobState::Waiting => {}
            JobState::Gone(why) => out.push(s(None, None, Some(why))),
            JobState::Done { take, variant } if free > 0 => {
                free -= 1;
                out.push(s(Some(clip_track(p.name.clone(), &take, variant)), Some(take), None));
            }
            JobState::Done { take, .. } => out.push(s(None, Some(take), Some(no_room()))),
            JobState::Accomp { full: (take, variant), stems, wanted } => match stems {
                Some((st, list)) if !list.is_empty() && list.len() <= free => {
                    free -= list.len();
                    let mut tracks = list.iter().map(|(stem, v)| clip_track(super::accomp::stem_track_name(stem), &st, *v));
                    let mut r = s(tracks.next(), Some(take), None);
                    r.more = tracks.collect();
                    out.push(r);
                }
                _ if free > 0 => {
                    free -= 1;
                    let mut r = s(Some(clip_track(p.name.clone(), &take, variant)), Some(take), None);
                    r.full_only = wanted > 1;
                    out.push(r);
                }
                _ => out.push(s(None, Some(take), Some(no_room()))),
            },
        }
    }
    out
}

/// How closely a version follows its MIDI render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measures {
    pub strength: f64,
    /// Pearson r of the two chroma sequences over the frames where the render sounds, after
    /// lining them up by `lag_s`.
    pub chroma_r: Option<f64>,
    /// Start offset of the result against the render, seconds (positive = later).
    pub lag_s: Option<f64>,
    /// The same in beats of the mix tempo.
    pub lag_beats: Option<f64>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub source_bpm: Option<f64>,
    pub source_key: Option<String>,
}

/// Pitch-class agreement of two recordings, frame by frame (each frame's chroma sums to 1), with
/// `result` read `lag_s` later so a start offset (measured separately) does not count twice.
pub fn chroma_r(source: &Audio, result: &Audio, lag_s: f64) -> Option<f64> {
    let (a, hop) = musical::chroma_frames(source);
    let (b, _) = musical::chroma_frames(result);
    let shift = (lag_s / hop).round() as i64;
    let (mut xs, mut ys) = (vec![], vec![]);
    for (i, x) in a.iter().enumerate() {
        let j = i as i64 + shift;
        let Some(y) = (j >= 0).then(|| b.get(j as usize)).flatten() else { continue };
        if x.iter().sum::<f64>() > 0.0 {
            xs.extend_from_slice(x);
            ys.extend_from_slice(y);
        }
    }
    pearson(&xs, &ys).map(round2)
}

fn pearson(xs: &[f64], ys: &[f64]) -> Option<f64> {
    let n = xs.len() as f64;
    if n < 24.0 {
        return None;
    }
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in xs.iter().zip(ys) {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx).powi(2);
        syy += (y - my).powi(2);
    }
    (sxx > 0.0 && syy > 0.0).then(|| sxy / (sxx * syy).sqrt())
}

/// RMS per `ENV_HOP_SECS`, mono.
fn envelope(a: &Audio) -> Vec<f64> {
    let m = a.mono();
    let hop = ((a.sr as f64 * ENV_HOP_SECS) as usize).max(1);
    m.chunks(hop).map(|c| (c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / c.len() as f64).sqrt()).collect()
}

/// Lag (seconds, positive = `result` later) that best lines up the two loudness envelopes,
/// searched within ±`MAX_LAG_SECS`. None when either is silent.
pub fn start_lag(source: &Audio, result: &Audio) -> Option<f64> {
    let (a, b) = (envelope(source), envelope(result));
    let max = (MAX_LAG_SECS / ENV_HOP_SECS) as i64;
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let (ma, mb) = (mean(&a), mean(&b));
    if ma <= 0.0 || mb <= 0.0 {
        return None;
    }
    let mut best: Option<(i64, f64)> = None;
    for lag in -max..=max {
        let mut s = 0.0;
        for (i, x) in a.iter().enumerate() {
            let j = i as i64 + lag;
            if j >= 0
                && let Some(y) = b.get(j as usize)
            {
                s += (x - ma) * (y - mb);
            }
        }
        if best.is_none_or(|(_, v)| s > v) {
            best = Some((lag, s));
        }
    }
    best.map(|(lag, _)| (lag as f64 * ENV_HOP_SECS * 100.0).round() / 100.0)
}

pub fn measure(source: &Audio, result: &Audio, tempo: &Tempo, strength: f64) -> Measures {
    let (src, res) = std::thread::scope(|s| {
        let src = s.spawn(|| musical::analyze(source));
        (src.join().expect("analysis thread"), musical::analyze(result))
    });
    let lag_s = start_lag(source, result);
    Measures {
        strength,
        chroma_r: chroma_r(source, result, lag_s.unwrap_or(0.0)),
        lag_s,
        lag_beats: lag_s.map(|l| round2(l * tempo.bpm / 60.0)),
        bpm: res.bpm,
        key: res.keys.first().map(|k| k.key.clone()),
        source_bpm: src.bpm,
        source_key: src.keys.first().map(|k| k.key.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::midi::{MidiPart, Note};

    fn midi_track(notes: usize) -> Track {
        let notes = (0..notes).map(|i| Note { pitch: 60 + (i % 12) as u8, start: i as f64, length: 1.0, velocity: 100 }).collect();
        Track { name: "Melody".into(), midi: Some(MidiPart { notes, ..Default::default() }), ..Default::default() }
    }

    fn mix(tracks: Vec<Track>) -> Mix {
        Mix { id: "m1".into(), name: "m".into(), tracks, master: None, tempo: Some(Tempo { bpm: 100.0, beats_per_bar: 3, offset: 0.0 }), loop_range: None, pending: vec![], key: None, chords: vec![] }
    }

    fn input(m: Mix, strengths: Vec<f64>) -> PerformInput {
        PerformInput { mix: m, track: 0, caption: " solo violin ".into(), strengths, seed: None }
    }

    #[test]
    fn check_accepts_up_to_three_distinct_strengths_on_a_midi_track() {
        assert_eq!(check(&input(mix(vec![midi_track(8)]), vec![0.3, 0.5, 0.704])).unwrap(), vec![0.3, 0.5, 0.7]);
    }

    #[test]
    fn check_refuses_bad_requests() {
        let ok = || input(mix(vec![midi_track(8)]), vec![0.5]);
        let mut i = ok();
        i.track = 3;
        assert!(check(&i).is_err(), "no such track");
        let audio_track = Track { name: "a".into(), ..Default::default() };
        assert!(check(&input(mix(vec![audio_track]), vec![0.5])).is_err(), "not MIDI");
        assert!(check(&input(mix(vec![midi_track(0)]), vec![0.5])).is_err(), "no notes");
        let mut i = ok();
        i.caption = "  ".into();
        assert!(check(&i).is_err(), "no caption");
        for s in [vec![], vec![0.2, 0.4, 0.6, 0.8], vec![0.05], vec![1.2], vec![f64::NAN], vec![0.5, 0.501]] {
            assert!(check(&input(mix(vec![midi_track(8)]), s.clone())).is_err(), "{s:?}");
        }
    }

    #[test]
    fn check_counts_pending_results_against_the_track_limit() {
        let mut m = mix((0..5).map(|_| midi_track(4)).collect());
        assert!(check(&input(m.clone(), vec![0.3, 0.5, 0.7])).is_ok(), "5 + 3 = 8");
        m.pending.push(Pending { job: "j".into(), name: "x".into(), strength: 0.5, add: None, accomp: None });
        let e = check(&input(m, vec![0.3, 0.5, 0.7])).unwrap_err();
        assert!(e.contains("at most 2 more"), "{e}");
    }

    #[test]
    fn render_length_is_bounded() {
        assert!(check_length(3.9).is_err());
        assert!(check_length(16.0).is_ok());
        assert!(check_length(601.0).is_err());
    }

    #[test]
    fn spec_is_a_cover_of_the_render_at_the_mix_tempo() {
        let i = input(mix(vec![midi_track(8)]), vec![0.3]);
        let s = build_spec(&i, 0.3, 18.04, Path::new("/tmp/r.wav"));
        assert_eq!(s["title"], "Melody（AI 演奏 0.30）");
        assert_eq!(s["caption"], "solo violin");
        assert_eq!((s["duration"].as_f64(), s["variants"].as_i64(), s["seed"].as_i64()), (Some(18.0), Some(1), Some(-1)));
        assert_eq!((s["bpm"].as_i64(), s["time_signature"].as_str()), (Some(100), Some("3")));
        assert_eq!((s["task"]["type"].as_str(), s["task"]["strength"].as_f64()), (Some("cover"), Some(0.3)));
        assert_eq!(s["task"]["source"]["mix"], "m1");
        assert_eq!(s["task"]["src_file"], "/tmp/r.wav");
        let mut unnamed = i.clone();
        unnamed.mix.tracks[0].name.clear();
        assert_eq!(build_spec(&unnamed, 0.5, 10.0, Path::new("/x"))["title"], "MIDI 1（AI 演奏 0.50）");
    }

    #[test]
    fn the_spec_goes_through_the_ai_edit_source_handling() {
        let dir = std::env::temp_dir().join(format!("nusic-perform-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("take")).unwrap();
        let a = Audio { sr: 48_000, frames: vec![[0.1, 0.1]; 48_000] };
        let src = super::super::aiedit::write_source(&a, &dir.join("cache"), "p1").unwrap();
        let mut spec = build_spec(&input(mix(vec![midi_track(8)]), vec![0.5]), 0.5, 1.0, &src);
        let req = super::super::aiedit::adopt_source(&mut spec, &dir.join("take")).unwrap().unwrap();
        assert_eq!((req["type"].as_str(), req["strength"].as_f64()), (Some("cover"), Some(0.5)));
        assert!(dir.join("take/source.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settle_places_finished_jobs_at_zero_and_skips_waiting_ones() {
        let p = |job: &str, s| Pending { job: job.into(), name: format!("Melody（AI 演奏 {s:.2}）"), strength: s, add: None, accomp: None };
        let pending = [p("a", 0.3), p("b", 0.5), p("c", 0.7), p("d", 0.9)];
        let out = settle(&pending, 1, |p, _| match p.job.as_str() {
            "a" => JobState::Done { take: "t-a".into(), variant: 2 },
            "b" => JobState::Waiting,
            "c" => JobState::Gone("cancelled".into()),
            _ => JobState::Done { take: "t-d".into(), variant: 1 },
        });
        assert_eq!(out.len(), 3, "the waiting job stays pending");
        let t = out[0].track.as_ref().unwrap();
        assert_eq!((t.name.as_str(), t.clips.len()), ("Melody（AI 演奏 0.30）", 1));
        assert_eq!((t.clips[0].take.as_str(), t.clips[0].variant, t.clips[0].start, t.clips[0].offset), ("t-a", 2, 0.0, 0.0));
        assert!(t.midi.is_none());
        assert_eq!((out[1].job.as_str(), out[1].reason.as_deref()), ("c", Some("cancelled")));
        assert!(out[2].track.is_none() && out[2].take.as_deref() == Some("t-d"), "no room left: stays in the library");
        assert!(out[2].reason.as_deref().unwrap().contains("8 tracks"));
    }

    fn tone(freqs: &[f64], secs: f64, delay: f64) -> Audio {
        let sr = 22_050;
        let n = (secs * sr as f64) as usize;
        let d = (delay * sr as f64) as usize;
        let frames = (0..n)
            .map(|i| {
                if i < d {
                    return [0.0, 0.0];
                }
                let t = (i - d) as f64 / sr as f64;
                // a new pitch every half second, so both chroma and loudness change over time
                let k = (t * 2.0) as usize;
                let f = freqs[k % freqs.len()];
                // uneven note levels: the loudness pattern does not repeat every note
                let env = (1.0 - (t * 2.0).fract()) * (0.3 + 0.7 * ((k * 7 % 5) as f64 / 4.0));
                let x = ((2.0 * std::f64::consts::PI * f * t).sin() * 0.3 * env) as f32;
                [x, x]
            })
            .collect();
        Audio { sr, frames }
    }

    #[test]
    fn chroma_r_tells_the_same_tune_from_another() {
        let tune = [261.63, 329.63, 392.0, 440.0];
        let src = tone(&tune, 8.0, 0.0);
        let same = chroma_r(&src, &tone(&tune, 8.0, 0.0), 0.0).unwrap();
        let other = chroma_r(&src, &tone(&[277.18, 311.13, 369.99, 466.16], 8.0, 0.0), 0.0).unwrap();
        assert!(same > 0.9, "{same}");
        assert!(other < same - 0.5, "{other} vs {same}");
    }

    #[test]
    fn start_lag_finds_a_delayed_copy() {
        let tune = [261.63, 329.63, 392.0, 440.0];
        let src = tone(&tune, 8.0, 0.0);
        let lag = start_lag(&src, &tone(&tune, 8.0, 0.25)).unwrap();
        assert!((lag - 0.25).abs() <= 0.02, "{lag}");
        assert_eq!(start_lag(&src, &Audio { sr: 22_050, frames: vec![[0.0, 0.0]; 22_050] }), None);
        let m = measure(&src, &tone(&tune, 8.0, 0.3), &Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 }, 0.5);
        assert_eq!(m.lag_beats, m.lag_s.map(|l| round2(l * 2.0)));
        assert!(m.chroma_r.unwrap() > 0.9, "the offset is measured as a lag, not as wrong notes: {:?}", m.chroma_r);
    }
}
