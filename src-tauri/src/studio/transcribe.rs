//! Audio to MIDI (milestone E7): transcribe each stem of a stem-separation take, then open the
//! notes as MIDI tracks (E6d) in a new mix, each next to its muted stem for comparison.
//!
//! The transcribers are a Python add-on like E5's demucs (`addon.rs`): `resources/
//! transcribe_worker.py` writes one notes file per stem, in seconds. Everything after that is
//! here, in Rust: seconds become beats on the tempo detected from the separated source (E5's
//! `musical.rs`), notes are tidied (overlaps on one key cut, optional snapping to a grid), and the
//! mix is written. The notes files stay in the take's `midi/` folder.

use super::addon::{self, Runner};
use super::json::write_json;
use super::midi::{MAX_NOTES, MidiPart, Note};
use super::mix::{self, Clip, Mix, Tempo, Track};
use super::post::audio::Audio;
use super::post::musical;
use crate::setup::exec::Cmd;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use super::addon::{State, Status};

/// What `install` puts in the add-on folder (`--no-deps`: they need only torch, torchaudio, numpy
/// and scipy, which ACE-Step's environment has). basic-pitch and ADTOF are in
/// `resources/transcribe/`; Transkun (piano, MIT) comes as its package with its 56 MB weights.
pub const PACKAGES: [&str; 3] = ["nnAudio==0.3.3", "transkun==2.0.1", "moduleconf==0.1.4"];
/// Transcribers a pitched stem can use; drums always use ADTOF.
pub const PITCHED: [&str; 2] = ["basic-pitch", "transkun"];
/// Folder name a stem-separation variant carries in `meta.json` → (track name, GM program, drums).
const STEMS: [(&str, &str, u8, bool); 6] = [
    ("drums", "鼓", 0, true),
    ("bass", "貝斯", 33, false),
    ("other", "其他", 0, false),
    ("vocals", "人聲", 53, false),
    ("guitar", "吉他", 25, false),
    ("piano", "鋼琴", 0, false),
];
/// Length given to drum hits (beats): transcribers only report the onset.
const DRUM_BEATS: f64 = 0.25;

pub fn site_dir(engine_root: &Path) -> PathBuf {
    engine_root.join("midi").join("site")
}

/// Where the worker keeps downloaded weights (outside `site`, so a reinstall keeps them).
pub fn models_dir(site: &Path) -> PathBuf {
    site.parent().map_or_else(|| site.join("models"), |p| p.join("models"))
}

/// How loud a stem is where it plays: the 95th percentile of 400 ms RMS windows, dBFS
/// (-120 for silence). Quiet passages and gaps do not pull it down; leakage stays low.
pub fn level_db(a: &Audio) -> f64 {
    let win = (a.sr as usize * 2 / 5).max(1);
    let mut levels: Vec<f64> = a
        .frames
        .chunks(win)
        .filter(|c| c.len() * 2 >= win)
        .map(|c| (c.iter().map(|f| ((f[0] as f64).powi(2) + (f[1] as f64).powi(2)) / 2.0).sum::<f64>() / c.len() as f64).sqrt())
        .collect();
    if levels.is_empty() {
        return -120.0;
    }
    levels.sort_by(f64::total_cmp);
    let p95 = levels[((levels.len() - 1) as f64 * 0.95).round() as usize];
    if p95 <= 1e-6 { -120.0 } else { (20.0 * p95.log10()).max(-120.0) }
}

/// Import folders that must be in the add-on folder for it to count as installed.
pub const PACKAGE_DIRS: [&str; 1] = ["nnAudio"];
/// A stem quieter than this (dBFS, see `level_db`) is not transcribed: basic-pitch writes notes
/// for the leakage in a near-silent stem (MSI bench: a -58 dBFS vocals stem of an instrumental
/// track gave 192 notes).
pub const GATE_DB: f64 = -45.0;

pub fn installed(site: &Path) -> bool {
    site.is_dir() && PACKAGE_DIRS.iter().all(|d| site.join(d).is_dir())
}

/// Transkun came with the add-on (E7b; an E7a install lacks it until reinstalled).
pub fn has_transkun(site: &Path) -> bool {
    site.join("transkun").join("pretrained").join("2.0.pt").is_file() && site.join("moduleconf").is_dir()
}

/// The transcriber for each stem: drums → ADTOF; a choice from `PITCHED` where given; piano →
/// Transkun when installed; everything else → basic-pitch.
pub fn models_for(stems: &[String], chosen: Option<&BTreeMap<String, String>>, transkun: bool) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for stem in stems {
        let model = if stem == "drums" {
            "adtof".to_string()
        } else if let Some(m) = chosen.and_then(|c| c.get(stem)) {
            if !PITCHED.contains(&m.as_str()) {
                return Err(format!("unknown transcriber '{m}' for {stem}"));
            }
            if m == "transkun" && !transkun {
                return Err("Transkun is not installed: reinstall the transcription add-on".into());
            }
            m.clone()
        } else if stem == "piano" && transkun {
            "transkun".into()
        } else {
            "basic-pitch".into()
        };
        out.insert(stem.clone(), model);
    }
    Ok(out)
}

/// A note as the worker reports it.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct SecNote {
    pub pitch: u8,
    /// Seconds from the start of the stem.
    pub start: f64,
    pub end: f64,
    #[serde(default = "d_velocity")]
    pub velocity: u8,
}

fn d_velocity() -> u8 {
    100
}

/// `<take>/midi/<stem>.json`, written by the worker.
#[derive(Debug, Clone, Deserialize)]
pub struct StemNotes {
    pub stem: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub drums: bool,
    pub notes: Vec<SecNote>,
}

/// How notes are tidied on the way to beats.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tidy {
    /// 0 = keep the transcribed timing, 1 = starts and ends exactly on the grid.
    #[serde(default)]
    pub snap: f64,
    /// Grid in beats (0.25 = sixteenth notes in 4/4).
    #[serde(default = "d_grid")]
    pub grid: f64,
    /// Notes shorter than this (seconds) are dropped (not drum hits).
    #[serde(default = "d_min_len")]
    pub min_len: f64,
}

fn d_grid() -> f64 {
    0.25
}
fn d_min_len() -> f64 {
    0.03
}

impl Default for Tidy {
    fn default() -> Self {
        Tidy { snap: 0.0, grid: d_grid(), min_len: d_min_len() }
    }
}

/// Measurements of one transcribed part, shown next to it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartStats {
    pub stem: String,
    pub model: String,
    pub notes: usize,
    /// Lowest and highest key; none without notes.
    pub low: Option<u8>,
    pub high: Option<u8>,
    /// Most notes sounding at once.
    pub max_polyphony: usize,
}

/// The tempo to place notes with: detected from the audio, else the take's planned BPM, else
/// 120. Bars start at the first detected beat, folded into the first beat so no note is early.
pub fn tempo_for(a: &Audio, planned_bpm: Option<f64>, beats_per_bar: u32) -> Tempo {
    let m = musical::analyze(a);
    let bpm = m.bpm.or(planned_bpm).filter(|b| (mix::BPM_RANGE.0..=mix::BPM_RANGE.1).contains(b)).unwrap_or(120.0);
    let bpm = (bpm * 10.0).round() / 10.0;
    let offset = m.beats.first().map_or(0.0, |b| b.rem_euclid(60.0 / bpm));
    Tempo { bpm, beats_per_bar: beats_per_bar.clamp(1, mix::BEATS_PER_BAR_MAX), offset: (offset * 1000.0).round() / 1000.0 }
}

fn snap_to(x: f64, tidy: &Tidy) -> f64 {
    if tidy.snap <= 0.0 || tidy.grid <= 0.0 {
        return x;
    }
    let g = (x / tidy.grid).round() * tidy.grid;
    x + tidy.snap.min(1.0) * (g - x)
}

/// Seconds → beats from the first bar, tidied.
pub fn to_part(stem: &StemNotes, program: u8, tempo: &Tempo, tidy: &Tidy) -> MidiPart {
    let spb = 60.0 / tempo.bpm;
    let beat = |t: f64| ((t - tempo.offset) / spb).max(0.0);
    let mut notes: Vec<Note> = stem
        .notes
        .iter()
        .filter(|n| n.pitch <= 127 && n.start.is_finite() && n.end.is_finite())
        .filter(|n| stem.drums || n.end - n.start >= tidy.min_len)
        .filter_map(|n| {
            let start = snap_to(beat(n.start), tidy).clamp(0.0, super::midi::MAX_BEAT);
            let length = if stem.drums {
                DRUM_BEATS
            } else {
                let end = snap_to(beat(n.end), tidy);
                // a note snapped to nothing keeps one grid step (or its own length unsnapped)
                if end - start > 1e-6 { end - start } else if tidy.snap > 0.0 { tidy.grid } else { return None }
            };
            Some(Note { pitch: n.pitch, start, length: length.min(super::midi::MAX_BEAT), velocity: n.velocity.clamp(1, 127) })
        })
        .collect();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    // one key sounds once at a time: cut a note where the next one on its key starts
    let mut last: BTreeMap<u8, usize> = BTreeMap::new();
    let mut keep = vec![true; notes.len()];
    for i in 0..notes.len() {
        if let Some(&j) = last.get(&notes[i].pitch) {
            let gap = notes[i].start - notes[j].start;
            if gap < 1e-6 {
                // same start: keep the louder (and longer)
                keep[i] = false;
                notes[j].velocity = notes[j].velocity.max(notes[i].velocity);
                notes[j].length = notes[j].length.max(notes[i].length);
                continue;
            }
            if notes[j].start + notes[j].length > notes[i].start {
                notes[j].length = gap;
            }
        }
        last.insert(notes[i].pitch, i);
    }
    let mut notes: Vec<Note> = notes.into_iter().zip(keep).filter_map(|(n, k)| k.then_some(n)).collect();
    if notes.len() > MAX_NOTES {
        // keep the loudest, in time order
        let mut by_vel: Vec<usize> = (0..notes.len()).collect();
        by_vel.sort_by(|&a, &b| notes[b].velocity.cmp(&notes[a].velocity).then(a.cmp(&b)));
        let mut idx: Vec<usize> = by_vel.into_iter().take(MAX_NOTES).collect();
        idx.sort_unstable();
        notes = idx.into_iter().map(|i| notes[i].clone()).collect();
    }
    MidiPart { program, drums: stem.drums, soundfont: None, notes }
}

pub fn stats(stem: &str, model: &str, part: &MidiPart) -> PartStats {
    let mut edges: Vec<(f64, i32)> = part.notes.iter().flat_map(|n| [(n.start, 1), (n.start + n.length, -1)]).collect();
    // ends before starts at the same time: back-to-back notes are not chords
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut now, mut max) = (0i32, 0i32);
    for (_, d) in edges {
        now += d;
        max = max.max(now);
    }
    PartStats {
        stem: stem.into(),
        model: model.into(),
        notes: part.notes.len(),
        low: part.notes.iter().map(|n| n.pitch).min(),
        high: part.notes.iter().map(|n| n.pitch).max(),
        max_polyphony: max as usize,
    }
}

/// How well a part's pitch classes follow its stem over time: Pearson r between the stem's
/// chroma frames and the notes' (velocity per pitch class while sounding), over the frames where
/// the stem has sound. It measures agreement with the audio, not transcription accuracy (overtones
/// and leakage count too). None for drums or when there is nothing to compare.
pub fn chroma_r(audio: &Audio, part: &MidiPart, tempo: &Tempo) -> Option<f64> {
    if part.drums || part.notes.is_empty() {
        return None;
    }
    let (frames, hop) = musical::chroma_frames(audio);
    let centre = hop; // half of the analysis window (two hops)
    let mut midi = vec![[0.0f64; 12]; frames.len()];
    for n in &part.notes {
        let (a, b) = (super::midi::beat_secs(n.start, tempo), super::midi::beat_secs(n.start + n.length, tempo));
        let first = ((a - centre) / hop).ceil().max(0.0) as usize;
        let last = (((b - centre) / hop).floor().max(-1.0) + 1.0) as usize;
        for f in midi.iter_mut().take(last.min(frames.len())).skip(first) {
            f[(n.pitch % 12) as usize] += n.velocity as f64;
        }
    }
    let (mut xs, mut ys) = (vec![], vec![]);
    for (a, m) in frames.iter().zip(&midi) {
        if a.iter().sum::<f64>() > 0.0 {
            xs.extend_from_slice(a);
            ys.extend_from_slice(m);
        }
    }
    let n = xs.len() as f64;
    if n < 24.0 {
        return None;
    }
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in xs.iter().zip(&ys) {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx).powi(2);
        syy += (y - my).powi(2);
    }
    (sxx > 0.0 && syy > 0.0).then(|| (sxy / (sxx * syy).sqrt() * 100.0).round() / 100.0)
}

fn stem_info(stem: &str) -> (&'static str, u8, bool) {
    STEMS.iter().find(|s| s.0 == stem).map_or(("", 0, false), |s| (s.1, s.2, s.3))
}

/// What a transcription produced, kept in `<take>/midi/transcription.json` so the notes can be
/// tidied again into a new mix without running the models.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub tempo: Tempo,
    /// Level of every stem asked for, dBFS.
    pub levels: BTreeMap<String, f64>,
    /// Stems under the gate: `{stem, level_db}`.
    pub skipped: Vec<Value>,
    pub elapsed_s: Option<f64>,
    /// (stem, variant, stem audio, notes file in `midi/`).
    pub files: Vec<(String, i64, PathBuf, String)>,
}

/// Notes files → tidied parts → a new mix, plus the summary the UI shows (also written to
/// `<take>/midi/transcription.json` with the run).
pub fn assemble(ws: &Path, take: &Value, run: &Run, tidy: &Tidy) -> Result<(Mix, Value), String> {
    let out = PathBuf::from(take["dir"].as_str().unwrap_or("")).join("midi");
    let mut parts = vec![];
    let mut report = vec![];
    for (stem, variant, audio, file) in &run.files {
        let text = std::fs::read_to_string(out.join(file)).map_err(|e| format!("cannot read the {stem} notes: {e}"))?;
        let notes: StemNotes = serde_json::from_str(&text).map_err(|e| format!("bad {stem} notes: {e}"))?;
        let (_, program, _) = stem_info(stem);
        let part = to_part(&notes, program, &run.tempo, tidy);
        let r = if part.drums { None } else { super::post::audio::decode(audio).ok().and_then(|a| chroma_r(&a, &part, &run.tempo)) };
        let mut row = json!(stats(stem, &notes.model, &part));
        row["level_db"] = json!(run.levels.get(stem));
        row["chroma_r"] = json!(r);
        report.push(row);
        parts.push((stem.clone(), *variant, part));
    }
    if parts.is_empty() {
        return Err("the transcription worker wrote no notes".into());
    }
    parts.truncate(mix::MAX_TRACKS);
    let title = take["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("track");
    let take_id = take["id"].as_str().unwrap_or("").to_string();
    let saved = mix::save(ws, &build_mix(format!("{title}（MIDI）"), &take_id, run.tempo.clone(), parts))?;
    let summary = json!({"tempo": run.tempo, "parts": report, "skipped": run.skipped, "gate_db": GATE_DB, "elapsed_s": run.elapsed_s, "tidy": tidy, "mix": saved.id});
    let _ = write_json(&out.join("transcription.json"), &json!({"run": run, "summary": summary}));
    Ok((saved, summary))
}

/// The last transcription of a take, if any: its run and summary.
pub fn last_run(take: &Value) -> Option<(Run, Value)> {
    let path = PathBuf::from(take["dir"].as_str()?).join("midi").join("transcription.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some((serde_json::from_value(v["run"].clone()).ok()?, v["summary"].clone()))
}

/// The mix: one MIDI track per part, then (while there is room) each stem muted, for comparison.
pub fn build_mix(name: String, take_id: &str, tempo: Tempo, parts: Vec<(String, i64, MidiPart)>) -> Mix {
    let mut tracks: Vec<Track> = parts
        .iter()
        .map(|(stem, _, part)| {
            let label = stem_info(stem).0;
            Track { name: format!("{} MIDI", if label.is_empty() { stem.as_str() } else { label }), midi: Some(part.clone()), ..Default::default() }
        })
        .collect();
    for (stem, variant, _) in &parts {
        if tracks.len() >= mix::MAX_TRACKS {
            break;
        }
        let label = stem_info(stem).0;
        tracks.push(Track {
            name: format!("{}（原音）", if label.is_empty() { stem.as_str() } else { label }),
            mute: true,
            clips: vec![Clip { take: take_id.into(), variant: *variant, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 }],
            ..Default::default()
        });
    }
    Mix { id: String::new(), name, tracks, master: None, tempo: Some(tempo), loop_range: None, pending: vec![], key: None, chords: vec![] }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscribeInput {
    /// A stem-separation take (its variants carry `stem`).
    pub id: String,
    /// Only these stems (default: all, at most `mix::MAX_TRACKS`).
    #[serde(default)]
    pub stems: Option<Vec<String>>,
    /// auto | cuda | cpu
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub tidy: Option<Tidy>,
    /// Transcriber per pitched stem (from `PITCHED`); see `models_for`.
    #[serde(default)]
    pub models: Option<BTreeMap<String, String>>,
}

/// Everything a transcription needs, gathered by the command.
pub struct Job {
    pub python: Vec<String>,
    pub script: PathBuf,
    pub site: PathBuf,
    pub ws: PathBuf,
    /// The take as the library lists it (with `dir` and `variants`).
    pub take: Value,
    /// The audio the stems were separated from, for the tempo.
    pub source: Arc<Audio>,
    pub input: TranscribeInput,
}

/// (stem, variant index, file) of a stem-separation take, in its order.
pub fn take_stems(take: &Value) -> Vec<(String, i64, PathBuf)> {
    let dir = Path::new(take["dir"].as_str().unwrap_or(""));
    take["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| Some((v["stem"].as_str()?.to_string(), v["index"].as_i64()?, dir.join(v["file"].as_str()?))))
        .collect()
}

#[derive(Clone, Default)]
pub struct Transcriber(Runner);

impl Transcriber {
    pub fn status(&self, site: &Path) -> Status {
        let mut s = self.0.status(installed(site));
        if has_transkun(site) {
            s.features.push("transkun".into());
        }
        s
    }

    pub fn cancel(&self) {
        self.0.cancel()
    }

    pub fn install(&self, uv: PathBuf, python: PathBuf, site: PathBuf) -> Result<(), String> {
        self.0.install("transcription", uv, python, site, PACKAGES.iter().map(|p| p.to_string()).collect())
    }

    /// Transcribe in the background; the result is a new mix (`Status::mix_id`).
    pub fn start(&self, job: Job) -> Result<(), String> {
        if !installed(&job.site) {
            return Err("the transcription add-on is not installed".into());
        }
        let device = job.input.device.clone().unwrap_or_else(|| "auto".into());
        if !["auto", "cuda", "cpu"].contains(&device.as_str()) {
            return Err(format!("unknown device '{device}'"));
        }
        let all = take_stems(&job.take);
        if all.is_empty() {
            return Err("this take is not a stem separation: separate it into stems first".into());
        }
        let wanted: Vec<_> = match &job.input.stems {
            Some(s) => all.into_iter().filter(|(st, ..)| s.contains(st)).collect(),
            None => all,
        };
        if wanted.is_empty() {
            return Err("no stems chosen".into());
        }
        let names: Vec<String> = wanted.iter().map(|w| w.0.clone()).collect();
        models_for(&names, job.input.models.as_ref(), has_transkun(&job.site))?;
        let source = job.input.id.clone();
        self.0.spawn("transcription", source, "auto".into(), move |r| run(r, &job, &wanted, &device))
    }
}

fn run(runner: &Runner, job: &Job, stems: &[(String, i64, PathBuf)], device: &str) -> Result<String, String> {
    let dir = PathBuf::from(job.take["dir"].as_str().unwrap_or(""));
    let out = dir.join("midi");
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    runner.set(|s| s.phase = "measuring".into());
    let mut levels = BTreeMap::new();
    let mut skipped = vec![];
    let mut loud = vec![];
    for (stem, variant, file) in stems {
        let db = (level_db(&super::post::audio::decode(file)?) * 10.0).round() / 10.0;
        levels.insert(stem.clone(), db);
        if db < GATE_DB { skipped.push(json!({"stem": stem, "level_db": db})) } else { loud.push((stem.clone(), *variant, file.clone())) }
    }
    if loud.is_empty() {
        return Err(format!("every stem is quieter than {GATE_DB} dBFS: nothing to transcribe"));
    }
    let stems = &loud[..];
    let names: Vec<String> = stems.iter().map(|s| s.0.clone()).collect();
    let models = models_for(&names, job.input.models.as_ref(), has_transkun(&job.site))?;
    let mut argv = job.python.clone();
    argv.push(job.script.to_string_lossy().into_owned());
    for (stem, _, file) in stems {
        argv.extend(["--stem".into(), format!("{stem}={}", file.display())]);
        argv.extend(["--model".into(), format!("{stem}={}", models[stem])]);
    }
    argv.extend(["--out".into(), out.to_string_lossy().into_owned(), "--models".into(), models_dir(&job.site).to_string_lossy().into_owned()]);
    argv.extend(["--device".into(), device.into()]);
    let cmd = Cmd::new(argv, dir.clone()).env("PYTHONPATH", addon::pythonpath(&job.site));
    let result = runner.run_worker(&cmd)?;
    let used = result["device"].as_str().unwrap_or(device).to_string();
    runner.set(|s| (s.phase, s.pct, s.device) = ("writing".into(), 0.95, Some(used.clone())));

    let spec = &job.take["spec"];
    let planned = spec["bpm"].as_f64();
    let per_bar = spec["time_signature"].as_str().and_then(|t| t.split('/').next()?.trim().parse().ok()).or(spec["time_signature"].as_u64().map(|n| n as u32)).unwrap_or(4);
    let tempo = tempo_for(&job.source, planned, per_bar);
    let files: Vec<(String, i64, PathBuf, String)> = stems
        .iter()
        .filter_map(|(stem, variant, audio)| Some((stem.clone(), *variant, audio.clone(), result["files"][stem].as_str()?.to_string())))
        .collect();
    let run = Run { tempo, levels, skipped, elapsed_s: result["elapsed_s"].as_f64(), files };
    let (saved, summary) = assemble(&job.ws, &job.take, &run, &job.input.tidy.unwrap_or_default())?;
    let take_id = job.take["id"].as_str().unwrap_or(&job.input.id).to_string();
    runner.set(|s| (s.mix_id, s.report) = (Some(saved.id.clone()), summary));
    Ok(take_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(pitch: u8, start: f64, end: f64, velocity: u8) -> SecNote {
        SecNote { pitch, start, end, velocity }
    }

    fn stem(drums: bool, notes: Vec<SecNote>) -> StemNotes {
        StemNotes { stem: if drums { "drums" } else { "bass" }.into(), model: "test".into(), drums, notes }
    }

    const T120: Tempo = Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.25 };

    #[test]
    fn seconds_become_beats_from_the_first_bar() {
        // 120 BPM: 0.5 s per beat; bars start at 0.25 s
        let p = to_part(&stem(false, vec![n(40, 0.75, 1.75, 90), n(43, 0.1, 0.5, 80)]), 33, &T120, &Tidy::default());
        assert_eq!(p.program, 33);
        assert!(!p.drums);
        assert_eq!(p.notes[0], Note { pitch: 43, start: 0.0, length: 0.5, velocity: 80 }, "a note before the first bar starts at 0");
        assert_eq!(p.notes[1], Note { pitch: 40, start: 1.0, length: 2.0, velocity: 90 });
        p.validate().unwrap();
    }

    #[test]
    fn drum_hits_get_a_fixed_length_and_short_notes_are_dropped() {
        let d = to_part(&stem(true, vec![n(36, 0.25, 0.26, 100), n(38, 0.75, 0.75, 0)]), 0, &T120, &Tidy::default());
        assert!(d.drums);
        assert_eq!(d.notes.iter().map(|x| (x.pitch, x.start, x.length, x.velocity)).collect::<Vec<_>>(), [(36, 0.0, DRUM_BEATS, 100), (38, 1.0, DRUM_BEATS, 1)]);
        let p = to_part(&stem(false, vec![n(40, 0.25, 0.26, 100), n(41, 0.25, 0.5, 100)]), 0, &T120, &Tidy::default());
        assert_eq!(p.notes.len(), 1, "10 ms is shorter than the 30 ms minimum");
    }

    #[test]
    fn snapping_moves_notes_towards_the_grid() {
        // start 1.1 beats, end 2.0 beats
        let s = stem(false, vec![n(50, 0.25 + 0.55, 0.25 + 1.0, 100)]);
        let half = to_part(&s, 0, &T120, &Tidy { snap: 0.5, grid: 0.25, min_len: 0.0 });
        assert!((half.notes[0].start - 1.05).abs() < 1e-9, "{:?}", half.notes[0]);
        let full = to_part(&s, 0, &T120, &Tidy { snap: 1.0, grid: 0.25, min_len: 0.0 });
        assert_eq!((full.notes[0].start, full.notes[0].length), (1.0, 1.0));
        // a note that snaps to nothing keeps one grid step
        let tiny = to_part(&stem(false, vec![n(50, 0.25 + 0.5, 0.25 + 0.52, 100)]), 0, &T120, &Tidy { snap: 1.0, grid: 0.25, min_len: 0.0 });
        assert_eq!((tiny.notes[0].start, tiny.notes[0].length), (1.0, 0.25));
    }

    #[test]
    fn a_key_sounds_once_at_a_time() {
        let p = to_part(&stem(false, vec![n(60, 0.25, 1.25, 70), n(60, 0.75, 1.0, 90), n(60, 0.75, 1.5, 50), n(64, 0.25, 1.25, 60)]), 0, &T120, &Tidy::default());
        let got: Vec<_> = p.notes.iter().map(|x| (x.pitch, x.start, x.length, x.velocity)).collect();
        // the first C is cut where the second starts; the two C's starting together merge (louder, longer)
        assert_eq!(got, [(60, 0.0, 1.0, 70), (64, 0.0, 2.0, 60), (60, 1.0, 1.5, 90)]);
        let st = stats("bass", "test", &p);
        assert_eq!((st.notes, st.low, st.high, st.max_polyphony), (3, Some(60), Some(64), 2), "back-to-back C's are not a chord");
    }

    #[test]
    fn too_many_notes_keeps_the_loudest_in_time_order() {
        let notes = (0..MAX_NOTES + 10).map(|i| n(40 + (i % 20) as u8, i as f64 * 0.1, i as f64 * 0.1 + 0.05, if i < 10 { 1 } else { 100 })).collect();
        let p = to_part(&stem(false, notes), 0, &Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 }, &Tidy::default());
        assert_eq!(p.notes.len(), MAX_NOTES);
        assert!(p.notes.iter().all(|x| x.velocity == 100));
        assert!(p.notes.windows(2).all(|w| w[0].start <= w[1].start));
    }

    #[test]
    fn tempo_comes_from_the_audio_else_the_plan() {
        // clicks every 0.5 s from 0.3 s: 120 BPM, bars from 0.3 s
        let sr = 48_000;
        let mut frames = vec![[0.0f32; 2]; sr * 20];
        for k in 0..39 {
            let at = (0.3 * sr as f64) as usize + k * sr / 2;
            for i in 0..200 {
                let v = (1.0 - i as f32 / 200.0) * if i % 2 == 0 { 0.8 } else { -0.8 };
                frames[at + i] = [v, v];
            }
        }
        let t = tempo_for(&Audio { sr: sr as u32, frames }, Some(90.0), 3);
        assert!((t.bpm - 120.0).abs() < 1.0, "{t:?}");
        assert!((t.offset - 0.3).abs() < 0.03 || (t.offset - 0.3).abs() > 0.47, "{t:?}");
        assert_eq!(t.beats_per_bar, 3);
        let silent = tempo_for(&Audio { sr: 48_000, frames: vec![[0.0; 2]; 48_000 * 20] }, Some(90.0), 4);
        assert_eq!((silent.bpm, silent.offset), (90.0, 0.0));
        assert_eq!(tempo_for(&Audio { sr: 48_000, frames: vec![] }, None, 4).bpm, 120.0);
    }

    #[test]
    fn the_mix_has_a_midi_track_per_stem_and_the_stems_muted() {
        let part = |p| MidiPart { program: p, drums: false, soundfont: None, notes: vec![Note { pitch: 40, start: 0.0, length: 1.0, velocity: 100 }] };
        let four: Vec<_> = ["drums", "bass", "other", "vocals"].iter().enumerate().map(|(i, s)| (s.to_string(), i as i64 + 1, part(0))).collect();
        let m = build_mix("Rain（MIDI）".into(), "rain-stems", T120, four);
        let names: Vec<_> = m.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["鼓 MIDI", "貝斯 MIDI", "其他 MIDI", "人聲 MIDI", "鼓（原音）", "貝斯（原音）", "其他（原音）", "人聲（原音）"]);
        assert!(m.tracks[..4].iter().all(|t| t.midi.is_some() && !t.mute && t.clips.is_empty()));
        assert!(m.tracks[4..].iter().all(|t| t.mute && t.midi.is_none() && t.clips[0].take == "rain-stems"));
        assert_eq!(m.tracks[5].clips[0].variant, 2);
        mix::validate(&m).unwrap();
        // six stems: no room for all the originals
        let six: Vec<_> = ["drums", "bass", "other", "vocals", "guitar", "piano"].iter().enumerate().map(|(i, s)| (s.to_string(), i as i64 + 1, part(0))).collect();
        let m = build_mix("x".into(), "t", T120, six);
        assert_eq!(m.tracks.len(), mix::MAX_TRACKS);
        assert_eq!(m.tracks[7].name, "貝斯（原音）");
        mix::validate(&m).unwrap();
    }

    #[test]
    fn chroma_r_tells_matching_notes_from_wrong_ones() {
        let sr = 48_000;
        // C4 for 8 s, then E4 for 8 s
        let frames: Vec<[f32; 2]> = (0..sr * 16)
            .map(|k| {
                let f = if k < sr * 8 { 261.63 } else { 329.63 };
                let v = 0.3 * (2.0 * std::f32::consts::PI * f * k as f32 / sr as f32).sin();
                [v, v]
            })
            .collect();
        let a = Audio { sr: sr as u32, frames };
        let t = Tempo { bpm: 60.0, beats_per_bar: 4, offset: 0.0 };
        let notes = |p1: u8, p2: u8| MidiPart { program: 0, drums: false, soundfont: None, notes: vec![Note { pitch: p1, start: 0.0, length: 8.0, velocity: 100 }, Note { pitch: p2, start: 8.0, length: 8.0, velocity: 100 }] };
        let good = chroma_r(&a, &notes(60, 64), &t).unwrap();
        let swapped = chroma_r(&a, &notes(64, 60), &t).unwrap();
        let wrong = chroma_r(&a, &notes(66, 70), &t).unwrap();
        assert!(good > 0.8, "{good}");
        assert!(swapped < 0.2 && wrong < 0.2 && good > swapped + 0.6, "{good} {swapped} {wrong}");
        let mut drums = notes(36, 38);
        drums.drums = true;
        assert_eq!(chroma_r(&a, &drums, &t), None);
    }

    #[test]
    fn each_stem_gets_its_transcriber() {
        let stems: Vec<String> = ["drums", "bass", "piano", "guitar"].iter().map(|s| s.to_string()).collect();
        let m = models_for(&stems, None, true).unwrap();
        assert_eq!((m["drums"].as_str(), m["bass"].as_str(), m["piano"].as_str(), m["guitar"].as_str()), ("adtof", "basic-pitch", "transkun", "basic-pitch"));
        assert_eq!(models_for(&stems, None, false).unwrap()["piano"], "basic-pitch", "without Transkun installed");
        let chosen = BTreeMap::from([("piano".to_string(), "basic-pitch".to_string()), ("guitar".to_string(), "transkun".to_string()), ("drums".to_string(), "basic-pitch".to_string())]);
        let m = models_for(&stems, Some(&chosen), true).unwrap();
        assert_eq!((m["drums"].as_str(), m["piano"].as_str(), m["guitar"].as_str()), ("adtof", "basic-pitch", "transkun"), "drums always ADTOF");
        assert!(models_for(&stems, Some(&chosen), false).unwrap_err().contains("not installed"));
        let bad = BTreeMap::from([("bass".to_string(), "mt3".to_string())]);
        assert!(models_for(&stems, Some(&bad), true).is_err());
    }

    #[test]
    fn level_is_where_the_stem_plays() {
        let sr = 48_000;
        let sine_for = |secs: f64| -> Audio {
            let on = (secs * sr as f64) as usize;
            Audio { sr: sr as u32, frames: (0..sr * 20).map(|k| { let v = if k < on { 0.5 * (k as f32 * 0.1).sin() } else { 0.0 }; [v, v] }).collect() }
        };
        // a 0.5 amplitude sine (RMS 0.354 = -9 dBFS) playing 2 s of 20: the silence does not count
        assert!((level_db(&sine_for(2.0)) - -9.03).abs() < 0.05, "{}", level_db(&sine_for(2.0)));
        // a single 0.4 s burst is not where the stem plays
        assert_eq!(level_db(&sine_for(0.4)), -120.0);
        assert_eq!(level_db(&Audio { sr: 48_000, frames: vec![] }), -120.0);
    }

    fn python() -> Option<String> {
        crate::engine::python::find_on_path("python3").or_else(|| crate::engine::python::find_on_path("python")).map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    fn a_transcription_writes_notes_and_opens_a_mix() {
        let Some(py) = python() else { return };
        let root = std::env::temp_dir().join(format!("nusic-transcribe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let site = root.join("site");
        std::fs::create_dir_all(site.join("nnAudio")).unwrap();
        let take_dir = root.join("output").join("rain-stems");
        std::fs::create_dir_all(&take_dir).unwrap();
        let script = root.join("fake_transcribe.py");
        std::fs::write(
            &script,
            r#"
import argparse, json, os, sys
ap = argparse.ArgumentParser(); ap.add_argument("--stem", action="append"); ap.add_argument("--model", action="append"); ap.add_argument("--out"); ap.add_argument("--models"); ap.add_argument("--device")
a = ap.parse_args()
assert os.environ["PYTHONPATH"].split(os.pathsep)[0].endswith("site")
assert a.models.endswith("models")
stems = dict(s.split("=", 1) for s in a.stem)
assert "vocals" not in stems, "the silent stem is skipped"
assert dict(m.split("=", 1) for m in a.model) == {s: "adtof" if s == "drums" else "basic-pitch" for s in stems}
if "other" in stems:
    print(json.dumps({"event": "error", "code": "oom", "message": "CUDA out of memory"})); sys.exit(1)
files, models = {}, {}
for s in stems:
    drums = s == "drums"
    notes = [{"pitch": 36 if drums else 40 + i, "start": 0.5 * i, "end": 0.5 * i + 0.4, "velocity": 90} for i in range(8)]
    json.dump({"stem": s, "model": "fake", "drums": drums, "notes": notes}, open(os.path.join(a.out, s + ".json"), "w"))
    files[s] = s + ".json"; models[s] = "fake"
print(json.dumps({"event": "phase", "name": "transcribing", "pct": 0.5}), flush=True)
print(json.dumps({"event": "result", "files": files, "models": models, "device": "cpu", "elapsed_s": 0.1}))
"#,
        )
        .unwrap();
        let variants: Vec<Value> = ["drums", "bass", "other", "vocals"].iter().enumerate().map(|(i, s)| json!({"index": i + 1, "file": format!("{s}.wav"), "stem": s})).collect();
        for (i, s) in ["drums", "bass", "other", "vocals"].iter().enumerate() {
            let amp = if *s == "vocals" { 0.001 } else { 0.1 * (i + 1) as f32 };
            let frames = (0..48_000 * 2).map(|k| { let v = amp * (k as f32 * 0.05).sin(); [v, v] }).collect();
            super::super::post::audio::encode(&Audio { sr: 48_000, frames }, &take_dir.join(format!("{s}.wav")), "wav24", &Default::default()).unwrap();
        }
        let take = json!({"id": "rain-stems", "title": "Rain（分軌）", "dir": take_dir, "variants": variants, "spec": {"bpm": 80, "time_signature": "3"}});
        let job = |stems: Option<Vec<String>>| Job {
            python: vec![py.clone()],
            script: script.clone(),
            site: site.clone(),
            ws: root.clone(),
            take: take.clone(),
            source: Arc::new(Audio { sr: 48_000, frames: vec![[0.0, 0.0]; 48_000 * 10] }),
            input: TranscribeInput { id: "rain-stems".into(), stems, device: None, tidy: None, models: None },
        };
        let tr = Transcriber::default();
        let wait = || {
            for _ in 0..200 {
                let s = tr.status(&site);
                if s.state != State::Running {
                    return s;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("transcription did not finish");
        };
        tr.start(job(Some(vec!["drums".into(), "bass".into(), "vocals".into()]))).unwrap();
        let s = wait();
        assert_eq!(s.state, State::Done, "{s:?}");
        let m = mix::load(&root, s.mix_id.as_deref().unwrap()).unwrap();
        assert_eq!(m.name, "Rain（分軌）（MIDI）");
        assert_eq!(m.tempo, Some(Tempo { bpm: 80.0, beats_per_bar: 3, offset: 0.0 }), "silent source: the planned tempo");
        assert_eq!(m.tracks.len(), 4);
        let drums = m.tracks[0].midi.as_ref().unwrap();
        assert!(drums.drums && drums.notes.len() == 8);
        // 80 BPM: 0.75 s per beat → the bass note at 1.5 s starts on beat 2
        let bass = m.tracks[1].midi.as_ref().unwrap();
        assert_eq!((bass.program, bass.notes[3].start), (33, 2.0));
        assert_eq!(s.report["parts"][1]["notes"], 8);
        assert_eq!(s.report["parts"][1]["level_db"], -17.0, "a 0.2 amplitude sine: RMS -17 dBFS");
        assert_eq!(s.report["skipped"][0]["stem"], "vocals");
        assert!(take_dir.join("midi").join("bass.json").is_file() && take_dir.join("midi").join("transcription.json").is_file());

        // tidy again from the saved notes, without the worker: snapped to whole beats, a new mix
        let take_now = json!({"id": "rain-stems", "title": "Rain（分軌）", "dir": take_dir});
        let (run, summary) = last_run(&take_now).unwrap();
        assert_eq!(summary["mix"], json!(m.id));
        assert_eq!(run.files.len(), 2);
        let (m2, s2) = assemble(&root, &take_now, &run, &Tidy { snap: 1.0, grid: 1.0, min_len: 0.03 }).unwrap();
        assert_ne!(m2.id, m.id);
        assert!(m2.tracks[1].midi.as_ref().unwrap().notes.iter().all(|n| n.start.fract() == 0.0));
        assert_eq!(s2["tidy"]["snap"], 1.0);
        assert!(s2["parts"][1].get("chroma_r").is_some());
        assert_eq!(last_run(&take_now).unwrap().1["mix"], json!(m2.id), "the latest summary is kept");

        tr.start(job(None)).unwrap();
        let s = wait();
        assert_eq!(s.state, State::Failed);
        assert!(s.error.unwrap().contains("oom"));

        tr.start(job(Some(vec!["vocals".into()]))).unwrap();
        assert!(wait().error.unwrap().contains("quieter than"));

        let mut not_stems = job(None);
        not_stems.take = json!({"id": "x", "dir": take_dir, "variants": [{"index": 1, "file": "a.flac"}]});
        assert!(tr.start(not_stems).unwrap_err().contains("separate it into stems first"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
