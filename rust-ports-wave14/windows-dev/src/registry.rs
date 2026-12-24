//! Environment variables as Windows keeps them in the registry.
//!
//! A build for the protocol tests has no registry code at all: it works on a JSON file in the
//! test's own folder, so no test can change a real variable.
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scope {
    User,
    System,
}

impl Scope {
    /// The id used in views and stores.
    pub fn id(self) -> &'static str {
        if self == Self::User { "User" } else { "Machine" }
    }

    pub fn of(id: &str) -> Self {
        if id == "Machine" { Self::System } else { Self::User }
    }

    pub fn word(self) -> &'static str {
        if self == Self::User { "user" } else { "system" }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    /// `%NAME%` in the value stands for another variable.
    pub expand: bool,
}

pub const DECLINED: &str = "Nothing was changed, because administrator rights were not granted";

/// Changes one variable, or deletes it without a value, and makes sure that it happened.
pub fn change(data: &Path, scope: Scope, name: &str, new: Option<(&str, bool)>) -> Result<(), String> {
    store::write(data, scope, name, new)?;
    let now = store::read(data, scope)?.into_iter().find(|v| v.name.eq_ignore_ascii_case(name));
    if now.map(|v| v.value).as_deref() != new.map(|(value, _)| value) {
        return Err("Windows did not take over the change".into());
    }
    store::announce();
    Ok(())
}

/// All variables of one scope, by name.
pub fn read(data: &Path, scope: Scope) -> Result<Vec<Variable>, String> {
    let mut list = store::read(data, scope)?;
    list.sort_by_cached_key(|v| v.name.to_lowercase());
    Ok(list)
}

#[cfg(feature = "fixture-network")]
mod store {
    use super::{Scope, Variable, DECLINED};
    use serde_json::{json, Value};
    use std::path::Path;

    fn load(data: &Path) -> Result<Value, String> {
        let text = std::fs::read(data.join("test-registry.json")).map_err(|e| e.to_string())?;
        serde_json::from_slice(&text).map_err(|e| e.to_string())
    }

    pub fn read(data: &Path, scope: Scope) -> Result<Vec<Variable>, String> {
        let all = load(data)?;
        let list = all[scope.id()].as_object().into_iter().flatten();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Ok(list.map(|(name, v)| Variable { name: name.clone(), value: text(&v["value"]), expand: v["expand"] == true }).collect())
    }

    pub fn write(data: &Path, scope: Scope, name: &str, new: Option<(&str, bool)>) -> Result<(), String> {
        let mut all = load(data)?;
        if scope == Scope::System && all["decline"] == true {
            return Err(DECLINED.into());
        }
        let Some(list) = all[scope.id()].as_object_mut() else { return Err("Broken test file".into()) };
        list.retain(|known, _| !known.eq_ignore_ascii_case(name));
        if let Some((value, expand)) = new {
            list.insert(name.to_owned(), json!({"value": value, "expand": expand}));
        }
        std::fs::write(data.join("test-registry.json"), all.to_string()).map_err(|e| e.to_string())
    }

    pub fn announce() {}
}

#[cfg(not(feature = "fixture-network"))]
mod store {
    use super::{Scope, Variable, DECLINED};
    use crate::detached::{command_line, wide};
    use crate::places;
    use std::ffi::OsStr;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
        KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_HIDE, WM_SETTINGCHANGE};

    const SYSTEM_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: made only from a key that was opened, and closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(scope: Scope, rights: u32) -> Result<Key, u32> {
        let (root, path) = match scope {
            Scope::User => (HKEY_CURRENT_USER, "Environment"),
            Scope::System => (HKEY_LOCAL_MACHINE, SYSTEM_KEY),
        };
        let (path, mut key) = (wide(OsStr::new(path)), std::ptr::null_mut());
        // SAFETY: the path ends with a zero and `key` is a valid place for the result.
        match unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, rights, &mut key) } {
            ERROR_SUCCESS => Ok(Key(key)),
            code => Err(code),
        }
    }

    fn message(code: u32) -> String {
        format!("Windows refused: {}", std::io::Error::from_raw_os_error(code as i32))
    }

    pub fn read(_data: &Path, scope: Scope) -> Result<Vec<Variable>, String> {
        let key = open(scope, KEY_READ).map_err(message)?;
        let mut list = vec![];
        // The longest name of a value, and more than Windows allows for a variable.
        let (mut name, mut value) = (vec![0u16; 16_384], vec![0u16; 65_536]);
        for index in 0.. {
            let (mut name_length, mut bytes, mut kind) = (name.len() as u32, (value.len() * 2) as u32, 0);
            // SAFETY: both buffers are as long as stated, and all places for results are valid.
            let code = unsafe {
                RegEnumValueW(key.0, index, name.as_mut_ptr(), &mut name_length, std::ptr::null(), &mut kind, value.as_mut_ptr().cast(), &mut bytes)
            };
            match code {
                ERROR_SUCCESS => {}
                ERROR_NO_MORE_ITEMS => break,
                code => return Err(message(code)),
            }
            if kind == REG_SZ || kind == REG_EXPAND_SZ {
                let text = |units: &[u16], length: usize| String::from_utf16_lossy(units.get(..length).unwrap_or_default());
                let value = text(&value, bytes as usize / 2);
                let value = value.split('\0').next().unwrap_or_default().to_owned();
                list.push(Variable { name: text(&name, name_length as usize), value, expand: kind == REG_EXPAND_SZ });
            }
        }
        list.retain(|v| !v.name.is_empty());
        Ok(list)
    }

    pub fn write(_data: &Path, scope: Scope, name: &str, new: Option<(&str, bool)>) -> Result<(), String> {
        let key = match open(scope, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(ERROR_ACCESS_DENIED) if scope == Scope::System => return elevated(name, new),
            Err(code) => return Err(message(code)),
        };
        let wide_name = wide(OsStr::new(name));
        // SAFETY: the key is open, and the texts end with a zero and live through the calls.
        let code = unsafe {
            match new {
                Some((value, expand)) => {
                    let value = wide(OsStr::new(value));
                    let kind = if expand { REG_EXPAND_SZ } else { REG_SZ };
                    RegSetValueExW(key.0, wide_name.as_ptr(), 0, kind, value.as_ptr().cast(), (value.len() * 2) as u32)
                }
                None => RegDeleteValueW(key.0, wide_name.as_ptr()),
            }
        };
        match code {
            ERROR_SUCCESS => Ok(()),
            ERROR_FILE_NOT_FOUND if new.is_none() => Ok(()),
            code => Err(message(code)),
        }
    }

    /// The same change by Windows' own `reg.exe` with administrator rights. Windows asks first.
    fn elevated(name: &str, new: Option<(&str, bool)>) -> Result<(), String> {
        let place = format!(r"HKLM\{SYSTEM_KEY}");
        let line = match new {
            Some((value, expand)) => {
                command_line(&["add", &place, "/v", name, "/t", if expand { "REG_EXPAND_SZ" } else { "REG_SZ" }, "/d", value, "/f"])
            }
            None => command_line(&["delete", &place, "/v", name, "/f"]),
        };
        let program = wide(places::system_root().join("System32").join("reg.exe").as_os_str());
        let (verb, line) = (wide(OsStr::new("runas")), wide(OsStr::new(&line)));
        // SAFETY: a zeroed structure is valid here, all texts end with a zero and outlive the
        // call, and the process handle is closed once.
        unsafe {
            let mut start: SHELLEXECUTEINFOW = std::mem::zeroed();
            start.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            start.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_NO_CONSOLE;
            (start.lpVerb, start.lpFile, start.lpParameters, start.nShow) = (verb.as_ptr(), program.as_ptr(), line.as_ptr(), SW_HIDE);
            if ShellExecuteExW(&mut start) == 0 {
                let error = std::io::Error::last_os_error();
                let declined = error.raw_os_error() == Some(ERROR_CANCELLED as i32);
                return Err(if declined { DECLINED.into() } else { format!("Windows refused: {error}") });
            }
            if start.hProcess.is_null() {
                return Err("Windows did not start the change".into());
            }
            let mut code = 1;
            WaitForSingleObject(start.hProcess, 30_000);
            GetExitCodeProcess(start.hProcess, &mut code);
            CloseHandle(start.hProcess);
            if code == 0 { Ok(()) } else { Err("Windows could not make the change".into()) }
        }
    }

    /// Tells running programs, Explorer above all, to read the variables again.
    pub fn announce() {
        let area = wide(OsStr::new("Environment"));
        // SAFETY: the text outlives the call, which waits for the answers.
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, area.as_ptr() as isize, SMTO_ABORTIFHUNG, 300, std::ptr::null_mut());
        }
    }
}
