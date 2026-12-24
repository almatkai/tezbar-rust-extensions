//! Tally: forms, submissions, form settings and workspaces.
use crate::kit::{self, array, aside, field, icon, id, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SWITCHES: [&str; 5] = ["hasProgressBar", "hasSelfEmailNotifications", "isClosed", "pageAutoJump", "saveForLater"];

struct Tally {
    preferences: Value,
    command: String,
}

fn status_color(status: &str) -> &'static str {
    match status {
        "PUBLISHED" => "green",
        "DRAFT" => "yellow",
        "DELETED" => "red",
        _ => "SecondaryText",
    }
}

/// `None` for "no limit".
fn limit(raw: &str) -> Result<Option<u64>, String> {
    match raw.trim() {
        "" => Ok(None),
        value => value.parse().ok().filter(|n| *n > 0).map(Some).ok_or_else(|| "Enter a whole number from 1, or leave it empty".into()),
    }
}

/// The questions and answers of one submission.
fn pairs(questions: &Value, submission: &Value) -> Vec<Value> {
    array(&submission["responses"])
        .iter()
        .map(|response| {
            let question = array(questions).iter().find(|q| q["id"] == response["questionId"]);
            let title = question.map(|q| show(&q["title"])).filter(|t| !t.is_empty()).unwrap_or_else(|| "Unknown question".into());
            let formatted = kit::readable(&response["formattedAnswer"]);
            json!([title, if formatted.is_empty() { kit::readable(&response["answer"]) } else { formatted }])
        })
        .collect()
}

/// The change to send, from what is on the server now and what was entered.
fn update(current: &Value, values: &Value, limit: Option<u64>) -> Value {
    let mut settings = json!({"submissionsLimit": limit});
    for name in SWITCHES {
        settings[name] = json!(values[name] == true);
    }
    // The password is never shown. An empty field keeps it.
    settings["password"] = match text(values, "passwordSecret") {
        _ if values["removePassword"] == true => Value::Null,
        "" => current["settings"]["password"].clone(),
        new => json!(new),
    };
    let mut body = json!({"name": text(values, "name").trim(), "settings": settings});
    if values["status"] != current["status"] {
        body["status"] = values["status"].clone();
    }
    body
}

impl Tally {
    fn token(&self) -> Result<String, Fault> {
        kit::setting(&self.preferences, "api_token", "API Token", "Create one in Tally under Settings, API keys.")
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let token = self.token()?;
        let url = format!("https://api.tally.so/{path}");
        let request = || web::Request::get(&url).bearer(&token).header("Accept", "application/json").limit(12 * 1024 * 1024);
        kit::answer(kit::read(request).await?, &[&token])
    }

    async fn patch(&self, path: &str, body: Value, secret: &str) -> Result<(), Fault> {
        let token = self.token()?;
        let request = web::Request::new(Method::PATCH, format!("https://api.tally.so/{path}")).bearer(&token).header("Accept", "application/json").body(web::Body::Json(body));
        kit::answer(kit::write(request).await?, &[&token, secret]).map(|_| ())
    }

    fn draw_forms(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|form| {
                let (key, name) = (id(&form["id"]), show(&form["name"]));
                let target = json!({"id": key, "title": name});
                let edited = kit::stamp(text(form, "updatedAt"));
                let actions = vec![
                    view.action("Submissions", "push", json!({"name": "submissions", "form": target.clone()})),
                    view.action("Update Form", "push", json!({"name": "edit-form", "form": target})),
                    view.action("Open in Tally", "open", format!("https://tally.so/forms/{}", enc(&key))),
                    again.clone(),
                ];
                Row {
                    id: &format!("form-{key}"),
                    title: &name,
                    icon: icon("list", "SecondaryText"),
                    accessories: vec![tag(show(&form["status"]), status_color(text(form, "status"))), note(if edited.is_empty() { edited } else { format!("Edited {edited}") })],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Forms", "Forms you create in Tally appear here.", &[again]);
        Page::new("Forms", kit::list(children, kit::paged("Search forms", screen)))
    }

    fn draw_submissions(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let open = view.action("Open in Tally", "open", format!("https://tally.so/forms/{}/submissions", enc(text(&screen["form"], "id"))));
        let mut children = vec![];
        for submission in array(&screen["rows"]) {
            let answers: Vec<(String, String)> = array(&submission["pairs"]).iter().map(|p| (kit::readable(&p[0]), kit::readable(&p[1]))).collect();
            let mut item = Row {
                id: &format!("submission-{}", id(&submission["id"])),
                title: &id(&submission["id"]),
                icon: icon("text", "SecondaryText"),
                accessories: vec![note(kit::stamp(text(submission, "submittedAt")))],
                keywords: answers.iter().take(20).map(|(_, answer)| kit::short(answer)).collect(),
                actions: vec![open.clone(), again.clone()],
                ..Row::default()
            }
            .build();
            aside(&mut item, &kit::answers(&answers), &[]);
            children.push(item);
        }
        let any = !children.is_empty();
        let children = kit::rows_or(children, "No Submissions", "Nobody has filled in this form yet.", &[open, again]);
        let mut props = kit::paged("Search submissions", screen);
        props["isShowingDetail"] = json!(any);
        Page::new(format!("Submissions of {}", form_name(&screen["form"])), kit::list(children, props))
    }

    fn draw_edit(screen: &Value, view: &mut View) -> Page {
        let (form, settings) = (&screen["item"], &screen["item"]["settings"]);
        let save = view.submit("Save Changes", "save-form", Value::Null);
        let current = text(form, "status");
        let mut statuses = vec!["BLANK", "DRAFT", "PUBLISHED"];
        if !current.is_empty() && !statuses.contains(&current) {
            statuses.push(current);
        }
        let options: Vec<Value> = statuses.iter().map(|s| json!([s, kit::title_case(s)])).collect();
        let on = |name: &str| json!(settings[name] == true);
        let limit = settings["submissionsLimit"].as_u64().map(|n| n.to_string()).unwrap_or_default();
        let protected = screen["protected"] == true;
        let hint = if protected { "Leave empty to keep the current password" } else { "Leave empty for no password" };
        let mut fields = vec![
            field("TextField", "name", "Name", screen, json!(show(&form["name"])), json!({"placeholder": "Form title", "required": true})),
            field("Dropdown", "status", "Status", screen, json!(if current.is_empty() { "BLANK" } else { current }), json!({"options": options})),
            field("Checkbox", "hasProgressBar", "General", screen, on("hasProgressBar"), json!({"label": "Progress bar", "info": "Shows people how much of the form is done"})),
            field("Checkbox", "hasSelfEmailNotifications", "Email", screen, on("hasSelfEmailNotifications"), json!({"label": "Notify me by email", "info": "Sends you an email for every new submission"})),
            field("PasswordField", "passwordSecret", "New password", screen, json!(""), json!({"placeholder": hint, "info": "People must enter it before they can fill in the form"})),
        ];
        if protected {
            fields.push(field("Checkbox", "removePassword", "Password", screen, json!(false), json!({"label": "Remove the current password"})));
        }
        fields.extend([
            field("Checkbox", "isClosed", "Access", screen, on("isClosed"), json!({"label": "Close form", "info": "Nobody can fill in a closed form"})),
            field("TextField", "submissionsLimit", "Limit submissions", screen, json!(limit), json!({"placeholder": "No limit", "info": "The form closes after this many submissions"})),
            field("Checkbox", "pageAutoJump", "Behavior", screen, on("pageAutoJump"), json!({"label": "Go to the next page by itself", "info": "Works for pages with a single choice question"})),
            field("Checkbox", "saveForLater", "", screen, on("saveForLater"), json!({"label": "Save unfinished answers", "info": "Answers stay in the browser of the person who fills in the form"})),
        ]);
        Page::new(format!("Update {}", form_name(&screen["form"])), kit::form(fields, vec![save]))
    }

    fn draw_workspaces(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|space| {
                let (key, name) = (id(&space["id"]), workspace_name(space));
                let actions = vec![
                    view.action("Open in Tally", "open", format!("https://tally.so/workspaces/{}", enc(&key))),
                    view.action("Rename Workspace", "push", json!({"name": "rename", "id": key, "title": name})),
                    again.clone(),
                ];
                let count = |key: &str, one: &str| match array(&space[key]).len() {
                    1 => format!("1 {one}"),
                    n => format!("{n} {one}s"),
                };
                let accessories = vec![note(count("members", "member")), note(count("invites", "invite"))];
                Row { id: &format!("workspace-{key}"), title: &name, icon: icon("folder", "SecondaryText"), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        let children = kit::rows_or(children, "No Workspaces", "Your Tally account has no workspaces.", &[again]);
        Page::new("Workspaces", kit::list(children, kit::paged("Search workspaces", screen)))
    }

    async fn save_form(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let values = &payload["formValues"];
        let mut errors = vec![];
        if text(values, "name").trim().is_empty() {
            errors.push(("name", "Enter a name".into()));
        }
        let limit = limit(text(values, "submissionsLimit")).unwrap_or_else(|error| {
            errors.push(("submissionsLimit", error));
            None
        });
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let path = format!("forms/{}", enc(text(&screen["form"], "id")));
        // Read again: the password is not kept here, and somebody may have changed the form.
        let current = self.get(&path).await?;
        let body = update(&current, values, limit);
        let mut effects = vec![];
        if !body["status"].is_null() {
            effects.push(format!("Its status changes from {} to {}.", kit::title_case(text(&current, "status")), kit::title_case(text(values, "status"))));
        }
        if values["isClosed"] == true && current["settings"]["isClosed"] != true {
            effects.push("People can no longer fill it in.".into());
        }
        if !effects.is_empty() && !kit::confirm(ctx, "Change who can use this form?", &effects.join(" "), "Save Changes").await? {
            return Ok(After::Redraw);
        }
        self.patch(&path, body, text(values, "passwordSecret")).await?;
        Ok(After::Done("Form Updated".into(), ui::clean_line(text(values, "name"), 200)))
    }
}

fn form_name(form: &Value) -> String {
    [show(&form["title"]), "Untitled".into()].into_iter().find(|s| !s.is_empty()).unwrap_or_default()
}

fn workspace_name(space: &Value) -> String {
    [show(&space["name"]), "My workspace".into()].into_iter().find(|s| !s.is_empty()).unwrap_or_default()
}

impl App for Tally {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let page = kit::page_number(screen);
        let form = enc(text(&screen["form"], "id"));
        let (body, rows) = match text(screen, "name") {
            "rename" => return Ok(()),
            "edit-form" => {
                let mut item = self.get(&format!("forms/{form}")).await?;
                if !item["settings"].is_object() {
                    return Err("Tally sent an answer this extension does not understand".into());
                }
                // The password must not reach the view or the session state.
                let password = item["settings"]["password"].take();
                screen["protected"] = json!(password.as_str().is_some_and(|p| !p.is_empty()));
                screen["item"] = json!({"name": item["name"], "status": item["status"], "settings": item["settings"]});
                return Ok(());
            }
            "submissions" => {
                let body = self.get(&format!("forms/{form}/submissions?page={page}")).await?;
                let rows = kit::listed(&body, "/submissions")?;
                let rows = rows.iter().map(|s| json!({"id": s["id"], "submittedAt": s["submittedAt"], "pairs": pairs(&body["questions"], s)})).collect();
                (body, rows)
            }
            name => {
                let body = self.get(&format!("{name}?page={page}&limit=50")).await?;
                let rows = kit::listed(&body, "/items")?;
                (body, rows)
            }
        };
        screen["more"] = if body["hasMore"] == true { json!(page + 1) } else { Value::Null };
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "submissions" => Self::draw_submissions(screen, view),
            "edit-form" => Self::draw_edit(screen, view),
            "workspaces" => Self::draw_workspaces(screen, view),
            "rename" => {
                let save = view.submit("Rename Workspace", "save-workspace", Value::Null);
                let name = field("TextField", "name", "Workspace name", screen, screen["title"].clone(), json!({"placeholder": "My workspace", "required": true}));
                Page::new("Rename Workspace", kit::form(vec![name], vec![save]))
            }
            _ => Self::draw_forms(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save-form" => self.save_form(ctx, payload, screen).await,
            "save-workspace" => {
                let name = ui::clean_line(text(&payload["formValues"], "name"), 200);
                if name.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
                }
                kit::typed(screen, payload);
                self.patch(&format!("workspaces/{}", enc(text(screen, "id"))), json!({"name": name}), "").await?;
                Ok(After::Done("Workspace Renamed".into(), format!("{} is now {name}", text(screen, "title"))))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Tally { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_a_whole_number_or_nothing() {
        assert_eq!(limit(" "), Ok(None));
        assert_eq!(limit(" 12 "), Ok(Some(12)));
        for bad in ["0", "-1", "1.5", "много"] {
            assert!(limit(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_empty_password_field_keeps_the_password() {
        let current = json!({"status": "DRAFT", "settings": {"password": "old"}});
        let body = update(&current, &json!({"name": " A ", "status": "DRAFT", "passwordSecret": "", "isClosed": true}), None);
        assert_eq!(body["name"], "A");
        assert!(body.get("status").is_none());
        assert_eq!(body["settings"]["password"], "old");
        assert_eq!((&body["settings"]["isClosed"], &body["settings"]["saveForLater"]), (&json!(true), &json!(false)));
        assert_eq!(update(&current, &json!({"passwordSecret": "new"}), None)["settings"]["password"], "new");
        assert_eq!(update(&current, &json!({"passwordSecret": "new", "removePassword": true}), Some(3))["settings"]["password"], Value::Null);
        assert_eq!(update(&current, &json!({"status": "PUBLISHED"}), Some(3))["status"], "PUBLISHED");
    }

    #[test]
    fn answers_find_their_question() {
        let questions = json!([{"id": "q1", "title": "Имя"}]);
        let submission = json!({"responses": [{"questionId": "q1", "answer": ["a", "b"]}, {"questionId": "q2", "answer": 5, "formattedAnswer": "five"}]});
        assert_eq!(pairs(&questions, &submission), [json!(["Имя", "a, b"]), json!(["Unknown question", "five"])]);
    }
}
