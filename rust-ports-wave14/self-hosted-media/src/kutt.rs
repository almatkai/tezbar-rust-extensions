//! Kutt: creates, finds, changes and deletes short links and shows who visited them.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const NAME: &str = "Kutt";
const PAGE: u64 = 50;

struct Server {
    base: String,
    key: String,
}

struct Kutt {
    server: Result<Server, Fault>,
    command: String,
}

/// The service lost kutt.it, still the default of this setting, to a stranger. Its own README
/// says to use kutt.to instead, so the key must never go to the old address.
fn current(base: &str) -> &str {
    match url::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_owned)).as_deref() {
        Some("kutt.it" | "www.kutt.it") => "https://kutt.to",
        _ => base,
    }
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = kit::base_address(text(&payload["preferences"], "kutt_url"), NAME)?;
        Ok(Self { base: current(&base).to_owned(), key: kit::credential(payload, "api_key", "API key", NAME)? })
    }

    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = Request::new(method, format!("{}/api/v2/{path}", self.base)).allow_http().header("X-API-KEY", &self.key).header("Accept", "application/json");
        kit::json(request.body(body.map_or(Body::Empty, Body::Json)), NAME, &[&self.key]).await
    }
}

fn link_row(raw: &Value) -> Option<Value> {
    let id = kit::id(&raw["id"]);
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "address": text(raw, "address"), "link": text(raw, "link"), "target": text(raw, "target"),
            "description": raw["description"].as_str().unwrap_or_default(), "visits": raw["visit_count"].as_u64().unwrap_or(0),
            "created": text(raw, "created_at"), "expires": raw["expire_in"].as_str(), "password": raw["password"] == true, "banned": raw["banned"] == true,
        })
    })
}

/// "2 days", "30 minutes" or "1.5h"; at least one minute.
fn expiry(raw: &str) -> bool {
    let raw = raw.trim().to_lowercase();
    let split = raw.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    let minutes = match unit.trim() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0 / 60.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 1.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60.0,
        "d" | "day" | "days" => 1440.0,
        "w" | "week" | "weeks" => 10080.0,
        "y" | "yr" | "yrs" | "year" | "years" => 525_960.0,
        _ => return false,
    };
    number.parse::<f64>().is_ok_and(|n| n * minutes >= 1.0)
}

/// Checks the fields the way the server does. Empty ones are not sent.
fn check(payload: &Value, address: &str) -> Result<Value, Vec<(&'static str, String)>> {
    let mut body = json!({});
    let mut wrong = vec![];
    let target = kit::given(payload, "target");
    if target.is_empty() {
        wrong.push(("target", "Enter the address to shorten".to_owned()));
    } else if target.chars().count() > 2040 {
        wrong.push(("target", "The address may have up to 2040 characters".to_owned()));
    }
    let custom = kit::given(payload, "customurl");
    if custom.chars().count() > 64 {
        wrong.push(("customurl", "The custom address may have up to 64 characters".to_owned()));
    }
    let password = text(&payload["formValues"], "password").to_owned();
    if !password.is_empty() && !(3..=64).contains(&password.chars().count()) {
        wrong.push(("password", "The password needs 3 to 64 characters".to_owned()));
    }
    let expires = kit::given(payload, "expire_in");
    if !expires.is_empty() && !expiry(&expires) {
        wrong.push(("expire_in", "Write it as 30 minutes, 2 hours or 7 days".to_owned()));
    }
    for (key, value) in [("target", target), (address, custom), ("password", password), ("expire_in", expires), ("description", kit::given(payload, "description"))] {
        if !value.is_empty() {
            body[key] = json!(value);
        }
    }
    if wrong.is_empty() { Ok(body) } else { Err(wrong) }
}

const PERIODS: [(&str, &str, &str); 4] =
    [("lastYear", "Last Year", "month"), ("lastMonth", "Last Month", "day"), ("lastWeek", "Last Week", "day"), ("lastDay", "Last Day", "hour")];

/// The newest interval comes last in `views`.
fn views_table(views: &[Value], unit: &str) -> String {
    let most = views.iter().filter_map(Value::as_u64).max().unwrap_or(0).max(1);
    let mut out = String::from("| When | Views | |\n|---|---:|---|\n");
    for (ago, value) in views.iter().rev().take(60).enumerate() {
        let number = value.as_u64().unwrap_or(0);
        let when = match ago {
            0 => format!("This {unit}"),
            1 => format!("1 {unit} ago"),
            _ => format!("{ago} {unit}s ago"),
        };
        let bar = "\u{2588}".repeat((number * 20).div_ceil(most).min(20) as usize);
        out.push_str(&format!("| {when} | {number} | {bar} |\n"));
    }
    out
}

fn names_table(rows: &[Value]) -> String {
    let mut out = String::from("| Name | Views |\n|---|---:|\n");
    for row in rows.iter().take(100) {
        out.push_str(&format!("| {} | {} |\n", ui::escape_markdown(&ui::clean_line(text(row, "name"), 200)), row["value"].as_u64().unwrap_or(0)));
    }
    if rows.is_empty() { "Nothing recorded.".into() } else { out }
}

impl Kutt {
    fn server(&self) -> Result<&Server, Fault> {
        self.server.as_ref().map_err(Clone::clone)
    }

    fn draw_links(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|row| {
                let ids = vec![
                    kit::button(view, "Copy Short Link", "copy", json!({"text": row["link"], "said": "Short link copied"}), "c"),
                    view.action("View Statistics", "push", json!({"view": "stats", "link": row, "period": "lastYear"})),
                    view.action("Open Target", "open", row["target"].clone()),
                    kit::button(view, "Edit Link", "push", json!({"view": "form", "link": row}), "e"),
                    kit::button(view, "Create Link", "push", json!({"view": "form"}), "n"),
                    kit::danger(view, "Delete Link", "delete", row.clone()),
                    kit::refresh(view),
                ];
                Row {
                    id: text(row, "id"),
                    title: text(row, "target"),
                    subtitle: text(row, "link"),
                    icon: kit::icon("Link", "SecondaryText"),
                    accessories: vec![
                        kit::note(ui::clean_line(text(row, "description"), 60)),
                        kit::note(if row["password"] == true { "Password" } else { "" }),
                        kit::tag(if row["banned"] == true { "Banned" } else { "" }, "Red"),
                        kit::note(kit::count(row["visits"].as_u64().unwrap_or(0), "visit")),
                        kit::note(kit::stamp(text(row, "created"))),
                    ],
                    actions: ids,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        if rows.is_empty() {
            let ids = [view.action("Create Link", "push", json!({"view": "form"})), kit::refresh(view)];
            let searched = !text(screen, "query").is_empty();
            rows.push(kit::nothing(if searched { "Nothing Found" } else { "No Links" }, "Your short links appear here.", &ids));
        }
        Page::new("Links", kit::paged(kit::list(rows, kit::server_search("Search links")), screen))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let link = &screen["link"];
        let edit = link.is_object();
        let title = if edit { "Edit Link" } else { "Create Link" };
        let submit = view.submit(if edit { "Save Changes" } else { "Create Link" }, "save", Value::Null);
        let field = |kind: &str, id: &str, title: &str, default: &str, hint: &str| {
            kit::field(kind, id, title, screen, json!(default), json!({"placeholder": hint}))
        };
        let mut fields = vec![
            field("TextField", "target", "Target URL", text(link, "target"), "https://example.com/a/long/address"),
            field("TextField", "customurl", "Custom Address", text(link, "address"), "Empty: Kutt picks one"),
            field("PasswordField", "password", "Password", "", if link["password"] == true { "Empty: the password is removed" } else { "Optional" }),
            field("TextField", "expire_in", "Expires In", "", "2 days"),
            field("TextField", "description", "Description", text(link, "description"), "Optional"),
        ];
        if edit {
            let mut hints = vec!["An empty field keeps its value. Kutt cannot remove a description or an expiry again."];
            if link["password"] == true {
                hints.push("Kutt removes the password unless you type it again.");
            }
            fields.push(kit::describe("", &hints.join(" ")));
        }
        Page::new(title, kit::form(fields, vec![submit]))
    }

    fn draw_stats(&self, screen: &Value, view: &mut View) -> Page {
        let period = PERIODS.iter().find(|(key, _, _)| *key == text(screen, "period")).unwrap_or(&PERIODS[0]);
        let data = &screen["stats"][period.0];
        let mut row = |id: &str, title: &str, markdown: String| {
            let actions = vec![kit::copy(view, "Copy Short Link", text(&screen["link"], "link"), "Short link copied"), kit::refresh(view)];
            let mut item = Row { id, title, actions, ..Row::default() }.build();
            kit::aside(&mut item, &markdown, &[]);
            item
        };
        let total = data["total"].as_u64().unwrap_or(0);
        let stats = &data["stats"];
        let rows = vec![
            row("views", &kit::count(total, "view"), views_table(kit::array(&data["views"]), period.2)),
            row("browser", "Browsers", names_table(kit::array(&stats["browser"]))),
            row("os", "Systems", names_table(kit::array(&stats["os"]))),
            row("country", "Countries", names_table(kit::array(&stats["country"]))),
            row("referrer", "Referrers", names_table(kit::array(&stats["referrer"]))),
        ];
        let options: Vec<(&str, &str)> = PERIODS.iter().map(|(key, title, _)| (*key, *title)).collect();
        let dropdown = kit::choice(view, "Period", "period", period.0, false, &options);
        Page::new(text(&screen["link"], "link"), kit::list(rows, json!({"isShowingDetail": true, "searchBarAccessory": dropdown})))
    }
}

impl App for Kutt {
    fn home(&self, _: &Value) -> Value {
        if self.command == "create-link" { json!({"view": "form"}) } else { json!({"view": "links", "server": true}) }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let server = self.server()?;
        match text(screen, "view") {
            "links" => {
                let skip = if screen["appending"] == true { screen["next"].as_u64().unwrap_or(0) } else { 0 };
                let mut path = format!("links?limit={PAGE}&skip={skip}");
                let query = text(screen, "query").trim();
                if !query.is_empty() {
                    path.push_str(&format!("&search={}", kit::part(query)));
                }
                let reply = server.ask(Method::GET, &path, None).await?;
                let raw = kit::listed(&reply, "data", NAME)?;
                let next = skip + raw.len() as u64;
                screen["next"] = json!(next);
                screen["more"] = json!(!raw.is_empty() && reply["total"].as_u64().is_some_and(|total| next < total));
                kit::collect(screen, raw.iter().filter_map(link_row).collect());
            }
            "stats" => {
                let id = kit::part(text(&screen["link"], "id"));
                let reply = server.ask(Method::GET, &format!("links/{id}/stats"), None).await?;
                if !reply["lastYear"].is_object() {
                    return Err(kit::unreadable(NAME));
                }
                screen["stats"] = PERIODS.iter().map(|(key, _, _)| ((*key).to_owned(), reply[*key].clone())).collect();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "links" => self.draw_links(screen, view),
            "stats" => self.draw_stats(screen, view),
            _ => self.draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server()?;
        match verb {
            "save" => {
                let link = screen["link"].clone();
                let edit = link.is_object();
                let body = check(payload, if edit { "address" } else { "customurl" }).map_err(|wrong| kit::invalid(screen, payload, &wrong))?;
                kit::typed(screen, payload);
                let reply = if edit {
                    server.ask(Method::PATCH, &format!("links/{}", kit::part(text(&link, "id"))), Some(body)).await?
                } else {
                    server.ask(Method::POST, "links", Some(body)).await?
                };
                let short = text(&reply, "link").to_owned();
                if edit {
                    return Ok(After::Done("Link Saved".into(), short));
                }
                let copied = !short.is_empty() && ui::copy_text(ctx, &short, "").await.is_ok();
                let said = if copied { "Link Created and Copied" } else { "Link Created" };
                screen["values"] = Value::Null;
                Ok(After::Done(said.into(), short))
            }
            "delete" => {
                let short = text(&data, "link");
                if !kit::confirm(ctx, &format!("Delete {short}?"), "The short link stops working for everyone.", "Delete Link").await? {
                    return Ok(After::Stay);
                }
                server.ask(Method::DELETE, &format!("links/{}", kit::part(text(&data, "id"))), None).await?;
                Ok(After::Changed("Link Deleted".into(), short.into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Kutt { server: Server::new(payload), command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_never_goes_to_the_lost_domain() {
        for (raw, want) in [("https://kutt.it", "https://kutt.to"), ("http://www.kutt.it/", "https://kutt.to"), ("https://go.example/k", "https://go.example/k"), ("https://notkutt.it", "https://notkutt.it")] {
            let server = Server::new(&json!({"preferences": {"kutt_url": raw, "api_key": "k"}}));
            assert_eq!(server.map(|s| s.base).ok().as_deref(), Some(want), "{raw}");
        }
    }

    #[test]
    fn expiry_needs_a_number_and_a_unit() {
        for good in ["2 minutes", "1.5h", "7 Days", "60s"] {
            assert!(expiry(good), "{good}");
        }
        for bad in ["", "soon", "5", "0 days", "10 seconds", "2 ночи", "1.2.3 days", "\u{1F600}"] {
            assert!(!expiry(bad), "{bad}");
        }
    }

    #[test]
    fn fields_are_checked_and_empty_ones_left_out() {
        let form = |values: Value| json!({"formValues": values});
        assert_eq!(check(&form(json!({"target": " https://e.example ", "customurl": "x", "password": ""})), "address"), Ok(json!({"target": "https://e.example", "address": "x"})));
        let wrong = check(&form(json!({"password": "ab", "expire_in": "x", "customurl": "ж".repeat(65)})), "customurl").unwrap_err();
        assert_eq!(wrong.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["target", "customurl", "password", "expire_in"]);
    }

    #[test]
    fn tables_show_the_newest_first() {
        let table = views_table(&[json!(1), json!(0), json!(4)], "day");
        let lines: Vec<&str> = table.lines().skip(2).collect();
        assert!(lines[0].starts_with("| This day | 4 | \u{2588}") && lines[1].starts_with("| 1 day ago | 0 |  |") && lines[2].starts_with("| 2 days ago | 1 |"));
        assert!(names_table(&[json!({"name": "a|b", "value": 2})]).contains("a\\|b | 2"));
        assert_eq!(names_table(&[]), "Nothing recorded.");
    }
}
