use crate::{
    confirm, flag,
    native::{self, ReminderTarget},
    node, setting, settings, shell_open, text,
    tray::{clean, wait, Menu, Tray, Writer},
    ACTION, REFRESH, RUN, SEARCH,
};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::{Mutex, Notify};

const KEY: &str = "menubar-calendar";
const STORE: &str = "calendar-sources";
const CALENDAR_APP: &str = "/System/Applications/Calendar.app";
const REMINDERS_APP: &str = "/System/Applications/Reminders.app";
const EVENT_ACCESS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";
const REMINDER_ACCESS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Reminders";

#[derive(Clone, PartialEq, Eq)]
enum Action {
    Open(String),
    Access(bool),
    Complete(ReminderTarget),
    Delete(ReminderTarget),
    Settings,
    Refresh,
    Remove,
}

#[derive(Default)]
struct Revision {
    current: u64,
    published: u64,
}

pub struct Calendar {
    tray: Arc<Tray<Action>>,
    revision: Arc<Mutex<Revision>>,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            tray: Arc::new(Tray::new(KEY)),
            revision: Arc::default(),
        }
    }
}

impl Extension for Calendar {
    fn id(&self) -> &'static str {
        "com.tezbar.native.menubar-calendar"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &["index", "index2"]
        } else {
            &[]
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if command == "index" {
                if operation == RUN || operation == REFRESH {
                    if payload["preferences"].is_object() {
                        *state = payload["preferences"].clone();
                    }
                    self.start(ctx, state.clone()).await?;
                }
                return Ok(sdk::unchanged());
            }
            match operation {
                RUN | REFRESH => {
                    state["sources"] = native::calendar("sources", None, true, true).await?
                }
                SEARCH => state["query"] = json!(clean(text(payload, "searchText"), 180)),
                ACTION => {
                    let route = state["actions"]
                        .get(text(payload, "actionId"))
                        .cloned()
                        .ok_or("Calendar action is no longer available")?;
                    match text(&route, "kind") {
                        "settings" => {
                            settings(ctx).await?;
                        }
                        "events" | "reminders" => {
                            access(ctx, text(&route, "kind") == "events").await?;
                            state["sources"] =
                                native::calendar("sources", None, true, true).await?;
                            self.refresh().await;
                        }
                        "toggle" => {
                            let id = text(&route, "id").to_owned();
                            let enabled = route["enabled"].as_bool().unwrap_or(true);
                            let mut revision = self.revision.lock().await;
                            sdk::update_store(ctx, STORE, move |store| {
                                if !store["disabled"].is_object() {
                                    store["disabled"] = json!({});
                                }
                                let disabled = store["disabled"].as_object_mut().unwrap();
                                if enabled {
                                    disabled.remove(&id);
                                } else {
                                    disabled.insert(id, json!(true));
                                }
                                Ok(())
                            })
                            .await?;
                            revision.current += 1;
                            self.tray.refresh();
                        }
                        _ => return Err("Unknown Calendar action".into()),
                    }
                }
                _ => return Ok(sdk::unchanged()),
            }
            let exclusions = sdk::read_store(ctx, STORE).await?;
            Ok(configure(state, &exclusions))
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != KEY {
                return Err("Unknown Menubar Calendar lease".into());
            }
            self.start(ctx, params["data"]["preferences"].clone()).await
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let (action, revision) = {
                let revision = self.revision.lock().await;
                let action = self.tray.action(params).await?;
                if matches!(action, Action::Complete(_) | Action::Delete(..))
                    && revision.current != revision.published
                {
                    return Err(
                        "Reminder action is no longer available. Use the current menu.".into(),
                    );
                }
                (action, revision.current)
            };
            let (operation, reminder) = match &action {
                Action::Open(url) => return shell_open(ctx, url).await,
                Action::Settings => return settings(ctx).await,
                Action::Remove => {
                    let mut revision = self.revision.lock().await;
                    revision.current += 1;
                    return self.tray.remove(ctx).await;
                }
                Action::Refresh => {
                    self.refresh().await;
                    return Ok(json!(true));
                }
                Action::Access(events) => {
                    let result = access(ctx, *events).await?;
                    self.refresh().await;
                    return Ok(result);
                }
                Action::Complete(reminder) => ("complete", reminder),
                Action::Delete(reminder) => {
                    if !confirm(
                        ctx,
                        "Delete Reminder",
                        &format!("Delete “{}”?", reminder.title),
                        "Delete",
                    )
                    .await?
                    {
                        return Ok(json!(true));
                    }
                    ("delete", reminder)
                }
            };
            // Keep refresh, publication and source changes serialized with the mutation,
            // while leaving the dialog free to await the user's decision.
            let mut current = self.revision.clone().lock_owned().await;
            if current.current != revision || self.tray.action(params).await.as_ref() != Ok(&action)
            {
                return Err("Reminder action is no longer available. Use the current menu.".into());
            }
            let exclusions = sdk::read_store(ctx, STORE).await?;
            if exclusions["disabled"][&reminder.source] == true {
                return Err("Reminder source is disabled".into());
            }
            current.current += 1;
            let reminder = reminder.clone();
            let tray = self.tray.clone();
            // EventKit can finish a dispatched operation after the original request is
            // canceled. The task owns the revision guard until the native call returns.
            tokio::spawn(async move {
                let result = native::calendar(operation, Some(reminder), false, true).await;
                tray.refresh();
                drop(current);
                result
            })
            .await
            .map_err(|error| error.to_string())?
        })
    }
}

impl Calendar {
    async fn start(&self, ctx: &ExtensionContext, prefs: Value) -> CoreResult {
        let mut revision = self.revision.lock().await;
        let gate = self.revision.clone();
        let result = self
            .tray
            .start(ctx, prefs.clone(), |writer, wake| {
                update(writer, wake, prefs, gate)
            })
            .await?;
        revision.current += 1;
        Ok(result)
    }

    async fn refresh(&self) {
        let mut revision = self.revision.lock().await;
        revision.current += 1;
        self.tray.refresh();
    }
}

async fn access(ctx: &ExtensionContext, events: bool) -> CoreResult {
    let result = native::calendar(
        if events {
            "allow-events"
        } else {
            "allow-reminders"
        },
        None,
        events,
        !events,
    )
    .await?;
    if result["access"] == "denied" {
        return shell_open(
            ctx,
            if events {
                EVENT_ACCESS
            } else {
                REMINDER_ACCESS
            },
        )
        .await;
    }
    Ok(result)
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn configure(state: &mut Value, exclusions: &Value) -> Value {
    static NEXT_ACTION: AtomicU64 = AtomicU64::new(1);
    let mut actions = Vec::new();
    let mut routes = Map::new();
    let mut route = |title: &str, value: Value| {
        let id = format!("config-{}", NEXT_ACTION.fetch_add(1, Ordering::Relaxed));
        actions.push(json!({"id": id, "title": title, "kind": "Action"}));
        routes.insert(id.clone(), value);
        id
    };
    let sources = &state["sources"];
    let query = text(state, "query");
    let query_lower = query.to_lowercase();
    let mut sections = Vec::new();
    let settings = route("Configure Extension", json!({"kind":"settings"}));
    for (kind, title, status, action) in [
        ("calendar", "Calendars", "eventAccess", "events"),
        ("reminders", "Reminder Lists", "reminderAccess", "reminders"),
    ] {
        let mut rows = Vec::new();
        if sources[status] != "granted" {
            let title = if kind == "calendar" {
                "Allow Calendar Access"
            } else {
                "Allow Reminders Access"
            };
            let id = route(title, json!({"kind": action}));
            rows.push(node(
                "List.Item",
                json!({"id": action, "title": title, "actionIds":[id, settings]}),
                vec![],
            ));
        }
        for source in array(sources, "sources")
            .iter()
            .filter(|source| source["kind"] == kind)
        {
            let name = text(source, "title");
            let origin = text(source, "source");
            if !name.to_lowercase().contains(&query_lower)
                && !origin.to_lowercase().contains(&query_lower)
            {
                continue;
            }
            let key = text(source, "id");
            let enabled = exclusions["disabled"][key] != true;
            let id = route(
                if enabled { "Disable" } else { "Enable" },
                json!({"kind":"toggle", "id": key, "enabled": !enabled}),
            );
            rows.push(node("List.Item", json!({
                "id": format!("{kind}-{key}"), "title": name, "subtitle": origin, "actionIds":[id, settings],
                "accessories":[{"text": if enabled { "Enabled" } else { "Disabled" }}]
            }), vec![]));
        }
        if !rows.is_empty() {
            sections.push(node("List.Section", json!({"title": title}), rows));
        }
    }
    if sections.is_empty() {
        sections.push(node(
            "List.EmptyView",
            json!({"title": "No matching calendars or reminder lists"}),
            vec![],
        ));
    }
    let root = node(
        "List",
        json!({"searchText": query, "filtering": false, "__hasServerSearch": true,
        "searchBarPlaceholder":"Search calendars and reminder lists"}),
        sections,
    );
    state["actions"] = Value::Object(routes);
    sdk::view("Configure Calendar List", root, actions)
}

async fn update(
    writer: Writer<Action>,
    wake: Arc<Notify>,
    prefs: Value,
    revision: Arc<Mutex<Revision>>,
) {
    let events = text(&prefs, "calendarView") != "none";
    let reminders = text(&prefs, "remindersView") != "none";
    // Display the local month immediately. EventKit permission and I/O can
    // finish later, independently of lease restoration.
    let initial = revision.lock().await;
    let _ = publish(
        &writer,
        &prefs,
        &Value::Null,
        &Value::Null,
        Some("Loading calendar…"),
    )
    .await;
    drop(initial);
    loop {
        let requested = revision.lock().await.current;
        let snapshot = native::calendar("agenda", None, events, reminders).await;
        let mut publication = revision.lock().await;
        if requested != publication.current {
            continue;
        }
        let exclusions = sdk::read_store(&writer.ctx, STORE)
            .await
            .unwrap_or(Value::Null);
        let (data, error) = match &snapshot {
            Ok(data) => (data, data["reminderError"].as_str()),
            Err(error) => (&Value::Null, Some(error.as_str())),
        };
        let rendered = publish(&writer, &prefs, data, &exclusions, error)
            .await
            .is_ok();
        if rendered {
            publication.published = publication.current;
        }
        drop(publication);
        wait(&wake, rendered, if error.is_none() { 300 } else { 60 }).await;
    }
}

fn date_of(timestamp: i64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp(timestamp, 0).map(|time| time.with_timezone(&Local))
}

fn next_day(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_add_days(Days::new(days)).unwrap_or(date)
}

fn month(menu: &mut Menu<Action>, today: NaiveDate, prefs: &Value) {
    menu.label(&today.format("%B %Y").to_string());
    let sunday = text(prefs, "weekStart") == "0";
    let weeks = flag(prefs, "showWeekNumber", true);
    let first = today.with_day(1).unwrap();
    let offset = if sunday {
        first.weekday().num_days_from_sunday()
    } else {
        first.weekday().num_days_from_monday()
    };
    let mut day = first.checked_sub_days(Days::new(offset.into())).unwrap();
    let header = if sunday {
        "Su Mo Tu We Th Fr Sa"
    } else {
        "Mo Tu We Th Fr Sa Su"
    };
    menu.label(&format!("{}{header}", if weeks { "Wk    " } else { "" }));
    loop {
        let mut cells = Vec::new();
        let week_day = if sunday { next_day(day, 1) } else { day };
        let prefix = if weeks {
            format!("{:02}    ", week_day.iso_week().week())
        } else {
            String::new()
        };
        for _ in 0..7 {
            let cell = if day.month() != today.month() {
                "      ".into()
            } else if day == today && flag(prefs, "highlightCalendar", true) {
                format!("[{:02}]", day.day())
            } else {
                format!("  {:02}  ", day.day())
            };
            cells.push(cell);
            day = next_day(day, 1);
        }
        menu.label(&format!(
            "{prefix}{}",
            cells.join(if flag(prefs, "largeCalendar", false) {
                "  "
            } else {
                " "
            })
        ));
        if day.month() != today.month() {
            break;
        }
    }
}

fn enabled(item: &Value, exclusions: &Value) -> bool {
    exclusions["disabled"][text(item, "sourceId")] != true
}

async fn publish(
    writer: &Writer<Action>,
    prefs: &Value,
    data: &Value,
    exclusions: &Value,
    error: Option<&str>,
) -> CoreResult {
    let now = Local::now();
    let today = now.date_naive();
    let format = match text(prefs, "dateFormat") {
        "MM/dd/yyyy" => "%m/%d/%Y",
        "dd/MM/yyyy" => "%d/%m/%Y",
        "yyyy/MM/dd" => "%Y/%m/%d",
        "yyyy-MM-dd" => "%Y-%m-%d",
        "dd.MM.yyyy" => "%d.%m.%Y",
        _ => "%a %b %-d",
    };
    let default_date = text(data, "localDate");
    let date = if setting(prefs, "dateFormat", "macOS") == "macOS" && !default_date.is_empty() {
        default_date.to_string()
    } else {
        today.format(format).to_string()
    };
    let style = setting(prefs, "menubarStyle", "iconOnly");
    let use_icon = style != "dateOnly";
    let mut title = if style == "iconOnly" {
        String::new()
    } else {
        date.clone()
    };
    let icon = use_icon.then(|| {
        if setting(prefs, "menubarIconStyle", "Day") == "Day" {
            format!("resources/day-icon/day-{}.png", today.day())
        } else {
            "resources/calendar-menubar-icon.png".into()
        }
    });
    let mut menu = Menu::new();
    month(&mut menu, today, prefs);
    if let Some(error) = error {
        menu.label(error);
    }
    if setting(prefs, "calendarView", "today") != "none" {
        if data.is_object() && data["eventAccess"] != "granted" {
            menu.item("Allow Calendar Access", Action::Access(true));
        }
        let mut events: Vec<_> = array(data, "events")
            .iter()
            .filter_map(|event| {
                if !enabled(event, exclusions) {
                    return None;
                }
                let start = date_of(event["start"].as_i64()?)?;
                let date = start.date_naive();
                let end = event["end"].as_i64().and_then(date_of).unwrap_or(start);
                let visible = match text(prefs, "calendarView") {
                    "upcoming" => date < next_day(today, 3) && end.date_naive() >= today,
                    "all" => true,
                    _ => {
                        date <= today
                            && end
                                > now
                                    .date_naive()
                                    .and_hms_opt(0, 0, 0)
                                    .and_then(|start| start.and_local_timezone(Local).earliest())
                                    .unwrap_or(now)
                    }
                };
                visible.then_some((start, event))
            })
            .collect();
        events.sort_by_key(|(start, _)| *start);
        let threshold = setting(prefs, "showEventsInMenubar", "0.5")
            .parse::<f64>()
            .unwrap_or(0.5);
        if let Some((start, event)) = events.iter().find(|(start, event)| {
            let minutes = (*start - now).num_minutes();
            event["allDay"] != true
                && *start > now
                && (threshold < 0.0 || (threshold > 0.0 && minutes as f64 <= threshold * 60.0))
        }) {
            let max = text(prefs, "titleTruncateLength")
                .parse::<usize>()
                .unwrap_or(60)
                .clamp(1, 120);
            let event_title = clean(text(event, "title"), max);
            if !title.is_empty() {
                title.push_str(" · ");
            }
            title.push_str(&format!(
                "{event_title} in {}m",
                (*start - now).num_minutes().max(1)
            ));
        }
        let mut previous = None;
        for (start, event) in events.into_iter().take(30) {
            if previous != Some(start.date_naive()) {
                menu.label(&start.format("%A, %b %-d").to_string());
                previous = Some(start.date_naive());
            }
            let time = if event["allDay"] == true {
                "All day".into()
            } else if let Some(end) = event["end"].as_i64().and_then(date_of) {
                format!("{}–{}", start.format("%H:%M"), end.format("%H:%M"))
            } else {
                start.format("%H:%M").to_string()
            };
            let heading = format!("{time} · {}", text(event, "title"));
            let target = event_link(event, start);
            if let Some(url) = web_url(text(event, "url")) {
                let mut entry = Menu::new();
                entry.item("Open Link", Action::Open(url));
                entry.item("Open in Calendar", Action::Open(target));
                menu.submenu(&heading, entry);
            } else {
                menu.item(&heading, Action::Open(target));
            }
            // Limit the event budget even when each row has a submenu and spans many days.
            if menu.items.len() >= 25 {
                break;
            }
        }
    }
    if setting(prefs, "remindersView", "today") != "none" {
        if data.is_object() && data["reminderAccess"] != "granted" {
            menu.item("Allow Reminders Access", Action::Access(false));
        }
        reminders(&mut menu, data, exclusions, prefs, today);
    }
    let app_prefix = match setting(prefs, "menubarItemIconStyle", "Raycast") {
        "None" => ("", ""),
        "Native" => ("🗓 ", "☑ "),
        _ => ("▦ ", "✓ "),
    };
    if flag(prefs, "showCalendar", true) {
        menu.item(
            &format!("{}Open Calendar", app_prefix.0),
            Action::Open(CALENDAR_APP.into()),
        );
    }
    if flag(prefs, "showReminders", true) {
        menu.item(
            &format!("{}Open Reminders", app_prefix.1),
            Action::Open(REMINDERS_APP.into()),
        );
    }
    if flag(prefs, "showSettings", true) {
        menu.command("Calendar List", "index2");
        menu.item("Settings…", Action::Settings);
    }
    menu.item("Refresh Calendar", Action::Refresh);
    menu.item("Remove Menubar Calendar", Action::Remove);
    writer.show(title, date, icon.as_deref(), menu).await
}

fn event_link(event: &Value, start: DateTime<Local>) -> String {
    let id = text(event, "id");
    if id.is_empty() {
        return CALENDAR_APP.into();
    }
    let instance = if event["recurring"] == true {
        let stamp = "%Y%m%dT%H%M%SZ";
        let date = if event["allDay"] == true {
            start.format(stamp).to_string()
        } else {
            start.with_timezone(&Utc).format(stamp).to_string()
        };
        format!("/{date}")
    } else {
        String::new()
    };
    format!(
        "ical://ekevent{instance}/{}?method=show&options=more",
        sdk::encode_component(id)
    )
}

fn reminders(
    menu: &mut Menu<Action>,
    data: &Value,
    exclusions: &Value,
    prefs: &Value,
    today: NaiveDate,
) {
    let mode = setting(prefs, "remindersView", "today");
    let mut reminders: Vec<_> = array(data, "reminders")
        .iter()
        .filter(|item| enabled(item, exclusions))
        .collect();
    reminders.sort_by_key(|item| item["due"].as_i64().unwrap_or(i64::MAX));
    let mut previous = None;
    let mut count = 0;
    for item in reminders {
        let due = item["due"]
            .as_i64()
            .and_then(date_of)
            .map(|d| d.date_naive());
        let section = match due {
            Some(day) if day < today => "Past Due",
            Some(day) if day == today => "Today",
            Some(_) if mode == "today" => continue,
            Some(day) if day == next_day(today, 1) => "Tomorrow",
            Some(_) => "Upcoming",
            None if mode == "all" => "No Due Date",
            None => continue,
        };
        if previous != Some(section) {
            menu.label(&format!("Reminders · {section}"));
            previous = Some(section);
        }
        let title = text(item, "title");
        let id = text(item, "id");
        let time = due
            .map(|d| format!(" · {}", d.format("%b %-d")))
            .unwrap_or_default();
        let priority = match item["priority"].as_i64() {
            Some(1..=4) => "! ",
            Some(5) => "!! ",
            Some(6..=9) => "· ",
            _ => "",
        };
        let mut entry = Menu::new();
        let source = text(item, "sourceId");
        if item["writable"] == true && !id.is_empty() && !source.is_empty() {
            let reminder = ReminderTarget {
                id: id.into(),
                source: source.into(),
                title: title.into(),
                modified_at: text(item, "modifiedAt").into(),
            };
            entry.item("Mark Complete", Action::Complete(reminder.clone()));
            entry.item("Delete Reminder…", Action::Delete(reminder));
        }
        let target = if id.is_empty() {
            REMINDERS_APP.into()
        } else {
            format!(
                "x-apple-reminderkit://REMCDReminder/{}",
                sdk::encode_component(id)
            )
        };
        entry.item("Open in Reminders", Action::Open(target));
        menu.submenu(&format!("{priority}{title}{time}"), entry);
        count += 1;
        if count == 12 {
            break;
        }
    }
}

fn web_url(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.to_string())
}
