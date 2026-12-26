//! Personio: tracks working times and shows attendances through the API of Personio. A time is
//! sent once, after a question, and nothing about colleagues is written to a file.
use crate::{
    kit::{self, fact, text, After, App, Fact, Fault, Page, Row, View},
    net::{address, Service},
    secrets,
};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.personio.de/v1";
const SECRET: &str = "personio";
/// A token is good for 24 hours.
const TOKEN_LASTS: i64 = 23 * 60 * 60;
const DRAFT: &str = "draft";
/// How long what was typed into the form of the day is offered again: start and break.
const START_LASTS: i64 = 14 * 60 * 60;
const BREAK_LASTS: i64 = 10 * 60 * 60;
const LOOK: &str = "Look at your attendances in Personio before you submit this time again.";
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

struct Personio;

fn reason(answer: &Value) -> Option<String> {
    let error = &answer["error"];
    let mut said = error["message"].as_str().or(error.as_str())?.to_owned();
    // Details about single fields: `{"date": ["is wrong"]}` or a list of texts.
    let mut details = vec![];
    for part in error["error_data"].as_object().into_iter().flat_map(|fields| fields.values()).chain(error["detailed_message"].as_array().into_iter().flatten()).take(5) {
        details.extend(part.as_str().or(part[0].as_str()).or(part["error_msg"].as_str()).map(str::to_owned));
    }
    if !details.is_empty() {
        said = format!("{said}: {}", details.join(", "));
    }
    Some(said)
}

fn service(secret: &str) -> Service {
    Service { name: "Personio", reason, secret: secret.to_owned() }
}

async fn sign_in(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let (id, secret) = (kit::pref(payload, "clientId"), kit::pref(payload, "clientSecret"));
    if id.is_empty() || secret.is_empty() {
        return Err(Fault::setup("Client ID and Secret Needed", "Enter the client ID and the client secret of your Personio company in the extension settings."));
    }
    let service = service(&secret);
    let reply = service.ask(|| web::Request::post(format!("{API}/auth"), json!({"client_id": id, "client_secret": secret}))).await?;
    if matches!(reply.status, 400..=403) {
        let said = reply.json().ok().and_then(|answer| service.said(&answer)).map(|said| format!(" Personio says: {said}")).unwrap_or_default();
        return Err(Fault::setup("Check Your Credentials", format!("Please check your client ID, client secret and API permissions.{said}")));
    }
    let answer = service.judge(&reply)?;
    let token = text(&answer["data"], "token").to_owned();
    if token.is_empty() || token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(service.strange());
    }
    secrets::save(ctx, SECRET, json!({"client": id, "token": token, "at": Utc::now().timestamp()})).await?;
    Ok(token)
}

/// The saved token, while it lasts and belongs to the client in the settings, or a new one.
async fn token(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let kept = secrets::load(ctx, SECRET).await.unwrap_or_default();
    let age = kept["at"].as_i64().map_or(-1, |at| Utc::now().timestamp().saturating_sub(at));
    if (0..TOKEN_LASTS).contains(&age) && !text(&kept, "token").is_empty() && text(&kept, "client") == kit::pref(payload, "clientId") {
        return Ok(text(&kept, "token").to_owned());
    }
    sign_in(ctx, payload).await
}

/// A read. An ended token is replaced once.
async fn read(ctx: &ExtensionContext, payload: &Value, path: &str) -> Result<Value, Fault> {
    let mut token = token(ctx, payload).await?;
    for last in [false, true] {
        let service = service(&token);
        let reply = service.ask(|| web::Request::get(format!("{API}{path}")).bearer(&token).timeout(30).limit(16 * 1024 * 1024)).await?;
        if reply.status == 401 && !last {
            token = sign_in(ctx, payload).await?;
            continue;
        }
        let answer = service.judge(&reply)?;
        if answer["success"] == false {
            return Err(service.said(&answer).map_or_else(|| service.strange(), |said| Fault::titled("Personio Refused This", said)));
        }
        return Ok(answer);
    }
    Err(Fault::unknown())
}

fn employee(payload: &Value) -> Result<u64, Fault> {
    let number = kit::pref(payload, "employeeNumber").parse::<u64>().ok().filter(|number| *number > 0);
    number.ok_or_else(|| Fault::setup("Employee Number Needed", "Enter your employee number, a plain number, in the settings of this command. The command Find Employee Number shows it."))
}

/// A value of an employee, which comes with its label around it.
fn value(attributes: &Value, name: &str) -> String {
    let raw = &attributes[name];
    kit::line(&kit::id(if raw.is_object() { &raw["value"] } else { raw }))
}

/// A time as a date field gives it. One without a zone is in the zone of this computer.
fn moment(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Utc));
    }
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"];
    let written = formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())?;
    Some(written.and_local_timezone(Local).earliest()?.with_timezone(&Utc))
}

/// What is sent for one working time.
#[derive(Debug, PartialEq)]
struct Work {
    date: String,
    start: String,
    end: String,
    pause: i64,
}

fn work(start: &str, end: &str, pause: &str, zone: Tz) -> Result<Work, kit::Errors> {
    let mut errors = kit::Errors::new();
    let (from, to) = (moment(start), moment(end));
    if from.is_none() {
        errors.push(("startDate".into(), "You must add a valid start time.".into()));
    }
    if to.is_none() {
        errors.push(("endDate".into(), "You must add a valid end time.".into()));
    }
    let pause = if pause.is_empty() { Some(0) } else { pause.parse::<i64>().ok().filter(|minutes| (0..=1440).contains(minutes)) };
    if pause.is_none() {
        errors.push(("breakTime".into(), "The break is a number of minutes, such as 30.".into()));
    }
    let (Some(from), Some(to), Some(pause)) = (from, to, pause) else { return Err(errors) };
    let (from, to) = (from.with_timezone(&zone), to.with_timezone(&zone));
    if to <= from {
        errors.push(("endDate".into(), "The end has to be after the start.".into()));
    } else if from.date_naive() != to.date_naive() {
        errors.push(("endDate".into(), format!("Start and end have to be on the same day in the timezone of your company ({zone}).")));
    } else if (to - from).num_minutes() <= pause {
        errors.push(("breakTime".into(), "The break has to be shorter than the working time.".into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Work { date: from.format("%Y-%m-%d").to_string(), start: from.format("%H:%M").to_string(), end: to.format("%H:%M").to_string(), pause })
}

async fn submit(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let number = employee(payload)?;
    let zone = kit::pref(payload, "timezone");
    let zone: Tz = if zone.is_empty() { Tz::UTC } else { zone.parse().map_err(|_| Fault::setup("Check the Timezone", "Choose the timezone of your company in the extension settings."))? };
    let work = match work(kit::entry(payload, "startDate"), kit::entry(payload, "endDate"), kit::entry(payload, "breakTime"), zone) {
        Ok(work) => work,
        Err(errors) => {
            kit::check(screen, errors)?;
            return Err(Fault::unknown());
        }
    };
    let Work { date, start, end, pause } = &work;
    let question = format!("Do you want to submit the time from {start} to {end} with a break of {pause} minutes?\n\n{date}, {zone}");
    if !kit::confirm(ctx, "Are you sure?", &question, "Submit").await? {
        return Err(Fault::titled("Submit was cancelled", "Nothing was sent."));
    }
    let token = token(ctx, payload).await?;
    let service = service(&token);
    let body = json!({"attendances": [{"employee": number, "date": date, "start_time": start, "end_time": end, "break": pause}]});
    let result = service.change(web::Request::post(format!("{API}/company/attendances"), body).bearer(&token).timeout(30), LOOK).await;
    let answer = match result {
        Err(fault) if fault.title == "Not Accepted" => {
            secrets::remove(ctx, SECRET).await?;
            return Err(Fault::titled("Not Sent", "Your sign-in at Personio had ended, so this time was not added. Submit it again to sign in anew."));
        }
        result => result?,
    };
    if answer["success"] == false {
        return Err(Fault::titled("Personio Refused This Time", service.said(&answer).unwrap_or("It gave no reason.".into())));
    }
    Ok(After::Done("Time Tracked 🎉".into(), format!("{date}, {start} to {end}")))
}

/// Keeps what was typed for the next time this command opens.
async fn draft(ctx: &ExtensionContext, field: &'static str, value: String) -> Result<(), String> {
    let kept = json!({"value": value, "at": Utc::now().timestamp()});
    let edit = move |store: &mut Value| {
        if let Some(fields) = store.as_object_mut() {
            fields.insert(field.into(), kept);
        }
        Ok(())
    };
    sdk::update_store(ctx, DRAFT, edit).await.map(drop)
}

fn still(draft: &Value, field: &str, lasts: i64, now: i64) -> Option<String> {
    let age = now.saturating_sub(draft[field]["at"].as_i64()?);
    (0..lasts).contains(&age).then(|| text(&draft[field], "value").to_owned()).filter(|value| !value.is_empty())
}

fn hour(raw: &str) -> Option<NaiveTime> {
    ["%H:%M", "%H:%M:%S"].iter().find_map(|format| NaiveTime::parse_from_str(raw, format).ok())
}

/// `145` as `2 hours and 25 minutes`
fn spoken(minutes: i64) -> String {
    let part = |n: i64, thing: &str| kit::count(usize::try_from(n).unwrap_or(0), thing);
    match (minutes / 60, minutes % 60) {
        (0, rest) => part(rest, "minute"),
        (hours, 0) => part(hours, "hour"),
        (hours, rest) => format!("{} and {}", part(hours, "hour"), part(rest, "minute")),
    }
}

fn attendance(raw: &Value) -> Option<Value> {
    let from = raw["attributes"].as_object()?;
    let field = |name: &str| kit::line(&kit::id(from.get(name).unwrap_or(&Value::Null)));
    let (start, end) = (field("start_time"), field("end_time"));
    let minutes = hour(&start).zip(hour(&end)).map(|(start, end)| (end - start).num_minutes().abs());
    let flag = |name: &str| from.get(name).is_some_and(|flag| *flag == true);
    Some(json!({
        "id": kit::id(&raw["id"]), "date": field("date"), "start": start, "end": end, "minutes": minutes, "break": field("break"), "comment": field("comment"), "updated": field("updated_at"),
        "status": field("status"), "holiday": flag("is_holiday"), "off": flag("is_on_time_off"),
    }))
}

fn month(screen: &Value) -> usize {
    text(screen, "month").parse::<usize>().ok().filter(|month| (1..=12).contains(month)).unwrap_or(1)
}

/// The first and the last day of a month.
fn span(year: i32, month: usize) -> Option<(NaiveDate, NaiveDate)> {
    let month = u32::try_from(month).ok()?;
    let next = if month == 12 { NaiveDate::from_ymd_opt(year.checked_add(1)?, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    Some((NaiveDate::from_ymd_opt(year, month, 1)?, next?.pred_opt()?))
}

fn dash(value: &str) -> &str {
    if value.is_empty() { "-" } else { value }
}

fn facts(row: &Value, name: &str, total: &(i64, usize)) -> Vec<Fact> {
    let plain = |key: &str| dash(text(row, key)).to_owned();
    let mut tags = vec![];
    if row["off"] == true {
        tags.push(("Time Off".to_owned(), "orange"));
    }
    if row["holiday"] == true {
        tags.push(("Holiday".to_owned(), "green"));
    }
    if tags.is_empty() {
        tags.push(("Work".to_owned(), "blue"));
    }
    vec![
        fact("Date", plain("date")),
        fact("Start", plain("start")),
        fact("End", plain("end")),
        fact("Duration", row["minutes"].as_i64().map_or("-".into(), spoken)),
        fact("Break", if text(row, "break").is_empty() { "-".into() } else { format!("{} minutes", text(row, "break")) }),
        fact("Updated At", plain("updated")),
        fact("Acceptance Status", plain("status")),
        Fact::Tags("Attendance Status".into(), tags),
        fact("Comment", plain("comment")),
        Fact::Line,
        fact(&format!("Total Hours in {name}"), spoken(total.0)),
        fact(&format!("Total Attendances in {name}"), total.1.to_string()),
    ]
}

/// How many there are when Personio did not send all of them.
fn beyond(answer: &Value, sent: usize) -> Option<u64> {
    let all = answer["metadata"]["total_elements"].as_u64()?;
    (usize::try_from(all).is_ok_and(|all| all > sent) && answer["metadata"]["total_pages"].as_u64().is_some_and(|pages| pages > 1)).then_some(all)
}

fn attendances_page(screen: &Value, view: &mut View) -> Page {
    let name = MONTHS[month(screen) - 1];
    let all = kit::array(&screen["rows"]);
    let days: std::collections::HashSet<&str> = all.iter().map(|row| text(row, "date")).collect();
    let total = (all.iter().filter_map(|row| row["minutes"].as_i64()).sum(), days.len());
    let (found, more) = kit::matching(screen, |row| format!("{} {} - {}", text(row, "date"), text(row, "start"), text(row, "end")));
    let mut rows = vec![];
    for row in found {
        let again = view.action("Refresh Data", "refresh", Value::Null);
        kit::key(view, "r");
        let hours = format!("{} - {}", text(row, "start"), text(row, "end"));
        let mut item = Row { id: text(row, "id"), title: text(row, "date"), subtitle: &hours, actions: vec![again], ..Row::default() }.build();
        kit::aside(&mut item, "", &facts(row, name, &total));
        rows.push(item);
    }
    let again = view.action("Refresh Data", "refresh", Value::Null);
    let title = format!("{name} {}{}", screen["year"], text(screen, "note"));
    let rows = if rows.is_empty() { vec![ui::empty("List.EmptyView", "No Attendances", &format!("Personio has no attendances for {title} that fit."), &[again])] } else { vec![ui::section(&title, rows)] };
    let mut props = kit::searched("Search by date or time", screen, more);
    props["isShowingDetail"] = json!(true);
    Page::new("Attendances", kit::list(rows, props))
}

fn employees_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "id")));
    let mut rows = vec![];
    for row in found {
        let id = text(row, "id");
        let actions = vec![kit::copy(view, "Copy Employee Number", id, "Employee number copied"), view.action("Paste Employee Number", "paste", id), kit::refresh(view)];
        rows.push(Row { id, title: text(row, "name"), subtitle: id, icon: kit::glyph("👤"), actions, ..Row::default() }.build());
    }
    let again = kit::refresh(view);
    let rows = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No Employees Found", "Try another name. Your API access may also be limited to some employees.", &[again])]
    } else {
        vec![ui::section(&format!("Employees{}", text(screen, "note")), rows)]
    };
    Page::new("Find Employee Number", kit::list(rows, kit::searched("Search by name or number", screen, more)))
}

fn time_form(screen: &Value, view: &mut View) -> Page {
    let today = screen["kind"] == "today";
    let about = if today {
        "Track your time for today by specifying the start and end times of your working day and the break you took in minutes."
    } else {
        "Submit your past times here."
    };
    let mut start = json!({"placeholder": "2026-03-05 09:00"});
    let mut pause = json!({"placeholder": "0"});
    if today {
        start["actionId"] = json!(kit::live(view, "keep-start"));
        pause["actionId"] = json!(kit::live(view, "keep-break"));
    }
    let usual = |key: &str, fallback: &str| json!(screen[key].as_str().unwrap_or(fallback));
    let fields = vec![
        kit::describe("", &format!("Hi {}\n\n{about}", text(screen, "name"))),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::field("DatePicker", "startDate", "Start time", screen, usual("start", ""), start),
        kit::field("DatePicker", "endDate", "End time", screen, json!(""), json!({"placeholder": "2026-03-05 17:30"})),
        kit::field("TextField", "breakTime", "Break (in minutes)", screen, usual("break", "0"), pause),
    ];
    let submit = view.submit("Submit Time", "submit", Value::Null);
    let number = view.action("Change Employee Number", "settings", Value::Null);
    Page::new(if today { "Track Time" } else { "Add Past Times" }, kit::form(fields, vec![submit, number]))
}

impl App for Personio {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "findEmployeeNumberCommand" => json!({"kind": "employees", "local": true}),
            "attendancesCommand" => json!({"kind": "attendances", "local": true, "month": Local::now().month().to_string()}),
            "addPastTimesCommand" => json!({"kind": "past"}),
            _ => json!({"kind": "today"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let strange = || service("").strange();
        match text(screen, "kind") {
            "employees" => {
                let answer = read(ctx, payload, "/company/employees").await?;
                let list = answer["data"].as_array().ok_or_else(strange)?;
                let mut rows: Vec<Value> = list.iter().take(20_000).map(|one| json!({"id": value(&one["attributes"], "id"), "name": value(&one["attributes"], "preferred_name")})).collect();
                rows.retain(|row| !text(row, "id").is_empty());
                screen["note"] = json!(beyond(&answer, list.len()).map(|all| format!(" (the first {} of {all})", list.len())).unwrap_or_default());
                screen["rows"] = rows.into();
            }
            "attendances" => {
                let year = Local::now().year();
                let (first, last) = span(year, month(screen)).ok_or_else(Fault::unknown)?;
                let (number, first, last) = (employee(payload)?.to_string(), first.to_string(), last.to_string());
                let path = address("/company/attendances", &[("employees[]", &number), ("start_date", &first), ("end_date", &last), ("includePending", "true")]);
                let answer = read(ctx, payload, &path).await?;
                let list = answer["data"].as_array().ok_or_else(strange)?;
                let mut rows: Vec<Value> = list.iter().take(5000).filter_map(attendance).collect();
                rows.sort_by(|a, b| (text(b, "date"), text(b, "start")).cmp(&(text(a, "date"), text(a, "start"))));
                screen["note"] = json!(beyond(&answer, list.len()).map(|all| format!(" (the first {} of {all})", list.len())).unwrap_or_default());
                screen["year"] = json!(year);
                screen["rows"] = rows.into();
            }
            kind => {
                let today = kind == "today";
                let answer = read(ctx, payload, &format!("/company/employees/{}", employee(payload)?)).await?;
                screen["name"] = json!(value(&answer["data"]["attributes"], "preferred_name"));
                if today {
                    let (draft, now) = (sdk::read_store(ctx, DRAFT).await.unwrap_or_default(), Utc::now().timestamp());
                    screen["start"] = json!(still(&draft, "start", START_LASTS, now));
                    screen["break"] = json!(still(&draft, "break", BREAK_LASTS, now));
                }
            }
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options: Vec<(String, String)> = (1..).zip(MONTHS).map(|(number, name): (u32, &str)| (number.to_string(), name.to_owned())).collect();
        let menu = kit::Choice { tooltip: "Select Month", key: "month", selected: text(screen, "month"), reload: true, keep: None };
        (screen["kind"] == "attendances").then(|| menu.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "employees" => employees_page(screen, view),
            "attendances" => attendances_page(screen, view),
            _ => time_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "submit" => return submit(ctx, payload, screen).await,
            "keep-start" => draft(ctx, "start", ui::clean_line(kit::entry(payload, "value"), 60)).await?,
            "keep-break" => draft(ctx, "break", ui::clean_line(kit::entry(payload, "value"), 20)).await?,
            _ => return Err(Fault::unknown()),
        }
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Personio, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_sent_in_the_zone_of_the_company() {
        let berlin: Tz = "Europe/Berlin".parse().unwrap();
        let sent = work("2026-07-01T06:30:00Z", "2026-07-01T15:00:00+00:00", "45", berlin).unwrap();
        assert_eq!(sent, Work { date: "2026-07-01".into(), start: "08:30".into(), end: "17:00".into(), pause: 45 });
        // In winter the clock there is one hour ahead, and a day may begin earlier than in UTC.
        assert_eq!(work("2026-01-31T23:30:00Z", "2026-02-01T01:00:00Z", "", berlin).unwrap().date, "2026-02-01");
        for zone in ["Etc/GMT+12", "Etc/GMT-14", "Etc/GMT", "America/Los_Angeles", "Asia/Tokyo"] {
            assert!(zone.parse::<Tz>().is_ok(), "{zone}");
        }
        assert!(moment("2026-03-05 14:30").is_some() && moment("2026-03-05T14:30:10").is_some());
    }

    #[test]
    fn times_that_make_no_sense_are_not_sent() {
        let field = |start: &str, end: &str, pause: &str| work(start, end, pause, Tz::UTC).unwrap_err().into_iter().map(|(field, _)| field).collect::<Vec<_>>();
        assert_eq!(field("", "вчера", "x"), ["startDate", "endDate", "breakTime"]);
        assert_eq!(field("2026-01-01T10:00:00Z", "2026-01-01T09:00:00Z", "0"), ["endDate"]);
        assert_eq!(field("2026-01-01T22:00:00Z", "2026-01-02T01:00:00Z", "0"), ["endDate"]);
        assert_eq!(field("2026-01-01T10:00:00Z", "2026-01-01T10:30:00Z", "30"), ["breakTime"]);
        assert_eq!(field("2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "-5"), ["breakTime"]);
    }

    #[test]
    fn attendances_are_read_carefully() {
        let row = attendance(&json!({"id": 7, "attributes": {"date": "2026-03-05", "start_time": "08:00", "end_time": "10:25", "break": 5, "comment": null, "is_holiday": true}})).unwrap();
        assert_eq!((&row["minutes"], &row["break"], &row["comment"], &row["holiday"]), (&json!(145), &json!("5"), &json!(""), &json!(true)));
        assert!(attendance(&json!({"id": 7, "attributes": {"start_time": "08:00", "end_time": null}})).unwrap()["minutes"].is_null());
        assert!(attendance(&json!({"id": 7})).is_none() && attendance(&json!(4)).is_none());
        assert_eq!([spoken(0), spoken(1), spoken(60), spoken(145)], ["0 minutes", "1 minute", "1 hour", "2 hours and 25 minutes"]);
        let days = |year, month| span(year, month).map(|(first, last)| format!("{first} {last}"));
        assert_eq!([days(2028, 2), days(2026, 12)], [Some("2028-02-01 2028-02-29".into()), Some("2026-12-01 2026-12-31".into())]);
    }

    #[test]
    fn drafts_end_and_reasons_are_found() {
        let draft = json!({"start": {"value": "x", "at": 100}, "break": {"value": "", "at": 100}});
        assert_eq!([still(&draft, "start", 50, 149), still(&draft, "start", 50, 150), still(&draft, "start", 50, 99), still(&draft, "break", 50, 110)], [Some("x".into()), None, None, None]);
        assert_eq!(reason(&json!({"error": {"code": 0, "message": "Wrong credentials"}})).unwrap(), "Wrong credentials");
        assert_eq!(reason(&json!({"error": {"message": "Bad", "error_data": {"date": ["is wrong"]}}})).unwrap(), "Bad: is wrong");
        assert_eq!(reason(&json!({"error": {"message": "Bad", "detailed_message": [{"error_msg": "overlaps"}]}})).unwrap(), "Bad: overlaps");
        assert_eq!(reason(&json!([])), None);
        assert_eq!(beyond(&json!({"metadata": {"total_elements": 9, "total_pages": 2}}), 5), Some(9));
        assert_eq!(beyond(&json!({"metadata": {"total_elements": 5, "total_pages": 1}}), 5), None);
    }
}
