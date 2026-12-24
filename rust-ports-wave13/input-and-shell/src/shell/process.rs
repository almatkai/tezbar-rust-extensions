//! One shell process and everything it starts, held together so that all of it can be stopped.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::PipeReader,
    path::PathBuf,
    process::{Child, Command, Stdio},
};

pub struct Started {
    pub child: Child,
    /// Standard output and errors in the order they were written.
    pub output: PipeReader,
    pub tree: Tree,
}

/// The profile folder that Tezbar passes on. On Windows, `dirs` would ignore that variable.
pub fn home() -> PathBuf {
    let given = std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|path| cfg!(windows) && path.is_dir());
    given.or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir)
}

/// Runs `line` in the user's shell exactly as typed.
pub fn start(line: &str) -> Result<Started, String> {
    let (output, writer) = std::io::pipe().map_err(|_| "Could not read the command's output")?;
    let errors = writer.try_clone().map_err(|_| "Could not read the command's output")?;
    let mut command = shell(line);
    command
        .env_clear()
        .envs(environment())
        .current_dir(home())
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(errors);
    let mut child = command.spawn().map_err(|error| format!("The shell could not start: {error}"))?;
    // Closes this process's copy of the pipe, so that reading ends when the command does.
    drop(command);
    match Tree::hold(&child) {
        Ok(tree) => Ok(Started { child, output, tree }),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

/// The user's own environment. Tezbar gives extensions a reduced one, in which many programs
/// cannot find their settings.
#[cfg(all(windows, not(feature = "fixture-network")))]
pub fn environment() -> BTreeMap<OsString, OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let mut all: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    // SAFETY: the block is a list of zero-terminated strings that ends with an empty one; it is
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
                let mut length = 0;
                while *cursor.add(length) != 0 {
                    length += 1;
                }
                let entry = std::slice::from_raw_parts(cursor, length);
                // Hidden entries such as "=C:=C:\" start with the separator.
                if let Some(split) = entry.iter().skip(1).position(|u| *u == u16::from(b'=')) {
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

#[cfg(all(windows, feature = "fixture-network"))]
pub fn environment() -> BTreeMap<OsString, OsString> {
    std::env::vars_os().collect()
}

/// The login shell adds the rest. Only the language comes from the terminal program, and without
/// it many programs do not expect UTF-8.
#[cfg(not(windows))]
pub fn environment() -> BTreeMap<OsString, OsString> {
    let mut all: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    if !["LANG", "LC_ALL", "LC_CTYPE"].iter().any(|name| all.contains_key(std::ffi::OsStr::new(name))) {
        all.insert("LC_CTYPE".into(), "UTF-8".into());
    }
    all
}

#[cfg(windows)]
pub fn command_prompt() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(root).join(r"System32\cmd.exe")
}

#[cfg(windows)]
fn shell(line: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    // Suspended, so that nothing can be started before the process is held.
    const SUSPENDED: u32 = 0x4;
    let mut command = Command::new(command_prompt());
    // With /s, cmd removes exactly the outer quotes and takes the rest as typed.
    command.raw_arg(format!("/d /s /c \"{line}\"")).creation_flags(NO_WINDOW | SUSPENDED);
    command
}

#[cfg(windows)]
pub struct Tree(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job handle may be used from any thread.
#[cfg(windows)]
unsafe impl Send for Tree {}
#[cfg(windows)]
unsafe impl Sync for Tree {}

#[cfg(windows)]
#[link(name = "ntdll")]
extern "system" {
    fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
}

#[cfg(windows)]
impl Tree {
    fn hold(child: &Child) -> Result<Self, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        const FAILED: &str = "Windows could not keep track of the command, so it was not run";
        // SAFETY: the child handle stays open for the whole call; the job is owned by `tree`.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(FAILED.into());
            }
            let tree = Self(job);
            let process = child.as_raw_handle();
            if !tree.end_with_handle(true)
                || AssignProcessToJobObject(job, process) == 0
                || NtResumeProcess(process) < 0
            {
                return Err(FAILED.into());
            }
            Ok(tree)
        }
    }

    fn end_with_handle(&self, on: bool) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: the structure is plain data and lives through the call.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = if on { JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE } else { 0 };
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ) != 0
        }
    }

    pub fn kill(&self) {
        // SAFETY: the handle is open until drop.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }

    /// Lets programs opened with `start` live on after this value is gone.
    pub fn let_go(&self) {
        self.end_with_handle(false);
    }

    pub fn active(&self) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        // SAFETY: the structure is plain data and lives through the call.
        unsafe {
            let mut usage: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let read = QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                (&raw mut usage).cast(),
                size_of_val(&usage) as u32,
                std::ptr::null_mut(),
            );
            read != 0 && usage.ActiveProcesses > 0
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
fn shell(line: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let program = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut command = Command::new(program);
    // A login, interactive shell knows the user's PATH and aliases.
    command.args(["-l", "-i", "-c", line]).process_group(0);
    command
}

/// The process group of the shell.
#[cfg(not(windows))]
pub struct Tree {
    group: u32,
    ends_with_value: std::sync::atomic::AtomicBool,
}

#[cfg(not(windows))]
impl Tree {
    fn hold(child: &Child) -> Result<Self, String> {
        Ok(Self { group: child.id(), ends_with_value: true.into() })
    }

    fn signal(&self, signal: &str) -> bool {
        Command::new("/bin/kill")
            .args([signal, "--", &format!("-{}", self.group)])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    pub fn kill(&self) {
        self.signal("-KILL");
    }

    pub fn let_go(&self) {
        self.ends_with_value.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn active(&self) -> bool {
        self.signal("-0")
    }
}

#[cfg(not(windows))]
impl Drop for Tree {
    fn drop(&mut self) {
        if self.ends_with_value.load(std::sync::atomic::Ordering::Relaxed) {
            self.kill();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Read;

    fn run(line: &str) -> (Option<i32>, String) {
        let mut started = start(line).expect("cmd starts");
        let mut bytes = vec![];
        started.output.read_to_end(&mut bytes).expect("output");
        (started.child.wait().expect("exit").code(), super::super::decode::decode(&bytes, false, true))
    }

    #[test]
    fn the_line_reaches_cmd_unchanged() {
        assert_eq!(run(r#"echo "a b" & echo it's 100^% ^& more"#).1, "\"a b\" \r\nit's 100% & more\r\n");
        assert_eq!(run("echo oops 1>&2 & exit 7"), (Some(7), "oops  \r\n".into()));
    }

    #[test]
    fn the_users_environment_is_complete() {
        let names: Vec<String> = environment().keys().map(|k| k.to_string_lossy().to_uppercase()).collect();
        for name in ["PATH", "PATHEXT", "COMSPEC", "APPDATA", "LOCALAPPDATA"] {
            assert_eq!(names.iter().filter(|n| *n == name).count(), 1, "{name}");
        }
    }

    #[test]
    fn dropping_the_tree_ends_a_running_command() {
        let begun = std::time::Instant::now();
        let started = start("ping -n 180 127.0.0.1").expect("cmd starts");
        let Started { mut child, mut output, tree } = started;
        assert!(tree.active());
        drop(tree);
        child.wait().expect("exit");
        // The output ends only when ping, the child of cmd, is gone too.
        output.read_to_end(&mut vec![]).expect("output");
        assert!(begun.elapsed().as_secs() < 90, "it ran to its end");
    }
}
