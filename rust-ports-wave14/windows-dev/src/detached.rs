//! Starting a program that outlives this extension.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
//! closes. A window started the usual way would be closed with it, so Explorer becomes its parent.
use crate::places;
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcess,
        UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
        STARTUPINFOEXW,
    },
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
};

pub fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Joins arguments the way Windows programs split them again.
pub fn command_line<S: AsRef<str>>(arguments: &[S]) -> String {
    arguments.iter().map(|a| quoted(a.as_ref())).collect::<Vec<_>>().join(" ")
}

fn quoted(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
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

pub struct Launch {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub folder: Option<PathBuf>,
    /// A console program gets a window of its own; without this it stays invisible.
    pub console: bool,
}

impl Launch {
    pub fn new<S: Into<String>>(program: &Path, arguments: impl IntoIterator<Item = S>) -> Self {
        Self { program: program.to_owned(), arguments: arguments.into_iter().map(Into::into).collect(), folder: None, console: true }
    }

    /// Starts the program and leaves it alone.
    pub async fn start(self) -> Result<(), String> {
        self.wait(None).await.map(|_| ())
    }

    /// Starts the program and, with a limit, waits for its exit code.
    pub async fn wait(self, limit: Option<Duration>) -> Result<Option<u32>, String> {
        let name = places::name(&self.program);
        tokio::task::spawn_blocking(move || self.run(limit))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|reason| format!("{name} could not start: {reason}"))
    }

    fn run(&self, limit: Option<Duration>) -> Result<Option<u32>, String> {
        let program = self.program.to_string_lossy();
        if program.contains(['\0', '"']) || self.arguments.iter().any(|a| a.contains('\0')) {
            return Err("a path contains a character that Windows cannot pass on".into());
        }
        let mut line = wide(OsStr::new(&format!("\"{program}\" {}", command_line(&self.arguments))));
        let folder = self.folder.as_ref().map(|f| wide(f.as_os_str()));
        // Without this the program would get the environment of its new parent.
        let mut variables: std::collections::BTreeMap<_, _> = std::env::vars_os().collect();
        for (name, value) in places::environment() {
            variables.retain(|known, _| !known.eq_ignore_ascii_case(name));
            variables.insert(name.into(), value);
        }
        let mut environment: Vec<u16> = vec![];
        for (name, value) in variables {
            environment.extend(name.encode_wide().chain([u16::from(b'=')]).chain(value.encode_wide()).chain([0]));
        }
        environment.push(0);
        let flags = if self.console { CREATE_NEW_CONSOLE } else { CREATE_NO_WINDOW };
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
            let mut outcome = Err(std::io::Error::last_os_error().to_string());
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) != 0 {
                let mut startup: STARTUPINFOEXW = std::mem::zeroed();
                startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                startup.lpAttributeList = attributes;
                let mut process: PROCESS_INFORMATION = std::mem::zeroed();
                let created = UpdateProcThreadAttribute(
                    attributes,
                    0,
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                    (&raw const parent).cast(),
                    size_of_val(&parent),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
                    && CreateProcessW(
                        std::ptr::null(),
                        line.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        flags | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                        environment.as_ptr().cast(),
                        folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
                        (&raw const startup).cast(),
                        &mut process,
                    ) != 0;
                outcome = if created {
                    let code = limit.map(|limit| {
                        let mut code = 0;
                        let ended = WaitForSingleObject(process.hProcess, limit.as_millis() as u32) == WAIT_OBJECT_0
                            && GetExitCodeProcess(process.hProcess, &mut code) != 0;
                        if ended { code } else { u32::MAX }
                    });
                    CloseHandle(process.hThread);
                    CloseHandle(process.hProcess);
                    Ok(code)
                } else {
                    Err(std::io::Error::last_os_error().to_string())
                };
                DeleteProcThreadAttributeList(attributes);
            }
            CloseHandle(parent);
            outcome
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_windows_splitting() {
        assert_eq!(command_line(&["plain", "", r"C:\two words\", r#"say "hi""#]), r#"plain "" "C:\two words\\" "say \"hi\"""#);
    }

    #[tokio::test]
    async fn a_missing_program_is_reported() {
        let launch = Launch::new(Path::new(r"C:\no such folder\none.exe"), Vec::<String>::new());
        assert!(launch.start().await.is_err_and(|reason| reason.starts_with("none.exe could not start")));
    }
}
