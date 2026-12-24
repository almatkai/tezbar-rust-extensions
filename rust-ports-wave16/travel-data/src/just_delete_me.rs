//! Just Delete Me: how to close an account at a web service, from the JustDeleteMe list.
use crate::{
    dataset::{self, Loaded, Source},
    shared::{self, list, Panel, ACT, MORE, PAGE, RUN, SEARCH},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITES: Source = Source {
    name: "sites",
    url: "https://raw.githubusercontent.com/jdm-contrib/jdm/master/_data/sites.json",
    days: 1,
    reduce: sites,
};

const FIELDS: [&str; 8] = ["name", "url", "difficulty", "domains", "notes", "email", "email_subject", "email_body"];

fn sites(data: &Value) -> Option<Vec<Value>> {
    let named = data.as_array()?.iter().filter(|site| !ui::text(site, "name").trim().is_empty());
    let part = |site: &Value| FIELDS.iter().filter(|key| !site[**key].is_null()).map(|key| ((*key).to_owned(), site[*key].clone())).collect();
    Some(named.map(part).collect())
}

fn color(difficulty: &str) -> &'static str {
    match difficulty {
        "easy" => "green",
        "medium" => "yellow",
        "hard" => "orange",
        "limited" => "purple",
        "impossible" => "red",
        _ => "secondaryText",
    }
}

fn matches(site: &Value, wanted: &str) -> bool {
    let domains = list(&site["domains"]).iter().filter_map(Value::as_str);
    std::iter::once(ui::text(site, "name")).chain(domains).any(|text| text.to_lowercase().contains(wanted))
}

fn mail(site: &Value) -> Option<String> {
    shared::mail_link(ui::text(site, "email"), ui::text(site, "email_subject"), ui::text(site, "email_body"))
}

fn markdown(site: &Value) -> String {
    let notes = ui::bounded(ui::text(site, "notes"), 6000);
    let notes = if notes.trim().is_empty() { "There are no notes for this site.".into() } else { ui::escape_markdown(&notes) };
    let mut text = format!("## {}\n\n{notes}", shared::safe(ui::text(site, "name")));
    if !ui::text(site, "email").is_empty() {
        text.push_str(&format!("\n\n---\n\n**Email:** {}", shared::safe(ui::text(site, "email"))));
        for (title, key) in [("Subject", "email_subject"), ("Message", "email_body")] {
            let value = ui::bounded(ui::text(site, key), 6000);
            if !value.trim().is_empty() {
                text.push_str(&format!("\n\n**{title}:** {}", ui::escape_markdown(&value)));
            }
        }
    }
    text
}

fn panel(site: &Value) -> Panel {
    let mut panel = Panel::side();
    let (url, difficulty) = (ui::text(site, "url"), ui::text(site, "difficulty"));
    panel.link("Page", url, url);
    panel.tags("Difficulty", [(shared::capital(difficulty), color(difficulty))]);
    if let Some(mail) = mail(site) {
        panel.link("Send email", ui::text(site, "email"), &mail);
    }
    panel.gap();
    for domain in list(&site["domains"]).iter().filter_map(Value::as_str).take(20) {
        panel.link("Domain", domain, &format!("https://{domain}"));
    }
    panel
}

fn show(state: &mut Value, loaded: Result<Loaded, shared::Problem>) -> Value {
    let query = ui::text(state, "query").to_owned();
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let mut view = ui::View::default();
    let (mut notice, mut more, mut filled) = (None, false, false);
    let child = match loaded {
        Err(problem) => shared::failed(&mut view, "Could not load the list of sites", &shared::outcome(Err(problem))),
        Ok(loaded) => {
            notice = loaded.old;
            let wanted = query.to_lowercase();
            let found: Vec<&Value> = loaded.rows.iter().filter(|site| matches(site, &wanted)).collect();
            more = found.len() > limit;
            filled = !found.is_empty();
            let mut rows = vec![];
            for (index, site) in found.iter().take(limit).enumerate() {
                let mut actions = vec![view.action("Go to Site", "open", ui::text(site, "url"))];
                if let Some(mail) = mail(site) {
                    actions.push(view.action("Send Email", "mail", mail));
                }
                actions.push(view.action("Refresh", "refresh", Value::Null));
                let difficulty = ui::text(site, "difficulty");
                let mut row = ui::list_item(&index.to_string(), ui::text(site, "name"), &shared::capital(difficulty), None, actions);
                row["props"]["icon"] = json!({"source": "Circle", "tintColor": color(difficulty)});
                row["children"] = json!([panel(site).beside(&markdown(site))]);
                rows.push(row);
            }
            match filled {
                true => ui::section(&format!("{} web services", found.len()), rows),
                false => {
                    let refresh = [view.action("Refresh", "refresh", Value::Null)];
                    ui::empty("List.EmptyView", "No site found", "Try another name or a domain.", &refresh)
                }
            }
        }
    };
    let mut root = shared::search_list(&query, "Search web services", vec![child]);
    root["props"]["isShowingDetail"] = json!(filled);
    root["props"]["pagination"] = json!({"hasMore": more});
    let reply = shared::finish(view, state, "Just Delete Me", root);
    match notice {
        Some(notice) => shared::notify(reply, &notice, false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut fresh = false;
    match op {
        RUN | SEARCH => *state = json!({"query": shared::term(ui::text(payload, "searchText")), "limit": PAGE}),
        MORE => state["limit"] = json!(state["limit"].as_u64().unwrap_or(0) + PAGE as u64),
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            fresh = verb == "refresh";
        }
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = dataset::load(ctx, &SITES, fresh).await;
    Ok(show(state, loaded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_found_by_name_and_domain() {
        let site = json!({"name": "Пример", "domains": ["example.com", 5]});
        for (wanted, hit) in [("", true), ("прим", true), ("ample.c", true), ("нет", false)] {
            assert_eq!(matches(&site, wanted), hit, "{wanted}");
        }
        assert!(!matches(&json!({}), "a"));
    }

    #[test]
    fn a_page_shows_the_message_to_send() {
        let site = json!({"name": "A*b", "email": "x@y.z", "email_body": "Delete me", "notes": "Click [here](http://bad)"});
        let text = markdown(&site);
        assert!(text.starts_with("## A\\*b\n\nClick \\[here\\]") && text.contains("**Message:** Delete me") && !text.contains("Subject"), "{text}");
        assert_eq!(mail(&site).as_deref(), Some("mailto:x@y.z?body=Delete%20me"));
        assert!(markdown(&json!({"name": "A"})).contains("no notes") && mail(&json!({})).is_none());
    }

    #[test]
    fn the_download_is_checked() {
        assert!(sites(&json!({"message": "no"})).is_none());
        assert_eq!(sites(&json!([{"name": "A", "notes_de": "x", "url": "u"}, {"name": " "}, 5])).unwrap(), [json!({"name": "A", "url": "u"})]);
    }
}