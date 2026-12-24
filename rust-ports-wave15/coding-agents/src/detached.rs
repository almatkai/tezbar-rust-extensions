//! Starting a program without a window that outlives this extension.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
//! closes, so on Windows Explorer becomes the parent. Elsewhere a process group of its own is enough.
use std::path::Path;

#[cfg(unix)]
pub fn start(program: &Path, arguments: &[&str]) -> Result<(), String> {
    use std::{os::unix::process::CommandExt, process::Stdio};
    let mut command = std::process::Command::new(program);
    if let Ok(path) = std::env::join_paths(crate::kit::search_path()) {
        command.env("PATH", path);
    }
    command.args(arguments).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().map(drop).map_err(|e| e.to_string())
}

/// `arguments` are fixed words of this extension; they never contain spaces or quotes.
#[cfg(windows)]
pub fn start(program: &Path, arguments: &[&str]) -> Result<(), String> {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
            UpdateProcThreadAttribute, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
            PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    let shown = program.to_string_lossy();
    if shown.contains(['\0', '"', '%']) || arguments.iter().any(|a| a.contains(['\0', '"', '%', ' '])) {
        return Err("the path contains a character that Windows cannot pass on".into());
    }
    let words = arguments.join(" ");
    let script = program.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let line = match script {
        true => format!("cmd.exe /d /s /c \"\"{shown}\" {words}\""),
        false => format!("\"{shown}\" {words}"),
    };
    let mut line: Vec<u16> = OsStr::new(&line).encode_wide().chain([0]).collect();
    // Without this the program would get the environment of its new parent.
    let mut environment: Vec<u16> = vec![];
    for (name, value) in std::env::vars_os() {
        environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(value.encode_wide()).chain([0]));
    }
    environment.push(0);
    // SAFETY: every buffer lives until the end of the function; the attribute list is initialised
    // before use and deleted once; all handles are closed.
    unsafe {
        let mut explorer = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut explorer);
        let parent = if explorer == 0 { std::ptr::null_mut() } else { OpenProcess(PROCESS_CREATE_PROCESS, 0, explorer) };
        if parent.is_null() {
            return Err("Windows Explorer is not running".into());
        }
        let mut size = 0;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let attributes = storage.as_mut_ptr().cast();
        let mut created = 0;
        let mut reason = std::io::Error::last_os_error();
        if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) != 0 {
            let mut startup: STARTUPINFOEXW = std::mem::zeroed();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attributes;
            let mut process: PROCESS_INFORMATION = std::mem::zeroed();
            if UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                (&raw const parent).cast(),
                size_of_val(&parent),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) != 0
            {
                created = CreateProcessW(
                    std::ptr::null(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_ptr().cast(),
                    std::ptr::null(),
                    (&raw const startup).cast(),
                    &mut process,
                );
            }
            reason = std::io::Error::last_os_error();
            if created != 0 {
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
            }
            DeleteProcThreadAttributeList(attributes);
        }
        CloseHandle(parent);
        if created == 0 {
            return Err(reason.to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_is_reported() {
        let folder = tempfile::tempdir().unwrap();
        assert!(start(&folder.path().join("missing"), &["dashboard"]).is_err());
    }
}
