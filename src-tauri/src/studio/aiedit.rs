//! AI edits (milestone E5): regenerate part of a take (ACE-Step `repaint`) or the whole take in
//! another style (`cover`). Both are ordinary queue jobs that make a new take; the source is the
//! variant *as edited* (its E1 edit list applied), written to a WAV that the job's take folder
//! keeps as `source.wav`.
//!
//! ACE-Step 1.5 turbo and sft can do text2music, cover and repaint; the other audio tasks
//! (extract, lego, complete) need the base model (`basemodel`, G2–G4), which goes through the same
//! source handling: `adopt_source` also passes their `track`, `classes` and `instruction`.

use super::post::audio::{self, Audio};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const MIN_REPAINT_SECONDS: f64 = 1.0;
pub const MAX_VARIANTS: u32 = 2;
/// Cover: how much the source steers the result (ACE-Step `audio_cover_strength`).
pub const DEFAULT_COVER_STRENGTH: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    Repaint,
    Cover,
}

impl Task {
    pub fn name(self) -> &'static str {
        match self {
            Task::Repaint => "repaint",
            Task::Cover => "cover",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AiEditInput {
    pub id: String,
    pub variant: i64,
    #[serde(default)]
    pub ops: Vec<super::edit::EditOp>,
    pub task: Task,
    /// Repaint range, seconds on the edited timeline.
    #[serde(default)]
    pub start: Option<f64>,
    #[serde(default)]
    pub end: Option<f64>,
    /// Caption for the new audio; empty = the source take's caption.
    #[serde(default)]
    pub caption: Option<String>,
    /// Cover only, 0..1.
    #[serde(default)]
    pub strength: Option<f64>,
    #[serde(default)]
    pub variants: Option<u32>,
    #[serde(default)]
    pub seed: Option<i64>,
}

fn mmss(s: f64) -> String {
    let t = s.max(0.0).round() as i64;
    format!("{}:{:02}", t / 60, t % 60)
}

/// Check the request against the source length. Returns (start, end) for a repaint.
pub fn check(input: &AiEditInput, seconds: f64) -> Result<Option<(f64, f64)>, String> {
    if let Some(v) = input.variants
        && !(1..=MAX_VARIANTS).contains(&v)
    {
        return Err(format!("variants must be 1..{MAX_VARIANTS}"));
    }
    match input.task {
        Task::Repaint => {
            let (Some(s), Some(e)) = (input.start, input.end) else { return Err("repaint needs a start and an end".into()) };
            if !(s.is_finite() && e.is_finite()) || s < 0.0 || e > seconds + 0.05 || e - s < MIN_REPAINT_SECONDS {
                return Err(format!("repaint range {s:.2}..{e:.2} s must lie inside the {seconds:.1} s track and be at least {MIN_REPAINT_SECONDS} s"));
            }
            Ok(Some((s, e.min(seconds))))
        }
        Task::Cover => {
            if let Some(x) = input.strength
                && !(x.is_finite() && (0.0..=1.0).contains(&x))
            {
                return Err(format!("cover strength {x} is outside 0..1"));
            }
            Ok(None)
        }
    }
}

/// The queue spec for an AI edit of `take` (its meta as `Library::get` returns it).
/// `src_file` is the rendered source WAV; `pipeline::prepare` moves it into the new take folder.
pub fn build_spec(take: &Value, input: &AiEditInput, seconds: f64, src_file: &Path) -> Result<Value, String> {
    let range = check(input, seconds)?;
    let src = &take["spec"];
    let caption = input
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| c.chars().take(1000).collect::<String>())
        .or_else(|| src["caption"].as_str().map(String::from))
        .filter(|c| !c.trim().is_empty())
        .ok_or("the source take has no caption; write one")?;
    let base = take["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("track");
    let title = match (input.task, range) {
        (Task::Repaint, Some((s, e))) => format!("{base}（重畫 {}–{}）", mmss(s), mmss(e)),
        _ => format!("{base}（翻奏）"),
    };
    let mut task = json!({
        "type": input.task.name(),
        "source": {"take": input.id, "variant": input.variant, "title": base, "edits": input.ops.len()},
        "src_file": src_file.to_string_lossy(),
    });
    match (input.task, range) {
        (Task::Repaint, Some((s, e))) => {
            task["start"] = json!((s * 1000.0).round() / 1000.0);
            task["end"] = json!((e * 1000.0).round() / 1000.0);
        }
        _ => task["strength"] = json!(input.strength.unwrap_or(DEFAULT_COVER_STRENGTH)),
    }
    let mut spec = json!({
        "title": title,
        "caption": caption,
        "duration": (seconds * 10.0).round() / 10.0,
        "variants": input.variants.unwrap_or(1),
        "seed": input.seed.unwrap_or(-1),
        "task": task,
    });
    // keep what describes the music, so the new take files and finishes like its source
    for k in ["style", "moods", "bpm", "key", "time_signature", "quality", "engine_params", "workflow", "loopable", "instrumental", "lyrics"] {
        if let Some(v) = src.get(k).filter(|v| !v.is_null()) {
            spec[k] = v.clone();
        }
    }
    Ok(spec)
}

/// Write the edited source to `<cache>/<name>.wav` (24-bit) for the job to pick up.
pub fn write_source(a: &Audio, cache: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(cache).map_err(|e| format!("cannot create {}: {e}", cache.display()))?;
    // sources of jobs that were cancelled before they started stay behind: drop day-old ones
    let day = std::time::Duration::from_secs(24 * 3600);
    for f in std::fs::read_dir(cache).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > day) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let path = cache.join(format!("{name}.wav"));
    audio::encode(a, &path, "wav24", &Default::default())?;
    Ok(path)
}

/// Move the source WAV into the take folder (`source.wav`) and return the worker's `task` field.
/// `spec` is updated so the take's `spec.json` names the file it was made from.
pub fn adopt_source(spec: &mut Value, out_dir: &Path) -> Result<Option<Value>, String> {
    let Some(task) = spec.get_mut("task").filter(|t| t.is_object()) else { return Ok(None) };
    let from = PathBuf::from(task["src_file"].as_str().ok_or("AI edit without a source file")?);
    let to = out_dir.join("source.wav");
    if std::fs::rename(&from, &to).is_err() {
        std::fs::copy(&from, &to).map_err(|e| format!("cannot copy the source audio: {e}"))?;
        let _ = std::fs::remove_file(&from);
    }
    task["src_file"] = json!("source.wav");
    let mut req = json!({"type": task["type"], "src_audio": to.to_string_lossy()});
    for k in ["start", "end", "strength", "track", "classes", "instruction"] {
        if let Some(v) = task.get(k) {
            req[k] = v.clone();
        }
    }
    Ok(Some(req))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take() -> Value {
        json!({"title": "Rain", "spec": {"caption": "lofi, piano", "style": "lofi", "bpm": 80, "key": "A minor",
               "quality": "balanced", "workflow": "quick", "duration": 120, "moods": ["calm"], "engine_params": {"shift": 3.0}}})
    }

    fn input(task: Task) -> AiEditInput {
        AiEditInput { id: "t1".into(), variant: 2, ops: vec![], task, start: None, end: None, caption: None, strength: None, variants: None, seed: None }
    }

    #[test]
    fn repaint_spec_keeps_the_music_and_names_the_range() {
        let mut i = input(Task::Repaint);
        (i.start, i.end) = (Some(30.0), Some(45.5));
        let s = build_spec(&take(), &i, 118.04, Path::new("/tmp/x.wav")).unwrap();
        assert_eq!(s["title"], "Rain（重畫 0:30–0:46）");
        assert_eq!((s["caption"].as_str(), s["bpm"].as_i64(), s["key"].as_str()), (Some("lofi, piano"), Some(80), Some("A minor")));
        assert_eq!(s["duration"], 118.0, "the source length, not the original request");
        assert_eq!((s["variants"].as_u64(), s["seed"].as_i64()), (Some(1), Some(-1)));
        assert_eq!(s["engine_params"]["shift"], 3.0);
        assert_eq!(s["task"]["type"], "repaint");
        assert_eq!((s["task"]["start"].as_f64(), s["task"]["end"].as_f64()), (Some(30.0), Some(45.5)));
        assert_eq!(s["task"]["source"]["variant"], 2);
        assert!(s["task"].get("strength").is_none());
    }

    #[test]
    fn cover_uses_the_new_caption_and_a_default_strength() {
        let mut i = input(Task::Cover);
        i.caption = Some("  jazz trio, upright bass ".into());
        let s = build_spec(&take(), &i, 60.0, Path::new("/tmp/x.wav")).unwrap();
        assert_eq!((s["title"].as_str(), s["caption"].as_str()), (Some("Rain（翻奏）"), Some("jazz trio, upright bass")));
        assert_eq!(s["task"]["strength"], DEFAULT_COVER_STRENGTH);
    }

    #[test]
    fn bad_requests_are_refused() {
        let mut i = input(Task::Repaint);
        assert!(check(&i, 100.0).is_err(), "no range");
        (i.start, i.end) = (Some(10.0), Some(10.5));
        assert!(check(&i, 100.0).is_err(), "too short");
        (i.start, i.end) = (Some(90.0), Some(120.0));
        assert!(check(&i, 100.0).is_err(), "past the end");
        (i.start, i.end) = (Some(90.0), Some(100.02));
        assert_eq!(check(&i, 100.0).unwrap(), Some((90.0, 100.0)), "a hair past the end is clamped");
        let mut c = input(Task::Cover);
        c.strength = Some(1.5);
        assert!(check(&c, 100.0).is_err());
        c.strength = None;
        c.variants = Some(3);
        assert!(check(&c, 100.0).is_err());
        let no_caption = json!({"title": "x", "spec": {}});
        assert!(build_spec(&no_caption, &input(Task::Cover), 10.0, Path::new("/tmp/x.wav")).is_err());
    }

    #[test]
    fn the_source_moves_into_the_take_and_the_worker_gets_its_path() {
        let dir = std::env::temp_dir().join(format!("nusic-aiedit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = Audio { sr: 48_000, frames: vec![[0.1, -0.1]; 4800] };
        let src = write_source(&a, &dir.join("cache"), "job1").unwrap();
        let out = dir.join("take");
        std::fs::create_dir_all(&out).unwrap();
        let mut i = input(Task::Repaint);
        (i.start, i.end) = (Some(0.0), Some(0.1 + MIN_REPAINT_SECONDS));
        let mut spec = build_spec(&take(), &i, 10.0, &src).unwrap();
        let req = adopt_source(&mut spec, &out).unwrap().unwrap();
        assert!(!src.exists() && out.join("source.wav").exists());
        assert_eq!(spec["task"]["src_file"], "source.wav");
        assert_eq!(req["type"], "repaint");
        assert_eq!(req["src_audio"], out.join("source.wav").to_string_lossy().as_ref());
        assert_eq!(req["start"], 0.0);
        assert_eq!(audio::decode(&out.join("source.wav")).unwrap().len(), 4800);
        let mut plain = json!({"caption": "x"});
        assert_eq!(adopt_source(&mut plain, &out).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
