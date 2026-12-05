//! One-click mastering (milestone E2): what the editor's master panel shows.
//!
//! A master is a loudness preset (target LUFS and true-peak ceiling) plus a style: "natural" (the
//! default, one linear gain) or the opt-in "punch" (compression and limiting). The preview runs the
//! edited variant through the same `ops::process` as the export, with the same workflow steps, so
//! the before/after numbers and what you hear are what gets written.
//!
//! Fixes turn automatic-check findings into edit operations the person can apply with one click.
//! Only findings the export would still have are offered: a workflow that already fades out does
//! not get a "cut off" fix.

use super::edit::{self, EditOp};
use super::json::{Obj, truthy};
use super::post::analyze::{self, round};
use super::post::audio::Audio;
use super::post::eq::{self, EqSettings};
use super::post::ops::{self, FinalizeInput, MasterStats};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// Head silence longer than this gets a fix (the QC report flags > 1 s).
pub const HEAD_SILENCE_S: f64 = 1.0;
/// Tail silence longer than this gets a fix (the QC report flags > 3 s); the fix keeps `TAIL_KEEP_S`.
pub const TAIL_SILENCE_S: f64 = 3.0;
pub const TAIL_KEEP_S: f64 = 0.5;
/// Length of the fade-out offered for a track that ends at full level.
pub const CUT_OFF_FADE_S: f64 = 2.0;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MasterInput {
    pub variant: i64,
    #[serde(default)]
    pub ops: Vec<EditOp>,
    /// A preset id from `postprocess.loudness_presets` or a number in LUFS; none keeps the workflow's target.
    pub loudness: Option<Value>,
    /// "natural" (default) or "punch".
    pub style: Option<String>,
}

/// Measurements of one side of the comparison.
#[derive(Debug, Clone, Serialize)]
pub struct Measure {
    pub lufs: Option<f64>,
    pub true_peak_db: Option<f64>,
    pub lra: Option<f64>,
    pub peak_dbfs: Option<f64>,
    pub duration: f64,
    pub clipped_samples: u64,
    pub head_silence_s: Option<f64>,
    pub tail_silence_s: Option<f64>,
    /// Automatic-check findings, as in the take's `qc`.
    pub issues: Vec<Value>,
}

/// One suggested fix: the finding it answers and the edits that would fix it (times on the edited timeline).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fix {
    pub code: String,
    pub at: f64,
    pub end: f64,
    pub ops: Vec<EditOp>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MasterView {
    pub before: Measure,
    pub after: Measure,
    /// What the loudness step aimed for (`None` when the workflow has none and no preset was picked).
    pub target_lufs: Option<f64>,
    pub ceiling_db: Option<f64>,
    /// What the loudness step did (style, gain, compression, limiting).
    pub master: Option<MasterStats>,
    pub applied: Vec<String>,
    pub fixes: Vec<Fix>,
    /// Every fix at once, ordered so no edit shifts the times of another.
    pub fix_all: Vec<EditOp>,
    pub peaks: Vec<[f32; 2]>,
    pub duration: f64,
    /// 16-bit WAV of the mastered audio, for the player.
    pub preview: String,
}

pub fn measure(a: &Audio, loopable: bool) -> Result<Measure, String> {
    // the loudness meter is the slow part; the rest runs beside it
    let (loud, (r, issues)) = std::thread::scope(|s| {
        let rest = s.spawn(|| (analyze::analyze(a, None, None), analyze::inspect(a, loopable)));
        (analyze::loudness(a), rest.join().expect("analysis thread"))
    });
    let loud = loud?;
    Ok(Measure {
        lufs: loud.lufs,
        true_peak_db: loud.true_peak_db,
        lra: loud.lra,
        peak_dbfs: r["peak_dbfs"].as_f64(),
        duration: r["duration"].as_f64().unwrap_or(0.0),
        clipped_samples: r["clipped_samples"].as_u64().unwrap_or(0),
        head_silence_s: r["head_silence_s"].as_f64(),
        tail_silence_s: r["tail_silence_s"].as_f64(),
        issues,
    })
}

/// Fixes for what `before` shows and `after` (the export) would still show. `dull_tone` is the
/// EQ preset offered for `dull` (milestone E4); none offers nothing for it.
pub fn suggest(before: &Measure, after: &Measure, dull_tone: Option<&EqSettings>) -> Vec<Fix> {
    let still = |code: &str| after.issues.iter().any(|i| i["code"] == code);
    let dur = before.duration;
    let mut fixes = vec![];
    if let Some(h) = before.head_silence_s.filter(|h| *h > HEAD_SILENCE_S)
        && after.head_silence_s.is_some_and(|h| h > HEAD_SILENCE_S)
    {
        let end = round(h - 0.05, 2);
        fixes.push(Fix { code: "head_silence".into(), at: 0.0, end, ops: vec![EditOp::Delete { start: 0.0, end }] });
    }
    for i in &before.issues {
        let at = i["at"].as_f64().unwrap_or(0.0);
        match i["code"].as_str() {
            Some("silence") if still("silence") => {
                if let Some(end) = i["end"].as_f64().filter(|e| *e > at) {
                    fixes.push(Fix { code: "silence".into(), at, end, ops: vec![EditOp::Delete { start: at, end }] });
                }
            }
            Some("cut_off") if still("cut_off") => {
                let secs = round(CUT_OFF_FADE_S.min(dur / 4.0), 2);
                fixes.push(Fix { code: "cut_off".into(), at: round(dur - secs, 2), end: dur, ops: vec![EditOp::FadeOut { secs }] });
            }
            Some("dull") if still("dull") => {
                if let Some(t) = dull_tone {
                    fixes.push(Fix { code: "dull".into(), at: 0.0, end: dur, ops: vec![EditOp::Eq(t.clone())] });
                }
            }
            _ => {}
        }
    }
    if let Some(t) = before.tail_silence_s.filter(|t| *t > TAIL_SILENCE_S)
        && after.tail_silence_s.is_some_and(|t| t > TAIL_SILENCE_S)
    {
        let start = round(dur - t + TAIL_KEEP_S, 2);
        fixes.push(Fix { code: "tail_silence".into(), at: start, end: dur, ops: vec![EditOp::Delete { start, end: dur }] });
    }
    fixes
}

/// All fixes as one edit list: cuts from the last to the first (so earlier times stay valid), then fades.
pub fn fix_all(fixes: &[Fix]) -> Vec<EditOp> {
    let mut cuts: Vec<&Fix> = fixes.iter().filter(|f| f.ops.iter().any(|o| matches!(o, EditOp::Delete { .. }))).collect();
    cuts.sort_by(|a, b| b.at.total_cmp(&a.at));
    let rest = fixes.iter().filter(|f| !f.ops.iter().any(|o| matches!(o, EditOp::Delete { .. })));
    cuts.into_iter().chain(rest).flat_map(|f| f.ops.clone()).collect()
}

/// Render the edits, master them with the take's workflow, measure both sides and write a preview.
pub fn master_view(src: &Audio, take: &Value, cfg: &Value, workflows: &Obj, input: &MasterInput, preview: (&Path, &str, u64)) -> Result<MasterView, String> {
    let edited = edit::render(src, &input.ops)?;
    let spec = take.get("spec").cloned().unwrap_or(json!({}));
    let loopable = spec.get("loopable").is_some_and(truthy);
    let steps = ops::take_steps(take, cfg, workflows, &FinalizeInput::default());
    let loud = ops::master_override(cfg, input.loudness.as_ref(), input.style.as_deref())?;
    // Measuring the edit and mastering it are independent, and so are measuring the master and
    // writing its preview: run each pair side by side.
    let (before, p) = std::thread::scope(|s| {
        let before = s.spawn(|| measure(&edited, loopable));
        let p = ops::process(edited.clone(), &steps, cfg, &spec, loud.as_ref());
        (before.join().expect("measure thread"), p)
    });
    let (before, p) = (before?, p?);
    let (dir, key, rev) = preview;
    let (after, written) = std::thread::scope(|s| {
        let after = s.spawn(|| measure(&p.audio, p.ctx.looped || loopable));
        let written = edit::write_preview(&p.audio, dir, key, rev);
        (after.join().expect("measure thread"), written)
    });
    let after = after?;
    let fixes = suggest(&before, &after, eq::dull_fix(cfg).as_ref());
    Ok(MasterView {
        target_lufs: p.ctx.lufs_target,
        ceiling_db: p.ctx.tp_target,
        master: p.ctx.master.clone(),
        applied: p.applied.clone(),
        fix_all: fix_all(&fixes),
        fixes,
        peaks: edit::peaks(&p.audio, edit::PEAK_BUCKETS),
        duration: p.audio.seconds(),
        preview: written?,
        before,
        after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(duration: f64, issues: Vec<Value>, head: f64, tail: f64) -> Measure {
        Measure {
            lufs: Some(-20.0),
            true_peak_db: Some(-3.0),
            lra: Some(5.0),
            peak_dbfs: Some(-3.0),
            duration,
            clipped_samples: 0,
            head_silence_s: Some(head),
            tail_silence_s: Some(tail),
            issues,
        }
    }

    #[test]
    fn only_what_the_export_would_still_have_is_offered() {
        let before = m(60.0, vec![json!({"code": "cut_off", "at": 59.9}), json!({"code": "silence", "at": 20.0, "end": 23.5})], 1.8, 0.0);
        let after = m(60.0, vec![json!({"code": "silence", "at": 20.0, "end": 23.5})], 1.8, 0.0);
        let fixes = suggest(&before, &after, None);
        let codes: Vec<&str> = fixes.iter().map(|f| f.code.as_str()).collect();
        assert_eq!(codes, ["head_silence", "silence"], "the workflow already fades the end out");
        assert_eq!(fixes[0].ops, vec![EditOp::Delete { start: 0.0, end: 1.75 }]);
        assert_eq!(fixes[1].ops, vec![EditOp::Delete { start: 20.0, end: 23.5 }]);
    }

    #[test]
    fn cut_off_gets_a_fade_and_tail_silence_keeps_a_little() {
        let before = m(40.0, vec![json!({"code": "cut_off", "at": 39.9})], 0.0, 0.0);
        let fixes = suggest(&before, &before, None);
        assert_eq!(fixes, vec![Fix { code: "cut_off".into(), at: 38.0, end: 40.0, ops: vec![EditOp::FadeOut { secs: 2.0 }] }]);
        let quiet_end = m(40.0, vec![], 0.0, 6.0);
        let fixes = suggest(&quiet_end, &quiet_end, None);
        assert_eq!(fixes[0].ops, vec![EditOp::Delete { start: 34.5, end: 40.0 }]);
    }

    #[test]
    fn dull_gets_the_tone_preset_when_the_export_is_still_dull() {
        let bright = EqSettings { preset: Some("bright".into()), high_db: 4.0, high_hz: 3500.0, ..Default::default() };
        let dull = m(60.0, vec![json!({"code": "dull", "at": 0.0, "hf_pct": 0.4})], 0.0, 0.0);
        let fixes = suggest(&dull, &dull, Some(&bright));
        assert_eq!(fixes, vec![Fix { code: "dull".into(), at: 0.0, end: 60.0, ops: vec![EditOp::Eq(bright.clone())] }]);
        assert!(suggest(&dull, &m(60.0, vec![], 0.0, 0.0), Some(&bright)).is_empty(), "the master is no longer dull");
        assert!(suggest(&dull, &dull, None).is_empty(), "no preset configured");
    }

    #[test]
    fn fixing_everything_cuts_from_the_end_first() {
        let fixes = vec![
            Fix { code: "head_silence".into(), at: 0.0, end: 2.0, ops: vec![EditOp::Delete { start: 0.0, end: 2.0 }] },
            Fix { code: "cut_off".into(), at: 58.0, end: 60.0, ops: vec![EditOp::FadeOut { secs: 2.0 }] },
            Fix { code: "silence".into(), at: 20.0, end: 24.0, ops: vec![EditOp::Delete { start: 20.0, end: 24.0 }] },
        ];
        assert_eq!(
            fix_all(&fixes),
            vec![EditOp::Delete { start: 20.0, end: 24.0 }, EditOp::Delete { start: 0.0, end: 2.0 }, EditOp::FadeOut { secs: 2.0 }]
        );
    }
}
