//! Test helper: prints what programs write to the Windows debug log
//! (`OutputDebugString`), from every session, for a while. It is how the
//! end-to-end test sees what the audio engine does with Sounds Good's
//! component, which logs there, without a debugger.
//!
//! Usage: debug-log SECONDS [TEXT]   (only the lines that contain TEXT)
//!        debug-log --say TEXT        (writes TEXT there, to check)
//!
//! Needs administrator rights, to listen in the global namespace, where the
//! audio engine's service writes. Only one such listener can run at a time
//! (a debugger, or DebugView, is one too).

#[cfg(not(windows))]
fn main() {
    eprintln!("debug-log is for Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use anyhow::{bail, Context};
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use windows::Win32::Security::{
        InitializeSecurityDescriptor, SetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, PAGE_READWRITE,
    };
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

    // The revision InitializeSecurityDescriptor takes.
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    // The shared buffer: the writer's process id, then its text (ANSI).
    const BUFFER_SIZE: usize = 4096;

    let args: Vec<String> = std::env::args().collect();
    if let [_, say, text] = args.as_slice() {
        if say == "--say" {
            let wide: Vec<u16> = format!("{text}\n").encode_utf16().chain([0]).collect();
            // SAFETY: a NUL-terminated string.
            unsafe {
                windows::Win32::System::Diagnostics::Debug::OutputDebugStringW(windows::core::PCWSTR(wide.as_ptr()))
            };
            return Ok(());
        }
    }
    let (seconds, filter) = match args.as_slice() {
        [_, seconds] => (seconds, None),
        [_, seconds, filter] => (seconds, Some(filter.as_str())),
        _ => bail!("usage: debug-log SECONDS [TEXT]"),
    };
    let seconds: f64 = seconds.parse().context("SECONDS")?;
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);

    // SAFETY: plain Win32 calls. The security descriptor outlives every
    // call that is given it; every handle is closed on the way out, and
    // the view is only read while mapped.
    unsafe {
        // Anyone may write: the audio engine runs as a service, with a
        // write-restricted token.
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let pointer = PSECURITY_DESCRIPTOR(&mut descriptor as *mut _ as *mut _);
        InitializeSecurityDescriptor(pointer, SECURITY_DESCRIPTOR_REVISION)?;
        SetSecurityDescriptorDacl(pointer, true, None, false)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: pointer.0,
            bInheritHandle: false.into(),
        };
        let attributes: *const SECURITY_ATTRIBUTES = &attributes;

        let buffer_ready = CreateEventW(Some(attributes), false, true, w!("Global\\DBWIN_BUFFER_READY"))?;
        let data_ready = CreateEventW(Some(attributes), false, false, w!("Global\\DBWIN_DATA_READY"))?;
        let mapping = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(attributes),
            PAGE_READWRITE,
            0,
            BUFFER_SIZE as u32,
            w!("Global\\DBWIN_BUFFER"),
        )?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, BUFFER_SIZE);
        if view.Value.is_null() {
            bail!(
                "could not map the debug log's buffer: {}",
                windows::core::Error::from_thread()
            );
        }
        let bytes = std::slice::from_raw_parts(view.Value as *const u8, BUFFER_SIZE);

        let mut out = std::io::stdout().lock();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let waited = WaitForSingleObject(data_ready, left.as_millis().min(1_000) as u32);
            if waited != WAIT_OBJECT_0 {
                continue;
            }
            let pid = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let text = &bytes[4..];
            let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            let line = String::from_utf8_lossy(&text[..end]).trim_end().to_string();
            // The writer waits for this before it writes again.
            let _ = SetEvent(buffer_ready);
            if filter.is_none_or(|f| line.contains(f)) {
                writeln!(out, "[{pid}] {line}")?;
                out.flush()?;
            }
        }

        let _ = UnmapViewOfFile(view);
        for handle in [mapping, data_ready, buffer_ready] {
            let _ = CloseHandle(handle);
        }
    }
    Ok(())
}
