//! A running program and everything it starts, held together so that all of it can be stopped.
//! From the accepted lane `input-and-shell`.
use tokio::process::{Child, Command};

#[cfg(windows)]
const FAILED: &str = "Windows could not keep track of the command, so it was not run";

/// Starts the program and holds its tree. Everything ends when the tree is dropped, unless it was
/// let go before.
pub fn start(command: &mut Command) -> Result<(Child, Tree), String> {
    #[cfg(windows)]
    // Without a window, and suspended: nothing can be started before the program is held.
    command.creation_flags(0x0800_0000 | 0x4);
    #[cfg(not(windows))]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| format!("The program could not start: {error}"))?;
    match Tree::hold(&child) {
        Ok(tree) => Ok((child, tree)),
        Err(error) => {
            let _ = child.start_kill();
            Err(error)
        }
    }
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
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        let process = child.raw_handle().ok_or(FAILED)?;
        // SAFETY: the child handle stays open for the whole call; the job is owned by `tree`.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(FAILED.into());
            }
            let tree = Self(job);
            if !tree.end_with_handle(true) || AssignProcessToJobObject(job, process) == 0 || NtResumeProcess(process) < 0 {
                return Err(FAILED.into());
            }
            Ok(tree)
        }
    }

    fn end_with_handle(&self, on: bool) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: the structure is plain data and lives through the call.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = if on { JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE } else { 0 };
            SetInformationJobObject(self.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) != 0
        }
    }

    /// Lets programs that the command opened live on.
    pub fn let_go(self) {
        self.end_with_handle(false);
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// The process group of the program.
#[cfg(not(windows))]
pub struct Tree(Option<u32>);

#[cfg(not(windows))]
impl Tree {
    fn hold(child: &Child) -> Result<Self, String> {
        Ok(Self(child.id()))
    }

    /// Lets programs that the command opened live on.
    pub fn let_go(mut self) {
        self.0 = None;
    }
}

#[cfg(not(windows))]
impl Drop for Tree {
    fn drop(&mut self) {
        use std::process::Stdio;
        if let Some(group) = self.0 {
            let mut kill = std::process::Command::new("/bin/kill");
            let _ = kill.args(["-KILL", "--", &format!("-{group}")]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}
