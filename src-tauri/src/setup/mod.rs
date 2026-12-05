//! First-run setup: get uv, the ACE-Step source, its Python environment and the models,
//! then check that PyTorch sees the GPU.
//!
//! Every step looks at what is already on disk first, so a re-run after a failure, a cancel or
//! a closed window carries on where it stopped (downloads resume from their `.part` files,
//! `uv sync` and the model downloader skip what they already have).
//! The same steps also finish an ACE-Step folder the person already has (missing env or models).

pub mod archive;
pub mod download;
pub mod exec;

use crate::engine::{EngineError, gpu, python};
use exec::Cmd;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// ACE-Step 1.5 commit the worker was written against (main as of 2026-08-29).
pub const ACE_REF: &str = "ca1e85fe9430179831e6bc6be790c332190a3866";
pub const UV_VERSION: &str = "0.13.13";
/// Space a fresh install needs: PyTorch + deps (~7 GB), uv's cache, models (~10 GB).
pub const NEED_DISK_GB: f64 = 25.0;
/// Parts shipped by ACE-Step's main download (everything else is a separate `--model` download).
const MAIN_MODEL_PARTS: [&str; 4] = ["acestep-v15-turbo", "acestep-5Hz-lm-1.7B", "vae", "Qwen3-Embedding-0.6B"];
const MODELS_MARKER: &str = ".nusic-models.json";
const SYNC_MARKER: &str = ".nusic-sync-ok";
const LOG_LINES: usize = 400;

pub fn ace_zip_url() -> String {
    format!("https://github.com/ACE-Step/ACE-Step-1.5/archive/{ACE_REF}.zip")
}

pub fn uv_zip_url() -> String {
    format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/uv-x86_64-pc-windows-msvc.zip")
}

/// Where the app keeps what it installs: `<root>/uv/`, `<root>/downloads/`, `<root>/ACE-Step-1.5/`.
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn uv_dir(&self) -> PathBuf {
        self.root.join("uv")
    }
    pub fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }
    pub fn default_ace_dir(&self) -> PathBuf {
        self.root.join("ACE-Step-1.5")
    }
    fn bundled_uv(&self) -> PathBuf {
        self.uv_dir().join(if cfg!(windows) { "uv.exe" } else { "uv" })
    }
}

/// Side effects the steps need, so tests can run the whole flow without a network or Python.
pub trait Host: Send + Sync {
    fn download(&self, url: &str, dest: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String>;
    fn run(&self, cmd: &Cmd, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<(), String>;
    fn uv_on_path(&self) -> Option<PathBuf>;
}

pub struct RealHost;

impl Host for RealHost {
    fn download(&self, url: &str, dest: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
        download::download(url, dest, cancel, progress)
    }
    fn run(&self, cmd: &Cmd, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<(), String> {
        exec::run(cmd, cancel, on_line)
    }
    fn uv_on_path(&self) -> Option<PathBuf> {
        python::find_on_path("uv")
    }
}

// ---------------------------------------------------------------- inspecting folders

/// What an ACE-Step folder already has.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FolderInfo {
    pub dir: String,
    pub exists: bool,
    /// Holds anything at all (a fresh install needs an empty or new folder).
    pub has_files: bool,
    /// Has `acestep/` and `pyproject.toml`.
    pub is_ace: bool,
    /// Has its own Python (`.venv` or `python_embedded`).
    pub has_python: bool,
    pub installed_models: Vec<String>,
    pub missing_models: Vec<String>,
    pub disk_free_gb: Option<f64>,
}

/// Checkpoints the tier needs (port of v3.7 `engine.needed_models`).
pub fn needed_models(cfg: &Value, tier: &str) -> Vec<String> {
    let t = &cfg["hardware"]["tiers"][tier];
    let mut need: Vec<String> = Vec::new();
    for m in [t["dit_model"].as_str(), Some("vae"), Some("Qwen3-Embedding-0.6B"), t["lm_model"].as_str()].into_iter().flatten() {
        if !need.iter().any(|n| n == m) {
            need.push(m.to_string());
        }
    }
    need
}

fn installed_models(ckpt: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(ckpt)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    v.sort();
    v
}

pub fn inspect(dir: &Path, ckpt: &Path, needed: &[String]) -> FolderInfo {
    let installed = installed_models(ckpt);
    FolderInfo {
        dir: dir.to_string_lossy().into_owned(),
        exists: dir.is_dir(),
        has_files: fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()),
        is_ace: dir.join("acestep").is_dir() && dir.join("pyproject.toml").is_file(),
        has_python: python::find_ace_python_with(dir, None).is_some(),
        missing_models: needed.iter().filter(|m| !installed.contains(m)).cloned().collect(),
        installed_models: installed,
        disk_free_gb: disk_free_gb(dir),
    }
}

/// Free space on the drive that holds `path` (or its nearest existing parent). Windows only.
pub fn disk_free_gb(path: &Path) -> Option<f64> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    free_bytes(p).map(|b| (b as f64 / 1024f64.powi(3) * 10.0).round() / 10.0)
}

#[cfg(windows)]
fn free_bytes(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: valid NUL-terminated path; out-pointers are optional and point to a live u64.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn free_bytes(_: &Path) -> Option<u64> {
    None
}

/// ACE-Step folders in the usual places (the v3.7 setup script cloned into `%USERPROFILE%\ACE-Step-1.5`).
pub fn find_existing(layout: &Layout) -> Vec<String> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    let mut spots = vec![layout.default_ace_dir()];
    if let Some(h) = home {
        spots.push(h.join("ACE-Step-1.5"));
    }
    spots.push(PathBuf::from("C:/ACE-Step-1.5"));
    spots
        .into_iter()
        .filter(|d| d.join("acestep").is_dir() && d.join("pyproject.toml").is_file())
        .map(|d| d.to_string_lossy().into_owned())
        .collect()
}

pub fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

// ---------------------------------------------------------------- the run

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepId {
    Uv,
    Source,
    Env,
    Models,
    Verify,
}

const STEPS: [StepId; 5] = [StepId::Uv, StepId::Source, StepId::Env, StepId::Models, StepId::Verify];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepView {
    pub id: StepId,
    pub state: StepState,
    /// Latest output line or a short status (technical text, shown small).
    pub detail: String,
    pub bytes: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VerifyInfo {
    pub torch: String,
    pub cuda: bool,
    pub device: Option<String>,
    pub vram_gb: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupView {
    pub running: bool,
    /// Every step done or skipped.
    pub ok: bool,
    pub ace_dir: String,
    pub steps: Vec<StepView>,
    pub error: Option<EngineError>,
    pub verify: Option<VerifyInfo>,
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Download ACE-Step into `ace_dir` if it is not there yet.
    Install,
    /// Use a folder the person already has; only add what it lacks.
    Existing,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SetupRequest {
    pub mode: Mode,
    pub ace_dir: String,
    pub workspace_dir: String,
    /// `auto`, `huggingface` or `modelscope` (ACE-Step's `ACESTEP_DOWNLOAD_SOURCE`).
    #[serde(default = "auto")]
    pub download_source: String,
}

fn auto() -> String {
    "auto".into()
}

/// Everything one run needs besides the request.
pub struct Job {
    pub request: SetupRequest,
    pub layout: Layout,
    pub ckpt_dir: PathBuf,
    pub needed: Vec<String>,
    /// Called once every step has succeeded (the app saves the folders into its settings).
    pub on_success: Box<dyn FnOnce(&SetupRequest) -> Result<(), String> + Send>,
}

type Notify = dyn Fn(SetupView) + Send + Sync;

#[derive(Clone)]
pub struct Setup {
    view: Arc<Mutex<(SetupView, VecDeque<String>)>>,
    cancel: Arc<AtomicBool>,
    host: Arc<dyn Host>,
    notify: Arc<Notify>,
}

fn fail(code: &str, message: impl Into<String>) -> EngineError {
    EngineError::new(code, message, "")
}

impl Setup {
    pub fn new(host: Arc<dyn Host>, notify: impl Fn(SetupView) + Send + Sync + 'static) -> Self {
        let view = SetupView { running: false, ok: false, ace_dir: String::new(), steps: fresh_steps(), error: None, verify: None, log: Vec::new() };
        Self { view: Arc::new(Mutex::new((view, VecDeque::new()))), cancel: Arc::default(), host, notify: Arc::new(notify) }
    }

    fn lock(&self) -> MutexGuard<'_, (SetupView, VecDeque<String>)> {
        self.view.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn view(&self) -> SetupView {
        let g = self.lock();
        let mut v = g.0.clone();
        v.log = g.1.iter().cloned().collect();
        v
    }

    fn update(&self, f: impl FnOnce(&mut SetupView)) {
        f(&mut self.lock().0);
        (self.notify)(self.view());
    }

    fn step(&self, id: StepId, f: impl FnOnce(&mut StepView)) {
        self.update(|v| {
            if let Some(s) = v.steps.iter_mut().find(|s| s.id == id) {
                f(s)
            }
        });
    }

    fn log(&self, line: &str) {
        let mut g = self.lock();
        if g.1.len() >= LOG_LINES {
            g.1.pop_front();
        }
        g.1.push_back(line.to_string());
    }

    /// Start a run on a background thread. Fails with `busy` while one is running.
    pub fn start(&self, job: Job) -> Result<(), EngineError> {
        {
            let mut g = self.lock();
            if g.0.running {
                return Err(fail("busy", "setup is already running"));
            }
            g.0 = SetupView { running: true, ok: false, ace_dir: job.request.ace_dir.clone(), steps: fresh_steps(), error: None, verify: None, log: Vec::new() };
            g.1.clear();
        }
        self.cancel.store(false, Ordering::Relaxed);
        (self.notify)(self.view());
        let me = self.clone();
        std::thread::spawn(move || me.run(job));
        Ok(())
    }

    /// Stop the running step. Downloads keep their partial files; a re-run resumes.
    pub fn cancel(&self) -> bool {
        let running = self.lock().0.running;
        if running {
            self.cancel.store(true, Ordering::Relaxed);
        }
        running
    }

    /// Run synchronously (the thread body; tests call it directly).
    pub fn run(&self, job: Job) {
        let Job { request, layout, ckpt_dir, needed, on_success } = job;
        let result = self.run_steps(&request, &layout, &ckpt_dir, &needed).and_then(|_| on_success(&request).map_err(|e| fail("settings_save", e)));
        let cancelled = self.cancel.load(Ordering::Relaxed);
        self.update(|v| {
            v.running = false;
            v.ok = result.is_ok();
            if let Err(e) = result {
                for s in v.steps.iter_mut().filter(|s| s.state == StepState::Running) {
                    s.state = StepState::Failed;
                }
                v.error = Some(if cancelled { fail("cancelled", "cancelled") } else { e });
            }
        });
    }

    fn run_steps(&self, req: &SetupRequest, layout: &Layout, ckpt: &Path, needed: &[String]) -> Result<(), EngineError> {
        let ace = PathBuf::from(req.ace_dir.trim());
        if req.ace_dir.trim().is_empty() {
            return Err(fail("ace_dir_unset", "no ACE-Step folder given"));
        }
        let info = inspect(&ace, ckpt, needed);
        if req.mode == Mode::Existing && !info.is_ace {
            return Err(fail("not_ace_dir", format!("not an ACE-Step folder: {}", ace.display())));
        }
        // An existing folder with its own Python keeps its environment untouched.
        let need_sync = match req.mode {
            Mode::Existing => !info.has_python,
            Mode::Install => !(info.has_python && ace.join(".venv").join(SYNC_MARKER).is_file()),
        };
        for id in STEPS {
            self.step(id, |s| s.state = StepState::Running);
            let outcome = match id {
                StepId::Uv => self.step_uv(layout, need_sync),
                StepId::Source => self.step_source(layout, &ace, info.is_ace),
                StepId::Env => self.step_env(layout, &ace, need_sync),
                StepId::Models => self.step_models(layout, &ace, ckpt, needed, &req.download_source),
                StepId::Verify => self.step_verify(layout, &ace),
            };
            if self.cancel.load(Ordering::Relaxed) {
                return Err(fail("cancelled", "cancelled"));
            }
            match outcome {
                Ok(skipped) => self.step(id, |s| s.state = if skipped { StepState::Skipped } else { StepState::Done }),
                Err(e) => {
                    self.step(id, |s| s.state = StepState::Failed);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    fn detail(&self, id: StepId, text: &str) {
        self.log(text);
        self.step(id, |s| s.detail = text.chars().take(200).collect());
    }

    /// Download with throttled progress events.
    fn fetch(&self, id: StepId, url: &str, dest: &Path) -> Result<(), String> {
        self.detail(id, &format!("GET {url}"));
        let mut last = Instant::now() - Duration::from_secs(1);
        let r = self.host.download(url, dest, &self.cancel, &mut |done, total| {
            if last.elapsed() >= Duration::from_millis(250) || Some(done) == total {
                last = Instant::now();
                self.step(id, |s| {
                    s.bytes = Some(done);
                    s.total = total;
                });
            }
        });
        if let Err(e) = &r {
            self.log(e);
        }
        r
    }

    /// Run a command, streaming its output into the step detail and the log.
    fn exec(&self, id: StepId, cmd: &Cmd) -> Result<(), String> {
        self.log(&format!("> {} {}", cmd.program, cmd.args.join(" ")));
        let mut last = Instant::now() - Duration::from_secs(1);
        let r = self.host.run(cmd, &self.cancel, &mut |line| {
            self.log(line);
            if last.elapsed() >= Duration::from_millis(200) {
                last = Instant::now();
                self.step(id, |s| s.detail = line.chars().take(200).collect());
            }
        });
        if let Err(e) = &r {
            self.log(e);
        }
        r
    }

    fn find_uv(&self, layout: &Layout) -> Option<PathBuf> {
        let bundled = layout.bundled_uv();
        if bundled.is_file() { Some(bundled) } else { self.host.uv_on_path() }
    }

    /// `Ok(true)` = skipped.
    fn step_uv(&self, layout: &Layout, need_sync: bool) -> Result<bool, EngineError> {
        if !need_sync || self.find_uv(layout).is_some() {
            return Ok(true);
        }
        if !cfg!(windows) {
            return Err(fail("uv_missing", "install uv (https://docs.astral.sh/uv/) and put it on PATH"));
        }
        let zip = layout.downloads().join(format!("uv-{UV_VERSION}.zip"));
        self.fetch(StepId::Uv, &uv_zip_url(), &zip).map_err(|e| fail("uv_download", e))?;
        archive::extract(&zip, &layout.uv_dir()).map_err(|e| fail("uv_download", e))?;
        let _ = fs::remove_file(&zip);
        Ok(false)
    }

    fn step_source(&self, layout: &Layout, ace: &Path, is_ace: bool) -> Result<bool, EngineError> {
        if is_ace {
            return Ok(true);
        }
        if fs::read_dir(ace).is_ok_and(|mut d| d.next().is_some()) {
            return Err(fail("dir_not_empty", format!("folder is not empty and is not ACE-Step: {}", ace.display())));
        }
        let zip = layout.downloads().join(format!("ACE-Step-1.5-{}.zip", &ACE_REF[..12]));
        self.fetch(StepId::Source, &ace_zip_url(), &zip).map_err(|e| fail("source_download", e))?;
        // Unpack beside the target and rename, so a half-unpacked tree never looks like ACE-Step.
        let staging = ace.with_file_name(format!("{}.partial", ace.file_name().unwrap_or_default().to_string_lossy()));
        let _ = fs::remove_dir_all(&staging);
        self.detail(StepId::Source, "unzip");
        archive::extract(&zip, &staging).map_err(|e| fail("source_download", e))?;
        let _ = fs::remove_dir(ace); // empty folder from an earlier attempt or chosen by the person
        fs::rename(&staging, ace).map_err(|e| fail("source_download", format!("cannot move into {}: {e}", ace.display())))?;
        let _ = fs::remove_file(&zip);
        Ok(false)
    }

    fn step_env(&self, layout: &Layout, ace: &Path, need_sync: bool) -> Result<bool, EngineError> {
        if !need_sync {
            return Ok(true);
        }
        let uv = self.find_uv(layout).ok_or_else(|| fail("uv_missing", "uv was not found"))?;
        let cmd = Cmd::new(vec![uv.to_string_lossy().into_owned(), "sync".into()], ace.to_path_buf())
            // A uv-managed Python 3.11/3.12 regardless of what else is installed.
            .env("UV_PYTHON_PREFERENCE", "only-managed")
            .env("UV_NO_PROGRESS", "1");
        self.exec(StepId::Env, &cmd).map_err(|e| fail("sync_failed", e))?;
        let _ = fs::write(ace.join(".venv").join(SYNC_MARKER), "");
        Ok(false)
    }

    fn python(&self, layout: &Layout, ace: &Path) -> Result<Vec<String>, EngineError> {
        python::find_ace_python_with(ace, self.find_uv(layout)).ok_or_else(|| fail("no_python", "cannot find ACE-Step's Python"))
    }

    fn step_models(&self, layout: &Layout, ace: &Path, ckpt: &Path, needed: &[String], source: &str) -> Result<bool, EngineError> {
        let marker: Vec<String> = fs::read_to_string(ckpt.join(MODELS_MARKER)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let installed = installed_models(ckpt);
        if needed.iter().all(|m| marker.contains(m) && installed.contains(m)) {
            return Ok(true);
        }
        let py = self.python(layout, ace)?;
        // The main download first (it also brings the VAE and text encoder), then any extra model.
        let mut runs: Vec<Vec<String>> = vec![vec![]];
        for m in needed.iter().filter(|m| !MAIN_MODEL_PARTS.contains(&m.as_str())) {
            runs.push(vec!["--model".into(), m.clone(), "--skip-main".into()]);
        }
        let start = dir_size(ckpt);
        let watching = Arc::new(AtomicBool::new(true));
        let watcher = {
            let (me, ckpt, watching) = (self.clone(), ckpt.to_path_buf(), watching.clone());
            std::thread::spawn(move || {
                while watching.load(Ordering::Relaxed) {
                    let now = dir_size(&ckpt);
                    me.step(StepId::Models, |s| s.bytes = Some(now.saturating_sub(start)));
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
        };
        let mut result = Ok(());
        for extra in runs {
            let mut cmd = Cmd::new(py.clone(), ace.to_path_buf()).arg("-m").arg("acestep.model_downloader");
            for a in extra {
                cmd = cmd.arg(a);
            }
            if ckpt != ace.join("checkpoints") {
                cmd = cmd.arg("--dir").arg(ckpt.to_string_lossy());
            }
            if source != "auto" {
                cmd = cmd.env("ACESTEP_DOWNLOAD_SOURCE", source);
            }
            result = self.exec(StepId::Models, &cmd);
            if result.is_err() {
                break;
            }
        }
        watching.store(false, Ordering::Relaxed);
        let _ = watcher.join();
        result.map_err(|e| fail("models_failed", e))?;
        let missing: Vec<&String> = { let now = installed_models(ckpt); needed.iter().filter(|m| !now.contains(m)).collect() };
        if !missing.is_empty() {
            return Err(fail("models_failed", format!("still missing after download: {}", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))));
        }
        let _ = fs::write(ckpt.join(MODELS_MARKER), serde_json::to_string(needed).unwrap_or_default());
        Ok(false)
    }

    fn step_verify(&self, layout: &Layout, ace: &Path) -> Result<bool, EngineError> {
        let py = self.python(layout, ace)?;
        let cmd = Cmd::new(py, ace.to_path_buf()).arg("-c").arg(VERIFY_SCRIPT);
        let mut found = None;
        self.log(&format!("> {} -c <cuda check>", cmd.program));
        let r = self.host.run(&cmd, &self.cancel, &mut |line| {
            self.log(line);
            if let Some(json) = line.strip_prefix(VERIFY_PREFIX) {
                found = serde_json::from_str::<Value>(json).ok();
            }
        });
        r.map_err(|e| fail("verify_failed", e))?;
        let v = found.ok_or_else(|| fail("verify_failed", "the check printed no result"))?;
        let info = VerifyInfo {
            torch: v["torch"].as_str().unwrap_or("").to_string(),
            cuda: v["cuda"].as_bool().unwrap_or(false),
            device: v["device"].as_str().map(str::to_string),
            vram_gb: v["vram_gb"].as_f64(),
        };
        let cuda = info.cuda;
        self.update(|view| view.verify = Some(info));
        if !cuda {
            return Err(fail("no_cuda", "PyTorch cannot use the NVIDIA GPU (torch.cuda.is_available() is False)"));
        }
        Ok(false)
    }
}

const VERIFY_PREFIX: &str = "NUSIC_VERIFY ";
const VERIFY_SCRIPT: &str = "import json, torch\n\
info = {'torch': torch.__version__, 'cuda': bool(torch.cuda.is_available())}\n\
if info['cuda']:\n    p = torch.cuda.get_device_properties(0); info['device'] = p.name; info['vram_gb'] = round(p.total_memory / 2**30, 2)\n\
import acestep\n\
print('NUSIC_VERIFY ' + json.dumps(info), flush=True)\n";

fn fresh_steps() -> Vec<StepView> {
    STEPS.iter().map(|&id| StepView { id, state: StepState::Pending, detail: String::new(), bytes: None, total: None }).collect()
}

/// Facts for the wizard's first page.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub gpu: Option<gpu::GpuInfo>,
    pub default_ace_dir: String,
    pub found: Vec<String>,
    pub need_disk_gb: f64,
    pub ace_ref: String,
}

pub fn check(layout: &Layout) -> Check {
    Check {
        gpu: gpu::query(),
        default_ace_dir: layout.default_ace_dir().to_string_lossy().into_owned(),
        found: find_existing(layout),
        need_disk_gb: NEED_DISK_GB,
        ace_ref: ACE_REF[..12].to_string(),
    }
}

#[cfg(test)]
mod tests;
