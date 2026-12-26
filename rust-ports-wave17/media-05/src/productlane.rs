//! Productlane: writes customer feedback into the user's workspace.
//!
//! Productlane switched its first API off, so this uses the second one, where an insight is a
//! "thread". The key travels only in the Authorization header.
use crate::kit::{self, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const THREADS: &str = "https://productlane.com/api/v2/threads";
const PAIN: [(&str, &str); 4] = [("UNKNOWN", "Unknown"), ("LOW", "Low"), ("MEDIUM", "Medium"), ("HIGH", "High")];
const STATES: [(&str, &str); 3] = [("NEW", "New"), ("PROCESSED", "Processed"), ("COMPLETED", "Completed")];

struct Productlane {
    key: String,
    email: String,
}

/// The API takes the text as HTML.
fn html(text: &str) -> String {
    let safe = ui::bounded(text, 200_000).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    safe.split("\n\n").filter(|part| !part.trim().is_empty()).map(|part| format!("<p>{}</p>", part.trim_matches('\n').replace('\n', "<br>"))).collect()
}

fn looks_like_mail(text: &str) -> bool {
    let whole = !text.chars().any(|c| c.is_whitespace() || c.is_control());
    whole && text.len() <= 320 && text.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains('@'))
}

/// One of the listed values, or the first.
fn pick(options: &[(&'static str, &str)], value: &str) -> &'static str {
    options.iter().map(|(known, _)| *known).find(|known| *known == value).unwrap_or(options[0].0)
}

impl Productlane {
    fn judge(&self, reply: web::Reply) -> Result<Value, Fault> {
        let status = reply.status;
        let code = reply.json().map(|body| ui::text(&body["error"], "code").to_owned()).unwrap_or_default();
        let judged = kit::judge_with(reply, "Productlane", &[&self.key], |body| {
            let error = &body["error"];
            let details: Vec<&str> = kit::array(&error["details"]).iter().filter_map(|one| one["message"].as_str()).take(3).collect();
            format!("{} {}", ui::text(error, "message"), details.join(" "))
        });
        judged.map_err(|fault| match (status, code.as_str()) {
            (410, _) | (_, "unsupported_key_version") => Fault::setup("Old API Key", "Productlane no longer accepts this key. Create a new one in Productlane under Settings → API and enter it in the settings here."),
            (_, "scope_required") => Fault::setup("The Key May Not Write", "This key is not allowed to create threads. Give it the scope “threads:write” in Productlane under Settings → API."),
            _ => fault,
        })
    }

    fn request(&self, method: reqwest::Method, address: String, body: Value) -> web::Request {
        web::Request::new(method, address).body(web::Body::Json(body)).bearer(&self.key).timeout(30)
    }

    async fn submit(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (text, email) = (kit::given(payload, "text"), kit::given(payload, "email"));
        let mut errors = vec![];
        if text.is_empty() {
            errors.push(("text", "Write the feedback first".to_owned()));
        }
        if !email.is_empty() && !looks_like_mail(email) {
            errors.push(("email", "This is not an e-mail address".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        if self.key.trim().is_empty() {
            return Err(Fault::setup("API Key Missing", "Enter your Productlane API key in the settings."));
        }
        let state = pick(&STATES, kit::given(payload, "state"));
        let mut body = json!({
            "text": html(text), "pain_level": pick(&PAIN, kit::given(payload, "painLevel")),
            "status": if state == "NEW" { "open" } else { "done" }, "notify": {"email": false},
        });
        if !email.is_empty() {
            body["contact_email"] = json!(email);
        }
        let thread = self.judge(kit::write(self.request(reqwest::Method::POST, THREADS.into(), body)).await?)?;
        let id = kit::id(&thread["id"]);
        // From here on the insight exists, so the form is gone whatever happens next.
        *screen = json!({"kind": "finished"});
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            screen["notes"] = json!("Productlane did not say where to find it.");
            return kit::said("Insight Submitted", "");
        }
        let page = format!("https://productlane.com/feedback/{id}");
        screen["page"] = json!(page);
        let mut notes = vec![];
        if state == "COMPLETED" {
            // Only a change of an existing thread can ask for this.
            let change = self.request(reqwest::Method::PATCH, format!("{THREADS}/{id}"), json!({"status": "done", "closed_loop": true}));
            if kit::write(change).await.map_err(Fault::from).and_then(|reply| self.judge(reply)).is_err() {
                notes.push("It is marked as processed, because Productlane refused to mark it as completed.");
            }
        }
        let copied = sdk::copy(ctx, &page).await.and_then(|reply| ui::checked(reply, "not copied")).is_ok();
        notes.push(if copied { "Its address is on the clipboard." } else { "Its address could not be copied." });
        screen["notes"] = json!(notes.join(" "));
        kit::said("Insight Submitted", notes.join(" "))
    }
}

impl App for Productlane {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        if self.key.trim().is_empty() {
            return Err(Fault::setup("API Key Missing", "Create a key in Productlane under Settings → API and enter it in the settings."));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "finished" {
            return kit::finished_page("Insight Submitted", ui::text(screen, "notes"), "Submit Another Insight", view, |view| match screen["page"].as_str() {
                Some(page) => vec![view.action("Open Insight", "open", page), kit::copy(view, "Copy Address", page, "Address Copied")],
                None => vec![],
            });
        }
        let options = |all: &[(&str, &str)]| all.iter().map(|(value, title)| json!([value, title])).collect::<Vec<_>>();
        let actions = vec![view.submit("Submit Insight", "submit", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        let fields = vec![
            kit::field("TextArea", "text", "Feedback", screen, json!(""), json!({"placeholder": "What did the customer say?", "autoFocus": true})),
            ui::node("Form.Separator", json!({}), vec![]),
            kit::field("TextField", "email", "E-mail", screen, json!(self.email.trim()), json!({"placeholder": "Who said it"})),
            kit::field("Dropdown", "painLevel", "Pain Level", screen, json!("UNKNOWN"), json!({"options": options(&PAIN)})),
            kit::field("Dropdown", "state", "State", screen, json!("NEW"), json!({"options": options(&STATES)})),
        ];
        Page::new("Submit Insight", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "submit" => self.submit(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let get = |name: &str| ui::text(&payload["preferences"], name).to_owned();
    kit::serve(&Productlane { key: get("apiKey"), email: get("email") }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_harmless_html() {
        assert_eq!(html("a <b> & c\nd\n\n\nе 🙂"), "<p>a &lt;b&gt; &amp; c<br>d</p><p>е 🙂</p>");
        assert_eq!(html(" "), "");
    }

    #[test]
    fn addresses_and_choices_are_checked() {
        for (text, fine) in [("a@b.example", true), ("a@b", false), ("@b.example", false), ("a b@c.example", false), ("a@b@c.example", false), ("a@.example", false)] {
            assert_eq!(looks_like_mail(text), fine, "{text}");
        }
        assert_eq!((pick(&PAIN, "HIGH"), pick(&PAIN, "x")), ("HIGH", "UNKNOWN"));
    }
}
