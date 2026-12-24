use super::{dashboard, Region};
use crate::{
    array, numeric_id, text,
    ui::{self, Screen},
};
use chrono::{DateTime, Days, NaiveDate, NaiveTime, Timelike};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const REASONS: &[(&str, &str)] = &[
    ("unspecified", "Unspecified"),
    ("vacation", "Vacation"),
    ("travel", "Travel"),
    ("sick", "Sick"),
    ("public_holiday", "Public Holiday"),
];

pub fn reason_label(reason: &str) -> &'static str {
    REASONS
        .iter()
        .find(|(value, _)| *value == reason)
        .map_or("Unspecified", |(_, title)| *title)
}

fn app_field(id: &str, label: &str, value: &str) -> Value {
    ui::field("Form.TextField", id, label, value)
}

fn description(message: &str) -> Value {
    ui::node("Form.Description", json!({"text":message}), vec![])
}

pub fn booking_form(
    state: &mut Value,
    kind: &str,
    item: &Value,
    reason: &str,
    error: &str,
) -> Value {
    let title = match kind {
        "decline" => "Decline Booking",
        "cancel" => "Cancel Booking",
        _ => "Request Reschedule",
    };
    let mut screen = Screen::default();
    let review = screen.submit(
        "Review Booking Change",
        "booking-form",
        json!({"operation":kind,"id":item["uid"]}),
    );
    let back = screen.button("Back to Bookings", "back", Value::Null);
    let mut fields = vec![
        description(&format!(
            "{} · {}",
            text(item, "title"),
            text(item, "start")
        )),
        ui::field(
            "Form.TextArea",
            "reason",
            if kind == "decline" {
                "Reason (optional)"
            } else {
                "Reason"
            },
            reason,
        ),
    ];
    if !error.is_empty() {
        fields.push(description(error));
    }
    screen.form(state, title, fields, vec![review, back])
}

fn hours(item: &Value) -> String {
    format!("{}-{}", text(item, "startTime"), text(item, "endTime"))
}

fn day_hours(item: &Value, day: &str) -> String {
    array(&item["availability"])
        .iter()
        .filter(|entry| array(&entry["days"]).iter().any(|value| value == day))
        .map(hours)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn schedule_summary(item: &Value) -> String {
    let mut lines = vec![text(item, "timeZone").to_owned()];
    if item["isDefault"] == true {
        lines.push("Default schedule".into());
    }
    for day in DAYS {
        let ranges = day_hours(item, day);
        lines.push(format!(
            "{day}: {}",
            if ranges.is_empty() {
                "Unavailable"
            } else {
                &ranges
            }
        ));
    }
    for entry in array(&item["overrides"]).iter().take(40) {
        lines.push(format!("{}: {}", text(entry, "date"), hours(entry)));
    }
    lines.join("\n")
}

fn device_zone() -> Option<String> {
    let path = fs::read_link("/etc/localtime").ok()?;
    let (_, zone) = path.to_str()?.split_once("/zoneinfo/")?;
    valid_zone(zone).then(|| zone.to_owned())
}

pub fn schedule_view(state: &mut Value, item: &Value, region: Region) -> Value {
    let mut screen = Screen::default();
    let id = &item["id"];
    let mut actions = vec![
        screen.button("Back to Schedules", "back", Value::Null),
        screen.button(
            "Open Schedule in Browser",
            "open",
            json!(dashboard(region, &format!("/availability/{id}"))),
        ),
    ];
    if item["ownerId"] == state["account"]["id"] {
        for (kind, label) in [
            ("name", "Rename Schedule"),
            ("timeZone", "Edit Timezone"),
            ("override", "Add Date Override"),
        ] {
            actions.push(screen.button(label, "schedule-edit", json!({"id":id,"kind":kind})));
        }
        if device_zone().is_some() {
            actions.push(screen.button(
                "Set to Device Timezone",
                "device-zone",
                json!({"id":id,"kind":"timeZone"}),
            ));
        }
        if item["isDefault"] != true {
            actions.push(screen.button("Set as Default", "default", id.clone()));
        }
        for day in DAYS {
            actions.push(screen.button(
                &format!("Edit {day} Hours"),
                "schedule-edit",
                json!({"id":id,"kind":"hours","key":day}),
            ));
        }
        for entry in array(&item["overrides"]).iter().take(40) {
            let date = text(entry, "date");
            actions.push(screen.button(
                &format!("Edit Override for {date}"),
                "schedule-edit",
                json!({"id":id,"kind":"override","key":date}),
            ));
            actions.push(screen.button(
                &format!("Remove Override for {date}"),
                "remove-override",
                json!({"id":id,"kind":"override","key":date}),
            ));
        }
    }
    screen.detail(
        state,
        text(item, "name"),
        &ui::plain(&schedule_summary(item)),
        actions,
    )
}

fn value<'a>(values: &'a Value, key: &str, default: &'a str) -> &'a str {
    values[key].as_str().unwrap_or(default)
}

pub fn schedule_form(
    state: &mut Value,
    item: &Value,
    kind: &str,
    key: &str,
    values: &Value,
    error: &str,
) -> Value {
    let mut screen = Screen::default();
    let review = screen.submit(
        "Review Schedule Change",
        "schedule-form",
        json!({"id":item["id"],"kind":kind,"key":key}),
    );
    let back = screen.button("Back to Schedule", "schedule", item["id"].clone());
    let mut fields = match kind {
        "name" => vec![app_field("name","Schedule Name",value(values,"name",text(item,"name")))],
        "timeZone" => vec![app_field("timeZone","IANA Timezone",value(values,"timeZone",text(item,"timeZone"))),
            description("For example, Europe/Paris or America/New_York.")],
        "hours" => vec![app_field("hours",&format!("{key} Hours"),value(values,"hours",&day_hours(item,key))),
            description("Use comma-separated 24-hour ranges, such as 09:00-12:00, 13:00-17:00. Leave blank for unavailable.")],
        _ => {
            let existing = array(&item["overrides"]).iter().find(|entry| text(entry,"date") == key);
            vec![app_field("date","Date (YYYY-MM-DD)",value(values,"date",key)),
                app_field("hours","Override Hours",value(values,"hours",&existing.map(hours).unwrap_or_default())),
                description("Use one 24-hour range, such as 09:00-17:00. Leave blank for unavailable.")]
        }
    };
    if !error.is_empty() {
        fields.push(description(error));
    }
    screen.form(state, "Edit Schedule", fields, vec![review, back])
}

fn date(raw: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .filter(|date| raw.len() == 10 && date.format("%Y-%m-%d").to_string() == raw)
        .ok_or_else(|| "Enter a valid date in YYYY-MM-DD format.".into())
}

fn time(raw: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(raw, "%H:%M")
        .ok()
        .filter(|_| raw.len() == 5)
        .ok_or_else(|| "Enter times in 24-hour HH:MM format.".into())
}

fn range(raw: &str) -> Result<(NaiveTime, NaiveTime), String> {
    let (start, end) = raw
        .trim()
        .split_once('-')
        .ok_or("Use a range such as 09:00-17:00.")?;
    let start = time(start.trim())?;
    let end = time(end.trim())?;
    if start >= end {
        return Err("Each range must end after it starts.".into());
    }
    Ok((start, end))
}

fn valid_zone(zone: &str) -> bool {
    !zone.is_empty()
        && zone.len() < 100
        && zone.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'+'))
        })
        && fs::metadata(PathBuf::from("/usr/share/zoneinfo").join(zone))
            .is_ok_and(|meta| meta.is_file())
}

pub fn schedule_patch(
    op: &str,
    target: &Value,
    item: &Value,
    values: &Value,
) -> Result<(Value, String), String> {
    let kind = text(target, "kind");
    let key = text(target, "key");
    match (op, kind) {
        ("default", _) => Ok((
            json!({"isDefault":true}),
            "Make this your default schedule.".into(),
        )),
        ("device-zone", _) | (_, "timeZone") => {
            let zone = if op == "device-zone" {
                device_zone().unwrap_or_default()
            } else {
                text(values, "timeZone").trim().to_owned()
            };
            if !valid_zone(&zone) {
                return Err("Enter a valid IANA timezone.".into());
            }
            Ok((json!({"timeZone":zone}), format!("Set timezone to {zone}.")))
        }
        (_, "name") => {
            let name = text(values, "name").trim();
            if name.is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
                return Err("Enter a single-line name of up to 100 bytes.".into());
            }
            Ok((
                json!({"name":name}),
                format!("Rename this schedule to {name}."),
            ))
        }
        (_, "hours") if DAYS.contains(&key) => {
            let raw = text(values, "hours").trim();
            let mut ranges = vec![];
            if !raw.is_empty() {
                for entry in raw.split(',').take(17) {
                    ranges.push(range(entry)?);
                }
            }
            ranges.sort_unstable();
            if ranges.len() > 16 || ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err("Use at most 16 non-overlapping ranges.".into());
            }
            let mut availability = array(&item["availability"]).iter().filter_map(|entry| {
                let days = array(&entry["days"]).iter().filter(|day| *day != key).collect::<Vec<_>>();
                (!days.is_empty()).then(|| json!({"days":days,"startTime":entry["startTime"],"endTime":entry["endTime"]}))
            }).collect::<Vec<_>>();
            availability.extend(ranges.iter().map(|(start,end)| json!({
                "days":[key],"startTime":start.format("%H:%M").to_string(),"endTime":end.format("%H:%M").to_string()
            })));
            Ok((
                json!({"availability":availability}),
                format!(
                    "Replace {key} hours with {}.",
                    if raw.is_empty() { "Unavailable" } else { raw }
                ),
            ))
        }
        (_, "override") => {
            let mut overrides = array(&item["overrides"]).to_vec();
            if op == "remove-override" {
                date(key)?;
                overrides.retain(|entry| entry["date"] != key);
                return Ok((
                    json!({"overrides":overrides}),
                    format!("Remove the date override for {key}."),
                ));
            }
            let day = text(values, "date").trim();
            date(day)?;
            if !key.is_empty() && key != day && overrides.iter().any(|entry| entry["date"] == day) {
                return Err("Another override already uses that date.".into());
            }
            let raw = text(values, "hours").trim();
            let (start, end) = if raw.is_empty() {
                (NaiveTime::MIN, NaiveTime::MIN)
            } else {
                range(raw)?
            };
            overrides
                .retain(|entry| entry["date"] != day && (key.is_empty() || entry["date"] != key));
            overrides.push(
                json!({"date":day,"startTime":start.format("%H:%M").to_string(),
                "endTime":end.format("%H:%M").to_string()}),
            );
            overrides.sort_by(|a, b| text(a, "date").cmp(text(b, "date")));
            Ok((
                json!({"overrides":overrides}),
                format!(
                    "Set {day} to {}.",
                    if raw.is_empty() { "Unavailable" } else { raw }
                ),
            ))
        }
        _ => Err("Unknown schedule edit.".into()),
    }
}

pub fn ooo_dates(item: &Value) -> (String, String) {
    let start = DateTime::parse_from_rfc3339(text(item, "start"))
        .ok()
        .map(|value| value.date_naive().to_string())
        .unwrap_or_default();
    let end = DateTime::parse_from_rfc3339(text(item, "end"))
        .ok()
        .map(|value| {
            let day = value.date_naive();
            if value.time().num_seconds_from_midnight() == 0 {
                day.pred_opt().unwrap_or(day).to_string()
            } else {
                day.to_string()
            }
        })
        .unwrap_or_default();
    (start, end)
}

pub fn ooo_form(
    state: &mut Value,
    item: &Value,
    values: &Value,
    standalone: bool,
    message: &str,
) -> Value {
    let mut screen = Screen::default();
    let review = screen.submit("Review Out of Office", "ooo-form", Value::Null);
    let mut actions = vec![review];
    if standalone {
        actions.push(screen.submit("Save Draft on This Device", "save-draft", Value::Null));
    } else {
        actions.push(screen.button("Back to Out of Office", "back", Value::Null));
    }
    let (start, end) = ooo_dates(item);
    let reason = item["reason"].as_str().unwrap_or("unspecified");
    let redirect = numeric_id(&item["toUserId"])
        .map(|id| id.to_string())
        .unwrap_or_default();
    let mut fields = vec![
        app_field(
            "start",
            "First Day (YYYY-MM-DD)",
            value(values, "start", &start),
        ),
        app_field("end", "Last Day (YYYY-MM-DD)", value(values, "end", &end)),
        ui::options(
            "Form.Dropdown",
            json!({"id":"reason","title":"Reason","value":value(values,"reason",reason)}),
            REASONS,
        ),
        ui::field(
            "Form.TextArea",
            "notes",
            "Notes",
            value(values, "notes", text(item, "notes")),
        ),
    ];
    let mut options = vec![("0".to_owned(), "No Redirect".to_owned())];
    for member in array(&state["teammates"]) {
        options.push((member["id"].to_string(), text(member, "label").to_owned()));
    }
    if !redirect.is_empty() && !options.iter().any(|(id, _)| id == &redirect) {
        options.push((redirect.clone(), "Current redirect (keep)".into()));
    }
    if options.len() > 1 {
        let borrowed = options
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect::<Vec<_>>();
        let default = if redirect.is_empty() { "0" } else { &redirect };
        fields.push(ui::options("Form.Dropdown",json!({
            "id":"toUserId","title":"Redirect Bookings To","value":value(values,"toUserId",default)
        }),&borrowed));
    }
    if !message.is_empty() {
        fields.push(description(message));
    }
    screen.form(
        state,
        if item.is_null() {
            "Create Out of Office"
        } else {
            "Edit Out of Office"
        },
        fields,
        actions,
    )
}

pub fn ooo_patch(
    state: &Value,
    item: &Value,
    values: &Value,
) -> Result<(Value, String, Value), String> {
    let start = date(text(values, "start").trim())?;
    let end = date(text(values, "end").trim())?;
    let exclusive = end
        .checked_add_days(Days::new(1))
        .ok_or("Invalid end date.")?;
    if end < start || exclusive.format("%Y-%m-%d").to_string().len() != 10 {
        return Err("The last day must be on or after the first day.".into());
    }
    let reason = value(values, "reason", "unspecified");
    if !REASONS.iter().any(|(id, _)| *id == reason) {
        return Err("Select a valid reason.".into());
    }
    let notes = text(values, "notes").trim();
    if notes.len() > 4000 || notes.contains('\0') {
        return Err("Keep notes under 4,000 bytes.".into());
    }
    let mut data = json!({"start":format!("{start}T00:00:00.000Z"),"end":format!("{exclusive}T00:00:00.000Z"),
        "reason":reason,"notes":notes});
    let requested = text(values, "toUserId");
    let mut redirect = Value::Null;
    let label = match requested {
        "" | "0" => {
            if !item["toUserId"].is_null() {
                data["toUserId"] = Value::Null;
            }
            "None"
        }
        id if item["toUserId"].to_string() == id => "Keep existing redirect",
        id => {
            let member = array(&state["teammates"])
                .iter()
                .find(|member| member["id"].to_string() == id)
                .ok_or("Choose a verified teammate.")?;
            data["toUserId"] = member["id"].clone();
            redirect = json!({"team":member["team"],"email":member["email"]});
            text(member, "label")
        }
    };
    let summary = format!(
        "{start} through {end} (inclusive)\nReason: {}\nRedirect: {label}\nNotes: {notes}",
        reason_label(reason)
    );
    Ok((data, summary, redirect))
}

fn draft_path(ctx: &ExtensionContext, account: &Value) -> Result<PathBuf, String> {
    let id = numeric_id(&account["id"]).ok_or("Cannot scope the draft to a Cal.com account.")?;
    let region = if account["origin"] == crate::http::CAL_EU {
        "eu"
    } else {
        "global"
    };
    Ok(ctx.paths.data_dir.join(format!("ooo-{region}-{id}.json")))
}

pub fn load_draft(ctx: &ExtensionContext, account: &Value) -> Value {
    let Some(file) = draft_path(ctx, account)
        .ok()
        .and_then(|path| fs::File::open(path).ok())
    else {
        return Value::Null;
    };
    let mut contents = Vec::new();
    if file.take(8193).read_to_end(&mut contents).is_err() || contents.len() > 8192 {
        return Value::Null;
    }
    serde_json::from_slice(&contents).unwrap_or_default()
}

pub fn save_draft(ctx: &ExtensionContext, account: &Value, values: &Value) -> Result<(), String> {
    let path = draft_path(ctx, account)?;
    let mut draft = json!({});
    for key in ["start", "end", "reason", "toUserId", "notes"] {
        if let Some(value) = values[key].as_str() {
            draft[key] = json!(value);
        }
    }
    let bytes = serde_json::to_vec(&draft).map_err(|_| "Could not encode the draft.")?;
    if bytes.len() > 8192 {
        return Err("The draft is too large.".into());
    }
    let temp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "System clock unavailable.")?
            .as_nanos()
    ));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|_| "Could not stage the local draft.")?;
    let result = file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map_err(|_| "Could not save the local draft.".into())
}

pub fn clear_draft(ctx: &ExtensionContext, account: &Value) -> Result<(), String> {
    match fs::remove_file(draft_path(ctx, account)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Cal.com saved the entry. The local draft could not be removed.".into()),
    }
}

pub async fn private_link(
    ctx: &ExtensionContext,
    state: &mut Value,
    region: Region,
    event: &Value,
    result: &Value,
) -> CoreResult {
    let Some(mut url) = region
        .booking_url(text(result, "bookingUrl"))
        .filter(|_| result["eventTypeId"] == event["id"])
    else {
        return Ok(ui::message(
            state,
            "Private Link",
            "Cal.com created a link but did not return a verified booking URL.",
        ));
    };
    let slug = text(event, "slug");
    if crate::slug(slug)
        && url.path_segments().and_then(|mut parts| parts.next_back()) != Some(slug)
    {
        url.path_segments_mut()
            .map_err(|_| "Invalid Cal.com booking URL.")?
            .pop_if_empty()
            .push(slug);
    }
    let copied = ui::copy(ctx, url.as_str()).await.is_ok();
    let mut screen = Screen::default();
    let copy = screen.button("Copy Private Link", "copy", json!(url.as_str()));
    let back = screen.button("Back to Meeting Links", "back", Value::Null);
    Ok(screen.detail(
        state,
        "Private Link",
        if copied {
            "Copied a single-use booking link."
        } else {
            "Cal.com created the link. Use Copy Private Link to try the clipboard again."
        },
        vec![copy, back],
    ))
}
