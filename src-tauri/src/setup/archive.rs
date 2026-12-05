//! Unpacking downloaded zip files.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Extract `zip` into `dest`. When every entry sits under one top folder (GitHub source
/// archives: `ACE-Step-1.5-<sha>/...`), that folder is dropped so its contents land in `dest`.
pub fn extract(zip: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(zip).map_err(|e| format!("cannot open {}: {e}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("{} is not a valid zip: {e}", zip.display()))?;
    let names: Vec<PathBuf> = (0..archive.len())
        .map(|i| archive.by_index(i).ok().and_then(|f| f.enclosed_name()).ok_or_else(|| format!("unsafe path in {}", zip.display())))
        .collect::<Result<_, _>>()?;
    let strip = common_top(&names);
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for (i, name) in names.iter().enumerate() {
        let rel: PathBuf = match &strip {
            Some(top) => name.strip_prefix(top).unwrap_or(name).to_path_buf(),
            None => name.clone(),
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(dir) = out.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut f = fs::File::create(&out).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
        io::copy(&mut entry, &mut f).map_err(|e| format!("cannot unpack {}: {e}", rel.display()))?;
    }
    Ok(())
}

/// The single top-level folder shared by all entries, if there is one and it holds more than itself.
fn common_top(names: &[PathBuf]) -> Option<PathBuf> {
    let first = match names.first()?.components().next()? {
        Component::Normal(c) => PathBuf::from(c),
        _ => return None,
    };
    let all_under = names.iter().all(|n| n.starts_with(&first));
    let has_children = names.iter().any(|n| n.components().count() > 1);
    (all_under && has_children).then_some(first)
}

#[cfg(test)]
pub(crate) fn write_zip(path: &Path, files: &[(&str, &str)]) {
    use std::io::Write;
    let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in files {
        if name.ends_with('/') {
            z.add_directory(*name, opts).unwrap();
        } else {
            z.start_file(*name, opts).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
    }
    z.finish().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nusic-zip-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn strips_the_github_top_folder() {
        let d = temp("top");
        let z = d.join("src.zip");
        write_zip(&z, &[("ACE-Step-1.5-abc/", ""), ("ACE-Step-1.5-abc/pyproject.toml", "[project]"), ("ACE-Step-1.5-abc/acestep/__init__.py", "")]);
        extract(&z, &d.join("out")).unwrap();
        assert_eq!(fs::read_to_string(d.join("out/pyproject.toml")).unwrap(), "[project]");
        assert!(d.join("out/acestep/__init__.py").is_file());
    }

    #[test]
    fn keeps_flat_archives_as_they_are() {
        let d = temp("flat");
        let z = d.join("uv.zip");
        write_zip(&z, &[("uv.exe", "bin"), ("uvx.exe", "bin2")]);
        extract(&z, &d.join("out")).unwrap();
        assert_eq!(fs::read_to_string(d.join("out/uv.exe")).unwrap(), "bin");
    }

    #[test]
    fn rejects_a_broken_zip() {
        let d = temp("broken");
        fs::write(d.join("x.zip"), "not a zip").unwrap();
        assert!(extract(&d.join("x.zip"), &d.join("out")).unwrap_err().contains("not a valid zip"));
    }
}
