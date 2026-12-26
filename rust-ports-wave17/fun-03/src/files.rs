//! Folders, new files that never replace another one, and programs.
use std::{
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{io::AsyncReadExt, process::Command};

/// Test builds use the home folder the test names.
pub fn home() -> PathBuf {
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).unwrap_or_else(|| "/nonexistent/no-test-home".into());
    #[cfg(not(feature = "fixture-network"))]
    dirs::home_dir().unwrap_or_default()
}

pub fn downloads() -> PathBuf {
    let usual = home().join("Downloads");
    if cfg!(feature = "fixture-network") { usual } else { dirs::download_dir().unwrap_or(usual) }
}

/// A path as the user writes it, with `~` for the home folder. Only a full path counts.
pub fn folder(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    let path = match raw.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with(['/', '\\']) => home().join(&rest[1..]),
        _ => raw.into(),
    };
    path.is_absolute().then_some(path)
}

/// Text from outside as one file name that every system accepts, with the ending it had.
pub fn safe_name(raw: &str) -> String {
    let cleaned: String = raw.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    let (stem, ending) = split(cleaned);
    // File systems limit a name to 255 bytes; some room is left for a number.
    let mut short = String::new();
    for c in stem.chars().take(200) {
        if short.len() + c.len_utf8() > 200 {
            break;
        }
        short.push(c);
    }
    let short = short.trim_end_matches(['.', ' ']);
    let device = short.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |name: &str| device.len() == 4 && device.starts_with(name) && device.ends_with(|c: char| c.is_ascii_digit());
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || numbered("COM") || numbered("LPT");
    match short {
        "" => format!("file{ending}"),
        _ if reserved => format!("_{short}{ending}"),
        _ => format!("{short}{ending}"),
    }
}

/// A name and its ending with the dot, when it has a short one.
pub fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 && name[at + 1..].len() <= 10 && name[at + 1..].chars().all(|c| c.is_ascii_alphanumeric()) => name.split_at(at),
        _ => (name, ""),
    }
}

fn failed(error: std::io::Error) -> String {
    format!("Could not save the file: {error}")
}

/// A hidden file in `folder` that disappears unless `settle` gives it a name.
pub fn started(folder: &Path) -> Result<NamedTempFile, String> {
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tezbar-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Readable like any other file the user saves; the mask of the user still applies.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(folder).map_err(failed)
}

/// Gives a finished file the first free name of `name(0)`, `name(1)` and so on. It never replaces
/// a file.
pub fn settle(file: NamedTempFile, folder: &Path, name: impl Fn(u32) -> String) -> Result<PathBuf, String> {
    let mut temp = file.into_temp_path();
    for attempt in 0..1000 {
        let target = folder.join(name(attempt));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            // Some external and network disks cannot move a file that way.
            Err(error) => return copied(&error.path, &target).map(|()| target),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

fn copied(source: &Path, target: &Path) -> Result<(), String> {
    let mut from = File::open(source).map_err(failed)?;
    let mut to = File::options().write(true).create_new(true).open(target).map_err(failed)?;
    std::io::copy(&mut from, &mut to).map(|_| ()).map_err(|error| {
        let _ = std::fs::remove_file(target);
        failed(error)
    })
}

// ---- Programs ----

/// Where programs live besides the PATH, which is short for an app started from the Dock.
fn usual() -> Vec<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(|root| Path::new(&root).join("Microsoft/WinGet/Links")).into_iter().collect();
    }
    ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin", "/opt/X11/bin"].map(PathBuf::from).to_vec()
}

fn places() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(usual()).filter(|folder| folder.is_absolute()).collect()
}

/// A program that exists at this full path.
pub fn at(path: &Path) -> Option<PathBuf> {
    (path.is_absolute() && path.is_file()).then(|| path.to_owned())
}

/// Looks in the PATH, in the usual folders and then in `more`. Test builds know only the stand-ins
/// in the folder of the test, so nothing real can start.
pub fn find(name: &str, more: &[PathBuf]) -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    {
        let _ = (places(), more);
        at(&PathBuf::from(std::env::var_os("TEZBAR_W17_TOOLS")?).join(format!("{name}.py")))
    }
    #[cfg(not(feature = "fixture-network"))]
    {
        let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
        places().iter().chain(more).find_map(|folder| at(&folder.join(&file)))
    }
}

/// A child process that never flashes a console, never waits for input and ends with its handle.
/// It gets the usual folders too, because some programs start others.
pub fn command(program: &Path) -> Command {
    #[cfg(feature = "fixture-network")]
    let mut command = {
        let mut python = Command::new(std::env::var_os("TEZBAR_W17_PYTHON").unwrap_or_else(|| "/nonexistent/python".into()));
        python.args(["-IB".as_ref(), program.as_os_str()]);
        python
    };
    #[cfg(not(feature = "fixture-network"))]
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(Stdio::null()).stdout(Stdio::null());
    if let Ok(path) = std::env::join_paths(places()) {
        command.env("PATH", path as OsString);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Why a program gave no result.
#[derive(Debug, PartialEq)]
pub enum Stopped {
    NotStarted,
    TooLong,
}

/// Runs a program to its end and hands back what it wrote to its error output. A program that
/// takes too long is ended.
pub async fn run(mut command: Command, limit: Duration) -> Result<(ExitStatus, String), Stopped> {
    let mut child = command.stderr(Stdio::piped()).spawn().map_err(|_| Stopped::NotStarted)?;
    let mut errors = child.stderr.take();
    let work = async {
        let mut said = vec![];
        if let Some(pipe) = &mut errors {
            let _ = pipe.take(32 * 1024).read_to_end(&mut said).await;
            // The rest is thrown away, so the program never waits for a reader.
            let _ = tokio::io::copy(pipe, &mut tokio::io::sink()).await;
        }
        (child.wait().await, said)
    };
    let (status, said) = tokio::time::timeout(limit, work).await.map_err(|_| Stopped::TooLong)?;
    Ok((status.map_err(|_| Stopped::NotStarted)?, String::from_utf8_lossy(&said).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn names_from_outside_are_safe() {
        assert_eq!(safe_name("a/b\\c:d*?.mp4"), "a_b_c_d__.mp4");
        assert_eq!(safe_name("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!((safe_name("nul.txt"), safe_name("COM1.mp4"), safe_name("Console.mp4")), ("_nul.txt".into(), "_COM1.mp4".into(), "Console.mp4".into()));
        assert_eq!((safe_name(""), safe_name(" . "), safe_name("clip. ")), ("file".into(), "file".into(), "clip".into()));
        let long = safe_name(&format!("{}.webm", "Привет 🎬".repeat(60)));
        assert!(long.len() <= 210 && long.ends_with(".webm"), "{}", long.len());
        assert_eq!(split("Mr. Big and friends"), ("Mr. Big and friends", ""));
        assert_eq!(split("archive.tar.gz"), ("archive.tar", ".gz"));
    }

    #[test]
    fn a_new_file_never_replaces_another() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "old").unwrap();
        for wanted in ["a-1.txt", "a-2.txt"] {
            let mut file = started(folder.path()).unwrap();
            file.write_all(b"new").unwrap();
            let name = |n| if n == 0 { "a.txt".to_owned() } else { format!("a-{n}.txt") };
            assert_eq!(settle(file, folder.path(), name).unwrap(), folder.path().join(wanted));
        }
        drop(started(folder.path()).unwrap());
        assert_eq!(std::fs::read(folder.path().join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn a_disk_without_moves_gets_a_copy() {
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (folder.path().join("from"), folder.path().join("to"));
        std::fs::write(&from, "new").unwrap();
        copied(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        assert!(copied(&from, &to).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
    }

    #[test]
    fn a_folder_is_a_full_path() {
        assert_eq!(folder("~"), home().is_absolute().then(home));
        assert_eq!(folder("Downloads"), None);
        assert_eq!(folder(""), None);
        assert_eq!(folder("~name/x"), None);
        let here = std::env::temp_dir();
        assert_eq!(folder(&format!(" {} ", here.display())), Some(here));
    }
}
