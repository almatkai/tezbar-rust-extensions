//! DocuSeal: document templates and the submissions sent from them.
use crate::kit::{self, answer, array, id, Fault, After, App, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const KEY_HELP: &str = "Copy your API key from the DocuSeal API settings into the extension settings.";

struct DocuSeal {
    /// Where the API lives and where a person looks at the same things.
    api: Option<(String, String)>,
    key: String,
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let set = &payload["preferences"];
    let app = DocuSeal { api: kit::server(text(set, "instance_url")).map(places), key: text(set, "api_key").trim().to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

fn places(server: String) -> (String, String) {
    for region in ["com", "eu"] {
        if server.contains(&format!("api.docuseal.{region}")) {
            return (server, format!("https://docuseal.{region}"));
        }
    }
    // A person may have copied the address of the API itself.
    let web = server.strip_suffix("/api").unwrap_or(&server).to_owned();
    (format!("{web}/api"), web)
}

/// The submission's own name, or whoever is asked to sign first.
fn who(submission: &Value) -> String {
    let first = &submission["submitters"][0];
    let names = [text(submission, "name"), text(first, "email"), text(first, "name"), text(first, "phone")];
    let found = names.into_iter().find(|name| !name.trim().is_empty());
    found.map_or_else(|| format!("Submission {}", id(&submission["id"])), str::to_owned)
}

fn status_color(status: &str) -> &'static str {
    match status {
        "completed" => "green",
        "declined" => "red",
        "expired" => "orange",
        _ => "secondaryText",
    }
}

impl DocuSeal {
    fn place(&self) -> Result<&(String, String), Fault> {
        self.api.as_ref().ok_or_else(|| Fault::setup("Check the Instance URL", "Set the address of your DocuSeal server in the extension settings, such as https://api.docuseal.com.", None))
    }

    fn link(&self, path: &str) -> String {
        format!("{}/{path}", self.api.as_ref().map_or("https://docuseal.com", |(_, web)| web))
    }

    fn submission(&self, view: &mut View, submission: &Value) -> Value {
        let (entry_id, name, status) = (id(&submission["id"]), who(submission), text(submission, "status"));
        let data = json!({"id": entry_id, "name": name});
        let archived = !submission["archived_at"].is_null();
        let mut actions = vec![view.action("View", "open", self.link(&format!("submissions/{}", kit::enc(&entry_id))))];
        actions.push(if archived { kit::danger(view, "Remove", "remove", data) } else { view.action("Archive", "archive", data) });
        actions.push(kit::refresh(view));
        let done = if status == "completed" { kit::icon("Checkmark", "green") } else { kit::icon("Circle", "secondaryText") };
        Row {
            id: &entry_id,
            title: &name,
            icon: done,
            accessories: vec![kit::tag(kit::title_case(status), status_color(status)), kit::date(text(submission, "created_at"))],
            actions,
            ..Row::default()
        }
        .build()
    }
}

impl App for DocuSeal {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "templates"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (api, _) = self.place()?;
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your API Key", KEY_HELP, None));
        }
        let mut url = if text(screen, "kind") == "submissions" {
            format!("{api}/submissions?template_id={}&limit=20", kit::enc(text(screen, "template")))
        } else {
            format!("{api}/templates?limit=20")
        };
        if screen["appending"] == true {
            url.push_str(&format!("&after={}", kit::enc(&id(&screen["more"]))));
        }
        let reply = kit::read(|| web::Request::get(url.as_str()).header("X-Auth-Token", self.key.as_str()).allow_http()).await?;
        let reply = answer(reply, "DocuSeal", KEY_HELP)?;
        let Value::Array(rows) = reply["data"].clone() else {
            return Err(Fault::setup("This Is Not DocuSeal", "The server did not answer with a list. Check the instance URL in the extension settings.", None));
        };
        screen["more"] = reply["pagination"]["next"].clone();
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        if text(screen, "kind") == "submissions" {
            let (archived, active): (Vec<&Value>, Vec<&Value>) = rows.iter().partition(|entry| !entry["archived_at"].is_null());
            let mut children = vec![];
            for (title, group) in [("Active", active), ("Archived", archived)] {
                if !group.is_empty() {
                    children.push(ui::section(title, group.into_iter().map(|entry| self.submission(view, entry)).collect()));
                }
            }
            if children.is_empty() {
                let again = kit::refresh(view);
                children.push(ui::empty("List.EmptyView", "No Submissions Yet", "Invite someone to fill in and sign this template first.", &[again]));
            }
            return Page::new(format!("Submissions · {}", text(screen, "name")), kit::list(children, json!({"searchBarPlaceholder": "Search submissions"})));
        }
        let again = kit::refresh(view);
        let mut items: Vec<Value> = rows
            .iter()
            .map(|template| {
                let (entry_id, name) = (id(&template["id"]), text(template, "name"));
                let author = format!("{} {}", text(&template["author"], "first_name"), text(&template["author"], "last_name"));
                let actions = vec![
                    view.action("Submissions", "push", json!({"kind": "submissions", "template": entry_id, "name": ui::clean_line(name, 200)})),
                    view.action("Open in DocuSeal", "open", self.link(&format!("templates/{}", kit::enc(&entry_id)))),
                    again.clone(),
                ];
                let accessories = vec![kit::note(author.trim()), kit::date(text(template, "created_at"))];
                Row { id: &entry_id, title: name, icon: kit::icon("Document", "secondaryText"), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if items.is_empty() {
            let open = view.action("Open DocuSeal", "open", self.link(""));
            items.push(ui::empty("List.EmptyView", "No Templates Yet", "Create a template in DocuSeal first.", &[open, again]));
        }
        Page::new("DocuSeal Templates", kit::list(items, json!({"searchBarPlaceholder": "Search templates"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        let (api, _) = self.place()?;
        let name = text(&data, "name").to_owned();
        let (title, message, button, suffix, said) = match verb {
            "archive" => ("Archive this submission?", "moves to the archive. Whoever has not signed yet can no longer do so.", "Archive", "", "Archived"),
            "remove" => ("Remove this submission for good?", "and its signed documents are deleted. This cannot be undone.", "Remove", "?permanently=true", "Removed"),
            _ => return Ok(After::Redraw),
        };
        if !kit::confirm(ctx, title, &format!("“{name}” {message}"), button).await? {
            return Ok(After::Stay);
        }
        let url = format!("{api}/submissions/{}{suffix}", kit::enc(text(&data, "id")));
        let request = web::Request::new(reqwest::Method::DELETE, url).header("X-Auth-Token", self.key.as_str()).allow_http();
        answer(kit::write(request).await?, "DocuSeal", KEY_HELP)?;
        Ok(After::Changed(said.into(), name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers() {
        let pair = |raw: &str| places(raw.to_owned());
        assert_eq!(pair("https://api.docuseal.eu"), ("https://api.docuseal.eu".into(), "https://docuseal.eu".into()));
        assert_eq!(pair("https://sign.example"), ("https://sign.example/api".into(), "https://sign.example".into()));
        assert_eq!(pair("https://sign.example/api").0, "https://sign.example/api");
    }

    #[test]
    fn a_submission_always_has_a_title() {
        assert_eq!(who(&json!({"id": 7, "name": null, "submitters": []})), "Submission 7");
        assert_eq!(who(&json!({"id": 7, "name": "", "submitters": [{"email": "a@b.example"}]})), "a@b.example");
        assert_eq!(who(&json!({"name": "Договор \u{1F600}"})), "Договор \u{1F600}");
    }
}
