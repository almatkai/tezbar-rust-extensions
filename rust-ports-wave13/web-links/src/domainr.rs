//! Fastly Domain Search: name suggestions with the availability of each one.
use crate::shared::{self, list, ACTION, RUN, SEARCH};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;
use url::Url;

const API: &str = "https://api.fastly.com/domain-management/v1/tools";
const PRODUCT: &str = "https://manage.fastly.com/products/domain-research";
const TITLE: &str = "Domain Search";
const MAX_RESULTS: usize = 40;
const PARALLEL: usize = 8;
const FILTERS: [(&str, &str); 4] =
    [("all", "All"), ("available", "Available"), ("maybe", "Maybe"), ("unavailable", "Unavailable")];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(key) = shared::api_key(payload, "rapidApiKey") else {
        return if op == ACTION {
            shared::open_settings(ctx).await
        } else {
            let text = "Add your Fastly API token in the extension settings. Create one with read-only access \
                        at manage.fastly.com, and turn on the Domain Research API there.";
            Ok(shared::setup(state, TITLE, text))
        };
    };
    match op {
        RUN => {
            let saved = sdk::read_store(ctx, "settings").await.unwrap_or_default();
            let filter = FILTERS.iter().map(|f| f.0).find(|f| saved["filter"] == *f).unwrap_or("all");
            *state = json!({"filter": filter, "query": ui::text(payload, "searchText").trim(), "results": [], "known": {}});
            look_up(&key, state).await;
            Ok(render(state))
        }
        SEARCH => {
            state["query"] = json!(ui::text(payload, "searchText").trim());
            tokio::time::sleep(Duration::from_millis(300)).await;
            look_up(&key, state).await;
            Ok(render(state))
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) => {
                let text = data.as_str().unwrap_or_default();
                match verb.as_str() {
                    "open" => ui::open_url(ctx, text).await,
                    "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
                    "paste" => shared::paste(ctx, text).await.map(|_| sdk::unchanged()),
                    "settings" => shared::open_settings(ctx).await,
                    "filter" => {
                        let picked = ui::text(&payload["formValues"], "value");
                        if let Some((value, _)) = FILTERS.iter().find(|f| f.0 == picked) {
                            state["filter"] = json!(value);
                            let store = move |data: &mut Value| {
                                data["filter"] = json!(value);
                                Ok(())
                            };
                            sdk::update_store(ctx, "settings", store).await?;
                        }
                        Ok(render(state))
                    }
                    _ => {
                        state["known"] = json!({});
                        look_up(&key, state).await;
                        Ok(render(state))
                    }
                }
            }
            None => Ok(render(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

async fn call(key: &str, path: &str, query: &[(&str, &str)]) -> Result<Value, (u16, String)> {
    let mut url = Url::parse(&format!("{API}/{path}")).map_err(|_| (0, "Invalid address".to_owned()))?;
    url.query_pairs_mut().extend_pairs(query);
    let reply = web::Request::get(url).header("Fastly-Key", key).send().await.map_err(|e| (0, e))?;
    let status = reply.status;
    reply.success().and_then(|r| r.json()).map_err(|e| (status, e))
}

async fn look_up(key: &str, state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    state["error"] = Value::Null;
    state["results"] = json!([]);
    if query.is_empty() {
        return;
    }
    match search(key, &query, &mut state["known"]).await {
        Ok(rows) => state["results"] = json!(rows),
        Err((status, reason)) => state["error"] = json!({"status": status, "reason": reason}),
    }
}

/// Suggestions, each with its status. Every status is a paid request, so known ones are kept.
async fn search(key: &str, query: &str, known: &mut Value) -> Result<Vec<Value>, (u16, String)> {
    let reply = call(key, "suggest", &[("query", query)]).await?;
    let found = reply["results"].as_array().ok_or((0, "Fastly sent an unexpected answer".to_owned()))?;
    let mut domains: Vec<String> = Vec::new();
    for domain in found.iter().filter_map(|r| r["domain"].as_str()) {
        if !domain.is_empty() && domain.len() <= 253 && !domains.iter().any(|d| d == domain) {
            domains.push(domain.to_owned());
        }
    }
    domains.truncate(MAX_RESULTS);
    let missing: Vec<String> = domains.iter().filter(|d| !known[d.as_str()].is_string()).cloned().collect();
    let mut failure = None;
    for group in missing.chunks(PARALLEL) {
        let mut tasks = JoinSet::new();
        for domain in group {
            let (key, domain) = (key.to_owned(), domain.clone());
            tasks.spawn(async move {
                let reply = call(&key, "status", &[("domain", &domain), ("scope", "estimate")]).await;
                (domain, reply)
            });
        }
        while let Some(done) = tasks.join_next().await {
            match done {
                Ok((domain, Ok(reply))) if reply["status"].is_string() => known[domain] = reply["status"].clone(),
                Ok((_, Err(error))) => failure = Some(error),
                _ => {}
            }
        }
        if failure.is_some() {
            break;
        }
    }
    // Some answers are better than none, but a screen without any must say why.
    match failure {
        Some(error) if !domains.iter().any(|d| known[d.as_str()].is_string()) => Err(error),
        _ => Ok(domains.iter().map(|d| json!({"domain": d, "status": known[d.as_str()]})).collect()),
    }
}

/// The group and the wording for a status line such as `marketed undelegated`.
///
/// Fastly puts the strongest word last. An offer for sale is more useful to a buyer, so it wins.
fn describe(status: &str) -> (&'static str, &'static str) {
    let words: Vec<&str> = status.split_whitespace().collect();
    let sale = words.iter().find(|w| matches!(**w, "marketed" | "priced" | "transferable"));
    match *sale.or(words.last()).unwrap_or(&"") {
        "undelegated" => ("available", "Not registered"),
        "inactive" => ("available", "Free to register"),
        "pending" => ("available", "Zone not open yet"),
        "priced" => ("available", "Has a set price"),
        "premium" => ("available", "Premium name"),
        "parked" => ("maybe", "Parked"),
        "marketed" => ("maybe", "Offered for sale"),
        "transferable" => ("maybe", "Can be bought and transferred"),
        "expiring" => ("maybe", "About to expire"),
        "deleting" => ("maybe", "About to be deleted"),
        "active" | "claimed" => ("unavailable", "Registered"),
        "reserved" => ("unavailable", "Held by the registry"),
        "disallowed" => ("unavailable", "Not permitted"),
        "dpml" => ("unavailable", "Blocked for a trademark"),
        "invalid" => ("unavailable", "Not a valid name"),
        "suffix" | "tld" | "zone" => ("unavailable", "A domain ending, not a name"),
        "" => ("unchecked", "Could not be checked"),
        _ => ("unavailable", "Status unknown"),
    }
}

fn render(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let filter = ui::text(state, "filter").to_owned();
    let query = ui::text(state, "query").to_owned();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut common = vec![refresh];
    let mut groups: Vec<(&str, &str, Vec<Value>)> = vec![
        ("available", "Available", vec![]),
        ("maybe", "Maybe", vec![]),
        ("unavailable", "Unavailable", vec![]),
        ("unchecked", "Not Checked", vec![]),
    ];
    for row in list(&state["results"]) {
        let domain = ui::text(row, "domain");
        let (group, note) = describe(ui::text(row, "status"));
        if filter != "all" && filter != group {
            continue;
        }
        let site = format!("https://{domain}");
        let mut ids = vec![];
        if matches!(group, "available" | "maybe") {
            ids.push(view.action("Register", "open", format!("https://domainr.com/{domain}")));
        }
        ids.push(view.action("Open in Browser", "open", site.as_str()));
        ids.push(view.action("Copy Domain", "copy", domain));
        ids.push(view.action("Copy URL", "copy", site));
        ids.push(view.action("Paste Domain", "paste", domain));
        if let Some(target) = groups.iter_mut().find(|g| g.0 == group) {
            target.2.push(ui::list_item(domain, domain, note, None, ids));
        }
    }
    let mut children: Vec<Value> =
        groups.into_iter().filter(|g| !g.2.is_empty()).map(|g| ui::section(g.1, g.2)).collect();
    if children.is_empty() {
        let error = &state["error"];
        let (title, note) = match error["status"].as_u64() {
            Some(401 | 403) => {
                common.push(view.action("Open Settings", "settings", Value::Null));
                ("Fastly rejected the API token", "Check the token in the extension settings")
            }
            Some(404) => {
                common.push(view.action("Open Fastly", "open", PRODUCT));
                common.push(view.action("Open Settings", "settings", Value::Null));
                ("The Domain Research API is off", "Turn it on for your account at manage.fastly.com, then refresh")
            }
            Some(_) => ("Could not search for domains", ui::text(error, "reason")),
            None if query.is_empty() => ("Type a name or a word", "Short names without hyphens are the easiest to remember"),
            None if filter != "all" && !list(&state["results"]).is_empty() => {
                ("Nothing matches this filter", "Choose All to see every suggestion")
            }
            None => ("No domains found", "Try another word"),
        };
        children.push(ui::empty("List.EmptyView", title, note, &common));
    }
    children.insert(0, view.dropdown("Availability", &filter, "filter", FILTERS.into_iter()));
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search for a domain name", "searchText": query, "actionIds": common,
            "__hasServerSearch": true, "filtering": false,
        }),
        children,
    );
    shared::finish(view, state, TITLE, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_win_over_the_last_word() {
        assert_eq!(describe("marketed undelegated").0, "maybe");
        assert_eq!(describe("undelegated inactive").0, "available");
        assert_eq!(describe("unknown active").0, "unavailable");
        assert_eq!(describe("priced active").0, "available");
        assert_eq!(describe("brand-new-word").1, "Status unknown");
        assert_eq!(describe("").0, "unchecked");
    }

    #[test]
    fn a_filter_hides_the_other_groups() {
        let mut state = json!({"filter": "maybe", "query": "a", "results": [
            {"domain": "a.com", "status": "active"}, {"domain": "a.net", "status": "parked"},
        ]});
        let text = render(&mut state).to_string();
        assert!(text.contains("a.net") && !text.contains("a.com"), "{text}");
        state["filter"] = json!("available");
        assert!(render(&mut state).to_string().contains("Nothing matches this filter"));
    }
}
