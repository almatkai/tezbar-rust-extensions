//! The local copy of the agency-agents repository: loading it from GitHub and reading it.
use crate::kit::{self, text, Fault};
use chrono::{DateTime, Local};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::{collections::HashMap, fs, io::Read, path::{Component, Path, PathBuf}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::{Reply, Request};

const TARBALL: &str = "https://api.github.com/repos/msitarzewski/agency-agents/tarball/main";
const README: &str = "README.md";
pub const GAMES: &str = "game-development";
const DIVISIONS: [(&str, &str); 11] = [
    ("engineering", "💻"), ("design", "🎨"), ("paid-media", "💰"), ("marketing", "📢"), ("product", "📊"), ("project-management", "🎬"),
    ("testing", "🧪"), ("support", "🛟"), ("spatial-computing", "🥽"), ("specialized", "🎯"), (GAMES, "🎮"),
];
const AGENT_ICONS: [(&str, &str); 7] = [
    ("tracking-and-measurement-specialist", "📡"), ("game-audio-engineer", "🔊"), ("godot-gameplay-scripter", "📜"), ("report-distribution-agent", "📬"),
    ("agentic-identity-and-trust-architect", "🔐"), ("identity-graph-operator", "🔗"), ("roblox-avatar-creator", "👗"),
];
const SUBGROUPS: [(&str, &str, &str); 5] = [
    ("cross-engine-agents", "Cross-Engine Agents (Engine-Agnostic)", "🧩"), ("unity", "Unity", "🔷"), ("unreal-engine", "Unreal Engine", "🛠️"),
    ("godot", "Godot", "🌀"), ("roblox-studio", "Roblox Studio", "🧱"),
];
const SPELLINGS: [(&str, &str); 14] = [
    ("ai", "AI"), ("api", "API"), ("aso", "ASO"), ("cli", "CLI"), ("devops", "DevOps"), ("ios", "iOS"), ("lsp", "LSP"), ("macos", "macOS"),
    ("tiktok", "TikTok"), ("ui", "UI"), ("ux", "UX"), ("visionos", "visionOS"), ("webxr", "WebXR"), ("xr", "XR"),
];
/// One prompt, all prompts, and how many files an archive may hold.
const FILE_LIMIT: u64 = 512 * 1024;
const TOTAL_LIMIT: u64 = 64 * 1024 * 1024;
const COUNT_LIMIT: usize = 20_000;

pub fn root(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("agency-agents")
}

/// "ui-designer" as "UI Designer".
pub fn label(slug: &str) -> String {
    let word = |part: &str| {
        let known = SPELLINGS.iter().find(|(key, _)| *key == part).map(|(_, spelling)| (*spelling).to_owned());
        let mut letters = part.chars();
        known.unwrap_or_else(|| letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default())
    };
    slug.split('-').filter(|part| !part.is_empty()).map(word).collect::<Vec<_>>().join(" ")
}

pub fn subgroup(name: &str) -> (String, &'static str) {
    let known = SUBGROUPS.iter().find(|(key, _, _)| *key == name);
    known.map_or_else(|| (label(name), "📁"), |(_, label, icon)| ((*label).to_owned(), *icon))
}

// ---- The archive ----

/// Whether a file of the repository belongs to the library.
fn wanted(path: &Path) -> bool {
    let mut parts = path.components();
    if !path.components().all(|part| matches!(part, Component::Normal(_))) {
        return false;
    }
    let first = parts.next().and_then(|part| part.as_os_str().to_str()).unwrap_or_default();
    let deeper = parts.next().is_some();
    if !deeper {
        return first == README;
    }
    DIVISIONS.iter().any(|(name, _)| *name == first) && path.extension().is_some_and(|ending| ending == "md")
}

fn field(header: &[u8], from: usize, length: usize) -> String {
    let raw = &header[from..from + length];
    String::from_utf8_lossy(raw.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned()
}

/// The `path` of a pax record block: lines of "<length> <key>=<value>\n".
fn long_name(mut block: &[u8]) -> Option<String> {
    while let Some(space) = block.iter().position(|byte| *byte == b' ') {
        let length: usize = std::str::from_utf8(&block[..space]).ok()?.parse().ok()?;
        let record = block.get(space + 1..length.checked_sub(1)?)?;
        if let Some(path) = record.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(path).into_owned());
        }
        block = block.get(length..)?;
    }
    None
}

/// The wanted files of a tar archive with their path below its single top folder. Links and
/// anything else that is no plain file are left out.
fn unpack(mut archive: impl Read) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    const BROKEN: &str = "The archive from GitHub is damaged. Try again.";
    let (mut found, mut total, mut renamed) = (vec![], 0, None);
    for _ in 0..COUNT_LIMIT {
        let mut header = [0; 512];
        archive.read_exact(&mut header).map_err(|_| BROKEN)?;
        if header.iter().all(|byte| *byte == 0) {
            return Ok(found);
        }
        let size = u64::from_str_radix(field(&header, 124, 12).trim(), 8).map_err(|_| BROKEN)?;
        let padded = size.checked_next_multiple_of(512).ok_or(BROKEN)?;
        total += padded;
        if total > TOTAL_LIMIT {
            return Err("The archive from GitHub is larger than expected.".into());
        }
        let kind = header[156];
        let prefix = if &header[257..262] == b"ustar" { field(&header, 345, 155) } else { String::new() };
        let name = field(&header, 0, 100);
        let name = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let name = if kind == b'x' { name } else { renamed.take().unwrap_or(name) };
        let path = name.split_once('/').map(|(_, rest)| PathBuf::from(rest)).unwrap_or_default();
        let keep = kind == b'x' || (matches!(kind, b'0' | 0) && wanted(&path));
        if keep && size > FILE_LIMIT {
            return Err("A file in the archive from GitHub is larger than expected.".into());
        }
        let mut content = vec![];
        let mut body = archive.by_ref().take(padded);
        if keep {
            body.read_to_end(&mut content).map_err(|_| BROKEN)?;
        } else {
            std::io::copy(&mut body, &mut std::io::sink()).map_err(|_| BROKEN)?;
        }
        content.truncate(size as usize);
        if kind == b'x' {
            renamed = long_name(&content);
        } else if keep {
            found.push((path, content));
        }
    }
    Err("The archive from GitHub holds more files than expected.".into())
}

/// Replaces the library. The old one stays until the new one is complete.
fn replace(root: &Path, files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("Could not save the agents: {error}");
    let above = root.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(above).map_err(failed)?;
    let fresh = tempfile::Builder::new().prefix("agents-").tempdir_in(above).map_err(failed)?;
    for (path, content) in files {
        let target = fresh.path().join(path);
        fs::create_dir_all(target.parent().unwrap_or(fresh.path())).map_err(failed)?;
        fs::write(target, content).map_err(failed)?;
    }
    let old = tempfile::Builder::new().prefix("agents-old-").tempdir_in(above).map_err(failed)?;
    let aside = old.path().join("agents");
    let had = root.exists();
    if had {
        fs::rename(root, &aside).map_err(failed)?;
    }
    if let Err(error) = fs::rename(fresh.path(), root) {
        if had {
            let _ = fs::rename(&aside, root);
        }
        return Err(failed(error));
    }
    // It has moved, so there is nothing left to delete.
    let _ = fresh.keep();
    Ok(())
}

fn limited(reply: &Reply) -> Option<Fault> {
    let spent = reply.header("x-ratelimit-remaining") == Some("0");
    if reply.ok() || !(spent || reply.status == 429) {
        return None;
    }
    let reset = reply.header("x-ratelimit-reset").and_then(|raw| DateTime::from_timestamp(raw.parse().ok()?, 0));
    let when = reset.map(|at| format!("after {}", at.with_timezone(&Local).format("%H:%M"))).unwrap_or("later".into());
    Some(Fault::titled("GitHub Limit Reached", format!("GitHub answers only a few requests per hour without a sign-in. Try again {when}.")))
}

/// Loads the agents again. Returns how many files there are.
pub async fn sync(ctx: &ExtensionContext) -> Result<usize, Fault> {
    let trouble = |message: String| Fault::titled("Update Failed", message);
    let request = Request::get(TARBALL).header("Accept", "application/vnd.github+json").limit(32 * 1024 * 1024).timeout(60).follow();
    let reply = request.send().await.map_err(trouble)?;
    if let Some(fault) = limited(&reply) {
        return Err(fault);
    }
    let reply = reply.success().map_err(trouble)?;
    let root = root(ctx);
    kit::blocking(move || {
        let files = unpack(GzDecoder::new(reply.body.as_slice()))?;
        if files.iter().filter(|(path, _)| path != Path::new(README)).count() == 0 {
            return Err("The repository on GitHub holds no agents.".into());
        }
        replace(&root, &files).map(|()| files.len())
    })
    .await
    .map_err(trouble)
}

// ---- The agents ----

/// The fields between the two `---` lines and the prompt after them.
fn front(raw: &str) -> (HashMap<&str, &str>, &str) {
    let split = raw.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---"));
    let Some((head, prompt)) = split else { return (HashMap::new(), raw.trim()) };
    let fields = head.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
        let value = value.strip_suffix(['"', '\'']).unwrap_or(value);
        (!value.is_empty()).then_some((key.trim(), value))
    });
    (fields.collect(), prompt.trim())
}

/// The pictures of the roster start with a character that is no letter, digit or bracket.
fn emoji(raw: &str) -> Option<&str> {
    let word = raw.split_whitespace().next()?;
    let odd = word.chars().next().is_some_and(|c| !c.is_ascii() && !c.is_alphanumeric());
    (odd && word.chars().count() <= 4).then_some(word)
}

#[derive(Default, Clone)]
struct Entry {
    about: String,
    emoji: Option<String>,
    division: Option<String>,
}

fn key(name: &str) -> String {
    let name = name.to_lowercase();
    name.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).trim_end_matches(".md").trim().to_owned()
}

/// What the tables of the README say about each agent, by its name and by its file name.
fn roster(readme: &str) -> HashMap<String, Entry> {
    let mut found = HashMap::new();
    let mut current = Entry::default();
    let mut lines = readme.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if let Some(title) = line.strip_prefix("### ") {
            current = Entry { about: lines.peek().unwrap_or(&"").to_string(), emoji: None, division: emoji(title).map(str::to_owned) };
            continue;
        }
        let columns: Vec<&str> = line.split('|').map(str::trim).filter(|column| !column.is_empty()).collect();
        if !line.starts_with('|') || columns.len() < 3 {
            continue;
        }
        let link = columns[0].split_once('[').and_then(|(_, rest)| rest.split_once("](")).and_then(|(name, rest)| Some((name, rest.split_once(')')?.0)));
        let Some((name, path)) = link else { continue };
        let entry = Entry { emoji: emoji(columns[0]).map(str::to_owned), ..current.clone() };
        found.insert(key(name), entry.clone());
        found.insert(key(path.rsplit('/').next().unwrap_or(path)), entry);
    }
    found
}

/// The names in a folder, sorted, without links.
fn names(folder: &Path, folders: bool) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let right = |entry: &fs::DirEntry| entry.file_type().is_ok_and(|kind| if folders { kind.is_dir() } else { kind.is_file() });
    let mut names: Vec<String> = entries.filter(right).filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.retain(|name| folders || name.ends_with(".md"));
    names.sort();
    names
}

/// A file as text; line ends are the same on every system.
fn read(path: &Path) -> String {
    let mut raw = vec![];
    let _ = fs::File::open(path).and_then(|file| file.take(FILE_LIMIT).read_to_end(&mut raw));
    String::from_utf8_lossy(&raw).replace("\r\n", "\n")
}

/// Every agent, without its prompt. No library gives an empty list.
pub fn agents(root: &Path) -> Vec<Value> {
    let roster = roster(&read(&root.join(README)));
    let mut found = vec![];
    for (division, usual) in DIVISIONS {
        let mut groups = vec![String::new()];
        if division == GAMES {
            groups.extend(names(&root.join(division), true));
        }
        for group in groups {
            let folder = if group.is_empty() { root.join(division) } else { root.join(division).join(&group) };
            for file in names(&folder, false) {
                let raw = read(&folder.join(&file));
                let (fields, _) = front(&raw);
                let base = file.trim_end_matches(".md");
                let prefix = format!("{}-", if group.is_empty() { division } else { &group });
                let slug = base.strip_prefix(&prefix).unwrap_or(base);
                let name = fields.get("name").map_or_else(|| label(slug), |name| kit::line(name));
                let entry = roster.get(&key(&name)).or_else(|| roster.get(&key(&file))).cloned().unwrap_or_default();
                let known = AGENT_ICONS.iter().find(|(key, _)| *key == slug).map(|(_, icon)| *icon);
                let own = fields.get("emoji").copied().filter(|icon| icon.chars().count() <= 4);
                let area = entry.division.as_deref().unwrap_or(usual);
                found.push(json!({
                    "name": name, "division": division, "group": group,
                    "file": if group.is_empty() { format!("{division}/{file}") } else { format!("{division}/{group}/{file}") },
                    "icon": own.or(entry.emoji.as_deref()).or(known).unwrap_or(area),
                    "area": area, "about": kit::clip(&entry.about, 600),
                    "description": kit::clip(fields.get("description").unwrap_or(&""), 1500),
                    "vibe": kit::clip(fields.get("vibe").unwrap_or(&""), 600),
                }));
            }
        }
    }
    found.sort_by_cached_key(|agent| text(agent, "name").to_lowercase());
    found
}

/// The full path of an agent's file, which has to be one of the library.
pub fn path(root: &Path, file: &str) -> Result<PathBuf, String> {
    let file = Path::new(file);
    let path = root.join(file);
    if wanted(file) && path.is_file() { Ok(path) } else { Err("This agent is no longer there. Update the agents.".into()) }
}

pub fn prompt(root: &Path, file: &str) -> Result<String, String> {
    let raw = read(&path(root, file)?);
    let prompt = front(&raw).1;
    if prompt.is_empty() { Err("The file of this agent is empty. Update the agents.".into()) } else { Ok(prompt.to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: u8, content: &[u8]) -> Vec<u8> {
        let mut block = vec![0; 512];
        block[..name.len()].copy_from_slice(name.as_bytes());
        block[124..136].copy_from_slice(format!("{:011o}\0", content.len()).as_bytes());
        block[156] = kind;
        block.extend_from_slice(content);
        block.resize(block.len().next_multiple_of(512), 0);
        block
    }

    #[test]
    fn only_wanted_files_are_unpacked() {
        let pax = b"47 path=top/marketing/marketing-long-name-x.md\n";
        let mut tar = entry("pax_global_header", b'g', b"52 comment=x\n");
        tar.extend(entry("top/", b'5', b""));
        tar.extend(entry("top/README.md", b'0', "Привет".as_bytes()));
        tar.extend(entry("top/LICENSE", b'0', b"no"));
        tar.extend(entry("top/engineering/../../evil.md", b'0', b"no"));
        tar.extend(entry("top/engineering/link.md", b'2', b""));
        tar.extend(entry("top/game-development/unity/a.md", b'0', &[b'a'; 600]));
        tar.extend(entry("top/scripts/a.md", b'0', b"no"));
        tar.extend(entry("PaxHeader", b'x', pax));
        tar.extend(entry("top/marketing/marketing-lo", b'0', b"long"));
        let cut = tar[..tar.len() - 512].to_vec();
        tar.extend([0; 1024]);
        let files = unpack(tar.as_slice()).unwrap();
        let names: Vec<String> = files.iter().map(|(path, _)| path.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["README.md", "game-development/unity/a.md", "marketing/marketing-long-name-x.md"]);
        assert_eq!((files[0].1.as_slice(), files[1].1.len()), ("Привет".as_bytes(), 600));
        assert!(unpack(cut.as_slice()).unwrap_err().contains("damaged"));
        assert!(unpack(entry("top/README.md", b'0', &vec![0; FILE_LIMIT as usize + 1]).as_slice()).unwrap_err().contains("larger"));
    }

    #[test]
    fn files_become_agents() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("agents");
        assert!(agents(&root).is_empty());
        let readme = "### 💻 Engineering Division\n\nx\n### 🎨 Design Team\nBeauty first.\n| Agent | Specialty | When to Use |\n|---|---|---|\n| 🖌️ [UI Designer](design/design-ui-designer.md) | Looks | Always |\n";
        let files = [
            ("README.md", readme),
            ("design/design-ui-designer.md", "---\nname: UI Designer\ndescription: \"Makes: things\"\nvibe: 'Calm'\n---\n\n# Role\nБуквы\n"),
            ("design/design-ux-architect.md", "Just a prompt"),
            ("game-development/unity/unity-editor-tool.md", "---\r\nname: Editor\r\nemoji: 🔧\r\n---\r\nBuild"),
            ("game-development/game-audio-engineer.md", "x"),
        ];
        replace(&root, &files.map(|(path, content)| (PathBuf::from(path), content.as_bytes().to_vec()))).unwrap();
        let all = agents(&root);
        let list: Vec<(&str, &str, &str)> = all.iter().map(|a| (text(a, "name"), text(a, "group"), text(a, "icon"))).collect();
        assert_eq!(list, [("Editor", "unity", "🔧"), ("Game Audio Engineer", "", "🔊"), ("UI Designer", "", "🖌️"), ("UX Architect", "", "🎨")]);
        assert_eq!((text(&all[2], "about"), text(&all[2], "description"), text(&all[2], "vibe"), text(&all[2], "area")), ("Beauty first.", "Makes: things", "Calm", "🎨"));
        assert_eq!(prompt(&root, "design/design-ui-designer.md").unwrap(), "# Role\nБуквы");
        assert_eq!(prompt(&root, "game-development/unity/unity-editor-tool.md").unwrap(), "Build");
        for bad in ["../secret.md", "design/none.md", "/srv/x.md", ""] {
            assert!(prompt(&root, bad).is_err(), "{bad}");
        }
        replace(&root, &[(PathBuf::from("design/new.md"), b"new".to_vec())]).unwrap();
        assert_eq!((agents(&root).len(), fs::read_dir(folder.path()).unwrap().count()), (1, 1));
    }

    #[test]
    fn names_are_spelled_as_usual() {
        assert_eq!(label("visionos-spatial--engineer"), "visionOS Spatial Engineer");
        assert_eq!((label(""), label("ёж")), (String::new(), "Ёж".into()));
        assert_eq!(subgroup("godot"), ("Godot".into(), "🌀"));
        assert_eq!(subgroup("web-xr"), ("Web XR".into(), "📁"));
        assert_eq!((emoji("🎨 Design"), emoji("Design"), emoji("[a](b)"), emoji("")), (Some("🎨"), None, None, None));
    }
}
