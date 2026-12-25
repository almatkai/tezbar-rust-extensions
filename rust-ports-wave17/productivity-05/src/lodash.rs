//! Lodash: the functions of the library with their documentation.
//!
//! The documentation comes from Lodash's own repository, for one fixed release, and is kept on this
//! computer, so that it is loaded only once.
use crate::kit::{self, Panel, Step, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const RELEASE: &str = "4.18.1";
const STORE: &str = "documentation";
/// Fewer functions than this mean that the document is not what it was.
const FEWEST: usize = 100;

#[derive(Debug, Default, PartialEq)]
struct Entry {
    /// "chunk", "prototype.at", "_"
    name: String,
    /// "_.chunk(array, [size=1])"
    signature: String,
    category: String,
    /// "first" for `head`.
    aliases: String,
    markdown: String,
}

impl Entry {
    /// The documentation page names "prototype.at" "prototype-at".
    fn address(&self) -> String {
        let anchor = match self.name.as_str() {
            "_" => "lodash".to_owned(),
            name => name.replace("[Symbol.iterator]", "-Symbol-iterator").replace('.', "-"),
        };
        format!("https://lodash.com/docs/#{anchor}")
    }

    /// Only plain functions can be imported by name.
    fn import(&self) -> Option<String> {
        let plain = self.name != "_" && self.name.chars().all(|c| c.is_ascii_alphanumeric());
        plain.then(|| format!("import {{ {} }} from \"lodash\"", self.name))
    }
}

/// All functions of the document, in its order.
fn parse(document: &str) -> Vec<Entry> {
    let (mut found, mut category, mut open) = (Vec::<Entry>::new(), String::new(), false);
    for line in document.lines() {
        // Code never starts with these, so blocks of code need no special care.
        if let Some(title) = line.strip_prefix("## ") {
            let title: String = title.chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
            category = title.trim().trim_end_matches(" Methods").to_owned();
            open = false;
        } else if let Some(rest) = line.strip_prefix("<h3 id=") {
            let signature = rest.split_once("<code>").and_then(|(_, rest)| rest.split_once("</code>")).map(|(text, _)| text);
            let Some(signature) = signature else { continue };
            let name = signature.split('(').next().unwrap_or_default();
            let name = name.strip_prefix("_.").unwrap_or(name).to_owned();
            found.push(Entry { name, signature: signature.to_owned(), category: category.clone(), ..Entry::default() });
            open = true;
        } else if line == "---" || line.starts_with("<!--") {
            open = false;
        } else if let Some(entry) = found.last_mut().filter(|_| open) {
            // The first line below a name has links to the source.
            if !line.starts_with("[&#x24C8;]") {
                entry.markdown.push_str(line);
                entry.markdown.push('\n');
            }
        }
    }
    for entry in &mut found {
        tidy(entry);
    }
    found.retain(|entry| !entry.name.is_empty());
    found
}

/// Takes the aliases out and writes special characters as they are.
fn tidy(entry: &mut Entry) {
    let (mut lines, mut code, mut heading) = (vec![], false, String::new());
    for line in entry.markdown.lines() {
        code ^= line.starts_with("```");
        if code {
            lines.push(line.to_owned());
            continue;
        }
        if let Some(title) = line.strip_prefix("#### ") {
            heading = title.trim().to_owned();
        }
        if heading == "Aliases" {
            if line.starts_with('*') {
                entry.aliases = line.trim_matches('*').replace("_.", "");
            }
            continue;
        }
        let line = line.strip_prefix('#').filter(|_| line.starts_with("####")).unwrap_or(line);
        lines.push(line.replace("&#42;", "\\*").replace("&#91;", "\\[").replace("&#93;", "\\]").replace("&#39;", "'"));
    }
    entry.markdown = kit::answer_markdown(lines.join("\n").trim());
}

async fn load(ctx: &ExtensionContext, again: bool) -> Result<Vec<Entry>, String> {
    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    if !again && kept["release"] == RELEASE {
        let entries = parse(ui::text(&kept, "text"));
        if entries.len() >= FEWEST {
            return Ok(entries);
        }
    }
    let address = format!("https://raw.githubusercontent.com/lodash/lodash/{RELEASE}/doc/README.md");
    let text = Request::get(address).send().await?.success()?.text();
    let entries = parse(&text);
    if entries.len() < FEWEST {
        return Err("The Lodash documentation could not be read. Try again later.".into());
    }
    let keep = move |store: &mut Value| {
        *store = json!({"release": RELEASE, "text": text});
        Ok(())
    };
    sdk::update_store(ctx, STORE, keep).await.map_err(|_| "Could not keep the documentation on this computer")?;
    Ok(entries)
}

/// How well an entry fits the search: smaller is better, `None` is not at all.
fn rank(entry: &Entry, query: &str) -> Option<u8> {
    let query = query.trim().to_lowercase();
    let query = query.strip_prefix("_.").unwrap_or(&query);
    let name = entry.name.to_lowercase();
    let alias = entry.aliases.to_lowercase();
    if query.is_empty() || name == query || alias.split(", ").any(|alias| alias == query) {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) || alias.contains(query) {
        Some(2)
    } else {
        kit::matches(query, &[&entry.category, &entry.markdown]).then_some(3)
    }
}

fn row(view: &mut View, entry: &Entry) -> Value {
    let address = entry.address();
    let mut actions = vec![view.act("Open in Browser", "open", address.as_str()), view.act("Copy Name", "copy", entry.name.as_str())];
    actions.push(view.act("Copy URL", "copy", address));
    actions.extend(entry.import().map(|import| view.act("Copy Import", "copy", import)));
    actions.push(view.act("Reload Documentation", "reload", Value::Null));
    let aliases = if entry.aliases.is_empty() { String::new() } else { format!("also {}", entry.aliases) };
    let mut row = kit::row(&entry.name, &entry.name, "", "", &[&aliases], &actions);
    let text = format!("# {}\n\n{}\n\n{}", ui::escape_markdown(&entry.name), kit::code_block(&entry.signature), entry.markdown);
    kit::aside(&mut row, &text, vec![]);
    row
}

fn list(state: &mut Value, entries: &[Entry]) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    let mut found: Vec<(u8, &Entry)> = entries.iter().filter_map(|entry| Some((rank(entry, &query)?, entry))).collect();
    if found.is_empty() {
        return kit::notice(state, view, "No Matching Functions", "Try another word.", &[]);
    }
    let sections = if query.trim().is_empty() {
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for (_, entry) in found {
            let made = row(&mut view, entry);
            match sections.iter_mut().find(|(title, _)| *title == entry.category) {
                Some((_, rows)) => rows.push(made),
                None => sections.push((&entry.category, vec![made])),
            }
        }
        sections
    } else {
        found.sort_by_key(|(rank, _)| *rank);
        vec![("Results", found.into_iter().take(kit::MAX_ROWS).map(|(_, entry)| row(&mut view, entry)).collect())]
    };
    let sections = sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect();
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search functions"});
    kit::finish(state, view, "Lodash", ui::node("List", props, sections))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let again = match kit::step(ctx, op, payload, state, json!({"screen": "list", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => false,
        Step::Verb(verb, _) => verb == "reload",
    };
    match load(ctx, again).await {
        Ok(entries) => {
            kit::change_top(state, &json!({"failed": false}));
            let shown = list(state, &entries);
            Ok(if again { kit::say(shown, "Documentation reloaded") } else { shown })
        }
        // The list on the screen stays when only the reload failed.
        Err(reason) if again && kit::top(state)["failed"] != true => Err(reason),
        Err(reason) => {
            kit::change_top(state, &json!({"failed": true}));
            let mut view = View::default();
            let actions = [view.act("Try Again", "reload", Value::Null), view.act("Open Lodash Website", "open", "https://lodash.com/docs/")];
            Ok(kit::notice(state, view, "The Documentation Could Not Be Loaded", &reason, &actions))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = "## `Array`\n* <a href=\"#_x\">`_.x`</a>\n\n## `“Array” Methods`\n\n<!-- div -->\n\n<h3 id=\"_heada\"><code>_.head(array)</code></h3>\n[&#x24C8;](https://x) [&#x24C9;][1]\n\nGets the *(&#42;)* first.\n\n#### Aliases\n*_.first, _.top*\n\n#### Example\n```js\n// &#42;\n_.head([1]);\n```\n---\n\n<!-- /div -->\n\n## `“Seq” Methods`\n<h3 id=\"_\"><code>_(value)</code></h3>\nWraps ![x](https://a.b/c).\n---\n<h3 id=\"p\"><code>_.prototype[Symbol.iterator]()</code></h3>\nя\n---\n[1]: #array\n";

    #[test]
    fn the_document_is_read() {
        let found = parse(DOCUMENT);
        let names: Vec<_> = found.iter().map(|e| (e.name.as_str(), e.category.as_str(), e.aliases.as_str())).collect();
        assert_eq!(names, [("head", "Array", "first, top"), ("_", "Seq", ""), ("prototype[Symbol.iterator]", "Seq", "")]);
        assert_eq!(found[0].markdown, "Gets the *(\\*)* first.\n\n### Example\n```js\n// &#42;\n_.head([1]);\n```");
        assert!(found[1].markdown.contains("!\\[x]") && found[2].markdown == "я");
        assert!(parse("").is_empty() && parse("<h3 id=\"x\">\n<h3 id=<code></code>").is_empty());
    }

    #[test]
    fn addresses_and_imports() {
        let entry = |name: &str| Entry { name: name.into(), ..Entry::default() };
        let of = |name: &str| (entry(name).address().replace("https://lodash.com/docs/#", ""), entry(name).import().is_some());
        assert_eq!(of("chunk"), ("chunk".into(), true));
        assert_eq!(of("templateSettings.imports"), ("templateSettings-imports".into(), false));
        assert_eq!(of("prototype[Symbol.iterator]"), ("prototype-Symbol-iterator".into(), false));
        assert!(!of("_").1);
    }

    #[test]
    fn the_best_names_come_first() {
        let entry = Entry { name: "mapKeys".into(), aliases: "each".into(), category: "Object".into(), markdown: "Turns Ключ".into(), ..Entry::default() };
        let ranks = ["_.mapkeys", "each", "MAP", "keys", "ключ object", "zzz"].map(|query| rank(&entry, query));
        assert_eq!(ranks, [Some(0), Some(0), Some(1), Some(2), Some(3), None]);
    }
}
