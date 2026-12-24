//! IsDown: the current state of online services, as isdown.app sees it.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://isdown.app";

/// A search needs two characters; before that the popular services are shown.
fn is_search(query: &str) -> bool {
    query.chars().count() >= 2
}

fn status(code: &str) -> (&'static str, &'static str) {
    match code {
        "ok" => ("Operational", "green"),
        "minor" => ("Minor outage", "orange"),
        "major" => ("Major outage", "red"),
        "maintenance" => ("Maintenance", "blue"),
        _ => ("Unknown", "gray"),
    }
}

/// The service sends the path of its page.
fn page(path: &str) -> String {
    if path.starts_with('/') { format!("{SITE}{path}") } else { SITE.into() }
}

async fn load(state: &mut Value) {
    let query = ui::text(state, "query");
    let url = match is_search(query) {
        true => format!("{SITE}/api/public/v1/search.json?q={}", sdk::encode_form_query(query)),
        false => format!("{SITE}/api/public/v1/search/popular.json"),
    };
    state["result"] = match web::Request::get(url).json().await {
        Ok(reply) if reply["data"].is_array() => reply,
        Ok(_) => json!({"error": "IsDown sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let result = &state["result"];
    let services = list(&result["data"]);
    let child = if let Some(error) = result["error"].as_str() {
        shared::failure(&mut view, "Could not load the services", error, SITE, false)
    } else if services.is_empty() {
        ui::empty("List.EmptyView", "No service found", "Try another name.", &[])
    } else {
        let rows = services.iter().take(shared::PAGE).enumerate().map(|(index, service)| {
            let (label, colour) = status(ui::text(service, "status"));
            let link = page(ui::text(service, "url"));
            let actions = vec![
                view.action("Open Status Page", "open", link.as_str()),
                view.action("Copy Link", "copy", link.as_str()),
                view.action("Refresh", "refresh", Value::Null),
            ];
            let mut row = ui::list_item(&index.to_string(), ui::text(service, "name"), "", Some(label), actions);
            row["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
            row
        });
        ui::section(if is_search(&query) { "Search results" } else { "Popular services" }, rows.collect())
    };
    let root = shared::search_list(&query, "Search services and cloud providers", vec![child]);
    shared::finish(view, state, "Service Status", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"query": ""});
            load(state).await;
        }
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            shared::pause().await;
            load(state).await;
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                load(state).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_start_with_two_characters() {
        for (query, expected) in [("", false), ("a", false), ("ж", false), ("aw", true), ("жи", true)] {
            assert_eq!(is_search(query), expected, "{query}");
        }
    }

    #[test]
    fn links_stay_on_the_site() {
        assert_eq!(page("/status/aws"), "https://isdown.app/status/aws");
        for bad in ["", "https://example.com", "javascript:x", ".evil.com"] {
            assert_eq!(page(bad), SITE);
        }
        assert_eq!(status("new").0, "Unknown");
    }
}
