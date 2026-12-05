//! Running an install command (uv, the model downloader, the CUDA check) with live output and cancel.

use crate::engine::job::ProcessTree;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use super::download::CANCELLED;

#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

impl Cmd {
    pub fn new(mut argv: Vec<String>, cwd: PathBuf) -> Self {
        let program = argv.remove(0);
        Self { program, args: argv, cwd, env: Vec::new() }
    }

    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn env(mut self, k: &str, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }
}

/// Split a byte stream into lines on `\n` or `\r` (progress bars redraw with `\r`).
fn pump(mut src: impl Read, tx: mpsc::Sender<String>) {
    let mut buf = [0u8; 4096];
    let mut line = Vec::new();
    while let Ok(n) = src.read(&mut buf) {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !line.is_empty() {
                    let _ = tx.send(String::from_utf8_lossy(&line).trim_end().to_string());
                    line.clear();
                }
            } else {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
    }
}

/// Run `cmd` to completion, passing each output line (stdout and stderr) to `on_line`.
/// Setting `cancel` kills the whole process tree and returns `Err(CANCELLED)`.
pub fn run(cmd: &Cmd, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args).current_dir(&cmd.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.env("PYTHONUNBUFFERED", "1").env("PYTHONIOENCODING", "utf-8");
    for (k, v) in &cmd.env {
        c.env(k, v);
    }
    crate::engine::no_window(&mut c);
    let mut child = c.spawn().map_err(|e| format!("cannot start {}: {e}", cmd.program))?;
    let mut tree = ProcessTree::adopt(&child);
    let (tx, rx) = mpsc::channel();
    let out = child.stdout.take().map(|s| {
        let tx = tx.clone();
        std::thread::spawn(move || pump(s, tx))
    });
    let err = child.stderr.take().map(|s| std::thread::spawn(move || pump(s, tx)));
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            tree.kill(&mut child);
            return Err(CANCELLED.into());
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => on_line(&line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both pipes closed: the process is done (or detached its output).
            Err(mpsc::RecvTimeoutError::Disconnected) => break child.wait().map_err(|e| e.to_string())?,
        }
    };
    for h in [out, err].into_iter().flatten() {
        let _ = h.join();
    }
    if status.success() { Ok(()) } else { Err(format!("{} exited with {status}", cmd.program)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn python() -> Option<String> {
        crate::engine::python::find_on_path("python").or_else(|| crate::engine::python::find_on_path("python3")).map(|p| p.to_string_lossy().into_owned())
    }

    fn py(code: &str) -> Option<Cmd> {
        Some(Cmd::new(vec![python()?, "-c".into(), code.into()], std::env::temp_dir()))
    }

    #[test]
    fn streams_lines_from_both_pipes_and_splits_carriage_returns() {
        let Some(cmd) = py("import sys; print('a'); sys.stderr.write('10%\\r20%\\r'); print('b')") else { return };
        let mut lines = Vec::new();
        run(&cmd, &AtomicBool::new(false), &mut |l| lines.push(l.to_string())).unwrap();
        lines.sort();
        assert_eq!(lines, ["10%", "20%", "a", "b"]);
    }

    #[test]
    fn nonzero_exit_is_an_error_and_env_is_passed() {
        let Some(cmd) = py("import os, sys; print(os.environ['NUSIC_T']); sys.exit(3)") else { return };
        let mut lines = Vec::new();
        let err = run(&cmd.env("NUSIC_T", "hello"), &AtomicBool::new(false), &mut |l| lines.push(l.to_string())).unwrap_err();
        assert!(err.contains("exit"), "{err}");
        assert_eq!(lines, ["hello"]);
    }

    #[test]
    fn cancel_kills_a_long_command() {
        let Some(cmd) = py("import time\nprint('started', flush=True)\ntime.sleep(60)") else { return };
        let cancel = AtomicBool::new(false);
        let t0 = std::time::Instant::now();
        let err = run(&cmd, &cancel, &mut |_| cancel.store(true, Ordering::Relaxed)).unwrap_err();
        assert_eq!(err, CANCELLED);
        assert!(t0.elapsed() < Duration::from_secs(20));
    }
}
