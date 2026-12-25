//! Dash Off: sends the selected text, or a short note, with your own Gmail account.
use crate::{
    google::{self, App, Fail, Gate},
    kit::{self, Panel, Step, View},
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const APP: App = App {
    title: "Dash Off",
    preference: "googleClientId",
    scope: "https://www.googleapis.com/auth/gmail.send",
    api: "Gmail API",
    purpose: "Dash Off sends e-mail from your Gmail account. It cannot read your mail.",
};
const SEND: &str = "https://gmail.googleapis.com/gmail/v1/users/me/messages/send";
const MOST_ADDRESSES: usize = 100;

// ---- The message ----

/// The addresses in a list with commas, each one once.
fn addresses(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    for address in text.split([',', ';', '\n']).map(str::trim).filter(|address| !address.is_empty()) {
        let good = address.split_once('@').is_some_and(|(name, domain)| {
            let odd = |c: char| !c.is_ascii_graphic() || "@,;:<>()[]\\\"".contains(c);
            !name.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !name.contains(odd) && !domain.contains(odd)
        });
        if !good || address.len() > 254 {
            return Err(format!("\"{}\" is not an email address", kit::clip(&kit::line(address), 60)));
        }
        if !out.iter().any(|known| known.eq_ignore_ascii_case(address)) {
            out.push(address.to_owned());
        }
    }
    if out.len() > MOST_ADDRESSES { Err(format!("An email can go to at most {MOST_ADDRESSES} addresses")) } else { Ok(out) }
}

struct Mail {
    to: String,
    bcc: Vec<String>,
    subject: String,
    body: String,
}

impl Mail {
    /// The first address is the recipient; the others get a blind copy.
    fn new(mut all: Vec<String>, subject: &str, body: &str) -> Result<Self, String> {
        if all.is_empty() {
            return Err("Missing recipient. Choose or enter at least one address.".into());
        }
        if body.trim().is_empty() {
            return Err("The message is empty".into());
        }
        let to = all.remove(0);
        Ok(Self { to, bcc: all, subject: ui::clean_line(subject, 500), body: body.to_owned() })
    }

    /// The message as it travels, with short lines of plain ASCII only.
    fn source(&self) -> String {
        let mut out = format!("To: {}\r\n", self.to);
        if !self.bcc.is_empty() {
            out += &format!("Bcc: {}\r\n", self.bcc.join(",\r\n "));
        }
        let mut words = vec![String::new()];
        for c in self.subject.chars() {
            // One encoded word may have 75 characters.
            if words.last().is_some_and(|word| word.len() + c.len_utf8() > 42) {
                words.push(String::new());
            }
            if let Some(word) = words.last_mut() {
                word.push(c);
            }
        }
        let words: Vec<String> = words.iter().map(|word| format!("=?UTF-8?B?{}?=", STANDARD.encode(word))).collect();
        out += &format!("Subject: {}\r\nMIME-Version: 1.0\r\n", words.join("\r\n "));
        out += "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n";
        let body = STANDARD.encode(self.body.lines().collect::<Vec<_>>().join("\r\n"));
        let lines: Vec<&str> = body.as_bytes().chunks(76).filter_map(|line| std::str::from_utf8(line).ok()).collect();
        out + &lines.join("\r\n")
    }

    fn everyone(&self) -> String {
        std::iter::once(&self.to).chain(&self.bcc).map(String::as_str).collect::<Vec<_>>().join(", ")
    }

    /// Asks and sends. `false` when the user decided against it.
    async fn send(&self, ctx: &ExtensionContext, payload: &Value) -> Result<bool, Fail> {
        let text = format!("To: {}\nSubject: {}\n\n{}", self.everyone(), self.subject, kit::clip(&self.body, 600));
        if !kit::confirm(ctx, "Send this email?", &text, "Send").await? {
            return Ok(false);
        }
        let raw = URL_SAFE_NO_PAD.encode(self.source());
        google::send(ctx, &APP, payload, || Request::post(SEND, json!({"raw": raw})).timeout(60)).await.map(|_| true)
    }
}

/// What went wrong. Without an answer from Gmail nobody knows whether the message is on its way.
fn problem(fail: Fail) -> String {
    match fail {
        Fail::SignIn => "Google no longer accepts the saved sign-in. Open Compose Email to sign in again.".into(),
        Fail::Other(failure) if failure.waited() => format!("{} Look into your sent mail before you try again.", failure.text),
        Fail::Other(failure) => failure.text,
    }
}

// ---- Just Send ----

async fn just_send(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let text = kit::selection(ctx).await.ok_or("No text is selected. Select some text, or write in Compose Email.")?;
    let mail = Mail::new(addresses(&kit::preference(payload, "defaultAddresses"))?, &kit::preference(payload, "defaultSubject"), &text)?;
    // Without a sign-in there is no reason to ask whether to send.
    match google::token(ctx, &APP, payload, false).await {
        Err(Fail::SignIn) => return Err("Sign in to Google first: open Compose Email".into()),
        other => other.map_err(problem)?,
    };
    Ok(if mail.send(ctx, payload).await.map_err(problem)? { ui::hud("Email sent") } else { sdk::unchanged() })
}

// ---- Compose Email ----

fn form_view(payload: &Value, state: &mut Value) -> Value {
    let (screen, mut view) = (kit::top(state), View::default());
    let number = screen["n"].as_i64().unwrap_or(0);
    let actions = [view.send("Send", "send", Value::Null), view.danger("Sign Out of Google", "google-out", Value::Null)];
    let mut fields = vec![];
    match addresses(&kit::preference(payload, "defaultAddresses")) {
        Ok(all) => {
            for (at, address) in all.iter().enumerate() {
                fields.push(kit::checkbox(&format!("to-{at}-{number}"), if at == 0 { "Default Recipients" } else { "" }, address, at == 0));
            }
        }
        Err(reason) => fields.push(kit::remark("Default Recipients", &format!("{reason}. Correct it in the extension settings."))),
    }
    fields.push(kit::field("TextField", &format!("bcc-{number}"), "BCC", "", "anna@example.com, ben@example.com"));
    fields.push(kit::field("TextField", &format!("subject-{number}"), "Subject", &kit::preference(payload, "defaultSubject"), ""));
    fields.push(kit::field("TextArea", &format!("note-{number}"), "Message", ui::text(&screen, "text"), "A note to myself"));
    kit::finish(state, view, "Compose Email", kit::form(&actions, fields))
}

/// The message in the form.
fn written(payload: &Value, state: &Value) -> Result<Mail, String> {
    let number = kit::top(state)["n"].as_i64().unwrap_or(0);
    let defaults = addresses(&kit::preference(payload, "defaultAddresses")).unwrap_or_default();
    let ticked = defaults.into_iter().enumerate().filter(|(at, _)| payload["formValues"][format!("to-{at}-{number}")] == true);
    let mut all: Vec<String> = ticked.map(|(_, address)| address).collect();
    all.extend(addresses(ui::text(&payload["formValues"], &format!("bcc-{number}")))?);
    let all = addresses(&all.join(","))?;
    Mail::new(all, &kit::entered_line(payload, &format!("subject-{number}")), &kit::entered(payload, &format!("note-{number}")))
}

async fn compose(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let op = match google::gate(ctx, &APP, op, payload, state).await {
        Gate::Reply(reply) => return reply,
        Gate::Open => "extension:run-command",
        Gate::Pass => op,
    };
    let mut root = json!({"screen": "form", "n": 0, "text": ""});
    if op == "extension:run-command" {
        root["text"] = json!(kit::selection(ctx).await.unwrap_or_default());
    }
    let verb = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => String::new(),
        Step::Verb(verb, _) => verb,
    };
    match verb.as_str() {
        "send" => {
            let mail = written(payload, state)?;
            match mail.send(ctx, payload).await {
                Ok(true) => {}
                Ok(false) => return Ok(sdk::unchanged()),
                Err(Fail::SignIn) => return Ok(google::expired(&APP, state)),
                Err(other) => return Err(problem(other)),
            }
            // The form goes away, so that a second press cannot send the message again.
            let next = kit::top(state)["n"].as_i64().unwrap_or(0) + 1;
            kit::restart(state, json!({"screen": "sent", "n": next, "to": mail.everyone()}));
        }
        "another" => kit::change_top(state, &json!({"screen": "form", "text": ""})),
        _ => {}
    }
    let screen = kit::top(state);
    if screen["screen"] != "sent" {
        return Ok(form_view(payload, state));
    }
    let mut view = View::default();
    let actions = [view.act("Write Another", "another", Value::Null)];
    Ok(kit::message(state, view, "Email Sent", &format!("To {}", ui::text(&screen, "to")), &actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("email-selected-text", "extension:run-command") => just_send(ctx, payload).await,
        ("email-selected-text", _) => Ok(sdk::unchanged()),
        _ => compose(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        assert_eq!(addresses(" a@b.co, c+d@e.org;A@B.co\n").unwrap(), ["a@b.co", "c+d@e.org"]);
        assert!(addresses(" , ").unwrap().is_empty());
        for bad in ["a", "@b.co", "a@b", "a@b.co\u{0}", "a b@c.de", "A <a@b.co>", "a@b@c.de", "a@.co", "a@b.", "я@b.co", "a@b.co\r"] {
            assert_eq!(addresses(bad).is_err(), bad != "a@b.co\r", "{bad:?}");
        }
        let many = (0..=MOST_ADDRESSES).map(|n| format!("a{n}@b.co")).collect::<Vec<_>>().join(",");
        assert!(addresses(&many).is_err());
    }

    #[test]
    fn a_message_cannot_add_headers() {
        let all = vec!["a@b.co".to_owned(), "c@d.co".into(), "e@f.co".into()];
        let mail = Mail::new(all, "Привет\r\nCc: x@y.z 👋 и ещё очень длинная тема письма", "раз\nCc: x@y.z").unwrap();
        let source = mail.source();
        let (head, body) = source.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("To: a@b.co\r\nBcc: c@d.co,\r\n e@f.co\r\nSubject: =?UTF-8?B?"), "{head}");
        assert!(source.is_ascii() && !head.contains("Cc: x") && source.lines().all(|line| line.len() <= 78), "{source}");
        let words = head.split("=?UTF-8?B?").skip(1).filter_map(|word| STANDARD.decode(word.split('?').next()?).ok());
        let subject: String = words.map(|word| String::from_utf8(word).unwrap()).collect();
        assert_eq!(subject, mail.subject);
        assert_eq!(STANDARD.decode(body.replace("\r\n", "")).unwrap(), "раз\r\nCc: x@y.z".as_bytes());
    }

    #[test]
    fn a_message_needs_a_recipient_and_a_text() {
        assert!(Mail::new(vec![], "s", "b").is_err_and(|text| text.contains("recipient")));
        assert!(Mail::new(vec!["a@b.co".into()], "s", " \n").is_err());
        assert_eq!(Mail::new(vec!["a@b.co".into()], "", "b").unwrap().everyone(), "a@b.co");
    }
}
