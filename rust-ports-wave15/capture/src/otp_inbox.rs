//! Finds verification codes in the Gmail messages of the last ten minutes. Messages are only
//! read, stay in memory while the command is open, and are never stored.
use crate::google::{self, App, Fail, Gate};
use crate::shared::{self, ACTION, REFRESH};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;
use tokio::task::JoinSet;

const APP: App = App {
    title: "OTP Inbox",
    preference: "clientId",
    scope: "https://www.googleapis.com/auth/gmail.readonly",
    api: "Gmail API",
    purpose: "Tezbar reads your ten newest Gmail messages to find verification codes. It cannot change or send mail.",
};
const MESSAGES: &str = "https://gmail.googleapis.com/gmail/v1/users/me/messages";
const COUNT: usize = 10;
const MAX_AGE_MINUTES: i64 = 10;
const KEYWORDS: &str = "login,log in,sign in,register,sign up,verify,authentication,otp,verification,2fa";
/// Words that stand near a code. The list covers more languages than the keywords above.
const CODE_WORDS: [&str; 14] = [
    "code", "codes", "otp", "pin", "passcode", "password", "token", "verification", "код", "кода", "пароль", "código", "kod", "codice",
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    match google::gate(ctx, &APP, op, payload, state).await {
        Gate::Reply(reply) => return reply,
        Gate::Open => return Ok(load(ctx, payload, state).await),
        Gate::Pass => {}
    }
    match (op, route) {
        // An open message stays open.
        (REFRESH, _) if state["open"].is_null() => Ok(load(ctx, payload, state).await),
        (ACTION, Some((verb, data))) => match verb.as_str() {
            "paste" => {
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": data["code"]})).await;
                reply.and_then(|reply| ui::checked(reply, "")).map_err(|_| "Tezbar could not paste the code")?;
                Ok(sdk::no_view(&format!("Pasted the code from {}", ui::text(&data, "name"))))
            }
            "show" => {
                state["open"] = data;
                Ok(draw(payload, state))
            }
            "back" => {
                state["open"] = Value::Null;
                Ok(draw(payload, state))
            }
            _ => Ok(load(ctx, payload, state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

// ---------------------------------------------------------------- reading mail

async fn load(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    match messages(ctx, payload).await {
        Ok(found) => {
            *state = json!({"messages": found});
            draw(payload, state)
        }
        Err(Fail::SignIn) => google::expired(&APP, state),
        Err(Fail::Other(failure)) => {
            *state = json!({});
            shared::failed(state, APP.title, &failure.text, false)
        }
    }
}

async fn messages(ctx: &ExtensionContext, payload: &Value) -> Result<Vec<Value>, Fail> {
    let list = google::send(ctx, &APP, payload, || Request::get(format!("{MESSAGES}?maxResults={COUNT}"))).await?;
    let token = google::token(ctx, &APP, payload, false).await?;
    let mut running = JoinSet::new();
    for message in shared::list(&list["messages"]).iter().take(COUNT) {
        let address = format!("{MESSAGES}/{}?format=full", sdk::encode_component(ui::text(message, "id")));
        let (request, token) = (Request::get(address).bearer(&token).limit(16 * 1024 * 1024), token.clone());
        running.spawn(async move { shared::fetch(request, "Google", &[&token]).await });
    }
    let own = shared::pref(payload, "emailFilterKeywords");
    let words = keywords(&own);
    let now = Utc::now();
    let (mut found, mut problem, mut answers) = (vec![], None, 0);
    while let Some(done) = running.join_next().await {
        match done.unwrap_or_else(|_| Err("Reading the messages was interrupted.".into())) {
            Ok(message) => {
                answers += 1;
                found.extend(read_message(&message, &words, now));
            }
            Err(failure) => problem = Some(failure),
        }
    }
    if let Some(problem) = problem.filter(|_| answers == 0) {
        return Err(google::explain(&APP, problem).into());
    }
    found.sort_by_key(|message| std::cmp::Reverse(message["at"].as_i64()));
    Ok(found)
}

fn keywords(own: &str) -> Vec<String> {
    let split = |text: &str| -> Vec<String> {
        text.split(',').map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).collect()
    };
    Some(split(own)).filter(|words| !words.is_empty()).unwrap_or_else(|| split(KEYWORDS))
}

/// The parts the list shows, or `None` when the message is old or about something else.
fn read_message(message: &Value, keywords: &[String], now: DateTime<Utc>) -> Option<Value> {
    let at: i64 = shared::plain(&message["internalDate"]).parse().ok()?;
    if (now.timestamp_millis() - at) / 60_000 > MAX_AGE_MINUTES {
        return None;
    }
    let content = &message["payload"];
    let header = |name: &str| {
        let found = shared::list(&content["headers"]).iter().find(|h| ui::text(h, "name").eq_ignore_ascii_case(name));
        ui::clean_line(found.map(|h| ui::text(h, "value")).unwrap_or_default(), 1000)
    };
    let (subject, (name, email)) = (header("Subject"), sender(&header("From")));
    let (mut plain, mut html) = (String::new(), String::new());
    collect(content, 0, &mut plain, &mut html);
    let html = shared::strip_html(&html);
    let text = if plain.trim().is_empty() { html.as_str() } else { plain.trim() };
    let searched = format!("{subject}\n{text}\n{html}").to_lowercase();
    if !keywords.iter().any(|word| searched.contains(word)) {
        return None;
    }
    let code = [subject.as_str(), text, html.as_str()].into_iter().find_map(|part| find_code(part, false)).or_else(|| {
        [text, html.as_str(), subject.as_str()].into_iter().find_map(|part| find_code(part, true))
    });
    Some(json!({
        "id": message["id"],
        "name": name,
        "email": email,
        "subject": subject,
        "text": ui::bounded(text, 20_000),
        "at": at,
        "code": code,
    }))
}

/// `Name <address>`, `"Name" <address>` or just an address.
fn sender(from: &str) -> (String, String) {
    let (name, email) = match from.rsplit_once('<') {
        Some((name, email)) => (name.trim().trim_matches('"').trim(), email.trim_end_matches('>').trim()),
        None => ("", from.trim()),
    };
    (if name.is_empty() { email.to_owned() } else { name.to_owned() }, email.to_owned())
}

/// Adds up the text of a message, whose parts can contain parts again.
fn collect(part: &Value, depth: u8, plain: &mut String, html: &mut String) {
    if depth > 8 {
        return;
    }
    let kind = ui::text(part, "mimeType").to_ascii_lowercase();
    // A file name marks an attachment, not the message itself.
    let target = match kind.as_str() {
        _ if !ui::text(part, "filename").is_empty() => None,
        "text/plain" => Some(&mut *plain),
        "text/html" => Some(&mut *html),
        _ => None,
    };
    if let Some(target) = target {
        let data = ui::text(&part["body"], "data").trim_end_matches('=');
        if let Ok(bytes) = URL_SAFE_NO_PAD.decode(data) {
            target.push_str(&String::from_utf8_lossy(&bytes));
            target.push('\n');
        }
    }
    for part in shared::list(&part["parts"]) {
        collect(part, depth + 1, plain, html);
    }
}

// ---------------------------------------------------------------- finding the code

struct Word<'a> {
    text: &'a str,
    /// Punctuation after the word ends a group of digits.
    closed: bool,
}

fn words(text: &str) -> Vec<Word<'_>> {
    text.split_whitespace()
        .take(20_000)
        // Digits in links and addresses are not codes.
        .filter(|raw| !raw.contains("://") && !raw.contains(['/', '@', '=', '&', '%', '$', '€', '£']))
        .map(|raw| {
            let text = raw.trim_matches(|c: char| !c.is_alphanumeric());
            Word { text, closed: raw.ends_with(['.', ',', ';', ':', ')', '!', '?']) }
        })
        .filter(|word| !word.text.is_empty())
        .collect()
}

fn digits(text: &str, lengths: std::ops::RangeInclusive<usize>) -> bool {
    lengths.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// The most likely code. Numbers near a word like "code" win over others; without `anywhere`
/// only those count. Among equals the usual six to eight digits come first.
fn find_code(text: &str, anywhere: bool) -> Option<String> {
    let words = words(text);
    let is_code_word = |word: &Word| {
        let word = word.text.to_lowercase();
        CODE_WORDS.contains(&word.as_str())
    };
    let mut best: Option<((u8, u8), String)> = None;
    let mut offer = |far: u8, kind: u8, code: String| {
        if best.as_ref().is_none_or(|(rank, _)| (far, kind) < *rank) {
            best = Some(((far, kind), code));
        }
    };
    for (index, word) in words.iter().enumerate() {
        let before = &words[index.saturating_sub(12)..index];
        let after = &words[(index + 1).min(words.len())..(index + 7).min(words.len())];
        let near = before.iter().chain(after).any(is_code_word);
        if !near && !anywhere {
            continue;
        }
        let close = words[index.saturating_sub(4)..index].iter().any(is_code_word);
        let far = match (close, near) {
            (true, _) => 0,
            (_, true) => 1,
            _ => 2,
        };
        if digits(word.text, 6..=8) {
            offer(far, 0, word.text.to_owned());
        } else if let Some((left, right)) = word.text.split_once('-') {
            let letters = left.bytes().chain(right.bytes()).all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            let has_digit = word.text.bytes().any(|b| b.is_ascii_digit());
            if digits(right, 6..=8) && left.len() <= 2 {
                offer(far, 0, right.to_owned());
            } else if letters && left.len() == right.len() && (3..=6).contains(&left.len()) && (has_digit || near) {
                offer(far, 1, word.text.to_owned());
            }
        } else if near && digits(word.text, 3..=4) && !word.closed {
            let next = words.get(index + 1).filter(|next| digits(next.text, 3..=4) && next.text.len() == word.text.len());
            let alone = |other: Option<&Word>| !other.is_some_and(|w| w.text.bytes().all(|b| b.is_ascii_digit()));
            if let Some(next) = next.filter(|_| alone(index.checked_sub(1).and_then(|i| words.get(i))) && alone(words.get(index + 2))) {
                offer(far, 2, format!("{} {}", word.text, next.text));
            }
        }
        if close && digits(word.text, 4..=5) {
            offer(0, 3, word.text.to_owned());
        }
        let mixed = word.text.bytes().any(|b| b.is_ascii_digit()) && word.text.bytes().any(|b| b.is_ascii_uppercase());
        if close && mixed && (5..=8).contains(&word.text.len()) && word.text.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            offer(0, 4, word.text.to_owned());
        }
    }
    best.map(|(_, code)| code)
}

// ---------------------------------------------------------------- screens

fn age(at: i64) -> String {
    match (Utc::now().timestamp_millis() - at).max(0) / 60_000 {
        0 => "just now".into(),
        minutes => format!("{minutes} min ago"),
    }
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    let open = shared::list(&state["messages"]).iter().find(|m| !state["open"].is_null() && m["id"] == state["open"]).cloned();
    if let Some(message) = open {
        return show(state, &message);
    }
    let hidden = shared::flag(payload, "hideVerificationCodes", false);
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    shared::shortcut(&mut view, &refresh, "r", &["cmd"]);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let leave = view.action("Sign Out", "google-out", Value::Null);
    let (mut codes, mut others) = (vec![], vec![]);
    for message in shared::list(&state["messages"]) {
        let mut ids = vec![];
        let code = ui::text(message, "code");
        if !code.is_empty() {
            ids.push(view.action("Paste Code", "paste", json!({"code": code.replace(' ', ""), "name": message["name"]})));
            ids.push(view.action("Copy Code", "copy", code.replace(' ', "")));
        }
        let show = view.action("Show Email", "show", message["id"].clone());
        shared::shortcut(&mut view, &show, "e", &["cmd"]);
        ids.extend([show, refresh.clone(), settings.clone(), leave.clone()]);
        let mut row = ui::list_item(&shared::plain(&message["id"]), ui::text(message, "name"), ui::text(message, "subject"), None, ids);
        let time = json!({"text": age(message["at"].as_i64().unwrap_or_default())});
        if code.is_empty() {
            row["props"]["icon"] = json!("✉");
            row["props"]["accessories"] = json!([time]);
            others.push(row);
        } else {
            let signs = code.chars().filter(|c| c.is_alphanumeric()).count();
            let shown = if hidden { "•".repeat(signs) } else { code.to_owned() };
            row["props"]["icon"] = json!("⚿");
            row["props"]["accessories"] = json!([{"tag": shown}, time]);
            codes.push(row);
        }
    }
    let mut children = vec![];
    if !codes.is_empty() {
        children.push(ui::section("Verification Codes", codes));
    }
    if !others.is_empty() {
        children.push(ui::section("Recent Emails", others));
    }
    if children.is_empty() {
        let text = "None of your newest messages from the last 10 minutes is about a sign-in. Refresh when the mail has arrived.";
        children.push(ui::empty("List.EmptyView", "No codes yet", text, &[refresh, settings, leave]));
    }
    view.finish(state, APP.title, node("List", json!({"searchBarPlaceholder": "Search recent emails"}), children))
}

fn show(state: &mut Value, message: &Value) -> Value {
    let mut view = View::default();
    let code = ui::text(message, "code").replace(' ', "");
    if !code.is_empty() {
        view.action("Paste Code", "paste", json!({"code": code, "name": message["name"]}));
        view.action("Copy Code", "copy", code);
    }
    let back = view.action("Back to Inbox", "back", Value::Null);
    let title = [ui::text(message, "subject"), "No subject"].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(ui::text(message, "text")));
    let sender = shared::label("From", ui::text(message, "name"));
    let address = shared::label("Address", ui::text(message, "email"));
    let mut root = shared::detail(markdown, sender.into_iter().chain(address).collect());
    root["props"]["backActionId"] = json!(back);
    view.finish(state, "Email", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Option<String> {
        find_code(text, false).or_else(|| find_code(text, true))
    }

    #[test]
    fn usual_codes_are_found() {
        for (text, expected) in [
            ("Your verification code is 482913. It expires in 10 minutes.", "482913"),
            ("Order 20250101 for you. Your code: 731204", "731204"),
            ("G-204817 is your Google verification code.", "204817"),
            ("Enter the code K7QP-4MZX to sign in", "K7QP-4MZX"),
            ("Use 123 456 as your login code", "123 456"),
            ("Ваш код: 9071", "9071"),
            ("Your Steam Guard code F7K2Q", "F7K2Q"),
            ("Please verify 55667788", "55667788"),
        ] {
            assert_eq!(code(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn other_numbers_are_not_codes() {
        for text in [
            "",
            "Sign in at https://example.com/verify?code=482913",
            "Call 800 555 1234 to verify your account",
            "Welcome! Please sign up before 2026",
            "Your code is on its way 🎉",
            "Read our well-known sign-in guide",
            "You paid $123456 for the login",
        ] {
            assert_eq!(code(text), None, "{text}");
        }
        assert_eq!(code(&"слово ".repeat(50_000)), None);
    }

    fn part(kind: &str, text: &str) -> Value {
        json!({"mimeType": kind, "filename": "", "body": {"data": URL_SAFE_NO_PAD.encode(text)}})
    }

    #[test]
    fn messages_are_read_through_all_their_parts() {
        let now = Utc::now();
        let mail = |parts: Value, age: i64| {
            json!({"id": "1", "internalDate": (now.timestamp_millis() - age * 60_000).to_string(), "payload": {
                "mimeType": "multipart/mixed", "parts": parts,
                "headers": [{"name": "from", "value": "\"Банк, Inc\" <no-reply@example.com>"}, {"name": "Subject", "value": "Sign in"}],
            }})
        };
        let words = keywords("");
        let nested = json!([{"mimeType": "multipart/alternative", "parts": [part("text/plain", "Код 551204 для входа"), part("text/html", "<b>x</b>")]}]);
        let read = read_message(&mail(nested.clone(), 9), &words, now).unwrap();
        assert_eq!((&read["code"], &read["name"], &read["email"]), (&json!("551204"), &json!("Банк, Inc"), &json!("no-reply@example.com")));
        assert_eq!(read_message(&mail(nested, 12), &words, now), None);
        let html = json!([part("text/html", "<style>.a{width:600000px}</style><p>Your code is <b>881&#50;03</b></p>")]);
        assert_eq!(read_message(&mail(html.clone(), 0), &words, now).unwrap()["code"], "881203");
        assert_eq!(read_message(&mail(html, 0), &keywords("invoice, счёт"), now), None);
        let broken = json!([{"mimeType": "text/plain", "body": {"data": "%%%"}}]);
        assert_eq!(read_message(&mail(broken, 0), &words, now).unwrap()["code"], Value::Null);
        assert_eq!(read_message(&json!({}), &words, now), None);
    }

    #[test]
    fn senders_are_split() {
        assert_eq!(sender("a@example.com"), ("a@example.com".into(), "a@example.com".into()));
        assert_eq!(sender("<a@example.com>"), ("a@example.com".into(), "a@example.com".into()));
        assert_eq!(sender(""), (String::new(), String::new()));
    }
}
