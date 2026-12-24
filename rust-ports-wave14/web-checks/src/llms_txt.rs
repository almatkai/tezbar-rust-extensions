//! LLMs Txt: websites with an llms.txt file, from the public llms-txt-hub list, and a history.
use chrono::{Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

use crate::shared::{self, list, Message, Step};

const SOURCE: &str = "https://raw.githubusercontent.com/thedaviddias/llms-txt-hub/refs/heads/main/data/websites.json";
const HUB: &str = "https://github.com/thedaviddias/llms-txt-hub";
const SITES: &str = "sites";
const HISTORY: &str = "history";
const TITLE: &str = "Search llms.txt";
const HOUR: i64 = 3_600_000;
const CATEGORIES: [(&str, &str, &str); 7] = [
    ("ai-ml", "AI & Machine Learning", "🤖"),
    ("data-analytics", "Data & Analytics", "📊"),
    ("developer-tools", "Developer Tools", "💻"),
    ("infrastructure-cloud", "Infrastructure & Cloud", "🏢"),
    ("integration-automation", "Integration & Automation", "⚡"),
    ("security-identity", "Security & Identity", "🔒"),
    ("other", "Other", "🔍"),
];

/// Name and mark of a category; a new one of the list is shown under its own name.
fn category(id: &str) -> (String, &'static str) {
    match CATEGORIES.iter().find(|(known, ..)| *known == id) {
        Some((_, name, mark)) => ((*name).to_owned(), mark),
        None => (ui::clean_line(&id.replace('-', " "), 40), "🔍"),
    }
}

/// A whole number from a text preference.
fn whole(payload: &Value, key: &str, default: i64) -> i64 {
    let raw = &payload["preferences"][key];
    let number = raw.as_i64().or_else(|| raw.as_str()?.trim().parse().ok());
    number.filter(|n| (0..=100_000).contains(n)).unwrap_or(default)
}

fn bare(domain: &str) -> &str {
    domain.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/')
}

/// The fields of one entry, or nothing when it cannot be used.
fn website(raw: &Value) -> Option<Value> {
    let name = shared::plain(&raw["name"]);
    let link = |key: &str| web::safe_link(raw[key].as_str()?);
    let (domain, rules) = (link("domain")?, link("llmsTxtUrl")?);
    if name.is_empty() {
        return None;
    }
    Some(json!({
        "name": name,
        "domain": domain,
        "about": shared::plain(&raw["description"]),
        "llms": rules,
        "full": link("llmsFullTxtUrl"),
        "category": ui::clean_line(ui::text(raw, "category"), 60),
    }))
}

async fn download() -> Result<Value, String> {
    let request = web::Request::get(SOURCE).limit(12 * 1024 * 1024).timeout(18);
    let data = shared::accepted("GitHub", request.send().await?)?.json()?;
    let sites: Vec<Value> = list(&data).iter().filter_map(website).take(20_000).collect();
    if sites.is_empty() { Err("The list of websites has changed its format".into()) } else { Ok(json!(sites)) }
}

/// The list of websites, and since when it is out of date because it could not be loaded.
async fn sites(ctx: &ExtensionContext, hours: i64, fresh: bool) -> Result<(Value, Option<(i64, String)>), String> {
    let mut saved = sdk::read_store(ctx, SITES).await.unwrap_or_default();
    let (now, at) = (Utc::now().timestamp_millis(), saved["at"].as_i64().unwrap_or_default());
    let known = !list(&saved["sites"]).is_empty();
    if known && !fresh && at <= now && now - at < hours.max(1) * HOUR {
        return Ok((saved["sites"].take(), None));
    }
    match download().await {
        Ok(sites) => {
            let copy = sites.clone();
            // Without the copy on disk the list is only loaded again next time.
            let _ = sdk::update_store(ctx, SITES, move |store| {
                *store = json!({"at": now, "sites": copy});
                Ok(())
            })
            .await;
            Ok((sites, None))
        }
        Err(reason) if known => Ok((saved["sites"].take(), Some((at, reason)))),
        Err(reason) => Err(reason),
    }
}

fn moment(at: i64) -> String {
    Local.timestamp_millis_opt(at).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// The actions on the two files, with the preferred one first. Without a full file the
/// preference falls back to the short one.
fn order(preferred: &str, full: bool) -> Vec<(&'static str, &'static str)> {
    let mut all = vec![("copy_llms", "Copy llms.txt URL"), ("view_llms", "View llms.txt")];
    if full {
        all.extend([("view_llms_full", "View llms-full.txt"), ("copy_llms_full", "Copy llms-full.txt URL")]);
    }
    let wanted = if full { preferred } else { preferred.trim_end_matches("_full") };
    all.sort_by_key(|(verb, _)| *verb != wanted);
    all
}

async fn search(ctx: &ExtensionContext, state: &mut Value, payload: &Value, fresh: bool) -> Value {
    let screen = shared::top(state);
    let (sites, old) = match sites(ctx, whole(payload, "cacheDuration", 24), fresh).await {
        Ok(found) => found,
        Err(reason) => {
            return shared::failed(state, TITLE, "Could not load the websites", &reason, Some(("Open llms-txt-hub", HUB)));
        }
    };
    let prefs = &payload["preferences"];
    let described = prefs["showDescriptions"].as_bool().unwrap_or(true);
    let preferred = prefs["primaryAction"].as_str().unwrap_or("copy_llms");
    let chosen = ui::text(&screen, "category");
    let sites = list(&sites);
    let found: Vec<&Value> = sites
        .iter()
        .filter(|site| chosen == "all" || ui::text(site, "category") == chosen)
        .filter(|site| shared::matches(shared::query(&screen), ["name", "domain", "about"].map(|key| ui::text(site, key))))
        .collect();
    let mut view = ui::View::default();
    let choose = view.callback("category", Value::Null);
    let mut options = vec![("all".to_owned(), format!("All Categories ({})", sites.len()))];
    options.extend(CATEGORIES.iter().map(|(id, name, _)| {
        let number = sites.iter().filter(|site| ui::text(site, "category") == *id).count();
        ((*id).to_owned(), format!("{name} ({number})"))
    }));
    let refresh = [view.action("Refresh", "refresh", Value::Null)];
    let limit = shared::pages(&screen) * shared::PAGE;
    let rows: Vec<Value> = found
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, site)| {
            let host = bare(ui::text(site, "domain"));
            let mut actions: Vec<String> = order(preferred, site["full"].is_string())
                .into_iter()
                .map(|(verb, title)| {
                    let entry = json!({"name": site["name"], "domain": site["domain"], "llms": site["llms"], "full": site["full"]});
                    view.action(title, "use", json!({"action": verb, "site": entry}))
                })
                .collect();
            actions.push(view.action("Visit Website", "open", ui::text(site, "domain")));
            actions.push(view.action("Copy Domain", "copy", host));
            let (group, mark) = category(ui::text(site, "category"));
            let about = if described { shared::short(ui::text(site, "about"), 55) } else { host.to_owned() };
            let facts = [if described { shared::short(host, 40) } else { String::new() }, group];
            shared::row(&format!("site-{index}"), ui::text(site, "name"), &about, mark, &facts, &actions)
        })
        .collect();
    let children = match (&old, rows.is_empty()) {
        (_, true) => vec![ui::empty("List.EmptyView", "No websites found", "Try another word or category.", &refresh)],
        (Some((at, _)), _) => {
            vec![ui::section(&format!("Saved list of {}. The new one could not be loaded.", moment(*at)), rows)]
        }
        _ => rows,
    };
    let props = json!({
        "searchBarPlaceholder": "Search websites with llms.txt",
        "searchBarAccessory": shared::dropdown(&choose, "Category", chosen, &options),
        "actionIds": refresh,
        "pagination": {"hasMore": found.len() > limit},
    });
    shared::finish(state, view, TITLE, ui::node("List", props, children))
}

// ---- History ----

fn recent(entries: &Value, days: i64, now: i64) -> Vec<Value> {
    list(entries)
        .iter()
        .filter(|entry| days == 0 || entry["at"].as_i64().is_some_and(|at| at >= now - days * 24 * HOUR))
        .cloned()
        .collect()
}

async fn note(ctx: &ExtensionContext, payload: &Value, action: &str, site: &Value) -> Result<(), String> {
    let (size, days) = (whole(payload, "historySize", 50), whole(payload, "historyRetention", 30));
    let (action, site) = (action.to_owned(), site.clone());
    let done = sdk::update_store(ctx, HISTORY, move |store| {
        let now = Utc::now().timestamp_millis();
        let mut entries = recent(&store["entries"], days, now);
        // The time identifies an entry, so two of them may not share one.
        let latest = entries.first().and_then(|entry| entry["at"].as_i64()).unwrap_or_default();
        entries.insert(0, json!({"at": now.max(latest + 1), "action": action, "site": site}));
        entries.truncate(size.min(1000) as usize);
        store["entries"] = json!(entries);
        Ok(())
    });
    done.await.map(|_| ()).map_err(|_| "Done, but the history could not be saved".into())
}

/// Opens or copies the address and remembers it in the history.
async fn apply(ctx: &ExtensionContext, payload: &Value, action: &str, site: &Value) -> CoreResult {
    let short = ui::text(site, "llms");
    let (url, file) = match site["full"].as_str().filter(|_| action.ends_with("_full")) {
        Some(full) => (full, "llms-full.txt"),
        None => (short, "llms.txt"),
    };
    let reply = if action.starts_with("copy") {
        ui::copy_text(ctx, url, &format!("Copied {file} URL")).await?
    } else {
        ui::open_url(ctx, url).await?
    };
    note(ctx, payload, action, site).await?;
    Ok(reply)
}

async fn history(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> Value {
    const TITLE: &str = "llms.txt History";
    let screen = shared::top(state);
    let store = match sdk::read_store(ctx, HISTORY).await {
        Ok(store) => store,
        Err(_) => return shared::failed(state, TITLE, "Could not open the history", "The history file could not be read", None),
    };
    let entries = recent(&store["entries"], whole(payload, "historyRetention", 30), Utc::now().timestamp_millis());
    let mut view = ui::View::default();
    let rows: Vec<Value> = entries
        .iter()
        .filter_map(|entry| {
            let site = &entry["site"];
            let (name, at) = (ui::text(site, "name"), entry["at"].as_i64()?);
            let (mark, text) = match ui::text(entry, "action") {
                "view_llms" => ("👁️", "Viewed llms.txt"),
                "view_llms_full" => ("👁️", "Viewed llms-full.txt"),
                "copy_llms" => ("📋", "Copied llms.txt URL"),
                "copy_llms_full" => ("📋", "Copied llms-full.txt URL"),
                _ => return None,
            };
            if !shared::matches(shared::query(&screen), [name, text, ui::text(site, "domain")]) {
                return None;
            }
            let actions = [
                view.action("Repeat Action", "use", json!({"action": entry["action"], "site": site})),
                view.action("Visit Website", "open", ui::text(site, "domain")),
                view.action("Remove from History", "remove", at),
            ];
            Some(shared::row(&format!("entry-{at}"), name, text, mark, &[moment(at)], &actions))
        })
        .take(1000)
        .collect();
    if rows.is_empty() {
        let message = if entries.is_empty() {
            Message { heading: "No history yet", text: "Websites whose llms.txt you open or copy appear here." }
        } else {
            Message { heading: "Nothing found", text: "Try another word." }
        };
        return shared::notice(state, view, TITLE, message, &[]);
    }
    let limit = shared::pages(&screen) * shared::PAGE;
    let more = rows.len() > limit;
    let rows = rows.into_iter().take(limit).collect();
    let props = json!({"searchBarPlaceholder": "Search history", "pagination": {"hasMore": more}});
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let past = command == "view-history";
    let start = payload["preferences"]["defaultCategory"].as_str().unwrap_or("all");
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "category": start})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => match verb.as_str() {
            "use" => {
                let reply = apply(ctx, payload, ui::text(&data, "action"), &data["site"]).await?;
                if !past {
                    return Ok(reply);
                }
                let mut view = history(ctx, state, payload).await;
                if reply["effects"].is_array() {
                    view["effects"] = reply["effects"].clone();
                }
                return Ok(view);
            }
            "category" => {
                let wanted = ui::bounded(ui::text(&payload["formValues"], "value"), 60);
                shared::change_top(state, &json!({"category": wanted, "pages": 1}));
                false
            }
            _ => {
                if !shared::confirm(ctx, "Remove this entry?", "It is removed from the history.", "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                let done = sdk::update_store(ctx, HISTORY, move |store| {
                    if let Some(entries) = store["entries"].as_array_mut() {
                        entries.retain(|entry| entry["at"] != data);
                    }
                    Ok(())
                });
                done.await.map_err(|_| "The entry could not be removed")?;
                return shared::with_notice(history(ctx, state, payload).await, "Removed from the history", true);
            }
        },
    };
    Ok(if past { history(ctx, state, payload).await } else { search(ctx, state, payload, fresh).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preferred_action_comes_first_and_falls_back() {
        let first = |preferred: &str, full: bool| order(preferred, full)[0].0;
        assert_eq!(first("copy_llms", true), "copy_llms");
        assert_eq!(first("view_llms", true), "view_llms");
        assert_eq!(first("view_llms_full", true), "view_llms_full");
        assert_eq!(first("view_llms_full", false), "view_llms");
        assert_eq!(first("copy_llms_full", false), "copy_llms");
        assert_eq!((order("x", true).len(), order("x", false).len()), (4, 2));
    }

    #[test]
    fn unusable_entries_are_skipped() {
        let good = json!({"name": "Док", "domain": "https://a.b", "llmsTxtUrl": "https://a.b/llms.txt", "category": "ai-ml"});
        assert_eq!(website(&good).unwrap()["full"], Value::Null);
        for (key, value) in [("name", json!(" ")), ("domain", json!("a.b")), ("llmsTxtUrl", json!("javascript:x")), ("domain", json!(1))] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(website(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn old_entries_leave_the_history() {
        let day = 24 * HOUR;
        let entries = json!([{"at": 10 * day}, {"at": 8 * day}, {"at": "x"}]);
        assert_eq!(recent(&entries, 1, 10 * day).len(), 1);
        assert_eq!(recent(&entries, 2, 10 * day).len(), 2);
        assert_eq!(recent(&entries, 0, 10 * day).len(), 3);
        assert_eq!(recent(&json!("x"), 2, day).len(), 0);
    }

    #[test]
    fn number_preferences_need_a_number() {
        let get = |value: Value| whole(&json!({"preferences": {"historySize": value}}), "historySize", 50);
        assert_eq!([json!("20"), json!(" 7 "), json!(0), json!("0")].map(get), [20, 7, 0, 0]);
        assert_eq!([json!(""), json!("many"), json!("-3"), json!(null), json!("9999999999")].map(get), [50; 5]);
    }

    #[test]
    fn categories_and_domains_read_well() {
        assert_eq!(category("ai-ml").0, "AI & Machine Learning");
        assert_eq!(category("new-group").0, "new group");
        assert_eq!((bare("https://a.b/"), bare("http://a.b/c")), ("a.b", "a.b/c"));
    }
}
