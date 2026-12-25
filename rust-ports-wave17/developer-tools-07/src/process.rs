//! Command-line programs: argument lists only, a time limit, bounded output, and nothing left
//! running when the caller goes away.
use crate::{kit::lock, places};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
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

/// The programs stay in the process group of the extension, so Tezbar can end them as well.
#[cfg(unix)]
struct Tree {
    armed: bool,
    root: Option<u32>,
}

#[cfg(unix)]
impl Tree {
    fn of(child: &tokio::process::Child) -> Self {
        Self { armed: true, root: child.id() }
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        let Some(root) = self.root.filter(|_| self.armed) else { return };
        let (mut all, mut parents) = (vec![], vec![root.to_string()]);
        while !parents.is_empty() && all.len() < 1000 {
            let mut finder = std::process::Command::new("/usr/bin/pgrep");
            finder.args(["-P", &parents.join(",")]).stdin(Stdio::null()).stderr(Stdio::null());
            let children = finder.output().map(|found| String::from_utf8_lossy(&found.stdout).split_whitespace().map(str::to_owned).collect());
            all.append(&mut parents);
            parents = children.unwrap_or_default();
        }
        let mut killer = std::process::Command::new("/bin/kill");
        let _ = killer.arg("-KILL").args(all).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// Why a program gave no result.
#[derive(Debug, PartialEq)]
pub enum Trouble {
    Start(String),
    /// It was ended after this many seconds; nobody knows how far it came.
    Late(u64),
}

impl From<Trouble> for String {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Start(why) => why,
            Trouble::Late(seconds) => format!("The program did not finish within {seconds} seconds, so it was stopped"),
        }
    }
}

impl From<Trouble> for crate::kit::Fault {
    fn from(trouble: Trouble) -> Self {
        String::from(trouble).into()
    }
}

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    /// More was written than `keep` bytes; the rest is lost.
    pub cut: bool,
}

impl Output {
    /// What the program said about a failure, on one line.
    pub fn reason(&self) -> String {
        let said = [&self.stderr, &self.stdout].into_iter().map(|text| text.trim()).find(|text| !text.is_empty()).unwrap_or("it gave no reason");
        tezbar_port_kit::ui::clean_line(said, 500)
    }
}

/// A program that is about to run.
pub struct Job {
    program: PathBuf,
    args: Vec<OsString>,
    folder: Option<PathBuf>,
    set: Vec<(String, OsString)>,
    unset: Vec<String>,
    seconds: u64,
    keep: usize,
}

impl Job {
    pub fn new<S: AsRef<OsStr>>(program: &Path, args: &[S]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|arg| arg.as_ref().to_owned()).collect(),
            folder: None,
            set: vec![],
            unset: vec![],
            seconds: 30,
            keep: 8 * 1024 * 1024,
        }
    }

    pub fn folder(mut self, folder: &Path) -> Self {
        self.folder = Some(folder.into());
        self
    }

    pub fn set(mut self, name: &str, value: impl Into<OsString>) -> Self {
        self.set.push((name.into(), value.into()));
        self
    }

    pub fn unset(mut self, name: &str) -> Self {
        self.unset.push(name.into());
        self
    }

    pub fn seconds(mut self, seconds: u64) -> Self {
        self.seconds = seconds;
        self
    }

    /// How many bytes of each output stream are kept.
    pub fn keep(mut self, bytes: usize) -> Self {
        self.keep = bytes;
        self
    }

    /// Runs the program to its end.
    pub async fn run(self) -> Result<Output, Trouble> {
        let name = self.program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut command = Command::new(&self.program);
        command.args(&self.args).envs(places::environment(&self.program)).envs(self.set.iter().map(|(name, value)| (name, value)));
        for variable in &self.unset {
            command.env_remove(variable);
        }
        if let Some(folder) = &self.folder {
            command.current_dir(folder);
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command.spawn().map_err(|error| Trouble::Start(format!("{name} could not start: {error}")))?;
        let mut tree = Tree::of(&child);
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Trouble::Start(format!("{name} could not start")));
        };
        let (stdout, stderr) = (Mutex::new((vec![], false)), Mutex::new((vec![], false)));
        let work = async {
            let read = async { tokio::join!(drain(out, &stdout, self.keep), drain(err, &stderr, self.keep)) };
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
        let status = tokio::time::timeout(Duration::from_secs(self.seconds), work)
            .await
            .map_err(|_| Trouble::Late(self.seconds))?
            .map_err(|error| Trouble::Start(error.to_string()))?;
        tree.armed = false;
        let take = |slot: Mutex<(Vec<u8>, bool)>| {
            let (bytes, cut) = slot.into_inner().unwrap_or_else(PoisonError::into_inner);
            (plain(&String::from_utf8_lossy(&bytes)), cut)
        };
        let ((stdout, long), (stderr, long_too)) = (take(stdout), take(stderr));
        Ok(Output { success: status.success(), stdout, stderr, cut: long || long_too })
    }
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin, into: &Mutex<(Vec<u8>, bool)>, keep: usize) {
    let mut buffer = vec![0u8; 16 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let mut kept = lock(into);
        let room = keep.saturating_sub(kept.0.len()).min(count);
        kept.0.extend_from_slice(&buffer[..room]);
        kept.1 |= room < count;
    }
}

/// Text without the escape sequences of a terminal. Lines end with `\n`.
pub fn plain(text: &str) -> String {
    let (mut out, mut chars) = (String::with_capacity(text.len()), text.chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            // A progress line that draws over itself becomes several lines.
            '\r' if chars.peek() != Some(&'\n') => out.push('\n'),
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
        assert_eq!(plain("\u{1b}[32mготово\u{1b}[0m\r\n\u{1b}]0;title\u{7}ok 🚀"), "готово\nok 🚀");
        assert_eq!(plain("1%\r2%\r\n"), "1%\n2%\n");
        assert_eq!(plain("\u{1b}["), "");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree() {
        let cmd = Path::new(&std::env::var_os("SYSTEMROOT").unwrap()).join("System32").join("cmd.exe");
        let done = Job::new(&cmd, &["/c", "echo %TEZBAR_X%& exit 3"]).set("TEZBAR_X", "yes").run().await.unwrap();
        assert_eq!((done.success, done.cut, done.reason()), (false, false, "yes".into()));
        let done = Job::new(&cmd, &["/c", "echo 123456"]).keep(3).run().await.unwrap();
        assert_eq!((done.stdout.as_str(), done.cut), ("123", true));
        let temp = tempfile::tempdir().unwrap();
        // The inner shell writes the file only if it outlives the outer one.
        let line = format!("ping -n 3 127.0.0.1 >nul & echo x>{}", temp.path().join("late.txt").display());
        assert!(matches!(Job::new(&cmd, &["/c", "cmd", "/c", &line]).seconds(1).run().await, Err(Trouble::Late(1))));
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!temp.path().join("late.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_and_limits() {
        let shell = Path::new("/bin/sh");
        let done = Job::new(shell, &["-c", "echo $TEZBAR_X; echo no >&2; exit 3"]).set("TEZBAR_X", "да").run().await.unwrap();
        assert_eq!((done.success, done.stdout.as_str(), done.reason()), (false, "да\n", "no".into()));
        let done = Job::new(shell, &["-c", "echo 123456"]).keep(3).run().await.unwrap();
        assert_eq!((done.stdout.as_str(), done.cut), ("123", true));
        let temp = tempfile::tempdir().unwrap();
        // The inner shell writes the file only if it outlives the outer one.
        let line = format!("/bin/sh -c 'sleep 2; echo x > \"{}\"'; true", temp.path().join("late.txt").display());
        assert!(matches!(Job::new(shell, &["-c", &line]).seconds(1).run().await, Err(Trouble::Late(1))));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!temp.path().join("late.txt").exists());
    }
}
