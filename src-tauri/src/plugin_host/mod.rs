//! The plugin host (E6f): third-party VST3 and CLAP plugins run in a separate process, the app's
//! own executable started with [`proto::HOST_ARG`], so a plugin that crashes or hangs only ends
//! that process. The app talks to it with [`crate::studio::plugins`].
//!
//! Rendering is offline and deterministic: every render loads fresh instances, restores each
//! slot's saved state, processes the whole input in fixed blocks and drops the plugin's reported
//! latency from the front, so preview and export get the same samples.

mod clap;
pub mod proto;
mod vst3;

use proto::{Envelope, Format, Reply, Request, Slot, BLOCK, MARK};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// A loaded plugin instance, ready for offline processing on this thread.
pub(crate) trait Instance {
    /// Restore state saved by [`Instance::save_state`] (before `start`).
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String>;
    #[allow(dead_code)] // the editor windows (E6f-2) read it back
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    /// Prepare for processing at `sr` in blocks up to `block` frames; returns the latency.
    fn start(&mut self, sr: f64, block: usize) -> Result<u32, String>;
    /// One block, planar stereo; all four slices have the same length (≤ `block`).
    fn process(&mut self, in_l: &mut [f32], in_r: &mut [f32], out_l: &mut [f32], out_r: &mut [f32]) -> Result<(), String>;
    fn stop(&mut self);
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

fn handle(req: Request, emit: &mut dyn FnMut(&str, Value)) -> Result<Value, String> {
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
    }
}

fn send(out: &mut impl Write, r: &Reply) {
    let line = serde_json::to_string(r).unwrap_or_default();
    let _ = writeln!(out, "{MARK}{line}");
    let _ = out.flush();
}

/// The host process: answer requests from stdin until it closes.
pub fn run() {
    let stdout = std::io::stdout();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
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
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(env.req, &mut emit)))
            .unwrap_or_else(|p| Err(p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "panic".into())));
        let reply = match result {
            Ok(v) => Reply { id: Some(id), ok: Some(v), ..Default::default() },
            Err(e) => Reply { id: Some(id), err: Some(e), ..Default::default() },
        };
        send(&mut stdout.lock(), &reply);
    }
}
