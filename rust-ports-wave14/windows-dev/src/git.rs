//! Git, started so that it never asks questions and never runs a program that a repository chose
//! for watching files.
use crate::{places, process::Call};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const MISSING: &str = "Git was not found. Install Git, then restart Tezbar.";

pub fn call(program: &Path, folder: &Path, args: &[&str]) -> Call {
    let fixed = ["-c", "core.quotepath=false", "-c", "core.fsmonitor=false", "--no-pager", "-C"].map(OsStr::new);
    let all = fixed.into_iter().chain([folder.as_os_str()]).chain(args.iter().map(OsStr::new));
    Call::new(program, all)
        .variable("GIT_TERMINAL_PROMPT", "0")
        .variable("GCM_INTERACTIVE", "never")
        .variable("GIT_OPTIONAL_LOCKS", "0")
        .variable("LC_ALL", "C")
}

pub fn program() -> Result<PathBuf, String> {
    places::program("git").ok_or_else(|| MISSING.into())
}

/// Real folders directly inside `folder`, without links.
pub fn folders(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(folder)?.flatten();
    let mut found: Vec<PathBuf> = entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    found.sort_by_key(|path| places::key(path));
    Ok(found)
}
