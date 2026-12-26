//! Command-line programs: argument lists only, a time limit, bounded output, and nothing left
//! running when the caller goes away. After the accepted lane `news-01`, with an input for what
//! must not be an argument.
use crate::{kit::lock, places};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// How many bytes of each output stream are kept.
const KEEP: usize = 10 * 1024 * 1024;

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

impl From<Trouble> for crate::kit::Fault {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Start(why) => why.into(),
            Trouble::Late(seconds) => format!("The program did not finish within {seconds} seconds, so it was stopped").into(),
        }
    }
}

pub struct Output {
    pub success: bool,
    raw: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    /// The output without the escape sequences of a terminal.
    pub fn stdout(&self) -> String {
        plain(&String::from_utf8_lossy(&self.raw))
    }

    /// The output exactly as it came, for a secret.
    pub fn exact(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }

    /// What the program said about a failure, on one line.
    pub fn reason(&self) -> String {
        let said = tezbar_port_kit::ui::clean_line(plain(&String::from_utf8_lossy(&self.stderr)).trim(), 500);
        if said.is_empty() { "it gave no reason".into() } else { said }
    }
}

/// A program that is about to run.
pub struct Job {
    program: PathBuf,
    args: Vec<OsString>,
    folder: PathBuf,
    set: Vec<(String, OsString)>,
    input: Vec<u8>,
    seconds: u64,
}

impl Job {
    pub fn new<S: AsRef<OsStr>>(program: &Path, args: &[S], folder: &Path) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|arg| arg.as_ref().to_owned()).collect(),
            folder: folder.into(),
            set: vec![],
            input: vec![],
            seconds: 30,
        }
    }

    pub fn set(mut self, name: &str, value: impl Into<OsString>) -> Self {
        self.set.push((name.into(), value.into()));
        self
    }

    /// What the program reads from its input, which ends after it.
    pub fn input(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.input = bytes.into();
        self
    }

    pub fn seconds(mut self, seconds: u64) -> Self {
        self.seconds = seconds;
        self
    }

    /// Runs the program to its end.
    pub async fn run(self) -> Result<Output, Trouble> {
        let name = self.program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut command = Command::new(&self.program);
        command.args(&self.args).current_dir(&self.folder);
        command.envs(places::environment(&self.program)).envs(self.set.iter().map(|(name, value)| (name, value)));
        command.stdin(if self.input.is_empty() { Stdio::null() } else { Stdio::piped() });
        command.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command.spawn().map_err(|error| Trouble::Start(format!("{name} could not start: {error}")))?;
        let mut tree = Tree::of(&child);
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Trouble::Start(format!("{name} could not start")));
        };
        let into = child.stdin.take();
        let (stdout, stderr) = (Mutex::new(vec![]), Mutex::new(vec![]));
        let work = async {
            let write = async {
                if let Some(mut into) = into {
                    // A program that does not want its input closes it; its exit code tells the rest.
                    let _ = into.write_all(&self.input).await;
                    let _ = into.shutdown().await;
                }
            };
            let streams = async { tokio::join!(write, drain(out, &stdout), drain(err, &stderr)) };
            tokio::pin!(streams);
            let mut open = true;
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status,
                    _ = &mut streams, if open => open = false,
                }
            };
            if open {
                // Something that the program left behind can hold the pipe open.
                let _ = tokio::time::timeout(Duration::from_secs(1), &mut streams).await;
            }
            status
        };
        let status = tokio::time::timeout(Duration::from_secs(self.seconds), work)
            .await
            .map_err(|_| Trouble::Late(self.seconds))?
            .map_err(|error| Trouble::Start(error.to_string()))?;
        tree.armed = false;
        let take = |slot: Mutex<Vec<u8>>| slot.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok(Output { success: status.success(), raw: take(stdout), stderr: take(stderr) })
    }
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin, into: &Mutex<Vec<u8>>) {
    let mut buffer = vec![0u8; 16 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let mut kept = lock(into);
        let room = KEEP.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
}

/// Text without the escape sequences of a terminal. Lines end with `\n`.
fn plain(text: &str) -> String {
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
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree() {
        let system = Path::new(&std::env::var_os("SYSTEMROOT").unwrap()).join("System32");
        let cmd = system.join("cmd.exe");
        let temp = tempfile::tempdir().unwrap();
        let done = Job::new(&cmd, &["/c", "echo %TEZBAR_X%& exit 3"], temp.path()).set("TEZBAR_X", "yes").run().await.unwrap();
        assert_eq!((done.success, done.stdout().trim(), done.reason()), (false, "yes", "it gave no reason".into()));
        let done = Job::new(&system.join("findstr.exe"), &["b"], temp.path()).input("a\r\nb 1\r\n").run().await.unwrap();
        assert_eq!((done.success, done.exact().as_str()), (true, "b 1\r\n"));
        // The inner shell writes the file only if it outlives the outer one.
        let line = "ping -n 3 127.0.0.1 >nul & echo x>late.txt";
        assert!(matches!(Job::new(&cmd, &["/c", "cmd", "/c", line], temp.path()).seconds(1).run().await, Err(Trouble::Late(1))));
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!temp.path().join("late.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_time_limit_ends_the_whole_tree() {
        let shell = Path::new("/bin/sh");
        let temp = tempfile::tempdir().unwrap();
        let done = Job::new(shell, &["-c", "echo $TEZBAR_X; echo no >&2; exit 3"], temp.path()).set("TEZBAR_X", "да").run().await.unwrap();
        assert_eq!((done.success, done.stdout().as_str(), done.reason()), (false, "да\n", "no".into()));
        let done = Job::new(Path::new("/bin/cat"), &[] as &[&str], temp.path()).input("s3cret\u{1b}[1m").run().await.unwrap();
        assert_eq!((done.exact().as_str(), done.stdout().as_str()), ("s3cret\u{1b}[1m", "s3cret"));
        // The inner shell writes the file only if it outlives the outer one.
        let line = "/bin/sh -c 'sleep 2; echo x > late.txt'; true";
        assert!(matches!(Job::new(shell, &["-c", line], temp.path()).seconds(1).run().await, Err(Trouble::Late(1))));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!temp.path().join("late.txt").exists());
    }
}
