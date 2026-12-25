//! What `qmd` prints, as data. Most of its commands have no JSON output.
use crate::places;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use tezbar_port_kit::ui;

pub fn number(text: &str) -> u64 {
    let digits: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

/// Reads the collections of `collection list` and `status`; both start one with `name (qmd://name/)`.
pub fn collections(output: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for line in output.lines().map(str::trim).filter(|line| !line.starts_with('/')) {
        if let Some((name, _)) = line.split_once(" (qmd://").filter(|(name, rest)| !name.contains(' ') && rest.contains(')')) {
            found.push(json!({"name": name, "mask": "**/*.md", "files": 0, "updated": "", "contexts": 0}));
        } else if let (Some(last), Some((label, value))) = (found.last_mut(), line.split_once(':')) {
            let value = value.trim();
            match label {
                "Pattern" => last["mask"] = json!(value),
                "Files" => {
                    last["files"] = json!(number(value));
                    if let Some((_, when)) = value.split_once("(updated ") {
                        last["updated"] = json!(when.trim_end_matches(')'));
                    }
                }
                "Contexts" => last["contexts"] = json!(number(value)),
                _ => {}
            }
        }
    }
    found
}

/// The configured context descriptions with the address that `qmd context` understands.
pub fn contexts(output: &str) -> Vec<Value> {
    let (mut found, mut collection, mut place) = (vec![], None, None);
    for line in output.lines().filter(|line| !line.trim().is_empty() && !line.starts_with("Configured Contexts")) {
        if let Some(text) = line.strip_prefix("    ") {
            if let (Some(name), Some(path)) = (collection, place.take()) {
                let path: &str = path;
                let address = match path.trim_start_matches('/') {
                    // Descriptions for everything are listed under a star.
                    _ if name == "*" => "/".to_owned(),
                    "" => format!("qmd://{name}"),
                    inner => format!("qmd://{name}/{inner}"),
                };
                found.push(json!({"path": address, "description": text.trim()}));
            }
        } else if let Some(path) = line.strip_prefix("  ") {
            place = Some(path.trim_end().trim_end_matches(" (root)"));
        } else if !line.contains('(') && !line.trim_end().contains(' ') {
            collection = Some(line.trim_end());
        }
    }
    found
}

/// The files that `qmd ls` lists: size, date and address in each line.
pub fn files(output: &str) -> Vec<Value> {
    let path = |line: &str| {
        let (before, address) = line.split_once("qmd://")?;
        let (_, path) = address.trim_end().split_once('/')?;
        (before.trim_start().starts_with(|c: char| c.is_ascii_digit()) && !path.is_empty()).then(|| path.to_owned())
    };
    output
        .lines()
        .filter_map(path)
        .map(|path| {
            let name = path.rsplit('/').next().unwrap_or_default();
            let title = name.strip_suffix(".md").unwrap_or(name).replace('-', " ");
            json!({"path": path, "title": title})
        })
        .collect()
}

pub fn status(output: &str) -> Option<Value> {
    let (_, output) = output.split_once("QMD Status")?;
    let (index, listed) = output.split_once("\nCollections").unwrap_or((output, ""));
    let listed = listed.split_once("\nExamples").map_or(listed, |(collections, _)| collections);
    let fact = |label: &str| index.lines().find_map(|line| line.trim().strip_prefix(label)).unwrap_or_default().trim();
    let (total, vectors) = (number(fact("Total:")), number(fact("Vectors:")));
    // Nothing embedded at all needs no line of its own to be noticed.
    let pending = if vectors == 0 { total } else { number(fact("Pending:")) };
    Some(json!({
        "path": fact("Index:"), "size": fact("Size:"), "updated": fact("Updated:"),
        "total": total, "vectors": vectors, "pending": pending, "collections": collections(listed),
    }))
}

/// Where the collections are, from QMD's settings file.
pub fn folders(settings: &str) -> Vec<(String, String)> {
    fn plain(raw: &str) -> String {
        let raw = raw.trim();
        if raw.starts_with('"') {
            return serde_json::from_str(raw).unwrap_or_else(|_| raw.trim_matches('"').to_owned());
        }
        match raw.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')) {
            Some(inner) => inner.replace("''", "'"),
            None => raw.to_owned(),
        }
    }
    let (mut found, mut inside, mut depth, mut name) = (vec![], false, None, None);
    for line in settings.lines().filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#')) {
        let (indent, line) = (line.len() - line.trim_start().len(), line.trim());
        if indent == 0 {
            inside = line == "collections:";
        } else if inside && indent <= *depth.get_or_insert(indent) {
            name = line.strip_suffix(':').map(plain);
        } else if let Some(path) = line.strip_prefix("path:").filter(|_| inside) {
            // Deeper lines with the same word belong to something else.
            found.extend(name.take().map(|name| (name, plain(path))));
        }
    }
    found
}

/// A file of a collection. An address that would leave the folder is nobody's file.
pub fn inside(folder: &str, path: &str) -> Option<PathBuf> {
    let folder = places::expand(folder);
    let path = Path::new(path);
    let harmless = path.components().all(|part| matches!(part, Component::Normal(_)));
    (folder.is_absolute() && harmless).then(|| folder.join(path).components().collect())
}

/// Search results, or nothing if this is no answer to a search.
pub fn results(output: &str) -> Option<Vec<Value>> {
    let output = output.trim();
    if output.starts_with("No results") {
        return Some(vec![]);
    }
    // Something may be printed before the list.
    let start = if output.starts_with('[') { 0 } else { output.find("\n[")? };
    serde_json::from_str(output.get(start..)?).ok()
}

/// One result as a row, with at most `room` bytes of its text.
pub fn result(raw: &Value, folders: &[(String, String)], room: usize) -> Value {
    static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\d+: )?(@@ [^\n]*)\n?").expect("a valid pattern"));
    let line = |key: &str| ui::clean_line(ui::text(raw, key), 1000);
    let file = line("file");
    let (collection, path) = file.strip_prefix("qmd://").and_then(|rest| rest.split_once('/')).unwrap_or(("", &file));
    let full = folders.iter().find(|(name, _)| name == collection).and_then(|(_, folder)| inside(folder, path));
    let body = raw["body"].as_str().unwrap_or_else(|| ui::text(raw, "snippet"));
    let place = PLACE.captures(body).map(|found| (found[0].len(), found[1].trim().to_owned()));
    let (start, place) = place.unwrap_or_default();
    json!({
        "id": line("docid").trim_start_matches('#'), "score": raw["score"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0), "title": line("title"),
        "collection": collection, "path": path, "about": line("context"), "place": place, "text": ui::bounded(body[start..].trim(), room),
        "exists": full.as_ref().is_some_and(|path| path.is_file()), "full": full,
    })
}

/// A document from `qmd get`. Newer versions put its address and number above the text.
pub fn document(output: &str, asked: &str) -> Value {
    let (mut address, mut id, mut body) = (asked.strip_prefix('#').map_or(asked, |_| ""), asked.strip_prefix('#').unwrap_or_default(), output);
    let known = output.starts_with("qmd://") || output.starts_with("Folder Context:");
    if let Some((head, rest)) = output.split_once("\n---\n").filter(|(head, _)| known && head.lines().count() <= 2) {
        body = rest;
        if let Some(first) = head.lines().next().filter(|line| line.starts_with("qmd://")) {
            (address, id) = first.rsplit_once("  #").unwrap_or((first, id));
        }
    }
    let name = address.rsplit(['/', '\\']).next().unwrap_or_default();
    let title = match name.strip_suffix(".md").unwrap_or(name) {
        "" => format!("Document #{id}"),
        name => name.to_owned(),
    };
    json!({
        "title": title, "path": address, "id": id, "text": ui::bounded(body.trim(), 400_000),
        "collection": address.strip_prefix("qmd://").and_then(|rest| rest.split('/').next()).unwrap_or_default(),
    })
}

/// What QMD says about the state of its index: a title and what to do.
pub fn hint(said: &str) -> Option<(&'static str, String)> {
    static OLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Index last updated (\d+ \w+) ago").expect("a valid pattern"));
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) documents? (?:\(\d+%\) )?need embeddings").expect("a valid pattern"));
    if said.contains("sqlite-vec is not available") {
        let help = "QMD could not load its sqlite-vec extension. Installing QMD with npm (npm install -g @tobilu/qmd) usually helps.";
        return Some(("Semantic Search Is Not Available", help.into()));
    }
    if said.contains("SQLITE_BUSY") || said.contains("database is locked") {
        let help = "Another QMD process is working on the index, perhaps one that generates embeddings. Try again in a moment.";
        return Some(("The Index Is Busy", help.into()));
    }
    if let Some(found) = BARE.captures(said) {
        return Some(("Embeddings Are Missing", format!("{} without embeddings. Run the command “Generate Embeddings”.", crate::kit::count(number(&found[1]), "document"))));
    }
    OLD.captures(said).map(|found| ("The Index Is Old", format!("It was last updated {} ago. Run the command “Update Collections”.", &found[1])))
}

/// How many documents still need embeddings after an update.
pub fn waiting(output: &str) -> u64 {
    let before = output.split_once(" unique hash").map(|(before, _)| before);
    before.and_then(|text| text.rsplit_once('(')).map_or(0, |(_, count)| number(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_are_read() {
        let output = "Collections (2):\n\nnotes (qmd://notes/)\n  Pattern:  **/*.md\n  Files:    222\n  Updated:  6d ago\n\nwork-docs (qmd://work-docs/) [excluded]\n  \
                      Pattern:  docs/**/*.txt\n  Ignore:   a, b\n  Files:    3\n";
        let found = collections(output);
        assert_eq!(found.iter().map(|c| (c["name"].as_str().unwrap(), c["mask"].as_str().unwrap(), c["files"].as_u64().unwrap())).collect::<Vec<_>>(), [("notes", "**/*.md", 222), ("work-docs", "docs/**/*.txt", 3)]);
        assert!(collections("No collections found. Run 'qmd collection add .' to create one.").is_empty());
    }

    #[test]
    fn contexts_are_read() {
        let output = "\nConfigured Contexts\n\n*\n  / (root)\n    About everything\nnotes\n  / (root)\n    Личные заметки: идеи\n  /2024/plan.md\n    Plans (old)\n  work\n    Work\n";
        let pairs: Vec<(String, String)> = contexts(output).iter().map(|c| (ui::text(c, "path").into(), ui::text(c, "description").into())).collect();
        let expected = [("/", "About everything"), ("qmd://notes", "Личные заметки: идеи"), ("qmd://notes/2024/plan.md", "Plans (old)"), ("qmd://notes/work", "Work")];
        assert_eq!(pairs, expected.map(|(path, text)| (path.to_owned(), text.to_owned())));
        assert!(contexts("No contexts configured. Use 'qmd context add' to add one.").is_empty());
    }

    #[test]
    fn files_are_read() {
        let output = "  209 B  Jan  1 13:30  qmd://notes/a/some-idea.md\n1.5 KB  Feb 11  2024  qmd://notes/мой план.md\nNo files\n";
        let found = files(output);
        assert_eq!(found, [json!({"path": "a/some-idea.md", "title": "some idea"}), json!({"path": "мой план.md", "title": "мой план"})]);
    }

    #[test]
    fn a_status_is_read() {
        let output = "QMD Status\n\nIndex: /h/.cache/qmd/index.sqlite\nSize:  6.1 MB\n\nDocuments\n  Total:    222 files indexed\n  Vectors:  505 embedded\n  Pending:  4 need embedding (run 'qmd embed')\n  \
                      Updated:  6d ago\n\nAST Chunking\n  Status:   active\n\nCollections\n  notes (qmd://notes/)\n    Pattern:  **/*.md\n    Files:    222 (updated 6d ago)\n    Contexts: 1\n      /: Pattern: x\n\nExamples\n  qmd ls notes\n";
        let status = status(output).unwrap();
        assert_eq!((status["size"].as_str(), status["total"].as_u64(), status["vectors"].as_u64(), status["pending"].as_u64()), (Some("6.1 MB"), Some(222), Some(505), Some(4)));
        assert_eq!(status["updated"], "6d ago");
        assert_eq!(status["collections"], json!([{"name": "notes", "mask": "**/*.md", "files": 222, "updated": "6d ago", "contexts": 1}]));
        assert_eq!(super::status("Error"), None);
    }

    #[test]
    fn folders_come_from_the_settings_file() {
        let settings = "global_context: x\ncollections:\n  # mine\n  notes:\n    path: ~/Мои заметки\n    pattern: \"**/*.md\"\n    context:\n      path: no\n  \"work\":\n    pattern: a\n    path: \"/a \\\"b\\\"\"\n  q:\n    path: '/it''s'\nmodels:\n  path: /no\n";
        let expected = [("notes", "~/Мои заметки"), ("work", "/a \"b\""), ("q", "/it's")].map(|(name, path)| (name.to_owned(), path.to_owned()));
        assert_eq!(folders(settings), expected);
        assert!(folders("").is_empty());
    }

    #[test]
    fn files_stay_in_their_folder() {
        assert_eq!(inside("~", "a/b.md"), Some(places::home().join("a").join("b.md")));
        assert_eq!([inside("~", "../b.md"), inside("~", "/etc/passwd"), inside("relative", "b.md")], [None, None, None]);
    }

    #[test]
    fn results_are_read() {
        let output = r##"[{"docid":"#a1b2c3","score":0.71,"file":"qmd://notes/a.md","title":"A","snippet":"@@ -1,3 @@ (0 before, 2 after)\n# A ж"}]"##;
        for text in [output.to_owned(), format!("Loading\n{output}")] {
            let row = result(&results(&text).unwrap()[0], &[("notes".into(), "~".into())], 5);
            assert_eq!((row["id"].as_str(), row["collection"].as_str(), row["path"].as_str()), (Some("a1b2c3"), Some("notes"), Some("a.md")));
            assert_eq!((row["place"].as_str(), row["text"].as_str(), row["exists"].as_bool()), (Some("@@ -1,3 @@ (0 before, 2 after)"), Some("# A "), Some(false)));
        }
        let numbered = result(&json!({"file": "x", "body": "1: one\n2: two"}), &[], 100);
        assert_eq!((numbered["path"].as_str(), numbered["text"].as_str(), numbered["full"].is_null()), (Some("x"), Some("1: one\n2: two"), true));
        assert_eq!(result(&json!({"snippet": "1: @@ -1 @@\n2: b"}), &[], 100)["text"], "2: b");
        assert_eq!(results("No results found."), Some(vec![]));
        assert_eq!([results("Error"), results("[1"), results("")], [None, None, None]);
    }

    #[test]
    fn documents_are_read_with_and_without_a_head() {
        let new = document("qmd://notes/a/план.md  #a1b2c3\nFolder Context: x\n---\n\nText\n---\nmore\n", "#a1b2c3");
        assert_eq!(new, json!({"title": "план", "path": "qmd://notes/a/план.md", "id": "a1b2c3", "text": "Text\n---\nmore", "collection": "notes"}));
        let old = document("---\ntitle: x\n---\nText\n", "#a1b2c3");
        assert_eq!((old["text"].as_str(), old["title"].as_str(), old["path"].as_str()), (Some("---\ntitle: x\n---\nText"), Some("Document #a1b2c3"), Some("")));
        assert_eq!(document("x", "notes/b.md")["title"], "b");
    }

    #[test]
    fn hints_are_understood() {
        assert!(hint("Warning: 12 documents (40%) need embeddings.").unwrap().1.starts_with("12 documents without"));
        assert!(hint("Tip: Index last updated 15 days ago.").unwrap().1.contains("15 days ago"));
        assert_eq!(hint("SqliteError: database is locked").unwrap().0, "The Index Is Busy");
        assert_eq!(hint("fine"), None);
        assert_eq!([waiting("Run 'qmd embed' to update embeddings (4 unique hashes need vectors)"), waiting("done")], [4, 0]);
    }
}
