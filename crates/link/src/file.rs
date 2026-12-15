//! The shared file on Windows: where it is, and mapping it into memory.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READWRITE,
};
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};

use crate::{Region, DATA_DIR, FILE_NAME, FILE_SIZE};

/// The folder that holds the shared file: `C:\ProgramData\Sounds Good`.
///
/// Taken from the `ProgramData` environment variable, which every process
/// has, services included; asked of the shell only when it is missing.
pub fn data_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("ProgramData").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => program_data()?,
    };
    Ok(base.join(DATA_DIR))
}

/// The shared file: `C:\ProgramData\Sounds Good\link.bin`.
pub fn link_path() -> Result<PathBuf> {
    Ok(data_dir()?.join(FILE_NAME))
}

fn program_data() -> Result<PathBuf> {
    // SAFETY: the returned string is freed with CoTaskMemFree, as
    // documented, after it was copied.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramData, KNOWN_FOLDER_FLAG(0), None)?;
        let path = PathBuf::from(OsString::from_wide(p.as_wide()));
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(path)
    }
}

/// The shared file, mapped into this process.
#[derive(Debug)]
pub struct Mapping {
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: the handles may be used and closed from any thread, and the view
// is only ever read and written through atomics (`Region`).
unsafe impl Send for Mapping {}
// SAFETY: as above; `&Mapping` only hands out `&Region`.
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Maps the file at `path`, creating it if `create` (otherwise it must
    /// exist). A file shorter than [`FILE_SIZE`] is extended with zeros.
    pub fn open(path: &Path, create: bool) -> Result<Self> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: plain Win32 calls with a NUL-terminated path; every handle
        // is closed on every path out (the file's right after mapping: the
        // mapping keeps the file open).
        unsafe {
            let file = CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                if create { OPEN_ALWAYS } else { OPEN_EXISTING },
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?;
            let map = CreateFileMappingW(file, None, PAGE_READWRITE, 0, FILE_SIZE as u32, PCWSTR::null());
            let _ = CloseHandle(file);
            let map = map?;
            let view = MapViewOfFile(map, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, FILE_SIZE);
            if view.Value.is_null() {
                let error = windows::core::Error::from_thread();
                let _ = CloseHandle(map);
                return Err(error);
            }
            Ok(Self { map, view })
        }
    }

    /// The file's contents. `None` only if the view were too small or
    /// misaligned, which a mapping never is.
    pub fn region(&self) -> Option<&Region> {
        // SAFETY: the view is FILE_SIZE bytes, mapped read-write until
        // `self` is dropped, and only ever accessed through atomics.
        unsafe { Region::from_raw(self.view.Value as *mut u8, FILE_SIZE) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: both were created in `open` and are released only here.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.map);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LAYOUT_VERSION;

    #[test]
    fn two_mappings_of_one_file_see_each_other() {
        let dir = std::env::temp_dir().join(format!("sounds-good-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("link.bin");
        let _ = std::fs::remove_file(&path);
        assert!(Mapping::open(&path, false).is_err(), "opened a missing file");

        let window = Mapping::open(&path, true).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), FILE_SIZE as u64);
        let apo = Mapping::open(&path, false).unwrap();
        let (w, a) = (window.region().unwrap(), apo.region().unwrap());
        assert!(!a.is_valid());
        w.initialize();
        assert_eq!(a.version(), Some(LAYOUT_VERSION));
        w.control.set_volume_db(-6.0);
        assert_eq!(a.control.volume_db(), -6.0);
        let slot = a.claim(42, 1_000, 7).unwrap();
        slot.set_flags(3);
        assert_eq!(w.find(42).unwrap().read().flags, 3);

        drop((window, apo));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_data_folder_is_under_program_data() {
        let dir = data_dir().unwrap();
        assert!(dir.ends_with(DATA_DIR));
        assert!(dir.is_absolute());
        assert!(program_data().unwrap().is_dir());
        assert_eq!(link_path().unwrap(), dir.join(FILE_NAME));
    }
}
