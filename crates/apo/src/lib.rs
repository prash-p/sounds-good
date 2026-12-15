//! Sounds Good inside the Windows audio engine.
//!
//! This is an audio processing object (APO): a DLL that `audiodg.exe`, the
//! process that mixes the sound of every program, loads for each output
//! device it was set up on (see `sounds-good apo install`). It levels the
//! device's whole mix on its way to the device, in the same buffers, so it
//! adds no more delay than the processing's own look-ahead (1.5 ms), where
//! a virtual cable adds over 100 ms.
//!
//! The window tells it what to do through a shared file
//! ([`sounds_good_link`]). While no window is running it lets the sound
//! through untouched. If the device had an effect of its own in the place
//! the APO took, the APO loads it and runs it after its own processing.
//!
//! Only Windows has anything here. Build the DLL with the `apo` profile
//! (`cargo build -p sounds-good-apo --profile apo`), which keeps panics
//! catchable: a failure must fall back to letting the sound through, not
//! take down the audio of the whole computer.

#![deny(unsafe_op_in_unsafe_fn)]
// Elsewhere only the platform-free parts are built, for their tests.
#![cfg_attr(not(windows), allow(dead_code))]

mod format;

#[cfg(windows)]
mod env;
#[cfg(windows)]
mod hosted;
#[cfg(windows)]
mod object;
#[cfg(all(windows, test))]
mod tests;

#[cfg(all(windows, not(test), not(panic = "unwind")))]
compile_error!(
    "build the APO with `--profile apo`: it has to catch panics, so that a bug lets the sound \
     through instead of taking down the audio engine"
);

#[cfg(windows)]
pub use exports::{DllCanUnloadNow, DllGetClassObject};

#[cfg(windows)]
mod exports {
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use windows::core::{IUnknown, IUnknown_Vtbl, Interface, BOOL, GUID, HRESULT};
    use windows::Win32::Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_POINTER, E_UNEXPECTED, S_FALSE, S_OK,
    };
    use windows::Win32::System::Com::{IClassFactory, IClassFactory_Vtbl};
    use windows::Win32::System::Threading::GetCurrentProcessId;

    use sounds_good_link::APO_CLSID;

    use crate::env::{debug_log, System};
    use crate::object::Apo;

    /// The class factory: a single static object.
    #[repr(C)]
    struct Factory {
        vtbl: &'static IClassFactory_Vtbl,
    }

    static FACTORY: Factory = Factory { vtbl: &FACTORY_VTBL };

    static FACTORY_VTBL: IClassFactory_Vtbl = IClassFactory_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: factory_query_interface,
            AddRef: factory_add_ref,
            Release: factory_release,
        },
        CreateInstance: factory_create_instance,
        LockServer: factory_lock_server,
    };

    fn factory() -> *mut c_void {
        &FACTORY as *const Factory as *mut c_void
    }

    unsafe extern "system" fn factory_query_interface(
        _this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        // SAFETY: checked for null.
        unsafe {
            if *iid == IUnknown::IID || *iid == IClassFactory::IID {
                *out = factory();
                S_OK
            } else {
                *out = std::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }

    // A static object: references are not counted.
    unsafe extern "system" fn factory_add_ref(_this: *mut c_void) -> u32 {
        2
    }

    unsafe extern "system" fn factory_release(_this: *mut c_void) -> u32 {
        1
    }

    unsafe extern "system" fn factory_create_instance(
        _this: *mut c_void,
        outer: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        // SAFETY: checked for null.
        unsafe { *out = std::ptr::null_mut() };
        // SAFETY: checked for null.
        let iid = unsafe { &*iid };
        // As part of another object (the audio engine makes it so), only
        // its own IUnknown may be asked for, as COM's rules say.
        if !outer.is_null() && *iid != IUnknown::IID {
            return CLASS_E_NOAGGREGATION;
        }
        let hr = catch_unwind(AssertUnwindSafe(|| {
            static SYSTEM: System = System;
            let object = Apo::create(&SYSTEM, outer);
            if !outer.is_null() {
                // SAFETY: checked for null.
                unsafe { *out = object };
                return S_OK;
            }
            // SAFETY: a fresh object with one reference, which is given up
            // after asking it for the interface (freeing it if that failed).
            unsafe {
                let unknown = IUnknown::from_raw(object);
                unknown.query(iid, out)
            }
        }))
        .unwrap_or(E_UNEXPECTED);
        debug_log(&format!(
            "created{}, as {iid:?}: {hr:?}",
            if outer.is_null() {
                ""
            } else {
                " as part of another object"
            }
        ));
        hr
    }

    unsafe extern "system" fn factory_lock_server(_this: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    /// Hands out the class factory, for the APO's class id only.
    ///
    /// # Safety
    /// Called by COM, with valid pointers.
    #[no_mangle]
    pub unsafe extern "system" fn DllGetClassObject(
        clsid: *const GUID,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clsid.is_null() || out.is_null() {
            return E_POINTER;
        }
        // SAFETY: checked for null.
        unsafe {
            if *clsid != GUID::from_u128(APO_CLSID) {
                *out = std::ptr::null_mut();
                return CLASS_E_CLASSNOTAVAILABLE;
            }
            let hr = factory_query_interface(factory(), iid, out);
            debug_log(&format!(
                "process {} asked for the class, as {:?}: {hr:?}",
                GetCurrentProcessId(),
                iid.as_ref()
            ));
            hr
        }
    }

    /// Never: the audio engine may hold objects at any time, and gains
    /// nothing from unloading a DLL this small.
    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        S_FALSE
    }
}
