//! Solar panels and Powerwall through Tesla's Fleet API, with the user's own Tesla application.
mod chart;

use crate::{
    kit::{self, text, After, App, Fault, Page, View},
    secrets,
    tokens::{self, Account, Session},
    tray::{self, Menu, Source},
};
use chart::Chart;
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeZone, Timelike};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};
use tokio::sync::Mutex;

const AUTHORIZE: &str = "https://auth.tesla.com/oauth2/v3/authorize";
const TOKEN: &str = "https://fleet-auth.prd.vn.cloud.tesla.com/oauth2/v3/token";
const SCOPE: &str = "openid offline_access energy_device_data";
const APPS: &str = "https://developer.tesla.com/dashboard";
const REGIONS: [(&str, &str); 2] = [
    ("https://fleet-api.prd.na.vn.cloud.tesla.com", "North America, Asia-Pacific"),
    ("https://fleet-api.prd.eu.vn.cloud.tesla.com", "Europe, Middle East, Africa"),
];
const PERIODS: [(&str, &str); 4] = [("day", "Today"), ("week", "This Week"), ("month", "This Month"), ("year", "Year to Date")];
const ACCOUNT: Account = Account { vault: "tesla", service: "Tesla", renew };

fn renew(saved: &Value) -> Request {
    let form = [("grant_type", "refresh_token"), ("client_id", text(saved, "client")), ("refresh_token", text(saved, "refresh"))];
    Request::new(Method::POST, TOKEN).body(Body::Form(form.map(|(name, value)| (name.into(), value.into())).into()))
}

fn region_of(raw: &str) -> &'static str {
    REGIONS.iter().find(|(url, _)| *url == raw).map_or(REGIONS[0].0, |(url, _)| url)
}

// ---------------------------------------------------------------- requests

struct Kept {
    path: String,
    at: Instant,
    value: Value,
}

/// Tesla answers questions about a site only now and then, so answers are used again for a while.
static KEPT: Mutex<Vec<Kept>> = Mutex::const_new(Vec::new());

const MINUTE: Duration = Duration::from_secs(60);

async fn get(session: &mut Session<'_>, path: &str, keep: Duration, trace: bool) -> Result<Value, Fault> {
    {
        let mut kept = KEPT.lock().await;
        kept.retain(|entry| entry.at.elapsed() < MINUTE * 60);
        if let Some(entry) = kept.iter().find(|entry| entry.path == path && entry.at.elapsed() < keep) {
            return Ok(entry.value.clone());
        }
    }
    let base = region_of(text(&session.saved, "base"));
    let url = format!("{base}{path}");
    let began = Instant::now();
    let answer = session.read(|token| Request::get(url.as_str()).bearer(token)).await;
    if trace {
        let end = path.split('?').next().and_then(|p| p.rsplit('/').next()).unwrap_or_default();
        eprintln!("[tesla-energy] {end}: {} after {} ms", if answer.is_ok() { "ok" } else { "failed" }, began.elapsed().as_millis());
    }
    let value = answer?["response"].clone();
    let mut kept = KEPT.lock().await;
    kept.retain(|entry| entry.path != path);
    kept.push(Kept { path: path.into(), at: Instant::now(), value: value.clone() });
    Ok(value)
}

async fn site(session: &mut Session<'_>, trace: bool) -> Result<String, Fault> {
    let products = get(session, "/api/1/products", MINUTE * 60, trace).await?;
    kit::array(&products)
        .iter()
        .map(|product| kit::id(&product["energy_site_id"]))
        .find(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .ok_or_else(|| Fault::titled("No Energy Site", "This Tesla account has neither solar panels nor a Powerwall."))
}

// ---------------------------------------------------------------- energy

/// Energy in watt-hours for one step of the period.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Energy {
    solar: f64,
    home: f64,
    discharged: f64,
    charged: f64,
    /// Bought minus sold.
    grid: f64,
}

impl Energy {
    fn of(entry: &Value) -> Self {
        let sum = |names: &[&str]| names.iter().map(|name| kit::number(&entry[name]).unwrap_or(0.0)).sum::<f64>();
        Self {
            solar: sum(&["solar_energy_exported", "consumer_energy_imported_from_solar", "battery_energy_imported_from_solar"]),
            home: sum(&["consumer_energy_imported_from_solar", "consumer_energy_imported_from_battery", "consumer_energy_imported_from_grid"]),
            discharged: sum(&["battery_energy_exported"]),
            charged: sum(&["battery_energy_imported_from_solar", "battery_energy_imported_from_grid"]),
            grid: sum(&["grid_energy_imported"]) - sum(&["grid_energy_exported_from_solar", "grid_energy_exported_from_battery"]),
        }
    }

    fn add(&mut self, other: Self) {
        self.solar += other.solar;
        self.home += other.home;
        self.discharged += other.discharged;
        self.charged += other.charged;
        self.grid += other.grid;
    }
}

fn energy(wh: f64) -> String {
    match wh.abs() {
        size if size >= 1e6 => format!("{:.1} MWh", wh / 1e6),
        size if size >= 1e3 => format!("{:.1} kWh", wh / 1e3),
        _ => format!("{wh:.0} Wh"),
    }
}

fn power(watts: f64) -> String {
    if watts.abs() >= 1000.0 { format!("{:.1} kW", watts / 1000.0) } else { format!("{watts:.0} W") }
}

fn start_of(period: &str, today: NaiveDate) -> NaiveDate {
    match period {
        "week" => today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into())),
        "month" => today.with_day(1),
        "year" => NaiveDate::from_ymd_opt(today.year(), 1, 1),
        _ => Some(today),
    }
    .unwrap_or(today)
}

/// One entry per point of the chart and its label. Days and months without data count as zero.
fn steps(entries: &[Value], period: &str, today: NaiveDate) -> (Vec<Energy>, Vec<String>) {
    let timed = entries.iter().filter_map(|entry| {
        // The time of the site, as Tesla wrote it.
        Some((DateTime::parse_from_rfc3339(text(entry, "timestamp")).ok()?.naive_local(), Energy::of(entry)))
    });
    if period == "day" {
        return timed
            .map(|(at, energy)| (energy, if at.minute() == 0 && at.hour() % 6 == 0 { at.format("%H:%M").to_string() } else { String::new() }))
            .unzip();
    }
    let start = start_of(period, today);
    let labels: Vec<String> = match period {
        "week" => ["M", "T", "W", "T", "F", "S", "S"].map(str::to_owned).into(),
        "year" => ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"].map(str::to_owned).into(),
        _ => {
            let days = start.iter_days().take_while(|day| day.month() == start.month()).count();
            (1..=days).map(|day| if day % 7 == 1 { day.to_string() } else { String::new() }).collect()
        }
    };
    let mut sums = vec![Energy::default(); labels.len()];
    for (at, energy) in timed {
        let index = match period {
            "year" if at.year() == start.year() => i64::from(at.month0()),
            "year" => -1,
            _ => (at.date() - start).num_days(),
        };
        if let Some(sum) = usize::try_from(index).ok().and_then(|index| sums.get_mut(index)) {
            sum.add(energy);
        }
    }
    (sums, labels)
}

fn total(steps: &[Energy]) -> Energy {
    let mut all = Energy::default();
    steps.iter().for_each(|step| all.add(*step));
    all
}

/// The day in two or three sentences.
fn summary(all: Energy, own: Option<f64>) -> String {
    let mut said = format!("So far today the panels made {} and the home used {}.", energy(all.solar), energy(all.home));
    if let Some(own) = own {
        said.push_str(&format!(" {own:.0}% of that came from solar or Powerwall."));
    }
    if all.charged > 0.0 || all.discharged > 0.0 {
        said.push_str(&format!(" The Powerwall took in {} and gave {}.", energy(all.charged), energy(all.discharged)));
    }
    said.push_str(&match all.grid {
        net if net < 0.0 => format!(" {} more went to the grid than came from it.", energy(-net)),
        net => format!(" The grid added {}.", energy(net)),
    });
    said
}

// ---------------------------------------------------------------- the view

struct Panels {
    summary: bool,
    trace: bool,
}

fn sign_in_form(screen: &Value, view: &mut View) -> Page {
    let steps = "Tesla gives access only to registered applications. Create one at developer.tesla.com with the scope Energy Product Information, add a redirect address there, and enter its details here.";
    let open = view.submit("Open Tesla Sign-In", "sign-in", Value::Null);
    let apps = view.action("Open Tesla Developer Dashboard", "open", APPS);
    let regions: Vec<Value> = REGIONS.iter().map(|(url, name)| json!([url, name])).collect();
    let app = &screen["app"];
    let fields = vec![
        kit::describe("Connect Tesla", steps),
        kit::field("TextField", "client", "Client ID", screen, app["client"].clone(), json!({"required": true})),
        kit::field("PasswordField", "clientSecret", "Client Secret", screen, json!(""), json!({"required": true})),
        kit::field("TextField", "redirect", "Redirect Address", screen, app["redirect"].clone(), json!({"required": true, "placeholder": "https://example.com/callback", "info": "Exactly as in your Tesla application"})),
        kit::field("Dropdown", "base", "Region", screen, json!(region_of(text(app, "base"))), json!({"options": regions})),
    ];
    Page::new("Connect Tesla", kit::form(fields, vec![open, apps]))
}

fn code_form(screen: &Value, view: &mut View) -> Page {
    let connect = view.submit("Connect", "connect", Value::Null);
    let again = view.action("Open Tesla Sign-In Again", "open", text(screen, "url"));
    let fields = vec![
        kit::describe("Finish the Sign-In", "Allow access on the Tesla page. It then goes to your redirect address. Copy that whole address from the browser and paste it here, even if the page itself does not load."),
        kit::field("TextField", "codeSecret", "Address or Code", screen, json!(""), json!({"required": true})),
    ];
    Page::new("Finish the Sign-In", kit::form(fields, vec![connect, again]))
}

impl Panels {
    async fn sign_in(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let typed = |name: &str| text(&payload["formValues"], name).trim().to_owned();
        let (client, secret, redirect, base) = (typed("client"), typed("clientSecret"), typed("redirect"), typed("base"));
        let mut errors = vec![];
        for (name, value) in [("client", &client), ("clientSecret", &secret)] {
            if value.is_empty() || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
                errors.push((name, "Paste it from your Tesla application".to_owned()));
            }
        }
        if !url::Url::parse(&redirect).is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some()) {
            errors.push(("redirect", "Enter the full address, starting with https://".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let state = kit::random_hex(16)?;
        let url = kit::address(AUTHORIZE, &[
            ("response_type", "code"), ("client_id", &client), ("redirect_uri", &redirect), ("scope", SCOPE), ("state", &state),
        ]);
        let app = json!({"client": client, "secret": secret, "redirect": redirect, "base": region_of(&base)});
        secrets::update(ctx, ACCOUNT.vault, move |saved| {
            *saved = app;
            Ok(())
        })
        .await?;
        kit::typed(screen, payload);
        ui::open_url(ctx, &url).await?;
        Ok(After::Push(json!({"kind": "code", "state": state, "url": url})))
    }

    async fn connect(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let code = kit::pasted_code(text(&payload["formValues"], "codeSecret"), text(screen, "state"))
            .map_err(|error| kit::invalid(screen, payload, &[("codeSecret", error)]))?;
        let app = secrets::load(ctx, ACCOUNT.vault).await?;
        let form = [
            ("grant_type", "authorization_code"), ("client_id", text(&app, "client")), ("client_secret", text(&app, "secret")),
            ("code", code.as_str()), ("audience", text(&app, "base")), ("redirect_uri", text(&app, "redirect")),
        ];
        let body = Body::Form(form.map(|(name, value)| (name.into(), value.into())).into());
        let reply = Request::new(Method::POST, TOKEN).body(body).send().await?;
        if (400..=403).contains(&reply.status) {
            return Err(Fault::titled("Tesla Refused the Sign-In", "The code may have expired, or the client secret or redirect address is wrong. Go back and open the sign-in again."));
        }
        tokens::keep(ctx, ACCOUNT, &kit::judge(reply, ACCOUNT.service)?).await?;
        KEPT.lock().await.clear();
        tray::wake();
        Ok(After::Done("Tesla Connected".into(), String::new()))
    }
}

impl App for Panels {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "energy", "period": "day"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "code" {
            return Ok(());
        }
        screen["signedOut"] = json!(false);
        let Some(mut session) = Session::open(ctx, ACCOUNT).await? else {
            let saved = secrets::load(ctx, ACCOUNT.vault).await?;
            screen["signedOut"] = json!(true);
            screen["app"] = json!({"client": text(&saved, "client"), "redirect": text(&saved, "redirect"), "base": text(&saved, "base")});
            return Ok(());
        };
        let period = text(screen, "period").to_owned();
        let site = site(&mut session, self.trace).await?;
        let info = get(&mut session, &format!("/api/1/energy_sites/{site}/site_info"), MINUTE * 60, self.trace).await?;
        let now = Local::now();
        let begin = Local
            .from_local_datetime(&start_of(&period, now.date_naive()).and_time(NaiveTime::MIN))
            .earliest()
            .unwrap_or(now);
        let stamp = |at: DateTime<Local>| at.format("%Y-%m-%dT%H:%M:%S%:z").to_string();
        // The end is rounded up to the full hour, so that the same question is recognized.
        let end = now.with_minute(59).and_then(|t| t.with_second(59)).unwrap_or(now);
        let keep = MINUTE * match period.as_str() { "day" => 5, "year" => 60, _ => 15 };
        let mut found = vec![];
        for kind in ["energy", "self_consumption"] {
            let (from, to) = (stamp(begin), stamp(end));
            let mut query = vec![("kind", kind), ("period", period.as_str()), ("start_date", from.as_str()), ("end_date", to.as_str())];
            let zone = text(&info, "installation_time_zone");
            if !zone.is_empty() {
                query.push(("time_zone", zone));
            }
            let path = kit::address(&format!("/api/1/energy_sites/{site}/calendar_history"), &query);
            let answer = get(&mut session, &path, keep, self.trace).await?;
            found.push(answer["time_series"].clone());
        }
        screen["shares"] = found.pop().map(|shares| shares[0].clone()).unwrap_or_default();
        screen["entries"] = found.pop().unwrap_or_default();
        screen["batteries"] = info["components"]["battery_count"].clone();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "code" {
            return code_form(screen, view);
        }
        if screen["signedOut"] == true {
            return sign_in_form(screen, view);
        }
        let period = text(screen, "period");
        let label = PERIODS.iter().find(|(id, _)| *id == period).map_or("Today", |(_, name)| name);
        let mut actions: Vec<String> =
            PERIODS.iter().filter(|(id, _)| *id != period).map(|(id, name)| view.action(&format!("Show {name}"), "period", *id)).collect();
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Sign Out", "sign-out", Value::Null));
        let entries = kit::array(&screen["entries"]);
        if entries.is_empty() {
            return Page::new("Solar Production", kit::detail(&format!("## {label}\n\nTesla has no data for this period yet."), &[], actions));
        }
        let (steps, labels) = steps(entries, period, Local::now().date_naive());
        let all = total(&steps);
        let share = |name: &str| kit::number(&screen["shares"][name]);
        let own = share("solar").zip(share("battery")).map(|(solar, battery)| solar + battery);
        let mut markdown = format!("## {label}\n\n");
        if self.summary && period == "day" {
            markdown.push_str(&format!("{}\n\n", ui::escape_markdown(&summary(all, own))));
        }
        type Series = (&'static str, &'static str, &'static str, fn(&Energy) -> f64);
        let charts: [Series; 4] = [
            ("Solar", "#d99a08", "#d99a08", |e| e.solar),
            ("Home", "#3d86c6", "#3d86c6", |e| e.home),
            ("Powerwall", "#2fa565", "#8fcf5a", |e| e.discharged - e.charged),
            ("Grid", "#8b8f98", "#a36bd2", |e| e.grid),
        ];
        for (name, above, below, value) in charts {
            let values: Vec<f64> = steps.iter().map(value).collect();
            let peak = values.iter().fold(0.0, |most: f64, v| most.max(v.abs()));
            let drawn = Chart { values: &values, labels: &labels, above, below, bars: period != "day", peak: energy(peak) }.svg();
            markdown.push_str(&format!("### {name}\n\n![{name}]({})\n\n", kit::svg(&drawn)));
        }
        let powerwall = match kit::number(&screen["batteries"]) {
            Some(count) if count > 1.0 => format!("{count:.0} Powerwalls"),
            _ => "Powerwall".into(),
        };
        let percent = |value: Option<f64>| value.map_or_else(String::new, |v| format!("{v:.0}%"));
        let grid = match all.grid { net if net < 0.0 => "Net Sold to Grid", _ => "Net Bought From Grid" };
        let (gave, took) = (format!("{powerwall} Discharged"), format!("{powerwall} Charged"));
        let facts = [
            ("Self-Powered", percent(own)),
            ("From Solar", percent(share("solar"))),
            ("From Powerwall", percent(share("battery"))),
            ("From Grid", percent(own.map(|own| (100.0 - own).max(0.0)))),
            ("Solar Production", energy(all.solar)),
            ("Home Consumption", energy(all.home)),
            (gave.as_str(), energy(all.discharged)),
            (took.as_str(), energy(all.charged)),
            (grid, energy(all.grid.abs())),
        ];
        Page::new("Solar Production", kit::detail(&markdown, &facts, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "period" => {
                screen["period"] = data;
                Ok(After::Reload)
            }
            "sign-in" => self.sign_in(ctx, payload, screen).await,
            "connect" => self.connect(ctx, payload, screen).await,
            "sign-out" => {
                if !kit::confirm(ctx, "Sign Out of Tesla?", "The saved sign-in and application details are removed from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                secrets::remove(ctx, ACCOUNT.vault).await?;
                KEPT.lock().await.clear();
                tray::wake();
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

// ---------------------------------------------------------------- the menu

/// Below this many watts a flow counts as standing still.
const STILL: f64 = 50.0;

pub struct Solar;

fn live_menu(live: &Value) -> Menu {
    let watts = |name: &str| kit::number(&live[name]).unwrap_or(0.0);
    let (solar, battery, grid, home) = (watts("solar_power"), watts("battery_power"), watts("grid_power"), watts("load_power"));
    let charge = kit::number(&live["percentage_charged"]);
    let level = charge.map_or_else(String::new, |percent| format!(", Powerwall {percent:.0}%"));
    let mut menu = Menu::named(&format!("Solar {}{level}", power(solar)));
    menu.title = power(solar);
    menu.label("Now");
    menu.command(&format!("Solar: {}", power(solar)), "view-solar-production");
    if charge.is_some() {
        let flow = if battery > STILL {
            format!("giving {}", power(battery))
        } else if battery < -STILL {
            format!("charging with {}", power(-battery))
        } else {
            "standing by".into()
        };
        menu.command(&format!("Powerwall: {:.0}%, {flow}", charge.unwrap_or(0.0)), "view-solar-production");
    }
    let flow = if grid > STILL {
        format!("buying {}", power(grid))
    } else if grid < -STILL {
        format!("selling {}", power(-grid))
    } else {
        "idle".into()
    };
    menu.command(&format!("Grid: {flow}"), "view-solar-production");
    menu.command(&format!("Home: {}", power(home)), "view-solar-production");
    menu
}

impl Source for Solar {
    const KEY: &'static str = "menu-bar-status";
    const NAME: &'static str = "Solar Status";
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let trace = preferences["verboseLogging"] == true;
        let Some(mut session) = Session::open(ctx, ACCOUNT).await.map_err(|fault| fault.message)? else {
            let mut menu = Menu::named("Solar Status: not connected");
            menu.label("Tesla is not connected");
            menu.command("Connect Tesla", "view-solar-production");
            return Ok(Some(menu));
        };
        let live = async {
            let site = site(&mut session, trace).await?;
            get(&mut session, &format!("/api/1/energy_sites/{site}/live_status"), MINUTE, trace).await
        };
        live.await.map(|live| Some(live_menu(&live))).map_err(|fault: Fault| fault.message)
    }

    async fn clicked(_: &ExtensionContext, _: &Value, _: &Value) -> Result<(), String> {
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == Solar::KEY {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return tray::enable::<Solar>(ctx, &json!({"verboseLogging": preferences["verboseLogging"] == true})).await;
    }
    let app = Panels { summary: preferences["showTodaySummary"] != false, trace: preferences["verboseLogging"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at: &str, solar: f64, bought: f64, sold: f64) -> Value {
        json!({"timestamp": at, "consumer_energy_imported_from_solar": solar, "grid_energy_imported": bought, "grid_energy_exported_from_solar": sold,
               "battery_energy_imported_from_solar": 100, "battery_energy_exported": 40})
    }

    fn day(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn flows_add_up() {
        let one = Energy::of(&entry("2026-06-10T10:00:00+02:00", 500.0, 10.0, 30.0));
        assert_eq!(one, Energy { solar: 600.0, home: 500.0, discharged: 40.0, charged: 100.0, grid: -20.0 });
        assert_eq!(total(&[one, one]).solar, 1200.0);
        assert_eq!(Energy::of(&json!({"solar_energy_exported": "x"})), Energy::default());
    }

    #[test]
    fn entries_land_on_their_day_and_month() {
        let entries = [entry("2026-06-08T00:30:00-07:00", 1.0, 0.0, 0.0), entry("2026-06-10T23:30:00-07:00", 2.0, 0.0, 0.0), entry("2026-05-31T12:00:00-07:00", 4.0, 0.0, 0.0), json!({"timestamp": "bad"})];
        let homes = |period: &str| steps(&entries, period, day("2026-06-10")).0.iter().map(|e| e.home).collect::<Vec<_>>();
        assert_eq!(homes("week"), [1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!((homes("month").len(), homes("month")[9]), (30, 2.0));
        assert_eq!((homes("year")[4], homes("year")[5]), (4.0, 3.0));
        assert_eq!(steps(&[entry("2026-06-10T06:00:00Z", 1.0, 0.0, 0.0)], "day", day("2026-06-10")).1, ["06:00"]);
    }

    #[test]
    fn periods_begin_on_monday_the_first_and_january() {
        let today = day("2026-06-14");
        assert_eq!(["day", "week", "month", "year"].map(|p| start_of(p, today).to_string()), ["2026-06-14", "2026-06-08", "2026-06-01", "2026-01-01"]);
    }

    #[test]
    fn numbers_and_sentences() {
        assert_eq!((energy(999.0), energy(-1500.0), energy(2.5e6)), ("999 Wh".into(), "-1.5 kWh".into(), "2.5 MWh".into()));
        assert_eq!((power(49.6), power(5230.0)), ("50 W".into(), "5.2 kW".into()));
        let text = summary(Energy { solar: 5000.0, home: 4000.0, grid: -1000.0, ..Energy::default() }, Some(90.0));
        assert!(text.contains("made 5.0 kWh") && text.contains("90%") && text.contains("1.0 kWh more went to the grid") && !text.contains("Powerwall took"));
    }

    #[test]
    fn the_menu_names_directions() {
        let menu = |battery: f64, grid: f64| live_menu(&json!({"solar_power": 3210, "battery_power": battery, "grid_power": grid, "percentage_charged": 81.6}));
        assert_eq!(menu(0.0, 0.0).title, "3.2 kW");
        assert_eq!(menu(0.0, 0.0).tooltip, "Solar 3.2 kW, Powerwall 82%");
        assert!(menu(500.0, -51.0) != menu(-500.0, 51.0));
    }

    #[test]
    fn only_known_regions_get_the_token() {
        assert_eq!(region_of("https://evil.example"), REGIONS[0].0);
        assert_eq!(region_of(REGIONS[1].0), REGIONS[1].0);
    }
}
