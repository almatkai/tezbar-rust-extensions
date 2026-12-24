use std::{
    ffi::{CStr, CString},
    fs::{File, Metadata},
    io::{self, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
};

const CHANGED: &str =
    "The Logseq graph, journal directory, or journal entry changed during confirmation";
const REGULAR: &str = "Journal must be a regular, non-linked file";
const DIRECTORY: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
const APPEND: libc::c_int = libc::O_WRONLY | libc::O_APPEND | libc::O_NOFOLLOW | libc::O_NONBLOCK;

pub(super) struct Journal {
    root: File,
    parent: File,
    relative_parent: PathBuf,
    name: CString,
    existing: Option<File>,
}

impl Journal {
    pub(super) fn capture(root_path: &Path, path: &Path) -> Result<Self, String> {
        let root = open_root(root_path).map_err(|e| format!("Could not open graph: {e}"))?;
        let relative_parent = path
            .parent()
            .and_then(|parent| parent.strip_prefix(root_path).ok())
            .ok_or("Journal must be inside the graph")?
            .to_owned();
        let parent = walk(&root, &relative_parent)
            .map_err(|e| format!("Could not open journal directory: {e}"))?;
        let name = c_name(path.file_name().ok_or("Missing journal filename")?)
            .map_err(|e| e.to_string())?;
        let existing = match entry(&parent, &name)? {
            Some(expected) => {
                let file = open_at(&parent, &name, APPEND)
                    .map_err(|e| format!("Could not open journal: {e}"))?;
                verify_file(&file, expected)?;
                Some(file)
            }
            None => None,
        };
        Ok(Self {
            root,
            parent,
            relative_parent,
            name,
            existing,
        })
    }

    fn recheck_parent(&self, root_path: &Path) -> Result<(), String> {
        let root = open_root(root_path).map_err(|_| CHANGED)?;
        let parent = walk(&root, &self.relative_parent).map_err(|_| CHANGED)?;
        if file_id(&root)? != file_id(&self.root)? || file_id(&parent)? != file_id(&self.parent)? {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn append(&self, root_path: &Path, content: &str) -> Result<(), String> {
        self.recheck_parent(root_path)?;
        let new_file;
        let mut file = if let Some(file) = &self.existing {
            file
        } else {
            // Exclusive creation also covers a new entry appearing during confirmation.
            new_file = open_at(
                &self.parent,
                &self.name,
                APPEND | libc::O_CREAT | libc::O_EXCL,
            )
            .map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists => CHANGED.to_owned(),
                _ => format!("Could not create journal: {e}"),
            })?;
            &new_file
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("The journal is busy. Try again.".into());
        }
        self.recheck_parent(root_path)?;
        let linked = entry(&self.parent, &self.name)?.ok_or(CHANGED)?;
        verify_file(file, linked)?;
        file.write_all(content.as_bytes())
            .map_err(|e| format!("Journal append failed: {e}"))
    }
}

type FileId = (u64, u64);

fn id(metadata: &Metadata) -> FileId {
    (metadata.dev(), metadata.ino())
}

fn file_id(file: &File) -> Result<FileId, String> {
    file.metadata()
        .map(|metadata| id(&metadata))
        .map_err(|e| e.to_string())
}

fn verify_file(file: &File, expected: FileId) -> Result<(), String> {
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(REGULAR.into());
    }
    if id(&metadata) != expected {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn entry(parent: &File, name: &CStr) -> Result<Option<FileId>, String> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(format!("Could not inspect journal: {error}"))
        };
    }
    let stat = unsafe { stat.assume_init() };
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG || stat.st_nlink != 1 {
        return Err(REGULAR.into());
    }
    Ok(Some((stat.st_dev as u64, stat.st_ino as u64)))
}

fn c_name(name: &std::ffi::OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

fn open_at(parent: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            0o666 as libc::c_int,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn walk(start: &File, path: &Path) -> io::Result<File> {
    let mut directory = start.try_clone()?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid directory component",
            ));
        };
        directory = open_at(&directory, &c_name(name)?, DIRECTORY)?;
    }
    Ok(directory)
}

fn open_root(path: &Path) -> io::Result<File> {
    walk(
        &File::open("/")?,
        path.strip_prefix("/")
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
    )
}
