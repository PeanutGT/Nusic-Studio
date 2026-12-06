//! "Nusic Test Gain": output = input × gain, delayed by `LATENCY` frames, reported as latency.
//! The gain is the plugin state (4 bytes, f32 LE, default 0.5). Exported as CLAP (this file)
//! and VST3 (`vst3.rs`) from one library, to test the host end to end. Parameter 0 is the gain
//! too (CLAP: plain 0–4; VST3: normalized gain / 4), for the plugin-window tests.

mod vst3_plugin;

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts, PluginAudioPortsImpl};
use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::params::{ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams, PluginMainThreadParams, PluginParams};
use clack_plugin::events::event_types::ParamValueEvent;
use clack_extensions::state::{PluginState, PluginStateImpl};
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};

pub const LATENCY: usize = 64;
pub const DEFAULT_GAIN: f32 = 0.5;

pub struct Gain;

pub struct Shared {
    gain: AtomicU32,
}
impl PluginShared<'_> for Shared {}

pub struct Main<'a> {
    shared: &'a Shared,
}
impl<'a> PluginMainThread<'a, Shared> for Main<'a> {}

impl PluginStateImpl for Main<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        output.write_all(&self.shared.gain.load(Ordering::Relaxed).to_le_bytes())?;
        Ok(())
    }
    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        let mut b = [0u8; 4];
        input.read_exact(&mut b)?;
        self.shared.gain.store(u32::from_le_bytes(b), Ordering::Relaxed);
        Ok(())
    }
}

fn take_gain(shared: &Shared, input: &InputEvents) {
    for e in input.iter() {
        if let Some(p) = e.as_event::<ParamValueEvent>() {
            if p.param_id().map(|i| i.get()) == Some(0) {
                shared.gain.store((p.value() as f32).to_bits(), Ordering::Relaxed);
            }
        }
    }
}

impl PluginMainThreadParams for Main<'_> {
    fn count(&self) -> u32 {
        1
    }
    fn get_info(&self, index: u32, info: &mut ParamInfoWriter) {
        if index == 0 {
            info.set(&ParamInfo {
                id: ClapId::new(0),
                flags: ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Default::default(),
                name: b"Gain",
                module: b"",
                min_value: 0.0,
                max_value: 4.0,
                default_value: DEFAULT_GAIN as f64,
            });
        }
    }
    fn get_value(&self, id: ClapId) -> Option<f64> {
        (id.get() == 0).then(|| f32::from_bits(self.shared.gain.load(Ordering::Relaxed)) as f64)
    }
    fn value_to_text(&self, _id: ClapId, value: f64, writer: &mut ParamDisplayWriter) -> std::fmt::Result {
        use std::fmt::Write as _;
        write!(writer, "{value:.2}")
    }
    fn text_to_value(&self, _id: ClapId, text: &std::ffi::CStr) -> Option<f64> {
        text.to_str().ok()?.trim().parse().ok()
    }
    fn flush(&self, input: &InputEvents, _output: &mut OutputEvents) {
        take_gain(self.shared, input);
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        take_gain(self.shared, input);
    }
}

impl PluginLatencyImpl for Main<'_> {
    fn get(&self) -> u32 {
        LATENCY as u32
    }
}

impl PluginAudioPortsImpl for Main<'_> {
    fn count(&self, _is_input: bool) -> u32 {
        1
    }
    fn get(&self, index: u32, _is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(0),
                name: b"main",
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl Plugin for Gain {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared;
    type MainThread<'a> = Main<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared>) {
        builder.register::<PluginState>().register::<PluginLatency>().register::<PluginAudioPorts>().register::<PluginParams>();
    }
}

impl DefaultPluginFactory for Gain {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("studio.nusic.test-gain", "Nusic Test Gain").with_vendor("Nusic").with_version("1.0.0").with_features([clack_plugin::plugin::features::AUDIO_EFFECT])
    }
    fn new_shared(_host: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        Ok(Shared { gain: AtomicU32::new(DEFAULT_GAIN.to_bits()) })
    }
    fn new_main_thread<'a>(_host: HostMainThreadHandle<'a>, shared: &'a Shared) -> Result<Main<'a>, PluginError> {
        Ok(Main { shared })
    }
}

pub struct Processor<'a> {
    shared: &'a Shared,
    line: [Vec<f32>; 2],
    at: usize,
}

impl<'a> PluginAudioProcessor<'a, Shared, Main<'a>> for Processor<'a> {
    fn activate(_host: HostAudioProcessorHandle<'a>, _main: &Main<'a>, shared: &'a Shared, _cfg: PluginAudioConfiguration) -> Result<Self, PluginError> {
        Ok(Self { shared, line: [vec![0.0; LATENCY], vec![0.0; LATENCY]], at: 0 })
    }

    fn process(&mut self, _process: Process, mut audio: Audio, _events: Events) -> Result<ProcessStatus, PluginError> {
        let gain = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
        let mut port = audio.port_pair(0).ok_or(PluginError::Message("no port"))?;
        let chans = port.channels()?.into_f32().ok_or(PluginError::Message("f32 only"))?;
        let start = self.at;
        let mut n = 0;
        for (c, pair) in chans.into_iter().enumerate().take(2) {
            let line = &mut self.line[c];
            let mut at = start;
            let mut step = |x: f32| {
                let y = line[at % LATENCY];
                line[at % LATENCY] = x * gain;
                at += 1;
                y
            };
            match pair {
                ChannelPair::InputOutput(i, o) => i.iter().zip(o.iter_mut()).for_each(|(x, y)| *y = step(*x)),
                ChannelPair::InPlace(b) => b.iter_mut().for_each(|s| *s = step(*s)),
                ChannelPair::OutputOnly(o) => o.iter_mut().for_each(|s| *s = step(0.0)),
                ChannelPair::InputOnly(_) => {}
            }
            n = n.max(at - start);
        }
        self.at = start + n;
        Ok(ProcessStatus::Continue)
    }
}

clack_export_entry!(SinglePluginEntry<Gain>);
