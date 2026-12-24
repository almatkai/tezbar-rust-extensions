//! Habitify: today's habits, what is due now, habits by area and statistics.
//!
//! Every answer is kept in a store. When the service cannot be reached the last one is shown
//! and marked as cached.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time::{self, Zone},
};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.habitify.me/v2";
const STORE: &str = "cache";
const PAGE: usize = 100;
const STATUSES: [(&str, &str, &str, &str); 4] = [
    ("inprogress", "In Progress", "circle", "PrimaryText"),
    ("failed", "Failed", "\u{2715}", "red"),
    ("skipped", "Skipped", "arrow-right", "yellow"),
    ("completed", "Completed", "check", "green"),
];

struct Habitify {
    key: String,
    colors: String,
    command: String,
}

fn status(row: &Value) -> (&'static str, &'static str, &'static str, &'static str) {
    STATUSES.into_iter().find(|(name, ..)| *name == text(row, "status")).unwrap_or(STATUSES[0])
}

/// Minutes since midnight of `HH:MM` or `HH:MM:SS`.
fn minutes(clock: &str) -> u32 {
    let mut parts = clock.split(':').map(|part| part.trim().parse::<u32>().unwrap_or_default().min(60));
    parts.next().unwrap_or_default() * 60 + parts.next().unwrap_or_default()
}

/// Whether a part of the day, which may run past midnight, contains `now`.
fn contains(period: &Value, now: u32) -> bool {
    let (start, end) = (minutes(text(period, "start")), minutes(text(period, "end")));
    match start.cmp(&end) {
        std::cmp::Ordering::Equal => true,
        std::cmp::Ordering::Less => (start..end).contains(&now),
        std::cmp::Ordering::Greater => now >= start || now < end,
    }
}

fn range(period: &Value) -> String {
    let clock = |key: &str| minutes(text(period, key));
    let (start, end) = (clock("start"), clock("end"));
    format!("{:02}:{:02}\u{2013}{:02}:{:02}", start / 60, start % 60, end / 60, end % 60)
}

fn number(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    format!("{rounded}")
}

fn amount(value: &Value, unit: &str) -> String {
    format!("{} {}", number(value.as_f64().unwrap_or_default()), unit.trim()).trim().to_owned()
}

fn periods(habit: &Value) -> Vec<Value> {
    let mut periods: Vec<Value> = array(&habit["timeOfDays"])
        .iter()
        .map(|p| json!({"id": id(&p["id"]), "name": kit::short(text(p, "name")), "start": text(p, "startTime"), "end": text(p, "endTime")}))
        .collect();
    periods.sort_by_cached_key(|p| (minutes(text(p, "start")), text(p, "name").to_owned()));
    periods
}

/// Joins the journal of a day with what is known about each habit.
fn merge(journal: &[Value], habits: &[Value], now: NaiveDateTime) -> Vec<Value> {
    let now = now.hour() * 60 + now.minute();
    let mut every: Vec<Value> = habits.iter().flat_map(periods).collect();
    every.sort_by_cached_key(|p| (minutes(text(p, "start")), text(p, "name").to_owned()));
    let current = every.into_iter().find(|p| contains(p, now)).unwrap_or_default();
    journal
        .iter()
        .map(|entry| {
            let key = id(&entry["id"]);
            let habit = habits.iter().find(|h| id(&h["id"]) == key).unwrap_or(&Value::Null);
            let periods = periods(habit);
            let goal = |rhythm: Option<&str>| array(&habit["goals"]).iter().find(|g| g["isActive"] == true && rhythm.is_none_or(|r| g["periodicity"] == r));
            let progress = &entry["progress"];
            let rhythm = progress["periodicity"].as_str();
            let unit = [text(progress, "unit"), goal(rhythm).map_or("", |g| text(g, "unit")), text(habit, "customUnitName")];
            let unit = unit.into_iter().map(str::trim).find(|u| !u.is_empty()).unwrap_or_default();
            let areas: Vec<Value> = array(&habit["areas"]).iter().map(|a| json!({"id": id(&a["id"]), "name": kit::short(text(a, "name")), "color": kit::hex(&a["colorHex"])})).collect();
            json!({
                "id": key,
                "name": kit::short(text(entry, "name")),
                "status": status(entry).0,
                "color": kit::hex(&habit["colorHex"]).or(kit::hex(&entry["colorHex"])),
                "streak": entry["currentStreak"]["length"].as_u64(),
                "progress": progress.is_object().then(|| json!({"current": progress["current"], "target": progress["target"], "unit": unit})),
                "rhythm": rhythm.or_else(|| goal(None).and_then(|g| g["periodicity"].as_str())).unwrap_or("daily"),
                "areas": areas,
                "now": periods.iter().any(|p| p["id"] == current["id"]).then(|| current.clone()),
                "periods": periods,
            })
        })
        .collect()
}

/// Habits under headings: the current part of the day first, then the others in order, then
/// those for any time, for the week and for the month.
fn groups<'a>(rows: &[&'a Value]) -> Vec<(String, Vec<&'a Value>)> {
    let mut groups: BTreeMap<(u8, u32, String), Vec<&Value>> = BTreeMap::new();
    for row in rows {
        let key = match text(row, "rhythm") {
            "weekly" => (3, 0, "This Week".to_owned()),
            "monthly" | "yearly" => (4, 0, "This Month".to_owned()),
            _ => {
                let period = if row["now"].is_object() { &row["now"] } else { &row["periods"][0] };
                if period.is_object() {
                    let title = format!("{} \u{00B7} {}", text(period, "name"), range(period));
                    (u8::from(row["now"].is_null()), minutes(text(period, "start")), title)
                } else {
                    (2, 0, "Any Time".to_owned())
                }
            }
        };
        groups.entry(key).or_default().push(row);
    }
    let order = |row: &Value| STATUSES.iter().position(|(name, ..)| *name == text(row, "status"));
    groups
        .into_iter()
        .map(|((_, _, title), mut rows)| {
            rows.sort_by_cached_key(|r| (order(r), text(r, "name").to_lowercase()));
            (title, rows)
        })
        .collect()
}

fn passes(row: &Value, filter: &str) -> bool {
    let has = |list: &str, key: &str| array(&row[list]).iter().any(|v| v["id"] == key);
    match filter.split_once(':') {
        Some(("area", key)) => has("areas", key),
        Some((_, "due-now")) => row["now"].is_object(),
        Some((_, "anytime")) => array(&row["periods"]).is_empty(),
        Some((_, "all")) | None => true,
        Some((_, key)) => has("periods", key),
    }
}

fn count(rows: &[Value]) -> Value {
    let mut counts = json!({"total": rows.len()});
    for (name, ..) in STATUSES {
        counts[name] = json!(rows.iter().filter(|r| r["status"] == name).count());
    }
    counts
}

fn percent(counts: &Value) -> String {
    let (done, total) = (counts["completed"].as_u64().unwrap_or_default(), counts["total"].as_u64().unwrap_or_default());
    format!("{}% completed", (done * 100 + total / 2).checked_div(total).unwrap_or_default())
}

/// The other days of this week (from Monday) and of this month, up to yesterday.
fn past_days(today: NaiveDate) -> (Vec<NaiveDate>, Vec<NaiveDate>) {
    let since = |first: NaiveDate| first.iter_days().take_while(|day| *day < today).collect();
    let monday = time::plus(today, -i64::from(today.weekday().num_days_from_monday()));
    (since(monday), since(today.with_day(1).unwrap_or(today)))
}

/// How many of the habits in each group (`areas` or `periods`) are completed.
fn tally(rows: &[Value], list: &str, none: &str) -> Vec<(String, usize, usize)> {
    let mut found: BTreeMap<String, (String, usize, usize)> = BTreeMap::new();
    for row in rows {
        let done = usize::from(row["status"] == "completed");
        let mut names: Vec<(String, String)> = kit::pairs(&row[list], "name");
        if names.is_empty() {
            names.push((String::new(), none.to_owned()));
        }
        for (key, name) in names {
            let entry = found.entry(key).or_insert((name, 0, 0));
            entry.1 += done;
            entry.2 += 1;
        }
    }
    let mut found: Vec<_> = found.into_values().collect();
    found.sort_by_cached_key(|(name, _, all)| (std::cmp::Reverse(*all), name.to_lowercase()));
    found
}

fn cached_title(screen: &Value, title: &str) -> String {
    match screen["cached"].as_str() {
        Some(at) => format!("{title} (cached {})", time::ago(at)),
        None => title.to_owned(),
    }
}

impl Habitify {
    fn owner(&self) -> String {
        Sha256::digest(self.key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    fn today() -> NaiveDate {
        Utc::now().date_naive()
    }

    async fn call(key: String, method: Method, path: String, body: Option<Value>) -> Result<Value, Fault> {
        let request = || web::Request::new(method.clone(), format!("{API}/{path}")).header("X-API-Key", key.as_str()).header("Accept", "application/json");
        let reply = match body {
            None if method == Method::GET => kit::read(request).await?,
            body => kit::write(request().body(body.map_or(web::Body::Empty, web::Body::Json))).await?,
        };
        kit::answer(reply, &[&key])
    }

    async fn get(&self, path: String) -> Result<Value, Fault> {
        Self::call(self.key.clone(), Method::GET, path, None).await
    }

    async fn post(&self, path: String, body: Value) -> Result<(), Fault> {
        Self::call(self.key.clone(), Method::POST, path, Some(body)).await.map(drop)
    }

    /// Everything kept for this key.
    async fn cache(&self, ctx: &ExtensionContext) -> Value {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if store["owner"] == self.owner() { store } else { json!({}) }
    }

    async fn keep(&self, ctx: &ExtensionContext, entries: Vec<(String, Value)>) -> Result<(), String> {
        let owner = self.owner();
        let oldest = time::plus(Self::today(), -45).to_string();
        sdk::update_store(ctx, STORE, move |store| {
            if store["owner"] != owner {
                *store = json!({"owner": owner});
            }
            for (key, data) in entries {
                store[key] = json!({"at": time::iso(Utc::now()), "data": data});
            }
            if let Some(entries) = store.as_object_mut() {
                entries.retain(|key, _| key.strip_prefix("journal:").is_none_or(|day| *day >= *oldest));
            }
            Ok(())
        })
        .await
        .map(drop)
    }

    /// The fresh answer, or the kept one if the service cannot be used right now.
    async fn or_cached(&self, ctx: &ExtensionContext, screen: &mut Value, key: &str, fresh: Result<Value, Fault>) -> Result<Value, Fault> {
        match fresh {
            Ok(data) => {
                self.keep(ctx, vec![(key.to_owned(), data.clone())]).await?;
                Ok(data)
            }
            Err(fault) if [401, 403].contains(&fault.status) => Err(fault),
            Err(fault) => {
                let kept = self.cache(ctx).await[key].clone();
                if kept.is_null() {
                    return Err(fault);
                }
                if screen["cached"].as_str().is_none_or(|at| at > text(&kept, "at")) {
                    screen["cached"] = kept["at"].clone();
                }
                Ok(kept["data"].clone())
            }
        }
    }

    async fn journal(key: String, day: NaiveDate) -> Result<Value, Fault> {
        let body = Self::call(key, Method::GET, format!("habits/journal?date={day}"), None).await?;
        Ok(json!(kit::listed(&body, "/data")?))
    }

    async fn habits(&self) -> Result<Value, Fault> {
        let mut all = vec![];
        for _ in 0..50 {
            let body = self.get(format!("habits?archived=false&limit={PAGE}&offset={}", all.len())).await?;
            let rows = kit::listed(&body, "/data")?;
            let last = rows.is_empty();
            all.extend(rows);
            if last || body["pagination"]["total"].as_u64().is_none_or(|total| all.len() as u64 >= total) {
                break;
            }
        }
        Ok(json!(all))
    }

    async fn day(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(Vec<Value>, Value), Fault> {
        let today = Self::today();
        let (journal, habits) = tokio::join!(Self::journal(self.key.clone(), today), self.habits());
        let journal = self.or_cached(ctx, screen, &format!("journal:{today}"), journal).await?;
        let habits = self.or_cached(ctx, screen, "habits", habits).await?;
        Ok((merge(array(&journal), array(&habits), Zone::System.now()), habits))
    }

    async fn statistics(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (rows, habits) = self.day(ctx, screen).await?;
        let today = Self::today();
        let (week, month) = past_days(today);
        let mut days: Vec<NaiveDate> = week.iter().chain(&month).copied().collect();
        days.sort();
        days.dedup();
        let cache = self.cache(ctx).await;
        // A kept day is final if it was fetched after the day had ended everywhere.
        let settled = |day: &NaiveDate| {
            let kept = &cache[format!("journal:{day}")];
            let end = time::plus(*day, 2).to_string();
            (text(kept, "at") >= end.as_str()).then(|| kept["data"].clone())
        };
        let missing: Vec<NaiveDate> = days.iter().copied().filter(|day| settled(day).is_none()).collect();
        let answers = kit::all(missing.iter().map(|day| Self::journal(self.key.clone(), *day)).collect()).await;
        let mut fresh: BTreeMap<NaiveDate, Value> = BTreeMap::new();
        let mut failed = 0;
        for (day, answer) in missing.iter().zip(answers) {
            match answer {
                Ok(journal) => drop(fresh.insert(*day, journal)),
                Err(_) => failed += 1,
            }
        }
        self.keep(ctx, fresh.iter().map(|(day, data)| (format!("journal:{day}"), data.clone())).collect()).await?;
        let sum = |days: &[NaiveDate]| {
            let mut all = rows.clone();
            for day in days {
                if let Some(journal) = fresh.get(day).cloned().or_else(|| settled(day)) {
                    all.extend(merge(array(&journal), array(&habits), Zone::System.now()));
                }
            }
            count(&all)
        };
        screen["week"] = sum(&week);
        screen["month"] = sum(&month);
        screen["failed"] = json!(failed);
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn tint(&self, row: &Value) -> String {
        let area = || array(&row["areas"]).iter().find_map(|a| kit::hex(&a["color"]));
        let color = match self.colors.as_str() {
            "off" => Some("SecondaryText"),
            "habit" => kit::hex(&row["color"]),
            "area" => area().or(kit::hex(&row["color"])),
            _ => Some(status(row).3),
        };
        color.unwrap_or("SecondaryText").to_owned()
    }

    fn icon(kind: (&str, &str, &str, &str), tint: &str) -> Value {
        if kind.0 == "failed" { json!({"source": kind.2, "tintColor": tint}) } else { kit::icon(kind.2, tint) }
    }

    fn row(&self, view: &mut View, row: &Value, update: &str, area: bool) -> Value {
        let key = text(row, "id");
        let kind = status(row);
        let progress = &row["progress"];
        let logged = progress["current"].as_f64().unwrap_or_default();
        let mut actions = vec![match kind.0 {
            "completed" => view.action("Undo Today", "undo", json!(key)),
            _ => view.action("Mark Completed", "complete", json!(key)),
        }];
        if progress.is_object() {
            actions.push(view.action("Log Amount", "push", json!({"kind": "log", "item": row})));
            kit::key(view, "l");
        }
        if kind.0 == "inprogress" {
            actions.push(view.action("Skip Today", "skip", json!(key)));
        }
        if logged > 0.0 {
            actions.push(view.action("Remove Last Log", "remove", json!(key)));
        }
        actions.push(view.action("Show Statistics", "push", json!({"kind": "habit", "item": row})));
        actions.push(update.to_owned());
        actions.push(kit::copy(view, "Copy Habit ID", key, "Copied the ID"));
        let subtitle = if progress.is_object() {
            format!("{}/{}", number(logged), amount(&progress["target"], text(progress, "unit")))
        } else {
            kind.1.to_owned()
        };
        let mut accessories = vec![kit::tag(kind.1, kind.3)];
        if let Some(days) = row["streak"].as_u64() {
            accessories.push(kit::note(format!("\u{26A1}{days}d")));
        }
        if area && row["now"].is_object() {
            accessories.push(kit::note(text(&row["now"], "name")));
        }
        Row { id: key, title: text(row, "name"), subtitle: &subtitle, icon: Self::icon(kind, &self.tint(row)), accessories, actions, ..Row::default() }.build()
    }

    fn habit_list(&self, screen: &Value, view: &mut View) -> Page {
        let all = array(&screen["rows"]);
        let filter = match text(screen, "kind") {
            "today" => text(screen, "filter").to_owned(),
            "area" => format!("area:{}", text(screen, "area")),
            _ => String::new(),
        };
        let shown: Vec<&Value> = all
            .iter()
            .filter(|row| match text(screen, "kind") {
                // Weekly and monthly habits can be done at any part of the day.
                "now" => row["now"].is_object() || row["rhythm"] != "daily",
                _ => passes(row, &filter),
            })
            .collect();
        let update = refresh(view);
        let area = screen["kind"] == "area";
        let mut sections = vec![];
        for (title, rows) in groups(&shown) {
            let rows = rows.into_iter().take(kit::ROWS).map(|row| self.row(view, row, &update, area)).collect();
            sections.push(ui::section(&title, rows));
        }
        let mut props = json!({"searchBarPlaceholder": "Search habits"});
        let (title, empty, message) = match text(screen, "kind") {
            "now" => ("Current Time of Day", "Nothing Due Now", "No habit is planned for this part of the day."),
            "area" => (text(screen, "name"), "No Habits", "This area has no active habits today."),
            _ if all.is_empty() => ("Today's Habits", "No Habits", "Habitify has no habits for today."),
            _ => ("Today's Habits", "No Habits Here", "Choose another filter or show all habits."),
        };
        let mut actions = vec![update];
        if screen["kind"] == "today" {
            let mut periods: BTreeMap<(u32, String), String> = BTreeMap::new();
            let mut areas: BTreeMap<String, String> = BTreeMap::new();
            for row in all {
                for period in array(&row["periods"]) {
                    periods.insert((minutes(text(period, "start")), text(period, "name").to_owned()), text(period, "id").to_owned());
                }
                for area in array(&row["areas"]) {
                    areas.insert(text(area, "name").to_owned(), text(area, "id").to_owned());
                }
            }
            let mut options = vec![("tod:due-now".to_owned(), "Due Now".to_owned()), ("tod:all".into(), "All Habits".into())];
            options.extend(periods.into_iter().map(|((_, name), key)| (format!("tod:{key}"), name)));
            options.push(("tod:anytime".into(), "Any Time".into()));
            options.extend(areas.into_iter().map(|(name, key)| (format!("area:{key}"), format!("Area: {name}"))));
            let options: Vec<(&str, &str)> = options.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            props["searchBarAccessory"] = kit::choice(view, "Filter", "filter", &filter, false, &options);
            if !all.is_empty() && shown.is_empty() {
                actions.insert(0, view.action("Show All Habits", "show-all", Value::Null));
            }
        }
        Page::new(cached_title(screen, title), kit::list(kit::rows_or(sections, empty, message, &actions), props))
    }

    fn stats_list(screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        let today = count(rows);
        let show = |counts: &Value, name: &str| counts[name].as_u64().unwrap_or_default();
        let summary = format!(
            "Today: {} of {} completed, {} in progress, {} skipped, {} failed.",
            show(&today, "completed"), show(&today, "total"), show(&today, "inprogress"), show(&today, "skipped"), show(&today, "failed")
        );
        let actions = vec![refresh(view), kit::copy(view, "Copy Summary", &summary, "Copied the summary"), view.action("Open Settings", "settings", Value::Null)];
        let title = cached_title(screen, "Today's Statistics");
        if rows.is_empty() {
            let empty = kit::rows_or(vec![], "No Habits", "Habitify has no habits for today.", &actions);
            return Page::new(title, kit::list(empty, json!({"searchBarPlaceholder": "Search statistics"})));
        }
        let line = |key: String, name: &str, note: String| Row { id: &key, title: name, accessories: vec![kit::note(note)], actions: actions.clone(), ..Row::default() }.build();
        let mut sections = vec![];
        for (heading, counts, names) in [
            ("Today", &today, &["completed", "inprogress", "skipped", "failed"][..]),
            ("This Week", &screen["week"], &["completed", "skipped", "failed"]),
            ("This Month", &screen["month"], &["completed", "skipped", "failed"]),
        ] {
            let mut lines: Vec<Value> = names
                .iter()
                .map(|name| {
                    let kind = status(&json!({"status": name}));
                    let mut row = line(format!("{heading}-{name}"), kind.1, format!("{} of {}", show(counts, name), show(counts, "total")));
                    row["props"]["icon"] = Self::icon(kind, kind.3);
                    row
                })
                .collect();
            if let Some(failed) = screen["failed"].as_u64().filter(|n| *n > 0 && heading == "This Month") {
                lines.push(line("failed-days".into(), "Some days could not be loaded", format!("{failed} missing")));
            }
            sections.push(ui::section(&format!("{heading} \u{00B7} {}", percent(counts)), lines));
        }
        let mut streaks: Vec<&Value> = rows.iter().filter(|r| r["streak"].as_u64().is_some_and(|n| n > 0)).collect();
        streaks.sort_by_cached_key(|r| (std::cmp::Reverse(r["streak"].as_u64()), text(r, "name").to_lowercase()));
        let mut lines: Vec<Value> = streaks.iter().take(15).map(|r| line(format!("streak-{}", text(r, "id")), text(r, "name"), format!("\u{26A1}{}d", show(r, "streak")))).collect();
        if lines.is_empty() {
            lines.push(line("no-streak".into(), "No active streaks", String::new()));
        }
        sections.push(ui::section("Streaks", lines));
        for (heading, list, none) in [("By Time of Day", "periods", "Any Time"), ("By Area", "areas", "No Area")] {
            let lines = tally(rows, list, none).into_iter().enumerate();
            let lines = lines.map(|(n, (name, done, all))| line(format!("{list}-{n}"), &name, format!("{done} of {all} completed"))).collect();
            sections.push(ui::section(heading, lines));
        }
        Page::new(title, kit::list(sections, json!({"searchBarPlaceholder": "Search statistics"})))
    }

    fn habit_page(screen: &Value, view: &mut View) -> Page {
        let (habit, stats) = (&screen["habit"], &screen["stats"]);
        let name = text(&screen["item"], "name");
        let unit = [text(&stats["unit"], "symbol"), text(habit, "customUnitName")].into_iter().find(|u| !u.is_empty()).unwrap_or_default();
        let goal = array(&habit["goals"]).iter().find(|g| g["isActive"] == true);
        let goal = goal.map_or("None".to_owned(), |g| format!("{}, {}", amount(&g["value"], text(g, "unit")), text(g, "periodicity")));
        let schedule: Vec<String> = periods(habit).iter().map(|p| format!("{} {}", text(p, "name"), range(p))).collect();
        let facts = [
            ("Type", kit::title_case(text(habit, "type"))),
            ("State", if habit["isArchived"] == true { "Archived" } else { "Active" }.into()),
            ("Started", ui::clean_line(text(habit, "startDate"), 10)),
            ("Time of Day", if schedule.is_empty() { "Any time".into() } else { schedule.join(", ") }),
            ("Goal", goal),
            ("Logged by", if habit["logMethod"] == "auto" { "A connected app" } else { "Hand" }.into()),
            ("Logs", amount(&stats["totalLogs"], "")),
            ("Completed", amount(&stats["completions"], "")),
            ("Failed", amount(&stats["fails"], "")),
            ("Skipped", amount(&stats["skips"], "")),
            ("Average", amount(&stats["avg"], unit)),
        ];
        let days: Vec<String> = array(&stats["dailyProgress"])
            .iter()
            .rev()
            .take(30)
            .map(|day| {
                let sign = match status(day).0 {
                    "completed" => "\u{2705}",
                    "failed" => "\u{274C}",
                    "skipped" => "\u{23ED}\u{FE0F}",
                    _ => "\u{2B1C}",
                };
                let logged = day["totalLog"].as_f64().filter(|n| *n > 0.0).map(|_| format!(" ({})", amount(&day["totalLog"], unit)));
                format!("- {sign} {} {}{}", ui::escape_markdown(&ui::clean_line(text(day, "date"), 10)), status(day).1, ui::escape_markdown(&logged.unwrap_or_default()))
            })
            .collect();
        let days = if days.is_empty() { "No days recorded yet.".to_owned() } else { days.join("\n") };
        let markdown = format!("# {}\n\n## Last 30 Days\n\n{days}", ui::escape_markdown(name));
        let key = text(&screen["item"], "id");
        let actions = vec![
            refresh(view),
            view.action("Mark Completed", "complete", json!(key)),
            view.action("Skip Today", "skip", json!(key)),
            view.action("Undo Today", "undo", json!(key)),
        ];
        Page::new(cached_title(screen, name), kit::detail(&markdown, &facts, actions))
    }

    async fn remove_last(&self, ctx: &ExtensionContext, row: &Value) -> Result<After, Fault> {
        let (key, today) = (kit::part(text(row, "id")), Self::today().to_string());
        if !kit::confirm(ctx, "Remove the last log of today?", text(row, "name"), "Remove").await? {
            return Ok(After::Stay);
        }
        let logs = kit::listed(&self.get(format!("habits/{key}/logs?date={today}")).await?, "/data")?;
        let last = logs.iter().max_by_key(|l| l["localLastModifiedDate"].as_f64().map_or(0, |n| n as i64)).map(|l| id(&l["id"]));
        match last {
            Some(log) => drop(Self::call(self.key.clone(), Method::DELETE, format!("habits/{key}/logs/{}", kit::part(&log)), None).await?),
            None => {
                // The habit was completed without a log: take the day back and log one less.
                self.post(format!("habits/{key}/logs/undo"), json!({"targetDate": today})).await?;
                let current = row["progress"]["current"].as_f64().unwrap_or_default();
                if current > 1.0 {
                    let body = json!({"value": current - 1.0, "unitSymbol": row["progress"]["unit"], "targetDate": today});
                    self.post(format!("habits/{key}/logs"), body).await?;
                }
            }
        }
        Ok(After::Changed("Log Removed".into(), text(row, "name").into()))
    }
}

impl App for Habitify {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "current-time-of-day" => json!({"kind": "now"}),
            "areas" => json!({"kind": "areas"}),
            "today-stats" => json!({"kind": "stats"}),
            _ => json!({"kind": "today", "filter": "tod:due-now"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("API Key Needed", "Create a key in Habitify under Settings, API, and enter it in the extension settings.", None));
        }
        screen["cached"] = Value::Null;
        match text(screen, "kind") {
            "today" | "now" | "area" => {
                let rows = self.day(ctx, screen).await?.0;
                screen["rows"] = json!(rows);
            }
            "stats" => self.statistics(ctx, screen).await?,
            "areas" => {
                let fresh = self.get("areas".into()).await.and_then(|body| Ok(json!(kit::listed(&body, "/data")?)));
                screen["rows"] = self.or_cached(ctx, screen, "areas", fresh).await?;
            }
            "habit" => {
                let key = text(&screen["item"], "id").to_owned();
                let path = kit::part(&key);
                let (habit, stats) = tokio::join!(self.get(format!("habits/{path}")), self.get(format!("habits/{path}/statistics")));
                let data = |answer: Result<Value, Fault>| answer.map(|body| body["data"].clone());
                let habit = self.or_cached(ctx, screen, &format!("habit:{key}"), data(habit)).await?;
                let stats = self.or_cached(ctx, screen, &format!("stats:{key}"), data(stats)).await?;
                if !habit.is_object() || !stats.is_object() {
                    return Err("Habitify sent an answer this extension does not understand".into());
                }
                screen["habit"] = habit;
                screen["stats"] = stats;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "stats" => Self::stats_list(screen, view),
            "habit" => Self::habit_page(screen, view),
            "areas" => {
                let update = refresh(view);
                let rows = array(&screen["rows"]).iter().take(300).map(|area| {
                    let (key, name) = (id(&area["id"]), kit::short(text(area, "name")));
                    let actions = vec![
                        view.action("Show Habits", "push", json!({"kind": "area", "area": key, "name": name})),
                        update.clone(),
                        kit::copy(view, "Copy Area ID", &key, "Copied the ID"),
                    ];
                    Row { id: &key, title: &name, icon: kit::icon("house", kit::hex(&area["colorHex"]).unwrap_or("SecondaryText")), actions, ..Row::default() }.build()
                });
                let rows = rows.collect();
                let rows = kit::rows_or(rows, "No Areas", "Create areas in Habitify to sort your habits.", &[update]);
                Page::new(cached_title(screen, "Habit Areas"), kit::list(rows, json!({"searchBarPlaceholder": "Search areas"})))
            }
            "log" => {
                let progress = &screen["item"]["progress"];
                let unit = text(progress, "unit");
                let title = if unit.is_empty() { "Amount".to_owned() } else { format!("Amount ({unit})") };
                let so_far = format!("{} of {}", number(progress["current"].as_f64().unwrap_or_default()), amount(&progress["target"], unit));
                let fields = vec![field("TextField", "value", &title, screen, json!(""), json!({"placeholder": "1", "required": true})), kit::describe("So Far", &so_far)];
                Page::new(format!("Log {}", text(&screen["item"], "name")), kit::form(fields, vec![view.submit("Log Amount", "log", Value::Null)]))
            }
            _ => self.habit_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let today = Self::today().to_string();
        if verb == "show-all" {
            screen["filter"] = json!("tod:all");
            return Ok(After::Redraw);
        }
        if verb == "log" {
            let raw = kit::entry(payload, "value").replace(',', ".");
            let Some(value) = raw.parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0) else {
                return Err(kit::invalid(screen, payload, &[("value", "Enter a number above zero".into())]));
            };
            kit::typed(screen, payload);
            let row = &screen["item"];
            let unit = text(&row["progress"], "unit");
            let body = json!({"value": value, "unitSymbol": unit, "targetDate": today});
            self.post(format!("habits/{}/logs", kit::part(text(row, "id"))), body).await?;
            return Ok(After::Done("Amount Logged".into(), format!("{} for {}", amount(&json!(value), unit), text(row, "name"))));
        }
        let key = data.as_str().unwrap_or_default();
        let rows = array(&screen["rows"]).iter().chain([&screen["item"]]);
        let row = rows.into_iter().find(|r| r["id"] == key).cloned().ok_or_else(Fault::unknown)?;
        let (path, said) = match verb {
            "complete" => ("complete", "Habit Completed"),
            "skip" => ("skipped", "Habit Skipped"),
            "undo" => ("undo", "Habit Undone"),
            "remove" => return self.remove_last(ctx, &row).await,
            _ => return Err(Fault::unknown()),
        };
        self.post(format!("habits/{}/logs/{path}", kit::part(key)), json!({"targetDate": today})).await?;
        Ok(After::Changed(said.into(), text(&row, "name").into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Habitify {
        key: text(preferences, "apiKey").trim().to_owned(),
        colors: text(preferences, "rowColorMode").to_owned(),
        command: command.to_owned(),
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(raw: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2026-05-24 {raw}"), "%Y-%m-%d %H:%M").unwrap()
    }

    fn sample() -> (Value, Value) {
        let morning = json!({"id": "m", "name": "Утро", "startTime": "06:00", "endTime": "12:00"});
        let night = json!({"id": "n", "name": "Night", "startTime": "22:00", "endTime": "02:00"});
        let habits = json!([
            {"id": "1", "colorHex": "#112233", "areas": [{"id": "a", "name": "Health", "colorHex": "#00ff00"}], "timeOfDays": [morning],
             "goals": [{"isActive": true, "periodicity": "daily", "unit": "ml"}]},
            {"id": "2", "timeOfDays": [night, morning]},
            {"id": "3", "goals": [{"isActive": true, "periodicity": "weekly"}]},
        ]);
        let journal = json!([
            {"id": "1", "name": "Water", "status": "inprogress", "progress": {"current": 1.25, "target": 2, "periodicity": "daily"}, "currentStreak": {"length": 3}},
            {"id": "2", "name": "Read 😀", "status": "completed"},
            {"id": "3", "name": "Run", "status": "odd"},
            {"id": "4", "name": "New"},
        ]);
        (journal, habits)
    }

    #[test]
    fn habits_are_due_in_their_part_of_the_day() {
        let (journal, habits) = sample();
        let due = |at: &str| -> Vec<String> {
            merge(array(&journal), array(&habits), clock(at)).iter().filter(|r| passes(r, "tod:due-now")).map(|r| text(r, "id").to_owned()).collect()
        };
        assert_eq!(due("07:00"), ["1", "2"]);
        assert_eq!(due("01:59"), ["2"]);
        assert_eq!(due("23:00"), ["2"]);
        assert!(due("12:00").is_empty());
        let rows = merge(array(&journal), array(&habits), clock("07:00"));
        assert_eq!(rows[0]["progress"]["unit"], "ml");
        assert_eq!(rows[2]["status"], "inprogress");
        assert!(passes(&rows[0], "area:a") && passes(&rows[3], "tod:anytime") && !passes(&rows[3], "tod:m"));
    }

    #[test]
    fn habits_are_grouped_with_the_current_part_first() {
        let (journal, habits) = sample();
        let titles = |at: &str| -> Vec<String> {
            let rows = merge(array(&journal), array(&habits), clock(at));
            groups(&rows.iter().collect::<Vec<_>>()).into_iter().map(|(title, _)| title).collect()
        };
        assert_eq!(titles("23:00"), ["Night · 22:00–02:00", "Утро · 06:00–12:00", "Any Time", "This Week"]);
        assert_eq!(titles("07:00"), ["Утро · 06:00–12:00", "Any Time", "This Week"]);
    }

    #[test]
    fn sums() {
        let (journal, habits) = sample();
        let rows = merge(array(&journal), array(&habits), clock("07:00"));
        assert_eq!(percent(&count(&rows)), "25% completed");
        assert_eq!(percent(&count(&[])), "0% completed");
        assert_eq!(tally(&rows, "areas", "No Area"), [("No Area".to_owned(), 1, 3), ("Health".to_owned(), 0, 1)]);
        assert_eq!((number(1.25), number(2.0), amount(&json!(3), " km ")), ("1.3".into(), "2".into(), "3 km".into()));
        // Friday the 1st: the week started in the month before.
        let day = |raw: &str| NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap();
        let (week, month) = past_days(day("2026-05-01"));
        assert_eq!((week.len(), week[0], month.len()), (4, day("2026-04-27"), 0));
    }

    #[test]
    fn odd_values_do_no_harm() {
        assert_eq!(minutes("ночь"), 0);
        assert!(merge(&[json!(null), json!({"id": 5, "progress": 1})], &[json!([])], clock("07:00")).len() == 2);
    }
}
