//! The web address of a project, read from the settings of its Git repository. No program is started.
use std::path::{Path, PathBuf};
use tezbar_port_kit::web;

fn small(path: &Path) -> Option<String> {
    let bytes = crate::files::load(path, 1_000_000).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The folder with the settings. A worktree and a submodule have a file `.git` that leads there.
fn git_folder(project: &Path) -> Option<PathBuf> {
    // Like Git itself, look further up: a project can be a part of a larger repository.
    let found = project.ancestors().map(|folder| folder.join(".git")).find(|git| git.exists())?;
    if found.is_dir() {
        return Some(found);
    }
    let link = small(&found)?;
    let target = found.parent()?.join(link.trim().strip_prefix("gitdir:")?.trim());
    match small(&target.join("commondir")) {
        Some(common) => Some(target.join(common.trim())),
        None => Some(target),
    }
}

/// The last `url` of the remote `origin`, as Git itself reads it.
fn origin(config: &str) -> Option<String> {
    let (mut inside, mut url) = (false, None);
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            let name: String = line.trim_start_matches('[').split(']').next()?.split_whitespace().collect::<Vec<_>>().join(" ");
            inside = name.get(..6).is_some_and(|start| start.eq_ignore_ascii_case("remote")) && name.get(6..) == Some(" \"origin\"");
        } else if inside {
            if let Some((_, value)) = line.split_once('=').filter(|(key, _)| key.trim().eq_ignore_ascii_case("url")) {
                url = Some(value.trim().trim_matches('"').to_owned());
            }
        }
    }
    url
}

/// Any address on the web, and the SSH form of GitHub.
fn page(remote: &str) -> Option<String> {
    let full = match remote.strip_prefix("git@github.com:") {
        Some(path) => format!("https://github.com/{path}"),
        None if remote.starts_with("https://") => remote.to_owned(),
        None => return None,
    };
    let mut url = url::Url::parse(&full).ok()?;
    // Some people keep a token in the address. It must not get into a view or a browser.
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    let page = web::safe_link(url.as_str())?;
    let page = page.trim_end_matches('/');
    Some(page.strip_suffix(".git").unwrap_or(page).to_owned())
}

pub fn site(project: &Path) -> Option<String> {
    page(&origin(&small(&git_folder(project)?.join("config"))?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_become_pages() {
        for (remote, expected) in [
            ("https://github.com/a/b.git", Some("https://github.com/a/b")),
            ("https://user:secret@gitlab.example/a/b", Some("https://gitlab.example/a/b")),
            ("git@github.com:a/b.git", Some("https://github.com/a/b")),
            ("git@gitlab.com:a/b.git", None),
            ("/srv/repo", None),
            ("", None),
        ] {
            assert_eq!(page(remote).as_deref(), expected, "{remote}");
        }
    }

    #[test]
    fn the_settings_of_git_are_read() {
        let config = "[core]\n\turl = https://a.example/no\n[remote \"origin\"]\n\tfetch = +refs\n\tURL = https://github.com/a/b.git\n[remote \"other\"]\n\turl = https://c.example\n";
        assert_eq!(origin(config).as_deref(), Some("https://github.com/a/b.git"));
        assert_eq!((origin("[remote \"o\"]\nurl=x"), origin("[é"), origin("")), (None, None, None));
    }

    #[test]
    fn worktrees_and_inner_folders_lead_to_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        std::fs::create_dir_all(main.join(".git/worktrees/w")).unwrap();
        std::fs::create_dir_all(main.join("packages/x")).unwrap();
        std::fs::write(main.join(".git/config"), "[remote \"origin\"]\nurl = git@github.com:a/b.git").unwrap();
        std::fs::write(main.join(".git/worktrees/w/commondir"), "../..\n").unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/w").display())).unwrap();
        for project in [&main, &main.join("packages/x"), &tree] {
            assert_eq!(site(project).as_deref(), Some("https://github.com/a/b"), "{project:?}");
        }
        assert_eq!(site(root.path()), None);
    }
}
