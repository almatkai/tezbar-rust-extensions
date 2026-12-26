//! The codes of strftime with their meaning and an example.
use crate::kit::{self, note, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The page behind this address moved, but the address still leads there.
const SITE: &str = "https://strftime.org/";

struct Code {
    code: &'static str,
    meaning: &'static str,
    example: &'static str,
}

const fn code(code: &'static str, meaning: &'static str, example: &'static str) -> Code {
    Code { code, meaning, example }
}

/// Heading, color and codes.
const CODES: [(&str, &str, &[Code]); 7] = [
    ("Time", "green", &[
        code("%H", "Hour, 24-hour clock (00-23)", "00, 09, 23"),
        code("%I", "Hour, 12-hour clock (01-12)", "01, 09, 12"),
        code("%M", "Minute (00-59)", "00, 07, 59"),
        code("%S", "Second (00-61)", "00, 07, 59"),
        code("%p", "AM or PM", "AM, PM"),
        code("%X", "Time in the usual form of the locale", "14:55:02"),
    ]),
    ("Day", "blue", &[
        code("%a", "Weekday, short name", "Sun, Mon"),
        code("%A", "Weekday, full name", "Sunday, Monday"),
        code("%w", "Weekday as a number (0-6), Sunday is 0", "0, 1, 6"),
        code("%d", "Day of the month (01-31)", "01, 09, 31"),
        code("%j", "Day of the year (001-366)", "001, 045, 366"),
    ]),
    ("Week", "yellow", &[
        code("%U", "Week of the year (00-53), starting on Sunday", "00, 07, 53"),
        code("%W", "Week of the year (00-53), starting on Monday", "00, 07, 53"),
    ]),
    ("Month", "orange", &[
        code("%b", "Month, short name", "Jan, Feb"),
        code("%B", "Month, full name", "January, February"),
        code("%m", "Month as a number (01-12)", "01, 09, 12"),
    ]),
    ("Year", "red", &[
        code("%y", "Year without the century (00-99)", "00, 26, 99"),
        code("%Y", "Year with the century", "1970, 2026"),
    ]),
    ("Timezone", "purple", &[
        code("%z", "Offset from UTC", "+0000, -0400, +0530"),
        code("%Z", "Name of the time zone", "UTC, EST, CST"),
    ]),
    ("Other", "magenta", &[
        code("%c", "Date and time in the usual form of the locale", "Tue Aug 16 21:30:00 1988"),
        code("%x", "Date in the usual form of the locale", "08/16/88, 16.08.1988"),
        code("%%", "A percent sign", "%"),
    ]),
];

struct Sheet;

impl App for Sheet {
    fn home(&self, payload: &Value) -> Value {
        kit::listing("codes", json!({"paste": text(&payload["preferences"], "defaultAction") == "paste"}))
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = CODES.iter().flat_map(|(heading, color, codes)| codes.iter().map(move |code| (*heading, *color, code)));
        let (found, hidden) = kit::window(screen, all, |(heading, _, code)| format!("{} {} {} {heading}", code.code, code.meaning, code.example));
        let mut rows = vec![];
        for (heading, color, code) in found {
            let mut actions = vec![kit::copy(view, "Copy to Clipboard", code.code, "Copied"), view.action("Paste in Active App", "paste", code.code)];
            if screen["paste"] == true {
                actions.reverse();
            }
            kit::link(view, &mut actions, "Open in Browser", SITE);
            let row = Row { id: code.code, title: code.code, subtitle: code.meaning, icon: kit::icon("raycast-clock", color), accessories: vec![note(code.example)], actions };
            rows.push((heading.to_owned(), row.build()));
        }
        let children = if rows.is_empty() { vec![kit::nothing(screen, "", "", &[])] } else { kit::sections(rows) };
        Page::new("Strftime Format Codes", kit::searchable(screen, "Search by code, meaning or example", hidden, children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb == "paste" {
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
            ui::checked(reply, "Tezbar could not paste into the active app")?;
        }
        Ok(After::Reply(sdk::unchanged()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sheet, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_there_once() {
        let mut codes: Vec<&str> = CODES.iter().flat_map(|(_, _, codes)| codes.iter().map(|c| c.code)).collect();
        assert_eq!(codes.len(), 23);
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), 23);
        assert!(codes.iter().all(|code| code.len() == 2 && code.starts_with('%')));
    }
}
