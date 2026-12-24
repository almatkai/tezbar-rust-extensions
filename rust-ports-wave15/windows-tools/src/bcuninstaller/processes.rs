//! Programs that still run from the folder of an application, and closing them.
//!
//! A build for the protocol tests sees only programs below the test's own home folder.
use crate::places;
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub id: u32,
    pub path: PathBuf,
}

/// The folder in a form that can be compared.
fn plain(path: &Path) -> PathBuf {
    PathBuf::from(path.components().collect::<PathBuf>().to_string_lossy().to_lowercase())
}

/// The folder of one application, or `None` for a folder that holds more than that, such as
/// `C:\Program Files`. Programs there have nothing to do with the uninstall.
pub fn own_folder(location: &str) -> Option<PathBuf> {
    let path = Path::new(location.trim().trim_matches('"'));
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let folder = plain(path);
    let windows = plain(&places::system_root());
    let mut shared = vec![places::home(), places::roaming_data(), places::local_data().join("Programs"), places::machine("ProgramData")];
    for files in places::program_files() {
        shared.extend([files.join("Common Files"), files.join("WindowsApps")]);
    }
    let holds_more = shared.iter().any(|place| plain(place).starts_with(&folder)) || windows.starts_with(&folder);
    (!holds_more && !folder.starts_with(&windows)).then_some(folder)
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: made only from a handle that was opened, and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn open(id: u32, rights: u32) -> Option<Handle> {
    // SAFETY: plain values only.
    let handle = unsafe { OpenProcess(rights, 0, id) };
    (!handle.is_null()).then(|| Handle(handle))
}

fn program_of(process: &Handle) -> Option<PathBuf> {
    let mut name = vec![0u16; 32_768];
    let mut length = name.len() as u32;
    // SAFETY: the handle is open and the buffer is as long as stated.
    let known = unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut length) } != 0;
    let path = PathBuf::from(String::from_utf16_lossy(name.get(..length as usize)?));
    let visible = !cfg!(feature = "fixture-network") || plain(&path).starts_with(plain(&places::home()));
    (known && visible).then_some(path)
}

pub fn running(folders: &[PathBuf]) -> Result<Vec<Running>, String> {
    let mut found = vec![];
    if folders.is_empty() {
        return Ok(found);
    }
    // SAFETY: the structure states its own size, and the handle is closed by its owner.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(format!("Running programs could not be listed: {}", std::io::Error::last_os_error()));
        }
        let snapshot = Handle(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot.0, &mut entry) != 0;
        while more {
            let id = entry.th32ProcessID;
            let path = open(id, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|process| program_of(&process));
            if let Some(path) = path.filter(|path| folders.iter().any(|folder| plain(path).starts_with(folder))) {
                found.push(Running { id, path });
            }
            more = Process32NextW(snapshot.0, &mut entry) != 0;
        }
    }
    Ok(found)
}

/// Ends one of the programs found before. `false` when it still runs afterwards.
pub fn end(program: &Running) -> bool {
    let Some(process) = open(program.id, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) else {
        // Gone already, or it belongs to someone else.
        let there = open(program.id, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|process| program_of(&process));
        return there.as_ref() != Some(&program.path);
    };
    // Windows gives the number of an ended program to a new one.
    if program_of(&process).as_ref() != Some(&program.path) {
        return true;
    }
    // SAFETY: the handle is open with the rights that both calls need.
    unsafe {
        TerminateProcess(process.0, 1);
        WaitForSingleObject(process.0, 5000) == WAIT_OBJECT_0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_folders_belong_to_no_application() {
        let files = places::machine("Program Files");
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        for wrong in [
            String::new(),
            "\"\"".into(),
            "relative\\app".into(),
            text(places::machine("")),
            text(files.clone()),
            text(files.join("Common Files")),
            text(places::home()),
            text(places::home().join("AppData")),
            text(places::local_data()),
            text(places::local_data().join("Programs")).to_uppercase(),
            text(places::system_root()),
            text(places::system_root().join("System32")),
            text(files.join("App").join("..")),
        ] {
            assert_eq!(own_folder(&wrong), None, "{wrong}");
        }
        let app = text(files.join("App"));
        assert_eq!(own_folder(&format!("\"{app}\\\"")), Some(plain(Path::new(&app))));
        assert!(own_folder(&text(places::local_data().join("Programs").join("Код"))).is_some());
    }

    #[test]
    fn our_own_process_is_found_by_its_folder() {
        let own = std::env::current_exe().unwrap();
        let found = running(&[plain(own.parent().unwrap())]).unwrap();
        assert!(cfg!(feature = "fixture-network") || found.iter().any(|p| p.id == std::process::id()));
        assert_eq!(running(&[]).unwrap(), []);
    }
}
