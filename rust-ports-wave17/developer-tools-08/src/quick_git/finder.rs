//! Finds the git repositories below a folder.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MOST: usize = 2000;
const TIME: Duration = Duration::from_secs(20);

pub struct Found {
    pub repos: Vec<PathBuf>,
    /// The search was stopped before it had seen everything.
    pub cut: bool,
}

/// Folders of the system and of packages. They hold hundreds of thousands of folders, and on macOS
/// looking into them asks the user for permissions.
fn skipped(name: &str, in_home: bool) -> bool {
    matches!(name, "node_modules" | "$RECYCLE.BIN" | "System Volume Information") || in_home && matches!(name, "Library" | "AppData" | ".Trash")
}

/// Looks at the nearest folders first. Links are not followed and unreadable folders are skipped.
pub fn search(start: &Path, home: &Path) -> Found {
    let end = Instant::now() + TIME;
    let mut found = Found { repos: vec![], cut: false };
    let mut waiting = VecDeque::from([start.to_path_buf()]);
    while let Some(folder) = waiting.pop_front() {
        if Instant::now() > end || found.repos.len() >= MOST {
            found.cut = true;
            break;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())) {
            let name = entry.file_name();
            if name == ".git" {
                found.repos.push(folder.clone());
            } else if !skipped(&name.to_string_lossy(), folder == home) {
                waiting.push_back(entry.path());
            }
        }
    }
    found.repos.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_are_found_at_any_depth() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for folder in ["b/.git", "b/inner/.git/x/.git", "Мои проекты/🚀/.git", "node_modules/x/.git", "Library/y/.git", "none/at/all"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let names = |home: &Path| search(root, home).repos.iter().map(|path| path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect::<Vec<_>>();
        assert_eq!(names(root), ["b", "b/inner", "Мои проекты/🚀"]);
        assert_eq!(names(Path::new("/elsewhere")), ["Library/y", "b", "b/inner", "Мои проекты/🚀"]);
        assert!(!search(root, root).cut && search(&root.join("missing"), root).repos.is_empty());
    }
}
