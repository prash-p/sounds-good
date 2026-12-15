//! What the APO learns from the system: which device it runs for, the
//! effect it stands in front of, and where the shared file is. Behind a
//! trait, so that the tests can stand in for the system.

use std::path::PathBuf;

use windows::core::{IUnknown, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER};
use windows::Win32::Media::Audio::Apo::{
    APOInitBaseStruct, APOInitSystemEffects, APOInitSystemEffects2, APOInitSystemEffects3,
};
use windows::Win32::Media::Audio::IMMDeviceCollection;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

use sounds_good_link::{parse_guid, ENDPOINTS_KEY, HOSTED_VALUE, REGISTRY_KEY};

/// The system, as the APO sees it.
pub(crate) trait Environment: Sync {
    /// The class id of the effect the APO stands in front of on the device
    /// with this endpoint id, if it took another effect's place.
    fn hosted_clsid(&self, endpoint_id: &str) -> Option<GUID>;

    /// Creates the effect `clsid`.
    fn create(&self, clsid: &GUID) -> windows::core::Result<IUnknown>;

    /// Where the shared file is.
    fn link_path(&self) -> Option<PathBuf>;
}

/// The real system.
pub(crate) struct System;

impl Environment for System {
    fn hosted_clsid(&self, endpoint_id: &str) -> Option<GUID> {
        let key: Vec<u16> = format!(r"{REGISTRY_KEY}\{ENDPOINTS_KEY}\{endpoint_id}")
            .encode_utf16()
            .chain([0])
            .collect();
        let value: Vec<u16> = HOSTED_VALUE.encode_utf16().chain([0]).collect();
        let mut buf = [0u16; 128];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: NUL-terminated names; the buffer and its size match.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status.is_err() {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        parse_guid(&String::from_utf16_lossy(&buf[..len])).map(GUID::from_u128)
    }

    fn create(&self, clsid: &GUID) -> windows::core::Result<IUnknown> {
        // SAFETY: a plain COM call. The audio engine initialized COM on the
        // threads that call into the APO.
        unsafe { CoCreateInstance(clsid, None, CLSCTX_INPROC_SERVER) }
    }

    fn link_path(&self) -> Option<PathBuf> {
        sounds_good_link::file::link_path().ok()
    }
}

/// What the APO takes from the data `Initialize` was given.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct InitInfo {
    /// The output device's endpoint id, `{0.0.0.00000000}.{…}`.
    pub endpoint_id: Option<String>,
    /// Only created to be asked what it is, never to process.
    pub discovery_only: bool,
}

/// Reads the data `Initialize` was given: `APOInitSystemEffects`, `…2` or
/// `…3` (told apart by their sizes), or just their common start.
///
/// # Safety
/// `data` points to `size` readable bytes, as the audio engine passed them.
pub(crate) unsafe fn read_init(data: *const u8, size: u32) -> Result<InitInfo, HRESULT> {
    if data.is_null() {
        return Err(E_POINTER);
    }
    let size = size as usize;
    if size < std::mem::size_of::<APOInitBaseStruct>()
        || (data as usize) % std::mem::align_of::<APOInitBaseStruct>() != 0
    {
        return Err(E_INVALIDARG);
    }
    // SAFETY: at least that large and aligned, as checked.
    let base = unsafe { &*(data as *const APOInitBaseStruct) };
    if base.cbSize as usize != size {
        return Err(E_INVALIDARG);
    }
    let aligned = (data as usize) % std::mem::align_of::<APOInitSystemEffects2>() == 0;
    // SAFETY (each arm): the size says which structure it is, and it is
    // aligned for it; the interface pointers in it are borrowed.
    let (collection, discovery_only) = unsafe {
        match size {
            _ if !aligned => (None, false),
            s if s == std::mem::size_of::<APOInitSystemEffects3>() => {
                let init = &*(data as *const APOInitSystemEffects3);
                (
                    (*init.pDeviceCollection).as_ref(),
                    init.InitializeForDiscoveryOnly.as_bool(),
                )
            }
            s if s == std::mem::size_of::<APOInitSystemEffects2>() => {
                let init = &*(data as *const APOInitSystemEffects2);
                (
                    (*init.pDeviceCollection).as_ref(),
                    init.InitializeForDiscoveryOnly.as_bool(),
                )
            }
            s if s == std::mem::size_of::<APOInitSystemEffects>() => {
                let init = &*(data as *const APOInitSystemEffects);
                ((*init.pDeviceCollection).as_ref(), false)
            }
            _ => (None, false),
        }
    };
    Ok(InitInfo {
        endpoint_id: collection.and_then(endpoint_id),
        discovery_only,
    })
}

/// The endpoint id of the last device of the collection, which is the
/// output device the APO processes for.
fn endpoint_id(collection: &IMMDeviceCollection) -> Option<String> {
    // SAFETY: plain COM calls; the id is freed as documented, after it was
    // copied.
    unsafe {
        let count = collection.GetCount().ok()?;
        let device = collection.Item(count.checked_sub(1)?).ok()?;
        let id = device.GetId().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const _));
        text.filter(|t| !t.is_empty())
    }
}

/// Writes a line for a debugger (or DebugView) to see. Never called on the
/// audio thread.
pub(crate) fn debug_log(message: &str) {
    let text: Vec<u16> = format!("Sounds Good APO: {message}\n")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: a NUL-terminated string.
    unsafe {
        OutputDebugStringW(PCWSTR(text.as_ptr()));
    }
}
