//! Command-line programs of the user: argument lists only, a time limit, a bounded log, and nothing
//! left running when the caller goes away. Ending the whole tree is copied from the accepted
//! `developer-tools-08` lane.
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Lines of a log that are kept.
const LINES: usize = 200;
const LONGEST: usize = 500;

/// A build for the protocol tests finds programs only on the PATH that the test made, so it can
/// never start a real one.
const TEST_BUILD: bool = cfg!(feature = "fixture-network");

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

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

fn variable(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_default()
}

/// Where Python on Windows puts the programs of its packages.
fn scripts() -> Vec<PathBuf> {
    let local = variable("LOCALAPPDATA").map_or_else(|| home().join("AppData").join("Local"), PathBuf::from);
    let roaming = variable("APPDATA").map_or_else(|| home().join("AppData").join("Roaming"), PathBuf::from);
    let versions = [roaming.join("Python"), local.join("Programs").join("Python")].into_iter().filter_map(|folder| std::fs::read_dir(folder).ok());
    let mut found: Vec<PathBuf> = versions.flatten().flatten().map(|entry| entry.path().join("Scripts")).filter(|folder| folder.is_dir()).collect();
    // The newest version first.
    found.sort_by(|a, b| b.cmp(a));
    found.push(local.join("Microsoft").join("WinGet").join("Links"));
    found.push(home().join("scoop").join("shims"));
    found
}

/// An app started from the Dock knows only the folders of the system, so the usual others are added.
fn search_path() -> Vec<PathBuf> {
    let given: Vec<PathBuf> = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    let mut folders = vec![];
    if TEST_BUILD {
        folders = given;
    } else {
        folders.push(home().join(".local").join("bin"));
        if cfg!(windows) {
            folders.extend(given);
            folders.extend(scripts());
        } else {
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
            folders.extend(given);
            folders.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        }
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program. Never looks in the current folder.
pub fn find(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    search_path().into_iter().map(|folder| folder.join(&name)).find(|path| path.is_file())
}

/// The last lines that a program wrote.
#[derive(Default)]
pub struct Log {
    lines: VecDeque<String>,
    /// A progress line that the next one will replace.
    passing: bool,
}

impl Log {
    pub fn say(&mut self, line: &str) {
        self.put(line, false);
    }

    fn put(&mut self, line: &str, passing: bool) {
        let line = plain(line);
        if line.trim().is_empty() {
            // The second half of a Windows line ending: the line before it is finished.
            self.passing &= passing;
            return;
        }
        if self.passing {
            self.lines.pop_back();
        }
        self.passing = passing;
        self.lines.push_back(line);
        if self.lines.len() > LINES {
            self.lines.pop_front();
        }
    }

    /// The newest line comes first.
    pub fn newest(&self) -> String {
        self.lines.iter().rev().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn has(&self, words: &str) -> bool {
        self.lines.iter().any(|line| line.contains(words))
    }
}

/// A line without the escape sequences of a terminal.
fn plain(text: &str) -> String {
    let (mut out, mut chars) = (String::new(), text.chars());
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {}
            },
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.chars().take(LONGEST).collect()
}

/// Runs a program to its end and writes what it says into `log`. True if it reports success.
/// Dropping the future ends the program and everything it started.
pub async fn run<S: AsRef<OsStr>>(program: &Path, args: &[S], folder: &Path, hours: u64, log: &Arc<Mutex<Log>>) -> Result<bool, String> {
    let name = program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let folders = program.parent().map(Path::to_path_buf).into_iter().chain(search_path());
    let mut command = Command::new(program);
    command.args(args).current_dir(folder);
    if let Ok(path) = std::env::join_paths(folders) {
        command.env("PATH", path);
    }
    // Python keeps its messages back when nobody sees a terminal, and Homebrew updates itself first.
    command.env("PYTHONUNBUFFERED", "1").env("PYTHONIOENCODING", "utf-8").env("HOMEBREW_NO_AUTO_UPDATE", "1");
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|error| format!("{name} could not start: {error}"))?;
    let mut tree = Tree::of(&child);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else { return Err(format!("{name} could not start")) };
    let work = async {
        let read = async { tokio::join!(listen(out, log), listen(err, log)) };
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
    let status = tokio::time::timeout(Duration::from_secs(hours * 3600), work)
        .await
        .map_err(|_| format!("{name} was stopped after {hours} hours"))?
        .map_err(|error| error.to_string())?;
    tree.armed = false;
    Ok(status.success())
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn listen(mut from: impl AsyncRead + Unpin, log: &Mutex<Log>) {
    let (mut buffer, mut line) = (vec![0u8; 16 * 1024], vec![]);
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        for byte in buffer.iter().take(count) {
            match byte {
                b'\n' | b'\r' => {
                    lock(log).put(&String::from_utf8_lossy(&line), *byte == b'\r');
                    line.clear();
                }
                byte if line.len() < 8 * LONGEST => line.push(*byte),
                _ => {}
            }
        }
    }
    lock(log).put(&String::from_utf8_lossy(&line), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_progress_line_replaces_the_one_before() {
        let log = Mutex::new(Log::default());
        listen("старт\r\n10%\r\u{1b}[32m50%\u{1b}[0m\r90%\r\nготово 🎬".as_bytes(), &log).await;
        assert_eq!(lock(&log).newest(), "готово 🎬\n90%\nстарт");
        listen("x\n".repeat(1000).as_bytes(), &log).await;
        assert_eq!(lock(&log).newest().lines().count(), LINES);
    }

    #[test]
    fn missing_programs_are_none() {
        assert_eq!(find("tezbar-no-such-program"), None);
    }

    /// The inner shell writes the file only if it outlives the outer one.
    #[tokio::test]
    async fn giving_up_ends_the_whole_tree() {
        let temp = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Log::default()));
        #[cfg(windows)]
        let (shell, args) = (
            Path::new(&std::env::var_os("SYSTEMROOT").unwrap()).join("System32").join("cmd.exe"),
            ["/c", "cmd", "/c", "echo go& ping -n 3 127.0.0.1 >nul & echo x>late.txt"],
        );
        #[cfg(unix)]
        let (shell, args) = (PathBuf::from("/bin/sh"), ["-c", "echo go; /bin/sh -c 'sleep 2; echo x > late.txt'; true"]);
        let started = async {
            // However long a busy computer takes to start the shells.
            while lock(&log).newest() != "go" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            done = run(&shell, &args, temp.path(), 1, &log) => panic!("it ended by itself: {done:?}"),
            () = started => {}
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!temp.path().join("late.txt").exists());
    }
}
