//! Complete the accompaniment (milestone G3, experimental until G0): from the person's own
//! material — a recorded track (E6e), a G1 performance, a MIDI track (rendered with its
//! SoundFont), any audio track, the whole mix, or a take variant in the editor — generate a full
//! accompaniment with the chosen instrument classes and a style description. The result is a new
//! take; it is then split into stems (E5) and the stems of the chosen classes go on new tracks of
//! the same mix from 0 s. The source track is never changed.
//!
//! Two methods, picked by the person:
//! - `complete`: ACE-Step's complete task on the base model ([`super::basemodel`]): "Complete the
//!   input track with DRUMS | BASS:", 50 steps with CFG.
//! - `turbo_cover` (default until G0 decides): a turbo `cover` of the source with an
//!   accompaniment caption. Cover re-performs the source (it keeps the melody and structure but
//!   plays everything anew) rather than strictly adding parts to it.
//!
//! Everything after the generation reuses G2: the source rendering and checks, `Mix.pending`
//! settling, the separation step, and the tempo / length / start comparison.

use super::addtrack::{self, Compare, Meta, TakeSource};
use super::basemodel;
use super::mix::Mix;
use super::perform::Pending;
use super::post::audio::Audio;
use super::stems::STEMS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const REPORT_FILE: &str = "accomp.json";
pub const DEFAULT_STRENGTH: f64 = 0.5;
/// Stems quieter than this share of the separation's energy are not placed (they stay in the
/// library): an empty track is no use in the mix.
pub const MIN_STEM_SHARE: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// ACE-Step complete on the base model.
    Complete,
    /// Turbo cover of the source with an accompaniment caption (re-performs the source).
    #[default]
    TurboCover,
}

/// The default method until G0 measures the base model on the 4 GB card (same rule as G2).
pub const DEFAULT_METHOD: Method = Method::TurboCover;

#[derive(Debug, Clone, Deserialize)]
pub struct AccompInput {
    /// Mixer: the mix the result joins. The source is `track`, or the whole mix when none.
    #[serde(default)]
    pub mix: Option<Mix>,
    #[serde(default)]
    pub track: Option<usize>,
    /// Editor: a take variant; a new mix is made with it as the first track.
    #[serde(default)]
    pub take: Option<TakeSource>,
    /// Instrument classes to add (`basemodel::TRACK_CLASSES`), at least one.
    pub classes: Vec<String>,
    /// Style of the accompaniment; may be empty.
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub method: Method,
    /// turbo_cover: ACE-Step `audio_cover_strength`.
    #[serde(default)]
    pub strength: Option<f64>,
    #[serde(default)]
    pub seed: Option<i64>,
}

/// What a pending entry of the mix needs to finish an accompaniment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccompPending {
    pub classes: Vec<String>,
    pub method: Method,
}

/// Check the request; returns the classes in `TRACK_CLASSES` order (the order of the
/// instruction).
pub fn check(input: &AccompInput) -> Result<Vec<String>, String> {
    if input.classes.is_empty() {
        return Err("choose at least one instrument class to add".into());
    }
    for (i, c) in input.classes.iter().enumerate() {
        basemodel::check_class(c)?;
        if input.classes[..i].contains(c) {
            return Err(format!("'{c}' is chosen twice"));
        }
    }
    if input.caption.chars().count() > 1000 {
        return Err("the description is longer than 1000 characters".into());
    }
    addtrack::check_strength(input.strength)?;
    addtrack::check_source(input.mix.as_ref(), input.track, input.take.as_ref())?;
    Ok(basemodel::TRACK_CLASSES.iter().filter(|c| input.classes.iter().any(|x| x == *c)).map(|c| c.to_string()).collect())
}

/// Plain English names for a turbo caption.
pub fn caption_name(class: &str) -> &'static str {
    match class {
        "woodwinds" => "woodwinds",
        "brass" => "brass section",
        "fx" => "sound effects",
        "synth" => "synthesizer",
        "strings" => "strings",
        "percussion" => "percussion",
        "keyboard" => "piano",
        "guitar" => "guitar",
        "bass" => "bass",
        "drums" => "drums",
        "backing_vocals" => "backing vocals",
        "vocals" => "vocals",
        _ => "",
    }
}

/// The caption sent to ACE-Step. complete names the classes in its instruction, so the
/// description alone (or the class names) is enough; turbo needs the accompaniment in the caption.
pub fn caption(input: &AccompInput, classes: &[String]) -> String {
    let own: String = input.caption.trim().chars().take(1000).collect();
    let names = classes.iter().map(|c| caption_name(c)).collect::<Vec<_>>().join(", ");
    match input.method {
        Method::Complete if own.is_empty() => format!("{names} accompaniment"),
        Method::Complete => own,
        Method::TurboCover if own.is_empty() => format!("full band accompaniment, {names}"),
        Method::TurboCover => format!("full band accompaniment, {names}, {own}"),
    }
}

pub fn labels_zh(classes: &[String]) -> String {
    classes.iter().map(|c| addtrack::label_zh(c)).collect::<Vec<_>>().join("、")
}

/// Name of the accompaniment as one track (and of the queued job).
pub fn result_name(classes: &[String], method: Method) -> String {
    let how = match method {
        Method::Complete => "complete",
        Method::TurboCover => "turbo cover",
    };
    format!("AI 伴奏（{}・{how}）", labels_zh(classes))
}

pub fn stem_label_zh(stem: &str) -> &'static str {
    match stem {
        "drums" => "鼓",
        "bass" => "貝斯",
        "other" => "其他",
        "vocals" => "人聲",
        "guitar" => "吉他",
        "piano" => "鋼琴",
        _ => "分軌",
    }
}

/// Name of the track one stem of the accompaniment goes on.
pub fn stem_track_name(stem: &str) -> String {
    format!("AI 伴奏・{}", stem_label_zh(stem))
}

/// The demucs model the accompaniment is separated with and the stems that hold the chosen
/// classes (in `STEMS` order). The 6-stem model when guitar or keyboard is chosen.
pub fn wanted_stems(classes: &[String]) -> (&'static str, Vec<&'static str>) {
    let targets: Vec<(&str, &str)> = classes.iter().map(|c| addtrack::target_stem(c)).collect();
    let model = if targets.iter().any(|(m, _)| *m == "htdemucs_6s") { "htdemucs_6s" } else { "htdemucs" };
    (model, STEMS.iter().copied().filter(|s| targets.iter().any(|(_, t)| t == s)).collect())
}

/// The (stem, variant) pairs of a separation to place: the stems of the chosen classes.
pub fn to_place(classes: &[String], pairs: &[(String, i64)]) -> Vec<(String, i64)> {
    let (_, want) = wanted_stems(classes);
    want.iter().filter_map(|w| pairs.iter().find(|(s, _)| s == w).cloned()).collect()
}

/// Placed stems split into kept and silent (share below `MIN_STEM_SHARE`). When every one is
/// silent they are all kept, so the result still shows up in the mix.
pub fn split_silent(placed: &[String], shares: &[(String, f64)]) -> (Vec<String>, Vec<String>) {
    let share = |s: &String| shares.iter().find(|(n, _)| n == s).map_or(1.0, |x| x.1);
    let (keep, quiet): (Vec<String>, Vec<String>) = placed.iter().cloned().partition(|s| share(s) >= MIN_STEM_SHARE);
    if keep.is_empty() { (quiet, vec![]) } else { (keep, quiet) }
}

/// The queue spec. `src_file` is the rendered source (moved into the new take as `source.wav`).
#[allow(clippy::too_many_arguments)]
pub fn build_spec(input: &AccompInput, classes: &[String], source_title: &str, source: Value, meta: &Meta, seconds: f64, src_file: &Path) -> Result<Value, String> {
    let mut task = json!({
        "source": source,
        "src_file": src_file.to_string_lossy(),
        "accomp": {"classes": classes, "method": input.method},
    });
    let mut spec = json!({
        "title": format!("{source_title}＋伴奏"),
        "caption": caption(input, classes),
        "duration": (seconds * 10.0).round() / 10.0,
        "variants": 1,
        "seed": input.seed.unwrap_or(-1),
        "instrumental": !classes.iter().any(|c| addtrack::is_vocal(c)),
    });
    match input.method {
        Method::Complete => {
            task["type"] = json!("complete");
            task["classes"] = json!(classes);
            let cs: Vec<&str> = classes.iter().map(String::as_str).collect();
            task["instruction"] = json!(basemodel::instruction("complete", &cs)?);
            spec["engine_params"] = basemodel::engine_params();
        }
        Method::TurboCover => {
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

pub fn pending(job: String, input: &AccompInput, classes: &[String]) -> Pending {
    Pending {
        job,
        name: result_name(classes, input.method),
        strength: match input.method {
            Method::Complete => 0.0,
            Method::TurboCover => input.strength.unwrap_or(DEFAULT_STRENGTH),
        },
        add: None,
        accomp: Some(AccompPending { classes: classes.to_vec(), method: input.method }),
    }
}

/// Estimated time of one request, seconds (not measured yet; G0). The generation (base: see
/// `basemodel::estimate_seconds`; turbo: G2's turbo numbers) plus the separation on the CPU
/// (htdemucs, E5: 52.7 s per 120 s; the 6-stem model is not measured and counted the same).
pub fn estimate_seconds(method: Method, audio_seconds: f64) -> f64 {
    let s = audio_seconds.max(0.0);
    match method {
        Method::Complete => (basemodel::estimate_seconds(s) + 52.7 / 120.0 * s).round(),
        Method::TurboCover => addtrack::estimate_seconds(addtrack::Method::TurboFilter, s),
    }
}

/// Measurements of an accompaniment against its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccompMeasures {
    pub classes: Vec<String>,
    pub method: Method,
    /// The full accompaniment against the source.
    #[serde(flatten)]
    pub compare: Compare,
    /// Stems placed as tracks; empty when the full accompaniment went on one track.
    #[serde(default)]
    pub placed: Vec<String>,
    /// Stems of the chosen classes left out as silent (share below `MIN_STEM_SHARE`).
    #[serde(default)]
    pub silent: Vec<String>,
    /// Energy share of each stem of the separation (sums to 1).
    #[serde(default)]
    pub stem_shares: Vec<(String, f64)>,
    /// Stems were wanted but the mix had no room: the full accompaniment went on one track.
    #[serde(default)]
    pub full_only: bool,
}

/// Measure the full accompaniment `full` against `source`. `stems`: the separation, when stems
/// were placed; `placed` / `silent`: which stems became tracks and which were left out.
pub fn measure(source: &Audio, full: &Audio, acc: &AccompPending, stems: Option<&[(String, Audio)]>, placed: Vec<String>, silent: Vec<String>, full_only: bool) -> AccompMeasures {
    AccompMeasures {
        classes: acc.classes.clone(),
        method: acc.method,
        compare: addtrack::compare(source, full),
        placed,
        silent,
        stem_shares: stems.and_then(addtrack::stem_shares).unwrap_or_default(),
        full_only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::mix::{Clip, MAX_TRACKS, Tempo, Track};
    use crate::studio::perform::{self, JobState};

    fn audio_track(name: &str) -> Track {
        let clip = Clip { take: "t1".into(), variant: 1, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
        Track { name: name.into(), clips: vec![clip], ..Default::default() }
    }

    fn mix(tracks: Vec<Track>) -> Mix {
        Mix { id: "m1".into(), name: "Song".into(), tracks, master: None, tempo: Some(Tempo { bpm: 92.0, beats_per_bar: 4, offset: 0.0 }), loop_range: None, pending: vec![], key: Some("D major".into()), chords: vec![] }
    }

    fn input(method: Method, classes: &[&str]) -> AccompInput {
        AccompInput {
            mix: Some(mix(vec![audio_track("Guitar take")])),
            track: Some(0),
            take: None,
            classes: classes.iter().map(|c| c.to_string()).collect(),
            caption: " bossa nova, soft ".into(),
            method,
            strength: None,
            seed: Some(7),
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn check_orders_the_classes_and_refuses_bad_requests() {
        assert_eq!(check(&input(Method::Complete, &["drums", "keyboard", "bass"])).unwrap(), strings(&["keyboard", "bass", "drums"]));
        assert!(check(&input(Method::Complete, &[])).unwrap_err().contains("at least one"));
        assert!(check(&input(Method::Complete, &["drums", "drums"])).unwrap_err().contains("twice"));
        assert!(check(&input(Method::Complete, &["kazoo"])).is_err());
        let mut i = input(Method::TurboCover, &["bass"]);
        i.strength = Some(0.05);
        assert!(check(&i).is_err());
        let mut i = input(Method::TurboCover, &["bass"]);
        i.track = Some(3);
        assert!(check(&i).is_err(), "no such track");
        i.track = None;
        assert!(check(&i).is_ok(), "the whole mix");
        // the source rules are G2's: a take without edits, or a mix with room
        let mut i = input(Method::TurboCover, &["bass"]);
        i.mix = None;
        i.take = Some(TakeSource { id: "t".into(), variant: 1, ops: vec![] });
        assert!(check(&i).is_ok());
        let mut i = input(Method::TurboCover, &["bass"]);
        i.mix.as_mut().unwrap().tracks = (0..MAX_TRACKS).map(|n| audio_track(&n.to_string())).collect();
        assert!(check(&i).unwrap_err().contains("8 tracks"));
    }

    #[test]
    fn complete_spec_runs_on_the_base_model_with_the_classes_in_the_instruction() {
        let i = input(Method::Complete, &["drums", "keyboard", "bass"]);
        let classes = check(&i).unwrap();
        let meta = Meta { bpm: Some(91.7), key: Some("D major".into()), beats_per_bar: Some(4) };
        let s = build_spec(&i, &classes, "Guitar take", json!({"mix": "m1", "track": 0}), &meta, 60.04, Path::new("/tmp/s.wav")).unwrap();
        assert_eq!(s["title"], "Guitar take＋伴奏");
        assert_eq!(s["caption"], "bossa nova, soft");
        assert_eq!((s["duration"].as_f64(), s["variants"].as_i64(), s["seed"].as_i64(), s["instrumental"].as_bool()), (Some(60.0), Some(1), Some(7), Some(true)));
        assert_eq!(s["engine_params"]["dit_model"], "acestep-v15-base");
        assert_eq!(s["task"]["type"], "complete");
        assert_eq!(s["task"]["classes"], json!(["keyboard", "bass", "drums"]));
        assert_eq!(s["task"]["instruction"], "Complete the input track with KEYBOARD | BASS | DRUMS:");
        assert_eq!(s["task"]["accomp"]["method"], "complete");
        assert_eq!((s["bpm"].as_i64(), s["key"].as_str(), s["time_signature"].as_str()), (Some(92), Some("D major"), Some("4")));
        assert!(s["task"].get("strength").is_none());
    }

    #[test]
    fn turbo_spec_is_a_cover_with_an_accompaniment_caption() {
        let mut i = input(Method::TurboCover, &["backing_vocals", "strings"]);
        let classes = check(&i).unwrap();
        let s = build_spec(&i, &classes, "Melody", json!({}), &Meta::default(), 30.0, Path::new("/tmp/s.wav")).unwrap();
        assert_eq!(s["caption"], "full band accompaniment, strings, backing vocals, bossa nova, soft");
        assert_eq!(s["instrumental"], false, "backing vocals asked for");
        assert!(s.get("engine_params").is_none(), "turbo: the tier's model");
        assert_eq!((s["task"]["type"].as_str(), s["task"]["strength"].as_f64()), (Some("cover"), Some(DEFAULT_STRENGTH)));
        assert!(s["task"].get("instruction").is_none());
        i.caption.clear();
        assert_eq!(caption(&i, &classes), "full band accompaniment, strings, backing vocals");
        i.method = Method::Complete;
        assert_eq!(caption(&i, &classes), "strings, backing vocals accompaniment");
    }

    #[test]
    fn the_spec_goes_through_the_ai_edit_source_handling() {
        let dir = std::env::temp_dir().join(format!("nusic-accomp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("take")).unwrap();
        let a = Audio { sr: 48_000, frames: vec![[0.1, 0.1]; 48_000] };
        let src = super::super::aiedit::write_source(&a, &dir.join("cache"), "a1").unwrap();
        let i = input(Method::Complete, &["bass", "drums"]);
        let classes = check(&i).unwrap();
        let mut spec = build_spec(&i, &classes, "Song", json!({}), &Meta::default(), 1.0, &src).unwrap();
        let req = super::super::aiedit::adopt_source(&mut spec, &dir.join("take")).unwrap().unwrap();
        assert_eq!((req["type"].as_str(), req["classes"].clone()), (Some("complete"), json!(["bass", "drums"])));
        assert_eq!(req["instruction"], "Complete the input track with BASS | DRUMS:");
        assert!(dir.join("take/source.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wanted_stems_follow_the_classes_and_pick_the_6_stem_model_for_guitar_or_keyboard() {
        assert_eq!(wanted_stems(&strings(&["strings", "bass", "drums"])), ("htdemucs", vec!["drums", "bass", "other"]));
        assert_eq!(wanted_stems(&strings(&["brass", "strings", "synth"])), ("htdemucs", vec!["other"]));
        assert_eq!(wanted_stems(&strings(&["keyboard", "drums", "percussion"])), ("htdemucs_6s", vec!["drums", "piano"]));
        assert_eq!(wanted_stems(&strings(&["backing_vocals", "guitar"])), ("htdemucs_6s", vec!["vocals", "guitar"]));
        let pairs: Vec<(String, i64)> = STEMS.iter().enumerate().map(|(i, s)| (s.to_string(), i as i64 + 1)).collect();
        assert_eq!(to_place(&strings(&["keyboard", "bass"]), &pairs), vec![("bass".to_string(), 2), ("piano".to_string(), 6)]);
        assert_eq!(to_place(&strings(&["guitar"]), &pairs[..4]), vec![], "a 4-stem take has no guitar");
    }

    #[test]
    fn silent_stems_are_left_out_unless_all_are_silent() {
        let shares = vec![("drums".to_string(), 0.4), ("bass".to_string(), 0.004), ("other".to_string(), 0.596)];
        assert_eq!(split_silent(&strings(&["drums", "bass"]), &shares), (strings(&["drums"]), strings(&["bass"])));
        assert_eq!(split_silent(&strings(&["bass"]), &shares), (strings(&["bass"]), vec![]), "keep something");
        assert_eq!(split_silent(&strings(&["piano"]), &shares), (strings(&["piano"]), vec![]), "unknown share counts as heard");
    }

    #[test]
    fn pending_entries_carry_the_classes_and_old_ones_still_load() {
        let i = input(Method::Complete, &["drums", "bass"]);
        let classes = check(&i).unwrap();
        let p = pending("job1".into(), &i, &classes);
        assert_eq!((p.name.as_str(), p.strength), ("AI 伴奏（貝斯、鼓・complete）", 0.0));
        assert_eq!(p.accomp, Some(AccompPending { classes: strings(&["bass", "drums"]), method: Method::Complete }));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["accomp"]["method"], "complete");
        assert!(v.get("add").is_none());
        let old: Pending = serde_json::from_value(json!({"job": "j", "name": "n", "strength": 0.5, "add": {"instrument": "bass", "method": "lego"}})).unwrap();
        assert_eq!(old.accomp, None);
        assert!(serde_json::to_value(&old).unwrap().get("accomp").is_none(), "G1/G2 entries are written as before");
        let m: Mix = serde_json::from_value(json!({"name": "x", "pending": [v]})).unwrap();
        assert_eq!(m.pending[0].accomp.as_ref().unwrap().classes, strings(&["bass", "drums"]));
    }

    #[test]
    fn estimates_include_the_separation() {
        assert!(estimate_seconds(Method::Complete, 60.0) > estimate_seconds(Method::TurboCover, 60.0));
        assert_eq!(estimate_seconds(Method::Complete, 120.0), (basemodel::estimate_seconds(120.0) + 52.7).round());
        assert_eq!(estimate_seconds(Method::TurboCover, 120.0), addtrack::estimate_seconds(addtrack::Method::TurboFilter, 120.0));
    }

    fn acc_pending(job: &str) -> Pending {
        let i = input(Method::TurboCover, &["drums", "bass", "strings"]);
        pending(job.into(), &i, &check(&i).unwrap())
    }

    #[test]
    fn settling_places_one_track_per_stem_from_0_s() {
        let stems = vec![("drums".to_string(), 1), ("bass".to_string(), 2), ("other".to_string(), 3)];
        let out = perform::settle(&[acc_pending("a")], 5, |_, free| {
            assert_eq!(free, 5);
            JobState::Accomp { full: ("gen".into(), 1), stems: Some(("sep".into(), stems.clone())), wanted: 3 }
        });
        assert_eq!(out.len(), 1);
        let s = &out[0];
        assert_eq!((s.take.as_deref(), s.full_only, s.reason.as_deref()), (Some("gen"), false, None));
        let tracks: Vec<&Track> = s.track.iter().chain(&s.more).collect();
        assert_eq!(tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["AI 伴奏・鼓", "AI 伴奏・貝斯", "AI 伴奏・其他"]);
        for (t, v) in tracks.iter().zip(1..) {
            assert_eq!((t.clips[0].take.as_str(), t.clips[0].variant, t.clips[0].start), ("sep", v, 0.0));
        }
        assert!(s.accomp.is_some());
    }

    #[test]
    fn without_room_for_the_stems_the_full_accompaniment_goes_on_one_track() {
        let stems = vec![("drums".to_string(), 1), ("bass".to_string(), 2), ("other".to_string(), 3)];
        // a G1 result ahead of it takes one of the three free tracks
        let g1 = Pending { job: "p".into(), name: "Melody（AI 演奏 0.50）".into(), strength: 0.5, add: None, accomp: None };
        let mut seen = vec![];
        let out = perform::settle(&[g1, acc_pending("a")], 3, |p, free| {
            seen.push(free);
            if p.accomp.is_none() {
                return JobState::Done { take: "g1".into(), variant: 1 };
            }
            JobState::Accomp { full: ("gen".into(), 4), stems: Some(("sep".into(), stems.clone())), wanted: 3 }
        });
        assert_eq!(seen, [3, 2], "the state is told the room left");
        let s = &out[1];
        assert!(s.full_only);
        assert!(s.more.is_empty());
        let t = s.track.as_ref().unwrap();
        assert_eq!((t.name.as_str(), t.clips[0].take.as_str(), t.clips[0].variant), ("AI 伴奏（弦樂、貝斯、鼓・turbo cover）", "gen", 4));
        // no room at all: library only
        let out = perform::settle(&[acc_pending("a")], 0, |_, _| JobState::Accomp { full: ("gen".into(), 1), stems: None, wanted: 3 });
        assert!(out[0].track.is_none() && out[0].reason.as_deref().is_some_and(|r| r.contains("library")));
        assert_eq!(out[0].take.as_deref(), Some("gen"));
        // one stem wanted and one free track: the stem, not the full mix
        let out = perform::settle(&[acc_pending("a")], 1, |_, _| JobState::Accomp { full: ("gen".into(), 1), stems: Some(("sep".into(), vec![("other".into(), 3)])), wanted: 1 });
        assert_eq!((out[0].track.as_ref().unwrap().clips[0].take.as_str(), out[0].full_only), ("sep", false));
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
    fn measure_compares_the_full_accompaniment_with_the_source() {
        let src = clicks(100.0, 12.0, 300.0);
        let full = clicks(100.0, 12.5, 900.0);
        let acc = AccompPending { classes: strings(&["drums"]), method: Method::TurboCover };
        let stems = vec![("drums".to_string(), full.clone()), ("other".to_string(), clicks(100.0, 12.5, 500.0))];
        let m = measure(&src, &full, &acc, Some(&stems), strings(&["drums"]), vec![], false);
        assert_eq!((m.compare.bpm_ok, m.compare.length_ok, m.compare.length_diff_s), (Some(true), false, 0.5), "{m:?}");
        assert_eq!(m.stem_shares.len(), 2);
        // flattened: the report reads like G2's
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!((v["bpm_ok"].as_bool(), v["method"].as_str(), v["placed"][0].as_str()), (Some(true), Some("turbo_cover"), Some("drums")));
        let back: AccompMeasures = serde_json::from_value(v).unwrap();
        assert_eq!(back, m);
        let slow = clicks(80.0, 12.0, 900.0);
        let m = measure(&src, &slow, &acc, None, vec![], vec![], true);
        assert_eq!((m.compare.bpm_ok, m.full_only, m.stem_shares.len()), (Some(false), true, 0));
    }
}
