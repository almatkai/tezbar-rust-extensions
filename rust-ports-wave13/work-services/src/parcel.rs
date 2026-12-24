//! Parcel: the deliveries of a Parcel account, and a form that adds one.
use crate::shared::{self, list, plain, ACTION, RUN};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.parcel.app/external";
const WEB: &str = "https://web.parcelapp.net/";
const ROWS: usize = 100;

fn status(code: i64) -> &'static str {
    match code {
        0 => "Completed",
        1 => "Frozen",
        2 => "In Transit",
        3 => "Ready for Pickup",
        4 => "Out for Delivery",
        5 => "Not Found",
        6 => "Failed Delivery Attempt",
        7 => "Exception",
        8 => "Info Received",
        _ => "Unknown Status",
    }
}

// ---------------------------------------------------------------- dates

/// A date as a carrier wrote it. Carriers give local wall clock times without a zone.
#[derive(Clone, Copy, Debug, PartialEq)]
struct When {
    day: NaiveDate,
    time: Option<NaiveTime>,
}

fn month(word: &str) -> Option<u32> {
    const NAMES: [(&str, &str); 12] = [
        ("january", "janeiro"),
        ("february", "fevereiro"),
        ("march", "março"),
        ("april", "abril"),
        ("may", "maio"),
        ("june", "junho"),
        ("july", "julho"),
        ("august", "agosto"),
        ("september", "setembro"),
        ("october", "outubro"),
        ("november", "novembro"),
        ("december", "dezembro"),
    ];
    let word = word.trim_end_matches('.');
    NAMES
        .iter()
        .position(|(english, portuguese)| {
            word == *english
                || word == *portuguese
                || (word.chars().count() == 3
                    && (english.starts_with(word) || portuguese.starts_with(word)))
        })
        .map(|index| index as u32 + 1)
}

fn filler(word: &str) -> bool {
    let word = word.trim_end_matches('.');
    word.ends_with("day")
        || word.ends_with("feira")
        || matches!(
            word,
            "de" | "at" | "às" | "domingo" | "segunda" | "terça" | "quarta" | "quinta" | "sexta"
                | "sábado" | "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"
        )
}

fn clock(word: &str, half: Option<bool>) -> Option<NaiveTime> {
    let mut parts = word.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let second: u32 = parts.next().map_or(Some(0), |s| s.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    let hour = match half {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(afternoon) => hour % 12 + if afternoon { 12 } else { 0 },
        None => hour,
    };
    NaiveTime::from_hms_opt(hour, minute, second)
}

fn dotted(word: &str, month_first: bool) -> Option<NaiveDate> {
    let numbers = word.split('.').map(|n| n.parse::<u32>().ok()).collect::<Option<Vec<_>>>()?;
    let [first, second, year] = numbers[..] else { return None };
    if !(1900..=2200).contains(&year) {
        return None;
    }
    let month_first = match (first > 12, second > 12) {
        (true, _) => false,
        (_, true) => true,
        _ => month_first,
    };
    let (month, day) = if month_first { (first, second) } else { (second, first) };
    NaiveDate::from_ymd_opt(year as i32, month, day)
}

/// Without a year the nearest such date is meant: "31 December", read in January, is past.
fn nearest(month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    [-1, 0, 1]
        .into_iter()
        .filter_map(|shift| NaiveDate::from_ymd_opt(today.year() + shift, month, day))
        .min_by_key(|date| (*date - today).num_days().abs())
}

fn parse(raw: &str, month_first: bool, today: NaiveDate) -> Option<When> {
    if let Some(at) = shared::local(raw) {
        return Some(When { day: at.date_naive(), time: Some(at.time()) });
    }
    if let Ok(at) = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S") {
        return Some(When { day: at.date(), time: Some(at.time()) });
    }
    if raw.len() > 200 {
        return None;
    }
    let lower = raw.to_lowercase();
    let mut half = None;
    let mut time = None;
    let mut day = None;
    let (mut named, mut number, mut year) = (None, None, None);
    for word in lower.split([' ', ',', '\t', '\u{a0}', '\u{202f}']).filter(|w| !w.is_empty()) {
        let (body, suffix) = match (word.strip_suffix("am"), word.strip_suffix("pm")) {
            (Some(body), _) => (body, Some(false)),
            (_, Some(body)) => (body, Some(true)),
            _ => (word, None),
        };
        if suffix.is_some() && (body.is_empty() || body.contains(':')) {
            half = suffix;
            if !body.is_empty() {
                time = Some(body);
            }
        } else if word.contains(':') {
            time = Some(word);
        } else if let Some(date) = dotted(word, month_first) {
            day = Some(date);
        } else if let Ok(date) = NaiveDate::parse_from_str(word, "%Y-%m-%d") {
            day = Some(date);
        } else if let Some(found) = month(word) {
            named = Some(found);
        } else if let Ok(value) = word.parse::<u32>() {
            match value {
                1..=31 if number.is_none() => number = Some(value),
                1900..=2200 => year = Some(value as i32),
                _ => return None,
            }
        } else if !filler(word) {
            return None;
        }
    }
    let day = match (day, named, number, year) {
        (Some(day), ..) => day,
        (None, Some(month), Some(day), Some(year)) => NaiveDate::from_ymd_opt(year, month, day)?,
        (None, Some(month), Some(day), None) => nearest(month, day, today)?,
        _ => return None,
    };
    let time = match time {
        Some(word) => Some(clock(word, half)?),
        None => None,
    };
    Some(When { day, time })
}

fn unknown(raw: &str) -> bool {
    !raw.chars().any(|c| c.is_ascii_digit())
}

fn event_time(raw: &str, month_first: bool, today: NaiveDate) -> String {
    if unknown(raw) {
        return "Time not given".into();
    }
    let Some(when) = parse(raw, month_first, today) else {
        // An unfamiliar format is still useful to read.
        return shared::shorten(raw, 60);
    };
    let age = (today - when.day).num_days();
    let day = match age {
        0 | 1 => shared::day_name(when.day, today),
        2..=13 => when.day.format("%A").to_string(),
        _ if when.day.year() == today.year() => when.day.format("%-d %B").to_string(),
        _ => when.day.format("%-d %B %Y").to_string(),
    };
    match when.time {
        Some(time) => format!("{day}, {}", time.format("%H:%M")),
        None => day,
    }
}

fn expected(delivery: &Value, month_first: bool, today: NaiveDate) -> (String, Option<i64>) {
    let read = |key: &str| {
        let raw = ui::text(delivery, key);
        (!unknown(raw)).then(|| parse(raw, month_first, today)).flatten()
    };
    let raw = ui::text(delivery, "date_expected");
    let Some(start) = read("date_expected") else {
        let text = if unknown(raw) { "Not available".into() } else { shared::shorten(raw, 60) };
        return (text, None);
    };
    let label = |day: NaiveDate| match (day - today).num_days() {
        -1..=1 => shared::day_name(day, today),
        2..=7 => day.format("%A").to_string(),
        _ if day.year() == today.year() => day.format("%b %-d").to_string(),
        _ => day.format("%b %-d, %Y").to_string(),
    };
    // Midnight means "no time given".
    let hour = |when: When| {
        when.time
            .filter(|t| *t != NaiveTime::MIN)
            .map(|t| t.format("%H:%M").to_string())
    };
    let mut text = label(start.day);
    if let Some(time) = hour(start) {
        text = format!("{text} {time}");
    }
    if let Some(end) = read("date_expected_end") {
        let end_text = match (end.day == start.day, hour(end)) {
            (true, time) => time,
            (false, Some(time)) => Some(format!("{} {time}", label(end.day))),
            (false, None) => Some(label(end.day)),
        };
        if let Some(end_text) = end_text {
            text = format!("{text} to {end_text}");
        }
    }
    (text, Some((start.day - today).num_days()))
}

fn countdown(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "in 1 day".into(),
        -1 => "1 day late".into(),
        2.. => format!("in {days} days"),
        _ => format!("{} days late", -days),
    }
}

// ---------------------------------------------------------------- service

/// Parcel explains failures in `error_message`; that beats a bare HTTP status.
fn answer(reply: web::Reply, key: &str) -> Result<Value, String> {
    let body = reply.json();
    if let Some(message) = body.as_ref().ok().map(|b| ui::text(b, "error_message")) {
        let failed = !reply.ok() || body.as_ref().is_ok_and(|b| b["success"] != true);
        if failed && !message.trim().is_empty() {
            return Err(shared::scrub(message, key));
        }
    }
    let body = reply.success()?.json()?;
    if body["success"] != true {
        return Err("Parcel did not accept the request. Check your API key.".into());
    }
    Ok(body)
}

async fn deliveries(key: &str, mode: &str) -> Result<Vec<Value>, String> {
    let reply = web::Request::get(format!("{API}/deliveries/?filter_mode={mode}"))
        .header("api-key", key)
        .send()
        .await?;
    let body = answer(reply, key)?;
    let all = body["deliveries"].as_array().ok_or("Parcel sent an unexpected answer")?;
    let good: Vec<Value> = all
        .iter()
        .filter(|d| d["tracking_number"].is_string() && d["carrier_code"].is_string())
        .cloned()
        .collect();
    if good.is_empty() && !all.is_empty() {
        return Err("Parcel sent deliveries in an unexpected form".into());
    }
    Ok(good)
}

/// Carrier code to name.
async fn carriers() -> Result<Map<String, Value>, String> {
    let body = web::Request::get(format!("{API}/supported_carriers.json")).json().await?;
    let map: Map<String, Value> = body
        .as_object()
        .ok_or("Parcel sent an unexpected carrier list")?
        .iter()
        .filter_map(|(code, value)| {
            let name = value.as_str().or_else(|| value["name"].as_str())?;
            Some((code.clone(), json!(ui::clean_line(name, 120))))
        })
        .collect();
    if map.is_empty() {
        return Err("Parcel sent an empty carrier list".into());
    }
    Ok(map)
}

async fn load_carriers(state: &mut Value) -> Option<String> {
    if state["carriers"].as_object().is_some_and(|map| !map.is_empty()) {
        return None;
    }
    match carriers().await {
        Ok(map) => {
            state["carriers"] = Value::Object(map);
            None
        }
        Err(error) => Some(error),
    }
}

// ---------------------------------------------------------------- my-deliveries

fn history(delivery: &Value, month_first: bool, today: NaiveDate) -> String {
    let events = list(&delivery["events"]);
    if events.is_empty() {
        return "No tracking history yet.".into();
    }
    let mut out = String::new();
    for event in events.iter().take(60) {
        let time = event_time(ui::text(event, "date"), month_first, today);
        out.push_str(&format!(
            "**{}**  \n{}",
            ui::escape_markdown(&time),
            ui::escape_markdown(&ui::clean_line(ui::text(event, "event"), 600)),
        ));
        for key in ["location", "additional"] {
            let extra = ui::clean_line(ui::text(event, key), 300);
            if !extra.is_empty() {
                out.push_str(&format!("  \n_{}_", ui::escape_markdown(&extra)));
            }
        }
        out.push_str("\n\n");
    }
    out
}

fn row(view: &mut ui::View, state: &Value, delivery: &Value, index: usize, month_first: bool) -> Value {
    let today = Local::now().date_naive();
    let code = ui::text(delivery, "carrier_code");
    let tracking = ui::text(delivery, "tracking_number");
    let carrier = state["carriers"][code].as_str().map_or_else(|| code.to_uppercase(), str::to_owned);
    let described = ui::clean_line(ui::text(delivery, "description"), 200);
    let title = if described.is_empty() { format!("Package from {carrier}") } else { described };
    let status_code = delivery["status_code"].as_i64().unwrap_or(-1);
    let (date, days) = expected(delivery, month_first, today);
    let days = days.filter(|_| status_code != 0);
    let track = format!(
        "https://parcel.app/webtrack.php?platform=mac&type={}&code={}",
        sdk::encode_component(code),
        sdk::encode_component(tracking),
    );
    let ids = vec![
        view.action("Track on Website", "open", track),
        view.action("Copy Tracking Number", "copy", tracking),
        view.action("Open Parcel Web", "open", WEB),
        view.action("Add New Delivery", "add", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut accessories = vec![json!({"tag": status(status_code)})];
    if let Some(days) = days {
        accessories.push(json!({"text": countdown(days)}));
    }
    let when = match days {
        Some(days @ (..=-2 | 2..)) => format!("{date} ({})", countdown(days)),
        _ => date,
    };
    let mut rows = vec![
        shared::label("Package", &title),
        shared::label("Expected", &when),
        shared::label("Status", status(status_code)),
        shared::label("Carrier", &carrier),
        shared::label("Tracking Number", tracking),
    ];
    let extra = ui::clean_line(ui::text(delivery, "extra_information"), 400);
    if !extra.is_empty() {
        rows.push(shared::label("Additional Info", &extra));
    }
    let mut item = ui::list_item(&format!("d-{index}"), &title, "", None, ids);
    item["props"]["accessories"] = json!(accessories);
    item["props"]["keywords"] = json!([tracking, carrier, status(status_code)]);
    item["children"] = json!([shared::pane(&history(delivery, month_first, today), rows)]);
    item
}

async fn show_deliveries(payload: &Value, state: &mut Value) -> Value {
    let key = shared::pref(payload, "apiKey");
    if key.is_empty() {
        return shared::setup(
            state,
            "My Deliveries",
            "Add your Parcel API key in the settings. Create one in Parcel Web; it needs a Parcel \
             Premium subscription.",
            Some(WEB),
        );
    }
    let mode = if state["mode"] == "recent" { "recent" } else { "active" };
    let month_first = shared::pref(payload, "ambiguousDotDateOrder") != "day_month";
    let (found, _) = tokio::join!(deliveries(&key, mode), load_carriers(state));
    let mut view = ui::View::default();
    let filter = view.dropdown(
        "Which deliveries",
        mode,
        "mode",
        [("active", "Active Deliveries"), ("recent", "Recent Deliveries")].into_iter(),
    );
    let children = match &found {
        Ok(rows) if !rows.is_empty() => rows
            .iter()
            .take(ROWS)
            .enumerate()
            .map(|(index, delivery)| row(&mut view, state, delivery, index, month_first))
            .collect(),
        Ok(_) => {
            let other = if mode == "active" { "Show Recent Deliveries" } else { "Show Active Deliveries" };
            let ids = [
                view.action("Add New Delivery", "add", Value::Null),
                view.action(other, "mode", if mode == "active" { "recent" } else { "active" }),
                view.action("Refresh", "refresh", Value::Null),
                view.action("Open Parcel Web", "open", WEB),
            ];
            let title = if mode == "active" { "No active deliveries" } else { "No recent deliveries" };
            vec![ui::empty("List.EmptyView", title, "Add a delivery to follow it here.", &ids)]
        }
        Err(reason) => {
            let ids = [
                view.action("Refresh", "refresh", Value::Null),
                view.action("Open Settings", "settings", Value::Null),
                view.action("Open Parcel Web", "open", WEB),
            ];
            vec![ui::empty("List.EmptyView", "Could not load your deliveries", reason, &ids)]
        }
    };
    let detail = found.is_ok_and(|rows| !rows.is_empty());
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search deliveries", "isShowingDetail": detail,
               "searchBarAccessory": filter}),
        children,
    );
    shared::finish(view, state, "My Deliveries", root)
}

// ---------------------------------------------------------------- add-delivery

async fn show_form(payload: &Value, state: &mut Value) -> Value {
    if shared::pref(payload, "apiKey").is_empty() {
        return shared::setup(
            state,
            "Add Delivery",
            "Add your Parcel API key in the settings. Create one in Parcel Web; it needs a Parcel \
             Premium subscription.",
            Some(WEB),
        );
    }
    let failed = load_carriers(state).await;
    let form = state["form"].clone();
    let mut view = ui::View::default();
    let mut ids = vec![view.submit("Add Delivery", "save", Value::Null)];
    if failed.is_some() {
        ids.push(view.action("Retry Loading Carriers", "refresh", Value::Null));
    }
    ids.push(view.action("Open Parcel Web", "open", WEB));
    let mut names: Vec<(String, String)> = state["carriers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(code, name)| (code.clone(), name.as_str().unwrap_or(code).to_owned()))
        .collect();
    names.sort_by_key(|(_, name)| name.to_lowercase());
    names.insert(0, (String::new(), "Choose a carrier".into()));
    let mut fields = vec![];
    if let Some(reason) = failed {
        fields.push(ui::node(
            "Form.Description",
            json!({"title": "Carriers", "text": format!("The carrier list could not be loaded. {reason}")}),
            vec![],
        ));
    }
    let text = |key: &str| ui::text(&form, key).to_owned();
    fields.extend([
        shared::required(shared::input(
            "Form.TextField",
            "trackingNumber",
            "Tracking Number",
            &text("trackingNumber"),
            "As printed on the label",
        )),
        shared::choice("carrierCode", "Carrier", &text("carrierCode"), None, names),
        shared::required(shared::input(
            "Form.TextField",
            "description",
            "Description",
            &text("description"),
            "What is in the package",
        )),
        ui::node(
            "Form.Checkbox",
            json!({"id": "confirmationNotification", "title": "Confirmation",
                   "label": "Send me a push notification when it is added",
                   "defaultValue": form["confirmationNotification"] == true}),
            vec![],
        ),
    ]);
    let root = ui::node("Form", json!({"actionIds": ids}), fields);
    shared::finish(view, state, "Add Delivery", root)
}

fn language() -> String {
    std::env::var("LANG")
        .ok()
        .and_then(|lang| lang.get(..2).map(str::to_lowercase))
        .filter(|code| code.chars().all(|c| c.is_ascii_lowercase()))
        .unwrap_or_else(|| "en".into())
}

async fn add(payload: &Value, state: &mut Value) -> Result<String, String> {
    let form = payload["formValues"].clone();
    state["form"] = form.clone();
    let tracking = ui::text(&form, "trackingNumber").trim().to_owned();
    let description = ui::text(&form, "description").trim().to_owned();
    let carrier = plain(&form["carrierCode"]);
    if tracking.is_empty() {
        return Err("Enter the tracking number".into());
    }
    if carrier.is_empty() {
        return Err("Choose a carrier".into());
    }
    if description.is_empty() {
        return Err("Enter a description".into());
    }
    let key = shared::pref(payload, "apiKey");
    let reply = web::Request::post(
        format!("{API}/add-delivery/"),
        json!({
            "tracking_number": tracking,
            "carrier_code": carrier,
            "description": description,
            "send_push_confirmation": form["confirmationNotification"] == true,
            "language": language(),
        }),
    )
    .header("api-key", key.as_str())
    .send()
    .await?;
    answer(reply, &key)?;
    Ok(tracking)
}

fn show_added(state: &mut Value, tracking: &str) -> Value {
    let name = ui::text(&state["form"], "description").to_owned();
    state["form"] = json!({});
    let mut view = ui::View::default();
    let ids = [
        view.action("Show My Deliveries", "deliveries", Value::Null),
        view.action("Add Another Delivery", "refresh", Value::Null),
        view.action("Copy Tracking Number", "copy", tracking),
    ];
    let markdown = format!(
        "# Delivery added\n\n**{}**\n\nTracking number {}. Parcel can need a few minutes to find it.",
        ui::escape_markdown(&ui::clean_line(&name, 200)),
        ui::escape_markdown(tracking),
    );
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    let reply = shared::finish(view, state, "Add Delivery", root);
    shared::with_toast(reply, true, "Delivery added", "")
}

async fn launch(ctx: &ExtensionContext, command: &str) -> CoreResult {
    ctx.host("host.window.launchCommand", json!({"commandName": command})).await?;
    Ok(sdk::unchanged())
}

async fn show(command: &str, payload: &Value, state: &mut Value) -> Value {
    match command {
        "add-delivery" => show_form(payload, state).await,
        _ => show_deliveries(payload, state).await,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => Ok(show(command, payload, state).await),
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(show(command, payload, state).await);
            };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "add" => return launch(ctx, "add-delivery").await,
                "deliveries" => return launch(ctx, "my-deliveries").await,
                "mode" => {
                    let chosen = payload["formValues"]["value"].as_str().or(data.as_str());
                    state["mode"] = json!(chosen.unwrap_or("active"));
                }
                "save" => {
                    return Ok(match add(payload, state).await {
                        Ok(tracking) => show_added(state, &tracking),
                        Err(error) => {
                            let form = show_form(payload, state).await;
                            shared::with_toast(form, false, "Delivery not added", &error)
                        }
                    });
                }
                _ => {}
            }
            Ok(show(command, payload, state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn read(raw: &str, month_first: bool) -> Option<(NaiveDate, Option<String>)> {
        parse(raw, month_first, day(2025, 7, 1))
            .map(|w| (w.day, w.time.map(|t| t.format("%H:%M:%S").to_string())))
    }

    #[test]
    fn carrier_dates_are_understood() {
        let time = |t: &str| Some(t.to_owned());
        for (raw, date, clock) in [
            ("06.25.2025 08:15", day(2025, 6, 25), time("08:15:00")),
            ("25.06.2025 08:15:30", day(2025, 6, 25), time("08:15:30")),
            ("June 5, 2025 14:05", day(2025, 6, 5), time("14:05:00")),
            ("2025-06-05 14:05:09", day(2025, 6, 5), time("14:05:09")),
            ("Saturday, 31 May 5:26 am", day(2025, 5, 31), time("05:26:00")),
            ("Saturday, 31 May", day(2025, 5, 31), None),
            ("domingo 24 agosto 11:23 PM", day(2025, 8, 24), time("23:23:00")),
            ("domingo 24 de agosto", day(2025, 8, 24), None),
            ("sábado 1 março 12:00 am", day(2025, 3, 1), time("00:00:00")),
        ] {
            assert_eq!(read(raw, true), Some((date, clock)), "{raw}");
        }
        for bad in ["", "--//--", "soon", "32.13.2025", "31.02.2025 10:00", "05.06.2025 25:00", "Завтра", "📦 5"] {
            assert_eq!(read(bad, true), None, "{bad}");
        }
        assert_eq!(read(&"9".repeat(5000), true), None);
    }

    #[test]
    fn the_preference_decides_only_ambiguous_dates() {
        assert_eq!(read("06.07.2025 10:00", true).unwrap().0, day(2025, 6, 7));
        assert_eq!(read("06.07.2025 10:00", false).unwrap().0, day(2025, 7, 6));
        assert_eq!(read("20.07.2025 10:00", true), read("20.07.2025 10:00", false));
    }

    #[test]
    fn a_date_without_a_year_is_the_nearest_one() {
        let january = day(2026, 1, 3);
        assert_eq!(parse("Wednesday, 31 December", true, january).unwrap().day, day(2025, 12, 31));
        let december = day(2025, 12, 30);
        assert_eq!(parse("Friday, 2 January", true, december).unwrap().day, day(2026, 1, 2));
    }

    #[test]
    fn expected_ranges_read_well() {
        let today = day(2025, 6, 10);
        let text = |start: &str, end: &str| {
            expected(&json!({"date_expected": start, "date_expected_end": end}), true, today)
        };
        assert_eq!(text("2025-06-10 10:45:00", "2025-06-10 12:45:00"), ("Today 10:45 to 12:45".into(), Some(0)));
        assert_eq!(text("2025-06-11 00:00:00", ""), ("Tomorrow".into(), Some(1)));
        assert_eq!(text("2025-06-13 00:00:00", "2025-06-20 00:00:00"), ("Friday to Jun 20".into(), Some(3)));
        assert_eq!(text("2024-12-24 00:00:00", ""), ("Dec 24, 2024".into(), Some(-168)));
        assert_eq!(text("--//--", ""), ("Not available".into(), None));
        assert_eq!(text("week 24", ""), ("week 24".into(), None));
        assert_eq!(expected(&json!({}), true, today), ("Not available".into(), None));
        assert_eq!(countdown(-1), "1 day late");
        assert_eq!(countdown(5), "in 5 days");
    }

    #[test]
    fn odd_deliveries_do_not_break_the_history() {
        let delivery = json!({"events": [{}, {"event": "Ł*ódź* 📦", "date": "--//--", "location": null}]});
        let text = history(&delivery, true, day(2025, 6, 10));
        assert!(text.contains("Ł\\*ódź\\* 📦") && text.contains("Time not given"), "{text}");
    }
}
