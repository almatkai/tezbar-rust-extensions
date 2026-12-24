//! What the extensions of this lane share: host calls, failures, screens and texts.
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// Rows on one page of a long list.
pub const PAGE: usize = 100;

/// Why something did not load. With `key`, the settings are the place to repair it.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub text: String,
    pub key: bool,
}

impl From<String> for Problem {
    fn from(text: String) -> Self {
        Self { text, key: false }
    }
}

impl From<&str> for Problem {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Problem {
    pub fn key(text: impl Into<String>) -> Self {
        Self { text: text.into(), key: true }
    }
}

/// What a session keeps of a load: `data`, or `error` and `key`.
pub fn outcome(result: Result<Value, Problem>) -> Value {
    match result {
        Ok(data) => json!({"data": data}),
        Err(problem) => json!({"error": problem.text, "key": problem.key}),
    }
}

/// The trimmed key from the settings. `site` says where to get one.
pub fn secret<'a>(payload: &'a Value, name: &str, service: &str, site: &str) -> Result<&'a str, Problem> {
    match ui::text(&payload["preferences"], name).trim() {
        "" => Err(Problem::key(format!("Add your {service} key in the extension settings. You get one at {site}."))),
        key => Ok(key),
    }
}

/// The JSON of a good answer. For a bad one, the service's own words when it gave any: some
/// repeat the key that was sent, so `secret` is cut out.
pub fn answer(reply: web::Reply, secret: &str) -> Result<Value, Problem> {
    if reply.ok() {
        return reply.json().map_err(Problem::from);
    }
    let (status, said) = (reply.status, reply.json().ok().and_then(|body| said(&body, secret)));
    let general = reply.success().err().unwrap_or_default();
    let text = match said {
        Some(said) if status < 500 => format!("The service says: {said}"),
        _ => general,
    };
    Err(Problem { text, key: !secret.is_empty() && matches!(status, 401 | 403) })
}

/// The message of an error body, in the shapes that the services of this lane use.
pub fn said(body: &Value, secret: &str) -> Option<String> {
    let first = |list: &Value| {
        let item = list.as_array()?.first()?;
        item["message"].as_str().map(str::to_owned).or_else(|| {
            let (field, text) = item.as_object()?.iter().next()?;
            Some(format!("{field}: {}", text.as_str()?))
        })
    };
    let text = ["message", "error", "error_code"]
        .iter()
        .find_map(|key| body[key].as_str().filter(|text| !text.trim().is_empty()).map(str::to_owned))
        .or_else(|| first(&body["message"]))
        .or_else(|| first(&body["errors"]))
        .or_else(|| first(&body["data"]["errors"]))?;
    let text = if secret.is_empty() { text } else { text.replace(secret, "***") };
    Some(ui::clean_line(&text, 300)).filter(|text| !text.is_empty())
}

/// `base?name=value&...` with encoded values.
pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    let query: Vec<String> = query.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// Waits a moment, so that typing a word sends one request instead of one per letter.
pub async fn pause() {
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The pairs of an object, or nothing.
pub fn pairs(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

/// What the user typed or passed, as one short line.
pub fn term(raw: &str) -> String {
    ui::clean_line(raw, 400)
}

/// An argument of the command, as one short line.
pub fn argument(payload: &Value, name: &str) -> String {
    term(ui::text(&payload["argumentValues"], name))
}

/// A number, also when a service wrote it as text.
pub fn num(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
}

/// Text or a number as text; nothing for the rest.
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(text, 2000),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The flag of a two-letter country code.
pub fn flag(code: &str) -> String {
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
        return String::new();
    }
    code.to_ascii_uppercase().chars().filter_map(|c| char::from_u32(0x1F1E6 + c as u32 - 'A' as u32)).collect()
}

pub fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn stamp() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A moment from a service in local time, or nothing when it is not a date.
pub fn local(raw: &str) -> String {
    let time = DateTime::parse_from_rfc3339(raw);
    time.map(|t| t.with_timezone(&Local).format("%b %-d, %Y, %H:%M").to_string()).unwrap_or_default()
}

/// "5 minutes ago".
pub fn ago(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - then).num_minutes();
    let (count, unit) = match minutes {
        ..=0 => return "just now".into(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// Asks before something that cannot be taken back. Anything but a clear yes is a no.
pub async fn confirm(ctx: &ExtensionContext, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": button,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "type": "warning",
        "primaryAction": {"title": button, "style": "destructive"},
    });
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

/// A `mailto:` address, or nothing when `to` is not one plain address.
pub fn mail_link(to: &str, subject: &str, body: &str) -> Option<String> {
    let to = to.trim();
    let (name, host) = to.split_once('@')?;
    let fits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || ".!#$%*+/=^_`{|}~-'".contains(c));
    if !fits(name) || !fits(host) || to.len() > 254 {
        return None;
    }
    let mut link = format!("mailto:{}", sdk::encode_component(to).replace("%40", "@"));
    let mut mark = '?';
    // Windows cuts longer addresses, and half an encoded letter would spoil the message.
    for (field, text) in [("subject", ui::bounded(subject, 200)), ("body", ui::bounded(body, 1200))] {
        let part = format!("{mark}{field}={}", sdk::encode_component(&text));
        if !text.trim().is_empty() && link.len() + part.len() <= 2000 {
            link.push_str(&part);
            mark = '&';
        }
    }
    Some(link)
}

/// The verbs that mean the same in every extension; `None` for any other.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let value = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, value).await,
        "copy" => ui::copy_text(ctx, value, "Copied").await,
        "mail" if value.starts_with("mailto:") => {
            let reply = sdk::open(ctx, value).await.and_then(|reply| ui::checked(reply, "Tezbar could not open your mail program"));
            reply.map(|_| sdk::unchanged())
        }
        "settings" => {
            let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await;
            reply.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Adds a notice to a view that is being returned.
pub fn notify(mut reply: Value, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    reply
}

/// A list whose rows the extension filters itself.
pub fn search_list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": placeholder,
        "filtering": false,
        "__hasServerSearch": true,
    });
    ui::node("List", props, rows)
}

pub fn notes(row: &mut Value, texts: impl IntoIterator<Item = String>) {
    let texts = texts.into_iter().filter(|text| !text.trim().is_empty());
    row["props"]["accessories"] = texts.map(|text| json!({"text": text})).collect();
}

/// The empty view of a failed load: the reason and a way to try again.
pub fn failed(view: &mut ui::View, title: &str, result: &Value) -> Value {
    let mut actions = vec![];
    if result["key"] == true {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    ui::empty("List.EmptyView", title, ui::text(result, "error"), &actions)
}

/// A whole screen for a failed load.
pub fn failure(state: &mut Value, title: &str, problem: &str) -> Value {
    let mut view = ui::View::default();
    let child = failed(&mut view, problem, &state["result"]);
    finish(view, state, title, ui::node("List", json!({}), vec![child]))
}

/// A metadata panel, of a Detail or of the side panel of a row.
pub struct Panel {
    kind: &'static str,
    rows: Vec<Value>,
}

impl Panel {
    pub fn detail() -> Self {
        Self { kind: "Detail", rows: vec![] }
    }

    pub fn side() -> Self {
        Self { kind: "List.Item.Detail", rows: vec![] }
    }

    fn push(&mut self, part: &str, props: Value, children: Vec<Value>) {
        self.rows.push(ui::node(&format!("{}.Metadata.{part}", self.kind), props, children));
    }

    /// Left out when the text is unknown.
    pub fn text(&mut self, title: &str, text: impl AsRef<str>) {
        let text = ui::clean_line(text.as_ref(), 2000);
        if !text.is_empty() {
            self.push("Label", json!({"title": title, "text": text}), vec![]);
        }
    }

    /// "-" when the text is unknown.
    pub fn known(&mut self, title: &str, text: impl AsRef<str>) {
        let text = text.as_ref();
        self.text(title, if text.trim().is_empty() { "-" } else { text });
    }

    pub fn heading(&mut self, title: &str) {
        self.push("Label", json!({"title": title, "text": ""}), vec![]);
    }

    /// Plain text when the address is not safe to open.
    pub fn link(&mut self, title: &str, text: &str, target: &str) {
        let mail = target.starts_with("mailto:").then(|| target.to_owned());
        match mail.or_else(|| web::safe_link(target)) {
            Some(target) => self.push("Link", json!({"title": title, "text": ui::clean_line(text, 300), "target": target}), vec![]),
            None => self.text(title, text),
        }
    }

    pub fn tags<C: AsRef<str>>(&mut self, title: &str, tags: impl IntoIterator<Item = (String, C)>) {
        let kind = format!("{}.Metadata.TagList.Item", self.kind);
        let tags = tags.into_iter().filter(|(text, _)| !text.trim().is_empty());
        let tags: Vec<Value> = tags.map(|(text, color)| ui::node(&kind, json!({"text": ui::clean_line(&text, 200), "color": color.as_ref()}), vec![])).collect();
        if !tags.is_empty() {
            self.push("TagList", json!({"title": title}), tags);
        }
    }

    pub fn gap(&mut self) {
        if self.rows.last().is_some_and(|row| !ui::text(row, "type").ends_with("Separator")) {
            self.push("Separator", json!({}), vec![]);
        }
    }

    fn done(mut self) -> Value {
        if self.rows.last().is_some_and(|row| ui::text(row, "type").ends_with("Separator")) {
            self.rows.pop();
        }
        ui::node(&format!("{}.Metadata", self.kind), json!({}), self.rows)
    }

    /// The side panel of a row, with a text above the facts.
    pub fn beside(self, markdown: &str) -> Value {
        let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
        panel["metadata"] = self.done();
        panel
    }

    /// A Detail screen.
    pub fn page(self, markdown: &str, actions: &[String]) -> Value {
        let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
        root["metadata"] = self.done();
        root
    }
}

/// One line of outside text for markdown.
pub fn safe(text: &str) -> String {
    ui::escape_markdown(&ui::clean_line(text, 4000))
}

/// The address inside `[text](...)`, or nothing when it is not safe.
pub fn target(raw: &str) -> Option<String> {
    web::safe_link(raw).map(|link| link.replace('(', "%28").replace(')', "%29"))
}

/// An image from a secure address, or nothing.
pub fn image(raw: &str) -> String {
    target(raw).filter(|link| link.starts_with("https://")).map(|link| format!("![]({link})")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mail_link_takes_one_plain_address() {
        assert_eq!(mail_link(" a.b+c@example.com ", "", "").as_deref(), Some("mailto:a.b%2Bc@example.com"));
        assert_eq!(mail_link("a@b.c", "Hi & bye", "Да").as_deref(), Some("mailto:a@b.c?subject=Hi%20%26%20bye&body=%D0%94%D0%B0"));
        for bad in ["", "a", "@b", "a@", "a@b.c?cc=d@e.f", "a@b.c,d@e.f", "a b@c.d", "a@b@c"] {
            assert_eq!(mail_link(bad, "", ""), None, "{bad}");
        }
        let long = mail_link("a@b.c", "s", &"ж".repeat(5000)).unwrap();
        assert_eq!(long, "mailto:a@b.c?subject=s");
    }

    #[test]
    fn errors_are_quoted_without_the_key() {
        let cases = [
            (json!({"message": "Key k-1 is wrong"}), "Key *** is wrong"),
            (json!({"error": "No\nluck"}), "No luck"),
            (json!({"errors": [{"country": "is required"}]}), "country: is required"),
            (json!({"message": [{"message": "Bad domain"}]}), "Bad domain"),
            (json!({"data": {"errors": [{"code": 1, "message": "Token"}]}}), "Token"),
        ];
        for (body, text) in cases {
            assert_eq!(said(&body, "k-1").as_deref(), Some(text));
        }
        for body in [json!({}), json!([]), json!("x"), json!({"message": ""}), json!({"errors": [{}]}), json!({"errors": [1]})] {
            assert_eq!(said(&body, ""), None, "{body}");
        }
    }

    #[test]
    fn panels_leave_out_what_is_unknown() {
        let mut panel = Panel::side();
        panel.gap();
        panel.text("A", " ");
        panel.known("B", "");
        panel.gap();
        panel.gap();
        panel.link("C", "c", "javascript:alert(1)");
        panel.link("D", "d", "https://example.com");
        panel.tags("E", [(String::new(), "red")]);
        panel.gap();
        let done = panel.beside("")["metadata"].take();
        let kinds: Vec<_> = list(&done["children"]).iter().map(|c| ui::text(c, "type").rsplit('.').next().unwrap()).collect();
        assert_eq!(kinds, ["Label", "Separator", "Label", "Link"]);
    }

    #[test]
    fn small_texts() {
        assert_eq!((flag("us").as_str(), flag("ж").as_str(), flag("USA").as_str()), ("🇺🇸", "", ""));
        assert_eq!((capital("").as_str(), capital("éa").as_str()), ("", "Éa"));
        assert_eq!((num(&json!("1.5")), num(&json!("NaN")), num(&json!("x"))), (Some(1.5), None, None));
        assert_eq!(address("https://a.b/c", &[("q", "a&b=ж "), ("z", "")]), "https://a.b/c?q=a%26b%3D%D0%B6%20&z=");
        assert_eq!(target("https://a.b/c_(d)").as_deref(), Some("https://a.b/c_%28d%29"));
        assert_eq!(image("http://a.b/c.png"), "");
        let then = DateTime::from_timestamp(0, 0).unwrap();
        for (seconds, text) in [(-5, "just now"), (60, "1 minute ago"), (7300, "2 hours ago"), (200_000, "2 days ago")] {
            assert_eq!(ago(then, DateTime::from_timestamp(seconds, 0).unwrap()), text);
        }
    }
}
