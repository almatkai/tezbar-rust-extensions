//! The Sanity projects that the login of the Sanity CLI can see, and their datasets.
//! The token is read from the file of the CLI for each request and goes to Sanity only.
use crate::{files, kit::{self, note, tag, text, After, App, Fault, Page, Row, View}};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{encode_component as encode, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const SERVICE: &str = "Sanity";
const VERSION: &str = "v2023-03-08";
const LIMIT: u64 = 1024 * 1024;

/// Where the CLI keeps its login, on every system.
fn login_file() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    base.unwrap_or_else(|| files::home().join(".config")).join("sanity").join("config.json")
}

/// The token in the text of the login file. It must fit into a header.
fn token(raw: &str) -> Option<String> {
    let config: Value = serde_json::from_str(raw).ok()?;
    let token = text(&config, "authToken").trim();
    (!token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic())).then(|| token.to_owned())
}

async fn signed_in() -> Result<String, Fault> {
    let raw = kit::blocking(|| files::read_text(&login_file(), LIMIT)).await?;
    raw.ok().as_deref().and_then(token).ok_or_else(signed_out)
}

fn signed_out() -> Fault {
    Fault::titled("Not Authenticated", "Run “npx sanity login” in a terminal and log in, then refresh this page.")
}

async fn get(url: &str) -> Result<Vec<Value>, Fault> {
    let token = signed_in().await?;
    let reply = kit::read(|| Request::get(url).bearer(&token)).await?;
    if reply.status == 401 {
        return Err(signed_out());
    }
    kit::listed(kit::judge(reply, SERVICE)?, SERVICE)
}

/// An id becomes a part of a host name that gets the token, so nothing else may stand in it.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 63 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// What a row needs of a project. Disabled ones are left out.
fn project(row: &Value) -> Option<Value> {
    let id = text(row, "id");
    if row["isDisabled"] == true || row["isDisabledByUser"] == true || !plain_id(id) {
        return None;
    }
    let (external, host) = (text(&row["metadata"], "externalStudioHost"), text(row, "studioHost"));
    let studio = match (external, host) {
        ("", "") => String::new(),
        ("", host) => format!("https://{host}.sanity.studio"),
        // Some projects have only the host name here.
        (external, _) if external.contains("://") => external.to_owned(),
        (external, _) => format!("https://{external}"),
    };
    let manage = match text(row, "organizationId") {
        "" => format!("https://www.sanity.io/manage/personal/project/{id}"),
        organization => format!("https://www.sanity.io/organizations/{}/project/{id}", encode(organization)),
    };
    let shown = [external, host, "not deployed"].into_iter().find(|s| !s.is_empty());
    Some(json!({"id": id, "name": text(row, "displayName"), "host": shown, "studio": studio, "manage": manage, "created": text(row, "createdAt")}))
}

struct Sanity;

impl App for Sanity {
    fn home(&self, _: &Value) -> Value {
        kit::listing("projects", json!({}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["rows"] = if screen["kind"] == "projects" {
            get(&format!("https://api.sanity.io/{VERSION}/projects")).await?.iter().filter_map(project).collect()
        } else {
            let id = text(&screen["project"], "id");
            if !plain_id(id) {
                return Err(kit::unreadable(SERVICE));
            }
            let url = format!("https://{id}.api.sanity.io/{VERSION}/datasets");
            let kept = |row: &Value| json!({"name": row["name"], "mode": row["aclMode"], "created": row["createdAt"]});
            get(&url).await?.iter().map(kept).collect()
        };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows = vec![];
        if screen["kind"] == "projects" {
            let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "name"), text(row, "host")));
            for project in found {
                let mut actions = vec![];
                kit::link(view, &mut actions, "Open Studio", text(project, "studio"));
                kit::link(view, &mut actions, "Manage Project", text(project, "manage"));
                actions.push(view.action("Search Datasets", "push", kit::listing("datasets", json!({"project": project}))));
                actions.push(kit::refresh(view));
                rows.push(Row { id: text(project, "id"), title: text(project, "name"), subtitle: text(project, "host"), icon: kit::icon("raycast-box", "red"), accessories: vec![note(kit::moment(text(project, "created"), kit::DAY))], actions }.build());
            }
            if rows.is_empty() {
                let ids = [kit::refresh(view)];
                rows.push(kit::nothing(screen, "No Projects", "This login has no active Sanity projects.", &ids));
            }
            return Page::new("Sanity Projects", kit::searchable(screen, "Search Projects...", hidden, rows));
        }
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| text(row, "name").to_owned());
        for dataset in found {
            let (name, mode) = (text(dataset, "name"), text(dataset, "mode"));
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", &format!("{}/datasets?name={}", text(&screen["project"], "manage"), encode(name)));
            actions.push(kit::refresh(view));
            let color = if mode == "public" { "green" } else { "secondary-text" };
            let accessories = vec![tag(mode, color), note(kit::moment(text(dataset, "created"), kit::DAY))];
            rows.push(Row { id: name, title: name, icon: kit::icon("raycast-coin", "primary-text"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Datasets", "This project has no datasets.", &ids));
        }
        Page::new(format!("Datasets of {}", text(&screen["project"], "name")), kit::searchable(screen, "Search Datasets...", hidden, rows))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sanity, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_read_or_missing() {
        assert_eq!(token(r#"{"authToken": " made-up ", "x": 1}"#).as_deref(), Some("made-up"));
        for bad in ["", "[]", "{}", r#"{"authToken": 5}"#, r#"{"authToken": ""}"#, r#"{"authToken": "a\nb"}"#, r#"{"authToken": "ключ"}"#] {
            assert!(token(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn projects_get_their_addresses() {
        let made = |row: Value| project(&kit::with(json!({"id": "abc123", "displayName": "Мой"}), row)).unwrap();
        let own = made(json!({"studioHost": "blog", "organizationId": null, "metadata": null}));
        assert_eq!((text(&own, "studio"), text(&own, "manage"), text(&own, "host")), ("https://blog.sanity.studio", "https://www.sanity.io/manage/personal/project/abc123", "blog"));
        let far = made(json!({"studioHost": "blog", "organizationId": "o1", "metadata": {"externalStudioHost": "https://cms.example.com"}}));
        assert_eq!((text(&far, "studio"), text(&far, "manage")), ("https://cms.example.com", "https://www.sanity.io/organizations/o1/project/abc123"));
        let none = made(json!({}));
        assert_eq!((text(&none, "studio"), text(&none, "host")), ("", "not deployed"));
        for hidden in [json!({"id": "a", "isDisabled": true}), json!({"id": "a", "isDisabledByUser": true}), json!({"id": "evil.example/x"}), json!({"id": "a@b"}), json!(null)] {
            assert!(project(&hidden).is_none(), "{hidden}");
        }
    }
}
