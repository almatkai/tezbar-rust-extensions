//! Checks one mail address with the mailboxlayer service.
//!
//! The service takes its key only in the address of the request. So that address is never shown,
//! and only the HTTPS end point is used, which every plan includes.
use crate::kit::{self, text, App, Fact, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "mailboxlayer";
const DASHBOARD: (&str, &str) = ("Open mailboxlayer", "https://mailboxlayer.com/dashboard");

struct Check;

/// What the service says about a refused request. Its own explanation can repeat parts of the
/// request, so only the code and the type are used.
fn refusal(error: &Value) -> Fault {
    let (code, kind) = (error["code"].as_u64().unwrap_or_default(), kit::show(&error["type"]));
    match code {
        101 | 102 => Fault::setup("Access Key Not Accepted", "mailboxlayer does not know this access key. Check it in the extension settings.").link(DASHBOARD.0, DASHBOARD.1),
        104 => Fault::titled("Monthly Limit Reached", "Your mailboxlayer plan has no requests left this month.").link(DASHBOARD.0, DASHBOARD.1),
        105 | 310 => Fault::titled("Not in Your Plan", "Your mailboxlayer plan does not include this kind of check."),
        106 | 429 => Fault::titled("Too Many Requests", "mailboxlayer limits how often it can be asked. Wait a minute, then try again."),
        210 | 211 => Fault::titled("Not an Email Address", "mailboxlayer cannot check this text. Look for a typing mistake."),
        999 => Fault::titled("The Check Took Too Long", "The mail server behind this address did not answer in time. Try again, or turn off the SMTP check in the settings."),
        _ => Fault::titled("Check Refused", format!("mailboxlayer answered with error {code}{}.", if kind.is_empty() { String::new() } else { format!(" ({kind})") })),
    }
}

fn yes(value: &Value) -> String {
    match value.as_bool() {
        Some(true) => "✓ Yes".into(),
        Some(false) => "✗ No".into(),
        None => "Not checked".into(),
    }
}

impl App for Check {
    fn home(&self, _command: &str, payload: &Value) -> Value {
        json!({"email": kit::show(&payload["argumentValues"]["email"])})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let email = text(screen, "email").to_owned();
        if email.is_empty() || email.len() > 320 {
            return Err(Fault::titled("Email Address Needed", "Give the command the address you want to check."));
        }
        let needed = "Put the access key of your mailboxlayer account into the extension settings.";
        let key = kit::setting(&payload["preferences"], "access_key").filter(|key| kit::printable(key)).ok_or_else(|| Fault::setup("Access Key Needed", needed).link(DASHBOARD.0, DASHBOARD.1))?;
        let smtp = if payload["preferences"]["smtp_check"] == false { "0" } else { "1" };
        let url = kit::address("https://apilayer.net/api/check", &[("access_key", key), ("email", &email), ("smtp", smtp)]);
        let reply = kit::read(|| Request::get(&url).limit(256 * 1024).timeout(16)).await?;
        // A refusal has a reason in its body, with any status.
        let answer = reply.json().unwrap_or_default();
        if answer["error"].is_object() {
            return Err(refusal(&answer["error"]));
        }
        let answer = kit::judge(&reply, SERVICE)?;
        if !answer["format_valid"].is_boolean() {
            return Err(kit::unreadable(SERVICE));
        }
        screen["answer"] = answer;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (email, answer) = (text(screen, "email"), &screen["answer"]);
        let good = answer["format_valid"] == true && answer["mx_found"] != false && answer["smtp_check"] != false;
        let verdict = if good { "✅ Nothing speaks against this address." } else { "⚠️ Mail to this address will probably not arrive." };
        let mut body = format!("# {}\n\n{verdict}", ui::escape_markdown(email));
        let guess = kit::show(&answer["did_you_mean"]);
        if !guess.is_empty() {
            body += &format!("\n\nDid you mean **{}**?", ui::escape_markdown(&guess));
        }
        if let Some(score) = answer["score"].as_f64() {
            body += &format!("\n\nQuality score: {:.0} of 100", score * 100.0);
        }
        let domain = kit::show(&answer["domain"]);
        let tag = |name: &str, value: &Value| match value.as_bool() {
            Some(true) => (format!("✓ {name}"), "green"),
            Some(false) => (format!("✗ {name}"), "red"),
            None => (format!("{name}: not checked"), ""),
        };
        let facts = vec![
            Fact::Label("Email", kit::show(&answer["email"])),
            Fact::Label("Did You Mean?", if guess.is_empty() { "–".into() } else { guess.clone() }),
            Fact::Label("User", kit::show(&answer["user"])),
            Fact::Link("Domain", domain.clone(), format!("https://{domain}")),
            Fact::Line,
            Fact::Label("Valid Format", yes(&answer["format_valid"])),
            Fact::Label("Role", yes(&answer["role"])),
            Fact::Label("Disposable", yes(&answer["disposable"])),
            Fact::Label("Free", yes(&answer["free"])),
            Fact::Tags("SMTP", vec![tag("SMTP check", &answer["smtp_check"]), tag("MX records", &answer["mx_found"]), tag("Catch-all", &answer["catch_all"])]),
        ];
        let mut actions = vec![view.action("Check Again", "refresh", Value::Null), kit::copy(view, "Copy Email Address", email, "Address copied")];
        if !guess.is_empty() {
            actions.push(kit::copy(view, "Copy Suggested Address", &guess, "Address copied"));
        }
        ("Validate Email Address".into(), kit::detail(&body, facts, actions))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Check, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_say_what_to_do_and_repeat_nothing() {
        let fault = refusal(&json!({"code": 101, "type": "invalid_access_key", "info": "key abc"}));
        assert!(fault.settings && !fault.message.contains("abc"));
        assert!(refusal(&json!({"code": 104})).title.contains("Limit") && refusal(&json!({"code": 211})).title.contains("Not an Email"));
        assert_eq!(refusal(&json!({"code": 7, "type": "odd"})).message, "mailboxlayer answered with error 7 (odd).");
        assert_eq!(refusal(&json!("x")).message, "mailboxlayer answered with error 0.");
        assert_eq!([yes(&json!(true)), yes(&json!(false)), yes(&Value::Null)], ["✓ Yes", "✗ No", "Not checked"]);
    }
}
