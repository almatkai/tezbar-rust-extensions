use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryIdentity {
    pub dev: u64,
    pub ino: u64,
    pub mode_kind: u32,
    #[cfg(target_os = "macos")]
    pub birth_sec: i64,
    #[cfg(target_os = "macos")]
    pub birth_nsec: i64,
    #[cfg(not(target_os = "macos"))]
    pub ctime_sec: i64,
    #[cfg(not(target_os = "macos"))]
    pub ctime_nsec: i64,
}

impl EntryIdentity {
    pub fn is_dir(&self) -> bool {
        self.mode_kind == (libc::S_IFDIR as u32)
    }

    pub fn is_file(&self) -> bool {
        self.mode_kind == (libc::S_IFREG as u32)
    }

    pub fn is_symlink(&self) -> bool {
        self.mode_kind == (libc::S_IFLNK as u32)
    }
}

#[derive(Clone, Debug)]
pub struct EntryStat {
    pub identity: EntryIdentity,
    pub size: u64,
    pub mode: u32,
    pub hidden: bool,
}

impl EntryStat {
    pub fn permissions_string(&self) -> String {
        format!("{:03o}", self.mode & 0o777)
    }
}

fn cstring_bytes(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in path"))
}

fn cstring_str(value: &str) -> io::Result<CString> {
    cstring_bytes(value.as_bytes())
}

fn cstring_path(path: &Path) -> io::Result<CString> {
    cstring_bytes(path.as_os_str().as_bytes())
}

fn identity_from_stat(st: &libc::stat) -> EntryIdentity {
    EntryIdentity {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        mode_kind: (st.st_mode as u32) & (libc::S_IFMT as u32),
        #[cfg(target_os = "macos")]
        birth_sec: st.st_birthtime as i64,
        #[cfg(target_os = "macos")]
        birth_nsec: st.st_birthtime_nsec as i64,
        #[cfg(not(target_os = "macos"))]
        ctime_sec: st.st_ctime as i64,
        #[cfg(not(target_os = "macos"))]
        ctime_nsec: st.st_ctime_nsec as i64,
    }
}

fn stat_from_libc(st: &libc::stat) -> EntryStat {
    #[cfg(target_os = "macos")]
    let hidden = (st.st_flags & libc::UF_HIDDEN) != 0;
    #[cfg(not(target_os = "macos"))]
    let hidden = false;

    EntryStat {
        identity: identity_from_stat(st),
        size: st.st_size.max(0) as u64,
        mode: st.st_mode as u32,
        hidden,
    }
}

fn fstat_fd(fd: &OwnedFd) -> io::Result<EntryStat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), &mut st) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat_from_libc(&st))
}

fn stat_at_fd(dir: RawFd, name: &CString, flags: libc::c_int) -> io::Result<EntryStat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, flags) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stat_from_libc(&st))
}

fn renameat_exclusive(
    from_dir: &OwnedFd,
    from: &CString,
    to_dir: &OwnedFd,
    to: &CString,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::renameatx_np(
            from_dir.as_raw_fd(),
            from.as_ptr(),
            to_dir.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            from_dir.as_raw_fd(),
            from.as_ptr(),
            to_dir.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

pub struct VerifiedDir {
    fd: OwnedFd,
    path: PathBuf,
    identity: EntryIdentity,
}

impl VerifiedDir {
    /// Opens `path` as a canonical directory with `O_DIRECTORY | O_NOFOLLOW`,
    /// ensuring the path has no symlink components and recording its identity.
    pub fn open_canonical(path: &Path) -> Result<Self, String> {
        let resolved =
            canonical(path).map_err(|error| format!("Could not open directory: {error}"))?;
        if resolved != path || resolved.to_str().is_none() {
            return Err("The current directory changed. Reopen it before modifying files".into());
        }
        let c_path = cstring_path(path).map_err(|error| error.to_string())?;
        let raw_fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if raw_fd < 0 {
            return Err(format!(
                "Could not open directory: {}",
                io::Error::last_os_error()
            ));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let stat =
            fstat_fd(&fd).map_err(|error| format!("Could not inspect directory: {error}"))?;
        if !stat.identity.is_dir() {
            return Err("The path must be a directory".into());
        }
        Ok(Self {
            fd,
            path: resolved,
            identity: stat.identity,
        })
    }

    /// Re-opens `path` and verifies its inode/device/birth identity still matches `expected`.
    pub fn open_verified(
        path: &Path,
        expected: &EntryIdentity,
        context: &str,
    ) -> Result<Self, String> {
        let dir = Self::open_canonical(path)?;
        if &dir.identity != expected {
            return Err(format!(
                "The current directory changed {context}. Refresh and try again"
            ));
        }
        Ok(dir)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> &EntryIdentity {
        &self.identity
    }

    pub fn stat_at(&self, name: &str, follow_symlinks: bool) -> io::Result<EntryStat> {
        let c_name = cstring_str(name)?;
        let flags = if follow_symlinks {
            0
        } else {
            libc::AT_SYMLINK_NOFOLLOW
        };
        stat_at_fd(self.fd.as_raw_fd(), &c_name, flags)
    }

    pub fn verify_entry(
        &self,
        name: &str,
        expected: &EntryIdentity,
        context: &str,
    ) -> Result<EntryStat, String> {
        let stat = self
            .stat_at(name, false)
            .map_err(|_| format!("The selected item is no longer present or changed {context}"))?;
        if &stat.identity != expected {
            return Err(format!(
                "The selected item or its directory changed {context}"
            ));
        }
        Ok(stat)
    }

    pub fn verify_target(
        &self,
        name: &str,
        expected: &EntryIdentity,
        context: &str,
    ) -> Result<EntryStat, String> {
        let stat = self
            .stat_at(name, true)
            .map_err(|_| format!("The linked target is no longer present or changed {context}"))?;
        if &stat.identity != expected {
            return Err(format!("The linked target changed {context}"));
        }
        Ok(stat)
    }

    pub fn create_file_exclusive(&self, name: &str) -> Result<(), String> {
        let c_name = cstring_str(name).map_err(|e| e.to_string())?;
        let raw_fd = unsafe {
            libc::openat(
                self.fd.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o666,
            )
        };
        if raw_fd < 0 {
            return Err(format!(
                "Could not create file: {}",
                io::Error::last_os_error()
            ));
        }
        let _file = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        Ok(())
    }

    pub fn create_dir_exclusive(&self, name: &str) -> Result<(), String> {
        let c_name = cstring_str(name).map_err(|e| e.to_string())?;
        let rc = unsafe { libc::mkdirat(self.fd.as_raw_fd(), c_name.as_ptr(), 0o777) };
        if rc != 0 {
            return Err(format!(
                "Could not create folder: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub fn rename_exclusive(
        &self,
        from: &str,
        to: &str,
        expected: &EntryIdentity,
    ) -> Result<(), String> {
        self.rename_exclusive_with(from, to, expected, || {})
    }

    fn rename_exclusive_with(
        &self,
        from: &str,
        to: &str,
        expected: &EntryIdentity,
        after_move: impl FnOnce(),
    ) -> Result<(), String> {
        self.verify_entry(from, expected, "before rename")?;
        let c_from = cstring_str(from).map_err(|e| e.to_string())?;
        let c_to = cstring_str(to).map_err(|e| e.to_string())?;
        renameat_exclusive(&self.fd, &c_from, &self.fd, &c_to)
            .map_err(|error| format!("Could not rename: {error}"))?;
        after_move();
        self.verify_entry(to, expected, "during rename")
            .map(|_| ())
            .map_err(|error| {
                format!("{error}. The selected item could not be verified at {to:?}.")
            })
    }
}

/// Private `0700` staging directory inside `VerifiedDir` that isolates an identity-verified
/// entry before Trash or single-leaf deletion and reports recovery if rollback fails.
pub struct StagingDir<'a> {
    parent: &'a VerifiedDir,
    c_stage_name: CString,
    stage_fd: OwnedFd,
    item_name: String,
    c_item_name: CString,
    expected: EntryIdentity,
    item_staged: bool,
    dir_exists: bool,
}

impl<'a> StagingDir<'a> {
    pub fn stage_entry(
        parent: &'a VerifiedDir,
        name: &str,
        expected: &EntryIdentity,
        context: &str,
    ) -> Result<Self, String> {
        parent.verify_entry(name, expected, context)?;
        let c_item_name = cstring_str(name).map_err(|e| e.to_string())?;
        // Linux can change ctime during rename. Retain the selected inode so a failed
        // identity check can still restore that exact entry without trusting its new name.
        #[cfg(target_os = "linux")]
        let selected_fd = {
            let raw_fd = unsafe {
                libc::openat(
                    parent.fd.as_raw_fd(),
                    c_item_name.as_ptr(),
                    libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if raw_fd < 0 {
                return Err(format!(
                    "Could not pin the selected item: {}",
                    io::Error::last_os_error()
                ));
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            if !matches!(fstat_fd(&fd), Ok(stat) if stat.identity == *expected) {
                return Err(format!("The selected item changed {context}"));
            }
            fd
        };
        let mut created = None;
        for _ in 0..32 {
            let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!(".tezbar-trash-{}-{seq}", std::process::id());
            let c_candidate = cstring_str(&candidate).map_err(|e| e.to_string())?;
            let rc = unsafe { libc::mkdirat(parent.fd.as_raw_fd(), c_candidate.as_ptr(), 0o700) };
            if rc == 0 {
                created = Some(c_candidate);
                break;
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EEXIST) {
                return Err(format!(
                    "Could not prepare private staging directory: {err}"
                ));
            }
        }
        let c_stage_name =
            created.ok_or_else(|| "Could not allocate private staging directory".to_string())?;
        let raw_stage = unsafe {
            libc::openat(
                parent.fd.as_raw_fd(),
                c_stage_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if raw_stage < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::unlinkat(
                    parent.fd.as_raw_fd(),
                    c_stage_name.as_ptr(),
                    libc::AT_REMOVEDIR,
                );
            }
            return Err(format!("Could not open private staging directory: {err}"));
        }
        let stage_fd = unsafe { OwnedFd::from_raw_fd(raw_stage) };
        let mut stage_st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(stage_fd.as_raw_fd(), &mut stage_st) } != 0
            || !identity_from_stat(&stage_st).is_dir()
            || stage_st.st_uid != unsafe { libc::geteuid() }
        {
            unsafe {
                libc::unlinkat(
                    parent.fd.as_raw_fd(),
                    c_stage_name.as_ptr(),
                    libc::AT_REMOVEDIR,
                );
            }
            return Err("Private staging directory failed ownership verification".into());
        }

        let mut staged = Self {
            parent,
            c_stage_name,
            stage_fd,
            item_name: name.to_owned(),
            c_item_name,
            expected: expected.clone(),
            item_staged: false,
            dir_exists: true,
        };

        renameat_exclusive(
            &parent.fd,
            &staged.c_item_name,
            &staged.stage_fd,
            &staged.c_item_name,
        )
        .map_err(|error| format!("Could not isolate item for removal: {error}"))?;
        staged.item_staged = true;

        if staged.verify_staged_name().is_err() {
            #[cfg(target_os = "linux")]
            if let Ok(stat) = fstat_fd(&selected_fd) {
                staged.expected = stat.identity;
            }
            return Err(staged.rollback_after_error(format!(
                "The selected item or its directory changed {context}"
            )));
        }

        Ok(staged)
    }

    #[cfg(target_os = "macos")]
    fn stage_dir_path(&self) -> Result<PathBuf, String> {
        let mut buf = [0u8; libc::PATH_MAX as usize];
        let rc =
            unsafe { libc::fcntl(self.stage_fd.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
        if rc == -1 {
            return Err(format!(
                "Could not resolve the staging directory path: {}",
                io::Error::last_os_error()
            ));
        }
        let len = buf
            .iter()
            .position(|&b| b == 0)
            .ok_or("Unterminated staging directory path")?;
        let path = Path::new(std::ffi::OsStr::from_bytes(&buf[..len]));
        if !path.is_absolute() {
            return Err("The staging directory path is not absolute".into());
        }
        Ok(path.to_owned())
    }

    fn original_stage_path(&self) -> PathBuf {
        self.parent
            .path
            .join(std::ffi::OsStr::from_bytes(self.c_stage_name.as_bytes()))
    }

    #[cfg(not(target_os = "macos"))]
    fn stage_dir_path(&self) -> Result<PathBuf, String> {
        Ok(self.original_stage_path())
    }

    fn verify_staged_entry(&self, dir: RawFd, name: &CString) -> Result<(), String> {
        let entry = stat_at_fd(dir, name, libc::AT_SYMLINK_NOFOLLOW)
            .map_err(|error| format!("Could not verify the staged item: {error}"))?;
        if entry.identity != self.expected {
            return Err("The staged item changed".into());
        }
        Ok(())
    }

    fn verify_staged_name(&self) -> Result<(), String> {
        self.verify_staged_entry(self.stage_fd.as_raw_fd(), &self.c_item_name)
    }

    fn verified_staged_path(&self) -> Result<PathBuf, String> {
        let path = self.stage_dir_path()?;
        let stage = fstat_fd(&self.stage_fd)
            .map_err(|error| format!("Could not inspect the staging directory: {error}"))?;
        let _dir =
            VerifiedDir::open_verified(&path, &stage.identity, "while resolving the staged item")?;
        let path = path.join(&self.item_name);
        let c_path = cstring_path(&path).map_err(|error| error.to_string())?;
        self.verify_staged_entry(libc::AT_FDCWD, &c_path)?;
        Ok(path)
    }

    pub fn trash_with<F>(mut self, trash_fn: F) -> Result<(), String>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        let path = match self.verified_staged_path() {
            Ok(path) => path,
            Err(error) => return Err(self.rollback_after_error(error)),
        };
        if let Err(error) = trash_fn(&path) {
            return Err(self.rollback_after_error(error));
        }
        self.item_staged = false;
        self.cleanup_dir();
        Ok(())
    }

    pub fn unlink_leaf(mut self) -> Result<(), String> {
        if self.expected.is_dir() {
            return Err(self.rollback_after_error(
                "Permanent recursive deletion of directories is not supported; use Move to Trash instead"
                    .into(),
            ));
        }
        if let Err(error) = self.verify_staged_name() {
            return Err(self.rollback_after_error(error));
        }
        let unlink_rc =
            unsafe { libc::unlinkat(self.stage_fd.as_raw_fd(), self.c_item_name.as_ptr(), 0) };
        if unlink_rc != 0 {
            let err = io::Error::last_os_error();
            return Err(
                self.rollback_after_error(format!("Could not permanently delete item: {err}"))
            );
        }
        self.item_staged = false;
        self.cleanup_dir();
        Ok(())
    }

    fn rollback_after_error(&mut self, error: String) -> String {
        let restore = self.verify_staged_name().and_then(|()| {
            renameat_exclusive(
                &self.stage_fd,
                &self.c_item_name,
                &self.parent.fd,
                &self.c_item_name,
            )
            .map_err(|error| error.to_string())
        });
        match restore {
            Ok(()) => {
                self.item_staged = false;
                self.cleanup_dir();
                error
            }
            Err(restore_error) => {
                let location = match self.verified_staged_path() {
                    Ok(path) => format!("Recover the selected item at {path:?}"),
                    Err(resolve_error) => {
                        let last_known = self.original_stage_path().join(&self.item_name);
                        format!(
                            "Recovery location unresolved ({resolve_error}). Last known staging path: {last_known:?}"
                        )
                    }
                };
                format!("{error}. Could not restore the item to its original name ({restore_error}). {location}")
            }
        }
    }

    fn cleanup_dir(&mut self) {
        if self.dir_exists && !self.item_staged {
            let is_our_stage = fstat_fd(&self.stage_fd).and_then(|stage| {
                let named = stat_at_fd(
                    self.parent.fd.as_raw_fd(),
                    &self.c_stage_name,
                    libc::AT_SYMLINK_NOFOLLOW,
                )?;
                Ok(named.identity == stage.identity)
            });
            if !matches!(is_our_stage, Ok(true)) {
                return;
            }
            let rc = unsafe {
                libc::unlinkat(
                    self.parent.fd.as_raw_fd(),
                    self.c_stage_name.as_ptr(),
                    libc::AT_REMOVEDIR,
                )
            };
            if rc == 0 {
                self.dir_exists = false;
            }
        }
    }
}

impl Drop for StagingDir<'_> {
    fn drop(&mut self) {
        self.cleanup_dir();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn replacement_after_rename_is_never_moved_back() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        let original = root.join("before.txt");
        let destination = root.join("after.txt");
        let displaced = root.join("selected.txt");
        fs::write(&original, "selected contents").unwrap();
        let directory = VerifiedDir::open_canonical(&root).unwrap();
        let identity = directory.stat_at("before.txt", false).unwrap().identity;

        let error = directory
            .rename_exclusive_with("before.txt", "after.txt", &identity, || {
                fs::rename(&destination, &displaced).unwrap();
                fs::write(&destination, "unrelated contents").unwrap();
            })
            .unwrap_err();

        assert!(error.contains("The selected item could not be verified"), "{error}");
        assert!(!original.exists());
        assert_eq!(fs::read_to_string(destination).unwrap(), "unrelated contents");
        assert_eq!(fs::read_to_string(displaced).unwrap(), "selected contents");
    }

    #[test]
    fn trash_refuses_lexical_path_when_getpath_fails() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        let name = "selected.txt";
        fs::write(root.join(name), "selected contents").unwrap();
        let dir = VerifiedDir::open_canonical(&root).unwrap();
        let identity = dir.stat_at(name, false).unwrap().identity;
        let mut stage = StagingDir::stage_entry(&dir, name, &identity, "in fixture").unwrap();
        let staged_path = stage.original_stage_path().join(name);

        // A socket descriptor makes the actual macOS F_GETPATH call fail.
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        stage.stage_fd = socket.into();
        let error = stage
            .trash_with(|_| panic!("Trash should never receive a lexical fallback path"))
            .unwrap_err();

        assert!(
            error.contains("Could not resolve the staging directory path"),
            "{error}"
        );
        assert!(error.contains("Recovery location unresolved"), "{error}");
        assert_eq!(
            fs::read_to_string(staged_path).unwrap(),
            "selected contents"
        );
    }

    #[test]
    fn rollback_collision_reports_verified_path_in_renamed_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path()).unwrap();
        let original_parent = root.join("original-parent");
        let renamed_parent = root.join("renamed-parent");
        fs::create_dir(&original_parent).unwrap();
        let name = "selected.txt";
        fs::write(original_parent.join(name), "selected contents").unwrap();
        let dir = VerifiedDir::open_canonical(&original_parent).unwrap();
        let identity = dir.stat_at(name, false).unwrap().identity;
        let stage = StagingDir::stage_entry(&dir, name, &identity, "in fixture").unwrap();
        let old_stage = stage.original_stage_path();
        let new_stage = renamed_parent.join(old_stage.file_name().unwrap());
        let selected_path = new_stage.join(name);
        let replacement_path = renamed_parent.join(name);

        let error = stage
            .trash_with(|path| {
                assert_eq!(path, old_stage.join(name));
                fs::rename(&original_parent, &renamed_parent).unwrap();
                fs::write(&replacement_path, "replacement contents").unwrap();
                fs::create_dir_all(&old_stage).unwrap();
                fs::write(old_stage.join(name), "decoy contents").unwrap();
                Err("Fixture Trash is unavailable".into())
            })
            .unwrap_err();

        assert!(error.contains("Fixture Trash is unavailable"), "{error}");
        assert!(
            error.contains("Could not restore the item to its original name"),
            "{error}"
        );
        assert!(
            error.contains(&format!("Recover the selected item at {selected_path:?}")),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(&selected_path).unwrap(),
            "selected contents"
        );
        assert_eq!(
            fs::read_to_string(&replacement_path).unwrap(),
            "replacement contents"
        );
        assert_eq!(
            fs::read_to_string(old_stage.join(name)).unwrap(),
            "decoy contents"
        );
    }

    #[test]
    fn staged_substitution_blocks_trash_and_unlink() {
        for trash in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = canonical(temp.path()).unwrap();
            let name = "selected.txt";
            let selected_path = root.join(name);
            fs::write(&selected_path, "selected contents").unwrap();
            let dir = VerifiedDir::open_canonical(&root).unwrap();
            let identity = dir.stat_at(name, false).unwrap().identity;
            let stage = StagingDir::stage_entry(&dir, name, &identity, "in fixture").unwrap();
            let staged_path = stage.original_stage_path().join(name);
            let moved_path = root.join("moved-selected.txt");
            fs::rename(&staged_path, &moved_path).unwrap();
            fs::write(&staged_path, "substitute contents").unwrap();
            fs::write(&selected_path, "replacement contents").unwrap();

            let error = if trash {
                stage.trash_with(|_| panic!("Trash should never receive a staged substitute"))
            } else {
                stage.unlink_leaf()
            }
            .unwrap_err();

            assert!(error.contains("The staged item changed"), "{error}");
            assert!(error.contains("Recovery location unresolved"), "{error}");
            assert!(
                error.contains(&format!("Last known staging path: {staged_path:?}")),
                "{error}"
            );
            assert_eq!(
                fs::read_to_string(&staged_path).unwrap(),
                "substitute contents"
            );
            assert_eq!(
                fs::read_to_string(&moved_path).unwrap(),
                "selected contents"
            );
            assert_eq!(
                fs::read_to_string(&selected_path).unwrap(),
                "replacement contents"
            );
        }
    }
}

pub fn move_to_trash_default(staged_path: &Path) -> Result<(), String> {
    #[cfg(any(feature = "fixture-desktop", test))]
    {
        let trash_dir = std::env::var_os("TEZBAR_FILE_MANAGER_FIXTURE_TRASH").ok_or_else(|| {
            "TEZBAR_FILE_MANAGER_FIXTURE_TRASH must be set in fixture-desktop mode".to_string()
        })?;
        move_to_fixture_trash(staged_path, Path::new(&trash_dir))
    }
    #[cfg(not(any(feature = "fixture-desktop", test)))]
    {
        move_to_os_trash(staged_path)
            .map_err(|error| format!("Could not move item to the operating system Trash: {error}"))
    }
}

#[cfg(any(feature = "fixture-desktop", test))]
pub fn move_to_fixture_trash(staged_path: &Path, trash_root: &Path) -> Result<(), String> {
    let trash_dir = canonical(trash_root)
        .map_err(|error| format!("Fixture trash directory unavailable: {error}"))?;
    if !trash_dir.is_dir() {
        return Err("Fixture trash path is not a directory".into());
    }
    let name = staged_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid item name for Trash")?;
    let parent = staged_path
        .parent()
        .ok_or("Missing staged parent directory")?;
    let from_dir = VerifiedDir::open_canonical(parent)?;
    let to_dir = VerifiedDir::open_canonical(&trash_dir)?;
    let c_from = cstring_str(name).map_err(|e| e.to_string())?;
    let mut target_name = name.to_string();
    for attempt in 0..32 {
        let c_to = cstring_str(&target_name).map_err(|e| e.to_string())?;
        match renameat_exclusive(&from_dir.fd, &c_from, &to_dir.fd, &c_to) {
            Ok(()) => return Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                target_name = format!(
                    "{}.{}.{}",
                    name,
                    std::process::id(),
                    STAGE_SEQ.fetch_add(1, Ordering::Relaxed) + attempt
                );
            }
            Err(err) => {
                return Err(format!("Could not move item to fixture Trash: {err}"));
            }
        }
    }
    Err("Could not allocate unique name in fixture Trash".into())
}

#[cfg(not(any(feature = "fixture-desktop", test)))]
fn move_to_os_trash(path: &Path) -> Result<(), trash::Error> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::new();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context.delete(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path)
    }
}
