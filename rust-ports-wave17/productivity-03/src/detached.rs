//! Starting a program that outlives this extension on Windows.
//!
//! Tezbar runs an extension inside a job and ends the whole job soon after the command closes.
//! A program started the usual way would end with it, so Explorer becomes its parent.
#![cfg_attr(feature = "fixture-network", allow(dead_code))]
use crate::win::{problem, Handle};
use std::{ffi::OsStr, mem::size_of, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::HANDLE,
        System::Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess,
            UpdateProcThreadAttribute, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    },
};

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

/// The variables of this process. Without them the program would get those of its new parent.
fn environment() -> Vec<u16> {
    let mut block = vec![];
    for (name, value) in std::env::vars_os() {
        block.extend(name.encode_wide().chain([u16::from(b'=')]).chain(value.encode_wide()).chain([0]));
    }
    block.push(0);
    block
}

pub fn start(program: &Path, arguments: &[String]) -> Result<(), String> {
    const FAILED: &str = "The program could not start";
    let name = program.to_string_lossy();
    if name.contains('\0') || arguments.iter().any(|a| a.contains('\0')) {
        return Err("A path contains a character that Windows cannot pass on".into());
    }
    let line = [format!("\"{name}\"")].into_iter().chain(arguments.iter().map(|a| quoted(a))).collect::<Vec<_>>();
    let mut line: Vec<u16> = OsStr::new(&line.join(" ")).encode_wide().chain([0]).collect();
    let environment = environment();
    // SAFETY: every buffer lives until the end of the function; the attribute list is initialised
    // before use and deleted once; all handles are closed.
    unsafe {
        let mut explorer = 0;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut explorer));
        let parent = OpenProcess(PROCESS_CREATE_PROCESS, false, explorer)
            .map(Handle::new)
            .map_err(|_| "Windows Explorer is not running")?;
        let parent_handle: HANDLE = parent.raw();
        let mut size = 0;
        // The first call only asks for the size and always fails.
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let attributes = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(attributes), 1, None, &mut size).map_err(problem(FAILED))?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes;
        let mut process = PROCESS_INFORMATION::default();
        let outcome = UpdateProcThreadAttribute(
            attributes,
            0,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
            Some((&raw const parent_handle).cast()),
            size_of::<HANDLE>(),
            None,
            None,
        )
        .and_then(|()| {
            CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                Some(environment.as_ptr().cast()),
                PCWSTR::null(),
                (&raw const startup).cast(),
                &mut process,
            )
        });
        DeleteProcThreadAttributeList(attributes);
        outcome.map_err(problem(FAILED))?;
        drop((Handle::new(process.hThread), Handle::new(process.hProcess)));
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
}
