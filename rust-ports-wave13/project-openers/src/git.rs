//! What Git keeps on disk, read without starting Git, plus a safe way to run it.
use crate::{places, process};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub name: String,
    pub host: String,
    pub url: String,
}

/// A small text file; anything larger or unreadable counts as missing.
pub fn small_file(path: &Path) -> Option<String> {
    let facts = path.metadata().ok()?;
    if !facts.is_file() || facts.len() > 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

/// The folder with the shared `config` of the checkout in `folder`. A checkout has a `.git`
/// folder, or a `.git` file that points elsewhere (linked worktrees and submodules).
pub fn common_dir(folder: &Path) -> Option<PathBuf> {
    let marker = folder.join(".git");
    let facts = marker.metadata().ok()?;
    if facts.is_dir() {
        return Some(marker);
    }
    let text = small_file(&marker)?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let private: PathBuf = folder.join(target).components().collect();
    if target.is_empty() || !private.is_dir() {
        return None;
    }
    match small_file(&private.join("commondir")) {
        Some(shared) => Some(private.join(shared.trim())).filter(|dir| dir.is_dir()),
        None => Some(private),
    }
}

/// `(section, key, value)` for every setting. Sections look like `remote "origin"`.
fn settings(text: &str) -> Vec<(String, String, String)> {
    let (mut section, mut found) = (String::new(), Vec::new());
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix('[') {
            section = rest.split(']').next().unwrap_or_default().trim().to_owned();
        } else if let Some((key, value)) = line.split_once('=') {
            if !line.starts_with(['#', ';']) {
                found.push((section.clone(), key.trim().to_lowercase(), plain_value(value)));
            }
        }
    }
    found
}

/// A value without its quotes and trailing comment.
fn plain_value(raw: &str) -> String {
    let (mut out, mut quoted) = (String::new(), false);
    let mut chars = raw.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '#' | ';' if !quoted => break,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out.trim_end().to_owned()
}

fn quoted_name<'a>(section: &'a str, kind: &str) -> Option<&'a str> {
    section.strip_prefix(kind)?.trim().strip_prefix('"')?.strip_suffix('"')
}

/// The remotes that have a page to open.
pub fn remotes(folder: &Path) -> Vec<Remote> {
    let text = common_dir(folder).and_then(|dir| small_file(&dir.join("config"))).unwrap_or_default();
    let mut found: Vec<Remote> = Vec::new();
    for (section, key, value) in settings(&text) {
        let Some(name) = quoted_name(&section, "remote").filter(|_| key == "url") else { continue };
        if found.iter().any(|r| r.name == name) || found.len() >= 20 {
            continue;
        }
        if let Some((host, url)) = web_page(&value) {
            found.push(Remote { name: name.to_owned(), host, url });
        }
    }
    found
}

/// Relative paths of the submodules listed in `.gitmodules`.
pub fn submodules(folder: &Path) -> Vec<PathBuf> {
    settings(&small_file(&folder.join(".gitmodules")).unwrap_or_default())
        .into_iter()
        .filter(|(section, key, _)| section.starts_with("submodule") && key == "path")
        .map(|(_, _, value)| Path::new(&value).components().collect())
        .take(500)
        .collect()
}

/// Folders of the linked worktrees that belong to this checkout.
pub fn worktrees(folder: &Path) -> Vec<PathBuf> {
    let Some(registry) = common_dir(folder).map(|dir| dir.join("worktrees")) else { return vec![] };
    let Ok(entries) = std::fs::read_dir(registry) else { return vec![] };
    entries
        .flatten()
        .take(500)
        .filter_map(|entry| {
            let marker = small_file(&entry.path().join("gitdir"))?;
            Some(Path::new(marker.trim()).parent()?.components().collect())
        })
        .collect()
}

/// The host and web address behind a remote's URL. Local remotes have none, and a user name or
/// password in the URL is dropped.
pub fn web_page(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    let local = raw.starts_with(['/', '.', '\\', '~']) || raw.as_bytes().get(1) == Some(&b':');
    if raw.is_empty() || raw.len() > 2048 || local {
        return None;
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (scheme.to_lowercase().trim_start_matches("git+").to_owned(), rest),
        None => ("scp".to_owned(), raw),
    };
    let (authority, path) = if scheme == "scp" {
        rest.split_once(':')?
    } else {
        rest.split_once('/')?
    };
    // Without a scheme, "name:path" may just as well be a Git helper or an SSH alias.
    if scheme == "scp" && (path.starts_with(':') || !authority.contains(['.', '@'])) {
        return None;
    }
    let web = matches!(scheme.as_str(), "http" | "https");
    if !web && !matches!(scheme.as_str(), "scp" | "ssh" | "git" | "ssh+git") {
        return None;
    }
    let place = authority.rsplit('@').next()?;
    let (host, port) = place.split_once(':').unwrap_or((place, ""));
    let mut path = path.to_owned();
    let mut address = host.to_owned();
    if !port.is_empty() {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            // An SSH port says nothing about the web server.
            if web {
                address = format!("{host}:{port}");
            }
        } else {
            // "https://git@host:owner/repository", a common slip.
            path = format!("{port}/{path}");
        }
    }
    let mut path = path.split(['?', '#']).next()?.trim_matches('/');
    if let Some((stem, end)) = path.len().checked_sub(4).and_then(|at| path.split_at_checked(at)) {
        if end.eq_ignore_ascii_case(".git") {
            path = stem;
        }
    }
    if host.contains("gitness") {
        path = path.strip_prefix("git/").unwrap_or(path);
    }
    if host.is_empty() || path.is_empty() {
        return None;
    }
    let scheme = if scheme == "http" { "http" } else { "https" };
    let url = tezbar_port_kit::web::safe_link(&format!("{scheme}://{address}/{path}"))?;
    Some((address, url))
}

/// A service's own name when we know it.
pub fn host_name(host: &str) -> String {
    for (part, name) in [("github", "GitHub"), ("gitlab", "GitLab"), ("bitbucket", "Bitbucket"), ("gitness", "Gitness")] {
        if host.contains(part) {
            return name.to_owned();
        }
    }
    host.to_owned()
}

/// Pages that a hosting service offers for every repository.
pub fn pages(remote: &Remote) -> Vec<(&'static str, String)> {
    let list: &[(&'static str, &str)] = if remote.host.contains("github") {
        &[
            ("Pull Requests", "pulls"),
            ("Issues", "issues"),
            ("Actions", "actions"),
            ("Compare", "compare"),
        ]
    } else if remote.host.contains("gitlab") {
        &[
            ("Merge Requests", "-/merge_requests"),
            ("New Merge Request", "-/merge_requests/new"),
            ("Issues", "-/issues"),
            ("Pipelines", "-/pipelines"),
            ("Compare", "-/compare"),
        ]
    } else if remote.host.contains("bitbucket") {
        &[
            ("Pull Requests", "pull-requests"),
            ("New Pull Request", "pull-requests/new"),
            ("Issues", "issues"),
            ("Pipelines", "pipelines"),
            ("Compare", "branches/compare"),
        ]
    } else {
        &[]
    };
    list.iter().map(|(title, page)| (*title, format!("{}/{page}", remote.url))).collect()
}

/// Runs Git and returns what it printed. A failure carries Git's own explanation.
pub async fn run(folder: &str, args: &[&str], limit: Duration) -> Result<process::Output, String> {
    let program = places::program("git").ok_or("Git was not found. Install Git, then restart Tezbar.")?;
    // A repository's own settings must not start programs of its choice.
    let mut all = vec!["-c", "core.quotepath=false", "-c", "core.fsmonitor=false"];
    all.extend(args);
    let output = process::capture(&program, &all, Path::new(folder), limit).await?;
    if output.success {
        return Ok(output);
    }
    let reason = [&output.stderr, &output.stdout].into_iter().find(|t| !t.trim().is_empty());
    Err(reason.map_or_else(|| "Git reported an error".into(), |t| process::without_colours(t.trim())))
}

pub async fn text(folder: &str, args: &[&str]) -> Result<String, String> {
    Ok(run(folder, args, Duration::from_secs(20)).await?.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(raw: &str) -> Option<String> {
        web_page(raw).map(|(_, url)| url)
    }

    #[test]
    fn remotes_become_web_pages() {
        for raw in [
            "git@github.com:owner/repo.git",
            "ssh://git@github.com:22/owner/repo.git",
            "git://github.com/owner/repo",
            "https://name:secret@github.com/owner/repo.git",
            "https://git@github.com:owner/repo.git",
            "github.com:owner/repo/",
            "https://github.com/owner/repo.GIT/?ref=test#readme",
            "git+ssh://git@github.com:2222/owner/repo.git",
        ] {
            assert_eq!(page(raw).as_deref(), Some("https://github.com/owner/repo"), "{raw}");
        }
        assert_eq!(page("http://git.local:3000/a/b/c.git").as_deref(), Some("http://git.local:3000/a/b/c"));
        assert_eq!(page("https://gitness.io/git/space/repo.git").as_deref(), Some("https://gitness.io/space/repo"));
    }

    #[test]
    fn local_and_odd_remotes_have_no_page() {
        for raw in ["", "../other", "/srv/repo.git", r"C:\repos\a", "file:///srv/a", "ftp://h.com/a/b", "work:owner/repo", "ext::sh -c calc", "javascript://x/y", "https://", "host:"] {
            assert_eq!(page(raw), None, "{raw}");
        }
    }

    #[test]
    fn config_values_lose_quotes_and_comments() {
        let text = "[remote \"origin\"]\n\turl = \"a#b\" ; note\n; url = no\n[core]\nx=1";
        assert_eq!(settings(text)[0], ("remote \"origin\"".into(), "url".into(), "a#b".into()));
        assert_eq!(settings(text).len(), 2);
    }

    #[test]
    fn linked_worktrees_use_the_shared_config() {
        let temp = tempfile::tempdir().unwrap();
        let (main, linked) = (temp.path().join("main"), temp.path().join("linked"));
        let private = main.join(".git").join("worktrees").join("linked");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(main.join(".git/config"), "[remote \"origin\"]\nurl = git@gitlab.com:a/b.git\n").unwrap();
        std::fs::write(private.join("commondir"), "../..\n").unwrap();
        std::fs::write(private.join("gitdir"), format!("{}\n", linked.join(".git").display())).unwrap();
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", private.display())).unwrap();
        assert_eq!(remotes(&linked)[0].url, "https://gitlab.com/a/b");
        assert_eq!(worktrees(&main), [linked.components().collect::<PathBuf>()]);

        std::fs::write(linked.join(".git"), "gitdir: missing\n").unwrap();
        assert_eq!(common_dir(&linked), None);
    }
}