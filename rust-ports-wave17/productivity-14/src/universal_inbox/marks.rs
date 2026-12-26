//! The markup of the services behind an inbox, as markdown.
use crate::kit::{self, text};
use chrono::{DateTime, Utc};
use serde_json::Value;
use tezbar_port_kit::{ui, web};

const LIMIT: usize = 60_000;

/// `5 minutes ago`
pub fn elapsed(raw: &str, now: DateTime<Utc>) -> String {
    let Some(at) = kit::moment(raw) else { return String::new() };
    let seconds = (now - at.with_timezone(&Utc)).num_seconds();
    let (n, unit) = match seconds.unsigned_abs() {
        0..=59 => return if seconds < 0 { "in a moment".into() } else { "just now".into() },
        s @ 60..=3599 => (s / 60, "minute"),
        s @ 3600..=86_399 => (s / 3600, "hour"),
        s if s < 30 * 86_400 => (s / 86_400, "day"),
        s if s < 365 * 86_400 => (s / (30 * 86_400), "month"),
        s => (s / (365 * 86_400), "year"),
    };
    let span = kit::count(usize::try_from(n).unwrap_or(usize::MAX), unit);
    if seconds < 0 { format!("in {span}") } else { format!("{span} ago") }
}

/// What stands in place of a tag, if `inside` begins with one.
fn tag(after: &str) -> Option<&'static str> {
    let (closing, name) = after.strip_prefix('/').map_or((false, after), |name| (true, name));
    let end = name.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(name.len());
    let (name, next) = name.split_at_checked(end)?;
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || !next.starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace()) {
        return None;
    }
    Some(match (name.to_ascii_lowercase().as_str(), closing) {
        ("br", _) => "\n",
        ("li", false) => "- ",
        ("p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "ul" | "ol" | "blockquote", true) => "\n\n",
        _ => "",
    })
}

/// Markdown with HTML in it, as GitHub writes it, without comments and tags. Addresses in angle
/// brackets stay.
pub fn html(raw: &str) -> String {
    let raw = kit::plain(raw, LIMIT);
    let (mut out, mut rest, mut comments) = (String::new(), raw.as_str(), true);
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        if let Some(body) = after.strip_prefix("!--").filter(|_| comments) {
            if let Some((_, tail)) = body.split_once("-->") {
                rest = tail;
                continue;
            }
            comments = false;
        }
        match (tag(after), after.split_once('>')) {
            (Some(with), Some((_, tail))) => {
                out.push_str(with);
                rest = tail;
            }
            _ => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    for (entity, sign) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
        out = out.replace(entity, sign);
    }
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_owned()
}

fn is_id(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// One `<...>` of Slack: a person, a channel, a group or a link.
fn reference(inside: &str, names: &Value) -> Option<String> {
    let (what, label) = inside.split_once('|').unwrap_or((inside, ""));
    let named = |sign: &str, id: &str, list: &str| {
        let known = Some(label).filter(|label| !label.is_empty() && list != "users").or(names[list][id].as_str()).unwrap_or(id);
        is_id(id).then(|| format!("{sign}{}", ui::escape_markdown(known)))
    };
    if let Some(id) = what.strip_prefix('@') {
        return named("@", id, "users");
    }
    if let Some(id) = what.strip_prefix('#') {
        return named("#", id, "channels");
    }
    if let Some(id) = what.strip_prefix("!subteam^") {
        return named("@", id, "usergroups");
    }
    if let Some(word @ ("here" | "channel" | "everyone")) = what.strip_prefix('!') {
        return Some(format!("@{word}"));
    }
    let link = web::safe_link(what)?;
    Some(if label.is_empty() { link } else { format!("[{}]({link})", ui::escape_markdown(label)) })
}

/// `*bold*` of Slack is `**bold**` in markdown.
fn emphasis(line: &str, mark: char, with: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some((before, after)) = rest.split_once(mark) {
        out.push_str(before);
        let opens = out.chars().last().is_none_or(|c| c.is_whitespace() || c == '(') && !after.starts_with(char::is_whitespace);
        let closed = after.split_once(mark).filter(|(inner, tail)| opens && !inner.is_empty() && (tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace() || ").,!?:".contains(c))));
        if let Some((inner, tail)) = closed {
            out.push_str(&format!("{with}{inner}{with}"));
            rest = tail;
        } else {
            out.push(mark);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn slack_text(raw: &str, names: &Value) -> String {
    let raw = kit::plain(raw, LIMIT);
    let lines = raw.split('\n').map(|line| {
        let (mut out, mut rest) = (String::new(), line);
        while let Some((before, after)) = rest.split_once('<') {
            out.push_str(before);
            let Some((inside, tail)) = after.split_once('>') else {
                rest = after;
                out.push('<');
                break;
            };
            match reference(inside, names) {
                Some(shown) => out.push_str(&shown),
                None => out.push_str(&format!("\\<{inside}>")),
            }
            rest = tail;
        }
        out.push_str(rest);
        emphasis(&emphasis(&out, '*', "**"), '~', "~~")
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn block(block: &Value, names: &Value) -> String {
    let words = |part: &Value| slack_text(if part["type"] == "plain_text" { part["value"].as_str().unwrap_or(text(part, "text")) } else { text(part, "text") }, names);
    match text(block, "type") {
        "section" => {
            let parts = std::iter::once(&block["text"]).chain(kit::array(&block["fields"]));
            parts.map(words).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n")
        }
        "header" => format!("### {}", words(&block["text"])),
        "divider" => "---".into(),
        "image" => web::safe_link(text(block, "image_url")).map(|link| format!("![{}]({link})", ui::escape_markdown(&kit::line(text(block, "alt_text"))))).unwrap_or_default(),
        _ => String::new(),
    }
}

/// A message of Slack: its text or blocks, files and reactions.
pub fn slack(message: &Value, names: &Value) -> String {
    let mut parts = vec![slack_text(text(message, "text"), names)];
    if text(message, "text").is_empty() {
        parts = kit::array(&message["blocks"]).iter().map(|part| block(part, names)).collect();
    }
    let files = kit::array(&message["files"]).iter().map(|file| {
        let name = [text(file, "title"), text(file, "name"), "file"].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        let name = ui::escape_markdown(&kit::line(name));
        web::safe_link(text(file, "permalink")).map_or_else(|| format!("📎 {name}"), |link| format!("📎 [{name}]({link})"))
    });
    parts.push(files.collect::<Vec<_>>().join("  \n"));
    let reactions: Vec<String> = kit::array(&message["reactions"]).iter().map(|r| format!(":{}: {}", kit::line(text(r, "name")), kit::id(&r["count"]))).collect();
    parts.push(ui::escape_markdown(&reactions.join("  ")));
    parts.retain(|part| !part.trim().is_empty());
    if parts.is_empty() { "*No message content*".into() } else { parts.join("\n\n") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn html_leaves_only_text() {
        assert_eq!(html("<!-- hidden --><p>Привет&nbsp;<b class=\"x\">мир</b></p><ul><li>a</li><LI x>b</li></ul>"), "Привет мир\n\n- a\n\n- b");
        assert_eq!(html("see <https://a.test/x> and 1 < 2 &amp;lt; <br/>end <a"), "see <https://a.test/x> and 1 < 2 &lt; \nend <a");
        assert_eq!(html("<!-- never closed <i>x</i>"), "<!-- never closed x");
        assert_eq!(html(&"<".repeat(50_000)).len(), 50_000);
        assert_eq!(html(&"<!--".repeat(12_000)).len(), 48_000);
    }

    #[test]
    fn slack_markup_becomes_markdown() {
        let names = json!({"users": {"U1": "Аня_1"}, "channels": {"C1": "general", "C2": null}});
        let shown = |raw: &str| slack(&json!({"text": raw}), &names);
        assert_eq!(shown("hi <@U1> <@U2|x> in <#C1> <#C2|dev> <!here> <!subteam^S1|ops>"), "hi @Аня\\_1 @U2 in #general #dev @here @ops");
        assert_eq!(shown("<https://a.test/x|A b> <https://a.test/y> <javascript:alert(1)|x> a < b"), "[A b](https://a.test/x) https://a.test/y \\<javascript:alert(1)|x> a < b");
        assert_eq!(shown("*bold* a*b*c (*x*), ~old~ * no *"), "**bold** a*b*c (**x**), ~~old~~ * no *");
    }

    #[test]
    fn slack_messages_have_blocks_files_and_reactions() {
        let message = json!({"blocks": [{"type": "header", "text": {"type": "plain_text", "value": "T"}}, {"type": "section", "text": {"type": "mrkdwn", "text": "a"}, "fields": [{"type": "mrkdwn", "text": "b"}]}, {"type": "rich_text"}],
            "files": [{"name": "f.txt", "permalink": "https://a.test/f"}, {"title": "g"}], "reactions": [{"name": "tada", "count": 2}]});
        assert_eq!(slack(&message, &Value::Null), "### T\n\na\nb\n\n📎 [f\\.txt](https://a.test/f)  \n📎 g\n\n:tada: 2");
        assert_eq!(slack(&json!([]), &Value::Null), "*No message content*");
    }

    #[test]
    fn times_are_told_from_now() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z").unwrap().with_timezone(&Utc);
        let told = ["2026-12-24T11:59:30Z", "2026-12-24T11:59:00Z", "2026-12-24T10:00:00Z", "2026-12-20T10:00:00Z", "2026-10-20T10:00:00Z", "2020-10-20T10:00:00Z", "2026-12-24T14:00:00Z", "x"].map(|at| elapsed(at, now));
        assert_eq!(told, ["just now", "1 minute ago", "2 hours ago", "4 days ago", "2 months ago", "6 years ago", "in 2 hours", ""]);
    }
}
