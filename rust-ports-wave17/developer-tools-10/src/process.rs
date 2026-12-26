//! Command-line programs: argument lists only, a time limit, bounded output, and nothing left
//! running when the caller goes away.
use crate::{kit::Fault, places};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// How many bytes of each output stream are kept.
const KEEP: usize = 256 * 1024;

/// Ends a program and everything it started, unless it already finished by itself. On Windows
/// npm is a script, so the program that does the work is a grandchild.
#[cfg(windows)]
struct Tree {
    armed: bool,
    job: Option<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: the new job handle is owned here, and the child's handle is open while it is used.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            (!raw.is_null())
                .then(|| OwnedHandle::from_raw_handle(raw))
                .filter(|job| child.raw_handle().is_some_and(|process| AssignProcessToJobObject(job.as_raw_handle(), process) != 0))
        };
        Self { armed: true, job }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        if let Some(job) = self.job.as_ref().filter(|_| self.armed) {
            // SAFETY: the job is owned by `self` and still open.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(job.as_raw_handle(), 1) };
        }
    }
}

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// What the program said about a failure, on one line.
    pub fn reason(&self) -> String {
        let said = [&self.stderr, &self.stdout].into_iter().map(|text| text.trim()).find(|text| !text.is_empty()).unwrap_or("it gave no reason");
        tezbar_port_kit::ui::clean_line(said, 500)
    }
}

/// Runs a program to its end.
pub async fn run(program: &Path, args: &[&str], folder: PathBuf, limit: Duration) -> Result<Output, Fault> {
    let name = program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut command = Command::new(program);
    command.args(args).current_dir(folder).envs(places::environment(program));
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|error| Fault::from(format!("{name} could not start: {error}")))?;
    // On macOS npm replaces its own launcher, so ending the child is enough; see `kill_on_drop`.
    #[cfg(windows)]
    let mut tree = Tree::of(&child);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{name} could not start").into());
    };
    let work = async { tokio::join!(child.wait(), drain(out), drain(err)) };
    let (status, stdout, stderr) =
        tokio::time::timeout(limit, work).await.map_err(|_| Fault::from(format!("{name} did not finish within {} seconds, so it was stopped", limit.as_secs())))?;
    #[cfg(windows)]
    {
        tree.armed = false;
    }
    let success = status.map_err(|error| Fault::from(error.to_string()))?.success();
    Ok(Output { success, stdout, stderr })
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin) -> String {
    let (mut kept, mut buffer) = (vec![], vec![0u8; 16 * 1024]);
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let room = KEEP.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
    plain(&String::from_utf8_lossy(&kept))
}

/// Text without the colours and other controls of a terminal.
fn plain(text: &str) -> String {
    let (mut out, mut chars) = (String::with_capacity(text.len()), text.chars());
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.next() == Some('[') {
                    while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_codes_are_removed() {
        assert_eq!(plain("\u{1b}[32mГотово\u{1b}[0m\r\nok 🚀"), "Готово\nok 🚀");
        assert_eq!(plain("\u{1b}[a\0b\u{1b}"), "b");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree() {
        let cmd = PathBuf::from(std::env::var_os("SYSTEMROOT").unwrap()).join("System32").join("cmd.exe");
        let temp = tempfile::tempdir().unwrap();
        let done = run(&cmd, &["/c", "echo no& exit 3"], temp.path().into(), Duration::from_secs(20)).await.unwrap();
        assert_eq!((done.success, done.reason()), (false, "no".into()));
        // The inner shell writes the file only if it outlives the outer one.
        let line = "ping -n 3 127.0.0.1 >nul & echo x>late.txt";
        assert!(run(&cmd, &["/c", "cmd", "/c", line], temp.path().into(), Duration::from_secs(1)).await.is_err());
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!temp.path().join("late.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_is_run_and_ended() {
        let (shell, temp) = (Path::new("/bin/sh"), tempfile::tempdir().unwrap());
        let done = run(shell, &["-c", "echo да; echo no >&2; exit 3"], temp.path().into(), Duration::from_secs(20)).await.unwrap();
        assert_eq!((done.success, done.stdout.as_str(), done.reason()), (false, "да\n", "no".into()));
        assert!(run(shell, &["-c", "exec sleep 20"], temp.path().into(), Duration::from_secs(1)).await.is_err());
    }
}
