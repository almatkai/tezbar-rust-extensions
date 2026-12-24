use crate::{ui, ACTION, REFRESH, RUN, SEARCH};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, OnceLock},
    time::Duration as StdDuration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Mutex;
use uuid::Uuid;

pub const STORE_NAME: &str = "year-in-progress";
const PREFIX: &str = "progress:v2:";
const CUSTOM_PREFIX: &str = "progress:v2:custom:";
const DELETED_PREFIX: &str = "progress:v2:deleted:";
const PINNED_PREFIX: &str = "progress:v2:pinned:";
const VISIBLE_PREFIX: &str = "progress:v2:visible:";
const COMMAND_KEY: &str = "progress:v2:commandSelection";
const MENU_KEY: &str = "progress:v2:menuBarSelection";
const YEAR_ID: &str = "default:year";
const TRAY_RESOURCE_ID: &str = "index";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MenubarInfo {
    pub shown: bool,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgressItem {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String, // "default" or "user"
    pub title: String,
    pub pinned: bool,
    #[serde(rename = "startDate")]
    pub start_date: i64,
    #[serde(rename = "endDate")]
    pub end_date: i64,
    #[serde(rename = "progressNum")]
    pub progress_num: u32,
    pub menubar: MenubarInfo,
    #[serde(rename = "showAsCommand")]
    pub show_as_command: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CustomDefinition {
    title: String,
    #[serde(rename = "menubarTitle")]
    menubar_title: String,
    #[serde(rename = "startDate")]
    start_date: i64,
    #[serde(rename = "endDate")]
    end_date: i64,
    #[serde(rename = "initialMenuBarVisible")]
    initial_menubar_visible: bool,
}

#[derive(Clone, Debug)]
pub struct ProgressSnapshot {
    pub all_progress: Vec<ProgressItem>,
    pub command_progress_id: String,
    pub curr_menubar_progress_id: Option<String>,
    pub storage_warnings: Vec<String>,
}

#[derive(Default)]
pub struct TrayState {
    root: OnceLock<ExtensionContext>,
    active: Mutex<Option<ActiveTray>>,
}

struct ActiveTray {
    preferences: Value,
    items: HashMap<String, String>, // safe tray item id -> progress id
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

impl TrayState {
    pub fn initialize(&self, ctx: &ExtensionContext) {
        let _ = self.root.set(ctx.clone());
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn local_midnight(date: NaiveDate) -> DateTime<Local> {
    let naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    Local
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&naive).latest())
        .unwrap_or_else(|| DateTime::from_naive_utc_and_offset(naive, *Local::now().offset()))
}

pub fn get_year_progress_num(now: DateTime<Local>) -> u32 {
    let day_of_year = now.ordinal() as f64;
    let days_in_year = if is_leap_year(now.year()) {
        366.0
    } else {
        365.0
    };
    ((day_of_year / days_in_year) * 100.0)
        .floor()
        .clamp(0.0, 100.0) as u32
}

pub fn get_progress_num_by_date(start_ms: i64, end_ms: i64, now_ms: i64) -> u32 {
    if end_ms <= start_ms {
        return 0;
    }
    let ratio = ((now_ms - start_ms) as f64 / (end_ms - start_ms) as f64).clamp(0.0, 1.0);
    (ratio * 100.0).floor().clamp(0.0, 100.0) as u32
}

pub fn get_subtitle(progress_num: u32) -> String {
    let percent = progress_num.min(100);
    let mut bar = String::with_capacity(30);
    for i in 0..10 {
        bar.push(if percent > i * 10 { '■' } else { '□' });
    }
    format!("{bar} {percent}%")
}

pub fn format_date_ms(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%m/%d/%Y %H:%M:%S").to_string(),
        None => "Invalid Date".to_string(),
    }
}

pub fn format_picker_ms(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => String::new(),
    }
}

pub fn parse_date_input(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Choose a valid date.".into());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%m/%d/%Y %H:%M:%S",
        "%m/%d/%Y %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            if let Some(local) = Local
                .from_local_datetime(&naive)
                .earliest()
                .or_else(|| Local.from_local_datetime(&naive).latest())
            {
                return Ok(local.timestamp_millis());
            }
        }
    }
    for fmt in ["%Y-%m-%d", "%m/%d/%Y"] {
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, fmt) {
            return Ok(local_midnight(date).timestamp_millis());
        }
    }
    Err("Use YYYY-MM-DD, YYYY-MM-DD HH:MM:SS, MM/DD/YYYY, or ISO-8601 format.".into())
}

pub fn get_default_progress(now: DateTime<Local>, week_starts_on: u32) -> Vec<ProgressItem> {
    let now_ms = now.timestamp_millis();

    let year_start = local_midnight(NaiveDate::from_ymd_opt(now.year(), 1, 1).unwrap());
    let year_end = local_midnight(NaiveDate::from_ymd_opt(now.year() + 1, 1, 1).unwrap());

    let q_month = ((now.month() - 1) / 3) * 3 + 1;
    let quarter_start = local_midnight(NaiveDate::from_ymd_opt(now.year(), q_month, 1).unwrap());
    let (nq_year, nq_month) = if q_month + 3 > 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), q_month + 3)
    };
    let quarter_end = local_midnight(NaiveDate::from_ymd_opt(nq_year, nq_month, 1).unwrap());

    let month_start = local_midnight(NaiveDate::from_ymd_opt(now.year(), now.month(), 1).unwrap());
    let (nm_year, nm_month) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    let month_end = local_midnight(NaiveDate::from_ymd_opt(nm_year, nm_month, 1).unwrap());

    let today = now.date_naive();
    let day_num = now.weekday().num_days_from_sunday();
    let start_day = week_starts_on % 7;
    let diff = (7 + day_num - start_day) % 7;
    let week_start_date = today - Duration::days(diff as i64);
    let week_start = local_midnight(week_start_date);
    let week_end = local_midnight(week_start_date + Duration::days(7));

    let day_start = local_midnight(today);
    let day_end = local_midnight(today + Duration::days(1));

    let make = |id: &str, label: &str, start: DateTime<Local>, end: DateTime<Local>, pinned: bool| {
        let start_ms = start.timestamp_millis();
        let end_ms = end.timestamp_millis();
        let progress_num = if id == YEAR_ID {
            get_year_progress_num(now)
        } else {
            get_progress_num_by_date(start_ms, end_ms, now_ms)
        };
        ProgressItem {
            id: id.to_string(),
            kind: "default".to_string(),
            title: format!("{label} In Progress"),
            pinned,
            start_date: start_ms,
            end_date: end_ms,
            progress_num,
            menubar: MenubarInfo {
                shown: true,
                title: label.to_string(),
            },
            show_as_command: false,
        }
    };

    vec![
        make("default:year", "Year", year_start, year_end, true),
        make("default:quarter", "Quarter", quarter_start, quarter_end, true),
        make("default:month", "Month", month_start, month_end, false),
        make("default:week", "Week", week_start, week_end, false),
        make("default:day", "Day", day_start, day_end, false),
    ]
}

fn week_starts_on_pref(prefs: &Value) -> u32 {
    let raw = prefs.get("weekStartsOn");
    let parsed = raw
        .and_then(Value::as_u64)
        .or_else(|| raw.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()));
    match parsed {
        Some(n) if n <= 6 => n as u32,
        _ => 1,
    }
}

fn is_custom_id(id: &str) -> bool {
    id.starts_with("custom:") && id.len() > "custom:".len()
}

fn decode_custom_value(val: &Value) -> Option<CustomDefinition> {
    let obj = val.as_object()?;
    let title = obj.get("title")?.as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let start_date = obj.get("startDate")?.as_i64()?;
    let end_date = obj.get("endDate")?.as_i64()?;
    if end_date <= start_date {
        return None;
    }
    let menubar_title = obj
        .get("menubarTitle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    let initial_menubar_visible = obj
        .get("initialMenuBarVisible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(CustomDefinition {
        title: title.to_string(),
        menubar_title: menubar_title.to_string(),
        start_date,
        end_date,
        initial_menubar_visible,
    })
}

fn parse_json_or_direct(raw: &Value) -> Option<Value> {
    if let Some(s) = raw.as_str() {
        serde_json::from_str(s).ok()
    } else if raw.is_object() {
        Some(raw.clone())
    } else {
        None
    }
}

pub fn build_snapshot(stored: &Value, prefs: &Value, now: DateTime<Local>) -> ProgressSnapshot {
    let empty_map = Map::new();
    let map = stored.as_object().unwrap_or(&empty_map);
    let mut warnings = Vec::new();
    let defaults = get_default_progress(now, week_starts_on_pref(prefs));
    let now_ms = now.timestamp_millis();

    let mut definitions: BTreeMap<String, CustomDefinition> = BTreeMap::new();
    let mut legacy_pins: HashMap<String, bool> = HashMap::new();
    let mut legacy_visibility: HashMap<String, bool> = HashMap::new();
    let mut legacy_titles: HashMap<String, String> = HashMap::new();
    let mut legacy_command: Option<String> = None;
    let mut legacy_menu: Option<String> = None;

    if let Some(raw_legacy) = map.get("xProgress") {
        if let Some(legacy_obj) = parse_json_or_direct(raw_legacy).and_then(|v| v.as_object().cloned()) {
            if let Some(arr) = legacy_obj.get("allProgress").and_then(Value::as_array) {
                for (index, item) in arr.iter().enumerate() {
                    let Some(rec) = item.as_object() else {
                        warnings.push(format!("Could not recover saved progress {}; its original value was preserved.", index + 1));
                        continue;
                    };
                    let Some(title) = rec.get("title").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                        warnings.push(format!("Could not recover saved progress {}; its original value was preserved.", index + 1));
                        continue;
                    };
                    let builtin = if rec.get("type").and_then(Value::as_str) != Some("user") {
                        defaults.iter().find(|d| d.title == title).map(|d| d.id.clone())
                    } else {
                        None
                    };
                    let menubar = rec.get("menubar").and_then(Value::as_object);
                    let id = builtin.clone().unwrap_or_else(|| format!("custom:legacy:{index}"));
                    if builtin.is_none() {
                        let mut synth = item.clone();
                        if let Some(mb) = menubar {
                            if let Some(t) = mb.get("title") {
                                synth["menubarTitle"] = t.clone();
                            }
                            if let Some(s) = mb.get("shown") {
                                synth["initialMenuBarVisible"] = s.clone();
                            }
                        }
                        if let Some(def) = decode_custom_value(&synth) {
                            definitions.insert(id.clone(), def);
                        } else {
                            warnings.push(format!("Could not recover \"{title}\"; its original value was preserved."));
                            continue;
                        }
                    }
                    if let Some(p) = rec.get("pinned").and_then(Value::as_bool) {
                        legacy_pins.insert(id.clone(), p);
                    }
                    if let Some(s) = menubar.and_then(|m| m.get("shown")).and_then(Value::as_bool) {
                        legacy_visibility.insert(id.clone(), s);
                    }
                    legacy_titles.entry(title.to_string()).or_insert_with(|| id.clone());
                    if legacy_command.is_none() && rec.get("showAsCommand").and_then(Value::as_bool) == Some(true) {
                        legacy_command = Some(id);
                    }
                }
                if let Some(title) = legacy_obj.get("currMenubarProgressTitle").and_then(Value::as_str) {
                    legacy_menu = legacy_titles.get(title).cloned();
                }
            } else {
                warnings.push("Could not read the saved progress list; its original value was preserved.".into());
            }
        } else {
            warnings.push("Could not read xProgress; its original value was preserved.".into());
        }
    }

    for (key, raw) in map {
        let Some(id) = key.strip_prefix(CUSTOM_PREFIX) else {
            continue;
        };
        if !is_custom_id(id) {
            warnings.push(format!("Could not recover {key}; its original value was preserved."));
            continue;
        }
        let Some(parsed) = parse_json_or_direct(raw) else {
            warnings.push(format!("Could not read {key}; its original value was preserved."));
            continue;
        };
        let Some(def) = decode_custom_value(&parsed) else {
            warnings.push(format!("Could not recover {key}; its original value was preserved."));
            continue;
        };
        definitions.insert(id.to_string(), def);
    }

    let mut bool_override = |key: &str, fallback: bool| -> bool {
        match map.get(key) {
            None => fallback,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                warnings.push(format!("Could not read {key}; its original value was preserved."));
                fallback
            }
        }
    };

    let mut custom_items = Vec::new();
    for (id, def) in &definitions {
        if bool_override(&format!("{DELETED_PREFIX}{id}"), false) {
            continue;
        }
        custom_items.push(ProgressItem {
            id: id.clone(),
            kind: "user".to_string(),
            title: def.title.clone(),
            pinned: legacy_pins.get(id).copied().unwrap_or(false),
            start_date: def.start_date,
            end_date: def.end_date,
            progress_num: get_progress_num_by_date(def.start_date, def.end_date, now_ms),
            menubar: MenubarInfo {
                shown: def.initial_menubar_visible,
                title: def.menubar_title.clone(),
            },
            show_as_command: false,
        });
    }

    let mut all_progress = Vec::with_capacity(defaults.len() + custom_items.len());
    for mut item in defaults.into_iter().chain(custom_items) {
        let pin_fallback = legacy_pins.get(&item.id).copied().unwrap_or(item.pinned);
        let vis_fallback = legacy_visibility
            .get(&item.id)
            .copied()
            .unwrap_or(item.menubar.shown);
        item.pinned = bool_override(&format!("{PINNED_PREFIX}{}", item.id), pin_fallback);
        item.menubar.shown = bool_override(&format!("{VISIBLE_PREFIX}{}", item.id), vis_fallback);
        all_progress.push(item);
    }

    let requested_command = match map.get(COMMAND_KEY) {
        None => legacy_command,
        Some(v) => v.as_str().map(str::to_string),
    };
    let requested_menu = match map.get(MENU_KEY) {
        None => legacy_menu,
        Some(v) => v.as_str().map(str::to_string),
    };

    let command_progress_id = requested_command
        .and_then(|req| all_progress.iter().find(|p| p.id == req).map(|p| p.id.clone()))
        .unwrap_or_else(|| YEAR_ID.to_string());

    let curr_menubar_progress_id = requested_menu
        .and_then(|req| {
            all_progress
                .iter()
                .find(|p| p.id == req && p.menubar.shown)
                .map(|p| p.id.clone())
        })
        .or_else(|| {
            all_progress
                .iter()
                .find(|p| p.menubar.shown)
                .map(|p| p.id.clone())
        });

    for item in &mut all_progress {
        item.show_as_command = item.id == command_progress_id;
    }

    ProgressSnapshot {
        all_progress,
        command_progress_id,
        curr_menubar_progress_id,
        storage_warnings: warnings,
    }
}

pub fn get_command_subtitle(snapshot: &ProgressSnapshot) -> Option<String> {
    let progress = snapshot
        .all_progress
        .iter()
        .find(|p| p.id == snapshot.command_progress_id)
        .or_else(|| snapshot.all_progress.iter().find(|p| p.id == YEAR_ID))?;
    let label = if progress.menubar.title.is_empty() {
        &progress.title
    } else {
        &progress.menubar.title
    };
    Some(format!("{label} {}", get_subtitle(progress.progress_num)))
}

async fn read_snapshot(ctx: &ExtensionContext, prefs: &Value) -> Result<ProgressSnapshot, String> {
    let stored = sdk::read_store(ctx, STORE_NAME).await?;
    Ok(build_snapshot(&stored, prefs, Local::now()))
}

fn validate_form_fields(
    title: &str,
    menubar_title: &str,
    start_raw: &str,
    end_raw: &str,
    all_progress: &[ProgressItem],
    editing_id: Option<&str>,
) -> Result<(String, String, i64, i64), BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let clean_title = title.trim();
    let clean_label = menubar_title.trim();

    if clean_title.is_empty() {
        errors.insert("title".into(), "Enter a progress title.".into());
    } else if all_progress
        .iter()
        .any(|p| Some(p.id.as_str()) != editing_id && p.title.trim() == clean_title)
    {
        errors.insert(
            "title".into(),
            "A progress with this title already exists.".into(),
        );
    }

    if clean_label.is_empty() {
        errors.insert("menubarTitle".into(), "Enter a progress label.".into());
    }

    let start_ms = match parse_date_input(start_raw) {
        Ok(ms) => Some(ms),
        Err(msg) => {
            errors.insert("startDate".into(), msg);
            None
        }
    };
    let end_ms = match parse_date_input(end_raw) {
        Ok(ms) => Some(ms),
        Err(msg) => {
            errors.insert("endDate".into(), msg);
            None
        }
    };

    if let (Some(s), Some(e)) = (start_ms, end_ms) {
        if e <= s {
            errors.insert(
                "endDate".into(),
                "The end date must be later than the start date.".into(),
            );
        }
    }

    if errors.is_empty() {
        Ok((
            clean_title.to_string(),
            clean_label.to_string(),
            start_ms.unwrap(),
            end_ms.unwrap(),
        ))
    } else {
        Err(errors)
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    tray: &Arc<TrayState>,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = state["preferences"].clone();
    match command {
        "show-year-progress" => {
            let subtitle = get_subtitle(get_year_progress_num(Local::now()));
            Ok(ui::no_view_with_toast(
                &subtitle,
                "success",
                "Year in Progress",
                Some(&subtitle),
            ))
        }
        "year-in-progress" => {
            let snapshot = read_snapshot(ctx, &prefs).await?;
            let subtitle = get_command_subtitle(&snapshot).ok_or(
                "Year progress is unavailable. Reopen X in Progress to reload your progress.",
            )?;
            Ok(ui::no_view_with_toast(
                &subtitle,
                "success",
                "Progress Refreshed",
                Some(&subtitle),
            ))
        }
        "index" => {
            if matches!(operation, RUN | REFRESH) {
                activate_tray(tray, ctx, &prefs).await?;
            }
            Ok(sdk::unchanged())
        }
        "x-in-progress" => handle_view(ctx, tray, operation, payload, state, route, &prefs).await,
        _ => Err("Unknown command".into()),
    }
}

async fn handle_view(
    ctx: &ExtensionContext,
    tray: &Arc<TrayState>,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
    prefs: &Value,
) -> CoreResult {
    if operation == RUN {
        state["showDetail"] = json!(false);
    }

    let mut effects: Vec<Value> = Vec::new();
    if operation == ACTION {
        let verb = ui::text(route, "verb");
        let value = &route["value"];
        match verb {
            "toggle-detail" => {
                let current = state["showDetail"].as_bool().unwrap_or(false);
                state["showDetail"] = json!(!current);
            }
            "copy" => {
                let text = value.as_str().ok_or("Invalid progress text")?;
                ui::copy_text(ctx, text).await?;
                let mut reply = sdk::unchanged();
                reply["effects"] = json!([ui::toast("success", "Copied to Clipboard", Some(text))]);
                return Ok(reply);
            }
            "pin" => {
                let id = value["id"].as_str().ok_or("Missing progress id")?.to_string();
                let pinned = value["pinned"].as_bool().unwrap_or(false);
                let prefs_clone = prefs.clone();
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    let snap = build_snapshot(store, &prefs_clone, Local::now());
                    if !snap.all_progress.iter().any(|p| p.id == id) {
                        return Err("This progress no longer exists. Reopen the list to refresh it.".into());
                    }
                    store[format!("{PINNED_PREFIX}{id}")] = json!(pinned);
                    Ok(())
                })
                .await?;
                refresh_tray_if_active(tray, ctx).await;
                effects.push(ui::toast("success", "Pin Updated", None));
            }
            "menu-visibility" => {
                let id = value["id"].as_str().ok_or("Missing progress id")?.to_string();
                let shown = value["shown"].as_bool().unwrap_or(true);
                let prefs_clone = prefs.clone();
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    let snap = build_snapshot(store, &prefs_clone, Local::now());
                    if !snap.all_progress.iter().any(|p| p.id == id) {
                        return Err("This progress no longer exists. Reopen the list to refresh it.".into());
                    }
                    store[format!("{VISIBLE_PREFIX}{id}")] = json!(shown);
                    Ok(())
                })
                .await?;
                refresh_tray_if_active(tray, ctx).await;
                effects.push(ui::toast("success", "Menu Bar Visibility Updated", None));
            }
            "select-command" => {
                let id = payload["formValues"]["value"]
                    .as_str()
                    .or_else(|| value.as_str())
                    .ok_or("Missing progress selection")?
                    .to_string();
                let prefs_clone = prefs.clone();
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    let snap = build_snapshot(store, &prefs_clone, Local::now());
                    if !snap.all_progress.iter().any(|p| p.id == id) {
                        return Err("This progress no longer exists. Reopen the list to refresh it.".into());
                    }
                    store[COMMAND_KEY] = json!(id);
                    Ok(())
                })
                .await?;
                effects.push(ui::toast("success", "Command Selection Updated", None));
            }
            "open-add" => {
                let now = Local::now();
                let end = now + Duration::days(1);
                state["form"] = json!({
                    "editingId": Value::Null,
                    "title": "",
                    "menubarTitle": "",
                    "startDate": format_picker_ms(now.timestamp_millis()),
                    "endDate": format_picker_ms(end.timestamp_millis()),
                    "showInMenubar": false,
                    "showAsCommand": false,
                    "errors": {}
                });
                return render_form(state);
            }
            "open-edit" => {
                let id = value.as_str().ok_or("Missing progress id")?;
                let snap = read_snapshot(ctx, prefs).await?;
                let item = snap
                    .all_progress
                    .iter()
                    .find(|p| p.id == id && p.kind == "user")
                    .ok_or("This custom progress no longer exists.")?;
                state["form"] = json!({
                    "editingId": item.id,
                    "title": item.title,
                    "menubarTitle": item.menubar.title,
                    "startDate": format_picker_ms(item.start_date),
                    "endDate": format_picker_ms(item.end_date),
                    "showInMenubar": item.menubar.shown,
                    "showAsCommand": item.show_as_command,
                    "errors": {}
                });
                return render_form(state);
            }
            "cancel-form" => {
                state["form"] = Value::Null;
            }
            "submit-form" => {
                let form_vals = &payload["formValues"];
                let editing_id = state["form"]["editingId"].as_str().map(str::to_string);
                let title_in = ui::text(form_vals, "title");
                let label_in = ui::text(form_vals, "menubarTitle");
                let start_in = ui::text(form_vals, "startDate");
                let end_in = ui::text(form_vals, "endDate");
                let show_menu = form_vals.get("showInMenubar").and_then(Value::as_bool).unwrap_or(false);
                let show_cmd = form_vals.get("showAsCommand").and_then(Value::as_bool).unwrap_or(false);

                let snap = read_snapshot(ctx, prefs).await?;
                match validate_form_fields(
                    title_in,
                    label_in,
                    start_in,
                    end_in,
                    &snap.all_progress,
                    editing_id.as_deref(),
                ) {
                    Err(errors) => {
                        state["form"]["title"] = json!(title_in);
                        state["form"]["menubarTitle"] = json!(label_in);
                        state["form"]["startDate"] = json!(start_in);
                        state["form"]["endDate"] = json!(end_in);
                        state["form"]["showInMenubar"] = json!(show_menu);
                        state["form"]["showAsCommand"] = json!(show_cmd);
                        state["form"]["errors"] = json!(errors);
                        return render_form(state);
                    }
                    Ok((clean_title, clean_label, start_ms, end_ms)) => {
                        let target_id = editing_id
                            .clone()
                            .unwrap_or_else(|| format!("custom:{}", Uuid::new_v4()));
                        let is_edit = editing_id.is_some();
                        let prefs_clone = prefs.clone();
                        let id_clone = target_id.clone();
                        sdk::update_store(ctx, STORE_NAME, move |store| {
                            if !is_custom_id(&id_clone) {
                                return Err("Built-in progress cannot be edited.".into());
                            }
                            if store.get(format!("{DELETED_PREFIX}{id_clone}")).and_then(Value::as_bool) == Some(true) {
                                return Err("This progress has been deleted.".into());
                            }
                            let current_snap = build_snapshot(store, &prefs_clone, Local::now());
                            let existing = current_snap.all_progress.iter().find(|p| p.id == id_clone);
                            if (is_edit || id_clone.starts_with("custom:legacy:")) && existing.is_none() {
                                return Err("This progress no longer exists. Reopen the list before editing it.".into());
                            }
                            if let Err(errs) = validate_form_fields(
                                &clean_title,
                                &clean_label,
                                &format_picker_ms(start_ms),
                                &format_picker_ms(end_ms),
                                &current_snap.all_progress,
                                if is_edit { Some(id_clone.as_str()) } else { None },
                            ) {
                                let msg = errs.values().cloned().collect::<Vec<_>>().join(" ");
                                return Err(msg);
                            }
                            let initial_visible = existing
                                .map(|e| e.menubar.shown)
                                .unwrap_or(show_menu);
                            let def = json!({
                                "title": clean_title,
                                "menubarTitle": clean_label,
                                "startDate": start_ms,
                                "endDate": end_ms,
                                "initialMenuBarVisible": initial_visible
                            });
                            store[format!("{CUSTOM_PREFIX}{id_clone}")] = json!(def.to_string());
                            if is_edit {
                                if let Some(prev) = existing {
                                    if show_menu != prev.menubar.shown {
                                        store[format!("{VISIBLE_PREFIX}{id_clone}")] = json!(show_menu);
                                    }
                                }
                            }
                            let was_cmd = existing.is_some_and(|e| e.show_as_command);
                            if show_cmd != was_cmd {
                                if show_cmd {
                                    store[COMMAND_KEY] = json!(id_clone);
                                } else if current_snap.command_progress_id == id_clone {
                                    store[COMMAND_KEY] = json!(YEAR_ID);
                                }
                            }
                            Ok(())
                        })
                        .await?;
                        state["form"] = Value::Null;
                        refresh_tray_if_active(tray, ctx).await;
                        effects.push(ui::toast(
                            "success",
                            if is_edit { "Progress Updated" } else { "Progress Added" },
                            None,
                        ));
                    }
                }
            }
            "delete" => {
                let id = value["id"].as_str().ok_or("Missing progress id")?.to_string();
                let title = value["title"].as_str().unwrap_or("Progress");
                if !is_custom_id(&id) {
                    return Err("Built-in progress cannot be deleted.".into());
                }
                let confirm = ctx
                    .host(
                        "host.dialog.confirm",
                        json!({
                            "title": format!("Delete \"{title}\"?"),
                            "message": "This custom progress will be removed.",
                            "buttons": ["Cancel", "Delete"]
                        }),
                    )
                    .await?;
                let confirmed = confirm.get("response").and_then(Value::as_i64) == Some(1)
                    || confirm.get("confirmed").and_then(Value::as_bool) == Some(true);
                if !confirmed {
                    return Ok(sdk::unchanged());
                }
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    store[format!("{DELETED_PREFIX}{id}")] = json!(true);
                    Ok(())
                })
                .await?;
                refresh_tray_if_active(tray, ctx).await;
                effects.push(ui::toast("success", "Progress Deleted", None));
            }
            _ => return Err("Unknown action".into()),
        }
    }

    if state["form"].is_object() {
        return render_form(state);
    }

    render_list(ctx, state, prefs, effects).await
}

fn render_form(state: &mut Value) -> CoreResult {
    let form = &state["form"];
    let editing = form["editingId"].is_string();
    let errors = &form["errors"];
    let mut view = ui::View::default();
    let submit = view.action_with_kind("Save Progress", "submit-form", "submit-form", Value::Null);
    view.set_back("Cancel", "cancel-form", Value::Null);

    let field_node = |kind: &str, id: &str, title: &str, default_val: Value, extra: Value| {
        let mut props = json!({
            "id": id,
            "title": title,
            "defaultValue": default_val
        });
        if let Some(obj) = extra.as_object() {
            for (k, v) in obj {
                props[k] = v.clone();
            }
        }
        if let Some(err) = errors.get(id).and_then(Value::as_str) {
            props["error"] = json!(err);
        }
        ui::node(kind, props, vec![])
    };

    let fields = vec![
        field_node(
            "Form.TextField",
            "title",
            "Progress Title",
            json!(ui::text(form, "title")),
            json!({"placeholder": "Enter the progress title", "required": true}),
        ),
        field_node(
            "Form.TextField",
            "menubarTitle",
            "Title in Menu Bar",
            json!(ui::text(form, "menubarTitle")),
            json!({"placeholder": "Enter a short progress label", "required": true}),
        ),
        field_node(
            "Form.DatePicker",
            "startDate",
            "Start Date",
            json!(ui::text(form, "startDate")),
            json!({"placeholder": "YYYY-MM-DD HH:MM:SS", "required": true}),
        ),
        field_node(
            "Form.DatePicker",
            "endDate",
            "End Date",
            json!(ui::text(form, "endDate")),
            json!({"placeholder": "YYYY-MM-DD HH:MM:SS", "required": true}),
        ),
        field_node(
            "Form.Checkbox",
            "showInMenubar",
            "Show in Menu Bar",
            json!(form["showInMenubar"].as_bool().unwrap_or(false)),
            json!({"label": "Show This Progress"}),
        ),
        field_node(
            "Form.Checkbox",
            "showAsCommand",
            "Show in Command Subtitle",
            json!(form["showAsCommand"].as_bool().unwrap_or(false)),
            json!({"label": "Use for the Progress Command"}),
        ),
    ];

    let title = if editing {
        "Edit Progress"
    } else {
        "Add New Progress"
    };
    Ok(view.finish(
        state,
        title,
        "Form",
        json!({"navigationTitle": title, "actionIds": [submit]}),
        fields,
    ))
}

async fn render_list(
    ctx: &ExtensionContext,
    state: &mut Value,
    prefs: &Value,
    mut effects: Vec<Value>,
) -> CoreResult {
    let snapshot = read_snapshot(ctx, prefs).await?;
    for w in &snapshot.storage_warnings {
        effects.push(ui::toast("failure", "Storage Warning", Some(w)));
    }

    let show_detail = state["showDetail"].as_bool().unwrap_or(false);
    let query = ui::text(state, "query").trim().to_lowercase();
    let mut view = ui::View::default();

    let add_shortcut = (ui::shortcut_mods(), "n");
    let add_action = view.action_full(
        "Add New Progress",
        "Action",
        Some("Manage"),
        None,
        Some(add_shortcut),
        "open-add",
        Value::Null,
    );

    let dropdown_action = view.action("Select Command Progress", "select-command", Value::Null);
    let default_dropdown_items: Vec<Value> = snapshot
        .all_progress
        .iter()
        .filter(|p| p.kind == "default")
        .map(|p| {
            ui::node(
                "List.Dropdown.Item",
                json!({"title": p.menubar.title, "value": p.id}),
                vec![],
            )
        })
        .collect();
    let custom_dropdown_items: Vec<Value> = snapshot
        .all_progress
        .iter()
        .filter(|p| p.kind == "user")
        .map(|p| {
            ui::node(
                "List.Dropdown.Item",
                json!({"title": p.title, "value": p.id}),
                vec![],
            )
        })
        .collect();

    let mut dropdown_children = vec![ui::node(
        "List.Dropdown.Section",
        json!({"title": "Calendar Progress"}),
        default_dropdown_items,
    )];
    if !custom_dropdown_items.is_empty() {
        dropdown_children.push(ui::node(
            "List.Dropdown.Section",
            json!({"title": "Custom Progress"}),
            custom_dropdown_items,
        ));
    }
    let accessory = ui::node(
        "List.Dropdown",
        json!({
            "tooltip": "Command Progress",
            "value": snapshot.command_progress_id,
            "actionId": dropdown_action
        }),
        dropdown_children,
    );

    let filtered: Vec<&ProgressItem> = snapshot
        .all_progress
        .iter()
        .filter(|p| {
            query.is_empty()
                || p.title.to_lowercase().contains(&query)
                || p.menubar.title.to_lowercase().contains(&query)
        })
        .collect();

    let make_row = |p: &ProgressItem, view: &mut ui::View| {
        let subtitle = get_subtitle(p.progress_num);
        let mut row_actions = Vec::new();
        row_actions.push(view.action(
            if show_detail {
                "Hide Details"
            } else {
                "Show Details"
            },
            "toggle-detail",
            Value::Null,
        ));
        row_actions.push(view.action("Copy Progress", "copy", json!(subtitle)));
        row_actions.push(view.action(
            if p.pinned {
                "Unpin Progress"
            } else {
                "Pin Progress"
            },
            "pin",
            json!({"id": p.id, "pinned": !p.pinned}),
        ));
        row_actions.push(view.action(
            if p.menubar.shown {
                "Hide from Menu Bar"
            } else {
                "Show in Menu Bar"
            },
            "menu-visibility",
            json!({"id": p.id, "shown": !p.menubar.shown}),
        ));
        if snapshot.command_progress_id != p.id {
            row_actions.push(view.action("Show in Command Subtitle", "select-command", json!(p.id)));
        }
        if p.kind == "user" {
            row_actions.push(view.action("Edit Progress", "open-edit", json!(p.id)));
        }
        row_actions.push(add_action.clone());
        if p.kind == "user" {
            row_actions.push(view.action_full(
                "Delete Progress",
                "Action",
                Some("Danger"),
                Some("destructive"),
                None,
                "delete",
                json!({"id": p.id, "title": p.title}),
            ));
        }

        let detail = ui::node(
            "List.Item.Detail",
            json!({}),
            vec![ui::node(
                "List.Item.Detail.Metadata",
                json!({}),
                vec![
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Title", "text": p.title}),
                        vec![],
                    ),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Title In Menu Bar", "text": p.menubar.title}),
                        vec![],
                    ),
                    ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Start Date", "text": format_date_ms(p.start_date)}),
                        vec![],
                    ),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "End Date", "text": format_date_ms(p.end_date)}),
                        vec![],
                    ),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Progress", "text": subtitle}),
                        vec![],
                    ),
                    ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Show in Menu Bar", "text": if p.menubar.shown { "Yes" } else { "No" }}),
                        vec![],
                    ),
                    ui::node(
                        "List.Item.Detail.Metadata.Label",
                        json!({"title": "Show in Command Subtitle", "text": if p.show_as_command { "Yes" } else { "No" }}),
                        vec![],
                    ),
                ],
            )],
        );

        let accessories = if snapshot.command_progress_id == p.id {
            json!([{"tag": "Selected"}])
        } else {
            json!([])
        };

        ui::node(
            "List.Item",
            json!({
                "id": p.id,
                "title": p.title,
                "subtitle": subtitle,
                "icon": "Clock",
                "accessories": accessories,
                "actionIds": row_actions
            }),
            vec![detail],
        )
    };

    let pinned_rows: Vec<Value> = filtered
        .iter()
        .filter(|p| p.pinned)
        .map(|p| make_row(p, &mut view))
        .collect();
    let other_rows: Vec<Value> = filtered
        .iter()
        .filter(|p| !p.pinned)
        .map(|p| make_row(p, &mut view))
        .collect();

    let mut sections = Vec::new();
    if !pinned_rows.is_empty() {
        sections.push(ui::node(
            "List.Section",
            json!({"title": "Pinned Progress"}),
            pinned_rows,
        ));
    }
    if !other_rows.is_empty() {
        sections.push(ui::node(
            "List.Section",
            json!({"title": "All Progress"}),
            other_rows,
        ));
    }
    if sections.is_empty() {
        sections.push(ui::node(
            "List.EmptyView",
            json!({"title": "No Progress Found", "icon": "Calendar", "actionIds": [add_action]}),
            vec![],
        ));
    }

    Ok(view.finish_with_effects(
        state,
        "X in Progress",
        "List",
        json!({
            "navigationTitle": "X in Progress",
            "isShowingDetail": show_detail,
            "searchText": ui::text(state, "query"),
            "searchBarPlaceholder": "Search progress...",
            "filtering": false,
            "__hasServerSearch": true,
            "searchBarAccessory": accessory
        }),
        sections,
        effects,
    ))
}

async fn refresh_tray_inner(
    ctx: &ExtensionContext,
    prefs: &Value,
) -> Result<HashMap<String, String>, String> {
    let snapshot = read_snapshot(ctx, prefs).await?;
    let current = snapshot
        .curr_menubar_progress_id
        .as_deref()
        .and_then(|id| snapshot.all_progress.iter().find(|p| p.id == id));

    let title = match current {
        Some(p) => format!("{} {}%", p.menubar.title, p.progress_num),
        None => "Nothing to Show".to_string(),
    };

    let mut items = Vec::new();
    let mut id_map = HashMap::new();
    let mut seq = 0usize;

    let visible_pinned: Vec<&ProgressItem> = snapshot
        .all_progress
        .iter()
        .filter(|p| p.menubar.shown && p.pinned)
        .collect();
    let visible_other: Vec<&ProgressItem> = snapshot
        .all_progress
        .iter()
        .filter(|p| p.menubar.shown && !p.pinned)
        .collect();

    if !visible_pinned.is_empty() {
        items.push(json!({"id": "section-pinned", "kind": "section", "title": "Pinned Progress"}));
        for p in visible_pinned {
            let item_id = format!("select-{seq}");
            seq += 1;
            id_map.insert(item_id.clone(), p.id.clone());
            items.push(json!({
                "id": item_id,
                "title": format!("{}  {}", p.menubar.title, get_subtitle(p.progress_num))
            }));
        }
    }

    if !visible_other.is_empty() {
        items.push(json!({"id": "section-all", "kind": "section", "title": "All Progress"}));
        for p in visible_other {
            let item_id = format!("select-{seq}");
            seq += 1;
            id_map.insert(item_id.clone(), p.id.clone());
            items.push(json!({
                "id": item_id,
                "title": format!("{}  {}", p.menubar.title, get_subtitle(p.progress_num))
            }));
        }
    }

    if items.is_empty() {
        items.push(json!({"id": "empty", "title": "No Visible Progress", "enabled": false}));
    }

    items.push(json!({"id": "sep-footer", "kind": "separator", "title": "-"}));
    items.push(json!({"id": "open-preferences", "title": "Open Preferences"}));
    items.push(json!({"id": "refresh", "title": "Refresh"}));
    items.push(json!({"id": "hide", "title": "Hide Menu"}));

    ctx.host(
        "host.tray.set",
        json!({
            "resourceId": TRAY_RESOURCE_ID,
            "title": title,
            "tooltip": title,
            "icon": "resources/icon.png",
            "items": items
        }),
    )
    .await?;

    Ok(id_map)
}

async fn activate_tray(
    tray: &Arc<TrayState>,
    ctx: &ExtensionContext,
    prefs: &Value,
) -> Result<(), String> {
    let mut guard = tray.active.lock().await;
    if let Some(active) = guard.as_mut() {
        if prefs.is_object() {
            active.preferences = prefs.clone();
        }
        active.items = refresh_tray_inner(ctx, &active.preferences).await?;
        return Ok(());
    }

    let items = refresh_tray_inner(ctx, prefs).await?;
    if let Err(err) = ctx
        .host(
            "host.background.retain",
            json!({"key": TRAY_RESOURCE_ID, "durable": false}),
        )
        .await
    {
        let _ = ctx
            .host("host.tray.remove", json!({"resourceId": TRAY_RESOURCE_ID}))
            .await;
        return Err(err);
    }

    let cancel = if let Some(root) = tray.root.get().cloned() {
        let weak = Arc::downgrade(tray);
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let bg = root.clone();
        if root
            .spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut rx => break,
                        _ = tokio::time::sleep(StdDuration::from_secs(120)) => {},
                    }
                    let Some(tray) = weak.upgrade() else { break };
                    let mut guard = tray.active.lock().await;
                    let Some(active) = guard.as_mut() else { break };
                    if let Ok(next_items) = refresh_tray_inner(&bg, &active.preferences).await {
                        active.items = next_items;
                    }
                }
            })
            .is_ok()
        {
            Some(tx)
        } else {
            None
        }
    } else {
        None
    };

    *guard = Some(ActiveTray {
        preferences: prefs.clone(),
        items,
        cancel,
    });
    Ok(())
}

async fn refresh_tray_if_active(tray: &Arc<TrayState>, ctx: &ExtensionContext) {
    let mut guard = tray.active.lock().await;
    if let Some(active) = guard.as_mut() {
        if let Ok(items) = refresh_tray_inner(ctx, &active.preferences).await {
            active.items = items;
        }
    }
}

pub async fn background_activate(
    tray: &Arc<TrayState>,
    ctx: &ExtensionContext,
    params: &Value,
) -> CoreResult {
    let key = params.get("key").and_then(Value::as_str).unwrap_or(TRAY_RESOURCE_ID);
    if key != TRAY_RESOURCE_ID {
        return Err("Unknown background key".into());
    }
    let prefs = params.get("preferences").cloned().unwrap_or(json!({}));
    activate_tray(tray, ctx, &prefs).await?;
    Ok(json!(true))
}

pub async fn background_event(
    tray: &Arc<TrayState>,
    ctx: &ExtensionContext,
    params: &Value,
) -> CoreResult {
    let resource_id = ui::text(params, "resourceId");
    if resource_id != TRAY_RESOURCE_ID {
        return Ok(json!(true));
    }
    let action_id = ui::text(params, "actionId");
    let mut guard = tray.active.lock().await;
    let Some(active) = guard.as_mut() else {
        return Ok(json!(true));
    };

    match action_id {
        "refresh" => {
            active.items = refresh_tray_inner(ctx, &active.preferences).await?;
        }
        "open-preferences" => {
            ui::open_preferences(ctx).await?;
        }
        "hide" => {
            let _ = ctx
                .host("host.tray.remove", json!({"resourceId": TRAY_RESOURCE_ID}))
                .await;
            if let Some(cancel) = active.cancel.take() {
                let _ = cancel.send(());
            }
            *guard = None;
            let _ = ctx
                .host("host.background.release", json!({"key": TRAY_RESOURCE_ID}))
                .await;
        }
        other => {
            if let Some(progress_id) = active.items.get(other).cloned() {
                let prefs_clone = active.preferences.clone();
                sdk::update_store(ctx, STORE_NAME, move |store| {
                    let snap = build_snapshot(store, &prefs_clone, Local::now());
                    if !snap.all_progress.iter().any(|p| p.id == progress_id) {
                        return Err("Progress selection no longer exists".into());
                    }
                    store[MENU_KEY] = json!(progress_id);
                    Ok(())
                })
                .await?;
                active.items = refresh_tray_inner(ctx, &active.preferences).await?;
            }
        }
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn year_progress_and_leap_year_match_upstream() {
        let mid_2024 = Local.with_ymd_and_hms(2024, 6, 30, 12, 0, 0).unwrap();
        assert_eq!(get_year_progress_num(mid_2024), 49);
        assert_eq!(get_subtitle(49), "■■■■■□□□□□ 49%");

        let end_2024 = Local.with_ymd_and_hms(2024, 12, 31, 12, 0, 0).unwrap();
        assert_eq!(get_year_progress_num(end_2024), 100);
        assert_eq!(get_subtitle(100), "■■■■■■■■■■ 100%");

        let start_2025 = Local.with_ymd_and_hms(2025, 1, 1, 12, 0, 0).unwrap();
        assert_eq!(get_year_progress_num(start_2025), 0);
        assert_eq!(get_subtitle(0), "□□□□□□□□□□ 0%");
    }

    #[test]
    fn legacy_recovery_and_tombstone_precedence() {
        let now = Local.with_ymd_and_hms(2025, 6, 15, 12, 0, 0).unwrap();
        let stored = json!({
            "xProgress": json!({
                "currMenubarProgressTitle": "Custom Legacy",
                "allProgress": [
                    {
                        "title": "Custom Legacy",
                        "type": "user",
                        "startDate": 1700000000000i64,
                        "endDate": 1800000000000i64,
                        "menubar": {"title": "Legacy", "shown": true},
                        "showAsCommand": true
                    }
                ]
            }).to_string(),
            "progress:v2:deleted:custom:legacy:0": true
        });
        let snap = build_snapshot(&stored, &json!({"weekStartsOn": "1"}), now);
        assert!(snap.all_progress.iter().all(|p| p.id != "custom:legacy:0"));
        assert_eq!(snap.command_progress_id, "default:year");
    }

    #[test]
    fn date_parsing_supports_common_formats() {
        assert!(parse_date_input("2025-01-15").is_ok());
        assert!(parse_date_input("2025-01-15 10:30:00").is_ok());
        assert!(parse_date_input("01/15/2025 10:30:00").is_ok());
        assert!(parse_date_input("2025-01-15T10:30:00Z").is_ok());
        assert!(parse_date_input("not-a-date").is_err());
    }
}
