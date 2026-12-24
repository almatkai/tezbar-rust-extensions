//! Reading the registry. Nothing in this lane writes to it.
//!
//! Only values asked for by name are read, so a stored password never enters this process.
//!
//! A build for the protocol tests has no registry code at all: it reads `test-registry.json` in the
//! test's own home folder.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hive {
    User,
    Machine,
}

pub use store::{names, subkeys, value};

#[cfg(feature = "fixture-network")]
mod store {
    use super::Hive;
    use crate::places;
    use serde_json::{Map, Value};

    fn load(hive: Hive, path: &str) -> Result<Map<String, Value>, String> {
        let text = std::fs::read(places::home().join("test-registry.json")).unwrap_or_else(|_| b"{}".to_vec());
        let mut all: Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        let same = |entry: &Value| entry.as_str().is_some_and(|known| known.eq_ignore_ascii_case(path));
        if all["refused"].as_array().is_some_and(|list| list.iter().any(same)) {
            return Err("Windows refused: access is denied".into());
        }
        Ok(match all[if hive == Hive::User { "HKCU" } else { "HKLM" }].take() {
            Value::Object(keys) => keys,
            _ => Map::new(),
        })
    }

    fn values(hive: Hive, path: &str) -> Result<Vec<(String, Value)>, String> {
        let keys = load(hive, path)?;
        let found = keys.into_iter().find(|(known, _)| known.eq_ignore_ascii_case(path)).map(|(_, values)| values);
        Ok(found.and_then(|v| v.as_object().cloned()).into_iter().flatten().collect())
    }

    /// Keys directly below `path`. A missing key has none.
    pub fn subkeys(hive: Hive, path: &str) -> Result<Vec<String>, String> {
        let mut found: Vec<String> = vec![];
        for key in load(hive, path)?.keys() {
            let below = key.get(..path.len()).is_some_and(|start| start.eq_ignore_ascii_case(path));
            let Some(rest) = key.get(path.len()..).and_then(|rest| rest.strip_prefix('\\')).filter(|_| below) else { continue };
            let child = rest.split('\\').next().unwrap_or(rest).to_owned();
            if !found.contains(&child) {
                found.push(child);
            }
        }
        Ok(found)
    }

    /// One value as text. Numbers become decimal text.
    pub fn value(hive: Hive, path: &str, name: &str) -> Result<Option<String>, String> {
        let found = values(hive, path)?.into_iter().find(|(known, _)| known.eq_ignore_ascii_case(name));
        Ok(found.map(|(_, value)| value.as_str().map_or_else(|| value.to_string(), places::expand)))
    }

    /// The names of the values of a key.
    pub fn names(hive: Hive, path: &str) -> Result<Vec<String>, String> {
        Ok(values(hive, path)?.into_iter().map(|(name, _)| name).collect())
    }
}

#[cfg(not(feature = "fixture-network"))]
mod store {
    use super::Hive;
    use crate::{detached::wide, places};
    use std::ffi::OsStr;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
        REG_DWORD, REG_EXPAND_SZ, REG_QWORD, RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_QWORD, RRF_RT_REG_SZ,
    };

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: made only from a key that was opened, and closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn root(hive: Hive) -> HKEY {
        if hive == Hive::User { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE }
    }

    fn message(code: u32) -> String {
        format!("Windows refused: {}", std::io::Error::from_raw_os_error(code as i32))
    }

    fn open(hive: Hive, path: &str) -> Result<Option<Key>, String> {
        let (path, mut key) = (wide(OsStr::new(path)), std::ptr::null_mut());
        // SAFETY: the path ends with a zero and `key` is a valid place for the result.
        match unsafe { RegOpenKeyExW(root(hive), path.as_ptr(), 0, KEY_READ, &mut key) } {
            ERROR_SUCCESS => Ok(Some(Key(key))),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            code => Err(message(code)),
        }
    }

    fn text(units: &[u16], length: u32) -> String {
        String::from_utf16_lossy(units.get(..length as usize).unwrap_or_default())
    }

    /// Calls `next(index, buffer, length)` until there is nothing more.
    fn enumerate(mut next: impl FnMut(u32, *mut u16, *mut u32) -> u32) -> Result<Vec<String>, String> {
        let mut found = vec![];
        // The longest name of a value; names of keys are shorter.
        let mut buffer = vec![0u16; 16_384];
        for index in 0.. {
            let mut length = buffer.len() as u32;
            match next(index, buffer.as_mut_ptr(), &mut length) {
                ERROR_SUCCESS => found.push(text(&buffer, length)),
                ERROR_NO_MORE_ITEMS => break,
                code => return Err(message(code)),
            }
        }
        Ok(found)
    }

    /// Keys directly below `path`. A missing key has none.
    pub fn subkeys(hive: Hive, path: &str) -> Result<Vec<String>, String> {
        let Some(key) = open(hive, path)? else { return Ok(vec![]) };
        // SAFETY: the key is open, and `enumerate` passes a buffer that is as long as stated.
        enumerate(|index, name, length| unsafe {
            RegEnumKeyExW(key.0, index, name, length, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        })
    }

    /// The names of the values of a key.
    pub fn names(hive: Hive, path: &str) -> Result<Vec<String>, String> {
        let Some(key) = open(hive, path)? else { return Ok(vec![]) };
        // SAFETY: the key is open, and `enumerate` passes a buffer that is as long as stated.
        enumerate(|index, name, length| unsafe {
            RegEnumValueW(key.0, index, name, length, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        })
    }

    /// One value as text. Numbers become decimal text.
    pub fn value(hive: Hive, path: &str, name: &str) -> Result<Option<String>, String> {
        let (path, name) = (wide(OsStr::new(path)), wide(OsStr::new(name)));
        let kinds = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_RT_REG_DWORD | RRF_RT_REG_QWORD | RRF_NOEXPAND;
        let mut buffer = vec![0u16; 1024];
        loop {
            let (mut kind, mut bytes) = (0, (buffer.len() * 2) as u32);
            // SAFETY: both texts end with a zero, and the buffer is as long as stated.
            let code = unsafe {
                RegGetValueW(root(hive), path.as_ptr(), name.as_ptr(), kinds, &mut kind, buffer.as_mut_ptr().cast(), &mut bytes)
            };
            match code {
                ERROR_SUCCESS if kind == REG_DWORD || kind == REG_QWORD => {
                    let units = if kind == REG_DWORD { 2 } else { 4 };
                    let number = buffer.iter().take(units).rev().fold(0u64, |sum, unit| (sum << 16) | u64::from(*unit));
                    return Ok(Some(number.to_string()));
                }
                ERROR_SUCCESS => {
                    let text = text(&buffer, bytes / 2);
                    let text = text.split('\0').next().unwrap_or_default();
                    return Ok(Some(if kind == REG_EXPAND_SZ { places::expand(text) } else { text.to_owned() }));
                }
                ERROR_MORE_DATA if buffer.len() < 1 << 20 => buffer = vec![0; buffer.len() * 4],
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_UNSUPPORTED_TYPE => return Ok(None),
                code => return Err(message(code)),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Facts about Windows itself, the same on every computer.
        #[test]
        fn windows_is_described_in_the_registry() {
            const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
            let read = |name: &str| value(Hive::Machine, VERSION, name).unwrap();
            assert!(read("SystemRoot").is_some_and(|root| std::path::Path::new(&root).is_dir()));
            assert!(read("CurrentMajorVersionNumber").is_some_and(|number| number.parse::<u32>().is_ok_and(|n| n >= 10)));
            assert_eq!(read("Tezbar has no such value"), None);
            assert!(names(Hive::Machine, VERSION).unwrap().iter().any(|name| name == "ProductName"));
            assert!(subkeys(Hive::Machine, r"SOFTWARE\Microsoft\Windows NT").unwrap().iter().any(|key| key == "CurrentVersion"));
        }

        #[test]
        fn a_missing_key_is_empty() {
            let path = r"Software\Tezbar no such key";
            assert_eq!(subkeys(Hive::User, path).unwrap(), Vec::<String>::new());
            assert_eq!(names(Hive::User, path).unwrap(), Vec::<String>::new());
            assert_eq!(value(Hive::User, path, "x").unwrap(), None);
        }
    }
}
