//! BambooHR: who is out, the employee directory, time off balances and requests.
use crate::kit::{self, array, aside, icon, id, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

struct Bamboo {
    preferences: Value,
    command: String,
}

fn day(raw: &str) -> String {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_or_else(|_| ui::clean_line(raw, 40), |d| d.format("%b %-d, %Y").to_string())
}

fn span(start: &str, end: &str) -> String {
    if start == end || end.is_empty() { day(start) } else { format!("{} – {}", day(start), day(end)) }
}

fn days_left(today: NaiveDate) -> i64 {
    NaiveDate::from_ymd_opt(today.year(), 12, 31).map_or(0, |last| (last - today).num_days())
}

fn number(value: &Value) -> f64 {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite()).unwrap_or(0.0)
}

fn used(row: &Value) -> String {
    let (amount, units) = (show(&row["usedYearToDate"]), text(row, "units"));
    if units == "hours" {
        return format!("{amount} hours ({:.2} days)", number(&row["usedYearToDate"]) / 8.0);
    }
    format!("{amount} {units}")
}

/// A `mailto:` or `tel:` address that cannot carry anything but the contact itself.
fn contact(kind: &str, value: &str) -> Option<String> {
    let value = value.trim();
    if kind == "mail" {
        return kit::is_email(value).then(|| format!("mailto:{value}"));
    }
    let digits: String = value.chars().filter(char::is_ascii_digit).take(20).collect();
    let plus = if value.starts_with('+') { "+" } else { "" };
    (digits.len() >= 3).then(|| format!("tel:{plus}{digits}"))
}

fn person_words(row: &Value) -> String {
    ["displayName", "firstName", "lastName", "preferredName", "jobTitle", "department", "division", "location", "workEmail"]
        .map(|key| text(row, key))
        .join(" ")
}

/// A row for an employee. `side` is shown at its right edge.
fn person(view: &mut View, person: &Value, row_id: &str, side: &str, again: &str) -> Value {
    let first = [text(person, "preferredName"), text(person, "firstName")].into_iter().find(|s| !s.is_empty()).unwrap_or("Employee");
    let full = ui::clean_line(&format!("{first} {}", text(person, "lastName")), 200);
    let (mail, phone) = (text(person, "workEmail"), text(person, "workPhone"));
    let mut actions = vec![];
    if contact("mail", mail).is_some() {
        actions.push(view.action(&format!("Email {full}"), "contact", json!({"kind": "mail", "value": mail})));
        actions.push(kit::copy(view, "Copy Email Address", mail, "Email address copied"));
    }
    if contact("phone", phone).is_some() {
        actions.push(view.action(&format!("Call {full}"), "contact", json!({"kind": "phone", "value": phone})));
    }
    if let Some(link) = web::safe_link(text(person, "linkedIn")) {
        actions.push(view.action("Open LinkedIn Profile", "open", link));
    }
    actions.push(again.to_owned());
    let photo = web::safe_link(text(person, "photoUrl"));
    let name = [text(person, "displayName"), &full].into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_owned();
    let mut item = Row {
        id: row_id,
        title: &name,
        icon: photo.as_ref().map_or_else(|| icon("person", "SecondaryText"), |url| json!({"source": url})),
        accessories: vec![kit::note(ui::clean_line(side, 100))],
        actions,
        ..Row::default()
    }
    .build();
    let picture = photo.map(|url| format!("![Photo]({})", url.replace('(', "%28").replace(')', "%29"))).unwrap_or_default();
    let with_pronouns = [full.as_str(), text(person, "pronouns")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    aside(&mut item, &picture, &[
        ("Name", with_pronouns),
        ("Title", show(&person["jobTitle"])),
        ("Department", show(&person["department"])),
        ("Division", show(&person["division"])),
        ("Location", show(&person["location"])),
        ("Supervisor", show(&person["supervisor"])),
        ("Email", mail.into()),
        ("Phone", phone.into()),
        ("Phone extension", show(&person["workPhoneExtension"])),
        ("LinkedIn", show(&person["linkedIn"])),
    ]);
    item
}

fn status_color(status: &str) -> &'static str {
    match status {
        "approved" => "green",
        "canceled" | "cancelled" => "blue",
        "denied" => "red",
        _ => "yellow",
    }
}

impl Bamboo {
    fn company(&self) -> Result<String, Fault> {
        let raw = kit::setting(&self.preferences, "bamboo_subdomain", "Subdomain", "It is the part before .bamboohr.com in your BambooHR address.")?;
        kit::subdomain(&raw, "bamboohr.com").ok_or_else(|| Fault::setup("Subdomain Not Valid", "Enter only the part before .bamboohr.com, for example company-name.", None))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let company = self.company()?;
        let key = kit::setting(&self.preferences, "bamboo_api_key", "API Key", "Create one under API Keys in your BambooHR account menu.")?;
        let login = format!("Basic {}", STANDARD.encode(format!("{key}:x")));
        let url = format!("https://api.bamboohr.com/api/gateway.php/{company}/v1/{path}");
        let request = || web::Request::get(&url).header("Accept", "application/json").header("Authorization", &login);
        let reply = kit::read(request).await?;
        if reply.status == 404 {
            return Err(Fault::setup("Not Found", "BambooHR does not know this company or user. Check the subdomain and the user ID.", None));
        }
        kit::answer(reply, &[&key, &login])
    }

    fn draw_out(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let rows = array(&screen["rows"]);
        let children: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let until = format!("until {}", day(text(entry, "end")));
                let row_id = format!("out-{index}");
                if entry["person"].is_object() {
                    return person(view, &entry["person"], &row_id, &until, &again);
                }
                // A company holiday, or somebody the directory does not show.
                let mut item = Row {
                    id: &row_id,
                    title: text(entry, "name"),
                    icon: icon("calendar", "SecondaryText"),
                    accessories: vec![kit::note(until)],
                    actions: vec![again.clone()],
                    ..Row::default()
                }
                .build();
                aside(&mut item, "", &[
                    ("Name", show(&entry["name"])),
                    ("Kind", if entry["type"] == "holiday" { "Company holiday".into() } else { "Time off".into() }),
                    ("When", span(text(entry, "start"), text(entry, "end"))),
                    ("Employee details", show(&screen["note"])),
                ]);
                item
            })
            .collect();
        let any = !children.is_empty();
        let children = if any {
            let people = if rows.len() == 1 { "1 entry".into() } else { format!("{} entries", rows.len()) };
            vec![ui::section(&format!("Out today: {people}"), children)]
        } else {
            kit::rows_or(vec![], "Nobody Is Out Today", "Everyone you can see is at work.", &[again])
        };
        Page::new("Who's Out Today", kit::list(children, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search people"})))
    }

    fn draw_directory(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let (rows, more) = kit::matching(screen, person_words);
        let children: Vec<Value> = rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| person(view, row, &format!("employee-{}-{index}", id(&row["id"])), text(row, "jobTitle"), &again))
            .collect();
        let any = !children.is_empty();
        let children = kit::rows_or(children, "No Employees", "Nobody in the directory matches.", &[again]);
        let mut props = kit::local("Search by name, title, department or place", more);
        props["isShowingDetail"] = json!(any);
        Page::new(format!("Employee Directory ({})", array(&screen["rows"]).len()), kit::list(children, props))
    }

    fn draw_balances(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let company = self.company().unwrap_or_default();
        let children: Vec<Value> = array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let name = text(row, "name");
                let request = view.action(&format!("Request {}", ui::clean_line(name, 80)), "open", format!("https://{company}.bamboohr.com/app/time_off/requests/create"));
                Row {
                    id: &format!("balance-{index}"),
                    title: name,
                    subtitle: &format!("Balance: {} {}", show(&row["balance"]), text(row, "units")),
                    icon: icon("calendar", "SecondaryText"),
                    accessories: vec![kit::note(format!("Used: {}", used(row)))],
                    actions: vec![request, again.clone()],
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = if children.is_empty() {
            kit::rows_or(children, "No Time Off Policies", "BambooHR lists no time off for this user.", &[again])
        } else {
            let left = days_left(Local::now().date_naive());
            let word = if left == 1 { "day" } else { "days" };
            vec![ui::section(&format!("{left} {word} left in this calendar year"), children)]
        };
        Page::new("PTO Calculator", kit::list(children, json!({"searchBarPlaceholder": "Search time off"})))
    }

    fn draw_requests(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let company = self.company().unwrap_or_default();
        let children = array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let (status, kind) = (text(&row["status"], "status"), show(&row["type"]["name"]));
                let mut actions = vec![];
                if row["actions"]["view"] == true {
                    let page = format!("https://{company}.bamboohr.com/employees/pto/?id={}", enc(&id(&row["employeeId"])));
                    actions.push(view.action("View Request in BambooHR", "open", page));
                }
                actions.push(again.clone());
                let amount = format!("{} {}", show(&row["amount"]["amount"]), show(&row["amount"]["unit"]));
                Row {
                    id: &format!("request-{index}"),
                    title: text(row, "name"),
                    subtitle: &span(text(row, "start"), text(row, "end")),
                    icon: icon("calendar", status_color(status)),
                    accessories: vec![kit::note(kind.clone()), kit::note(amount.trim()), tag(kit::title_case(status), status_color(status))],
                    keywords: vec![kind, status.to_owned()],
                    actions,
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Time Off Ahead", "There are no requests for the rest of this year.", &[again]);
        Page::new("Upcoming PTO", kit::list(children, json!({"searchBarPlaceholder": "Search requests"})))
    }
}

impl App for Bamboo {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command, "local": self.command == "index"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let today = Local::now().date_naive();
        let rows = match self.command.as_str() {
            "index" => kit::listed(&self.get("employees/directory").await?, "/employees")?,
            "outToday" => {
                let path = format!("time_off/whos_out?start={today}&end={today}");
                let (out, directory) = tokio::join!(self.get(&path), self.get("employees/directory"));
                let mut out = kit::listed(&out?, "")?;
                screen["note"] = Value::Null;
                match directory {
                    Ok(directory) => {
                        for entry in out.iter_mut().filter(|entry| entry.is_object()) {
                            let wanted = id(&entry["employeeId"]);
                            let found = array(&directory["employees"]).iter().find(|e| !wanted.is_empty() && id(&e["id"]) == wanted);
                            entry["person"] = found.cloned().unwrap_or_default();
                        }
                    }
                    // Many companies hide the directory. The names are known without it.
                    Err(fault) => screen["note"] = json!(format!("Not available: {}", fault.message)),
                }
                out
            }
            "ptoCalculator" => {
                let user = kit::setting(&self.preferences, "bamboo_user_id", "User ID", "The calculator needs your BambooHR user ID. It is the number in the address of your own profile page.")?;
                kit::listed(&self.get(&format!("employees/{}/time_off/calculator", enc(&user))).await?, "")?
            }
            _ => kit::listed(&self.get(&format!("time_off/requests/?start={today}&end={}-12-31", today.year())).await?, "")?,
        };
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match self.command.as_str() {
            "index" => Self::draw_directory(screen, view),
            "outToday" => Self::draw_out(screen, view),
            "ptoCalculator" => self.draw_balances(screen, view),
            _ => self.draw_requests(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        if verb == "contact" {
            let target = contact(text(&data, "kind"), text(&data, "value")).ok_or("That contact cannot be opened")?;
            ui::checked(sdk::open(ctx, &target).await?, "Tezbar could not open the contact")?;
        }
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Bamboo { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_carry_nothing_else() {
        assert_eq!(contact("mail", "anna@example.com").as_deref(), Some("mailto:anna@example.com"));
        for bad in ["", "a@b.c?bcc=x@y.z"] {
            assert_eq!(contact("mail", bad), None, "{bad}");
        }
        assert_eq!(contact("phone", "+1 (555) 010-99").as_deref(), Some("tel:+155501099"));
        assert_eq!(contact("phone", "ext"), None);
    }

    #[test]
    fn balances_and_dates_read_well() {
        assert_eq!(used(&json!({"usedYearToDate": "12", "units": "hours"})), "12 hours (1.50 days)");
        assert_eq!(used(&json!({"usedYearToDate": 3, "units": "days"})), "3 days");
        assert_eq!(used(&json!({"usedYearToDate": "x", "units": "hours"})), "x hours (0.00 days)");
        assert_eq!(days_left(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()), 0);
        assert_eq!(days_left(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()), 364);
        assert_eq!(span("2026-03-01", "2026-03-01"), "Mar 1, 2026");
        assert_eq!(span("2026-03-01", "когда-то"), "Mar 1, 2026 – когда-то");
    }
}
