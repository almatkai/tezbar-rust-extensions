//! Command-line programs: argument lists only, a time limit, bounded output, and no process
//! left behind when the caller goes away.
use crate::places;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const LIMIT: usize = 512 * 1024;

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Ends the program and everything it started, unless it already finished by itself. This must
/// not wait for anything: the extension answers on a single thread.
#[cfg(windows)]
struct Tree {
    armed: bool,
    job: Option<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: the new job handle is owned here, and the child's handle is open while it is used.
        let job = unsafe {
            CreateJobObjectW(None, None).ok().map(|job| OwnedHandle::from_raw_handle(job.0)).filter(|job| {
                let process = child.raw_handle();
                process.is_some_and(|process| AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(process)).is_ok())
            })
        };
        Self { armed: true, job }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        if let Some(job) = self.job.as_ref().filter(|_| self.armed) {
            let job = windows::Win32::Foundation::HANDLE(job.as_raw_handle());
            // SAFETY: the job is owned by `self` and still open.
            let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(job, 1) };
        }
    }
}

#[cfg(unix)]
struct Tree {
    armed: bool,
    group: Option<u32>,
}

#[cfg(unix)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        Self { armed: true, group: child.id() }
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(group) = self.group.filter(|_| self.armed) {
            let mut killer = std::process::Command::new("/bin/kill");
            killer.args(["-KILL", "--", &format!("-{group}")]);
            let _ = killer.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

fn command(program: &Path, args: &[&str], folder: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(folder)
        .envs(places::environment())
        // Never wait for an answer that nobody can type.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    command
}

/// Reads to the end, keeping only the first part, so that the program never blocks on a full pipe.
async fn read(mut from: impl AsyncRead + Unpin) -> Vec<u8> {
    let (mut kept, mut buffer) = (Vec::new(), vec![0u8; 16 * 1024]);
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let room = LIMIT.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
    kept
}

pub async fn capture(program: &Path, args: &[&str], folder: &Path, limit: Duration) -> Result<Output, String> {
    let name = places::name(program);
    let mut child = command(program, args, folder).spawn().map_err(|e| format!("{name} could not start: {e}"))?;
    let mut tree = Tree::of(&child);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{name} could not start"));
    };
    let work = async { tokio::join!(read(out), read(err), child.wait()) };
    let (stdout, stderr, status) = tokio::time::timeout(limit, work)
        .await
        .map_err(|_| format!("{name} did not finish within {} seconds", limit.as_secs()))?;
    tree.armed = false;
    Ok(Output {
        success: status.map_err(|e| e.to_string())?.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// The last part of a running program's output.
#[derive(Clone, Default)]
pub struct Tail(Arc<Mutex<Vec<u8>>>);

impl Tail {
    const KEEP: usize = 48 * 1024;

    fn push(&self, bytes: &[u8]) {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.extend_from_slice(bytes);
        if kept.len() > 2 * Self::KEEP {
            let extra = kept.len() - Self::KEEP;
            kept.drain(..extra);
        }
    }

    pub fn text(&self) -> String {
        let kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let start = kept.len().saturating_sub(Self::KEEP);
        without_colours(&String::from_utf8_lossy(&kept[start..]))
    }
}

/// Runs a program and passes its output on while it works. `Ok` is its exit code.
pub async fn follow(program: &Path, args: &[&str], folder: &Path, limit: Duration, tail: Tail) -> Result<i32, String> {
    async fn copy(mut from: impl AsyncRead + Unpin, tail: &Tail) {
        let mut buffer = vec![0u8; 8 * 1024];
        while let Ok(count @ 1..) = from.read(&mut buffer).await {
            tail.push(&buffer[..count]);
        }
    }
    let name = places::name(program);
    let mut child = command(program, args, folder)
        .env("NO_COLOR", "1")
        .spawn()
        .map_err(|e| format!("{name} could not start: {e}"))?;
    let mut tree = Tree::of(&child);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{name} could not start"));
    };
    let work = async { tokio::join!(copy(out, &tail), copy(err, &tail), child.wait()).2 };
    let status = tokio::time::timeout(limit, work)
        .await
        .map_err(|_| format!("Stopped after {} minutes", limit.as_secs() / 60))?
        .map_err(|e| e.to_string())?;
    tree.armed = false;
    Ok(status.code().unwrap_or(-1))
}

/// Removes terminal escape sequences and other control characters.
pub fn without_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {}
            }
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_codes_are_removed() {
        assert_eq!(without_colours("\u{1b}[32mготово\u{1b}[0m\r\n\u{1b}]0;title\u{7}ok"), "готово\nok");
        assert_eq!(without_colours("\u{1b}["), "");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let cmd = places::system_root().join("System32").join("cmd.exe");
        // The inner shell writes the file only if it outlives the outer one.
        let line = ["/c", "cmd", "/c", "ping -n 4 127.0.0.1 >nul & echo x>late.txt"];
        let began = std::time::Instant::now();
        let end = capture(&cmd, &line, temp.path(), Duration::from_secs(1)).await;
        assert!(end.is_err_and(|reason| reason.contains("within 1 seconds")));
        assert!(began.elapsed() < Duration::from_millis(2500), "{:?}", began.elapsed());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!temp.path().join("late.txt").exists());
    }

    #[test]
    fn only_the_end_of_long_output_is_kept() {
        let tail = Tail::default();
        for _ in 0..40 {
            tail.push(&[b'a'; 8 * 1024]);
        }
        tail.push("конец".as_bytes());
        let text = tail.text();
        assert!(text.ends_with("конец") && text.len() <= Tail::KEEP);
    }
}