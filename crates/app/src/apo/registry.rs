//! The few registry operations the setup needs.

use anyhow::{Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_OPEN_CREATE_OPTIONS,
    REG_OPTION_BACKUP_RESTORE, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_VALUE_TYPE,
};

use super::plan::RegValue;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// An open key under `HKEY_LOCAL_MACHINE`, closed when dropped.
pub struct Key {
    handle: HKEY,
    path: String,
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by this value, closed only here.
        unsafe {
            let _ = RegCloseKey(self.handle);
        }
    }
}

impl Key {
    /// Opens a key to read; `None` if it does not exist.
    pub fn open(path: &str) -> Result<Option<Key>> {
        Self::open_with(path, KEY_READ)
    }

    fn open_with(path: &str, access: REG_SAM_FLAGS) -> Result<Option<Key>> {
        let mut handle = HKEY::default();
        // SAFETY: a NUL-terminated path and a place for the handle.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide(path).as_ptr()),
                None,
                access,
                &mut handle,
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        status.ok().with_context(|| format!(r"opening HKLM\{path}"))?;
        Ok(Some(Key {
            handle,
            path: path.to_string(),
        }))
    }

    /// Opens a key to write, creating it (and those above it) if needed.
    pub fn create(path: &str) -> Result<Key> {
        Self::create_with(path, REG_OPTION_NON_VOLATILE)
    }

    /// As [`Key::create`], past the key's permissions, as backup software
    /// does: for the audio devices' keys, which belong to the system
    /// (TrustedInstaller) and which administrators may change values in but
    /// not add keys to. Needs the backup and restore privileges enabled
    /// (`system::enable_privileges`).
    pub fn create_privileged(path: &str) -> Result<Key> {
        Self::create_with(path, REG_OPTION_BACKUP_RESTORE)
    }

    fn create_with(path: &str, options: REG_OPEN_CREATE_OPTIONS) -> Result<Key> {
        let mut handle = HKEY::default();
        // SAFETY: a NUL-terminated path and a place for the handle.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide(path).as_ptr()),
                None,
                PCWSTR::null(),
                options,
                KEY_READ | KEY_WRITE,
                None,
                &mut handle,
                None,
            )
        };
        status.ok().with_context(|| format!(r"opening HKLM\{path} to write"))?;
        Ok(Key {
            handle,
            path: path.to_string(),
        })
    }

    /// Deletes a key and everything under it; nothing if it is not there.
    pub fn delete_tree(path: &str) -> Result<()> {
        // SAFETY: a NUL-terminated path.
        let status = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(wide(path).as_ptr())) };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        status.ok().with_context(|| format!(r"deleting HKLM\{path}"))
    }

    /// A value; `None` if there is none of that name.
    pub fn get(&self, name: &str) -> Result<Option<RegValue>> {
        let name = wide(name);
        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        loop {
            let mut data = vec![0u8; size as usize];
            // SAFETY: the buffer is `size` bytes; asked again if it grew.
            let status = unsafe {
                RegQueryValueExW(
                    self.handle,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    (!data.is_empty()).then_some(data.as_mut_ptr()),
                    Some(&mut size),
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if status == ERROR_MORE_DATA || (status.is_ok() && data.len() < size as usize) {
                continue;
            }
            status
                .ok()
                .with_context(|| format!(r"reading {} in HKLM\{}", String::from_utf16_lossy(&name), self.path))?;
            data.truncate(size as usize);
            return Ok(Some(RegValue { kind: kind.0, data }));
        }
    }

    /// A string value's text.
    pub fn get_text(&self, name: &str) -> Result<Option<String>> {
        Ok(self.get(name)?.and_then(|v| v.as_text()))
    }

    /// Every value, with its name.
    pub fn values(&self) -> Result<Vec<(String, RegValue)>> {
        let mut out = Vec::new();
        for index in 0.. {
            let mut name = vec![0u16; 16_384];
            let mut name_len = name.len() as u32;
            // SAFETY: the name buffer and its length match; only the name
            // is asked for, the value is read by name below.
            let status = unsafe {
                RegEnumValueW(
                    self.handle,
                    index,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            status.ok().with_context(|| format!(r"listing HKLM\{}", self.path))?;
            let name = String::from_utf16_lossy(&name[..name_len as usize]);
            if let Some(value) = self.get(&name)? {
                out.push((name, value));
            }
        }
        Ok(out)
    }

    /// The names of the keys right under it.
    pub fn subkeys(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for index in 0.. {
            let mut name = vec![0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: the buffer and its length match.
            let status = unsafe {
                RegEnumKeyExW(
                    self.handle,
                    index,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            status.ok().with_context(|| format!(r"listing HKLM\{}", self.path))?;
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        Ok(out)
    }

    /// Writes a value.
    pub fn set(&self, name: &str, value: &RegValue) -> Result<()> {
        // SAFETY: a NUL-terminated name and the value's bytes.
        let status = unsafe {
            RegSetValueExW(
                self.handle,
                PCWSTR(wide(name).as_ptr()),
                None,
                REG_VALUE_TYPE(value.kind),
                Some(&value.data),
            )
        };
        status
            .ok()
            .with_context(|| format!(r"writing {name} in HKLM\{}", self.path))
    }

    pub fn set_text(&self, name: &str, text: &str) -> Result<()> {
        self.set(name, &RegValue::text(text))
    }

    /// Writes a value, or deletes it for `None`.
    pub fn put(&self, name: &str, value: Option<&RegValue>) -> Result<()> {
        match value {
            Some(v) => self.set(name, v),
            None => self.delete(name),
        }
    }

    /// Deletes a value; nothing if it is not there.
    pub fn delete(&self, name: &str) -> Result<()> {
        // SAFETY: a NUL-terminated name.
        let status = unsafe { RegDeleteValueW(self.handle, PCWSTR(wide(name).as_ptr())) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status
            .ok()
            .with_context(|| format!(r"deleting {name} in HKLM\{}", self.path))
    }
}
