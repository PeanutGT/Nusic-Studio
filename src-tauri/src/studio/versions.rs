//! Saved versions (milestone E5): named snapshots of a mix or of a variant's edit list.
//!
//! A version folder holds `<n>.json` files: `{n, saved_at, label, auto, summary, payload}`.
//! Mixes keep theirs in `<workspace>/mixes/<id>.versions/`, edit lists in
//! `<take>/edits/v<N>.versions/`. Restoring is done by the caller (the app applies the payload as
//! a normal change, so undo still works); before that it saves the current state as an automatic
//! version, so nothing is lost by restoring.

use super::json::{read_json, write_json};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Kept per mix or edit list. Past this the oldest automatic versions go first, then the oldest.
pub const MAX_VERSIONS: usize = 100;
pub const MAX_LABEL: usize = 80;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VersionInfo {
    pub n: u64,
    pub saved_at: String,
    pub label: String,
    /// Saved by the app (before a restore), not by the person.
    pub auto: bool,
    /// Small description for the list (track and clip counts, number of edits...).
    pub summary: Value,
}

fn file(dir: &Path, n: u64) -> PathBuf {
    dir.join(format!("{n}.json"))
}

fn numbers(dir: &Path) -> Vec<u64> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut ns: Vec<u64> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "json").then(|| p.file_stem()?.to_str()?.parse().ok())?
        })
        .collect();
    ns.sort_unstable();
    ns
}

fn info(v: &Value) -> Option<VersionInfo> {
    Some(VersionInfo {
        n: v["n"].as_u64()?,
        saved_at: v["saved_at"].as_str().unwrap_or("").to_string(),
        label: v["label"].as_str().unwrap_or("").to_string(),
        auto: v["auto"].as_bool().unwrap_or(false),
        summary: v.get("summary").cloned().unwrap_or(Value::Null),
    })
}

/// Save `payload` as the next version and drop the oldest past `MAX_VERSIONS`.
pub fn save(dir: &Path, label: &str, auto: bool, summary: Value, payload: Value) -> Result<VersionInfo, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let n = numbers(dir).last().copied().unwrap_or(0) + 1;
    let label: String = label.trim().chars().take(MAX_LABEL).collect();
    let saved_at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let doc = json!({"n": n, "saved_at": saved_at, "label": label, "auto": auto, "summary": summary, "payload": payload});
    write_json(&file(dir, n), &doc).map_err(|e| format!("cannot save the version: {e}"))?;
    prune(dir);
    Ok(info(&doc).expect("just built"))
}

fn prune(dir: &Path) {
    let mut all = list(dir);
    while all.len() > MAX_VERSIONS {
        // oldest automatic version first, else the oldest of all (`list` is newest first)
        let i = all.iter().rposition(|v| v.auto).unwrap_or(all.len() - 1);
        let _ = std::fs::remove_file(file(dir, all[i].n));
        all.remove(i);
    }
}

/// Versions, newest first. Unreadable files are skipped.
pub fn list(dir: &Path) -> Vec<VersionInfo> {
    let mut out: Vec<VersionInfo> = numbers(dir).into_iter().filter_map(|n| info(&read_json(&file(dir, n)).ok()??)).collect();
    out.reverse();
    out
}

/// The saved payload of version `n`.
pub fn payload(dir: &Path, n: u64) -> Result<Value, String> {
    let v = read_json(&file(dir, n))?.ok_or_else(|| format!("version {n} does not exist"))?;
    Ok(v["payload"].clone())
}

pub fn delete(dir: &Path, n: u64) -> Result<bool, String> {
    let f = file(dir, n);
    if !f.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&f).map_err(|e| format!("cannot delete version {n}: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nusic-versions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn versions_are_numbered_listed_newest_first_and_read_back() {
        let d = tmp("basic");
        assert!(list(&d).is_empty());
        let a = save(&d, "  first  ", false, json!({"edits": 1}), json!({"ops": [1]})).unwrap();
        let b = save(&d, "second", true, json!(null), json!({"ops": [1, 2]})).unwrap();
        assert_eq!((a.n, a.label.as_str(), b.n, b.auto), (1, "first", 2, true));
        let l = list(&d);
        assert_eq!(l.iter().map(|v| v.n).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(l[1].summary, json!({"edits": 1}));
        assert_eq!(payload(&d, 2).unwrap(), json!({"ops": [1, 2]}));
        assert!(payload(&d, 9).is_err());
        assert!(delete(&d, 1).unwrap());
        assert!(!delete(&d, 1).unwrap());
        assert_eq!(save(&d, "", false, json!(null), json!(0)).unwrap().n, 3, "numbers are not reused");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn long_labels_are_cut_and_old_automatic_versions_go_first() {
        let d = tmp("prune");
        let long = "長".repeat(200);
        assert_eq!(save(&d, &long, false, json!(null), json!(0)).unwrap().label.chars().count(), MAX_LABEL);
        save(&d, "auto", true, json!(null), json!(0)).unwrap();
        for i in 0..MAX_VERSIONS - 1 {
            save(&d, &format!("v{i}"), false, json!(null), json!(0)).unwrap();
        }
        let l = list(&d);
        assert_eq!(l.len(), MAX_VERSIONS);
        assert!(l.iter().all(|v| !v.auto), "the automatic version was dropped first");
        assert_eq!(l.last().unwrap().n, 1, "the person's oldest version is kept");
        let _ = std::fs::remove_dir_all(&d);
    }
}
