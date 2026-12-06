//! End-to-end plugin host test (E6f) with the test plugins in `tests/plugins`.
//!
//! Build them first, then point the test at the library:
//!   cargo build --release --manifest-path tests/plugins/Cargo.toml
//!   NUSIC_TEST_PLUGINS=tests/plugins/target/release cargo test --test plugin_host -- --ignored

use nusic_studio_lib::plugin_host::proto::{Format, Slot, HOST_ARG};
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
