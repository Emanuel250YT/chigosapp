//! The few registry values Chigosapp writes, all under `HKEY_CURRENT_USER` (no administrator
//! rights): starting with Windows (`crate::settings::autostart`) and the name and icon its
//! notifications show (`crate::notify`).

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR};

fn io(error: WIN32_ERROR) -> std::io::Error {
    std::io::Error::from_raw_os_error(error.0 as i32)
}

/// A key opened under `HKEY_CURRENT_USER`, closed when dropped.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn create(path: &str) -> std::io::Result<Key> {
    let mut key = HKEY::default();
    // SAFETY: plain out-parameter call; the path outlives it.
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if result == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(io(result))
    }
}

fn open(path: &str) -> std::io::Result<Key> {
    let mut key = HKEY::default();
    // SAFETY: plain out-parameter call; the path outlives it.
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            KEY_WRITE,
            &mut key,
        )
    };
    if result == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(io(result))
    }
}

/// Sets the string `name` of key `path`, creating the key when needed.
pub fn write_string(path: &str, name: &str, value: &str) -> std::io::Result<()> {
    let key = create(path)?;
    let wide: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: the data is a NUL-terminated UTF-16 string, as REG_SZ wants.
    let result = unsafe { RegSetValueExW(key.0, &HSTRING::from(name), None, REG_SZ, Some(&wide)) };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io(result))
    }
}

/// The string `name` of key `path`, if there is one.
pub fn read_string(path: &str, name: &str) -> Option<String> {
    let (path, name) = (HSTRING::from(path), HSTRING::from(name));
    let mut size = 0u32;
    // SAFETY: the first call asks for the size only.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &path,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if result != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buffer` holds `size` bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &path,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// Removes the value `name` of key `path`; one that is not there is fine.
pub fn delete_value(path: &str, name: &str) -> std::io::Result<()> {
    let key = match open(path) {
        Ok(key) => key,
        Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND.0 as i32) => return Ok(()),
        Err(error) => return Err(error),
    };
    // SAFETY: the key is open for writing.
    let result = unsafe { RegDeleteValueW(key.0, &HSTRING::from(name)) };
    if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io(result))
    }
}

/// Whether key `path` is there.
#[cfg(test)]
pub fn exists(path: &str) -> bool {
    use windows::Win32::System::Registry::KEY_READ;
    let mut key = HKEY::default();
    // SAFETY: plain out-parameter call.
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if result == ERROR_SUCCESS {
        drop(Key(key));
        true
    } else {
        false
    }
}

/// Removes key `path` with everything under it; one that is not there is fine.
pub fn delete_tree(path: &str) -> std::io::Result<()> {
    // SAFETY: plain call on the current user's hive.
    let result = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(path)) };
    if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Removes the test's key even when an assertion fails.
    struct Cleanup(String);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = delete_tree(&self.0);
        }
    }

    /// Writes, reads and removes a key of its own, and leaves nothing behind.
    #[test]
    fn values_are_written_read_and_removed() {
        let path = format!(r"Software\Chigosapp-test-{}", std::process::id());
        let _cleanup = Cleanup(path.clone());
        assert_eq!(read_string(&path, "Name"), None);
        write_string(&path, "Name", "Chigosapp ñ ✓").unwrap();
        assert!(exists(&path));
        assert_eq!(read_string(&path, "Name").as_deref(), Some("Chigosapp ñ ✓"));
        delete_value(&path, "Name").unwrap();
        assert_eq!(read_string(&path, "Name"), None);
        delete_value(&path, "Name").unwrap();
        delete_tree(&path).unwrap();
        assert!(!exists(&path));
        delete_tree(&path).unwrap();
    }
}
