//! Command-line programs: argument lists only, a time limit, bounded output, and nothing left
//! running when the caller goes away.
use crate::{kit::lock, places};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Ends a program and everything it started, unless it already finished by itself.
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
            (!raw.is_null()).then(|| OwnedHandle::from_raw_handle(raw)).filter(|job| {
                child.raw_handle().is_some_and(|process| AssignProcessToJobObject(job.as_raw_handle(), process) != 0)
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
            // SAFETY: the job is owned by `self` and still open.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(job.as_raw_handle(), 1) };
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

/// The last part of what a running program has printed.
#[derive(Clone, Default)]
pub struct Tail(Arc<Mutex<Vec<u8>>>);

impl Tail {
    const KEEP: usize = 24 * 1024;

    pub fn push(&self, bytes: &[u8]) {
        let mut kept = lock(&self.0);
        kept.extend_from_slice(bytes);
        if kept.len() > 2 * Self::KEEP {
            let extra = kept.len() - Self::KEEP;
            kept.drain(..extra);
        }
    }

    pub fn text(&self) -> String {
        let kept = lock(&self.0);
        let start = kept.len().saturating_sub(Self::KEEP);
        plain(&String::from_utf8_lossy(&kept[start..]))
    }
}

pub struct Output {
    pub success: bool,
    /// The exit code as an unsigned number, the way Windows documents its error codes.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub code: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn text(&self) -> String {
        plain(&String::from_utf8_lossy(&self.stdout))
    }

    /// What the program said about a failure, on one line.
    pub fn reason(&self) -> String {
        let said = [&self.stderr, &self.stdout].map(|bytes| plain(&String::from_utf8_lossy(bytes)));
        let said = said.iter().map(|t| t.trim()).find(|t| !t.is_empty()).unwrap_or("it gave no reason");
        tezbar_port_kit::ui::clean_line(said, 400)
    }
}

/// One start of a program.
pub struct Call {
    command: Command,
    name: String,
    limit: Duration,
    keep: usize,
    tail: Tail,
}

impl Call {
    pub fn new<S: AsRef<OsStr>>(program: &Path, args: impl IntoIterator<Item = S>) -> Self {
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(places::environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        #[cfg(unix)]
        command.process_group(0);
        let name = program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Self { command, name, limit: Duration::from_secs(20), keep: 2 * 1024 * 1024, tail: Tail::default() }
    }

    pub fn seconds(mut self, limit: u64) -> Self {
        self.limit = Duration::from_secs(limit);
        self
    }

    pub fn variable(mut self, name: &str, value: impl AsRef<OsStr>) -> Self {
        self.command.env(name, value);
        self
    }

    /// Keeps this much of the output; the rest is read and dropped.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn keep(mut self, bytes: usize) -> Self {
        self.keep = bytes;
        self
    }

    pub fn tail(mut self, tail: &Tail) -> Self {
        self.tail = tail.clone();
        self
    }

    pub async fn run(mut self) -> Result<Output, String> {
        let name = self.name;
        let mut child = self.command.spawn().map_err(|e| format!("{name} could not start: {e}"))?;
        let mut tree = Tree::of(&child);
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(format!("{name} could not start"));
        };
        let (stdout, stderr) = (Mutex::new(vec![]), Mutex::new(vec![]));
        let work = async {
            let read = async { tokio::join!(drain(out, &stdout, self.keep, &self.tail), drain(err, &stderr, self.keep, &self.tail)) };
            tokio::pin!(read);
            let mut reading = true;
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status,
                    _ = &mut read, if reading => reading = false,
                }
            };
            if reading {
                // Something that the program left behind can hold the pipe open.
                let _ = tokio::time::timeout(Duration::from_secs(1), &mut read).await;
            }
            status
        };
        let status = tokio::time::timeout(self.limit, work)
            .await
            .map_err(|_| format!("{name} did not finish within {} seconds", self.limit.as_secs()))?
            .map_err(|e| e.to_string())?;
        tree.armed = false;
        let take = |slot: Mutex<Vec<u8>>| slot.into_inner().unwrap_or_else(PoisonError::into_inner);
        let code = status.code().unwrap_or(-1).cast_unsigned();
        Ok(Output { success: status.success(), code, stdout: take(stdout), stderr: take(stderr) })
    }
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin, into: &Mutex<Vec<u8>>, keep: usize, tail: &Tail) {
    let mut buffer = vec![0u8; 16 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        tail.push(&buffer[..count]);
        let mut kept = lock(into);
        let room = keep.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
}

/// Text as a terminal would leave it: without escape sequences, and with only the last of the
/// frames that a progress bar drew over each other.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut start, mut chars) = (0, text.chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {}
            },
            '\r' if chars.peek().is_some_and(|c| !matches!(c, '\n' | '\r')) => out.truncate(start),
            '\n' => {
                out.push('\n');
                start = out.len();
            }
            '\t' => out.push('\t'),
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
    fn terminal_codes_and_old_frames_are_removed() {
        assert_eq!(plain("\u{1b}[32mготово\u{1b}[0m\r\n\u{1b}]0;title\u{7}ok"), "готово\nok");
        assert_eq!(plain("one\r\n - \r \\ \r 50%\r100%\r\nend\r"), "one\n100%\nend");
        assert_eq!((plain("\u{1b}["), plain("a\r\r\n🚀")), (String::new(), "a\n🚀".into()));
    }

    #[test]
    fn a_tail_keeps_the_end() {
        let tail = Tail::default();
        for _ in 0..20 {
            tail.push(&[b'x'; 8000]);
        }
        tail.push("конец".as_bytes());
        assert!(tail.text().ends_with("xконец") && tail.text().len() <= Tail::KEEP);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn codes_come_back_and_a_time_limit_ends_the_whole_tree() {
        let cmd = Path::new(&std::env::var_os("SYSTEMROOT").unwrap()).join("System32").join("cmd.exe");
        let done = Call::new(&cmd, ["/c", "exit -1978335189"]).run().await.unwrap();
        assert!(!done.success && done.code == 0x8A15_002B, "{:x}", done.code);
        let temp = tempfile::tempdir().unwrap();
        // The inner shell writes the file only if it outlives the outer one.
        let mut call = Call::new(&cmd, ["/c", "cmd", "/c", "ping -n 4 127.0.0.1 >nul & echo x>late.txt"]).seconds(1);
        call.command.current_dir(temp.path());
        assert!(call.run().await.is_err_and(|reason| reason.contains("within 1 seconds")));
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!temp.path().join("late.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codes_come_back_and_output_is_kept() {
        let done = Call::new(Path::new("/bin/sh"), ["-c", "echo да; echo no >&2; exit 3"]).run().await.unwrap();
        assert_eq!((done.success, done.code, done.text(), done.reason()), (false, 3, "да\n".into(), "no".into()));
        let slow = Call::new(Path::new("/bin/sh"), ["-c", "sleep 5"]).seconds(1).run().await;
        assert!(slow.is_err_and(|reason| reason.contains("within 1 seconds")));
    }
}
