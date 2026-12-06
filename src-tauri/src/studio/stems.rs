//! Stem separation (milestone E5) with demucs (htdemucs / htdemucs_ft).
//!
//! demucs is an add-on: `install` puts demucs 4.1.0 and the three small packages ACE-Step's
//! environment lacks (julius, lameenc, sphn) into `<engine>/stems/site` with
//! `uv pip install --target --no-deps`, built for ACE-Step's Python. ACE-Step's torch is reused,
//! so the add-on is about 80 MB instead of a second 4 GB PyTorch.
//! `resources/stems_worker.py` runs with ACE-Step's Python and that folder first on PYTHONPATH.
//!
//! A separation makes a new take whose four variants are the stems (drums, bass, other,
//! vocals), so the editor, the mixer and the export work on them like on any take.
//! Measured on an RTX 3050 4 GB laptop (120 s track, htdemucs): 20.7 s on the GPU with about
//! 0.9 GB of VRAM, 52.7 s on the CPU.

use super::edit::{self, EditOp};
use super::json::write_json;
use super::pipeline;
use super::post::audio::{self, Audio};
use crate::setup::exec::{self, Cmd};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What `install` puts in the add-on folder (all `--no-deps`; torch, numpy, einops, pyyaml, tqdm,
/// safetensors and huggingface-hub come from ACE-Step's environment).
pub const PACKAGES: [&str; 4] = ["demucs==4.1.0", "julius==0.2.8", "lameenc==1.9.0", "sphn==0.2.1"];
pub const MODELS: [&str; 2] = ["htdemucs", "htdemucs_ft"];
pub const STEMS: [&str; 4] = ["drums", "bass", "other", "vocals"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Installing,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub state: State,
    pub installed: bool,
    pub phase: String,
    pub pct: f64,
    /// Take being separated, and the take made from it once done.
    pub source: Option<String>,
    pub take_id: Option<String>,
    pub device: Option<String>,
    pub model: Option<String>,
    pub elapsed_s: Option<f64>,
    pub error: Option<String>,
    /// Last lines the installer or worker printed, for the error view.
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StemsInput {
    pub id: String,
    pub variant: i64,
    #[serde(default)]
    pub ops: Vec<EditOp>,
    #[serde(default)]
    pub model: Option<String>,
    /// auto | cuda | cpu
    #[serde(default)]
    pub device: Option<String>,
}

/// Everything a separation needs, gathered by the command.
pub struct Job {
    pub python: Vec<String>,
    pub script: PathBuf,
    pub site: PathBuf,
    pub out_root: PathBuf,
    pub ws: PathBuf,
    pub take: Value,
    pub source: Arc<Audio>,
    pub input: StemsInput,
}

pub fn site_dir(engine_root: &Path) -> PathBuf {
    engine_root.join("stems").join("site")
}

pub fn installed(site: &Path) -> bool {
    site.join("demucs").join("api.py").is_file()
}

#[derive(Clone, Default)]
pub struct Stems {
    status: Arc<Mutex<Status>>,
    cancel: Arc<AtomicBool>,
}

fn push_log(s: &mut Status, line: &str) {
    s.log.push(line.chars().take(400).collect());
    if s.log.len() > 40 {
        s.log.remove(0);
    }
}

impl Stems {
    fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn status(&self, site: &Path) -> Status {
        let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        s.installed = installed(site);
        s
    }

    fn busy(&self) -> bool {
        matches!(self.status.lock().unwrap_or_else(|e| e.into_inner()).state, State::Installing | State::Running)
    }

    pub fn cancel(&self) {
        if self.busy() {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Install the add-on in the background: `uv pip install --python <py> --target <site>`.
    pub fn install(&self, uv: PathBuf, python: PathBuf, site: PathBuf) -> Result<(), String> {
        if self.busy() {
            return Err("stem separation is busy".into());
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.set(|s| *s = Status { state: State::Installing, phase: "installing".into(), ..Default::default() });
        let me = self.clone();
        std::thread::spawn(move || {
            let tmp = site.with_extension("tmp");
            let _ = std::fs::remove_dir_all(&tmp);
            let mut argv = vec![uv.to_string_lossy().into_owned(), "pip".into(), "install".into(), "--python".into()];
            argv.extend([python.to_string_lossy().into_owned(), "--target".into(), tmp.to_string_lossy().into_owned(), "--no-deps".into()]);
            argv.extend(PACKAGES.iter().map(|p| p.to_string()));
            let cmd = Cmd::new(argv, site.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir));
            let r = std::fs::create_dir_all(site.parent().unwrap_or(&site))
                .map_err(|e| e.to_string())
                .and_then(|_| exec::run(&cmd, &me.cancel, &mut |l| me.set(|s| push_log(s, l))))
                .and_then(|_| {
                    let _ = std::fs::remove_dir_all(&site);
                    std::fs::rename(&tmp, &site).map_err(|e| format!("cannot move the add-on into place: {e}"))
                });
            let cancelled = me.cancel.load(Ordering::Relaxed);
            me.set(|s| match r {
                Ok(()) => (s.state, s.phase) = (State::Idle, "installed".into()),
                Err(_) if cancelled => s.state = State::Cancelled,
                Err(e) => (s.state, s.error) = (State::Failed, Some(e)),
            });
            if me.status.lock().map(|s| s.state != State::Idle).unwrap_or(true) {
                let _ = std::fs::remove_dir_all(&tmp);
            }
        });
        Ok(())
    }

    /// Separate in the background; the result is a new take.
    pub fn start(&self, job: Job) -> Result<(), String> {
        if self.busy() {
            return Err("stem separation is busy".into());
        }
        if !installed(&job.site) {
            return Err("the stem separation add-on is not installed".into());
        }
        let model = job.input.model.clone().unwrap_or_else(|| MODELS[0].into());
        if !MODELS.contains(&model.as_str()) {
            return Err(format!("unknown model '{model}'"));
        }
        let device = job.input.device.clone().unwrap_or_else(|| "auto".into());
        if !["auto", "cuda", "cpu"].contains(&device.as_str()) {
            return Err(format!("unknown device '{device}'"));
        }
        self.cancel.store(false, Ordering::Relaxed);
        let source_id = job.input.id.clone();
        self.set(|s| {
            *s = Status { state: State::Running, phase: "preparing".into(), source: Some(source_id), model: Some(model.clone()), ..Default::default() }
        });
        let me = self.clone();
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let r = me.run(&job, &model, &device);
            let cancelled = me.cancel.load(Ordering::Relaxed);
            me.set(|s| {
                s.elapsed_s = Some((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
                match r {
                    Ok(id) => (s.state, s.phase, s.pct, s.take_id) = (State::Done, "done".into(), 1.0, Some(id)),
                    Err(_) if cancelled => s.state = State::Cancelled,
                    Err(e) => (s.state, s.error) = (State::Failed, Some(e)),
                }
            });
        });
        Ok(())
    }

    fn run(&self, job: &Job, model: &str, device: &str) -> Result<String, String> {
        let base = job.take["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("track");
        let title = format!("{base}（分軌）");
        let dir = new_take_dir(&job.out_root, &title)?;
        let fail = |e: String| {
            let _ = pipeline::discard(&job.ws, &dir, &e, None);
            e
        };
        let src = dir.join("source.wav");
        audio::encode(&job.source, &src, "wav24", &Default::default()).map_err(fail)?;
        let tmp = dir.join("stems-tmp");
        let mut argv = job.python.clone();
        argv.push(job.script.to_string_lossy().into_owned());
        argv.extend(["--in".into(), src.to_string_lossy().into_owned(), "--out".into(), tmp.to_string_lossy().into_owned()]);
        argv.extend(["--model".into(), model.into(), "--device".into(), device.into()]);
        let sep = if cfg!(windows) { ";" } else { ":" };
        let pythonpath = match std::env::var("PYTHONPATH") {
            Ok(p) if !p.is_empty() => format!("{}{sep}{p}", job.site.display()),
            _ => job.site.to_string_lossy().into_owned(),
        };
        let cmd = Cmd::new(argv, dir.clone()).env("PYTHONPATH", pythonpath);
        let mut result: Option<Value> = None;
        let mut error: Option<String> = None;
        let ran = exec::run(&cmd, &self.cancel, &mut |line| {
            let ev = line.trim().starts_with('{').then(|| serde_json::from_str::<Value>(line.trim()).ok()).flatten();
            match ev.as_ref().and_then(|e| e["event"].as_str()) {
                Some("phase") => {
                    let e = ev.as_ref().unwrap();
                    let (name, pct) = (e["name"].as_str().unwrap_or("").to_string(), e["pct"].as_f64().unwrap_or(0.0));
                    self.set(|s| (s.phase, s.pct) = (name, pct));
                }
                Some("result") => result = ev.clone(),
                Some("error") => {
                    let e = ev.as_ref().unwrap();
                    error = Some(format!("{}: {}", e["code"].as_str().unwrap_or("error"), e["message"].as_str().unwrap_or("")));
                }
                _ => self.set(|s| push_log(s, line)),
            }
        });
        if let Err(e) = ran {
            return Err(fail(error.unwrap_or(e)));
        }
        let result = result.ok_or_else(|| fail(error.unwrap_or_else(|| "the stem worker gave no result".into())))?;
        let used = result["device"].as_str().unwrap_or(device).to_string();
        self.set(|s| (s.phase, s.pct, s.device) = ("writing".into(), 0.95, Some(used.clone())));
        let take_id = finish_take(job, &dir, &tmp, &title, model, &used, &result).map_err(fail)?;
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(take_id)
    }
}

pub(crate) fn new_take_dir(root: &Path, title: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let base = format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), pipeline::slugify(title, 40));
    let (mut dir, mut n) = (root.join(&base), 2);
    while dir.exists() {
        dir = root.join(format!("{base}-{n}"));
        n += 1;
    }
    std::fs::create_dir(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Stems WAV → FLAC variants, automatic check, `spec.json` and `meta.json`.
fn finish_take(job: &Job, dir: &Path, tmp: &Path, title: &str, model: &str, device: &str, result: &Value) -> Result<String, String> {
    let mut variants = vec![];
    for (i, stem) in STEMS.iter().enumerate() {
        let Some(file) = result["files"][stem].as_str() else { continue };
        let a = audio::decode(&tmp.join(file))?;
        let name = format!("{stem}.flac");
        audio::encode(&a, &dir.join(&name), "flac", &Default::default())?;
        variants.push(json!({"index": i + 1, "file": name, "seed": 0, "sample_rate": a.sr, "stem": stem}));
    }
    if variants.is_empty() {
        return Err("the stem worker wrote no stems".into());
    }
    let mut variants = Value::Array(variants);
    let src = &job.take["spec"];
    let loopable = src.get("loopable").and_then(Value::as_bool).unwrap_or(false);
    let warnings: Vec<String> = super::post::ops::check_variants(dir, &mut variants, loopable).into_iter().collect();
    let mut spec = json!({
        "title": title,
        "caption": src.get("caption").cloned().unwrap_or(Value::Null),
        "duration": (job.source.seconds() * 10.0).round() / 10.0,
        "variants": variants.as_array().map_or(0, Vec::len),
        "task": {"type": "stems", "source": {"take": job.input.id, "variant": job.input.variant, "title": job.take["title"], "edits": job.input.ops.len()},
                 "src_file": "source.wav", "model": model, "device": device},
    });
    for k in ["style", "moods", "bpm", "key", "time_signature", "quality", "workflow", "loopable"] {
        if let Some(v) = src.get(k).filter(|v| !v.is_null()) {
            spec[k] = v.clone();
        }
    }
    write_json(&dir.join("spec.json"), &spec).map_err(|e| e.to_string())?;
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let meta = json!({
        "id": id, "title": title, "spec": spec, "engine": "demucs", "tier": Value::Null,
        "quality": src.get("quality").cloned().unwrap_or(Value::Null), "params": {}, "warnings": warnings,
        "effective": {"model": model, "device": device, "elapsed_s": result["elapsed_s"]},
        "created": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        "elapsed_s": result["elapsed_s"], "variants": variants,
    });
    write_json(&dir.join("meta.json"), &meta).map_err(|e| e.to_string())?;
    Ok(id)
}

/// The variant with its edit list applied: what the editor plays.
pub fn edited_source(cache: &edit::Cache, path: &Path, ops: &[EditOp]) -> Result<Arc<Audio>, String> {
    let a = cache.decode(path)?;
    if ops.is_empty() { Ok(a) } else { Ok(Arc::new(edit::render(&a, ops)?)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn python() -> Option<String> {
        crate::engine::python::find_on_path("python3").or_else(|| crate::engine::python::find_on_path("python")).map(|p| p.to_string_lossy().into_owned())
    }

    /// A fake worker: writes four float WAVs (via the encoder under test) and reports them.
    fn fake_site(root: &Path) -> (PathBuf, PathBuf) {
        let site = root.join("site");
        std::fs::create_dir_all(site.join("demucs")).unwrap();
        std::fs::write(site.join("demucs").join("api.py"), "").unwrap();
        let script = root.join("fake_stems.py");
        std::fs::write(
            &script,
            r#"
import argparse, json, struct, wave, os, sys
ap = argparse.ArgumentParser(); ap.add_argument("--in", dest="src"); ap.add_argument("--out"); ap.add_argument("--model"); ap.add_argument("--device")
a = ap.parse_args()
assert os.environ["PYTHONPATH"].split(os.pathsep)[0].endswith("site"), os.environ["PYTHONPATH"]
if a.model == "htdemucs_ft":
    print(json.dumps({"event": "error", "code": "oom", "message": "CUDA out of memory"})); sys.exit(1)
os.makedirs(a.out, exist_ok=True)
print(json.dumps({"event": "phase", "name": "separating", "pct": 0.5}), flush=True)
files = {}
for i, s in enumerate(["drums", "bass", "other", "vocals"]):
    with wave.open(os.path.join(a.out, s + ".wav"), "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
        w.writeframes(struct.pack("<h", 3000 * (i + 1)) * 2 * 48000 * 2)
    files[s] = s + ".wav"
print(json.dumps({"event": "result", "files": files, "device": "cpu", "model": a.model, "samplerate": 48000, "elapsed_s": 0.1}))
"#,
        )
        .unwrap();
        (site, script)
    }

    fn wait(st: &Stems, site: &Path) -> Status {
        for _ in 0..200 {
            let s = st.status(site);
            if !matches!(s.state, State::Running | State::Installing) {
                return s;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("stems job did not finish");
    }

    #[test]
    fn a_separation_makes_a_take_with_one_variant_per_stem() {
        let Some(py) = python() else { return };
        let root = std::env::temp_dir().join(format!("nusic-stems-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (site, script) = fake_site(&root);
        let take = json!({"title": "Rain", "spec": {"caption": "lofi", "bpm": 80, "key": "A minor", "quality": "balanced"}});
        let job = |model: &str| Job {
            python: vec![py.clone()],
            script: script.clone(),
            site: site.clone(),
            out_root: root.join("output"),
            ws: root.clone(),
            take: take.clone(),
            source: Arc::new(Audio { sr: 48_000, frames: vec![[0.1, 0.1]; 96_000] }),
            input: StemsInput { id: "rain".into(), variant: 2, ops: vec![], model: Some(model.into()), device: None },
        };
        let st = Stems::default();
        st.start(job("htdemucs")).unwrap();
        let s = wait(&st, &site);
        assert_eq!(s.state, State::Done, "{s:?}");
        let id = s.take_id.unwrap();
        let dir = root.join("output").join(&id);
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
        assert_eq!(meta["title"], "Rain（分軌）");
        let files: Vec<&str> = meta["variants"].as_array().unwrap().iter().map(|v| v["file"].as_str().unwrap()).collect();
        assert_eq!(files, ["drums.flac", "bass.flac", "other.flac", "vocals.flac"]);
        assert_eq!(meta["variants"][1]["stem"], "bass");
        assert!(meta["variants"][0].get("qc").is_some(), "stems get the automatic check");
        assert_eq!((meta["spec"]["task"]["type"].as_str(), meta["spec"]["bpm"].as_i64()), (Some("stems"), Some(80)));
        assert!(dir.join("source.wav").is_file() && !dir.join("stems-tmp").exists());
        assert_eq!(audio::decode(&dir.join("bass.flac")).unwrap().len(), 96_000);

        // a worker error fails the job and moves the folder to trash
        st.start(job("htdemucs_ft")).unwrap();
        let s = wait(&st, &site);
        assert_eq!(s.state, State::Failed);
        assert!(s.error.unwrap().contains("oom"));
        assert_eq!(std::fs::read_dir(root.join("output")).unwrap().count(), 1, "only the good take is left");
        assert!(root.join("trash").is_dir());

        assert!(st.start(job("nope")).is_err());
        std::fs::remove_file(site.join("demucs").join("api.py")).unwrap();
        assert!(st.start(job("htdemucs")).is_err(), "not installed");
        let _ = std::fs::remove_dir_all(&root);
    }
}
