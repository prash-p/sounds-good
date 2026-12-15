//! The effect that was in the place the APO took: the device's own, loaded
//! and run after Sounds Good's processing so that nothing is lost.
//!
//! Every call goes straight through its vtable, so that its answers reach
//! the audio engine unchanged (`S_FALSE` and a suggested format included,
//! which the generated wrappers would fold away).

use std::ffi::c_void;

use windows::core::{IUnknown, Interface, Result, GUID, HRESULT};
use windows::Win32::Foundation::{E_INVALIDARG, HANDLE};
use windows::Win32::Media::Audio::Apo::{
    APOInitBaseStruct, IAudioProcessingObject, IAudioProcessingObjectConfiguration,
    IAudioProcessingObjectNotifications, IAudioProcessingObjectRT, IAudioSystemEffects2, APO_CONNECTION_DESCRIPTOR,
    APO_CONNECTION_PROPERTY, APO_FLAG_DEFAULT, APO_FLAG_INPLACE, APO_NOTIFICATION, APO_NOTIFICATION_DESCRIPTOR,
};
use windows::Win32::System::Com::CoTaskMemFree;

/// A loaded effect.
pub(crate) struct Hosted {
    pub clsid: GUID,
    apo: IAudioProcessingObject,
    rt: IAudioProcessingObjectRT,
    config: IAudioProcessingObjectConfiguration,
    effects: Option<IAudioSystemEffects2>,
    notifications: Option<IAudioProcessingObjectNotifications>,
    /// Its `APO_FLAG`s.
    flags: i32,
}

// SAFETY: system effects are registered with ThreadingModel "Both" (the
// audio engine requires it), so their interface pointers are used directly
// from any thread, as the audio engine itself does.
unsafe impl Send for Hosted {}
// SAFETY: as above.
unsafe impl Sync for Hosted {}

impl Hosted {
    /// Wraps a freshly created effect, before it is initialized.
    pub fn new(clsid: GUID, object: &IUnknown) -> Result<Self> {
        let apo: IAudioProcessingObject = object.cast()?;
        // SAFETY: a plain COM call; the result is freed as documented.
        let flags = unsafe {
            match apo.GetRegistrationProperties() {
                Ok(p) if !p.is_null() => {
                    let flags = (*p).Flags.0;
                    CoTaskMemFree(Some(p as *const c_void));
                    flags
                }
                _ => APO_FLAG_DEFAULT.0,
            }
        };
        Ok(Self {
            clsid,
            rt: object.cast()?,
            config: object.cast()?,
            effects: object.cast().ok(),
            notifications: object.cast().ok(),
            apo,
            flags,
        })
    }

    /// Its `APO_FLAG`s.
    pub fn flags(&self) -> i32 {
        self.flags
    }

    /// Whether it may be handed the same buffer as its input and output.
    pub fn in_place(&self) -> bool {
        self.flags & APO_FLAG_INPLACE.0 != 0
    }

    /// Initializes it with what the audio engine gave the APO, except that
    /// the class id in it is the effect's own, as it would have been had the
    /// engine loaded it.
    pub fn initialize(&self, data: &[u8]) -> HRESULT {
        if data.len() < std::mem::size_of::<APOInitBaseStruct>() || data.len() > u32::MAX as usize {
            return E_INVALIDARG;
        }
        // A copy, aligned as the structure needs.
        let mut copy = vec![0u64; data.len().div_ceil(8)];
        let bytes = copy.as_mut_ptr() as *mut u8;
        // SAFETY: `copy` holds at least `data.len()` bytes; the class id
        // sits right after the leading u32 of `APOInitBaseStruct`, and the
        // interface pointers in the copy are borrowed for the duration of
        // the call, as they are from the engine.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), bytes, data.len());
            let base = bytes as *mut APOInitBaseStruct;
            (*base).clsid = self.clsid;
            (self.apo.vtable().Initialize)(self.apo.as_raw(), data.len() as u32, bytes)
        }
    }

    /// See `IAudioProcessingObject::IsInputFormatSupported`.
    ///
    /// # Safety
    /// The arguments are as the audio engine passed them to the APO.
    pub unsafe fn is_input_format_supported(
        &self,
        opposite: *mut c_void,
        requested: *mut c_void,
        supported: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: forwarded as received.
        unsafe { (self.apo.vtable().IsInputFormatSupported)(self.apo.as_raw(), opposite, requested, supported) }
    }

    /// See `IAudioProcessingObject::IsOutputFormatSupported`.
    ///
    /// # Safety
    /// As [`Hosted::is_input_format_supported`].
    pub unsafe fn is_output_format_supported(
        &self,
        opposite: *mut c_void,
        requested: *mut c_void,
        supported: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: forwarded as received.
        unsafe { (self.apo.vtable().IsOutputFormatSupported)(self.apo.as_raw(), opposite, requested, supported) }
    }

    /// See `IAudioProcessingObject::GetInputChannelCount`.
    ///
    /// # Safety
    /// `count` is null or valid for writing.
    pub unsafe fn get_input_channel_count(&self, count: *mut u32) -> HRESULT {
        // SAFETY: forwarded as received.
        unsafe { (self.apo.vtable().GetInputChannelCount)(self.apo.as_raw(), count) }
    }

    /// Its delay, in units of 100 ns; `None` when it does not say.
    pub fn latency(&self) -> Option<i64> {
        let mut latency = 0i64;
        // SAFETY: a plain COM call with a local to write into.
        let hr = unsafe { (self.apo.vtable().GetLatency)(self.apo.as_raw(), &mut latency) };
        (hr.is_ok() && latency >= 0).then_some(latency)
    }

    /// See `IAudioProcessingObject::Reset`.
    pub fn reset(&self) -> HRESULT {
        // SAFETY: a plain COM call.
        unsafe { (self.apo.vtable().Reset)(self.apo.as_raw()) }
    }

    /// See `IAudioProcessingObjectConfiguration::LockForProcess`, with one
    /// connection each way.
    ///
    /// # Safety
    /// `input` is a valid descriptor; `outputs` is as the audio engine
    /// passed it to the APO.
    pub unsafe fn lock_for_process(
        &self,
        input: &APO_CONNECTION_DESCRIPTOR,
        outputs: *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> HRESULT {
        let inputs = [input as *const APO_CONNECTION_DESCRIPTOR];
        // SAFETY: as the caller promises.
        unsafe { (self.config.vtable().LockForProcess)(self.config.as_raw(), 1, inputs.as_ptr(), 1, outputs) }
    }

    /// See `IAudioProcessingObjectConfiguration::UnlockForProcess`.
    pub fn unlock_for_process(&self) -> HRESULT {
        // SAFETY: a plain COM call.
        unsafe { (self.config.vtable().UnlockForProcess)(self.config.as_raw()) }
    }

    /// See `IAudioProcessingObjectRT::APOProcess`, with one connection each
    /// way. Real-time safe as far as the effect is.
    ///
    /// # Safety
    /// `input` describes a buffer in the locked input format; `outputs` is
    /// as the audio engine passed it to the APO.
    pub unsafe fn process(&self, input: &APO_CONNECTION_PROPERTY, outputs: *mut *mut APO_CONNECTION_PROPERTY) {
        let inputs = [input as *const APO_CONNECTION_PROPERTY];
        // SAFETY: as the caller promises.
        unsafe { (self.rt.vtable().APOProcess)(self.rt.as_raw(), 1, inputs.as_ptr(), 1, outputs) }
    }

    /// See `IAudioProcessingObjectRT::CalcInputFrames`.
    pub fn calc_input_frames(&self, output_frames: u32) -> u32 {
        // SAFETY: a plain COM call.
        unsafe { (self.rt.vtable().CalcInputFrames)(self.rt.as_raw(), output_frames) }
    }

    /// See `IAudioProcessingObjectRT::CalcOutputFrames`.
    pub fn calc_output_frames(&self, input_frames: u32) -> u32 {
        // SAFETY: a plain COM call.
        unsafe { (self.rt.vtable().CalcOutputFrames)(self.rt.as_raw(), input_frames) }
    }

    /// See `IAudioSystemEffects2::GetEffectsList`; `None` when the effect
    /// does not have it.
    ///
    /// # Safety
    /// The arguments are as the audio engine passed them to the APO.
    pub unsafe fn get_effects_list(&self, ids: *mut *mut GUID, count: *mut u32, event: HANDLE) -> Option<HRESULT> {
        let effects = self.effects.as_ref()?;
        // SAFETY: forwarded as received.
        Some(unsafe { (effects.vtable().GetEffectsList)(effects.as_raw(), ids, count, event) })
    }

    /// See `IAudioProcessingObjectNotifications::GetApoNotificationRegistrationInfo`;
    /// `None` when the effect does not have it.
    ///
    /// # Safety
    /// The arguments are as the audio engine passed them to the APO.
    pub unsafe fn get_notification_registration(
        &self,
        descriptors: *mut *mut APO_NOTIFICATION_DESCRIPTOR,
        count: *mut u32,
    ) -> Option<HRESULT> {
        let n = self.notifications.as_ref()?;
        // SAFETY: forwarded as received.
        Some(unsafe { (n.vtable().GetApoNotificationRegistrationInfo)(n.as_raw(), descriptors, count) })
    }

    /// See `IAudioProcessingObjectNotifications::HandleNotification`.
    ///
    /// # Safety
    /// As received from the audio engine.
    pub unsafe fn handle_notification(&self, notification: *const APO_NOTIFICATION) {
        if let Some(n) = &self.notifications {
            // SAFETY: forwarded as received.
            unsafe { (n.vtable().HandleNotification)(n.as_raw(), notification) }
        }
    }
}
