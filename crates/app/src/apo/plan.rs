//! Where the APO goes on an output device, and how that is undone.
//!
//! Windows reads which effects to load for an output device from the
//! registry, in the device's `FxProperties` key: one value per place in the
//! chain, holding an effect's class id (or, from Windows 11 on, a list of
//! them). This decides, from the values a device has, which value to change
//! and how, so that:
//!
//! * Sounds Good's processing sees the mix of what programs play, in the
//!   place Windows has for an effect after the mix (the "mode effect": all
//!   ordinary playback is in one mode), before the device's final effect
//!   (which may protect its speakers, so must stay last, and which not every
//!   device loads);
//! * nothing the device had is lost: an effect whose place the APO takes is
//!   loaded by the APO and run right after it ("hosted");
//! * every change can be undone exactly.
//!
//! Pure logic on plain values, so that it is tested on every system.

use sounds_good_link::{parse_guid, APO_CLSID};

/// A registry value as stored: its type and raw bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegValue {
    pub kind: u32,
    pub data: Vec<u8>,
}

pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;

impl RegValue {
    pub fn text(s: &str) -> Self {
        Self {
            kind: REG_SZ,
            data: utf16_bytes(s.encode_utf16().chain([0])),
        }
    }

    pub fn list(items: &[String]) -> Self {
        let units = items
            .iter()
            .flat_map(|s| s.encode_utf16().chain([0]))
            .chain([0])
            .collect::<Vec<_>>();
        Self {
            kind: REG_MULTI_SZ,
            data: utf16_bytes(units),
        }
    }

    pub fn dword(v: u32) -> Self {
        Self {
            kind: REG_DWORD,
            data: v.to_le_bytes().to_vec(),
        }
    }

    fn units(&self) -> Vec<u16> {
        self.data
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    /// A string value's text.
    pub fn as_text(&self) -> Option<String> {
        if self.kind != REG_SZ && self.kind != REG_EXPAND_SZ {
            return None;
        }
        let units = self.units();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }

    /// A list value's items; a string value counts as a list of one.
    pub fn as_list(&self) -> Option<Vec<String>> {
        if self.kind != REG_MULTI_SZ {
            return self.as_text().map(|t| vec![t]);
        }
        Some(
            self.units()
                .split(|&u| u == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect(),
        )
    }

    pub fn as_dword(&self) -> Option<u32> {
        (self.kind == REG_DWORD && self.data.len() >= 4)
            .then(|| u32::from_le_bytes([self.data[0], self.data[1], self.data[2], self.data[3]]))
    }

    /// Whether it names the effect `clsid`.
    pub fn names(&self, clsid: u128) -> bool {
        self.as_list()
            .is_some_and(|items| items.iter().any(|i| parse_guid(i) == Some(clsid)))
    }

    /// The same value without `clsid`; `None` when nothing would be left.
    pub fn without(&self, clsid: u128) -> Option<RegValue> {
        let items = self.as_list()?;
        let kept: Vec<String> = items.into_iter().filter(|i| parse_guid(i) != Some(clsid)).collect();
        match (self.kind, kept.is_empty()) {
            (_, true) => None,
            (REG_MULTI_SZ, false) => Some(RegValue::list(&kept)),
            _ => Some(RegValue::text(&kept[0])),
        }
    }
}

fn utf16_bytes(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    units.into_iter().flat_map(u16::to_le_bytes).collect()
}

/// Names of the values in `FxProperties` (`PKEY_FX_…`, `PKEY_CompositeFX_…`).
pub mod fx {
    pub const PRE_MIX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},1";
    pub const POST_MIX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},2";
    pub const STREAM: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5";
    pub const MODE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6";
    pub const ENDPOINT: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
    pub const OFFLOAD_STREAM: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},11";
    pub const OFFLOAD_MODE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},12";
    pub const COMPOSITE_STREAM: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},13";
    pub const COMPOSITE_MODE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14";
    pub const COMPOSITE_ENDPOINT: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15";
    pub const COMPOSITE_OFFLOAD_STREAM: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},19";
    pub const COMPOSITE_OFFLOAD_MODE: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},20";

    /// Every value that loads effects for playback.
    pub const EFFECTS: [&str; 12] = [
        PRE_MIX,
        POST_MIX,
        STREAM,
        MODE,
        ENDPOINT,
        OFFLOAD_STREAM,
        OFFLOAD_MODE,
        COMPOSITE_STREAM,
        COMPOSITE_MODE,
        COMPOSITE_ENDPOINT,
        COMPOSITE_OFFLOAD_STREAM,
        COMPOSITE_OFFLOAD_MODE,
    ];

    /// The values of the effects model from Windows 8.1 on. Where any is
    /// there, the two older ones (pre-mix, post-mix) are ignored.
    pub const NEW_MODEL: [&str; 6] = [
        STREAM,
        MODE,
        ENDPOINT,
        COMPOSITE_STREAM,
        COMPOSITE_MODE,
        COMPOSITE_ENDPOINT,
    ];

    /// The values that hold a list (Windows 11 on). Where any is there,
    /// Windows reads the lists.
    pub const COMPOSITE: [&str; 5] = [
        COMPOSITE_STREAM,
        COMPOSITE_MODE,
        COMPOSITE_ENDPOINT,
        COMPOSITE_OFFLOAD_STREAM,
        COMPOSITE_OFFLOAD_MODE,
    ];

    /// `PKEY_MFX_ProcessingModes_Supported_For_Streaming`: the processing
    /// modes the mode effects process sound in, a list. Microsoft's
    /// documentation has effects without it registered only to be asked
    /// about themselves ("discovery"), never to process.
    pub const MODE_STREAMING: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},6";

    /// `AUDIO_SIGNALPROCESSINGMODE_DEFAULT`, the mode ordinary playback
    /// is in.
    pub const DEFAULT_MODE: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";
}

/// `PKEY_AudioEndpoint_Disable_SysFx`: 1 when "Audio enhancements" are
/// switched off for the device, which keeps every effect from loading. Seen
/// in `FxProperties` and in `Properties`.
pub const DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";

/// Which key of the device a value is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Store {
    /// `…\Render\{id}\FxProperties`
    Fx,
    /// `…\Render\{id}\Properties`
    Properties,
}

impl Store {
    pub const ALL: [Store; 2] = [Store::Fx, Store::Properties];

    /// The key's name under the device's key.
    pub fn key(self) -> &'static str {
        match self {
            Store::Fx => "FxProperties",
            Store::Properties => "Properties",
        }
    }
}

/// The values of a device that matter here, by store; names in lower case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub fx: std::collections::BTreeMap<String, RegValue>,
    pub properties: std::collections::BTreeMap<String, RegValue>,
}

impl Device {
    pub fn get(&self, store: Store, name: &str) -> Option<&RegValue> {
        let map = match store {
            Store::Fx => &self.fx,
            Store::Properties => &self.properties,
        };
        map.get(&name.to_lowercase())
    }

    pub fn set(&mut self, store: Store, name: &str, value: Option<RegValue>) {
        let map = match store {
            Store::Fx => &mut self.fx,
            Store::Properties => &mut self.properties,
        };
        match value {
            Some(v) => map.insert(name.to_lowercase(), v),
            None => map.remove(&name.to_lowercase()),
        };
    }

    fn has(&self, name: &str) -> bool {
        self.get(Store::Fx, name).is_some()
    }

    /// Whether "Audio enhancements" are off for the device.
    pub fn enhancements_off(&self) -> bool {
        Store::ALL.iter().any(|&s| {
            self.get(s, DISABLE_SYSFX)
                .and_then(RegValue::as_dword)
                .is_some_and(|v| v != 0)
        })
    }

    /// Where the APO is, if it is set up here.
    pub fn placement(&self) -> Option<Placement> {
        let ours = |name| self.get(Store::Fx, name).is_some_and(|v| v.names(APO_CLSID));
        if ours(fx::COMPOSITE_MODE) {
            Some(Placement::CompositeMode)
        } else if ours(fx::MODE) {
            Some(Placement::Mode)
        } else if ours(fx::POST_MIX) {
            Some(Placement::PostMix)
        } else {
            None
        }
    }
}

/// Where the APO goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// At the front of the device's list of mode effects (Windows 11).
    CompositeMode,
    /// In the place of the device's mode effect, which it then hosts.
    Mode,
    /// In the place of the device's effect after the mix, in the effects
    /// model older than Windows 8.1, which it then hosts.
    PostMix,
}

impl Placement {
    /// The name stored in the registry, and shown.
    pub fn name(self) -> &'static str {
        match self {
            Placement::CompositeMode => "mode-list",
            Placement::Mode => "mode",
            Placement::PostMix => "post-mix",
        }
    }
}

/// One value changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub store: Store,
    pub name: String,
    /// What it was; `None` when there was no such value.
    pub before: Option<RegValue>,
    /// What it becomes; `None` to delete it.
    pub after: Option<RegValue>,
}

/// What to do on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub placement: Placement,
    /// The effect the APO took the place of, to run after it.
    pub hosted: Option<u128>,
    /// It was set up here already: only `changes` (if any) are new.
    pub already: bool,
    pub changes: Vec<Change>,
}

/// Plans setting the APO up on `device`. `composite` says whether Windows
/// reads the lists of effects (Windows 11 on).
pub fn plan(device: &Device, composite: bool) -> Plan {
    let ours = RegValue::text(&sounds_good_link::format_guid(APO_CLSID));
    let mut changes = Vec::new();
    let mut change = |store, name: &str, after: Option<RegValue>| {
        let before = device.get(store, name).cloned();
        if before != after {
            changes.push(Change {
                store,
                name: name.to_string(),
                before,
                after,
            });
        }
    };

    // Effects only load with "Audio enhancements" on.
    let enhancements_off = device.enhancements_off();
    for store in Store::ALL {
        if device
            .get(store, DISABLE_SYSFX)
            .and_then(RegValue::as_dword)
            .is_some_and(|v| v != 0)
        {
            change(store, DISABLE_SYSFX, Some(RegValue::dword(0)));
        }
    }

    let already = device.placement();
    let (placement, hosted) = if let Some(placement) = already {
        (placement, None)
    } else if enhancements_off {
        // The device's own effects were switched off, and switching the
        // enhancements on for the APO would bring them back: they are taken
        // out (to be put back on removal), and the APO runs alone.
        for name in fx::EFFECTS {
            if name != fx::MODE {
                change(Store::Fx, name, None);
            }
        }
        change(Store::Fx, fx::MODE, Some(ours));
        (Placement::Mode, None)
    } else if composite && fx::COMPOSITE.iter().any(|n| device.has(n)) {
        // Windows reads the lists: the APO goes first in that of the mode
        // effects (made if the device has none), the device's own after it.
        let mut items = vec![sounds_good_link::format_guid(APO_CLSID)];
        items.extend(
            device
                .get(Store::Fx, fx::COMPOSITE_MODE)
                .and_then(RegValue::as_list)
                .unwrap_or_default(),
        );
        change(Store::Fx, fx::COMPOSITE_MODE, Some(RegValue::list(&items)));
        (Placement::CompositeMode, None)
    } else if !fx::NEW_MODEL.iter().any(|n| device.has(n)) && (device.has(fx::PRE_MIX) || device.has(fx::POST_MIX)) {
        // The older model. A value of the newer one would make Windows
        // ignore the device's pre-mix effect, so the APO takes the post-mix
        // place.
        let hosted = hosted_in(device, fx::POST_MIX);
        change(Store::Fx, fx::POST_MIX, Some(ours));
        (Placement::PostMix, hosted)
    } else {
        let hosted = hosted_in(device, fx::MODE);
        change(Store::Fx, fx::MODE, Some(ours));
        (Placement::Mode, hosted)
    };

    // A mode effect must be registered to process, in the mode ordinary
    // playback is in. A device whose mode effects were only there to be
    // asked about has them process too, then (a hosted one through the
    // APO, which goes on without it if it cannot).
    if placement != Placement::PostMix && !device.has(fx::MODE_STREAMING) {
        change(
            Store::Fx,
            fx::MODE_STREAMING,
            Some(RegValue::list(&[fx::DEFAULT_MODE.to_string()])),
        );
    }
    Plan {
        placement,
        hosted,
        already: already.is_some(),
        changes,
    }
}

fn hosted_in(device: &Device, name: &str) -> Option<u128> {
    device
        .get(Store::Fx, name)
        .and_then(RegValue::as_text)
        .and_then(|t| parse_guid(&t))
        .filter(|&id| id != APO_CLSID)
}

/// What to do with a value on removal, given what it is now and what was
/// changed: `Some(value)` sets it (`Some(None)` deletes it), `None` leaves
/// it as it is.
///
/// A value still as the APO left it gets its old contents back. One that
/// changed since (a driver update rewrote the device's effects) is left
/// alone, but without the APO in it.
pub fn undo(now: Option<&RegValue>, change: &Change) -> Option<Option<RegValue>> {
    if now == change.after.as_ref() {
        return Some(change.before.clone());
    }
    cleaned(now)
}

/// The value without the APO in it, if it names it: `Some(None)` to delete.
pub fn cleaned(now: Option<&RegValue>) -> Option<Option<RegValue>> {
    let now = now?;
    now.names(APO_CLSID).then(|| now.without(APO_CLSID))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sounds_good_link::format_guid;

    const REALTEK_EFX: u128 = 0x00000000_1111_2222_3333_444455556666;
    const REALTEK_MFX: u128 = 0x00000000_1111_2222_3333_444455557777;
    const SPEAKER_GUARD: u128 = 0x00000000_aaaa_bbbb_cccc_ddddeeeeffff;

    fn guid(id: u128) -> RegValue {
        RegValue::text(&format_guid(id).to_lowercase())
    }

    fn device(fx: &[(&str, RegValue)]) -> Device {
        let mut d = Device::default();
        for (name, value) in fx {
            d.set(Store::Fx, name, Some(value.clone()));
        }
        d
    }

    /// The device after the plan is carried out.
    fn apply(mut d: Device, plan: &Plan) -> Device {
        for c in &plan.changes {
            assert_eq!(d.get(c.store, &c.name), c.before.as_ref());
            d.set(c.store, &c.name, c.after.clone());
        }
        d
    }

    /// The device after removal.
    fn remove(mut d: Device, plan: &Plan) -> Device {
        for c in &plan.changes {
            if let Some(v) = undo(d.get(c.store, &c.name), c) {
                d.set(c.store, &c.name, v);
            }
        }
        d
    }

    fn ours() -> RegValue {
        RegValue::text(&format_guid(APO_CLSID))
    }

    #[test]
    fn values_read_back_as_written() {
        let text = RegValue::text("{abc}");
        assert_eq!(text.as_text().as_deref(), Some("{abc}"));
        assert_eq!(text.as_list(), Some(vec!["{abc}".to_string()]));
        assert_eq!(text.as_dword(), None);
        let items = vec!["a".to_string(), "bc".to_string()];
        let list = RegValue::list(&items);
        assert_eq!(list.as_list(), Some(items));
        assert_eq!(list.as_text(), None);
        assert_eq!(RegValue::list(&[]).as_list(), Some(vec![]));
        assert_eq!(RegValue::dword(7).as_dword(), Some(7));
        assert_eq!(RegValue::text("x").as_list(), Some(vec!["x".to_string()]));
    }

    #[test]
    fn the_apo_is_found_and_taken_out_of_values() {
        let list = RegValue::list(&[format_guid(APO_CLSID).to_lowercase(), format_guid(SPEAKER_GUARD)]);
        assert!(list.names(APO_CLSID));
        assert_eq!(
            list.without(APO_CLSID),
            Some(RegValue::list(&[format_guid(SPEAKER_GUARD)]))
        );
        assert!(!guid(SPEAKER_GUARD).names(APO_CLSID));
        assert_eq!(ours().without(APO_CLSID), None);
        assert_eq!(cleaned(Some(&guid(SPEAKER_GUARD))), None);
        assert_eq!(cleaned(Some(&ours())), Some(None));
        assert_eq!(cleaned(None), None);
    }

    fn default_mode() -> RegValue {
        RegValue::list(&[fx::DEFAULT_MODE.to_string()])
    }

    #[test]
    fn a_device_without_effects_gets_it_after_the_mix() {
        let d = Device::default();
        let plan = plan(&d, true);
        assert_eq!(plan.placement, Placement::Mode);
        assert_eq!(plan.hosted, None);
        assert!(!plan.already);
        let after = apply(d.clone(), &plan);
        assert_eq!(after.get(Store::Fx, fx::MODE), Some(&ours()));
        assert_eq!(after.placement(), Some(Placement::Mode));
        // Registered to process, in the default mode.
        assert_eq!(after.get(Store::Fx, fx::MODE_STREAMING), Some(&default_mode()));
        assert_eq!(remove(after, &plan), d);
    }

    #[test]
    fn the_modes_a_device_lists_are_kept() {
        let modes = RegValue::list(&[
            fx::DEFAULT_MODE.to_string(),
            "{9e90ea20-b493-4fd1-a1a8-7e1361a956cf}".into(),
        ]);
        let d = device(&[(fx::MODE, guid(REALTEK_MFX)), (fx::MODE_STREAMING, modes.clone())]);
        let p = plan(&d, true);
        assert_eq!(p.changes.len(), 1);
        assert_eq!(apply(d, &p).get(Store::Fx, fx::MODE_STREAMING), Some(&modes));

        // After the mix in the older model there are no modes.
        let d = device(&[(fx::POST_MIX, guid(REALTEK_MFX))]);
        let after = apply(d.clone(), &plan(&d, true));
        assert_eq!(after.get(Store::Fx, fx::MODE_STREAMING), None);
    }

    #[test]
    fn a_devices_mode_effect_is_hosted_and_its_final_effect_stays_last() {
        let d = device(&[
            (fx::STREAM, guid(REALTEK_MFX)),
            (fx::MODE, guid(REALTEK_MFX)),
            (fx::ENDPOINT, guid(SPEAKER_GUARD)),
            (fx::MODE_STREAMING, default_mode()),
        ]);
        for composite in [false, true] {
            let plan = plan(&d, composite);
            assert_eq!(plan.placement, Placement::Mode);
            assert_eq!(plan.hosted, Some(REALTEK_MFX));
            assert_eq!(plan.changes.len(), 1);
            let after = apply(d.clone(), &plan);
            // Its other effects are untouched.
            assert_eq!(after.get(Store::Fx, fx::STREAM), Some(&guid(REALTEK_MFX)));
            assert_eq!(after.get(Store::Fx, fx::ENDPOINT), Some(&guid(SPEAKER_GUARD)));
            assert_eq!(remove(after, &plan), d);
        }
    }

    #[test]
    fn windows_11_lists_get_it_first() {
        let d = device(&[
            (fx::COMPOSITE_MODE, RegValue::list(&[format_guid(REALTEK_MFX)])),
            (fx::COMPOSITE_ENDPOINT, RegValue::list(&[format_guid(SPEAKER_GUARD)])),
            (fx::MODE, guid(REALTEK_MFX)),
            (fx::MODE_STREAMING, default_mode()),
        ]);
        let p = plan(&d, true);
        assert_eq!(p.placement, Placement::CompositeMode);
        assert_eq!(p.hosted, None);
        let after = apply(d.clone(), &p);
        let items = after.get(Store::Fx, fx::COMPOSITE_MODE).unwrap().as_list().unwrap();
        assert_eq!(items, vec![format_guid(APO_CLSID), format_guid(REALTEK_MFX)]);
        assert_eq!(after.get(Store::Fx, fx::MODE), Some(&guid(REALTEK_MFX)));
        assert_eq!(after.placement(), Some(Placement::CompositeMode));
        assert_eq!(remove(after, &p), d);

        // Windows 10 does not read the lists: the single value it is.
        let p = plan(&d, false);
        assert_eq!(p.placement, Placement::Mode);
        assert_eq!(p.hosted, Some(REALTEK_MFX));

        // Lists of other effects only: a list of mode effects is made, as
        // Windows would not read the single value beside them.
        let d = device(&[(fx::COMPOSITE_ENDPOINT, RegValue::list(&[format_guid(SPEAKER_GUARD)]))]);
        let p = plan(&d, true);
        assert_eq!(p.placement, Placement::CompositeMode);
        let after = apply(d.clone(), &p);
        assert_eq!(
            after.get(Store::Fx, fx::COMPOSITE_MODE).and_then(RegValue::as_list),
            Some(vec![format_guid(APO_CLSID)])
        );
        assert_eq!(after.get(Store::Fx, fx::MODE_STREAMING), Some(&default_mode()));
        assert_eq!(remove(after, &p), d);
    }

    #[test]
    fn the_older_model_gets_it_after_the_mix() {
        let d = device(&[(fx::PRE_MIX, guid(REALTEK_MFX)), (fx::POST_MIX, guid(REALTEK_EFX))]);
        let p = plan(&d, true);
        assert_eq!(p.placement, Placement::PostMix);
        assert_eq!(p.hosted, Some(REALTEK_EFX));
        let after = apply(d.clone(), &p);
        assert_eq!(after.get(Store::Fx, fx::PRE_MIX), Some(&guid(REALTEK_MFX)));
        assert_eq!(
            after.get(Store::Fx, fx::MODE),
            None,
            "would switch the pre-mix effect off"
        );
        assert_eq!(remove(after, &p), d);

        let d = device(&[(fx::PRE_MIX, guid(REALTEK_MFX))]);
        let p = plan(&d, true);
        assert_eq!((p.placement, p.hosted), (Placement::PostMix, None));
    }

    #[test]
    fn enhancements_are_switched_on_and_the_devices_own_stay_off() {
        let mut d = device(&[(fx::MODE, guid(REALTEK_MFX)), (fx::ENDPOINT, guid(REALTEK_EFX))]);
        d.set(Store::Fx, DISABLE_SYSFX, Some(RegValue::dword(1)));
        d.set(Store::Properties, DISABLE_SYSFX, Some(RegValue::dword(1)));
        assert!(d.enhancements_off());
        let p = plan(&d, true);
        assert_eq!((p.placement, p.hosted), (Placement::Mode, None));
        let after = apply(d.clone(), &p);
        assert!(!after.enhancements_off());
        assert_eq!(after.get(Store::Fx, fx::ENDPOINT), None);
        assert_eq!(after.get(Store::Fx, fx::MODE), Some(&ours()));
        assert_eq!(remove(after, &p), d);
    }

    #[test]
    fn set_up_already() {
        let d = device(&[(fx::MODE, ours()), (fx::MODE_STREAMING, default_mode())]);
        let p = plan(&d, true);
        assert!(p.already);
        assert!(p.changes.is_empty());
        assert_eq!(p.placement, Placement::Mode);

        // Without its modes (a driver update took them): they come back,
        // nothing else.
        let p = plan(&device(&[(fx::MODE, ours())]), true);
        assert!(p.already);
        assert_eq!(p.changes.len(), 1);
        assert_eq!(p.changes[0].name, fx::MODE_STREAMING);

        // Enhancements switched off since: on again, nothing else.
        let mut d = d;
        d.set(Store::Properties, DISABLE_SYSFX, Some(RegValue::dword(1)));
        let p = plan(&d, true);
        assert!(p.already);
        assert_eq!(p.changes.len(), 1);
        assert_eq!(p.changes[0].store, Store::Properties);

        let list = RegValue::list(&[format_guid(APO_CLSID), format_guid(REALTEK_MFX)]);
        let d = device(&[(fx::COMPOSITE_MODE, list)]);
        assert_eq!(plan(&d, true).placement, Placement::CompositeMode);
        assert_eq!(device(&[(fx::POST_MIX, ours())]).placement(), Some(Placement::PostMix));
    }

    #[test]
    fn a_value_that_is_not_a_class_id_is_kept_but_not_hosted() {
        let d = device(&[(fx::MODE, RegValue::text("not a class id"))]);
        let p = plan(&d, true);
        assert_eq!(p.hosted, None);
        assert_eq!(remove(apply(d.clone(), &p), &p), d);
        // Nor is the APO itself, should it be found where it is not set up.
        assert_eq!(hosted_in(&device(&[(fx::MODE, ours())]), fx::MODE), None);
    }

    #[test]
    fn removal_after_a_driver_update_keeps_the_drivers_values() {
        let d = device(&[(fx::MODE, guid(REALTEK_MFX))]);
        let p = plan(&d, true);
        let mut after = apply(d, &p);
        // The driver was updated and wrote its own values again.
        after.set(Store::Fx, fx::MODE, Some(guid(SPEAKER_GUARD)));
        let removed = remove(after.clone(), &p);
        // Its effect stays; the modes the APO added go.
        let mut expected = after;
        expected.set(Store::Fx, fx::MODE_STREAMING, None);
        assert_eq!(removed, expected);
        // A list it wrote with the APO still in it loses only the APO.
        let c = &p.changes[0];
        let list = RegValue::list(&[format_guid(SPEAKER_GUARD), format_guid(APO_CLSID)]);
        assert_eq!(
            undo(Some(&list), c),
            Some(Some(RegValue::list(&[format_guid(SPEAKER_GUARD)])))
        );
    }

    #[test]
    fn placements_have_distinct_names() {
        let names = [Placement::CompositeMode, Placement::Mode, Placement::PostMix].map(Placement::name);
        assert!(names.iter().enumerate().all(|(i, n)| !names[..i].contains(n)));
    }
}
