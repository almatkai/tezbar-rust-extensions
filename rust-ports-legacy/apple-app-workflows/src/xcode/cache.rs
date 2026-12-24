use super::*;
use std::{
    ffi::{CStr, CString, OsStr},
    fs::{self, File, Metadata},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
};

const TRASH: &str = r#"
on run argv
    set targetFile to (POSIX file (item 1 of argv)) as alias
    tell application id "com.apple.finder" to delete targetFile
end run
"#;

fn c_path(path: &OsStr) -> io::Result<CString> {
    CString::new(path.as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn open_dir(parent: libc::c_int, name: &CStr) -> io::Result<File> {
    // Every component is opened relative to its parent, with symlink traversal disabled.
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_chain(path: &Path) -> io::Result<Vec<File>> {
    let mut chain = vec![open_dir(libc::AT_FDCWD, c"/")?];
    for part in path.components().skip(1) {
        let name = c_path(part.as_os_str())?;
        chain.push(open_dir(chain.last().unwrap().as_raw_fd(), &name)?);
    }
    Ok(chain)
}

fn identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn same_entry(left: &File, right: &File) -> io::Result<bool> {
    Ok(identity(&left.metadata()?) == identity(&right.metadata()?))
}

fn attributes(meta: &Metadata) -> impl Eq {
    (
        identity(meta),
        meta.created().ok(),
        meta.mode(),
        meta.uid(),
        meta.gid(),
        meta.nlink(),
        meta.size(),
        meta.mtime(),
        meta.mtime_nsec(),
    )
}

fn rename_exclusive(from: &File, to: &File, name: &CStr) -> io::Result<()> {
    // RENAME_EXCL also rejects an existing empty directory or dangling symlink.
    let result = unsafe {
        libc::renameatx_np(
            from.as_raw_fd(),
            name.as_ptr(),
            to.as_raw_fd(),
            name.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

struct Cache {
    path: PathBuf,
    name: CString,
    directories: Vec<File>,
    approved: Metadata,
}

impl Cache {
    fn capture(path: PathBuf) -> io::Result<Option<Self>> {
        let directories = match open_chain(&path) {
            Ok(chain) => chain,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let name = c_path(path.file_name().unwrap())?;
        let approved = directories.last().unwrap().metadata()?;
        Ok(Some(Self {
            path,
            name,
            directories,
            approved,
        }))
    }

    fn parent(&self) -> &File {
        &self.directories[self.directories.len() - 2]
    }

    fn verify(&self) -> Result<(), String> {
        if self.is_current().unwrap_or(false) {
            return Ok(());
        }
        Err(format!(
            "Xcode cache changed after selection: {}",
            self.path.display()
        ))
    }

    fn is_current(&self) -> io::Result<bool> {
        let current = open_chain(&self.path)?;
        for (before, after) in self.directories.iter().zip(&current) {
            if !same_entry(before, after)? {
                return Ok(false);
            }
        }
        let current = current.last().unwrap().metadata()?;
        Ok(attributes(&current) == attributes(&self.approved)
            && (current.ctime(), current.ctime_nsec())
                == (self.approved.ctime(), self.approved.ctime_nsec()))
    }

    fn is_parent_current(&self) -> io::Result<bool> {
        let parents = open_chain(self.path.parent().unwrap())?;
        for (before, after) in self.directories.iter().zip(&parents) {
            if !same_entry(before, after)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn stage(&self, staging: &Stage) -> Result<(), String> {
        rename_exclusive(self.parent(), &staging.dir, &self.name).map_err(|error| {
            format!("Could not privately stage {}: {error}", self.path.display())
        })?;
        if self.is_parent_current().unwrap_or(false) && self.is_staged(staging).unwrap_or(false) {
            return Ok(());
        }
        Err(self.recover(staging, "Xcode cache changed while staging"))
    }

    fn is_staged(&self, staging: &Stage) -> io::Result<bool> {
        let chain = open_chain(&staging.path)?;
        let visible = chain.last().unwrap();
        if !same_entry(visible, &staging.dir)? {
            return Ok(false);
        }
        // A rename can change ctime. Keep the approved leaf open and compare the
        // staged entry to its original identity and rename-stable attributes.
        self.approved_in(visible)
    }

    fn approved_in(&self, directory: &File) -> io::Result<bool> {
        let item = open_dir(directory.as_raw_fd(), &self.name)?.metadata()?;
        Ok(attributes(&item) == attributes(&self.approved))
    }

    fn recover(&self, staging: &Stage, reason: &str) -> String {
        if !self.approved_in(&staging.dir).unwrap_or(false) {
            return format!("{reason}. Recovery could not verify the approved item. No staged entry was restored.");
        }
        match rename_exclusive(&staging.dir, self.parent(), &self.name) {
            Ok(()) if self.approved_in(self.parent()).unwrap_or(false) => {
                format!("{reason}. Restored the item to its original directory.")
            }
            Ok(()) => format!("{reason}. The restored item's identity could not be verified."),
            Err(error) => format!(
                "{reason}. Could not restore the item without overwriting ({error}). Check {}.",
                staging.path.join(self.path.file_name().unwrap()).display()
            ),
        }
    }
}

struct Stage {
    path: PathBuf,
    dir: File,
}

impl Stage {
    fn new(temp: &Path) -> io::Result<Self> {
        let template = temp.canonicalize()?.join("tezbar-xcode-trash.XXXXXXXX");
        let template = c_path(template.as_os_str())?;
        let mut bytes = template.into_bytes_with_nul();
        // mkdtemp creates a randomly named directory with mode 0700.
        if unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        let path = PathBuf::from(OsStr::from_bytes(&bytes[..bytes.len() - 1]));
        let dir = open_dir(libc::AT_FDCWD, &c_path(path.as_os_str())?)?;
        Ok(Self { path, dir })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if open_chain(&self.path)
            .and_then(|chain| same_entry(chain.last().unwrap(), &self.dir))
            .unwrap_or(false)
        {
            // Preserve nonempty staging directories for manual recovery.
            let _ = fs::remove_dir(&self.path);
        }
    }
}

pub(super) async fn clear(ctx: &ExtensionContext, paths: &[&str]) -> CoreResult {
    let root = home()?.canonicalize().map_err(|e| e.to_string())?;
    let mut selected = Vec::new();
    for relative in paths {
        let path = root.join(relative);
        if let Some(cache) = Cache::capture(path.clone())
            .map_err(|e| format!("Could not select Xcode cache {}: {e}", path.display()))?
        {
            selected.push(cache);
        }
    }
    if selected.is_empty() {
        return Ok(sdk::no_view("No Xcode cache directories found."));
    }
    let summary = selected
        .iter()
        .map(|cache| cache.path.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    if !confirm(ctx, "Move Xcode Data to Trash?", &summary, "Move to Trash").await? {
        return Ok(sdk::unchanged());
    }
    for cache in &selected {
        cache.verify()?;
    }
    for cache in &selected {
        if home()?.canonicalize().ok().as_ref() != Some(&root) {
            return Err("Home directory changed after selection.".into());
        }
        let stage = Stage::new(&std::env::temp_dir()).map_err(|e| e.to_string())?;
        let path = stage.path.join(cache.path.file_name().unwrap());
        let argv = [path.to_str().ok_or("Non-UTF-8 staging path")?];
        cache.verify()?;
        cache.stage(&stage)?;
        let result = trash(ctx, &stage, &path, &argv).await;
        if let Err(error) = result {
            if error.ends_with("timed out") {
                // Finder may still be handling the request after osascript exits.
                return Err(format!(
                    "Trash outcome is uncertain. Check {} and Trash.",
                    path.display()
                ));
            }
            return Err(cache.recover(&stage, &error));
        }
    }
    Ok(sdk::no_view("Moved selected Xcode data to Trash."))
}

async fn trash(
    ctx: &ExtensionContext,
    stage: &Stage,
    path: &Path,
    argv: &[&str],
) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    if fixture("enabled").is_some() {
        append_effect(ctx, "trash", argv)?;
        let destination = ctx
            .paths
            .data_dir
            .join("synthetic-trash")
            .join(stage.path.file_name().unwrap());
        fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
        return fs::rename(path, destination.join(path.file_name().unwrap()))
            .map_err(|e| e.to_string());
    }
    let _ = (stage, path);
    effect_script(ctx, "trash", TRASH, argv).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_between_check_and_stage_is_left_in_staging() {
        let root = Stage::new(&std::env::temp_dir()).unwrap();
        let original = root.path.join("DerivedData");
        let retained = root.path.join("retained");
        fs::create_dir(&original).unwrap();
        let cache = Cache::capture(original.clone()).unwrap().unwrap();
        cache.verify().unwrap();
        fs::rename(&original, &retained).unwrap();
        fs::create_dir(&original).unwrap();
        fs::write(original.join("replacement"), "").unwrap();

        let stage = Stage::new(&root.path).unwrap();
        assert!(cache
            .stage(&stage)
            .unwrap_err()
            .contains("Recovery could not verify"));
        assert!(!original.exists());
        assert!(retained.is_dir());
        assert!(stage.path.join("DerivedData/replacement").is_file());
        fs::remove_dir_all(&root.path).unwrap();
    }

    #[test]
    fn recovery_does_not_move_a_post_stage_substitute() {
        let root = Stage::new(&std::env::temp_dir()).unwrap();
        let original = root.path.join("DerivedData");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("approved"), "").unwrap();
        let cache = Cache::capture(original.clone()).unwrap().unwrap();
        let stage = Stage::new(&root.path).unwrap();
        cache.stage(&stage).unwrap();
        let staged = stage.path.join("DerivedData");
        let retained = root.path.join("retained");
        fs::rename(&staged, &retained).unwrap();
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("unrelated"), "").unwrap();

        let error = cache.recover(&stage, "Fixture Trash failed");
        assert!(error.contains("Recovery could not verify"));
        assert!(!original.exists());
        assert!(retained.join("approved").is_file());
        assert!(staged.join("unrelated").is_file());
        fs::remove_dir_all(&root.path).unwrap();
    }

    #[test]
    fn recovery_preserves_staged_item_when_original_is_occupied() {
        let root = Stage::new(&std::env::temp_dir()).unwrap();
        let original = root.path.join("DerivedData");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("approved"), "").unwrap();
        let cache = Cache::capture(original.clone()).unwrap().unwrap();
        let stage = Stage::new(&root.path).unwrap();
        cache.stage(&stage).unwrap();
        fs::create_dir(&original).unwrap();
        let error = cache.recover(&stage, "Fixture Trash failed");
        assert!(error.contains("without overwriting"));
        assert!(original.is_dir());
        let staged = stage.path.join("DerivedData/approved");
        drop(stage);
        assert!(staged.is_file());
        fs::remove_dir_all(&root.path).unwrap();
    }
}
