//! Files of the user: where they are, moving without ever replacing one, safe writing, the trash.
use std::{
    fs,
    io::{self, Error, ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

/// A test build gets a pretend home folder and never sees the real one.
#[cfg(feature = "fixture-network")]
pub fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute())
}

#[cfg(not(feature = "fixture-network"))]
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// A path as a person types it: `~` is the home folder and quotes around it are dropped.
/// Nothing for a path that does not start at the root of a drive.
pub fn expand(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches('"').trim();
    let path = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home()?, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    };
    let plain = path.components().all(|part| part != Component::ParentDir);
    (path.is_absolute() && plain).then(|| path.components().collect())
}

pub fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// A real file, not a link to one.
pub fn is_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| about.is_file())
}

/// A real folder, not a link to one.
pub fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| about.is_dir())
}

/// Something has this name, even if it is a broken link.
pub fn taken(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// What went wrong, in words, without a path.
pub fn reason(error: &Error) -> String {
    match error.kind() {
        ErrorKind::NotFound => "it no longer exists".into(),
        ErrorKind::PermissionDenied => "the system did not allow it".into(),
        ErrorKind::AlreadyExists => "something with that name already exists there".into(),
        _ => match error.raw_os_error() {
            Some(32 | 33) if cfg!(windows) => "another program is using it".into(),
            _ => error.to_string(),
        },
    }
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Renames within one drive. The system itself refuses when the new name is taken.
#[cfg(windows)]
fn place(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (old, new) = (wide(from), wide(to));
    // SAFETY: both names end with a zero and outlive the call. No flag: nothing is replaced.
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), 0) } != 0 {
        return Ok(());
    }
    match Error::last_os_error() {
        // Older drives answer "access denied" for a name that a folder has.
        _ if taken(to) && taken(from) => Err(ErrorKind::AlreadyExists.into()),
        error => Err(error),
    }
}

/// Renames within one drive, and only if the new name is free.
#[cfg(not(windows))]
fn place(from: &Path, to: &Path) -> io::Result<()> {
    if is_folder(from) {
        // A new empty folder reserves the name. Renaming puts the old folder in its place, and fails
        // if anything was added to it meanwhile.
        fs::create_dir(to)?;
        return fs::rename(from, to).inspect_err(|_| drop(fs::remove_dir(to)));
    }
    match fs::hard_link(from, to) {
        Ok(()) => fs::remove_file(from).inspect_err(|_| drop(fs::remove_file(to))),
        Err(error) if error.kind() == ErrorKind::AlreadyExists || other_drive(&error) => Err(error),
        // A drive without hard links: an empty file reserves the name, and the rename replaces it.
        Err(_) => {
            fs::OpenOptions::new().write(true).create_new(true).open(to)?;
            fs::rename(from, to).inspect_err(|_| drop(fs::remove_file(to)))
        }
    }
}

fn other_drive(error: &Error) -> bool {
    error.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
}

/// Moves a file or folder to a new name on the same drive, or a file to another drive. Never
/// replaces anything: if the name is taken, both stay as they are.
pub fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    match place(from, to) {
        Err(error) if other_drive(&error) && is_file(from) => {
            let folder = to.parent().ok_or(ErrorKind::NotFound)?;
            let copy = tempfile::Builder::new().prefix(".tezbar-").tempfile_in(folder)?.into_temp_path();
            let written = fs::copy(from, &copy)?;
            if written != fs::metadata(from)?.len() {
                return Err(Error::other("the copy was incomplete"));
            }
            place(&copy, to)?;
            // Without this the file would be in both places.
            fs::remove_file(from).inspect_err(|_| drop(fs::remove_file(to)))
        }
        result => result,
    }
}

/// Writes the whole file or nothing. Keeps the permissions of a file that was there.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path.parent().ok_or(ErrorKind::NotFound)?;
    let mut new = tempfile::Builder::new().prefix(".tezbar-").tempfile_in(folder)?;
    new.write_all(bytes)?;
    new.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).map_or(fs::Permissions::from_mode(0o644), |about| about.permissions());
        fs::set_permissions(new.path(), mode)?;
    }
    new.persist(path).map(drop).map_err(|failure| failure.error)
}

/// Writes a file that must not exist yet.
pub fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes).and_then(|()| file.sync_all()).inspect_err(|_| drop(fs::remove_file(path)))
}

/// A path below a folder, from text such as `scripts/setup.sh`. It can never lead out of the
/// folder, also not through a link.
pub fn below(folder: &Path, raw: &str) -> Result<PathBuf, String> {
    const WRONG: &str = "Enter a path inside the skill folder, such as scripts/setup.sh, without \"..\"";
    let parts: Vec<&str> = raw.trim().split(['/', '\\']).collect();
    let bad = |part: &&str| {
        let odd = part.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c));
        part.is_empty() || part.trim() != *part || part.ends_with('.') || odd
    };
    if parts.iter().any(bad) || !Path::new(raw.trim()).is_relative() {
        return Err(WRONG.into());
    }
    let mut path = folder.to_owned();
    for part in parts {
        path.push(part);
        if path.is_symlink() {
            return Err("That path leads through a link, so it was not used".into());
        }
    }
    Ok(path)
}

/// Moves a file or a folder to the trash of the system.
pub async fn trash(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !taken(path) {
        return Err("It no longer exists".into());
    }
    discard(path.to_owned()).await?;
    if taken(path) {
        return Err("It could not be moved to the trash".into());
    }
    Ok(())
}

#[cfg(all(windows, not(feature = "fixture-network")))]
async fn discard(path: PathBuf) -> Result<(), String> {
    crate::shared::blocking(move || recycle(&path)).await
}

#[cfg(all(windows, not(feature = "fixture-network")))]
fn recycle(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
    };
    // The list of files ends with a second zero.
    let from: Vec<u16> = wide(path).into_iter().chain([0]).collect();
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
        0 => Err("It was not moved to the Recycle Bin".into()),
        code => Err(format!("Windows could not move it to the Recycle Bin (error {code}). Another program may be using it.")),
    }
}

/// Test builds have a trash of their own.
#[cfg(all(windows, feature = "fixture-network"))]
async fn discard(path: PathBuf) -> Result<(), String> {
    let folder = home().ok_or("no test folder")?.join("Trash");
    fs::create_dir_all(&folder).and_then(|()| fs::rename(&path, folder.join(name(&path)))).map_err(|error| error.to_string())
}

#[cfg(not(windows))]
async fn discard(path: PathBuf) -> Result<(), String> {
    let mut command = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/osascript"));
    for line in ["on run argv", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "end run"] {
        command.arg("-e").arg(line);
    }
    command.arg(path).stdin(std::process::Stdio::null()).kill_on_drop(true);
    const FAILED: &str = "Finder could not move it to the Trash. If macOS asks, allow Tezbar to control Finder in System Settings, Privacy & Security, Automation.";
    match tokio::time::timeout(std::time::Duration::from_secs(60), command.output()).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        _ => Err(FAILED.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_never_replaces_anything() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        fs::write(at("a.txt"), "one").unwrap();
        fs::write(at("б.txt"), "two").unwrap();
        assert_eq!(relocate(&at("a.txt"), &at("б.txt")).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!((fs::read(at("a.txt")).unwrap(), fs::read(at("б.txt")).unwrap()), (b"one".to_vec(), b"two".to_vec()));
        relocate(&at("a.txt"), &at("новый 🚀.txt")).unwrap();
        assert!(!at("a.txt").exists() && fs::read(at("новый 🚀.txt")).unwrap() == b"one");
        assert_eq!(relocate(&at("a.txt"), &at("c.txt")).unwrap_err().kind(), ErrorKind::NotFound);
        assert!(!at("c.txt").exists());

        fs::create_dir(at("skill")).unwrap();
        fs::write(at("skill/SKILL.md"), "x").unwrap();
        fs::create_dir(at("other")).unwrap();
        assert_eq!(relocate(&at("skill"), &at("other")).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(relocate(&at("б.txt"), &at("other")).unwrap_err().kind(), ErrorKind::AlreadyExists);
        relocate(&at("skill"), &at("renamed")).unwrap();
        assert!(at("renamed/SKILL.md").is_file() && !at("skill").exists());
    }

    #[test]
    fn files_are_written_whole() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        create(&path, b"old").unwrap();
        assert_eq!(create(&path, b"new").unwrap_err().kind(), ErrorKind::AlreadyExists);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            write(&path, b"new").unwrap();
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
        }
        write(&path, "новый".as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "новый");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn paths_stay_inside_their_folder() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(below(folder.path(), " scripts/setup.sh ").unwrap(), folder.path().join("scripts").join("setup.sh"));
        for bad in ["", "/etc/hosts", "../x", "a/../../x", "a//b", "C:\\x", "a/./b", "..", "a:b", "~/../x", "a/ b"] {
            assert!(below(folder.path(), bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", folder.path().join("out")).unwrap();
            assert!(below(folder.path(), "out/file").is_err());
        }
    }

    #[test]
    fn typed_paths_are_understood() {
        let folder = std::env::temp_dir();
        let text = folder.to_str().unwrap();
        assert_eq!(expand(&format!(" \"{text}\" ")), Some(folder.components().collect()));
        assert_eq!((expand("relative"), expand(""), expand(&format!("{text}/../x"))), (None, None, None));
    }
}
