//! Setting the APO up on Windows, taking it away again, and telling where
//! it stands.
//!
//! Setting up (as administrator):
//!
//! 1. the DLL is copied to `C:\Program Files\Sounds Good`, and registered
//!    as a COM class and as an audio processing object;
//! 2. `C:\ProgramData\Sounds Good` is made, where the window and the audio
//!    engine share `link.bin`, writable by both;
//! 3. on each output device, the registry values that say which effects to
//!    load are changed as [`plan`] says, after what is changed was recorded
//!    under `HKLM\SOFTWARE\Sounds Good\Apo\Endpoints`, for removal to put
//!    back;
//! 4. Windows' audio services are restarted around the changes, so that
//!    they are read at once;
//! 5. the program is copied next to the DLL and listed in Settings › Apps ›
//!    Installed apps, whose *Uninstall* runs it to take everything away
//!    again ([`UNINSTALL_ARGS`]), even after the folder the program was
//!    unpacked into is gone.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_CANCELLED, ERROR_NOT_ALL_ASSIGNED, HANDLE, HLOCAL, HWND, LUID,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetSecurityDescriptorDacl, GetTokenInformation, LookupPrivilegeValueW, TokenElevation, ACL,
    DACL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SE_BACKUP_NAME, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES,
    TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, EnumDependentServicesW, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, ENUM_SERVICE_STATUSW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_ACTIVE, SERVICE_CONTROL_STOP,
    SERVICE_ENUMERATE_DEPENDENTS, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
    SERVICE_STOPPED,
};
use windows::Win32::System::SystemInformation::{
    GetTickCount64, IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_UNKNOWN,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, IsWow64Process2, OpenProcessToken, WaitForSingleObject, INFINITE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, SHGetKnownFolderPath, ShellExecuteExW, ShellExecuteW, KNOWN_FOLDER_FLAG, SEE_MASK_NOASYNC,
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, SW_HIDE, SW_SHOWNORMAL,
};

use sounds_good_link::file::{data_dir, link_path, Mapping};
use sounds_good_link::{
    apo_version, endpoint_key, flags, format_guid, parse_guid, Region, SlotState, APO_CLSID, APO_COPYRIGHT, APO_NAME,
    ENDPOINTS_KEY, HOSTED_VALUE, LAYOUT_VERSION, REGISTRY_KEY,
};

use super::plan::{self, fx, Change, Placement, Plan, RegValue, Store};
use super::registry::Key;
use super::state::{DeviceStatus, Endpoint, Installed, Status};
use crate::backend::looks_virtual;

/// The DLL's file name, next to the program and once installed.
pub const DLL_NAME: &str = "sounds_good_apo.dll";

/// The program's file name once installed, next to the DLL.
const EXE_NAME: &str = "sounds-good.exe";

/// Where Settings › Apps › Installed apps finds the program.
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Sounds Good";

/// The installed program's arguments that take Sounds Good off the computer
/// (`sounds-good uninstall`), and those that do it without a word.
pub const UNINSTALL_ARGS: &str = "uninstall";
const QUIET_UNINSTALL_ARGS: &str = "uninstall --quiet";

const RENDER_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";

/// `IAudioProcessingObject`, the interface the APO is registered with.
const IID_AUDIO_PROCESSING_OBJECT: u128 = 0xfd7f2b29_24d0_4b5c_b177_592c39f9ca10;

fn clsid_key() -> String {
    format!(r"SOFTWARE\Classes\CLSID\{}", format_guid(APO_CLSID))
}

fn apo_key() -> String {
    format!(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{}",
        format_guid(APO_CLSID)
    )
}

fn record_key(endpoint_id: &str) -> String {
    format!(r"{REGISTRY_KEY}\{ENDPOINTS_KEY}\{endpoint_id}")
}

/// The registry key of the output device with this endpoint id
/// (`{0.0.0.00000000}.{guid}`).
fn device_key(endpoint_id: &str) -> Option<String> {
    let (flow, guid) = endpoint_id.rsplit_once('.')?;
    (flow == "{0.0.0.00000000}" && parse_guid(guid).is_some()).then(|| format!(r"{RENDER_KEY}\{guid}"))
}

// What is set up.

/// Reads where the APO stands. Needs no administrator rights.
pub fn status() -> Result<Status> {
    let installed = installed()?;
    let mut devices = Vec::new();
    for endpoint in endpoints()? {
        devices.push(device_status(endpoint)?);
    }
    devices.sort_by_key(|d| !d.endpoint.is_default);
    Ok(Status { installed, devices })
}

/// The installed component, if any.
pub fn installed() -> Result<Option<Installed>> {
    let Some(ours) = Key::open(REGISTRY_KEY)? else {
        return Ok(None);
    };
    let Some(dll) = ours.get_text("Dll")? else {
        return Ok(None);
    };
    let dll = PathBuf::from(dll);
    Ok(Some(Installed {
        version: ours.get_text("Version")?.unwrap_or_default(),
        link_version: ours.get("LinkVersion")?.and_then(|v| v.as_dword()).unwrap_or(0),
        dll_present: dll.is_file(),
        dll,
    }))
}

fn device_status(endpoint: Endpoint) -> Result<DeviceStatus> {
    let device = read_device(&endpoint.id)?;
    let record = Key::open(&record_key(&endpoint.id))?;
    let hosted = match &record {
        Some(key) => key.get_text(HOSTED_VALUE)?.and_then(|t| parse_guid(&t)),
        None => None,
    };
    Ok(DeviceStatus {
        placement: device.placement(),
        recorded: record.is_some(),
        hosted,
        enhancements_off: device.enhancements_off(),
        endpoint,
    })
}

/// The values of a device that the plan looks at.
fn read_device(endpoint_id: &str) -> Result<plan::Device> {
    let base = device_key(endpoint_id).with_context(|| format!("not an output device: {endpoint_id}"))?;
    let mut device = plan::Device::default();
    if let Some(key) = Key::open(&format!(r"{base}\FxProperties"))? {
        for (name, value) in key.values()? {
            device.set(Store::Fx, &name, Some(value));
        }
    }
    if let Some(key) = Key::open(&format!(r"{base}\Properties"))? {
        device.set(Store::Properties, plan::DISABLE_SYSFX, key.get(plan::DISABLE_SYSFX)?);
    }
    Ok(device)
}

/// The output devices that exist (plugged in or not), from Windows.
pub fn endpoints() -> Result<Vec<Endpoint>> {
    crate::backend::volume::init_com();
    // SAFETY: COM is initialised on this thread; every interface is used on
    // this thread and released when dropped; strings are freed as
    // documented, after they were copied.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("asking Windows for its devices")?;
        let default = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| endpoint_id(&d));
        let list = devices
            .EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0))
            .context("listing the output devices")?;
        let mut out = Vec::new();
        for i in 0..list.GetCount()? {
            let device = list.Item(i)?;
            let Some(id) = endpoint_id(&device) else { continue };
            let name = friendly_name(&device).unwrap_or_else(|| id.clone());
            out.push(Endpoint {
                is_default: default.as_deref() == Some(id.as_str()),
                active: device.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE),
                name,
                id,
            });
        }
        Ok(out)
    }
}

/// The device Windows plays on by default, if there is one.
pub fn default_endpoint() -> Option<Endpoint> {
    crate::backend::volume::init_com();
    // SAFETY: as in `endpoints`.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let id = endpoint_id(&device)?;
        Some(Endpoint {
            name: friendly_name(&device).unwrap_or_else(|| id.clone()),
            active: true,
            is_default: true,
            id,
        })
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: as in `endpoints`.
    unsafe {
        let value = device
            .OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
            .ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let text = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        text
    }
}

/// Opens Windows' sound settings, where the output device is chosen.
pub fn open_sound_settings() {
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let target: Vec<u16> = "ms-settings:sound".encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn endpoint_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: as in `endpoints`.
    unsafe {
        let p: PWSTR = device.GetId().ok()?;
        let id = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        id
    }
}

/// The devices to set up when none are named: every output device but
/// those that exist to pass sound between programs (a cable).
pub fn default_selection(endpoints: &[Endpoint]) -> Vec<&Endpoint> {
    endpoints.iter().filter(|e| !looks_virtual(&e.name)).collect()
}

/// What the APO on a device last said through the shared file, and when.
#[derive(Clone, Copy, Debug)]
pub struct Activity {
    pub state: SlotState,
    /// Milliseconds since it last said anything.
    pub age_ms: u64,
}

impl Activity {
    /// Whether the device plays now (sound, or silence between sounds).
    pub fn is_playing(&self) -> bool {
        self.age_ms < PLAYING_WITHIN_MS
    }

    /// Whether what it plays is processed, rather than passed through (as
    /// it is while no window runs, or the processing is switched off).
    pub fn is_processing(&self) -> bool {
        self.is_playing() && self.state.flags & flags::PROCESSING != 0
    }
}

/// How recent the last report must be for the device to count as playing:
/// the APO reports on every block (10 ms) while the device plays, which
/// Windows keeps doing for a while after the last sound.
const PLAYING_WITHIN_MS: u64 = 2_000;

/// Milliseconds since Windows started, the clock of the shared file.
pub fn tick() -> u64 {
    // SAFETY: no preconditions.
    unsafe { GetTickCount64() }
}

/// What the APO on this device last said, if it said anything since
/// Windows started.
pub fn activity(region: &Region, endpoint_id: &str, now_ms: u64) -> Option<Activity> {
    let state = region.find(endpoint_key(endpoint_id))?.read();
    (state.updated_ms <= now_ms).then(|| Activity {
        age_ms: now_ms - state.updated_ms,
        state,
    })
}

/// Where the APO stands, in words, with what it last said on each device:
/// for `sounds-good apo status` and the diagnostics.
pub fn report() -> String {
    let mut text = match status() {
        Ok(status) => {
            let mapping = link_path().ok().and_then(|path| Mapping::open(&path, false).ok());
            status_text(&status, mapping.as_ref().and_then(|m| m.region()))
        }
        Err(e) => format!("Could not read where it stands: {e:#}\n"),
    };
    let listed = Key::open(UNINSTALL_KEY)
        .ok()
        .flatten()
        .and_then(|key| key.get_text("UninstallString").ok().flatten());
    match listed {
        Some(command) => text.push_str(&format!("In Settings › Apps › Installed apps, removed by: {command}\n")),
        None => text.push_str("Not in Settings › Apps › Installed apps\n"),
    }
    if let Some(problem) = architecture_problem() {
        text.push_str(&format!("Not available here: {problem}\n"));
    }
    text.push_str(&format!("Windows build {}\n", windows_build()));
    text
}

/// Where the APO stands, in words, with what it last said on each device
/// if the shared file is given.
pub fn status_text(status: &Status, region: Option<&Region>) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let _ = match &status.installed {
        None => writeln!(out, "Audio engine component: not installed"),
        Some(i) => writeln!(
            out,
            "Audio engine component: installed by version {}{}, {}{}",
            i.version,
            if i.is_current() {
                ""
            } else {
                " (not this one: set up again)"
            },
            i.dll.display(),
            if i.dll_present { "" } else { " (missing)" },
        ),
    };
    let now = tick();
    for d in &status.devices {
        let _ = writeln!(
            out,
            "{} {}{}",
            if d.endpoint.is_default { "*" } else { "-" },
            d.endpoint.name,
            if d.endpoint.active { "" } else { " (unplugged)" },
        );
        let _ = writeln!(out, "    id         {}", d.endpoint.id);
        let setup = match (d.placement, d.problem()) {
            (_, Some(problem)) => problem,
            (Some(p), None) => format!("set up ({})", p.name()),
            (None, None) => unreachable!("a device without the APO has a problem"),
        };
        let _ = writeln!(out, "    setup      {setup}");
        if let Some(h) = d.hosted {
            let _ = writeln!(out, "    runs after the device's own effect {}", format_guid(h));
        }
        if d.placement.is_none() {
            continue;
        }
        let Some(region) = region else { continue };
        let line = match activity(region, &d.endpoint.id, now) {
            None => "has not played since it was set up, or since Windows started".to_string(),
            Some(a) => activity_text(&a),
        };
        let _ = writeln!(out, "    engine     {line}");
    }
    if status.devices.is_empty() {
        out.push_str("No output devices.\n");
    }
    out
}

fn activity_text(a: &Activity) -> String {
    let s = &a.state;
    let mut parts = Vec::new();
    if a.is_processing() {
        parts.push("playing, processed".to_string());
    } else if a.is_playing() {
        parts.push("playing, passed through unprocessed (no window runs, or it is switched off)".to_string());
    } else {
        parts.push(format!("idle, last played {} s ago", a.age_ms / 1000));
    }
    if s.sample_rate > 0 {
        parts.push(format!("{} Hz, {} channels", s.sample_rate, s.channels));
        let ms =
            f64::from(s.latency_frames) * 1000.0 / f64::from(s.sample_rate) + f64::from(s.hosted_latency_us) / 1000.0;
        parts.push(format!("{ms:.1} ms delay"));
    }
    for (flag, text) in [
        (flags::HOSTING, "the device's own effect runs after it"),
        (flags::HOSTED_FAILED, "the device's own effect did not load"),
        (
            flags::FORMAT_UNSUPPORTED,
            "this sound format is passed through unprocessed",
        ),
        (flags::FAILED, "the processing failed and is passed through"),
    ] {
        if s.flags & flag != 0 {
            parts.push(text.to_string());
        }
    }
    parts.join("; ")
}

// Setting up and removing.

/// What setting up does on a device, in words.
fn describe(plan: &Plan, was_off: bool) -> String {
    let hosted = plan
        .hosted
        .map(|h| {
            format!(
                ", in the place of the device's own effect {}, which runs right after it",
                format_guid(h)
            )
        })
        .unwrap_or_default();
    let place = match plan.placement {
        Placement::CompositeMode => "after the mix, first among the device's effects there".to_string(),
        Placement::Mode => format!("after the mix{hosted}"),
        Placement::PostMix => format!("after the mix (older driver){hosted}"),
    };
    let mut text = if plan.already {
        "already set up".to_string()
    } else {
        format!("set up {place}")
    };
    match (was_off, plan.already) {
        (false, _) => {}
        (true, false) => text
            .push_str("; its audio enhancements were off: switched on for Sounds Good, while its own effects stay off"),
        (true, true) => text.push_str("; its audio enhancements were off: switched on again"),
    }
    text
}

/// Sets the APO up on the devices with these endpoint ids, or on the
/// usual ones ([`default_selection`]) when none are given. Returns what
/// was done, in words.
pub fn install(devices: &[String]) -> Result<String> {
    if let Some(problem) = architecture_problem() {
        bail!(problem);
    }
    ensure_elevated()?;
    let source = dll_source()?;
    let endpoints = endpoints()?;
    let chosen: Vec<&Endpoint> = if devices.is_empty() {
        default_selection(&endpoints)
    } else {
        devices
            .iter()
            .map(|id| {
                endpoints
                    .iter()
                    .find(|e| e.id.eq_ignore_ascii_case(id))
                    .with_context(|| format!("no output device with the id {id}"))
            })
            .collect::<Result<_>>()?
    };
    let composite = windows_build() >= 22_000;
    let mut plans = Vec::new();
    for endpoint in chosen {
        let device = read_device(&endpoint.id)?;
        plans.push((endpoint, plan::plan(&device, composite), device.enhancements_off()));
    }

    let target = installed_dll_path()?;
    let fresh_dll = !same_file_contents(&source, &target);
    let registered = installed()?.is_some_and(|i| i.is_current() && i.dll == target);
    let changes = plans.iter().any(|(_, plan, _)| !plan.changes.is_empty());

    enable_privileges()?;
    prepare_data_dir()?;
    let mut report = Vec::new();
    // The audio engine reads which effects to load, and loads the DLL,
    // when it starts.
    let services = if fresh_dll || !registered || changes {
        AudioServices::stop()
    } else {
        AudioServices::untouched()
    };
    let done = (|| -> Result<()> {
        if fresh_dll {
            install_file(&source, &target)?;
            report.push(format!("Installed {}", target.display()));
        }
        register(&target)?;
        for (endpoint, plan, was_off) in &plans {
            apply(endpoint, plan)?;
            report.push(format!("{}: {}", endpoint.name, describe(plan, *was_off)));
        }
        Ok(())
    })();
    report.extend(services.start());
    done?;
    if plans.is_empty() {
        report.push("No output device to set up.".into());
    }
    // The sound goes through it by now: a failure here is worth saying, not
    // undoing the rest for.
    if let Err(e) = list_in_installed_apps(&target) {
        report.push(format!("Could not list it in Settings › Apps: {e:#}"));
    }
    Ok(report.join("\n"))
}

/// Copies this program next to the DLL, and lists it in Settings › Apps ›
/// Installed apps, where *Uninstall* runs that copy.
fn list_in_installed_apps(dll: &Path) -> Result<()> {
    let dir = dll.parent().context("the DLL's folder")?;
    let exe = dir.join(EXE_NAME);
    let this = std::env::current_exe().context("finding this program")?;
    if !same_file_contents(&this, &exe) {
        install_file(&this, &exe)?;
    }
    let size_kb = [dll, exe.as_path()]
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum::<u64>()
        / 1024;
    let key = Key::create(UNINSTALL_KEY)?;
    let program = exe.to_string_lossy();
    key.set_text("DisplayName", APO_NAME)?;
    key.set_text("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    key.set_text("Publisher", "The Sounds Good authors")?;
    key.set_text("Comments", "Evens out the volume of whatever the computer is playing")?;
    key.set_text("URLInfoAbout", env!("CARGO_PKG_REPOSITORY"))?;
    key.set_text("DisplayIcon", &format!("{program},0"))?;
    key.set_text("InstallLocation", &dir.to_string_lossy())?;
    key.set_text("UninstallString", &format!("\"{program}\" {UNINSTALL_ARGS}"))?;
    key.set_text("QuietUninstallString", &format!("\"{program}\" {QUIET_UNINSTALL_ARGS}"))?;
    key.set("NoModify", &RegValue::dword(1))?;
    key.set("NoRepair", &RegValue::dword(1))?;
    key.set(
        "EstimatedSize",
        &RegValue::dword(u32::try_from(size_kb).unwrap_or(u32::MAX)),
    )?;
    Ok(())
}

/// Whether two files exist and hold the same bytes.
fn same_file_contents(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Records, then makes, the changes on one device.
fn apply(endpoint: &Endpoint, plan: &Plan) -> Result<()> {
    let base = device_key(&endpoint.id).context("not an output device")?;
    save_record(endpoint, plan)?;
    for change in &plan.changes {
        let key = Key::create_privileged(&format!(r"{base}\{}", change.store.key()))?;
        key.put(&change.name, change.after.as_ref())?;
    }
    Ok(())
}

/// Keeps what the changes replace, and what they wrote, for removal:
///
/// ```text
/// Endpoints\{id}             Name, Placement, Hosted,
///                            "Changed FxProperties", "Changed Properties"
/// Endpoints\{id}\Before\…    the values as they were (those that were there)
/// Endpoints\{id}\After\…     the values as written (those that are there)
/// ```
///
/// Set up again on the same device, the first record of a value stays: it
/// holds the device's own.
fn save_record(endpoint: &Endpoint, plan: &Plan) -> Result<()> {
    let path = record_key(&endpoint.id);
    if !plan.already {
        Key::delete_tree(&path)?;
    }
    let key = Key::create(&path)?;
    key.set_text("Name", &endpoint.name)?;
    key.set_text("Placement", plan.placement.name())?;
    if !plan.already {
        match plan.hosted {
            Some(h) => key.set_text(HOSTED_VALUE, &format_guid(h))?,
            None => key.delete(HOSTED_VALUE)?,
        }
    }
    for store in Store::ALL {
        let list_name = format!("Changed {}", store.key());
        let mut names = key.get(&list_name)?.and_then(|v| v.as_list()).unwrap_or_default();
        let before = Key::create(&format!(r"{path}\Before\{}", store.key()))?;
        let after = Key::create(&format!(r"{path}\After\{}", store.key()))?;
        for change in plan.changes.iter().filter(|c| c.store == store) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&change.name)) {
                names.push(change.name.clone());
                before.put(&change.name, change.before.as_ref())?;
            }
            after.put(&change.name, change.after.as_ref())?;
        }
        key.set(&list_name, &RegValue::list(&names))?;
    }
    Ok(())
}

/// The changes recorded for a device.
fn load_changes(endpoint_id: &str) -> Result<Vec<Change>> {
    let path = record_key(endpoint_id);
    let Some(key) = Key::open(&path)? else {
        return Ok(Vec::new());
    };
    let mut changes = Vec::new();
    for store in Store::ALL {
        let names = key
            .get(&format!("Changed {}", store.key()))?
            .and_then(|v| v.as_list())
            .unwrap_or_default();
        let before = Key::open(&format!(r"{path}\Before\{}", store.key()))?;
        let after = Key::open(&format!(r"{path}\After\{}", store.key()))?;
        for name in names {
            changes.push(Change {
                store,
                before: match &before {
                    Some(k) => k.get(&name)?,
                    None => None,
                },
                after: match &after {
                    Some(k) => k.get(&name)?,
                    None => None,
                },
                name,
            });
        }
    }
    Ok(changes)
}

/// Takes the APO off the devices with these endpoint ids, or, when none
/// are given, off every device and out of the system altogether.
pub fn uninstall(devices: &[String]) -> Result<String> {
    ensure_elevated()?;
    enable_privileges()?;
    let everything = devices.is_empty();
    let targets: Vec<String> = if everything {
        let mut ids = match Key::open(&format!(r"{REGISTRY_KEY}\{ENDPOINTS_KEY}"))? {
            Some(key) => key.subkeys()?,
            None => Vec::new(),
        };
        // And any device that names the APO without a record of it.
        if let Some(render) = Key::open(RENDER_KEY)? {
            for guid in render.subkeys()? {
                let id = format!("{{0.0.0.00000000}}.{guid}");
                let names_it = read_device(&id).is_ok_and(|d| {
                    fx::EFFECTS
                        .iter()
                        .any(|n| d.get(Store::Fx, n).is_some_and(|v| v.names(APO_CLSID)))
                });
                if names_it && !ids.iter().any(|i| i.eq_ignore_ascii_case(&id)) {
                    ids.push(id);
                }
            }
        }
        ids
    } else {
        devices.to_vec()
    };

    let mut report = Vec::new();
    let services = AudioServices::stop();
    let done = (|| -> Result<()> {
        for id in &targets {
            let name = Key::open(&record_key(id))?
                .and_then(|k| k.get_text("Name").ok().flatten())
                .unwrap_or_else(|| id.clone());
            restore(id)?;
            report.push(format!("{name}: removed"));
        }
        if everything {
            Key::delete_tree(&apo_key())?;
            Key::delete_tree(&clsid_key())?;
            Key::delete_tree(UNINSTALL_KEY)?;
            let dll = installed()?.map(|i| i.dll);
            Key::delete_tree(REGISTRY_KEY)?;
            if let Some(parent) = Key::open(r"SOFTWARE\Sounds Good")? {
                if parent.subkeys()?.is_empty() && parent.values()?.is_empty() {
                    drop(parent);
                    Key::delete_tree(r"SOFTWARE\Sounds Good")?;
                }
            }
            let dir = match &dll {
                Some(dll) => dll.parent().map(Path::to_path_buf),
                None => installed_dll_path()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf)),
            };
            if let Some(dll) = &dll {
                remove_file(dll);
            }
            if let Some(dir) = dir {
                // The program copied there: running, when it is what
                // Settings › Apps started to remove everything.
                remove_file(&dir.join(EXE_NAME));
                remove_dir(&dir);
            }
            remove_shared_folder();
            report.push("Removed the component from Windows".into());
        }
        Ok(())
    })();
    report.extend(services.start());
    done?;
    Ok(report.join("\n"))
}

/// Puts a device's values back, and forgets it.
fn restore(endpoint_id: &str) -> Result<()> {
    let Some(base) = device_key(endpoint_id) else {
        return Key::delete_tree(&record_key(endpoint_id));
    };
    // A device whose key is gone needs nothing put back.
    if Key::open(&base)?.is_some() {
        for change in load_changes(endpoint_id)? {
            let path = format!(r"{base}\{}", change.store.key());
            let now = Key::open(&path)?.map(|k| k.get(&change.name)).transpose()?.flatten();
            if let Some(value) = plan::undo(now.as_ref(), &change) {
                Key::create_privileged(&path)?.put(&change.name, value.as_ref())?;
            }
        }
        // Whatever still names the APO loses it.
        let path = format!(r"{base}\FxProperties");
        if let Some(key) = Key::open(&path)? {
            for name in fx::EFFECTS {
                if let Some(value) = plan::cleaned(key.get(name)?.as_ref()) {
                    Key::create_privileged(&path)?.put(name, value.as_ref())?;
                }
            }
        }
    }
    Key::delete_tree(&record_key(endpoint_id))
}

// The pieces.

/// Why this program cannot set the APO up here, if it cannot: the audio
/// engine runs as a native program, and only loads a DLL built for the
/// same processor.
pub fn architecture_problem() -> Option<String> {
    let mut process = IMAGE_FILE_MACHINE::default();
    let mut native = IMAGE_FILE_MACHINE::default();
    // SAFETY: plain call with places for the answers.
    unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) }.ok()?;
    if process != IMAGE_FILE_MACHINE_UNKNOWN {
        return Some("this is the 32-bit program on 64-bit Windows: use the 64-bit one".into());
    }
    (native == IMAGE_FILE_MACHINE_ARM64 && cfg!(target_arch = "x86_64")).then(|| {
        "this computer has an ARM processor, and this is the program for Intel and AMD ones: \
         Windows' audio engine cannot load its component"
            .into()
    })
}

/// Windows' build number (22000 and up is Windows 11).
pub fn windows_build() -> u32 {
    Key::open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .ok()
        .flatten()
        .and_then(|k| k.get_text("CurrentBuildNumber").ok().flatten())
        .and_then(|b| b.trim().parse().ok())
        .unwrap_or(0)
}

/// Whether this process runs with administrator rights.
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: plain calls; the token is closed.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

fn ensure_elevated() -> Result<()> {
    if !is_elevated() {
        bail!("this needs administrator rights");
    }
    Ok(())
}

/// The backup and restore privileges, which let an administrator change
/// the audio devices' keys, which the system owns.
fn enable_privileges() -> Result<()> {
    let mut token = HANDLE::default();
    // SAFETY: plain calls with valid structures; the token is closed.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)
            .context("opening this process's token")?;
        let result = (|| -> Result<()> {
            for name in [SE_BACKUP_NAME, SE_RESTORE_NAME] {
                let mut luid = LUID::default();
                LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid)?;
                let privileges = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None)?;
                if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
                    bail!("Windows did not grant the backup and restore privileges");
                }
            }
            Ok(())
        })();
        let _ = CloseHandle(token);
        result
    }
}

/// Where the DLL to install is: next to the program, or, in a build tree,
/// where `cargo build -p sounds-good-apo --profile apo` puts it.
pub fn dll_source() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding this program")?;
    let dir = exe.parent().context("finding this program's folder")?;
    let candidates = [dir.join(DLL_NAME), dir.join("..").join("apo").join(DLL_NAME)];
    candidates.iter().find(|p| p.is_file()).cloned().with_context(|| {
        format!(
            "{DLL_NAME} is missing: it comes with the program, in the same folder ({})",
            dir.display()
        )
    })
}

fn program_files() -> Result<PathBuf> {
    // SAFETY: the returned string is freed as documented, after it was
    // copied.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KNOWN_FOLDER_FLAG(0), None)?;
        let path = PathBuf::from(p.to_string()?);
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(path)
    }
}

/// Where the DLL is installed: `C:\Program Files\Sounds Good`.
fn installed_dll_path() -> Result<PathBuf> {
    Ok(program_files()?.join("Sounds Good").join(DLL_NAME))
}

/// Copies the DLL, or the program, into its place. One in use (a DLL the
/// audio engine still holds, should it not have stopped; the program, while
/// it runs) is moved aside, to be deleted when Windows next starts, since a
/// file in use can be renamed but not overwritten.
fn install_file(source: &Path, target: &Path) -> Result<()> {
    let dir = target.parent().context("the file's folder")?;
    let name = target.file_name().context("the file's name")?.to_string_lossy();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let bytes = std::fs::read(source).with_context(|| format!("reading {}", source.display()))?;
    let fresh = dir.join(format!("{name}.new"));
    std::fs::write(&fresh, &bytes).with_context(|| format!("writing {}", fresh.display()))?;
    if target.exists() && std::fs::remove_file(target).is_err() {
        let aside = aside(target);
        std::fs::rename(target, &aside).with_context(|| format!("moving {} aside", target.display()))?;
        delete_at_restart(&aside);
    }
    std::fs::rename(&fresh, target).with_context(|| format!("putting {} in place", target.display()))?;
    // What earlier updates moved aside.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".old") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

/// Deletes a file now, or, if it is in use, moves it aside and deletes it
/// when Windows next starts. (Moved aside, so that a file put in its place
/// before then stays.)
fn remove_file(path: &Path) {
    if std::fs::remove_file(path).is_ok() || !path.exists() {
        return;
    }
    let aside = aside(path);
    let doomed = if std::fs::rename(path, &aside).is_ok() {
        aside
    } else {
        path.to_path_buf()
    };
    delete_at_restart(&doomed);
}

/// A name to move a file in use aside to: `{name}.{time}.old`.
fn aside(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{stamp}.old"));
    PathBuf::from(name)
}

/// Deletes an empty folder now, or, if files in use are still in it, when
/// Windows next starts (if it is empty by then).
fn remove_dir(dir: &Path) {
    if std::fs::remove_dir(dir).is_err() && dir.exists() {
        delete_at_restart(dir);
    }
}

fn delete_at_restart(path: &Path) {
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated path.
    let _ = unsafe { MoveFileExW(PCWSTR(wide.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

/// Takes away `C:\ProgramData\Sounds Good`, unless a window of Sounds Good
/// still holds the shared file in it (it is then left as it is, for that
/// window, and taken away by the next removal).
pub fn remove_shared_folder() {
    let (Ok(dir), Ok(file)) = (data_dir(), link_path()) else {
        return;
    };
    if std::fs::remove_file(&file).is_ok() || !file.exists() {
        let _ = std::fs::remove_dir(&dir);
    }
}

/// Registers the DLL as a COM class and as an audio processing object.
fn register(dll: &Path) -> Result<()> {
    let class = Key::create(&clsid_key())?;
    class.set_text("", APO_NAME)?;
    let server = Key::create(&format!(r"{}\InprocServer32", clsid_key()))?;
    server.set_text("", &dll.to_string_lossy())?;
    server.set_text("ThreadingModel", "Both")?;

    let (major, minor) = apo_version();
    let apo = Key::create(&apo_key())?;
    apo.set_text("FriendlyName", APO_NAME)?;
    apo.set_text("Copyright", APO_COPYRIGHT)?;
    apo.set("MajorVersion", &RegValue::dword(major))?;
    apo.set("MinorVersion", &RegValue::dword(minor))?;
    // In place, and the formats in and out alike (APO_FLAG_INPLACE |
    // APO_FLAG_DEFAULT), as the APO itself says.
    apo.set("Flags", &RegValue::dword(0xf))?;
    for (name, value) in [
        ("MinInputConnections", 1),
        ("MaxInputConnections", 1),
        ("MinOutputConnections", 1),
        ("MaxOutputConnections", 1),
        ("MaxInstances", u32::MAX),
        ("NumAPOInterfaces", 1),
    ] {
        apo.set(name, &RegValue::dword(value))?;
    }
    apo.set_text("APOInterface0", &format_guid(IID_AUDIO_PROCESSING_OBJECT))?;

    let ours = Key::create(REGISTRY_KEY)?;
    ours.set_text("Dll", &dll.to_string_lossy())?;
    ours.set_text("Version", env!("CARGO_PKG_VERSION"))?;
    ours.set("LinkVersion", &RegValue::dword(LAYOUT_VERSION))?;
    Ok(())
}

/// Who may use the folder of the shared file: the system and
/// administrators fully; signed-in users (the window), the audio engine's
/// account (local service), and write-restricted services (which the audio
/// engine may be) to read and write.
const DATA_DIR_SDDL: &str =
    "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;AU)(A;OICI;0x1301bf;;;LS)(A;OICI;0x1301bf;;;WR)";

/// Makes the shared file's folder, with permissions both sides can use,
/// and the file, ready for the APO to report into before any window ran.
fn prepare_data_dir() -> Result<()> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let sddl: Vec<u16> = DATA_DIR_SDDL.encode_utf16().chain([0]).collect();
    let path: Vec<u16> = dir.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated strings; the descriptor is freed after use.
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let mut present = windows::core::BOOL(0);
        let mut defaulted = windows::core::BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let result = GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
            .map_err(anyhow::Error::from)
            .and_then(|()| {
                SetNamedSecurityInfoW(
                    PCWSTR(path.as_ptr()),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(dacl),
                    None,
                )
                .ok()
                .map_err(anyhow::Error::from)
            });
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result.with_context(|| format!("setting who may use {}", dir.display()))?;
    }
    let file = link_path()?;
    let mapping = Mapping::open(&file, true).with_context(|| format!("creating {}", file.display()))?;
    if let Some(region) = mapping.region() {
        region.initialize();
    }
    Ok(())
}

/// Windows' audio services, stopped while the devices' effects change and
/// started again after, so that the change takes effect at once. The audio
/// engine reads which effects to load only when it starts.
struct AudioServices {
    /// What was stopped, in order.
    stopped: Vec<String>,
    problem: Option<String>,
}

const ENDPOINT_BUILDER: &str = "AudioEndpointBuilder";
const SERVICE_WAIT: Duration = Duration::from_secs(30);

impl AudioServices {
    /// Nothing stopped, nothing to start.
    fn untouched() -> Self {
        AudioServices {
            stopped: Vec::new(),
            problem: None,
        }
    }

    /// Stops the endpoint builder and what depends on it (the audio
    /// service). Never fails: what could not be stopped is said by `start`.
    fn stop() -> Self {
        let mut services = AudioServices {
            stopped: Vec::new(),
            problem: None,
        };
        let result = Scm::open().and_then(|scm| scm.stop(ENDPOINT_BUILDER, &mut services.stopped));
        if let Err(e) = result {
            services.problem = Some(format!("{e:#}"));
        }
        services
    }

    /// Starts again what was stopped; returns what to tell about it.
    fn start(self) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(problem) = self.problem {
            notes.push(format!(
                "Windows' audio service could not be restarted ({problem}): restart the computer for \
                 the change to take effect"
            ));
        }
        match Scm::open() {
            Ok(scm) => {
                for name in self.stopped.iter().rev() {
                    if let Err(e) = scm.start(name) {
                        notes.push(format!("could not start {name} again: {e:#}"));
                    }
                }
            }
            Err(e) => notes.push(format!("could not start the audio services again: {e:#}")),
        }
        notes
    }
}

/// The service control manager.
struct Scm(SC_HANDLE);

struct Service(SC_HANDLE);

impl Drop for Scm {
    fn drop(&mut self) {
        // SAFETY: opened in `open`, closed only here.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: opened in `Scm::service`, closed only here.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

impl Scm {
    fn open() -> Result<Self> {
        // SAFETY: plain call.
        let handle = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .context("opening the service manager")?;
        Ok(Self(handle))
    }

    fn service(&self, name: &str) -> Result<Service> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let access = SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS;
        // SAFETY: a NUL-terminated name.
        let handle = unsafe { OpenServiceW(self.0, PCWSTR(wide.as_ptr()), access) }
            .with_context(|| format!("opening the service {name}"))?;
        Ok(Service(handle))
    }

    /// Stops a service after those running that depend on it; adds the
    /// names of those it stopped to `stopped`.
    fn stop(&self, name: &str, stopped: &mut Vec<String>) -> Result<()> {
        let service = self.service(name)?;
        if service.state()? == SERVICE_STOPPED.0 {
            return Ok(());
        }
        for dependent in service.active_dependents()? {
            self.stop(&dependent, stopped)?;
        }
        let mut status = SERVICE_STATUS::default();
        // SAFETY: a valid handle and a place for the status.
        unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) }
            .with_context(|| format!("stopping {name}"))?;
        service.wait_for(SERVICE_STOPPED.0, name)?;
        stopped.push(name.to_string());
        Ok(())
    }

    fn start(&self, name: &str) -> Result<()> {
        let service = self.service(name)?;
        if service.state()? == SERVICE_RUNNING.0 {
            return Ok(());
        }
        // SAFETY: a valid handle.
        unsafe { StartServiceW(service.0, None) }.with_context(|| format!("starting {name}"))?;
        service.wait_for(SERVICE_RUNNING.0, name)
    }
}

impl Service {
    fn state(&self) -> Result<u32> {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: a valid handle and a place for the status.
        unsafe { QueryServiceStatus(self.0, &mut status) }?;
        Ok(status.dwCurrentState.0)
    }

    fn wait_for(&self, state: u32, name: &str) -> Result<()> {
        let since = Instant::now();
        while self.state()? != state {
            if since.elapsed() > SERVICE_WAIT {
                bail!(
                    "{name} did not {} in time",
                    if state == SERVICE_RUNNING.0 { "start" } else { "stop" }
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn active_dependents(&self) -> Result<Vec<String>> {
        let mut needed = 0u32;
        let mut count = 0u32;
        // SAFETY: first asks for the size; then a buffer of that size,
        // aligned for the structures, whose name pointers point into it.
        unsafe {
            if EnumDependentServicesW(self.0, SERVICE_ACTIVE, None, 0, &mut needed, &mut count).is_ok() {
                return Ok(Vec::new());
            }
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
            let entries = buffer.as_mut_ptr() as *mut ENUM_SERVICE_STATUSW;
            EnumDependentServicesW(self.0, SERVICE_ACTIVE, Some(entries), needed, &mut needed, &mut count)
                .context("listing the services that depend on the audio")?;
            Ok((0..count as usize)
                .filter_map(|i| (*entries.add(i)).lpServiceName.to_string().ok())
                .collect())
        }
    }
}

/// Runs this program again with administrator rights (Windows asks the
/// user, in front of `window` if given: a window handle, `HWND`), with
/// these arguments and `--report FILE`, and waits for it. Returns whether
/// it succeeded and what it reported.
pub fn run_elevated(args: &[String], window: Option<isize>) -> Result<(bool, String)> {
    let exe = std::env::current_exe().context("finding this program")?;
    let report = std::env::temp_dir().join(format!(
        "sounds-good-setup-{}-{}.txt",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = std::fs::remove_file(&report);
    let mut all: Vec<String> = args.to_vec();
    all.push("--report".into());
    all.push(report.to_string_lossy().into_owned());
    let parameters = all.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");

    let verb: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
    let file: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    let parameters: Vec<u16> = parameters.encode_utf16().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        hwnd: HWND(window.unwrap_or(0) as *mut std::ffi::c_void),
        ..Default::default()
    };
    // SAFETY: the strings outlive the call; the process handle is closed.
    let code = unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                bail!("the administrator prompt was declined");
            }
            return Err(e).context("starting the setup as administrator");
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        code
    };
    let text = std::fs::read_to_string(&report).unwrap_or_default();
    let _ = std::fs::remove_file(&report);
    Ok((code == 0, text.trim().to_string()))
}

/// Shows a message in a window of its own, and waits until it is closed.
pub fn message(text: &str, error: bool) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = APO_NAME.encode_utf16().chain([0]).collect();
    let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | icon | MB_SETFOREGROUND,
        );
    }
}

/// Quotes a command-line argument as programs read them on Windows.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            c => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_keys_come_from_endpoint_ids() {
        assert_eq!(
            device_key("{0.0.0.00000000}.{6a1b2c3d-1111-2222-3333-444455556666}").as_deref(),
            Some(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{6a1b2c3d-1111-2222-3333-444455556666}"
            )
        );
        // Recording devices and anything else are not output devices.
        assert_eq!(
            device_key("{0.0.1.00000000}.{6a1b2c3d-1111-2222-3333-444455556666}"),
            None
        );
        assert_eq!(device_key("speakers"), None);
    }

    #[test]
    fn arguments_are_quoted() {
        assert_eq!(quote("install"), "install");
        assert_eq!(quote(r"C:\Users\A B\report.txt"), r#""C:\Users\A B\report.txt""#);
        assert_eq!(quote(r"ends\"), r"ends\");
        assert_eq!(quote(r"a b\"), r#""a b\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(""), r#""""#);
    }

    #[test]
    fn the_system_is_described() {
        // 22000 and up is Windows 11; every supported Windows has a build.
        assert!(windows_build() >= 10_240);
        assert!(architecture_problem().is_none());
        // Whatever it is on the machine running the tests, it reads.
        let _ = is_elevated();
        installed().unwrap();
    }
}
