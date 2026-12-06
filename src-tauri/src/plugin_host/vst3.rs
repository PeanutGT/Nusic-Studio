//! VST3 plugins through the `vst3` bindings (MIT since VST 3.8).
//!
//! What a host must provide is small for offline effects: an `IHostApplication` (with
//! `IMessage`/`IAttributeList` so component and controller can talk), a memory `IBStream` for
//! state, bus arrangements, and `process` calls. State is saved as both halves, component and
//! controller, so the plugin's own window shows what the audio uses.

use super::proto::{Format, PluginInfo};
use super::Instance;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirections_, BusInfo, IAttributeList, IAttributeListTrait, IAudioProcessor, IAudioProcessorTrait,
    IComponent, IComponentTrait, IConnectionPoint, IConnectionPointTrait, IEditController, IEditControllerTrait, IHostApplication,
    IHostApplicationTrait, IMessage, IMessageTrait, MediaTypes_, ProcessContext, ProcessContext_::StatesAndFlags_, ProcessData, ProcessModes_,
    ProcessSetup, SpeakerArrangement, SymbolicSampleSizes_, TChar,
};
use vst3::Steinberg::{
    kInvalidArgument, kNoInterface, kResultFalse, kResultOk, kResultTrue, tresult, FIDString, FUnknown, IBStream, IBStreamTrait, IPluginBaseTrait,
    IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, TUID,
};
use vst3::{Class, ComPtr, ComWrapper, Interface};

const STEREO: SpeakerArrangement = 3;
const MONO: SpeakerArrangement = 524_288;
/// Saved state = MAGIC, component length (u32 LE), component bytes, controller length, controller bytes.
const MAGIC: &[u8; 4] = b"NV3S";

// ---------------------------------------------------------------- module loading

/// The binary inside a `.vst3` bundle (or the file itself for single-file plugins).
fn binary(bundle: &Path) -> PathBuf {
    if !bundle.is_dir() {
        return bundle.to_path_buf();
    }
    let stem = bundle.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let arch = std::env::consts::ARCH;
    if cfg!(windows) {
        bundle.join("Contents").join(format!("{arch}-win")).join(format!("{stem}.vst3"))
    } else {
        bundle.join("Contents").join(format!("{arch}-linux")).join(format!("{stem}.so"))
    }
}

struct Module {
    lib: libloading::Library,
    entered: bool,
}

impl Module {
    fn open(bundle: &Path) -> Result<Self, String> {
        let bin = binary(bundle);
        // SAFETY: loading a plugin runs its code; this is what the host process is for.
        let lib = unsafe { libloading::Library::new(&bin) }.map_err(|e| format!("cannot load {}: {e}", bin.display()))?;
        let mut entered = false;
        // SAFETY: optional module entry points with the signatures of the VST3 module spec.
        unsafe {
            if cfg!(windows) {
                if let Ok(f) = lib.get::<unsafe extern "system" fn() -> bool>(b"InitDll\0") {
                    entered = f();
                }
            } else if let Ok(f) = lib.get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"ModuleEntry\0") {
                entered = f(ptr::null_mut());
            }
        }
        Ok(Self { lib, entered })
    }

    fn factory(&self) -> Result<ComPtr<IPluginFactory>, String> {
        // SAFETY: `GetPluginFactory` is the VST3 module entry point.
        unsafe {
            let f = self.lib.get::<unsafe extern "system" fn() -> *mut IPluginFactory>(b"GetPluginFactory\0").map_err(|e| format!("not a VST3 module: {e}"))?;
            ComPtr::from_raw(f()).ok_or_else(|| "GetPluginFactory returned nothing".to_string())
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        if !self.entered {
            return;
        }
        // SAFETY: matching exit entry points.
        unsafe {
            if cfg!(windows) {
                if let Ok(f) = self.lib.get::<unsafe extern "system" fn() -> bool>(b"ExitDll\0") {
                    f();
                }
            } else if let Ok(f) = self.lib.get::<unsafe extern "C" fn() -> bool>(b"ModuleExit\0") {
                f();
            }
        }
    }
}

fn c8(s: &[i8]) -> String {
    let bytes: Vec<u8> = s.iter().take_while(|&&b| b != 0).map(|&b| b as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn hex(cid: &TUID) -> String {
    cid.iter().map(|b| format!("{:02x}", *b as u8)).collect()
}

fn unhex(s: &str) -> Option<TUID> {
    if s.len() != 32 {
        return None;
    }
    let mut out: TUID = [0; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()? as i8;
    }
    Some(out)
}

pub fn scan(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let module = Module::open(path)?;
    let factory = module.factory()?;
    let f2 = factory.cast::<IPluginFactory2>();
    // SAFETY: plain factory queries into zeroed out-structs.
    let count = unsafe { factory.countClasses() };
    let mut out = vec![];
    for i in 0..count {
        let (cid, category, name, vendor, version, subs) = unsafe {
            if let Some(f2) = &f2 {
                let mut c: PClassInfo2 = std::mem::zeroed();
                if f2.getClassInfo2(i, &mut c) != kResultOk {
                    continue;
                }
                (c.cid, c8(&c.category), c8(&c.name), c8(&c.vendor), c8(&c.version), c8(&c.subCategories))
            } else {
                let mut c: PClassInfo = std::mem::zeroed();
                if factory.getClassInfo(i, &mut c) != kResultOk {
                    continue;
                }
                (c.cid, c8(&c.category), c8(&c.name), String::new(), String::new(), String::new())
            }
        };
        if category != "Audio Module Class" {
            continue;
        }
        let subs: Vec<&str> = subs.split('|').collect();
        out.push(PluginInfo {
            format: Format::Vst3,
            path: path.to_string_lossy().into_owned(),
            id: hex(&cid),
            name,
            vendor,
            version,
            instrument: subs.contains(&"Instrument") && !subs.contains(&"Fx"),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- host-side COM objects

/// `IBStream` over a byte vector.
#[derive(Default)]
struct Stream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for Stream {
    unsafe fn read(&self, buffer: *mut c_void, n: i32, read: *mut i32) -> tresult {
        if buffer.is_null() || n < 0 {
            return kInvalidArgument;
        }
        let data = self.data.borrow();
        let pos = self.pos.get().min(data.len());
        let take = (n as usize).min(data.len() - pos);
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr().add(pos), buffer.cast::<u8>(), take);
            if !read.is_null() {
                *read = take as i32;
            }
        }
        self.pos.set(pos + take);
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, n: i32, written: *mut i32) -> tresult {
        if buffer.is_null() || n < 0 {
            return kInvalidArgument;
        }
        let mut data = self.data.borrow_mut();
        let pos = self.pos.get();
        if data.len() < pos + n as usize {
            data.resize(pos + n as usize, 0);
        }
        unsafe {
            ptr::copy_nonoverlapping(buffer.cast::<u8>(), data.as_mut_ptr().add(pos), n as usize);
            if !written.is_null() {
                *written = n;
            }
        }
        self.pos.set(pos + n as usize);
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode {
            0 => 0,
            1 => self.pos.get() as i64,
            2 => len,
            _ => return kInvalidArgument,
        };
        let to = (base + pos).max(0);
        self.pos.set(to as usize);
        if !result.is_null() {
            unsafe { *result = to };
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        if !pos.is_null() {
            unsafe { *pos = self.pos.get() as i64 };
        }
        kResultOk
    }
}

fn stream(bytes: Vec<u8>) -> (ComWrapper<Stream>, ComPtr<IBStream>) {
    let s = ComWrapper::new(Stream { data: RefCell::new(bytes), pos: Cell::new(0) });
    let p = s.to_com_ptr::<IBStream>().expect("Stream is an IBStream");
    (s, p)
}

enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<TChar>),
    Bin(Vec<u8>),
}

#[derive(Default)]
struct Attributes {
    map: RefCell<HashMap<CString, Attr>>,
}

impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}

fn key(id: *const std::ffi::c_char) -> Option<CString> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_owned())
}

impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: *const std::ffi::c_char, v: i64) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        self.map.borrow_mut().insert(k, Attr::Int(v));
        kResultOk
    }
    unsafe fn getInt(&self, id: *const std::ffi::c_char, v: *mut i64) -> tresult {
        match key(id).and_then(|k| match self.map.borrow().get(&k) {
            Some(Attr::Int(x)) => Some(*x),
            _ => None,
        }) {
            Some(x) if !v.is_null() => {
                unsafe { *v = x };
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setFloat(&self, id: *const std::ffi::c_char, v: f64) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        self.map.borrow_mut().insert(k, Attr::Float(v));
        kResultOk
    }
    unsafe fn getFloat(&self, id: *const std::ffi::c_char, v: *mut f64) -> tresult {
        match key(id).and_then(|k| match self.map.borrow().get(&k) {
            Some(Attr::Float(x)) => Some(*x),
            _ => None,
        }) {
            Some(x) if !v.is_null() => {
                unsafe { *v = x };
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setString(&self, id: *const std::ffi::c_char, s: *const TChar) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        if s.is_null() {
            return kInvalidArgument;
        }
        let mut v = vec![];
        let mut i = 0;
        loop {
            let c = unsafe { *s.add(i) };
            if c == 0 {
                break;
            }
            v.push(c);
            i += 1;
        }
        self.map.borrow_mut().insert(k, Attr::Str(v));
        kResultOk
    }
    unsafe fn getString(&self, id: *const std::ffi::c_char, out: *mut TChar, size_bytes: u32) -> tresult {
        let map = self.map.borrow();
        let Some(Attr::Str(v)) = key(id).and_then(|k| map.get(&k)) else { return kResultFalse };
        let cap = size_bytes as usize / std::mem::size_of::<TChar>();
        if out.is_null() || cap == 0 {
            return kInvalidArgument;
        }
        let n = v.len().min(cap - 1);
        unsafe {
            ptr::copy_nonoverlapping(v.as_ptr(), out, n);
            *out.add(n) = 0;
        }
        kResultOk
    }
    unsafe fn setBinary(&self, id: *const std::ffi::c_char, data: *const c_void, size: u32) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        let v = if data.is_null() { vec![] } else { unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) }.to_vec() };
        self.map.borrow_mut().insert(k, Attr::Bin(v));
        kResultOk
    }
    unsafe fn getBinary(&self, id: *const std::ffi::c_char, data: *mut *const c_void, size: *mut u32) -> tresult {
        let map = self.map.borrow();
        let Some(Attr::Bin(v)) = key(id).and_then(|k| map.get(&k)) else { return kResultFalse };
        if data.is_null() || size.is_null() {
            return kInvalidArgument;
        }
        // the bytes live as long as this list; plugins copy them before releasing the message
        unsafe {
            *data = v.as_ptr().cast();
            *size = v.len() as u32;
        }
        kResultOk
    }
}

struct Message {
    id: RefCell<Option<CString>>,
    attrs: ComPtr<IAttributeList>,
    _keep: ComWrapper<Attributes>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ref().map_or(ptr::null(), |s| s.as_ptr())
    }
    unsafe fn setMessageID(&self, id: FIDString) {
        *self.id.borrow_mut() = key(id);
    }
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs.as_ptr()
    }
}

struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

fn same_iid(p: *const TUID, iid: &[u8; 16]) -> bool {
    !p.is_null() && unsafe { std::slice::from_raw_parts(p.cast::<u8>(), 16) } == iid
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut vst3::Steinberg::Vst::String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let text: Vec<u16> = "Nusic Studio".encode_utf16().collect();
        unsafe {
            let out = &mut *name;
            out.fill(0);
            out[..text.len()].copy_from_slice(&text);
        }
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        unsafe { *obj = ptr::null_mut() };
        let wants_message = same_iid(cid, &IMessage::IID) || same_iid(iid, &IMessage::IID);
        let wants_attrs = same_iid(cid, &IAttributeList::IID) || same_iid(iid, &IAttributeList::IID);
        if wants_message {
            let attrs = ComWrapper::new(Attributes::default());
            let m = ComWrapper::new(Message { id: RefCell::new(None), attrs: attrs.to_com_ptr::<IAttributeList>().expect("attr list"), _keep: attrs });
            unsafe { *obj = m.to_com_ptr::<IMessage>().expect("message").into_raw().cast() };
            return kResultOk;
        }
        if wants_attrs {
            let a = ComWrapper::new(Attributes::default());
            unsafe { *obj = a.to_com_ptr::<IAttributeList>().expect("attr list").into_raw().cast() };
            return kResultOk;
        }
        kNoInterface
    }
}

// ---------------------------------------------------------------- the instance

pub struct Vst3Instance {
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    links: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    component: ComPtr<IComponent>,
    _host: ComWrapper<HostApp>,
    _module: Module,
    ins: Vec<Vec<Vec<f32>>>,
    outs: Vec<Vec<Vec<f32>>>,
    active: bool,
    sr: f64,
    at: i64,
}

impl Vst3Instance {
    pub fn load(path: &Path, id: &str) -> Result<Self, String> {
        let module = Module::open(path)?;
        let factory = module.factory()?;
        let cid = unhex(id).ok_or_else(|| format!("bad VST3 class id {id}"))?;
        let host = ComWrapper::new(HostApp);
        let host_ptr = host.to_com_ptr::<FUnknown>().ok_or("host context")?;
        // SAFETY: COM calls on objects the factory just created, in the order the VST3 spec gives.
        unsafe {
            let component = create::<IComponent>(&factory, &cid).ok_or("the plugin could not be created")?;
            if component.initialize(host_ptr.as_ptr()) != kResultOk {
                return Err("the plugin failed to initialize".into());
            }
            let processor = component.cast::<IAudioProcessor>().ok_or("not an audio processor")?;
            let mut ctrl_cid: TUID = [0; 16];
            let controller = if component.getControllerClassId(&mut ctrl_cid) == kResultTrue && ctrl_cid != [0; 16] {
                create::<IEditController>(&factory, &ctrl_cid).filter(|c| c.initialize(host_ptr.as_ptr()) == kResultOk)
            } else {
                component.cast::<IEditController>()
            };
            let links = match (&controller, component.cast::<IConnectionPoint>()) {
                (Some(c), Some(a)) => c.cast::<IConnectionPoint>().filter(|b| b.as_ptr().cast::<c_void>() != a.as_ptr().cast::<c_void>()).map(|b| {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                    (a, b)
                }),
                _ => None,
            };
            Ok(Self { processor, controller, links, component, _host: host, _module: module, ins: vec![], outs: vec![], active: false, sr: 48_000.0, at: 0 })
        }
    }

    /// Channel count per audio bus in one direction, main bus forced to stereo when allowed.
    unsafe fn buses(&self, dir: i32) -> Vec<usize> {
        let n = unsafe { self.component.getBusCount(MediaTypes_::kAudio as i32, dir) }.max(0);
        (0..n)
            .map(|i| {
                let mut arr: SpeakerArrangement = 0;
                if unsafe { self.processor.getBusArrangement(dir, i, &mut arr) } == kResultOk {
                    arr.count_ones() as usize
                } else {
                    let mut info: BusInfo = unsafe { std::mem::zeroed() };
                    unsafe { self.component.getBusInfo(MediaTypes_::kAudio as i32, dir, i, &mut info) };
                    info.channelCount.max(0) as usize
                }
            })
            .collect()
    }
}

unsafe fn create<I: Interface>(factory: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
    let mut obj: *mut c_void = ptr::null_mut();
    let iid: &TUID = unsafe { &*(I::IID.as_ptr().cast::<TUID>()) };
    if unsafe { factory.createInstance(cid.as_ptr(), iid.as_ptr(), &mut obj) } != kResultOk {
        return None;
    }
    unsafe { ComPtr::from_raw(obj.cast::<I>()) }
}

fn bytes_of(stream: &ComWrapper<Stream>) -> Vec<u8> {
    stream.data.borrow().clone()
}

impl Instance for Vst3Instance {
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let (comp, ctrl) = split_state(bytes);
        // SAFETY: state streams the plugin reads from; controller gets the component state first.
        unsafe {
            let (_s, p) = stream(comp.to_vec());
            if self.component.setState(p.as_ptr()) != kResultOk {
                return Err("the plugin did not accept the saved state".into());
            }
            if let Some(c) = &self.controller {
                let (_s, p) = stream(comp.to_vec());
                c.setComponentState(p.as_ptr());
                if let Some(ctrl) = ctrl {
                    let (_s, p) = stream(ctrl.to_vec());
                    c.setState(p.as_ptr());
                }
            }
        }
        Ok(())
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        // SAFETY: state streams the plugin writes into.
        unsafe {
            let (s, p) = stream(vec![]);
            if self.component.getState(p.as_ptr()) != kResultOk {
                return Err("the plugin did not give its state".into());
            }
            let comp = bytes_of(&s);
            let ctrl = match &self.controller {
                Some(c) => {
                    let (s, p) = stream(vec![]);
                    (c.getState(p.as_ptr()) == kResultOk).then(|| bytes_of(&s)).unwrap_or_default()
                }
                None => vec![],
            };
            Ok(join_state(&comp, &ctrl))
        }
    }

    fn start(&mut self, sr: f64, block: usize) -> Result<u32, String> {
        let (k_in, k_out) = (BusDirections_::kInput as i32, BusDirections_::kOutput as i32);
        // SAFETY: setup calls on an initialized component, in spec order.
        unsafe {
            let n_in = self.component.getBusCount(MediaTypes_::kAudio as i32, k_in).max(0) as usize;
            let n_out = self.component.getBusCount(MediaTypes_::kAudio as i32, k_out).max(0) as usize;
            if n_out == 0 {
                return Err("the plugin has no audio output".into());
            }
            let current = |dir, n: usize| -> Vec<SpeakerArrangement> {
                (0..n as i32)
                    .map(|i| {
                        let mut a = 0;
                        self.processor.getBusArrangement(dir, i, &mut a);
                        a
                    })
                    .collect()
            };
            let mut ins = current(k_in, n_in);
            let mut outs = current(k_out, n_out);
            if let Some(a) = ins.first_mut() {
                *a = STEREO;
            }
            outs[0] = STEREO;
            if self.processor.setBusArrangements(ins.as_mut_ptr(), n_in as i32, outs.as_mut_ptr(), n_out as i32) != kResultTrue {
                // a mono plugin, or one that only takes its own layout: keep what it has
                let (mut i2, mut o2) = (current(k_in, n_in), current(k_out, n_out));
                if let Some(a) = i2.first_mut() {
                    *a = if *a == MONO { MONO } else { STEREO };
                }
                o2[0] = if o2[0] == MONO { MONO } else { STEREO };
                self.processor.setBusArrangements(i2.as_mut_ptr(), n_in as i32, o2.as_mut_ptr(), n_out as i32);
            }
            for i in 0..n_in as i32 {
                self.component.activateBus(MediaTypes_::kAudio as i32, k_in, i, (i == 0) as u8);
            }
            for i in 0..n_out as i32 {
                self.component.activateBus(MediaTypes_::kAudio as i32, k_out, i, (i == 0) as u8);
            }
            self.ins = self.buses(k_in).into_iter().map(|c| vec![vec![0.0; block]; c]).collect();
            self.outs = self.buses(k_out).into_iter().map(|c| vec![vec![0.0; block]; c]).collect();
            let mut setup = ProcessSetup {
                processMode: ProcessModes_::kOffline as i32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
                maxSamplesPerBlock: block as i32,
                sampleRate: sr,
            };
            if self.processor.setupProcessing(&mut setup) != kResultOk {
                setup.processMode = ProcessModes_::kRealtime as i32;
                if self.processor.setupProcessing(&mut setup) != kResultOk {
                    return Err("the plugin refused 32-bit processing at this sample rate".into());
                }
            }
            if self.component.setActive(1) != kResultOk {
                return Err("the plugin could not be activated".into());
            }
            self.active = true;
            self.processor.setProcessing(1); // kNotImplemented is common and fine
            self.sr = sr;
            self.at = 0;
            Ok(self.processor.getLatencySamples())
        }
    }

    fn process(&mut self, in_l: &mut [f32], in_r: &mut [f32], out_l: &mut [f32], out_r: &mut [f32]) -> Result<(), String> {
        let n = in_l.len();
        if let Some(main) = self.ins.first_mut() {
            match main.len() {
                0 => {}
                1 => {
                    main[0].clear();
                    main[0].extend(in_l.iter().zip(in_r.iter()).map(|(a, b)| (a + b) * 0.5));
                }
                _ => {
                    main[0].clear();
                    main[0].extend_from_slice(in_l);
                    main[1].clear();
                    main[1].extend_from_slice(in_r);
                    for c in main.iter_mut().skip(2) {
                        c.clear();
                        c.resize(n, 0.0);
                    }
                }
            }
        }
        for c in self.ins.iter_mut().skip(1).flatten() {
            c.clear();
            c.resize(n, 0.0);
        }
        for c in self.outs.iter_mut().flatten() {
            c.clear();
            c.resize(n, 0.0);
        }
        let mut in_ptrs: Vec<Vec<*mut f32>> = self.ins.iter_mut().map(|b| b.iter_mut().map(|c| c.as_mut_ptr()).collect()).collect();
        let mut out_ptrs: Vec<Vec<*mut f32>> = self.outs.iter_mut().map(|b| b.iter_mut().map(|c| c.as_mut_ptr()).collect()).collect();
        let bus = |p: &mut Vec<*mut f32>| AudioBusBuffers { numChannels: p.len() as i32, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: p.as_mut_ptr() } };
        let mut in_buses: Vec<AudioBusBuffers> = in_ptrs.iter_mut().map(bus).collect();
        let mut out_buses: Vec<AudioBusBuffers> = out_ptrs.iter_mut().map(bus).collect();
        // SAFETY: zeroed POD context, then the fields a plain transport needs.
        let mut ctx: ProcessContext = unsafe { std::mem::zeroed() };
        ctx.state = (StatesAndFlags_::kPlaying | StatesAndFlags_::kTempoValid | StatesAndFlags_::kTimeSigValid | StatesAndFlags_::kProjectTimeMusicValid) as u32;
        ctx.sampleRate = self.sr;
        ctx.projectTimeSamples = self.at;
        ctx.continousTimeSamples = self.at;
        ctx.tempo = 120.0;
        ctx.projectTimeMusic = self.at as f64 / self.sr * 2.0;
        ctx.timeSigNumerator = 4;
        ctx.timeSigDenominator = 4;
        let mut data = ProcessData {
            processMode: ProcessModes_::kOffline as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: n as i32,
            numInputs: in_buses.len() as i32,
            numOutputs: out_buses.len() as i32,
            inputs: if in_buses.is_empty() { ptr::null_mut() } else { in_buses.as_mut_ptr() },
            outputs: out_buses.as_mut_ptr(),
            inputParameterChanges: ptr::null_mut(),
            outputParameterChanges: ptr::null_mut(),
            inputEvents: ptr::null_mut(),
            outputEvents: ptr::null_mut(),
            processContext: &mut ctx,
        };
        // SAFETY: every buffer pointer above lives until this call returns.
        let r = unsafe { self.processor.process(&mut data) };
        if r != kResultOk {
            return Err(format!("process returned {r}"));
        }
        self.at += n as i64;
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
        if self.active {
            // SAFETY: matching the start calls.
            unsafe {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
            self.active = false;
        }
    }
}

impl Drop for Vst3Instance {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: tear-down in reverse order of `load`.
        unsafe {
            if let Some((a, b)) = self.links.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(c) = self.controller.take() {
                if c.as_ptr().cast::<c_void>() != self.component.as_ptr().cast::<c_void>() {
                    c.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

fn join_state(comp: &[u8], ctrl: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(12 + comp.len() + ctrl.len());
    v.extend_from_slice(MAGIC);
    v.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    v.extend_from_slice(comp);
    v.extend_from_slice(&(ctrl.len() as u32).to_le_bytes());
    v.extend_from_slice(ctrl);
    v
}

/// (component, controller) from a saved state; bytes without the header are component-only.
fn split_state(b: &[u8]) -> (&[u8], Option<&[u8]>) {
    let parse = || -> Option<(&[u8], &[u8])> {
        let rest = b.strip_prefix(MAGIC)?;
        let n = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let comp = rest.get(4..4 + n)?;
        let rest = &rest[4 + n..];
        let m = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        Some((comp, rest.get(4..4 + m)?))
    };
    match parse() {
        Some((c, k)) => (c, (!k.is_empty()).then_some(k)),
        None => (b, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_round_trip_as_hex() {
        let cid: TUID = [0x12, -0x01, 0, 0x7f, -0x80, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        let h = hex(&cid);
        assert_eq!(h.len(), 32);
        assert!(h.starts_with("12ff007f80"));
        assert_eq!(unhex(&h), Some(cid));
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn state_keeps_both_halves() {
        let s = join_state(b"comp", b"ctrl!");
        assert_eq!(split_state(&s), (&b"comp"[..], Some(&b"ctrl!"[..])));
        assert_eq!(split_state(&join_state(b"c", b"")), (&b"c"[..], None));
        assert_eq!(split_state(b"raw bytes"), (&b"raw bytes"[..], None), "older/foreign state = component only");
    }

    #[test]
    fn the_memory_stream_reads_writes_and_seeks() {
        let (s, p) = stream(vec![]);
        unsafe {
            let mut w = 0;
            let mut data = *b"hello";
            assert_eq!(p.write(data.as_mut_ptr().cast(), 5, &mut w), kResultOk);
            assert_eq!(w, 5);
            let mut at = 0;
            p.seek(1, 0, &mut at);
            let mut buf = [0u8; 8];
            let mut r = 0;
            p.read(buf.as_mut_ptr().cast(), 8, &mut r);
            assert_eq!((at, r, &buf[..4]), (1, 4, &b"ello"[..]));
        }
        assert_eq!(bytes_of(&s), b"hello");
    }
}
