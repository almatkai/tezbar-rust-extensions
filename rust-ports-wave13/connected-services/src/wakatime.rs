//! WakaTime: coding time by day, language and project, leaderboards, and today's total in the tray.
use crate::{
    secrets,
    shared::{self, finish, first, form_text, list, message, notify, open_settings, panel, preference},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::{Mutex, Notify};
use url::Url;

const OFFICIAL: &str = "https://api.wakatime.com/api/v1";
const SITE: &str = "https://wakatime.com";
const ODD: &str = "WakaTime answered in an unexpected format.";
const RANGES: [(&str, &str); 4] = [
    ("Today", "Today"),
    ("Yesterday", "Yesterday"),
    ("Last 7 Days", "Last 7 days"),
    ("Last 30 Days", "Last 30 days (paid plan)"),
];
const GROUPS: [(&str, &str); 5] = [
    ("languages", "Languages"),
    ("projects", "Projects"),
    ("editors", "Editors"),
    ("categories", "Categories"),
    ("operating_systems", "Operating systems"),
];
const LEADERS_MOST: usize = 500;

/// Where to ask and how to sign in.
struct Account {
    key: String,
    base: String,
    official: bool,
}

impl Account {
    fn new(key: &str, base: &str) -> Result<Self, String> {
        const WRONG: &str = "The WakaTime API Base URL in the settings is not a valid web address.";
        let base = if base.trim().is_empty() { OFFICIAL } else { base.trim() };
        let url = Url::parse(base).map_err(|_| WRONG)?;
        let official = matches!(url.host_str(), Some("api.wakatime.com" | "wakatime.com"));
        let scheme = url.scheme() == "https" || (!official && url.scheme() == "http");
        let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none();
        if !scheme || url.host_str().is_none() || !plain {
            return Err(WRONG.into());
        }
        Ok(Self {
            key: key.trim().to_owned(),
            base: base.trim_end_matches('/').to_owned(),
            official,
        })
    }

    /// Old keys are a UUID, with or without `waka_`, and use Basic. Tokens use Bearer.
    fn authorization(&self) -> String {
        let id = self.key.strip_prefix("waka_").unwrap_or(&self.key);
        let old_key = id.len() == 36
            && id.char_indices().all(|(i, c)| match i {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            });
        if self.key.starts_with("waka_tok_") || (self.official && !old_key) {
            format!("Bearer {}", self.key)
        } else {
            format!("Basic {}", STANDARD.encode(&self.key))
        }
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let mut request = web::Request::get(format!("{}{path}", self.base))
            .header("Authorization", self.authorization())
            .header("Accept", "application/json");
        if !self.official {
            request = request.allow_http();
        }
        let reply = request.send().await?;
        if reply.ok() {
            return reply.json();
        }
        let said = reply.json().ok().map(|body| self.reason(&body)).unwrap_or_default();
        let text = match reply.status {
            401 => "WakaTime rejected the key. Check it in the settings.".into(),
            402 => "This needs a paid WakaTime plan.".into(),
            403 => "The key is not allowed to read this. A token needs the read_summaries, read_stats and read_private_leaderboards scopes.".into(),
            404 => "WakaTime could not find this. Check the API Base URL in the settings.".into(),
            429 => "WakaTime is limiting requests. Try again in a few minutes.".into(),
            500..=599 => format!("WakaTime is having problems (HTTP {}). Try again later.", reply.status),
            status => format!("WakaTime answered with HTTP {status}."),
        };
        Err(if said.is_empty() { text } else { format!("{text} It said: {said}") })
    }

    /// The server's own words, without the key in case it repeats it.
    fn reason(&self, body: &Value) -> String {
        let text = match (&body["error"], &body["errors"]) {
            (Value::String(text), _) | (_, Value::String(text)) => text.clone(),
            (_, Value::Array(all)) => all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        };
        let text = if self.key.is_empty() { text } else { text.replace(&self.key, "[key]") };
        ui::clean_line(&text, 300)
    }

    async fn summary(&self, range: &str) -> Result<Summary, String> {
        let path = format!("/users/current/summaries?range={}", sdk::encode_component(range));
        Summary::read(&self.get(&path).await?)
    }
}

type Slice = (String, f64);

#[derive(Default)]
struct Summary {
    total: f64,
    days: Vec<Slice>,
    groups: Vec<Vec<Slice>>,
}

impl Summary {
    fn read(data: &Value) -> Result<Self, String> {
        let days = data["data"].as_array().ok_or(ODD)?;
        let mut summary = Self { groups: vec![vec![]; GROUPS.len()], ..Self::default() };
        for day in days.iter().take(400) {
            let time = seconds(&day["grand_total"]);
            let date = ui::text(&day["range"], "date");
            let label = NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .map_or_else(|_| ui::clean_line(date, 20), |d| d.format("%a %d %b").to_string());
            summary.total += time;
            summary.days.push((label, time));
            for (group, (key, _)) in summary.groups.iter_mut().zip(GROUPS) {
                for part in list(&day[key]) {
                    let name = ui::clean_line(first(&[ui::text(part, "name")], "Unknown"), 80);
                    match group.iter_mut().find(|g| g.0 == name) {
                        Some(known) => known.1 += seconds(part),
                        None => group.push((name, seconds(part))),
                    }
                }
            }
        }
        for group in &mut summary.groups {
            group.retain(|g| g.1 > 0.0);
            group.sort_by(|a, b| b.1.total_cmp(&a.1));
        }
        Ok(summary)
    }

    fn top(&self, group: usize) -> String {
        let names: Vec<_> = self.groups.get(group).into_iter().flatten().take(3).map(|g| g.0.as_str()).collect();
        if names.is_empty() {
            return "Nothing recorded".into();
        }
        names.join(", ")
    }
}

fn seconds(value: &Value) -> f64 {
    value["total_seconds"].as_f64().filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0)
}

fn duration(seconds: f64) -> String {
    let minutes = (seconds / 60.0).floor() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) if seconds >= 1.0 => format!("{} s", seconds.floor()),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A bar chart made of text. The longest bar is the largest value.
fn bars(rows: &[Slice], most: usize) -> String {
    const WIDTH: f64 = 24.0;
    let total: f64 = rows.iter().map(|r| r.1).sum();
    if total <= 0.0 {
        return "No activity recorded.".into();
    }
    let largest = rows.iter().map(|r| r.1).fold(0.0, f64::max);
    let shown = rows.get(..most.min(rows.len())).unwrap_or(rows);
    let name = |raw: &str| -> String { raw.replace('`', "'").chars().take(22).collect() };
    let column = shown.iter().map(|r| name(&r.0).chars().count()).max().unwrap_or(0);
    let mut out = String::from("```\n");
    for (label, value) in shown {
        let bar = "\u{2588}".repeat((value / largest * WIDTH).round() as usize);
        out += &format!(
            "{:<column$}  {bar:<24}  {} ({:.0}%)\n",
            name(label),
            duration(*value),
            value / total * 100.0
        );
    }
    out += "```";
    if rows.len() > shown.len() {
        let rest: f64 = rows.iter().skip(shown.len()).map(|r| r.1).sum();
        out += &format!("\n\nAnd {} more with {} together.", rows.len() - shown.len(), duration(rest));
    }
    out
}

fn compare(today: f64, yesterday: f64) -> String {
    if yesterday <= 0.0 {
        return "Nothing recorded yesterday".into();
    }
    match ((today - yesterday) / yesterday * 100.0).round() as i64 {
        0 => "The same as yesterday".into(),
        n if n > 0 => format!("{n}% more than yesterday"),
        n => format!("{}% less than yesterday", -n),
    }
}

fn flag(code: &str) -> String {
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
        return String::new();
    }
    let letters = code.bytes().map(|b| 0x1F1E6 + u32::from(b.to_ascii_uppercase() - b'A'));
    letters.filter_map(char::from_u32).collect()
}

fn no_key(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    view.action("Open Settings", "settings", Value::Null);
    view.action("Get a Key from WakaTime", "open", "https://wakatime.com/settings/api-key");
    view.action("Try Again", "refresh", Value::Null);
    let text = "# Add your WakaTime key\n\n\
        Copy the secret API key from your WakaTime account settings and paste it into this extension's \
        settings in Tezbar.\n\nFor your own server, such as Wakapi, also set its API address there.";
    message(view, state, "WakaTime", text, None)
}

fn problem(state: &mut Value, reason: &str, retry: &str, data: Value, back: Option<&str>) -> Value {
    let mut view = ui::View::default();
    view.action("Refresh", retry, data);
    view.action("Open Settings", "settings", Value::Null);
    let back = back.map(|verb| view.callback(verb, Value::Null));
    let reason = ui::escape_markdown(reason);
    let text = format!("# Could not load your WakaTime data\n\n{reason}\n\nPress Refresh to try again.");
    message(view, state, "WakaTime", &text, back)
}

fn pair(label: &str, text: impl Into<String>) -> (String, String) {
    (label.to_owned(), text.into())
}

fn row(id: &str, title: &str, value: &str, detail: Value, actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, "", Some(value), actions);
    item["children"] = json!([detail]);
    item
}

fn moment(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| "Unknown".into())
}

fn profile_facts(user: &Value, name: &str) -> Vec<(String, String)> {
    let mut facts = vec![
        pair("Name", name),
        pair("Plan", ui::clean_line(first(&[ui::text(user, "plan")], "Unknown"), 60)),
        pair("Last activity", moment(ui::text(user, "last_heartbeat_at"))),
    ];
    for (label, key) in [("Last project", "last_project"), ("Last editor", "last_plugin_name"), ("Time zone", "timezone")] {
        let text = ui::clean_line(ui::text(user, key), 100);
        if !text.is_empty() {
            facts.push(pair(label, text));
        }
    }
    facts
}

fn recent_projects(data: &Value) -> Vec<(String, String)> {
    let mut recent: Vec<(String, String)> = list(&data["data"])
        .iter()
        .map(|p| {
            let at = first(&[ui::text(p, "last_heartbeat_at"), ui::text(p, "created_at")], "");
            (ui::clean_line(ui::text(p, "name"), 120), at.to_owned())
        })
        .filter(|p| !p.0.is_empty())
        .collect();
    recent.sort_by_key(|p| std::cmp::Reverse(DateTime::parse_from_rfc3339(&p.1).map_or(0, |t| t.timestamp())));
    recent.truncate(5);
    recent
}

async fn show_summary(account: &Account, state: &mut Value) -> Value {
    let user = match account.get("/users/current").await {
        Ok(user) if user["data"].is_object() => user["data"].clone(),
        other => return problem(state, &other.err().unwrap_or_else(|| ODD.into()), "refresh", Value::Null, None),
    };
    let paid = user["has_premium_features"] == true || !account.official;
    let month = async {
        match paid {
            true => Some(account.summary("Last 30 Days").await),
            false => None,
        }
    };
    let (today, yesterday, week, month, projects) = tokio::join!(
        account.summary("Today"),
        account.summary("Yesterday"),
        account.summary("Last 7 Days"),
        month,
        account.get("/users/current/projects"),
    );
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let dashboard = view.action("Open Dashboard", "open", format!("{SITE}/dashboard"));
    let settings = view.action("Open Settings", "settings", Value::Null);

    let names = [ui::text(&user, "display_name"), ui::text(&user, "username")];
    let name = ui::clean_line(first(&names, "Anonymous"), 100);
    let mut ids = vec![];
    if let Some(link) = web::safe_link(ui::text(&user, "profile_url")) {
        ids.push(view.action("Open Profile", "open", link));
    }
    ids.extend([dashboard.clone(), refresh.clone(), settings]);
    let mut profile = ui::list_item("profile", &name, "", None, ids);
    profile["children"] = json!([panel(None, &profile_facts(&user, &name))]);

    let versus = match (&today, &yesterday) {
        (Ok(a), Ok(b)) => compare(a.total, b.total),
        _ => String::new(),
    };
    let mut activity = vec![];
    for (title, result) in [
        ("Today", Some(today)),
        ("Yesterday", Some(yesterday)),
        ("Last 7 days", Some(week)),
        ("Last 30 days", month),
    ] {
        let Some(result) = result else { continue };
        let ids = vec![dashboard.clone(), refresh.clone()];
        activity.push(match result {
            Ok(summary) => {
                let mut facts = vec![pair("Total", duration(summary.total))];
                if title == "Today" && !versus.is_empty() {
                    facts.push(pair("Compared", &*versus));
                }
                if summary.days.len() > 1 {
                    facts.push(pair("Average per day", duration(summary.total / summary.days.len() as f64)));
                }
                facts.push(pair("", ""));
                facts.extend(GROUPS.iter().enumerate().map(|(i, group)| pair(group.1, summary.top(i))));
                row(title, title, &duration(summary.total), panel(None, &facts), ids)
            }
            Err(reason) => row(title, title, "Not available", panel(None, &[pair("Problem", reason)]), ids),
        });
    }

    let project_rows: Vec<Value> = match projects {
        Ok(data) => recent_projects(&data)
            .iter()
            .map(|(name, at)| {
                let link = format!("{SITE}/projects/{}", sdk::encode_component(name));
                let ids = vec![view.action("Open Project", "open", link), refresh.clone()];
                let mut item = ui::list_item(&format!("project:{name}"), name, "", None, ids);
                item["children"] = json!([panel(None, &[pair("Project", &**name), pair("Last activity", moment(at))])]);
                item
            })
            .collect(),
        Err(reason) => {
            let detail = panel(None, &[pair("Problem", reason)]);
            vec![row("projects", "Projects", "Not available", detail, vec![refresh.clone()])]
        }
    };
    let mut sections = vec![ui::section("Profile", vec![profile]), ui::section("Activity", activity)];
    if !project_rows.is_empty() {
        sections.push(ui::section("Recent projects", project_rows));
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search your summary"});
    finish(view, state, "WakaTime Summary", ui::node("List", props, sections))
}

async fn show_insights(account: &Account, state: &mut Value) -> Value {
    let chosen = ui::text(state, "range");
    let range = RANGES.iter().find(|r| r.0 == chosen).unwrap_or(&RANGES[2]).0;
    let loaded = account.summary(range).await;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let dropdown = view.dropdown("Period", range, "range", RANGES.iter().copied());
    let ready = loaded.is_ok();
    let rows = match loaded {
        Ok(summary) => {
            let dashboard = view.action("Open Dashboard", "open", format!("{SITE}/dashboard"));
            let mut charts = vec![("Coding time", duration(summary.total), summary.days)];
            charts.extend(GROUPS.iter().zip(summary.groups).map(|(group, rows)| {
                (group.1, rows.first().map(|r| r.0.clone()).unwrap_or_default(), rows)
            }));
            charts
                .into_iter()
                .map(|(title, value, slices)| {
                    let full = format!("# {title}\n\n{range}\n\n{}", bars(&slices, 60));
                    let short = format!("### {title}\n\n{}", bars(&slices, 10));
                    let ids = vec![
                        view.action("Expand Chart", "expand", json!({"title": title, "markdown": full})),
                        dashboard.clone(),
                        refresh.clone(),
                    ];
                    row(title, title, &value, panel(Some(&short), &[]), ids)
                })
                .collect()
        }
        Err(reason) => {
            let settings = view.action("Open Settings", "settings", Value::Null);
            vec![ui::empty("List.EmptyView", "Could not load this period", &reason, &[refresh, settings])]
        }
    };
    let props = json!({"isShowingDetail": ready, "searchBarPlaceholder": "Search charts", "searchBarAccessory": dropdown});
    finish(view, state, "Coding Insights", ui::node("List", props, rows))
}

fn slim_leader(entry: &Value) -> Value {
    let (user, total) = (&entry["user"], &entry["running_total"]);
    let languages: Vec<_> =
        list(&total["languages"]).iter().take(3).map(|l| ui::clean_line(ui::text(l, "name"), 40)).collect();
    let username = ui::text(user, "username");
    let public = match username {
        "" => String::new(),
        name => format!("{SITE}/@{}", sdk::encode_component(name)),
    };
    json!({
        "rank": entry["rank"].as_u64(),
        "id": user["id"],
        "name": ui::clean_line(first(&[ui::text(user, "display_name"), username], "Anonymous"), 100),
        "country": ui::text(&user["city"], "country_code"),
        "total": duration(seconds(total)),
        "average": duration(total["daily_average"].as_f64().filter(|n| *n > 0.0).unwrap_or(0.0)),
        "languages": languages.join(", "),
        "profile": web::safe_link(first(&[ui::text(user, "profile_url")], &public)),
        "website": web::safe_link(ui::text(user, "website")),
    })
}

/// `board` is null for the public leaderboard, or `{id, name}`.
async fn load_leaders(account: &Account, state: &mut Value, board: &Value, page: u64) -> Result<(), String> {
    let path = match board["id"].as_str() {
        Some(id) => format!("/users/current/leaderboards/{}?page={page}", sdk::encode_component(id)),
        None => format!("/leaders?page={page}"),
    };
    let data = account.get(&path).await?;
    let rows = data["data"].as_array().ok_or(ODD)?;
    let mut leaders = if page > 1 { list(&state["leaders"]).to_vec() } else { vec![] };
    leaders.extend(rows.iter().map(slim_leader));
    leaders.truncate(LEADERS_MOST);
    let last = page >= data["total_pages"].as_u64().unwrap_or(1);
    state["more"] = json!(!rows.is_empty() && !last && leaders.len() < LEADERS_MOST);
    let me = &data["current_user"];
    state["me"] = match me.is_object() {
        true => json!({"rank": me["rank"].as_u64(), "id": me["user"]["id"]}),
        false => Value::Null,
    };
    state["leaders"] = json!(leaders);
    state["page"] = json!(page);
    state["board"] = board.clone();
    Ok(())
}

fn show_leaders(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let (board, me) = (state["board"].clone(), state["me"].clone());
    let refresh = view.action("Refresh", "leaders", board.clone());
    let rows: Vec<Value> = list(&state["leaders"])
        .iter()
        .enumerate()
        .map(|(index, leader)| {
            let mut ids = vec![];
            for (title, key) in [("Open Profile", "profile"), ("Open Website", "website")] {
                if let Some(link) = leader[key].as_str() {
                    ids.push(view.action(title, "open", link));
                }
            }
            ids.push(refresh.clone());
            let rank = leader["rank"].as_u64().map_or("-".into(), |n| format!("#{n}"));
            let you = if me["id"].is_string() && me["id"] == leader["id"] { " (you)" } else { "" };
            let title = format!("{rank}  {}{you}", ui::text(leader, "name"));
            let mut item = ui::list_item(&index.to_string(), &title, ui::text(leader, "languages"), None, ids);
            item["props"]["accessories"] = json!([
                {"text": flag(ui::text(leader, "country"))},
                {"text": ui::text(leader, "total"), "tooltip": "Total"},
                {"text": format!("{} a day", ui::text(leader, "average"))},
            ]);
            item
        })
        .collect();
    let title = match me["rank"].as_u64() {
        Some(rank) => format!("Last 7 days, you are #{rank}"),
        None => "Last 7 days".into(),
    };
    let children = match rows.is_empty() {
        true => vec![ui::empty("List.EmptyView", "Nobody on this leaderboard yet", "Refresh later.", &[refresh])],
        false => vec![ui::section(&title, rows)],
    };
    let more = state["more"] == true;
    let mut props = json!({"searchBarPlaceholder": "Search loaded people", "pagination": {"hasMore": more}});
    if board.is_object() {
        props["backActionId"] = json!(view.callback("boards", Value::Null));
    }
    let name = first(&[ui::text(&board, "name")], "Public Leaderboard");
    finish(view, state, name, ui::node("List", props, children))
}

async fn leaders(account: &Account, state: &mut Value, board: Value) -> Value {
    let back = board.is_object().then_some("boards");
    match load_leaders(account, state, &board, 1).await {
        Ok(()) => show_leaders(state),
        Err(reason) => problem(state, &reason, "leaders", board, back),
    }
}

async fn boards(account: &Account, state: &mut Value) -> Value {
    let data = match account.get("/users/current/leaderboards").await {
        Ok(data) if data["data"].is_array() => data,
        other => return problem(state, &other.err().unwrap_or_else(|| ODD.into()), "refresh", Value::Null, None),
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows: Vec<Value> = list(&data["data"])
        .iter()
        .filter_map(|board| {
            let id = board["id"].as_str().filter(|id| !id.is_empty())?;
            let name = ui::clean_line(first(&[ui::text(board, "name")], "Unnamed leaderboard"), 120);
            let link = format!("{SITE}/leaders/sec/{}", sdk::encode_component(id));
            let ids = vec![
                view.action("View Leaderboard", "leaders", json!({"id": id, "name": name})),
                view.action("Open in Browser", "open", link),
                refresh.clone(),
            ];
            let people = board["members_count"].as_u64().map(|n| match n {
                1 => "1 member".to_owned(),
                n => format!("{n} members"),
            });
            Some(ui::list_item(id, &name, "", people.as_deref(), ids))
        })
        .collect();
    if rows.is_empty() {
        let create = view.action("Open WakaTime Leaderboards", "open", format!("{SITE}/leaders"));
        let text = "Create or join one on wakatime.com.";
        rows.push(ui::empty("List.EmptyView", "No private leaderboards", text, &[create, refresh]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search leaderboards"}), rows);
    finish(view, state, "Private Leaderboards", root)
}

// Today's total in the tray.

const MENU: &str = "today-summary";
const MENU_ACCOUNT: &str = "tray-account";

struct Tray {
    on: AtomicBool,
    restore: AtomicBool,
    wake: Notify,
    busy: Mutex<()>,
}

static TRAY: Tray = Tray {
    on: AtomicBool::new(false),
    restore: AtomicBool::new(false),
    wake: Notify::const_new(),
    busy: Mutex::const_new(()),
};

/// Started once with the extension. Sleeps until the tray item is switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let own = ctx.clone();
    ctx.spawn(async move {
        loop {
            if TRAY.on.load(Ordering::SeqCst) {
                tokio::select! {
                    _ = TRAY.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
            } else {
                TRAY.wake.notified().await;
            }
            if TRAY.restore.swap(false, Ordering::SeqCst) && retain(&own).await.is_err() {
                TRAY.restore.store(true, Ordering::SeqCst);
            }
            // A failed update is tried again at the next turn; the menu keeps its last state.
            let _ = update_tray(&own).await;
        }
    })
    .map(|_| ())
}

async fn retain(ctx: &ExtensionContext) -> Result<(), String> {
    let reply = ctx
        .host("host.background.retain", json!({"key": MENU, "durable": true, "data": {}}))
        .await?;
    match reply["retained"] == true && reply["key"] == MENU {
        true => Ok(()),
        false => Err("Tezbar could not keep the tray item running".into()),
    }
}

async fn today_total(ctx: &ExtensionContext) -> Result<String, String> {
    let saved = secrets::load(ctx, MENU_ACCOUNT).await?;
    let key = ui::text(&saved, "key");
    if key.is_empty() {
        return Err("Add your WakaTime key in the settings".into());
    }
    let summary = Account::new(key, ui::text(&saved, "base"))?.summary("Today").await?;
    Ok(duration(summary.total))
}

async fn update_tray(ctx: &ExtensionContext) -> Result<(), String> {
    let _busy = TRAY.busy.lock().await;
    if !TRAY.on.load(Ordering::SeqCst) {
        return Ok(());
    }
    let (title, line) = match today_total(ctx).await {
        Ok(total) => (total.clone(), format!("Today: {total}")),
        Err(reason) => ("-".into(), reason),
    };
    let reply = ctx
        .host(
            "host.tray.set",
            json!({
                "resourceId": MENU,
                "title": title,
                "tooltip": ui::bounded(&format!("WakaTime. {line}"), 120),
                "icon": "resources/icon.png",
                "items": [
                    {"id": "total", "title": line, "enabled": false},
                    {"id": "insights", "title": "Show Coding Insights", "commandName": "coding-insights"},
                    {"id": "refresh", "title": "Refresh"},
                    {"id": "settings", "title": "Settings"},
                    {"id": "remove", "title": "Remove from Tray"},
                ],
            }),
        )
        .await?;
    ui::checked(reply, "Tezbar did not show the tray item").map(|_| ())
}

async fn remove_tray(ctx: &ExtensionContext) -> Result<(), String> {
    let _busy = TRAY.busy.lock().await;
    TRAY.on.store(false, Ordering::SeqCst);
    TRAY.restore.store(false, Ordering::SeqCst);
    ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
    ctx.host("host.background.release", json!({"key": MENU})).await?;
    secrets::remove(ctx, MENU_ACCOUNT).await
}

async fn show_tray(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    // The tray keeps its own encrypted copy, because settings only arrive with a command.
    let key = preference(payload, "apiKey").to_owned();
    let base = preference(payload, "apiBaseUrl").to_owned();
    secrets::update(ctx, MENU_ACCOUNT, move |saved| {
        *saved = json!({"key": key, "base": base});
        Ok(())
    })
    .await?;
    let was_on = TRAY.on.swap(true, Ordering::SeqCst);
    let shown = async {
        update_tray(ctx).await?;
        retain(ctx).await
    };
    if let Err(reason) = shown.await {
        if !was_on {
            let _ = remove_tray(ctx).await;
        }
        return Err(reason);
    }
    Ok(sdk::unchanged())
}

pub fn background_activate(params: &Value) -> CoreResult {
    if params["key"] != MENU {
        return Err("Unknown background task".into());
    }
    TRAY.on.store(true, Ordering::SeqCst);
    TRAY.restore.store(true, Ordering::SeqCst);
    TRAY.wake.notify_one();
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != MENU {
        return Err("Unknown tray item".into());
    }
    match params["actionId"].as_str() {
        Some("refresh") => update_tray(ctx).await?,
        Some("remove") => remove_tray(ctx).await?,
        Some("settings") => return open_settings(ctx).await,
        _ => {}
    }
    Ok(sdk::unchanged())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == MENU {
        return match op {
            "extension:run-command" => show_tray(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    let again = || ("refresh".to_owned(), Value::Null);
    let (verb, data) = match op {
        "extension:run-command" => again(),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_else(again),
        "extension:load-more" if state["more"] == true => ("more".into(), Value::Null),
        _ => return Ok(sdk::unchanged()),
    };
    let key = preference(payload, "apiKey");
    match verb.as_str() {
        "settings" => return open_settings(ctx).await,
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        _ if key.is_empty() => return Ok(no_key(state)),
        _ => {}
    }
    let account = match Account::new(key, preference(payload, "apiBaseUrl")) {
        Ok(account) => account,
        Err(reason) => return Ok(problem(state, &reason, "refresh", Value::Null, None)),
    };
    Ok(match (command, verb.as_str()) {
        ("summary", _) => show_summary(&account, state).await,
        ("coding-insights", "expand") => {
            let mut view = ui::View::default();
            view.action("Open Dashboard", "open", format!("{SITE}/dashboard"));
            let back = view.callback("refresh", Value::Null);
            message(view, state, ui::text(&data, "title"), ui::text(&data, "markdown"), Some(back))
        }
        ("coding-insights", _) => {
            if verb == "range" {
                state["range"] = json!(form_text(payload, "value"));
            }
            show_insights(&account, state).await
        }
        (_, "more") => {
            let (board, page) = (state["board"].clone(), state["page"].as_u64().unwrap_or(1) + 1);
            match load_leaders(&account, state, &board, page).await {
                Ok(()) => show_leaders(state),
                Err(reason) => notify(show_leaders(state), "Could not load more people", &reason, false),
            }
        }
        (_, "leaders") => leaders(&account, state, data).await,
        ("leaderboard", _) => leaders(&account, state, Value::Null).await,
        ("private-leaderboards", _) => boards(&account, state).await,
        _ => return Err(shared::UNKNOWN.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_choose_the_right_sign_in() {
        let uuid = "12345678-1234-1234-1234-123456789abc";
        let auth = |key: &str, base: &str| Account::new(key, base).unwrap().authorization();
        assert_eq!(auth(uuid, ""), format!("Basic {}", STANDARD.encode(uuid)));
        assert!(auth(&format!("waka_{uuid}"), OFFICIAL).starts_with("Basic "));
        assert_eq!(auth("waka_tok_abc", ""), "Bearer waka_tok_abc");
        assert_eq!(auth("sometoken", ""), "Bearer sometoken");
        assert!(auth("wakapi-key", "http://192.168.1.5:3000/api/compat/wakatime/v1/").starts_with("Basic "));
    }

    #[test]
    fn plain_http_is_only_for_own_servers() {
        for bad in ["http://api.wakatime.com/api/v1", "https://a:b@example.com", "ftp://example.com", "\u{43f}\u{440}"] {
            assert!(Account::new("k", bad).is_err(), "{bad}");
        }
        assert!(Account::new("k", "http://localhost:3000/api").is_ok());
    }

    #[test]
    fn a_repeated_key_is_removed_from_messages() {
        let account = Account::new("secret-1", "").unwrap();
        assert_eq!(account.reason(&json!({"errors": ["bad key secret-1", "x"]})), "bad key [key] x");
        assert_eq!(account.reason(&json!({"error": 5})), "");
    }

    #[test]
    fn durations_and_comparisons_read_well() {
        let texts = [0.0, 42.0, 59.0 * 60.0, 3600.0, 7400.0].map(duration);
        assert_eq!(texts, ["0 min", "42 s", "59 min", "1 h", "2 h 3 min"]);
        assert_eq!(compare(150.0, 100.0), "50% more than yesterday");
        assert_eq!(compare(50.0, 100.0), "50% less than yesterday");
        assert_eq!(compare(1.0, 0.0), "Nothing recorded yesterday");
    }

    #[test]
    fn days_are_added_up_and_sorted() {
        let day = |date: &str, rust: f64, go: f64| {
            json!({
                "grand_total": {"total_seconds": rust + go}, "range": {"date": date},
                "languages": [{"name": "Rust", "total_seconds": rust}, {"name": "Go", "total_seconds": go}],
            })
        };
        let data = json!({"data": [day("2026-01-05", 60.0, 120.0), day("2026-01-06", 600.0, 0.0)]});
        let summary = Summary::read(&data).unwrap();
        assert_eq!(summary.total, 780.0);
        assert_eq!(summary.groups[0], [("Rust".to_owned(), 660.0), ("Go".to_owned(), 120.0)]);
        assert_eq!(summary.days[0].0, "Mon 05 Jan");
        assert_eq!(summary.top(0), "Rust, Go");
        assert_eq!(summary.top(1), "Nothing recorded");
        assert!(Summary::read(&json!({})).is_err());
        assert_eq!(Summary::read(&json!({"data": [{}]})).unwrap().total, 0.0);
    }

    #[test]
    fn charts_keep_odd_names_inside_the_block() {
        let long = "```\u{43f}\u{440}\u{438}\u{1f600}".repeat(9);
        let chart = bars(&[(long, 100.0), ("b".into(), 50.0), ("c".into(), 50.0)], 2);
        assert_eq!(chart.matches("```").count(), 2);
        assert!(chart.contains("(50%)") && chart.contains("And 1 more with 50 s"), "{chart}");
        assert_eq!(bars(&[], 5), "No activity recorded.");
    }

    #[test]
    fn flags_need_two_letters() {
        assert_eq!(flag("de"), "\u{1f1e9}\u{1f1ea}");
        assert_eq!(flag("\u{44f}"), "");
        assert_eq!(flag("USA"), "");
    }
}
