//! ACE-Step 1.5 **base** model: the optional checkpoint the audio tasks lego (G2), complete (G3)
//! and extract (G4) need. turbo and sft cannot run them (ACE-Step 1.5 model zoo).
//!
//! Facts checked against ACE-Step 1.5 at the commit setup pins (`setup::ACE_REF`) and on the
//! Hugging Face repo (see docs/creation-plan.md, "G2 實作"):
//! - checkpoint folder `acestep-v15-base` (`acestep/model_downloader.py` SUBMODEL_REGISTRY,
//!   repo `ACE-Step/acestep-v15-base`); `AceStepHandler.initialize_service(config_path=...)` loads
//!   `<checkpoints>/<config_path>`, so the worker selects it by passing the folder name as
//!   `dit_model`.
//! - task prompts (`acestep/constants.py` TASK_INSTRUCTIONS, filled by
//!   `TaskUtilsMixin.generate_instruction`): the track name is upper-cased, complete joins its
//!   classes with " | ".
//! - 50 steps with CFG (model card); the base model has the same 4.79 GB weights file as turbo.
//!
//! The download is ours (not ACE-Step's `snapshot_download`) so it can show its size, resume from
//! `.part` files after a cancel or a closed app, and never leave a half folder that ACE-Step
//! would take for an installed model: files land in `.acestep-v15-base.download/` (a dot folder,
//! which the worker's installed-model scan skips) and the folder is renamed once complete.

use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Checkpoint folder name = the `config_path` / `dit_model` ACE-Step loads.
pub const NAME: &str = "acestep-v15-base";
pub const REPO: &str = "ACE-Step/acestep-v15-base";
/// Hugging Face revision the file list and sizes were read from (2026-02-06).
pub const REVISION: &str = "e432212fec32b8965a14ffa57ae653438d6abd14";
pub const ENDPOINT: &str = "https://huggingface.co";
/// Files of the revision, with their sizes in bytes (`.gitattributes` left out).
pub const FILES: [(&str, u64); 7] = [
    ("config.json", 1_940),
    ("configuration_acestep_v15.py", 13_130),
    ("modeling_acestep_v15_base.py", 95_545),
    ("apg_guidance.py", 7_956),
    ("silence_latent.pt", 3_841_215),
    ("README.md", 5_498),
    ("model.safetensors", 4_787_825_604),
];
/// Model card: base runs 50 steps with classifier-free guidance.
pub const STEPS: u32 = 50;
pub const GUIDANCE: f64 = 7.0;
/// Room the download wants on top of its own size.
const DISK_MARGIN_BYTES: u64 = 500_000_000;

/// The 12 track classes of lego and extract (ACE-Step `TRACK_NAMES`, same order).
pub const TRACK_CLASSES: [&str; 12] =
    ["woodwinds", "brass", "fx", "synth", "strings", "percussion", "keyboard", "guitar", "bass", "drums", "backing_vocals", "vocals"];

/// Audio tasks only the base model can run.
pub const BASE_TASKS: [&str; 3] = ["lego", "extract", "complete"];

pub type Files = &'static [(&'static str, u64)];

pub fn total_bytes() -> u64 {
    total_of(&FILES)
}

fn total_of(files: Files) -> u64 {
    files.iter().map(|(_, n)| n).sum()
}

pub fn check_class(name: &str) -> Result<(), String> {
    if TRACK_CLASSES.contains(&name) { Ok(()) } else { Err(format!("unknown track class '{name}' (one of {})", TRACK_CLASSES.join(", "))) }
}

/// The instruction ACE-Step builds for a task (`generate_instruction`), for the spec and as the
/// worker's fallback when the handler has no `generate_instruction`.
pub fn instruction(task: &str, classes: &[&str]) -> Result<String, String> {
    for c in classes {
        check_class(c)?;
    }
    let upper = |c: &&str| c.to_uppercase();
    Ok(match (task, classes) {
        ("lego", [c]) => format!("Generate the {} track based on the audio context:", upper(c)),
        ("extract", [c]) => format!("Extract the {} track from the audio:", upper(c)),
        ("complete", []) => "Complete the input track:".into(),
        ("complete", cs) => format!("Complete the input track with {}:", cs.iter().map(upper).collect::<Vec<_>>().join(" | ")),
        ("lego" | "extract", _) => return Err(format!("{task} takes exactly one track class")),
        _ => return Err(format!("'{task}' is not a base-model task")),
    })
}

/// What the spec's `engine_params` must carry so the job runs on the base model.
pub fn engine_params() -> Value {
    json!({"dit_model": NAME, "inference_steps": STEPS, "guidance_scale": GUIDANCE})
}

pub fn model_dir(ckpt: &Path) -> PathBuf {
    ckpt.join(NAME)
}

pub fn staging_dir(ckpt: &Path) -> PathBuf {
    ckpt.join(format!(".{NAME}.download"))
}

/// Installed: the folder holds the config and a full-size weights file (ours, or ACE-Step's own
/// downloader's).
pub fn installed(ckpt: &Path) -> bool {
    installed_of(ckpt, &FILES)
}

fn installed_of(ckpt: &Path, files: Files) -> bool {
    let d = model_dir(ckpt);
    let weights = files.iter().find(|(f, _)| *f == "model.safetensors").map_or(0, |(_, n)| *n);
    d.join("config.json").is_file() && std::fs::metadata(d.join("model.safetensors")).is_ok_and(|m| m.len() == weights)
}

/// Bytes already on disk in the staging folder (finished files and `.part` files).
pub fn downloaded_bytes(ckpt: &Path) -> u64 {
    downloaded_of(ckpt, &FILES)
}

fn downloaded_of(ckpt: &Path, files: Files) -> u64 {
    let s = staging_dir(ckpt);
    files
        .iter()
        .map(|(f, n)| {
            let done = std::fs::metadata(s.join(f)).map(|m| m.len()).ok();
            let part = std::fs::metadata(s.join(format!("{f}.part"))).map(|m| m.len()).unwrap_or(0);
            done.unwrap_or(part).min(*n)
        })
        .sum()
}

/// `HF_ENDPOINT` (a mirror) when set, else huggingface.co.
pub fn endpoint() -> String {
    std::env::var("HF_ENDPOINT").ok().map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| ENDPOINT.into())
}

pub fn file_url(endpoint: &str, file: &str) -> String {
    format!("{endpoint}/{REPO}/resolve/{REVISION}/{file}")
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Status {
    pub installed: bool,
    pub name: &'static str,
    /// Size of the whole download, bytes.
    pub total_bytes: u64,
    /// Already on disk (resumes from here).
    pub have_bytes: u64,
    pub downloading: bool,
    pub error: Option<String>,
    pub folder: String,
    pub disk_free_gb: Option<f64>,
}

/// Downloads one file, resuming its `.part`; `progress(done, total)` as bytes arrive.
pub type Fetch<'a> = &'a dyn Fn(&str, &Path, &AtomicBool, &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String>;

pub struct BaseModel {
    /// (downloading, bytes done, last error)
    state: Mutex<(bool, u64, Option<String>)>,
    cancel: AtomicBool,
    files: Files,
}

impl Default for BaseModel {
    fn default() -> Self {
        Self::with_files(&FILES)
    }
}

impl BaseModel {
    /// A download of other files (tests: small stand-ins for the 4.8 GB weights).
    pub fn with_files(files: Files) -> Self {
        Self { state: Mutex::default(), cancel: AtomicBool::new(false), files }
    }

    pub fn status(&self, ckpt: &Path) -> Status {
        let (downloading, done, error) = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let installed = installed_of(ckpt, self.files);
        let total = total_of(self.files);
        Status {
            installed,
            name: NAME,
            total_bytes: total,
            have_bytes: if installed { total } else if downloading { done } else { downloaded_of(ckpt, self.files) },
            downloading,
            error,
            folder: model_dir(ckpt).to_string_lossy().into_owned(),
            disk_free_gb: crate::setup::disk_free_gb(ckpt),
        }
    }

    pub fn is_downloading(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    /// Stop the download; the `.part` file stays for the next try.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Download every file into the staging folder, check the sizes, then move the folder into
    /// place. Blocking: run it on a worker thread; `status` shows the progress meanwhile.
    pub fn install(&self, ckpt: &Path, endpoint: &str, fetch: Fetch) -> Result<(), String> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.0 {
                return Err("the base model is already downloading".into());
            }
            *st = (true, downloaded_of(ckpt, self.files), None);
        }
        self.cancel.store(false, Ordering::Relaxed);
        let r = self.run(ckpt, endpoint, fetch);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *st = (false, 0, r.as_ref().err().cloned());
        r
    }

    fn run(&self, ckpt: &Path, endpoint: &str, fetch: Fetch) -> Result<(), String> {
        if installed_of(ckpt, self.files) {
            return Ok(());
        }
        let need = total_of(self.files).saturating_sub(downloaded_of(ckpt, self.files)) + DISK_MARGIN_BYTES;
        if let Some(gb) = crate::setup::disk_free_gb(ckpt)
            && gb * 1024f64.powi(3) < need as f64
        {
            return Err(format!("not enough disk space: {gb:.1} GB free, the base model needs {:.1} GB more", need as f64 / 1024f64.powi(3)));
        }
        let staging = staging_dir(ckpt);
        std::fs::create_dir_all(&staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;
        let mut before = 0u64;
        for &(file, size) in self.files {
            let dest = staging.join(file);
            fetch(&file_url(endpoint, file), &dest, &self.cancel, &mut |done, _| {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).1 = before + done.min(size);
            })?;
            let got = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            if got != size {
                let _ = std::fs::remove_file(&dest);
                return Err(format!("{file}: got {got} bytes, expected {size}; it will be downloaded again"));
            }
            before += size;
        }
        let dir = model_dir(ckpt);
        if dir.exists() {
            // an incomplete folder from ACE-Step's own downloader: keep it aside, never delete
            let aside = ckpt.join(format!(".{NAME}.incomplete-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            std::fs::rename(&dir, &aside).map_err(|e| format!("cannot move the incomplete {} aside: {e}", dir.display()))?;
        }
        std::fs::rename(&staging, &dir).map_err(|e| format!("cannot move the base model into place: {e}"))
    }
}

/// Rough run time of one base-model task, seconds, before G0 measures it. From the 4 GB numbers
/// the worker already uses: turbo diffusion 5.5 s for 120 s x 8 steps; CFG doubles each step;
/// loading the 4.8 GB weights and the DiT offload moves 30-67 s (90 s assumed, the model swaps
/// with turbo).
pub fn estimate_seconds(audio_seconds: f64) -> f64 {
    let per_unit = 5.5 / (120.0 * 8.0);
    90.0 + per_unit * 2.0 * STEPS as f64 * audio_seconds.max(0.0) + 0.1 * audio_seconds.max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nusic-base-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn instructions_match_ace_step_task_prompts() {
        assert_eq!(instruction("lego", &["strings"]).unwrap(), "Generate the STRINGS track based on the audio context:");
        assert_eq!(instruction("extract", &["backing_vocals"]).unwrap(), "Extract the BACKING_VOCALS track from the audio:");
        assert_eq!(instruction("complete", &["drums", "bass", "guitar"]).unwrap(), "Complete the input track with DRUMS | BASS | GUITAR:");
        assert_eq!(instruction("complete", &[]).unwrap(), "Complete the input track:");
        assert!(instruction("lego", &["kazoo"]).is_err());
        assert!(instruction("lego", &["drums", "bass"]).is_err());
        assert!(instruction("cover", &["drums"]).is_err());
    }

    #[test]
    fn the_download_is_the_pinned_revision_on_the_hub() {
        assert_eq!(total_bytes(), 4_791_790_888);
        assert_eq!(file_url(ENDPOINT, "config.json"), format!("https://huggingface.co/ACE-Step/acestep-v15-base/resolve/{REVISION}/config.json"));
        assert_eq!(engine_params()["dit_model"], NAME);
        assert_eq!(engine_params()["inference_steps"], 50);
        assert_eq!(TRACK_CLASSES.len(), 12);
    }

    /// Small stand-ins for the real files (same names, so the weights check applies).
    const SMALL: [(&str, u64); 3] = [("config.json", 40), ("silence_latent.pt", 300), ("model.safetensors", 5_000)];

    /// Writes each file's bytes, resuming a `.part`; fails `fail_on` once half-way.
    fn fake_fetch<'a>(fail_on: &'static str, failed: &'a AtomicBool) -> impl Fn(&str, &Path, &AtomicBool, &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> + 'a {
        move |url, dest, _cancel, progress| {
            let name = url.rsplit('/').next().unwrap();
            let size = SMALL.iter().find(|(f, _)| *f == name).unwrap().1;
            if dest.is_file() {
                return Ok(());
            }
            let part = dest.with_file_name(format!("{name}.part"));
            if name == fail_on && !failed.swap(true, Ordering::Relaxed) {
                std::fs::write(&part, vec![1u8; 100]).unwrap();
                return Err("download interrupted after 100 bytes".into());
            }
            let have = std::fs::read(&part).map(|b| b.len() as u64).unwrap_or(0);
            progress(have, Some(size));
            std::fs::write(dest, vec![1u8; size as usize]).unwrap();
            let _ = std::fs::remove_file(&part);
            progress(size, Some(size));
            Ok(())
        }
    }

    #[test]
    fn download_goes_through_staging_and_resumes_after_a_failure() {
        let ckpt = temp("dl");
        let bm = BaseModel::with_files(&SMALL);
        let failed = AtomicBool::new(false);
        let fetch = fake_fetch("silence_latent.pt", &failed);
        let e = bm.install(&ckpt, "http://x", &fetch).unwrap_err();
        assert!(e.contains("interrupted"), "{e}");
        assert!(!model_dir(&ckpt).exists(), "no half model folder that ACE-Step would load");
        let st = bm.status(&ckpt);
        assert!(!st.installed && !st.downloading && st.error.is_some());
        assert_eq!(st.have_bytes, 40 + 100, "finished files and the .part count");
        assert_eq!(st.total_bytes, 5_340);
        bm.install(&ckpt, "http://x", &fetch).unwrap();
        assert!(installed_of(&ckpt, &SMALL));
        assert!(!installed(&ckpt), "the real check wants the real weights size");
        assert!(!staging_dir(&ckpt).exists());
        let st = bm.status(&ckpt);
        assert_eq!((st.installed, st.have_bytes, st.error.clone()), (true, 5_340, None));
        let _ = std::fs::remove_dir_all(&ckpt);
    }

    #[test]
    fn a_short_file_is_refused_and_an_old_folder_is_kept_aside() {
        let ckpt = temp("short");
        std::fs::create_dir_all(model_dir(&ckpt)).unwrap();
        std::fs::write(model_dir(&ckpt).join("config.json"), "{}").unwrap();
        assert!(!installed_of(&ckpt, &SMALL), "no weights: not installed");
        let bm = BaseModel::with_files(&SMALL);
        let short = |_: &str, dest: &Path, _: &AtomicBool, _: &mut dyn FnMut(u64, Option<u64>)| -> Result<(), String> {
            std::fs::write(dest, b"x").map_err(|e| e.to_string())
        };
        let e = bm.install(&ckpt, "http://x", &short).unwrap_err();
        assert!(e.contains("expected 40"), "{e}");
        let failed = AtomicBool::new(true);
        bm.install(&ckpt, "http://x", &fake_fetch("", &failed)).unwrap();
        assert!(installed_of(&ckpt, &SMALL));
        let aside = std::fs::read_dir(&ckpt).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".incomplete-")).count();
        assert_eq!(aside, 1, "the user's old folder is moved, not deleted");
        let _ = std::fs::remove_dir_all(&ckpt);
    }

    #[test]
    fn estimate_grows_with_length() {
        let (a, b) = (estimate_seconds(60.0), estimate_seconds(120.0));
        assert!(a > 90.0 && b > a);
        assert!((b - 90.0 - 0.1 * 120.0 - 68.75).abs() < 0.01, "{b}");
    }
}
