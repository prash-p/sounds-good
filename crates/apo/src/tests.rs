//! The APO as the audio engine sees it: created, initialized, asked about
//! formats, locked, fed audio, with stand-ins for the output device, the
//! shared file's window side, and a device's own effect to host.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::core::{implement, IUnknown, IUnknown_Vtbl, Interface, Ref, Result, BOOL, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_ABORT, E_INVALIDARG, E_NOTIMPL, E_POINTER, HANDLE, S_FALSE,
    S_OK,
};
use windows::Win32::Media::Audio::Apo::*;
use windows::Win32::Media::Audio::{
    IMMDevice, IMMDeviceCollection, IMMDeviceCollection_Impl, IMMDevice_Impl, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoTaskMemAlloc, CoTaskMemFree, IClassFactory, CLSCTX, STGM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

use sounds_good_dsp::{lin_to_db, Params, Preset};
use sounds_good_link::file::Mapping;
use sounds_good_link::{endpoint_key, flags, Region, SlotState, APO_CLSID};

use crate::env::Environment;
use crate::format::{Format, IEEE_FLOAT};
use crate::object::Apo;

const SR: f32 = 48_000.0;
const BLOCK: u32 = 480;
const ENDPOINT: &str = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
const CHILD: GUID = GUID::from_u128(0x0badcafe_0000_4000_8000_000000000001);
/// The default look-ahead, 1.5 ms.
const DELAY_FRAMES: usize = 72;

// The system, stood in for.

type MakeChild = Box<dyn Fn() -> Result<IUnknown> + Sync>;

struct Env {
    hosted: Option<GUID>,
    make: Option<MakeChild>,
    link: Option<PathBuf>,
}

impl Environment for Env {
    fn hosted_clsid(&self, endpoint_id: &str) -> Option<GUID> {
        assert_eq!(endpoint_id, ENDPOINT);
        self.hosted
    }

    fn create(&self, clsid: &GUID) -> Result<IUnknown> {
        assert_eq!(Some(*clsid), self.hosted, "created what was not asked for");
        match &self.make {
            Some(make) => make(),
            None => Err(E_ABORT.into()),
        }
    }

    fn link_path(&self) -> Option<PathBuf> {
        self.link.clone()
    }
}

/// The window's side of a shared file of its own.
struct Window {
    mapping: Mapping,
    dir: PathBuf,
}

impl Window {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sounds-good-apo-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mapping = Mapping::open(&dir.join("link.bin"), true).unwrap();
        mapping.region().unwrap().initialize();
        Self { mapping, dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("link.bin")
    }

    fn region(&self) -> &Region {
        self.mapping.region().unwrap()
    }

    /// Runs, with these settings.
    fn run(&self, params: &Params) {
        let control = &self.region().control;
        control.write_params(params);
        // SAFETY: no preconditions.
        control.beat(unsafe { GetTickCount64() }, std::process::id());
    }

    fn slot(&self) -> SlotState {
        self.region().find(endpoint_key(ENDPOINT)).expect("no slot").read()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[implement(IMMDeviceCollection)]
struct Devices;

impl IMMDeviceCollection_Impl for Devices_Impl {
    fn GetCount(&self) -> Result<u32> {
        Ok(2)
    }

    fn Item(&self, n: u32) -> Result<IMMDevice> {
        // The last one is the output device.
        match n {
            0 => Ok(Device("{0.0.0.00000000}.{not-this-one}").into()),
            1 => Ok(Device(ENDPOINT).into()),
            _ => Err(E_INVALIDARG.into()),
        }
    }
}

#[implement(IMMDevice)]
struct Device(&'static str);

impl IMMDevice_Impl for Device_Impl {
    fn Activate(&self, _: *const GUID, _: CLSCTX, _: *const PROPVARIANT, _: *mut *mut c_void) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn OpenPropertyStore(&self, _: STGM) -> Result<IPropertyStore> {
        Err(E_NOTIMPL.into())
    }

    fn GetId(&self) -> Result<PWSTR> {
        let wide: Vec<u16> = self.0.encode_utf16().chain([0]).collect();
        // SAFETY: allocated as the caller frees it, large enough.
        unsafe {
            let p = CoTaskMemAlloc(wide.len() * 2) as *mut u16;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            Ok(PWSTR(p))
        }
    }

    fn GetState(&self) -> Result<DEVICE_STATE> {
        Ok(DEVICE_STATE_ACTIVE)
    }
}

#[implement(IAudioMediaType)]
struct MediaType {
    format: Format,
    compressed: bool,
}

impl IAudioMediaType_Impl for MediaType_Impl {
    fn IsCompressedFormat(&self) -> Result<BOOL> {
        Ok(self.compressed.into())
    }

    fn IsEqual(&self, _: Ref<IAudioMediaType>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
        std::ptr::null_mut()
    }

    fn GetUncompressedAudioFormat(&self, out: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
        let f = self.format;
        // SAFETY: the caller's structure.
        unsafe {
            *out = UNCOMPRESSEDAUDIOFORMAT {
                guidFormatType: GUID::from_u128(f.kind),
                dwSamplesPerFrame: f.channels,
                dwBytesPerSampleContainer: f.container_bytes,
                dwValidBitsPerSample: f.valid_bits,
                fFramesPerSecond: f.rate,
                dwChannelMask: f.channel_mask,
            };
        }
        Ok(())
    }
}

fn float(channels: u32, rate: f32) -> Format {
    Format {
        kind: IEEE_FLOAT,
        channels,
        container_bytes: 4,
        valid_bits: 32,
        rate,
        channel_mask: 3,
    }
}

fn pcm16() -> Format {
    Format {
        kind: 0x00000001_0000_0010_8000_00aa00389b71,
        container_bytes: 2,
        valid_bits: 16,
        ..float(2, SR)
    }
}

fn media(format: Format) -> IAudioMediaType {
    MediaType {
        format,
        compressed: false,
    }
    .into()
}

/// What the stand-in device effect saw.
#[derive(Default)]
struct ChildLog {
    initialized_as: Option<GUID>,
    init_size: u32,
    locked: u32,
    unlocked: u32,
    resets: u32,
    blocks: u32,
    /// Its input and output were the same buffer.
    in_place: Option<bool>,
}

/// A device effect: halves the sound. Refuses 44.1 kHz with an error of
/// its own, to show that its answers come through.
#[implement(
    IAudioProcessingObject,
    IAudioProcessingObjectRT,
    IAudioProcessingObjectConfiguration,
    IAudioSystemEffects,
    IAudioSystemEffects2
)]
struct Child {
    log: Arc<Mutex<ChildLog>>,
    in_place: bool,
    channels: Mutex<usize>,
}

impl Child {
    fn make(in_place: bool) -> (Arc<Mutex<ChildLog>>, MakeChild) {
        let log = Arc::new(Mutex::new(ChildLog::default()));
        let shared = log.clone();
        let make = Box::new(move || {
            let child: IAudioProcessingObject = Child {
                log: shared.clone(),
                in_place,
                channels: Mutex::new(0),
            }
            .into();
            child.cast::<IUnknown>()
        });
        (log, make)
    }
}

impl IAudioProcessingObject_Impl for Child_Impl {
    fn Reset(&self) -> Result<()> {
        self.log.lock().unwrap().resets += 1;
        Ok(())
    }

    fn GetLatency(&self) -> Result<i64> {
        Ok(10_000)
    }

    fn GetRegistrationProperties(&self) -> Result<*mut APO_REG_PROPERTIES> {
        let mut flags = APO_FLAG_DEFAULT.0;
        if self.in_place {
            flags |= APO_FLAG_INPLACE.0;
        }
        let mut p = crate::object::registration(flags);
        p.clsid = CHILD;
        // SAFETY: allocated as the caller frees it.
        unsafe {
            let out = CoTaskMemAlloc(std::mem::size_of::<APO_REG_PROPERTIES>()) as *mut APO_REG_PROPERTIES;
            out.write(p);
            Ok(out)
        }
    }

    fn Initialize(&self, size: u32, data: *const u8) -> Result<()> {
        // SAFETY: the APO's copy of what the engine gave it.
        let base = unsafe { &*(data as *const APOInitBaseStruct) };
        let mut log = self.log.lock().unwrap();
        log.initialized_as = Some(base.clsid);
        log.init_size = size;
        Ok(())
    }

    fn IsInputFormatSupported(
        &self,
        _: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        let requested = requested.ok()?;
        match Format::of(requested) {
            Some(f) if f.rate == 44_100.0 => Err(E_ABORT.into()),
            _ => Ok(requested.clone()),
        }
    }

    fn IsOutputFormatSupported(&self, o: Ref<IAudioMediaType>, r: Ref<IAudioMediaType>) -> Result<IAudioMediaType> {
        self.IsInputFormatSupported(o, r)
    }

    fn GetInputChannelCount(&self) -> Result<u32> {
        Ok(7)
    }
}

impl IAudioProcessingObjectConfiguration_Impl for Child_Impl {
    fn LockForProcess(
        &self,
        _: u32,
        inputs: *const *const APO_CONNECTION_DESCRIPTOR,
        _: u32,
        outputs: *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> Result<()> {
        // SAFETY: one each way, from the APO.
        let (i, o) = unsafe { (&**inputs, &**outputs) };
        let format = Format::of(i.pFormat.as_ref().unwrap()).unwrap();
        *self.channels.lock().unwrap() = format.channels as usize;
        let mut log = self.log.lock().unwrap();
        log.locked += 1;
        log.in_place = Some(i.pBuffer == o.pBuffer);
        Ok(())
    }

    fn UnlockForProcess(&self) -> Result<()> {
        self.log.lock().unwrap().unlocked += 1;
        Ok(())
    }
}

impl IAudioProcessingObjectRT_Impl for Child_Impl {
    fn APOProcess(
        &self,
        _: u32,
        inputs: *const *const APO_CONNECTION_PROPERTY,
        _: u32,
        outputs: *mut *mut APO_CONNECTION_PROPERTY,
    ) {
        let channels = *self.channels.lock().unwrap();
        // SAFETY: one each way, from the APO, in the locked format.
        unsafe {
            let (i, o) = (&**inputs, &mut **outputs);
            let n = i.u32ValidFrameCount as usize * channels;
            let (src, dst) = (i.pBuffer as *const f32, o.pBuffer as *mut f32);
            for k in 0..n {
                *dst.add(k) = *src.add(k) * 0.5;
            }
            o.u32ValidFrameCount = i.u32ValidFrameCount;
            o.u32BufferFlags = i.u32BufferFlags;
        }
        self.log.lock().unwrap().blocks += 1;
    }

    fn CalcInputFrames(&self, frames: u32) -> u32 {
        frames
    }

    fn CalcOutputFrames(&self, frames: u32) -> u32 {
        frames
    }
}

impl IAudioSystemEffects_Impl for Child_Impl {}

impl IAudioSystemEffects2_Impl for Child_Impl {
    fn GetEffectsList(&self, ids: *mut *mut GUID, count: *mut u32, _: HANDLE) -> Result<()> {
        // SAFETY: allocated as the caller frees it.
        unsafe {
            let p = CoTaskMemAlloc(std::mem::size_of::<GUID>()) as *mut GUID;
            p.write(CHILD);
            *ids = p;
            *count = 1;
        }
        Ok(())
    }
}

// The APO under test.

struct Under {
    unknown: IUnknown,
    apo: IAudioProcessingObject,
    rt: IAudioProcessingObjectRT,
    config: IAudioProcessingObjectConfiguration,
}

fn create(env: Env) -> Under {
    let env: &'static Env = Box::leak(Box::new(env));
    // SAFETY: a fresh object, whose one reference this takes.
    let unknown = unsafe { IUnknown::from_raw(Apo::create(env, std::ptr::null_mut())) };
    Under {
        apo: unknown.cast().unwrap(),
        rt: unknown.cast().unwrap(),
        config: unknown.cast().unwrap(),
        unknown,
    }
}

fn plain(window: Option<&Window>) -> Env {
    Env {
        hosted: None,
        make: None,
        link: window.map(Window::path),
    }
}

fn init_data(discovery_only: bool) -> APOInitSystemEffects2 {
    APOInitSystemEffects2 {
        APOInit: APOInitBaseStruct {
            cbSize: std::mem::size_of::<APOInitSystemEffects2>() as u32,
            clsid: GUID::from_u128(APO_CLSID),
        },
        pDeviceCollection: ManuallyDrop::new(Some(Devices.into())),
        InitializeForDiscoveryOnly: discovery_only.into(),
        ..Default::default()
    }
}

fn bytes<T>(value: &T) -> &[u8] {
    // SAFETY: plain memory, read as bytes for as long as it is borrowed.
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, std::mem::size_of::<T>()) }
}

impl Under {
    fn initialize(&self) {
        // SAFETY: valid data.
        unsafe { self.apo.Initialize(bytes(&init_data(false))) }.unwrap();
    }

    /// Asks about a format through the vtable, for the raw answer.
    fn ask(
        &self,
        output: bool,
        opposite: Option<&IAudioMediaType>,
        requested: &IAudioMediaType,
    ) -> (HRESULT, Option<IAudioMediaType>) {
        let mut out = std::ptr::null_mut();
        let opposite = opposite.map_or(std::ptr::null_mut(), |o| o.as_raw());
        let vtbl = self.apo.vtable();
        // SAFETY: live media types and a place for the answer.
        unsafe {
            let call = if output {
                vtbl.IsOutputFormatSupported
            } else {
                vtbl.IsInputFormatSupported
            };
            let hr = call(self.apo.as_raw(), opposite, requested.as_raw(), &mut out);
            (hr, (!out.is_null()).then(|| IAudioMediaType::from_raw(out)))
        }
    }

    fn lock(&self, input: Format, output: Format, buffers: (usize, usize)) -> Result<()> {
        let descriptor = |format: Format, buffer: usize| APO_CONNECTION_DESCRIPTOR {
            Type: APO_CONNECTION_BUFFER_TYPE_ALLOCATED,
            pBuffer: buffer,
            u32MaxFrameCount: BLOCK,
            pFormat: ManuallyDrop::new(Some(media(format))),
            u32Signature: 0x4143_4453,
        };
        let (i, o) = (descriptor(input, buffers.0), descriptor(output, buffers.1));
        // SAFETY: valid descriptors.
        unsafe { self.config.LockForProcess(&[&i as *const _], &[&o as *const _]) }
    }

    /// One block from `input` into `output` (which may be the same), as the
    /// engine would; returns the output's frame count and flags.
    fn block(&self, input: *const u8, output: *mut u8, frames: u32, silent: bool) -> (u32, i32) {
        let i = APO_CONNECTION_PROPERTY {
            pBuffer: input as usize,
            u32ValidFrameCount: frames,
            u32BufferFlags: if silent { BUFFER_SILENT } else { BUFFER_VALID },
            u32Signature: 0x4143_5053,
        };
        let mut o = APO_CONNECTION_PROPERTY {
            pBuffer: output as usize,
            u32ValidFrameCount: 0,
            u32BufferFlags: BUFFER_INVALID,
            u32Signature: 0x4143_5053,
        };
        let inputs = [&i as *const APO_CONNECTION_PROPERTY];
        let mut outputs = [&mut o as *mut APO_CONNECTION_PROPERTY];
        // SAFETY: as the engine calls it.
        unsafe { self.rt.APOProcess(1, inputs.as_ptr(), 1, outputs.as_mut_ptr()) };
        (o.u32ValidFrameCount, o.u32BufferFlags.0)
    }

    /// Runs interleaved stereo float audio through, block by block, from one
    /// buffer to another (or in place); returns what came out.
    fn run(&self, audio: &[f32], in_place: bool) -> Vec<f32> {
        let mut out = Vec::with_capacity(audio.len());
        let mut a = vec![0.0f32; BLOCK as usize * 2];
        let mut b = vec![0.0f32; BLOCK as usize * 2];
        for chunk in audio.chunks(BLOCK as usize * 2) {
            a[..chunk.len()].copy_from_slice(chunk);
            let frames = (chunk.len() / 2) as u32;
            let target = if in_place { a.as_mut_ptr() } else { b.as_mut_ptr() };
            let (n, f) = self.block(a.as_ptr().cast(), target.cast(), frames, false);
            assert_eq!(n, frames);
            assert_eq!(f, BUFFER_VALID.0);
            // SAFETY: `n` frames were written there.
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(target, n as usize * 2) });
        }
        out
    }

    fn latency(&self) -> i64 {
        // SAFETY: a plain call.
        unsafe { self.apo.GetLatency() }.unwrap()
    }

    fn apo(&self) -> &Apo {
        // SAFETY: the object's IUnknown is its first interface.
        unsafe { &*(self.unknown.as_raw() as *const Apo) }
    }
}

fn tone(amp: f32, seconds: f32) -> Vec<f32> {
    let frames = (SR * seconds) as usize;
    (0..frames)
        .flat_map(|i| {
            let v = amp * (std::f32::consts::TAU * 440.0 * i as f32 / SR).sin();
            [v, v]
        })
        .collect()
}

fn delayed(input: &[f32], output: &[f32], gain: f32) -> bool {
    let d = 2 * DELAY_FRAMES;
    output[..d].iter().all(|&v| v == 0.0) && output[d..].iter().zip(input).all(|(&o, &i)| o == i * gain)
}

fn peak(audio: &[f32]) -> f32 {
    audio.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

// The tests.

#[test]
fn the_factory_makes_it_and_only_it() {
    let mut factory = std::ptr::null_mut();
    // SAFETY: as COM calls it.
    unsafe {
        let wrong = GUID::from_u128(0x1234);
        let hr = crate::DllGetClassObject(&wrong, &IClassFactory::IID, &mut factory);
        assert_eq!(hr, CLASS_E_CLASSNOTAVAILABLE);
        let hr = crate::DllGetClassObject(&GUID::from_u128(APO_CLSID), &IClassFactory::IID, &mut factory);
        assert_eq!(hr, S_OK);
        let factory = IClassFactory::from_raw(factory);
        let apo: IAudioProcessingObject = factory.CreateInstance(None::<&IUnknown>).unwrap();
        let rt: IAudioProcessingObjectRT = apo.cast().unwrap();
        // One object, whichever interface it is reached through.
        assert_eq!(apo.cast::<IUnknown>().unwrap(), rt.cast::<IUnknown>().unwrap());
        assert!(apo.cast::<IAudioProcessingObjectConfiguration>().is_ok());
        assert!(apo.cast::<IAudioSystemEffects>().is_ok());
        assert!(apo.cast::<IAudioSystemEffects2>().is_ok());
        assert!(apo.cast::<IAudioProcessingObjectNotifications>().is_ok());
        assert!(apo.cast::<IAudioSystemEffects3>().is_err());
        assert!(apo.cast::<IClassFactory>().is_err());
    }
    assert_eq!(crate::DllCanUnloadNow(), S_FALSE);
}

/// An object the APO is made part of, as the audio engine does: it is the
/// identity, holds the APO through the APO's own `IUnknown`, and asks that
/// for the interfaces it does not have itself.
#[repr(C)]
struct Outer {
    vtbl: &'static IUnknown_Vtbl,
    refs: AtomicU32,
    inner: AtomicPtr<c_void>,
}

unsafe extern "system" fn outer_query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: as COM calls it, on a live `Outer`.
    unsafe {
        let outer = &*(this as *const Outer);
        if *iid == IUnknown::IID {
            outer.refs.fetch_add(1, Relaxed);
            *out = this;
            return S_OK;
        }
        let inner = outer.inner.load(Relaxed);
        ((**(inner as *const *const IUnknown_Vtbl)).QueryInterface)(inner, iid, out)
    }
}

unsafe extern "system" fn outer_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: as COM calls it, on a live `Outer`.
    unsafe { &*(this as *const Outer) }.refs.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn outer_release(this: *mut c_void) -> u32 {
    // SAFETY: as COM calls it, on a live `Outer` (which the test frees).
    unsafe { &*(this as *const Outer) }.refs.fetch_sub(1, Relaxed) - 1
}

static OUTER_VTBL: IUnknown_Vtbl = IUnknown_Vtbl {
    QueryInterface: outer_query,
    AddRef: outer_add_ref,
    Release: outer_release,
};

#[test]
fn the_audio_engine_can_make_it_part_of_an_object_of_its_own() {
    let outer = Outer {
        vtbl: &OUTER_VTBL,
        refs: AtomicU32::new(1),
        inner: AtomicPtr::new(std::ptr::null_mut()),
    };
    let outer_ptr = &outer as *const Outer as *mut c_void;
    let refs = || outer.refs.load(Relaxed);
    // SAFETY: COM calls as the audio engine makes them, on live objects,
    // each reference given up once.
    unsafe {
        let mut factory = std::ptr::null_mut();
        let hr = crate::DllGetClassObject(&GUID::from_u128(APO_CLSID), &IClassFactory::IID, &mut factory);
        assert_eq!(hr, S_OK);
        let factory = IClassFactory::from_raw(factory);
        let create = factory.vtable().CreateInstance;
        let mut own = std::ptr::null_mut();
        // As part of another object, only its own IUnknown may be asked for.
        let hr = create(factory.as_raw(), outer_ptr, &IAudioProcessingObject::IID, &mut own);
        assert_eq!(hr, CLASS_E_NOAGGREGATION);
        assert_eq!(create(factory.as_raw(), outer_ptr, &IUnknown::IID, &mut own), S_OK);
        outer.inner.store(own, Relaxed);
        let own_vtbl = &**(own as *const *const IUnknown_Vtbl);
        assert_eq!(refs(), 1, "the APO does not hold the object it is part of");

        // Asked through its own IUnknown, it hands out its interfaces, each
        // holding the outer object.
        let mut apo = std::ptr::null_mut();
        assert_eq!(
            (own_vtbl.QueryInterface)(own, &IAudioProcessingObject::IID, &mut apo),
            S_OK
        );
        assert_eq!(refs(), 2);
        let apo = IAudioProcessingObject::from_raw(apo);
        // Through those, the outer object answers: it is the identity.
        let unknown: IUnknown = apo.cast().unwrap();
        assert_eq!(unknown.as_raw(), outer_ptr);
        let rt: IAudioProcessingObjectRT = apo.cast().unwrap();
        let effects: IAudioSystemEffects2 = rt.cast().unwrap();
        assert_eq!(refs(), 5);
        drop((unknown, rt, effects));
        assert_eq!(refs(), 2);
        // And it works through them.
        let properties = apo.GetRegistrationProperties().unwrap();
        assert_eq!((*properties).clsid, GUID::from_u128(APO_CLSID));
        CoTaskMemFree(Some(properties as *const c_void));
        drop(apo);
        assert_eq!(refs(), 1);

        // Its own IUnknown is itself.
        let mut again = std::ptr::null_mut();
        assert_eq!((own_vtbl.QueryInterface)(own, &IUnknown::IID, &mut again), S_OK);
        assert_eq!(again, own);
        assert_eq!((own_vtbl.Release)(own), 1);
        // The outer object lets go of it, and it is gone.
        assert_eq!((own_vtbl.Release)(own), 0);
        assert_eq!(refs(), 1);
    }
}

#[test]
fn it_registers_as_an_in_place_effect() {
    let under = create(plain(None));
    // SAFETY: freed as documented.
    unsafe {
        let p = under.apo.GetRegistrationProperties().unwrap();
        let r = &*p;
        assert_eq!(r.clsid, GUID::from_u128(APO_CLSID));
        assert_eq!(r.Flags.0, APO_FLAG_DEFAULT.0 | APO_FLAG_INPLACE.0);
        assert!(String::from_utf16_lossy(&r.szFriendlyName).starts_with("Sounds Good\0"));
        assert_eq!((r.u32MinInputConnections, r.u32MaxOutputConnections), (1, 1));
        assert_eq!(r.iidAPOInterfaceList[0], IAudioProcessingObject::IID);
        CoTaskMemFree(Some(p as *const c_void));
    }
}

#[test]
fn initialize_checks_what_it_is_given() {
    let under = create(plain(None));
    let data = init_data(false);
    // SAFETY: deliberately wrong sizes, and a valid call.
    unsafe {
        let short = &bytes(&data)[..3];
        assert_eq!(under.apo.Initialize(short).unwrap_err().code(), E_INVALIDARG);
        let lying = &bytes(&data)[..std::mem::size_of::<APOInitBaseStruct>() + 8];
        assert_eq!(under.apo.Initialize(lying).unwrap_err().code(), E_INVALIDARG);
        let vtbl = under.apo.vtable();
        assert_eq!((vtbl.Initialize)(under.apo.as_raw(), 64, std::ptr::null()), E_POINTER);
        // Not locked before it is initialized.
        let f = float(2, SR);
        assert_eq!(under.lock(f, f, (0, 0)).unwrap_err().code(), APOERR_NOT_INITIALIZED);
        under.apo.Initialize(bytes(&data)).unwrap();
        assert_eq!(
            under.apo.Initialize(bytes(&data)).unwrap_err().code(),
            APOERR_ALREADY_INITIALIZED
        );
    }
}

#[test]
fn the_output_format_follows_the_input() {
    let under = create(plain(None));
    under.initialize();
    let (a, b) = (media(float(2, SR)), media(float(2, 44_100.0)));
    for output in [false, true] {
        let (hr, got) = under.ask(output, None, &a);
        assert_eq!(hr, S_OK);
        assert_eq!(got.as_ref(), Some(&a));
        assert_eq!(under.ask(output, Some(&a), &a).0, S_OK);
        // Not another rate than the other side's; that one would do.
        let (hr, got) = under.ask(output, Some(&b), &a);
        assert_eq!(hr, S_FALSE);
        assert_eq!(got.as_ref(), Some(&b));
        let compressed: IAudioMediaType = MediaType {
            format: float(2, SR),
            compressed: true,
        }
        .into();
        let (hr, got) = under.ask(output, None, &compressed);
        assert_eq!(hr, APOERR_FORMAT_NOT_SUPPORTED);
        assert!(got.is_none());
        // Formats that are not processed still pass.
        assert_eq!(under.ask(output, None, &media(pcm16())).0, S_OK);
    }
}

#[test]
fn without_a_window_the_sound_passes_untouched() {
    let window = Window::new("untouched");
    let under = create(plain(Some(&window)));
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    assert_eq!(under.lock(f, f, (0, 0)).unwrap_err().code(), APOERR_APO_LOCKED);
    // SAFETY: a plain call.
    assert_eq!(unsafe { under.apo.GetInputChannelCount() }.unwrap(), 2);
    assert_eq!(under.latency(), 15_000, "1.5 ms in units of 100 ns");

    let input = tone(0.01, 1.0);
    let output = under.run(&input, false);
    assert!(delayed(&input, &output, 1.0), "not the input, delayed");

    let slot = window.slot();
    assert_eq!(slot.flags, 0);
    assert_eq!((slot.sample_rate, slot.channels), (48_000, 2));
    assert_eq!(slot.frames, 48_000);
    assert_eq!(slot.latency_frames, DELAY_FRAMES as u32);
    assert_eq!(slot.pid, std::process::id());

    // SAFETY: plain calls.
    unsafe {
        under.config.UnlockForProcess().unwrap();
        assert_eq!(
            under.config.UnlockForProcess().unwrap_err().code(),
            APOERR_ALREADY_UNLOCKED
        );
    }
}

#[test]
fn while_the_window_runs_the_sound_is_processed() {
    let window = Window::new("processed");
    window.run(&Params::preset(Preset::Night));
    let under = create(plain(Some(&window)));
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    let output = under.run(&tone(0.01, 2.0), false);
    let gain = lin_to_db(peak(&output[output.len() - 9_600..]) / 0.01);
    assert!(gain > 12.0, "gain {gain} dB");
    let slot = window.slot();
    assert_eq!(slot.flags, flags::PROCESSING);
    assert!(slot.meters.leveler_gain_db > 10.0, "{:?}", slot.meters);

    // Switched off in the window: through, but still delayed alike.
    window.run(&Params {
        enabled: false,
        ..Params::preset(Preset::Night)
    });
    under.run(&tone(0.01, 0.2), false);
    assert_eq!(window.slot().flags, 0);
}

#[test]
fn it_works_in_place() {
    let under = create(plain(None));
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    let input = tone(0.25, 0.5);
    let output = under.run(&input, true);
    assert!(delayed(&input, &output, 1.0));
}

#[test]
fn silence_stays_silent() {
    let under = create(plain(None));
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    // Whatever is in a silent buffer does not count.
    let input = vec![1.0f32; BLOCK as usize * 2];
    let mut output = vec![0.5f32; BLOCK as usize * 2];
    let (n, flags) = under.block(input.as_ptr().cast(), output.as_mut_ptr().cast(), BLOCK, true);
    assert_eq!((n, flags), (BLOCK, BUFFER_VALID.0));
    assert!(output.iter().all(|&v| v == 0.0));
}

#[test]
fn formats_it_does_not_process_pass_untouched() {
    let window = Window::new("pcm");
    window.run(&Params::default());
    let under = create(plain(Some(&window)));
    under.initialize();
    under.lock(pcm16(), pcm16(), (0, 0)).unwrap();
    assert_eq!(under.latency(), 0);
    let input: Vec<i16> = (0..BLOCK as i16 * 2).map(|i| i.wrapping_mul(97)).collect();
    let mut output = vec![0i16; input.len()];
    let (n, flags) = under.block(input.as_ptr().cast(), output.as_mut_ptr().cast(), BLOCK, false);
    assert_eq!((n, flags), (BLOCK, BUFFER_VALID.0));
    assert_eq!(input, output);
    // Silence, marked so.
    let (_, flags) = under.block(input.as_ptr().cast(), output.as_mut_ptr().cast(), BLOCK, true);
    assert_eq!(flags, BUFFER_SILENT.0);
    assert!(output.iter().all(|&v| v == 0));
    assert_eq!(window.slot().flags, flags::FORMAT_UNSUPPORTED);
}

#[test]
fn the_devices_own_effect_runs_after_it() {
    for in_place in [true, false] {
        let window = Window::new(&format!("hosting-{in_place}"));
        let (log, make) = Child::make(in_place);
        let under = create(Env {
            hosted: Some(CHILD),
            make: Some(make),
            link: Some(window.path()),
        });
        under.initialize();
        {
            let log = log.lock().unwrap();
            assert_eq!(log.initialized_as, Some(CHILD), "not initialized as itself");
            assert_eq!(log.init_size as usize, std::mem::size_of::<APOInitSystemEffects2>());
        }
        // Its answers about formats are the APO's.
        let (a, b) = (media(float(2, SR)), media(float(2, 44_100.0)));
        assert_eq!(under.ask(false, None, &a).0, S_OK);
        assert_eq!(under.ask(false, None, &b).0, E_ABORT);
        assert_eq!(under.ask(true, Some(&a), &b).0, E_ABORT);
        // SAFETY: plain calls.
        unsafe {
            assert_eq!(under.apo.GetInputChannelCount().unwrap(), 7);
            assert_eq!(
                under.apo.GetRegistrationProperties().map(|p| {
                    let flags = (*p).Flags.0;
                    CoTaskMemFree(Some(p as *const c_void));
                    flags
                }),
                Ok(APO_FLAG_DEFAULT.0 | APO_FLAG_INPLACE.0)
            );
        }

        let f = float(2, SR);
        under.lock(f, f, (0, 0)).unwrap();
        assert_eq!(log.lock().unwrap().in_place, Some(in_place));
        assert_eq!(under.latency(), 15_000 + 10_000);

        let input = tone(0.25, 0.5);
        for apo_in_place in [false, true] {
            // SAFETY: a plain call.
            unsafe { under.apo.Reset() }.unwrap();
            let output = under.run(&input, apo_in_place);
            assert!(delayed(&input, &output, 0.5), "not processed by the effect after");
        }
        let slot = window.slot();
        assert_eq!(slot.flags, flags::HOSTING);
        assert_eq!(slot.hosted_latency_us, 1_000);

        let effects: IAudioSystemEffects2 = under.unknown.cast().unwrap();
        let (mut ids, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: as the engine calls it; the list is freed as documented.
        unsafe {
            effects.GetEffectsList(&mut ids, &mut count, HANDLE::default()).unwrap();
            assert_eq!((count, *ids), (1, CHILD));
            CoTaskMemFree(Some(ids as *const c_void));
            under.config.UnlockForProcess().unwrap();
        }
        let log = log.lock().unwrap();
        assert_eq!((log.locked, log.unlocked, log.resets), (1, 1, 2));
        assert_eq!(log.blocks, 2 * 50);
    }
}

#[test]
fn a_missing_effect_is_reported_and_the_sound_still_passes() {
    let window = Window::new("missing");
    let under = create(Env {
        hosted: Some(CHILD),
        make: None,
        link: Some(window.path()),
    });
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    let input = tone(0.25, 0.1);
    assert!(delayed(&input, &under.run(&input, false), 1.0));
    assert_eq!(window.slot().flags, flags::HOSTED_FAILED);
}

#[test]
fn it_never_hosts_itself() {
    let under = create(Env {
        hosted: Some(GUID::from_u128(APO_CLSID)),
        make: Some(Box::new(|| panic!("it loaded itself"))),
        link: None,
    });
    under.initialize();
    // Itself would have been asked; it answers on its own.
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
}

#[test]
fn a_failure_in_the_processing_lets_the_sound_through() {
    let window = Window::new("failure");
    window.run(&Params::preset(Preset::Night));
    let under = create(plain(Some(&window)));
    under.initialize();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    under.run(&tone(0.01, 0.2), false);
    under.apo().explode.store(true, Relaxed);
    let input = tone(0.25, 0.2);
    let output = under.run(&input, false);
    // From the block that failed on, the input as it came.
    assert_eq!(output, input);
    assert_eq!(window.slot().flags, flags::FAILED);
}

#[test]
fn a_discovery_instance_maps_nothing() {
    let window = Window::new("discovery");
    let under = create(plain(Some(&window)));
    // SAFETY: valid data.
    unsafe { under.apo.Initialize(bytes(&init_data(true))) }.unwrap();
    let f = float(2, SR);
    under.lock(f, f, (0, 0)).unwrap();
    under.run(&tone(0.1, 0.1), false);
    assert!(window.region().find(endpoint_key(ENDPOINT)).is_none());
}
