//! The whole setup flow against a fake host: no network, no Python, works on Windows and Linux.

use super::*;
use serde_json::json;
use super::download::CANCELLED;

const VENV_PY: &str = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    fail_download: bool,
    cuda: bool,
    block_sync: bool,
}

fn touch(p: &Path) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, "").unwrap();
}

impl Host for Fake {
    fn download(&self, url: &str, dest: &Path, _: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("download {url}"));
        if self.fail_download {
            return Err("HTTP 503".into());
        }
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        archive::write_zip(dest, &[("ACE-Step-1.5-x/pyproject.toml", "[project]"), ("ACE-Step-1.5-x/acestep/__init__.py", "")]);
        progress(10, Some(10));
        Ok(())
    }

    fn run(&self, cmd: &Cmd, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<(), String> {
        let line = format!("{} {}", Path::new(&cmd.program).file_name().unwrap().to_string_lossy(), cmd.args.join(" "));
        self.calls.lock().unwrap().push(line.clone());
        if cmd.args.first().map(String::as_str) == Some("sync") {
            while self.block_sync && !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            on_line("Installed 180 packages");
            touch(&cmd.cwd.join(VENV_PY));
        } else if line.contains("acestep.model_downloader") {
            let ckpt = cmd.cwd.join("checkpoints");
            if let Some(i) = cmd.args.iter().position(|a| a == "--model") {
                fs::create_dir_all(ckpt.join(&cmd.args[i + 1])).unwrap();
            } else {
                for m in MAIN_MODEL_PARTS {
                    fs::create_dir_all(ckpt.join(m)).unwrap();
                }
            }
            on_line("Download complete!");
        } else if cmd.args.first().map(String::as_str) == Some("-c") {
            let info = if self.cuda {
                json!({"torch": "2.7.1+cu128", "cuda": true, "device": "NVIDIA GeForce RTX 3050 Laptop GPU", "vram_gb": 4.0})
            } else {
                json!({"torch": "2.7.1+cpu", "cuda": false})
            };
            on_line(&format!("{VERIFY_PREFIX}{info}"));
        }
        Ok(())
    }

    fn uv_on_path(&self) -> Option<PathBuf> {
        Some(PathBuf::from("/fake/uv"))
    }
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nusic-setup-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn low_tier_cfg() -> Value {
    json!({"hardware": {"tiers": {"low": {"dit_model": "acestep-v15-turbo", "lm_model": null}, "mid": {"dit_model": "acestep-v15-turbo", "lm_model": "acestep-5Hz-lm-0.6B"}}}})
}

struct Run {
    setup: Setup,
    fake: Arc<Fake>,
    saved: Arc<Mutex<Option<String>>>,
}

fn job(root: &Path, ace: &Path, mode: Mode, needed: Vec<String>, saved: &Arc<Mutex<Option<String>>>) -> Job {
    let saved = saved.clone();
    Job {
        request: SetupRequest { mode, ace_dir: ace.to_string_lossy().into(), workspace_dir: root.join("ws").to_string_lossy().into(), download_source: "auto".into() },
        layout: Layout { root: root.to_path_buf() },
        ckpt_dir: ace.join("checkpoints"),
        needed,
        on_success: Box::new(move |r| {
            *saved.lock().unwrap() = Some(r.ace_dir.clone());
            Ok(())
        }),
    }
}

fn runner(fake: Fake) -> Run {
    let fake = Arc::new(fake);
    Run { setup: Setup::new(fake.clone(), |_| {}), fake, saved: Arc::default() }
}

fn states(v: &SetupView) -> Vec<StepState> {
    v.steps.iter().map(|s| s.state).collect()
}

fn needed() -> Vec<String> {
    needed_models(&low_tier_cfg(), "low")
}

use StepState::{Done, Failed, Pending, Skipped};

#[test]
fn needed_models_follow_the_tier() {
    assert_eq!(needed(), ["acestep-v15-turbo", "vae", "Qwen3-Embedding-0.6B"]);
    assert_eq!(needed_models(&low_tier_cfg(), "mid").last().unwrap(), "acestep-5Hz-lm-0.6B");
}

#[test]
fn fresh_install_runs_every_step_and_saves_the_folder() {
    let root = temp("fresh");
    let ace = root.join("ACE-Step-1.5");
    let r = runner(Fake { cuda: true, ..Default::default() });
    r.setup.run(job(&root, &ace, Mode::Install, needed(), &r.saved));
    let v = r.setup.view();
    assert!(v.ok, "{:?}", v.error);
    assert_eq!(states(&v), [Skipped, Done, Done, Done, Done]);
    assert_eq!(r.saved.lock().unwrap().as_deref(), Some(ace.to_string_lossy().as_ref()));
    assert!(ace.join("acestep/__init__.py").is_file());
    assert!(ace.join(".venv").join(SYNC_MARKER).is_file());
    assert!(!root.join("ACE-Step-1.5.partial").exists());
    assert_eq!(v.verify.as_ref().unwrap().device.as_deref(), Some("NVIDIA GeForce RTX 3050 Laptop GPU"));
    let calls = r.fake.calls.lock().unwrap();
    assert!(calls[0].starts_with("download https://github.com/ACE-Step/ACE-Step-1.5/archive/"));
    assert_eq!(calls[1], "uv sync");
    assert!(calls[2].ends_with("-m acestep.model_downloader"), "{}", calls[2]);
}

#[test]
fn second_run_skips_what_is_already_there() {
    let root = temp("rerun");
    let ace = root.join("ACE-Step-1.5");
    let r = runner(Fake { cuda: true, ..Default::default() });
    r.setup.run(job(&root, &ace, Mode::Install, needed(), &r.saved));
    r.fake.calls.lock().unwrap().clear();
    r.setup.run(job(&root, &ace, Mode::Install, needed(), &r.saved));
    let v = r.setup.view();
    assert!(v.ok);
    assert_eq!(states(&v), [Skipped, Skipped, Skipped, Skipped, Done]);
    assert_eq!(r.fake.calls.lock().unwrap().len(), 1, "only the CUDA check runs again");
}

#[test]
fn existing_folder_with_python_keeps_its_environment_and_gets_missing_models() {
    let root = temp("existing");
    let ace = root.join("my-ace");
    touch(&ace.join("pyproject.toml"));
    touch(&ace.join("acestep/__init__.py"));
    touch(&ace.join(VENV_PY));
    let mut need = needed();
    need.push("acestep-5Hz-lm-0.6B".into());
    let r = runner(Fake { cuda: true, ..Default::default() });
    r.setup.run(job(&root, &ace, Mode::Existing, need, &r.saved));
    let v = r.setup.view();
    assert!(v.ok, "{:?}", v.error);
    assert_eq!(states(&v), [Skipped, Skipped, Skipped, Done, Done]);
    let calls = r.fake.calls.lock().unwrap();
    assert!(calls.iter().all(|c| !c.contains("sync") && !c.starts_with("download")));
    assert!(calls.iter().any(|c| c.ends_with("--model acestep-5Hz-lm-0.6B --skip-main")));
    assert!(ace.join("checkpoints/acestep-5Hz-lm-0.6B").is_dir());
}

#[test]
fn existing_mode_rejects_a_folder_without_ace_step() {
    let root = temp("notace");
    let r = runner(Fake::default());
    r.setup.run(job(&root, &root.join("nothing"), Mode::Existing, needed(), &r.saved));
    let v = r.setup.view();
    assert_eq!(v.error.unwrap().code, "not_ace_dir");
    assert!(r.saved.lock().unwrap().is_none());
}

#[test]
fn install_refuses_to_unpack_over_other_files() {
    let root = temp("foreign");
    let ace = root.join("stuff");
    touch(&ace.join("notes.txt"));
    let r = runner(Fake::default());
    r.setup.run(job(&root, &ace, Mode::Install, needed(), &r.saved));
    assert_eq!(r.setup.view().error.unwrap().code, "dir_not_empty");
    assert!(ace.join("notes.txt").is_file());
}

#[test]
fn failed_download_stops_at_that_step() {
    let root = temp("dlfail");
    let r = runner(Fake { fail_download: true, ..Default::default() });
    r.setup.run(job(&root, &root.join("ACE-Step-1.5"), Mode::Install, needed(), &r.saved));
    let v = r.setup.view();
    assert!(!v.ok);
    assert_eq!(states(&v), [Skipped, Failed, Pending, Pending, Pending]);
    let e = v.error.unwrap();
    assert_eq!(e.code, "source_download");
    assert!(e.message.contains("503"));
    assert!(v.log.iter().any(|l| l.contains("503")));
}

#[test]
fn no_cuda_fails_the_check_and_reports_what_torch_saw() {
    let root = temp("nocuda");
    let r = runner(Fake { cuda: false, ..Default::default() });
    r.setup.run(job(&root, &root.join("ACE-Step-1.5"), Mode::Install, needed(), &r.saved));
    let v = r.setup.view();
    assert_eq!(v.error.as_ref().unwrap().code, "no_cuda");
    assert_eq!(v.verify.as_ref().unwrap().torch, "2.7.1+cpu");
    assert_eq!(states(&v)[4], Failed);
    assert!(r.saved.lock().unwrap().is_none(), "settings stay untouched");
}

#[test]
fn cancel_stops_the_running_step() {
    let root = temp("cancel");
    let r = runner(Fake { block_sync: true, cuda: true, ..Default::default() });
    assert!(!r.setup.cancel(), "nothing to cancel yet");
    r.setup.start(job(&root, &root.join("ACE-Step-1.5"), Mode::Install, needed(), &r.saved)).unwrap();
    let wait = |f: &dyn Fn(&SetupView) -> bool| {
        let t0 = Instant::now();
        while !f(&r.setup.view()) {
            assert!(t0.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|v| v.steps[2].state == StepState::Running);
    assert_eq!(r.setup.start(job(&root, &root.join("x"), Mode::Install, needed(), &r.saved)).unwrap_err().code, "busy");
    assert!(r.setup.cancel());
    wait(&|v| !v.running);
    let v = r.setup.view();
    assert_eq!(v.error.as_ref().unwrap().code, "cancelled");
    assert_eq!(states(&v), [Skipped, Done, Failed, Pending, Pending]);
}

#[test]
fn finds_ace_step_in_the_app_folder() {
    let root = temp("find");
    let layout = Layout { root: root.clone() };
    assert!(!find_existing(&layout).contains(&layout.default_ace_dir().to_string_lossy().into_owned()));
    touch(&layout.default_ace_dir().join("pyproject.toml"));
    touch(&layout.default_ace_dir().join("acestep/__init__.py"));
    assert!(find_existing(&layout).contains(&layout.default_ace_dir().to_string_lossy().into_owned()));
}

#[test]
fn inspect_reports_python_and_missing_models() {
    let root = temp("inspect");
    touch(&root.join("checkpoints/vae/config.json"));
    let info = inspect(&root, &root.join("checkpoints"), &needed());
    assert!(!info.is_ace && !info.has_python);
    assert_eq!(info.installed_models, ["vae"]);
    assert_eq!(info.missing_models, ["acestep-v15-turbo", "Qwen3-Embedding-0.6B"]);
    assert_eq!(dir_size(&root), 0);
}
