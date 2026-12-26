//! FocusFlow: a study clock with a leaderboard for small teams.
//!
//! The clock is a saved start time; nothing has to run while no command is open. The leaderboard of
//! a team is one message in a Discord channel, which every member reads and rewrites through the
//! webhook of that channel. Whoever has the webhook address can write there, so it is kept with the
//! private values and never shown or put into a message.
use crate::{
    kit::{self, array, confirm, copy, danger, describe, field, form, glyph, judge, note, read, refresh, set, text, After, App, Fault, Page, Row, View},
    secrets,
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, NaiveDate, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{cmp::Reverse, sync::{Mutex, MutexGuard, PoisonError}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

/// Session, statistics and whether the user created the team. Nothing private is in it.
const STORE: &str = "focus";
/// The team with its webhook.
const TEAM: &str = "team";
const MOST_MEMBERS: usize = 10;
const MEDALS: [&str; 3] = ["🥇", "🥈", "🥉"];

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn local(moment: i64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp_millis(moment).map(|time| time.with_timezone(&Local))
}

fn date(day: NaiveDate) -> String {
    day.format("%b %-d, %Y").to_string()
}

/// Whole minutes between two moments.
fn minutes(start: i64, end: i64) -> u64 {
    u64::try_from(end.saturating_sub(start) / 60_000).unwrap_or(0)
}

fn duration(minutes: u64) -> String {
    let parts = [(minutes / 43_200, "mo"), (minutes / 1440 % 30, "d"), (minutes / 60 % 24, "h"), (minutes % 60, "m")];
    let shown: Vec<String> = parts.iter().filter(|(count, _)| *count > 0).map(|(count, unit)| format!("{count}{unit}")).collect();
    if shown.is_empty() { "0m".into() } else { shown.join(" ") }
}

fn ago(start: i64, now: i64) -> String {
    match minutes(start, now) {
        0 => "just now".into(),
        count @ 1..=59 => format!("{count}m ago"),
        count @ 60..=1439 => format!("{}h ago", count / 60),
        count => format!("{}d ago", count / 1440),
    }
}

// ---- The team ----

#[derive(Clone, Debug, PartialEq)]
struct Webhook {
    id: String,
    token: String,
}

impl Webhook {
    fn read(raw: &str) -> Option<Self> {
        let url = url::Url::parse(raw.trim()).ok().filter(|url| url.scheme() == "https" && url.port().is_none() && url.username().is_empty())?;
        if !matches!(url.host_str()?, "discord.com" | "www.discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com") {
            return None;
        }
        let mut parts = url.path_segments()?.skip_while(|part| *part != "webhooks").skip(1);
        let (id, token) = (parts.next()?, parts.next()?);
        let good = snowflake(id) && (20..=200).contains(&token.len()) && token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        good.then(|| Self { id: id.into(), token: token.into() })
    }

    fn url(&self) -> String {
        format!("https://discord.com/api/webhooks/{}/{}", self.id, self.token)
    }
}

/// An id of Discord.
fn snowflake(id: &str) -> bool {
    (5..=25).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

#[derive(Clone)]
struct Team {
    message: String,
    webhook: Webhook,
    name: String,
    creator: bool,
    created: i64,
    username: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Member {
    name: String,
    minutes: u64,
    /// When the running session began, in milliseconds.
    studying: Option<i64>,
}

fn no_team() -> Fault {
    Fault::titled("No Team Yet", "Create a team with the command Create a Flow, or join one with Join a Flow.")
}

fn found(reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
    match reply.status {
        401 | 403 => Err(Fault::titled("Webhook Refused", "Discord does not accept the webhook of this team. It may have been replaced.")),
        404 => Err(Fault::titled("Team Not Found", "Discord does not have the message or the webhook of this team any more.")),
        _ => judge(reply, "Discord"),
    }
}

impl Team {
    async fn load(ctx: &ExtensionContext) -> Result<Option<Self>, Fault> {
        let saved = secrets::load(ctx, TEAM).await?;
        let part = |name: &str| text(&saved, name).to_owned();
        Ok(Webhook::read(text(&saved, "webhook")).filter(|_| snowflake(text(&saved, "message"))).map(|webhook| Self {
            message: part("message"),
            webhook,
            name: part("name"),
            creator: saved["creator"] == true,
            created: saved["created"].as_i64().unwrap_or(0),
            username: part("username"),
        }))
    }

    /// Keeps the team and starts new statistics.
    async fn save(&self, ctx: &ExtensionContext) -> Result<(), String> {
        let team = json!({
            "message": self.message, "webhook": self.webhook.url(), "name": self.name,
            "creator": self.creator, "created": self.created, "username": self.username,
        });
        secrets::save(ctx, TEAM, team).await?;
        let creator = self.creator;
        sdk::update_store(ctx, STORE, move |store| {
            *store = json!({"creator": creator});
            Ok(())
        })
        .await?;
        Ok(())
    }

    fn code(&self) -> String {
        format!("{}:{}", self.message, self.webhook.url())
    }

    fn message_url(&self) -> String {
        format!("{}/messages/{}", self.webhook.url(), self.message)
    }

    async fn message(&self) -> Result<Value, Fault> {
        found(read(|| Request::get(self.message_url()).timeout(10)).await?)
    }

    async fn members(&self) -> Result<Vec<Member>, Fault> {
        Ok(members(&self.message().await?))
    }

    /// Writes the leaderboard. It is sent once; when the answer is lost, a look at the message
    /// tells whether it arrived.
    async fn write(&self, all: Vec<Member>) -> Result<Vec<Member>, Fault> {
        let all = ranked(all);
        let body = Body::Json(json!({"embeds": [embed(&all, &self.name)], "allowed_mentions": {"parse": []}}));
        match Request::new(Method::PATCH, self.message_url()).body(body).timeout(10).send().await {
            Ok(reply) => {
                found(reply)?;
            }
            Err(error) => {
                if !self.members().await.is_ok_and(|now| now == all) {
                    return Err(error.into());
                }
            }
        }
        Ok(all)
    }

    /// Changes the entry of the user, if there still is one.
    async fn change(&self, change: impl FnOnce(&mut Member)) -> Result<(), Fault> {
        let mut all = self.members().await?;
        if let Some(own) = all.iter_mut().find(|member| member.name == self.username) {
            change(own);
            self.write(all).await?;
        }
        Ok(())
    }
}

/// Most minutes first.
fn ranked(mut all: Vec<Member>) -> Vec<Member> {
    all.sort_by_key(|member| Reverse(member.minutes));
    all
}

/// The members in the message. The form of the text is shared with the other apps of FocusFlow.
fn members(message: &Value) -> Vec<Member> {
    let read = |entry: &Value| {
        let value = text(entry, "value").trim();
        let digits = value.len() - value.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (count, rest) = value.split_at_checked(digits)?;
        let rest = rest.strip_prefix('m')?.trim_start();
        let began = rest.strip_prefix("📚").and_then(|rest| rest.trim_start().strip_prefix("Started")).and_then(|rest| rest.trim_start().strip_prefix("<t:"));
        let studying = began.and_then(|rest| rest.split_once(":R>")?.0.parse::<i64>().ok()?.checked_mul(1000));
        let mut name = text(entry, "name").trim();
        for medal in MEDALS {
            name = name.strip_prefix(medal).unwrap_or(name).trim_start();
        }
        if let Some((place, rest)) = name.split_once(". ") {
            if !place.is_empty() && place.len() < 3 && place.chars().all(|c| c.is_ascii_digit()) {
                name = rest;
            }
        }
        let name = ui::clean_line(name, 200);
        (!name.is_empty()).then_some(Member { name, minutes: count.parse().ok()?, studying })
    };
    let all: Vec<Member> = array(&message["embeds"][0]["fields"]).iter().take(25).filter_map(read).collect();
    ranked(all)
}

fn embed(all: &[Member], team: &str) -> Value {
    let mut fields: Vec<Value> = all
        .iter()
        .enumerate()
        .map(|(place, member)| {
            let medal = MEDALS.get(place).map_or(String::new(), |medal| format!("{medal} "));
            let started = member.studying.map_or(String::new(), |start| format!(" 📚 Started <t:{}:R>", start / 1000));
            json!({"name": format!("{medal}{}", member.name), "value": format!("{}m{started}", member.minutes), "inline": false})
        })
        .collect();
    if fields.is_empty() {
        fields.push(json!({"name": "No members yet", "value": "Share the team code to invite others.", "inline": false}));
    }
    json!({
        "title": format!("📚 {team} Study Leaderboard"), "color": 0x5865f2, "fields": fields,
        "footer": {"text": "FocusFlow • Last updated"}, "timestamp": Utc::now().to_rfc3339(),
    })
}

fn team_name(message: &Value) -> String {
    let title = text(&message["embeds"][0], "title").trim();
    let name = title.strip_prefix("📚").unwrap_or(title);
    let name = ui::clean_line(name.strip_suffix("Study Leaderboard").unwrap_or(name), 100);
    if name.is_empty() { "Study Team".into() } else { name }
}

/// Message and webhook from a team code.
fn parse_code(code: &str) -> Option<(String, Webhook)> {
    let (message, webhook) = code.trim().split_once(':')?;
    Some((message.trim().to_owned(), Webhook::read(webhook)?)).filter(|(message, _)| snowflake(message))
}

// ---- The clock ----

/// What the menu and the screens need from the readable store.
#[derive(Clone, Debug, Default, PartialEq)]
struct Record {
    /// Start of the running session.
    running: Option<i64>,
    last: Option<(i64, i64)>,
    stats: Option<Stats>,
    creator: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Stats {
    total: u64,
    today: u64,
    /// The day of the last session, as 2026-12-31.
    day: String,
    longest: u64,
    sessions: u64,
}

impl Stats {
    fn read(value: &Value) -> Option<Self> {
        let count = |name: &str| value[name].as_u64().unwrap_or(0);
        value.is_object().then(|| Self { total: count("total"), today: count("today"), day: text(value, "day").into(), longest: count("longest"), sessions: count("sessions") })
    }

    fn write(&self) -> Value {
        json!({"total": self.total, "today": self.today, "day": self.day, "longest": self.longest, "sessions": self.sessions})
    }

    fn add(&mut self, minutes: u64, today: &str) {
        self.today = if self.day == today { self.today.saturating_add(1) } else { 1 };
        self.day = today.into();
        self.total = self.total.saturating_add(minutes);
        self.longest = self.longest.max(minutes);
        self.sessions = self.sessions.saturating_add(1);
    }

    /// Takes minutes back, and the whole session if it is deleted.
    fn take(&mut self, minutes: u64, session: bool, today: &str) {
        self.total = self.total.saturating_sub(minutes);
        if session {
            self.sessions = self.sessions.saturating_sub(1);
            if self.day == today {
                self.today = self.today.saturating_sub(1);
            }
        }
    }

    fn sessions_today(&self, today: &str) -> u64 {
        if self.day == today { self.today } else { 0 }
    }
}

fn today() -> String {
    Local::now().date_naive().to_string()
}

impl Record {
    fn read(store: &Value) -> Self {
        let last = &store["last"];
        Self {
            running: store["running"].as_i64(),
            last: last[0].as_i64().zip(last[1].as_i64()),
            stats: Stats::read(&store["stats"]),
            creator: store["creator"] == true,
        }
    }

    async fn load(ctx: &ExtensionContext) -> Result<Self, String> {
        Ok(Self::read(&sdk::read_store(ctx, STORE).await?))
    }
}

/// Starting and stopping happen one after the other, from whatever screen or menu they come.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Why the last click in the menu did not work.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);

fn trouble() -> MutexGuard<'static, Option<String>> {
    TROUBLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something was done: an old warning in the menu is out of date, and so are its numbers.
fn done() {
    *trouble() = None;
    tray::wake();
}

async fn start(ctx: &ExtensionContext) -> Result<String, Fault> {
    let _one = ONE.lock().await;
    let team = Team::load(ctx).await?.ok_or_else(no_team)?;
    if Record::load(ctx).await?.running.is_some() {
        return Err(Fault::titled("Already Studying", "Stop the running session before you start another one."));
    }
    // Discord keeps whole seconds.
    let began = now() / 1000 * 1000;
    team.change(|own| own.studying = Some(began)).await?;
    kit::change(ctx, STORE, move |store| {
        set(store, "running", began);
        Ok(())
    })
    .await?;
    done();
    Ok("Your team can see that you are studying".into())
}

async fn stop(ctx: &ExtensionContext) -> Result<String, Fault> {
    let _one = ONE.lock().await;
    let began = Record::load(ctx).await?.running.ok_or_else(|| Fault::titled("No Session", "Start a focus session first."))?;
    let ended = now();
    let spent = minutes(began, ended);
    // If Discord cannot be reached the session goes on, so that no time is lost.
    if let Some(team) = Team::load(ctx).await? {
        team.change(|own| {
            own.minutes = own.minutes.saturating_add(spent);
            own.studying = None;
        })
        .await?;
    }
    kit::change(ctx, STORE, move |store| {
        let mut stats = Stats::read(&store["stats"]).unwrap_or_default();
        stats.add(spent, &today());
        set(store, "stats", stats.write());
        set(store, "last", json!([began, ended]));
        set(store, "running", Value::Null);
        Ok(())
    })
    .await?;
    done();
    Ok(format!("Added {} to your total", duration(spent)))
}

/// Takes minutes off the last session, or all of it.
async fn correct(ctx: &ExtensionContext, less: Option<u64>) -> Result<(), Fault> {
    let _one = ONE.lock().await;
    let (began, ended) = Record::load(ctx).await?.last.ok_or("There is no session to change")?;
    let taken = less.unwrap_or(minutes(began, ended));
    if let Some(team) = Team::load(ctx).await? {
        team.change(|own| own.minutes = own.minutes.saturating_sub(taken)).await?;
    }
    kit::change(ctx, STORE, move |store| {
        if let Some(mut stats) = Stats::read(&store["stats"]) {
            stats.take(taken, less.is_none(), &today());
            set(store, "stats", stats.write());
        }
        set(store, "last", Value::Null);
        Ok(())
    })
    .await?;
    done();
    Ok(())
}

// ---- Screens ----

struct Focus {
    command: &'static str,
}

fn row(id: &str, title: &str, subtitle: &str, icon: (&str, &str), actions: &[String]) -> Value {
    Row { id, title, subtitle, icon: glyph(icon.0, icon.1), actions: actions.to_vec(), ..Row::default() }.build()
}

fn place(rank: usize, of: usize) -> String {
    let suffix = match (rank % 100, rank % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{rank}{suffix} of {of}")
}

fn leaderboard(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let mut rows = vec![];
    for (index, member) in array(&screen["members"]).iter().enumerate() {
        let (name, studying) = (text(member, "name"), member["studying"].as_i64());
        let own = name == text(screen, "username");
        let subtitle = studying.map_or(String::new(), |start| format!("📚 Studying • Started {}", ago(start, now())));
        let icon = if own { ("♙", "green") } else if studying.is_some() { ("📖", "blue") } else { ("♙", "secondarytext") };
        let mut item = row(&format!("member-{index}"), name, &subtitle, icon, std::slice::from_ref(&again));
        let rank = MEDALS.get(index).map_or(format!("{}.", index + 1), |medal| (*medal).to_owned());
        set(&mut item["props"], "accessories", vec![note(duration(member["minutes"].as_u64().unwrap_or(0))), note(rank)]);
        rows.push(item);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Members Yet", "Share the team code to invite others.", &[again]));
    }
    Page::new(format!("{} Leaderboard", text(screen, "team")), kit::list(rows, json!({"searchBarPlaceholder": "Search members"})))
}

fn settings(screen: &Value, view: &mut View) -> Page {
    let leave = danger(view, "Leave Team", "leave", Value::Null);
    if screen["creator"] != true {
        let empty = ui::empty("List.EmptyView", "Only the Creator Can Change This Team", "You can still leave it.", &[leave]);
        return Page::new("Team Settings", kit::list(vec![empty], json!({"navigationTitle": "Team Settings"})));
    }
    let again = refresh(view);
    let reset = danger(view, "Reset All Times", "reset", Value::Null);
    let count = array(&screen["members"]).len();
    let members = format!("{count} member{}", if count == 1 { "" } else { "s" });
    let only = std::slice::from_ref(&again);
    let mut size = row("size", &members, "Team size", ("♙", "green"), only);
    set(&mut size["props"], "accessories", vec![note(format!("{} places left", MOST_MEMBERS.saturating_sub(count)))]);
    let about = vec![row("name", text(screen, "team"), "Team name", ("♙", "blue"), only), size, row("created", text(screen, "created"), "Created on", ("▦", "secondarytext"), only)];
    let risky = vec![
        row("reset", "Reset All Study Times", "Sets the time of every member to 0", ("⌫", "orange"), &[reset, again.clone()]),
        row("leave", "Leave Team", "You also lose the rights of its creator", ("×", "red"), &[leave, again.clone()]),
    ];
    Page::new("Team Settings", kit::list(vec![ui::section("Team", about), ui::section("Danger Zone", risky)], json!({"searchBarPlaceholder": "Search"})))
}

fn statistics(screen: &Value, view: &mut View) -> Page {
    let again = refresh(view);
    let record = Record::read(&screen["record"]);
    let status = if let Some(began) = record.running {
        let actions = [view.action("Stop Session", "stop", Value::Null), again.clone()];
        let mut item = row("status", "Studying", &format!("Started {} ago", duration(minutes(began, now()))), ("◷", "green"), &actions);
        set(&mut item["props"], "accessories", vec![note("Active 📚")]);
        item
    } else {
        let actions = [view.action("Start Session", "start", Value::Null), view.action("Modify Last Session", "push", json!({"screen": "modify-session"})), again.clone()];
        row("status", "Not Studying", "Start a session to track your time", ("‖", "secondarytext"), &actions)
    };
    let only = std::slice::from_ref(&again);
    let sessions = |count: u64| format!("{count} session{}", if count == 1 { "" } else { "s" });
    let mut own = vec![];
    if let Some(stats) = record.stats {
        let day = stats.day.parse().map(date).unwrap_or_default();
        own.push(row("total", "Total Study Time", &duration(stats.total), ("◷", "blue"), only));
        own.push(row("today", "Sessions Today", &sessions(stats.sessions_today(&today())), ("▦", "purple"), only));
        own.push(row("sessions", "Total Sessions", &sessions(stats.sessions), ("▥", "green"), only));
        own.push(row("longest", "Longest Session", &duration(stats.longest), ("🏆", "orange"), only));
        own.push(row("day", "Last Study Day", &day, ("▦", "secondarytext"), only));
    } else {
        own.push(row("none", "No Statistics Yet", "They start with your first session", ("?", "secondarytext"), only));
    }
    let members = array(&screen["members"]);
    if let Some(rank) = members.iter().position(|member| text(member, "name") == text(screen, "username")) {
        own.push(row("rank", "Team Rank", &place(rank + 1, members.len()), ("🏆", if rank == 0 { "yellow" } else if rank < 3 { "orange" } else { "secondarytext" }), only));
    }
    let mut team = vec![];
    if text(screen, "team").is_empty() {
        team.push(row("team", "No Team", "Create one with Create a Flow, or join one with Join a Flow", ("♙", "secondarytext"), only));
    } else {
        let role = if screen["creator"] == true { "Creator" } else { "Member" };
        let trouble = text(screen, "trouble");
        let about = if trouble.is_empty() { format!("{} member{} • {role}", members.len(), if members.len() == 1 { "" } else { "s" }) } else { format!("{role} • {trouble}") };
        team.push(row("team", text(screen, "team"), &about, ("♙", "blue"), only));
        team.push(row("created", "Joined or Created", text(screen, "created"), ("▦", "secondarytext"), only));
    }
    let sections = vec![ui::section("Now", vec![status]), ui::section("Your Statistics", own), ui::section("Team", team)];
    let mut page = Page::new("My Study Stats", kit::list(sections, json!({"searchBarPlaceholder": "Search"})));
    page.polls = true;
    page
}

fn entry(screen: &Value, view: &mut View) -> Page {
    let name = field("TextField", "username", "Your Name", screen, json!({"placeholder": "Shown on the leaderboard"}));
    if text(screen, "screen") == "create-team" {
        let submit = view.submit("Create Team", "create", Value::Null);
        let children = vec![
            describe("", "The leaderboard of the team is a message in a Discord channel. Make a webhook for that channel under Server Settings, Integrations, Webhooks, and paste its address here. Use a channel of its own: everybody with the team code can write there."),
            field("PasswordField", "webhookUrl", "Discord Webhook URL", screen, json!({"placeholder": "https://discord.com/api/webhooks/..."})),
            field("TextField", "teamName", "Team Name", screen, json!({"placeholder": "Study Team"})),
            name,
        ];
        return Page::new("Create a Team", form(children, vec![submit]));
    }
    let submit = view.submit("Join Team", "join", Value::Null);
    let code = field("PasswordField", "teamCode", "Team Code", screen, json!({"placeholder": "Paste the code of your team"}));
    Page::new("Join a Team", form(vec![describe("", "Ask the creator of the team for its code."), code, name], vec![submit]))
}

fn modify(screen: &Value, view: &mut View) -> Page {
    let title = "Modify Last Session";
    let Some((began, ended)) = Record::read(&screen["record"]).last else {
        return Page::new(title, form(vec![describe("", "There is no finished session to change.")], vec![]));
    };
    let ids = vec![view.submit("Shorten Session", "shorten", Value::Null), view.submit("Delete Session", "delete", Value::Null)];
    let children = vec![
        describe("", &format!("Your last session took {} minutes.", minutes(began, ended))),
        field("TextField", "minutes", "Shorten by (minutes)", screen, json!({"placeholder": "e.g. 10"})),
        ui::node("Form.Separator", json!({}), vec![]),
        ui::node("Form.Checkbox", json!({"id": "delete", "label": "Delete the whole session", "defaultValue": false}), vec![]),
    ];
    Page::new(title, form(children, ids))
}

impl Focus {
    /// The user goes from one team to another: the old numbers belong to the old team.
    async fn may_replace(&self, ctx: &ExtensionContext) -> Result<bool, Fault> {
        let record = Record::load(ctx).await?;
        // An unreadable old team must not keep the user from a new one.
        let team = Team::load(ctx).await.unwrap_or(None);
        if team.is_none() && record.stats.is_none() && record.running.is_none() {
            return Ok(true);
        }
        let name = team.map_or("your last team".to_owned(), |team| team.name);
        Ok(confirm(ctx, "Start With a New Team?", &format!("This replaces {name} on this computer. Your statistics and a running session are deleted here; the leaderboard of the old team stays as it is."), "Replace").await?)
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let (username, name) = (ui::clean_line(text(values, "username"), 80), ui::clean_line(text(values, "teamName"), 80));
        let webhook = Webhook::read(text(values, "webhookUrl"));
        let mut errors = vec![];
        if webhook.is_none() {
            errors.push(("webhookUrl", "Paste the address of a Discord webhook".to_owned()));
        }
        if username.is_empty() {
            errors.push(("username", "Enter your name".to_owned()));
        }
        let Some(webhook) = webhook.filter(|_| errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        if !self.may_replace(ctx).await? {
            return Ok(After::Stay);
        }
        let name = if name.is_empty() { "Study Team".to_owned() } else { name };
        let first = [Member { name: username.clone(), minutes: 0, studying: None }];
        let body = json!({"embeds": [embed(&first, &name)], "allowed_mentions": {"parse": []}});
        let sent = Request::post(format!("{}?wait=true", webhook.url()), body).timeout(10).send().await.map_err(|error| format!("{error} The message of the team may still have been posted; look into the channel before you try again."))?;
        let message = kit::show(&found(sent)?["id"]);
        if !snowflake(&message) {
            return Err(Fault::titled("Unreadable Answer", "Discord did not say which message belongs to the team. Try again."));
        }
        let team = Team { message, webhook, name, creator: true, created: now(), username };
        team.save(ctx).await?;
        done();
        let copied = sdk::copy(ctx, &team.code()).await.and_then(|reply| ui::checked(reply, "")).is_ok();
        *screen = json!({"screen": "done", "team": team.name, "creator": true});
        let hint = if copied { "The team code is on your clipboard" } else { "Copy the team code now" };
        Ok(After::Said("Team Created".into(), hint.into()))
    }

    async fn join(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let username = ui::clean_line(text(values, "username"), 80);
        let code = parse_code(text(values, "teamCode"));
        let mut errors = vec![];
        if code.is_none() {
            errors.push(("teamCode", "This is not a team code".to_owned()));
        }
        if username.is_empty() {
            errors.push(("username", "Enter your name".to_owned()));
        }
        let Some((message, webhook)) = code.filter(|_| errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        let mut team = Team { message, webhook, name: String::new(), creator: false, created: now(), username };
        let current = team.message().await?;
        team.name = team_name(&current);
        let mut all = members(&current);
        if all.iter().any(|member| member.name == team.username) {
            return Err(kit::invalid(screen, payload, &[("username", "Somebody in this team already has this name".into())]));
        }
        if all.len() >= MOST_MEMBERS {
            return Err(Fault::titled("Team Is Full", format!("A team has at most {MOST_MEMBERS} members.")));
        }
        if !self.may_replace(ctx).await? {
            return Ok(After::Stay);
        }
        all.push(Member { name: team.username.clone(), minutes: 0, studying: None });
        team.write(all).await?;
        team.save(ctx).await?;
        done();
        *screen = json!({"screen": "done", "team": team.name, "creator": false});
        Ok(After::Said("Team Joined".into(), format!("Welcome to {}", team.name)))
    }

    async fn change_session(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value, delete: bool) -> Result<After, Fault> {
        let (began, ended) = Record::load(ctx).await?.last.ok_or("There is no session to change")?;
        let length = minutes(began, ended);
        if delete || payload["formValues"]["delete"] == true {
            if !confirm(ctx, "Delete the Last Session?", &format!("Its {length} minutes are taken from your statistics and from the leaderboard."), "Delete").await? {
                return Ok(After::Stay);
            }
            correct(ctx, None).await?;
            return Ok(After::Changed("Session Deleted".into(), String::new()));
        }
        let less = text(&payload["formValues"], "minutes").trim().parse::<u64>().ok().filter(|less| *less > 0);
        let error = match less {
            None => "Enter a whole number above 0".to_owned(),
            Some(less) if less > length => format!("The session took only {length} minutes"),
            Some(less) => {
                correct(ctx, Some(less)).await?;
                set(screen, "values", Value::Null);
                set(screen, "errors", Value::Null);
                return Ok(After::Changed("Session Shortened".into(), format!("{less} minutes less")));
            }
        };
        Err(kit::invalid(screen, payload, &[("minutes", error)]))
    }

    async fn reset(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        if !confirm(ctx, "Reset All Study Times?", "The time of every member of the team is set to 0. This cannot be undone.", "Reset All Times").await? {
            return Ok(After::Stay);
        }
        let team = Team::load(ctx).await?.filter(|team| team.creator).ok_or_else(no_team)?;
        let all = team.members().await?.into_iter().map(|member| Member { minutes: 0, studying: None, ..member }).collect();
        team.write(all).await?;
        kit::change(ctx, STORE, |store| {
            set(store, "stats", Stats { day: today(), ..Stats::default() }.write());
            Ok(())
        })
        .await?;
        done();
        Ok(After::Changed("Times Reset".into(), "Every member starts at 0 again".into()))
    }

    async fn leave(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        let hint = "The team is forgotten on this computer. Your name and time stay on its leaderboard. To come back you need the team code and another name.";
        if !confirm(ctx, "Leave This Team?", hint, "Leave Team").await? {
            return Ok(After::Stay);
        }
        secrets::remove(ctx, TEAM).await?;
        kit::change(ctx, STORE, |store| {
            set(store, "creator", false);
            Ok(())
        })
        .await?;
        done();
        Ok(After::Changed("You Left the Team".into(), "You can join another one at any time".into()))
    }
}

impl App for Focus {
    fn home(&self, _payload: &Value) -> Value {
        json!({"screen": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "screen").to_owned();
        if matches!(kind.as_str(), "create-team" | "join-team" | "done") {
            return Ok(());
        }
        set(screen, "record", sdk::read_store(ctx, STORE).await?);
        if kind == "modify-session" || screen["polled"] == true {
            return Ok(());
        }
        let team = Team::load(ctx).await?;
        set(screen, "members", Value::Null);
        set(screen, "trouble", "");
        let Some(team) = team else {
            set(screen, "team", "");
            return if kind == "my-stats" { Ok(()) } else { Err(no_team()) };
        };
        set(screen, "team", team.name.as_str());
        set(screen, "username", team.username.as_str());
        set(screen, "creator", team.creator);
        set(screen, "created", local(team.created).map(|time| date(time.date_naive())).unwrap_or_default());
        if kind == "team-settings" && !team.creator {
            return Ok(());
        }
        match team.members().await {
            Ok(all) => {
                let all: Vec<Value> = all.into_iter().map(|one| json!({"name": one.name, "minutes": one.minutes, "studying": one.studying})).collect();
                set(screen, "members", all);
            }
            // The own numbers are there without Discord.
            Err(fault) if kind == "my-stats" => set(screen, "trouble", fault.message),
            Err(fault) => return Err(fault),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "screen") {
            "leaderboard" => leaderboard(screen, view),
            "team-settings" => settings(screen, view),
            "modify-session" => modify(screen, view),
            "done" => {
                let team = ui::escape_markdown(text(screen, "team"));
                if screen["creator"] == true {
                    let code = view.action("Copy Team Code", "code", Value::Null);
                    let markdown = format!("# {team}\n\nThe team is ready. Give the team code to the people who should join.\n\nTreat the code like a password: everybody who has it can write into the Discord channel.");
                    return Page::new("Team Created", kit::detail(&markdown, vec![], vec![code]));
                }
                let name = copy(view, "Copy Team Name", text(screen, "team"), "Name Copied");
                Page::new("Team Joined", kit::detail(&format!("# {team}\n\nYou are on the leaderboard now. Start a focus session to add time."), vec![], vec![name]))
            }
            "my-stats" => statistics(screen, view),
            _ => entry(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => self.create(ctx, payload, screen).await,
            "join" => self.join(ctx, payload, screen).await,
            "code" => {
                let team = Team::load(ctx).await?.ok_or_else(no_team)?;
                ui::checked(sdk::copy(ctx, &team.code()).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Team Code Copied".into(), String::new()))
            }
            "start" => Ok(After::Changed("Session Started".into(), start(ctx).await?)),
            "stop" => Ok(After::Changed("Session Finished".into(), stop(ctx).await?)),
            "shorten" => self.change_session(ctx, payload, screen, false).await,
            "delete" => self.change_session(ctx, payload, screen, true).await,
            "reset" => self.reset(ctx).await,
            "leave" => self.leave(ctx).await,
            _ => Ok(After::Redraw),
        }
    }
}

// ---- Menu bar ----

pub struct Clock;

fn clock_menu(record: &Record, trouble: Option<String>, now: i64, today: &str) -> Menu {
    let mut menu = Menu::named("FocusFlow");
    if let Some(trouble) = trouble {
        menu.label(&format!("⚠ {trouble}"));
        menu.separator();
    }
    if let Some(began) = record.running {
        let time = duration(minutes(began, now));
        menu.title.clone_from(&time);
        menu.tooltip = format!("FocusFlow: focusing for {time}");
        menu.label(&format!("Focusing: {time}"));
        menu.action("Stop Focus Session", json!({"do": "stop"}));
    } else {
        menu.action("Start Focus Session", json!({"do": "start"}));
        menu.command("Modify Last Session", "modify-session");
    }
    if let Some(stats) = &record.stats {
        menu.separator();
        menu.label(&format!("Total Focus: {}", duration(stats.total)));
        menu.label(&format!("Sessions Today: {}", stats.sessions_today(today)));
        menu.label(&format!("Longest Focus: {}", duration(stats.longest)));
    }
    menu.separator();
    menu.command("View Leaderboard", "leaderboard");
    menu.command("My Focus Stats", "my-stats");
    if record.creator {
        menu.command("Team Settings", "team-settings");
    }
    menu.separator();
    menu.command("Create a Team", "create-team");
    menu.command("Join a Team", "join-team");
    menu
}

impl Source for Clock {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "FocusFlow";
    const EVERY: Duration = Duration::from_secs(10);

    async fn build(ctx: &ExtensionContext, _preferences: &Value) -> Result<Menu, String> {
        let record = Record::load(ctx).await?;
        let warning = trouble().clone();
        Ok(clock_menu(&record, warning, now(), &today()))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        let result = if text(data, "do") == "start" { start(ctx).await } else { stop(ctx).await };
        if let Err(fault) = result {
            *trouble() = Some(fault.message);
        }
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let command = match command {
        "start-session" | "stop-session" | "menu-bar" if op != "extension:run-command" => return Ok(sdk::unchanged()),
        "start-session" => return Ok(sdk::no_view(&format!("Focus session started. {}", start(ctx).await?))),
        "stop-session" => return Ok(sdk::no_view(&format!("Focus session finished. {}", stop(ctx).await?))),
        "menu-bar" => return tray::enable::<Clock>(ctx, &json!({})).await,
        "create-team" => "create-team",
        "join-team" => "join-team",
        "team-settings" => "team-settings",
        "leaderboard" => "leaderboard",
        "modify-session" => "modify-session",
        "my-stats" => "my-stats",
        _ => return Err("Unknown command".into()),
    };
    kit::serve(&Focus { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "test-token_0123456789abcdef";

    #[test]
    fn only_addresses_of_discord_webhooks_count() {
        let hook = Webhook { id: "123456".into(), token: TOKEN.into() };
        for good in ["https://discord.com/api/webhooks/123456/", "https://ptb.discord.com/api/v10/webhooks/123456/", " https://discordapp.com/api/webhooks/123456/"] {
            assert_eq!(Webhook::read(&format!("{good}{TOKEN}")).as_ref(), Some(&hook), "{good}");
        }
        assert_eq!(parse_code(&format!("98765:{}\n", hook.url())), Some(("98765".into(), hook)));
        for bad in ["http://discord.com/api/webhooks/123456/", "https://discord.com.evil.example/api/webhooks/123456/", "https://evil.example/discord.com/api/webhooks/123456/", "https://discord.com/api/webhooks/12x456/", "https://a@discord.com/api/webhooks/123456/", "https://discord.com/api/123456/"] {
            assert_eq!(Webhook::read(&format!("{bad}{TOKEN}")), None, "{bad}");
        }
        for bad in ["", "мир", "98765", "../1:https://discord.com/api/webhooks/123456/test-token_0123456789abcdef", "https://discord.com/api/webhooks/123456/short"] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_leaderboard_comes_back_as_it_was_written() {
        let one = |name: &str, minutes, studying| Member { name: name.into(), minutes, studying };
        let all = vec![one("Анна 😀", 90, Some(1_700_000_000_000)), one("B. C", 90, None), one("d", 5, None), one("4 e", 0, None)];
        let message = json!({"embeds": [embed(&all, "Мост")]});
        assert_eq!(message["embeds"][0]["fields"][0], json!({"name": "🥇 Анна 😀", "value": "90m 📚 Started <t:1700000000:R>", "inline": false}));
        assert_eq!((members(&message), team_name(&message)), (all, "Мост".into()));
        let odd = json!({"embeds": [{"title": 5, "fields": [{"name": "4. Web", "value": "7m"}, {"name": "x", "value": "soon"}, {"name": "", "value": "1m"}, {"name": "y", "value": "99999999999999999999999m"}, 3]}]});
        assert_eq!((members(&odd), team_name(&odd)), (vec![one("Web", 7, None)], "Study Team".into()));
        assert!(members(&json!({"embeds": [embed(&[], "x")]})).is_empty() && members(&json!(null)).is_empty());
    }

    #[test]
    fn times_are_short() {
        assert_eq!([0, 59, 60, 1445, 44_641].map(duration), ["0m", "59m", "1h", "1d 5m", "1mo 1d 1m"]);
        assert_eq!([(0, 59_999), (0, 60_000), (5, 0)].map(|(start, end)| minutes(start, end)), [0, 1, 0]);
        assert_eq!([30_000, 300_000, 7_200_000, 200_000_000].map(|now| ago(0, now)), ["just now", "5m ago", "2h ago", "2d ago"]);
        assert_eq!([1, 2, 3, 4, 11, 21].map(|rank| place(rank, 30)), ["1st of 30", "2nd of 30", "3rd of 30", "4th of 30", "11th of 30", "21st of 30"]);
    }

    #[test]
    fn statistics_count_days() {
        let mut stats = Stats::default();
        stats.add(30, "2026-01-01");
        stats.add(50, "2026-01-01");
        assert_eq!((stats.total, stats.today, stats.longest, stats.sessions), (80, 2, 50, 2));
        stats.add(10, "2026-01-02");
        assert_eq!((stats.today, stats.sessions_today("2026-01-03"), stats.longest), (1, 0, 50));
        stats.take(4, false, "2026-01-03");
        assert_eq!((stats.total, stats.sessions, stats.day.as_str()), (86, 3, "2026-01-02"));
        stats.take(1000, true, "2026-01-02");
        assert_eq!((stats.total, stats.today, stats.sessions), (0, 0, 2));
        assert_eq!(Stats::read(&stats.write()), Some(stats));
        assert_eq!(Record::read(&json!([1])), Record::default());
    }

    #[test]
    fn the_menu_shows_the_running_clock() {
        let mut record = Record { running: Some(0), creator: true, ..Record::default() };
        let menu = clock_menu(&record, None, 25 * 60_000, "");
        assert_eq!((menu.title.as_str(), menu.entries[0].0.as_str(), menu.entries[1].0.as_str()), ("25m", "Focusing: 25m", "Stop Focus Session"));
        assert!(menu.entries.iter().any(|(title, _)| title == "Team Settings"));
        record.running = None;
        let menu = clock_menu(&record, Some("No way".into()), 0, "");
        assert_eq!((menu.title.as_str(), menu.entries[0].0.as_str(), menu.entries[2].0.as_str()), ("", "⚠ No way", "Start Focus Session"));
    }
}
