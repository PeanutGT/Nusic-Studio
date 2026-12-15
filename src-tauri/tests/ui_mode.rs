//! H1 acceptance by construction: beginner / pro mode is a view setting only, so the same
//! project exports the same samples in both modes. The renderer is Rust and reads only the
//! project files (mix, edit list, takes) and the engine settings; these checks keep the mode
//! out of all of them:
//! 1. nothing in the backend (Rust, workers) knows about the mode;
//! 2. the mode is stored only by `src/mode.tsx`, in localStorage, which never calls the backend;
//! 3. no render / export / save command is called with the mode in its arguments;
//! 4. no line that changes project data (mix, edit list, clip, track, settings) mentions the mode.
//! The scan is textual; keep the mode's names (`useMode`, `pro`, `uiMode`) as they are.

use std::path::{Path, PathBuf};

const MODE_KEY: &str = "nusic.uiMode";
/** Names that carry the mode in the frontend. */
const MODE_WORDS: &[&str] = &["pro", "useMode", "uiMode", "UiMode", "beginner", "storedMode", "defaultMode", "setMode"];
/** Backend commands that render, export or persist project data or settings. */
const DATA_COMMANDS: &[&str] = &[
    "annotate_take",
    "edit_render",
    "edit_save_version",
    "finalize_take",
    "master_preview",
    "midi_export",
    "midi_export_mix",
    "mix_export",
    "mix_measure",
    "mix_render",
    "mix_save",
    "mix_save_version",
    "perform_settle",
    "save_settings",
    "save_style",
    "set_setting",
];
/** Calls that change the project in the editor and the mixer. */
const DATA_MUTATORS: &[&str] = &["change(", "commit(", "track(", "setClip(", "onCommit(", "setTempo("];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn files(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, exts, out);
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| exts.contains(&x)) {
            out.push(p);
        }
    }
}

fn frontend() -> Vec<(PathBuf, String)> {
    let mut v = Vec::new();
    files(&root().join("src"), &["ts", "tsx"], &mut v);
    assert!(v.len() > 10, "frontend sources not found");
    v.into_iter().map(|p| (p.clone(), std::fs::read_to_string(&p).unwrap())).collect()
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/** `word` as a whole identifier (not `prompt`, not `x.pro_tip`, but `pro &&` or `{ pro }`). */
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(|c| is_ident(c) || c == '.') && !after.is_some_and(is_ident)
    })
}

fn mentions_mode(text: &str) -> Option<&'static str> {
    MODE_WORDS.iter().copied().find(|w| has_word(text, w))
}

/** The argument text of a call that starts at `open` (the index of its `(`). */
fn call_args(src: &str, open: usize) -> &str {
    let mut depth = 0;
    for (i, c) in src[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &src[open..open + i + 1];
                }
            }
            _ => {}
        }
    }
    &src[open..]
}

#[test]
fn backend_never_sees_the_mode() {
    let mut v = Vec::new();
    files(&root().join("src-tauri/src"), &["rs"], &mut v);
    files(&root().join("src-tauri/resources"), &["py"], &mut v);
    assert!(v.len() > 10);
    for p in v {
        let s = std::fs::read_to_string(&p).unwrap();
        for w in [MODE_KEY, "uiMode", "ui_mode", "beginner"] {
            assert!(!s.contains(w), "{} mentions {w}", p.display());
        }
    }
}

#[test]
fn mode_is_stored_only_in_local_storage() {
    let src = frontend();
    let holders: Vec<_> = src.iter().filter(|(_, s)| s.contains(MODE_KEY)).map(|(p, _)| p.file_name().unwrap().to_owned()).collect();
    assert_eq!(holders, ["mode.tsx"], "only src/mode.tsx may hold the mode's storage key");
    let mode = &src.iter().find(|(p, _)| p.ends_with("mode.tsx")).unwrap().1;
    assert!(!mode.contains("@tauri-apps"), "mode.tsx must not call the backend");
    assert!(mode.contains("localStorage.setItem(KEY"));
}

#[test]
fn data_commands_never_get_the_mode() {
    let mut seen = 0;
    for (p, s) in frontend() {
        for cmd in DATA_COMMANDS {
            let needle = format!("\"{cmd}\"");
            for (at, _) in s.match_indices(&needle) {
                // the call's `(` is the last one before the command name
                let Some(open) = s[..at].rfind('(') else { continue };
                if !s[..open].trim_end().ends_with('>') && !s[..open].ends_with("invoke") && !s[..open].ends_with("call") {
                    continue;
                }
                seen += 1;
                let args = call_args(&s, open);
                if let Some(w) = mentions_mode(args) {
                    panic!("{}: {cmd} is called with `{w}` in its arguments: {args}", p.display());
                }
            }
        }
    }
    assert!(seen >= 10, "expected to find the render/export/save calls, found {seen}");
}

#[test]
fn project_changes_never_mention_the_mode() {
    for (p, s) in frontend() {
        if !s.contains("useMode") {
            continue;
        }
        for (n, line) in s.lines().enumerate() {
            if DATA_MUTATORS.iter().any(|m| line.contains(m)) {
                if let Some(w) = mentions_mode(line) {
                    panic!("{}:{}: a project change mentions `{w}`: {}", p.display(), n + 1, line.trim());
                }
            }
        }
    }
}

#[test]
fn word_matching() {
    assert!(has_word("editable={pro && autoEdit}", "pro"));
    assert!(has_word("const { pro } = useMode();", "pro"));
    assert!(!has_word("prompt progress x.pro", "pro"));
    assert_eq!(call_args("invoke(\"a\", { b: f(c) }) + 1", 6), "(\"a\", { b: f(c) })");
}
