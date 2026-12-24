//! The Java and C++ class indexes that WPILib publishes with its API documentation.
use crate::shared::{self, Stored};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const SITE: &str = "https://github.wpilib.org/allwpilib/docs/release";
const WEEK: i64 = 7 * 24 * 60 * 60;
const SHOWN: usize = 100;
/// One index file per first letter. Doxygen answers 404 after the last one.
const CPP_FILES: usize = 27;
/// Files read at the same time.
const PARALLEL: usize = 6;

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Java,
    Cpp,
}

impl Language {
    fn store(self) -> &'static str {
        if self == Language::Java { "java" } else { "cpp" }
    }

    fn title(self) -> &'static str {
        if self == Language::Java { "WPILib Java Documentation" } else { "WPILib C++ Documentation" }
    }
}

/// The array inside a `name = [...];` script.
fn array(script: &str) -> Option<&str> {
    script.get(script.find('[')?..=script.rfind(']')?)
}

fn java(types: &str, members: &str) -> Result<Value, String> {
    let read = |script: &str| array(script).and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok());
    let (types, members) = read(types).zip(read(members)).ok_or("The Java index has an unknown format")?;
    let mut by_class: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    for member in &members {
        let key = (ui::text(member, "p").to_owned(), ui::text(member, "c").to_owned());
        let label = ui::clean_line(ui::text(member, "l"), 300);
        let anchor = Some(ui::text(member, "u")).filter(|u| !u.is_empty()).unwrap_or(ui::text(member, "l"));
        by_class.entry(key).or_default().push(json!([label, anchor]));
    }
    let classes: Vec<Value> = types
        .iter()
        .filter(|kind| !ui::text(kind, "p").is_empty() && !ui::text(kind, "l").is_empty())
        .map(|kind| {
            let (package, name) = (ui::text(kind, "p"), ui::text(kind, "l"));
            let members = by_class.remove(&(package.to_owned(), name.to_owned())).unwrap_or_default();
            json!({
                "name": name,
                "scope": package,
                "path": format!("java/{}/{}.html", package.replace('.', "/"), sdk::encode_component(name)),
                "members": members,
            })
        })
        .collect();
    if classes.is_empty() { Err("The Java index is empty".into()) } else { Ok(json!(classes)) }
}

/// Rewrites a JavaScript array with single quoted strings as JSON.
fn json_text(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    let mut quote = None;
    let mut chars = script.chars();
    while let Some(c) = chars.next() {
        match quote {
            None if matches!(c, '\'' | '"') => {
                quote = Some(c);
                out.push('"');
            }
            None if c == ']' => {
                // A trailing comma is legal in JavaScript only.
                let kept = out.trim_end().trim_end_matches(',').len();
                out.truncate(kept);
                out.push(c);
            }
            None => out.push(c),
            Some(open) if c == open => {
                quote = None;
                out.push('"');
            }
            Some(_) if c == '\\' => match chars.next() {
                Some('\'') => out.push('\''),
                Some(next) => out.extend(['\\', next]),
                None => {}
            },
            Some(_) if c == '"' => out.push_str("\\\""),
            Some(_) => out.push(c),
        }
    }
    out
}

/// Classes of one search file: `['key',['Name',['../page.html',1,'namespace'], ...]]`.
fn cpp(script: &str) -> Result<Vec<Value>, String> {
    let text = json_text(array(script).ok_or("The C++ index has an unknown format")?);
    let entries: Vec<Value> = serde_json::from_str(&text).map_err(|_| "The C++ index has an unknown format")?;
    let mut classes = vec![];
    for entry in &entries {
        let name = shared::entities(entry[1][0].as_str().unwrap_or_default());
        // Template specialisations and generated message types only repeat the class itself.
        if name.is_empty() || name.contains('<') || name.contains("_wpi_proto_") {
            continue;
        }
        for place in shared::list(&entry[1]).iter().skip(1) {
            let page = place[0].as_str().unwrap_or_default().trim_start_matches("../");
            if !page.is_empty() {
                let scope = shared::entities(place[2].as_str().unwrap_or_default());
                classes.push(json!({"name": name, "scope": scope, "path": format!("cpp/{page}"), "members": []}));
            }
        }
    }
    Ok(classes)
}

async fn script(path: String) -> Result<Option<String>, String> {
    let reply = Request::get(format!("{SITE}/{path}")).limit(16 * 1024 * 1024).timeout(40).send().await?;
    if reply.status == 404 {
        return Ok(None);
    }
    Ok(Some(reply.success()?.text()))
}

async fn fetch(language: Language) -> Result<Value, String> {
    if language == Language::Java {
        let (types, members) =
            tokio::try_join!(script("java/type-search-index.js".into()), script("java/member-search-index.js".into()))?;
        let (types, members) = types.zip(members).ok_or("WPILib does not publish the Java index at the moment")?;
        return tokio::task::spawn_blocking(move || java(&types, &members)).await.map_err(|_| "The Java index could not be read")?;
    }
    let (mut classes, mut seen) = (vec![], BTreeSet::new());
    for start in (0..CPP_FILES).step_by(PARALLEL) {
        let mut files = tokio::task::JoinSet::new();
        for index in start..(start + PARALLEL).min(CPP_FILES) {
            files.spawn(script(format!("cpp/search/classes_{index}.js")));
        }
        let mut last = false;
        while let Some(file) = files.join_next().await {
            match file.map_err(|_| "The C++ index could not be read")?? {
                Some(text) => classes.extend(cpp(&text)?.into_iter().filter(|class| seen.insert(ui::text(class, "path").to_owned()))),
                None => last = true,
            }
        }
        if last {
            break;
        }
    }
    if classes.is_empty() {
        return Err("WPILib does not publish the C++ index at the moment".into());
    }
    classes.sort_by_cached_key(|class| (ui::text(class, "name").to_lowercase(), ui::text(class, "scope").to_owned()));
    Ok(json!(classes))
}

fn members(class: &Value) -> impl Iterator<Item = (&str, &str)> {
    shared::list(&class["members"]).iter().filter_map(|m| Some((m[0].as_str()?, m[1].as_str()?)))
}

/// Class names first, then classes with a matching member.
fn search<'a>(classes: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return classes.iter().collect();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(usize, usize, &Value)> = classes
        .iter()
        .filter_map(|class| {
            let name = ui::text(class, "name").to_lowercase();
            let scope = ui::text(class, "scope").to_lowercase();
            let rank = if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.contains(&query) {
                2
            } else if words.iter().all(|word| name.contains(word) || scope.contains(word)) {
                3
            } else if members(class).any(|(label, _)| label.to_lowercase().contains(&query)) {
                4
            } else {
                return None;
            };
            Some((rank, name.len(), class))
        })
        .collect();
    found.sort_by_key(|(rank, length, _)| (*rank, *length));
    found.into_iter().map(|(_, _, class)| class).collect()
}

fn overview(class: &Value) -> String {
    let mut text = format!("# {}\n\n{}\n", ui::escape_markdown(ui::text(class, "name")), shared::code(ui::text(class, "scope")));
    if shared::list(&class["members"]).is_empty() {
        return text + "\nThis class lists no members of its own.";
    }
    text.push_str("\n## Members\n\n");
    for (label, _) in members(class) {
        text.push_str(&format!("- {}\n", shared::code(label)));
    }
    shared::excerpt(&text, 6000)
}

fn class_row(view: &mut View, language: Language, class: &Value) -> Value {
    let (name, scope, path) = (ui::text(class, "name"), ui::text(class, "scope"), ui::text(class, "path"));
    let url = format!("{SITE}/{path}");
    let mut ids = vec![view.action("Open in Browser", "open", url.as_str())];
    if !shared::list(&class["members"]).is_empty() {
        ids.push(view.action("Browse Members", "class", path));
    }
    ids.push(shared::copy(view, "Copy Link", &url, "Link copied"));
    ids.push(view.action("Fetch Documentation", "refresh", Value::Null));
    let mut row = shared::row(path, name, "", "Code", ids);
    if language == Language::Java {
        row["children"] = json!([shared::item_detail(&overview(class), vec![])]);
    } else if !scope.is_empty() {
        row["props"]["accessories"] = json!([{"tag": scope}]);
    }
    row
}

fn limited(view: &mut View, rows: Vec<Value>, total: usize, what: &str) -> Value {
    if rows.is_empty() {
        let refresh = view.action("Fetch Documentation", "refresh", Value::Null);
        return ui::empty("List.EmptyView", &format!("No {what} found"), "Try a shorter name.", &[refresh]);
    }
    let title = if total > rows.len() { format!("First {} of {total} {what}", rows.len()) } else { format!("{total} {what}") };
    ui::section(&title, rows)
}

fn render(language: Language, state: &mut Value, stored: &Stored) -> Value {
    let classes = shared::list(&stored.value);
    let mut view = View::default();
    if let Some(class) = classes.iter().find(|class| state["class"].as_str() == Some(ui::text(class, "path"))) {
        let query = ui::text(state, "memberQuery").to_owned();
        let needle = query.to_lowercase();
        let found: Vec<_> = members(class).filter(|(label, _)| label.to_lowercase().contains(&needle)).collect();
        let rows = found.iter().take(3 * SHOWN).enumerate().map(|(index, (label, anchor))| {
            let url = format!("{SITE}/{}#{anchor}", ui::text(class, "path"));
            let ids = vec![
                view.action("Open in Browser", "open", url.as_str()),
                shared::copy(&mut view, "Copy Link", &url, "Link copied"),
                view.action("Back to Classes", "back", Value::Null),
            ];
            shared::row(&format!("member-{index}"), label, "", "CodeBlock", ids)
        });
        let rows: Vec<Value> = rows.collect();
        let body = limited(&mut view, rows, found.len(), "members");
        let name = ui::text(class, "name").to_owned();
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "searchText": query, "navigationTitle": name,
            "searchBarPlaceholder": format!("Search members of {name}"), "backActionId": view.callback("back", Value::Null),
        });
        return shared::finish(view, state, &name, ui::node("List", props, vec![body]));
    }
    state["class"] = Value::Null;
    let query = ui::text(state, "query").to_owned();
    let found = search(classes, &query);
    let rows: Vec<Value> = found.iter().take(SHOWN).map(|class| class_row(&mut view, language, class)).collect();
    let body = limited(&mut view, rows, found.len(), "classes");
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query, "isShowingDetail": language == Language::Java && !found.is_empty(),
        "searchBarPlaceholder": "Search classes",
    });
    let reply = shared::finish(view, state, language.title(), ui::node("List", props, vec![body]));
    match &stored.warning {
        Some(reason) => shared::with_notice(reply, &format!("Showing the saved index. {reason}"), false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, language: Language, action: Option<(String, Value)>, state: &mut Value) -> CoreResult {
    let mut force = false;
    if let Some((verb, data)) = action {
        match verb.as_str() {
            "refresh" => force = true,
            "class" => {
                state["class"] = data;
                state["memberQuery"] = json!("");
            }
            "back" => state["class"] = Value::Null,
            _ => {}
        }
    }
    match shared::cached(ctx, language.store(), WEEK, force, fetch(language)).await {
        Ok(stored) => Ok(render(language, state, &stored)),
        Err(reason) => Ok(shared::failure(state, "The WPILib index could not be loaded", &reason, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_java_index_is_read() {
        let types = r#"typeSearchIndex = [{"l":"All Classes","u":"allclasses-index.html"},{"p":"edu.wpi.first.math","l":"PIDController"},{"p":"a","l":"B.C"}];updateSearchResults();"#;
        let members = r#"memberSearchIndex = [{"p":"edu.wpi.first.math","c":"PIDController","l":"calculate(double)"},{"p":"edu.wpi.first.math","c":"PIDController","l":"set(List<T>)","u":"set(java.util.List)"},{"p":"x","c":"Y","l":"z()"}];updateSearchResults();"#;
        let classes = java(types, members).unwrap();
        assert_eq!(shared::list(&classes).len(), 2);
        assert_eq!(classes[0]["path"], "java/edu/wpi/first/math/PIDController.html");
        assert_eq!(classes[0]["members"], json!([["calculate(double)", "calculate(double)"], ["set(List<T>)", "set(java.util.List)"]]));
        let names = |query: &str| search(shared::list(&classes), query).iter().map(|c| ui::text(c, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names("pid"), ["PIDController"]);
        assert_eq!(names("CALCULATE"), ["PIDController"]);
        assert_eq!(names("math pid"), ["PIDController"]);
        assert!(names("привет 😀").is_empty());
        for bad in ["", "]", "x = [", "<html>", "x = [];"] {
            assert!(java(bad, members).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_cpp_index_is_read() {
        let script = "var searchData=\n[\n  ['pid_0',['PIDController',['../classfrc_1_1_p_i_d.html',1,'frc'],['../b.html',1,'it\\'s']]],\n  ['x_1',['X&lt; int &gt;',['../x.html',1,'']]],\n  ['m_2',['_wpi_proto_M',['../m.html',1,'']]],\n];\n";
        let classes = cpp(script).unwrap();
        assert_eq!(classes.len(), 2);
        assert_eq!(classes[0]["path"], "cpp/classfrc_1_1_p_i_d.html");
        assert_eq!(classes[1]["scope"], "it's");
        for bad in ["", "[", "var searchData=[['a',", "[1,2"] {
            assert!(cpp(bad).is_err(), "{bad}");
        }
        assert!(cpp("var searchData=[1,[],['я',['😀']]];").unwrap().is_empty());
    }
}
