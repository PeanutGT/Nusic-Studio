//! Recording (E6e): capture an input device into a new take, optionally while the mix plays
//! (overdub).
//!
//! cpal streams are not `Send` on every host, so each recording owns a thread that builds the
//! streams, keeps them alive and drops them on stop. The callbacks only append samples and
//! update atomics; everything else (resampling, writing the take, placing the clip) happens
//! after the streams are gone.
//!
//! Alignment: the first input callback says when its first sample was captured, the first
//! output callback when its first sample will be heard (cpal timestamps, measured within each
//! stream and mapped onto one `Instant` clock). Recorded sample 0 therefore sits at
//! `from + (captured − heard)` on the mix timeline. What the drivers do not report (converter
//! and cable delays) is the user's latency offset, subtracted on top.

use super::json::write_json;
use super::post::audio::{self, Audio};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Takes are written at this rate (the app's working rate), 24-bit WAV.
pub const TAKE_SR: u32 = 48_000;
/// Longest recording, so a forgotten take cannot fill memory (~345 MB of f32 at 48 kHz).
pub const MAX_SECONDS: f64 = 15.0 * 60.0;
/// Latency offset range, in ms.
pub const MAX_LATENCY_MS: f64 = 1000.0;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Which input channels become the take's stereo pair.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Channels {
    /// Channels 1 and 2 (a mono device is duplicated).
    #[default]
    Stereo,
    /// Channel 1 on both sides: a microphone on input 1 of an interface.
    First,
    /// Channel 2 on both sides.
    Second,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StartInput {
    /// Device id from `devices`; `None` = the system default input.
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub channels: Channels,
    /// Playhead in seconds: the overdub plays from here; a plain recording is placed here.
    #[serde(default)]
    pub from: f64,
    /// Overdub: play this mix preview file while recording.
    #[serde(default)]
    pub play: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Status {
    pub recording: bool,
    pub seconds: f64,
    /// Highest input sample since the last status call, in dBFS (`None` = silence).
    pub peak_db: Option<f64>,
    /// The take reached `MAX_SECONDS` and stopped growing.
    pub full: bool,
    pub device: String,
    pub sample_rate: u32,
    pub overdub: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StopInput {
    /// `false` throws the recording away.
    #[serde(default = "yes")]
    pub keep: bool,
    #[serde(default)]
    pub title: String,
    /// Extra delay to remove from an overdub, in ms (0–1000).
    #[serde(default)]
    pub latency_ms: f64,
    /// Written into the take's spec, e.g. the mix tempo.
    #[serde(default)]
    pub bpm: Option<f64>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Recorded {
    pub take_id: String,
    pub variant: u32,
    pub seconds: f64,
    /// Where the take belongs on the mix timeline (overdub), or the playhead it started at.
    pub start: f64,
}

/// What the stream callbacks share with the app.
#[derive(Default)]
struct Shared {
    frames: Mutex<Vec<[f32; 2]>>,
    count: AtomicUsize,
    peak: AtomicU32,
    stop: AtomicBool,
    captured: Mutex<Option<Instant>>,
    heard: Mutex<Option<Instant>>,
    error: Mutex<Option<String>>,
}

struct Session {
    shared: Arc<Shared>,
    thread: std::thread::JoinHandle<()>,
    sr: u32,
    device: String,
    from: f64,
    overdub: bool,
}

#[derive(Default)]
pub struct Recorder {
    session: Mutex<Option<Session>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Input devices of the default host.
pub fn devices() -> Result<Vec<Device>, String> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok()).map(|id| id.to_string());
    let list = host.input_devices().map_err(|e| format!("cannot list input devices: {e}"))?;
    Ok(list
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| d.to_string());
            Some(Device { default: default.as_deref() == Some(id.as_str()), id, name })
        })
        .collect())
}

impl Recorder {
    pub fn start(&self, input: StartInput, play: Option<Arc<Audio>>) -> Result<Status, String> {
        let mut slot = lock(&self.session);
        if slot.as_ref().is_some_and(|s| !s.thread.is_finished()) {
            return Err("already recording".into());
        }
        let from = if input.from.is_finite() { input.from.max(0.0) } else { 0.0 };
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let sh = shared.clone();
        let overdub = play.is_some();
        let thread = std::thread::Builder::new()
            .name("record".into())
            .spawn(move || run(input, play, from, sh, tx))
            .map_err(|e| e.to_string())?;
        let (sr, device) = match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                shared.stop.store(true, Ordering::SeqCst);
                return Err("the audio device did not start".into());
            }
        };
        *slot = Some(Session { shared, thread, sr, device, from, overdub });
        drop(slot);
        Ok(self.status())
    }

    pub fn status(&self) -> Status {
        let slot = lock(&self.session);
        let Some(s) = slot.as_ref() else { return Status::default() };
        let n = s.shared.count.load(Ordering::Relaxed);
        let peak = f32::from_bits(s.shared.peak.swap(0, Ordering::Relaxed));
        Status {
            recording: !s.thread.is_finished(),
            seconds: n as f64 / s.sr as f64,
            peak_db: (peak > 0.0).then(|| 20.0 * (peak as f64).log10()),
            full: n as f64 >= MAX_SECONDS * s.sr as f64,
            device: s.device.clone(),
            sample_rate: s.sr,
            overdub: s.overdub,
            error: lock(&s.shared.error).clone(),
        }
    }

    /// Stop the streams; keep the take (written under `out_root`) or throw it away.
    pub fn stop(&self, out_root: &Path, input: &StopInput) -> Result<Option<Recorded>, String> {
        let Some(s) = lock(&self.session).take() else { return Err("not recording".into()) };
        s.shared.stop.store(true, Ordering::SeqCst);
        let _ = s.thread.join();
        if !input.keep {
            return Ok(None);
        }
        let frames = std::mem::take(&mut *lock(&s.shared.frames));
        if frames.is_empty() {
            return Err(lock(&s.shared.error).clone().unwrap_or_else(|| "nothing was recorded".into()));
        }
        let mut a = resample(&Audio { sr: s.sr, frames }, TAKE_SR);
        let start = if s.overdub {
            let (captured, heard) = (*lock(&s.shared.captured), *lock(&s.shared.heard));
            let lag = match (captured, heard) {
                (Some(c), Some(h)) => signed_secs(c, h),
                _ => 0.0,
            };
            let start = s.from + lag - input.latency_ms.clamp(0.0, MAX_LATENCY_MS) / 1000.0;
            trim_before_zero(&mut a, start)
        } else {
            s.from
        };
        if a.is_empty() {
            return Err("nothing was recorded".into());
        }
        let title = if input.title.trim().is_empty() { "Recording".to_string() } else { input.title.trim().to_string() };
        let take_id = write_take(out_root, &title, &a, &s.device, s.sr, input.bpm)?;
        Ok(Some(Recorded { take_id, variant: 1, seconds: a.seconds(), start }))
    }
}

/// `a − b` in seconds, negative when `a` is earlier.
fn signed_secs(a: Instant, b: Instant) -> f64 {
    match a.checked_duration_since(b) {
        Some(d) => d.as_secs_f64(),
        None => -b.duration_since(a).as_secs_f64(),
    }
}

/// A clip cannot start before 0: cut the part of the take that would, return the start.
pub fn trim_before_zero(a: &mut Audio, start: f64) -> f64 {
    if start >= 0.0 {
        return start;
    }
    let cut = ((-start) * a.sr as f64).round() as usize;
    a.frames.drain(..cut.min(a.frames.len()));
    0.0
}

/// Interleaved device samples → stereo frames. Returns the highest absolute sample.
pub fn push_frames(out: &mut Vec<[f32; 2]>, data: &[f32], channels: usize, pick: Channels) -> f32 {
    let ch = channels.max(1);
    let mut peak = 0f32;
    for f in data.chunks_exact(ch) {
        let first = f[0];
        let second = if ch > 1 { f[1] } else { first };
        let frame = match pick {
            Channels::Stereo => [first, second],
            Channels::First => [first, first],
            Channels::Second => [second, second],
        };
        peak = peak.max(frame[0].abs()).max(frame[1].abs());
        out.push(frame);
    }
    peak
}

/// Cubic (Catmull-Rom) resampling; the same audio when the rates already match.
pub fn resample(a: &Audio, sr: u32) -> Audio {
    if a.sr == sr || a.frames.len() < 2 {
        return Audio { sr, frames: a.frames.clone() };
    }
    let step = a.sr as f64 / sr as f64;
    let n = ((a.frames.len() as f64) / step).floor() as usize;
    let last = a.frames.len() as isize - 1;
    let at = |i: isize| a.frames[i.clamp(0, last) as usize];
    let frames = (0..n)
        .map(|j| {
            let x = j as f64 * step;
            let i = x.floor() as isize;
            let t = (x - i as f64) as f32;
            let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            let mut out = [0f32; 2];
            for c in 0..2 {
                let (a0, a1, a2, a3) = (p0[c], p1[c], p2[c], p3[c]);
                out[c] = a1 + 0.5 * t * (a2 - a0 + t * (2.0 * a0 - 5.0 * a1 + 4.0 * a2 - a3 + t * (3.0 * (a1 - a2) + a3 - a0)));
            }
            out
        })
        .collect();
    Audio { sr, frames }
}

/// A new take with one variant (`recording.wav`, 24-bit) plus `spec.json` and `meta.json`.
pub fn write_take(out_root: &Path, title: &str, a: &Audio, device: &str, device_sr: u32, bpm: Option<f64>) -> Result<String, String> {
    let dir = super::stems::new_take_dir(out_root, title)?;
    let fail = |e: String| {
        let _ = std::fs::remove_dir_all(&dir);
        e
    };
    let file = "recording.wav";
    audio::encode(a, &dir.join(file), "wav24", &Default::default()).map_err(fail)?;
    let mut variants = json!([{"index": 1, "file": file, "seed": 0, "sample_rate": a.sr}]);
    let warnings: Vec<String> = super::post::ops::check_variants(&dir, &mut variants, false).into_iter().collect();
    let created = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let mut spec = json!({
        "title": title, "caption": Value::Null,
        "duration": (a.seconds() * 10.0).round() / 10.0, "variants": 1,
        "task": {"type": "record", "device": device, "device_sample_rate": device_sr},
    });
    if let Some(b) = bpm.filter(|b| b.is_finite() && *b > 0.0) {
        spec["bpm"] = json!((b * 10.0).round() / 10.0);
    }
    write_json(&dir.join("spec.json"), &spec).map_err(|e| fail(e.to_string()))?;
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let meta = json!({
        "id": id, "title": title, "spec": spec, "engine": "recording", "tier": Value::Null,
        "quality": Value::Null, "params": {}, "warnings": warnings,
        "effective": {"device": device, "device_sample_rate": device_sr},
        "created": created, "elapsed_s": a.seconds(), "variants": variants,
    });
    write_json(&dir.join("meta.json"), &meta).map_err(|e| fail(e.to_string()))?;
    Ok(id)
}

type Ready = mpsc::Sender<Result<(u32, String), String>>;

/// The recording thread: open the streams, report the rate, wait for stop.
fn run(input: StartInput, play: Option<Arc<Audio>>, from: f64, sh: Arc<Shared>, ready: Ready) {
    let streams = match open(&input, play, from, &sh) {
        Ok((streams, sr, name)) => {
            let _ = ready.send(Ok((sr, name)));
            streams
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    while !sh.stop.load(Ordering::SeqCst) && lock(&sh.error).is_none() {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(streams);
}

fn open(input: &StartInput, play: Option<Arc<Audio>>, from: f64, sh: &Arc<Shared>) -> Result<(Vec<cpal::Stream>, u32, String), String> {
    let host = cpal::default_host();
    let device = match &input.device {
        Some(id) => {
            let parsed = id.parse().map_err(|e| format!("bad device id {id}: {e}"))?;
            host.device_by_id(&parsed).ok_or_else(|| format!("input device not found: {id}"))?
        }
        None => host.default_input_device().ok_or("no input device")?,
    };
    let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| device.to_string());
    let cfg = device.default_input_config().map_err(|e| format!("{name}: {e}"))?;
    let sr = cfg.sample_rate();
    let max = (MAX_SECONDS * sr as f64) as usize;
    lock(&sh.frames).reserve(sr as usize * 60);
    let input_stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => in_stream::<f32>(&device, &cfg.config(), input.channels, max, sh),
        cpal::SampleFormat::I16 => in_stream::<i16>(&device, &cfg.config(), input.channels, max, sh),
        cpal::SampleFormat::I32 => in_stream::<i32>(&device, &cfg.config(), input.channels, max, sh),
        cpal::SampleFormat::U16 => in_stream::<u16>(&device, &cfg.config(), input.channels, max, sh),
        cpal::SampleFormat::U8 => in_stream::<u8>(&device, &cfg.config(), input.channels, max, sh),
        f => return Err(format!("{name}: unsupported sample format {f}")),
    }
    .map_err(|e| format!("{name}: {e}"))?;
    let mut streams = vec![];
    if let Some(mix) = play {
        let out = host.default_output_device().ok_or("no output device for playback")?;
        let ocfg = out.default_output_config().map_err(|e| format!("playback: {e}"))?;
        let mix = Arc::new(resample(&mix, ocfg.sample_rate()));
        let pos = ((from * mix.sr as f64) as usize).min(mix.len());
        let s = match ocfg.sample_format() {
            cpal::SampleFormat::F32 => out_stream::<f32>(&out, &ocfg.config(), mix, pos, sh),
            cpal::SampleFormat::I16 => out_stream::<i16>(&out, &ocfg.config(), mix, pos, sh),
            cpal::SampleFormat::I32 => out_stream::<i32>(&out, &ocfg.config(), mix, pos, sh),
            cpal::SampleFormat::U16 => out_stream::<u16>(&out, &ocfg.config(), mix, pos, sh),
            f => return Err(format!("playback: unsupported sample format {f}")),
        }
        .map_err(|e| format!("playback: {e}"))?;
        streams.push(s);
    }
    streams.push(input_stream);
    // output first, so the first sample heard is not later than the first one captured
    for s in &streams {
        s.play().map_err(|e| format!("{name}: {e}"))?;
    }
    Ok((streams, sr, name))
}

fn report(sh: &Arc<Shared>) -> impl FnMut(cpal::Error) + Send + 'static {
    let sh = sh.clone();
    move |e: cpal::Error| {
        let fatal = !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied);
        if fatal {
            lock(&sh.error).get_or_insert_with(|| e.to_string());
        }
    }
}

fn in_stream<T>(device: &cpal::Device, cfg: &cpal::StreamConfig, pick: Channels, max: usize, sh: &Arc<Shared>) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let s = sh.clone();
    let mut tmp: Vec<f32> = vec![];
    device.build_input_stream::<T, _, _>(
        cfg.clone(),
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            {
                let mut first = lock(&s.captured);
                if first.is_none() {
                    let ts = info.timestamp();
                    let lag = ts.callback.checked_duration_since(ts.capture).unwrap_or_default();
                    *first = Instant::now().checked_sub(lag).or(Some(Instant::now()));
                }
            }
            tmp.clear();
            tmp.extend(data.iter().map(|x| x.to_sample::<f32>()));
            let mut frames = lock(&s.frames);
            if frames.len() >= max {
                return;
            }
            let room = (max - frames.len()) * ch;
            let peak = push_frames(&mut frames, &tmp[..tmp.len().min(room)], ch, pick);
            s.count.store(frames.len(), Ordering::Relaxed);
            let old = f32::from_bits(s.peak.load(Ordering::Relaxed));
            if peak > old {
                s.peak.store(peak.to_bits(), Ordering::Relaxed);
            }
        },
        report(sh),
        None,
    )
}

fn out_stream<T>(device: &cpal::Device, cfg: &cpal::StreamConfig, mix: Arc<Audio>, mut pos: usize, sh: &Arc<Shared>) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let s = sh.clone();
    device.build_output_stream::<T, _, _>(
        cfg.clone(),
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            {
                let mut first = lock(&s.heard);
                if first.is_none() {
                    let ts = info.timestamp();
                    let ahead = ts.playback.checked_duration_since(ts.callback).unwrap_or_default();
                    *first = Some(Instant::now() + ahead);
                }
            }
            for f in data.chunks_exact_mut(ch) {
                let [l, r] = mix.frames.get(pos).copied().unwrap_or([0.0, 0.0]);
                pos += 1;
                for (c, out) in f.iter_mut().enumerate() {
                    let v = match (ch, c) {
                        (1, _) => (l + r) * 0.5,
                        (_, 0) => l,
                        (_, 1) => r,
                        _ => 0.0,
                    };
                    *out = T::from_sample(v);
                }
            }
        },
        report(sh),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sr: u32, hz: f64, secs: f64) -> Audio {
        let n = (sr as f64 * secs) as usize;
        Audio { sr, frames: (0..n).map(|i| { let v = (2.0 * std::f64::consts::PI * hz * i as f64 / sr as f64).sin() as f32 * 0.5; [v, v] }).collect() }
    }

    #[test]
    fn device_samples_become_stereo_frames_with_the_chosen_channels() {
        let data = [0.1, -0.2, 0.3, 0.4, -0.5, 0.6]; // 3 channels, 2 frames
        let mut out = vec![];
        let peak = push_frames(&mut out, &data, 3, Channels::Stereo);
        assert_eq!(out, vec![[0.1, -0.2], [0.4, -0.5]]);
        assert_eq!(peak, 0.5);
        out.clear();
        push_frames(&mut out, &data, 3, Channels::First);
        assert_eq!(out, vec![[0.1, 0.1], [0.4, 0.4]]);
        out.clear();
        push_frames(&mut out, &data, 3, Channels::Second);
        assert_eq!(out, vec![[-0.2, -0.2], [-0.5, -0.5]]);
        out.clear();
        push_frames(&mut out, &[0.25, -0.75], 1, Channels::Stereo);
        assert_eq!(out, vec![[0.25, 0.25], [-0.75, -0.75]], "a mono device is duplicated");
        out.clear();
        push_frames(&mut out, &[0.25, -0.75], 1, Channels::Second);
        assert_eq!(out, vec![[0.25, 0.25], [-0.75, -0.75]], "channel 2 of a mono device falls back to 1");
    }

    #[test]
    fn resampling_keeps_length_pitch_and_level() {
        let a = sine(44_100, 1000.0, 1.0);
        let b = resample(&a, 48_000);
        assert_eq!(b.sr, 48_000);
        assert!((b.len() as i64 - 48_000).abs() <= 1, "{}", b.len());
        // zero crossings count the pitch: 1 kHz = ~2000 crossings a second
        let zc = b.frames.windows(2).filter(|w| (w[0][0] >= 0.0) != (w[1][0] >= 0.0)).count();
        assert!((1995..=2005).contains(&zc), "{zc}");
        let peak = b.frames.iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!((peak - 0.5).abs() < 0.005, "{peak}");
        // against the exact sine at 48 kHz: the cubic error stays far below audibility here
        let exact = sine(48_000, 1000.0, 1.0);
        let err = b.frames[4..b.len() - 4].iter().zip(&exact.frames[4..]).map(|(x, y)| (x[0] - y[0]).abs()).fold(0.0, f32::max);
        assert!(err < 2e-3, "max error {err}");
        assert_eq!(resample(&exact, 48_000), exact, "same rate = same audio");
    }

    #[test]
    fn an_overdub_that_starts_before_zero_is_trimmed() {
        let mut a = Audio { sr: 10, frames: (0..20).map(|i| [i as f32, 0.0]).collect() };
        assert_eq!(trim_before_zero(&mut a, 1.5), 1.5);
        assert_eq!(a.len(), 20);
        assert_eq!(trim_before_zero(&mut a, -0.3), 0.0);
        assert_eq!(a.frames[0][0], 3.0, "the first 0.3 s are cut");
        assert_eq!(trim_before_zero(&mut a, -5.0), 0.0);
        assert!(a.is_empty());
    }

    #[test]
    fn signed_seconds_between_instants() {
        let t = Instant::now();
        let later = t + Duration::from_millis(250);
        assert!((signed_secs(later, t) - 0.25).abs() < 1e-9);
        assert!((signed_secs(t, later) + 0.25).abs() < 1e-9);
    }

    #[test]
    fn a_recording_becomes_a_take_with_one_24_bit_variant() {
        let root = std::env::temp_dir().join(format!("nusic-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = sine(48_000, 440.0, 0.5);
        let id = write_take(&root, "Vocal take", &a, "USB Mic", 44_100, Some(92.04)).unwrap();
        let dir = root.join(&id);
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
        assert_eq!((meta["title"].as_str(), meta["engine"].as_str()), (Some("Vocal take"), Some("recording")));
        assert_eq!(meta["spec"]["task"]["type"], "record");
        assert_eq!(meta["spec"]["task"]["device_sample_rate"], 44_100);
        assert_eq!(meta["spec"]["bpm"], 92.0);
        assert_eq!(meta["variants"][0]["file"], "recording.wav");
        assert!(meta["variants"][0].get("qc").is_some(), "recordings get the automatic check");
        let back = audio::decode(&dir.join("recording.wav")).unwrap();
        assert_eq!((back.sr, back.len()), (48_000, 24_000));
        let err = back.frames.iter().zip(&a.frames).map(|(x, y)| (x[0] - y[0]).abs()).fold(0.0, f32::max);
        assert!(err < 1e-6, "24-bit: {err}");
        assert!(std::fs::read_dir(&root).unwrap().count() == 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stop_without_a_recording_is_an_error() {
        let r = Recorder::default();
        assert_eq!(r.status(), Status::default());
        let input = StopInput { keep: true, title: String::new(), latency_ms: 0.0, bpm: None };
        assert!(r.stop(Path::new("/nonexistent"), &input).is_err());
    }

    /// On a machine with a microphone: `NUSIC_TEST_RECORD=1 cargo test record -- --ignored`.
    #[test]
    #[ignore]
    fn records_half_a_second_from_the_default_input() {
        if std::env::var("NUSIC_TEST_RECORD").is_err() {
            return;
        }
        println!("inputs: {:?}", devices().unwrap());
        let root = std::env::temp_dir().join(format!("nusic-rec-dev-{}", std::process::id()));
        let r = Recorder::default();
        let play = Arc::new(sine(48_000, 440.0, 2.0));
        let st = r.start(StartInput { from: 0.5, play: Some(PathBuf::new()), ..Default::default() }, Some(play)).unwrap();
        assert!(st.recording && st.overdub);
        std::thread::sleep(Duration::from_millis(500));
        println!("status: {:?}", r.status());
        let input = StopInput { keep: true, title: "device test".into(), latency_ms: 0.0, bpm: None };
        let got = r.stop(&root, &input).unwrap().unwrap();
        println!("recorded: {got:?}");
        assert!((0.3..0.8).contains(&got.seconds), "{got:?}");
        assert!((0.3..0.8).contains(&got.start), "overdub start near the playhead: {got:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
