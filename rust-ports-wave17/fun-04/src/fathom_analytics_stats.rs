//! Statistics of one website from Fathom Analytics, and its visitors of this moment in the menu bar.
//!
//! The token goes to api.usefathom.com only, in a header. For the menu bar item it is kept apart
//! from the readable settings, see `secrets`.
use crate::{
    countries,
    kit::{self, address, array, grouped, judge, note, number, refresh, set, show, text, After, App, Fault, Page, Row, View},
    secrets,
    tray::{self, Menu, Source},
};
use chrono::{Datelike, Local, Months, NaiveDate, TimeDelta};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.usefathom.com/v1";
const SERVICE: &str = "Fathom";
const STORE: &str = "periods";
const TOKEN: &str = "token";

const PERIODS: [(&str, &str); 10] = [
    ("today", "Today"),
    ("yesterday", "Yesterday"),
    ("7", "Last 7 Days"),
    ("30", "Last 30 Days"),
    ("month", "This Month"),
    ("last-month", "Last Month"),
    ("365", "Last 365 Days"),
    ("year", "This Year"),
    ("last-year", "Last Year"),
    ("all", "All Time"),
];

/// The first day of a period, and its last one when that is not today.
fn days(period: &str, today: NaiveDate) -> Option<(NaiveDate, Option<NaiveDate>)> {
    let back = |days: i64| today.checked_sub_signed(TimeDelta::try_days(days)?);
    let month = today.with_day(1)?;
    let year = month.with_month(1)?;
    Some(match period {
        "today" => (today, None),
        "yesterday" => (back(1)?, back(1)),
        "month" => (month, None),
        "last-month" => (month.checked_sub_months(Months::new(1))?, month.pred_opt()),
        "year" => (year, None),
        "last-year" => (year.checked_sub_months(Months::new(12))?, year.pred_opt()),
        "all" => return None,
        count => (back(count.parse().ok()?)?, None),
    })
}

/// What one command counts.
struct Kind {
    field: &'static str,
    title: &'static str,
    placeholder: &'static str,
    /// Stands for an empty name.
    unnamed: &'static str,
}

fn kind(command: &str) -> Option<Kind> {
    let kind = |field, title, placeholder, unnamed| Kind { field, title, placeholder, unnamed };
    Some(match command {
        "browse-pageviews" => kind("pathname", "Pageviews", "Search pages", "/"),
        "browse-referrers" => kind("referrer_hostname", "Referrers", "Search referrers", "Direct"),
        "browse-devices" => kind("device_type", "Devices", "Search devices", "Unknown"),
        "browse-browsers" => kind("browser", "Browsers", "Search browsers", "Unknown"),
        "browse-countries" => kind("country_code", "Countries", "Search countries", "Unknown"),
        _ => return None,
    })
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message, Some(("Get an API Token", "https://app.usefathom.com/api")))
}

struct Account {
    token: String,
    site: String,
}

impl Account {
    fn read(payload: &Value) -> Self {
        let part = |name: &str| ui::clean_line(text(&payload["preferences"], name), 500);
        Self { token: part("apiToken"), site: part("siteId") }
    }

    /// One question. Fathom allows ten in a minute, so nothing is repeated here.
    async fn ask(&self, url: String) -> Result<Value, Fault> {
        if self.token.is_empty() || self.site.is_empty() {
            return Err(setup("Set Up Fathom", "Enter an API token and the ID of your site in the settings of this extension."));
        }
        // Without this header Fathom sends its sign-in page instead of an error.
        let reply = Request::get(url).bearer(&self.token).header("Accept", "application/json").send().await?;
        match reply.status {
            300..=399 | 401 | 403 | 404 => Err(setup("Check Your Token and Site ID", "Fathom did not accept them. A token for a single site works for that site only.")),
            429 => Err(Fault::titled("Too Many Requests", "Fathom answers ten questions in a minute. Wait a minute, then try again.")),
            _ => judge(reply, SERVICE),
        }
    }

    async fn visitors(&self, detailed: bool) -> Result<Value, Fault> {
        let mut pairs = vec![("site_id", self.site.as_str())];
        if detailed {
            pairs.push(("detailed", "true"));
        }
        let live = self.ask(address(&format!("{API}/current_visitors"), &pairs)).await?;
        if number(&live["total"]).is_none() {
            return Err(Fault::titled("No Data", "Fathom has no visitors to show for this site. Check that its code is on your website."));
        }
        Ok(live)
    }
}

/// The rows of an answer: name, short code if there is one, and count.
fn rows(answer: &Value, kind: &Kind) -> Vec<Value> {
    let read = |row: &Value| {
        let raw = show(&row[kind.field]);
        let count = number(&row["pageviews"]).filter(|count| *count >= 0.0)?;
        let name = match kind.field {
            "referrer_hostname" => raw.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").to_owned(),
            "country_code" => countries::name(&raw).map_or_else(|| raw.clone(), str::to_owned),
            _ => raw.clone(),
        };
        let flag = if kind.field == "country_code" { countries::flag(&raw) } else { None };
        Some(json!({"name": if name.is_empty() { kind.unnamed } else { &name }, "flag": flag, "count": count}))
    };
    array(answer).iter().filter_map(read).collect()
}

struct Stats {
    kind: Kind,
    account: Account,
}

impl App for Stats {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["searching"] == true && screen["rows"].is_array() {
            return Ok(());
        }
        if text(screen, "period").is_empty() {
            let saved = sdk::read_store(ctx, STORE).await?[self.kind.field].clone();
            let known = PERIODS.iter().map(|(id, _)| *id).find(|id| saved == *id);
            set(screen, "period", known.unwrap_or("today"));
        }
        let mut pairs = vec![
            ("entity_id", self.account.site.clone()),
            ("entity", "pageview".into()),
            ("aggregates", "pageviews".into()),
            ("field_grouping", self.kind.field.into()),
            ("sort_by", "pageviews:desc".into()),
        ];
        if let Some((first, last)) = days(text(screen, "period"), Local::now().date_naive()) {
            pairs.push(("date_from", first.to_string()));
            if let Some(last) = last {
                pairs.push(("date_to", format!("{last} 23:59:59")));
            }
        }
        let pairs: Vec<(&str, &str)> = pairs.iter().map(|(name, value)| (*name, value.as_str())).collect();
        let answer = self.account.ask(address(&format!("{API}/aggregations"), &pairs)).await?;
        if !answer.is_array() && !answer.as_object().is_some_and(serde_json::Map::is_empty) {
            return Err(Fault::titled("Unreadable Answer", "Fathom sent something this extension does not know. Try again later."));
        }
        set(screen, "rows", rows(&answer, &self.kind));
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        Some(view.dropdown("Period", text(screen, "period"), "period", PERIODS.into_iter()))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = array(&screen["rows"]);
        let total: f64 = all.iter().filter_map(|row| row["count"].as_f64()).sum();
        let found: Vec<&Value> = all.iter().filter(|row| kit::matches(text(screen, "query"), &[text(row, "name")])).collect();
        let again = refresh(view);
        let mut items = vec![];
        for (index, row) in found.iter().take(kit::shown(screen)).enumerate() {
            let count = row["count"].as_f64().unwrap_or(0.0);
            let share = if total > 0.0 { 100.0 * count / total } else { 0.0 };
            let icon = row["flag"].as_str().map_or(Value::Null, |flag| kit::glyph(flag, "primarytext"));
            let accessories = vec![note(format!("{} ({share:.1}%)", grouped(count)))];
            items.push(Row { id: &format!("row-{index}"), title: text(row, "name"), icon, accessories, actions: vec![again.clone()], ..Row::default() }.build());
        }
        if items.is_empty() {
            let (title, hint) = if all.is_empty() {
                ("No Visits in This Period", "Choose another period. If there are never any, check that the code of Fathom is on your website.")
            } else {
                ("Nothing Found", "Try another word.")
            };
            items.push(ui::empty("List.EmptyView", title, hint, &[again]));
        }
        Page::new(self.kind.title, kit::list(items, kit::searched(screen, self.kind.placeholder, found.len() > kit::shown(screen))))
    }

    async fn act(&self, ctx: &ExtensionContext, _verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = text(&payload["formValues"], "value");
        if let Some((id, _)) = PERIODS.iter().find(|(id, _)| *id == chosen) {
            set(screen, "period", *id);
            let field = self.kind.field;
            kit::change(ctx, STORE, move |store| {
                set(store, field, *id);
                Ok(())
            })
            .await?;
        }
        Ok(After::Reload)
    }
}

/// The visitors of this moment in the menu bar.
pub struct Live;

fn dashboard(site: &str) -> String {
    address("https://app.usefathom.com/", &[("range", "today"), ("site", site)])
}

fn live_menu(live: &Value) -> Menu {
    let count = |value: &Value| number(value).unwrap_or(0.0).max(0.0);
    let total = grouped(count(&live["total"]));
    let mut menu = Menu::named(&format!("{total} on your site now"));
    menu.title.clone_from(&total);
    menu.label(&format!("Visitors: {total}"));
    let (pages, referrers) = (array(&live["content"]), array(&live["referrers"]));
    for page in pages.iter().take(20) {
        menu.label(&format!("{} {}", grouped(count(&page["total"])), show(&page["pathname"])));
    }
    menu.separator();
    menu.label(&format!("Referrers: {}", grouped(referrers.iter().map(|one| count(&one["total"])).sum())));
    for one in referrers.iter().take(20) {
        menu.label(&format!("{} {}", grouped(count(&one["total"])), show(&one["referrer_hostname"])));
    }
    menu.separator();
    menu.action("Open in Fathom", json!({"open": true}));
    menu
}

impl Source for Live {
    const KEY: &'static str = "current-visitors-menu-bar";
    const NAME: &'static str = "Current Visitors";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let saved = secrets::load(ctx, TOKEN).await?;
        let account = Account { token: text(&saved, "token").to_owned(), site: text(preferences, "siteId").to_owned() };
        account.visitors(true).await.map(|live| live_menu(&live)).map_err(|fault| {
            if fault.settings { format!("{} Then run the command again.", fault.message) } else { fault.message }
        })
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, _data: &Value) -> Result<(), String> {
        ui::open_url(ctx, &dashboard(text(preferences, "siteId"))).await.map(|_| ())
    }

    async fn removed(ctx: &ExtensionContext) -> Result<(), String> {
        secrets::remove(ctx, TOKEN).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let account = Account::read(payload);
    if let Some(kind) = kind(command) {
        return kit::serve(&Stats { kind, account }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if account.site.is_empty() {
        return Err("Enter the ID of your site in the settings of this extension".into());
    }
    match command {
        "open-dashboard" => {
            ui::open_url(ctx, &address("https://app.usefathom.com/", &[("site", &account.site)])).await?;
            Ok(sdk::no_view("Opened Fathom"))
        }
        "open-site-settings" => {
            ui::open_url(ctx, &format!("https://app.usefathom.com/sites/{}", sdk::encode_component(&account.site))).await?;
            Ok(sdk::no_view("Opened the site settings"))
        }
        "current-visitors" => {
            let live = account.visitors(false).await?;
            let total = number(&live["total"]).unwrap_or(0.0);
            Ok(sdk::no_view(&format!("{} visitor{} on your site now", grouped(total), if total == 1.0 { "" } else { "s" })))
        }
        "current-visitors-menu-bar" => {
            if account.token.is_empty() {
                return Err("Enter your API token in the settings of this extension".into());
            }
            secrets::save(ctx, TOKEN, json!({"token": account.token})).await?;
            tray::enable::<Live>(ctx, &json!({"siteId": account.site})).await
        }
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_have_the_right_days() {
        let today = NaiveDate::from_ymd_opt(2028, 3, 1).unwrap();
        let shown = |period: &str| days(period, today).map(|(first, last)| (first.to_string(), last.map(|day| day.to_string()).unwrap_or_default()));
        let pair = |first: &str, last: &str| Some((first.to_owned(), last.to_owned()));
        assert_eq!(shown("today"), pair("2028-03-01", ""));
        assert_eq!(shown("yesterday"), pair("2028-02-29", "2028-02-29"));
        assert_eq!(shown("7"), pair("2028-02-23", ""));
        assert_eq!(shown("month"), pair("2028-03-01", ""));
        assert_eq!(shown("last-month"), pair("2028-02-01", "2028-02-29"));
        assert_eq!(shown("year"), pair("2028-01-01", ""));
        assert_eq!(shown("last-year"), pair("2027-01-01", "2027-12-31"));
        assert_eq!((shown("all"), shown("nonsense")), (None, None));
    }

    #[test]
    fn rows_get_readable_names() {
        let found = |command: &str, answer: Value| -> Vec<(String, f64)> { rows(&answer, &kind(command).unwrap()).iter().map(|row| (text(row, "name").to_owned(), row["count"].as_f64().unwrap())).collect() };
        let referrers = json!([{"referrer_hostname": "https://www.a.example", "pageviews": "12"}, {"referrer_hostname": null, "pageviews": 3}, {"pageviews": "x"}, 5]);
        assert_eq!(found("browse-referrers", referrers), [("a.example".into(), 12.0), ("Direct".into(), 3.0)]);
        assert_eq!(found("browse-countries", json!([{"country_code": "KZ", "pageviews": "1"}, {"country_code": "??", "pageviews": "1"}, {"country_code": null, "pageviews": 1}])), [("Kazakhstan".into(), 1.0), ("??".into(), 1.0), ("Unknown".into(), 1.0)]);
        assert!(found("browse-pageviews", json!({})).is_empty() && kind("open-dashboard").is_none());
    }

    #[test]
    fn the_menu_lists_pages_and_referrers() {
        let menu = live_menu(&json!({"total": 1200, "content": [{"pathname": "/я", "total": "7"}], "referrers": [{"referrer_hostname": "https://a.example", "total": 2}, {"total": -4}]}));
        let titles: Vec<&str> = menu.entries.iter().map(|(title, _)| title.as_str()).collect();
        assert_eq!(menu.title, "1,200");
        assert_eq!(titles, ["Visitors: 1,200", "7 /я", "-", "Referrers: 2", "2 https://a.example", "0", "-", "Open in Fathom"]);
        assert_eq!(live_menu(&json!(null)).title, "0");
        assert_eq!(dashboard("A B"), "https://app.usefathom.com/?range=today&site=A%20B");
    }
}
