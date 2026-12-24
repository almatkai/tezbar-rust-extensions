//! Time Teller: a period in plain words as two dates and as a length in several units.
//! Common phrases are read here; anything else goes to the AI when the user asks for it.
use crate::{clock::Now, kit, when};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

type Span = (DateTime<Utc>, DateTime<Utc>);

/// A whole period, a span, or the time between now and the moment in the text.
fn read(text: &str, now: Now) -> Result<Span, String> {
    if let Some(period) = when::read_period(text, now) {
        return Ok(period);
    }
    let reading = when::read_text(text, now)?;
    let end = reading.end.unwrap_or(now.utc);
    Ok((reading.start.min(end), reading.start.max(end)))
}

fn date(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim().trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let plain = |format| NaiveDateTime::parse_from_str(text, format).ok();
    DateTime::parse_from_rfc3339(text)
        .map(|date| date.with_timezone(&Utc))
        .ok()
        .or_else(|| Some(plain("%Y-%m-%dT%H:%M:%S").or_else(|| plain("%Y-%m-%d %H:%M:%S"))?.and_utc()))
        .or_else(|| Some(NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?.and_time(NaiveTime::MIN).and_utc()))
}

/// Finds "startDate: …" and "endDate: …" in whatever the AI wrote around them.
fn answer(text: &str) -> Option<Span> {
    let value = |name: &str| {
        let (_, rest) = text.split_once(name)?;
        let rest = rest.trim_start_matches(|c: char| c == ':' || c == '"' || c.is_whitespace());
        date(rest.split([',', '\n', '"', '}']).next()?)
    };
    let (start, end) = (value("startDate")?, value("endDate")?);
    Some((start.min(end), start.max(end)))
}

/// At most four decimals, without zeros at the end.
fn number(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn list(state: &mut Value, span: Option<Span>, now: Now) -> Value {
    let query = ui::clean_line(ui::text(state, "query"), 300);
    let mut view = View::default();
    let mut rows = vec![];
    if let Some((start, end)) = span {
        let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Secs, true);
        let local = |at: DateTime<Utc>| at.with_timezone(&now.zone).format("%a, %-d %b %Y, %H:%M:%S").to_string();
        let millis = (end - start).num_milliseconds();
        let unit = |size: f64| number(millis as f64 / size);
        for (title, note, label) in [
            (iso(start), local(start), "Start"),
            (iso(end), local(end), "End"),
            (millis.to_string(), String::new(), "Milliseconds"),
            (unit(1e3), String::new(), "Seconds"),
            (unit(6e4), String::new(), "Minutes"),
            (unit(3.6e6), String::new(), "Hours"),
            (unit(8.64e7), String::new(), "Days"),
        ] {
            let copy = view.action("Copy", "copy", title.as_str());
            rows.push(ui::list_item(label, &title, &note, Some(label), vec![copy]));
        }
    } else if !query.is_empty() {
        let ask = view.action("Ask AI", "ask", query.as_str());
        rows.push(ui::list_item("ask", &format!("Ask AI about “{query}”"), "Press Enter", Some("AI"), vec![ask]));
    } else {
        let text = "For example: last week, in 3 hours, or 1 March to 15 April";
        rows.push(ui::empty("List.EmptyView", "Enter a date or a period", text, &[]));
    }
    let root = json!({"searchBarPlaceholder": "Date or period", "__hasServerSearch": true, "filtering": false});
    view.finish(state, "Time Teller", ui::node("List", root, rows))
}

async fn ask(ctx: &ExtensionContext, query: &str, now: Now) -> Result<Span, String> {
    let prompt = format!(
        "The time is {}. Work out which period the text below means. If it names one moment, the period \
         runs between now and that moment. Answer with one line only, in UTC and ISO 8601, like \
         \"startDate: 2027-01-05T13:00:00Z, endDate: 2027-01-06T22:00:00Z\".\n\nText: {query}",
        now.local().format("%A, %Y-%m-%dT%H:%M:%S%:z")
    );
    let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {}})).await?;
    let text = reply.as_str().or(reply["text"].as_str()).unwrap_or_default();
    answer(text).ok_or_else(|| "The AI did not find a date in this text".into())
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let now = Now::read();
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            let query = ui::bounded(ui::text(payload, "searchText"), 1000);
            let span = read(&query, now).ok();
            state["query"] = json!(query);
            Ok(list(state, span, now))
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "ask" => {
                    let span = ask(ctx, text, now).await?;
                    Ok(kit::notice(list(state, Some(span), now), "Answered by AI, so check the dates", true))
                }
                "copy" => ui::copy_text(ctx, text, "Copied").await,
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    #[test]
    fn answers_are_found_in_other_text() {
        let expected = "2024-10-05T13:00:00+00:00 2024-10-06T22:00:00+00:00";
        for text in [
            "startDate: 2024-10-05T13:00:00Z, endDate: 2024-10-06T22:00:00Z",
            "Sure!\nstartDate: 2024-10-06T22:00:00Z\nendDate: 2024-10-05T15:00:00+02:00.",
            r#"{"startDate": "2024-10-05T13:00:00", "endDate": "2024-10-06 22:00:00"}"#,
        ] {
            let (start, end) = answer(text).unwrap();
            assert_eq!(format!("{} {}", start.to_rfc3339(), end.to_rfc3339()), expected, "{text}");
        }
        for bad in ["", "I do not know", "startDate: soon, endDate: later", "startDate: 2024-10-05", "endDate", "startDateendDate"] {
            assert_eq!(answer(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_moment_is_measured_from_now() {
        let now = now("2026-06-24T05:15:00Z", "Asia/Almaty");
        let hours = |text: &str| read(text, now).map(|(start, end)| (end - start).num_hours());
        assert_eq!((hours("in 3 hours"), hours("3 hours ago")), (Ok(3), Ok(3)));
        assert_eq!((hours("last week"), hours("9am to 5pm")), (Ok(168), Ok(8)));
        assert!(hours("когда-нибудь").is_err());
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!([number(7.0), number(0.125), number(1.0 / 3.0), number(100.0)], ["7", "0.125", "0.3333", "100"]);
    }
}
