//! AI Usage Tracker: compares a monthly allowance with the working days that have passed.
use crate::kit::{self, Panel, Place};
use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SOURCE: &str = "https://date.nager.at/";
const WEEK_MS: i64 = 7 * 86_400_000;
const COUNTRIES: &[(&str, &str)] = &[
    ("AT", "Austria"),
    ("BE", "Belgium"),
    ("CA", "Canada"),
    ("CH", "Switzerland"),
    ("DE", "Germany"),
    ("DK", "Denmark"),
    ("ES", "Spain"),
    ("FI", "Finland"),
    ("FR", "France"),
    ("GB", "United Kingdom"),
    ("IE", "Ireland"),
    ("IT", "Italy"),
    ("LU", "Luxembourg"),
    ("NL", "Netherlands"),
    ("NO", "Norway"),
    ("PL", "Poland"),
    ("PT", "Portugal"),
    ("SE", "Sweden"),
    ("US", "United States"),
];

#[derive(Clone, Debug, PartialEq)]
struct Settings {
    usage: u32,
    cost: f64,
    country: String,
}

impl Settings {
    fn read(store: &Value) -> Option<Self> {
        store.is_object().then_some(())?;
        store.get("country")?;
        let country = ui::text(store, "country");
        Some(Self {
            usage: store["usagePct"].as_u64().map_or(0, |n| n.min(100) as u32),
            cost: store["requestCost"].as_f64().filter(|c| *c > 0.0).unwrap_or(0.3),
            country: if country_name(country).is_some() { country.into() } else { "FR".into() },
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self { usage: 0, cost: 0.3, country: "FR".into() }
    }
}

fn country_name(code: &str) -> Option<&'static str> {
    COUNTRIES.iter().find(|(c, _)| *c == code).map(|(_, name)| *name)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => home(ctx, state, false).await,
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            let known = sdk::read_store(ctx, "settings").await.ok().and_then(|s| Settings::read(&s));
            match verb.as_str() {
                "edit" => Ok(form(state, &known.unwrap_or_default(), &data, "")),
                "save" => save(ctx, payload, state, known, &data).await,
                "refresh" => home(ctx, state, true).await,
                _ => home(ctx, state, false).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn whole_percent(text: &str) -> Option<u32> {
    let text = text.trim().trim_end_matches('%').trim_end();
    text.parse().ok().filter(|n| *n <= 100)
}

/// Accepts a decimal comma too.
fn price(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('%').trim_end().replace(',', ".");
    text.parse::<f64>().ok().filter(|c| c.is_finite() && *c > 0.0 && *c <= 100.0)
}

/// `scope` is `first`, `all` or `usage`.
fn form(state: &mut Value, settings: &Settings, scope: &Value, error: &str) -> Value {
    let scope = scope.as_str().unwrap_or("all");
    let mut view = View::default();
    let save = view.send("Save", "save", scope);
    let mut props = json!({"actionIds": [save]});
    if scope != "first" {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    }
    let mut usage = json!({
        "id": "usagePct", "title": "Used So Far (%)", "placeholder": "0 to 100",
        "defaultValue": settings.usage.to_string(), "info": "The share of this month's premium requests that is gone",
    });
    let mut cost = json!({
        "id": "requestCost", "title": "One Request Costs (%)", "placeholder": "0.3",
        "defaultValue": kit::trimmed(settings.cost, 4), "info": "How much of the month one premium request takes",
    });
    match error {
        "usage" => usage["error"] = json!("Enter a whole number from 0 to 100"),
        "cost" => cost["error"] = json!("Enter a number above 0, for example 0.3"),
        _ => {}
    }
    let mut fields = vec![ui::node("Form.TextField", usage, vec![])];
    if scope != "usage" {
        let intro = "Your provider shows how much of the monthly allowance is used. Copy that number here from time to time.";
        fields.insert(0, ui::node("Form.Description", json!({"text": intro}), vec![]));
        fields.push(ui::node("Form.TextField", cost, vec![]));
        let countries: Vec<_> = COUNTRIES.iter().map(|(code, name)| ((*code).to_owned(), format!("{name} ({code})"))).collect();
        fields.push(kit::choice("country", "Country of Your Holidays", &settings.country, &countries));
    }
    let title = match scope {
        "first" => "Set Up the Tracker",
        "usage" => "Update Usage",
        _ => "Tracker Settings",
    };
    props["navigationTitle"] = json!(title);
    view.finish(state, title, ui::node("Form", props, fields))
}

async fn save(ctx: &ExtensionContext, payload: &Value, state: &mut Value, known: Option<Settings>, scope: &Value) -> CoreResult {
    let mut next = known.unwrap_or_default();
    let Some(usage) = whole_percent(kit::field(payload, "usagePct")) else {
        return Ok(form(state, &next, scope, "usage"));
    };
    next.usage = usage;
    if scope != "usage" {
        let Some(cost) = price(kit::field(payload, "requestCost")) else {
            return Ok(form(state, &next, scope, "cost"));
        };
        next.cost = cost;
        let country = kit::field(payload, "country");
        if country_name(country).is_some() {
            next.country = country.to_owned();
        }
    }
    sdk::update_store(ctx, "settings", move |store| {
        *store = json!({"usagePct": next.usage, "requestCost": next.cost, "country": next.country});
        Ok(())
    })
    .await
    .map_err(|_| "Your settings could not be saved")?;
    Ok(kit::with_notice(home(ctx, state, false).await?, "Saved", true))
}

/// The public holidays of a year. The last good list is kept for when the service is away.
async fn holidays(ctx: &ExtensionContext, year: i32, country: &str, fresh: bool) -> Result<Vec<NaiveDate>, String> {
    let key = format!("{year}-{country}");
    let saved = sdk::read_store(ctx, "holidays").await.unwrap_or_default();
    let known = (saved["key"] == key.as_str()).then(|| dates(&saved["dates"]));
    let recent = saved["at"].as_i64().is_some_and(|at| (0..WEEK_MS).contains(&(kit::now_ms() - at)));
    if let Some(known) = known.clone().filter(|_| recent && !fresh) {
        return Ok(known);
    }
    let answer = web::Request::get(format!("{SOURCE}api/v3/PublicHolidays/{year}/{country}")).json().await;
    let found = answer.and_then(|list| {
        let days: Vec<Value> = kit::list(&list).iter().map(|h| h["date"].clone()).collect();
        let days = dates(&json!(days));
        if days.is_empty() { Err("The holiday list was empty".into()) } else { Ok(days) }
    });
    match (found, known) {
        (Ok(days), _) => {
            let store = json!({"key": key, "at": kit::now_ms(), "dates": days.iter().map(NaiveDate::to_string).collect::<Vec<_>>()});
            let _ = sdk::update_store(ctx, "holidays", move |old| {
                *old = store;
                Ok(())
            })
            .await;
            Ok(days)
        }
        (Err(_), Some(known)) => Ok(known),
        (Err(reason), None) => Err(reason),
    }
}

fn dates(list: &Value) -> Vec<NaiveDate> {
    let days: BTreeSet<NaiveDate> = kit::list(list).iter().filter_map(|d| d.as_str()?.parse().ok()).collect();
    days.into_iter().collect()
}

#[derive(Debug, PartialEq)]
struct Month {
    elapsed: u32,
    total: u32,
}

impl Month {
    fn of(today: NaiveDate, holidays: &[NaiveDate]) -> Self {
        let mut month = Self { elapsed: 0, total: 0 };
        let mut day = today.with_day(1);
        while let Some(date) = day.filter(|d| d.month() == today.month()) {
            if !matches!(date.weekday(), Weekday::Sat | Weekday::Sun) && !holidays.contains(&date) {
                month.total += 1;
                month.elapsed += u32::from(date <= today);
            }
            day = date.checked_add_days(Days::new(1));
        }
        month
    }

    fn share(&self) -> f64 {
        if self.total == 0 { 0.0 } else { f64::from(self.elapsed) * 100.0 / f64::from(self.total) }
    }

    fn percent(&self) -> i64 {
        self.share().round() as i64
    }
}

#[derive(Debug, PartialEq)]
struct Standing {
    /// Points above (more used) or below the share of the month that has passed.
    delta: i64,
    /// Requests until the usage meets today's line.
    today: i64,
    /// Percent per remaining working day.
    daily: Option<f64>,
    days_left: u32,
}

fn standing(settings: &Settings, month: &Month) -> Standing {
    let days_left = month.total - month.elapsed;
    let usage = f64::from(settings.usage);
    // A hair is added because, for example, 0.3 has no exact binary form.
    let today = ((month.share() - usage) / settings.cost + 1e-9).floor().max(0.0) as i64;
    Standing {
        delta: i64::from(settings.usage) - month.percent(),
        today,
        daily: (days_left > 0).then(|| (100.0 - usage) / f64::from(days_left)),
        days_left,
    }
}

fn bar(percent: i64) -> String {
    let filled = (percent.clamp(0, 100) as usize * 40 + 50) / 100;
    format!("`{}{}` {percent}%", "█".repeat(filled), "░".repeat(40 - filled))
}

fn plural(count: i64, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn report(settings: &Settings, month: &Month, now: &Standing) -> (String, String, &'static str) {
    let daily = match now.daily {
        Some(daily) => format!("About **{}%** per working day is left for {}.", kit::trimmed(daily, 1), plural(i64::from(now.days_left), "more working day")),
        None => "This was the last working day of the month.".into(),
    };
    let (title, text, tag, color) = match now.delta {
        _ if settings.usage == 0 => ("Nothing used yet", "Choose Update Usage and enter the percentage your provider shows.".to_owned(), "Not started".to_owned(), "secondaryText"),
        delta if delta <= -1 => {
            let spare = (-delta as f64 / settings.cost).round() as i64;
            let text = format!("You have used less than the month would allow, with room for about **{}**. {daily}", plural(spare, "request"));
            ("You have room to spare", text, format!("{}% under", -delta), "green")
        }
        0 => ("You are on track", format!("Your usage matches the month. {daily}"), "On track".to_owned(), "yellow"),
        delta => ("You are using it up early", format!("Your usage is ahead of the month. {daily}"), format!("{delta}% over"), "red"),
    };
    let mut lines = vec![format!("# {title}"), text];
    lines.push(format!("**Month**, day {} of {}\n\n{}", month.elapsed, month.total, bar(month.percent())));
    if settings.usage > 0 {
        lines.push(format!("**Your usage**\n\n{}", bar(i64::from(settings.usage))));
    }
    (lines.join("\n\n"), tag, color)
}

async fn home(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let stored = sdk::read_store(ctx, "settings").await.unwrap_or_default();
    let Some(settings) = Settings::read(&stored) else {
        return Ok(form(state, &Settings::default(), &json!("first"), ""));
    };
    let today = chrono::Local::now().date_naive();
    let holidays = holidays(ctx, today.year(), &settings.country, fresh).await;
    let month = Month::of(today, holidays.as_deref().unwrap_or_default());
    let now = standing(&settings, &month);
    let (mut markdown, tag, color) = report(&settings, &month, &now);
    let label = match &holidays {
        Ok(days) => {
            let count = days.iter().filter(|d| d.month() == today.month()).count();
            format!("{} in {}", plural(count as i64, "public holiday"), today.format("%B %Y"))
        }
        Err(reason) => {
            markdown.push_str(&format!("\n\n---\n\n*Holidays are not counted: {}*", ui::escape_markdown(reason)));
            "Not counted, weekdays only".to_owned()
        }
    };
    let mut view = View::default();
    let actions = vec![
        view.act("Update Usage", "edit", "usage"),
        view.act("Settings", "edit", "all"),
        view.act("Refresh", "refresh", Value::Null),
        view.act("Open Holiday Source", "open", SOURCE),
    ];
    let place = Place::Detail;
    let mut lines = vec![
        place.label("Month Done", &format!("{}%", month.percent())),
        place.label("Working Day", &format!("{} of {}", month.elapsed, month.total)),
        place.separator(),
        place.label("Used", &format!("{}%", settings.usage)),
        place.tags("Compared With the Month", &[(tag, color)]),
    ];
    if settings.usage > 0 {
        lines.push(place.label("Requests Left Today", &format!("about {}", now.today)));
    }
    lines.push(place.separator());
    lines.push(place.label("Country", country_name(&settings.country).unwrap_or_default()));
    lines.push(place.label("Holidays", &label));
    lines.push(place.link("Holiday Source", "date.nager.at", SOURCE));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = place.metadata(lines);
    Ok(view.finish(state, "AI Usage Tracker", root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn settings(usage: u32) -> Settings {
        Settings { usage, ..Settings::default() }
    }

    #[test]
    fn working_days_skip_weekends_and_holidays() {
        // May 2026: 21 weekdays, of which the 1st, 8th, 14th and 25th are holidays in France.
        let holidays = dates(&json!(["2026-05-01", "2026-05-08", "2026-05-14", "2026-05-25", "2026-12-25", "junk", 4]));
        assert_eq!(holidays.len(), 5);
        assert_eq!(Month::of(day("2026-05-15"), &holidays), Month { elapsed: 8, total: 17 });
        assert_eq!(Month::of(day("2026-05-31"), &[]), Month { elapsed: 21, total: 21 });
        assert_eq!(Month::of(day("2026-02-01"), &[]), Month { elapsed: 0, total: 20 });
        assert_eq!(Month::of(day("2024-02-29"), &[]), Month { elapsed: 21, total: 21 });
    }

    #[test]
    fn the_standing_follows_the_month() {
        let month = Month { elapsed: 10, total: 20 };
        let under = standing(&settings(20), &month);
        assert_eq!((under.delta, under.today, under.days_left), (-30, 100, 10));
        assert_eq!(under.daily, Some(8.0));
        let over = standing(&settings(80), &month);
        assert_eq!((over.delta, over.today, over.daily), (30, 0, Some(2.0)));
        let last = standing(&settings(100), &Month { elapsed: 20, total: 20 });
        assert_eq!((last.delta, last.daily), (0, None));
        assert_eq!(standing(&settings(5), &Month { elapsed: 0, total: 0 }).delta, 5);
        let said = |usage| report(&settings(usage), &month, &standing(&settings(usage), &month));
        assert_eq!((said(20).1.as_str(), said(20).2), ("30% under", "green"));
        assert_eq!((said(50).1.as_str(), said(80).1.as_str(), said(0).1.as_str()), ("On track", "30% over", "Not started"));
        assert!(said(20).0.contains("**100 requests**"));
    }

    #[test]
    fn typed_numbers_are_checked() {
        assert_eq!((whole_percent(" 42 % "), whole_percent("101"), whole_percent("-1"), whole_percent("4.5"), whole_percent("")), (Some(42), None, None, None, None));
        assert_eq!((price("0,3"), price("0"), price("NaN"), price("inf"), price("👋")), (Some(0.3), None, None, None, None));
        assert_eq!(bar(0).matches('█').count() + bar(100).matches('░').count(), 0);
    }

    #[test]
    fn damaged_settings_fall_back() {
        assert_eq!(Settings::read(&json!({})), None);
        assert_eq!(Settings::read(&Value::Null), None);
        assert_eq!(Settings::read(&json!({"country": "XX", "requestCost": -1})), Some(Settings::default()));
    }
}
