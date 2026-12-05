//! Resumable HTTP download: bytes land in `<dest>.part` and are renamed to `dest` once complete.
//! A re-run continues the `.part` file with a `Range` request; a server that ignores the range
//! (plain 200) restarts it from zero.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const CANCELLED: &str = "cancelled";

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Download `url` to `dest`. `progress(done, total)` is called as bytes arrive.
/// Returns `Err(CANCELLED)` when `cancel` is set mid-way (the `.part` file is kept for resuming).
pub fn download(url: &str, dest: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
    if dest.is_file() {
        return Ok(());
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let part = part_path(dest);
    let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = agent().get(url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|e| format!("cannot reach {url}: {e}"))?;
    let status = resp.status().as_u16();
    let length = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let (start, total) = match status {
        206 => (have, length.map(|l| l + have)),
        200 => (0, length),
        // The .part file already holds everything the server has.
        416 if have > 0 => return fs::rename(&part, dest).map_err(|e| e.to_string()),
        _ => return Err(format!("download failed: HTTP {status} for {url}")),
    };
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(start > 0)
        .truncate(start == 0)
        .open(&part)
        .map_err(|e| format!("cannot write {}: {e}", part.display()))?;
    let mut body = resp.into_body().into_reader();
    let mut done = start;
    let mut buf = vec![0u8; 256 * 1024];
    progress(done, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let n = body.read(&mut buf).map_err(|e| format!("download interrupted after {done} bytes: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("cannot write {}: {e}", part.display()))?;
        done += n as u64;
        progress(done, total);
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if let Some(t) = total
        && done != t
    {
        return Err(format!("download incomplete: {done} of {t} bytes"));
    }
    fs::rename(&part, dest).map_err(|e| format!("cannot finish {}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Tiny HTTP server serving `body`. `ranges` decides whether it honours `Range`.
    /// Records each request's Range header.
    fn serve(body: Vec<u8>, ranges: bool) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.zip", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = Some(v.trim().trim_end_matches('-').to_string());
                    }
                }
                seen2.lock().unwrap().push(range.clone());
                let from: usize = range.as_deref().and_then(|r| r.parse().ok()).filter(|_| ranges).unwrap_or(0);
                let head = if from > 0 {
                    if from >= body.len() {
                        let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len() - from)
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                };
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body[from..]);
            }
        });
        (url, seen)
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nusic-dl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.join("file.zip")
    }

    fn body() -> Vec<u8> {
        (0..300_000u32).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn downloads_whole_file_and_reports_progress() {
        let (url, _) = serve(body(), true);
        let dest = temp("whole");
        let mut last = (0, None);
        download(&url, &dest, &AtomicBool::new(false), &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body());
        assert_eq!(last, (300_000, Some(300_000)));
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn resumes_a_partial_file_with_a_range_request() {
        let (url, seen) = serve(body(), true);
        let dest = temp("resume");
        fs::write(part_path(&dest), &body()[..100_000]).unwrap();
        download(&url, &dest, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body());
        assert_eq!(seen.lock().unwrap().as_slice(), [Some("100000".to_string())]);
    }

    #[test]
    fn restarts_when_the_server_ignores_ranges() {
        let (url, _) = serve(body(), false);
        let dest = temp("norange");
        fs::write(part_path(&dest), b"stale bytes").unwrap();
        download(&url, &dest, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body());
    }

    #[test]
    fn complete_part_file_is_accepted_on_416() {
        let (url, _) = serve(body(), true);
        let dest = temp("416");
        fs::write(part_path(&dest), body()).unwrap();
        download(&url, &dest, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body());
    }

    #[test]
    fn cancel_keeps_the_part_file() {
        let (url, _) = serve(body(), true);
        let dest = temp("cancel");
        let cancel = AtomicBool::new(false);
        let err = download(&url, &dest, &cancel, &mut |d, _| {
            if d > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
        assert_eq!(err, CANCELLED);
        assert!(!dest.exists());
        assert!(part_path(&dest).exists());
    }

    #[test]
    fn http_errors_are_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/missing", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut l = String::new();
                while r.read_line(&mut l).unwrap() > 2 {
                    l.clear();
                }
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let err = download(&url, &temp("404"), &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
        assert!(err.contains("HTTP 404"), "{err}");
    }
}
