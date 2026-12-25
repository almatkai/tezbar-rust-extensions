//! Runs a command that the user wrote, in the folder of a project.
//!
//! On Windows Tezbar ends the job of an extension, and everything in it, soon after the command
//! closes, so an editor started here would close again. There the command gets a console window of
//! its own that belongs to Explorer: it is visible, and the user can close it. On macOS the command
//! runs as a part of this extension and ends with it.
use std::path::Path;
use tezbar_extension_sdk::ExtensionContext;
#[cfg(any(not(windows), feature = "fixture-network"))]
use tezbar_port_kit::ui;

/// A command that is still running after this time is taken for one that stays open.
#[cfg(any(not(windows), feature = "fixture-network"))]
const WAIT: std::time::Duration = std::time::Duration::from_secs(4);

#[cfg(windows)]
fn interpreter() -> String {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{system}\System32\cmd.exe")
}

/// `cmd` takes everything between the outer quotes as it is.
#[cfg(windows)]
fn arguments(command: &str) -> String {
    format!("/d /s /c \"{command}\"")
}

#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn run(_: &ExtensionContext, command: &str, folder: &Path) -> Result<(), String> {
    let line = format!("\"{}\" {}", interpreter(), arguments(command));
    let folder = folder.to_owned();
    crate::kit::blocking(move || detached::start(&line, &folder)).await?
}

#[cfg(all(windows, feature = "fixture-network"))]
fn program(command: &str) -> tokio::process::Command {
    let mut program = tokio::process::Command::new(interpreter());
    program.raw_arg(arguments(command)).creation_flags(0x0800_0000);
    program
}

#[cfg(not(windows))]
fn program(command: &str) -> tokio::process::Command {
    let mut program = tokio::process::Command::new("/bin/sh");
    program.args(["-c", command]);
    // An application started from the Dock does not know where Homebrew puts programs.
    let path = std::env::var("PATH").unwrap_or_default();
    program.env("PATH", format!("{path}:/usr/local/bin:/opt/homebrew/bin"));
    program
}

#[cfg(any(not(windows), feature = "fixture-network"))]
pub async fn run(ctx: &ExtensionContext, command: &str, folder: &Path) -> Result<(), String> {
    use std::process::Stdio;
    let mut program = program(command);
    program.current_dir(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = program.spawn().map_err(|_| "The command could not be started")?;
    let mut work = Box::pin(child.wait_with_output());
    let Ok(done) = tokio::time::timeout(WAIT, &mut work).await else {
        return ctx.spawn(async move {
            let _ = work.await;
        });
    };
    let done = done.map_err(|_| "The command was interrupted")?;
    if done.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&done.stderr);
    let reason = ui::clean_line(reason.lines().find(|line| !line.trim().is_empty()).unwrap_or_default(), 300);
    Err(if reason.is_empty() { "The command ended with an error".into() } else { reason })
}

/// Copied from the accepted `file-tools` lane of wave 13; new is the folder.
#[cfg(windows)]
#[cfg_attr(feature = "fixture-network", allow(dead_code))]
mod detached {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcess, UpdateProcThreadAttribute, CREATE_NEW_CONSOLE,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, STARTUPINFOEXW,
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    pub fn start(line: &str, folder: &Path) -> Result<(), String> {
        let folder = wide(folder.as_os_str());
        let mut line = wide(OsStr::new(line));
        // Without this the program would get the environment of its new parent.
        let mut environment: Vec<u16> = vec![];
        for (name, value) in std::env::vars_os() {
            environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(value.encode_wide()).chain([0]));
        }
        environment.push(0);
        let width = u32::try_from(size_of::<STARTUPINFOEXW>()).map_err(|_| "Windows refused the command")?;
        // SAFETY: every buffer lives until the end of the function; the attribute list is
        // initialised before use and deleted once; all handles are closed.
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
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) != 0 {
                let mut startup: STARTUPINFOEXW = std::mem::zeroed();
                startup.StartupInfo.cb = width;
                startup.lpAttributeList = attributes;
                let mut process: PROCESS_INFORMATION = std::mem::zeroed();
                let parent_attribute = PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize;
                if UpdateProcThreadAttribute(attributes, 0, parent_attribute, (&raw const parent).cast(), size_of_val(&parent), std::ptr::null_mut(), std::ptr::null()) != 0 {
                    created = CreateProcessW(
                        std::ptr::null(),
                        line.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        CREATE_NEW_CONSOLE | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                        environment.as_ptr().cast(),
                        folder.as_ptr(),
                        (&raw const startup).cast(),
                        &mut process,
                    );
                }
                if created != 0 {
                    CloseHandle(process.hThread);
                    CloseHandle(process.hProcess);
                }
                DeleteProcThreadAttributeList(attributes);
            }
            CloseHandle(parent);
            if created == 0 { Err("Windows could not start the command".into()) } else { Ok(()) }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn a_missing_program_is_reported() {
            let folder = std::env::temp_dir();
            assert!(super::start("\"C:\\no such folder\\none.exe\"", &folder).is_err());
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn the_command_stays_as_it_was_written() {
        assert_eq!(super::arguments("code \"a b\" && echo x"), "/d /s /c \"code \"a b\" && echo x\"");
    }
}
