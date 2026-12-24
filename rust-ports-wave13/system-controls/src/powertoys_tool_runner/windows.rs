//! The real PowerToys: its process, its folder and its events.
use crate::win::{last_error, narrow, problem, wide, Handle};
use std::{
    mem::size_of,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        },
        Registry::{
            RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
            HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RRF_RT_REG_SZ,
        },
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE},
    },
};

const PROGRAM: &str = "PowerToys.exe";

fn session(pid: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: a valid out pointer.
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

/// Whether PowerToys runs for this user. Its events belong to one sign-in session.
pub fn running() -> Result<bool, String> {
    let ours = session(std::process::id());
    // SAFETY: takes no pointers; the result is checked and owned by `Handle`.
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
        .ok_or_else(|| problem("Could not check whether PowerToys is running", last_error()))?;
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: a live snapshot and an entry with its size set, for both calls.
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
    while more != 0 {
        if narrow(&entry.szExeFile).eq_ignore_ascii_case(PROGRAM) && session(entry.th32ProcessID) == ours {
            return Ok(true);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
    }
    Ok(false)
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(parent: HKEY, path: &str) -> Option<Self> {
        let (path, mut key) = (wide(path), null_mut());
        // SAFETY: a NUL-terminated path and a valid out pointer. Opened for reading only.
        let code = unsafe { RegOpenKeyExW(parent, path.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut key) };
        (code == ERROR_SUCCESS).then_some(Self(key))
    }

    fn children(&self) -> Vec<String> {
        let mut names = vec![];
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            // SAFETY: a live key and a name buffer of the stated length.
            let code = unsafe {
                RegEnumKeyExW(self.0, index, name.as_mut_ptr(), &mut length, null(), null_mut(), null_mut(), null_mut())
            };
            if code != ERROR_SUCCESS {
                break;
            }
            names.push(narrow(&name));
        }
        names
    }

    fn text(&self, child: &str, value: &str) -> String {
        let (child, value) = (wide(child), wide(value));
        let mut data = [0u16; 1024];
        let mut size = size_of_val(&data) as u32;
        // SAFETY: NUL-terminated names and a buffer of the stated size in bytes.
        let code = unsafe {
            RegGetValueW(
                self.0, child.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(),
                data.as_mut_ptr().cast(), &mut size,
            )
        };
        if code == ERROR_SUCCESS { narrow(&data) } else { String::new() }
    }
}

/// Finds PowerToys through the list of installed programs, then in its usual folders.
pub fn program() -> Result<Option<PathBuf>, String> {
    const INSTALLED: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let mut folders = vec![];
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let Some(key) = Key::open(root, INSTALLED) else { continue };
        for child in key.children() {
            if key.text(&child, "DisplayName").contains("PowerToys") {
                folders.push(PathBuf::from(key.text(&child, "InstallLocation")));
            }
        }
    }
    folders.extend(std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("PowerToys")));
    folders.extend(std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("PowerToys")));
    Ok(folders
        .into_iter()
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(PROGRAM))
        .find(|program| program.is_file()))
}

fn open(event: &str) -> Result<Option<Handle>, String> {
    let name = wide(&format!("Local\\{event}"));
    // SAFETY: a NUL-terminated name; the result is checked and owned by `Handle`.
    let handle = Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) });
    match handle {
        Some(handle) => Ok(Some(handle)),
        None => match last_error() {
            ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(problem("Could not reach PowerToys", code)),
        },
    }
}

pub fn has_event(event: &str) -> Result<bool, String> {
    open(event).map(|found| found.is_some())
}

pub fn signal(event: &str) -> Result<(), String> {
    let event = open(event)?.ok_or("PowerToys stopped listening. Try again.")?;
    // SAFETY: a live event opened with the right to set it.
    match unsafe { SetEvent(event.raw()) } {
        0 => Err(problem("PowerToys did not take the request", last_error())),
        _ => Ok(()),
    }
}

/// PowerToys is already running, so this process only passes the page on and ends.
pub fn open_settings(program: &Path, page: &str) -> Result<(), String> {
    Command::new(program)
        .arg(format!("--open-settings={page}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|_| "PowerToys Settings could not be opened".into())
}
