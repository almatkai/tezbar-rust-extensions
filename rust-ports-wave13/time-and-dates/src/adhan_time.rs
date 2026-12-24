//! Adhan Time: prayer times for a city from the Aladhan API.
//!
//! The times are fetched, not calculated here. Everything is shown in the city's own time
//! zone, which the service reports with each day.
use crate::{
    clock::{self, Now},
    kit,
    tray::Menu,
};
use chrono::{DateTime, Days, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const API: &str = "https://api.aladhan.com/v1/timingsByCity";
const STORE: &str = "prayer-times";
const TITLE: &str = "Prayer Times";

struct Kind {
    name: &'static str,
    title: &'static str,
    prayer: bool,
    icon: &'static str,
}

const fn kind(name: &'static str, title: &'static str, prayer: bool, icon: &'static str) -> Kind {
    Kind { name, title, prayer, icon }
}

const KINDS: [Kind; 11] = [
    kind("Fajr", "Fajr", true, "Moon"),
    kind("Sunrise", "Sunrise", false, "Sunrise"),
    kind("Dhuhr", "Dhuhr", true, "Sun"),
    kind("Asr", "Asr", true, "Sun"),
    kind("Sunset", "Sunset", false, "Sunrise"),
    kind("Maghrib", "Maghrib", true, "Moon"),
    kind("Isha", "Isha", true, "Moon"),
    kind("Imsak", "Imsak", false, "CircleDisabled"),
    kind("Midnight", "Midnight", false, "Clock"),
    kind("Firstthird", "First Third", false, "Clock"),
    kind("Lastthird", "Last Third", false, "Clock"),
];

/// The settings, checked.
struct Place {
    city: String,
    country: String,
    method: String,
    school: u8,
    twelve_hours: bool,
    icon_only: bool,
}

fn place(preferences: &Value) -> Option<Place> {
    let line = |key: &str| ui::clean_line(ui::text(preferences, key), 200);
    let (city, country) = (line("city"), line("country"));
    if city.is_empty() || country.is_empty() {
        return None;
    }
    let method = Some(line("calculation_methods")).filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()));
    // The default differs per platform and arrives as such until the setting is changed.
    let icon_only = &preferences["menu_bar_icon_only"];
    let here = if cfg!(windows) { "Windows" } else { "macOS" };
    Some(Place {
        city,
        country,
        method: method.unwrap_or_else(|| "4".into()),
        school: u8::from(preferences["hanfi"] == true),
        twelve_hours: preferences["twelve_hours_system"] == true,
        icon_only: *icon_only == true || icon_only[here] == true,
    })
}

impl Place {
    fn key(&self, date: NaiveDate) -> String {
        format!("{}|{}|{}|{}|{date}", self.city.to_lowercase(), self.country.to_lowercase(), self.method, self.school)
    }

    async fn fetch(&self, date: NaiveDate) -> Result<Value, String> {
        let url = format!(
            "{API}/{}?city={}&country={}&method={}&school={}",
            date.format("%d-%m-%Y"),
            sdk::encode_component(&self.city),
            sdk::encode_component(&self.country),
            self.method,
            self.school,
        );
        let reply = web::Request::get(url).follow().send().await?;
        if matches!(reply.status, 400 | 404) {
            return Err(format!("Aladhan does not know {}, {}. Check both in the settings.", self.city, self.country));
        }
        let data = reply.success()?.json()?;
        let hijri = &data["data"]["date"]["hijri"];
        let hijri = [ui::text(hijri, "day"), ui::text(&hijri["month"], "en"), ui::text(hijri, "year")];
        let entry = json!({
            "date": date.to_string(),
            "timings": data["data"]["timings"],
            "zone": data["data"]["meta"]["timezone"],
            "hijri": ui::clean_line(&hijri.join(" "), 100),
        });
        Day::parse(&entry).ok_or("Aladhan sent prayer times in an unknown form")?;
        Ok(entry)
    }
}

struct Day {
    date: NaiveDate,
    zone: Tz,
    hijri: String,
    times: Vec<(usize, NaiveTime)>,
}

impl Day {
    fn parse(entry: &Value) -> Option<Self> {
        let time = |name: &str| {
            // Some answers add the zone: "05:12 (+03)".
            let text = ui::text(&entry["timings"], name).split_whitespace().next()?;
            NaiveTime::parse_from_str(text, "%H:%M").ok()
        };
        let times: Vec<_> = KINDS.iter().enumerate().filter_map(|(i, kind)| Some((i, time(kind.name)?))).collect();
        let complete = KINDS.iter().enumerate().all(|(i, kind)| !kind.prayer || times.iter().any(|(k, _)| *k == i));
        complete.then_some(Self {
            date: ui::text(entry, "date").parse().ok()?,
            zone: ui::text(entry, "zone").parse().ok()?,
            hijri: ui::text(entry, "hijri").into(),
            times,
        })
    }

    fn time(&self, name: &str) -> Option<NaiveTime> {
        self.times.iter().find(|(kind, _)| KINDS[*kind].name == name).map(|(_, time)| *time)
    }

    /// The service gives clock times only. Those before noon that are "later" than Dhuhr
    /// belong to the day before, and evening times "earlier" than Dhuhr to the day after.
    fn slots(&self) -> Vec<Slot> {
        let Some(noon) = self.time("Dhuhr") else { return vec![] };
        self.times
            .iter()
            .filter_map(|(kind, time)| {
                let morning = matches!(KINDS[*kind].name, "Imsak" | "Fajr" | "Sunrise");
                let date = match (morning, time.cmp(&noon)) {
                    (true, std::cmp::Ordering::Greater) => self.date.pred_opt()?,
                    (false, std::cmp::Ordering::Less) => self.date.succ_opt()?,
                    _ => self.date,
                };
                Some(Slot { kind: *kind, at: clock::at(self.zone, date.and_time(*time)) })
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Slot {
    kind: usize,
    at: DateTime<Tz>,
}

impl Slot {
    fn kind(&self) -> &'static Kind {
        &KINDS[self.kind]
    }
}

struct Schedule {
    /// The prayer whose time it is, or the moment that ended the last one.
    current: Slot,
    next: Slot,
    /// Each entry once, from `current` on.
    rows: Vec<Slot>,
    today: NaiveDate,
    hijri: String,
}

fn schedule(days: &[Day], utc: DateTime<Utc>) -> Option<Schedule> {
    let mut all: Vec<Slot> = vec![];
    // The moments between which the current prayer changes. Sunrise ends Fajr and Midnight
    // ends Isha; in northern summers Midnight can come before Isha and then ends nothing.
    let mut turns: Vec<Slot> = vec![];
    for day in days {
        let slots = day.slots();
        let isha = slots.iter().find(|slot| slot.kind().name == "Isha")?.at;
        turns.extend(slots.iter().filter(|slot| match slot.kind().name {
            "Sunrise" => true,
            "Midnight" => slot.at > isha,
            _ => slot.kind().prayer,
        }));
        all.extend(slots);
    }
    all.sort_by_key(|slot| slot.at);
    turns.sort_by_key(|slot| slot.at);
    let index = turns.iter().rposition(|slot| slot.at <= utc)?;
    let (current, next) = (*turns.get(index)?, *turns.get(index + 1)?);
    let mut rows = vec![current];
    for slot in all.into_iter().filter(|slot| slot.at >= current.at) {
        if !rows.iter().any(|row| row.kind == slot.kind) {
            rows.push(slot);
        }
    }
    let today = utc.with_timezone(&next.at.timezone()).date_naive();
    let hijri = days.iter().find(|day| day.date == today).map(|day| day.hijri.clone()).unwrap_or_default();
    Some(Schedule { current, next, rows, today, hijri })
}

impl Schedule {
    fn time(&self, slot: &Slot, twelve_hours: bool) -> String {
        let text = clock::show(slot.at, twelve_hours);
        match slot.at.date_naive().signed_duration_since(self.today).num_days() {
            1 => format!("{text} (tomorrow)"),
            -1 => format!("{text} (yesterday)"),
            _ => text,
        }
    }

    fn seconds_left(&self, utc: DateTime<Utc>) -> i64 {
        self.next.at.with_timezone(&Utc).signed_duration_since(utc).num_seconds()
    }

    fn sections(&self) -> [(&'static str, Vec<Slot>); 2] {
        let pick = |prayer: bool| self.rows.iter().filter(|slot| slot.kind().prayer == prayer).copied().collect();
        [("Prayers", pick(true)), ("Other Times", pick(false))]
    }
}

/// Yesterday, today and tomorrow in the city: Isha of yesterday can still be current.
async fn load(ctx: &ExtensionContext, place: &Place, now: Now, fresh: bool) -> Result<Vec<Day>, String> {
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut entries: Vec<(String, Value)> = vec![];
    let known = |date: NaiveDate| {
        let entry = &saved["days"][place.key(date)];
        (!fresh && Day::parse(entry).is_some()).then(|| entry.clone())
    };
    let get = |date: NaiveDate| {
        let known = known(date);
        async move {
            match known {
                Some(entry) => Ok(entry),
                None => place.fetch(date).await,
            }
        }
    };
    let here = now.today();
    let first = get(here).await?;
    // The city can already be on another date than this computer.
    let zone = Day::parse(&first).ok_or("Aladhan sent prayer times in an unknown form")?.zone;
    let there = now.utc.with_timezone(&zone).date_naive();
    entries.push((place.key(here), first));
    let around = |days: i64| {
        let date = if days < 0 { there.checked_sub_days(Days::new(1)) } else { there.checked_add_days(Days::new(1)) };
        date.unwrap_or(there)
    };
    let missing: Vec<NaiveDate> = [around(-1), there, around(1)].into_iter().filter(|date| *date != here).collect();
    let mut jobs = missing.iter().map(|date| get(*date));
    let (a, b, c) = tokio::join!(run(jobs.next()), run(jobs.next()), run(jobs.next()));
    for (date, entry) in missing.iter().zip([a, b, c]) {
        if let Some(entry) = entry? {
            entries.push((place.key(*date), entry));
        }
    }
    let days = entries.iter().filter_map(|(_, entry)| Day::parse(entry)).collect();
    if entries.iter().any(|(key, entry)| saved["days"][key] != *entry) {
        // Only a copy of public data, replaced as a whole so that it cannot grow.
        let _ = sdk::update_store(ctx, STORE, move |store| {
            store["days"] = Value::Object(entries.into_iter().collect());
            Ok(())
        })
        .await;
    }
    Ok(days)
}

async fn run<F: std::future::Future<Output = Result<Value, String>>>(job: Option<F>) -> Result<Option<Value>, String> {
    match job {
        Some(job) => job.await.map(Some),
        None => Ok(None),
    }
}

async fn current(ctx: &ExtensionContext, place: &Place, now: Now, fresh: bool) -> Result<Schedule, String> {
    let days = load(ctx, place, now, fresh).await?;
    schedule(&days, now.utc).ok_or_else(|| "Aladhan sent prayer times that do not fit together".into())
}

fn urgency(seconds: i64) -> &'static str {
    match seconds / 60 {
        31.. => "green",
        11..=30 => "orange",
        _ => "red",
    }
}

fn list(schedule: &Schedule, place: &Place, now: Now, state: &mut Value) -> Value {
    let mut view = View::default();
    let settings = view.action("Change Preferences", "settings", Value::Null);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let left = schedule.seconds_left(now.utc);
    let mut sections = vec![];
    for (title, slots) in schedule.sections() {
        let mut rows = vec![];
        for slot in slots {
            let kind = slot.kind();
            let time = schedule.time(&slot, place.twelve_hours);
            let copy = view.action("Copy to Clipboard", "copy", format!("{}: {time}", kind.title));
            let mut row = ui::list_item(kind.name, kind.title, &time, None, vec![copy, settings.clone(), refresh.clone()]);
            row["props"]["icon"] = json!(kind.icon);
            if slot == schedule.current && kind.prayer {
                let color = urgency(left);
                row["props"]["icon"] = json!({"source": kind.icon, "tintColor": color});
                row["props"]["keywords"] = json!(["Current"]);
                row["props"]["accessories"] = json!([
                    {"tag": {"value": format!("Time left: {}", clock::duration(left)), "color": color}},
                    {"tag": {"value": "Current"}},
                ]);
            } else if slot == schedule.next {
                row["props"]["keywords"] = json!(["Next"]);
                row["props"]["accessories"] = if schedule.current.kind().prayer {
                    json!([{"tag": {"value": "Next"}}])
                } else {
                    json!([{"text": format!("in {}", clock::duration(left))}, {"tag": {"value": "Next"}}])
                };
            }
            rows.push(row);
        }
        let title = if title == "Prayers" {
            format!("{} \u{b7} {}", ui::clean_line(&place.city, 80), schedule.hijri)
        } else {
            title.to_owned()
        };
        sections.push(ui::section(&title, rows));
    }
    let root = json!({"searchBarPlaceholder": "Search by prayer name", "actionIds": [settings, refresh]});
    view.finish(state, TITLE, ui::node("List", root, sections))
}

async fn show(ctx: &ExtensionContext, preferences: &Value, state: &mut Value, fresh: bool) -> Value {
    let now = Now::read();
    state["minute"] = json!(now.minute());
    let Some(place) = place(preferences) else {
        let text = "Enter your city and country in the extension settings.";
        return kit::problem(View::default(), state, "Choose your city", text, true);
    };
    match current(ctx, &place, now, fresh).await {
        Ok(schedule) => list(&schedule, &place, now, state),
        Err(error) => kit::problem(View::default(), state, "Prayer times could not be loaded", &error, true),
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        "extension:run-command" => Ok(show(ctx, preferences, state, false).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await
            }
            Some((verb, _)) if verb == "settings" => kit::open_settings(ctx).await,
            Some((verb, _)) if verb == "refresh" => Ok(show(ctx, preferences, state, true).await),
            _ => Ok(show(ctx, preferences, state, false).await),
        },
        "extension:refresh-session" if state["minute"] != Now::read().minute() => {
            Ok(show(ctx, preferences, state, false).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn menu(ctx: &ExtensionContext, preferences: &Value) -> Menu {
    let now = Now::read();
    let mut menu = Menu::new(TITLE);
    let result = match place(preferences) {
        Some(place) => current(ctx, &place, now, false).await.map(|schedule| (place, schedule)),
        None => Err("Enter your city and country in the settings".into()),
    };
    match result {
        Err(error) => {
            menu.label("Prayer times are not available");
            menu.label(&error);
        }
        Ok((place, schedule)) => {
            let text = |slot: &Slot| format!("{}: {}", slot.kind().title, schedule.time(slot, place.twelve_hours));
            let next = text(&schedule.next);
            let countdown = format!(
                "{} until {}",
                clock::duration(schedule.seconds_left(now.utc)),
                schedule.next.kind().title
            );
            menu.tooltip = format!("{TITLE} \u{b7} {next}");
            if !place.icon_only {
                menu.title = next;
            }
            for (title, slots) in schedule.sections() {
                menu.label(title);
                for slot in slots {
                    let line = text(&slot);
                    menu.action(&line, json!({"copy": line}));
                    if slot == schedule.current {
                        menu.action(&format!("      {countdown}"), json!({"copy": countdown}));
                    }
                }
                menu.separator();
            }
            if !schedule.hijri.is_empty() {
                menu.label(&schedule.hijri);
            }
        }
    }
    menu.separator();
    menu.command("Open Prayer Times", "adhan-search");
    menu.settings();
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    /// Times in the order Fajr, Sunrise, Dhuhr, Asr, Maghrib, Isha, Midnight.
    fn day(date: &str, zone: &str, times: &str) -> Day {
        let names = ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha", "Midnight"];
        let timings: serde_json::Map<String, Value> =
            names.iter().zip(times.split(' ')).map(|(name, time)| (name.to_string(), json!(time))).collect();
        Day::parse(&json!({"date": date.to_string(), "zone": zone, "hijri": format!("H {date}"), "timings": timings})).unwrap()
    }

    fn state_at(days: &[Day], utc: &str) -> String {
        let at = now(utc, "UTC").utc;
        let schedule = schedule(days, at).unwrap();
        format!(
            "{} -> {} {} in {}",
            schedule.current.kind().title,
            schedule.next.kind().title,
            schedule.time(&schedule.next, false),
            clock::duration(schedule.seconds_left(at)),
        )
    }

    fn almaty() -> Vec<Day> {
        ["2026-12-31", "2027-01-01", "2027-01-02"]
            .map(|date| day(date, "Asia/Almaty", "05:40 07:20 12:00 14:20 16:40 18:10 00:10"))
            .into()
    }

    #[test]
    fn the_current_prayer_follows_the_clock_over_the_year_end() {
        let days = almaty();
        // Almaty is five hours ahead of UTC.
        assert_eq!(state_at(&days, "2026-12-31T13:10:00Z"), "Isha -> Midnight 00:10 (tomorrow) in 6 h");
        assert_eq!(state_at(&days, "2026-12-31T19:05:00Z"), "Isha -> Midnight 00:10 in 5 min");
        assert_eq!(state_at(&days, "2026-12-31T19:10:00Z"), "Midnight -> Fajr 05:40 in 5 h 30 min");
        assert_eq!(state_at(&days, "2027-01-01T00:40:00Z"), "Fajr -> Sunrise 07:20 in 1 h 40 min");
        assert_eq!(state_at(&days, "2027-01-01T03:00:00Z"), "Sunrise -> Dhuhr 12:00 in 4 h");
        assert_eq!(state_at(&days, "2027-01-01T09:19:30Z"), "Dhuhr -> Asr 14:20 in less than a minute");
        assert_eq!(state_at(&days, "2027-01-01T11:39:00Z"), "Asr -> Maghrib 16:40 in 1 min");
    }

    #[test]
    fn each_entry_is_listed_once_from_the_current_one() {
        let schedule = schedule(&almaty(), now("2027-01-01T09:00:00Z", "UTC").utc).unwrap();
        let [prayers, others] = schedule.sections().map(|(_, slots)| {
            slots.iter().map(|s| format!("{} {}", s.kind().name, schedule.time(s, true))).collect::<Vec<_>>().join(", ")
        });
        assert_eq!(prayers, "Dhuhr 12:00 PM, Asr 2:20 PM, Maghrib 4:40 PM, Isha 6:10 PM, Fajr 5:40 AM (tomorrow)");
        assert_eq!(others, "Midnight 12:10 AM (tomorrow), Sunrise 7:20 AM (tomorrow)");
        assert_eq!(schedule.hijri, "H 2027-01-01");
    }

    #[test]
    fn northern_summer_nights_put_isha_after_midnight() {
        let days = ["2026-06-20", "2026-06-21", "2026-06-22"]
            .map(|date| day(date, "Europe/Oslo", "02:30 03:54 13:19 17:50 22:44 00:50 01:19"));
        // Isha of the 21st is at 00:50 on the 22nd, Oslo being two hours ahead of UTC.
        assert_eq!(state_at(&days, "2026-06-21T22:00:00Z"), "Maghrib -> Isha 00:50 in 50 min");
        assert_eq!(state_at(&days, "2026-06-21T22:55:00Z"), "Isha -> Midnight 01:19 in 24 min");
        // A midnight before Isha ends nothing.
        let days = ["2026-06-20", "2026-06-21", "2026-06-22"]
            .map(|date| day(date, "Europe/Oslo", "02:30 03:54 13:19 17:50 22:44 01:30 01:19"));
        assert_eq!(state_at(&days, "2026-06-21T23:25:00Z"), "Maghrib -> Isha 01:30 in 5 min");
        assert_eq!(state_at(&days, "2026-06-21T23:40:00Z"), "Isha -> Fajr 02:30 in 50 min");
    }

    #[test]
    fn a_clock_change_during_the_night_is_counted() {
        let days = ["2026-03-28", "2026-03-29", "2026-03-30"]
            .map(|date| day(date, "Europe/Berlin", "04:20 05:55 12:32 15:58 18:36 20:10 23:30"));
        // From 23:30 to 04:20 is 4 h 50 min on the clock, but one hour is skipped.
        assert_eq!(state_at(&days, "2026-03-28T22:30:00Z"), "Midnight -> Fajr 04:20 (tomorrow) in 3 h 50 min");
    }

    #[test]
    fn incomplete_answers_are_refused() {
        let entry = |timings: Value| json!({"date": "2026-01-01", "zone": "UTC", "timings": timings});
        let full = json!({"Fajr": "05:12 (+03)", "Dhuhr": "12:00", "Asr": "15:00", "Maghrib": "18:00", "Isha": "19:30"});
        assert_eq!(Day::parse(&entry(full.clone())).unwrap().time("Fajr"), NaiveTime::from_hms_opt(5, 12, 0));
        for (name, value) in [("Fajr", json!("25:00")), ("Isha", Value::Null), ("Asr", json!(15))] {
            let mut broken = full.clone();
            broken[name] = value;
            assert!(Day::parse(&entry(broken)).is_none(), "{name}");
        }
        assert!(Day::parse(&json!({"date": "2026-01-01", "zone": "Mars/Base", "timings": full})).is_none());
        assert!(schedule(&[], Utc::now()).is_none());
    }

    #[test]
    fn settings_are_checked() {
        assert!(place(&json!({"city": " ", "country": "X"})).is_none());
        let place = place(&json!({"city": "Алматы", "country": "KZ", "hanfi": true, "calculation_methods": "4&x=1",
            "menu_bar_icon_only": {"macOS": true, "Windows": false}}))
        .unwrap();
        assert_eq!((place.method.as_str(), place.school, place.icon_only), ("4", 1, cfg!(not(windows))));
    }
}
