//! Starting a program that outlives this extension, with or without administrator rights.
//!
//! Tezbar runs an extension inside a Windows job and ends the whole job soon after the command
//! closes. A window started the usual way would be closed with it, so Explorer becomes its parent.
//!
//! For administrator rights Windows has to show its question. That is done by a second run of our
//! own program, also below Explorer, so that neither the question nor the program ends with the
//! command. See `helper`.
use crate::{kit, places};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tezbar_port_kit::ui;
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcess,
        UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
        STARTF_USESHOWWINDOW, STARTUPINFOEXW,
    },
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_SHOWMAXIMIZED},
};

const HELPER: &str = "--start-as-administrator";
/// Marks an exit code of the helper that is a Windows error of its own.
const REFUSED: u32 = 0x2000_0000;
const ERROR_CANCELLED: u32 = 1223;
pub const DECLINED: &str = "Nothing was started, because administrator rights were not granted";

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub program: PathBuf,
    /// The arguments as one line, already quoted.
    pub line: String,
    pub folder: Option<PathBuf>,
    /// A console program gets a window of its own; without this it stays invisible.
    pub console: bool,
    pub maximized: bool,
}

impl Launch {
    pub fn new<S: AsRef<str>>(program: &Path, arguments: &[S]) -> Self {
        Self { program: program.to_owned(), line: command_line(arguments), ..Self::default() }
    }

    /// Starts the program and leaves it alone.
    pub async fn start(self) -> Result<(), String> {
        self.wait(None).await.map(|_| ())
    }

    /// Starts the program with administrator rights. Windows asks the user first. With a limit
    /// the answer is the program's exit code.
    pub async fn elevated(self, limit: Option<Duration>) -> Result<u32, String> {
        let name = places::name(&self.program);
        let own = std::env::current_exe().map_err(|e| e.to_string())?;
        let order = json!({"program": self.program.to_string_lossy(), "line": self.line, "wait": limit.is_some(), "visible": self.console});
        let helper = Self::new(&own, &[HELPER, &order.to_string()]);
        // The question itself can stay open for two minutes.
        let patience = limit.unwrap_or_default() + Duration::from_secs(150);
        let code = helper.wait(Some(patience)).await?.unwrap_or_default();
        match code ^ REFUSED {
            ERROR_CANCELLED => Err(DECLINED.into()),
            reason if reason < 0x1_0000 => {
                Err(format!("{name} could not start: {}", std::io::Error::from_raw_os_error(reason as i32)))
            }
            _ if code == u32::MAX => Err(format!("{name} did not finish in time")),
            _ => Ok(code),
        }
    }

    /// Starts the program and, with a limit, waits for its exit code.
    async fn wait(self, limit: Option<Duration>) -> Result<Option<u32>, String> {
        let name = places::name(&self.program);
        kit::blocking(move || self.run(limit)).await?.map_err(|reason| format!("{name} could not start: {reason}"))
    }

    fn run(&self, limit: Option<Duration>) -> Result<Option<u32>, String> {
        let program = self.program.to_string_lossy();
        if program.contains(['\0', '"']) || self.line.contains('\0') {
            return Err("a path contains a character that Windows cannot pass on".into());
        }
        let line = format!("\"{program}\" {}", self.line);
        if line.encode_utf16().count() > 32_000 {
            return Err("the command is too long for Windows".into());
        }
        let mut line = wide(OsStr::new(&line));
        let folder = self.folder.as_ref().map(|f| wide(f.as_os_str()));
        // Without this the program would get the environment of its new parent.
        let mut environment: Vec<u16> = vec![];
        for (name, value) in environment_of_the_user() {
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
                if self.maximized {
                    startup.StartupInfo.dwFlags = STARTF_USESHOWWINDOW;
                    startup.StartupInfo.wShowWindow = SW_SHOWMAXIMIZED as u16;
                }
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

/// The environment that a program gets when the user starts it from the desktop. Ours is reduced.
#[cfg(not(feature = "fixture-network"))]
fn environment_of_the_user() -> BTreeMap<OsString, OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let mut all: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    // SAFETY: the block is a list of zero-terminated texts that ends with an empty one; it is
    // read only up to that end and freed once.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) == 0 {
            return all;
        }
        let mut block = std::ptr::null_mut();
        if CreateEnvironmentBlock(&mut block, token, 0) != 0 {
            let mut cursor = block as *const u16;
            while *cursor != 0 {
                let length = (0..).take_while(|at| *cursor.add(*at) != 0).count();
                let entry = std::slice::from_raw_parts(cursor, length);
                // Hidden entries such as "=C:=C:\" start with the separator.
                if let Some(split) = entry.iter().skip(1).position(|unit| *unit == u16::from(b'=')) {
                    let name = OsString::from_wide(&entry[..split + 1]);
                    all.retain(|known, _| !known.eq_ignore_ascii_case(&name));
                    all.insert(name, OsString::from_wide(&entry[split + 2..]));
                }
                cursor = cursor.add(length + 1);
            }
            DestroyEnvironmentBlock(block);
        }
        CloseHandle(token);
    }
    all
}

#[cfg(feature = "fixture-network")]
fn environment_of_the_user() -> BTreeMap<OsString, OsString> {
    std::env::vars_os().collect()
}

/// The second run of our own program: carries out one order of `Launch::elevated` and ends.
/// `None` when this is an ordinary start.
pub fn helper() -> Option<i32> {
    let mut arguments = std::env::args().skip(1);
    if arguments.next()? != HELPER {
        return None;
    }
    let order: Value = arguments.next().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let code = administrator::run(&order).unwrap_or_else(|reason| REFUSED | (reason & 0xffff));
    Some(code as i32)
}

#[cfg(not(feature = "fixture-network"))]
mod administrator {
    use super::{ui, wide, Value};
    use std::ffi::OsStr;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_HIDE, SW_SHOWNORMAL};

    pub fn run(order: &Value) -> Result<u32, u32> {
        let [program, line, verb] = [ui::text(order, "program"), ui::text(order, "line"), "runas"].map(|text| wide(OsStr::new(text)));
        // SAFETY: a zeroed structure is valid here, all texts end with a zero and outlive the
        // call, and the process handle is closed once.
        unsafe {
            let mut start: SHELLEXECUTEINFOW = std::mem::zeroed();
            start.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            start.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
            // Without a window in front, Windows' question would only blink in the taskbar.
            start.hwnd = GetForegroundWindow();
            (start.lpVerb, start.lpFile, start.lpParameters) = (verb.as_ptr(), program.as_ptr(), line.as_ptr());
            start.nShow = if order["visible"] == true { SW_SHOWNORMAL } else { SW_HIDE };
            if ShellExecuteExW(&mut start) == 0 {
                return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(1) as u32);
            }
            let mut code = 0;
            if !start.hProcess.is_null() {
                if order["wait"] == true {
                    WaitForSingleObject(start.hProcess, INFINITE);
                    GetExitCodeProcess(start.hProcess, &mut code);
                }
                CloseHandle(start.hProcess);
            }
            Ok(code)
        }
    }
}

/// In tests nobody is asked and no rights change: a file in the test's home folder is the answer.
#[cfg(feature = "fixture-network")]
mod administrator {
    use super::{places, ui, Value, ERROR_CANCELLED};
    use std::os::windows::process::CommandExt;

    pub fn run(order: &Value) -> Result<u32, u32> {
        if places::home().join("decline-administrator").exists() {
            return Err(ERROR_CANCELLED);
        }
        let mut command = std::process::Command::new(ui::text(order, "program"));
        command.raw_arg(ui::text(order, "line")).env("TEZBAR_FIXTURE_ADMINISTRATOR", "yes").creation_flags(0x0800_0000);
        let mut child = command.spawn().map_err(|e| e.raw_os_error().unwrap_or(1) as u32)?;
        if order["wait"] != true {
            return Ok(0);
        }
        child.wait().map(|status| status.code().unwrap_or(1) as u32).map_err(|_| 1)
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
        let launch = Launch::new(Path::new(r"C:\no such folder\none.exe"), &["x"]);
        assert!(launch.start().await.is_err_and(|reason| reason.starts_with("none.exe could not start")));
        let launch = Launch::new(Path::new(r"C:\none.exe"), &["ж".repeat(40_000)]);
        assert!(launch.start().await.is_err_and(|reason| reason.contains("too long")));
    }

    #[cfg(not(feature = "fixture-network"))]
    #[test]
    fn the_users_environment_is_complete() {
        let all = environment_of_the_user();
        let has = |name: &str| all.keys().any(|known| known.eq_ignore_ascii_case(name));
        assert!(["Path", "ProgramFiles", "LocalAppData", "PATHEXT"].iter().all(|name| has(name)));
    }
}
