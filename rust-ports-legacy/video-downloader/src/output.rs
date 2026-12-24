use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const TEMPLATE: &str = "media-%(id).64S.%(ext)s";
pub const PATH_MARKER: &str = "tezbar-output: ";

pub struct Output {
    pub root: PathBuf,
    pub stage: tempfile::TempDir,
    #[cfg(unix)]
    root_handle: fs::File,
    #[cfg(unix)]
    stage_handle: fs::File,
}

impl Output {
    pub fn new(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let stage = tempfile::Builder::new()
            .prefix(".tezbar-download-")
            .tempdir_in(&root)?;
        #[cfg(unix)]
        let root_handle = fs::File::open(&root)?;
        #[cfg(unix)]
        let stage_handle = fs::File::open(stage.path())?;
        Ok(Self {
            root,
            stage,
            #[cfg(unix)]
            root_handle,
            #[cfg(unix)]
            stage_handle,
        })
    }

    pub fn reported_file(&self, path: &Path) -> io::Result<PathBuf> {
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            self.stage.path().join(path)
        };
        let path = checked_file(self.stage.path(), &path)?;
        if !path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.starts_with("media-"))
        {
            return Err(io::Error::other("yt-dlp reported an unexpected file name"));
        }
        Ok(path)
    }

    pub fn publish(
        &self,
        source: &Path,
        title: &str,
        dub_suffix: &str,
    ) -> io::Result<(PathBuf, bool)> {
        let source = self.reported_file(source)?;
        if self.root.canonicalize()? != self.root {
            return Err(io::Error::other("Download folder moved"));
        }
        let title = filename_text(title, 112);
        let title = if title.is_empty() { "video" } else { &title };
        let id = source.file_stem().and_then(|stem| stem.to_str()).unwrap();
        let id = filename_text(id.strip_prefix("media-").unwrap(), 64);
        let suffix = filename_text(dub_suffix, 36);
        let suffix = if suffix.is_empty() {
            String::new()
        } else {
            format!(" {suffix}")
        };
        let ext = source
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| {
                !ext.is_empty()
                    && ext.len() <= 12
                    && ext.bytes().all(|ch| ch.is_ascii_alphanumeric())
            })
            .ok_or_else(|| io::Error::other("yt-dlp reported an invalid extension"))?;
        let file = self.root.join(format!("{title} ({id}){suffix}.{ext}"));

        // The staging directory is on the destination volume. Linking publishes
        // the complete file atomically and can never overwrite an existing name.
        let added = match self.link(&source, &file) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error),
        };
        Ok((checked_file(&self.root, &file)?, added))
    }

    #[cfg(unix)]
    fn link(&self, source: &Path, file: &Path) -> io::Result<()> {
        use std::ffi::CString;
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;

        for (handle, path) in [
            (&self.root_handle, self.root.as_path()),
            (&self.stage_handle, self.stage.path()),
        ] {
            let original = handle.metadata()?;
            let current = fs::symlink_metadata(path)?;
            if !current.is_dir()
                || (current.dev(), current.ino()) != (original.dev(), original.ino())
            {
                return Err(io::Error::other("Download directory changed"));
            }
        }

        let source = CString::new(source.file_name().unwrap().as_bytes())?;
        let file = CString::new(file.file_name().unwrap().as_bytes())?;
        // Both names are single components. The open directories keep the
        // publication anchored even if a path is replaced during this call.
        let status = unsafe {
            libc::linkat(
                self.stage_handle.as_raw_fd(),
                source.as_ptr(),
                self.root_handle.as_raw_fd(),
                file.as_ptr(),
                0,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(unix))]
    fn link(&self, source: &Path, file: &Path) -> io::Result<()> {
        fs::hard_link(source, file)
    }
}

pub fn checked_file(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    if !matches!(
        relative.components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    ) || !fs::symlink_metadata(path)?.is_file()
    {
        return Err(io::Error::other(
            "Expected a regular file directly inside the download folder",
        ));
    }
    let canonical = path.canonicalize()?;
    if canonical.parent() != Some(root) {
        return Err(io::Error::other("File is outside the download folder"));
    }
    Ok(canonical)
}

fn filename_text(text: &str, max_bytes: usize) -> String {
    let mut name = String::new();
    for ch in text.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if name.len() + ch.len_utf8() > max_bytes {
            break;
        }
        name.push(ch);
    }
    name.trim_matches(['.', ' ']).to_owned()
}
