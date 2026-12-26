//! What the folders say: projects, their packages, teams and Git address. Everything is only read,
//! and only as much as the limits allow.
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};
use tezbar_port_kit::ui;

/// Folders that one look at a project opens at most.
const MOST_FOLDERS: usize = 20_000;
const MOST_PACKAGES: usize = 3000;
const MOST_DEPTH: usize = 12;
/// Texts longer than this are not read.
const MOST_FILE: u64 = 4 * 1024 * 1024;

pub fn read(path: &Path) -> Option<String> {
    use std::io::Read;
    if !path.is_file() {
        return None;
    }
    let mut bytes = vec![];
    std::fs::File::open(path).ok()?.take(MOST_FILE + 1).read_to_end(&mut bytes).ok()?;
    (u64::try_from(bytes.len()).ok()? <= MOST_FILE).then(|| String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_owned())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&read(path)?).ok()
}

// ---- Projects ----

/// A folder directly inside the folder of the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub path: String,
    pub package: bool,
}

/// The projects, those with a `package.json` first.
pub fn projects(root: &Path) -> Result<Vec<Project>, String> {
    let entries = std::fs::read_dir(root).map_err(|_| "The folder with your projects could not be read")?;
    let folders = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_dir());
    let mut found: Vec<Project> = folders
        .take(MOST_PACKAGES)
        .filter_map(|path| Some(Project { name: path.file_name()?.to_string_lossy().into(), path: path.to_string_lossy().into(), package: path.join("package.json").is_file() }))
        .collect();
    found.sort_by_cached_key(|project| (!project.package, project.name.to_lowercase()));
    Ok(found)
}

// ---- Packages ----

#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub description: String,
    pub version: String,
    pub team: String,
    pub path: PathBuf,
}

fn package(path: &Path, manifest: &Value, field: &str) -> Option<Package> {
    let text = |name: &str| ui::clean_line(ui::text(manifest, name), 1000);
    let team = if field.is_empty() { "" } else { ui::text(&manifest[field], "team") };
    let name = text("name");
    (!name.is_empty()).then(|| Package { name, description: text("description"), version: text("version"), team: ui::clean_line(team, 300), path: path.to_owned() })
}

pub fn package_at(path: &Path, field: &str) -> Option<Package> {
    package(path, &read_json(&path.join("package.json"))?, field)
}

/// "{a,b}/*" are "a/*" and "b/*".
fn braces(pattern: &str) -> Vec<String> {
    let (mut open, mut ready) = (vec![pattern.to_owned()], vec![]);
    while let Some(next) = open.pop() {
        let parts = next.find('}').and_then(|end| next[..end].rfind('{').map(|start| (start, end)));
        match parts {
            Some((start, end)) if open.len() + ready.len() < 200 => {
                open.extend(next[start + 1..end].split(',').rev().map(|choice| format!("{}{choice}{}", &next[..start], &next[end + 1..])));
            }
            // "{a,b{1,2}}" gives "a" twice.
            _ if ready.contains(&next) => {}
            _ => ready.push(next),
        }
    }
    ready
}

/// Whether a name fits a part of a pattern with "*" and "?".
fn fits(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(c) if *c == '?' || *c == name[n] => (p, n) = (p + 1, n + 1),
            _ => match star {
                Some((at, from)) => {
                    star = Some((at, from + 1));
                    (p, n) = (at + 1, from + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

struct Search {
    /// Folders that may still be opened.
    left: usize,
}

impl Search {
    /// The folders in `folder` that a pattern can mean. Links are left out, so there are no circles.
    fn folders(&mut self, folder: &Path) -> Vec<(String, PathBuf)> {
        if self.left == 0 {
            return vec![];
        }
        self.left -= 1;
        let entries = std::fs::read_dir(folder).into_iter().flatten().filter_map(Result::ok);
        let real = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        let named = real.map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()));
        named.filter(|(name, _)| !name.starts_with('.') && name != "node_modules").take(MOST_PACKAGES).collect()
    }

    /// Follows one pattern from a folder.
    fn follow(&mut self, folder: &Path, parts: &[&str], depth: usize, found: &mut BTreeSet<PathBuf>) {
        if depth > MOST_DEPTH || found.len() > MOST_PACKAGES {
            return;
        }
        let Some((part, rest)) = parts.split_first() else {
            found.insert(folder.to_owned());
            return;
        };
        match *part {
            "**" => {
                self.follow(folder, rest, depth, found);
                for (_, path) in self.folders(folder) {
                    self.follow(&path, parts, depth + 1, found);
                }
            }
            part if part.contains(['*', '?']) => {
                let pattern: Vec<char> = part.chars().collect();
                for (name, path) in self.folders(folder) {
                    if fits(&pattern, &name.chars().collect::<Vec<_>>()) {
                        self.follow(&path, rest, depth + 1, found);
                    }
                }
            }
            name => {
                let path = folder.join(name);
                if path.is_dir() {
                    self.follow(&path, rest, depth + 1, found);
                }
            }
        }
    }

    /// The folders of the `workspaces` of a package.
    fn workspaces(&mut self, folder: &Path, manifest: &Value) -> BTreeSet<PathBuf> {
        let field = &manifest["workspaces"];
        let patterns = field.as_array().or_else(|| field["packages"].as_array()).map(Vec::as_slice).unwrap_or_default();
        let (mut wanted, mut unwanted) = (BTreeSet::new(), BTreeSet::new());
        for pattern in patterns.iter().take(500).filter_map(Value::as_str) {
            let (into, pattern) = pattern.strip_prefix('!').map_or((&mut wanted, pattern), |pattern| (&mut unwanted, pattern));
            for pattern in braces(pattern) {
                let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
                // A pattern stays inside its project.
                if !parts.contains(&"..") && !parts.is_empty() && !parts.iter().any(|part| part.contains([':', '\\'])) {
                    self.follow(folder, &parts, 0, into);
                }
            }
        }
        &wanted - &unwanted
    }
}

/// The packages of a project: the project itself, its workspaces, and theirs.
pub fn packages(root: &Path, field: &str) -> Result<Vec<Package>, String> {
    let manifest = read_json(&root.join("package.json")).ok_or("The package.json of this project cannot be read")?;
    let (mut search, mut seen, mut found) = (Search { left: MOST_FOLDERS }, HashSet::new(), vec![]);
    let mut open = vec![(root.to_owned(), manifest, 0)];
    while let Some((folder, manifest, depth)) = open.pop() {
        if !seen.insert(std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone())) || seen.len() > MOST_PACKAGES {
            continue;
        }
        found.extend(package(&folder, &manifest, field));
        if depth < MOST_DEPTH {
            let inside = search.workspaces(&folder, &manifest).into_iter();
            open.extend(inside.filter_map(|path| read_json(&path.join("package.json")).map(|manifest| (path, manifest, depth + 1))));
        }
    }
    found.sort_by_cached_key(|package| (package.name.to_lowercase(), package.path.clone()));
    Ok(found)
}

// ---- Teams ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    pub slack: String,
    pub project: String,
    pub responsible: String,
    pub members: Vec<String>,
}

/// The same for "directly-responsible-individual" and "directlyResponsibleIndividual".
fn bare(key: &str) -> String {
    key.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A team in the `teams.json` of the project. Names are compared without regard to case.
pub fn team(root: &Path, name: &str) -> Option<Team> {
    if name.is_empty() {
        return None;
    }
    let teams = read_json(&root.join("teams.json"))?;
    let wanted = name.to_lowercase();
    let team = teams.as_object()?.iter().find(|(key, _)| key.to_lowercase() == wanted)?.1.as_object()?;
    let field = |name: &str| team.iter().find(|(key, _)| bare(key) == name).map(|(_, value)| value);
    let text = |name: &str| ui::clean_line(field(name).and_then(Value::as_str).unwrap_or_default(), 2000);
    let members = field("contributors").and_then(Value::as_array).into_iter().flatten();
    Some(Team {
        slack: text("slack"),
        project: text("project"),
        responsible: text("directlyresponsibleindividual"),
        members: members.filter_map(Value::as_str).take(500).map(|member| ui::clean_line(member, 300)).collect(),
    })
}

// ---- Git ----

/// The address of `origin` in the text of a Git configuration.
fn origin(config: &str) -> Option<String> {
    let (mut here, mut url) = (false, None);
    for line in config.lines().map(str::trim) {
        if let Some(head) = line.strip_prefix('[') {
            here = head.split(']').next().is_some_and(|head| head.split_whitespace().collect::<Vec<_>>() == ["remote", "\"origin\""]);
        } else if let Some((key, value)) = line.split_once('=').filter(|_| here) {
            if key.trim().eq_ignore_ascii_case("url") {
                url = Some(value.trim().trim_matches('"').to_owned());
            }
        }
    }
    url.filter(|url| !url.is_empty())
}

/// The page of a repository for the address Git uses.
fn page(remote: &str) -> Option<String> {
    let remote = remote.trim_end_matches('/');
    let remote = remote.strip_suffix(".git").unwrap_or(remote);
    let (rest, scheme) = match remote.split_once("://") {
        Some(("https", rest)) => (rest.to_owned(), "https"),
        Some(("http", rest)) => (rest.to_owned(), "http"),
        Some(("ssh" | "git" | "git+ssh", rest)) => (rest.to_owned(), "https"),
        Some(_) => return None,
        // "git@host:owner/name"
        None => {
            let (host, path) = remote.split_once(':').filter(|(host, _)| host.len() > 1 && !host.contains(['/', '\\']))?;
            (format!("{host}/{}", path.trim_start_matches('/')), "https")
        }
    };
    let (host, path) = rest.split_once('/')?;
    // A name or a password in the address does not belong on a page.
    let host = host.rsplit('@').next().unwrap_or(host);
    let bare = host.split(':').next().unwrap_or(host);
    // "ssh://git@host:owner/name" is written, too. A port of a web server stays.
    let (host, path) = match host.split_once(':') {
        Some((_, port)) if port.bytes().all(|b| b.is_ascii_digit()) => (if remote.starts_with("http") { host } else { bare }, path.to_owned()),
        Some((_, owner)) => (bare, format!("{owner}/{path}")),
        None => (host, path.to_owned()),
    };
    // Bitbucket servers have an address of their own kind.
    let mut parts = path.split('/').filter(|part| !part.is_empty() && *part != "scm");
    if host.starts_with("stash") {
        return Some(format!("{scheme}://{host}/projects/{}/repos/{}/browse", parts.next()?, parts.next()?));
    }
    ui_link(&format!("{scheme}://{host}/{path}"))
}

fn ui_link(address: &str) -> Option<String> {
    tezbar_port_kit::web::safe_link(address)
}

pub fn remote(folder: &Path) -> Option<String> {
    page(&origin(&read(&folder.join(".git").join("config"))?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn names(root: &Path) -> Vec<String> {
        packages(root, "").unwrap().into_iter().map(|package| package.name).collect()
    }

    #[test]
    fn packages_are_found_through_the_patterns() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(root, "package.json", r#"{"name": "root", "workspaces": {"packages": ["packages/*", "{apps,tools}/**", "./one", "!packages/old", "../outside", "missing/*"]}}"#);
        write(root, "packages/b/package.json", r#"{"name": "@Team/beta", "workspaces": ["inner"]}"#);
        write(root, "packages/b/inner/package.json", r#"{"name": "inner"}"#);
        write(root, "packages/старый/package.json", r#"{"name": "привет", "description": "👋"}"#);
        write(root, "packages/old/package.json", r#"{"name": "old"}"#);
        write(root, "packages/nameless/package.json", "{}");
        write(root, "packages/broken/package.json", "{");
        write(root, "packages/node_modules/package.json", r#"{"name": "module"}"#);
        write(root, "apps/a/deep/package.json", r#"{"name": "alpha"}"#);
        write(root, "tools/.hidden/package.json", r#"{"name": "hidden"}"#);
        write(root, "one/package.json", "\u{feff}{\"name\": \"one\"}");
        assert_eq!(names(root), ["@Team/beta", "alpha", "inner", "one", "root", "привет"]);
        assert!(packages(&root.join("packages/broken"), "").is_err() && packages(&root.join("none"), "").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_in_a_circle_end() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(root, "package.json", r#"{"name": "root", "workspaces": ["**", "loop"]}"#);
        write(root, "a/package.json", r#"{"name": "a"}"#);
        std::os::unix::fs::symlink(root, root.join("loop")).unwrap();
        std::os::unix::fs::symlink(root, root.join("a/up")).unwrap();
        assert_eq!(names(root), ["a", "root"]);
    }

    #[test]
    fn patterns_fit_as_in_a_shell() {
        let fit = |pattern: &str, name: &str| fits(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>());
        assert!(fit("*", "") && fit("a*c", "abcbc") && fit("при?ет*", "привет") && fit("*-*", "a-b"));
        assert!(!fit("a*c", "ab") && !fit("?", "") && !fit("a", "ab"));
        assert_eq!(braces("{a,b{1,2}}/*").len(), 3);
        assert_eq!(braces("a}b{"), ["a}b{"]);
        assert!(braces(&"{a,b}".repeat(40)).len() < 300);
    }

    #[test]
    fn projects_with_a_package_come_first() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), "b/package.json", "{}");
        write(folder.path(), "A/x.txt", "");
        write(folder.path(), "file.txt", "");
        let found = projects(folder.path()).unwrap();
        assert_eq!(found.iter().map(|p| (p.name.as_str(), p.package)).collect::<Vec<_>>(), [("b", true), ("A", false)]);
        assert!(projects(&folder.path().join("none")).is_err());
    }

    #[test]
    fn teams_are_found_in_any_spelling() {
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), "teams.json", r##"{"Дизайн": {"directly-responsible-individual": "Lead", "slack": "#d", "contributors": ["a", 1, "b"]}, "other": 5}"##);
        let found = team(folder.path(), "ДИЗАЙН").unwrap();
        assert_eq!((found.responsible.as_str(), found.slack.as_str(), found.members.len()), ("Lead", "#d", 2));
        assert_eq!((team(folder.path(), "other"), team(folder.path(), ""), team(folder.path(), "x")), (None, None, None));
    }

    /// The first six are what the original makes of the same address.
    #[test]
    fn git_addresses_become_pages() {
        for (remote, expected) in [
            ("git@github.com:owner/name.git", "https://github.com/owner/name"),
            ("https://github.com/owner/name.git", "https://github.com/owner/name"),
            ("ssh://git@host.example:7999/team/name.git", "https://host.example/team/name"),
            ("ssh://git@stash.example.com:7999/team/name.git", "https://stash.example.com/projects/team/repos/name/browse"),
            ("git@gitlab.com:a/b/c.git", "https://gitlab.com/a/b/c"),
            ("ssh://git@host.example:owner/name", "https://host.example/owner/name"),
            ("https://user:secret@host.example/a/b.git", "https://host.example/a/b"),
            ("https://host.example:8443/a/b", "https://host.example:8443/a/b"),
        ] {
            assert_eq!(page(remote).as_deref(), Some(expected), "{remote}");
        }
        for none in ["", "/srv/git/x.git", r"C:\git\x", "file:///x/y", "nothing"] {
            assert_eq!(page(none), None, "{none}");
        }
        let config = "[core]\n\turl = no\n[remote \"up\"]\nurl=no\n[remote \"origin\"]\n\tfetch = x\n\tURL = \"git@h.example:a/b\"\n[branch \"main\"]\nurl = no";
        assert_eq!(origin(config).as_deref(), Some("git@h.example:a/b"));
        assert_eq!(origin("[remote \"origin\"\nurl"), None);
    }
}
