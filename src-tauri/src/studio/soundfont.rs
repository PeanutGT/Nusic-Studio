//! SoundFonts for MIDI tracks (milestone E6d).
//!
//! Banks live in `<workspace>/soundfonts/`. The default bank, GeneralUser GS (about 32 MB, free
//! to use in software and music), is downloaded on first use; any other `.sf2` dropped in that
//! folder can be picked per MIDI track. Loaded banks are kept in memory (the two most recent).

use rustysynth::SoundFont;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_FILE: &str = "GeneralUser-GS.sf2";
pub const DEFAULT_URL: &str = "https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/main/GeneralUser-GS.sf2";

pub fn dir(ws: &Path) -> PathBuf {
    ws.join("soundfonts")
}

/// A bank file name as stored in a MIDI part: a plain `.sf2` name inside the folder.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".sf2") {
        return Err(format!("'{name}' is not a SoundFont file name"));
    }
    Ok(())
}

/// True when the file starts like a SoundFont 2 bank (`RIFF....sfbk`).
pub fn looks_like_sf2(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 12];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head[..4] == b"RIFF" && &head[8..] == b"sfbk"
}

#[derive(Debug, Clone, Serialize)]
pub struct BankFile {
    pub file: String,
    pub mb: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    /// Banks in the folder, default first.
    pub banks: Vec<BankFile>,
    pub default_installed: bool,
    pub folder: String,
    /// Download in progress: bytes done and total (when known).
    pub downloading: Option<(u64, Option<u64>)>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct SoundFonts {
    loaded: Mutex<Vec<(PathBuf, Arc<SoundFont>)>>,
    download: Mutex<(Option<(u64, Option<u64>)>, Option<String>)>,
    cancel: AtomicBool,
}

impl SoundFonts {
    pub fn status(&self, ws: &Path) -> Status {
        let d = dir(ws);
        let mut banks: Vec<BankFile> = std::fs::read_dir(&d)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let file = e.file_name().to_string_lossy().into_owned();
                        let len = e.metadata().ok()?.len();
                        check_name(&file).ok().map(|_| BankFile { file, mb: (len as f64 / 1e6 * 10.0).round() / 10.0 })
                    })
                    .collect()
            })
            .unwrap_or_default();
        banks.sort_by_key(|b| (b.file != DEFAULT_FILE, b.file.to_lowercase()));
        let (downloading, error) = self.download.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Status { default_installed: banks.iter().any(|b| b.file == DEFAULT_FILE), banks, folder: d.to_string_lossy().into_owned(), downloading, error }
    }

    /// Download the default bank (blocking; call from a worker thread). Progress shows in `status`.
    pub fn install(&self, ws: &Path, url: &str) -> Result<(), String> {
        self.cancel.store(false, Ordering::Relaxed);
        let dest = dir(ws).join(DEFAULT_FILE);
        *self.download.lock().unwrap_or_else(|e| e.into_inner()) = (Some((0, None)), None);
        let r = crate::setup::download::download(url, &dest, &self.cancel, &mut |done, total| {
            self.download.lock().unwrap_or_else(|e| e.into_inner()).0 = Some((done, total));
        })
        .and_then(|_| {
            if looks_like_sf2(&dest) {
                Ok(())
            } else {
                let _ = std::fs::remove_file(&dest);
                Err("the downloaded file is not a SoundFont".to_string())
            }
        });
        *self.download.lock().unwrap_or_else(|e| e.into_inner()) = (None, r.as_ref().err().cloned());
        r
    }

    pub fn is_downloading(&self) -> bool {
        self.download.lock().unwrap_or_else(|e| e.into_inner()).0.is_some()
    }

    /// The bank for a MIDI part (`None` = the default), loading it on first use.
    pub fn get(&self, ws: &Path, name: Option<&str>) -> Result<Arc<SoundFont>, String> {
        let name = name.unwrap_or(DEFAULT_FILE);
        check_name(name)?;
        let path = dir(ws).join(name);
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = loaded.iter().position(|(p, _)| *p == path) {
            let hit = loaded.remove(i);
            loaded.push(hit.clone());
            return Ok(hit.1);
        }
        if !path.is_file() {
            return Err(if name == DEFAULT_FILE { "the SoundFont for MIDI tracks is not installed yet".into() } else { format!("SoundFont {name} is not in the soundfonts folder") });
        }
        let mut file = std::io::BufReader::new(std::fs::File::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?);
        let sf = Arc::new(SoundFont::new(&mut file).map_err(|e| format!("cannot read {name}: {e:?}"))?);
        loaded.push((path, sf.clone()));
        if loaded.len() > 2 {
            loaded.remove(0);
        }
        Ok(sf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_must_be_plain_sf2_files() {
        assert!(check_name("GeneralUser-GS.sf2").is_ok());
        assert!(check_name("My Piano.SF2").is_ok());
        for bad in ["", "../x.sf2", "a/b.sf2", "a\\b.sf2", ".hidden.sf2", "piano.sf3", "piano"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn status_lists_banks_default_first_and_missing_banks_are_reported() {
        let ws = std::env::temp_dir().join(format!("nusic-sf-{}", std::process::id()));
        let d = dir(&ws);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.sf2"), b"RIFF\0\0\0\0sfbk").unwrap();
        std::fs::write(d.join(DEFAULT_FILE), b"RIFF\0\0\0\0sfbk").unwrap();
        std::fs::write(d.join("notes.txt"), b"x").unwrap();
        let s = SoundFonts::default().status(&ws);
        assert_eq!(s.banks.iter().map(|b| b.file.as_str()).collect::<Vec<_>>(), vec![DEFAULT_FILE, "a.sf2"]);
        assert!(s.default_installed && looks_like_sf2(&d.join("a.sf2")) && !looks_like_sf2(&d.join("notes.txt")));
        let err = SoundFonts::default().get(&ws, Some("missing.sf2")).err().unwrap();
        assert!(err.contains("missing.sf2"));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
