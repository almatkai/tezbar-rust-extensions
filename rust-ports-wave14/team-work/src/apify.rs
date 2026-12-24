//! Apify: the account's Actors and their runs. Reads only.
use crate::kit::{self, array, icon, id, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PAGE: u64 = 100;

struct Apify {
    preferences: Value,
    command: String,
}

fn status_color(status: &str) -> &'static str {
    match status {
        "SUCCEEDED" => "green",
        "FAILED" | "TIMED-OUT" | "ABORTED" => "red",
        "READY" | "RUNNING" | "TIMING-OUT" | "ABORTING" => "blue",
        _ => "SecondaryText",
    }
}

fn labelled(label: &str, raw: &str) -> String {
    let when = kit::stamp(raw);
    if when.is_empty() { when } else { format!("{label} {when}") }
}

fn first<'a>(row: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter().map(|key| text(row, key)).find(|s| !s.trim().is_empty()).unwrap_or_default()
}

impl Apify {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let token = kit::setting(&self.preferences, "token", "API Token", "You find it in Apify Console under Settings, API & Integrations.")?;
        let url = format!("https://api.apify.com/v2/{path}");
        let reply = kit::read(|| web::Request::get(&url).bearer(&token)).await?;
        kit::answer(reply, &[&token])
    }

    fn draw_actors(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|actor| {
                let key = id(&actor["id"]);
                let actions = vec![
                    view.action("Show Actor", "push", json!({"name": "actor", "id": key})),
                    view.action("Open in Apify Console", "open", format!("https://console.apify.com/actors/{}", enc(&key))),
                    again.clone(),
                ];
                Row {
                    id: &format!("actor-{key}"),
                    title: text(actor, "name"),
                    subtitle: text(actor, "username"),
                    icon: icon("code", "SecondaryText"),
                    accessories: vec![note(labelled("Created", text(actor, "createdAt"))), note(labelled("Modified", text(actor, "modifiedAt")))],
                    keywords: vec![show(&actor["title"])],
                    actions,
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Actors", "Actors you create or use appear here.", &[again]);
        Page::new("Actors", kit::list(children, kit::paged("Search Actors", screen)))
    }

    fn draw_runs(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|run| {
                let (key, status) = (id(&run["id"]), text(run, "status"));
                let actions = vec![
                    view.action("Show Run", "push", json!({"name": "run", "id": key})),
                    view.action("Open in Apify Console", "open", format!("https://console.apify.com/actors/runs/{}", enc(&key))),
                    again.clone(),
                ];
                Row {
                    id: &format!("run-{key}"),
                    title: &key,
                    icon: icon("circle", status_color(status)),
                    accessories: vec![
                        note(labelled("Started", text(run, "startedAt"))),
                        note(labelled("Finished", text(run, "finishedAt"))),
                        note(show(&run["buildNumber"])),
                        tag(show(&run["meta"]["origin"]), "SecondaryText"),
                        tag(kit::title_case(status), status_color(status)),
                    ],
                    keywords: vec![status.to_owned(), show(&run["meta"]["origin"])],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Runs", "Runs of your Actors appear here.", &[again]);
        Page::new("Runs", kit::list(children, kit::paged("Search runs", screen)))
    }

    fn draw_actor(screen: &Value, view: &mut View) -> Page {
        let actor = &screen["item"];
        let key = id(&actor["id"]);
        let title = ui::clean_line(first(actor, &["seoTitle", "title", "name"]), 300);
        let about = first(actor, &["seoDescription", "description"]);
        let about = if about.is_empty() { "*No description*".into() } else { kit::prose(about) };
        let actions = vec![
            view.action("Open in Apify Console", "open", format!("https://console.apify.com/actors/{}", enc(&key))),
            kit::copy(view, "Copy Actor ID", &key, "Actor ID copied"),
            refresh(view),
        ];
        let categories = array(&actor["categories"]).iter().map(show).map(|c| kit::title_case(&c)).collect::<Vec<_>>().join(", ");
        let rows = [("Actor ID", key), ("Categories", categories), ("Owner", show(&actor["username"])), ("Modified", kit::stamp(text(actor, "modifiedAt")))];
        Page::new(title.clone(), kit::detail(&format!("# {}\n\n{about}", ui::escape_markdown(&title)), &rows, actions))
    }

    fn draw_run(screen: &Value, view: &mut View) -> Page {
        let run = &screen["item"];
        let key = id(&run["id"]);
        let message = text(run, "statusMessage");
        let message = if message.is_empty() { "*This run has no status message.*".into() } else { kit::prose(message) };
        let mut actions = vec![view.action("Open in Apify Console", "open", format!("https://console.apify.com/actors/runs/{}", enc(&key)))];
        if let Some(container) = web::safe_link(text(run, "containerUrl")) {
            actions.push(view.action("Open Container URL", "open", container));
        }
        actions.push(kit::copy(view, "Copy Run ID", &key, "Run ID copied"));
        actions.push(refresh(view));
        let rows = [
            ("Run ID", key.clone()),
            ("Status", kit::title_case(text(run, "status"))),
            ("Container URL", show(&run["containerUrl"])),
            ("Started", kit::stamp(text(run, "startedAt"))),
            ("Finished", kit::stamp(text(run, "finishedAt"))),
            ("Build", show(&run["buildNumber"])),
            ("Origin", show(&run["meta"]["origin"])),
        ];
        Page::new(format!("Run {key}"), kit::detail(&message, &rows, actions))
    }
}

impl App for Apify {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let wanted = enc(text(screen, "id"));
        let path = match text(screen, "name") {
            "actor" => format!("acts/{wanted}"),
            "run" => format!("actor-runs/{wanted}"),
            name => {
                let offset = if screen["appending"] == true { screen["more"].as_u64().unwrap_or(0) } else { 0 };
                // Newest runs first.
                let route = if name == "runs" { "actor-runs?desc=1&" } else { "acts?" };
                let body = self.get(&format!("{route}limit={PAGE}&offset={offset}")).await?;
                let rows = kit::listed(&body, "/data/items")?;
                let next = offset + rows.len() as u64;
                let more = !rows.is_empty() && next < body["data"]["total"].as_u64().unwrap_or(0);
                screen["more"] = if more { json!(next) } else { Value::Null };
                kit::collect(screen, rows);
                return Ok(());
            }
        };
        let body = self.get(&path).await?;
        if !body["data"].is_object() {
            return Err("Apify sent an answer this extension does not understand".into());
        }
        screen["item"] = body["data"].clone();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "actor" => Self::draw_actor(screen, view),
            "run" => Self::draw_run(screen, view),
            "runs" => Self::draw_runs(screen, view),
            _ => Self::draw_actors(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Apify { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_actor_uses_the_first_filled_title() {
        let actor = json!({"seoTitle": " ", "title": null, "name": "сканер"});
        assert_eq!(first(&actor, &["seoTitle", "title", "name"]), "сканер");
        assert_eq!(first(&json!([]), &["name"]), "");
    }

    #[test]
    fn missing_dates_leave_no_label() {
        assert_eq!(labelled("Finished", ""), "");
        assert!(labelled("Finished", "2026-01-02T03:04:05.000Z").starts_with("Finished Jan"));
    }
}
