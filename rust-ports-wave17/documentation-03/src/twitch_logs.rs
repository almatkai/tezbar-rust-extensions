//! Chat messages of one person in one Twitch channel during one month, from logs.ivr.fi.
use crate::kit::{self, text, After, App, Fault, Row, View};
use chrono::{Datelike, Local, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const SERVICE: &str = "The log service";
/// Somebody who writes a lot fills several megabytes in a month.
const LARGEST: usize = 24 * 1024 * 1024;
/// So many messages are kept, the newest first.
const KEPT: usize = 5_000;

struct Logs;

/// A name of a channel or a person as Twitch writes it in addresses.
fn login(raw: &str) -> String {
    let name = raw.trim().trim_start_matches(['@', '#']);
    kit::show(&json!(name)).to_lowercase()
}

/// The month to look at, or `None` when the text is no month.
fn month(raw: &str, now: u32) -> Option<u32> {
    match raw.trim() {
        "" => Some(now),
        raw => raw.parse().ok().filter(|month| (1..=12).contains(month)),
    }
}

/// `[2026-02-08 21:34:28] #channel person: message`, with the time in UTC.
fn parse(line: &str) -> Option<Value> {
    let (stamp, rest) = line.trim_end_matches('\r').strip_prefix('[')?.split_once("] #")?;
    let at = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S").ok()?;
    let (head, message) = rest.split_once(": ").or_else(|| Some((rest.strip_suffix(':')?, "")))?;
    // Notices of the channel, such as a timeout, have no name in front.
    if head.split(' ').count() != 2 {
        return None;
    }
    let at = Utc.from_utc_datetime(&at).with_timezone(&Local);
    Some(json!({"at": at.format("%Y-%m-%d %H:%M").to_string(), "message": tezbar_port_kit::ui::bounded(message, 2000)}))
}

fn mark(message: &str) -> Value {
    let link = message.split_whitespace().find(|word| word.starts_with("https://") || word.starts_with("http://")).map(str::to_lowercase);
    let picture = |link: &str| [".png", ".jpg", ".jpeg", ".gif"].iter().any(|end| link.contains(end));
    match link {
        Some(link) if picture(&link) => kit::icon("▧", "green"),
        Some(_) => kit::icon("link", "primaryText"),
        None => kit::icon("❝", "secondaryText"),
    }
}

impl App for Logs {
    fn home(&self, _command: &str, payload: &Value) -> Value {
        let given = &payload["argumentValues"];
        json!({"search": "here", "channel": login(&kit::show(&given["channel"])), "user": login(&kit::show(&given["user"])), "month": kit::show(&given["month"])})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (channel, user) = (text(screen, "channel").to_owned(), text(screen, "user").to_owned());
        if channel.is_empty() || user.is_empty() {
            return Err(Fault::titled("Names Needed", "Give the command a channel and a user name."));
        }
        let today = Local::now();
        let month = month(text(screen, "month"), today.month()).ok_or_else(|| Fault::titled("No Such Month", "Write the month as a number from 1 to 12, or leave it empty for this month."))?;
        let year = today.year();
        screen["when"] = json!(format!("{year}/{month}"));
        let url = format!("https://logs.ivr.fi/channel/{}/user/{}/{year}/{month}?reverse=1", sdk::encode_component(&channel), sdk::encode_component(&user));
        let reply = kit::read(|| Request::get(&url).follow().limit(LARGEST).timeout(16)).await?;
        if reply.status == 404 {
            screen["rows"] = json!([]);
            return Ok(());
        }
        if !reply.ok() {
            return Err(match reply.status {
                400 => Fault::titled("Name Not Accepted", format!("{SERVICE} does not accept this channel or user name.")),
                403 => Fault::titled("No Access", "This channel or this person does not want their messages to be shown.".to_owned()),
                status => kit::refused(status, SERVICE),
            });
        }
        let page = reply.text();
        let rows: Vec<Value> = page.lines().filter_map(parse).take(KEPT + 1).collect();
        if rows.is_empty() && page.trim_start().starts_with('<') {
            return Err(kit::unreadable(SERVICE));
        }
        screen["cut"] = json!(rows.len() > KEPT);
        screen["rows"] = rows.into_iter().take(KEPT).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let about = format!("{} in {}'s chat, {}", text(screen, "user"), text(screen, "channel"), text(screen, "when"));
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |row| text(row, "message").to_owned());
        let props = kit::props(screen, "Filter messages", more);
        let refresh = kit::refresh(view);
        if found.is_empty() {
            let message = if text(screen, "query").is_empty() { format!("Nothing is kept for {about}.") } else { "No message has these words.".into() };
            return ("Twitch Logs".into(), kit::list(vec![kit::nothing("No Messages Found", &message, &[refresh])], props));
        }
        let mut rows = vec![];
        for (index, row) in found.into_iter().enumerate() {
            let message = text(row, "message");
            let copy = kit::copy(view, "Copy Message", message, "Message copied");
            let title = if message.is_empty() { "(no text)" } else { message };
            rows.push(Row { id: &format!("m{index}"), title, icon: mark(message), extras: vec![text(row, "at").into()], actions: vec![copy, refresh.clone()], ..Row::default() }.build());
        }
        let headline = if screen["cut"] == true { format!("Messages of {about} (the newest {KEPT})") } else { format!("Messages of {about}") };
        ("Twitch Logs".into(), kit::list(vec![tezbar_port_kit::ui::section(&headline, rows)], props))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Logs, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_become_messages() {
        let row = parse("[2026-02-08 21:34:28] #xqc some_one: привет: 👋 https://a.example/b").unwrap();
        assert_eq!(row["message"], "привет: 👋 https://a.example/b");
        let local = Utc.with_ymd_and_hms(2026, 2, 8, 21, 34, 28).unwrap().with_timezone(&Local);
        assert_eq!(row["at"], local.format("%Y-%m-%d %H:%M").to_string());
        assert_eq!(parse("[2026-02-08 21:34:28] #xqc a:\r").unwrap()["message"], "");
        for bad in ["", "[", "[2026-02-30 21:34:28] #a b: c", "[2026-02-08 21:34:28] #xqc somebody has been timed out", "[2026-02-08 21:34:28] #xqc", "<html>", "[нет] #a b: c"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn months_and_names() {
        assert_eq!([month("", 12), month(" 3 ", 12), month("0", 12), month("13", 12), month("май", 12), month("1/2", 12)], [Some(12), Some(3), None, None, None, None]);
        assert_eq!([login(" @Some_One "), login("#XQC"), login("../a?b")], ["some_one", "xqc", "../a?b"]);
    }

    #[test]
    fn icons_tell_pictures_from_links() {
        assert_eq!(mark("see https://a.example/x.PNG?w=1")["source"], "▧");
        assert_eq!(mark("see http://a.example")["source"], "raycast-link");
        assert_eq!(mark("hi .png")["source"], "❝");
    }
}
