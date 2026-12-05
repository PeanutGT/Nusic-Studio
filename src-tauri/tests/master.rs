//! E2 one-click master: the two styles, the before/after view, suggested fixes, and that the
//! preview and the export are the same audio.

use nusic_studio_lib::studio::edit::EditOp;
use nusic_studio_lib::studio::master::{self, MasterInput};
use nusic_studio_lib::studio::post::{analyze, audio, ops};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../golden/v3.7")
}

fn cfg() -> Value {
    serde_json::from_str(&std::fs::read_to_string(golden_dir().join("defaults/config.json")).unwrap()).unwrap()
}

/// A quiet 220 Hz tone with a short loud hit every half second: peaks hold a linear gain back.
fn spiky() -> audio::Audio {
    let sr = 48000;
    let frames = (0..20 * sr)
        .map(|i| {
            let t = i as f64 / sr as f64;
            let hit = if i % (sr / 2) < sr / 200 { 0.8 } else { 0.0 };
            let v = (0.1 * (t * 220.0 * std::f64::consts::TAU).sin() + hit * (t * 1500.0 * std::f64::consts::TAU).sin()) as f32;
            [v, v]
        })
        .collect();
    audio::Audio { sr: sr as u32, frames }
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nusic-master-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn fake_take(dir: &Path, signal: &str, spec: Value) -> Value {
    std::fs::copy(golden_dir().join(format!("audio/{signal}.flac")), dir.join("v1.flac")).unwrap();
    json!({"id": "t1", "title": "Master", "dir": dir.to_string_lossy(), "spec": spec,
           "variants": [{"index": 1, "file": "v1.flac"}], "annotations": {}})
}

fn loudnorm_only(cfg: &Value, preset: &str, style: Option<&str>, a: audio::Audio) -> ops::Processed {
    let loud = ops::master_override(cfg, Some(&json!(preset)), style).unwrap();
    ops::process(a, &[json!({"op": "loudnorm"})], cfg, &json!({}), loud.as_ref()).unwrap()
}

#[test]
fn natural_is_one_linear_gain() {
    let src = spiky();
    let p = loudnorm_only(&cfg(), "video", None, src.clone());
    let m = p.ctx.master.clone().unwrap();
    assert_eq!(m.style, "natural");
    assert_eq!((m.compression_db, m.limiting_db), (0.0, 0.0));
    let g = 10f64.powf(m.gain_db / 20.0);
    let (i, f) = src.frames.iter().enumerate().max_by(|a, b| a.1[0].abs().total_cmp(&b.1[0].abs())).unwrap();
    assert!(((p.audio.frames[i][0] as f64) - f[0] as f64 * g).abs() < 1e-5, "every sample is scaled by the same gain");
}

#[test]
fn punch_gets_louder_than_natural_and_stays_under_the_ceiling() {
    let cfg = cfg();
    let natural = loudnorm_only(&cfg, "video", None, spiky());
    let punch = loudnorm_only(&cfg, "video", Some("punch"), spiky());
    let (n, p) = (analyze::loudness(&natural.audio).unwrap(), analyze::loudness(&punch.audio).unwrap());
    let stats = punch.ctx.master.clone().unwrap();
    assert_eq!(stats.style, "punch");
    assert!(stats.compression_db > 0.0 && stats.limiting_db > 0.0, "{stats:?}");
    assert!(p.lufs.unwrap() > n.lufs.unwrap() + 1.0, "punch {p:?} vs natural {n:?}");
    let ceiling = -1.0 - ops::TP_MARGIN_DB; // the video preset's true peak minus the lossy margin
    assert!(p.true_peak_db.unwrap() <= ceiling + 0.05, "{p:?}");
    assert!(stats.limiting_db <= ops::PUNCH_MAX_LIMIT_DB + 0.5, "{stats:?}");
    assert!(natural.ctx.warnings.iter().any(|w| w.contains("kept the dynamics")), "the peaks held natural back");
}

#[test]
fn an_unknown_style_is_refused() {
    let e = ops::master_override(&cfg(), None, Some("loud")).unwrap_err();
    assert!(e.starts_with("unknown master style 'loud'"), "{e}");
    assert_eq!(ops::master_override(&cfg(), None, Some("natural")).unwrap(), None, "natural keeps the workflow as is");
}

#[test]
fn the_view_measures_both_sides_and_the_preview_is_what_gets_exported() {
    let dir = temp("view");
    let take = fake_take(&dir, "clean", json!({}));
    let src = audio::decode(&dir.join("v1.flac")).unwrap();
    let ops_list = vec![EditOp::Delete { start: 1.0, end: 2.0 }];
    let input = MasterInput { variant: 1, ops: ops_list.clone(), loudness: Some(json!("video")), style: Some("punch".into()) };
    let preview_dir = dir.join("preview");
    let v = master::master_view(&src, &take, &cfg(), &Default::default(), &input, (&preview_dir, "t1-m1", 7)).unwrap();

    assert_eq!(v.target_lufs, Some(-14.0));
    assert_eq!(v.master.as_ref().unwrap().style, "punch");
    assert!((v.after.lufs.unwrap() + 14.0).abs() < 0.5, "{:?}", v.after);
    assert!((v.before.duration - (src.seconds() - 1.0)).abs() < 0.01);
    assert!(v.preview.ends_with("t1-m1-7.wav") && Path::new(&v.preview).is_file());

    // exporting with the same edits, preset and style writes the same audio as the preview
    let steps = Some(vec![json!({"op": "loop", "when": "loopable"}), json!({"op": "loudnorm"}), json!({"op": "export", "formats": ["wav24"]})]);
    let fin = ops::FinalizeInput { edits: Some(ops_list), loudness: Some(json!("video")), style: Some("punch".into()), steps, ..Default::default() };
    let rec = ops::run_for_take(&take, &cfg(), &Default::default(), &fin).unwrap();
    assert_eq!(rec["master"]["style"], "punch");
    let exported = audio::decode(&dir.join("final").join(rec["files"][0].as_str().unwrap())).unwrap();
    let previewed = audio::decode(Path::new(&v.preview)).unwrap();
    assert_eq!(exported.len(), previewed.len());
    // 16-bit preview vs 24-bit export (of a 24-bit render): equal to 16-bit precision
    assert!(exported.frames.iter().zip(&previewed.frames).all(|(e, p)| (e[0] - p[0]).abs() < 1e-4));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn findings_come_with_fixes_that_clear_them() {
    let dir = temp("fixes");
    let take = fake_take(&dir, "cut_off", json!({}));
    let src = audio::decode(&dir.join("v1.flac")).unwrap();
    let steps_wf = json!({"plain": {"stages": [{"id": "postprocess", "steps": [{"op": "loudnorm"}, {"op": "export"}]}]}});
    let mut take = take;
    take["spec"]["workflow"] = json!("plain");
    let wfs = steps_wf.as_object().unwrap().clone();
    let input = MasterInput { variant: 1, ..Default::default() };
    let preview_dir = dir.join("preview");
    let v = master::master_view(&src, &take, &cfg(), &wfs, &input, (&preview_dir, "t1-m1", 1)).unwrap();
    assert!(v.before.issues.iter().any(|i| i["code"] == "cut_off"), "{:?}", v.before.issues);
    let fix = v.fixes.iter().find(|f| f.code == "cut_off").expect("a fade-out is offered");

    let fixed = MasterInput { variant: 1, ops: fix.ops.clone(), ..Default::default() };
    let v2 = master::master_view(&src, &take, &cfg(), &wfs, &fixed, (&preview_dir, "t1-m1", 2)).unwrap();
    assert!(!v2.after.issues.iter().any(|i| i["code"] == "cut_off"), "{:?}", v2.after.issues);
    assert!(v2.fixes.is_empty());
    assert!(!Path::new(&v.preview).exists(), "the older preview is cleaned up");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app's own config, with the E4 tone presets.
fn app_cfg() -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/defaults/config.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn a_dull_track_is_offered_the_bright_preset_and_it_clears_the_check() {
    // 300 Hz with a faint 5 kHz partial: about 0.7 % of the energy above 4 kHz
    let sr = 48000;
    let frames = (0..12 * sr)
        .map(|i| {
            let t = i as f64 / sr as f64;
            let v = (0.3 * (t * 300.0 * std::f64::consts::TAU).sin() + 0.025 * (t * 5000.0 * std::f64::consts::TAU).sin()) as f32;
            [v, v]
        })
        .collect();
    let src = audio::Audio { sr: sr as u32, frames };
    let dir = temp("dull");
    let mut take = json!({"id": "t1", "title": "Dull", "dir": dir.to_string_lossy(), "spec": {"workflow": "plain"}, "variants": [], "annotations": {}});
    take["spec"]["loopable"] = json!(true); // a steady tone ends at full level: keep cut_off out of this test
    let wfs = json!({"plain": {"stages": [{"id": "postprocess", "steps": [{"op": "loudnorm"}, {"op": "export"}]}]}});
    let wfs = wfs.as_object().unwrap().clone();
    let cfg = app_cfg();
    let input = MasterInput { variant: 1, ..Default::default() };
    let v = master::master_view(&src, &take, &cfg, &wfs, &input, (&dir, "dull", 1)).unwrap();
    let fix = v.fixes.iter().find(|f| f.code == "dull").unwrap_or_else(|| panic!("{:?} / {:?}", v.after.issues, v.fixes));
    let EditOp::Eq(e) = &fix.ops[0] else { panic!("{:?}", fix.ops) };
    assert_eq!(e.preset.as_deref(), Some("bright"));

    let fixed = MasterInput { variant: 1, ops: fix.ops.clone(), ..Default::default() };
    let v2 = master::master_view(&src, &take, &cfg, &wfs, &fixed, (&dir, "dull", 2)).unwrap();
    assert!(!v2.after.issues.iter().any(|i| i["code"] == "dull"), "{:?}", v2.after.issues);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Timing of a 4-minute master preview: `cargo test --release --test master -- --ignored --nocapture`.
#[test]
#[ignore]
fn four_minute_preview_timing() {
    let one = spiky();
    let frames: Vec<[f32; 2]> = (0..12).flat_map(|_| one.frames.iter().copied()).collect();
    let src = audio::Audio { sr: one.sr, frames };
    let dir = temp("timing");
    let take = json!({"id": "t", "dir": dir.to_string_lossy(), "spec": {}, "variants": [], "annotations": {}});
    for style in ["natural", "punch"] {
        let input = MasterInput { variant: 1, ops: vec![], loudness: Some(json!("video")), style: Some(style.into()) };
        let t = std::time::Instant::now();
        master::master_view(&src, &take, &cfg(), &Default::default(), &input, (&dir, "t-m1", 1)).unwrap();
        eprintln!("{style}: {:.2}s for {:.0}s of audio", t.elapsed().as_secs_f64(), src.seconds());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

