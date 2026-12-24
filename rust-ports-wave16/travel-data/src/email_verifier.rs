//! Email Verifier: what AfterShip's public checker knows about one email address.
use crate::shared::{self, Panel, Problem, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const CHECK: &str = "https://websites.automizely.com/v1/public/email-verify";
const PROJECT: &str = "https://github.com/AfterShip/email-verifier";

async fn check(email: &str) -> Result<Value, Problem> {
    if email.is_empty() {
        return Err("Type an email address after the command name.".into());
    }
    let reply = web::Request::post(CHECK, json!({"emails": [email]})).send().await?;
    let answer = shared::answer(reply, "")?;
    let result = &answer["data"][0];
    match result["syntax"].is_object() {
        true => Ok(result.clone()),
        false => Err("The service sent no result for this address".into()),
    }
}

fn answer(value: &Value) -> String {
    match value {
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::String(text) if !text.trim().is_empty() => shared::capital(&ui::clean_line(text, 100)),
        _ => "Unknown".into(),
    }
}

fn markdown(result: &Value) -> String {
    let syntax = &result["syntax"];
    let mut lines = vec![("Written correctly", answer(&syntax["valid"]))];
    if syntax["valid"] == true {
        lines.push(("User name", ui::text(syntax, "username").into()));
        lines.push(("Domain", ui::text(syntax, "domain").into()));
    }
    for (title, key) in [
        ("The domain accepts mail (MX records)", "has_mx_records"),
        ("Free email provider", "free"),
        ("Reachable", "reachable"),
        ("Bounces", "bounce"),
        ("Disposable address", "disposable"),
        ("Role account, such as info@", "role_account"),
    ] {
        lines.push((title, answer(&result[key])));
    }
    let suggestion = ui::text(result, "suggestion");
    if !suggestion.is_empty() {
        lines.push(("Did you mean", suggestion.into()));
    }
    let lines: Vec<String> = lines.iter().map(|(title, text)| format!("- {title}: **{}**", shared::safe(text))).collect();
    format!("# {}\n\n{}", shared::safe(ui::text(result, "email")), lines.join("\n"))
}

fn show(state: &mut Value) -> Value {
    let result = state["result"]["data"].clone();
    if !result.is_object() {
        return shared::failure(state, "Email Result", "Could not check this address");
    }
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Copy JSON Result", "copy", serde_json::to_string_pretty(&result).unwrap_or_default())];
    let email = ui::text(&result, "email");
    let mut panel = Panel::detail();
    panel.link("Checked with", "AfterShip email-verifier", PROJECT);
    if let Some(mail) = shared::mail_link(email, "", "") {
        panel.link("Send email", email, &mail);
        actions.push(view.action("Send Email", "mail", mail));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let root = panel.page(&markdown(&result), &actions);
    shared::finish(view, state, "Email Result", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if verb == "refresh" {
        *state = json!({"result": shared::outcome(check(&shared::argument(payload, "email")).await)});
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_read_aloud() {
        let result = json!({"email": "a*b@c.d", "syntax": {"valid": true, "username": "a*b", "domain": "c.d"}, "reachable": "unknown",
            "free": false, "bounce": true, "disposable": null, "suggestion": "c.de"});
        let text = markdown(&result);
        for line in [
            "# a\\*b@c\\.d",
            "User name: **a\\*b**",
            "Reachable: **Unknown**",
            "Free email provider: **No**",
            "Bounces: **Yes**",
            "Disposable address: **Unknown**",
            "Did you mean: **c\\.de**",
        ] {
            assert!(text.contains(line), "{line} in {text}");
        }
        let wrong = markdown(&json!({"email": "x", "syntax": {"valid": false, "username": "x"}}));
        assert!(wrong.contains("Written correctly: **No**") && !wrong.contains("User name"), "{wrong}");
    }
}
