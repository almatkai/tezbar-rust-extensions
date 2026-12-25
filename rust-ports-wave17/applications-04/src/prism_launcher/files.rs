//! What the extension does outside its own folder: start Prism Launcher, save a copy of a picture and
//! move one to the trash.
use crate::kit;
use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

/// Starts Prism Launcher, which stays open after this extension has ended.
#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn start(program: PathBuf, arguments: Vec<String>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::detached::start(&program, &arguments))
        .await
        .map_err(|_| "The start was interrupted".to_owned())?
}

/// Test builds only write down what they would have started.
#[cfg(all(windows, feature = "fixture-network"))]
pub async fn start(program: PathBuf, arguments: Vec<String>) -> Result<(), String> {
    let log = kit::home().ok_or("no test folder")?.join("started.json");
    let line = serde_json::json!([program.file_name().map(|name| name.to_string_lossy()), arguments]).to_string();
    fs::write(log, line).map_err(|error| error.to_string())
}

#[cfg(not(windows))]
pub async fn start(program: PathBuf, arguments: Vec<String>) -> Result<(), String> {
    // `-n` hands the arguments over even if the launcher is open; the second one passes them on and ends.
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"));
    command.arg("-n").arg("-a").arg(program).arg("--args").args(arguments);
    finished(command, "macOS could not start Prism Launcher").await
}

#[cfg(not(windows))]
async fn finished(mut command: tokio::process::Command, failure: &str) -> Result<(), String> {
    command.stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(std::time::Duration::from_secs(30), command.output()).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(_) => Err(format!("{failure}.")),
        Err(_) => Err(format!("{failure} in time.")),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn downloads() -> Option<PathBuf> {
    dirs::download_dir().or_else(|| kit::home().map(|home| home.join("Downloads")))
}

/// Test builds stay inside the folder the test names.
#[cfg(feature = "fixture-network")]
fn downloads() -> Option<PathBuf> {
    kit::home().map(|home| home.join("Downloads"))
}

/// Copies a file without ever replacing another one. A number is added when the name is taken.
fn copy(from: &Path, folder: &Path) -> io::Result<PathBuf> {
    let part = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ending) = (part(from.file_stem()), part(from.extension()));
    let mut source = fs::File::open(from)?;
    fs::create_dir_all(folder)?;
    for number in 0..1000 {
        let path = folder.join(if number == 0 { format!("{stem}.{ending}") } else { format!("{stem} ({number}).{ending}") });
        let mut target = match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            opened => opened?,
        };
        return match io::copy(&mut source, &mut target).and_then(|_| target.sync_all()) {
            Ok(()) => Ok(path),
            Err(error) => {
                drop(target);
                let _ = fs::remove_file(&path);
                Err(error)
            }
        };
    }
    Err(ErrorKind::AlreadyExists.into())
}

pub async fn save(from: PathBuf) -> Result<PathBuf, String> {
    let folder = downloads().ok_or("There is no Downloads folder on this computer")?;
    tokio::task::spawn_blocking(move || copy(&from, &folder))
        .await
        .map_err(|_| "Saving was interrupted")?
        .map_err(|error| if error.kind() == ErrorKind::NotFound { "The screenshot no longer exists".into() } else { "The screenshot could not be copied to your Downloads folder".into() })
}

#[cfg(all(windows, not(feature = "fixture-network")))]
pub async fn trash(path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || recycle(&path)).await.map_err(|_| "Moving the file was interrupted")?
}

#[cfg(all(windows, not(feature = "fixture-network")))]
fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    if !path.is_absolute() || !path.is_file() {
        return Err("The screenshot no longer exists".into());
    }
    // The list of files ends with a second zero.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    // SAFETY: the structure is plain data; the list of files outlives the call and ends with two zeros.
    let (code, aborted) = unsafe {
        let mut order: SHFILEOPSTRUCTW = std::mem::zeroed();
        order.wFunc = FO_DELETE;
        order.pFrom = from.as_ptr();
        order.fFlags = flags as u16;
        (SHFileOperationW(&mut order), order.fAnyOperationsAborted)
    };
    match code {
        0 if aborted == 0 => Ok(()),
        0 => Err("The screenshot was not moved".into()),
        code => Err(format!("Windows could not move the screenshot (error {code}). Another program may be using it.")),
    }
}

/// Test builds have a trash of their own.
#[cfg(all(windows, feature = "fixture-network"))]
pub async fn trash(path: PathBuf) -> Result<(), String> {
    let folder = kit::home().ok_or("no test folder")?.join("Trash");
    fs::create_dir_all(&folder).and_then(|()| fs::rename(&path, folder.join(path.file_name().unwrap_or_default()))).map_err(|error| error.to_string())
}

#[cfg(not(windows))]
pub async fn trash(path: PathBuf) -> Result<(), String> {
    if !path.is_file() {
        return Err("The screenshot no longer exists".into());
    }
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
    for line in ["on run argv", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "end run"] {
        command.arg("-e").arg(line);
    }
    command.arg(path);
    finished(command, "Finder could not move the screenshot to the Trash. Allow Tezbar to control Finder in System Settings, Privacy & Security, Automation, if macOS asks").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_never_replace_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let (from, to) = (folder.path().join("a.b.png"), folder.path().join("new/Downloads"));
        fs::write(&from, b"one").unwrap();
        assert_eq!(copy(&from, &to).unwrap(), to.join("a.b.png"));
        fs::write(&from, b"two").unwrap();
        assert_eq!(copy(&from, &to).unwrap(), to.join("a.b (1).png"));
        assert_eq!(copy(&from, &to).unwrap(), to.join("a.b (2).png"));
        assert_eq!((fs::read(to.join("a.b.png")).unwrap(), fs::read(to.join("a.b (1).png")).unwrap()), (b"one".to_vec(), b"two".to_vec()));
        assert!(copy(&folder.path().join("none.png"), &to).is_err());
    }
}
