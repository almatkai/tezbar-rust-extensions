//! SwitchHosts: the entries of the SwitchHosts app, through the HTTP interface it offers on this
//! computer. The hosts file itself is only ever changed by SwitchHosts.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "http://127.0.0.1:50761/api";
const ROWS: usize = 500;

fn offline() -> Fault {
    Fault::titled("SwitchHosts Is Not Available", "Install and open SwitchHosts, then turn on “HTTP API” in its preferences.")
        .link("Get SwitchHosts", "https://switchhosts.vercel.app/")
}

/// Every 0 seconds means never.
fn interval(seconds: u64) -> String {
    let plural = |n: u64, unit: &str| format!("Every {}{unit}{}", if n == 1 { String::new() } else { format!("{n} ") }, if n == 1 { "" } else { "s" });
    match seconds {
        0 => "Never".into(),
        s if s % 86_400 == 0 => plural(s / 86_400, "day"),
        s if s % 3600 == 0 => plural(s / 3600, "hour"),
        s if s % 60 == 0 => plural(s / 60, "minute"),
        s => plural(s, "second"),
    }
}

fn kind(entry: &Value) -> &'static str {
    match text(entry, "type") {
        "remote" => "Remote",
        "group" => "Group",
        "folder" => "Folder",
        _ => "Local",
    }
}

fn mode(entry: &Value) -> &'static str {
    match entry["folder_mode"].as_u64() {
        Some(1) => "One at a time",
        Some(2) => "Several at a time",
        _ => "As set in SwitchHosts",
    }
}

fn title(entry: &Value) -> String {
    let title = ui::clean_line(text(entry, "title"), 200);
    if title.is_empty() { "Untitled".into() } else { title }
}

fn members(entry: &Value, all: &[Value]) -> String {
    let named = kit::array(&entry["include"]).iter().map(|member| {
        let found = all.iter().find(|other| kit::id(&other["id"]) == kit::id(member));
        found.map_or_else(|| "a deleted entry".to_owned(), title)
    });
    named.take(50).collect::<Vec<_>>().join(", ")
}

struct Hosts;

impl App for Hosts {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let reply = Request::get(format!("{API}/list")).allow_http().timeout(5).send().await.map_err(|_| offline())?;
        let answer = kit::judge(reply, "SwitchHosts")?;
        let entries = answer["data"].as_array().filter(|_| answer["success"] != false);
        screen["entries"] = json!(entries.ok_or_else(|| Fault::titled("Unreadable Answer", "SwitchHosts did not send its list of entries."))?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let entries = kit::array(&screen["entries"]);
        let mut rows = vec![];
        for entry in entries.iter().filter(|entry| !kit::id(&entry["id"]).is_empty()).take(ROWS) {
            let (id, name, on) = (kit::id(&entry["id"]), title(entry), entry["on"] == true);
            let about = json!({"id": id, "title": name, "on": on});
            let mut actions = vec![view.action(if on { "Disable" } else { "Enable" }, "toggle", about.clone())];
            let mut facts = vec![("Status", if on { "On" } else { "Off" }.to_owned()), ("Type", kind(entry).to_owned())];
            match text(entry, "type") {
                "remote" => {
                    actions.push(view.action("Download Again", "download", about));
                    facts.push(("Address", ui::clean_line(text(entry, "url"), 1000)));
                    facts.push(("Automatic Refresh", interval(entry["refresh_interval"].as_u64().unwrap_or(0))));
                    let last = kit::show(&entry["last_refresh"]);
                    facts.push(("Last Refresh", if last.is_empty() { "Unknown".into() } else { last }));
                }
                "group" => facts.push(("Contains", members(entry, entries))),
                "folder" => facts.push(("Choice", mode(entry).to_owned())),
                _ => (),
            }
            actions.push(kit::refresh(view));
            let mut row = Row {
                id: &id,
                title: &name,
                icon: if on { kit::icon("checkmark", "green") } else { kit::icon("circle", "secondary") },
                accessories: vec![kit::note(kind(entry))],
                keywords: vec![kind(entry).to_owned()],
                actions,
                ..Row::default()
            }
            .build();
            kit::aside(&mut row, &format!("## {}", ui::escape_markdown(&name)), &facts);
            rows.push(row);
        }
        let refresh = [kit::refresh(view)];
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Entries", "Add an entry in SwitchHosts, then refresh.", &refresh));
            return Page::new("SwitchHosts", kit::list(rows, json!({})));
        }
        Page::new("SwitchHosts", kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Find an entry"})))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let name = text(&data, "title");
        let path = if verb == "toggle" { "toggle" } else { "refresh" };
        let request = Request::get(kit::address(&format!("{API}/{path}"), &[("id", text(&data, "id"))])).allow_http().timeout(30);
        let reply = kit::write(request).await.map_err(|error| Fault::titled("SwitchHosts Did Not Answer", error))?;
        if verb == "toggle" {
            if !reply.ok() || reply.text().trim() != "ok" {
                return Err(Fault::titled("Not Switched", format!("SwitchHosts could not switch {name}. It may be waiting for your password.")));
            }
            return Ok(After::Changed(if data["on"] == true { "Disabled" } else { "Enabled" }.into(), name.to_owned()));
        }
        let answer = kit::judge(reply, "SwitchHosts")?;
        if answer["success"] != true {
            let reason = ui::clean_line(text(&answer, "message"), 300);
            return Err(Fault::titled("Not Downloaded", if reason.is_empty() { format!("SwitchHosts could not download {name}.") } else { reason }));
        }
        Ok(After::Changed(if answer["changed"] == false { "Already Up to Date" } else { "Downloaded" }.into(), name.to_owned()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Hosts, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_are_words() {
        let known = [(0, "Never"), (60, "Every minute"), (300, "Every 5 minutes"), (3600, "Every hour"), (86_400 * 7, "Every 7 days"), (90, "Every 90 seconds")];
        for (seconds, words) in known {
            assert_eq!(interval(seconds), words);
        }
    }

    #[test]
    fn a_group_names_its_members() {
        let all = [json!({"id": "1", "title": "Дом 🏠"}), json!({"id": 2, "title": " "})];
        assert_eq!(members(&json!({"include": ["1", "2", "3"]}), &all), "Дом 🏠, Untitled, a deleted entry");
        assert_eq!(members(&json!({"include": null}), &all), "");
    }
}
