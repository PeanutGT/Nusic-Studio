//! CLAP plugins through clack-host.

use super::proto::{Format, PluginInfo};
use super::{Editor, Instance};
use clack_extensions::audio_ports::{AudioPortInfoBuffer, AudioPortRescanFlags, HostAudioPorts, HostAudioPortsImpl, PluginAudioPorts};
use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, HostGui, HostGuiImpl, PluginGui, Window};
use clack_extensions::latency::{HostLatency, HostLatencyImpl, PluginLatency};
use clack_extensions::log::{HostLog, HostLogImpl, LogSeverity};
use clack_extensions::params::{HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamRescanFlags, PluginParams};
use clack_extensions::render::{PluginRender, RenderMode};
use clack_extensions::state::{HostState, HostStateImpl, PluginState};
use clack_host::events::event_types::ParamValueEvent;
use clack_host::events::Pckn;
use clack_host::prelude::*;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub struct NusicHost;
/// What the plugin asked for from any thread; the main thread acts on it in `idle`.
#[derive(Default)]
pub struct Shared {
    flush: AtomicBool,
    callback: AtomicBool,
    closed: AtomicBool,
    /// Requested window size (width << 32 | height), 0 = none.
    resize: AtomicU64,
}
pub struct Main;

impl SharedHandler<'_> for Shared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {
        self.callback.store(true, Ordering::SeqCst);
    }
}
impl HostGuiImpl for Shared {
    fn resize_hints_changed(&self) {}
    fn request_resize(&self, size: GuiSize) -> Result<(), HostError> {
        self.resize.store(((size.width as u64) << 32) | size.height as u64, Ordering::SeqCst);
        Ok(())
    }
    fn request_show(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn request_hide(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn closed(&self, _was_destroyed: bool) {
        self.closed.store(true, Ordering::SeqCst);
    }
}
impl HostLogImpl for Shared {
    fn log(&self, severity: LogSeverity, message: &str) {
        eprintln!("[clap {severity:?}] {message}");
    }
}
impl HostParamsImplShared for Shared {
    fn request_flush(&self) {
        self.flush.store(true, Ordering::SeqCst);
    }
}
impl MainThreadHandler<'_> for Main {}
impl HostLatencyImpl for Main {
    fn changed(&self) {}
}
impl HostStateImpl for Main {
    fn mark_dirty(&self) {}
}
impl HostParamsImplMainThread for Main {
    fn rescan(&self, _: ParamRescanFlags) {}
    fn clear(&self, _: ClapId, _: ParamClearFlags) {}
}
impl HostAudioPortsImpl for Main {
    fn is_rescan_flag_supported(&self, _: AudioPortRescanFlags) -> bool {
        false
    }
    fn rescan(&self, _: AudioPortRescanFlags) {}
}

impl HostHandlers for NusicHost {
    type Shared<'a> = Shared;
    type MainThread<'a> = Main;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _: &Self::Shared<'_>) {
        builder.register::<HostLog>().register::<HostLatency>().register::<HostState>().register::<HostParams>().register::<HostAudioPorts>().register::<HostGui>();
    }
}

pub fn host_info() -> HostInfo {
    HostInfo::new("Nusic Studio", "Nusic Studio", "https://github.com/PeanutGT/Nusic-Studio", env!("CARGO_PKG_VERSION")).expect("no NUL in host info")
}

fn open(path: &Path) -> Result<PluginEntry, String> {
    // SAFETY: loading a plugin library runs its code; this is what the host process is for.
    unsafe { PluginEntry::load(path) }.map_err(|e| format!("cannot load {}: {e}", path.display()))
}

fn text(s: Option<&std::ffi::CStr>) -> String {
    s.map(|c| c.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn scan(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let entry = open(path)?;
    let factory = entry.get_plugin_factory().ok_or("no plugin factory")?;
    Ok(factory
        .plugin_descriptors()
        .filter_map(|d| {
            let id = text(d.id());
            (!id.is_empty()).then(|| {
                let features: Vec<String> = d.features().map(|f| f.to_string_lossy().into_owned()).collect();
                PluginInfo {
                    format: Format::Clap,
                    path: path.to_string_lossy().into_owned(),
                    id,
                    name: text(d.name()),
                    vendor: text(d.vendor()),
                    version: text(d.version()),
                    instrument: features.iter().any(|f| f == "instrument") && !features.iter().any(|f| f == "audio-effect"),
                }
            })
        })
        .collect())
}

/// Channel buffers per port, owned so they can be lent to the plugin each block.
type Ports = Vec<Vec<Vec<f32>>>;

pub struct ClapInstance {
    // field order = drop order: processor, then instance, then the library
    proc: Option<StartedPluginAudioProcessor<NusicHost>>,
    instance: PluginInstance<NusicHost>,
    _entry: PluginEntry,
    ins: Ports,
    outs: Ports,
    in_ports: AudioPorts,
    out_ports: AudioPorts,
    events_out: EventBuffer,
    steady: u64,
}

impl ClapInstance {
    pub fn load(path: &Path, id: &str) -> Result<Self, String> {
        let entry = open(path)?;
        let cid = CString::new(id).map_err(|e| e.to_string())?;
        let instance = PluginInstance::<NusicHost>::new(|_| Shared::default(), |_| Main, &entry, &cid, &host_info()).map_err(|e| format!("cannot create {id}: {e}"))?;
        Ok(Self {
            proc: None,
            instance,
            _entry: entry,
            ins: vec![],
            outs: vec![],
            in_ports: AudioPorts::with_capacity(0, 0),
            out_ports: AudioPorts::with_capacity(0, 0),
            events_out: EventBuffer::new(),
            steady: 0,
        })
    }

    /// Channel counts of the plugin's ports (one stereo pair each way when it does not say).
    fn port_layout(&mut self, input: bool) -> Vec<usize> {
        let h = self.instance.plugin_handle();
        let Some(ext) = h.get_extension::<PluginAudioPorts>() else { return vec![2] };
        let mut buf = AudioPortInfoBuffer::new();
        (0..ext.count(&h, input)).map(|i| ext.get(&h, i, input, &mut buf).map_or(2, |p| p.channel_count as usize)).collect()
    }
}

fn fill_in(port: &mut [Vec<f32>], l: &[f32], r: &[f32]) {
    match port.len() {
        0 => {}
        1 => {
            port[0].clear();
            port[0].extend(l.iter().zip(r).map(|(a, b)| (a + b) * 0.5));
        }
        _ => {
            port[0].clear();
            port[0].extend_from_slice(l);
            port[1].clear();
            port[1].extend_from_slice(r);
        }
    }
}

impl Instance for ClapInstance {
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let h = self.instance.plugin_handle();
        let ext = h.get_extension::<PluginState>().ok_or("the plugin cannot restore a state")?;
        ext.load(&h, &mut std::io::Cursor::new(bytes)).map_err(|e| format!("state not accepted: {e}"))
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        let h = self.instance.plugin_handle();
        let ext = h.get_extension::<PluginState>().ok_or("the plugin has no state")?;
        let mut out = vec![];
        ext.save(&h, &mut out).map_err(|e| format!("cannot save state: {e}"))?;
        Ok(out)
    }

    fn start(&mut self, sr: f64, block: usize) -> Result<u32, String> {
        let ins = self.port_layout(true);
        let outs = self.port_layout(false);
        if outs.is_empty() {
            return Err("the plugin has no audio output".into());
        }
        self.ins = ins.iter().map(|&c| vec![vec![0.0; block]; c]).collect();
        self.outs = outs.iter().map(|&c| vec![vec![0.0; block]; c]).collect();
        self.in_ports = AudioPorts::with_capacity(ins.iter().sum(), ins.len());
        self.out_ports = AudioPorts::with_capacity(outs.iter().sum(), outs.len());
        {
            let h = self.instance.plugin_handle();
            if let Some(r) = h.get_extension::<PluginRender>() {
                let _ = r.set(&h, RenderMode::Offline);
            }
        }
        let config = PluginAudioConfiguration { sample_rate: sr, min_frames_count: 1, max_frames_count: block as u32 };
        let stopped = self.instance.activate(|_, _| (), config).map_err(|e| format!("activate: {e}"))?;
        let started = stopped.start_processing().map_err(|e| format!("start processing: {e}"))?;
        self.proc = Some(started);
        let h = self.instance.plugin_handle();
        Ok(h.get_extension::<PluginLatency>().map_or(0, |l| l.get(&h)))
    }

    fn process(&mut self, in_l: &mut [f32], in_r: &mut [f32], out_l: &mut [f32], out_r: &mut [f32]) -> Result<(), String> {
        let n = in_l.len();
        if let Some(main) = self.ins.first_mut() {
            fill_in(main, in_l, in_r);
        }
        for port in self.ins.iter_mut().skip(1) {
            for ch in port.iter_mut() {
                ch.clear();
                ch.resize(n, 0.0);
            }
        }
        for ch in self.outs.iter_mut().flatten() {
            ch.clear();
            ch.resize(n, 0.0);
        }
        let proc = self.proc.as_mut().ok_or("not started")?;
        let inputs = self.in_ports.with_input_buffers(self.ins.iter_mut().map(|port| AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(port.iter_mut().map(|c| InputChannel { buffer: c.as_mut_slice(), is_constant: false })),
        }));
        let mut outputs = self.out_ports.with_output_buffers(self.outs.iter_mut().map(|port| AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(port.iter_mut().map(|c| c.as_mut_slice())),
        }));
        self.events_out.clear();
        let events_in = InputEvents::empty();
        let mut events_out = OutputEvents::from_buffer(&mut self.events_out);
        proc.process(&inputs, &mut outputs, &events_in, &mut events_out, Some(self.steady), None).map_err(|e| format!("process: {e}"))?;
        self.steady += n as u64;
        let main = &self.outs[0];
        let (l, r) = match main.len() {
            0 => return Err("the main output has no channels".into()),
            1 => (&main[0], &main[0]),
            _ => (&main[0], &main[1]),
        };
        out_l.copy_from_slice(&l[..n]);
        out_r.copy_from_slice(&r[..n]);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(p) = self.proc.take() {
            self.instance.deactivate(p.stop_processing());
        }
    }
}

impl Drop for ClapInstance {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A CLAP plugin with its own window. It stays inactive: edits made in the window reach the
/// plugin through `params.flush`, which the plugin asks for.
pub struct ClapEditor {
    inst: ClapInstance,
    gui: Option<PluginGui>,
    /// Parameter changes to pass on with the next flush.
    pending: EventBuffer,
}

impl ClapEditor {
    pub fn load(path: &Path, id: &str, state: Option<&[u8]>) -> Result<Self, String> {
        let mut inst = ClapInstance::load(path, id)?;
        if let Some(b) = state {
            inst.load_state(b)?;
        }
        Ok(Self { inst, gui: None, pending: EventBuffer::new() })
    }

    fn flush(&mut self) {
        let mut out = EventBuffer::new();
        let instance = &mut self.inst.instance;
        let Some(mut h) = instance.inactive_plugin_handle() else { return };
        if let Some(params) = h.get_extension::<PluginParams>() {
            params.flush(&mut h, &InputEvents::from_buffer(&self.pending), &mut OutputEvents::from_buffer(&mut out));
        }
        self.pending.clear();
    }
}

impl Editor for ClapEditor {
    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.inst.save_state()
    }

    fn attach(&mut self, parent: *mut c_void) -> Result<(u32, u32), String> {
        let h = self.inst.instance.plugin_handle();
        let gui = h.get_extension::<PluginGui>().ok_or("this plugin has no window")?;
        let config = GuiConfiguration { api_type: GuiApiType::WIN32, is_floating: false };
        if !gui.is_api_supported(&h, config) {
            return Err("this plugin's window cannot be embedded".into());
        }
        gui.create(&h, config).map_err(|e| format!("window: {e}"))?;
        let _ = gui.set_scale(&h, 1.0);
        let size = gui.get_size(&h).unwrap_or(GuiSize { width: 640, height: 400 });
        // SAFETY: `parent` is the host's window, alive until `detach` destroys the view.
        unsafe { gui.set_parent(&h, Window::from_generic_ptr(GuiApiType::WIN32, parent)) }.map_err(|e| format!("window: {e}"))?;
        let _ = gui.show(&h);
        self.gui = Some(gui);
        Ok((size.width, size.height))
    }

    fn detach(&mut self) {
        if let Some(gui) = self.gui.take() {
            let h = self.inst.instance.plugin_handle();
            let _ = gui.hide(&h);
            gui.destroy(&h);
        }
    }

    fn idle(&mut self) -> Option<(u32, u32)> {
        let (callback, flush, resize) = self.inst.instance.access_shared_handler(|s| {
            (s.callback.swap(false, Ordering::SeqCst), s.flush.swap(false, Ordering::SeqCst), s.resize.swap(0, Ordering::SeqCst))
        });
        if callback {
            self.inst.instance.call_on_main_thread_callback();
        }
        if flush || !self.pending.is_empty() {
            self.flush();
        }
        (resize != 0).then_some(((resize >> 32) as u32, resize as u32))
    }

    fn gone(&self) -> bool {
        self.gui.is_some() && self.inst.instance.access_shared_handler(|s| s.closed.load(Ordering::SeqCst))
    }

    fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
        let id = ClapId::from_raw(id).ok_or("bad parameter id")?;
        self.pending.push(&ParamValueEvent::new(0, id, Pckn::match_all(), value));
        Ok(())
    }
}
