//! End-to-end plugin host test (E6f) with the test plugins in `tests/plugins`.
//!
//! Build them first, then point the test at the library:
//!   cargo build --release --manifest-path tests/plugins/Cargo.toml
//!   NUSIC_TEST_PLUGINS=tests/plugins/target/release cargo test --test plugin_host -- --ignored

use nusic_studio_lib::plugin_host::proto::{Format, Request, Slot, HOST_ARG};
use nusic_studio_lib::studio::plugins::PluginHost;
use nusic_studio_lib::studio::post::audio::Audio;
use std::path::{Path, PathBuf};

const LATENCY: usize = 64;

/// Lay the built library out as a `.clap` file and a `.vst3` bundle in a fresh folder.
fn install(lib_dir: &Path, root: &Path) -> (PathBuf, PathBuf) {
    let lib = ["libnusic_test_plugins.so", "nusic_test_plugins.dll", "libnusic_test_plugins.dylib"].iter().map(|n| lib_dir.join(n)).find(|p| p.is_file()).expect("build tests/plugins first");
    let _ = std::fs::remove_dir_all(root);
    let clap = root.join("vendor").join("NusicTestGain.clap");
    std::fs::create_dir_all(clap.parent().unwrap()).unwrap();
    std::fs::copy(&lib, &clap).unwrap();
    let bundle = root.join("NusicTestGain.vst3");
    let arch = std::env::consts::ARCH;
    let bin = if cfg!(windows) { bundle.join(format!("Contents/{arch}-win/NusicTestGain.vst3")) } else { bundle.join(format!("Contents/{arch}-linux/NusicTestGain.so")) };
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(&lib, &bin).unwrap();
    (clap, bundle)
}

fn host(root: &Path) -> PluginHost {
    PluginHost::new(vec![env!("CARGO_BIN_EXE_nusic-studio").into(), HOST_ARG.into()], root.join("io"))
}

fn ramp(n: usize) -> Audio {
    Audio { sr: 48_000, frames: (0..n).map(|i| { let v = ((i % 997) as f32 / 997.0) - 0.5; [v, -v * 0.5] }).collect() }
}

#[test]
#[ignore]
fn scans_and_renders_clap_and_vst3_with_state_and_latency() {
    let Ok(dir) = std::env::var("NUSIC_TEST_PLUGINS") else { return };
    let root = std::env::temp_dir().join(format!("nusic-plugins-{}", std::process::id()));
    let (clap, vst3) = install(Path::new(&dir), &root);
    let h = host(&root);

    let found = h.scan(&[root.to_string_lossy().into_owned()]).unwrap();
    let mine: Vec<_> = found.plugins.iter().filter(|p| p.name == "Nusic Test Gain").collect();
    assert_eq!(mine.len(), 2, "{found:?}");
    let c = mine.iter().find(|p| p.format == Format::Clap).unwrap();
    let v = mine.iter().find(|p| p.format == Format::Vst3).unwrap();
    assert_eq!((c.path.as_str(), c.id.as_str(), c.vendor.as_str()), (clap.to_str().unwrap(), "studio.nusic.test-gain", "Nusic"));
    assert_eq!(v.path, vst3.to_str().unwrap());
    assert!(!c.instrument && !v.instrument);

    let slot = |p: &nusic_studio_lib::studio::plugins::PluginInfo, state: Option<f32>| Slot {
        format: p.format,
        path: p.path.clone(),
        id: p.id.clone(),
        name: p.name.clone(),
        state: state.map(|g| { use base64::Engine; base64::engine::general_purpose::STANDARD.encode(g.to_le_bytes()) }),
        bypass: false,
    };
    // 5000 frames: several blocks and a partial one; 64 frames of latency must be removed
    let a = ramp(5000);
    let one = h.render(&[slot(c, Some(0.25))], &a).unwrap();
    assert_eq!(one.len(), a.len());
    for (i, (x, y)) in a.frames.iter().zip(&one.frames).enumerate() {
        assert!((y[0] - x[0] * 0.25).abs() < 1e-6 && (y[1] - x[1] * 0.25).abs() < 1e-6, "clap frame {i}: {y:?} vs {x:?}");
    }
    // VST3 with its default state (0.5), then both in a chain
    let two = h.render(&[slot(v, None)], &a).unwrap();
    assert!((two.frames[1234][0] - a.frames[1234][0] * 0.5).abs() < 1e-6, "vst3 aligned and at default gain");
    let vst_state = h.render(&[slot(v, Some(2.0))], &a).unwrap();
    assert!((vst_state.frames[4999][1] - a.frames[4999][1] * 2.0).abs() < 1e-6, "vst3 state restored");
    let chain = h.render(&[slot(c, Some(0.25)), slot(v, None)], &a).unwrap();
    assert!((chain.frames[77][0] - a.frames[77][0] * 0.125).abs() < 1e-6);
    let bypassed = h.render(&[Slot { bypass: true, ..slot(c, Some(0.25)) }, slot(v, None)], &a).unwrap();
    assert!((bypassed.frames[77][0] - a.frames[77][0] * 0.5).abs() < 1e-6);
    let _ = LATENCY;

    // a missing plugin fails the render with a message; the host keeps working
    let bad = Slot { path: root.join("gone.clap").to_string_lossy().into_owned(), ..slot(c, None) };
    let e = h.render(&[bad], &a).unwrap_err();
    assert!(e.contains("gone.clap"), "{e}");
    assert!(h.render(&[slot(c, Some(0.75))], &a).is_ok());

    // the host dies: the next request starts a new one
    h.stop();
    assert!(h.render(&[slot(c, Some(0.8))], &a).is_ok());

    // an edit list renders its plugin chain through the app's host
    nusic_studio_lib::studio::plugins::set_global(std::sync::Arc::new(host(&root)));
    use nusic_studio_lib::studio::edit::{render, EditOp};
    let edited = render(&a, &[EditOp::Gain { db: -6.0, start: None, end: None }, EditOp::Plugins { chain: vec![slot(v, Some(2.0))] }]).unwrap();
    let g = 10f32.powf(-6.0 / 20.0) * 2.0;
    assert!((edited.frames[2500][0] - a.frames[2500][0] * g).abs() < 1e-5);
    let _ = std::fs::remove_dir_all(&root);
}

fn gain_state(g: f32) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(g.to_le_bytes())
}

fn state_gain(v: &serde_json::Value) -> Option<f32> {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.decode(v["state"].as_str()?).ok()?;
    let b = if b.starts_with(b"NV3S") { b[8..12].to_vec() } else { b }; // VST3: component half first
    Some(f32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

/// The plugin-window path (E6f-2) without a window: an edit "made in the window" reaches the
/// plugin's audio side and comes back as a `state` event, and as the final state on close.
#[test]
#[ignore]
fn window_edits_come_back_as_state() {
    let Ok(dir) = std::env::var("NUSIC_TEST_PLUGINS") else { return };
    let root = std::env::temp_dir().join(format!("nusic-plugin-win-{}", std::process::id()));
    let (clap, vst3) = install(Path::new(&dir), &root);
    let h = host(&root);
    let events: std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> = Default::default();
    let sink = events.clone();
    h.on_event(move |ev, data| sink.lock().unwrap().push((ev.to_string(), data.clone())));
    let wait = |ev: &str, key: &str| -> serde_json::Value {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some((_, d)) = events.lock().unwrap().iter().find(|(e, d)| e == ev && d["key"] == key) {
                return d.clone();
            }
            assert!(std::time::Instant::now() < until, "no {ev} event for {key}: {:?}", events.lock().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    // (format, file, id, parameter value meaning gain 3.0)
    let cases = [(Format::Clap, clap, "studio.nusic.test-gain".to_string(), 3.0), (Format::Vst3, vst3.clone(), String::new(), 0.75)];
    let vst3_id = h.scan(&[root.to_string_lossy().into_owned()]).unwrap().plugins.into_iter().find(|p| p.format == Format::Vst3 && p.path == vst3.to_string_lossy()).unwrap().id;
    let a = ramp(3000);
    for (format, path, id, value) in cases {
        let id = if id.is_empty() { vst3_id.clone() } else { id };
        let slot = Slot { format, path: path.to_string_lossy().into_owned(), id, name: "Nusic Test Gain".into(), state: Some(gain_state(1.0)), bypass: false };
        let key = format!("{format:?}");
        let opened = h.open(&key, &slot, "", true).unwrap();
        assert_eq!(opened["opened"], true);
        assert_eq!(h.open(&key, &slot, "", true).unwrap()["opened"], false, "same key: the open window is reused");
        h.request(Request::SetParam { key: key.clone(), param: 0, value }, std::time::Duration::from_secs(10)).unwrap();
        let st = wait("state", &key);
        assert_eq!(state_gain(&st), Some(3.0), "{key}: {st}");
        h.close(&key).unwrap();
        let closed = wait("closed", &key);
        assert_eq!(state_gain(&closed), Some(3.0), "{key}: {closed}");
        // the state from the window renders as the window showed it
        let out = h.render(&[Slot { state: closed["state"].as_str().map(String::from), ..slot.clone() }], &a).unwrap();
        assert!((out.frames[2000][0] - a.frames[2000][0] * 3.0).abs() < 1e-5, "{key}");
    }
    // real windows: only on Windows; the test plugins have no view of their own, so the host
    // creates its window, finds nothing to put in it, and says so
    let fx = Slot { format: Format::Clap, path: root.join("vendor/NusicTestGain.clap").to_string_lossy().into_owned(), id: "studio.nusic.test-gain".into(), name: String::new(), state: None, bypass: false };
    let e = h.open("w", &fx, "", false).unwrap_err();
    if cfg!(windows) {
        assert!(e.contains("has no window"), "{e}");
        let e = h.open("w3", &Slot { format: Format::Vst3, path: vst3.to_string_lossy().into_owned(), id: vst3_id.clone(), ..fx.clone() }, "", false).unwrap_err();
        assert!(e.contains("has no window"), "{e}");
        assert!(h.request(Request::Ping, std::time::Duration::from_secs(5)).is_ok(), "the window host survives");
    } else {
        assert!(e.contains("only available on Windows"), "{e}");
    }
    h.stop();
    let _ = std::fs::remove_dir_all(&root);
}
