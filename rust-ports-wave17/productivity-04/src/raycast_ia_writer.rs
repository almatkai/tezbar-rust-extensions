//! iA Writer: notes and search through its URL commands, which exist on macOS and iOS only
//! (https://ia.net/writer/support/automation/url-commands).
use crate::kit::{self, Panel, Step, View};
use chrono::{DateTime, FixedOffset, Local};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::form_urlencoded::byte_serialize;

const PAGE: &str = "https://ia.net/writer";
/// iA Writer refuses longer values.
const LONGEST: usize = 4000;

/// Formats like the date library of the original: `YYYY-MM-DD [at] HH:mm`.
fn stamp(format: &str, time: DateTime<FixedOffset>) -> String {
    let (mut out, mut rest) = (String::new(), format);
    while let Some(first) = rest.chars().next() {
        if let Some((literal, after)) = rest.strip_prefix('[').and_then(|inner| inner.split_once(']')).filter(|(literal, _)| !literal.is_empty()) {
            out.push_str(literal);
            rest = after;
            continue;
        }
        let run = rest.chars().take_while(|c| *c == first).count();
        let longest = match first {
            'Y' | 'M' | 'd' => 4,
            'S' => 3,
            'D' | 'H' | 'h' | 'm' | 's' | 'Z' => 2,
            _ => 1,
        };
        let length = run.min(longest);
        let pattern = match (first, length) {
            ('Y', 4) => "%Y",
            ('Y', 2) => "%y",
            ('M', 1) => "%-m",
            ('M', 2) => "%m",
            ('M', 3) => "%b",
            ('M', 4) => "%B",
            ('D', 1) => "%-d",
            ('D', 2) => "%d",
            ('d', 1) => "%w",
            ('d', 2 | 3) => "%a",
            ('d', 4) => "%A",
            ('H', 1) => "%-H",
            ('H', 2) => "%H",
            ('h', 1) => "%-I",
            ('h', 2) => "%I",
            ('m', 1) => "%-M",
            ('m', 2) => "%M",
            ('s', 1) => "%-S",
            ('s', 2) => "%S",
            ('S', 3) => "%3f",
            ('Z', 1) => "%:z",
            ('Z', 2) => "%z",
            ('A', _) => "%p",
            ('a', _) => "%P",
            _ => "",
        };
        // The letters are ASCII, so `length` is also a length in bytes for them.
        let size = if pattern.is_empty() { first.len_utf8() } else { length };
        if pattern.is_empty() {
            out.push(first);
        } else {
            let text = time.format(pattern).to_string();
            out.push_str(if (first, length) == ('d', 2) { text.get(..2).unwrap_or(&text) } else { &text });
        }
        rest = &rest[size..];
    }
    out
}

/// The name for a new note, or nothing when the settings turn it off.
fn default_name(payload: &Value) -> String {
    let format = kit::preference(payload, "dateFormat");
    if !kit::checked(payload, "timeBased") || format.is_empty() {
        return String::new();
    }
    kit::line(&stamp(&kit::clip(&format, 200), Local::now().fixed_offset()))
}

fn address(command: &str, values: &[(&str, &str)]) -> Result<String, String> {
    if values.iter().any(|(_, value)| value.chars().count() > LONGEST) {
        return Err("iA Writer accepts at most 4,000 characters this way".into());
    }
    // iA Writer wants %20 for a space, not a plus sign.
    let encode = |text: &str| byte_serialize(text.as_bytes()).collect::<String>().replace('+', "%20");
    let query: Vec<String> = values.iter().map(|(name, value)| format!("{name}={}", encode(value))).collect();
    Ok(format!("ia-writer://x-callback-url/{command}?{}", query.join("&")))
}

async fn installed(ctx: &ExtensionContext) -> Result<bool, String> {
    let apps = ctx.host("host.apps.list", json!({})).await?;
    Ok(kit::list(&apps).iter().any(|app| ui::text(app, "bundleId") == "pro.writer.mac"))
}

async fn start(ctx: &ExtensionContext, address: &str) -> Result<(), String> {
    ui::checked(sdk::open(ctx, address).await?, "Tezbar could not open iA Writer").map(|_| ())
}

/// The commands without a view.
async fn at_once(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    if !installed(ctx).await? {
        return Err(format!("iA Writer is not installed. Get it at {PAGE}"));
    }
    if command == "quick-search" {
        let query = ui::bounded(ui::text(&payload["argumentValues"], "query"), 16_000);
        start(ctx, &address("quick-search", &[("query", query.trim())])?).await?;
        return Ok(ui::hud("Searching in iA Writer"));
    }
    start(ctx, &address("open", &[("path", &default_name(payload))])?).await?;
    Ok(ui::hud("Opening iA Writer"))
}

fn note(payload: &Value, number: i64) -> Value {
    let name = default_name(payload);
    let text = if name.is_empty() { String::new() } else { format!("# {name}\n\n") };
    json!({"screen": "note", "n": number, "name": name, "text": text})
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    if !installed(ctx).await? {
        let actions = [view.act("Get iA Writer", "open", PAGE), view.act("Try Again", "again", Value::Null)];
        return Ok(kit::notice(state, view, "iA Writer Is Not Installed", "Install iA Writer to write notes from here.", &actions));
    }
    if let Err(reason) = kit::key(payload, "authToken", "iA Writer token") {
        let steps = "Turn on URL commands in the settings of iA Writer, choose Manage there and copy the token.";
        return Ok(kit::needs_settings(state, &reason, steps));
    }
    let screen = kit::top(state);
    let number = &screen["n"];
    let actions = [view.send("Create Note", "write", Value::Null), view.act("Reset Form", "reset", Value::Null)];
    // The app keeps what was typed while a field has the same id, so a new form has new ids.
    let fields = vec![
        kit::field("TextField", &format!("name-{number}"), "File Name", ui::text(&screen, "name"), "Note"),
        kit::field("TextArea", &format!("text-{number}"), "Text", ui::text(&screen, "text"), "Write in Markdown"),
    ];
    Ok(kit::finish(state, view, "Quick Note", kit::form(&actions, fields)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "quick-note" {
        return if op == "extension:run-command" { at_once(ctx, command, payload).await } else { Ok(sdk::unchanged()) };
    }
    let (verb, number) = match kit::step(ctx, op, payload, state, note(payload, 0)).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state).await,
        Step::Verb(verb, _) => (verb, kit::top(state)["n"].as_i64().unwrap_or(0)),
    };
    if verb == "write" {
        let token = kit::key(payload, "authToken", "iA Writer token")?;
        let name = kit::entered_line(payload, &format!("name-{number}"));
        let name = name.strip_suffix(".md").unwrap_or(&name).trim();
        if name.is_empty() {
            return Err("Enter a file name".into());
        }
        let text = ui::bounded(ui::text(&payload["formValues"], &format!("text-{number}")), 100_000);
        start(ctx, &address("write", &[("auth-token", &token), ("path", &format!("{name}.md")), ("text", &text)])?).await?;
    }
    if matches!(verb.as_str(), "write" | "reset") {
        kit::restart(state, note(payload, number + 1));
    }
    let reply = show(ctx, payload, state).await?;
    Ok(if verb == "write" { kit::say(reply, "Note sent to iA Writer") } else { reply })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_format() {
        let time = DateTime::parse_from_rfc3339("2026-03-04T05:06:07.089+05:00").unwrap();
        for (format, expected) in [
            ("YYYYMMDDHHmmss", "20260304050607"),
            ("YYYY-MM-DD", "2026-03-04"),
            ("D/M/YY H:m:s.SSS", "4/3/26 5:6:7.089"),
            ("dddd, MMMM D [YYYY] h:mm a A", "Wednesday, March 4 YYYY 5:06 am AM"),
            ("dd ddd d MMM hh Z ZZ", "We Wed 3 Mar 05 +05:00 +0500"),
            ("Заметка 📝 YYYY", "Заметка 📝 2026"),
            ("[open Y S", "[open Y S"),
            ("%Y%%", "%Y%%"),
            ("", ""),
        ] {
            assert_eq!(stamp(format, time), expected, "{format}");
        }
    }

    #[test]
    fn addresses_carry_any_text() {
        assert_eq!(address("open", &[("path", "")]).unwrap(), "ia-writer://x-callback-url/open?path=");
        let made = address("write", &[("path", "a b&c.md"), ("text", "# Привет\n+1")]).unwrap();
        assert_eq!(made, "ia-writer://x-callback-url/write?path=a%20b%26c.md&text=%23%20%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82%0A%2B1");
        assert!(address("write", &[("text", &"ж".repeat(4000))]).is_ok() && address("write", &[("text", &"ж".repeat(4001))]).is_err());
    }
}
