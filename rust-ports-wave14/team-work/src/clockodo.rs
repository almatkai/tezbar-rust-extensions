//! Clockodo: start and stop the clock, recent entries, the week and links to the web app.
use crate::kit::{self, array, icon, id, note, refresh, show, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://my.clockodo.com/api";
const SITE: &str = "https://my.clockodo.com";
const CACHE: &str = "cache";
/// Projects, customers and services rarely change.
const CACHE_SECONDS: i64 = 12 * 60 * 60;
const MAX_PAGES: u64 = 50;

struct Clockodo {
    preferences: Value,
    command: String,
}

fn utc(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn duration(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The first moment of a local day. Midnight can be missing when the clocks change.
fn midnight(day: NaiveDate) -> DateTime<Utc> {
    let start = day.and_time(NaiveTime::MIN);
    (0..3)
        .find_map(|hours| Local.from_local_datetime(&(start + Duration::hours(hours))).earliest())
        .map_or_else(|| start.and_utc(), |at| at.with_timezone(&Utc))
}

/// Sunday to Saturday around `today`.
fn week(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let first = today - Duration::days(i64::from(today.weekday().num_days_from_sunday()));
    (first, first + Duration::days(6))
}

/// What a new clock may use of an entry's billability: "not available" is left out, and
/// "already billed" becomes billable.
fn billable(value: &Value) -> Option<i64> {
    match value.as_i64()? {
        -1 => None,
        2 => Some(1),
        other => Some(other),
    }
}

fn clock_body(source: &Value) -> Value {
    let mut body = json!({});
    for key in ["customers_id", "projects_id", "services_id", "text"] {
        if !source[key].is_null() && source[key] != "" {
            body[key] = source[key].clone();
        }
    }
    if let Some(value) = billable(&source["billable"]) {
        body["billable"] = json!(value);
    }
    body
}

fn name_of(rows: &Value, wanted: &Value) -> Option<String> {
    let wanted = id(wanted);
    let row = array(rows).iter().find(|r| !wanted.is_empty() && id(&r["id"]) == wanted)?;
    Some(show(&row["name"]))
}

impl Clockodo {
    fn login(&self) -> Result<(String, String), Fault> {
        let mail = kit::setting(&self.preferences, "accountEmail", "Account Email", "Clockodo needs the email address of your account.")?;
        let key = kit::setting(&self.preferences, "apiToken", "API Token", "You find it at my.clockodo.com under Personal data.")?;
        if [&mail, &key].iter().any(|s| !s.is_ascii() || s.chars().any(char::is_control)) {
            return Err(Fault::setup("Account Not Valid", "The email address or the API token has characters that cannot be sent.", None));
        }
        Ok((mail, key))
    }

    fn request(login: &(String, String), method: Method, path: &str) -> web::Request {
        web::Request::new(method, format!("{API}{path}"))
            .header("Accept", "application/json")
            .header("X-ClockodoApiUser", &login.0)
            .header("X-ClockodoApiKey", &login.1)
            // Clockodo requires the name of the program and a contact address of its user.
            .header("X-Clockodo-External-Application", format!("Tezbar;{}", login.0))
            .header("X-ClockodoEnableIsoUtcDateTimes", "1")
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        let login = self.login()?;
        let path = if query.is_empty() { path.to_owned() } else { format!("{path}?{}", kit::query(query)) };
        kit::answer(kit::read(|| Self::request(&login, Method::GET, &path)).await?, &[&login.1])
    }

    async fn change(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let login = self.login()?;
        let mut request = Self::request(&login, method, path);
        if !body.is_null() {
            request = request.body(web::Body::Json(body));
        }
        kit::answer(kit::write(request).await?, &[&login.1])
    }

    async fn all(&self, path: &str, query: &[(&str, &str)], pointer: &str) -> Result<Vec<Value>, Fault> {
        let mut rows = vec![];
        for page in 1..=MAX_PAGES {
            let number = page.to_string();
            let query = [query, &[("page", number.as_str())]].concat();
            let body = self.get(path, &query).await?;
            rows.extend(kit::listed(&body, pointer)?);
            if body["paging"]["count_pages"].as_u64().unwrap_or(1) <= page {
                break;
            }
        }
        Ok(rows)
    }

    /// `projects`, `customers`, `services` or `me`, kept for some hours.
    async fn cached(&self, ctx: &ExtensionContext, name: &'static str) -> Result<Value, Fault> {
        let (account, now) = (self.login()?.0, Utc::now().timestamp());
        let saved = sdk::read_store(ctx, CACHE).await.unwrap_or_default();
        let age = now - saved[name]["at"].as_i64().unwrap_or(0);
        if saved["account"] == account && (0..CACHE_SECONDS).contains(&age) {
            return Ok(saved[name]["data"].clone());
        }
        let keep = |rows: Vec<Value>| -> Value {
            rows.iter().map(|r| json!({"id": r["id"], "name": r["name"], "customers_id": r["customers_id"]})).collect()
        };
        let active = [("filter[active]", "true")];
        let data = match name {
            "projects" => keep(self.all("/v4/projects", &active, "/data").await?),
            "customers" => keep(self.all("/v3/customers", &active, "/data").await?),
            "services" => keep(self.all("/v4/services", &active, "/data").await?),
            _ => {
                let me = self.get("/v4/users/me", &[]).await?;
                if id(&me["data"]["id"]).is_empty() {
                    return Err("Clockodo did not say who you are".into());
                }
                json!({"id": me["data"]["id"]})
            }
        };
        let entry = json!({"at": now, "data": data});
        // Without the cache the next call simply asks again.
        let _ = sdk::update_store(ctx, CACHE, move |store| {
            if store["account"] != account {
                *store = json!({"account": account});
            }
            store[name] = entry;
            Ok(())
        })
        .await;
        Ok(data)
    }

    async fn stop(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        let clock = self.get("/v2/clock", &[]).await?;
        let entry = id(&clock["running"]["id"]);
        if entry.is_empty() {
            return Ok(sdk::no_view("No clock is running"));
        }
        let what = show(&clock["running"]["text"]);
        let message = if what.is_empty() { "The time since the start is saved as an entry.".into() } else { format!("The time since the start is saved as an entry: {what}") };
        if !kit::confirm(ctx, "Stop the running clock?", &message, "Stop Clock").await? {
            return Ok(sdk::no_view("The clock keeps running"));
        }
        self.change(Method::DELETE, &format!("/v2/clock/{}", enc(&entry)), Value::Null).await?;
        Ok(sdk::no_view("Clock stopped"))
    }

    /// The commands without a screen.
    async fn quiet(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        let (page, said) = match self.command.as_str() {
            "stop-clock" => return self.stop(ctx).await,
            "clear-caches" => {
                sdk::update_store(ctx, CACHE, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                return Ok(sdk::no_view("Caches cleared"));
            }
            "open-reports" => (format!("{SITE}/projects/"), "Project reports opened"),
            "open-my-timetable" => (format!("{SITE}/entries/"), "Timetable opened"),
            _ => {
                let me = self.cached(ctx, "me").await?;
                (format!("{SITE}/userreport/userreport/?usersId={}", enc(&id(&me["id"]))), "Report opened")
            }
        };
        ui::open_url(ctx, &page).await?;
        Ok(sdk::no_view(said))
    }

    fn draw_projects(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let words = |row: &Value| format!("{} {}", text(row, "name"), text(row, "customer"));
        let (rows, more) = kit::matching(screen, words);
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for row in rows {
            let customer = text(row, "customer");
            let report = format!("{SITE}/projects/{}/", enc(&id(&row["id"])));
            let actions = vec![
                view.action("Select Service", "push", json!({"name": "services", "project": row})),
                view.action("Open Project Report", "open", report),
                again.clone(),
            ];
            let item = Row { id: &format!("project-{}", id(&row["id"])), title: text(row, "name"), icon: icon("folder", "SecondaryText"), actions, ..Row::default() }.build();
            match sections.last_mut().filter(|(name, _)| name == customer) {
                Some((_, items)) => items.push(item),
                None => sections.push((customer.to_owned(), vec![item])),
            }
        }
        let children = sections.into_iter().map(|(name, items)| ui::section(&name, items)).collect();
        let children = kit::rows_or(children, "No Projects", "There is no matching active project in Clockodo.", &[again]);
        Page::new("Start Clock", kit::list(children, kit::local("Search projects and customers", more)))
    }

    fn draw_services(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|service| {
                let next = json!({"name": "details", "project": screen["project"], "service": service});
                let actions = vec![view.action("Continue", "push", next), again.clone()];
                Row { id: &format!("service-{}", id(&service["id"])), title: text(service, "name"), icon: icon("gear", "SecondaryText"), actions, ..Row::default() }.build()
            })
            .collect();
        let children = kit::rows_or(children, "No Services", "There is no active service in Clockodo.", &[again]);
        Page::new(format!("Service for {}", show(&screen["project"]["name"])), kit::list(children, json!({"searchBarPlaceholder": "Search services"})))
    }

    fn draw_details(screen: &Value, view: &mut View) -> Page {
        let start = view.submit("Start Clock", "start-new", Value::Null);
        let about = format!("{} · {}", show(&screen["project"]["name"]), show(&screen["service"]["name"]));
        let fields = vec![
            kit::describe("Tracking", &about),
            kit::field("TextArea", "text", "Text", screen, json!(""), json!({"placeholder": "What are you working on?", "info": "You can also enter the address of a GitHub issue"})),
        ];
        Page::new("Start Clock", kit::form(fields, vec![start]))
    }

    fn draw_entries(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let children = array(&screen["rows"])
            .iter()
            .map(|entry| {
                let running = entry["time_until"].is_null();
                let seconds = entry["duration"].as_i64().unwrap_or_else(|| {
                    kit::when(text(entry, "time_since")).map_or(0, |since| (Utc::now() - since).num_seconds())
                });
                let project = show(&entry["project"]);
                let customer = show(&entry["customer"]);
                let title = show(&entry["text"]);
                Row {
                    id: &format!("entry-{}", id(&entry["id"])),
                    title: if title.is_empty() { "No description" } else { &title },
                    subtitle: if project.is_empty() { "No project" } else { &project },
                    icon: if running { icon("clock", "green") } else { icon("circle", "SecondaryText") },
                    accessories: vec![
                        note(if running { "Running" } else { "" }),
                        note(if customer.is_empty() { "Unknown customer" } else { &customer }),
                        note(duration(seconds)),
                    ],
                    keywords: vec![customer.clone()],
                    actions: vec![view.action("Start Clock", "start-again", clock_body(entry)), again.clone()],
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Recent Entries", "No time was tracked in the last three days.", &[again]);
        Page::new("Recent Entries", kit::list(children, json!({"searchBarPlaceholder": "Search entries"})))
    }

    fn draw_week(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let rows = array(&screen["rows"]);
        let open = view.action("Open My Timetable", "open", format!("{SITE}/entries/"));
        let mut total = 0;
        let children: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let seconds = group["duration"].as_i64().unwrap_or(0);
                total += seconds;
                let day = group_day(group);
                let title = day.map_or_else(|| show(&group["name"]), |d| d.format("%A, %B %-d").to_string());
                Row { id: &format!("day-{index}"), title: &title, icon: icon("calendar", "SecondaryText"), accessories: vec![note(duration(seconds))], actions: vec![open.clone(), again.clone()], ..Row::default() }.build()
            })
            .collect();
        let children = if children.is_empty() {
            kit::rows_or(children, "No Entries This Week", "No time was tracked in this week.", &[open, again])
        } else {
            vec![ui::section(&format!("This week: {}", duration(total)), children)]
        };
        Page::new("Week Overview", kit::list(children, json!({"searchBarPlaceholder": "Search days"})))
    }
}

fn group_day(group: &Value) -> Option<NaiveDate> {
    [text(group, "name"), text(group, "group")].into_iter().find_map(|raw| NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok())
}

impl App for Clockodo {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command, "local": self.command == "start-clock"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let rows = match text(screen, "name") {
            "start-clock" => {
                let mut projects = self.cached(ctx, "projects").await?;
                let customers = self.cached(ctx, "customers").await?;
                let mut rows = projects.as_array_mut().map(std::mem::take).unwrap_or_default();
                for row in rows.iter_mut().filter(|row| row.is_object()) {
                    row["customer"] = json!(name_of(&customers, &row["customers_id"]).unwrap_or_else(|| "Unknown customer".into()));
                }
                rows.sort_by_cached_key(|r| (text(r, "customer").to_lowercase(), text(r, "name").to_lowercase()));
                rows
            }
            "services" => array(&self.cached(ctx, "services").await?).to_vec(),
            "get-recent-entries" => {
                let me = id(&self.cached(ctx, "me").await?["id"]);
                let now = Utc::now();
                let (since, until) = (utc(now - Duration::days(3)), utc(now));
                let query = [("time_since", since.as_str()), ("time_until", &until), ("filter[users_id]", &me)];
                let mut rows = self.all("/v2/entries", &query, "/entries").await?;
                // Lump sums have no clock to start again.
                rows.retain(|r| r["type"] == 1);
                rows.sort_by_key(|r| std::cmp::Reverse(kit::when(text(r, "time_since"))));
                rows.truncate(300);
                let projects = self.cached(ctx, "projects").await?;
                let customers = self.cached(ctx, "customers").await?;
                for row in &mut rows {
                    row["project"] = json!(name_of(&projects, &row["projects_id"]));
                    row["customer"] = json!(name_of(&customers, &row["customers_id"]));
                }
                rows
            }
            "week-overview" => {
                let me = id(&self.cached(ctx, "me").await?["id"]);
                let (first, last) = week(Local::now().date_naive());
                let (since, until) = (utc(midnight(first)), utc(midnight(last + Duration::days(1)) - Duration::seconds(1)));
                let query = [("time_since", since.as_str()), ("time_until", &until), ("grouping[]", "day"), ("filter[users_id]", &me)];
                let mut rows = kit::listed(&self.get("/v2/entrygroups", &query).await?, "/groups")?;
                rows.sort_by_key(group_day);
                rows
            }
            _ => return Ok(()),
        };
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "start-clock" => Self::draw_projects(screen, view),
            "services" => Self::draw_services(screen, view),
            "details" => Self::draw_details(screen, view),
            "week-overview" => Self::draw_week(screen, view),
            _ => Self::draw_entries(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "start-new" => {
                kit::typed(screen, payload);
                let (project, service) = (&screen["project"], &screen["service"]);
                let body = clock_body(&json!({
                    "projects_id": project["id"], "customers_id": project["customers_id"], "services_id": service["id"],
                    "text": ui::bounded(text(&payload["formValues"], "text").trim(), 10_000),
                }));
                self.change(Method::POST, "/v2/clock", body).await?;
                Ok(After::Home("Clock Started".into(), show(&project["name"])))
            }
            "start-again" => {
                let said = show(&data["text"]);
                self.change(Method::POST, "/v2/clock", data).await?;
                Ok(After::Changed("Clock Started".into(), said))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Clockodo { preferences: payload["preferences"].clone(), command: command.into() };
    if matches!(command, "start-clock" | "get-recent-entries" | "week-overview") {
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    app.quiet(ctx).await.map_err(|fault| fault.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_count_past_a_day() {
        assert_eq!(duration(59), "00:00");
        assert_eq!(duration(3661), "01:01");
        assert_eq!(duration(100_000), "27:46");
        assert_eq!(duration(-5), "00:00");
    }

    #[test]
    fn a_week_starts_on_sunday() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        for today in [day(1), day(4), day(7)] {
            assert_eq!(week(today), (day(1), day(7)));
        }
    }

    #[test]
    fn a_restarted_clock_uses_only_what_clockodo_accepts() {
        let entry = json!({"id": 9, "customers_id": 1, "projects_id": null, "services_id": 3, "text": "Привет", "billable": 2});
        assert_eq!(clock_body(&entry), json!({"customers_id": 1, "services_id": 3, "text": "Привет", "billable": 1}));
        assert_eq!(clock_body(&json!({"billable": -1, "text": ""})), json!({}));
        assert_eq!(billable(&json!(0)), Some(0));
    }

    #[test]
    fn groups_find_their_day() {
        assert_eq!(group_day(&json!({"name": "2026-03-05"})), NaiveDate::from_ymd_opt(2026, 3, 5));
        assert_eq!(group_day(&json!({"name": "Четверг", "group": "2026-03-05"})), NaiveDate::from_ymd_opt(2026, 3, 5));
        assert_eq!(group_day(&json!({})), None);
    }
}
