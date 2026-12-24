use crate::{
    confirm, field, hide_window, list, node, now_ms, opt_text, pop_to_root, row, section, text,
    View, ACTION, RUN,
};
use chrono::{Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    path::PathBuf,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const COMMANDS: &[&str] = &[
    "start-timer",
    "stop-timer",
    "view-project-timers",
    "summary",
    "import-timers",
];

const STORE_NAME: &str = "time-tracking";
pub const MAX_CSV_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CSV_ROWS: usize = 10_000;
pub const MAX_CSV_LINE_BYTES: usize = 16 * 1024;
pub const MAX_STORE_TIMERS: usize = 25_000;
pub const MIN_TIMESTAMP_MS: i64 = 1;
pub const MAX_TIMESTAMP_MS: i64 = 4_102_444_800_000;
const MAX_VISIBLE_ROWS: usize = 200;

fn display_text(value: &str) -> String {
    let mut chars = value.chars();
    let mut text: String = chars.by_ref().take(256).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Timer {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    pub start: i64,
    #[serde(default)]
    pub end: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerStore {
    #[serde(default)]
    pub timers: HashMap<String, Timer>,
    #[serde(default)]
    pub running_timer: Option<String>,
}

fn load_store(raw: &Value) -> TimerStore {
    serde_json::from_value(raw.clone()).unwrap_or_default()
}

async fn read_timer_store(ctx: &ExtensionContext) -> Result<TimerStore, String> {
    let raw = sdk::read_store(ctx, STORE_NAME).await?;
    Ok(load_store(&raw))
}

async fn update_timer_store_with<F, T>(
    ctx: &ExtensionContext,
    f: F,
) -> Result<(TimerStore, T), String>
where
    F: FnOnce(&mut TimerStore) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let raw = sdk::update_store(ctx, STORE_NAME, move |data| {
        let mut store = load_store(data);
        let result = f(&mut store)?;
        *data = serde_json::to_value(&store).map_err(|e| e.to_string())?;
        let _ = tx.send(result);
        Ok(())
    })
    .await?;
    let result = rx
        .recv()
        .map_err(|_| "Store transaction did not produce a result".to_string())?;
    Ok((load_store(&raw), result))
}

async fn update_timer_store<F>(ctx: &ExtensionContext, f: F) -> Result<TimerStore, String>
where
    F: FnOnce(&mut TimerStore) -> Result<(), String> + Send + 'static,
{
    let (store, ()) = update_timer_store_with(ctx, f).await?;
    Ok(store)
}

fn is_valid_timestamp_ms(ms: i64) -> bool {
    (MIN_TIMESTAMP_MS..=MAX_TIMESTAMP_MS).contains(&ms)
}

fn timer_duration_ms(t: &Timer, now: i64) -> i64 {
    let end = t.end.unwrap_or(now);
    end.saturating_sub(t.start).max(0)
}

pub fn format_duration(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = total_secs / 3600;
    format!("{hours:02}:{mins:02}:{secs:02}")
}

fn local_dt(ms: i64) -> chrono::DateTime<Local> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .with_timezone(&Local)
}

fn format_iso_local(ms: i64) -> String {
    local_dt(ms).format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn format_time_hms(ms: i64) -> String {
    local_dt(ms).format("%H:%M:%S").to_string()
}

fn format_picker_default(ms: i64) -> String {
    local_dt(ms).format("%Y-%m-%d %H:%M").to_string()
}

fn day_key(ms: i64) -> String {
    local_dt(ms).format("%Y-%m-%d").to_string()
}

fn format_day_label(key: &str, now_ms: i64) -> String {
    let today = local_dt(now_ms).date_naive();
    let yesterday = today - ChronoDuration::days(1);
    if let Ok(date) = NaiveDate::parse_from_str(key, "%Y-%m-%d") {
        if date == today {
            return "Today".into();
        }
        if date == yesterday {
            return "Yesterday".into();
        }
        return date.format("%a, %b %-d, %Y").to_string();
    }
    key.to_string()
}

fn parse_timestamp_input(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let ms = dt.timestamp_millis();
        return is_valid_timestamp_ms(ms).then_some(ms);
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            if let Some(dt) = Local
                .from_local_datetime(&ndt)
                .earliest()
                .or_else(|| Local.from_local_datetime(&ndt).latest())
            {
                let ms = dt.timestamp_millis();
                return is_valid_timestamp_ms(ms).then_some(ms);
            }
        }
    }
    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
            if let Some(dt) = Local.from_local_datetime(&ndt).earliest() {
                let ms = dt.timestamp_millis();
                return is_valid_timestamp_ms(ms).then_some(ms);
            }
        }
    }
    None
}

fn stop_running_in(store: &mut TimerStore, now: i64) -> Option<Timer> {
    let id = store.running_timer.take()?;
    let timer = store.timers.get_mut(&id)?;
    timer.end = Some(now);
    Some(timer.clone())
}

fn start_new_in(
    store: &mut TimerStore,
    name: Option<String>,
    tag: Option<String>,
    now: i64,
) -> Timer {
    stop_running_in(store, now);
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let timer = Timer {
        id: id.clone(),
        name,
        tag,
        start: now,
        end: None,
    };
    store.timers.insert(id.clone(), timer.clone());
    store.running_timer = Some(id);
    timer
}

fn comma_replacement(prefs: &Value) -> &str {
    prefs["commaReplacement"].as_str().unwrap_or("+")
}

fn sanitize_csv_cell(raw: Option<&str>, replacement: &str) -> String {
    raw.unwrap_or("")
        .replace(',', replacement)
        .replace(['\r', '\n'], " ")
}

pub fn export_csv_content(store: &TimerStore, replacement: &str, now: i64) -> String {
    let mut timers: Vec<&Timer> = store.timers.values().collect();
    timers.sort_by(|a, b| b.start.cmp(&a.start));
    let mut lines = vec![
        "id,name,tag,start_unix,end_unix,start_datetime,end_datetime,duration_ms,duration_formatted,duration_hours".to_string(),
    ];
    for t in timers {
        let dur = timer_duration_ms(t, now);
        let hours = format!("{:.2}", dur as f64 / 3_600_000.0);
        let name = sanitize_csv_cell(t.name.as_deref(), replacement);
        let tag = sanitize_csv_cell(t.tag.as_deref(), replacement);
        let end_unix = t.end.map(|e| e.to_string()).unwrap_or_default();
        let end_dt = t.end.map(format_iso_local).unwrap_or_default();
        lines.push(format!(
            "{},{},{},{},{},{},{},{},{},{}",
            t.id,
            name,
            tag,
            t.start,
            end_unix,
            format_iso_local(t.start),
            end_dt,
            dur,
            format_duration(dur),
            hours
        ));
    }
    lines.join("\n")
}

pub fn import_csv_into(
    store: &mut TimerStore,
    content: &str,
    replacement: &str,
) -> Result<(usize, usize), String> {
    if content.len() > MAX_CSV_BYTES {
        return Err(format!(
            "CSV file exceeds maximum size of {} bytes",
            MAX_CSV_BYTES
        ));
    }
    let mut lines = content.trim().lines();
    let Some(header) = lines.next() else {
        return Ok((0, 0));
    };
    if header.len() > MAX_CSV_LINE_BYTES {
        return Err("CSV header exceeds maximum line length".into());
    }
    let is_new = header.contains("start_unix");
    let is_old = header.starts_with("id,name,tag,start,end");
    if !is_new && !is_old {
        return Err("Unsupported CSV header format".into());
    }
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut rows_seen = 0usize;
    for raw_line in lines {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        rows_seen += 1;
        if rows_seen > MAX_CSV_ROWS {
            return Err(format!("CSV exceeds maximum of {MAX_CSV_ROWS} data rows"));
        }
        if line.len() > MAX_CSV_LINE_BYTES {
            skipped += 1;
            continue;
        }
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() < 5 {
            skipped += 1;
            continue;
        }
        let id = parts[0].trim();
        if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
            skipped += 1;
            continue;
        }
        let Ok(start) = parts[3].trim().parse::<i64>() else {
            skipped += 1;
            continue;
        };
        if !is_valid_timestamp_ms(start) {
            skipped += 1;
            continue;
        }
        let end = if parts[4].trim().is_empty() {
            None
        } else {
            match parts[4].trim().parse::<i64>() {
                Ok(v) if is_valid_timestamp_ms(v) && v >= start => Some(v),
                _ => {
                    skipped += 1;
                    continue;
                }
            }
        };
        if store.timers.contains_key(id) {
            continue;
        }
        if store.timers.len() >= MAX_STORE_TIMERS {
            return Err(format!(
                "Timer store exceeds maximum of {MAX_STORE_TIMERS} timers"
            ));
        }
        let mut name = parts[1].to_string();
        let mut tag = parts[2].to_string();
        if !replacement.is_empty() {
            name = name.replace(replacement, ",");
            tag = tag.replace(replacement, ",");
        }
        store.timers.insert(
            id.to_string(),
            Timer {
                id: id.to_string(),
                name: if name.is_empty() { None } else { Some(name) },
                tag: if tag.is_empty() { None } else { Some(tag) },
                start,
                end,
            },
        );
        imported += 1;
    }
    Ok((imported, skipped))
}

fn read_bounded_csv(path: &std::path::Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Import failed: {e}"))?;
    if !meta.is_file() {
        return Err("Import failed: CSV target is not a regular file".into());
    }
    if meta.len() > MAX_CSV_BYTES as u64 {
        return Err(format!(
            "Import failed: CSV file exceeds maximum size of {MAX_CSV_BYTES} bytes"
        ));
    }
    let file = fs::File::open(path).map_err(|e| format!("Import failed: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_CSV_BYTES as u64) as usize);
    file.take(MAX_CSV_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Import failed: {e}"))?;
    if buf.len() > MAX_CSV_BYTES {
        return Err(format!(
            "Import failed: CSV file exceeds maximum size of {MAX_CSV_BYTES} bytes"
        ));
    }
    String::from_utf8(buf).map_err(|_| "Import failed: CSV file is not valid UTF-8".into())
}

fn resolve_timer_args(payload: &Value, state: &Value) -> (String, Option<String>) {
    let args = if payload["argumentValues"].is_object() {
        &payload["argumentValues"]
    } else {
        &state["arguments"]
    };
    let name = opt_text(args, "name")
        .unwrap_or("Unnamed timer")
        .to_string();
    let tag = opt_text(args, "tag")
        .or_else(|| opt_text(&state["preferences"], "default_tag"))
        .map(str::to_string);
    (name, tag)
}

fn long_session_threshold(prefs: &Value) -> Option<i64> {
    if prefs["longSessionCheck"] != true {
        return None;
    }
    Some(
        prefs["longSessionThreshold"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(3_600_000),
    )
}

fn render_long_session_prompt(state: &mut Value, prev: &Timer, now: i64) -> CoreResult {
    let prev_name = prev.name.as_deref().unwrap_or("Unnamed timer");
    let dur_text = format_duration(timer_duration_ms(prev, now));
    let mut view = View::default();
    let rows = vec![
        row(
            "keep",
            "Keep Full Duration",
            &format!("Keep {dur_text} for \"{prev_name}\""),
            vec![view.action("Keep Time", "long-keep", Value::Null)],
            vec![],
            None,
            Some(json!("Checkmark")),
        ),
        row(
            "cancel",
            "Cancel Previous Timer",
            &format!("Delete \"{prev_name}\" entirely"),
            vec![view.action("Cancel Timer", "long-cancel", Value::Null)],
            vec![],
            None,
            Some(json!("Trash")),
        ),
        row(
            "update",
            "Update End Time",
            &format!("Adjust when \"{prev_name}\" actually ended"),
            vec![view.action("Update End Time", "long-open-edit", Value::Null)],
            vec![],
            None,
            Some(json!("Clock")),
        ),
    ];
    let root = list(
        &format!("\"{prev_name}\" has been running for {dur_text}"),
        "",
        rows,
        "No options",
        None,
        None,
    );
    Ok(view.finish(state, "Start Timer", root))
}

fn render_update_end_form(state: &mut Value, now: i64) -> CoreResult {
    let mut view = View::default();
    view.submit("Update End Time", "long-submit-edit", Value::Null);
    view.action("Back", "long-back", Value::Null);
    let end_picker = field(
        "Form.DatePicker",
        "endTime",
        "End Time",
        json!(format_picker_default(now)),
        false,
    );
    let mut end_override = field(
        "Form.TextField",
        "endTimeOverride",
        "Or Type Date",
        json!(""),
        false,
    );
    end_override["props"]["placeholder"] = json!("yyyy-mm-dd hh:mm");
    Ok(view.form(state, "Update End Time", vec![end_picker, end_override]))
}

fn matches_query(t: &Timer, needle: &str) -> bool {
    needle.is_empty()
        || t.name
            .as_deref()
            .unwrap_or("Unnamed timer")
            .to_lowercase()
            .contains(needle)
        || t.tag
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains(needle)
}

fn render_timers_list(state: &mut Value, store: &TimerStore) -> CoreResult {
    let now = now_ms();
    let query = text(state, "query").to_owned();
    let needle = query.trim().to_lowercase();
    let mut timers: Vec<&Timer> = store
        .timers
        .values()
        .filter(|t| matches_query(t, &needle))
        .collect();
    timers.sort_by(|a, b| b.start.cmp(&a.start));
    let matching_count = timers.len();

    let mut groups: BTreeMap<String, Vec<&Timer>> = BTreeMap::new();
    for t in timers {
        groups.entry(day_key(t.start)).or_default().push(t);
    }

    let mut view = View::default();
    let mut sections = Vec::new();
    let mut visible = MAX_VISIBLE_ROWS;
    for (key, day_timers) in groups.into_iter().rev() {
        if visible == 0 {
            break;
        }
        let day_total: i64 = day_timers
            .iter()
            .map(|t| timer_duration_ms(t, now))
            .fold(0i64, |acc, d| acc.saturating_add(d));
        let limit = visible.min(day_timers.len());
        visible -= limit;
        let rows = day_timers
            .into_iter()
            .take(limit)
            .map(|t| {
                let mut actions = Vec::new();
                if t.end.is_none() {
                    actions.push(view.action("Stop Timer", "stop-running", &t.id[..]));
                } else {
                    actions.push(view.action(
                        "Start Again",
                        "start-again",
                        json!({"name": t.name, "tag": t.tag}),
                    ));
                }
                let dur = format_duration(timer_duration_ms(t, now));
                actions.push(view.action("Copy Duration", "copy-duration", &dur[..]));
                if t.end.is_some() {
                    actions.push(view.action("Edit Timer", "open-edit", &t.id[..]));
                }
                actions.push(view.destructive("Delete Timer", "delete-timer", &t.id[..]));
                actions.push(view.action("Export Timers as CSV", "export-csv", Value::Null));

                let subtitle = match t.end {
                    Some(end) => format!("{} - {}", format_time_hms(t.start), format_time_hms(end)),
                    None => format_time_hms(t.start),
                };
                let mut acc = Vec::new();
                if let Some(tag) = &t.tag {
                    acc.push(json!({"tag": display_text(tag)}));
                }
                acc.push(json!({
                    "text": format!("{} {}", if t.end.is_some() { "✓" } else { "⏳" }, dur)
                }));
                row(
                    &t.id,
                    &display_text(t.name.as_deref().unwrap_or("Unnamed timer")),
                    &subtitle,
                    actions,
                    acc,
                    None,
                    None,
                )
            })
            .collect();
        sections.push(section(
            &format_day_label(&key, now),
            &format_duration(day_total),
            rows,
        ));
    }

    let placeholder = if matching_count > MAX_VISIBLE_ROWS {
        format!("Search timers… Showing {MAX_VISIBLE_ROWS} of {matching_count}")
    } else {
        "Search timers...".into()
    };
    let root = list(
        &placeholder,
        &query,
        sections,
        "No timers recorded yet",
        Some("Run Start Timer to start tracking time."),
        None,
    );
    Ok(view.finish(state, "View Project Timers", root))
}

fn render_edit_timer_form(state: &mut Value, timer: &Timer) -> CoreResult {
    let mut view = View::default();
    view.submit("Submit", "submit-edit", &timer.id[..]);
    view.action("Back to Timers", "back-timers", Value::Null);

    let mut name_f = field(
        "Form.TextField",
        "name",
        "Name",
        json!(timer.name.as_deref().unwrap_or("")),
        false,
    );
    name_f["props"]["placeholder"] = json!("Unnamed timer");

    let start_f = field(
        "Form.DatePicker",
        "start",
        "Start Date",
        json!(format_picker_default(timer.start)),
        false,
    );
    let mut start_text = field(
        "Form.TextField",
        "startText",
        "Start Override",
        json!(""),
        false,
    );
    start_text["props"]["placeholder"] = json!("yyyy-mm-dd hh:mm (overrides picker above)");

    let end_ms = timer.end.unwrap_or_else(now_ms);
    let end_f = field(
        "Form.DatePicker",
        "end",
        "End Date",
        json!(format_picker_default(end_ms)),
        false,
    );
    let mut end_text = field(
        "Form.TextField",
        "endText",
        "End Override",
        json!(""),
        false,
    );
    end_text["props"]["placeholder"] = json!("yyyy-mm-dd hh:mm (overrides picker above)");

    let mut tag_f = field(
        "Form.TextField",
        "tag",
        "Tag",
        json!(timer.tag.as_deref().unwrap_or("")),
        false,
    );
    tag_f["props"]["placeholder"] = json!("Tag");

    Ok(view.form(
        state,
        "Edit Timer",
        vec![name_f, start_f, start_text, end_f, end_text, tag_f],
    ))
}

fn summary_range(period: &str, now_ms: i64, custom: Option<(i64, i64)>) -> (i64, i64) {
    if period == "custom" {
        if let Some((s, e)) = custom {
            return (s, e);
        }
    }
    let now = local_dt(now_ms);
    let today = now.date_naive();
    let end_dt = Local
        .from_local_datetime(&today.and_hms_milli_opt(23, 59, 59, 999).unwrap())
        .latest()
        .unwrap_or(now);
    let start_date = match period {
        "week" => today - ChronoDuration::days(7),
        "30days" => today - ChronoDuration::days(30),
        _ => today,
    };
    let start_dt = Local
        .from_local_datetime(&start_date.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .unwrap_or(now);
    (start_dt.timestamp_millis(), end_dt.timestamp_millis())
}

fn render_summary(state: &mut Value, store: &TimerStore) -> CoreResult {
    let now = now_ms();
    let period = state["period"].as_str().unwrap_or("today").to_owned();
    let query = text(state, "query").to_owned();
    let needle = query.trim().to_lowercase();
    let custom = state["customStart"]
        .as_i64()
        .zip(state["customEnd"].as_i64());
    let (range_start, range_end) = summary_range(&period, now, custom);

    let mut filtered: Vec<&Timer> = store
        .timers
        .values()
        .filter(|t| t.start >= range_start && t.start <= range_end && matches_query(t, &needle))
        .collect();
    filtered.sort_by(|a, b| b.start.cmp(&a.start));

    let total_duration: i64 = filtered
        .iter()
        .map(|t| timer_duration_ms(t, now))
        .fold(0i64, |acc, d| acc.saturating_add(d));

    let mut project_totals: HashMap<String, (i64, usize)> = HashMap::new();
    let mut day_groups: BTreeMap<String, Vec<&Timer>> = BTreeMap::new();
    for t in &filtered {
        let pname = t.name.as_deref().unwrap_or("Unnamed timer").to_string();
        let entry = project_totals.entry(pname).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(timer_duration_ms(t, now));
        entry.1 += 1;
        day_groups.entry(day_key(t.start)).or_default().push(t);
    }

    let mut projects: Vec<(String, i64, usize)> = project_totals
        .into_iter()
        .map(|(k, (d, c))| (k, d, c))
        .collect();
    projects.sort_by(|a, b| b.1.cmp(&a.1));

    let mut view = View::default();
    let mut sections = Vec::new();

    sections.push(section(
        "Actions",
        "",
        vec![row(
            "custom-range",
            "Custom Date Range...",
            "",
            vec![view.action("Pick Custom Range", "open-custom-range", Value::Null)],
            vec![],
            None,
            Some(json!("Calendar")),
        )],
    ));

    let proj_rows: Vec<Value> = projects
        .into_iter()
        .take(MAX_VISIBLE_ROWS)
        .enumerate()
        .map(|(index, (name, dur, count))| {
            let formatted = format_duration(dur);
            let hours = format!("{:.1}h", dur as f64 / 3_600_000.0);
            row(
                &format!("proj-{index}"),
                &display_text(&name),
                &format!("{count} session{}", if count == 1 { "" } else { "s" }),
                vec![view.action("Copy Duration", "copy-duration", &formatted[..])],
                vec![json!({"tag": formatted}), json!({"text": hours})],
                None,
                None,
            )
        })
        .collect();
    sections.push(section(
        "Project Summary",
        &format!("Total: {}", format_duration(total_duration)),
        proj_rows,
    ));

    let mut visible = MAX_VISIBLE_ROWS;
    for (key, day_timers) in day_groups.into_iter().rev() {
        if visible == 0 {
            break;
        }
        let day_total: i64 = day_timers
            .iter()
            .map(|t| timer_duration_ms(t, now))
            .fold(0i64, |acc, d| acc.saturating_add(d));
        let limit = visible.min(day_timers.len());
        visible -= limit;
        let rows = day_timers
            .into_iter()
            .take(limit)
            .map(|t| {
                let dur = format_duration(timer_duration_ms(t, now));
                let sub = match t.end {
                    Some(end) => format!("{} - {}", format_time_hms(t.start), format_time_hms(end)),
                    None => format!("{} (running)", format_time_hms(t.start)),
                };
                let mut acc = Vec::new();
                if let Some(tag) = &t.tag {
                    acc.push(json!({"tag": display_text(tag)}));
                }
                acc.push(json!({"text": dur}));
                row(
                    &t.id,
                    &display_text(t.name.as_deref().unwrap_or("Unnamed timer")),
                    &sub,
                    vec![view.action("Copy Duration", "copy-duration", &dur[..])],
                    acc,
                    None,
                    None,
                )
            })
            .collect();
        sections.push(section(
            &format_day_label(&key, now),
            &format_duration(day_total),
            rows,
        ));
    }

    if filtered.is_empty() {
        sections.push(section(
            "No Timers Found",
            "",
            vec![row(
                "empty-summary",
                "No tracked time for this period",
                "",
                vec![],
                vec![],
                None,
                Some(json!("Clock")),
            )],
        ));
    }

    let dropdown_action = view.action("Select Period", "select-period", Value::Null);
    let mut dd_items = vec![
        node(
            "List.Dropdown.Item",
            json!({"title": "Today", "value": "today"}),
            vec![],
        ),
        node(
            "List.Dropdown.Item",
            json!({"title": "Past Week", "value": "week"}),
            vec![],
        ),
        node(
            "List.Dropdown.Item",
            json!({"title": "Past 30 Days", "value": "30days"}),
            vec![],
        ),
    ];
    if custom.is_some() {
        dd_items.push(node(
            "List.Dropdown.Item",
            json!({"title": "Custom Range", "value": "custom"}),
            vec![],
        ));
    }
    let accessory = Some(node(
        "List.Dropdown",
        json!({"tooltip": "Time Period", "value": period, "actionId": dropdown_action}),
        dd_items,
    ));

    let root = list(
        "Filter summary...",
        &query,
        sections,
        "No tracked time",
        None,
        accessory,
    );
    Ok(view.finish(state, "Time Summary", root))
}

fn render_custom_range_form(state: &mut Value) -> CoreResult {
    let mut view = View::default();
    view.submit("Apply", "submit-custom-range", Value::Null);
    view.action("Back to Summary", "back-summary", Value::Null);
    let now = now_ms();
    let start_f = field(
        "Form.DatePicker",
        "start",
        "Start Date",
        json!(format_picker_default(now - 7 * 24 * 3600 * 1000)),
        true,
    );
    let end_f = field(
        "Form.DatePicker",
        "end",
        "End Date",
        json!(format_picker_default(now)),
        true,
    );
    Ok(view.form(state, "Custom Date Range", vec![start_f, end_f]))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    match command {
        "stop-timer" => {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            let now = now_ms();
            let (_, stopped) =
                update_timer_store_with(ctx, move |store| Ok(stop_running_in(store, now))).await?;
            return match stopped {
                Some(t) => Ok(sdk::no_view(&format!(
                    "Stopped {}: {}",
                    t.name.as_deref().unwrap_or("Unnamed timer"),
                    format_duration(timer_duration_ms(&t, now))
                ))),
                None => Ok(sdk::no_view("No timer running")),
            };
        }
        "import-timers" => {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            let dir_str = opt_text(&state["preferences"], "exportDirectory")
                .ok_or("Export directory not set: set the export directory in preferences first")?;
            let dir = PathBuf::from(dir_str);
            if !dir.is_dir() {
                return Err("Could not read export directory".into());
            }
            let mut csv_files: Vec<String> = fs::read_dir(&dir)
                .map_err(|_| "Could not read export directory".to_string())?
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.starts_with("projecttimer") && name.ends_with(".csv"))
                .collect();
            csv_files.sort();
            csv_files.reverse();
            let Some(latest) = csv_files.first().cloned() else {
                return Ok(sdk::no_view("No CSV exports found. Export timers first."));
            };
            let content = read_bounded_csv(&dir.join(&latest))?;
            let rep = comma_replacement(&state["preferences"]).to_owned();
            let (_, (imported, skipped)) =
                update_timer_store_with(ctx, move |store| import_csv_into(store, &content, &rep))
                    .await?;
            let mut msg = format!(
                "Imported {imported} timer{} from {latest}",
                if imported == 1 { "" } else { "s" }
            );
            if skipped > 0 {
                msg.push_str(&format!(" ({skipped} invalid row(s) skipped)"));
            }
            return Ok(sdk::no_view(&msg));
        }
        "start-timer" => {
            if operation == RUN {
                let (name, tag) = resolve_timer_args(payload, state);
                state["pendingName"] = json!(name);
                state["pendingTag"] = json!(tag);
                let threshold = long_session_threshold(&state["preferences"]);
                let now = now_ms();
                if let Some(thresh) = threshold {
                    let store = read_timer_store(ctx).await?;
                    if let Some(running_id) = &store.running_timer {
                        if let Some(running) = store.timers.get(running_id) {
                            if timer_duration_ms(running, now) >= thresh {
                                state["longTimerId"] = json!(running_id);
                                return render_long_session_prompt(state, running, now);
                            }
                        }
                    }
                }
                enum StartOutcome {
                    Prompt(String, Timer),
                    Started,
                }
                let n = name.clone();
                let t = tag.clone();
                let (_, outcome) = update_timer_store_with(ctx, move |store| {
                    if let Some(thresh) = threshold {
                        if let Some(running_id) = store.running_timer.clone() {
                            if let Some(running) = store.timers.get(&running_id).cloned() {
                                if timer_duration_ms(&running, now) >= thresh {
                                    return Ok(StartOutcome::Prompt(running_id, running));
                                }
                            }
                        }
                    }
                    start_new_in(store, Some(n), t, now);
                    Ok(StartOutcome::Started)
                })
                .await?;
                if let StartOutcome::Prompt(running_id, running) = outcome {
                    state["longTimerId"] = json!(running_id);
                    return render_long_session_prompt(state, &running, now);
                }
                hide_window(ctx).await?;
                pop_to_root(ctx).await;
                return Ok(sdk::no_view(&format!("Started {name}")));
            }
            if operation == ACTION {
                let verb = text(route, "verb");
                let now = now_ms();
                let name = state["pendingName"]
                    .as_str()
                    .unwrap_or("Unnamed timer")
                    .to_owned();
                let tag = state["pendingTag"].as_str().map(str::to_owned);
                let prev_id = text(state, "longTimerId").to_owned();
                if prev_id.is_empty() {
                    return Err("Previous timer is no longer available".into());
                }
                match verb {
                    "long-keep" => {
                        let n = name.clone();
                        let t = tag.clone();
                        let (_, prev) = update_timer_store_with(ctx, move |store| {
                            if store.running_timer.as_deref() != Some(prev_id.as_str()) {
                                return Err("Previous timer is no longer running".into());
                            }
                            let prev = store
                                .timers
                                .get(&prev_id)
                                .cloned()
                                .ok_or("Previous timer no longer exists")?;
                            start_new_in(store, Some(n), t, now);
                            Ok(prev)
                        })
                        .await?;
                        hide_window(ctx).await?;
                        pop_to_root(ctx).await;
                        return Ok(sdk::no_view(&format!(
                            "Kept \"{}\" ({}). Started {name}",
                            prev.name.as_deref().unwrap_or("Unnamed timer"),
                            format_duration(timer_duration_ms(&prev, now))
                        )));
                    }
                    "long-cancel" => {
                        let n = name.clone();
                        let t = tag.clone();
                        let (_, prev_name) = update_timer_store_with(ctx, move |store| {
                            if store.running_timer.as_deref() != Some(prev_id.as_str()) {
                                return Err("Previous timer is no longer running".into());
                            }
                            let prev = store
                                .timers
                                .remove(&prev_id)
                                .ok_or("Previous timer no longer exists")?;
                            store.running_timer = None;
                            start_new_in(store, Some(n), t, now);
                            Ok(prev.name.unwrap_or_else(|| "Unnamed timer".into()))
                        })
                        .await?;
                        hide_window(ctx).await?;
                        pop_to_root(ctx).await;
                        return Ok(sdk::no_view(&format!(
                            "Cancelled \"{prev_name}\". Started {name}"
                        )));
                    }
                    "long-open-edit" => {
                        let store = read_timer_store(ctx).await?;
                        if store.running_timer.as_deref() != Some(prev_id.as_str())
                            || !store.timers.contains_key(&prev_id)
                        {
                            return Err("Previous timer is no longer running".into());
                        }
                        state["screen"] = json!("long-edit");
                        return render_update_end_form(state, now);
                    }
                    "long-back" => {
                        let store = read_timer_store(ctx).await?;
                        if store.running_timer.as_deref() != Some(prev_id.as_str()) {
                            return Err("Previous timer is no longer running".into());
                        }
                        let prev = store
                            .timers
                            .get(&prev_id)
                            .ok_or("Previous timer no longer exists")?;
                        state["screen"] = Value::Null;
                        return render_long_session_prompt(state, prev, now);
                    }
                    "long-submit-edit" => {
                        let form = &payload["formValues"];
                        let raw = opt_text(form, "endTimeOverride")
                            .or_else(|| opt_text(form, "endTime"))
                            .ok_or("Enter an end time (yyyy-mm-dd hh:mm)")?;
                        let end_ms = parse_timestamp_input(raw)
                            .ok_or("Invalid date format. Use yyyy-mm-dd hh:mm")?;
                        let n = name.clone();
                        let t = tag.clone();
                        let (_, prev_name) = update_timer_store_with(ctx, move |store| {
                            if store.running_timer.as_deref() != Some(prev_id.as_str()) {
                                return Err("Previous timer is no longer running".into());
                            }
                            let prev = store
                                .timers
                                .get_mut(&prev_id)
                                .ok_or("Previous timer no longer exists")?;
                            if end_ms <= prev.start {
                                return Err("End time must be after the timer's start time".into());
                            }
                            prev.end = Some(end_ms);
                            let prev_name =
                                prev.name.clone().unwrap_or_else(|| "Unnamed timer".into());
                            store.running_timer = None;
                            start_new_in(store, Some(n), t, now);
                            Ok(prev_name)
                        })
                        .await?;
                        hide_window(ctx).await?;
                        pop_to_root(ctx).await;
                        return Ok(sdk::no_view(&format!(
                            "Updated \"{prev_name}\" end time. Started {name}"
                        )));
                    }
                    _ => return Err("Unsupported Start Timer action".into()),
                }
            }
            if state["screen"] == "long-edit" {
                return render_update_end_form(state, now_ms());
            }
            let prev_id = text(state, "longTimerId");
            let store = read_timer_store(ctx).await?;
            if store.running_timer.as_deref() == Some(prev_id) {
                if let Some(prev) = store.timers.get(prev_id) {
                    return render_long_session_prompt(state, prev, now_ms());
                }
            }
            return Err("Previous timer is no longer running".into());
        }
        "view-project-timers" => {
            if operation == ACTION {
                let verb = text(route, "verb");
                let rval = &route["value"];
                let form = &payload["formValues"];
                let now = now_ms();
                match verb {
                    "stop-running" => {
                        let expected_id =
                            rval.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                        let (store, stopped) = update_timer_store_with(ctx, move |store| {
                            if let Some(id) = expected_id.as_deref() {
                                if store.running_timer.as_deref() != Some(id) {
                                    return Err("Timer is no longer running".into());
                                }
                            }
                            Ok(stop_running_in(store, now))
                        })
                        .await?;
                        let mut reply = render_timers_list(state, &store)?;
                        reply["message"] = json!(if stopped.is_some() {
                            "Timer stopped"
                        } else {
                            "No timer running"
                        });
                        return Ok(reply);
                    }
                    "start-again" => {
                        let name = opt_text(rval, "name").map(str::to_owned);
                        let tag = opt_text(rval, "tag").map(str::to_owned);
                        let store = update_timer_store(ctx, move |store| {
                            start_new_in(store, name, tag, now);
                            Ok(())
                        })
                        .await?;
                        let mut reply = render_timers_list(state, &store)?;
                        reply["message"] = json!("Timer started");
                        return Ok(reply);
                    }
                    "copy-duration" => {
                        let dur = rval.as_str().unwrap_or_default();
                        ctx.host("host.clipboard.write", json!({"text": dur}))
                            .await?;
                        return Ok(sdk::unchanged());
                    }
                    "open-edit" => {
                        state["editingTimerId"] = rval.clone();
                        state["screen"] = json!("edit");
                    }
                    "back-timers" => {
                        state["editingTimerId"] = Value::Null;
                        state["screen"] = Value::Null;
                    }
                    "submit-edit" => {
                        let id = rval.as_str().unwrap_or_default().to_owned();
                        let start_raw = opt_text(form, "startText")
                            .or_else(|| opt_text(form, "start"))
                            .ok_or("Start date is required")?;
                        let end_raw = opt_text(form, "endText")
                            .or_else(|| opt_text(form, "end"))
                            .ok_or("End date is required")?;
                        let start_ms = parse_timestamp_input(start_raw)
                            .ok_or("Use yyyy-mm-dd hh:mm format for Start Date")?;
                        let end_ms = parse_timestamp_input(end_raw)
                            .ok_or("Use yyyy-mm-dd hh:mm format for End Date")?;
                        if end_ms <= start_ms {
                            return Err("End must be after start".into());
                        }
                        let new_name = opt_text(form, "name").map(str::to_owned);
                        let new_tag = opt_text(form, "tag").map(str::to_owned);
                        let store = update_timer_store(ctx, move |store| {
                            if store.running_timer.as_deref() == Some(id.as_str()) {
                                return Err("Cannot edit a running timer".into());
                            }
                            let t = store.timers.get_mut(&id).ok_or("Timer no longer exists")?;
                            t.name = new_name;
                            t.tag = new_tag;
                            t.start = start_ms;
                            t.end = Some(end_ms);
                            Ok(())
                        })
                        .await?;
                        state["editingTimerId"] = Value::Null;
                        state["screen"] = Value::Null;
                        let mut reply = render_timers_list(state, &store)?;
                        reply["message"] = json!("Timer updated");
                        return Ok(reply);
                    }
                    "delete-timer" => {
                        let id = rval.as_str().unwrap_or_default().to_owned();
                        if !confirm(
                            ctx,
                            "Are you sure you want to delete this timer?",
                            "This action cannot be undone.",
                            "Delete timer",
                        )
                        .await?
                        {
                            return Ok(sdk::unchanged());
                        }
                        let store = update_timer_store(ctx, move |store| {
                            store.timers.remove(&id);
                            if store.running_timer.as_deref() == Some(id.as_str()) {
                                store.running_timer = None;
                            }
                            Ok(())
                        })
                        .await?;
                        let mut reply = render_timers_list(state, &store)?;
                        reply["message"] = json!("Timer deleted");
                        return Ok(reply);
                    }
                    "export-csv" => {
                        let dir_str = opt_text(&state["preferences"], "exportDirectory").ok_or(
                            "Export directory not set: set the export directory in extension preferences",
                        )?;
                        let dir = PathBuf::from(dir_str);
                        if !dir.is_dir() {
                            return Err("Export directory does not exist".into());
                        }
                        let store = read_timer_store(ctx).await?;
                        let rep = comma_replacement(&state["preferences"]);
                        let csv = export_csv_content(&store, rep, now);
                        let unique = uuid::Uuid::new_v4().simple();
                        let file =
                            dir.join(format!("projecttimer.runningTimer-{now}-{unique}.csv"));
                        let mut staged = tempfile::NamedTempFile::new_in(&dir)
                            .map_err(|e| format!("Export failed: {e}"))?;
                        staged
                            .write_all(csv.as_bytes())
                            .map_err(|e| format!("Export failed: {e}"))?;
                        staged
                            .persist_noclobber(&file)
                            .map_err(|e| format!("Export failed: {}", e.error))?;
                        let mut reply = render_timers_list(state, &store)?;
                        reply["message"] = json!(format!("Exported CSV to {}", file.display()));
                        return Ok(reply);
                    }
                    _ => return Err("Unsupported timer action".into()),
                }
            }
            let store = read_timer_store(ctx).await?;
            if state["screen"] == "edit" {
                let id = text(state, "editingTimerId");
                let timer = store.timers.get(id).ok_or("Timer no longer exists")?;
                return render_edit_timer_form(state, timer);
            }
            return render_timers_list(state, &store);
        }
        "summary" => {
            if operation == RUN {
                state["period"] = json!("today");
            }
            if operation == ACTION {
                let verb = text(route, "verb");
                let form = &payload["formValues"];
                match verb {
                    "select-period" => {
                        let p = form["value"]
                            .as_str()
                            .or_else(|| payload["value"].as_str())
                            .unwrap_or("today");
                        state["period"] = json!(p);
                    }
                    "open-custom-range" => {
                        state["screen"] = json!("custom-range");
                        return render_custom_range_form(state);
                    }
                    "back-summary" => {
                        state["screen"] = Value::Null;
                    }
                    "submit-custom-range" => {
                        let s_raw = opt_text(form, "start").ok_or("Start date is required")?;
                        let e_raw = opt_text(form, "end").ok_or("End date is required")?;
                        let s_ms = parse_timestamp_input(s_raw)
                            .ok_or("Use yyyy-mm-dd or yyyy-mm-dd hh:mm for Start Date")?;
                        let mut e_ms = parse_timestamp_input(e_raw)
                            .ok_or("Use yyyy-mm-dd or yyyy-mm-dd hh:mm for End Date")?;
                        if e_raw.trim().len() == 10 {
                            // Inclusive end-of-day when only date is given
                            e_ms = e_ms
                                .saturating_add(24 * 3600 * 1000 - 1)
                                .min(MAX_TIMESTAMP_MS);
                        }
                        if e_ms < s_ms {
                            return Err("End date must be on or after start date".into());
                        }
                        state["customStart"] = json!(s_ms);
                        state["customEnd"] = json!(e_ms);
                        state["period"] = json!("custom");
                        state["screen"] = Value::Null;
                    }
                    "copy-duration" => {
                        let dur = route["value"].as_str().unwrap_or_default();
                        ctx.host("host.clipboard.write", json!({"text": dur}))
                            .await?;
                        return Ok(sdk::unchanged());
                    }
                    _ => return Err("Unsupported summary action".into()),
                }
            }
            if state["screen"] == "custom-range" {
                return render_custom_range_form(state);
            }
            let store = read_timer_store(ctx).await?;
            return render_summary(state, &store);
        }
        _ => Err("Unknown Time Tracking command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tezbar_extension_sdk::{ExtensionPaths, TestContext};

    #[test]
    fn bounds_views_without_truncating_saved_timers() {
        let start = now_ms();
        let padding = "large description".repeat(900);
        let timers = (0..MAX_VISIBLE_ROWS * 2)
            .map(|index| {
                let id = index.to_string();
                let timer = Timer {
                    id: id.clone(),
                    name: Some(format!("Project {index} {padding}")),
                    tag: Some(padding.clone()),
                    start,
                    end: Some(start + 1_000),
                };
                (id, timer)
            })
            .collect();
        let store = TimerStore {
            timers,
            running_timer: None,
        };
        let view = render_timers_list(&mut json!({}), &store).unwrap();
        let count: usize = view["root"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|section| section["children"].as_array().unwrap().len())
            .sum();
        assert_eq!(count, MAX_VISIBLE_ROWS);
        assert!(view["root"]["props"]["searchBarPlaceholder"]
            .to_string()
            .contains("Showing 200 of 400"));
        let view = render_summary(
            &mut json!({"period":"custom","customStart":start,"customEnd":start + 1000}),
            &store,
        )
        .unwrap();
        assert!(serde_json::to_vec(&view).unwrap().len() < 2 * 1024 * 1024);
        assert_eq!(store.timers.len(), MAX_VISIBLE_ROWS * 2);
    }

    fn tt_ctx(dir: &std::path::Path) -> TestContext {
        TestContext::new(
            ExtensionPaths {
                package_dir: dir.to_path_buf(),
                data_dir: dir.to_path_buf(),
                temp_dir: dir.to_path_buf(),
            },
            &[
                "clipboard.write",
                "dialog.confirm",
                "shell.open",
                "shell.reveal",
                "window.visibility",
                "host.navigation.popToRoot",
            ],
        )
    }

    #[test]
    fn timer_lifecycle_and_csv_roundtrip_and_bounds() {
        let mut store = TimerStore::default();
        let t1 = start_new_in(
            &mut store,
            Some("Alpha, Inc".into()),
            Some("billable".into()),
            1_000_000,
        );
        assert_eq!(store.running_timer.as_deref(), Some(t1.id.as_str()));

        let t2 = start_new_in(&mut store, Some("Beta".into()), None, 4_600_000);
        assert_eq!(store.running_timer.as_deref(), Some(t2.id.as_str()));
        assert_eq!(store.timers[&t1.id].end, Some(4_600_000));
        assert_eq!(
            format_duration(timer_duration_ms(&store.timers[&t1.id], 5_000_000)),
            "01:00:00"
        );

        let stopped = stop_running_in(&mut store, 4_665_000).unwrap();
        assert_eq!(
            format_duration(timer_duration_ms(&stopped, 4_665_000)),
            "00:01:05"
        );
        assert!(store.running_timer.is_none());

        let csv = export_csv_content(&store, "+", 4_665_000);
        assert!(csv.contains("Alpha+ Inc,billable"));

        let mut reimported = TimerStore::default();
        let (imported, skipped) = import_csv_into(&mut reimported, &csv, "+").unwrap();
        assert_eq!((imported, skipped), (2, 0));
        assert_eq!(
            reimported.timers[&t1.id].name.as_deref(),
            Some("Alpha, Inc")
        );
        assert_eq!(reimported.timers[&t1.id].tag.as_deref(), Some("billable"));

        // Legacy format + invalid timestamps (non-numeric, negative, out-of-range, end < start)
        let legacy = format!(
            "id,name,tag,start,end,duration,formatted\n\
             old1,Legacy,dev,1000,2000,1000,00:00:01\n\
             bad1,Broken,,notanumber,2000,0,0\n\
             bad2,NegStart,,-5,2000,0,0\n\
             bad3,Future,,{},,0,0\n\
             bad4,Backwards,,5000,4000,0,0\n",
            MAX_TIMESTAMP_MS + 1
        );
        let (imp2, skip2) = import_csv_into(&mut reimported, &legacy, "+").unwrap();
        assert_eq!((imp2, skip2), (1, 4));
        assert!(reimported.timers.contains_key("old1"));

        // Oversized byte payload rejected
        let oversized = "a".repeat(MAX_CSV_BYTES + 1);
        assert!(import_csv_into(&mut reimported, &oversized, "+").is_err());

        // Row count bound rejected
        let mut many_rows = String::from("id,name,tag,start,end,duration,formatted\n");
        for i in 0..=MAX_CSV_ROWS {
            many_rows.push_str(&format!("r{i},N,,1000,2000,1000,00:00:01\n"));
        }
        assert!(import_csv_into(&mut reimported, &many_rows, "+").is_err());
    }

    #[test]
    fn parses_edit_timestamps_with_bounds() {
        assert!(parse_timestamp_input("2026-12-05 14:30").is_some());
        assert!(parse_timestamp_input("2026-12-05T14:30:15").is_some());
        assert!(parse_timestamp_input("2026-12-05").is_some());
        assert!(parse_timestamp_input("not-a-date").is_none());
        assert!(parse_timestamp_input("1960-01-01 00:00").is_none());
        assert!(parse_timestamp_input("2200-01-01 00:00").is_none());
    }

    #[tokio::test]
    async fn stop_and_import_expose_results_only_after_atomic_write() {
        let dir = tempdir().unwrap();
        let t = tt_ctx(dir.path());
        t.reply(Ok(json!(true)));
        t.reply(Ok(json!({"status": "accepted"})));
        t.reply(Ok(json!(true)));

        let mut s1 = json!({"preferences": {}, "arguments": {}, "launchContext": {}, "query": ""});
        let res = t
            .run(handle(
                &t.context,
                "start-timer",
                RUN,
                &json!({"argumentValues": {"name": "Atomic Work", "tag": "dev"}}),
                &mut s1,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(res["message"], "Started Atomic Work");

        let mut s2 = json!({"preferences": {}, "arguments": {}, "launchContext": {}, "query": ""});
        let stop = t
            .run(handle(
                &t.context,
                "stop-timer",
                RUN,
                &json!({}),
                &mut s2,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert!(stop["message"]
            .as_str()
            .unwrap()
            .starts_with("Stopped Atomic Work:"));

        let csv_dir = dir.path().join("csv");
        fs::create_dir_all(&csv_dir).unwrap();
        fs::write(
            csv_dir.join("projecttimer.runningTimer-100.csv"),
            "id,name,tag,start,end,duration,formatted\n\
             c1,Imported+ Task,qa,1000,2000,1000,00:00:01\n\
             c2,Another,qa,3000,4000,1000,00:00:01\n",
        )
        .unwrap();
        let mut s3 = json!({
            "preferences": {"exportDirectory": csv_dir.to_string_lossy(), "commaReplacement": "+"},
            "arguments": {},
            "launchContext": {},
            "query": ""
        });
        let imp = t
            .run(handle(
                &t.context,
                "import-timers",
                RUN,
                &json!({}),
                &mut s3,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert!(imp["message"]
            .as_str()
            .unwrap()
            .contains("Imported 2 timers"));
    }

    #[tokio::test]
    async fn stale_long_session_actions_cannot_affect_newer_timer() {
        let dir = tempdir().unwrap();
        let t = tt_ctx(dir.path());

        // Seed a long-running timer T1 started 2 hours ago
        let old_start = now_ms() - 7_200_000;
        let t1_id = t
            .run(update_timer_store_with(&t.context, move |store| {
                let timer = start_new_in(store, Some("Long Old".into()), None, old_start);
                Ok(timer.id)
            }))
            .await
            .unwrap()
            .1;

        let prefs = json!({"longSessionCheck": true, "longSessionThreshold": "3600000"});
        let mut stale_a =
            json!({"preferences": prefs, "arguments": {}, "launchContext": {}, "query": ""});
        let prompt_a = t
            .run(handle(
                &t.context,
                "start-timer",
                RUN,
                &json!({"argumentValues": {"name": "New A"}}),
                &mut stale_a,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(prompt_a["mode"], "view");

        let mut stale_b =
            json!({"preferences": prefs, "arguments": {}, "launchContext": {}, "query": ""});
        let prompt_b = t
            .run(handle(
                &t.context,
                "start-timer",
                RUN,
                &json!({"argumentValues": {"name": "New B"}}),
                &mut stale_b,
                &Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(prompt_b["mode"], "view");

        // Replace T1 with T2 outside stale sessions
        let t2_id = t
            .run(update_timer_store_with(&t.context, move |store| {
                let timer = start_new_in(store, Some("Fresh T2".into()), None, now_ms());
                Ok(timer.id)
            }))
            .await
            .unwrap()
            .1;
        assert_ne!(t1_id, t2_id);

        // Stale long-keep must error and keep T2 running
        let err_keep = t
            .run(handle(
                &t.context,
                "start-timer",
                ACTION,
                &json!({}),
                &mut stale_a,
                &json!({"verb": "long-keep", "value": null}),
            ))
            .await
            .unwrap_err();
        assert!(err_keep.contains("no longer running"));

        // Stale long-cancel must error and must NOT delete T1 or clear T2
        let err_cancel = t
            .run(handle(
                &t.context,
                "start-timer",
                ACTION,
                &json!({}),
                &mut stale_a,
                &json!({"verb": "long-cancel", "value": null}),
            ))
            .await
            .unwrap_err();
        assert!(err_cancel.contains("no longer running"));

        // Stale long-submit-edit must error and must NOT modify T1 or T2
        let err_edit = t
            .run(handle(
                &t.context,
                "start-timer",
                ACTION,
                &json!({"formValues": {"endTimeOverride": format_picker_default(now_ms())}}),
                &mut stale_b,
                &json!({"verb": "long-submit-edit", "value": null}),
            ))
            .await
            .unwrap_err();
        assert!(err_edit.contains("no longer running"));

        let final_store = t.run(read_timer_store(&t.context)).await.unwrap();
        assert_eq!(final_store.running_timer.as_deref(), Some(t2_id.as_str()));
        assert!(final_store.timers.contains_key(&t1_id));
        assert!(final_store.timers.contains_key(&t2_id));
    }
}
