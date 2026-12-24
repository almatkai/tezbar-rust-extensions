//! Time Logger: tracks the time spent on epics and hands it to Google Calendar as an event.
use crate::{clock::Now, kit};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use url::Url;

const STORE: &str = "time-logger";
const EPICS: &str = "epics";
/// Holds at most one entry.
const WORKING: &str = "working";
const MAX_EPICS: usize = 1000;
const MAX_ROWS: usize = 100;
const CALENDAR: &str = "https://www.google.com/calendar/render?action=TEMPLATE";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Epic {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    added_timestamp: i64,
    #[serde(default)]
    last_used_timestamp: i64,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    name: String,
    work_started_timestamp: i64,
}

/// "ABC-1 / Login page" as name and description.
fn split(query: &str) -> (String, String) {
    let (name, description) = query.split_once('/').unwrap_or((query, ""));
    (ui::clean_line(name, 200), ui::clean_line(description, 500))
}

fn matching(mut epics: Vec<Epic>, active: Option<&str>, query: &str, preferences: &Value) -> Vec<Epic> {
    let (name, description) = split(&query.to_lowercase());
    epics.retain(|epic| {
        let about = epic.description.to_lowercase();
        epic.name.to_lowercase().contains(&name)
            || about.contains(&name)
            || (!description.is_empty() && about.contains(&description))
    });
    match ui::text(preferences, "epicSortMethod") {
        "lastUsedTime" => epics.sort_by_key(|epic| std::cmp::Reverse(epic.last_used_timestamp)),
        "nameAsc" => epics.sort_by_key(|epic| epic.name.to_lowercase()),
        "nameDesc" => epics.sort_by_key(|epic| std::cmp::Reverse(epic.name.to_lowercase())),
        _ => epics.sort_by_key(|epic| epic.added_timestamp),
    }
    if preferences["bringActiveEpicToTop"] != false {
        epics.sort_by_key(|epic| Some(epic.name.as_str()) != active);
    }
    epics
}

/// The page on which Google Calendar offers to save the event.
fn event_url(template: &str, title: &str, from: i64, to: i64) -> Result<String, String> {
    let base = if template.trim().is_empty() { CALENDAR } else { template.trim() };
    let mut url = Url::parse(base)
        .ok()
        .filter(|url| url.scheme() == "https" && url.host_str().is_some())
        .ok_or("The template event in the settings is not a web link")?;
    let time = |millis| DateTime::from_timestamp_millis(millis).map(|time| time.format("%Y%m%dT%H%M%SZ").to_string());
    let dates = time(from).zip(time(to)).ok_or("The saved start time is not usable")?;
    url.query_pairs_mut().append_pair("text", title).append_pair("dates", &format!("{}/{}", dates.0, dates.1));
    Ok(url.into())
}

fn list(epics: Vec<Epic>, work: Option<&Work>, preferences: &Value, state: &mut Value) -> Value {
    let query = ui::text(state, "query").trim().to_owned();
    let none = epics.is_empty();
    let epics = matching(epics, work.map(|work| work.name.as_str()), &query, preferences);
    let mut view = View::default();
    let mut general = vec![];
    if !split(&query).0.is_empty() {
        general.push(view.action("Create Epic from Search", "quick", query.as_str()));
    }
    general.push(view.action("Create Epic", "create", Value::Null));
    let zone = Now::read().zone;
    let mut rows = vec![];
    for epic in epics.iter().take(MAX_ROWS) {
        let name = epic.name.as_str();
        let active = work.filter(|work| work.name == name);
        let mut actions = if active.is_some() {
            vec![view.action("Finish Working", "finish", name), view.action("Discard Time", "discard", name)]
        } else {
            vec![view.action("Start Working", "start", name)]
        };
        actions.extend_from_slice(&general);
        actions.push(view.action("Edit Epic", "edit", name));
        if active.is_none() {
            actions.push(view.action("Delete Epic", "delete", name));
        }
        let since = active.and_then(|work| DateTime::from_timestamp_millis(work.work_started_timestamp));
        let since = since.map(|time| format!("Working since {}", time.with_timezone(&zone).format("%H:%M")));
        let mut row = ui::list_item(name, name, &epic.description, since.as_deref(), actions);
        if active.is_some() {
            row["props"]["icon"] = json!("▶️");
        }
        rows.push(row);
    }
    if rows.is_empty() {
        let title = if none { "No epics yet" } else { "No epic matches" };
        rows.push(ui::empty("List.EmptyView", title, "Press Enter to create one.", &general));
    }
    let root = json!({
        "searchBarPlaceholder": "Epic name / description",
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": general,
    });
    view.finish(state, "Log Your Work", ui::node("List", root, rows))
}

fn form(old: Option<&Epic>, name: &str, description: &str, error: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let (title, submit) = match old {
        Some(epic) => ("Edit Epic", view.submit("Save Changes", "save", epic.name.as_str())),
        None => ("Create Epic", view.submit("Create Epic", "save", Value::Null)),
    };
    let error = (!error.is_empty()).then(|| error.to_owned());
    let fields = vec![
        kit::with_error(kit::field("Form.TextField", "name", "Name", name, "ABC-1"), error.as_ref()),
        kit::field("Form.TextField", "description", "Description", description, "Optional"),
    ];
    let root = json!({"actionIds": [submit], "backActionId": view.callback("list", Value::Null)});
    view.finish(state, title, ui::node("Form", root, fields))
}

async fn show(ctx: &ExtensionContext, preferences: &Value, state: &mut Value) -> Value {
    let loaded = async {
        let epics = kit::load::<Epic>(ctx, STORE, EPICS).await?;
        Ok::<_, String>((epics, kit::load::<Work>(ctx, STORE, WORKING).await?))
    };
    match loaded.await {
        Ok((epics, work)) => list(epics, work.first(), preferences, state),
        Err(error) => kit::problem(View::default(), state, "Your epics could not be loaded", &error, false),
    }
}

/// Changes the epics and the running work in one step.
async fn change<F>(ctx: &ExtensionContext, change: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Epic>, &mut Vec<Work>) -> Result<(), String> + Send + 'static,
{
    kit::load::<Epic>(ctx, STORE, EPICS).await?;
    kit::load::<Work>(ctx, STORE, WORKING).await?;
    sdk::update_store(ctx, STORE, move |store| {
        let (mut epics, mut work) = (kit::parse(store, EPICS)?, kit::parse(store, WORKING)?);
        change(&mut epics, &mut work)?;
        store[EPICS] = json!(epics);
        store[WORKING] = json!(work);
        Ok(())
    })
    .await
    .map(|_| ())
}

/// Adds an epic, or changes the one called `old`.
async fn save(ctx: &ExtensionContext, old: Option<String>, name: String, description: String) -> Result<(), String> {
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let now = Now::read().utc.timestamp_millis();
    change(ctx, move |epics, work| {
        let taken = epics.iter().any(|epic| epic.name == name && old.as_ref() != Some(&name));
        if taken {
            return Err("There is already an epic with this name".into());
        }
        let Some(old) = old else {
            if epics.len() >= MAX_EPICS {
                return Err(format!("The list can hold {MAX_EPICS} epics"));
            }
            epics.push(Epic { name, description, added_timestamp: now, ..Epic::default() });
            return Ok(());
        };
        let epic = epics.iter_mut().find(|epic| epic.name == old).ok_or("That epic was already deleted")?;
        (epic.name, epic.description) = (name.clone(), description);
        for work in work.iter_mut().filter(|work| work.name == old) {
            work.name.clone_from(&name);
        }
        Ok(())
    })
    .await
}

async fn start(ctx: &ExtensionContext, name: String) -> Result<bool, String> {
    let work = kit::load::<Work>(ctx, STORE, WORKING).await?;
    if let Some(other) = work.first().filter(|work| work.name != name) {
        let question = format!("Stop working on {}?", ui::clean_line(&other.name, 100));
        if !kit::confirm(ctx, &question, "Its time will not be logged.", "Discard and Start").await? {
            return Ok(false);
        }
    }
    let now = Now::read().utc.timestamp_millis();
    change(ctx, move |epics, work| {
        let epic = epics.iter_mut().find(|epic| epic.name == name).ok_or("That epic was already deleted")?;
        epic.last_used_timestamp = now;
        *work = vec![Work { name, work_started_timestamp: now }];
        Ok(())
    })
    .await?;
    Ok(true)
}

/// Opens the event first: if that fails, the time is still running and nothing is lost.
async fn finish(ctx: &ExtensionContext, preferences: &Value) -> Result<String, String> {
    let work = kit::load::<Work>(ctx, STORE, WORKING).await?;
    let work = work.first().ok_or("No work is running")?;
    let now = Now::read().utc.timestamp_millis();
    let url = event_url(ui::text(preferences, "templateEventUrl"), &work.name, work.work_started_timestamp, now)?;
    ui::open_url(ctx, &url).await?;
    change(ctx, |_, work| {
        work.clear();
        Ok(())
    })
    .await?;
    let minutes = (now - work.work_started_timestamp).max(0) / 60_000;
    Ok(format!("You worked for {minutes} {}", if minutes == 1 { "minute" } else { "minutes" }))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let name = data.as_str().unwrap_or_default().to_owned();
    let preferences = &payload["preferences"];
    let mut text = String::new();
    match verb.as_str() {
        "create" => return Ok(form(None, "", "", "", state)),
        "edit" => {
            let epics = kit::load::<Epic>(ctx, STORE, EPICS).await?;
            let epic = epics.iter().find(|epic| epic.name == name).ok_or("That epic was already deleted")?;
            return Ok(form(Some(epic), &epic.name, &epic.description, "", state));
        }
        "save" => {
            let old = data.as_str().map(str::to_owned);
            let (name, description) = (kit::typed(payload, "name"), kit::typed(payload, "description"));
            text = if old.is_some() { "Epic updated".into() } else { "Epic created".into() };
            if let Err(error) = save(ctx, old.clone(), name.clone(), description.clone()).await {
                let old = old.map(|name| Epic { name, ..Epic::default() });
                return Ok(form(old.as_ref(), &name, &description, &error, state));
            }
        }
        "quick" => {
            let (name, description) = split(&name);
            save(ctx, None, name, description).await?;
            text = "Epic created".into();
        }
        "start" => {
            if !start(ctx, name.clone()).await? {
                return Ok(sdk::unchanged());
            }
            text = format!("Working on {name}");
        }
        "finish" => text = finish(ctx, preferences).await?,
        "discard" => {
            if !kit::confirm(ctx, "Discard this time?", "It will not be logged in Google Calendar.", "Discard").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, |_, work| {
                work.clear();
                Ok(())
            })
            .await?;
            text = "Time discarded".into();
        }
        "delete" => {
            let question = format!("Delete {}?", ui::clean_line(&name, 100));
            if !kit::confirm(ctx, &question, "This cannot be undone.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |epics, _| {
                epics.retain(|epic| epic.name != name);
                Ok(())
            })
            .await?;
            text = "Epic deleted".into();
        }
        _ => {}
    }
    Ok(kit::notice(show(ctx, preferences, state).await, &text, true))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000));
            Ok(show(ctx, &payload["preferences"], state).await)
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_keep_the_template() {
        let from = 1_750_000_000_000;
        let url = event_url("", "Отчёт & план", from, from + 90 * 60_000).unwrap();
        assert!(url.starts_with("https://www.google.com/calendar/render?action=TEMPLATE&text=%D0%9E"), "{url}");
        let query: Vec<(String, String)> = Url::parse(&url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(query[1], ("text".into(), "Отчёт & план".into()));
        assert_eq!(query[2], ("dates".into(), "20250615T150640Z/20250615T163640Z".into()));
        let url = event_url("https://calendar.google.com/calendar/event?tmeid=I", "A", from, from).unwrap();
        assert!(url.starts_with("https://calendar.google.com/calendar/event?tmeid=I&text=A&dates="), "{url}");
        for bad in ["calendar", "javascript:alert(1)", "http://calendar.google.com"] {
            assert!(event_url(bad, "A", from, from).is_err(), "{bad}");
        }
        assert!(event_url("", "A", i64::MAX, from).is_err());
    }

    #[test]
    fn epics_are_found_and_sorted() {
        let epic = |name: &str, description: &str, added_timestamp, last_used_timestamp| Epic {
            name: name.into(),
            description: description.into(),
            added_timestamp,
            last_used_timestamp,
            ..Epic::default()
        };
        let epics = vec![epic("beta", "Login", 2, 0), epic("Альфа", "вход", 1, 9), epic("Gamma", "", 3, 5)];
        let names = |query: &str, sort: &str, active: Option<&str>| -> String {
            let found = matching(epics.clone(), active, query, &json!({"epicSortMethod": sort}));
            found.into_iter().map(|epic| epic.name).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(names("", "addedTime", None), "Альфа beta Gamma");
        assert_eq!(names("", "addedTime", Some("Gamma")), "Gamma Альфа beta");
        assert_eq!(names("", "lastUsedTime", None), "Альфа Gamma beta");
        assert_eq!(names("", "nameDesc", None), "Альфа Gamma beta");
        assert_eq!(names("АЛЬ", "nameAsc", None), "Альфа");
        assert_eq!(names("zzz / login", "nameAsc", None), "beta");
        assert_eq!(names("login", "nameAsc", None), "beta");
    }

    #[test]
    fn a_search_becomes_a_name_and_a_description() {
        assert_eq!(split(" ABC-1 / a / b "), ("ABC-1".into(), "a / b".into()));
        assert_eq!(split("😀"), ("😀".into(), String::new()));
        assert_eq!(split(" / x"), (String::new(), "x".into()));
    }
}
