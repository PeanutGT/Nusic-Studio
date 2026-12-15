//! Python add-ons that run with ACE-Step's own Python (E5 stem separation, E7 transcription).
//!
//! An add-on is a folder of packages installed with `uv pip install --python <ACE-Step's Python>
//! --target <folder> --no-deps`, so ACE-Step's torch is reused instead of a second 4 GB PyTorch.
//! Its worker script runs with that Python and the folder first on PYTHONPATH, and talks back with
//! one JSON object per stdout line: `phase {name, pct}`, `result {...}` or `error {code, message}`.
//! `Runner` holds the status the UI polls and the cancel flag, and runs one job at a time.

use crate::setup::exec::{self, Cmd};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
    /// Take being worked on, and the take made from it once done.
    pub source: Option<String>,
    pub take_id: Option<String>,
    /// Mix made from the result (E7 transcription).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mix_id: Option<String>,
    pub device: Option<String>,
    pub model: Option<String>,
    pub elapsed_s: Option<f64>,
    pub error: Option<String>,
    /// Last lines the installer or worker printed, for the error view.
    pub log: Vec<String>,
    /// Optional parts of the add-on that are installed (E7: "transkun").
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// What the job measured, for the UI (E7: per-stem note counts and ranges).
    #[serde(skip_serializing_if = "Value::is_null")]
    pub report: Value,
}

#[derive(Clone, Default)]
pub struct Runner {
    status: Arc<Mutex<Status>>,
    cancel: Arc<AtomicBool>,
}

fn push_log(s: &mut Status, line: &str) {
    s.log.push(line.chars().take(400).collect());
    if s.log.len() > 40 {
        s.log.remove(0);
    }
}

/// `site` first on PYTHONPATH, before anything the user had there.
pub fn pythonpath(site: &Path) -> String {
    let sep = if cfg!(windows) { ";" } else { ":" };
    match std::env::var("PYTHONPATH") {
        Ok(p) if !p.is_empty() => format!("{}{sep}{p}", site.display()),
        _ => site.to_string_lossy().into_owned(),
    }
}

impl Runner {
    pub fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn status(&self, installed: bool) -> Status {
        let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        s.installed = installed;
        s
    }

    pub fn busy(&self) -> bool {
        matches!(self.status.lock().unwrap_or_else(|e| e.into_inner()).state, State::Installing | State::Running)
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        if self.busy() {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Install `packages` into `site` in the background (into `<site>.tmp` first, then moved into
    /// place, so a failed or cancelled install leaves no half folder). `what` names the add-on in
    /// the busy error.
    pub fn install(&self, what: &str, uv: PathBuf, python: PathBuf, site: PathBuf, packages: Vec<String>) -> Result<(), String> {
        if self.busy() {
            return Err(format!("{what} is busy"));
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.set(|s| *s = Status { state: State::Installing, phase: "installing".into(), ..Default::default() });
        let me = self.clone();
        std::thread::spawn(move || {
            let tmp = site.with_extension("tmp");
            let _ = std::fs::remove_dir_all(&tmp);
            let mut argv = vec![uv.to_string_lossy().into_owned(), "pip".into(), "install".into(), "--python".into()];
            argv.extend([python.to_string_lossy().into_owned(), "--target".into(), tmp.to_string_lossy().into_owned(), "--no-deps".into()]);
            argv.extend(packages);
            let cmd = Cmd::new(argv, site.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir));
            let r = std::fs::create_dir_all(site.parent().unwrap_or(&site))
                .map_err(|e| e.to_string())
                .and_then(|_| exec::run(&cmd, &me.cancel, &mut |l| me.set(|s| push_log(s, l))))
                .and_then(|_| {
                    let _ = std::fs::remove_dir_all(&site);
                    std::fs::rename(&tmp, &site).map_err(|e| format!("cannot move the add-on into place: {e}"))
                });
            let cancelled = me.cancelled();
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

    /// Mark a job as running and run `work` in the background; its `Ok` is the made take's id.
    /// Before it returns, `work` may fill in more of the status (device, mix id, report).
    pub fn spawn(&self, what: &str, source: String, model: String, work: impl FnOnce(&Runner) -> Result<String, String> + Send + 'static) -> Result<(), String> {
        if self.busy() {
            return Err(format!("{what} is busy"));
        }
        let me = self.clone();
        me.begin(source, model);
        std::thread::spawn(move || {
            let _ = me.finish_job(std::time::Instant::now(), work);
        });
        Ok(())
    }

    /// Run `work` as one job on this thread (E6g runs its own list of jobs one after another).
    /// The status shows it as running, then done / failed / cancelled; returns what `work` did.
    pub fn run_job(&self, source: String, model: String, work: impl FnOnce(&Runner) -> Result<String, String>) -> Result<String, String> {
        self.begin(source, model);
        self.finish_job(std::time::Instant::now(), work)
    }

    fn begin(&self, source: String, model: String) {
        self.cancel.store(false, Ordering::Relaxed);
        self.set(|s| *s = Status { state: State::Running, phase: "preparing".into(), source: Some(source), model: Some(model), ..Default::default() });
    }

    fn finish_job(&self, t0: std::time::Instant, work: impl FnOnce(&Runner) -> Result<String, String>) -> Result<String, String> {
        let r = work(self);
        let cancelled = self.cancelled();
        self.set(|s| {
            s.elapsed_s = Some((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
            match &r {
                Ok(id) => (s.state, s.phase, s.pct, s.take_id) = (State::Done, "done".into(), 1.0, Some(id.clone())),
                Err(_) if cancelled => s.state = State::Cancelled,
                Err(e) => (s.state, s.error) = (State::Failed, Some(e.clone())),
            }
        });
        if cancelled && r.is_err() { Err("cancelled".into()) } else { r }
    }

    /// Run a worker, following its phase events; returns its `result` event.
    pub fn run_worker(&self, cmd: &Cmd) -> Result<Value, String> {
        let mut result: Option<Value> = None;
        let mut error: Option<String> = None;
        let ran = exec::run(cmd, &self.cancel, &mut |line| {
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
            return Err(error.unwrap_or(e));
        }
        result.ok_or_else(|| error.unwrap_or_else(|| "the worker gave no result".into()))
    }
}
