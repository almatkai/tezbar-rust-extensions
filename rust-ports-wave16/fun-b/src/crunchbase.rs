//! Crunchbase: company search through Crunchbase's own API, with the user's key.
//!
//! The original searched a private copy of the data on a Meilisearch server that was shut down.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.crunchbase.com/v4/data";
const SITE: &str = "https://www.crunchbase.com";
const TITLE: &str = "Crunchbase";
const FIELDS: &str = "identifier,short_description,website_url,facebook,twitter,linkedin,location_identifiers,facet_ids,image_url";

async fn api(url: &str, key: &str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(url, shared::age(fresh), async {
        let reply = web::Request::get(url).header("X-cb-user-key", key).header("Accept", "application/json").send().await?;
        match reply.status {
            401 | 403 => Err("Crunchbase refused the API key. Check it in the extension settings.".into()),
            _ => reply.success()?.json(),
        }
    })
    .await
}

/// A permalink such as "openai" or "7-eleven"; nothing for text that could change the address.
fn permalink(company: &Value) -> Option<String> {
    let link = company["identifier"]["permalink"].as_str().or_else(|| company["identifier"]["uuid"].as_str())?;
    (!link.is_empty() && link.len() <= 255 && link.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then(|| link.to_owned())
}

/// A link is a text or an object with a `value`.
fn target(value: &Value) -> Option<String> {
    web::safe_link(value.as_str().or_else(|| value["value"].as_str())?)
}

fn readable(facets: &Value) -> String {
    let words: Vec<String> = shared::list(facets).iter().take(10).map(shared::show).map(|facet| facet.replace('_', " ")).collect();
    words.join(", ")
}

fn on_the_site(query: &str) -> String {
    if query.trim().is_empty() { SITE.into() } else { shared::address(&format!("{SITE}/textsearch"), &[("q", query.trim())]) }
}

fn no_key(state: &mut Value, query: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Search on Crunchbase.com", "open", on_the_site(query)),
    ];
    let text = "The free search index that this extension used was shut down. Enter the key of a Crunchbase API plan in the settings, or search on the website.";
    shared::notice(state, view, "A Crunchbase API key is needed", text, &actions)
}

async fn search(state: &mut Value, key: &str, query: &str, fresh: bool) -> Result<Value, String> {
    let mut view = ui::View::default();
    let site = view.action("Search on Crunchbase.com", "open", on_the_site(query));
    if query.trim().is_empty() {
        return Ok(shared::notice(state, view, "Search Crunchbase", "Type the name of a company.", &[site]));
    }
    // Waits for the end of typing. A newer search cancels this one meanwhile.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let query_text = shared::shorten(query.trim(), 100);
    let url = shared::address(
        &format!("{API}/autocompletes"),
        &[("query", &query_text), ("collection_ids", "organization.companies"), ("limit", "25")],
    );
    let data = api(&url, key, fresh).await?;
    if !data["entities"].is_array() {
        return Err("Crunchbase sent an answer that cannot be read".into());
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = shared::list(&data["entities"])
        .iter()
        .filter_map(|company| {
            let (link, name) = (permalink(company)?, shared::show(&company["identifier"]["value"]));
            if name.is_empty() {
                return None;
            }
            let page = format!("{SITE}/organization/{link}");
            let actions = [
                view.action("View Details", "push", json!({"v": "company", "id": link, "name": name})),
                view.action("Open Crunchbase", "open", page.as_str()),
                view.action("Copy Link", "copy", page),
                refresh.clone(),
            ];
            Some(shared::row(&link, &name, &shared::shorten(&shared::show(&company["short_description"]), 160), &[], &actions))
        })
        .collect();
    if rows.is_empty() {
        let text = format!("Crunchbase knows no company called \u{201c}{}\u{201d}.", ui::clean_line(&query_text, 100));
        return Ok(shared::notice(state, view, "Nothing found", &text, &[site, refresh]));
    }
    let heading = if rows.len() >= 25 { "First 25 results".to_owned() } else { shared::count(rows.len(), "result") };
    let props = json!({"searchBarPlaceholder": "Search Crunchbase", "actionIds": [site, refresh]});
    let root = ui::node("List", props, vec![ui::section(&heading, rows)]);
    Ok(shared::finish(state, view, TITLE, root))
}

async fn company(state: &mut Value, key: &str, screen: &Value, fresh: bool) -> Result<Value, String> {
    let id = ui::text(screen, "id");
    let url = shared::address(&format!("{API}/entities/organizations/{}", sdk::encode_component(id)), &[("field_ids", FIELDS)]);
    let data = api(&url, key, fresh).await?;
    let company = &data["properties"];
    if !company.is_object() {
        return Err("Crunchbase sent an answer that cannot be read".into());
    }
    let known = shared::show(&company["identifier"]["value"]);
    let name = if known.is_empty() { shared::show(&screen["name"]) } else { known };
    let page = format!("{SITE}/organization/{id}");
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open Crunchbase", "open", page.as_str())];
    let place = |kind: &str| {
        let all = shared::list(&company["location_identifiers"]);
        all.iter().find(|place| place["location_type"] == kind).map(|place| shared::show(&place["value"])).unwrap_or_default()
    };
    let mut rows = shared::labels(
        "Detail",
        &[("Role", readable(&company["facet_ids"])), ("City", place("city")), ("Region", place("region")), ("Country", place("country"))],
    );
    rows.extend(shared::link("Detail", "Crunchbase", "Powered by Crunchbase", &page));
    for (label, field) in [("Website", "website_url"), ("Facebook", "facebook"), ("Twitter", "twitter"), ("LinkedIn", "linkedin")] {
        if let Some(link) = target(&company[field]) {
            rows.extend(shared::link("Detail", label, "", &link));
            actions.push(view.action(&format!("Open {label}"), "open", link));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let logo = shared::picture(&company["image_url"]);
    let logo = if logo.is_empty() { logo } else { format!("![Logo](<{logo}>)\n\n") };
    let about = ui::escape_markdown(&shared::show(&company["short_description"]));
    let markdown = format!("{logo}# {}\n\n{about}", ui::escape_markdown(&name));
    Ok(shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "search", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    let key = ui::text(&payload["preferences"], "apiKey").trim();
    let screen = shared::top(state);
    let drawn = match (key.is_empty(), ui::text(&screen, "v")) {
        (true, _) => return Ok(no_key(state, ui::text(&screen, "q"))),
        (false, "company") => company(state, key, &screen, fresh).await,
        _ => search(state, key, ui::text(&screen, "q"), fresh).await,
    };
    Ok(drawn.unwrap_or_else(|reason| shared::failed(state, TITLE, &reason)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permalink_cannot_change_the_address() {
        assert_eq!(permalink(&json!({"identifier": {"permalink": "7-eleven"}})).as_deref(), Some("7-eleven"));
        assert_eq!(permalink(&json!({"identifier": {"uuid": "df66-2"}})).as_deref(), Some("df66-2"));
        for bad in [json!({"permalink": "../people"}), json!({"permalink": "a?b"}), json!({"permalink": ""}), json!({})] {
            assert_eq!(permalink(&json!({"identifier": bad})), None);
        }
    }

    #[test]
    fn links_come_as_text_or_object() {
        assert_eq!(target(&json!("https://a.example/")).as_deref(), Some("https://a.example/"));
        assert_eq!(target(&json!({"value": "https://b.example/", "label": "x"})).as_deref(), Some("https://b.example/"));
        assert_eq!((target(&Value::Null), target(&json!("file:///x"))), (None, None));
    }

    #[test]
    fn the_website_search_is_encoded() {
        assert_eq!(on_the_site(" a&b "), "https://www.crunchbase.com/textsearch?q=a%26b");
        assert_eq!(on_the_site(" "), SITE);
    }
}
