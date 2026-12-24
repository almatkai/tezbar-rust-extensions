//! Starting a program that outlives this extension.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
//! closes. A window started the usual way would be closed with it, so Explorer becomes its parent.
use crate::dated_folder::Launch;
use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess, UpdateProcThreadAttribute,
        CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS,
        PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
    },
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
};

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Quotes one argument the way Windows programs split them again.
fn quoted(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    let (mut out, mut slashes) = (String::from("\""), 0);
    for c in argument.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes));
    out.push('"');
    out
}

pub fn start(launch: &Launch) -> Result<(), String> {
    let program = launch.program.to_string_lossy();
    let folder = launch.folder.as_os_str();
    if program.contains('\0') || folder.encode_wide().any(|c| c == 0) || launch.arguments.iter().any(|a| a.contains('\0')) {
        return Err("a path contains a character that Windows cannot pass on".into());
    }
    let line = match &launch.raw {
        Some(raw) => format!("\"{program}\" {raw}"),
        None => std::iter::once(format!("\"{program}\"")).chain(launch.arguments.iter().map(|a| quoted(a))).collect::<Vec<_>>().join(" "),
    };
    let mut line = wide(OsStr::new(&line));
    let folder = wide(folder);
    // Without this the program would get the environment of its new parent.
    let mut environment: Vec<u16> = vec![];
    let extra = launch.variables.iter().map(|(name, value)| (name.into(), value.into()));
    for (name, value) in std::env::vars_os().chain(extra) {
        environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(value.encode_wide()).chain([0]));
    }
    environment.push(0);
    // A console program needs its own window; a helper needs none.
    let window = if launch.raw.is_some() { CREATE_NO_WINDOW } else { CREATE_NEW_CONSOLE };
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
                    window | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_ptr().cast(),
                    folder.as_ptr(),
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
    use std::path::PathBuf;

    #[test]
    fn arguments_survive_windows_splitting() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted(r"C:\two words\"), r#""C:\two words\\""#);
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
    }

    #[test]
    fn a_helper_runs_in_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("100% %TEMP% папка & co");
        std::fs::create_dir(&folder).unwrap();
        let program = PathBuf::from(std::env::var_os("ComSpec").unwrap());
        let launch = Launch {
            program,
            folder: folder.clone(),
            raw: Some("/d /c echo %TEZBAR_TEST_WORD%> marker.txt".into()),
            variables: vec![("TEZBAR_TEST_WORD".into(), "done".into())],
            ..Launch::default()
        };
        start(&launch).unwrap();
        let marker = folder.join("marker.txt");
        let written = || std::fs::read_to_string(&marker).is_ok_and(|text| text.trim() == "done");
        for _ in 0..200 {
            if written() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(written(), "The program did not run in its folder");
    }

    #[test]
    fn a_missing_program_is_reported() {
        let launch = Launch { program: r"C:\no such folder\none.exe".into(), folder: std::env::temp_dir(), ..Launch::default() };
        assert!(start(&launch).is_err());
    }
}
