//! The plugin host (E6f): third-party VST3 and CLAP plugins run in a separate process, the app's
//! own executable started with [`proto::HOST_ARG`], so a plugin that crashes or hangs only ends
//! that process. The app talks to it with [`crate::studio::plugins`].
//!
//! Rendering is offline and deterministic: every render loads fresh instances, restores each
//! slot's saved state, processes the whole input in fixed blocks and drops the plugin's reported
//! latency from the front, so preview and export get the same samples.
//!
//! Plugin windows (E6f-2) run in a second host process, so a window never waits for a render:
//! the main thread pumps the windows' messages and, while one is open, passes the window's
//! edits to the plugin's audio side and reports state changes as `state` events.

mod clap;
pub mod proto;
mod vst3;
#[cfg(windows)]
mod window;

use proto::{Envelope, Format, Reply, Request, Slot, BLOCK, MARK};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A loaded plugin instance, ready for offline processing on this thread.
pub(crate) trait Instance {
    /// Restore state saved by [`Instance::save_state`] (before `start`).
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String>;
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    /// Prepare for processing at `sr` in blocks up to `block` frames; returns the latency.
    fn start(&mut self, sr: f64, block: usize) -> Result<u32, String>;
    /// One block, planar stereo; all four slices have the same length (≤ `block`).
    fn process(&mut self, in_l: &mut [f32], in_r: &mut [f32], out_l: &mut [f32], out_r: &mut [f32]) -> Result<(), String>;
    fn stop(&mut self);
}

/// A plugin loaded for its window: edits made there reach its audio side, so the saved state is
/// what a render will use.
pub(crate) trait Editor {
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    #[cfg_attr(not(windows), allow(dead_code))]
    /// Put the plugin's view into `parent` (a native window); returns the view's size in pixels.
    fn attach(&mut self, parent: *mut c_void) -> Result<(u32, u32), String>;
    fn detach(&mut self);
    /// Main-thread housekeeping, every few ms: pass the window's edits on. Returns a new size
    /// the plugin asked for.
    fn idle(&mut self) -> Option<(u32, u32)>;
    /// The plugin closed its own view.
    fn gone(&self) -> bool {
        false
    }
    /// As if the user moved a control in the window.
    fn set_param(&mut self, id: u32, value: f64) -> Result<(), String>;
}

fn load_editor(slot: &Slot) -> Result<Box<dyn Editor>, String> {
    use base64::Engine;
    let path = Path::new(&slot.path);
    let state = match &slot.state {
        Some(s) => Some(b64().decode(s).map_err(|e| format!("bad saved state: {e}"))?),
        None => None,
    };
    Ok(match slot.format {
        Format::Clap => Box::new(clap::ClapEditor::load(path, &slot.id, state.as_deref())?),
        Format::Vst3 => Box::new(vst3::Vst3Editor::load(path, &slot.id, state.as_deref())?),
    })
}

pub(crate) fn load(slot: &Slot) -> Result<Box<dyn Instance>, String> {
    let path = Path::new(&slot.path);
    let inst: Box<dyn Instance> = match slot.format {
        Format::Clap => Box::new(clap::ClapInstance::load(path, &slot.id)?),
        Format::Vst3 => Box::new(vst3::Vst3Instance::load(path, &slot.id)?),
    };
    Ok(inst)
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// One slot over the whole buffer, latency removed, same length out.
pub(crate) fn render_slot(slot: &Slot, sr: u32, frames: &mut [[f32; 2]]) -> Result<(), String> {
    use base64::Engine;
    let mut inst = load(slot)?;
    if let Some(s) = &slot.state {
        let bytes = b64().decode(s).map_err(|e| format!("bad saved state: {e}"))?;
        inst.load_state(&bytes)?;
    }
    let latency = inst.start(sr as f64, BLOCK)? as usize;
    let n = frames.len();
    let total = n + latency;
    let (mut il, mut ir, mut ol, mut or) = (vec![0f32; BLOCK], vec![0f32; BLOCK], vec![0f32; BLOCK], vec![0f32; BLOCK]);
    let mut out = Vec::with_capacity(total);
    let mut at = 0;
    let result = loop {
        if at >= total {
            break Ok(());
        }
        let len = BLOCK.min(total - at);
        for i in 0..len {
            let [l, r] = frames.get(at + i).copied().unwrap_or([0.0, 0.0]);
            (il[i], ir[i]) = (l, r);
        }
        ol[..len].fill(0.0);
        or[..len].fill(0.0);
        if let Err(e) = inst.process(&mut il[..len], &mut ir[..len], &mut ol[..len], &mut or[..len]) {
            break Err(e);
        }
        out.extend((0..len).map(|i| [ol[i], or[i]]));
        at += len;
    };
    inst.stop();
    result?;
    for (dst, src) in frames.iter_mut().zip(&out[latency..]) {
        *dst = if src[0].is_finite() && src[1].is_finite() { *src } else { [0.0, 0.0] };
    }
    Ok(())
}

/// Standard plugin folders of this system.
pub fn default_dirs(format: Format) -> Vec<PathBuf> {
    let name = match format {
        Format::Vst3 => "VST3",
        Format::Clap => "CLAP",
    };
    let mut out = vec![];
    if cfg!(windows) {
        for var in ["CommonProgramFiles", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                out.push(if var == "LOCALAPPDATA" { base.join("Programs").join("Common").join(name) } else { base.join(name) });
            }
        }
    } else {
        let lower = name.to_lowercase();
        if let Some(home) = std::env::var_os("HOME") {
            out.push(PathBuf::from(home).join(format!(".{lower}")));
        }
        out.push(PathBuf::from(format!("/usr/lib/{lower}")));
        out.push(PathBuf::from(format!("/usr/local/lib/{lower}")));
    }
    out
}

/// Plugin files under `dir`: `.vst3` bundles/files and `.clap` files, through vendor folders.
pub fn find_files(dir: &Path, depth: usize, out: &mut Vec<(Format, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("vst3") => out.push((Format::Vst3, p)),
            Some("clap") => out.push((Format::Clap, p)),
            _ if p.is_dir() && depth > 0 => find_files(&p, depth - 1, out),
            _ => {}
        }
    }
}

fn scan(dirs: &[String], skip: &[String], emit: &mut dyn FnMut(&str, Value)) -> Value {
    let mut roots: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    roots.extend(default_dirs(Format::Vst3));
    roots.extend(default_dirs(Format::Clap));
    let mut files = vec![];
    for r in &roots {
        find_files(r, 4, &mut files);
    }
    files.sort();
    files.dedup();
    let (mut plugins, mut failed) = (vec![], vec![]);
    for (format, path) in files {
        let shown = path.to_string_lossy().into_owned();
        if skip.contains(&shown) {
            failed.push(json!({"path": shown, "error": "crashed during an earlier scan"}));
            continue;
        }
        emit("scanning", json!({"path": shown}));
        let found = match format {
            Format::Clap => clap::scan(&path),
            Format::Vst3 => vst3::scan(&path),
        };
        match found {
            Ok(list) => plugins.extend(list),
            Err(e) => failed.push(json!({"path": shown, "error": e})),
        }
    }
    json!({"plugins": plugins, "failed": failed})
}

/// An open plugin window.
struct Session {
    ed: Box<dyn Editor>,
    #[cfg(windows)]
    win: Option<window::Window>,
    /// The state last reported.
    last: Vec<u8>,
    checked: Instant,
}

impl Session {
    fn state_event(&mut self, key: &str, force: bool) -> Option<Value> {
        use base64::Engine;
        let now = self.ed.save_state().ok()?;
        if now == self.last && !force {
            return None;
        }
        self.last = now;
        Some(json!({"key": key, "state": b64().encode(&self.last)}))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.ed.detach(); // before the window and the plugin go
    }
}

/// How often an open window's state is compared with the last one reported.
const STATE_CHECK: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Host {
    sessions: HashMap<String, Session>,
}

impl Host {
    fn open(&mut self, key: String, slot: &Slot, title: &str, headless: bool) -> Result<Value, String> {
        if let Some(s) = self.sessions.get_mut(&key) {
            #[cfg(windows)]
            if let Some(w) = &s.win {
                w.front();
            }
            let _ = s;
            return Ok(json!({"key": key, "opened": false}));
        }
        if !headless && !cfg!(windows) {
            return Err("plugin windows are only available on Windows for now".into());
        }
        let mut ed = load_editor(slot)?;
        let last = ed.save_state().unwrap_or_default();
        #[cfg(windows)]
        let win = if headless {
            None
        } else {
            let title = if title.is_empty() { &slot.name } else { title };
            let w = window::Window::new(title)?;
            let (cw, ch) = ed.attach(w.hwnd())?;
            w.set_client_size(cw, ch);
            w.show();
            Some(w)
        };
        let _ = title;
        self.sessions.insert(key.clone(), Session { ed, #[cfg(windows)] win, last, checked: Instant::now() });
        Ok(json!({"key": key, "opened": true}))
    }

    /// Close one window: its final state goes out with the `closed` event.
    fn close(&mut self, key: &str, emit: &mut dyn FnMut(&str, Value)) -> bool {
        let Some(mut s) = self.sessions.remove(key) else { return false };
        let data = s.state_event(key, true).unwrap_or_else(|| json!({"key": key}));
        drop(s);
        emit("closed", data);
        true
    }

    /// Between requests: window messages, edits, state checks.
    fn tick(&mut self, emit: &mut dyn FnMut(&str, Value)) {
        #[cfg(windows)]
        window::pump();
        let mut done = vec![];
        for (key, s) in self.sessions.iter_mut() {
            let resize = s.ed.idle();
            #[cfg(windows)]
            if let Some(w) = &s.win {
                if let Some((cw, ch)) = resize {
                    w.set_client_size(cw, ch);
                }
                if w.closed() {
                    done.push(key.clone());
                }
            }
            let _ = resize;
            if s.ed.gone() {
                done.push(key.clone());
            }
            if s.checked.elapsed() >= STATE_CHECK {
                s.checked = Instant::now();
                if let Some(ev) = s.state_event(key, false) {
                    emit("state", ev);
                }
            }
        }
        done.dedup();
        for key in done {
            self.close(&key, emit);
        }
    }

    fn handle(&mut self, req: Request, emit: &mut dyn FnMut(&str, Value)) -> Result<Value, String> {
        match req {
            Request::Ping => Ok(json!({"pid": std::process::id()})),
            Request::Scan { dirs, skip } => Ok(scan(&dirs, &skip, emit)),
            Request::Render { chain, sr, input, output } => {
                let mut frames = proto::read_raw(Path::new(&input)).map_err(|e| format!("{input}: {e}"))?;
                for slot in chain.iter().filter(|s| !s.bypass) {
                    emit("rendering", json!({"name": slot.name}));
                    render_slot(slot, sr, &mut frames).map_err(|e| format!("{}: {e}", if slot.name.is_empty() { &slot.id } else { &slot.name }))?;
                }
                proto::write_raw(Path::new(&output), &frames).map_err(|e| format!("{output}: {e}"))?;
                Ok(json!({"frames": frames.len()}))
            }
            Request::Open { key, slot, title, headless } => self.open(key, &slot, &title, headless),
            Request::Close { key } => Ok(json!({"closed": self.close(&key, emit)})),
            Request::SetParam { key, param, value } => {
                let s = self.sessions.get_mut(&key).ok_or("no such window")?;
                s.ed.set_param(param, value)?;
                s.ed.idle();
                s.checked = Instant::now().checked_sub(STATE_CHECK).unwrap_or(s.checked); // report on the next tick
                Ok(json!({}))
            }
        }
    }
}

fn send(out: &mut impl Write, r: &Reply) {
    let line = serde_json::to_string(r).unwrap_or_default();
    let _ = writeln!(out, "{MARK}{line}");
    let _ = out.flush();
}

fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "panic".into())
}

/// The host process: answer requests from stdin until it closes. Requests are read on a thread
/// so the main thread can keep plugin windows alive in between.
pub fn run() {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let stdout = std::io::stdout();
    let mut host = Host::default();
    let mut tell = |event: &str, data: Value| {
        send(&mut stdout.lock(), &Reply { event: Some(event.into()), data: Some(data), ..Default::default() });
    };
    loop {
        let next = if host.sessions.is_empty() { rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) } else { rx.recv_timeout(Duration::from_millis(15)) };
        match next {
            Ok(line) => {
                if line.trim().is_empty() {
                    continue;
                }
                let env: Envelope = match serde_json::from_str(&line) {
                    Ok(e) => e,
                    Err(e) => {
                        send(&mut stdout.lock(), &Reply { err: Some(format!("bad request: {e}")), ..Default::default() });
                        continue;
                    }
                };
                let id = env.id;
                let mut emit = |event: &str, data: Value| {
                    send(&mut stdout.lock(), &Reply { id: Some(id), event: Some(event.into()), data: Some(data), ..Default::default() });
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.handle(env.req, &mut emit))).unwrap_or_else(|p| Err(panic_text(p)));
                let reply = match result {
                    Ok(v) => Reply { id: Some(id), ok: Some(v), ..Default::default() },
                    Err(e) => Reply { id: Some(id), err: Some(e), ..Default::default() },
                };
                send(&mut stdout.lock(), &reply);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if !host.sessions.is_empty() {
            if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.tick(&mut tell))) {
                eprintln!("plugin window: {}", panic_text(p));
            }
        }
    }
    let keys: Vec<String> = host.sessions.keys().cloned().collect();
    for k in keys {
        host.close(&k, &mut tell);
    }
}
