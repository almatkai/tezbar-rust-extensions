use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryIdentity {
    pub volume_serial: u32,
    pub file_index_high: u32,
    pub file_index_low: u32,
    pub creation_time_high: u32,
    pub creation_time_low: u32,
    pub kind_bits: u32,
}

impl EntryIdentity {
    pub fn is_dir(&self) -> bool {
        (self.kind_bits & FILE_ATTRIBUTE_DIRECTORY) != 0
            && (self.kind_bits & FILE_ATTRIBUTE_REPARSE_POINT) == 0
    }

    pub fn is_file(&self) -> bool {
        (self.kind_bits & FILE_ATTRIBUTE_DIRECTORY) == 0
            && (self.kind_bits & FILE_ATTRIBUTE_REPARSE_POINT) == 0
    }

    pub fn is_symlink(&self) -> bool {
        (self.kind_bits & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
}

#[derive(Clone, Debug)]
pub struct EntryStat {
    pub identity: EntryIdentity,
    pub size: u64,
    pub readonly: bool,
    pub hidden: bool,
}

impl EntryStat {
    pub fn permissions_string(&self) -> String {
        if self.readonly {
            "Read-only"
        } else {
            "Writable"
        }
        .into()
    }
}

pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let resolved = fs::canonicalize(path)?;
    if let Some(value) = resolved.to_str() {
        if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(drive) = value
            .strip_prefix(r"\\?\")
            .filter(|p| p.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(PathBuf::from(drive));
        }
    }
    Ok(resolved)
}

fn handle_identity(path: &Path, follow_reparse: bool) -> io::Result<EntryIdentity> {
    let flags = if follow_reparse {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    let file = OpenOptions::new().access_mode(0).custom_flags(flags).open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(EntryIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        file_index_high: info.nFileIndexHigh,
        file_index_low: info.nFileIndexLow,
        creation_time_high: info.ftCreationTime.dwHighDateTime,
        creation_time_low: info.ftCreationTime.dwLowDateTime,
        kind_bits: info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT),
    })
}

fn stat_path(path: &Path, follow_symlinks: bool) -> io::Result<EntryStat> {
    let meta = if follow_symlinks {
        fs::metadata(path)?
    } else {
        fs::symlink_metadata(path)?
    };
    let identity = handle_identity(path, follow_symlinks)?;
    Ok(EntryStat {
        identity,
        size: meta.len(),
        readonly: meta.permissions().readonly(),
        hidden: (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0,
    })
}

fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub struct VerifiedDir {
    _handle: std::fs::File,
    path: PathBuf,
    identity: EntryIdentity,
}

impl VerifiedDir {
    pub fn open_canonical(path: &Path) -> Result<Self, String> {
        let resolved =
            canonical(path).map_err(|error| format!("Could not open directory: {error}"))?;
        if resolved != path || resolved.to_str().is_none() {
            return Err(
                "The current directory changed. Reopen it before modifying files".into(),
            );
        }
        let handle = OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&resolved)
            .map_err(|error| format!("Could not open directory: {error}"))?;
        let identity =
            handle_identity(&resolved, false).map_err(|e| format!("Could not inspect directory: {e}"))?;
        if !identity.is_dir() {
            return Err("The path must be a directory".into());
        }
        Ok(Self {
            _handle: handle,
            path: resolved,
            identity,
        })
    }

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
        stat_path(&self.path.join(name), follow_symlinks)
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
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path.join(name))
            .map(|_| ())
            .map_err(|error| format!("Could not create file: {error}"))
    }

    pub fn create_dir_exclusive(&self, name: &str) -> Result<(), String> {
        fs::create_dir(self.path.join(name))
            .map_err(|error| format!("Could not create folder: {error}"))
    }

    pub fn rename_exclusive(
        &self,
        from: &str,
        to: &str,
        expected: &EntryIdentity,
    ) -> Result<(), String> {
        self.verify_entry(from, expected, "before rename")?;
        let from_path = self.path.join(from);
        let to_path = self.path.join(to);
        move_exclusive(&from_path, &to_path)
            .map_err(|error| format!("Could not rename: {error}"))?;
        match self.stat_at(to, false) {
            Ok(stat) if &stat.identity == expected => Ok(()),
            _ => {
                let _ = move_exclusive(&to_path, &from_path);
                Err("The selected item or its directory changed during rename".into())
            }
        }
    }
}

pub struct StagingDir<'a> {
    parent: &'a VerifiedDir,
    stage_path: PathBuf,
    item_name: String,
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
        let mut stage_path = None;
        for _ in 0..32 {
            let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = parent
                .path
                .join(format!(".tezbar-trash-{}-{seq}", std::process::id()));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    stage_path = Some(candidate);
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(format!("Could not prepare private staging directory: {err}"));
                }
            }
        }
        let stage_path =
            stage_path.ok_or_else(|| "Could not allocate private staging directory".to_string())?;
        let mut staged = Self {
            parent,
            stage_path,
            item_name: name.to_owned(),
            item_staged: false,
            dir_exists: true,
        };
        let from_path = parent.path.join(name);
        let to_path = staged.stage_path.join(name);
        move_exclusive(&from_path, &to_path)
            .map_err(|error| format!("Could not isolate item for removal: {error}"))?;
        staged.item_staged = true;
        match handle_identity(&to_path, false) {
            Ok(actual) if &actual == expected => Ok(staged),
            _ => {
                staged.rollback_and_cleanup();
                Err(format!(
                    "The selected item or its directory changed {context}"
                ))
            }
        }
    }

    pub fn staged_item_path(&self) -> Result<PathBuf, String> {
        Ok(self.stage_path.join(&self.item_name))
    }

    pub fn trash_with<F>(mut self, trash_fn: F) -> Result<(), String>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        let path = self.staged_item_path()?;
        if let Err(error) = trash_fn(&path) {
            self.rollback_and_cleanup();
            return Err(error);
        }
        self.item_staged = false;
        self.cleanup_dir();
        Ok(())
    }

    pub fn unlink_leaf(mut self) -> Result<(), String> {
        let path = self.staged_item_path()?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                self.rollback_and_cleanup();
                return Err("Could not verify staged item before deletion".into());
            }
        };
        if meta.is_dir() && !meta.file_type().is_symlink_dir() {
            self.rollback_and_cleanup();
            return Err(
                "Permanent recursive deletion of directories is not supported; use Move to Trash instead"
                    .into(),
            );
        }
        let res = if meta.file_type().is_symlink_dir() {
            fs::remove_dir(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(err) = res {
            self.rollback_and_cleanup();
            return Err(format!("Could not permanently delete item: {err}"));
        }
        self.item_staged = false;
        self.cleanup_dir();
        Ok(())
    }

    fn rollback_and_cleanup(&mut self) {
        if self.item_staged {
            let from = self.stage_path.join(&self.item_name);
            let to = self.parent.path.join(&self.item_name);
            if move_exclusive(&from, &to).is_ok() {
                self.item_staged = false;
            }
        }
        self.cleanup_dir();
    }

    fn cleanup_dir(&mut self) {
        if self.dir_exists && !self.item_staged {
            if fs::remove_dir(&self.stage_path).is_ok() {
                self.dir_exists = false;
            }
        }
    }
}

impl Drop for StagingDir<'_> {
    fn drop(&mut self) {
        self.rollback_and_cleanup();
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
        trash::delete(staged_path)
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
    let mut target_name = name.to_string();
    for attempt in 0..32 {
        let dest = trash_dir.join(&target_name);
        match move_exclusive(staged_path, &dest) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                target_name = format!(
                    "{}.{}.{}",
                    name,
                    std::process::id(),
                    STAGE_SEQ.fetch_add(1, Ordering::Relaxed) + attempt
                );
            }
            Err(err) => return Err(format!("Could not move item to fixture Trash: {err}")),
        }
    }
    Err("Could not allocate unique name in fixture Trash".into())
}
