//! Starting a program that outlives this extension.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
//! closes. A window started the usual way would be closed with it, so Explorer becomes its parent.
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
        UpdateProcThreadAttribute, CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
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

pub fn start(program: &Path, arguments: &[String]) -> Result<(), String> {
    let program = program.to_string_lossy();
    if program.contains('\0') || arguments.iter().any(|a| a.contains('\0')) {
        return Err("a path contains a character that Windows cannot pass on".into());
    }
    let line = [format!("\"{program}\"")].into_iter().chain(arguments.iter().map(|a| quoted(a))).collect::<Vec<_>>().join(" ");
    let mut line = wide(OsStr::new(&line));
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
        let parent =
            if explorer == 0 { std::ptr::null_mut() } else { OpenProcess(PROCESS_CREATE_PROCESS, 0, explorer) };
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
                    // A terminal file manager cannot start without a console; other programs ignore it.
                    CREATE_NEW_CONSOLE | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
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
    fn arguments_survive_windows_splitting() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted(r"C:\two words\"), r#""C:\two words\\""#);
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
    }

    #[test]
    fn a_missing_program_is_reported() {
        assert!(start(Path::new(r"C:\no such folder\none.exe"), &[]).is_err());
    }
}
