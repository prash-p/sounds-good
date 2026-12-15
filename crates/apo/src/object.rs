//! The COM object `audiodg.exe` creates for each output device the APO is
//! set up on.
//!
//! It is written out by hand (an object with one vtable pointer per
//! interface) rather than generated, because the audio engine relies on
//! answers the generated glue cannot give, such as `S_FALSE` together with
//! a suggested format.
//!
//! Every entry point catches panics. A bug in the processing then switches
//! it off and lets the sound through untouched, rather than taking down the
//! audio engine and with it every sound on the computer.
//!
//! The audio engine calls in from several threads: setup calls
//! (`Initialize`, the format questions, `LockForProcess`, …) from its own,
//! one at a time, and `APOProcess` from its real-time thread, only between
//! `LockForProcess` and `UnlockForProcess`. The real-time side never waits:
//! it only ever tries its lock, which nobody else holds while it may run.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicI64, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use windows::core::{IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT};
use windows::Win32::Foundation::{E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, E_UNEXPECTED, HANDLE, S_FALSE, S_OK};
use windows::Win32::Media::Audio::Apo::{
    IAudioMediaType, IAudioProcessingObject, IAudioProcessingObjectConfiguration,
    IAudioProcessingObjectConfiguration_Vtbl, IAudioProcessingObjectNotifications,
    IAudioProcessingObjectNotifications_Vtbl, IAudioProcessingObjectRT, IAudioProcessingObjectRT_Vtbl,
    IAudioProcessingObject_Vtbl, IAudioSystemEffects, IAudioSystemEffects2, IAudioSystemEffects2_Vtbl,
    IAudioSystemEffects_Vtbl, APOERR_ALREADY_INITIALIZED, APOERR_ALREADY_UNLOCKED, APOERR_APO_LOCKED,
    APOERR_FORMAT_NOT_SUPPORTED, APOERR_INVALID_CONNECTION_FORMAT, APOERR_NOT_INITIALIZED,
    APOERR_NUM_CONNECTIONS_INVALID, APO_CONNECTION_BUFFER_TYPE_EXTERNAL, APO_CONNECTION_DESCRIPTOR,
    APO_CONNECTION_PROPERTY, APO_FLAG_BITSPERSAMPLE_MUST_MATCH, APO_FLAG_DEFAULT, APO_FLAG_FRAMESPERSECOND_MUST_MATCH,
    APO_FLAG_INPLACE, APO_FLAG_SAMPLESPERFRAME_MUST_MATCH, APO_NOTIFICATION, APO_NOTIFICATION_DESCRIPTOR,
    APO_REG_PROPERTIES, BUFFER_SILENT, BUFFER_VALID,
};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::GetCurrentProcessId;

use sounds_good_link::file::Mapping;
use sounds_good_link::{endpoint_key, flags, Engine, Region, APO_CLSID};

use crate::env::{debug_log, read_init, Environment};
use crate::format::{verdict, Format, Verdict};
use crate::hosted::Hosted;

/// Where each interface's vtable pointer sits in [`Apo`].
const APO: usize = 0;
const RT: usize = 1;
const CONFIG: usize = 2;
const EFFECTS: usize = 3;
const NOTIFICATIONS: usize = 4;
const OWN: usize = 5;

/// The APO.
///
/// The audio engine makes it part of an object of its own (COM
/// aggregation): then that "outer" object is its identity, every interface
/// but the APO's own `IUnknown` passes `QueryInterface`, `AddRef` and
/// `Release` on to it, and the outer object holds the APO through that own
/// `IUnknown`, whose count of references decides when the APO goes. Made on
/// its own, the APO is its own identity, through `IAudioProcessingObject`.
#[repr(C)]
pub(crate) struct Apo {
    // One vtable pointer per interface, in the order of the constants
    // above.
    apo: &'static IAudioProcessingObject_Vtbl,
    rt: &'static IAudioProcessingObjectRT_Vtbl,
    config: &'static IAudioProcessingObjectConfiguration_Vtbl,
    effects: &'static IAudioSystemEffects2_Vtbl,
    notifications: &'static IAudioProcessingObjectNotifications_Vtbl,
    own: &'static IUnknown_Vtbl,

    /// The object this one is part of (not counted, as COM's rules have
    /// it: it holds this one), or null.
    outer: *mut c_void,
    /// References through the APO's own `IUnknown`, or, made on its own,
    /// through any of its interfaces.
    refs: AtomicU32,
    env: &'static dyn Environment,
    /// Everything but the real-time state; only for the setup calls.
    setup: Mutex<Setup>,
    /// What `APOProcess` needs: there between `LockForProcess` and
    /// `UnlockForProcess`.
    stream: Mutex<Option<Stream>>,
    /// `Reset` was called: the real-time side forgets what it heard.
    reset: AtomicBool,
    /// The processing's own delay, 100 ns units.
    latency: AtomicI64,
    /// Input channels while locked, else 0.
    input_channels: AtomicU32,
    /// Makes the processing panic, to test that this is survived.
    #[cfg(test)]
    pub explode: AtomicBool,
}

#[derive(Default)]
struct Setup {
    initialized: bool,
    discovery_only: bool,
    locked: bool,
    /// [`endpoint_key`] of the output device, 0 when unknown.
    key: u64,
    hosted: HostedState,
    mapping: Option<Arc<Mapping>>,
}

#[derive(Default)]
enum HostedState {
    /// The APO took an empty place.
    #[default]
    None,
    Loaded(Arc<Hosted>),
    /// There was an effect in the place, but it could not be loaded.
    Failed,
}

/// The real-time side's state.
struct Stream {
    /// `None` when the format is not processed, or the processing failed:
    /// the sound passes through.
    engine: Option<Engine>,
    channels: usize,
    rate: f32,
    input_frame_bytes: usize,
    /// The most frames a buffer on the way through holds.
    max_frames: usize,
    hosted: Option<Arc<Hosted>>,
    /// Holds the processed audio on its way to the hosted effect, when that
    /// cannot work in the output buffer. 8-byte aligned.
    scratch: Vec<u64>,
    mapping: Option<Arc<Mapping>>,
    key: u64,
    pid: u32,
    /// Index of the slot reported into.
    slot: Option<usize>,
    /// When to look for a slot next, if there is none.
    next_claim_ms: u64,
    /// [`flags`] besides `PROCESSING`.
    flags: u32,
    hosted_latency_us: u32,
    latency_frames: usize,
    /// Blocks processed, for the log when the stream ends.
    blocks: u64,
}

// SAFETY: `outer` is only used to call the outer object's `IUnknown`, which
// COM objects that aggregate others allow from any thread (the audio
// engine's do: the APO is "Both" threaded); everything else is
// synchronized.
unsafe impl Send for Apo {}
// SAFETY: as above.
unsafe impl Sync for Apo {}

impl Apo {
    /// A new object with one reference, as its own `IUnknown`: as part of
    /// `outer` if it is not null.
    pub fn create(env: &'static dyn Environment, outer: *mut c_void) -> *mut c_void {
        let object = Box::new(Apo {
            apo: &APO_VTBL,
            rt: &RT_VTBL,
            config: &CONFIG_VTBL,
            effects: &EFFECTS_VTBL,
            notifications: &NOTIFICATIONS_VTBL,
            own: &OWN_VTBL,
            outer,
            refs: AtomicU32::new(1),
            env,
            setup: Mutex::default(),
            stream: Mutex::new(None),
            reset: AtomicBool::new(false),
            latency: AtomicI64::new(0),
            input_channels: AtomicU32::new(0),
            #[cfg(test)]
            explode: AtomicBool::new(false),
        });
        let own = if outer.is_null() { APO } else { OWN };
        (Box::into_raw(object) as *mut *const c_void).wrapping_add(own).cast()
    }

    /// The pointer that is this object's interface number `index`.
    fn interface(&self, index: usize) -> *mut c_void {
        (self as *const Apo as *const *const c_void).wrapping_add(index) as *mut c_void
    }

    fn setup(&self) -> MutexGuard<'_, Setup> {
        self.setup.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hosted(&self) -> Option<Arc<Hosted>> {
        match &self.setup().hosted {
            HostedState::Loaded(h) => Some(h.clone()),
            _ => None,
        }
    }

    // IUnknown

    /// The outer object's `IUnknown` functions, when there is one.
    fn outer(&self) -> Option<&IUnknown_Vtbl> {
        // SAFETY: the outer object is a live COM object (it holds this
        // one), whose first field is its vtable.
        (!self.outer.is_null()).then(|| unsafe { &**(self.outer as *const *const IUnknown_Vtbl) })
    }

    /// `QueryInterface` through any interface but the own `IUnknown`.
    fn query_interface(&self, iid: &GUID, out: *mut *mut c_void) -> HRESULT {
        match self.outer() {
            // SAFETY: passed on as received.
            Some(outer) => unsafe { (outer.QueryInterface)(self.outer, iid, out) },
            None => self.own_query_interface(iid, out),
        }
    }

    /// `AddRef` through any interface but the own `IUnknown`.
    fn add_ref(&self) -> u32 {
        match self.outer() {
            // SAFETY: a plain call on the outer object.
            Some(outer) => unsafe { (outer.AddRef)(self.outer) },
            None => self.refs.fetch_add(1, Relaxed) + 1,
        }
    }

    /// `QueryInterface` through the own `IUnknown`. A reference for an
    /// interface other than that is the outer object's, as COM's rules
    /// say: whoever asked holds the outer object through it.
    fn own_query_interface(&self, iid: &GUID, out: *mut *mut c_void) -> HRESULT {
        let index = match *iid {
            IUnknown::IID if !self.outer.is_null() => OWN,
            IUnknown::IID | IAudioProcessingObject::IID => APO,
            IAudioProcessingObjectRT::IID => RT,
            IAudioProcessingObjectConfiguration::IID => CONFIG,
            IAudioSystemEffects::IID | IAudioSystemEffects2::IID => EFFECTS,
            IAudioProcessingObjectNotifications::IID => NOTIFICATIONS,
            _ => {
                debug_log(&format!("has no interface {iid:?}"));
                // SAFETY: checked for null by the caller.
                unsafe { *out = std::ptr::null_mut() };
                return E_NOINTERFACE;
            }
        };
        if index == OWN {
            self.refs.fetch_add(1, Relaxed);
        } else {
            self.add_ref();
        }
        // SAFETY: as above.
        unsafe { *out = self.interface(index) };
        S_OK
    }

    // IAudioProcessingObject

    fn reset(&self) -> HRESULT {
        self.reset.store(true, Release);
        self.hosted().map_or(S_OK, |h| h.reset())
    }

    fn get_latency(&self, out: &mut i64) -> HRESULT {
        let hosted = self.hosted().and_then(|h| h.latency()).unwrap_or(0);
        *out = self.latency.load(Relaxed).saturating_add(hosted);
        S_OK
    }

    fn get_registration_properties(&self, out: &mut *mut APO_REG_PROPERTIES) -> HRESULT {
        *out = std::ptr::null_mut();
        // The format rules are the hosted effect's, which decides the format
        // on the way out; the APO itself follows any.
        let must_match = APO_FLAG_FRAMESPERSECOND_MUST_MATCH.0
            | APO_FLAG_SAMPLESPERFRAME_MUST_MATCH.0
            | APO_FLAG_BITSPERSAMPLE_MUST_MATCH.0;
        let rules = self.hosted().map_or(APO_FLAG_DEFAULT.0, |h| h.flags() & must_match);
        let properties = registration(rules | APO_FLAG_INPLACE.0);
        // SAFETY: allocated as the caller expects to free it.
        let p = unsafe { CoTaskMemAlloc(std::mem::size_of::<APO_REG_PROPERTIES>()) } as *mut APO_REG_PROPERTIES;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        // SAFETY: freshly allocated, large enough, and suitably aligned.
        unsafe { p.write(properties) };
        *out = p;
        S_OK
    }

    fn initialize(&self, data: *const u8, size: u32) -> HRESULT {
        let mut setup = self.setup();
        if setup.initialized {
            debug_log("initialized twice");
            return APOERR_ALREADY_INITIALIZED;
        }
        // SAFETY: as the audio engine passed it.
        let info = match unsafe { read_init(data, size) } {
            Ok(info) => info,
            Err(hr) => {
                // SAFETY: as the audio engine passed it, when there are
                // four bytes.
                let said = (!data.is_null() && size >= 4).then(|| unsafe { (data as *const u32).read_unaligned() });
                debug_log(&format!(
                    "could not initialize: {hr:?}, given {size} bytes at {data:?}, which say they are {said:?}"
                ));
                return hr;
            }
        };
        setup.key = info.endpoint_id.as_deref().map_or(0, endpoint_key);
        // SAFETY: `read_init` checked that `size` bytes are there.
        let bytes = unsafe { std::slice::from_raw_parts(data, size as usize) };
        let clsid = info.endpoint_id.as_deref().and_then(|id| self.env.hosted_clsid(id));
        setup.hosted = match clsid {
            // Never itself, which would go on forever.
            Some(clsid) if clsid == GUID::from_u128(APO_CLSID) => HostedState::None,
            Some(clsid) => match self.load(clsid, bytes) {
                Ok(hosted) => HostedState::Loaded(Arc::new(hosted)),
                Err(hr) => {
                    debug_log(&format!("could not load the device's effect {clsid:?}: {hr:?}"));
                    HostedState::Failed
                }
            },
            None => HostedState::None,
        };
        setup.discovery_only = info.discovery_only;
        debug_log(&format!(
            "initialized for {} ({size} bytes){}{}",
            info.endpoint_id.as_deref().unwrap_or("no known device"),
            if info.discovery_only {
                ", only to be asked about"
            } else {
                ""
            },
            match (&setup.hosted, clsid) {
                (HostedState::Loaded(_), Some(clsid)) => format!(", hosting {clsid:?}"),
                (HostedState::Failed, Some(clsid)) => format!(", without {clsid:?}"),
                _ => String::new(),
            },
        ));
        if !info.discovery_only {
            setup.mapping = self.map();
        }
        setup.initialized = true;
        S_OK
    }

    fn load(&self, clsid: GUID, init: &[u8]) -> Result<Hosted, HRESULT> {
        let object = self.env.create(&clsid).map_err(|e| e.code())?;
        let hosted = Hosted::new(clsid, &object).map_err(|e| e.code())?;
        let hr = hosted.initialize(init);
        if hr.is_err() {
            return Err(hr);
        }
        Ok(hosted)
    }

    /// Maps the shared file, which the window may not have created yet.
    fn map(&self) -> Option<Arc<Mapping>> {
        let Some(path) = self.env.link_path() else {
            debug_log("could not find the shared file's folder");
            return None;
        };
        match Mapping::open(&path, false) {
            Ok(mapping) => Some(Arc::new(mapping)),
            Err(e) => {
                debug_log(&format!("could not open {}: {e}", path.display()));
                None
            }
        }
    }

    fn is_format_supported(
        &self,
        output: bool,
        opposite: *mut c_void,
        requested: *mut c_void,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if requested.is_null() || out.is_null() {
            return E_POINTER;
        }
        // SAFETY: checked for null.
        unsafe { *out = std::ptr::null_mut() };
        if let Some(hosted) = self.hosted() {
            // SAFETY: forwarded as received.
            return unsafe {
                if output {
                    hosted.is_output_format_supported(opposite, requested, out)
                } else {
                    hosted.is_input_format_supported(opposite, requested, out)
                }
            };
        }
        // SAFETY: the audio engine's media types, or null.
        let (wanted, other) = unsafe {
            (
                Format::read(requested),
                (!opposite.is_null()).then(|| Format::read(opposite)),
            )
        };
        let (answer, hr) = match verdict(wanted, other) {
            Verdict::Accept => (requested, S_OK),
            Verdict::SuggestOpposite => (opposite, S_FALSE),
            Verdict::Refuse => {
                debug_log(&format!(
                    "refused the {} format {wanted:?} (the other side {other:?})",
                    if output { "output" } else { "input" }
                ));
                return APOERR_FORMAT_NOT_SUPPORTED;
            }
        };
        // SAFETY: a live media type; the clone is the reference handed out.
        unsafe {
            *out = IAudioMediaType::from_raw_borrowed(&answer).map_or(std::ptr::null_mut(), |m| m.clone().into_raw());
        }
        hr
    }

    fn get_input_channel_count(&self, out: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        if let Some(hosted) = self.hosted() {
            // SAFETY: checked for null.
            return unsafe { hosted.get_input_channel_count(out) };
        }
        match self.input_channels.load(Relaxed) {
            0 => APOERR_NOT_INITIALIZED,
            channels => {
                // SAFETY: checked for null.
                unsafe { *out = channels };
                S_OK
            }
        }
    }

    // IAudioProcessingObjectConfiguration

    fn lock_for_process(
        &self,
        inputs: u32,
        input: *const *const APO_CONNECTION_DESCRIPTOR,
        outputs: u32,
        output: *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> HRESULT {
        let mut setup = self.setup();
        if !setup.initialized {
            return APOERR_NOT_INITIALIZED;
        }
        if setup.locked {
            return APOERR_APO_LOCKED;
        }
        if inputs != 1 || outputs != 1 || input.is_null() || output.is_null() {
            return APOERR_NUM_CONNECTIONS_INVALID;
        }
        // SAFETY: one descriptor each way, as the engine said.
        let (i, o) = unsafe { (*input, *output) };
        if i.is_null() || o.is_null() {
            return E_POINTER;
        }
        // SAFETY: valid descriptors, for the duration of the call.
        let (i, o) = unsafe { (&*i, &*o) };
        // SAFETY: the descriptors' media types, borrowed.
        let formats = unsafe { (Format::read(media(i)), Format::read(media(o))) };
        let (Some(fin), Some(fout)) = formats else {
            debug_log(&format!("could not start: formats not understood ({formats:?})"));
            return APOERR_INVALID_CONNECTION_FORMAT;
        };
        if setup.mapping.is_none() && !setup.discovery_only {
            setup.mapping = self.map();
        }

        let mut flags = 0;
        let mut hosted = None;
        let mut scratch = Vec::new();
        let mut hosted_latency_us = 0;
        let max_in = i.u32MaxFrameCount as usize;
        match &setup.hosted {
            HostedState::Loaded(h) => {
                // In the output buffer if it can, else through a buffer of
                // its own.
                let in_place = h.in_place() && fin == fout;
                if !in_place {
                    scratch = vec![0u64; (max_in * fin.frame_bytes()).div_ceil(8)];
                }
                let descriptor = APO_CONNECTION_DESCRIPTOR {
                    Type: if in_place {
                        o.Type
                    } else {
                        APO_CONNECTION_BUFFER_TYPE_EXTERNAL
                    },
                    pBuffer: if in_place { o.pBuffer } else { scratch.as_ptr() as usize },
                    u32MaxFrameCount: i.u32MaxFrameCount,
                    // SAFETY: a copy of the pointer, never released: it is
                    // the input's, borrowed for the call.
                    pFormat: unsafe { std::ptr::read(&i.pFormat) },
                    u32Signature: i.u32Signature,
                };
                // SAFETY: a valid descriptor, and the engine's outputs.
                let hr = unsafe { h.lock_for_process(&descriptor, output) };
                if hr.is_ok() {
                    flags |= flags::HOSTING;
                    hosted_latency_us = h.latency().map_or(0, |l| (l / 10).clamp(0, u32::MAX as i64) as u32);
                    hosted = Some(h.clone());
                } else if fin == fout {
                    // Without it, then.
                    debug_log(&format!("the device's effect refused to start: {hr:?}"));
                    flags |= flags::HOSTED_FAILED;
                    scratch = Vec::new();
                } else {
                    // Without it the output would be in the wrong format.
                    debug_log(&format!("could not start: the device's effect refused to: {hr:?}"));
                    return hr;
                }
            }
            HostedState::Failed => flags |= flags::HOSTED_FAILED,
            HostedState::None => {}
        }
        if hosted.is_none() && fin != fout {
            debug_log(&format!("could not start: {fin:?} in, but {fout:?} out"));
            return APOERR_INVALID_CONNECTION_FORMAT;
        }

        let processed = fin.is_float32() && Engine::supports(fin.rate, fin.channels as usize);
        let engine = processed.then(|| Engine::new(fin.rate, fin.channels as usize));
        if engine.is_none() {
            flags |= flags::FORMAT_UNSUPPORTED;
        }
        let latency_frames = engine.as_ref().map_or(0, Engine::latency_frames);
        self.latency.store(to_100ns(latency_frames, fin.rate), Relaxed);
        let max_frames = match (&hosted, scratch.is_empty()) {
            // Through the scratch buffer, which holds what the input does.
            (Some(_), false) => max_in,
            // In the output buffer.
            _ => max_in.min(o.u32MaxFrameCount as usize),
        };
        let stream = Stream {
            engine,
            channels: fin.channels as usize,
            rate: fin.rate,
            input_frame_bytes: fin.frame_bytes(),
            max_frames,
            hosted,
            scratch,
            mapping: setup.mapping.clone(),
            key: setup.key,
            // SAFETY: no preconditions.
            pid: unsafe { GetCurrentProcessId() },
            slot: None,
            next_claim_ms: 0,
            flags,
            hosted_latency_us,
            latency_frames,
            blocks: 0,
        };
        debug_log(&format!(
            "started: {fin:?}, up to {max_frames} frames a block, {}, {}, flags {flags:#x}",
            if stream.engine.is_some() {
                "processed"
            } else {
                "passed through"
            },
            if stream.mapping.is_some() {
                "shared file open"
            } else {
                "no shared file"
            },
        ));
        *self.stream.lock().unwrap_or_else(PoisonError::into_inner) = Some(stream);
        self.input_channels.store(fin.channels, Relaxed);
        setup.locked = true;
        S_OK
    }

    fn unlock_for_process(&self) -> HRESULT {
        let mut setup = self.setup();
        if !setup.locked {
            return APOERR_ALREADY_UNLOCKED;
        }
        let stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(stream) = stream {
            debug_log(&format!(
                "stopped after {} blocks, reported in slot {:?}",
                stream.blocks, stream.slot
            ));
            if let Some(hosted) = &stream.hosted {
                let _ = hosted.unlock_for_process();
            }
            // Tell the window at once that nothing is processed here now.
            if let (Some(slot), Some(region)) = (stream.slot, stream.region()) {
                region.slots[slot].set_flags(stream.flags);
            }
        }
        self.input_channels.store(0, Relaxed);
        setup.locked = false;
        S_OK
    }

    // IAudioProcessingObjectRT

    fn process(
        &self,
        inputs: u32,
        input: *const *const APO_CONNECTION_PROPERTY,
        outputs: u32,
        output: *mut *mut APO_CONNECTION_PROPERTY,
    ) {
        if inputs != 1 || outputs != 1 || input.is_null() || output.is_null() {
            return;
        }
        // SAFETY: one connection each way, as the engine said.
        let (i, o) = unsafe { (*input, *output) };
        if i.is_null() || o.is_null() {
            return;
        }
        let mut guard = match self.stream.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            // Only if called outside of LockForProcess…UnlockForProcess.
            Err(TryLockError::WouldBlock) => return silence(i, o),
        };
        let Some(stream) = guard.as_mut() else {
            return silence(i, o);
        };
        if self.reset.swap(false, Acquire) {
            if let Some(engine) = &mut stream.engine {
                engine.reset();
            }
        }
        #[cfg(test)]
        let explode = self.explode.load(Relaxed);
        #[cfg(not(test))]
        let explode = false;
        // SAFETY: the engine's connections, as checked above.
        unsafe { stream.process(&*i, o, output, explode) };
        let latency = stream.engine.as_ref().map_or(0, Engine::latency_frames);
        if latency != stream.latency_frames {
            stream.latency_frames = latency;
            self.latency.store(to_100ns(latency, stream.rate), Relaxed);
        }
    }

    fn calc_input_frames(&self, frames: u32) -> u32 {
        self.hosted().map_or(frames, |h| h.calc_input_frames(frames))
    }

    fn calc_output_frames(&self, frames: u32) -> u32 {
        self.hosted().map_or(frames, |h| h.calc_output_frames(frames))
    }

    // IAudioSystemEffects2

    fn get_effects_list(&self, ids: *mut *mut GUID, count: *mut u32, event: HANDLE) -> HRESULT {
        if ids.is_null() || count.is_null() {
            return E_POINTER;
        }
        // SAFETY: forwarded as received.
        if let Some(hr) = self
            .hosted()
            .and_then(|h| unsafe { h.get_effects_list(ids, count, event) })
        {
            return hr;
        }
        // SAFETY: checked for null.
        unsafe {
            *ids = std::ptr::null_mut();
            *count = 0;
        }
        S_OK
    }

    // IAudioProcessingObjectNotifications

    fn get_notification_registration(
        &self,
        descriptors: *mut *mut APO_NOTIFICATION_DESCRIPTOR,
        count: *mut u32,
    ) -> HRESULT {
        if descriptors.is_null() || count.is_null() {
            return E_POINTER;
        }
        // SAFETY: forwarded as received.
        if let Some(hr) = self
            .hosted()
            .and_then(|h| unsafe { h.get_notification_registration(descriptors, count) })
        {
            return hr;
        }
        // SAFETY: checked for null.
        unsafe {
            *descriptors = std::ptr::null_mut();
            *count = 0;
        }
        S_OK
    }

    fn handle_notification(&self, notification: *const APO_NOTIFICATION) {
        if let Some(hosted) = self.hosted() {
            // SAFETY: forwarded as received.
            unsafe { hosted.handle_notification(notification) };
        }
    }
}

impl Stream {
    fn region(&self) -> Option<&Region> {
        self.mapping.as_deref().and_then(Mapping::region)
    }

    /// One block: the input is copied to where it is processed, processed,
    /// then handed to the hosted effect, which writes the output; or, with
    /// none, processed in the output buffer.
    ///
    /// # Safety
    /// `input` and `output` (which `outputs` points to) are the engine's
    /// connections, their buffers in the formats locked for.
    unsafe fn process(
        &mut self,
        input: &APO_CONNECTION_PROPERTY,
        output: *mut APO_CONNECTION_PROPERTY,
        outputs: *mut *mut APO_CONNECTION_PROPERTY,
        explode: bool,
    ) {
        // SAFETY: the engine's output connection.
        let out = unsafe { &mut *output };
        let frames = (input.u32ValidFrameCount as usize).min(self.max_frames);
        self.blocks += 1;
        if input.pBuffer == 0 || out.pBuffer == 0 {
            out.u32ValidFrameCount = frames as u32;
            out.u32BufferFlags = BUFFER_SILENT;
            return;
        }
        let silent = input.u32BufferFlags == BUFFER_SILENT;
        let work = if self.scratch.is_empty() {
            out.pBuffer as *mut u8
        } else {
            self.scratch.as_mut_ptr() as *mut u8
        };
        let bytes = frames * self.input_frame_bytes;
        // SAFETY: both hold at least `frames` frames of the input format
        // (`max_frames` sees to that); `copy` allows them to overlap, and
        // in place they are the same.
        unsafe {
            if silent {
                std::ptr::write_bytes(work, 0, bytes);
            } else if input.pBuffer as *const u8 != work {
                std::ptr::copy(input.pBuffer as *const u8, work, bytes);
            }
        }

        let now = tick();
        let mut buffer_flags = if silent { BUFFER_SILENT } else { BUFFER_VALID };
        // Another reference to the mapping (no more than a counter going
        // up), so that the slot can be written below.
        let mapping = self.mapping.clone();
        let region = mapping.as_deref().and_then(Mapping::region);
        if let Some(engine) = &mut self.engine {
            if (work as usize) % std::mem::align_of::<f32>() == 0 {
                // SAFETY: `frames` frames of 32-bit floats, aligned, not
                // otherwise borrowed.
                let samples = unsafe { std::slice::from_raw_parts_mut(work as *mut f32, frames * self.channels) };
                let done = catch_unwind(AssertUnwindSafe(|| {
                    if explode {
                        panic!("the processing failed (as the test asked)");
                    }
                    engine.process(region, now, samples)
                }));
                if done.is_ok() {
                    buffer_flags = BUFFER_VALID;
                } else {
                    // Never again in this stream: pass through.
                    self.engine = None;
                    self.flags |= flags::FAILED;
                }
            }
        }

        match &self.hosted {
            Some(hosted) => {
                let handed = APO_CONNECTION_PROPERTY {
                    pBuffer: work as usize,
                    u32ValidFrameCount: frames as u32,
                    u32BufferFlags: buffer_flags,
                    u32Signature: input.u32Signature,
                };
                // SAFETY: the processed audio in the input format, and the
                // engine's outputs.
                unsafe { hosted.process(&handed, outputs) };
            }
            None => {
                out.u32ValidFrameCount = frames as u32;
                out.u32BufferFlags = buffer_flags;
            }
        }
        self.report(region, now, frames);
    }

    /// Tells the window what happens here, in this device's slot (claimed
    /// at most once a second while it has none).
    fn report(&mut self, region: Option<&Region>, now: u64, frames: usize) {
        let Some(region) = region else { return };
        if self.key == 0 {
            return;
        }
        let index = match self.slot {
            Some(i) if region.slots[i].endpoint() == self.key => i,
            _ => {
                self.slot = None;
                if now < self.next_claim_ms {
                    return;
                }
                self.next_claim_ms = now + 1_000;
                let Some(slot) = region.claim(self.key, now, self.pid) else {
                    return;
                };
                slot.set_format(self.rate as u32, self.channels as u32);
                let Some(i) = region.slots.iter().position(|s| std::ptr::eq(s, slot)) else {
                    return;
                };
                self.slot = Some(i);
                i
            }
        };
        let slot = &region.slots[index];
        match &self.engine {
            Some(engine) => engine.report(slot, self.flags, self.hosted_latency_us),
            None => {
                slot.set_flags(self.flags);
                slot.set_latency(0, self.hosted_latency_us);
            }
        }
        slot.advance(frames as u64, now);
    }
}

/// Marks the output silent: for when there is nothing to process with.
fn silence(input: *const APO_CONNECTION_PROPERTY, output: *mut APO_CONNECTION_PROPERTY) {
    // SAFETY: the engine's connections, checked for null by the caller.
    unsafe {
        (*output).u32ValidFrameCount = (*input).u32ValidFrameCount;
        (*output).u32BufferFlags = BUFFER_SILENT;
    }
}

/// The media type of a descriptor, borrowed.
fn media(descriptor: &APO_CONNECTION_DESCRIPTOR) -> *mut c_void {
    descriptor.pFormat.as_ref().map_or(std::ptr::null_mut(), |m| m.as_raw())
}

/// Milliseconds since boot.
fn tick() -> u64 {
    // SAFETY: no preconditions.
    unsafe { GetTickCount64() }
}

/// Frames at `rate` in units of 100 ns.
fn to_100ns(frames: usize, rate: f32) -> i64 {
    (frames as f64 * 10_000_000.0 / rate as f64).round() as i64
}

/// The APO's registration, with `flags`.
pub(crate) fn registration(flags: i32) -> APO_REG_PROPERTIES {
    fn text(s: &str) -> [u16; 256] {
        let mut out = [0u16; 256];
        for (o, c) in out.iter_mut().zip(s.encode_utf16().take(255)) {
            *o = c;
        }
        out
    }
    let (major, minor) = sounds_good_link::apo_version();
    APO_REG_PROPERTIES {
        clsid: GUID::from_u128(APO_CLSID),
        Flags: windows::Win32::Media::Audio::Apo::APO_FLAG(flags),
        szFriendlyName: text(sounds_good_link::APO_NAME),
        szCopyrightInfo: text(sounds_good_link::APO_COPYRIGHT),
        u32MajorVersion: major,
        u32MinorVersion: minor,
        u32MinInputConnections: 1,
        u32MaxInputConnections: 1,
        u32MinOutputConnections: 1,
        u32MaxOutputConnections: 1,
        u32MaxInstances: u32::MAX,
        u32NumAPOInterfaces: 1,
        iidAPOInterfaceList: [IAudioProcessingObject::IID],
    }
}

// The entry points. Each finds the object from the interface pointer it was
// called through, and catches panics.

/// The object that `this`, its interface number `I`, belongs to.
///
/// # Safety
/// `this` is that interface of a live [`Apo`].
unsafe fn object<'a, const I: usize>(this: *mut c_void) -> &'a Apo {
    // SAFETY: as the caller promises; the vtable pointers are laid out in
    // order at the start of the object.
    unsafe { &*((this as *const *const c_void).wrapping_sub(I) as *const Apo) }
}

/// Runs a call, turning a panic into `E_UNEXPECTED`.
fn guarded(call: impl FnOnce() -> HRESULT) -> HRESULT {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or(E_UNEXPECTED)
}

unsafe extern "system" fn query_interface<const I: usize>(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: called through one of the object's interfaces.
    guarded(|| unsafe { object::<I>(this).query_interface(&*iid, out) })
}

unsafe extern "system" fn add_ref<const I: usize>(this: *mut c_void) -> u32 {
    // SAFETY: called through one of the object's interfaces.
    unsafe { object::<I>(this) }.add_ref()
}

unsafe extern "system" fn release<const I: usize>(this: *mut c_void) -> u32 {
    // SAFETY: called through one of the object's interfaces.
    let apo = unsafe { object::<I>(this) };
    match apo.outer() {
        // SAFETY: a plain call on the outer object.
        Some(outer) => unsafe { (outer.Release)(apo.outer) },
        // SAFETY: the object's own reference.
        None => unsafe { release_own(apo) },
    }
}

unsafe extern "system" fn own_query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: called through the object's own IUnknown.
    guarded(|| unsafe { object::<OWN>(this).own_query_interface(&*iid, out) })
}

unsafe extern "system" fn own_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: called through the object's own IUnknown.
    unsafe { object::<OWN>(this) }.refs.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn own_release(this: *mut c_void) -> u32 {
    // SAFETY: called through the object's own IUnknown, for one of its
    // references.
    unsafe { release_own(object::<OWN>(this)) }
}

static OWN_VTBL: IUnknown_Vtbl = IUnknown_Vtbl {
    QueryInterface: own_query_interface,
    AddRef: own_add_ref,
    Release: own_release,
};

/// Gives up one of the object's own references, freeing it with the last.
///
/// # Safety
/// The caller holds that reference, and does not use `apo` afterwards.
unsafe fn release_own(apo: &Apo) -> u32 {
    let left = apo.refs.fetch_sub(1, Release) - 1;
    if left == 0 {
        fence(Acquire);
        // SAFETY: the last reference is gone; the object was boxed in
        // `create`. A panic while dropping is caught, at the price of a leak.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(apo as *const Apo as *mut Apo) })
        }));
    }
    left
}

const fn unknown<const I: usize>() -> IUnknown_Vtbl {
    IUnknown_Vtbl {
        QueryInterface: query_interface::<I>,
        AddRef: add_ref::<I>,
        Release: release::<I>,
    }
}

static APO_VTBL: IAudioProcessingObject_Vtbl = IAudioProcessingObject_Vtbl {
    base__: unknown::<APO>(),
    Reset: apo_reset,
    GetLatency: apo_get_latency,
    GetRegistrationProperties: apo_get_registration_properties,
    Initialize: apo_initialize,
    IsInputFormatSupported: apo_is_input_format_supported,
    IsOutputFormatSupported: apo_is_output_format_supported,
    GetInputChannelCount: apo_get_input_channel_count,
};

unsafe extern "system" fn apo_reset(this: *mut c_void) -> HRESULT {
    // SAFETY: called through the object's IAudioProcessingObject.
    guarded(|| unsafe { object::<APO>(this) }.reset())
}

unsafe extern "system" fn apo_get_latency(this: *mut c_void, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: as above; `out` checked for null.
    guarded(|| unsafe { object::<APO>(this).get_latency(&mut *out) })
}

unsafe extern "system" fn apo_get_registration_properties(
    this: *mut c_void,
    out: *mut *mut APO_REG_PROPERTIES,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: as above.
    guarded(|| unsafe { object::<APO>(this).get_registration_properties(&mut *out) })
}

unsafe extern "system" fn apo_initialize(this: *mut c_void, size: u32, data: *const u8) -> HRESULT {
    // SAFETY: as above.
    guarded(|| unsafe { object::<APO>(this) }.initialize(data, size))
}

unsafe extern "system" fn apo_is_input_format_supported(
    this: *mut c_void,
    opposite: *mut c_void,
    requested: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: as above.
    guarded(|| unsafe { object::<APO>(this) }.is_format_supported(false, opposite, requested, out))
}

unsafe extern "system" fn apo_is_output_format_supported(
    this: *mut c_void,
    opposite: *mut c_void,
    requested: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: as above.
    guarded(|| unsafe { object::<APO>(this) }.is_format_supported(true, opposite, requested, out))
}

unsafe extern "system" fn apo_get_input_channel_count(this: *mut c_void, out: *mut u32) -> HRESULT {
    // SAFETY: as above.
    guarded(|| unsafe { object::<APO>(this) }.get_input_channel_count(out))
}

static RT_VTBL: IAudioProcessingObjectRT_Vtbl = IAudioProcessingObjectRT_Vtbl {
    base__: unknown::<RT>(),
    APOProcess: rt_process,
    CalcInputFrames: rt_calc_input_frames,
    CalcOutputFrames: rt_calc_output_frames,
};

unsafe extern "system" fn rt_process(
    this: *mut c_void,
    inputs: u32,
    input: *const *const APO_CONNECTION_PROPERTY,
    outputs: u32,
    output: *mut *mut APO_CONNECTION_PROPERTY,
) {
    // SAFETY: called through the object's IAudioProcessingObjectRT.
    let apo = unsafe { object::<RT>(this) };
    // The processing catches its own panics; this is for the rest.
    let _ = catch_unwind(AssertUnwindSafe(|| apo.process(inputs, input, outputs, output)));
}

unsafe extern "system" fn rt_calc_input_frames(this: *mut c_void, frames: u32) -> u32 {
    // SAFETY: as above.
    let apo = unsafe { object::<RT>(this) };
    catch_unwind(AssertUnwindSafe(|| apo.calc_input_frames(frames))).unwrap_or(frames)
}

unsafe extern "system" fn rt_calc_output_frames(this: *mut c_void, frames: u32) -> u32 {
    // SAFETY: as above.
    let apo = unsafe { object::<RT>(this) };
    catch_unwind(AssertUnwindSafe(|| apo.calc_output_frames(frames))).unwrap_or(frames)
}

static CONFIG_VTBL: IAudioProcessingObjectConfiguration_Vtbl = IAudioProcessingObjectConfiguration_Vtbl {
    base__: unknown::<CONFIG>(),
    LockForProcess: config_lock_for_process,
    UnlockForProcess: config_unlock_for_process,
};

unsafe extern "system" fn config_lock_for_process(
    this: *mut c_void,
    inputs: u32,
    input: *const *const APO_CONNECTION_DESCRIPTOR,
    outputs: u32,
    output: *const *const APO_CONNECTION_DESCRIPTOR,
) -> HRESULT {
    // SAFETY: called through the object's IAudioProcessingObjectConfiguration.
    guarded(|| unsafe { object::<CONFIG>(this) }.lock_for_process(inputs, input, outputs, output))
}

unsafe extern "system" fn config_unlock_for_process(this: *mut c_void) -> HRESULT {
    // SAFETY: as above.
    guarded(|| unsafe { object::<CONFIG>(this) }.unlock_for_process())
}

static EFFECTS_VTBL: IAudioSystemEffects2_Vtbl = IAudioSystemEffects2_Vtbl {
    base__: IAudioSystemEffects_Vtbl {
        base__: unknown::<EFFECTS>(),
    },
    GetEffectsList: effects_get_effects_list,
};

unsafe extern "system" fn effects_get_effects_list(
    this: *mut c_void,
    ids: *mut *mut GUID,
    count: *mut u32,
    event: HANDLE,
) -> HRESULT {
    // SAFETY: called through the object's IAudioSystemEffects2.
    guarded(|| unsafe { object::<EFFECTS>(this) }.get_effects_list(ids, count, event))
}

static NOTIFICATIONS_VTBL: IAudioProcessingObjectNotifications_Vtbl = IAudioProcessingObjectNotifications_Vtbl {
    base__: unknown::<NOTIFICATIONS>(),
    GetApoNotificationRegistrationInfo: notifications_get_registration,
    HandleNotification: notifications_handle,
};

unsafe extern "system" fn notifications_get_registration(
    this: *mut c_void,
    descriptors: *mut *mut APO_NOTIFICATION_DESCRIPTOR,
    count: *mut u32,
) -> HRESULT {
    // SAFETY: called through the object's IAudioProcessingObjectNotifications.
    guarded(|| unsafe { object::<NOTIFICATIONS>(this) }.get_notification_registration(descriptors, count))
}

unsafe extern "system" fn notifications_handle(this: *mut c_void, notification: *const APO_NOTIFICATION) {
    // SAFETY: as above.
    let apo = unsafe { object::<NOTIFICATIONS>(this) };
    let _ = catch_unwind(AssertUnwindSafe(|| apo.handle_notification(notification)));
}
