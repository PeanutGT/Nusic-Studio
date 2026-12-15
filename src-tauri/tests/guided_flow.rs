//! H3 guided flow. The wizard (src/guidedFlow.ts, src/Guided.tsx) adds no backend logic: it picks a
//! workflow, styles and a loudness preset per purpose, and drives the existing commands. These
//! checks keep its choices pointing at what ships, and show that the path it takes (a mix of
//! named stem tracks with the purpose's master, written by `mix::export`) lands on the preset.

use nusic_studio_lib::studio::mix::{self, ExportInput, Mix, Sources};
use nusic_studio_lib::studio::post::{analyze, audio};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn defaults() -> PathBuf {
    root().join("src-tauri/resources/defaults")
}

fn app_cfg() -> Value {
    serde_json::from_str(&std::fs::read_to_string(defaults().join("config.json")).unwrap()).unwrap()
}

/// One purpose as written in src/guidedFlow.ts.
#[derive(Debug)]
struct Purpose {
    id: String,
    workflow: String,
    loudness: String,
    lufs: f64,
    styles: Vec<String>,
    formats: Vec<String>,
}

fn quoted(s: &str) -> Vec<String> {
    s.split('"').skip(1).step_by(2).map(String::from).collect()
}

/// The text after `key: ` up to the next `,` (or the bracketed list for lists).
fn field<'a>(line: &'a str, key: &str) -> &'a str {
    let at = line.find(&format!("{key}: ")).unwrap_or_else(|| panic!("no {key} in {line}")) + key.len() + 2;
    let rest = &line[at..];
    let end = if rest.starts_with('[') { rest.find(']').unwrap() + 1 } else { rest.find([',', '}']).unwrap() };
    rest[..end].trim()
}

fn purposes() -> Vec<Purpose> {
    let src = std::fs::read_to_string(root().join("src/guidedFlow.ts")).unwrap();
    let start = src.find("// guided-purposes:start").expect("start marker");
    let end = src.find("// guided-purposes:end").expect("end marker");
    src[start..end]
        .lines()
        .filter(|l| l.contains("workflow:"))
        .map(|l| {
            let l = l.trim();
            Purpose {
                id: l[..l.find(':').unwrap()].to_string(),
                workflow: quoted(field(l, "workflow")).remove(0),
                loudness: quoted(field(l, "loudness")).remove(0),
                lufs: field(l, "lufs").parse().unwrap(),
                styles: quoted(field(l, "styles")),
                formats: quoted(field(l, "formats")),
            }
        })
        .collect()
}

#[test]
fn every_purpose_points_at_shipped_defaults() {
    let ps = purposes();
    let ids: Vec<_> = ps.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["game", "video", "study", "song"]);
    let cfg = app_cfg();
    for p in &ps {
        assert!(defaults().join(format!("workflows/{}.json", p.workflow)).is_file(), "{}: no workflow {}", p.id, p.workflow);
        assert!(!p.styles.is_empty());
        for s in &p.styles {
            assert!(defaults().join(format!("styles/{s}.json")).is_file(), "{}: no style {s}", p.id);
        }
        let preset = &cfg["postprocess"]["loudness_presets"][&p.loudness];
        assert_eq!(preset["lufs"].as_f64(), Some(p.lufs), "{}: preset {} is not {} LUFS", p.id, p.loudness, p.lufs);
        assert!(!p.formats.is_empty());
        for f in &p.formats {
            assert!(audio::FORMATS.contains(&f.as_str()), "{}: unknown format {f}", p.id);
        }
    }
    // the E2 presets the plan names: video -14, game -16, background -18
    let target = |id: &str| ps.iter().find(|p| p.id == id).map(|p| (p.loudness.clone(), p.lufs)).unwrap();
    assert_eq!(target("video"), ("video".into(), -14.0));
    assert_eq!(target("game"), ("game".into(), -16.0));
    assert_eq!(target("study"), ("background".into(), -18.0));
}

#[test]
fn export_formats_follow_the_workflow_where_it_has_them() {
    for p in purposes() {
        let wf: Value = serde_json::from_str(&std::fs::read_to_string(defaults().join(format!("workflows/{}.json", p.workflow))).unwrap()).unwrap();
        let wf_formats: Vec<String> = wf["stages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|st| st["steps"].as_array().cloned().unwrap_or_default())
            .filter(|op| op["op"] == "export")
            .flat_map(|op| op["formats"].as_array().cloned().unwrap_or_default())
            .filter_map(|f| f.as_str().map(String::from))
            .collect();
        // `quick` exports flac, a format video sites and editors take less often: song uses wav24 + mp3
        if p.workflow != "quick" {
            assert_eq!(p.formats, wf_formats, "{}", p.id);
        }
    }
}

fn golden(name: &str) -> Arc<audio::Audio> {
    Arc::new(audio::decode(&root().join(format!("golden/v3.7/audio/{name}.flac"))).unwrap())
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nusic-guided-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// What `buildMix` + `withMaster` in src/guidedFlow.ts send: one named track per stem variant.
fn stem_mix(names: &[&str], loudness: Option<&str>, style: &str) -> Mix {
    let tracks: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            json!({"name": n, "gain_db": 0, "pan": 0, "mute": false, "solo": false,
                   "clips": [{"take": "stems", "variant": i + 1, "start": 0, "offset": 0, "length": null, "gain_db": 0, "fade_in": 0, "fade_out": 0}]})
        })
        .collect();
    let master = loudness.map(|l| json!({"loudness": l, "style": style}));
    serde_json::from_value(json!({"id": "", "name": "引導", "tracks": tracks, "master": master})).unwrap()
}

fn export(ws: &Path, m: &Mix, srcs: &Sources, formats: &[&str]) -> Value {
    let m = mix::save(ws, m).unwrap();
    let input = ExportInput { name: Some("引導 測試".into()), formats: Some(formats.iter().map(|f| f.to_string()).collect()), stems: false };
    mix::export(ws, &m, srcs, &app_cfg(), &input).unwrap()
}

#[test]
fn the_exported_mix_lands_on_each_purposes_preset() {
    let ws = temp("presets");
    let stems = ["鼓", "貝斯", "其他", "人聲"];
    let srcs: Sources = ["drums", "clean", "wide_dynamics", "low_volume"]
        .iter()
        .enumerate()
        .map(|(i, n)| (("stems".to_string(), i as i64 + 1), golden(n)))
        .collect();
    let cfg = app_cfg();
    for p in purposes() {
        let ceiling = cfg["postprocess"]["loudness_presets"][&p.loudness]["true_peak_db"].as_f64().unwrap();
        let rec = export(&ws, &stem_mix(&stems, Some(&p.loudness), "punch"), &srcs, &p.formats.iter().map(String::as_str).collect::<Vec<_>>());
        let lufs = rec["lufs"].as_f64().unwrap();
        let tp = rec["true_peak_db"].as_f64().unwrap();
        assert!((lufs - p.lufs).abs() <= 0.5, "{}: {lufs} LUFS for a {} target", p.id, p.lufs);
        assert!(tp <= ceiling + 0.3, "{}: true peak {tp} over {ceiling}", p.id);
        // measure the written file again, independently of what export reports
        let file = Path::new(rec["dir"].as_str().unwrap()).join(rec["files"][0].as_str().unwrap());
        let again = analyze::loudness(&audio::decode(&file).unwrap()).unwrap();
        assert!((again.lufs.unwrap() - p.lufs).abs() <= 0.5, "{}: file measures {:?}", p.id, again.lufs);
        assert_eq!(rec["files"].as_array().unwrap().len(), p.formats.len());
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn a_skipped_master_exports_the_plain_sum() {
    let ws = temp("nomaster");
    let srcs: Sources = [(("t".to_string(), 1), golden("clean"))].into_iter().collect();
    let mut m = stem_mix(&["整首"], None, "punch");
    m.tracks[0].clips[0].take = "t".into();
    let rec = export(&ws, &m, &srcs, &["wav24"]);
    assert!(rec["master"].is_null());
    let plain = analyze::loudness(&golden("clean")).unwrap();
    assert!((rec["lufs"].as_f64().unwrap() - plain.lufs.unwrap()).abs() < 0.2, "the whole variant, unchanged");
    let _ = std::fs::remove_dir_all(&ws);
}
