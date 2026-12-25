//! Groups, artifacts and versions in Google's Maven repository, from the index of wanandroid.com.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const INDEX: &str = "https://wanandroid.com/maven_pom";
const SITE: &str = "https://maven.google.com/web/index.html?";
/// The groups from the last visit, for when the service does not answer.
const STORE: &str = "groups";
const SHORTEST: usize = 4;
const ALL: &str = "";

struct Maven;

async fn ask(url: &str) -> Result<Vec<Value>, Fault> {
    let answer = web::Request::get(url).follow().json().await.map_err(|error| Fault::titled("Could Not Read the Repository", error))?;
    match answer["data"].as_array() {
        Some(data) => Ok(data.clone()),
        None => {
            let said = ui::clean_line(text(&answer, "errorMsg"), 300);
            Err(Fault::titled("Could Not Read the Repository", if said.is_empty() { "The service sent an answer without data".into() } else { said }))
        }
    }
}

/// One row for each version: newest first, the artifacts in alphabetical order.
fn versions(data: &[Value]) -> Vec<Value> {
    let mut artifacts: Vec<(String, &[Value])> = data
        .iter()
        .filter_map(|group| group["artifactMap"].as_object())
        .flatten()
        .map(|(name, versions)| (ui::clean_line(name, 200), array(versions)))
        .collect();
    artifacts.sort_by(|a, b| a.0.cmp(&b.0));
    let mut rows = vec![];
    for (name, versions) in artifacts {
        for version in versions.iter().rev() {
            let part = |key: &str| ui::clean_line(text(version, key), 300);
            let content = match part("content") {
                content if content.is_empty() => format!("{}:{}:{}", part("group"), part("artifact"), part("version")),
                content => content,
            };
            rows.push(json!({
                "name": name, "title": format!("{}:{}:{}", part("group"), part("artifact"), part("version")),
                "content": content, "date": version["date"].as_i64(),
            }));
        }
    }
    rows
}

fn day(milliseconds: &Value) -> String {
    let time = milliseconds.as_i64().and_then(chrono::DateTime::from_timestamp_millis);
    time.map_or_else(String::new, |time| time.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string())
}

fn site(view: &mut View) -> String {
    let id = view.action("Show Maven in Browser", "open", SITE);
    kit::key(view, "g");
    id
}

/// The names in the order of the rows.
fn names(rows: &[Value]) -> Vec<&str> {
    let mut names: Vec<&str> = rows.iter().map(|row| text(row, "name")).collect();
    names.dedup();
    names
}

fn artifacts_page(screen: &Value, view: &mut View) -> Page {
    let search = screen["kind"] == "search";
    let query = text(screen, "query").trim();
    let short = search && query.chars().count() < SHORTEST;
    let rows = if short { &[] } else { array(&screen["rows"]) };
    let all = names(rows);
    let filter = Some(text(screen, "filter")).filter(|name| all.contains(name)).unwrap_or(ALL);
    // The service has searched already; inside a group the rows are searched here.
    let words = if search { String::new() } else { query.to_lowercase() };
    let fits = |row: &&Value| {
        let title = text(row, "title").to_lowercase();
        (filter == ALL || text(row, "name") == filter) && words.split_whitespace().all(|word| title.contains(word))
    };
    let found: Vec<&Value> = rows.iter().filter(fits).collect();
    let more = found.len() > kit::shown(screen);
    let mut children: Vec<Value> = vec![];
    let mut open = None;
    for (index, row) in found.iter().take(kit::shown(screen)).enumerate() {
        let (name, title, content) = (text(row, "name"), text(row, "title"), text(row, "content"));
        let mut actions = vec![kit::copy(view, "Copy to Clipboard", content, "Copied"), view.action("Paste", "paste", content)];
        actions.push(site(view));
        let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let row = Row { id: &format!("{index}-{content}"), title, icon: kit::glyph(&initial, "green"), accessories: vec![kit::note(day(&row["date"]))], actions, ..Row::default() }.build();
        if open != Some(name) {
            children.push(ui::section(name, vec![]));
            open = Some(name);
        }
        if let Some(rows) = children.last_mut().and_then(|section| section["children"].as_array_mut()) {
            rows.push(row);
        }
    }
    if children.is_empty() {
        let (title, message) = if short {
            ("Google Maven Repository", if query.is_empty() { "Type the name of an artifact." } else { "Type at least 4 characters." })
        } else {
            ("No Artifacts", "Nothing in the repository fits.")
        };
        let actions = [site(view), kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", title, message, &actions));
    }
    let mut options = vec![(ALL.to_owned(), format!("Artifacts ({})", all.len()))];
    options.extend(all.iter().take(500).map(|name| ((*name).to_owned(), (*name).to_owned())));
    let mut props = kit::local(if search { "Search artifacts, like \"androidx.viewpager2\"" } else { "Filter these artifacts" }, more);
    if search {
        props["searchText"] = json!(text(screen, "query"));
    }
    if !all.is_empty() {
        props["searchBarAccessory"] = kit::choice(view, "Artifact", "filter", filter, false, &options);
    }
    Page::new(if search { "Google Maven Repository" } else { text(screen, "group") }, kit::list(children, props))
}

impl App for Maven {
    fn home(&self, payload: &Value) -> Value {
        // `handle` adds the command, because only it knows that.
        if payload["command"] == "search-google-maven-repository" {
            return json!({"kind": "search", "server": true, "query": text(&payload["argumentValues"], "repository").trim()});
        }
        json!({"kind": "groups", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "groups" {
            screen["old"] = json!(false);
            let fresh = ask(&format!("{INDEX}/package/json")).await;
            screen["rows"] = match fresh {
                Ok(groups) => {
                    let groups: Vec<Value> = groups.iter().filter_map(Value::as_str).map(|name| json!(ui::clean_line(name, 200))).collect();
                    let keep = groups.clone();
                    // Without the copy only the next visit without a network has less to show.
                    let _ = kit::change(ctx, STORE, move |rows| {
                        *rows = keep;
                        Ok(())
                    })
                    .await;
                    groups.into()
                }
                Err(fault) => {
                    let known = kit::saved(ctx, STORE).await.unwrap_or_default();
                    if known.is_empty() {
                        return Err(fault);
                    }
                    screen["old"] = json!(true);
                    known.into()
                }
            };
            return Ok(());
        }
        let search = screen["kind"] == "search";
        let words = if search { text(screen, "query").trim() } else { text(screen, "group") }.to_owned();
        screen["rows"] = json!([]);
        if !search || words.chars().count() >= SHORTEST {
            screen["rows"] = versions(&ask(&format!("{INDEX}/search/json?k={}", sdk::encode_component(&words))).await?).into();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] != "groups" {
            return artifacts_page(screen, view);
        }
        let (found, more) = kit::matching(screen, |name| name.as_str().unwrap_or_default().to_owned());
        let mut rows = vec![];
        for (index, name) in found.into_iter().filter_map(Value::as_str).enumerate() {
            let show = view.action("Show Artifact Info", "push", json!({"kind": "group", "local": true, "group": name}));
            let actions = vec![show, kit::copy(view, "Copy Group Name", name, "Copied"), site(view), kit::refresh(view)];
            rows.push(Row { id: &format!("{index}-{name}"), title: name, icon: kit::glyph("▱", "green"), actions, ..Row::default() }.build());
        }
        let actions = [site(view), kit::refresh(view)];
        let mut rows = kit::rows_or(rows, "No Groups", "No group has this name.", &actions);
        if screen["old"] == true {
            rows = vec![ui::section("From the last visit, because the service does not answer", rows)];
        }
        Page::new("Google Maven Repository", kit::list(rows, kit::local("Search groups", more)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut payload = payload.clone();
    if let Some(fields) = payload.as_object_mut() {
        fields.insert("command".into(), command.into());
    }
    kit::serve(&Maven, ctx, op, &payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_newest_first_and_artifacts_sorted() {
        let entry = |artifact: &str, version: &str, date: Value| {
            json!({"group": "androidx.a", "artifact": artifact, "version": version, "content": format!("androidx.a:{artifact}:{version}"), "date": date})
        };
        let data = [
            json!({"groupName": "androidx.a", "artifactMap": {"b": [entry("b", "1.0", json!(null)), entry("b", "2.0", json!(1_600_000_000_000i64))], "a": [entry("a", "1.0", json!("odd"))]}}),
            json!({"artifactMap": null}),
            json!(null),
            json!({"artifactMap": {"c": "odd"}}),
        ];
        let rows = versions(&data);
        assert_eq!(rows.iter().map(|row| text(row, "title")).collect::<Vec<_>>(), ["androidx.a:a:1.0", "androidx.a:b:2.0", "androidx.a:b:1.0"]);
        assert_eq!((names(&rows), day(&rows[1]["date"]), day(&rows[2]["date"])), (vec!["a", "b"], "Sep 13, 2020".into(), String::new()));
        assert_eq!(day(&json!(i64::MAX)), "");
    }
}
