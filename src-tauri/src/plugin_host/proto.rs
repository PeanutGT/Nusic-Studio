//! What the app and the plugin-host process say to each other.
//!
//! Requests are JSON lines on the host's stdin. Replies and events are JSON lines on its stdout,
//! each starting with [`MARK`]: plugins may print to stdout too, and those lines are ignored.
//! Audio goes through files (raw little-endian `f32`, interleaved stereo), never the pipe.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Prefix of every protocol line the host writes.
pub const MARK: &str = "\u{1e}nusic-plugin ";
/// The argument that turns the app's executable into the plugin host.
pub const HOST_ARG: &str = "--plugin-host";
/// Frames per `process` call in offline rendering.
pub const BLOCK: usize = 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Vst3,
    Clap,
}

/// A plugin found by a scan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginInfo {
    pub format: Format,
    /// The `.vst3` bundle or file, or the `.clap` file.
    pub path: String,
    /// VST3 class id (32 hex digits) or CLAP plugin id.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// Instruments are listed but not used yet (effects only).
    #[serde(default)]
    pub instrument: bool,
}

/// One plugin in an effect chain, as saved in an edit list or a mix.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Slot {
    pub format: Format,
    pub path: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// The plugin's own state (base64), as it gave it; `None` = its defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Find plugins in `dirs` (plus the standard folders). `skip` = files that crashed a scan.
    Scan {
        #[serde(default)]
        dirs: Vec<String>,
        #[serde(default)]
        skip: Vec<String>,
    },
    /// Run `input` (raw f32 stereo at `sr`) through the chain into `output`, same length.
    Render { chain: Vec<Slot>, sr: u32, input: String, output: String },
    /// Open the plugin's own window for `key`, or bring it to the front. While it is open the
    /// host sends `state` events (`{key, state}`) when the plugin's state changes, and `closed`
    /// (`{key, state}`) when the window closes. `headless` = no window (tests).
    Open {
        key: String,
        slot: Slot,
        #[serde(default)]
        title: String,
        #[serde(default)]
        headless: bool,
    },
    /// Close the window for `key` (a `closed` event follows).
    Close { key: String },
    /// Change a parameter as the plugin's window would (tests). `value` is normalized (VST3) or
    /// plain (CLAP).
    SetParam { key: String, param: u32, value: f64 },
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope {
    pub id: u64,
    #[serde(flatten)]
    pub req: Request,
}

/// A line from the host: a reply (`id` with `ok` or `err`) or an event (`event`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Raw interleaved stereo `f32` file I/O (the audio exchange format).
pub fn write_raw(path: &std::path::Path, frames: &[[f32; 2]]) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(frames.len() * 8);
    for f in frames {
        bytes.extend_from_slice(&f[0].to_le_bytes());
        bytes.extend_from_slice(&f[1].to_le_bytes());
    }
    std::fs::write(path, bytes)
}

pub fn read_raw(path: &std::path::Path) -> std::io::Result<Vec<[f32; 2]>> {
    let bytes = std::fs::read(path)?;
    Ok(bytes
        .chunks_exact(8)
        .map(|c| [f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]])])
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged_json_lines() {
        let e = Envelope { id: 7, req: Request::Scan { dirs: vec!["D:/VST".into()], skip: vec![] } };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(s, r#"{"id":7,"cmd":"scan","dirs":["D:/VST"],"skip":[]}"#);
        assert_eq!(serde_json::from_str::<Envelope>(&s).unwrap(), e);
        let slot: Slot = serde_json::from_str(r#"{"format":"clap","path":"a.clap","id":"x"}"#).unwrap();
        assert!(!slot.bypass && slot.state.is_none());
        assert_eq!(serde_json::to_string(&slot).unwrap(), r#"{"format":"clap","path":"a.clap","id":"x","name":""}"#);
    }

    #[test]
    fn raw_audio_round_trips() {
        let p = std::env::temp_dir().join(format!("nusic-raw-{}.f32", std::process::id()));
        let frames = vec![[0.25, -1.0], [1e-7, 3.5]];
        write_raw(&p, &frames).unwrap();
        assert_eq!(read_raw(&p).unwrap(), frames);
        let _ = std::fs::remove_file(p);
    }
}
