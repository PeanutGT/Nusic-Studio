//! The same test gain as a VST3 (single component that is also its own controller).

use crate::{DEFAULT_GAIN, LATENCY};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr;
use vst3::Steinberg::Vst::{
    BusInfo, BusTypes_, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler, IComponentTrait, IEditController,
    IEditControllerTrait, IParamValueQueueTrait, IParameterChangesTrait, IoMode, MediaTypes_, ParamID, ParamValue, ParameterInfo, ProcessData, ProcessSetup, RoutingInfo, SpeakerArrangement, String128,
    TChar,
};
use vst3::Steinberg::{
    kInvalidArgument, kResultFalse, kResultOk, tresult, FIDString, FUnknown, IBStream, IBStreamTrait, IPlugView, IPluginBase, IPluginBaseTrait,
    IPluginFactory, IPluginFactoryTrait, PClassInfo, PFactoryInfo, TBool, TUID,
};
use vst3::{Class, ComRef, ComWrapper, Interface};

pub const CID: TUID = [0x4e, 0x75, 0x73, 0x69, 0x63, 0x54, 0x65, 0x73, 0x74, 0x47, 0x61, 0x69, 0x6e, 0x56, 0x33, 0x01];

fn copy_c(dst: &mut [i8], s: &str) {
    for (d, b) in dst.iter_mut().zip(s.bytes().chain(std::iter::once(0))) {
        *d = b as i8;
    }
}

struct Factory;
impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let i = unsafe { &mut *info };
        copy_c(&mut i.vendor, "Nusic");
        copy_c(&mut i.url, "");
        copy_c(&mut i.email, "");
        i.flags = 0;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        1
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        let i = unsafe { &mut *info };
        i.cid = CID;
        i.cardinality = 0x7FFF_FFFF;
        copy_c(&mut i.category, "Audio Module Class");
        copy_c(&mut i.name, "Nusic Test Gain");
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        unsafe {
            *obj = ptr::null_mut();
            if std::slice::from_raw_parts(cid.cast::<u8>(), 16) != std::slice::from_raw_parts(CID.as_ptr().cast::<u8>(), 16) {
                return kInvalidArgument;
            }
            let g = ComWrapper::new(GainVst { gain: Cell::new(DEFAULT_GAIN), edit: Cell::new(DEFAULT_GAIN as f64 / 4.0), line: RefCell::new([vec![0.0; LATENCY], vec![0.0; LATENCY]]), at: Cell::new(0) });
            let iid = &*(iid.cast::<[u8; 16]>());
            let raw: *mut c_void = if *iid == IComponent::IID || *iid == FUnknown::IID || *iid == IPluginBase::IID {
                g.to_com_ptr::<IComponent>().unwrap().into_raw().cast()
            } else if *iid == IAudioProcessor::IID {
                g.to_com_ptr::<IAudioProcessor>().unwrap().into_raw().cast()
            } else if *iid == IEditController::IID {
                g.to_com_ptr::<IEditController>().unwrap().into_raw().cast()
            } else {
                return vst3::Steinberg::kNoInterface;
            };
            *obj = raw;
            kResultOk
        }
    }
}

struct GainVst {
    /// The processor's gain (what renders and the component state use).
    gain: Cell<f32>,
    /// The controller's normalized value (gain / 4); reaches `gain` only through `process`.
    edit: Cell<f64>,
    line: RefCell<[Vec<f32>; 2]>,
    at: Cell<usize>,
}
impl Class for GainVst {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

fn read_gain(state: *mut IBStream) -> Option<f32> {
    let s = unsafe { ComRef::from_raw(state)? };
    let mut b = [0u8; 4];
    let mut n = 0;
    (unsafe { s.read(b.as_mut_ptr().cast(), 4, &mut n) } == kResultOk && n == 4).then(|| f32::from_le_bytes(b))
}
fn write_gain(state: *mut IBStream, g: f32) -> tresult {
    let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
    let mut b = g.to_le_bytes();
    let mut n = 0;
    unsafe { s.write(b.as_mut_ptr().cast(), 4, &mut n) }
}

impl IPluginBaseTrait for GainVst {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for GainVst {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kResultFalse
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: i32, _dir: i32) -> i32 {
        (media == MediaTypes_::kAudio as i32) as i32
    }
    unsafe fn getBusInfo(&self, media: i32, dir: i32, index: i32, bus: *mut BusInfo) -> tresult {
        if media != MediaTypes_::kAudio as i32 || index != 0 {
            return kInvalidArgument;
        }
        let b = unsafe { &mut *bus };
        b.mediaType = media;
        b.direction = dir;
        b.channelCount = 2;
        b.busType = BusTypes_::kMain as i32;
        b.flags = 1;
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(&self, _m: i32, _d: i32, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        *self.line.borrow_mut() = [vec![0.0; LATENCY], vec![0.0; LATENCY]];
        self.at.set(0);
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match read_gain(state) {
            Some(g) => {
                self.gain.set(g);
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        write_gain(state, self.gain.get())
    }
}

impl IAudioProcessorTrait for GainVst {
    unsafe fn setBusArrangements(&self, ins: *mut SpeakerArrangement, n_in: i32, outs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        let ok = n_in == 1 && n_out == 1 && unsafe { *ins == 3 && *outs == 3 };
        if ok { kResultOk } else { kResultFalse }
    }
    unsafe fn getBusArrangement(&self, _dir: i32, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = 3 };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == 0 { kResultOk } else { kResultFalse }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        LATENCY as u32
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = unsafe { &mut *data };
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            unsafe {
                for i in 0..changes.getParameterCount() {
                    let Some(q) = ComRef::from_raw(changes.getParameterData(i)) else { continue };
                    let (mut off, mut v) = (0, 0.0);
                    let n = q.getPointCount();
                    if q.getParameterId() == 0 && n > 0 && q.getPoint(n - 1, &mut off, &mut v) == kResultOk {
                        self.gain.set((v * 4.0) as f32);
                    }
                }
            }
        }
        let n = d.numSamples as usize;
        if d.numInputs < 1 || d.numOutputs < 1 {
            return kResultOk;
        }
        let (inp, out) = unsafe { (&*d.inputs, &*d.outputs) };
        let gain = self.gain.get();
        let mut line = self.line.borrow_mut();
        let start = self.at.get();
        for c in 0..2 {
            unsafe {
                let i = std::slice::from_raw_parts(*inp.__field0.channelBuffers32.add(c), n);
                let o = std::slice::from_raw_parts_mut(*out.__field0.channelBuffers32.add(c), n);
                for k in 0..n {
                    let at = (start + k) % LATENCY;
                    o[k] = line[c][at];
                    line[c][at] = i[k] * gain;
                }
            }
        }
        self.at.set(start + n);
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for GainVst {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        if let Some(g) = read_gain(state) {
            self.edit.set(g as f64 / 4.0);
        }
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        1
    }
    unsafe fn getParameterInfo(&self, i: i32, info: *mut ParameterInfo) -> tresult {
        if i != 0 || info.is_null() {
            return kInvalidArgument;
        }
        let p = unsafe { &mut *info };
        p.id = 0;
        for (d, c) in p.title.iter_mut().zip("Gain".encode_utf16().chain(std::iter::once(0))) {
            *d = c;
        }
        p.stepCount = 0;
        p.defaultNormalizedValue = DEFAULT_GAIN as f64 / 4.0;
        p.flags = 1; // kCanAutomate
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: ParamID, _v: ParamValue, _s: *mut String128) -> tresult {
        kInvalidArgument
    }
    unsafe fn getParamValueByString(&self, _id: ParamID, _s: *mut TChar, _v: *mut ParamValue) -> tresult {
        kInvalidArgument
    }
    unsafe fn normalizedParamToPlain(&self, _id: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn plainParamToNormalized(&self, _id: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        if id == 0 { self.edit.get() } else { 0.0 }
    }
    unsafe fn setParamNormalized(&self, id: ParamID, v: ParamValue) -> tresult {
        if id == 0 {
            self.edit.set(v);
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _h: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        ptr::null_mut()
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().unwrap().into_raw()
}
