//! Finds checkouts below the projects folder without following links, within fixed limits.
use crate::{git, places};
use std::collections::{HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const MOST_FOLDERS: usize = 50_000;
const MOST_REPOSITORIES: usize = 2_000;
const LONGEST: Duration = Duration::from_secs(15);
const SKIPPED: &[&str] = &[
    ".git", ".cache", ".next", ".nuxt", ".output", ".turbo", ".vercel", "bower_components", "coverage",
    "node_modules", "$RECYCLE.BIN", "System Volume Information",
];

#[derive(Debug, Default)]
pub struct Found {
    pub paths: Vec<String>,
    /// The scan stopped at one of its limits.
    pub cut: bool,
}

struct Scanner {
    deepest: usize,
    seen: HashSet<String>,
    found: Found,
}

impl Scanner {
    /// Adds a checkout, and the submodules and linked worktrees inside it. `false` when the
    /// folder is not a checkout.
    fn add(&mut self, folder: &Path, depth: usize) -> bool {
        if git::common_dir(folder).is_none() {
            return false;
        }
        let Some(text) = folder.to_str() else { return true };
        if self.found.paths.len() >= MOST_REPOSITORIES {
            self.found.cut = true;
            return true;
        }
        if !self.seen.insert(places::key(text)) {
            return true;
        }
        self.found.paths.push(text.to_owned());
        let Ok(real) = folder.canonicalize() else { return true };
        let linked = git::worktrees(folder).into_iter().filter_map(|path| {
            path.canonicalize().ok()?.strip_prefix(&real).ok().map(Path::to_owned)
        });
        for inside in git::submodules(folder).into_iter().chain(linked) {
            let parts = inside.components().count();
            let plain = parts > 0 && inside.components().all(|c| matches!(c, Component::Normal(_)));
            // A link on the way would lead out of the checkout.
            let own = || real.join(&inside).canonicalize().is_ok_and(|target| same(&target, &real.join(&inside)));
            if plain && depth + parts <= self.deepest && own() {
                self.add(&folder.join(&inside), depth + parts);
            }
        }
        true
    }
}

fn same(a: &Path, b: &Path) -> bool {
    places::key(&a.to_string_lossy()) == places::key(&b.to_string_lossy())
}

/// `deepest` counts the folders between the root and a checkout.
pub fn scan(root: &Path, deepest: usize) -> Found {
    let mut scanner = Scanner { deepest, seen: HashSet::new(), found: Found::default() };
    let deadline = Instant::now() + LONGEST;
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::from([(root.to_owned(), 0)]);
    let mut visited = 0;
    scanner.add(root, 0);
    while let Some((folder, depth)) = queue.pop_front() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            // On Windows a junction is reported as a link, not as a folder.
            let real_folder = entry.file_type().is_ok_and(|kind| kind.is_dir() && !kind.is_symlink());
            if !real_folder || entry.file_name().to_str().is_none_or(|name| SKIPPED.contains(&name)) {
                continue;
            }
            visited += 1;
            if visited > MOST_FOLDERS || Instant::now() >= deadline {
                scanner.found.cut = true;
            }
            if scanner.found.cut {
                return scanner.found;
            }
            let path = entry.path();
            if !scanner.add(&path, depth) && depth < deepest {
                queue.push_back((path, depth + 1));
            }
        }
    }
    scanner.found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(path: &Path) {
        std::fs::create_dir_all(path.join(".git")).unwrap();
    }

    fn names(root: &Path, deepest: usize) -> Vec<String> {
        let mut names: Vec<_> = scan(root, deepest)
            .paths
            .iter()
            .map(|p| Path::new(p).strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn depth_and_heavy_folders_limit_the_scan() {
        let temp = tempfile::tempdir().unwrap();
        for path in ["one", "Клиент; А/проект 1", "a/b/c", "node_modules/skip", "one/inner"] {
            repository(&temp.path().join(path));
        }
        std::fs::create_dir_all(temp.path().join("plain")).unwrap();
        assert_eq!(names(temp.path(), 0), ["one"]);
        assert_eq!(names(temp.path(), 1), ["one", "Клиент; А/проект 1"]);
        assert_eq!(names(temp.path(), 3), ["a/b/c", "one", "Клиент; А/проект 1"]);
    }

    #[test]
    fn submodules_inside_the_checkout_are_found() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        repository(&main);
        repository(&main.join("libs/core"));
        repository(&temp.path().join("node_modules/x"));
        let modules = "[submodule \"core\"]\npath = libs/core\n[submodule \"bad\"]\npath = ../node_modules/x\n";
        std::fs::write(main.join(".gitmodules"), modules).unwrap();
        assert_eq!(names(temp.path(), 2), ["main", "main/libs/core"]);
        assert_eq!(names(temp.path(), 1), ["main"]);
        assert_eq!(names(&main, 0), [""]);
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_loop_is_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        repository(&root.join("a/repo"));
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(root.join("a").join("loop")).arg(&root).output().unwrap();
        assert!(made.status.success());
        assert_eq!(names(&root, 10), ["a/repo"]);
    }
}
