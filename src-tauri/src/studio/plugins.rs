//! Third-party plugins from the app's side (E6f): a client for the plugin-host process
//! ([`crate::plugin_host`]), the effect chains saved in edit lists and mixes, and a cache of
//! rendered results so moving a clip on another track does not re-run every plugin.
//!
//! The host is started on first use and again after it dies. A crash during a scan restarts the
//! scan without the file that crashed it; a crash or hang during a render fails that render
//! with the host's last words.

use super::post::audio::Audio;
use crate::plugin_host::proto::{self, Envelope, Reply, Request, Slot, MARK};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

pub use crate::plugin_host::proto::{Format, PluginInfo};

/// Plugins per chain.
pub const MAX_CHAIN: usize = 8;
/// A saved plugin state larger than this (base64) is refused.
pub const MAX_STATE: usize = 16 << 20;
/// Rendered chains kept in memory.
const CACHE: usize = 12;
/// Restarts of one scan after crashes.
const SCAN_RETRIES: usize = 12;

pub fn validate(chain: &[Slot]) -> Result<(), String> {
    if chain.len() > MAX_CHAIN {
        return Err(format!("too many plugins ({}, at most {MAX_CHAIN})", chain.len()));
    }
    for s in chain {
        if s.path.trim().is_empty() || s.id.trim().is_empty() {
            return Err("a plugin slot has no file or id".into());
        }
        if s.state.as_ref().is_some_and(|st| st.len() > MAX_STATE) {
            return Err(format!("{}: saved state is too large", s.name));
        }
    }
    Ok(())
}

pub fn is_active(chain: &[Slot]) -> bool {
    chain.iter().any(|s| !s.bypass)
}

#[derive(Debug, Clone)]
pub struct HostError {
    pub message: String,
    /// The host process ended while answering.
    pub crashed: bool,
    /// The last progress event before the end (e.g. the file being scanned).
    pub last: Option<Value>,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Reply>>>>,
    alive: Arc<AtomicBool>,
    tail: Arc<Mutex<VecDeque<String>>>,
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ScanResult {
    pub plugins: Vec<PluginInfo>,
    /// Files that failed or crashed the host, with the reason.
    pub failed: Vec<Value>,
}

type Listener = Box<dyn Fn(&str, &Value) + Send + Sync>;

pub struct PluginHost {
    cmd: Vec<OsString>,
    io_dir: PathBuf,
    proc: Mutex<Option<Proc>>,
    next: AtomicU64,
    listener: Arc<Mutex<Option<Listener>>>,
    cache: Mutex<VecDeque<(u64, Arc<Audio>)>>,
    /// Serializes renders and scans: the host answers one request at a time anyway.
    busy: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

static GLOBAL: OnceLock<Arc<PluginHost>> = OnceLock::new();

/// The app's host (set once at start-up); edit lists and mixes render through it.
pub fn set_global(h: Arc<PluginHost>) {
    let _ = GLOBAL.set(h);
}

pub fn global() -> Result<Arc<PluginHost>, String> {
    GLOBAL.get().cloned().ok_or_else(|| "the plugin host is not available".to_string())
}

/// Run `a` through the chain with the app's host (no-op for an empty or all-bypassed chain).
pub fn apply(chain: &[Slot], a: &Audio) -> Result<Audio, String> {
    if !is_active(chain) {
        return Ok(a.clone());
    }
    Ok((*global()?.render(chain, a)?).clone())
}

impl PluginHost {
    /// `cmd` starts the host, e.g. `[<this exe>, "--plugin-host"]`; audio files go to `io_dir`.
    pub fn new(cmd: Vec<OsString>, io_dir: PathBuf) -> Self {
        Self { cmd, io_dir, proc: Mutex::new(None), next: AtomicU64::new(1), listener: Default::default(), cache: Mutex::new(VecDeque::new()), busy: Mutex::new(()) }
    }

    /// Progress events (`scanning`, `rendering`), window events (`state`, `closed`) and
    /// `exited` (the host process ended) go here.
    pub fn on_event(&self, f: impl Fn(&str, &Value) + Send + Sync + 'static) {
        *lock(&self.listener) = Some(Box::new(f));
    }

    fn spawn(&self) -> Result<Proc, String> {
        let (exe, args) = self.cmd.split_first().ok_or("no plugin host command")?;
        let mut cmd = Command::new(exe);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start the plugin host: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Reply>>>> = Default::default();
        let alive = Arc::new(AtomicBool::new(true));
        let tail: Arc<Mutex<VecDeque<String>>> = Default::default();
        let push = |tail: &Arc<Mutex<VecDeque<String>>>, line: String| {
            let mut t = lock(tail);
            if t.len() >= 20 {
                t.pop_front();
            }
            t.push_back(line);
        };
        {
            let (pending, alive, tail, listener) = (pending.clone(), alive.clone(), tail.clone(), self.listener.clone());
            std::thread::Builder::new()
                .name("plugin-host-out".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        match line.strip_prefix(MARK).and_then(|j| serde_json::from_str::<Reply>(j).ok()) {
                            Some(r) => {
                                let Some(id) = r.id else {
                                    // not about a request: a plugin window's news
                                    if let (Some(ev), Some(f)) = (r.event.as_deref(), lock(&listener).as_ref()) {
                                        f(ev, &r.data.unwrap_or(Value::Null));
                                    }
                                    continue;
                                };
                                let done = r.event.is_none();
                                let mut p = lock(&pending);
                                if let Some(tx) = p.get(&id) {
                                    let _ = tx.send(r);
                                }
                                if done {
                                    p.remove(&id);
                                }
                            }
                            None => push(&tail, line),
                        }
                    }
                    alive.store(false, Ordering::SeqCst);
                    lock(&pending).clear(); // waiting requests see the host is gone
                    if let Some(f) = lock(&listener).as_ref() {
                        f("exited", &Value::Null);
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        {
            let tail = tail.clone();
            std::thread::Builder::new()
                .name("plugin-host-err".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        push(&tail, line);
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(Proc { child, stdin, pending, alive, tail })
    }

    /// Send one request and wait for its answer, passing progress events on.
    pub fn request(&self, req: Request, timeout: Duration) -> Result<Value, HostError> {
        let fail = |message: String, crashed: bool, last: Option<Value>| HostError { message, crashed, last };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let (alive, tail) = {
            let mut slot = lock(&self.proc);
            if slot.as_ref().is_none_or(|p| !p.alive.load(Ordering::SeqCst)) {
                *slot = None;
                *slot = Some(self.spawn().map_err(|e| fail(e, false, None))?);
            }
            let p = slot.as_mut().expect("just started");
            lock(&p.pending).insert(id, tx);
            let line = serde_json::to_string(&Envelope { id, req }).map_err(|e| fail(e.to_string(), false, None))?;
            if writeln!(p.stdin, "{line}").and_then(|_| p.stdin.flush()).is_err() {
                *slot = None;
                return Err(fail("the plugin host stopped before taking the request".into(), true, None));
            }
            (p.alive.clone(), p.tail.clone())
        };
        let mut last = None;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left.min(Duration::from_millis(500))) {
                Ok(r) if r.event.is_some() => {
                    let (ev, data) = (r.event.unwrap_or_default(), r.data.unwrap_or(Value::Null));
                    if let Some(f) = lock(&self.listener).as_ref() {
                        f(&ev, &data);
                    }
                    last = Some(data);
                }
                Ok(r) => {
                    return match (r.ok, r.err) {
                        (Some(v), _) => Ok(v),
                        (None, Some(e)) => Err(fail(e, false, last)),
                        (None, None) => Err(fail("empty answer from the plugin host".into(), false, last)),
                    };
                }
                Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                    *lock(&self.proc) = None; // kills it
                    return Err(fail(format!("the plugin host did not answer within {} s", timeout.as_secs()), true, last));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(50)); // let stderr catch up
                    let words: Vec<String> = lock(&tail).iter().rev().take(3).rev().cloned().collect();
                    let _ = alive;
                    *lock(&self.proc) = None;
                    let tail = if words.is_empty() { String::new() } else { format!(": {}", words.join(" | ")) };
                    return Err(fail(format!("the plugin host stopped{tail}"), true, last));
                }
            }
        }
    }

    /// Scan the standard folders plus `dirs`, skipping (and reporting) files that crash the host.
    pub fn scan(&self, dirs: &[String]) -> Result<ScanResult, String> {
        let _busy = lock(&self.busy);
        let mut skip: Vec<String> = vec![];
        for _ in 0..SCAN_RETRIES {
            match self.request(Request::Scan { dirs: dirs.to_vec(), skip: skip.clone() }, Duration::from_secs(600)) {
                Ok(v) => {
                    let mut r: ScanResult = ScanResult {
                        plugins: serde_json::from_value(v["plugins"].clone()).map_err(|e| e.to_string())?,
                        failed: v["failed"].as_array().cloned().unwrap_or_default(),
                    };
                    r.plugins.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.format.cmp(&b.format)));
                    return Ok(r);
                }
                Err(e) if e.crashed => match e.last.as_ref().and_then(|l| l["path"].as_str()) {
                    Some(p) if !skip.iter().any(|s| s == p) => skip.push(p.to_string()),
                    _ => return Err(e.message),
                },
                Err(e) => return Err(e.message),
            }
        }
        Err("too many plugins crashed the scan".into())
    }

    /// The chain's output for `a` (same length), from the cache when this exact input and chain
    /// were rendered lately.
    pub fn render(&self, chain: &[Slot], a: &Audio) -> Result<Arc<Audio>, String> {
        validate(chain)?;
        let active: Vec<Slot> = chain.iter().filter(|s| !s.bypass).cloned().collect();
        let key = cache_key(&active, a);
        if let Some((_, hit)) = lock(&self.cache).iter().find(|(k, _)| *k == key) {
            return Ok(hit.clone());
        }
        let _busy = lock(&self.busy);
        std::fs::create_dir_all(&self.io_dir).map_err(|e| format!("{}: {e}", self.io_dir.display()))?;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let (input, output) = (self.io_dir.join(format!("{n}.in.f32")), self.io_dir.join(format!("{n}.out.f32")));
        proto::write_raw(&input, &a.frames).map_err(|e| e.to_string())?;
        // generous: plugin loading plus processing well below real time
        let timeout = Duration::from_secs(60 + (a.seconds() * 2.0 * active.len() as f64) as u64);
        let req = Request::Render { chain: active, sr: a.sr, input: input.to_string_lossy().into_owned(), output: output.to_string_lossy().into_owned() };
        let result = self.request(req, timeout).map_err(|e| format!("plugin: {e}")).and_then(|_| proto::read_raw(&output).map_err(|e| e.to_string()));
        let _ = std::fs::remove_file(&input);
        let _ = std::fs::remove_file(&output);
        let frames = result?;
        if frames.len() != a.len() {
            return Err(format!("plugin: {} frames came back for {}", frames.len(), a.len()));
        }
        let out = Arc::new(Audio { sr: a.sr, frames });
        let mut c = lock(&self.cache);
        if c.len() >= CACHE {
            c.pop_front();
        }
        c.push_back((key, out.clone()));
        Ok(out)
    }

    /// Open the plugin's own window under `key` (see [`Request::Open`]); its state changes
    /// come as `state` / `closed` events.
    pub fn open(&self, key: &str, slot: &Slot, title: &str, headless: bool) -> Result<Value, String> {
        validate(std::slice::from_ref(slot))?;
        let req = Request::Open { key: key.into(), slot: slot.clone(), title: title.into(), headless };
        self.request(req, Duration::from_secs(60)).map_err(|e| format!("plugin: {e}"))
    }

    pub fn close(&self, key: &str) -> Result<(), String> {
        if lock(&self.proc).as_ref().is_none_or(|p| !p.alive.load(Ordering::SeqCst)) {
            return Ok(()); // no host, no windows
        }
        self.request(Request::Close { key: key.into() }, Duration::from_secs(20)).map(|_| ()).map_err(|e| format!("plugin: {e}"))
    }

    /// Stop the host process (it starts again on the next request).
    pub fn stop(&self) {
        *lock(&self.proc) = None;
    }
}

fn cache_key(chain: &[Slot], a: &Audio) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(chain).unwrap_or_default().hash(&mut h);
    a.sr.hash(&mut h);
    a.frames.len().hash(&mut h);
    for f in &a.frames {
        f[0].to_bits().hash(&mut h);
        f[1].to_bits().hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(name: &str) -> Slot {
        Slot { format: Format::Clap, path: "x.clap".into(), id: "x".into(), name: name.into(), state: None, bypass: false }
    }

    #[test]
    fn chains_are_checked() {
        assert!(validate(&[slot("a")]).is_ok());
        assert!(validate(&vec![slot("a"); MAX_CHAIN + 1]).is_err());
        assert!(validate(&[Slot { path: " ".into(), ..slot("a") }]).is_err());
        assert!(!is_active(&[Slot { bypass: true, ..slot("a") }]));
        assert!(is_active(&[Slot { bypass: true, ..slot("a") }, slot("b")]));
    }

    #[test]
    fn an_empty_or_bypassed_chain_needs_no_host() {
        let a = Audio { sr: 48_000, frames: vec![[0.1, 0.2]; 10] };
        assert_eq!(apply(&[], &a).unwrap(), a);
        assert_eq!(apply(&[Slot { bypass: true, ..slot("a") }], &a).unwrap(), a);
    }

    #[test]
    fn a_host_that_cannot_start_or_dies_is_reported() {
        let h = PluginHost::new(vec!["/nonexistent/nusic-host".into()], std::env::temp_dir());
        let e = h.request(Request::Ping, Duration::from_secs(5)).unwrap_err();
        assert!(e.message.contains("cannot start"), "{e}");
        // a "host" that exits at once: the request sees it stop
        if cfg!(unix) {
            let h = PluginHost::new(vec!["sh".into(), "-c".into(), "echo boom >&2; exit 3".into()], std::env::temp_dir());
            let e = h.request(Request::Ping, Duration::from_secs(5)).unwrap_err();
            assert!(e.crashed && e.message.contains("stopped"), "{e}");
        }
    }

    #[test]
    fn the_cache_key_follows_audio_and_chain() {
        let a = Audio { sr: 48_000, frames: vec![[0.1, 0.2]; 10] };
        let mut b = a.clone();
        b.frames[3][1] = 0.3;
        let k = cache_key(&[slot("a")], &a);
        assert_eq!(k, cache_key(&[slot("a")], &a.clone()));
        assert_ne!(k, cache_key(&[slot("a")], &b));
        assert_ne!(k, cache_key(&[Slot { state: Some("AAAA".into()), ..slot("a") }], &a));
    }
}
