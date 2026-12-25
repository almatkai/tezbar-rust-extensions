//! Reads the snippet files.
use serde_json::Value;
use std::{
    collections::BTreeSet,
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
};

const DEEPEST: usize = 16;
const MOST_FILES: usize = 5000;
const LARGEST: u64 = 512 * 1024;
const MOST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    /// The folder below the snippet folder, `.` for the snippet folder itself.
    pub folder: String,
    pub description: String,
    pub tags: Vec<String>,
    pub content: String,
    pub language: String,
    pub markdown: bool,
    pub sort_key: String,
    first_block: Option<String>,
    haystack: String,
}

#[derive(Default)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub snippets: Vec<Snippet>,
    /// Folders that cannot be read.
    pub missing: Vec<String>,
    /// Files that cannot be used, with the reason.
    pub problems: Vec<String>,
}

pub fn folder_name(folder: &Path) -> String {
    folder.file_name().map_or_else(|| folder.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned())
}

pub fn words(search: &str) -> Vec<String> {
    search.to_lowercase().split_whitespace().map(str::to_owned).collect()
}

impl Snippet {
    fn finish(mut self, file: &Path, part: Option<usize>) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        file.hash(&mut hasher);
        part.hash(&mut hasher);
        self.id = format!("{:016x}", hasher.finish());
        self.first_block = first_block(&self.content);
        self.sort_key = self.name.to_lowercase();
        self.haystack = [&self.name, &self.folder, &self.tags.join(" "), &self.description, &self.content].map(|t| t.to_lowercase()).join("\n");
        self
    }

    pub fn matches(&self, words: &[String]) -> bool {
        words.iter().all(|word| self.haystack.contains(word))
    }

    /// Whether an entry of `Library::filters` covers this snippet.
    pub fn belongs(&self, filter: &str) -> bool {
        match filter.split_once(':') {
            Some(("folder", folder)) => self.folder == folder,
            Some(("tag", tag)) => self.tags.iter().any(|own| own == tag),
            _ => true,
        }
    }

    /// What to copy or paste. A snippet that is nothing but a code block gives the code alone.
    pub fn output(&self, first_block_only: bool) -> &str {
        match &self.first_block {
            Some(block) if first_block_only || only_block(&self.content) => block,
            _ => &self.content,
        }
    }
}

impl Library {
    pub fn read(folders: Vec<PathBuf>) -> Result<Self, String> {
        let mut library = Library { folders, ..Library::default() };
        let (mut files, mut bytes) = (vec![], 0);
        for root in library.folders.clone() {
            if std::fs::read_dir(&root).is_err() {
                library.missing.push(root.to_string_lossy().into_owned());
                continue;
            }
            walk(&root, &root, 0, &mut files);
        }
        if files.len() > MOST_FILES {
            files.truncate(MOST_FILES);
            library.problems.push(format!("Only the first {MOST_FILES} files are used"));
        }
        for (root, file) in files {
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match text(&file) {
                Ok(content) => {
                    bytes += content.len();
                    if bytes > MOST_BYTES {
                        library.problems.push("The snippets are too large; some were left out".into());
                        break;
                    }
                    let folder = file.parent().and_then(|p| p.strip_prefix(&root).ok()).map(|p| p.to_string_lossy().replace('\\', "/")).filter(|p| !p.is_empty()).unwrap_or_else(|| ".".into());
                    match parse(&file, &folder, &content) {
                        Ok(found) => library.snippets.extend(found),
                        Err(reason) => library.problems.push(format!("{name}: {reason}")),
                    }
                }
                Err(reason) => library.problems.push(format!("{name}: {reason}")),
            }
        }
        // The same file can be reached through two folders that lie in each other.
        let mut seen = BTreeSet::new();
        library.snippets.retain(|snippet| seen.insert(snippet.id.clone()));
        Ok(library)
    }

    /// `(value, title)` of the filter above the list.
    pub fn filters(&self) -> Vec<(String, String)> {
        let folders: BTreeSet<&str> = self.snippets.iter().map(|s| s.folder.as_str()).filter(|f| *f != ".").collect();
        let tags: BTreeSet<&str> = self.snippets.iter().flat_map(|s| &s.tags).map(String::as_str).collect();
        let mut all = vec![("all".to_owned(), "All Snippets".to_owned())];
        all.extend(folders.into_iter().take(200).map(|f| (format!("folder:{f}"), format!("Folder: {f}"))));
        all.extend(tags.into_iter().take(200).map(|t| (format!("tag:{t}"), format!("Tag: {t}"))));
        all
    }
}

fn walk(root: &Path, folder: &Path, depth: usize, files: &mut Vec<(PathBuf, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().filter(|entry| !entry.file_name().to_string_lossy().starts_with('.')).map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if files.len() > MOST_FILES {
            return;
        }
        if path.is_dir() {
            // A link could lead back to a folder above.
            if depth < DEEPEST && !path.is_symlink() {
                walk(root, &path, depth + 1, files);
            }
        } else if matches!(ending(&path).as_str(), "md" | "txt" | "yaml" | "yml") {
            files.push((root.to_owned(), path));
        }
    }
}

fn ending(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn text(file: &Path) -> Result<String, &'static str> {
    let mut bytes = vec![];
    let opened = std::fs::File::open(file).map_err(|_| "cannot be opened")?;
    opened.take(LARGEST + 1).read_to_end(&mut bytes).map_err(|_| "cannot be read")?;
    if bytes.len() as u64 > LARGEST {
        return Err("is larger than 512 KB");
    }
    let text = String::from_utf8(bytes).map_err(|_| "is not UTF-8 text")?;
    Ok(text.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

fn parse(file: &Path, folder: &str, content: &str) -> Result<Vec<Snippet>, String> {
    if matches!(ending(file).as_str(), "yaml" | "yml") {
        return yaml(file, folder, content);
    }
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (head, body) = front_matter(content);
    let head = match head {
        Some(head) => fields(&head).map_err(|_| "the part between the --- lines is not valid YAML")?,
        None => Value::Null,
    };
    let title = word(&head["title"]);
    Ok(vec![Snippet {
        name: if title.is_empty() { stem } else { title },
        folder: folder.into(),
        description: word(&head["description"]),
        tags: tags(&head["tags"])?,
        content: body.trim().to_owned(),
        markdown: ending(file) == "md",
        ..Snippet::default()
    }
    .finish(file, None)])
}

/// The text between a first line `---` and the next one, and the rest.
fn front_matter(content: &str) -> (Option<String>, &str) {
    let Some(rest) = content.strip_prefix("---").and_then(|rest| rest.trim_start_matches([' ', '\t']).strip_prefix('\n')) else {
        return (None, content);
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (Some(rest[..at].replace('\t', "    ")), &rest[at + line.len()..]);
        }
        at += line.len();
    }
    (None, content)
}

/// A YAML mapping with keys in lower case.
fn fields(yaml: &str) -> Result<Value, String> {
    let value: Value = serde_yaml::from_str(yaml).map_err(|_| "is not valid YAML")?;
    Ok(lower(&value))
}

fn lower(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.to_lowercase(), value.clone())).collect()),
        _ => Value::Null,
    }
}

fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        _ => String::new(),
    }
}

fn tags(value: &Value) -> Result<Vec<String>, String> {
    let given = match value {
        Value::Null => return Ok(vec![]),
        Value::String(one) => one.split(',').map(|tag| tag.trim().to_owned()).collect(),
        Value::Array(all) if all.iter().all(|tag| !tag.is_array() && !tag.is_object()) => all.iter().map(word).collect::<Vec<_>>(),
        _ => return Err("tags must be a list of words".into()),
    };
    Ok(given.into_iter().filter(|tag| !tag.is_empty()).collect())
}

fn yaml(file: &Path, folder: &str, content: &str) -> Result<Vec<Snippet>, String> {
    let value: Value = serde_yaml::from_str(content).map_err(|_| "is not valid YAML")?;
    let entries = value.as_array().or_else(|| value["snippets"].as_array()).ok_or("has no list of snippets")?;
    let mut found = vec![];
    for (index, entry) in entries.iter().enumerate() {
        let entry = lower(entry);
        let name = word(&entry["title"]);
        if name.is_empty() {
            return Err(format!("snippet {} has no title", index + 1));
        }
        let code = entry["code"].as_str().map(|code| code.trim_end().to_owned());
        let language: String = word(&entry["language"]).chars().filter(|c| c.is_ascii_alphanumeric() || "+#-_".contains(*c)).collect();
        let (content, markdown) = match code {
            Some(code) => (code, false),
            None => (word(&entry["content"]), true),
        };
        found.push(
            Snippet { name, folder: folder.into(), description: word(&entry["description"]), tags: tags(&entry["tags"])?, content, language, markdown, ..Snippet::default() }
                .finish(file, Some(index)),
        );
    }
    Ok(found)
}

fn mark(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let length = line.len() - line.trim_start_matches('`').len();
    (length >= 3).then(|| &line[..length])
}

/// The inside of the first fenced code block.
fn first_block(content: &str) -> Option<String> {
    let mut lines = content.lines().skip_while(|line| mark(line).is_none());
    let open = mark(lines.next()?)?;
    let mut inside = vec![];
    for line in lines {
        if mark(line).is_some_and(|close| close.len() >= open.len() && line.trim() == close) {
            return Some(inside.join("\n"));
        }
        inside.push(line);
    }
    None
}

fn only_block(content: &str) -> bool {
    let lines: Vec<&str> = content.trim().lines().collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else { return false };
    let Some(open) = mark(first) else { return false };
    let closes = |line: &str| mark(line).is_some_and(|close| close.len() >= open.len() && line.trim() == close);
    lines.len() > 1 && closes(last) && lines[1..lines.len() - 1].iter().all(|line| !closes(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(files: &[(&str, &str)]) -> (tempfile::TempDir, Library) {
        let folder = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let read = Library::read(vec![folder.path().to_owned()]).unwrap();
        (folder, read)
    }

    #[test]
    fn markdown_with_and_without_a_head() {
        let (_folder, library) = library(&[
            ("a.md", "\u{feff}---\r\nTitle: Привет 👋\r\ndescription: Two words\r\ntags:\r\n\t- go\r\n\t- 7\r\n---\r\n\r\nText\r\n```go\r\nx := 1\r\n```\r\nmore"),
            ("sub/deep/b.txt", "---\nnot closed"),
            (".git/c.md", "hidden"),
            ("d.png", "no"),
            ("e.md", ""),
        ]);
        let names: Vec<&str> = library.snippets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Привет 👋", "e", "b"]);
        let first = &library.snippets[0];
        assert_eq!((first.tags.join(","), first.description.as_str()), ("go,7".into(), "Two words"));
        assert_eq!((first.output(true), first.output(false)), ("x := 1", first.content.as_str()));
        assert_eq!((library.snippets[2].folder.as_str(), library.snippets[2].content.as_str()), ("sub/deep", "---\nnot closed"));
        assert!(first.matches(&words("ПРИВЕТ go")) && !first.matches(&words("java")));
        let filters: Vec<String> = library.filters().into_iter().map(|(id, _)| id).collect();
        assert_eq!(filters, ["all", "folder:sub/deep", "tag:7", "tag:go"]);
        assert!(first.belongs("tag:go") && !first.belongs("folder:sub/deep") && first.belongs("all"));
    }

    #[test]
    fn yaml_lists_and_broken_files() {
        let (_folder, library) = library(&[
            ("a.yaml", "- title: One\n  code: |\n    let a = 1;\n  language: rust\n- title: Two\n  content: words\n  tags: [x]\n"),
            ("b.yml", "snippets:\n  - title: Three\n    content: c\n"),
            ("c.yml", "- code: x"),
            ("d.yml", "{{{"),
            ("e.md", "---\ntags:\n  - {a: 1}\n---\nx"),
        ]);
        let names: Vec<&str> = library.snippets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["One", "Two", "Three"]);
        assert_eq!((library.snippets[0].content.as_str(), library.snippets[0].language.as_str()), ("let a = 1;", "rust"));
        assert_ne!(library.snippets[0].id, library.snippets[1].id);
        assert_eq!(library.problems, ["c.yml: snippet 1 has no title", "d.yml: is not valid YAML", "e.md: tags must be a list of words"]);
        assert_eq!(Library::read(vec!["/no/such/folder".into()]).unwrap().missing.len(), 1);
    }

    #[test]
    fn a_snippet_that_is_one_code_block_gives_the_code() {
        let snippet = |content: &str| Snippet { content: content.into(), ..Snippet::default() }.finish(Path::new("a"), None);
        assert_eq!(snippet("```js\na\nb\n```").output(false), "a\nb");
        assert_eq!(snippet("````\n```\n````").output(false), "```");
        for whole in ["```\na\n```\nthen\n```\nb\n```", "text", "```\nopen", "```", ""] {
            assert_eq!(snippet(whole).output(false), whole);
        }
    }
}
