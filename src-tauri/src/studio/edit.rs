//! Non-destructive editing (milestone E1).
//!
//! An edit is a list of operations applied in order to a decoded variant. The original file is
//! never touched; the list is stored next to it (`<take>/edits/v<N>.json`) and replayed whenever
//! the take is opened, previewed or exported. Preview and export both come from `render`, so what
//! you hear is what gets written.
//!
//! Times are seconds on the timeline *as it is when the operation runs*: after a `delete` the
//! later operations see the shortened track.

use super::json::{read_json, write_json};
use super::post::audio::Audio;
use super::post::automation::{self, Point};
use super::post::effects::{self, Effects};
use super::post::eq::{self, EqSettings};
use super::plugins;
use crate::plugin_host::proto::Slot;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_OPS: usize = 500;
pub const GAIN_RANGE_DB: (f64, f64) = (-60.0, 24.0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    /// Cut `[start, end)` out and close the gap.
    Delete { start: f64, end: f64 },
    /// Replace `[start, end)` with silence, length unchanged.
    Silence { start: f64, end: f64 },
    /// Raise the volume from silence over the first `secs`.
    FadeIn { secs: f64 },
    /// Lower the volume to silence over the last `secs`.
    FadeOut { secs: f64 },
    /// Change the volume of `[start, end)`, or of the whole track when no range is given.
    Gain { db: f64, start: Option<f64>, end: Option<f64> },
    /// Tone (milestone E4): EQ over the whole track as it is at this point of the list.
    Eq(EqSettings),
    /// Built-in effects (milestone E6c): compressor, delay, reverb over the whole track.
    Fx(Effects),
    /// Volume automation (milestone E5): a gain envelope over the track as it is at this point
    /// of the list (times are on that timeline).
    Volume { points: Vec<Point> },
    /// Third-party plugins (E6f), in order, over the whole track as it is at this point.
    Plugins { chain: Vec<Slot> },
}

fn check_range(start: f64, end: f64) -> Result<(), String> {
    if !(start.is_finite() && end.is_finite()) || start < 0.0 || end <= start {
        return Err(format!("bad range {start}..{end}"));
    }
    Ok(())
}

pub fn validate(ops: &[EditOp]) -> Result<(), String> {
    if ops.len() > MAX_OPS {
        return Err(format!("too many edits ({}, at most {MAX_OPS})", ops.len()));
    }
    for op in ops {
        match op {
            EditOp::Delete { start, end } | EditOp::Silence { start, end } => check_range(*start, *end)?,
            EditOp::FadeIn { secs } | EditOp::FadeOut { secs } => {
                if !secs.is_finite() || *secs < 0.0 {
                    return Err(format!("bad fade length {secs}"));
                }
            }
            EditOp::Gain { db, start, end } => {
                if !db.is_finite() || *db < GAIN_RANGE_DB.0 || *db > GAIN_RANGE_DB.1 {
                    return Err(format!("gain {db} dB is outside {}..{} dB", GAIN_RANGE_DB.0, GAIN_RANGE_DB.1));
                }
                match (start, end) {
                    (Some(s), Some(e)) => check_range(*s, *e)?,
                    (None, None) => {}
                    _ => return Err("a ranged gain needs both start and end".into()),
                }
            }
            EditOp::Eq(e) => e.validate()?,
            EditOp::Fx(f) => f.validate()?,
            EditOp::Volume { points } => automation::validate(points)?,
            EditOp::Plugins { chain } => plugins::validate(chain)?,
        }
    }
    Ok(())
}

/// Seconds to a frame index, clamped to the track.
fn at(sec: f64, sr: u32, len: usize) -> usize {
    ((sec * sr as f64).round().max(0.0) as usize).min(len)
}

fn scale(f: &mut [f32; 2], g: f32) {
    f[0] *= g;
    f[1] *= g;
}

/// Apply the edits. Fades are sine-shaped like the post-processing `fade` step.
pub fn render(src: &Audio, ops: &[EditOp]) -> Result<Audio, String> {
    validate(ops)?;
    let sr = src.sr;
    let mut frames = src.frames.clone();
    for op in ops {
        match op {
            EditOp::Delete { start, end } => {
                let (s, e) = (at(*start, sr, frames.len()), at(*end, sr, frames.len()));
                if s < e {
                    frames.drain(s..e);
                }
            }
            EditOp::Silence { start, end } => {
                let (s, e) = (at(*start, sr, frames.len()), at(*end, sr, frames.len()));
                frames[s..e.max(s)].fill([0.0, 0.0]);
            }
            EditOp::FadeIn { secs } => {
                let n = at(*secs, sr, frames.len());
                for (i, f) in frames[..n].iter_mut().enumerate() {
                    scale(f, ((i as f64 / (n.max(2) - 1) as f64) * std::f64::consts::FRAC_PI_2).sin() as f32);
                }
            }
            EditOp::FadeOut { secs } => {
                let len = frames.len();
                let n = at(*secs, sr, len);
                for (i, f) in frames[len - n..].iter_mut().enumerate() {
                    scale(f, ((i as f64 / (n.max(2) - 1) as f64) * std::f64::consts::FRAC_PI_2).cos() as f32);
                }
            }
            EditOp::Gain { db, start, end } => {
                let g = 10f64.powf(db / 20.0) as f32;
                let (s, e) = match (start, end) {
                    (Some(s), Some(e)) => (at(*s, sr, frames.len()), at(*e, sr, frames.len())),
                    _ => (0, frames.len()),
                };
                frames[s..e.max(s)].iter_mut().for_each(|f| scale(f, g));
            }
            EditOp::Eq(e) => eq::apply_frames(&mut frames, sr, e),
            EditOp::Fx(f) => effects::apply_frames(&mut frames, sr, f),
            EditOp::Volume { points } => automation::apply(&mut frames, sr, points, 0.0),
            EditOp::Plugins { chain } => {
                if plugins::is_active(chain) {
                    frames = plugins::apply(chain, &Audio { sr, frames })?.frames;
                }
            }
        }
    }
    if frames.is_empty() {
        return Err("nothing is left after the edits".into());
    }
    Ok(Audio { sr, frames })
}

/// Waveform summary: `buckets` pairs of (min, max) of the channel mean, for drawing.
pub fn peaks(a: &Audio, buckets: usize) -> Vec<[f32; 2]> {
    peaks_of(&a.frames, buckets)
}

/// `peaks` over a slice of frames (a mix clip draws only the part of its source it plays).
pub fn peaks_of(frames: &[[f32; 2]], buckets: usize) -> Vec<[f32; 2]> {
    let n = frames.len();
    if n == 0 {
        return vec![];
    }
    let buckets = buckets.clamp(1, n);
    (0..buckets)
        .map(|b| {
            let (lo, hi) = (b * n / buckets, ((b + 1) * n / buckets).max(b * n / buckets + 1).min(n));
            frames[lo..hi].iter().fold([f32::MAX, f32::MIN], |m, f| {
                let v = (f[0] + f[1]) / 2.0;
                [m[0].min(v), m[1].max(v)]
            })
        })
        .collect()
}

/// Share of the energy above 4 kHz, in % (as the `dull` check measures it).
pub fn hf_pct(a: &Audio) -> Option<f64> {
    super::post::analyze::brightness(&a.mono(), a.sr).map(|(hf, _)| hf)
}

/// Highest absolute sample, in dBFS (`-inf` for silence is reported as -120).
pub fn sample_peak_db(a: &Audio) -> f64 {
    let p = a.frames.iter().flatten().fold(0f32, |m, s| m.max(s.abs()));
    if p <= 1e-6 { -120.0 } else { 20.0 * (p as f64).log10() }
}

fn edit_file(take_dir: &Path, variant: i64) -> PathBuf {
    take_dir.join("edits").join(format!("v{variant}.json"))
}

/// Where a variant's saved edit-list versions live (E5, see `studio::versions`).
pub fn versions_dir(take_dir: &Path, variant: i64) -> PathBuf {
    take_dir.join("edits").join(format!("v{variant}.versions"))
}

pub fn load_ops(take_dir: &Path, variant: i64) -> Vec<EditOp> {
    read_json(&edit_file(take_dir, variant))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v["ops"].clone()).ok())
        .unwrap_or_default()
}

pub fn save_ops(take_dir: &Path, variant: i64, ops: &[EditOp]) -> Result<(), String> {
    validate(ops)?;
    let path = edit_file(take_dir, variant);
    if ops.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    write_json(&path, &serde_json::json!({"ops": ops})).map_err(|e| format!("cannot save edits: {e}"))
}

/// Decoded variants kept in memory so tweaking an edit or flipping between versions does not
/// decode the file again. Holds the two most recent: enough for A/B.
#[derive(Default)]
pub struct Cache {
    entries: std::sync::Mutex<Vec<(PathBuf, std::sync::Arc<Audio>)>>,
}

impl Cache {
    pub fn decode(&self, path: &Path) -> Result<std::sync::Arc<Audio>, String> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = entries.iter().position(|(p, _)| p == path) {
            let hit = entries.remove(i);
            entries.push(hit.clone());
            return Ok(hit.1);
        }
        let audio = std::sync::Arc::new(super::post::audio::decode(path)?);
        entries.push((path.to_path_buf(), audio.clone()));
        if entries.len() > 2 {
            entries.remove(0);
        }
        Ok(audio)
    }
}

/// What the editor needs to draw and play the current state of one variant.
#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub ops: Vec<EditOp>,
    pub sr: u32,
    pub duration: f64,
    pub source_duration: f64,
    pub peaks: Vec<[f32; 2]>,
    pub peak_db: f64,
    /// Share of the energy above 4 kHz (%), edited and original: the measure behind the `dull` check.
    pub hf_pct: Option<f64>,
    pub source_hf_pct: Option<f64>,
    /// 16-bit WAV of the edited audio, for the player.
    pub preview: String,
}

pub const PEAK_BUCKETS: usize = 1600;

/// Write `a` as the 16-bit preview WAV `<preview_dir>/<key>-<rev>.wav` and return its path.
/// Older previews of the same `key` are removed so the cache folder does not grow.
pub fn write_preview(a: &Audio, preview_dir: &Path, key: &str, rev: u64) -> Result<String, String> {
    std::fs::create_dir_all(preview_dir).map_err(|e| format!("cannot create {}: {e}", preview_dir.display()))?;
    if let Ok(rd) = std::fs::read_dir(preview_dir) {
        for f in rd.flatten() {
            if f.file_name().to_string_lossy().starts_with(&format!("{key}-")) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    let path = preview_dir.join(format!("{key}-{rev}.wav"));
    super::post::audio::encode(a, &path, "wav", &Default::default())?;
    Ok(path.to_string_lossy().into_owned())
}

/// Render `ops` over `src`, write the preview WAV (see `write_preview`) and summarise it.
pub fn make_view(src: &Audio, ops: &[EditOp], preview_dir: &Path, key: &str, rev: u64) -> Result<View, String> {
    let out = render(src, ops)?;
    let (preview, (hf_pct, source_hf_pct)) = std::thread::scope(|s| {
        let hf = s.spawn(|| (hf_pct(&out), hf_pct(src)));
        (write_preview(&out, preview_dir, key, rev), hf.join().expect("brightness thread"))
    });
    let preview = preview?;
    Ok(View {
        ops: ops.to_vec(),
        sr: out.sr,
        duration: out.seconds(),
        source_duration: src.seconds(),
        peaks: peaks(&out, PEAK_BUCKETS),
        peak_db: sample_peak_db(&out),
        hf_pct,
        source_hf_pct,
        preview,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f64) -> Audio {
        let sr = 1000;
        Audio { sr, frames: (0..(secs * sr as f64) as usize).map(|_| [0.5, 0.5]).collect() }
    }

    #[test]
    fn delete_closes_the_gap() {
        let out = render(&tone(10.0), &[EditOp::Delete { start: 2.0, end: 5.0 }]).unwrap();
        assert_eq!(out.len(), 7000);
    }

    #[test]
    fn later_ops_see_the_shortened_track() {
        let ops = [EditOp::Delete { start: 0.0, end: 4.0 }, EditOp::Silence { start: 0.0, end: 1.0 }];
        let out = render(&tone(10.0), &ops).unwrap();
        assert_eq!(out.len(), 6000);
        assert_eq!(out.frames[999], [0.0, 0.0]);
        assert_eq!(out.frames[1000], [0.5, 0.5]);
    }

    #[test]
    fn fades_start_and_end_silent_and_leave_the_middle_alone() {
        let out = render(&tone(10.0), &[EditOp::FadeIn { secs: 1.0 }, EditOp::FadeOut { secs: 2.0 }]).unwrap();
        assert_eq!(out.frames[0], [0.0, 0.0]);
        assert!(out.frames[out.len() - 1][0].abs() < 1e-6, "cos(pi/2) is only zero to float precision");
        assert_eq!(out.frames[5000], [0.5, 0.5]);
        assert!(out.frames[500][0] > 0.0 && out.frames[500][0] < 0.5);
    }

    #[test]
    fn gain_applies_to_the_range_or_the_whole_track() {
        let whole = render(&tone(2.0), &[EditOp::Gain { db: -6.0206, start: None, end: None }]).unwrap();
        assert!((whole.frames[0][0] - 0.25).abs() < 1e-4);
        let part = render(&tone(2.0), &[EditOp::Gain { db: -6.0206, start: Some(1.0), end: Some(2.0) }]).unwrap();
        assert_eq!(part.frames[0][0], 0.5);
        assert!((part.frames[1500][0] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn ranges_past_the_end_are_clamped_not_fatal() {
        let out = render(&tone(2.0), &[EditOp::Delete { start: 1.5, end: 99.0 }]).unwrap();
        assert_eq!(out.len(), 1500);
    }

    #[test]
    fn bad_input_is_refused() {
        let a = tone(2.0);
        assert!(render(&a, &[EditOp::Delete { start: 1.0, end: 1.0 }]).is_err());
        assert!(render(&a, &[EditOp::Delete { start: f64::NAN, end: 1.0 }]).is_err());
        assert!(render(&a, &[EditOp::Gain { db: 80.0, start: None, end: None }]).is_err());
        assert!(render(&a, &[EditOp::Gain { db: 0.0, start: Some(0.0), end: None }]).is_err());
        assert!(render(&a, &[EditOp::FadeIn { secs: -1.0 }]).is_err());
        assert!(render(&a, &[EditOp::Delete { start: 0.0, end: 2.0 }]).is_err(), "deleting everything leaves nothing to play");
    }

    #[test]
    fn eq_runs_in_the_list_and_bad_settings_are_refused() {
        let flat = render(&tone(1.0), &[EditOp::Eq(EqSettings::default())]).unwrap();
        assert_eq!(flat.frames, tone(1.0).frames, "a flat EQ changes nothing");
        // a DC signal through a low cut dies away
        let cut = render(&tone(2.0), &[EditOp::Eq(EqSettings { low_cut_hz: 40.0, ..Default::default() })]).unwrap();
        assert!(cut.frames[1999][0].abs() < 0.01);
        assert!(render(&tone(1.0), &[EditOp::Eq(EqSettings { low_db: 20.0, ..Default::default() })]).is_err());
    }

    #[test]
    fn an_eq_op_reads_and_writes_as_op_eq() {
        let op: EditOp = serde_json::from_value(serde_json::json!({"op": "eq", "preset": "bright", "high_db": 4.0, "high_hz": 3500.0})).unwrap();
        let EditOp::Eq(e) = &op else { panic!("{op:?}") };
        assert_eq!((e.high_db, e.high_hz, e.low_hz, e.preset.as_deref()), (4.0, 3500.0, 200.0, Some("bright")));
        assert_eq!(serde_json::to_value(&op).unwrap()["op"], "eq");
    }

    #[test]
    fn an_fx_op_reads_as_op_fx_runs_in_the_list_and_is_checked() {
        let op: EditOp = serde_json::from_value(serde_json::json!({"op": "fx", "delay": {"time_ms": 500.0, "feedback": 0.0, "mix": 1.0, "high_cut_hz": 0.0}})).unwrap();
        assert_eq!(serde_json::to_value(&op).unwrap()["op"], "fx");
        let mut a = tone(2.0);
        a.frames.iter_mut().skip(100).for_each(|f| *f = [0.0, 0.0]);
        let out = render(&a, &[op]).unwrap();
        assert_eq!(out.frames[550], [0.5, 0.5], "the echo of the first 0.1 s arrives 0.5 s later");
        let bad: EditOp = serde_json::from_value(serde_json::json!({"op": "fx", "reverb": {"size": 3.0}})).unwrap();
        assert!(render(&tone(1.0), &[bad]).is_err());
    }

    #[test]
    fn volume_automation_runs_on_the_timeline_after_earlier_edits() {
        let pts = vec![Point { t: 0.0, db: 0.0 }, Point { t: 1.0, db: -60.0 }];
        // the delete shifts everything left, so the envelope's 1 s is the original 3 s
        let out = render(&tone(5.0), &[EditOp::Delete { start: 0.0, end: 2.0 }, EditOp::Volume { points: pts }]).unwrap();
        assert_eq!(out.frames[0][0], 0.5);
        assert!(out.frames[1500][0].abs() < 0.001);
        let op: EditOp = serde_json::from_value(serde_json::json!({"op": "volume", "points": [{"t": 0.0, "db": -3.0}]})).unwrap();
        assert_eq!(op, EditOp::Volume { points: vec![Point { t: 0.0, db: -3.0 }] });
        assert!(render(&tone(1.0), &[EditOp::Volume { points: vec![] }]).is_err());
    }

    #[test]
    fn peaks_cover_the_track_and_find_the_extremes() {
        let mut a = tone(1.0);
        a.frames[700] = [-1.0, -1.0];
        let p = peaks(&a, 10);
        assert_eq!(p.len(), 10);
        assert_eq!(p[7][0], -1.0);
        assert_eq!(p[0], [0.5, 0.5]);
        assert!((sample_peak_db(&a) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn edits_survive_a_round_trip_and_an_empty_list_removes_the_file() {
        let dir = std::env::temp_dir().join(format!("nusic-edit-{}", std::process::id()));
        let ops = vec![EditOp::Delete { start: 1.0, end: 2.0 }, EditOp::FadeOut { secs: 0.5 }, EditOp::Gain { db: -3.0, start: None, end: None }];
        save_ops(&dir, 2, &ops).unwrap();
        assert_eq!(load_ops(&dir, 2), ops);
        assert!(load_ops(&dir, 1).is_empty());
        save_ops(&dir, 2, &[]).unwrap();
        assert!(load_ops(&dir, 2).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_replaces_the_previous_one_for_the_same_key() {
        let dir = std::env::temp_dir().join(format!("nusic-preview-{}", std::process::id()));
        let a = tone(1.0);
        let v1 = make_view(&a, &[], &dir, "take-v1", 1).unwrap();
        let v2 = make_view(&a, &[EditOp::Delete { start: 0.0, end: 0.5 }], &dir, "take-v1", 2).unwrap();
        assert!(!Path::new(&v1.preview).exists() && Path::new(&v2.preview).exists());
        assert_eq!((v1.duration, v2.duration), (1.0, 0.5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
