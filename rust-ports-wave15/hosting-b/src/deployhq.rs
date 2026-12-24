//! DeployHQ: the projects of an account, with their repository and last deployment.
use crate::kit::{self, array, aside, copy, icon, note, refresh, show, text, After, Api, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const HELP: (&str, &str) = ("DeployHQ API Help", "https://www.deployhq.com/support/api");

struct DeployHq {
    preferences: Value,
}

impl DeployHq {
    fn account(&self) -> &str {
        text(&self.preferences, "deployHQAccountName").trim()
    }

    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "deployHQAPIKey", "DeployHQ API key", Some(HELP))?;
        let account = kit::setting(&self.preferences, "deployHQAccountName", "DeployHQ account name", Some(HELP))?;
        let user = kit::setting(&self.preferences, "deployHQUsername", "DeployHQ user name", Some(HELP))?;
        if key.len() < 10 {
            return Err(Fault::setup("Check the DeployHQ API Key", "The API key is too short to be complete.", Some(HELP)));
        }
        if !account.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            return Err(Fault::setup(
                "Check the Account Name",
                "Enter only the first part of your DeployHQ address: for acme.deployhq.com that is acme.",
                None,
            ));
        }
        if !is_email(&user) {
            return Err(Fault::setup("Check the User Name", "The DeployHQ user name is the email address you sign in with.", None));
        }
        Ok(Api {
            base: format!("https://{account}.deployhq.com"),
            authorization: format!("Basic {}", STANDARD.encode(format!("{user}:{key}"))),
            own: true,
        })
    }

    fn row(&self, project: &Value, view: &mut View, again: &str) -> Value {
        let (name, permalink) = (text(project, "name"), text(project, "permalink"));
        let url = format!("https://{}.deployhq.com/projects/{}", self.account(), sdk::encode_component(permalink));
        let host = &project["repository"]["hosting_service"];
        let tree = text(host, "tree_url");
        let mut actions = vec![view.action("Open Project", "open", url.as_str())];
        if !tree.is_empty() {
            let repository = view.action("Open Repository", "open", tree);
            // Without a choice the project comes first, as in the settings.
            let first = text(&self.preferences, "defaultAction") == "visit-repository";
            actions.insert(usize::from(!first), repository);
        }
        actions.extend([copy(view, "Copy Project Address", &url, "Address copied"), again.to_owned()]);
        let deployed = Some(kit::stamp(text(project, "last_deployed_at"))).filter(|s| !s.is_empty()).unwrap_or_else(|| "Never".into());
        let id = kit::id(&project["identifier"]);
        let mut item = Row {
            id: if id.is_empty() { permalink } else { &id },
            title: name,
            icon: icon("rocket", "blue"),
            accessories: vec![note(text(host, "name"))],
            actions,
            ..Row::default()
        }
        .build();
        aside(
            &mut item,
            "",
            &[
                ("Address", url),
                ("Last Deployed", deployed),
                ("Zone", show(&project["zone"])),
                ("Repository", show(&host["name"])),
                ("Repository Address", tree.into()),
                ("Branch", show(&project["repository"]["branch"])),
            ],
        );
        item
    }
}

fn is_email(value: &str) -> bool {
    let Some((name, host)) = value.split_once('@') else { return false };
    let dotted = host.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
    !name.is_empty() && dotted && !host.contains('@') && !value.contains(char::is_whitespace)
}

impl App for DeployHq {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let body = self.api()?.get("/projects").await?;
        screen["rows"] = json!(body.as_array().ok_or("DeployHQ answered without a list of projects")?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |p| {
            [text(p, "name"), text(p, "permalink"), &show(&p["zone"]), text(&p["repository"], "branch")].join(" ")
        });
        let mut rows: Vec<Value> = window.rows.iter().map(|p| self.row(p, view, &again)).collect();
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No Projects", "Projects of your DeployHQ account appear here.", &[again]));
        }
        Page::new("Projects", window.list("Search projects", rows, json!({"isShowingDetail": any})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = DeployHq { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked_before_any_request() {
        let api = |key: &str, account: &str, user: &str| {
            DeployHq { preferences: json!({"deployHQAPIKey": key, "deployHQAccountName": account, "deployHQUsername": user}) }.api()
        };
        let good = api("0123456789", "acme-1_x", "me@example.com").ok().unwrap();
        assert_eq!(good.base, "https://acme-1_x.deployhq.com");
        for (key, account, user) in [
            ("", "acme", "me@example.com"),
            ("short", "acme", "me@example.com"),
            ("0123456789", "evil.example/", "me@example.com"),
            ("0123456789", "акме", "me@example.com"),
            ("0123456789", "acme", "me"),
            ("0123456789", "acme", "me@example"),
        ] {
            assert!(api(key, account, user).err().unwrap().settings, "{account} {user}");
        }
    }
}
