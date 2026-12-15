//! macOS route: a Core Audio tap on everything played on the output device.
//!
//! macOS 14.2 added *process taps*: a way to read what other programs send
//! to an output device and, optionally, to keep that sound from reaching the
//! device. We
//!
//! 1. create a tap on the output device that takes every program except
//!    ourselves and mutes the original for as long as we read it,
//! 2. put the tap and the output device into one private aggregate device,
//! 3. run a single IO callback on that aggregate which reads the tap,
//!    processes it and writes the result to the device.
//!
//! Capture and playback therefore run on one clock, in one callback, with no
//! buffer of ours in between; the system default output does not change and
//! nothing is installed. When we stop (or die) the tap is no longer read and
//! the programs play directly again.
//!
//! The tap itself is not free, though: Core Audio hands its sound over late
//! and plays the aggregate's output late (it reports 1024 frames of safety
//! offset each way, whatever the device). Measured on a CI Mac the sound
//! arrives 60 to 100 ms later than without us, varying from start to start,
//! and neither the size of our cycle, a global tap, nor reading the tap and
//! playing on the device in separate callbacks changes that by much.
//!
//! The same construction is used by other pass-through tools; see the
//! README for references. All calls are to the public Core Audio HAL API.

#![allow(non_upper_case_globals)] // Core Audio's constant names

use std::ffi::{c_void, CStr};
use std::ptr::{self, NonNull};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::NSRunningApplication;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey, kAudioDevicePropertyBufferFrameSize,
    kAudioDevicePropertyBufferFrameSizeRange, kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyIOProcStreamUsage, kAudioDevicePropertyLatency, kAudioDevicePropertyMute,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset, kAudioDevicePropertyStreams,
    kAudioDevicePropertyTransportType, kAudioDevicePropertyVolumeDecibels, kAudioDeviceTransportTypeAggregate,
    kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE, kAudioDeviceTransportTypeVirtual,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices, kAudioHardwarePropertyProcessObjectList,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput,
    kAudioObjectSystemObject, kAudioProcessPropertyBundleID, kAudioProcessPropertyIsRunningOutput,
    kAudioProcessPropertyPID, kAudioStreamPropertyLatency, kAudioSubDeviceUIDKey, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey, kAudioTapPropertyDescription, kAudioTapPropertyFormat, AudioDeviceCreateIOProcID,
    AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioHardwareIOProcStreamUsage, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyScope,
    AudioObjectPropertySelector, AudioObjectSetPropertyData, CATapDescription, CATapMuteBehavior,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsBigEndian, kAudioFormatFlagIsFloat, kAudioFormatLinearPCM, AudioBuffer, AudioBufferList,
    AudioStreamBasicDescription, AudioTimeStamp, AudioValueRange,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSProcessInfo, NSString, NSUUID};

use super::buffers::{Cycle, RawBuffer, Renderer};
use super::{DeviceInfo, DeviceList};
use crate::config::Settings;
use crate::engine::{NeedsUser, Stop};
use crate::shared::{AudioLink, Shared, Status};

type OSStatus = i32;

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
const UNKNOWN: AudioObjectID = 0;

/// IO cycle length asked for when the settings leave it to us. Short enough
/// to keep the device's own buffering small, long enough for any hardware.
const DEFAULT_BUFFER_FRAMES: u32 = 256;

const PERMISSION_HELP: &str = "macOS has not allowed capturing system audio. Open System Settings > Privacy & \
     Security > Screen & System Audio Recording, allow Sounds Good (or the terminal it was started from) under \
     \"System Audio Recording Only\", then start again";

// `RawBuffer` stands in for `AudioBuffer` so the buffer code can be tested
// everywhere; make sure they really are the same thing.
const _: () = {
    assert!(std::mem::size_of::<RawBuffer>() == std::mem::size_of::<AudioBuffer>());
    assert!(std::mem::align_of::<RawBuffer>() == std::mem::align_of::<AudioBuffer>());
    assert!(std::mem::offset_of!(RawBuffer, channels) == std::mem::offset_of!(AudioBuffer, mNumberChannels));
    assert!(std::mem::offset_of!(RawBuffer, bytes) == std::mem::offset_of!(AudioBuffer, mDataByteSize));
    assert!(std::mem::offset_of!(RawBuffer, data) == std::mem::offset_of!(AudioBuffer, mData));
};

/// Shows a Core Audio status the way Apple's documentation spells it: as
/// four characters when it is one, as a number otherwise.
fn describe(status: OSStatus) -> String {
    let bytes = status.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        format!("'{}'", String::from_utf8_lossy(&bytes))
    } else {
        status.to_string()
    }
}

fn check(status: OSStatus, what: &str) -> anyhow::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(anyhow!("{what} failed ({})", describe(status)))
    }
}

fn address(selector: AudioObjectPropertySelector, scope: AudioObjectPropertyScope) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads a fixed-size property, optionally qualified by `qualifier`.
///
/// # Safety
/// `T` must be the plain-data type Core Audio documents for the property
/// (any bit pattern valid), and `Q` the type of its qualifier.
unsafe fn get_qualified<T: Copy, Q>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
    qualifier: Option<&Q>,
) -> Result<T, OSStatus> {
    let address = address(selector, scope);
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = std::mem::size_of::<T>() as u32;
    let (qualifier_size, qualifier_ptr) = match qualifier {
        Some(q) => (std::mem::size_of::<Q>() as u32, ptr::from_ref(q).cast::<c_void>()),
        None => (0, ptr::null()),
    };
    // SAFETY: all pointers are valid for the sizes passed along with them.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            qualifier_size,
            qualifier_ptr,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    if status != 0 {
        return Err(status);
    }
    if size as usize != std::mem::size_of::<T>() {
        return Err(-1);
    }
    // SAFETY: zero-initialised, then filled in by Core Audio; `T` is plain data.
    Ok(unsafe { value.assume_init() })
}

/// # Safety
/// As for [`get_qualified`].
unsafe fn get<T: Copy>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Result<T, OSStatus> {
    // SAFETY: forwarded.
    unsafe { get_qualified::<T, ()>(object, selector, scope, None) }
}

/// Reads a property that is an array of `T`.
///
/// # Safety
/// `T` must be the plain-data element type documented for the property.
unsafe fn get_list<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Result<Vec<T>, OSStatus> {
    let address = address(selector, scope);
    let mut size = 0u32;
    // SAFETY: valid pointers.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 {
        return Err(status);
    }
    let mut items = vec![T::default(); size as usize / std::mem::size_of::<T>()];
    if items.is_empty() {
        return Ok(items);
    }
    let mut size = (items.len() * std::mem::size_of::<T>()) as u32;
    // SAFETY: `items` has room for `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(items.as_mut_ptr()).cast(),
        )
    };
    if status != 0 {
        return Err(status);
    }
    // The list may have shrunk between the two calls.
    items.truncate(size as usize / std::mem::size_of::<T>());
    Ok(items)
}

/// # Safety
/// `T` must be the type Core Audio documents for the property.
unsafe fn set<T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
    value: &T,
) -> OSStatus {
    let address = address(selector, scope);
    // SAFETY: valid pointers and matching size.
    unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&address),
            0,
            ptr::null(),
            std::mem::size_of::<T>() as u32,
            NonNull::from(value).cast(),
        )
    }
}

/// Reads a property whose value is a string.
fn get_string(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<String> {
    // SAFETY: these properties yield one `CFStringRef` that we then own.
    let raw: *const CFString = unsafe { get(object, selector, kAudioObjectPropertyScopeGlobal) }.ok()?;
    let raw = NonNull::new(raw.cast_mut())?;
    // SAFETY: a valid string handed to us with a retain count to release.
    let string = unsafe { CFRetained::from_raw(raw) };
    Some(string.to_string())
}

fn stream_count(device: AudioObjectID, scope: AudioObjectPropertyScope) -> usize {
    // SAFETY: the property is an array of object ids.
    unsafe { get_list::<AudioObjectID>(device, kAudioDevicePropertyStreams, scope) }.map_or(0, |s| s.len())
}

/// A frame count the device reports (latency, safety offset), 0 if it
/// reports none.
fn frames_of(object: AudioObjectID, selector: AudioObjectPropertySelector, scope: AudioObjectPropertyScope) -> u32 {
    // SAFETY: these properties are `u32` frame counts.
    unsafe { get::<u32>(object, selector, scope) }.unwrap_or(0)
}

/// The latency each of the device's streams reports, in frames.
fn stream_latencies(device: AudioObjectID, scope: AudioObjectPropertyScope) -> Vec<u32> {
    // SAFETY: the property is an array of object ids.
    unsafe { get_list::<AudioObjectID>(device, kAudioDevicePropertyStreams, scope) }
        .unwrap_or_default()
        .into_iter()
        .map(|stream| frames_of(stream, kAudioStreamPropertyLatency, kAudioObjectPropertyScopeGlobal))
        .collect()
}

/// What Core Audio says of one direction of a device: device latency,
/// safety offset and the latency of the stream in use.
fn reported_delay(device: AudioObjectID, scope: AudioObjectPropertyScope, last_stream: bool) -> u32 {
    let streams = stream_latencies(device, scope);
    let stream = if last_stream { streams.last() } else { streams.first() };
    frames_of(device, kAudioDevicePropertyLatency, scope)
        + frames_of(device, kAudioDevicePropertySafetyOffset, scope)
        + stream.copied().unwrap_or(0)
}

fn is_alive(device: AudioObjectID) -> bool {
    // SAFETY: the property is a `u32`.
    unsafe {
        get::<u32>(
            device,
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .is_ok_and(|v| v != 0)
}

fn nominal_rate(device: AudioObjectID) -> Option<f64> {
    // SAFETY: the property is an `f64`.
    unsafe {
        get::<f64>(
            device,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .ok()
    .filter(|r| r.is_finite() && *r > 0.0)
}

fn transport(device: AudioObjectID) -> u32 {
    // SAFETY: the property is a `u32`.
    unsafe {
        get::<u32>(
            device,
            kAudioDevicePropertyTransportType,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .unwrap_or(0)
}

/// Output volume of one channel ("element") of a device in dB, if it has a
/// volume control there.
fn volume_db(device: AudioObjectID, element: u32) -> Option<f32> {
    let address = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyVolumeDecibels,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: element,
    };
    let mut value = 0.0f32;
    let mut size = std::mem::size_of::<f32>() as u32;
    // SAFETY: the property is one `f32`; the pointers are valid for it.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && size as usize == std::mem::size_of::<f32>()).then_some(value)
}

/// Volume and mute of the default output device. Devices have a volume
/// control either for all channels together (element 0) or one per channel;
/// for the latter the loudest channel counts.
pub fn default_output_volume() -> Option<crate::shared::SourceVolume> {
    let device = default_output()?;
    let db = volume_db(device, kAudioObjectPropertyElementMain).or_else(|| {
        (1..=2)
            .filter_map(|channel| volume_db(device, channel))
            .reduce(f32::max)
    })?;
    // SAFETY: the property is a `u32`.
    let muted =
        unsafe { get::<u32>(device, kAudioDevicePropertyMute, kAudioObjectPropertyScopeOutput) }.is_ok_and(|m| m != 0);
    Some(crate::shared::SourceVolume::from_db(db, muted))
}

/// Name of the device the system plays on by default.
pub fn default_output_name() -> Option<String> {
    get_string(default_output()?, kAudioObjectPropertyName)
}

fn default_output() -> Option<AudioObjectID> {
    // SAFETY: the property is an object id.
    unsafe {
        get::<AudioObjectID>(
            SYSTEM,
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .ok()
    .filter(|id| *id != UNKNOWN)
}

struct Output {
    id: AudioObjectID,
    uid: String,
    name: String,
}

/// Devices that can play sound, leaving out aggregates (ours and those of
/// other tools, which only exist to wrap a real device).
fn outputs() -> anyhow::Result<Vec<Output>> {
    // SAFETY: the property is an array of object ids.
    let ids =
        unsafe { get_list::<AudioObjectID>(SYSTEM, kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal) }
            .map_err(|s| anyhow!("listing audio devices failed ({})", describe(s)))?;
    Ok(ids
        .into_iter()
        .filter(|&id| stream_count(id, kAudioObjectPropertyScopeOutput) > 0)
        .filter(|&id| transport(id) != kAudioDeviceTransportTypeAggregate)
        .filter_map(|id| {
            let uid = get_string(id, kAudioDevicePropertyDeviceUID)?;
            let name = get_string(id, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone());
            Some(Output { id, uid, name })
        })
        .collect())
}

/// Process taps exist from macOS 14.2.
pub fn is_supported() -> bool {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    (version.majorVersion, version.minorVersion) >= (14, 2)
}

pub fn list_devices() -> anyhow::Result<DeviceList> {
    let default = default_output();
    Ok(DeviceList {
        outputs: outputs()?
            .into_iter()
            .map(|o| DeviceInfo {
                is_default: Some(o.id) == default,
                id: o.uid,
                name: o.name,
            })
            .collect(),
        captures: Vec::new(),
    })
}

/// The HAL's object for this process, which the tap must leave out: it would
/// otherwise capture (and mute) the very sound we play.
fn own_process_object() -> anyhow::Result<AudioObjectID> {
    let pid = std::process::id() as i32;
    // SAFETY: the property takes a pid as qualifier and yields an object id.
    let translated = unsafe {
        get_qualified::<AudioObjectID, i32>(
            SYSTEM,
            kAudioHardwarePropertyTranslatePIDToProcessObject,
            kAudioObjectPropertyScopeGlobal,
            Some(&pid),
        )
    };
    if let Ok(id) = translated {
        if id != UNKNOWN {
            return Ok(id);
        }
    }
    // SAFETY: an array of object ids, each with a pid (`i32`) property.
    let processes = unsafe {
        get_list::<AudioObjectID>(
            SYSTEM,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .unwrap_or_default();
    processes
        .into_iter()
        .find(|&object| {
            // SAFETY: see above.
            let owner = unsafe { get::<i32>(object, kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal) };
            owner == Ok(pid)
        })
        .ok_or_else(|| anyhow!("the audio system does not know this process yet"))
}

/// The apps playing sound now, by the name the Dock shows for them (or the
/// bundle identifier of a helper that has none). Web browsers play through
/// helper processes, which are named after them ("Google Chrome Helper").
pub fn playing_apps() -> Option<Vec<String>> {
    // SAFETY: an array of object ids.
    let processes = unsafe {
        get_list::<AudioObjectID>(
            SYSTEM,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .ok()?;
    let me = std::process::id() as i32;
    let mut apps = Vec::new();
    for object in processes {
        // SAFETY: the property is a `u32` flag.
        let playing = unsafe {
            get::<u32>(
                object,
                kAudioProcessPropertyIsRunningOutput,
                kAudioObjectPropertyScopeGlobal,
            )
        };
        if playing.unwrap_or(0) == 0 {
            continue;
        }
        // SAFETY: the property is a pid.
        let Ok(pid) = (unsafe { get::<i32>(object, kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal) }) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let name = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .and_then(|app| app.localizedName())
            .map(|name| name.to_string())
            .or_else(|| get_string(object, kAudioProcessPropertyBundleID));
        if let Some(name) = name {
            super::apps::add(&mut apps, name);
        }
    }
    Some(apps)
}

fn key(name: &CStr) -> Retained<NSString> {
    NSString::from_str(&name.to_string_lossy())
}

fn dictionary(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = entries.iter().map(|(k, _)| key(k)).collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, v)| *v).collect();
    NSDictionary::from_slices(&keys, &values)
}

/// An IO callback installed on a device.
struct Proc {
    device: AudioObjectID,
    id: AudioDeviceIOProcID,
    started: bool,
}

/// Everything set up in the audio system, torn down in reverse on drop.
struct Session {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    procs: Vec<Proc>,
    /// What the callbacks work on. Freed only after they are gone.
    clients: Vec<Box<dyn std::any::Any>>,
}

impl Session {
    /// Installs `client` as the IO callback of `device`.
    fn attach<T: Cycle + 'static>(&mut self, device: AudioObjectID, client: T) -> anyhow::Result<AudioDeviceIOProcID> {
        let mut client = Box::new(client);
        let pointer: *mut T = &mut *client;
        // The box is kept (and so the pointer stays valid) until `drop` has
        // removed the callback.
        self.clients.push(client);
        let mut id: AudioDeviceIOProcID = None;
        // SAFETY: valid device, callback and out-pointer; see above for the
        // lifetime of the client data.
        let status =
            unsafe { AudioDeviceCreateIOProcID(device, Some(io_proc::<T>), pointer.cast(), NonNull::from(&mut id)) };
        check(status, "attaching to the audio device")?;
        self.procs.push(Proc {
            device,
            id,
            started: false,
        });
        Ok(id)
    }

    /// Starts every installed callback, the last installed first.
    fn start(&mut self) -> Result<(), OSStatus> {
        for proc in self.procs.iter_mut().rev() {
            // SAFETY: valid device and callback.
            let status = unsafe { AudioDeviceStart(proc.device, proc.id) };
            if status != 0 {
                return Err(status);
            }
            proc.started = true;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: every object is one we created and destroy exactly once.
        // The clients are freed only after their callbacks have been
        // removed; Core Audio guarantees a callback is no longer running
        // once `AudioDeviceDestroyIOProcID` returns.
        unsafe {
            for proc in &self.procs {
                if proc.started {
                    AudioDeviceStop(proc.device, proc.id);
                }
                AudioDeviceDestroyIOProcID(proc.device, proc.id);
            }
            self.clients.clear();
            if self.aggregate != UNKNOWN {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if self.tap != UNKNOWN {
                AudioHardwareDestroyProcessTap(self.tap);
            }
        }
    }
}

/// The IO callback: hands the cycle's buffers to the client.
unsafe extern "C-unwind" fn io_proc<T: Cycle>(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: `client` is the `T` installed with this callback and used by
    // nothing else while the device runs. The lists hold `mNumberBuffers`
    // buffers each (the declared array of one is the usual C idiom for "one
    // or more"), valid for the duration of the call, and `RawBuffer` has the
    // layout of `AudioBuffer` (checked at compile time above).
    unsafe {
        let client = &mut *client.cast::<T>();
        let buffers = |list: NonNull<AudioBufferList>| {
            let count = (*list.as_ptr()).mNumberBuffers as usize;
            let first = ptr::addr_of!((*list.as_ptr()).mBuffers).cast::<RawBuffer>();
            std::slice::from_raw_parts(first, count)
        };
        client.cycle(buffers(input), buffers(output));
    }
    0
}

/// Asks Core Audio not to deliver the hardware's own inputs (a headset's
/// microphone) to our callback: we never read them, and leaving them on
/// makes macOS treat us as a microphone user. Purely cosmetic if it fails.
fn switch_off_hardware_inputs(device: AudioObjectID, io_proc: AudioDeviceIOProcID, hardware_inputs: usize) {
    if hardware_inputs == 0 {
        return;
    }
    let Some(proc_ptr) = io_proc.and_then(|f| NonNull::new(f as *mut c_void)) else {
        return;
    };
    let address = address(kAudioDevicePropertyIOProcStreamUsage, kAudioObjectPropertyScopeInput);
    let mut size = 0u32;
    // SAFETY: valid pointers.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
        )
    };
    let header = std::mem::offset_of!(AudioHardwareIOProcStreamUsage, mStreamIsOn);
    if status != 0 || (size as usize) < header + 4 {
        return;
    }
    // The property is a header followed by one flag per stream. Use `u64`
    // storage so the header's pointer is properly aligned.
    let mut storage = vec![0u64; (size as usize).div_ceil(8)];
    let usage = storage.as_mut_ptr().cast::<AudioHardwareIOProcStreamUsage>();
    // SAFETY: `storage` covers `size` bytes; fields are written and read
    // through raw pointers within that range only.
    unsafe {
        ptr::addr_of_mut!((*usage).mIOProc).write(proc_ptr);
        let mut io_size = size;
        let status = AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut io_size),
            NonNull::new_unchecked(usage).cast(),
        );
        if status != 0 {
            return;
        }
        let streams = ptr::addr_of!((*usage).mNumberStreams).read() as usize;
        let room = (io_size as usize).saturating_sub(header) / 4;
        // Only when the layout is the expected "hardware inputs, then the
        // tap"; anything else is left exactly as it is.
        if streams <= hardware_inputs || streams > room {
            return;
        }
        let flags = ptr::addr_of_mut!((*usage).mStreamIsOn).cast::<u32>();
        for i in 0..hardware_inputs {
            flags.add(i).write(0);
        }
        let status = AudioObjectSetPropertyData(
            device,
            NonNull::from(&address),
            0,
            ptr::null(),
            io_size,
            NonNull::new_unchecked(usage).cast(),
        );
        if status != 0 {
            log::debug!("could not switch off hardware inputs ({})", describe(status));
        }
    }
}

/// Whether macOS lets us hear the tap. Without the permission every call
/// still succeeds and the tap delivers silence, which, with the original
/// muted, would silence the whole system. Writing the tap's description back
/// to it is refused in exactly that case, so that is how to find out.
fn has_capture_permission(tap: AudioObjectID) -> bool {
    // SAFETY: the property is one retained `CATapDescription` object.
    let raw: Result<*mut CATapDescription, _> =
        unsafe { get(tap, kAudioTapPropertyDescription, kAudioObjectPropertyScopeGlobal) };
    let Ok(raw) = raw else {
        // Not being able to ask is not a refusal.
        return true;
    };
    // SAFETY: we own the reference the property getter returned.
    let Some(description) = (unsafe { Retained::from_raw(raw) }) else {
        return true;
    };
    let pointer: *const CATapDescription = &*description;
    // SAFETY: the setter takes a pointer to the object pointer and does not
    // keep it beyond the call.
    let status = unsafe {
        set(
            tap,
            kAudioTapPropertyDescription,
            kAudioObjectPropertyScopeGlobal,
            &pointer,
        )
    };
    if status != 0 {
        log::warn!("tap refused its own description ({}): no permission", describe(status));
    }
    status == 0
}

enum Ended {
    /// The user asked to stop.
    Stopped,
    /// The output device or its format changed; set up again right away.
    Changed(&'static str),
}

pub fn run(settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> anyhow::Result<()> {
    if !is_supported() {
        bail!("this route needs macOS 14.2 or later");
    }
    loop {
        match run_once(settings, shared, stop)? {
            Ended::Stopped => return Ok(()),
            Ended::Changed(why) => {
                log::info!("{why}; setting up again");
                shared.set_status(Status::Starting);
                if stop.wait(Duration::from_millis(300)) {
                    return Ok(());
                }
            }
        }
    }
}

fn run_once(settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> anyhow::Result<Ended> {
    // Which device to play on, and therefore to tap.
    let follows_default = settings.output_device.is_none();
    let device = match &settings.output_device {
        Some(uid) => outputs()?
            .into_iter()
            .find(|o| &o.uid == uid)
            .ok_or_else(|| anyhow!("the output device is not connected"))?,
        None => {
            let id = default_output().ok_or_else(|| anyhow!("there is no output device"))?;
            let uid = get_string(id, kAudioDevicePropertyDeviceUID)
                .ok_or_else(|| anyhow!("the output device cannot be identified"))?;
            let name = get_string(id, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone());
            Output { id, uid, name }
        }
    };
    let device_rate = nominal_rate(device.id).ok_or_else(|| anyhow!("\"{}\" reports no sample rate", device.name))?;
    let hardware_inputs = stream_count(device.id, kAudioObjectPropertyScopeInput);

    let mut session = Session {
        tap: UNKNOWN,
        aggregate: UNKNOWN,
        procs: Vec::new(),
        clients: Vec::new(),
    };

    // 1. The tap: everything played on the device's first stream by anyone
    //    but us, silenced at the device for as long as we are reading it.
    let me = own_process_object()?;
    log::debug!(
        "output \"{}\" ({}), {device_rate} Hz, {hardware_inputs} input streams; own process object {me}",
        device.name,
        device.uid
    );
    let excluded = NSArray::from_retained_slice(&[NSNumber::new_u32(me)]);
    let device_uid = NSString::from_str(&device.uid);
    // SAFETY: plain Objective-C calls with valid arguments.
    let description = unsafe {
        let d = CATapDescription::initExcludingProcesses_andDeviceUID_withStream(
            CATapDescription::alloc(),
            &excluded,
            &device_uid,
            0,
        );
        d.setName(&NSString::from_str("Sounds Good"));
        d.setPrivate(true);
        d.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
        d
    };
    // SAFETY: valid description and out-pointer.
    let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut session.tap) };
    check(status, "creating the audio tap")?;
    log::debug!("tap {} created", session.tap);
    // SAFETY: plain Objective-C getters.
    let tap_uid = unsafe { description.UUID().UUIDString() };

    // SAFETY: the property is an `AudioStreamBasicDescription`.
    let format: AudioStreamBasicDescription =
        unsafe { get(session.tap, kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal) }
            .map_err(|s| anyhow!("reading the tap format failed ({})", describe(s)))?;
    let channels = format.mChannelsPerFrame as usize;
    log::debug!(
        "tap format: {} Hz, {channels} channels, {} bits, flags {:#x}",
        format.mSampleRate,
        format.mBitsPerChannel,
        format.mFormatFlags
    );
    let is_float32 = format.mFormatID == kAudioFormatLinearPCM
        && format.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && format.mFormatFlags & kAudioFormatFlagIsBigEndian == 0
        && format.mBitsPerChannel == 32;
    if !is_float32 || channels == 0 || channels > sounds_good_dsp::MAX_CHANNELS {
        bail!(
            "\"{}\" uses a format that cannot be processed ({channels} channels, {} bits)",
            device.name,
            format.mBitsPerChannel
        );
    }

    // 2. A private aggregate device made of the output device and the tap.
    //    Bluetooth and virtual devices are known to crackle with drift
    //    compensation on the tap; everything else wants it.
    let drift = !matches!(
        transport(device.id),
        kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE | kAudioDeviceTransportTypeVirtual
    );
    let yes = NSNumber::new_bool(true);
    let no = NSNumber::new_bool(false);
    let sub_device = dictionary(&[(kAudioSubDeviceUIDKey, &device_uid)]);
    let sub_devices = NSArray::from_retained_slice(&[sub_device]);
    let sub_tap = dictionary(&[
        (kAudioSubTapUIDKey, &tap_uid),
        (kAudioSubTapDriftCompensationKey, if drift { &yes } else { &no }),
    ]);
    let sub_taps = NSArray::from_retained_slice(&[sub_tap]);
    let aggregate_uid = NSUUID::UUID().UUIDString();
    let aggregate_name = NSString::from_str("Sounds Good");
    let composition = dictionary(&[
        (kAudioAggregateDeviceNameKey, &aggregate_name),
        (kAudioAggregateDeviceUIDKey, &aggregate_uid),
        (kAudioAggregateDeviceIsPrivateKey, &yes),
        (kAudioAggregateDeviceIsStackedKey, &no),
        (kAudioAggregateDeviceMainSubDeviceKey, &device_uid),
        (kAudioAggregateDeviceSubDeviceListKey, &sub_devices),
        (kAudioAggregateDeviceTapListKey, &sub_taps),
        (kAudioAggregateDeviceTapAutoStartKey, &yes),
    ]);
    // SAFETY: `NSDictionary` and `CFDictionary` are the same object type
    // (toll-free bridged), so the reference can be reinterpreted.
    let composition_cf: &CFDictionary = unsafe { &*Retained::as_ptr(&composition).cast::<CFDictionary>() };
    // SAFETY: valid dictionary and out-pointer.
    let status = unsafe { AudioHardwareCreateAggregateDevice(composition_cf, NonNull::from(&mut session.aggregate)) };
    check(status, "creating the processing device")?;
    log::debug!("aggregate device {} created", session.aggregate);

    // A new device takes a moment to come to life.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !is_alive(session.aggregate) && Instant::now() < deadline {
        if stop.wait(Duration::from_millis(20)) {
            return Ok(Ended::Stopped);
        }
    }

    // Run at the output device's rate. macOS 14 does not convert between a
    // tap and a device at different rates.
    if nominal_rate(session.aggregate) != Some(device_rate) {
        // SAFETY: the property is an `f64`.
        let status = unsafe {
            set(
                session.aggregate,
                kAudioDevicePropertyNominalSampleRate,
                kAudioObjectPropertyScopeGlobal,
                &device_rate,
            )
        };
        if status != 0 {
            log::warn!("could not set the sample rate ({})", describe(status));
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while nominal_rate(session.aggregate) != Some(device_rate) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let rate = nominal_rate(session.aggregate).unwrap_or(device_rate);
    if (format.mSampleRate - rate).abs() > 0.5 {
        log::warn!("tap runs at {} Hz, device at {rate} Hz", format.mSampleRate);
    }

    // A short IO cycle keeps the device's own buffering small. Must happen
    // before IO starts; a refusal just leaves the default.
    let wanted = match settings.buffer_frames {
        0 => DEFAULT_BUFFER_FRAMES,
        n => n,
    };
    let set_cycle = |object: AudioObjectID| {
        // SAFETY: the property is an `AudioValueRange`.
        let range: Option<AudioValueRange> = unsafe {
            get(
                object,
                kAudioDevicePropertyBufferFrameSizeRange,
                kAudioObjectPropertyScopeGlobal,
            )
        }
        .ok();
        let frames = match range {
            Some(r) if r.mMinimum <= r.mMaximum => (wanted as f64).clamp(r.mMinimum, r.mMaximum) as u32,
            _ => wanted,
        };
        // SAFETY: the property is a `u32`.
        let status = unsafe {
            set(
                object,
                kAudioDevicePropertyBufferFrameSize,
                kAudioObjectPropertyScopeGlobal,
                &frames,
            )
        };
        if status != 0 {
            log::debug!("could not set the IO cycle to {frames} frames ({})", describe(status));
        }
        frames
    };
    let frames = set_cycle(session.aggregate);

    // What Core Audio itself reports for the way through the aggregate:
    // how old the tap's sound is when a cycle starts, the cycle, and how
    // much later than on the bare device the output is played. The tap
    // holds sound back for longer than this says (see the README), so the
    // figure is shown as a lower bound.
    let capture_delay = reported_delay(session.aggregate, kAudioObjectPropertyScopeInput, true);
    let playback_delay = reported_delay(session.aggregate, kAudioObjectPropertyScopeOutput, false);
    let device_delay = reported_delay(device.id, kAudioObjectPropertyScopeOutput, false);
    let cycle = match frames_of(
        session.aggregate,
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeGlobal,
    ) {
        0 => frames,
        n => n,
    };
    let host_delay = capture_delay + cycle + playback_delay.saturating_sub(device_delay);
    for (name, object) in [("aggregate", session.aggregate), ("device", device.id)] {
        log::debug!(
            "{name}: cycle {} frames; input latency {} + safety {}, streams {:?}; output latency {} + safety {}, streams {:?}",
            frames_of(object, kAudioDevicePropertyBufferFrameSize, kAudioObjectPropertyScopeGlobal),
            frames_of(object, kAudioDevicePropertyLatency, kAudioObjectPropertyScopeInput),
            frames_of(object, kAudioDevicePropertySafetyOffset, kAudioObjectPropertyScopeInput),
            stream_latencies(object, kAudioObjectPropertyScopeInput),
            frames_of(object, kAudioDevicePropertyLatency, kAudioObjectPropertyScopeOutput),
            frames_of(object, kAudioDevicePropertySafetyOffset, kAudioObjectPropertyScopeOutput),
            stream_latencies(object, kAudioObjectPropertyScopeOutput),
        );
    }
    log::debug!("drift compensation {drift}; Core Audio reports {host_delay} frames on the way through");

    // 3. The IO callbacks. Creating the one that reads the tap is what
    //    makes macOS ask for permission the first time, and the call waits
    //    for the answer.
    let renderer = Renderer::new(AudioLink::new(shared.clone()), rate as f32, channels, host_delay as f32);
    let io = session.attach(session.aggregate, renderer)?;
    switch_off_hardware_inputs(session.aggregate, io, hardware_inputs);
    log::debug!("IO callbacks attached");
    if stop.is_requested() {
        return Ok(Ended::Stopped);
    }
    if !has_capture_permission(session.tap) {
        return Err(NeedsUser(PERMISSION_HELP.into()).into());
    }

    shared.sample_rate.store(rate as u32, Relaxed);
    shared.channels.store(channels as u32, Relaxed);
    if let Err(status) = session.start() {
        return Err(NeedsUser(format!(
            "starting audio failed ({}). {PERMISSION_HELP}",
            describe(status)
        ))
        .into());
    }
    log::info!(
        "processing \"{}\" at {rate} Hz, {channels} channels, {frames} frames per cycle",
        device.name
    );
    shared.latency_exact.store(false, Relaxed);
    shared.set_status(Status::Running(format!(
        "Processing everything played on {}",
        device.name
    )));
    shared.set_output_name(&device.name);

    // Watch for the things that need a fresh set-up. Polling a few
    // properties is cheap and needs no callbacks into this thread.
    let mut last_blocks = shared.blocks.load(Relaxed);
    let mut idle_polls = 0u32;
    let mut polls = 0u32;
    loop {
        if stop.wait(Duration::from_millis(250)) {
            return Ok(Ended::Stopped);
        }
        polls = polls.wrapping_add(1);
        if polls % 4 == 0 && shared.apps_wanted.load(Relaxed) {
            shared.set_playing_apps(playing_apps());
        }
        if !is_alive(device.id) || !is_alive(session.aggregate) {
            return Ok(Ended::Changed("the output device went away"));
        }
        if follows_default && default_output().is_some_and(|id| id != device.id) {
            return Ok(Ended::Changed("the default output changed"));
        }
        if nominal_rate(device.id).is_some_and(|r| r != device_rate) {
            return Ok(Ended::Changed("the output sample rate changed"));
        }
        // The callback only runs while something is playing: do not leave
        // old meter readings up in the meantime.
        let blocks = shared.blocks.load(Relaxed);
        if blocks == last_blocks {
            idle_polls += 1;
            if idle_polls == 3 {
                shared.clear_stream();
                shared.sample_rate.store(rate as u32, Relaxed);
                shared.channels.store(channels as u32, Relaxed);
            }
        } else {
            idle_polls = 0;
            last_blocks = blocks;
        }
    }
}
