//! LiteLLM: what the user's keys spent, by period and by model, and the user's budget.
use crate::{
    api::{self, Api},
    kit::{self, text, After, App, Fault, Page, Row, View},
    tray::{Menu, Source},
};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

const NAME: &str = "LiteLLM";
const PAGE: usize = 1_000;
/// Stops a server that always says there is more.
const PAGES: u64 = 100;
const BUDGET_AGE: Duration = Duration::from_secs(24 * 60 * 60);

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "baseUrl"), NAME)?;
    let key = api::key(preferences, "apiKey", NAME, "virtual key")?;
    Ok(Api::new(NAME, base, "Authorization", key))
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Totals {
    spend: f64,
    tokens: f64,
    requests: f64,
}

impl Totals {
    fn read(metrics: &Value) -> Self {
        let number = |name: &str| metrics[name].as_f64().filter(|n| n.is_finite()).unwrap_or(0.0);
        let total = number("total_tokens");
        Self {
            spend: number("spend"),
            // Some versions leave the total out.
            tokens: if total > 0.0 { total } else { number("prompt_tokens") + number("completion_tokens") },
            requests: number("api_requests"),
        }
    }

    fn add(&mut self, other: Self) {
        self.spend += other.spend;
        self.tokens += other.tokens;
        self.requests += other.requests;
    }

    fn line(&self) -> String {
        format!("{} tokens · {} requests", tokens(self.tokens), self.requests)
    }
}

/// One row of the answer: a day, its figures and those of each model.
#[derive(Clone, Debug)]
struct Day {
    date: NaiveDate,
    total: Totals,
    models: Vec<(String, Totals)>,
}

fn day(row: &Value) -> Option<Day> {
    let date = text(row, "date").get(..10).and_then(|d| d.parse().ok())?;
    let models = row["breakdown"]["models"].as_object().into_iter().flatten().map(|(name, model)| {
        // Older versions have the figures without `metrics` around them.
        let figures = if model["metrics"].is_object() { &model["metrics"] } else { model };
        (name.clone(), Totals::read(figures))
    });
    Some(Day { date, total: Totals::read(&row["metrics"]), models: models.collect() })
}

fn sum(days: &[Day], from: NaiveDate) -> Totals {
    let mut total = Totals::default();
    days.iter().filter(|d| d.date >= from).for_each(|d| total.add(d.total));
    total
}

/// The most expensive model first.
fn by_model(days: &[Day], from: NaiveDate) -> Vec<(String, Totals)> {
    let mut merged: HashMap<&str, Totals> = HashMap::new();
    for (name, figures) in days.iter().filter(|d| d.date >= from).flat_map(|d| &d.models) {
        merged.entry(name).or_default().add(*figures);
    }
    let mut models: Vec<(String, Totals)> = merged.into_iter().map(|(name, total)| (name.to_owned(), total)).collect();
    models.sort_by(|a, b| {
        b.1.spend.total_cmp(&a.1.spend).then(b.1.requests.total_cmp(&a.1.requests)).then_with(|| a.0.cmp(&b.0))
    });
    models
}

fn usd(amount: f64) -> String {
    // Two digits would show the first requests of a day as nothing.
    if amount > 0.0 && amount < 0.01 { format!("${amount:.4}") } else { format!("${amount:.2}") }
}

fn tokens(count: f64) -> String {
    match count {
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e3 => format!("{:.1}k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// The first days of the periods that are shown.
struct Periods {
    today: NaiveDate,
    week: NaiveDate,
    month: NaiveDate,
    last7: NaiveDate,
    last30: NaiveDate,
}

impl Periods {
    fn of(today: NaiveDate) -> Self {
        let back = |days: u32| today.checked_sub_days(Days::new(days.into())).unwrap_or(today);
        Self {
            today,
            week: back(today.weekday().num_days_from_monday()),
            month: back(today.day0()),
            last7: back(6),
            last30: back(29),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Budget {
    limit: Option<f64>,
    spend: Option<f64>,
    duration: String,
    reset: String,
}

impl Budget {
    /// The same answer also lists keys. Only these four fields are kept.
    fn read(answer: &Value) -> Result<Self, Fault> {
        let user = &answer["user_info"];
        if !user.is_object() {
            return Err("LiteLLM did not send the budget of this user.".into());
        }
        let amount = |name: &str| user[name].as_f64().filter(|n| *n >= 0.0);
        Ok(Self {
            limit: amount("max_budget"),
            spend: amount("spend"),
            duration: ui::clean_line(text(user, "budget_duration"), 40),
            reset: text(user, "budget_reset_at").to_owned(),
        })
    }

    fn monthly(&self) -> bool {
        self.duration == "1mo"
    }

    /// Spend of this month as a share of a monthly limit.
    fn percent(&self, month: f64) -> Option<f64> {
        let limit = self.limit.filter(|l| *l > 0.0 && self.monthly())?;
        Some((month / limit * 100.0).round())
    }
}

/// Some versions leave the time zone out and mean UTC.
fn reset_time(raw: &str) -> Option<DateTime<Utc>> {
    kit::when(raw).or_else(|| {
        let raw = raw.replace(' ', "T");
        NaiveDateTime::parse_from_str(&raw, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|t| t.and_utc())
    })
}

fn local(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%b %-d, %H:%M").to_string()
}

/// Title, amount and an explanation of the budget.
fn describe(budget: &Kept<Budget>, month: Option<f64>, now: DateTime<Utc>) -> (String, String, String) {
    let Some((value, fetched)) = &budget.value else {
        return ("User Budget".into(), "Unavailable".into(), budget.fault.clone().unwrap_or_default());
    };
    let title = match value.duration.as_str() {
        "1mo" => "Monthly Budget".to_owned(),
        "" => "User Budget".to_owned(),
        other => format!("Budget ({other})"),
    };
    // For a month the activity is more recent than the stored budget figures.
    let spend = if value.monthly() { month } else { value.spend };
    let amount = match (value.limit, spend) {
        (None, _) => "No limit set".to_owned(),
        (Some(limit), None) => usd(limit),
        (Some(limit), Some(spend)) => format!("{} / {}", usd(spend), usd(limit)),
    };
    let mut details = vec![];
    if let (Some(limit), Some(spend)) = (value.limit, spend) {
        details.push(if spend > limit { format!("{} over budget", usd(spend - limit)) } else { format!("{} left", usd(limit - spend)) });
    }
    if let Some(reset) = reset_time(&value.reset) {
        details.push(format!("{} {}", if reset > now { "Resets" } else { "Was due to reset" }, local(reset)));
    }
    if !value.monthly() || budget.fault.is_some() {
        details.push(format!("As of {}", local(*fetched)));
    }
    (title, amount, details.join(" · "))
}

/// The last answer, when it came, and why there is no newer one.
#[derive(Clone)]
struct Kept<T> {
    value: Option<(T, DateTime<Utc>)>,
    age: Option<Instant>,
    fault: Option<String>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self { value: None, age: None, fault: None }
    }
}

impl<T> Kept<T> {
    fn fresh(&self, limit: Duration) -> bool {
        self.age.is_some_and(|age| age.elapsed() < limit)
    }

    fn store(&mut self, result: Result<T, Fault>) -> Result<(), Fault> {
        match result {
            Ok(value) => {
                *self = Self { value: Some((value, Utc::now())), age: Some(Instant::now()), fault: None };
                Ok(())
            }
            Err(fault) => {
                self.age = None;
                self.fault = Some(fault.message.clone());
                Err(fault)
            }
        }
    }
}

/// Shared by the menu bar item and the view.
#[derive(Default, Clone)]
struct Cache {
    /// Address and key. Figures of another key are never shown.
    owner: (String, String),
    until: Option<NaiveDate>,
    usage: Kept<Vec<Day>>,
    budget: Kept<Budget>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::const_new(None);

async fn activity(api: &Api, periods: &Periods) -> Result<Vec<Day>, Fault> {
    let from = periods.month.min(periods.last30);
    let mut days = vec![];
    for page in 1..=PAGES {
        let path = format!("user/daily/activity?start_date={from}&end_date={}&page={page}&page_size={PAGE}", periods.today);
        // A page repeats figures per model, provider and key, so it can be long.
        let answer = api.read(api.request(Method::GET, &path).limit(32 * 1024 * 1024).timeout(30)).await?;
        let rows = answer["results"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "This does not look like a LiteLLM proxy. Check the address in the settings."))?;
        days.extend(rows.iter().filter_map(day));
        let meta = &answer["metadata"];
        let more = meta["has_more"].as_bool().unwrap_or(page < meta["total_pages"].as_u64().unwrap_or(1));
        if !more {
            break;
        }
    }
    Ok(days)
}

/// The figures, at most `max_age` old. Without any figures at all, why.
async fn figures(preferences: &Value, max_age: Duration, budget_age: Duration) -> Result<Cache, Fault> {
    let api = connect(preferences)?;
    let owner = (api.base.clone(), text(preferences, "apiKey").trim().to_owned());
    let periods = Periods::of(Local::now().date_naive());
    // Held during the request: the view and the menu bar item then share one.
    let mut guard = CACHE.lock().await;
    let mut cache = guard.clone().filter(|c| c.owner == owner).unwrap_or_else(|| Cache { owner, ..Cache::default() });
    let usage_due = !cache.usage.fresh(max_age) || cache.until != Some(periods.today);
    let budget_due = !cache.budget.fresh(budget_age);
    let (usage, budget) = tokio::join!(
        async { if usage_due { Some(activity(&api, &periods).await) } else { None } },
        async { if budget_due { Some(api.get("user/info").await.and_then(|answer| Budget::read(&answer))) } else { None } },
    );
    let failed = usage.and_then(|result| {
        cache.until = Some(periods.today);
        cache.usage.store(result).err()
    });
    if let Some(result) = budget {
        // Usage stays useful without a budget.
        let _ = cache.budget.store(result);
    }
    *guard = Some(cache.clone());
    match failed {
        Some(fault) if cache.usage.value.is_none() => Err(fault),
        _ => Ok(cache),
    }
}

fn share(rows: &[(&str, Totals)], percent: Option<f64>, budget: &(String, String, String), models: &[(String, Totals)]) -> String {
    let line = |name: &str, t: &Totals| format!("{name}: {} · {}", usd(t.spend), t.line());
    let mut lines = vec!["LiteLLM usage".to_owned(), String::new()];
    for (name, total) in rows.iter().filter(|(name, _)| matches!(*name, "Today" | "Last 7 Days" | "This Month")) {
        let suffix = percent.filter(|_| *name == "This Month").map(|p| format!(" ({p}% of the monthly budget)")).unwrap_or_default();
        lines.push(line(name, total) + &suffix);
    }
    lines.push(String::new());
    lines.push(format!("{}: {}", budget.0, budget.1));
    if !budget.2.is_empty() {
        lines.push(budget.2.clone());
    }
    let used: Vec<_> = models.iter().filter(|(_, t)| t.spend > 0.0 && t.requests > 0.0).collect();
    if !used.is_empty() {
        lines.push(String::new());
        lines.push("Models, last 30 days:".into());
        lines.extend(used.iter().map(|(name, total)| format!("- {}", line(name, total))));
    }
    lines.join("\n")
}

fn colour(amount: f64) -> &'static str {
    match amount {
        a if a <= 0.0 => "secondaryText",
        a if a <= 100.0 => "green",
        a if a < 1000.0 => "orange",
        _ => "red",
    }
}

/// Everything the view shows, ready to draw.
fn summary(cache: &Cache, today: NaiveDate, now: DateTime<Utc>) -> Value {
    let days = cache.usage.value.as_ref().map(|(days, _)| days.as_slice()).unwrap_or_default();
    let periods = Periods::of(today);
    let totals = [
        ("Today", sum(days, periods.today)),
        ("Last 7 Days", sum(days, periods.last7)),
        ("Last 30 Days", sum(days, periods.last30)),
        ("This Week", sum(days, periods.week)),
        ("This Month", sum(days, periods.month)),
    ];
    let month = totals[4].1.spend;
    let percent = cache.budget.value.as_ref().and_then(|(budget, _)| budget.percent(month));
    let budget = describe(&cache.budget, Some(month), now);
    let models = by_model(days, periods.last30);
    let paid = models.iter().filter(|(_, t)| t.spend > 0.0).count();
    // A long list of models that cost nothing would hide the others.
    let shown = if paid > 10 { paid } else { models.len() }.min(200);
    let row = |name: &str, t: &Totals| json!({"title": name, "about": t.line(), "spend": usd(t.spend), "colour": colour(t.spend)});
    let mut rows: Vec<Value> = totals.iter().map(|(name, t)| row(name, t)).collect();
    if let (Some(percent), Some(last)) = (percent, rows.last_mut()) {
        last["percent"] = json!(format!("{percent}% of budget"));
    }
    json!({
        "totals": rows,
        "models": models.iter().take(shown).map(|(name, t)| row(name, t)).collect::<Vec<_>>(),
        "budget": {"title": budget.0, "amount": budget.1, "about": budget.2, "failed": cache.budget.fault.is_some()},
        "stale": cache.usage.fault,
        "share": share(&totals, percent, &budget, &models),
    })
}

struct Spend {
    preferences: Value,
}

impl Spend {
    fn row(&self, row: &Value, prefix: &str, screen: &Value, view: &mut View) -> Value {
        let spend = text(row, "spend");
        let actions = self.actions(Some(spend), screen, view);
        Row {
            id: &format!("{prefix}-{}", text(row, "title")),
            title: text(row, "title"),
            subtitle: text(row, "about"),
            icon: kit::icon(if prefix == "model" { "dot-16" } else { "coins-16" }, text(row, "colour")),
            accessories: vec![kit::note(text(row, "percent")), kit::tag(spend, text(row, "colour"))],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn actions(&self, value: Option<&str>, screen: &Value, view: &mut View) -> Vec<String> {
        let mut actions = vec![];
        if let Some(value) = value {
            actions.push(kit::copy(view, "Copy Value", value, "Value copied"));
        }
        actions.push(view.action("Share Usage", "push", json!({"kind": "share", "text": screen["data"]["share"]})));
        actions.push(view.action("Open Dashboard", "open", dashboard(&self.preferences)));
        kit::key(view, "d");
        actions.push(kit::refresh(view));
        actions.push(view.action("Open Settings", "settings", Value::Null));
        actions
    }
}

fn dashboard(preferences: &Value) -> String {
    connect(preferences).map(|api| api.page("ui")).unwrap_or_default()
}

impl App for Spend {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "share" {
            return Ok(());
        }
        // Opening the view reads the usage anew. Refresh also reads the budget anew.
        let budget_age = if screen["data"].is_object() { Duration::ZERO } else { BUDGET_AGE };
        let cache = figures(&self.preferences, Duration::ZERO, budget_age).await?;
        screen["data"] = summary(&cache, Local::now().date_naive(), Utc::now());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "share" {
            let shared = text(screen, "text");
            let actions = vec![kit::copy(view, "Copy Usage", shared, "Usage copied"), view.action("Paste Usage", "paste", shared)];
            return Page::new("Share Usage", kit::detail(&kit::code(shared, 60_000), &[], actions));
        }
        let data = &screen["data"];
        let matching = |rows: &Value| {
            let window = kit::window(screen, kit::array(rows), |r| text(r, "title").to_owned());
            window.rows.into_iter().cloned().collect::<Vec<Value>>()
        };
        let mut children = vec![];
        if let Some(stale) = data["stale"].as_str() {
            let actions = self.actions(None, screen, view);
            children.push(Row { id: "stale", title: "Showing Saved Figures", subtitle: stale, icon: kit::icon("warning-16", "orange"), actions, ..Row::default() }.build());
        }
        let totals: Vec<Value> = matching(&data["totals"]).iter().map(|r| self.row(r, "total", screen, view)).collect();
        if !totals.is_empty() {
            children.push(ui::section("Totals", totals));
        }
        let budget = &data["budget"];
        if !matching(&json!([budget])).is_empty() {
            let failed = budget["failed"] == true;
            let title = text(budget, "title");
            let actions = self.actions(Some(&format!("{title}: {}", text(budget, "amount"))), screen, view);
            let row = Row {
                id: "budget",
                title,
                subtitle: text(budget, "about"),
                icon: if failed { kit::icon("warning-16", "orange") } else { kit::icon("bank-note-16", "primaryText") },
                accessories: vec![kit::note(text(budget, "amount"))],
                actions,
                ..Row::default()
            };
            children.push(ui::section("Budget", vec![row.build()]));
        }
        let models: Vec<Value> = matching(&data["models"]).iter().map(|r| self.row(r, "model", screen, view)).collect();
        if !models.is_empty() {
            children.push(ui::section("Models, Last 30 Days", models));
        }
        // The rows are few, so there is nothing to page through.
        let window = kit::window(screen, [], |_| String::new());
        if children.is_empty() {
            let ids = [kit::refresh(view)];
            children.push(window.nothing("No Usage", "", &ids));
        }
        Page::new("Usage", window.list("Search totals and models", children, json!({})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        if verb == "paste" {
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
            ui::checked(reply, "Tezbar could not paste into the app")?;
            return Ok(After::Stay);
        }
        Ok(After::Redraw)
    }
}

/// The menu bar command.
pub struct Usage;

fn interval(preferences: &Value) -> Duration {
    let minutes = match text(preferences, "refreshInterval") {
        "1m" => 1,
        "5m" => 5,
        _ => 15,
    };
    // A little less, so that the check once a minute does not miss it by a moment.
    Duration::from_secs(minutes * 60 - 5)
}

fn menu(cache: &Cache, preferences: &Value, today: NaiveDate, now: DateTime<Utc>) -> Menu {
    let days = cache.usage.value.as_ref().map(|(days, _)| days.as_slice()).unwrap_or_default();
    let periods = Periods::of(today);
    let (day, month) = (sum(days, periods.today), sum(days, periods.month));
    let (label, spend) = if text(preferences, "spendPeriod") == "monthly" { ("this month", month.spend) } else { ("today", day.spend) };
    let percent = cache.budget.value.as_ref().and_then(|(budget, _)| budget.percent(month.spend));
    let percent = percent.filter(|_| preferences["showBudgetPercentage"] == true).map(|p| format!(" · {p}%")).unwrap_or_default();
    let mut menu = Menu::named(&format!("LiteLLM: {}{percent} {label}", usd(spend)));
    menu.title = format!("{}{percent}", usd(spend));
    if let Some(fault) = &cache.usage.fault {
        menu.label(&format!("Saved figures. {fault}"));
        menu.separator();
    }
    menu.label(&format!("Today: {}", usd(day.spend)));
    menu.label(&day.line());
    menu.label(&format!("This month: {}", usd(month.spend)));
    let (title, amount, about) = describe(&cache.budget, Some(month.spend), now);
    menu.label(&format!("{title}: {amount}"));
    if !about.is_empty() {
        menu.label(&about);
    }
    let models: Vec<_> = by_model(days, periods.month).into_iter().filter(|(_, t)| t.spend > 0.0 || t.requests > 0.0).collect();
    if !models.is_empty() {
        menu.separator();
        menu.label("Models this month");
        for (name, total) in models.iter().take(20) {
            menu.label(&format!("{name}: {} · {}", usd(total.spend), total.line()));
        }
    }
    menu.separator();
    menu.command("Open Usage", "usage");
    menu.action("Open Dashboard", json!("dashboard"));
    menu
}

impl Source for Usage {
    const KEY: &'static str = "menu-bar-usage";
    const NAME: &'static str = "LiteLLM Spend";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(_ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let cache = figures(preferences, interval(preferences), BUDGET_AGE).await.map_err(|fault| fault.message)?;
        Ok(Some(menu(&cache, preferences, Local::now().date_naive(), Utc::now())))
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, _data: &Value) -> Result<(), String> {
        ui::open_url(ctx, &dashboard(preferences)).await.map(|_| ())
    }

    async fn forget() {
        if let Some(cache) = CACHE.lock().await.as_mut() {
            (cache.usage.age, cache.budget.age) = (None, None);
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == Usage::KEY {
        if op != "extension:run-command" {
            return Ok(tezbar_extension_sdk::unchanged());
        }
        connect(preferences).map_err(|fault| fault.message)?;
        return crate::tray::enable::<Usage>(ctx, preferences).await;
    }
    kit::serve(&Spend { preferences: preferences.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    fn row(date: &str, spend: f64, model: &str) -> Day {
        day(&json!({
            "date": date, "metrics": {"spend": spend, "prompt_tokens": 600, "completion_tokens": 400, "api_requests": 2},
            "breakdown": {"models": {model: {"metrics": {"spend": spend, "total_tokens": 1000, "api_requests": 2}}, "old": {"spend": 0.5, "api_requests": 1}}},
        }))
        .unwrap()
    }

    #[test]
    fn periods_start_on_the_right_day() {
        let p = Periods::of(date("2026-03-01"));
        assert_eq!((p.week, p.month, p.last7, p.last30), (date("2026-02-23"), date("2026-03-01"), date("2026-02-23"), date("2026-01-31")));
        let monday = Periods::of(date("2026-03-02"));
        assert_eq!(monday.week, monday.today);
    }

    #[test]
    fn pages_of_the_same_day_are_added_up() {
        let days = [row("2026-03-01", 1.0, "a"), row("2026-03-01", 2.0, "б"), row("2026-02-20", 4.0, "a")];
        let total = sum(&days, date("2026-03-01"));
        assert_eq!((total.spend, total.tokens, total.requests), (3.0, 2000.0, 4.0));
        let models = by_model(&days, date("2026-02-01"));
        assert_eq!(models.iter().map(|(n, t)| (n.as_str(), t.spend)).collect::<Vec<_>>(), [("a", 5.0), ("б", 2.0), ("old", 1.5)]);
        assert!(day(&json!({"date": "вчера, давно"})).is_none() && day(&json!(3)).is_none());
    }

    #[test]
    fn amounts_are_short_but_not_zero() {
        assert_eq!([usd(0.0), usd(0.0012), usd(12.345)], ["$0.00", "$0.0012", "$12.35"]);
        assert_eq!([tokens(999.0), tokens(1500.0), tokens(2_500_000.0)], ["999", "1.5k", "2.5M"]);
        assert_eq!([colour(0.0), colour(100.0), colour(999.0), colour(1000.0)], ["secondaryText", "green", "orange", "red"]);
    }

    #[test]
    fn the_budget_is_explained() {
        let now = kit::when("2026-03-10T00:00:00Z").unwrap();
        let read = |user: Value| {
            let mut kept = Kept::default();
            let _ = kept.store(Budget::read(&json!({"user_info": user, "keys": ["sk-x"]})));
            kept
        };
        let monthly = read(json!({"max_budget": 50, "spend": 1, "budget_duration": "1mo", "budget_reset_at": "2026-04-01T00:00:00"}));
        let (title, amount, about) = describe(&monthly, Some(60.0), now);
        assert_eq!((title.as_str(), amount.as_str()), ("Monthly Budget", "$60.00 / $50.00"));
        assert!(about.starts_with("$10.00 over budget · Resets "), "{about}");
        assert_eq!(monthly.value.as_ref().unwrap().0.percent(12.6), Some(25.0));
        let weekly = read(json!({"max_budget": 50, "spend": 1, "budget_duration": "7d"}));
        assert_eq!(describe(&weekly, Some(60.0), now).1, "$1.00 / $50.00");
        assert_eq!(weekly.value.unwrap().0.percent(1.0), None);
        assert_eq!(describe(&read(json!({})), Some(1.0), now).1, "No limit set");
        assert_eq!(describe(&read(Value::Null), Some(1.0), now).1, "Unavailable");
    }

    #[test]
    fn a_failure_keeps_the_old_figures() {
        let mut kept = Kept::default();
        assert!(kept.store(Ok(vec![row("2026-03-01", 1.0, "a")])).is_ok() && kept.fresh(Duration::from_secs(60)));
        assert!(kept.store(Err("Нет ответа".into())).is_err() && !kept.fresh(Duration::from_secs(60)));
        let cache = Cache { usage: kept, ..Cache::default() };
        let shown = summary(&cache, date("2026-03-01"), Utc::now());
        assert_eq!((text(&shown, "stale"), text(&shown["totals"][0], "spend")), ("Нет ответа", "$1.00"));
        assert!(text(&shown, "share").contains("- a: $1.00 · 1.0k tokens · 2 requests"));
        let menu = menu(&cache, &json!({"spendPeriod": "monthly"}), date("2026-03-01"), Utc::now());
        assert_eq!(menu.title, "$1.00");
    }
}
