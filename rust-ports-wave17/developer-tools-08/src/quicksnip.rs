//! QuickSnip: code snippets of a community collection, by language.
//!
//! The server that the original asked, `api.quicksnip.dev`, no longer exists. The project publishes
//! the same collection as files for other apps: an index of all snippets, and one file with the code
//! of each. Both are kept for a day, as the project asks.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const DATA: &str = "https://www.quicksnip.app/data/snippets";
const SITE: &str = "https://www.quicksnip.app";
const DAY: i64 = 24 * 60 * 60 * 1000;
const STORE: &str = "collection";

/// Ending of a file, name of the language, and its name for highlighting.
const LANGUAGES: [(&str, &str, &str); 17] = [
    ("ts", "TypeScript", "typescript"),
    ("tsx", "TSX", "tsx"),
    ("js", "JavaScript", "javascript"),
    ("jsx", "JSX", "jsx"),
    ("py", "Python", "python"),
    ("java", "Java", "java"),
    ("cs", "C#", "csharp"),
    ("cpp", "C++", "cpp"),
    ("c", "C", "c"),
    ("rs", "Rust", "rust"),
    ("rb", "Ruby", "ruby"),
    ("hs", "Haskell", "haskell"),
    ("sh", "Bash", "bash"),
    ("css", "CSS", "css"),
    ("scss", "SCSS", "scss"),
    ("html", "HTML", "html"),
    ("regex", "Regex", "regex"),
];

/// Name and highlighting of a language. One that is new to us goes by its ending.
fn language(ending: &str) -> (&str, &str) {
    LANGUAGES.iter().find(|(known, ..)| *known == ending).map_or((ending, ending), |(_, name, code)| (name, code))
}

struct Snip;

fn fresh(entry: &Value) -> bool {
    entry["at"].as_i64().is_some_and(|at| (0..DAY).contains(&kit::now().saturating_sub(at)))
}

/// Part of an address: the project uses small letters, digits and dashes.
fn plain(part: &str) -> bool {
    !part.is_empty() && part.len() <= 200 && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What the index says about each snippet, without the entries that cannot be used.
fn read_index(body: &Value) -> Option<Vec<Value>> {
    let words = |value: &Value| -> Vec<String> { array(value).iter().filter_map(|w| w.as_str().map(|w| ui::clean_line(w, 100))).collect() };
    let rows: Vec<Value> = body
        .as_array()?
        .iter()
        .filter(|row| plain(text(row, "category")) && plain(text(row, "slug")) && !array(&row["languages"]).is_empty())
        .map(|row| {
            json!({
                "id": format!("{}/{}", text(row, "category"), text(row, "slug")),
                "category": text(row, "category"),
                "title": ui::clean_line(text(row, "title"), 300),
                "description": ui::bounded(text(row, "description"), 4000),
                "tags": words(&row["tags"]),
                "contributors": words(&row["contributors"]),
                "languages": words(&row["languages"]),
            })
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}

async fn index(ctx: &ExtensionContext, again: bool) -> Result<Vec<Value>, Fault> {
    // The file on this computer is only a copy, so one that cannot be read is fetched again.
    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    if !again && fresh(&kept) {
        return Ok(array(&kept["rows"]).to_vec());
    }
    let body = Request::get(format!("{DATA}/index.json")).json().await.map_err(|why| Fault::titled("Could Not Load the Snippets", why))?;
    let rows = read_index(&body).ok_or_else(|| Fault::titled("Could Not Load the Snippets", "QuickSnip sent an answer this extension does not understand."))?;
    let copy = json!({"at": kit::now(), "rows": rows});
    let _ = sdk::update_store(ctx, STORE, move |kept| {
        *kept = copy;
        Ok(())
    })
    .await;
    Ok(rows)
}

/// The code of a snippet in every language it exists in.
async fn code(id: String) -> Result<Value, String> {
    let body = Request::get(format!("{DATA}/{id}.json")).json().await?;
    match body["code"].as_object() {
        Some(code) if code.values().any(Value::is_string) => Ok(body["code"].clone()),
        _ => Err("QuickSnip sent an answer this extension does not understand".into()),
    }
}

/// Fetches the code that is not on this computer yet, a few files at a time.
async fn codes(ctx: &ExtensionContext, ending: &str, rows: &mut [Value], again: bool) {
    let store = format!("code-{ending}");
    let kept = sdk::read_store(ctx, &store).await.unwrap_or_default();
    let kept = if again || !fresh(&kept) { Value::Null } else { kept["code"].clone() };
    let missing: Vec<String> = rows.iter().map(|row| text(row, "id").to_owned()).filter(|id| kept[id].is_null()).collect();
    let answers = kit::side_by_side(missing.iter().cloned().map(code).collect(), 8).await;
    let mut all = kept.as_object().cloned().unwrap_or_default();
    let (mut trouble, mut news) = (serde_json::Map::new(), false);
    for (id, answer) in missing.into_iter().zip(answers) {
        match answer {
            Some(Ok(found)) if found[ending].is_string() => {
                all.insert(id, found[ending].clone());
                news = true;
            }
            Some(Err(why)) => {
                trouble.insert(id, json!(why));
            }
            _ => {
                trouble.insert(id, json!("This snippet has no code in this language"));
            }
        }
    }
    for row in rows.iter_mut() {
        let id = text(row, "id").to_owned();
        if let Some(fields) = row.as_object_mut() {
            fields.insert("code".into(), all.get(&id).cloned().unwrap_or_default());
            fields.insert("trouble".into(), trouble.get(&id).cloned().unwrap_or_default());
        }
    }
    if news {
        let copy = json!({"at": kit::now(), "code": all});
        let _ = sdk::update_store(ctx, &store, move |kept| {
            *kept = copy;
            Ok(())
        })
        .await;
    }
}

/// The languages of the collection with the number of their snippets, in our order.
fn languages(rows: &[Value]) -> Vec<Value> {
    let mut found: Vec<(String, u64)> = vec![];
    for ending in rows.iter().flat_map(|row| array(&row["languages"])).filter_map(Value::as_str).filter(|ending| plain(ending)) {
        match found.iter_mut().find(|(known, _)| known == ending) {
            Some((_, count)) => *count += 1,
            None => found.push((ending.to_owned(), 1)),
        }
    }
    found.sort_by_key(|(ending, _)| language(ending).0.to_lowercase());
    found.into_iter().map(|(ending, count)| json!({"ending": ending, "count": count})).collect()
}

/// Links to the people who wrote a snippet.
fn makers(row: &Value) -> String {
    let linked = |name: &str| {
        let is_account = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let shown = ui::escape_markdown(name);
        if is_account { format!("[{shown}](https://github.com/{name})") } else { shown }
    };
    array(&row["contributors"]).iter().filter_map(Value::as_str).map(linked).collect::<Vec<_>>().join(", ")
}

fn languages_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{0} {1}", language(text(row, "ending")).0, text(row, "ending")));
    let mut rows = vec![];
    for row in found {
        let ending = text(row, "ending");
        let actions = vec![view.action("Snippets", "push", json!({"kind": "snippets", "local": true, "ending": ending})), kit::refresh(view)];
        let count = kit::count(row["count"].as_u64().unwrap_or_default(), "snippet");
        rows.push(Row { id: ending, title: language(ending).0, icon: kit::glyph("‹›", "blue"), accessories: vec![kit::note(count)], actions, ..Row::default() }.build());
    }
    let actions = [kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Matching Language", "The collection has no language with this name.", &actions);
    Page::new("QuickSnip", kit::list(rows, kit::searched("Search languages", screen, more)))
}

fn snippets_page(screen: &Value, view: &mut View) -> Page {
    let (name, highlight) = language(text(screen, "ending"));
    let words = |row: &Value| {
        let tags: Vec<&str> = array(&row["tags"]).iter().filter_map(Value::as_str).collect();
        format!("{} {}", text(row, "title"), tags.join(" "))
    };
    let (found, more) = kit::matching(screen, words);
    let (mut rows, room) = (vec![], kit::room(found.len()));
    for row in found {
        let code = text(row, "code");
        let page = format!("{SITE}/snippets/{}", text(row, "id"));
        let mut actions = vec![];
        if !code.is_empty() {
            actions.push(view.action("Paste Snippet", "paste", code));
            actions.push(kit::copy(view, "Copy Snippet", code, "Snippet Copied"));
        }
        actions.push(view.action("Open QuickSnip", "open", page));
        actions.push(kit::refresh(view));
        let shown = if code.is_empty() { format!("_{}_", ui::escape_markdown(text(row, "trouble"))) } else { kit::fenced(code, highlight) };
        let mut markdown = format!("# {}\n\n{}\n\n{shown}", ui::escape_markdown(text(row, "title")), kit::prose(text(row, "description")));
        let makers = makers(row);
        if !makers.is_empty() {
            markdown.push_str(&format!("\n\n_Made by {makers}_"));
        }
        markdown.push_str(&format!("\n\nFrom [QuickSnip]({SITE}), MIT License"));
        let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: text(row, "category"), icon: kit::glyph("‹›", "blue"), actions, ..Row::default() }.build();
        kit::aside(&mut item, &ui::bounded(&markdown, room), &[]);
        rows.push(item);
    }
    let actions = [kit::refresh(view)];
    let mut props = kit::searched(&format!("Search {name} snippets"), screen, more);
    props["isShowingDetail"] = json!(!rows.is_empty());
    let rows = kit::rows_or(rows, "No Matching Snippet", &format!("No {name} snippet has this title or tag."), &actions);
    Page::new(format!("{name} Snippets"), kit::list(rows, props))
}

impl App for Snip {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "languages", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let again = screen["again"] == true;
        let mut rows = index(ctx, again).await?;
        if screen["kind"] == "languages" {
            screen["rows"] = languages(&rows).into();
        } else {
            let ending = text(screen, "ending").to_owned();
            rows.retain(|row| array(&row["languages"]).iter().any(|known| *known == ending));
            codes(ctx, &ending, &mut rows, again).await;
            if let Some(why) = rows.iter().find_map(|row| row["trouble"].as_str()).filter(|_| rows.iter().all(|row| text(row, "code").is_empty())) {
                return Err(Fault::titled("Could Not Load the Snippets", why));
            }
            screen["rows"] = rows.into();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "languages" { languages_page(screen, view) } else { snippets_page(screen, view) }
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Snip, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_keeps_only_usable_entries() {
        let body = json!([
            {"category": "array", "slug": "flatten", "title": "Flatten 🚀", "description": "Плоский", "tags": ["a", 1], "contributors": ["someone"], "languages": ["js", "py"]},
            {"category": "../x", "slug": "a", "languages": ["js"]},
            {"category": "array", "slug": "none", "languages": []},
            7
        ]);
        let rows = read_index(&body).unwrap();
        assert_eq!((rows.len(), text(&rows[0], "id"), &rows[0]["tags"]), (1, "array/flatten", &json!(["a"])));
        assert_eq!([read_index(&json!({})), read_index(&json!([]))], [None, None]);
        assert_eq!(languages(&rows), [json!({"ending": "js", "count": 1}), json!({"ending": "py", "count": 1})]);
    }

    #[test]
    fn unknown_languages_and_odd_names_are_safe() {
        assert_eq!([language("rs").0, language("zig").0], ["Rust", "zig"]);
        let row = json!({"contributors": ["some-one", "x](http://evil)"]});
        assert_eq!(makers(&row), "[some\\-one](https://github.com/some-one), x\\]\\(http://evil\\)");
    }

    #[test]
    fn copies_expire() {
        assert!(fresh(&json!({"at": kit::now()})));
        assert!(!fresh(&json!({"at": kit::now() - DAY})) && !fresh(&json!({})) && !fresh(&json!({"at": i64::MIN})));
    }
}
