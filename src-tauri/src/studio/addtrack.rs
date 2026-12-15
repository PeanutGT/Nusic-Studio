//! Add one instrument (milestone G2, experimental until G0): from a take, one mix track or the
//! whole mix (rendered from 0 s), generate a new track holding only the chosen instrument class,
//! aligned to the source, and place it in the mix as a new track from 0 s (G1's `Mix.pending`).
//!
//! Two methods, picked by the person:
//! - `lego`: ACE-Step's lego task on the base model ([`super::basemodel`]), 50 steps with CFG.
//! - `turbo_filter` (default until G0 decides): a turbo `cover` of the source with an
//!   instrument-only caption, then E5 stem separation of the result; only the stem that holds the
//!   instrument becomes the track, and the energy share of the other stems is reported as leak.
//!
//! After the result is placed it is measured against the source (detected BPM, length, start
//! offset, leak) and the numbers are kept as `addtrack.json` in the placed take's folder.

use super::addon::{State as RunnerState, Status as RunnerStatus};
use super::basemodel;
use super::edit::EditOp;
use super::mix::{MAX_TRACKS, Mix};
use super::perform::{self, Pending};
use super::post::audio::Audio;
use super::post::musical;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const REPORT_FILE: &str = "addtrack.json";
pub const MIN_SECONDS: f64 = perform::MIN_SECONDS;
pub const MAX_SECONDS: f64 = perform::MAX_SECONDS;
/// Acceptance (creation plan G2): detected BPM of the new track within 1 of the source's.
pub const BPM_TOLERANCE: f64 = 1.0;
/// Lengths count as equal within this (ACE-Step's latent frames are 40 ms).
pub const LENGTH_TOLERANCE_S: f64 = 0.1;
pub const DEFAULT_STRENGTH: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Lego,
    /// Turbo cover with an instrument-only caption, then stem separation keeps the target stem.
    #[default]
    TurboFilter,
}

/// The default method until G0 measures the base model on the 4 GB card.
pub const DEFAULT_METHOD: Method = Method::TurboFilter;

/// Editor source: a variant as the editor plays it.
#[derive(Debug, Clone, Deserialize)]
pub struct TakeSource {
    pub id: String,
    pub variant: i64,
    #[serde(default)]
    pub ops: Vec<EditOp>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddTrackInput {
    /// Mixer: the mix the result joins. The source is `track`, or the whole mix when none.
    #[serde(default)]
    pub mix: Option<Mix>,
    #[serde(default)]
    pub track: Option<usize>,
    /// Editor: a take variant; a new mix is made with it as the first track.
    #[serde(default)]
    pub take: Option<TakeSource>,
    /// One of `basemodel::TRACK_CLASSES`.
    pub instrument: String,
    /// What the new part should sound like; may be empty.
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub method: Method,
    /// turbo_filter: how closely the cover follows the source (ACE-Step `audio_cover_strength`).
    #[serde(default)]
    pub strength: Option<f64>,
    #[serde(default)]
    pub seed: Option<i64>,
}

/// What a pending entry of the mix needs to finish an added track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddPending {
    pub instrument: String,
    pub method: Method,
}

/// Tempo and key of the source, sent to ACE-Step as metadata when known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub beats_per_bar: Option<u32>,
}

pub fn label_zh(class: &str) -> &'static str {
    match class {
        "woodwinds" => "木管",
        "brass" => "銅管",
        "fx" => "音效",
        "synth" => "合成器",
        "strings" => "弦樂",
        "percussion" => "打擊樂",
        "keyboard" => "鍵盤",
        "guitar" => "吉他",
        "bass" => "貝斯",
        "drums" => "鼓",
        "backing_vocals" => "和聲",
        "vocals" => "主唱",
        _ => "樂器",
    }
}

/// Caption tags that ask turbo for the instrument alone (turbo has no lego task).
pub fn solo_tags(class: &str) -> &'static str {
    match class {
        "woodwinds" => "woodwinds only, flute, clarinet, oboe, woodwind section",
        "brass" => "brass only, trumpet, trombone, french horn, brass section",
        "fx" => "sound effects only, risers, impacts, atmospheric textures",
        "synth" => "synthesizer only, synth lead, synth pad",
        "strings" => "strings only, string section, violin, viola, cello",
        "percussion" => "percussion only, shaker, congas, tambourine, hand percussion",
        "keyboard" => "piano only, solo piano, keyboard",
        "guitar" => "guitar only, solo guitar",
        "bass" => "bass only, solo bass guitar",
        "drums" => "drums only, solo drum kit",
        "backing_vocals" => "backing vocals only, vocal harmonies, a cappella",
        "vocals" => "lead vocals only, a cappella",
        _ => "",
    }
}

/// The demucs model and stem that hold `class` (E5 stems; htdemucs_6s splits guitar and piano
/// out of "other").
pub fn target_stem(class: &str) -> (&'static str, &'static str) {
    match class {
        "drums" | "percussion" => ("htdemucs", "drums"),
        "bass" => ("htdemucs", "bass"),
        "vocals" | "backing_vocals" => ("htdemucs", "vocals"),
        "guitar" => ("htdemucs_6s", "guitar"),
        "keyboard" => ("htdemucs_6s", "piano"),
        _ => ("htdemucs", "other"),
    }
}

pub fn is_vocal(class: &str) -> bool {
    matches!(class, "vocals" | "backing_vocals")
}

/// Name of the new track (and of the queued job's take).
pub fn result_name(class: &str, method: Method) -> String {
    let how = match method {
        Method::Lego => "lego",
        Method::TurboFilter => "turbo＋分軌",
    };
    format!("{}（AI 加軌・{how}）", label_zh(class))
}

/// Check the request before rendering anything.
pub fn check(input: &AddTrackInput) -> Result<(), String> {
    basemodel::check_class(&input.instrument)?;
    if input.caption.chars().count() > 1000 {
        return Err("the description is longer than 1000 characters".into());
    }
    check_strength(input.strength)?;
    check_source(input.mix.as_ref(), input.track, input.take.as_ref())
}

pub fn check_strength(strength: Option<f64>) -> Result<(), String> {
    match strength {
        Some(s) if !(s.is_finite() && (0.1..=1.0).contains(&s)) => Err(format!("strength {s} is outside 0.1..1")),
        _ => Ok(()),
    }
}

/// The source of a generation that joins a mix (G2, G3): a mix track or the whole mix, with room
/// for one more track; or a take variant without edits (the editor makes a new mix with it).
pub fn check_source(mix: Option<&Mix>, track: Option<usize>, take: Option<&TakeSource>) -> Result<(), String> {
    let empty = |t: &super::mix::Track| t.clips.is_empty() && t.midi.as_ref().is_none_or(|p| p.notes.is_empty());
    match (mix, take) {
        (Some(m), None) => {
            if let Some(ti) = track {
                let t = m.tracks.get(ti).ok_or_else(|| format!("the mix has no track {}", ti + 1))?;
                if empty(t) {
                    return Err(format!("track {} is empty", ti + 1));
                }
            } else if m.tracks.iter().all(empty) {
                return Err("the mix is empty".into());
            }
            let used = m.tracks.len() + m.pending.len();
            if used >= MAX_TRACKS {
                return Err(format!("a mix holds {MAX_TRACKS} tracks: it has {} and {} on the way", m.tracks.len(), m.pending.len()));
            }
            Ok(())
        }
        (None, Some(t)) => {
            if !t.ops.is_empty() {
                // the new mix plays the variant itself: edits would put the result out of line
                return Err("the variant has edits; the new mix would play it without them and the result would not line up. Clear the edit list, or start from a mix track".into());
            }
            Ok(())
        }
        _ => Err("give either a mix or a take as the source".into()),
    }
}

pub fn check_length(seconds: f64) -> Result<(), String> {
    if seconds < MIN_SECONDS {
        return Err(format!("the source is {seconds:.1} s; at least {MIN_SECONDS} s is needed"));
    }
    if seconds > MAX_SECONDS {
        return Err(format!("the source is {seconds:.0} s; at most {MAX_SECONDS} s"));
    }
    Ok(())
}

/// The caption sent to ACE-Step: lego names the track in its instruction, so the description
/// alone (or the class) is enough; turbo needs the solo tags in front.
pub fn caption(input: &AddTrackInput) -> String {
    let own: String = input.caption.trim().chars().take(1000).collect();
    match input.method {
        Method::Lego if own.is_empty() => input.instrument.replace('_', " "),
        Method::Lego => own,
        Method::TurboFilter if own.is_empty() => solo_tags(&input.instrument).into(),
        Method::TurboFilter => format!("{}, {own}", solo_tags(&input.instrument)),
    }
}

/// The queue spec. `src_file` is the rendered source (`pipeline::prepare` moves it into the new
/// take as `source.wav`); `source` describes where it came from, for the take's spec.
pub fn build_spec(input: &AddTrackInput, source_title: &str, source: Value, meta: &Meta, seconds: f64, src_file: &Path) -> Result<Value, String> {
    let class = input.instrument.as_str();
    let mut task = json!({
        "source": source,
        "src_file": src_file.to_string_lossy(),
        "add_track": {"instrument": class, "method": input.method},
    });
    let mut spec = json!({
        "title": format!("{source_title}＋{}", label_zh(class)),
        "caption": caption(input),
        "duration": (seconds * 10.0).round() / 10.0,
        "variants": 1,
        "seed": input.seed.unwrap_or(-1),
        "instrumental": !is_vocal(class),
    });
    match input.method {
        Method::Lego => {
            task["type"] = json!("lego");
            task["track"] = json!(class);
            task["instruction"] = json!(basemodel::instruction("lego", &[class])?);
            spec["engine_params"] = basemodel::engine_params();
        }
        Method::TurboFilter => {
            task["type"] = json!("cover");
            task["strength"] = json!(input.strength.unwrap_or(DEFAULT_STRENGTH));
        }
    }
    spec["task"] = task;
    if let Some(b) = meta.bpm.filter(|b| b.is_finite() && *b > 0.0) {
        spec["bpm"] = json!(b.round() as i64);
    }
    if let Some(k) = meta.key.as_deref().filter(|k| !k.is_empty()) {
        spec["key"] = json!(k);
    }
    if let Some(n) = meta.beats_per_bar {
        spec["time_signature"] = json!(n.to_string());
    }
    Ok(spec)
}

pub fn pending(job: String, input: &AddTrackInput) -> Pending {
    Pending {
        job,
        name: result_name(&input.instrument, input.method),
        strength: match input.method {
            Method::Lego => 0.0,
            Method::TurboFilter => input.strength.unwrap_or(DEFAULT_STRENGTH),
        },
        add: Some(AddPending { instrument: input.instrument.clone(), method: input.method }),
        accomp: None,
    }
}

/// Estimated time of one request, seconds (shown before submitting; G0 will measure the real
/// numbers). turbo: 4 GB numbers measured in E5 (diffusion 5.5 s per 120 s x 8 steps, about 45 s
/// of model moves; htdemucs 20.7 s per 120 s on the GPU, 52.7 s on the CPU — the CPU figure is
/// used since separation runs on the CPU while the queue holds the GPU).
pub fn estimate_seconds(method: Method, audio_seconds: f64) -> f64 {
    let s = audio_seconds.max(0.0);
    let est = match method {
        Method::Lego => basemodel::estimate_seconds(s),
        Method::TurboFilter => 45.0 + 5.5 / 120.0 * s + 0.1 * s + 52.7 / 120.0 * s,
    };
    est.round()
}

/// What to do with a finished turbo cover on its way to becoming a track.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    /// The separation exists: place its target stem.
    Place { take: String, variant: i64 },
    Wait,
    /// Start separating the cover with this demucs model.
    Separate(&'static str),
    Fail(String),
}

/// Where the separation of a finished generation stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Separation<'a> {
    /// It exists: this take.
    Ready(&'a str),
    Wait,
    /// Start separating the generation with this demucs model.
    Separate(&'a str),
    Fail(String),
}

/// A finished generation `made` needs a separation with `model` (G2 turbo, G3): `found` is that
/// separation's take, if one exists; `runner` is the stem separation status.
pub fn separation<'a>(made: &str, model: &'a str, found: Option<&'a str>, runner: &RunnerStatus) -> Separation<'a> {
    if let Some(take) = found {
        return Separation::Ready(take);
    }
    let mine = runner.source.as_deref() == Some(made);
    match runner.state {
        RunnerState::Installing | RunnerState::Running => Separation::Wait,
        RunnerState::Failed if mine => Separation::Fail(format!("stem separation failed: {}", runner.error.as_deref().unwrap_or("unknown error"))),
        RunnerState::Cancelled if mine => Separation::Fail("stem separation was cancelled".into()),
        // done but the take is not listed yet: look again next time
        RunnerState::Done if mine => Separation::Wait,
        _ if !runner.installed => Separation::Fail("the stem separation add-on is not installed (editor → 分軌)".into()),
        _ => Separation::Separate(model),
    }
}

/// A finished turbo cover `cover_take`: `found` is its separation with `model` (take id and
/// (stem, variant) pairs), if one exists; `runner` is the stem separation status.
pub fn after_cover(class: &str, cover_take: &str, found: Option<(&str, &[(String, i64)])>, runner: &RunnerStatus) -> Next {
    let (model, stem) = target_stem(class);
    match separation(cover_take, model, found.map(|f| f.0), runner) {
        Separation::Ready(take) => match found.into_iter().flat_map(|f| f.1).find(|(s, _)| s == stem) {
            Some((_, v)) => Next::Place { take: take.into(), variant: *v },
            None => Next::Fail(format!("the separation has no {stem} stem")),
        },
        Separation::Wait => Next::Wait,
        Separation::Separate(_) => Next::Separate(model),
        Separation::Fail(e) => Next::Fail(e),
    }
}

/// The separation of `cover_take` with `model` among library entries (`Library::list` rows):
/// its id and (stem, variant) pairs, read from the take's meta by `variants_of`.
pub fn find_separation<'a>(list: &'a [Value], cover_take: &str, model: &str) -> Option<&'a str> {
    list.iter()
        .find(|t| t["task"]["type"] == "stems" && t["task"]["source"]["take"] == cover_take && t["task"]["model"] == model)
        .and_then(|t| t["id"].as_str())
}

/// (stem, variant index) of a separation take's meta.
pub fn stems_of(meta: &Value) -> Vec<(String, i64)> {
    meta["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| Some((v["stem"].as_str()?.to_string(), v["index"].as_i64()?)))
        .collect()
}

/// Measurements of an added track against its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddMeasures {
    pub instrument: String,
    pub method: Method,
    pub bpm: Option<f64>,
    pub source_bpm: Option<f64>,
    /// |bpm - source_bpm|.
    pub bpm_diff: Option<f64>,
    pub bpm_ok: Option<bool>,
    pub seconds: f64,
    pub source_seconds: f64,
    /// seconds - source_seconds.
    pub length_diff_s: f64,
    pub length_ok: bool,
    /// Start offset that best lines up the loudness envelopes (positive = the new track later).
    pub lag_s: Option<f64>,
    /// turbo_filter: the stem kept, and the energy share of the other stems (0..1).
    #[serde(default)]
    pub stem: Option<String>,
    #[serde(default)]
    pub leak: Option<f64>,
    /// Energy share of each stem of the separation (sums to 1).
    #[serde(default)]
    pub stem_shares: Vec<(String, f64)>,
}

fn energy(a: &Audio) -> f64 {
    a.frames.iter().map(|[l, r]| (*l as f64).powi(2) + (*r as f64).powi(2)).sum()
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Energy share of every stem; None when they are all silent.
pub fn stem_shares(stems: &[(String, Audio)]) -> Option<Vec<(String, f64)>> {
    let e: Vec<f64> = stems.iter().map(|(_, a)| energy(a)).collect();
    let total: f64 = e.iter().sum();
    (total > 0.0).then(|| stems.iter().zip(&e).map(|((n, _), x)| (n.clone(), round3(x / total))).collect())
}

/// Leak: energy of the stems that are not `target`, as a share of all stems.
pub fn leak(stems: &[(String, Audio)], target: &str) -> Option<f64> {
    let total: f64 = stems.iter().map(|(_, a)| energy(a)).sum();
    let other: f64 = stems.iter().filter(|(n, _)| n != target).map(|(_, a)| energy(a)).sum();
    (total > 0.0).then(|| round3(other / total))
}

/// Tempo, length and start of a generated result against its source (G2, G3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compare {
    pub bpm: Option<f64>,
    pub source_bpm: Option<f64>,
    /// |bpm - source_bpm|.
    pub bpm_diff: Option<f64>,
    pub bpm_ok: Option<bool>,
    pub seconds: f64,
    pub source_seconds: f64,
    /// seconds - source_seconds.
    pub length_diff_s: f64,
    pub length_ok: bool,
    /// Start offset that best lines up the loudness envelopes (positive = the result later).
    pub lag_s: Option<f64>,
}

pub fn compare(source: &Audio, result: &Audio) -> Compare {
    let (src, res) = std::thread::scope(|s| {
        let src = s.spawn(|| musical::analyze(source));
        (src.join().expect("analysis thread"), musical::analyze(result))
    });
    let bpm_diff = src.bpm.zip(res.bpm).map(|(a, b)| (b - a).abs()).map(|d| (d * 10.0).round() / 10.0);
    let length_diff_s = round3(result.seconds() - source.seconds());
    Compare {
        bpm: res.bpm,
        source_bpm: src.bpm,
        bpm_diff,
        bpm_ok: bpm_diff.map(|d| d <= BPM_TOLERANCE),
        seconds: round3(result.seconds()),
        source_seconds: round3(source.seconds()),
        length_diff_s,
        length_ok: length_diff_s.abs() <= LENGTH_TOLERANCE_S,
        lag_s: perform::start_lag(source, result),
    }
}

/// Measure the added track `result` (the kept stem for turbo_filter) against `source`; `stems`
/// is the whole separation for turbo_filter.
pub fn measure(source: &Audio, result: &Audio, add: &AddPending, stems: Option<&[(String, Audio)]>) -> AddMeasures {
    let c = compare(source, result);
    let stem = stems.map(|_| target_stem(&add.instrument).1.to_string());
    AddMeasures {
        instrument: add.instrument.clone(),
        method: add.method,
        bpm: c.bpm,
        source_bpm: c.source_bpm,
        bpm_diff: c.bpm_diff,
        bpm_ok: c.bpm_ok,
        seconds: c.seconds,
        source_seconds: c.source_seconds,
        length_diff_s: c.length_diff_s,
        length_ok: c.length_ok,
        lag_s: c.lag_s,
        leak: stems.zip(stem.as_deref()).and_then(|(s, t)| leak(s, t)),
        stem_shares: stems.and_then(stem_shares).unwrap_or_default(),
        stem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::mix::{Clip, Tempo, Track};

    fn audio_track(name: &str) -> Track {
        let clip = Clip { take: "t1".into(), variant: 1, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        Track { name: name.into(), clips: vec![clip], ..Default::default() }
    }

    fn mix(tracks: Vec<Track>) -> Mix {
        Mix { id: "m1".into(), name: "Song".into(), tracks, master: None, tempo: Some(Tempo { bpm: 96.0, beats_per_bar: 4, offset: 0.0 }), loop_range: None, pending: vec![], key: Some("A minor".into()), chords: vec![] }
    }

    fn input(method: Method) -> AddTrackInput {
        AddTrackInput { mix: Some(mix(vec![audio_track("Drums"), audio_track("Bass")])), track: None, take: None, instrument: "strings".into(), caption: " warm legato ".into(), method, strength: None, seed: None }
    }

    #[test]
    fn check_accepts_a_mix_or_a_take_and_refuses_bad_requests() {
        assert!(check(&input(Method::Lego)).is_ok());
        let mut i = input(Method::TurboFilter);
        i.track = Some(1);
        assert!(check(&i).is_ok());
        i.track = Some(5);
        assert!(check(&i).is_err(), "no such track");
        let mut i = input(Method::Lego);
        i.instrument = "kazoo".into();
        assert!(check(&i).is_err());
        let mut i = input(Method::Lego);
        i.strength = Some(1.5);
        assert!(check(&i).is_err());
        let mut i = input(Method::Lego);
        i.take = Some(TakeSource { id: "t".into(), variant: 1, ops: vec![] });
        assert!(check(&i).is_err(), "both a mix and a take");
        i.mix = None;
        assert!(check(&i).is_ok(), "editor source");
        i.take.as_mut().unwrap().ops.push(serde_json::from_value(json!({"op": "gain", "db": -3.0})).unwrap());
        assert!(check(&i).unwrap_err().contains("edits"));
        let mut i = input(Method::Lego);
        i.mix = Some(mix(vec![Track::default()]));
        assert!(check(&i).unwrap_err().contains("empty"));
    }

    #[test]
    fn a_full_mix_has_no_room() {
        let mut i = input(Method::TurboFilter);
        let m = i.mix.as_mut().unwrap();
        m.tracks = (0..7).map(|n| audio_track(&n.to_string())).collect();
        assert!(check(&i).is_ok(), "7 + 1");
        i.mix.as_mut().unwrap().pending.push(Pending { job: "j".into(), name: "x".into(), strength: 0.5, add: None, accomp: None });
        assert!(check(&i).unwrap_err().contains("8 tracks"));
    }

    #[test]
    fn lego_spec_runs_on_the_base_model_with_the_track_in_the_instruction() {
        let meta = Meta { bpm: Some(95.6), key: Some("A minor".into()), beats_per_bar: Some(3) };
        let s = build_spec(&input(Method::Lego), "Song", json!({"mix": "m1"}), &meta, 120.04, Path::new("/tmp/s.wav")).unwrap();
        assert_eq!(s["title"], "Song＋弦樂");
        assert_eq!(s["caption"], "warm legato");
        assert_eq!((s["duration"].as_f64(), s["variants"].as_i64(), s["instrumental"].as_bool()), (Some(120.0), Some(1), Some(true)));
        assert_eq!(s["engine_params"]["dit_model"], "acestep-v15-base");
        assert_eq!(s["engine_params"]["inference_steps"], 50);
        assert_eq!(s["task"]["type"], "lego");
        assert_eq!(s["task"]["track"], "strings");
        assert_eq!(s["task"]["instruction"], "Generate the STRINGS track based on the audio context:");
        assert_eq!(s["task"]["add_track"]["method"], "lego");
        assert_eq!((s["bpm"].as_i64(), s["key"].as_str(), s["time_signature"].as_str()), (Some(96), Some("A minor"), Some("3")));
        assert!(s["task"].get("strength").is_none());
    }

    #[test]
    fn turbo_spec_is_a_cover_with_solo_tags_on_the_tier_model() {
        let mut i = input(Method::TurboFilter);
        i.instrument = "vocals".into();
        let s = build_spec(&i, "Song", json!({}), &Meta::default(), 60.0, Path::new("/tmp/s.wav")).unwrap();
        assert_eq!(s["caption"], "lead vocals only, a cappella, warm legato");
        assert_eq!(s["instrumental"], false);
        assert!(s.get("engine_params").is_none(), "turbo: the tier's model");
        assert_eq!((s["task"]["type"].as_str(), s["task"]["strength"].as_f64()), (Some("cover"), Some(DEFAULT_STRENGTH)));
        assert!(s.get("bpm").is_none());
        i.caption.clear();
        i.instrument = "bass".into();
        assert_eq!(caption(&i), "bass only, solo bass guitar");
        i.method = Method::Lego;
        i.instrument = "backing_vocals".into();
        assert_eq!(caption(&i), "backing vocals");
    }

    #[test]
    fn the_spec_goes_through_the_ai_edit_source_handling() {
        let dir = std::env::temp_dir().join(format!("nusic-addtrack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("take")).unwrap();
        let a = Audio { sr: 48_000, frames: vec![[0.1, 0.1]; 48_000] };
        let src = super::super::aiedit::write_source(&a, &dir.join("cache"), "a1").unwrap();
        let mut spec = build_spec(&input(Method::Lego), "Song", json!({}), &Meta::default(), 1.0, &src).unwrap();
        let req = super::super::aiedit::adopt_source(&mut spec, &dir.join("take")).unwrap().unwrap();
        assert_eq!((req["type"].as_str(), req["track"].as_str()), (Some("lego"), Some("strings")));
        assert_eq!(req["instruction"], "Generate the STRINGS track based on the audio context:");
        assert!(dir.join("take/source.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_class_has_a_name_tags_and_a_stem() {
        for c in basemodel::TRACK_CLASSES {
            assert_ne!(label_zh(c), "樂器", "{c}");
            assert!(!solo_tags(c).is_empty(), "{c}");
            let (model, stem) = target_stem(c);
            let ix = crate::studio::stems::STEMS.iter().position(|s| *s == stem).unwrap();
            assert!(ix < 4 || model == "htdemucs_6s", "{c}: {stem} needs the 6-stem model");
        }
        assert_eq!(target_stem("strings"), ("htdemucs", "other"));
        assert_eq!(target_stem("keyboard"), ("htdemucs_6s", "piano"));
        assert_eq!(result_name("strings", Method::TurboFilter), "弦樂（AI 加軌・turbo＋分軌）");
    }

    #[test]
    fn pending_entries_carry_what_settling_needs_and_old_ones_still_load() {
        let p = pending("job1".into(), &input(Method::Lego));
        assert_eq!(p.add, Some(AddPending { instrument: "strings".into(), method: Method::Lego }));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["add"]["method"], "lego");
        let old: Pending = serde_json::from_value(json!({"job": "j", "name": "n", "strength": 0.5})).unwrap();
        assert_eq!(old.add, None);
        assert!(serde_json::to_value(&old).unwrap().get("add").is_none(), "G1 entries are written as before");
        let m: Mix = serde_json::from_value(json!({"name": "x", "pending": [v]})).unwrap();
        assert_eq!(m.pending[0].add.as_ref().unwrap().instrument, "strings");
    }

    #[test]
    fn estimates_are_longer_for_lego_and_long_sources() {
        assert!(estimate_seconds(Method::Lego, 120.0) > estimate_seconds(Method::TurboFilter, 120.0));
        assert!(estimate_seconds(Method::TurboFilter, 120.0) > estimate_seconds(Method::TurboFilter, 30.0));
        assert_eq!(estimate_seconds(Method::TurboFilter, 120.0), (45.0f64 + 5.5 + 12.0 + 52.7).round());
    }

    fn runner(state: RunnerState, source: Option<&str>, installed: bool) -> RunnerStatus {
        RunnerStatus { state, installed, source: source.map(String::from), error: Some("boom".into()), ..Default::default() }
    }

    #[test]
    fn a_finished_cover_is_separated_then_its_target_stem_placed() {
        let stems: Vec<(String, i64)> = ["drums", "bass", "other", "vocals"].iter().enumerate().map(|(i, s)| (s.to_string(), i as i64 + 1)).collect();
        let idle = runner(RunnerState::Idle, None, true);
        assert_eq!(after_cover("strings", "c1", None, &idle), Next::Separate("htdemucs"));
        assert_eq!(after_cover("guitar", "c1", None, &idle), Next::Separate("htdemucs_6s"));
        assert_eq!(after_cover("strings", "c1", None, &runner(RunnerState::Running, Some("other"), true)), Next::Wait, "busy with another take");
        assert_eq!(after_cover("strings", "c1", None, &runner(RunnerState::Running, Some("c1"), true)), Next::Wait);
        assert_eq!(after_cover("strings", "c1", None, &runner(RunnerState::Done, Some("c1"), true)), Next::Wait);
        assert!(matches!(after_cover("strings", "c1", None, &runner(RunnerState::Failed, Some("c1"), true)), Next::Fail(e) if e.contains("boom")));
        assert!(matches!(after_cover("strings", "c1", None, &runner(RunnerState::Cancelled, Some("c1"), true)), Next::Fail(_)));
        assert_eq!(after_cover("strings", "c1", None, &runner(RunnerState::Failed, Some("other"), true)), Next::Separate("htdemucs"), "another take's failure");
        assert!(matches!(after_cover("strings", "c1", None, &runner(RunnerState::Idle, None, false)), Next::Fail(e) if e.contains("not installed")));
        assert_eq!(after_cover("strings", "c1", Some(("s1", &stems)), &idle), Next::Place { take: "s1".into(), variant: 3 });
        assert_eq!(after_cover("bass", "c1", Some(("s1", &stems)), &idle), Next::Place { take: "s1".into(), variant: 2 });
        assert!(matches!(after_cover("guitar", "c1", Some(("s1", &stems)), &idle), Next::Fail(_)), "a 4-stem take has no guitar");
    }

    #[test]
    fn the_separation_is_found_by_source_and_model() {
        let list = vec![
            json!({"id": "a", "task": {"type": "stems", "source": {"take": "c1"}, "model": "htdemucs_6s"}}),
            json!({"id": "b", "task": {"type": "cover", "source": {"take": "c1"}}}),
            json!({"id": "c", "task": {"type": "stems", "source": {"take": "c1"}, "model": "htdemucs"}}),
            json!({"id": "d", "task": null}),
        ];
        assert_eq!(find_separation(&list, "c1", "htdemucs"), Some("c"));
        assert_eq!(find_separation(&list, "c1", "htdemucs_6s"), Some("a"));
        assert_eq!(find_separation(&list, "c2", "htdemucs"), None);
        let meta = json!({"variants": [{"index": 1, "stem": "drums"}, {"index": 3, "stem": "other"}, {"index": 4}]});
        assert_eq!(stems_of(&meta), vec![("drums".to_string(), 1), ("other".to_string(), 3)]);
    }

    fn sine(freq: f64, amp: f64, secs: f64, sr: u32) -> Audio {
        let n = (secs * sr as f64) as usize;
        Audio { sr, frames: (0..n).map(|i| { let x = (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / sr as f64).sin()) as f32; [x, x] }).collect() }
    }

    #[test]
    fn leak_is_the_energy_share_of_the_other_stems() {
        let sr = 8_000;
        let stems = vec![("drums".to_string(), sine(100.0, 0.1, 1.0, sr)), ("bass".to_string(), sine(60.0, 0.0, 1.0, sr)), ("other".to_string(), sine(440.0, 0.3, 1.0, sr))];
        // energy goes with amplitude squared: 0.01 vs 0.09
        assert_eq!(leak(&stems, "other"), Some(0.1));
        assert_eq!(leak(&stems, "drums"), Some(0.9));
        let shares = stem_shares(&stems).unwrap();
        assert_eq!(shares, vec![("drums".to_string(), 0.1), ("bass".to_string(), 0.0), ("other".to_string(), 0.9)]);
        let silent = vec![("other".to_string(), sine(1.0, 0.0, 0.1, sr))];
        assert_eq!(leak(&silent, "other"), None);
    }

    /// Clicks every beat at `bpm`.
    fn clicks(bpm: f64, secs: f64, freq: f64) -> Audio {
        let sr = 22_050;
        let n = (secs * sr as f64) as usize;
        let period = 60.0 / bpm;
        Audio {
            sr,
            frames: (0..n)
                .map(|i| {
                    let t = i as f64 / sr as f64;
                    let ph = t % period;
                    let x = if ph < 0.05 { ((2.0 * std::f64::consts::PI * freq * t).sin() * (1.0 - ph / 0.05) * 0.5) as f32 } else { 0.0 };
                    [x, x]
                })
                .collect(),
        }
    }

    #[test]
    fn measure_compares_tempo_length_and_leak_with_the_source() {
        let src = clicks(120.0, 12.0, 200.0);
        let res = clicks(120.0, 12.0, 880.0);
        let add = AddPending { instrument: "strings".into(), method: Method::TurboFilter };
        let stems = vec![("other".to_string(), res.clone()), ("drums".to_string(), sine(100.0, 0.01, 12.0, 22_050))];
        let m = measure(&src, &res, &add, Some(&stems));
        assert_eq!((m.bpm_ok, m.length_ok, m.length_diff_s), (Some(true), true, 0.0), "{m:?}");
        assert!(m.bpm.is_some_and(|b| (b - 120.0).abs() <= 1.0), "{m:?}");
        assert_eq!(m.stem.as_deref(), Some("other"));
        assert!(m.leak.is_some_and(|l| l > 0.0 && l < 0.1), "{m:?}");
        assert_eq!(m.stem_shares.len(), 2);
        let slow = clicks(100.0, 10.0, 880.0);
        let m = measure(&src, &slow, &AddPending { instrument: "strings".into(), method: Method::Lego }, None);
        assert_eq!((m.bpm_ok, m.length_ok, m.leak, m.stem.clone()), (Some(false), false, None, None), "{m:?}");
        assert_eq!(m.length_diff_s, -2.0);
    }
}
