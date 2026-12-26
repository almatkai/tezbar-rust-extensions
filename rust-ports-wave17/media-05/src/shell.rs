//! Runs a command line of the user in a folder: a time limit, bounded output, and nothing left
//! running afterwards. After the accepted `developer-tools-09` lane.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tezbar_port_kit::ui;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// How many bytes of each output stream are kept.
const KEEP: usize = 64 * 1024;

fn variable(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_default()
}

/// A path as a person types it: `~` is the home folder and quotes are dropped.
pub fn expand(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"').trim();
    let rest = raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let path = match rest {
        Some(rest) => home().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(raw),
    };
    path.components().collect()
}

#[cfg(windows)]
fn system_root() -> PathBuf {
    variable("SYSTEMROOT").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// Tezbar starts an extension with a short environment. These are the usual variables that it
/// lacks and that build tools expect.
#[cfg(windows)]
fn environment() -> Vec<(&'static str, OsString)> {
    let mut drive = system_root().components().take(1).collect::<PathBuf>().into_os_string();
    let letter = drive.clone();
    drive.push(std::path::MAIN_SEPARATOR_STR);
    let drive = PathBuf::from(drive);
    let data = home().join("AppData");
    let usual = [
        ("LOCALAPPDATA", data.join("Local").into_os_string()),
        ("APPDATA", data.join("Roaming").into_os_string()),
        ("ProgramFiles", drive.join("Program Files").into_os_string()),
        ("ProgramFiles(x86)", drive.join("Program Files (x86)").into_os_string()),
        ("ProgramData", drive.join("ProgramData").into_os_string()),
        ("SystemDrive", letter),
        ("ComSpec", system_root().join("System32").join("cmd.exe").into_os_string()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
    ];
    usual.into_iter().filter(|(name, _)| std::env::var_os(name).is_none()).collect()
}

/// An app started from the Dock knows only the folders of the system.
#[cfg(unix)]
fn environment() -> Vec<(&'static str, OsString)> {
    let own = std::env::var_os("PATH").unwrap_or_default();
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from);
    std::env::join_paths(std::env::split_paths(&own).chain(usual)).map(|path| vec![("PATH", path)]).unwrap_or_default()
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

#[cfg(windows)]
fn interpreter(line: &str) -> Command {
    let mut command = Command::new(system_root().join("System32").join("cmd.exe"));
    // With /s the shell drops exactly the outer quotes and takes the rest as it was typed.
    command.raw_arg(format!("/d /s /c \"{line}\"")).creation_flags(0x0800_0000);
    command
}

#[cfg(unix)]
fn interpreter(line: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", line]);
    command
}

/// Runs `line` in `folder` as the shell of the system understands it.
pub async fn run(line: &str, folder: &Path, seconds: u64) -> Result<(), String> {
    let mut command = interpreter(line);
    command.current_dir(folder).envs(environment());
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| format!("The command could not start: {error}"))?;
    let mut tree = Tree::of(&child);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("The command could not start".into());
    };
    let (stdout, stderr) = (Mutex::new(vec![]), Mutex::new(vec![]));
    let work = async {
        let read = async { tokio::join!(drain(out, &stdout), drain(err, &stderr)) };
        tokio::pin!(read);
        let mut reading = true;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                _ = &mut read, if reading => reading = false,
            }
        };
        if reading {
            // Something that the command left behind can hold the pipe open.
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut read).await;
        }
        status
    };
    let status = tokio::time::timeout(Duration::from_secs(seconds), work)
        .await
        .map_err(|_| format!("The command was stopped after {seconds} seconds"))?
        .map_err(|error| format!("The command failed: {error}"))?;
    tree.armed = false;
    if status.success() {
        return Ok(());
    }
    let take = |slot: Mutex<Vec<u8>>| String::from_utf8_lossy(&slot.into_inner().unwrap_or_else(PoisonError::into_inner)).trim().to_owned();
    let said = [take(stderr), take(stdout)].into_iter().find(|text| !text.is_empty()).unwrap_or_else(|| "It gave no reason.".into());
    Err(format!("The command failed. {}", ui::clean_line(&said, 400)))
}

/// Reads to the end, so that the program never blocks on a full pipe.
async fn drain(mut from: impl AsyncRead + Unpin, into: &Mutex<Vec<u8>>) {
    let mut buffer = vec![0u8; 8 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let mut kept = into.lock().unwrap_or_else(PoisonError::into_inner);
        let room = KEEP.saturating_sub(kept.len()).min(count);
        kept.extend_from_slice(&buffer[..room]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths_are_understood() {
        assert_eq!(expand(" ~/notes/ "), home().join("notes"));
        assert_eq!(expand("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand(""), PathBuf::new());
    }

    #[tokio::test]
    async fn a_command_runs_in_its_folder_and_ends_in_time() {
        let temp = tempfile::tempdir().unwrap();
        run("echo a> made.txt && echo \"b c\"> \"made two.txt\"", temp.path(), 20).await.unwrap();
        assert!(temp.path().join("made.txt").exists() && temp.path().join("made two.txt").exists());
        assert!(run("echo why>&2 & exit 3", temp.path(), 20).await.unwrap_err().contains("why"));
        // The inner shell writes the file only if it outlives the outer one.
        let (late, wait) = if cfg!(windows) { ("cmd /c \"ping -n 3 127.0.0.1 >nul & echo x>late.txt\"", 2500) } else { ("/bin/sh -c 'sleep 2; echo x > late.txt'; true", 2000) };
        assert!(run(late, temp.path(), 1).await.unwrap_err().contains("stopped after 1"));
        tokio::time::sleep(Duration::from_millis(wait)).await;
        assert!(!temp.path().join("late.txt").exists());
    }
}
