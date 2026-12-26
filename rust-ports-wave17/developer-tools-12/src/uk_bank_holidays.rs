//! Bank holidays in England and Wales, from the public list of GOV.UK.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const DATA: &str = "https://www.gov.uk/bank-holidays.json";
const SITE: &str = "https://www.gov.uk/bank-holidays";

/// The holidays after `now`, in the order of the list. A day counts from midnight UTC.
fn upcoming(answer: &Value, now: DateTime<Utc>) -> Result<Vec<Value>, Fault> {
    let events = answer["england-and-wales"]["events"].as_array().ok_or_else(|| kit::unreadable("GOV.UK"))?;
    let row = |event: &Value| {
        let date = NaiveDate::parse_from_str(text(event, "date"), "%Y-%m-%d").ok()?;
        let later = date.and_hms_opt(0, 0, 0)?.and_utc() > now;
        later.then(|| json!({"title": ui::clean_line(text(event, "title"), 200), "date": date.to_string(), "long": date.format("%-d %B %Y").to_string()}))
    };
    Ok(events.iter().filter_map(row).take(500).collect())
}

async fn fetch() -> Result<Vec<Value>, Fault> {
    let reply = kit::read(|| Request::get(DATA).follow()).await?;
    upcoming(&kit::judge(reply, "GOV.UK")?, Utc::now())
}

struct Holidays;

impl App for Holidays {
    fn home(&self, _: &Value) -> Value {
        kit::listing("holidays", json!({}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["rows"] = fetch().await?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {} {}", text(row, "title"), text(row, "long"), text(row, "date")));
        let mut rows = vec![];
        for holiday in found {
            let mut actions = vec![kit::copy(view, "Copy Event Date", text(holiday, "date"), "Copied")];
            kit::link(view, &mut actions, "Open in Browser", SITE);
            actions.push(kit::refresh(view));
            rows.push(Row { id: text(holiday, "date"), title: text(holiday, "title"), subtitle: text(holiday, "long"), icon: kit::icon("raycast-calendar", "blue"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let mut ids = vec![kit::refresh(view)];
            kit::link(view, &mut ids, "Open in Browser", SITE);
            rows.push(kit::nothing(screen, "No Upcoming Bank Holidays", "GOV.UK has not published any later dates yet.", &ids));
        }
        Page::new("Bank Holidays in England and Wales", kit::searchable(screen, "Search bank holidays", hidden, rows))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "next-holiday" {
        return kit::serve(&Holidays, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let holidays = fetch().await.map_err(|fault| fault.message)?;
    let next = holidays.first().ok_or("GOV.UK has not published any later bank holidays yet")?;
    Ok(sdk::no_view(&format!("{}, {}", text(next, "title"), text(next, "long"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_later_days_count() {
        let answer = json!({"england-and-wales": {"events": [
            {"title": "Christmas Day", "date": "2026-12-25"}, {"title": "Boxing Day\u{7}", "date": "2026-12-26"}, {"title": "?", "date": "soon"}, 5,
            {"title": "New Year’s Day", "date": "2027-01-01"},
        ]}});
        let now = "2026-12-25T00:00:00Z".parse().unwrap();
        let rows = upcoming(&answer, now).unwrap();
        assert_eq!(rows[0], json!({"title": "Boxing Day", "date": "2026-12-26", "long": "26 December 2026"}));
        assert_eq!((rows.len(), text(&rows[1], "long")), (2, "1 January 2027"));
        for bad in [json!([]), json!(null), json!({"england-and-wales": []}), json!({"scotland": {"events": []}})] {
            assert!(upcoming(&bad, now).is_err(), "{bad}");
        }
    }
}
