//! Audio to MIDI (milestone E7): transcribe each stem of a stem-separation take, then open the
//! notes as MIDI tracks (E6d) in a new mix, each next to its muted stem for comparison.
//!
//! The transcribers are a Python add-on like E5's demucs (`addon.rs`): `resources/
//! transcribe_worker.py` writes one notes file per stem, in seconds. Everything after that is
//! here, in Rust: seconds become beats on the tempo detected from the separated source (E5's
//! `musical.rs`), notes are tidied (overlaps on one key cut, optional snapping to a grid), and the
//! mix is written. The notes files stay in the take's `midi/` folder.
//!
//! E7d: what each kind of stem gets (E6g's kit pieces, lead / backing vocals, extracted classes,
//! the residual) is the table in `stemkind.rs`. Kit pieces are transcribed here by onset
//! detection (`post::onsets`), without the add-on. A stem may run several transcribers: each
//! result is a notes file `<stem>.<model>.json`, measured side by side, and `Run::picks` says
//! which one each stem puts in the mix (rebuilt from the notes, without the models).

use super::addon::{self, Runner};
use super::json::write_json;
use super::midi::{MAX_NOTES, MidiPart, Note};
use super::mix::{self, Clip, Mix, Tempo, Track};
use super::post::audio::Audio;
use super::post::musical;
use super::post::onsets;
use super::stemkind::{self, Family};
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

/// One transcriber or several (E7d: several are run and compared; the first is picked first).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Choice {
    One(String),
    Many(Vec<String>),
}

impl Choice {
    fn list(&self) -> Vec<String> {
        match self {
            Choice::One(m) => vec![m.clone()],
            Choice::Many(v) => v.clone(),
        }
    }
}

/// The transcribers for each stem (see `stemkind`): the chosen ones where given (an empty list =
/// the default), else the default. A whole kit is always ADTOF. Several transcribers on one stem
/// each give a result to compare; duplicates are dropped.
pub fn models_for(stems: &[String], chosen: Option<&BTreeMap<String, Choice>>, transkun: bool) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut out = BTreeMap::new();
    for stem in stems {
        let kind = stemkind::of(stem);
        let allowed = stemkind::transcribers(&kind);
        let mut models: Vec<String> = vec![];
        if kind.family != Family::Kit {
            for m in chosen.and_then(|c| c.get(stem)).map(Choice::list).unwrap_or_default() {
                if !allowed.contains(&m.as_str()) {
                    return Err(format!("unknown transcriber '{m}' for {stem}"));
                }
                if m == stemkind::TRANSKUN && !transkun {
                    return Err("Transkun is not installed: reinstall the transcription add-on".into());
                }
                if !models.contains(&m) {
                    models.push(m);
                }
            }
        }
        if models.is_empty() {
            models.push(stemkind::default_transcriber(&kind, transkun).to_string());
        }
        out.insert(stem.clone(), models);
    }
    Ok(out)
}

/// The notes file of one transcriber's result for one stem, in `<take>/midi/`.
pub fn result_file(stem: &str, model: &str) -> String {
    format!("{stem}.{model}.json")
}

/// A note as the worker reports it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    let notes: Vec<Note> = notes.into_iter().zip(keep).filter_map(|(n, k)| k.then_some(n)).collect();
    MidiPart { program, drums: stem.drums, soundfont: None, notes: keep_loudest(notes) }
}

/// At most `MAX_NOTES` (time-ordered) notes: the loudest, still in time order.
fn keep_loudest(notes: Vec<Note>) -> Vec<Note> {
    if notes.len() <= MAX_NOTES {
        return notes;
    }
    let mut by_vel: Vec<usize> = (0..notes.len()).collect();
    by_vel.sort_by(|&a, &b| notes[b].velocity.cmp(&notes[a].velocity).then(a.cmp(&b)));
    let mut idx: Vec<usize> = by_vel.into_iter().take(MAX_NOTES).collect();
    idx.sort_unstable();
    idx.into_iter().map(|i| notes[i].clone()).collect()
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

/// A kit piece transcribed by onset detection (E7d): every hit on the piece's GM drum key, with
/// a velocity from its peak level (see `post::onsets`).
pub fn onset_notes(stem: &str, audio: &Audio) -> StemNotes {
    let kind = stemkind::of(stem);
    let hits = onsets::detect(audio);
    let notes = hits
        .iter()
        .zip(onsets::velocities(&hits))
        .map(|(h, velocity)| SecNote { pitch: kind.drum_note, start: (h.time * 10_000.0).round() / 10_000.0, end: (h.time * 10_000.0).round() / 10_000.0 + 0.1, velocity })
        .collect();
    StemNotes { stem: stem.into(), model: stemkind::ONSET.into(), drums: true, notes }
}

/// The worker's notes made ready for the stem's kind: ADTOF run on one kit piece keeps only that
/// piece's class (the rest is DrumSep's bleed) and puts it on the piece's own GM key (ADTOF has
/// one cymbal class; the ride stem's hits become Ride 1).
pub fn for_kind(mut notes: StemNotes, stem: &str) -> StemNotes {
    let kind = stemkind::of(stem);
    if kind.family == Family::DrumPart && notes.model == stemkind::ADTOF {
        notes.notes.retain(|n| n.pitch == kind.adtof_class);
        for n in &mut notes.notes {
            n.pitch = kind.drum_note;
        }
    }
    notes
}

/// Hits per GM drum key.
pub fn drum_counts(part: &MidiPart) -> BTreeMap<u8, usize> {
    let mut out = BTreeMap::new();
    for n in &part.notes {
        *out.entry(n.pitch).or_insert(0) += 1;
    }
    out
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
    /// (stem, variant, stem audio, notes file in `midi/`): one per transcriber result, so a stem
    /// may have several (E7d; before, one per stem).
    pub files: Vec<(String, i64, PathBuf, String)>,
    /// The transcriber picked for the mix, per stem with several results; a stem not listed (or
    /// an E7a–c run) uses its first result.
    #[serde(default)]
    pub picks: BTreeMap<String, String>,
}

/// Notes files → tidied parts → measurements of every result → a new mix of the picked result of
/// each stem, plus the summary the UI shows (also written to `<take>/midi/transcription.json`
/// with the run).
pub fn assemble(ws: &Path, take: &Value, run: &Run, tidy: &Tidy) -> Result<(Mix, Value), String> {
    let out = PathBuf::from(take["dir"].as_str().unwrap_or("")).join("midi");
    let mut audio: BTreeMap<String, Option<Audio>> = BTreeMap::new();
    let mut picked: BTreeMap<String, (i64, MidiPart, String)> = BTreeMap::new();
    let mut order: Vec<String> = vec![];
    let mut report = vec![];
    for (stem, variant, file_audio, file) in &run.files {
        let text = std::fs::read_to_string(out.join(file)).map_err(|e| format!("cannot read the {stem} notes: {e}"))?;
        let notes: StemNotes = serde_json::from_str(&text).map_err(|e| format!("bad {stem} notes: {e}"))?;
        let notes = for_kind(notes, stem);
        let kind = stemkind::of(stem);
        let mut part = to_part(&notes, kind.program, &run.tempo, tidy);
        part.program = stemkind::program_for(&kind, &part.notes);
        let a = audio.entry(stem.clone()).or_insert_with(|| super::post::audio::decode(file_audio).ok());
        let mut row = json!(stats(stem, &notes.model, &part));
        row["level_db"] = json!(run.levels.get(stem));
        row["drums"] = json!(part.drums);
        row["program"] = json!(part.program);
        if part.drums {
            // measured on the transcriber's own times (before tidying), against the stem's onsets
            let hits: Vec<f64> = notes.notes.iter().map(|n| n.start).collect();
            let onsets: Option<Vec<f64>> = a.as_ref().map(|a| onsets::detect(a).iter().map(|h| h.time).collect());
            row["classes"] = json!(drum_counts(&part));
            row["onset"] = json!(onsets.map(|o| onsets::alignment(&hits, &o, onsets::MATCH_S)));
            row["chroma_r"] = Value::Null;
        } else {
            row["chroma_r"] = json!(a.as_ref().and_then(|a| chroma_r(a, &part, &run.tempo)));
        }
        let wanted = run.picks.get(stem);
        let take_it = match (picked.get(stem), wanted) {
            (None, _) => true,
            (Some(_), Some(w)) => *w == notes.model,
            (Some(_), None) => false,
        };
        if !order.contains(stem) {
            order.push(stem.clone());
        }
        if take_it {
            picked.insert(stem.clone(), (*variant, part, notes.model.clone()));
        }
        report.push(row);
    }
    if picked.is_empty() {
        return Err("the transcription worker wrote no notes".into());
    }
    for row in &mut report {
        let stem = row["stem"].as_str().unwrap_or("").to_string();
        row["picked"] = json!(picked.get(&stem).is_some_and(|p| row["model"] == p.2.as_str()));
    }
    let picks: BTreeMap<String, String> = picked.iter().map(|(s, p)| (s.clone(), p.2.clone())).collect();
    let parts: Vec<(String, i64, MidiPart)> = order.iter().filter_map(|s| picked.remove(s).map(|(v, p, _)| (s.clone(), v, p))).collect();
    let title = take["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("track");
    let take_id = take["id"].as_str().unwrap_or("").to_string();
    let saved = mix::save(ws, &build_mix(format!("{title}（MIDI）"), &take_id, run.tempo.clone(), parts))?;
    let summary = json!({"tempo": run.tempo, "parts": report, "picks": picks, "skipped": run.skipped, "gate_db": GATE_DB, "elapsed_s": run.elapsed_s, "tidy": tidy, "mix": saved.id});
    let mut run = run.clone();
    run.picks = picks;
    let _ = write_json(&out.join("transcription.json"), &json!({"run": run, "summary": summary}));
    Ok((saved, summary))
}

/// The last transcription of a take, if any: its run and summary.
pub fn last_run(take: &Value) -> Option<(Run, Value)> {
    let path = PathBuf::from(take["dir"].as_str()?).join("midi").join("transcription.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some((serde_json::from_value(v["run"].clone()).ok()?, v["summary"].clone()))
}

fn label(stem: &str) -> &str {
    let l = stemkind::of(stem).label;
    if l.is_empty() { stem } else { l }
}

/// The mix: one MIDI track per part, then (while there is room) each stem muted, for comparison.
/// The parts of several kit pieces (DrumSep) share one drum track, as one GM kit plays them all.
pub fn build_mix(name: String, take_id: &str, tempo: Tempo, parts: Vec<(String, i64, MidiPart)>) -> Mix {
    let drum_parts = parts.iter().filter(|p| p.2.drums).count();
    let mut tracks: Vec<Track> = vec![];
    let mut kit: Option<usize> = None;
    for (stem, _, part) in &parts {
        if part.drums && drum_parts > 1 {
            if let Some(i) = kit {
                let midi = tracks[i].midi.as_mut().expect("the kit track is MIDI");
                midi.notes.extend(part.notes.iter().cloned());
                continue;
            }
            kit = Some(tracks.len());
            tracks.push(Track { name: format!("{} MIDI", label("drums")), midi: Some(part.clone()), ..Default::default() });
            continue;
        }
        tracks.push(Track { name: format!("{} MIDI", label(stem)), midi: Some(part.clone()), ..Default::default() });
    }
    if let Some(i) = kit {
        let midi = tracks[i].midi.as_mut().expect("the kit track is MIDI");
        let mut notes = std::mem::take(&mut midi.notes);
        notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        midi.notes = keep_loudest(notes);
    }
    tracks.truncate(mix::MAX_TRACKS);
    for (stem, variant, _) in &parts {
        if tracks.len() >= mix::MAX_TRACKS {
            break;
        }
        tracks.push(Track {
            name: format!("{}（原音）", label(stem)),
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
    /// Only these stems (default: every stem whose kind is on by default — all but the residual).
    #[serde(default)]
    pub stems: Option<Vec<String>>,
    /// auto | cuda | cpu
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub tidy: Option<Tidy>,
    /// Transcriber(s) per stem, one name or a list (several = results to compare); see
    /// `models_for` and `stemkind::transcribers`.
    #[serde(default)]
    pub models: Option<BTreeMap<String, Choice>>,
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
            None => all.into_iter().filter(|(st, ..)| stemkind::of(st).default_on).collect(),
        };
        if wanted.is_empty() {
            return Err("no stems chosen".into());
        }
        let names: Vec<String> = wanted.iter().map(|w| w.0.clone()).collect();
        let models = models_for(&names, job.input.models.as_ref(), has_transkun(&job.site))?;
        // onset detection runs here; everything else needs the add-on
        if models.values().flatten().any(|m| stemkind::needs_worker(m)) && !installed(&job.site) {
            return Err("the transcription add-on is not installed".into());
        }
        let source = job.input.id.clone();
        self.0.spawn("transcription", source, "auto".into(), move |r| run(r, &job, &wanted, &device))
    }
}

fn run(runner: &Runner, job: &Job, stems: &[(String, i64, PathBuf)], device: &str) -> Result<String, String> {
    let started = std::time::Instant::now();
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
    // (stem, variant, audio, notes file) in stem order, each stem's transcribers in order
    let mut files: Vec<((String, i64, PathBuf, String), bool)> = vec![];
    let mut argv = job.python.clone();
    argv.push(job.script.to_string_lossy().into_owned());
    let mut worker_jobs = 0;
    for (stem, variant, file) in stems {
        for model in &models[stem] {
            let name = result_file(stem, model);
            if stemkind::needs_worker(model) {
                let range = stemkind::of(stem).range;
                let spec = json!({"key": name.trim_end_matches(".json"), "stem": stem, "model": model, "path": file, "min_freq": range.map(|r| r.0), "max_freq": range.map(|r| r.1)});
                argv.extend(["--job".into(), spec.to_string()]);
                worker_jobs += 1;
            } else {
                runner.set(|s| s.phase = "onsets".into());
                let notes = onset_notes(stem, &super::post::audio::decode(file)?);
                write_json(&out.join(&name), &json!(notes)).map_err(|e| format!("cannot write the {stem} notes: {e}"))?;
            }
            files.push(((stem.clone(), *variant, file.clone(), name), stemkind::needs_worker(model)));
        }
    }
    let mut used = "cpu".to_string();
    let mut reported = Value::Null;
    if worker_jobs > 0 {
        argv.extend(["--out".into(), out.to_string_lossy().into_owned(), "--models".into(), models_dir(&job.site).to_string_lossy().into_owned()]);
        argv.extend(["--device".into(), device.into()]);
        let cmd = Cmd::new(argv, dir.clone()).env("PYTHONPATH", addon::pythonpath(&job.site));
        let result = runner.run_worker(&cmd)?;
        used = result["device"].as_str().unwrap_or(device).to_string();
        reported = result["files"].clone();
    }
    // a result the worker did not report is not there
    let files: Vec<(String, i64, PathBuf, String)> = files.into_iter().filter(|(f, worker)| !worker || reported[f.3.trim_end_matches(".json")].is_string()).map(|(f, _)| f).collect();
    runner.set(|s| (s.phase, s.pct, s.device) = ("writing".into(), 0.95, Some(used.clone())));

    let spec = &job.take["spec"];
    let planned = spec["bpm"].as_f64();
    let per_bar = spec["time_signature"].as_str().and_then(|t| t.split('/').next()?.trim().parse().ok()).or(spec["time_signature"].as_u64().map(|n| n as u32)).unwrap_or(4);
    let tempo = tempo_for(&job.source, planned, per_bar);
    let picks = models.iter().filter_map(|(s, m)| Some((s.clone(), m.first()?.clone()))).collect();
    let elapsed_s = Some((started.elapsed().as_secs_f64() * 10.0).round() / 10.0);
    let run = Run { tempo, levels, skipped, elapsed_s, files, picks };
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

    fn one(m: &BTreeMap<String, Vec<String>>, s: &str) -> String {
        m[s].join("+")
    }

    #[test]
    fn each_stem_gets_its_transcriber() {
        let stems: Vec<String> = ["drums", "bass", "piano", "guitar"].iter().map(|s| s.to_string()).collect();
        let m = models_for(&stems, None, true).unwrap();
        assert_eq!((one(&m, "drums"), one(&m, "bass"), one(&m, "piano"), one(&m, "guitar")), ("adtof".into(), "basic-pitch".into(), "transkun".into(), "basic-pitch".into()));
        assert_eq!(one(&models_for(&stems, None, false).unwrap(), "piano"), "basic-pitch", "without Transkun installed");
        let c = |pairs: &[(&str, Choice)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>();
        let chosen = c(&[("piano", Choice::One("basic-pitch".into())), ("guitar", Choice::One("transkun".into())), ("drums", Choice::One("basic-pitch".into()))]);
        let m = models_for(&stems, Some(&chosen), true).unwrap();
        assert_eq!((one(&m, "drums"), one(&m, "piano"), one(&m, "guitar")), ("adtof".into(), "basic-pitch".into(), "transkun".into()), "drums always ADTOF");
        assert!(models_for(&stems, Some(&chosen), false).unwrap_err().contains("not installed"));
        let bad = c(&[("bass", Choice::One("mt3".into()))]);
        assert!(models_for(&stems, Some(&bad), true).is_err());
    }

    #[test]
    fn a_stem_can_have_several_transcribers_to_compare() {
        let stems: Vec<String> = ["kick", "hihat", "piano", "strings", "residual"].iter().map(|s| s.to_string()).collect();
        let m = models_for(&stems, None, true).unwrap();
        assert_eq!((one(&m, "kick"), one(&m, "hihat"), one(&m, "strings"), one(&m, "residual")), ("onset".into(), "onset".into(), "basic-pitch".into(), "basic-pitch".into()));
        let chosen: BTreeMap<String, Choice> = serde_json::from_value(json!({
            "kick": ["onset", "adtof"], "piano": ["transkun", "basic-pitch", "transkun"], "hihat": [], "strings": "basic-pitch"
        }))
        .unwrap();
        let m = models_for(&stems, Some(&chosen), true).unwrap();
        assert_eq!(one(&m, "kick"), "onset+adtof");
        assert_eq!(one(&m, "piano"), "transkun+basic-pitch", "duplicates dropped, order kept (the first is picked first)");
        assert_eq!(one(&m, "hihat"), "onset", "an empty list is the default");
        assert_eq!(one(&m, "strings"), "basic-pitch", "a single name still works (E7b/c input)");
        let bad: BTreeMap<String, Choice> = serde_json::from_value(json!({"kick": ["basic-pitch"]})).unwrap();
        assert!(models_for(&stems, Some(&bad), true).unwrap_err().contains("unknown transcriber"), "a kit piece has no pitch");
        let bad: BTreeMap<String, Choice> = serde_json::from_value(json!({"strings": ["onset"]})).unwrap();
        assert!(models_for(&stems, Some(&bad), true).is_err());
        assert_eq!(result_file("kick", "onset"), "kick.onset.json");
    }

    #[test]
    fn adtof_on_a_kit_piece_keeps_that_piece_on_its_own_key() {
        let notes = StemNotes { stem: "ride".into(), model: "adtof".into(), drums: true, notes: vec![n(49, 0.5, 0.6, 90), n(42, 0.7, 0.8, 50), n(35, 1.0, 1.1, 40), n(49, 1.5, 1.6, 100)] };
        let ride = for_kind(notes.clone(), "ride");
        assert_eq!(ride.notes.iter().map(|x| (x.pitch, x.start)).collect::<Vec<_>>(), [(51, 0.5), (51, 1.5)], "the cymbal class only, as Ride 1");
        let kick = for_kind(StemNotes { stem: "kick".into(), ..notes.clone() }, "kick");
        assert_eq!(kick.notes.iter().map(|x| x.pitch).collect::<Vec<_>>(), [36], "ADTOF's 35 becomes Bass Drum 1");
        assert_eq!(for_kind(notes.clone(), "drums").notes.len(), 4, "a whole kit keeps every class");
        let onset = StemNotes { stem: "kick".into(), model: "onset".into(), drums: true, notes: vec![n(36, 0.5, 0.6, 90)] };
        assert_eq!(for_kind(onset, "kick").notes.len(), 1);
    }

    #[test]
    fn onset_detection_puts_hits_on_the_pieces_gm_key() {
        let sr = 48_000;
        let mut frames = vec![[0.0f32; 2]; sr * 2];
        for (t, amp) in [(0.25, 0.8f32), (0.75, 0.4), (1.25, 0.8)] {
            let s = (t * sr as f64) as usize;
            for i in 0..4800 {
                let v = amp * (-(i as f32) / 1200.0).exp() * (2.0 * std::f32::consts::PI * 180.0 * i as f32 / sr as f32).sin();
                frames[s + i] = [v, v];
            }
        }
        let notes = onset_notes("snare", &Audio { sr: sr as u32, frames });
        assert_eq!((notes.model.as_str(), notes.drums), ("onset", true));
        assert_eq!(notes.notes.iter().map(|x| x.pitch).collect::<Vec<_>>(), [38, 38, 38]);
        assert!(notes.notes.iter().zip([0.25, 0.75, 1.25]).all(|(x, t)| (x.start - t).abs() < 0.005), "{:?}", notes.notes);
        assert_eq!(notes.notes[0].velocity, 127);
        assert!(notes.notes[1].velocity < 110);
    }

    #[test]
    fn kit_pieces_share_one_drum_track() {
        let hit = |p: u8, at: f64, v: u8| Note { pitch: p, start: at, length: DRUM_BEATS, velocity: v };
        let drum = |notes| MidiPart { program: 0, drums: true, soundfont: None, notes };
        let parts = vec![
            ("kick".to_string(), 1, drum(vec![hit(36, 0.0, 100), hit(36, 2.0, 100)])),
            ("snare".to_string(), 2, drum(vec![hit(38, 1.0, 90)])),
            ("bass".to_string(), 3, MidiPart { program: 33, drums: false, soundfont: None, notes: vec![Note { pitch: 40, start: 0.0, length: 1.0, velocity: 100 }] }),
            ("hihat".to_string(), 4, drum(vec![hit(42, 0.5, 60)])),
        ];
        let m = build_mix("x".into(), "t", T120, parts);
        let names: Vec<_> = m.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["鼓 MIDI", "貝斯 MIDI", "大鼓（原音）", "小鼓（原音）", "貝斯（原音）", "腳踏鈸（原音）"]);
        let kit = m.tracks[0].midi.as_ref().unwrap();
        assert!(kit.drums);
        assert_eq!(kit.notes.iter().map(|x| (x.pitch, x.start)).collect::<Vec<_>>(), [(36, 0.0), (42, 0.5), (38, 1.0), (36, 2.0)]);
        mix::validate(&m).unwrap();
        // one kit piece alone keeps its own name
        let m = build_mix("x".into(), "t", T120, vec![("kick".to_string(), 1, drum(vec![hit(36, 0.0, 100)]))]);
        assert_eq!(m.tracks[0].name, "大鼓 MIDI");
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
ap = argparse.ArgumentParser(); ap.add_argument("--job", action="append"); ap.add_argument("--out"); ap.add_argument("--models"); ap.add_argument("--device")
a = ap.parse_args()
assert os.environ["PYTHONPATH"].split(os.pathsep)[0].endswith("site")
assert a.models.endswith("models")
jobs = [json.loads(j) for j in a.job]
stems = {j["stem"]: j for j in jobs}
assert "vocals" not in stems, "the silent stem is skipped"
assert {j["stem"]: j["model"] for j in jobs} == {s: "adtof" if s == "drums" else "basic-pitch" for s in stems}
assert all(j["key"] == j["stem"] + "." + j["model"] and os.path.isfile(j["path"]) for j in jobs)
if "bass" in stems:
    assert (stems["bass"]["min_freq"], stems["bass"]["max_freq"]) == (38.0, 400.0)
if "other" in stems:
    print(json.dumps({"event": "error", "code": "oom", "message": "CUDA out of memory"})); sys.exit(1)
files, models = {}, {}
for j in jobs:
    s = j["stem"]; drums = s == "drums"
    notes = [{"pitch": 36 if drums else 40 + i, "start": 0.5 * i, "end": 0.5 * i + 0.4, "velocity": 90} for i in range(8)]
    json.dump({"stem": s, "model": j["model"], "drums": drums, "notes": notes}, open(os.path.join(a.out, j["key"] + ".json"), "w"))
    files[j["key"]] = j["key"] + ".json"; models[j["key"]] = j["model"]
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
        assert!(take_dir.join("midi").join("bass.basic-pitch.json").is_file() && take_dir.join("midi").join("transcription.json").is_file());
        assert_eq!(s.report["picks"], json!({"drums": "adtof", "bass": "basic-pitch"}));
        assert_eq!(s.report["parts"][0]["classes"], json!({"36": 8}));
        assert!(s.report["parts"][0]["onset"]["onsets"].is_u64(), "drums are measured against the stem's onsets");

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

    #[test]
    fn fine_stems_are_transcribed_and_results_compared() {
        let Some(py) = python() else { return };
        let root = std::env::temp_dir().join(format!("nusic-transcribe-fine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let site = root.join("site");
        std::fs::create_dir_all(&site).unwrap();
        let take_dir = root.join("output").join("rain-fine");
        std::fs::create_dir_all(&take_dir).unwrap();
        let sr = 48_000usize;
        let beats: Vec<f64> = (0..8).map(|i| 0.5 + i as f64 * 0.5).collect();
        let hits = |times: &[f64], hz: f32| -> Audio {
            let mut frames = vec![[0.0f32; 2]; sr * 5];
            for &t in times {
                let s0 = (t * sr as f64) as usize;
                for i in 0..6000 {
                    let v = 0.7 * (-(i as f32) / 1500.0).exp() * (2.0 * std::f32::consts::PI * hz * i as f32 / sr as f32).sin();
                    frames[s0 + i][0] += v;
                    frames[s0 + i][1] += v;
                }
            }
            Audio { sr: sr as u32, frames }
        };
        let piano = Audio { sr: sr as u32, frames: (0..sr * 5).map(|k| { let v = 0.3 * (2.0 * std::f32::consts::PI * 261.63 * k as f32 / sr as f32).sin(); [v, v] }).collect() };
        let snare_times: Vec<f64> = beats.iter().skip(1).step_by(2).copied().collect();
        let stems = [("kick", hits(&beats, 60.0)), ("snare", hits(&snare_times, 200.0)), ("piano", piano.clone()), ("residual", piano)];
        for (s, a) in &stems {
            super::super::post::audio::encode(a, &take_dir.join(format!("{s}.flac")), "flac", &Default::default()).unwrap();
        }
        let variants: Vec<Value> = stems.iter().enumerate().map(|(i, (s, _))| json!({"index": i + 1, "file": format!("{s}.flac"), "stem": s})).collect();
        let take = json!({"id": "rain-fine", "title": "Rain（細分軌）", "dir": take_dir, "variants": variants, "spec": {"bpm": 120}});
        let script = root.join("fake_transcribe.py");
        // ADTOF on the kick stem also reports snare bleed (38); Transkun hears C4, basic-pitch F#4
        std::fs::write(
            &script,
            r#"
import argparse, json, os
ap = argparse.ArgumentParser(); ap.add_argument("--job", action="append"); ap.add_argument("--out"); ap.add_argument("--models"); ap.add_argument("--device")
a = ap.parse_args()
jobs = [json.loads(j) for j in a.job]
assert sorted((j["stem"], j["model"]) for j in jobs) == [("kick", "adtof"), ("piano", "basic-pitch"), ("piano", "transkun")], jobs
files = {}
for j in jobs:
    if j["model"] == "adtof":
        notes = [{"pitch": 35, "start": 0.5 + 0.5 * i + 0.01, "end": 0.6 + 0.5 * i, "velocity": 100} for i in range(6)]
        notes += [{"pitch": 38, "start": 1.0 + i, "end": 1.1 + i, "velocity": 40} for i in range(4)]
    else:
        p = 60 if j["model"] == "transkun" else 66
        notes = [{"pitch": p, "start": 0.0, "end": 5.0, "velocity": 90}]
    json.dump({"stem": j["stem"], "model": j["model"], "drums": j["model"] == "adtof", "notes": notes}, open(os.path.join(a.out, j["key"] + ".json"), "w"))
    files[j["key"]] = j["key"] + ".json"
print(json.dumps({"event": "result", "files": files, "device": "cpu", "elapsed_s": 0.1}))
"#,
        )
        .unwrap();
        let job = |stems: Option<Vec<&str>>, models: Value, script: PathBuf| Job {
            python: vec![py.clone()],
            script,
            site: site.clone(),
            ws: root.clone(),
            take: take.clone(),
            source: Arc::new(Audio { sr: 48_000, frames: vec![[0.0, 0.0]; 48_000 * 5] }),
            input: TranscribeInput { id: "rain-fine".into(), stems: stems.map(|v| v.iter().map(|s| s.to_string()).collect()), device: None, tidy: None, models: serde_json::from_value(models).unwrap() },
        };
        let tr = Transcriber::default();
        let wait = || {
            for _ in 0..400 {
                let s = tr.status(&site);
                if s.state != State::Running {
                    return s;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("transcription did not finish");
        };

        // kit pieces by onset detection: no add-on, no worker
        tr.start(job(Some(vec!["kick", "snare"]), Value::Null, root.join("missing.py"))).unwrap();
        let s = wait();
        assert_eq!(s.state, State::Done, "{s:?}");
        let m = mix::load(&root, s.mix_id.as_deref().unwrap()).unwrap();
        assert_eq!(m.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["鼓 MIDI", "大鼓（原音）", "小鼓（原音）"]);
        let kit = m.tracks[0].midi.as_ref().unwrap();
        assert_eq!(kit.notes.iter().filter(|n| n.pitch == 36).count(), 8);
        assert_eq!(kit.notes.iter().filter(|n| n.pitch == 38).count(), 4);
        assert_eq!(s.report["parts"][0]["model"], "onset");
        assert_eq!(s.report["parts"][0]["onset"]["f1"], 1.0);
        // the add-on is needed as soon as a transcriber runs in Python
        assert!(tr.start(job(None, Value::Null, script.clone())).unwrap_err().contains("not installed"));

        std::fs::create_dir_all(site.join("nnAudio")).unwrap();
        std::fs::create_dir_all(site.join("moduleconf")).unwrap();
        std::fs::create_dir_all(site.join("transkun").join("pretrained")).unwrap();
        std::fs::write(site.join("transkun").join("pretrained").join("2.0.pt"), b"x").unwrap();
        // every stem but the residual; two transcribers on the kick and on the piano
        tr.start(job(None, json!({"kick": ["onset", "adtof"], "piano": ["transkun", "basic-pitch"]}), script.clone())).unwrap();
        let s = wait();
        assert_eq!(s.state, State::Done, "{s:?}");
        let rows: Vec<(String, String, bool)> = s.report["parts"].as_array().unwrap().iter().map(|r| (r["stem"].as_str().unwrap().into(), r["model"].as_str().unwrap().into(), r["picked"].as_bool().unwrap())).collect();
        let want = [("kick", "onset", true), ("kick", "adtof", false), ("snare", "onset", true), ("piano", "transkun", true), ("piano", "basic-pitch", false)];
        assert_eq!(rows, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c)));
        let row = |i: usize| s.report["parts"][i].clone();
        assert_eq!(row(1)["classes"], json!({"36": 6}), "ADTOF's snare bleed is dropped from the kick, its kicks are Bass Drum 1");
        assert_eq!((row(1)["onset"]["hits"].as_u64(), row(1)["onset"]["onsets"].as_u64(), row(1)["onset"]["precision"].as_f64()), (Some(6), Some(8), Some(1.0)));
        assert_eq!(row(1)["onset"]["recall"], 0.75);
        assert!(row(3)["chroma_r"].as_f64().unwrap() > 0.8 && row(4)["chroma_r"].as_f64().unwrap() < 0.2, "{} {}", row(3)["chroma_r"], row(4)["chroma_r"]);
        assert_eq!(row(3)["program"], 0);
        assert!(take_dir.join("midi").join("kick.adtof.json").is_file() && take_dir.join("midi").join("kick.onset.json").is_file());

        // pick the other results and build again, without the models
        let (mut run, _) = last_run(&take).unwrap();
        assert_eq!(run.picks, BTreeMap::from([("kick".into(), "onset".into()), ("piano".into(), "transkun".into()), ("snare".into(), "onset".into())]));
        run.picks = BTreeMap::from([("kick".into(), "adtof".into()), ("piano".into(), "basic-pitch".into())]);
        let (m, sum) = assemble(&root, &take, &run, &Tidy::default()).unwrap();
        assert_eq!(sum["picks"], json!({"kick": "adtof", "piano": "basic-pitch", "snare": "onset"}));
        let kit = m.tracks[0].midi.as_ref().unwrap();
        assert_eq!(kit.notes.iter().filter(|n| n.pitch == 36).count(), 6, "ADTOF's kick hits");
        assert_eq!(m.tracks[1].midi.as_ref().unwrap().notes[0].pitch, 66, "basic-pitch's piano");
        assert_eq!(last_run(&take).unwrap().0.picks["piano"], "basic-pitch", "the picks are kept");

        // a transcription.json from before E7d (one result per stem, no picks) still loads
        let old_dir = root.join("output").join("old-stems");
        std::fs::create_dir_all(old_dir.join("midi")).unwrap();
        std::fs::copy(take_dir.join("piano.flac"), old_dir.join("bass.flac")).unwrap();
        std::fs::write(old_dir.join("midi").join("bass.json"), r#"{"stem": "bass", "model": "basic-pitch", "drums": false, "notes": [{"pitch": 48, "start": 0.0, "end": 1.0, "velocity": 80}]}"#).unwrap();
        let old = json!({"run": {"tempo": {"bpm": 120.0, "beats_per_bar": 4, "offset": 0.0}, "levels": {"bass": -12.0}, "skipped": [], "elapsed_s": 3.0,
            "files": [["bass", 2, old_dir.join("bass.flac"), "bass.json"]]},
            "summary": {"tempo": {"bpm": 120.0, "beats_per_bar": 4, "offset": 0.0}, "parts": [{"stem": "bass", "model": "basic-pitch", "notes": 1}], "skipped": [], "gate_db": -45.0}});
        std::fs::write(old_dir.join("midi").join("transcription.json"), old.to_string()).unwrap();
        let old_take = json!({"id": "old-stems", "title": "Old", "dir": old_dir});
        let (run, summary) = last_run(&old_take).unwrap();
        assert!(run.picks.is_empty() && summary["parts"][0].get("picked").is_none());
        let (m, sum) = assemble(&root, &old_take, &run, &Tidy::default()).unwrap();
        assert_eq!((m.tracks[0].name.as_str(), m.tracks[0].midi.as_ref().unwrap().program), ("貝斯 MIDI", 33));
        assert_eq!((sum["parts"][0]["picked"].as_bool(), sum["picks"]["bass"].as_str()), (Some(true), Some("basic-pitch")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_worker_rejects_a_bad_job_before_loading_anything() {
        let Some(py) = python() else { return };
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join("transcribe_worker.py");
        let run = |job: &str| {
            let out = std::process::Command::new(&py).arg(&script).args(["--job", job, "--out", "x", "--models", "y"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        assert!(run(r#"{"key": "kick.onset", "stem": "kick", "model": "onset", "path": "k.flac"}"#).contains("bad_job"), "onset runs in Rust");
        assert!(run(r#"{"key": "../x", "stem": "kick", "model": "adtof", "path": "k.flac"}"#).contains("bad_job"));
        assert!(run(r#"{"stem": "kick", "model": "adtof", "path": "k.flac"}"#).contains("bad_job"));
    }

}
