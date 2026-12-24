//! FIFA World Cup 2026: schedule and results from FIFA's public feed, a menu with the scores
//! in the menu bar or tray, and goal alerts.
//!
//! The app does not run commands on a timer, so the menu and the alerts share one loop in
//! this process, kept alive by a background lease each.
use crate::shared::{self, age, first, id, int, list, show, Phase, Step};
use chrono::{DateTime, Duration as Span, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

const SERVICE: &str = "FIFA";
const API: &str = "https://api.fifa.com/api/v3";
const SCHEDULE: &str = "https://api.fifa.com/api/v3/calendar/matches?language=en&count=104&idSeason=285023";
const SCHEDULE_PAGE: &str =
    "https://www.fifa.com/en/tournaments/mens/worldcup/canadamexicousa2026/scores-fixtures";
const SCOREBOARD: &str = "https://www.espn.com/soccer/scoreboard";
const STORE: &str = "settings";
const LIST_POLL: u64 = 60_000;
const MATCH_POLL: u64 = 30_000;
/// More matches than this are never played at the same time.
const MAX_LIVE: usize = 4;
/// Lease keys. The first one is also the tray resource.
const MENU: &str = "menubar";
const GOALS: &str = "goals";
const MAX_MENU: usize = 104;

const fn pace(seconds: u64) -> Duration {
    // Protocol tests cannot wait for minutes.
    if cfg!(feature = "fixture-network") { Duration::from_millis(seconds * 5) } else { Duration::from_secs(seconds) }
}
/// How often the loop looks whether there is something to do. No network is involved.
const TICK: Duration = pace(15);
/// Between two requests while a match is on.
const LIVE_PACE: Duration = pace(60);
const RETRY_PACE: Duration = pace(300);
const QUIET_PACE: Duration = pace(6 * 3600);
/// A notification keeps the extension running until it is taken back.
const ALERT_LIFE: Duration = pace(600);

// ---- Matches ----

/// Texts come as a list of translations.
fn words(value: &Value) -> String {
    list(value).first().map(|entry| show(&entry["Description"])).unwrap_or_default()
}

fn kickoff(game: &Value) -> Option<DateTime<Utc>> {
    shared::utc(ui::text(game, "Date"))
}

/// The state of a match in words. Codes for postponed and abandoned matches never occurred in
/// this tournament's data, so they rest on FIFA's usage elsewhere.
fn status(game: &Value, now: DateTime<Utc>) -> (Phase, String) {
    let minute = show(&game["MatchTime"]);
    let begun = kickoff(game).map(|start| now - start);
    match int(&game["MatchStatus"]) {
        Some(0) => {
            let how = match int(&game["ResultType"]) {
                Some(2) => "After penalties",
                Some(3) => "After extra time",
                _ => "Full time",
            };
            (Phase::Finished, how.into())
        }
        Some(3) => {
            // A feed that forgets to end a match must not be polled for ever.
            if begun.is_some_and(|time| time > Span::hours(6)) {
                return (Phase::Finished, "Result not confirmed".into());
            }
            let label = match int(&game["Period"]) {
                Some(4) => "Half-time".into(),
                Some(6) => "Extra time next".into(),
                Some(7 | 9) => format!("Extra time {minute}"),
                Some(8) => "Extra time, break".into(),
                Some(11) => "Penalties".into(),
                _ => first(&[minute, "Live".into()]),
            };
            (Phase::Live, label.trim().into())
        }
        Some(4) => (Phase::Off, "Abandoned".into()),
        Some(7) => (Phase::Off, "Postponed".into()),
        Some(8) => (Phase::Off, "Cancelled".into()),
        Some(12) => (Phase::Upcoming, "Line-ups are out".into()),
        _ => (Phase::Upcoming, String::new()),
    }
}

/// A team, or who it will be: "W101" is the winner of match 101.
fn team(game: &Value, side: &str) -> String {
    let team = &game[side];
    let name = first(&[words(&team["TeamName"]), show(&team["ShortClubName"]), show(&team["Abbreviation"])]);
    if !name.is_empty() {
        return name;
    }
    let place = show(&game[if side == "Home" { "PlaceHolderA" } else { "PlaceHolderB" }]);
    let number = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    match (place.strip_prefix('W'), place.strip_prefix('L')) {
        (Some(rest), _) if number(rest) => format!("Winner of match {rest}"),
        (_, Some(rest)) if number(rest) => format!("Loser of match {rest}"),
        _ => first(&[place, "To be decided".into()]),
    }
}

fn goals(game: &Value) -> Option<(i64, i64)> {
    Some((int(&game["HomeTeamScore"])?, int(&game["AwayTeamScore"])?))
}

fn versus(game: &Value, now: DateTime<Utc>) -> String {
    let (home, away) = (team(game, "Home"), team(game, "Away"));
    let (phase, _) = status(game, now);
    match (phase, goals(game)) {
        (Phase::Live | Phase::Finished, Some((h, a))) => {
            let shootout = match (int(&game["HomeTeamPenaltyScore"]), int(&game["AwayTeamPenaltyScore"])) {
                (Some(h), Some(a)) if h + a > 0 => format!(" ({h}–{a} pens)"),
                _ => String::new(),
            };
            format!("{home} {h}–{a}{shootout} {away}")
        }
        _ => format!("{home} – {away}"),
    }
}

fn starts(game: &Value) -> String {
    match kickoff(game) {
        Some(time) if game["TimeDefined"] == false => {
            format!("{}, time to be confirmed", shared::day(time.with_timezone(&Local).date_naive(), shared::today()))
        }
        Some(time) => shared::local_moment(time),
        None => "Date to be confirmed".into(),
    }
}

/// "Spain 1–0 Argentina, 67'".
fn line(game: &Value, now: DateTime<Utc>) -> String {
    let (phase, label) = status(game, now);
    match phase {
        Phase::Finished if label == "Full time" => versus(game, now),
        Phase::Upcoming => format!("{}, {}", versus(game, now), starts(game)),
        _ => format!("{}, {label}", versus(game, now)),
    }
}

fn address(game: &Value) -> Option<String> {
    let part = |key: &str| Some(id(&game[key])).filter(|id| !id.is_empty());
    Some(format!("{}/{}/{}/{}", part("IdCompetition")?, part("IdSeason")?, part("IdStage")?, part("IdMatch")?))
}

fn page(game: &Value) -> String {
    match address(game) {
        Some(address) => format!("https://www.fifa.com/fifaplus/en/match-centre/match/{address}"),
        None => SCHEDULE_PAGE.into(),
    }
}

/// Goals of one side with the scorer's name. The feed lists a goal under the side that it
/// counts for, so a scorer from the other squad means an own goal.
fn scorers(live: &Value, side: &str, other: &str) -> Vec<Value> {
    let find = |team: &str, player: &str| {
        list(&live[team]["Players"]).iter().find(|p| id(&p["IdPlayer"]) == player).map(|p| words(&p["PlayerName"]))
    };
    list(&live[side]["Goals"])
        .iter()
        .take(40)
        .map(|goal| {
            let player = id(&goal["IdPlayer"]);
            let own = find(side, &player);
            let foreign = if own.is_none() { find(other, &player) } else { None };
            json!({
                "minute": show(&goal["Minute"]),
                "own": foreign.is_some(),
                "name": first(&[own.or(foreign).unwrap_or_default(), "Unknown player".into()]),
            })
        })
        .collect()
}

/// Puts what the live feed knows into a match of the schedule.
fn merge(game: &mut Value, live: &Value) {
    for key in ["MatchTime", "MatchStatus", "ResultType", "Period", "Attendance", "HomeTeamPenaltyScore", "AwayTeamPenaltyScore"] {
        if !live[key].is_null() {
            game[key] = live[key].clone();
        }
    }
    for (side, other) in [("HomeTeam", "AwayTeam"), ("AwayTeam", "HomeTeam")] {
        if !live[side]["Score"].is_null() {
            game[format!("{side}Score")] = live[side]["Score"].clone();
        }
        game[format!("{side}Scorers")] = scorers(live, side, other).into();
    }
}

async fn detail(game: &Value, max_age: Duration) -> Result<Arc<Value>, String> {
    let address = address(game).ok_or("FIFA has no page for this match")?;
    shared::get(SERVICE, &format!("{API}/live/football/{address}?language=en"), max_age).await
}

/// All matches in order. The schedule can lag behind, so running matches are looked up.
async fn schedule(max_age: Duration) -> Result<Vec<Value>, String> {
    let data = shared::get(SERVICE, SCHEDULE, max_age).await?;
    let mut games: Vec<Value> =
        data["Results"].as_array().ok_or("FIFA's schedule has changed")?.iter().filter(|g| !id(&g["IdMatch"]).is_empty()).take(200).cloned().collect();
    games.sort_by_key(kickoff);
    let now = Utc::now();
    for game in games.iter_mut().filter(|game| status(game, now).0 == Phase::Live).take(MAX_LIVE) {
        // Without the details the schedule's own score is shown.
        if let Ok(live) = detail(game, max_age).await {
            merge(game, &live);
        }
    }
    Ok(games)
}

/// What matters most right now, in one line.
fn headline(games: &[Value], now: DateTime<Utc>) -> String {
    let of = |phase: Phase| games.iter().filter(move |game| status(game, now).0 == phase);
    let live: Vec<String> = of(Phase::Live).map(|game| line(game, now)).collect();
    if !live.is_empty() {
        return live.join(" | ");
    }
    if let Some(next) = of(Phase::Upcoming).next() {
        return format!("Next: {}", line(next, now));
    }
    match of(Phase::Finished).next_back() {
        Some(last) => format!("The World Cup is over. {}: {}", first(&[words(&last["StageName"]), "Last match".into()]), line(last, now)),
        None => "No matches".into(),
    }
}

// ---- Settings ----

async fn settings(ctx: &ExtensionContext) -> Value {
    // An unreadable file means defaults, not an extension that cannot be opened.
    sdk::read_store(ctx, STORE).await.unwrap_or_else(|_| json!({}))
}

async fn save(ctx: &ExtensionContext, key: &'static str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        store[key] = value;
        Ok(())
    })
    .await
    .map(|_| ())
}

fn flag(code: &str) -> String {
    match code {
        "" => "⚽".into(),
        code => format!("{API}/picture/flags-sq-2/{code}"),
    }
}

// ---- Menu bar and alerts ----

struct Watch {
    /// The menu is shown, for this many days around today; `None` inside means all.
    menu: Option<Option<i64>>,
    /// Goals are announced; the text is the code of the user's own team.
    goals: Option<String>,
    games: Vec<Value>,
    /// Why the last request failed.
    trouble: Option<String>,
    next: Option<Instant>,
    /// Last known scores, for noticing goals.
    scores: BTreeMap<String, (i64, i64)>,
    /// What the tray shows, to leave it alone while nothing changes.
    shown: Value,
    alerts: Vec<(String, Instant)>,
}

static WATCH: Mutex<Watch> = Mutex::const_new(Watch {
    menu: None,
    goals: None,
    games: vec![],
    trouble: None,
    next: None,
    scores: BTreeMap::new(),
    shown: Value::Null,
    alerts: vec![],
});

fn days(preference: &str) -> Option<i64> {
    match preference {
        "all" => None,
        days => Some(days.parse().ok().filter(|days| (0..=60).contains(days)).unwrap_or(0)),
    }
}

/// When the next request is due, or never once every match is over.
fn pace_for(games: &[Value], now: DateTime<Utc>) -> Option<Duration> {
    let mut wait: Option<Duration> = None;
    for game in games {
        let (phase, _) = status(game, now);
        let until = match (phase, kickoff(game)) {
            (Phase::Live, _) => return Some(LIVE_PACE),
            (Phase::Upcoming, Some(start)) if now >= start && now - start < Span::hours(4) => return Some(LIVE_PACE),
            (Phase::Upcoming, Some(start)) => (start - now).to_std().unwrap_or(QUIET_PACE),
            (Phase::Upcoming, None) => QUIET_PACE,
            _ => continue,
        };
        wait = Some(wait.unwrap_or(QUIET_PACE).min(until).min(QUIET_PACE));
    }
    // A kick-off that is a second away is not a reason to ask twice.
    wait.map(|wait| wait.max(LIVE_PACE))
}

/// Matches of the menu as (day, line, key) in the order live, coming, past.
fn menu_items(watch: &Watch, now: DateTime<Utc>, today: NaiveDate) -> Vec<Value> {
    let mut items = vec![];
    if let Some(reason) = &watch.trouble {
        items.push(json!({"id": "trouble", "title": format!("Scores may be old: {reason}"), "enabled": false}));
    }
    let limit = watch.menu.flatten();
    let near = |game: &Value| match (limit, kickoff(game)) {
        (None, _) => true,
        (Some(days), Some(start)) => (start.with_timezone(&Local).date_naive() - today).num_days().abs() <= days,
        _ => false,
    };
    let mut count = 0;
    for (key, title, phases) in [
        ("live", "Live", &[Phase::Live][..]),
        ("coming", "Upcoming", &[Phase::Upcoming, Phase::Off][..]),
        ("past", "Finished", &[Phase::Finished][..]),
    ] {
        let rows: Vec<Value> = watch
            .games
            .iter()
            .filter(|game| phases.contains(&status(game, now).0) && (key == "live" || near(game)))
            .map(|game| json!({"id": format!("match-{}", id(&game["IdMatch"])), "title": line(game, now)}))
            .take(MAX_MENU - count)
            .collect();
        if rows.is_empty() {
            continue;
        }
        count += rows.len();
        items.push(json!({"id": format!("section-{key}"), "title": title, "kind": "section"}));
        items.extend(rows);
    }
    if count == 0 && watch.trouble.is_none() {
        items.push(json!({"id": "nothing", "title": "No matches on these days", "enabled": false}));
    }
    items.push(json!({"id": "line", "kind": "separator", "title": ""}));
    items.push(json!({"id": "all", "title": "Show All Matches", "commandName": "index"}));
    items.push(json!({"id": "scoreboard", "title": "Open ESPN Scoreboard"}));
    items.push(match watch.next.is_none() {
        true => json!({"id": "alerts", "title": "Goal Alerts (every match has been played)", "enabled": false}),
        false => json!({"id": "alerts", "title": "Goal Alerts", "checked": watch.goals.is_some()}),
    });
    items.push(json!({"id": "refresh", "title": "Refresh"}));
    items.push(json!({"id": "settings", "title": "Settings…"}));
    items.push(json!({"id": "remove", "title": "Remove from Menu Bar"}));
    items
}

/// The text of an alert, or nothing when nobody scored since the last look.
fn goal_alert(game: &Value, before: (i64, i64), country: &str, now: DateTime<Utc>) -> Option<(String, String)> {
    let (home, away) = goals(game)?;
    let side = match (home > before.0, away > before.1) {
        (true, false) => "Home",
        (false, true) => "Away",
        (true, true) => "",
        // A goal that was taken back, or none.
        _ => return None,
    };
    let code = |side: &str| first(&[show(&game[side]["Abbreviation"]), show(&game[side]["IdCountry"])]);
    let own = !country.is_empty() && (code("Home") == country || code("Away") == country);
    let against = own && !side.is_empty() && code(side) != country;
    let title = match side {
        "" => "⚽ Goals on both sides".to_owned(),
        side if against => format!("⚽😭 {} scored", team(game, side)),
        side => format!("⚽🎉 Goal for {}", team(game, side)),
    };
    let scorer = list(&game[format!("{side}TeamScorers").as_str()]).last();
    let scorer = scorer.map(|goal| {
        let own = if goal["own"] == true { " (own goal)" } else { "" };
        format!(". {}{own} {}", show(&goal["name"]), show(&goal["minute"]))
    });
    Some((title, format!("{}{}", versus(game, now), scorer.unwrap_or_default().trim_end())))
}

impl Watch {
    /// Takes over a finished request.
    fn accept(&mut self, loaded: Result<Vec<Value>, String>, now: DateTime<Utc>) {
        let wait = match loaded {
            Ok(games) => {
                self.games = games;
                self.trouble = None;
                pace_for(&self.games, now)
            }
            Err(reason) => {
                self.trouble = Some(reason);
                let playing = self.games.iter().any(|game| status(game, now).0 == Phase::Live);
                Some(if playing { LIVE_PACE } else { RETRY_PACE })
            }
        };
        self.next = wait.map(|wait| Instant::now() + wait);
    }

    async fn show(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let now = Utc::now();
        let title = match self.games.is_empty() {
            true => "World Cup: no scores yet".into(),
            false => headline(&self.games, now),
        };
        let item = json!({
            "resourceId": MENU,
            "title": ui::clean_line(&title, 120),
            "tooltip": ui::clean_line(&title, 120),
            "icon": "resources/icon.png",
            "items": menu_items(self, now, shared::today()),
        });
        if self.shown != item {
            ui::checked(ctx.host("host.tray.set", item.clone()).await?, "Tezbar could not show the scores")?;
            self.shown = item;
        }
        Ok(())
    }

    async fn show_menu(&mut self, ctx: &ExtensionContext, days: Option<i64>) -> Result<(), String> {
        self.menu = Some(days);
        self.shown = Value::Null;
        let mut result = self.show(ctx).await;
        if result.is_ok() {
            let data = json!({"daysToShow": days.map_or("all".into(), |days| days.to_string())});
            if !retain(ctx, MENU, data).await {
                // Without the lease the scores would freeze: show nothing instead.
                let _ = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await;
                result = Err("Tezbar could not keep the scores running. Try again.".into());
            }
        }
        if result.is_err() {
            self.menu = None;
            self.shown = Value::Null;
        }
        result
    }

    /// Gives the lease back first. If that fails the entry stays, so it can be tried again.
    async fn hide_menu(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        release(ctx, MENU).await?;
        self.menu = None;
        self.shown = Value::Null;
        let reply = ctx.host("host.tray.remove", json!({"resourceId": MENU})).await?;
        ui::checked(reply, "Tezbar could not remove the scores. Try again.").map(|_| ())
    }

    /// Starts announcing goals. `false` when no match is left.
    async fn start_goals(&mut self, ctx: &ExtensionContext, country: &str) -> Result<bool, String> {
        if self.next.is_none() && self.trouble.is_none() {
            return Ok(false);
        }
        if !retain(ctx, GOALS, json!({"country": country})).await {
            return Err("Tezbar could not keep the goal alerts running. Try again.".into());
        }
        if self.goals.is_none() {
            // Goals from before are not news.
            self.scores.clear();
            self.compare(Utc::now(), "");
        }
        self.goals = Some(country.to_owned());
        Ok(true)
    }

    async fn stop_goals(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        if self.goals.is_some() {
            release(ctx, GOALS).await?;
            self.goals = None;
        }
        Ok(())
    }

    /// Remembers the scores and answers the alerts for what changed.
    fn compare(&mut self, now: DateTime<Utc>, country: &str) -> Vec<(String, String, String)> {
        let mut alerts = vec![];
        for game in &self.games {
            let key = id(&game["IdMatch"]);
            let score = match (status(game, now).0, goals(game)) {
                (Phase::Upcoming, _) => (0, 0),
                (Phase::Live | Phase::Finished, Some(score)) => score,
                _ => continue,
            };
            if let Some(before) = self.scores.insert(key.clone(), score) {
                if let Some((title, body)) = goal_alert(game, before, country, now) {
                    alerts.push((format!("goal-{key}-{}-{}", score.0, score.1), title, body));
                }
            }
        }
        alerts
    }

    async fn announce(&mut self, ctx: &ExtensionContext) {
        let Some(country) = self.goals.clone() else { return };
        for (id, title, body) in self.compare(Utc::now(), &country) {
            if ctx.host("host.notifications.show", json!({"id": id, "title": title, "body": body})).await.is_ok() {
                self.alerts.push((id, Instant::now()));
            }
        }
        // After the last match nothing can happen any more.
        if self.next.is_none() {
            let _ = self.stop_goals(ctx).await;
        }
    }

    async fn tidy(&mut self, ctx: &ExtensionContext) {
        let (old, new) = std::mem::take(&mut self.alerts).into_iter().partition(|(_, at)| at.elapsed() > ALERT_LIFE);
        self.alerts = new;
        for (id, _) in old {
            let _ = ctx.host("host.notifications.remove", json!({"id": id})).await;
        }
    }
}

async fn retain(ctx: &ExtensionContext, key: &str, data: Value) -> bool {
    ctx.host("host.background.retain", json!({"key": key, "durable": true, "data": data}))
        .await
        .is_ok_and(|reply| reply["retained"] == true && reply["key"] == key)
}

async fn release(ctx: &ExtensionContext, key: &str) -> Result<(), String> {
    let reply = ctx.host("host.background.release", json!({"key": key})).await?;
    if reply["retained"] != false {
        return Err("Tezbar could not stop the live scores. Try again.".into());
    }
    Ok(())
}

/// Loads the scores and brings the menu and the alerts up to date.
async fn update(ctx: &ExtensionContext) {
    // The lock is not held during the request, so the menu keeps answering.
    let loaded = schedule(shared::FRESH).await;
    let mut watch = WATCH.lock().await;
    watch.accept(loaded, Utc::now());
    watch.announce(ctx).await;
    if watch.menu.is_some() {
        let _ = watch.show(ctx).await;
    }
}

/// Starts the loop. It does nothing until the menu or the alerts are switched on.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            let due = {
                let mut watch = WATCH.lock().await;
                if !watch.alerts.is_empty() {
                    watch.tidy(&background).await;
                }
                if watch.menu.is_none() && watch.goals.is_none() {
                    continue;
                }
                let due = watch.next.is_some_and(|next| next <= Instant::now());
                if !due && watch.menu.is_some() {
                    // "Tomorrow" becomes "Today" without any request.
                    let _ = watch.show(&background).await;
                }
                due
            };
            if due {
                update(&background).await;
            }
        }
    })
}

/// Tezbar restarted and hands back a durable lease. That must also work without a network;
/// the loop then tries again.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let data = &params["data"];
    let muted = settings(ctx).await["muted"] == true;
    let loaded = schedule(shared::RECENT).await;
    let mut watch = WATCH.lock().await;
    watch.accept(loaded, Utc::now());
    match ui::text(params, "key") {
        MENU => watch.show_menu(ctx, days(ui::text(data, "daysToShow"))).await?,
        GOALS => {
            if muted || !watch.start_goals(ctx, &country_code(ui::text(data, "country"))).await? {
                release(ctx, GOALS).await?;
            }
        }
        _ => return Err("Unknown background key".into()),
    }
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    let action = ui::text(params, "actionId");
    if params["resourceId"] != MENU {
        // A click on a notification needs nothing more than showing the app.
        return Ok(json!(true));
    }
    match action {
        "remove" => WATCH.lock().await.hide_menu(ctx).await?,
        "refresh" => update(ctx).await,
        "scoreboard" => {
            ui::open_url(ctx, SCOREBOARD).await?;
        }
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
        }
        "alerts" => {
            let running = WATCH.lock().await.goals.is_some();
            mute(ctx, running).await?;
        }
        _ => {
            if let Some(key) = action.strip_prefix("match-") {
                let link = WATCH.lock().await.games.iter().find(|game| id(&game["IdMatch"]) == key).map(page);
                ui::open_url(ctx, &link.unwrap_or_else(|| SCHEDULE_PAGE.into())).await?;
            }
        }
    }
    Ok(json!(true))
}

/// Switches the goal alerts and says what that means.
async fn mute(ctx: &ExtensionContext, muted: bool) -> Result<&'static str, String> {
    save(ctx, "muted", json!(muted)).await?;
    let country = country_code(ui::text(&settings(ctx).await, "country"));
    let loaded = if muted { None } else { Some(schedule(shared::RECENT).await) };
    let mut watch = WATCH.lock().await;
    let mut message = "Goal alerts are off";
    if let Some(loaded) = loaded {
        watch.accept(loaded, Utc::now());
        message = match watch.start_goals(ctx, &country).await? {
            true => "Goal alerts are on",
            false => "Goal alerts are on, but every match has been played",
        };
    } else {
        watch.stop_goals(ctx).await?;
    }
    if watch.menu.is_some() {
        watch.show(ctx).await?;
    }
    Ok(message)
}

fn country_code(raw: &str) -> String {
    if raw.len() == 3 && raw.bytes().all(|b| b.is_ascii_uppercase()) { raw.into() } else { String::new() }
}

async fn menubar(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let games = schedule(shared::RECENT).await?;
    let mut watch = WATCH.lock().await;
    watch.accept(Ok(games), Utc::now());
    watch.show_menu(ctx, days(ui::text(preferences, "daysToShow"))).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") {
        "World Cup scores are in the menu bar"
    } else {
        "World Cup scores are in the system tray"
    }))
}

async fn score(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let country = country_code(ui::text(preferences, "country"));
    let muted = settings(ctx).await["muted"] == true;
    save(ctx, "country", json!(country)).await?;
    let games = schedule(shared::RECENT).await?;
    let text = headline(&games, Utc::now());
    let mut watch = WATCH.lock().await;
    watch.accept(Ok(games), Utc::now());
    let alerts = !muted && watch.start_goals(ctx, &country).await?;
    Ok(sdk::no_view(&if alerts { format!("{text}. Goal alerts are on.") } else { text }))
}

// ---- Screens ----

fn round(game: &Value) -> String {
    first(&[words(&game["GroupName"]), words(&game["StageName"])])
}

fn facts(kind: &str, game: &Value, now: DateTime<Utc>) -> Vec<Value> {
    let (_, label) = status(game, now);
    let stage = words(&game["StageName"]);
    let referee = list(&game["Officials"]).iter().find(|o| o["OfficialType"] == 1).map(|o| words(&o["NameShort"]));
    let shapes = (show(&game["Home"]["Tactics"]), show(&game["Away"]["Tactics"]));
    shared::labels(
        kind,
        &[
            ("Status", first(&[label, "Scheduled".into()])),
            ("Kick-off", starts(game)),
            ("Stage", stage),
            ("Group", words(&game["GroupName"])),
            ("Stadium", words(&game["Stadium"]["Name"])),
            ("City", words(&game["Stadium"]["CityName"])),
            ("Attendance", int(&game["Attendance"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
            ("Referee", referee.unwrap_or_default()),
            ("Formations", if shapes.0.is_empty() || shapes.1.is_empty() { String::new() } else { format!("{} against {}", shapes.0, shapes.1) }),
        ],
    )
}

const FILTERS: [(&str, &str); 3] = [("next", "Next Matches"), ("prev", "Previous Matches"), ("all", "All Matches")];

async fn matches(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let saved = settings(ctx).await;
    let known = |text: &str| FILTERS.iter().any(|(value, _)| *value == text).then(|| text.to_owned());
    let old = known(ui::text(&saved, "filter")).unwrap_or_else(|| "all".into());
    let filter = known(ui::text(screen, "filter")).unwrap_or_else(|| old.clone());
    if filter != old {
        save(ctx, "filter", json!(filter)).await?;
    }
    let details = saved["details"] == true;
    let alerting = WATCH.lock().await.goals.is_some();
    let games = schedule(age(fresh)).await?;
    let now = Utc::now();
    let mut view = ui::View::default();
    let options: Vec<_> = FILTERS.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let dropdown = shared::choice(&mut view, "Matches", &filter, "filter", json!({}), &options);
    let common = [
        view.action(if details { "Hide Details" } else { "Show Details" }, "details", !details),
        view.action(if alerting { "Turn Off Goal Alerts" } else { "Turn On Goal Alerts" }, "mute", alerting),
        view.action("Open Schedule on fifa.com", "open", SCHEDULE_PAGE),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut chosen: Vec<&Value> = games
        .iter()
        .filter(|game| {
            let (phase, _) = status(game, now);
            let past = phase == Phase::Finished || (phase == Phase::Off && kickoff(game).is_some_and(|time| time < now));
            match filter.as_str() {
                "next" => !past,
                "prev" => past,
                _ => true,
            }
        })
        .collect();
    if filter == "prev" {
        chosen.reverse();
    }
    let (mut sections, mut live): (Vec<(String, Vec<Value>)>, bool) = (vec![], false);
    for game in chosen {
        let (phase, label) = status(game, now);
        live |= phase == Phase::Live;
        let local = kickoff(game).map(|time| time.with_timezone(&Local));
        let day = local.map_or("Date to be confirmed".into(), |time| shared::day(time.date_naive(), shared::today()));
        let key = id(&game["IdMatch"]);
        let mut actions = vec![
            view.action("Show Match", "push", json!({"v": "match", "id": key})),
            view.action("Open on fifa.com", "open", page(game)),
        ];
        actions.extend_from_slice(&common);
        let when = match (phase, local) {
            (Phase::Upcoming, Some(time)) if game["TimeDefined"] != false => time.format("%H:%M").to_string(),
            _ => String::new(),
        };
        let label = if label == "Full time" { String::new() } else { label };
        let accessories = [if phase == Phase::Live { format!("🔴 {label}") } else { label }, when];
        let icon = flag(&id(&game["Home"]["IdCountry"]));
        let subtitle = if details { String::new() } else { round(game) };
        let mut row = shared::row(&format!("match-{key}"), &versus(game, now), &subtitle, &icon, &accessories, &actions);
        if details {
            row = shared::with_detail(row, facts("List.Item.Detail", game, now));
        }
        let hidden = [round(game), words(&game["Stadium"]["CityName"]), show(&game["Home"]["Abbreviation"]), show(&game["Away"]["Abbreviation"])];
        let row = shared::keywords(row, &hidden);
        match sections.last_mut().filter(|(title, _)| *title == day) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((day, vec![row])),
        }
    }
    if sections.is_empty() {
        let text = if filter == "next" { "Every match has been played. Choose Previous Matches in the menu." } else { "No matches here yet." };
        return Ok(shared::notice(state, view, "World Cup", text, &common, Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"isShowingDetail": details, "searchBarPlaceholder": "Filter by team, group or city",
            "searchBarAccessory": dropdown, "actionIds": common}),
        sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect(),
    );
    Ok(shared::finish(state, view, "World Cup", root, live.then_some(LIST_POLL)))
}

async fn game(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = id(&screen["id"]);
    let games = schedule(age(fresh)).await?;
    let mut game = games.into_iter().find(|game| id(&game["IdMatch"]) == key).ok_or("FIFA no longer lists this match")?;
    let now = Utc::now();
    if status(&game, now).0 != Phase::Upcoming {
        if let Ok(live) = detail(&game, age(fresh)).await {
            merge(&mut game, &live);
        }
    }
    let (phase, label) = status(&game, now);
    let name = versus(&game, now);
    let headline = match phase {
        Phase::Upcoming => {
            let left = kickoff(&game).map(|time| shared::countdown(time - now)).unwrap_or_default();
            format!("Kick-off {}{}", starts(&game), if left.is_empty() { left } else { format!(" ({left})") })
        }
        _ => label,
    };
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&headline));
    for (side, scorers) in [("Home", "HomeTeamScorers"), ("Away", "AwayTeamScorers")] {
        let lines: Vec<String> = list(&game[scorers])
            .iter()
            .map(|goal| {
                let own = if goal["own"] == true { " (own goal)" } else { "" };
                format!("- **{}** {}{own}", ui::escape_markdown(&show(&goal["minute"])), ui::escape_markdown(&show(&goal["name"])))
            })
            .collect();
        if !lines.is_empty() {
            markdown.push_str(&format!("\n## Goals for {}\n\n{}\n", ui::escape_markdown(&team(&game, side)), lines.join("\n")));
        }
    }
    let mut view = ui::View::default();
    let actions = vec![
        view.action("Open on fifa.com", "open", page(&game)),
        view.action("Copy Score", "copy", line(&game, now)),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts("Detail", &game, now));
    Ok(shared::finish(state, view, &name, root, (phase == Phase::Live).then_some(MATCH_POLL)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("menubar", "extension:run-command") => return menubar(ctx, &payload["preferences"]).await,
        ("score-subtitle", "extension:run-command") => return score(ctx, &payload["preferences"]).await,
        ("index", _) => {}
        _ => return Ok(sdk::unchanged()),
    }
    let mut message = None;
    let (fresh, auto) = match shared::step(ctx, op, payload, state, json!({"v": "matches"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            let done = match verb.as_str() {
                "details" => save(ctx, "details", data).await.map(|_| None),
                _ => mute(ctx, data == true).await.map(Some),
            };
            match done {
                Ok(text) => message = text,
                Err(reason) => return Ok(ui::toast("That could not be changed", &reason, false)),
            }
            (false, false)
        }
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "match" => game(state, &screen, fresh).await,
        _ => matches(ctx, state, &screen, fresh).await,
    };
    let mut reply = shown.unwrap_or_else(|reason| {
        shared::failed(state, auto, "Could not load the World Cup", &reason, SCHEDULE_PAGE)
    });
    if let Some(message) = message {
        reply["effects"] = json!([{"kind": "toast", "style": "success", "title": message}]);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        shared::utc(text).unwrap()
    }

    fn sample(status: i64, home: Value, away: Value) -> Value {
        json!({
            "IdCompetition": "17", "IdSeason": "285023", "IdStage": "1", "IdMatch": "400",
            "Date": "2026-07-10T19:00:00Z", "MatchStatus": status, "MatchTime": "67'", "ResultType": 1,
            "HomeTeamScore": home, "AwayTeamScore": away,
            "Home": {"Abbreviation": "ESP", "IdCountry": "ESP", "TeamName": [{"Description": "Spain"}]},
            "Away": {"Abbreviation": "ARG", "IdCountry": "ARG", "TeamName": [{"Description": "Argentina"}]},
        })
    }

    #[test]
    fn every_match_state_has_words() {
        let now = at("2026-07-10T20:30:00Z");
        for (code, period, result, phase, label) in [
            (1, 0, 0, Phase::Upcoming, ""),
            (12, 0, 0, Phase::Upcoming, "Line-ups are out"),
            (3, 3, 0, Phase::Live, "67'"),
            (3, 4, 0, Phase::Live, "Half-time"),
            (3, 7, 0, Phase::Live, "Extra time 67'"),
            (3, 8, 0, Phase::Live, "Extra time, break"),
            (3, 11, 0, Phase::Live, "Penalties"),
            (0, 10, 1, Phase::Finished, "Full time"),
            (0, 10, 2, Phase::Finished, "After penalties"),
            (0, 10, 3, Phase::Finished, "After extra time"),
            (4, 0, 0, Phase::Off, "Abandoned"),
            (7, 0, 0, Phase::Off, "Postponed"),
            (8, 0, 0, Phase::Off, "Cancelled"),
        ] {
            let mut game = sample(code, json!(1), json!(1));
            game["Period"] = json!(period);
            game["ResultType"] = json!(result);
            assert_eq!(status(&game, now), (phase, label.to_owned()), "{code} {period} {result}");
        }
        assert_eq!(status(&sample(3, json!(1), json!(1)), at("2026-07-12T00:00:00Z")).0, Phase::Finished);
    }

    #[test]
    fn lines_name_the_score_and_the_shoot_out() {
        let now = at("2026-07-10T20:30:00Z");
        let mut game = sample(0, json!(1), json!(1));
        game["ResultType"] = json!(2);
        game["HomeTeamPenaltyScore"] = json!(4);
        game["AwayTeamPenaltyScore"] = json!(3);
        assert_eq!(line(&game, now), "Spain 1–1 (4–3 pens) Argentina, After penalties");
        assert_eq!(line(&sample(3, json!(2), json!(0)), now), "Spain 2–0 Argentina, 67'");
        let waiting = json!({"PlaceHolderA": "W101", "PlaceHolderB": "2B", "MatchStatus": 1});
        assert_eq!(versus(&waiting, now), "Winner of match 101 – 2B");
        assert_eq!(versus(&json!({}), now), "To be decided – To be decided");
    }

    #[test]
    fn alerts_follow_the_favourite_team() {
        let now = at("2026-07-10T20:30:00Z");
        let mut game = sample(3, json!(1), json!(0));
        game["HomeTeamScorers"] = json!([{"name": "Unai", "minute": "67'", "own": true}]);
        let (title, body) = goal_alert(&game, (0, 0), "", now).unwrap();
        assert_eq!((title.as_str(), body.as_str()), ("⚽🎉 Goal for Spain", "Spain 1–0 Argentina. Unai (own goal) 67'"));
        assert_eq!(goal_alert(&game, (0, 0), "ARG", now).unwrap().0, "⚽😭 Spain scored");
        assert_eq!(goal_alert(&game, (0, 0), "KAZ", now).unwrap().0, "⚽🎉 Goal for Spain");
        assert!(goal_alert(&game, (1, 0), "", now).is_none());
        // The referee took one back.
        assert!(goal_alert(&game, (2, 0), "", now).is_none());
    }

    #[test]
    fn requests_stop_with_the_tournament() {
        let now = at("2026-07-10T20:30:00Z");
        assert_eq!(pace_for(&[sample(0, json!(1), json!(0))], now), None);
        assert_eq!(pace_for(&[sample(3, json!(1), json!(0))], now), Some(LIVE_PACE));
        // Kicked off an hour and a half ago by the clock, but not yet in the feed.
        assert_eq!(pace_for(&[sample(1, json!(null), json!(null))], now), Some(LIVE_PACE));
        assert_eq!(pace_for(&[sample(1, json!(null), json!(null))], at("2026-07-08T00:00:00Z")), Some(QUIET_PACE));
        assert_eq!(pace_for(&[], now), None);
        assert!(cfg!(feature = "fixture-network") || LIVE_PACE >= Duration::from_secs(30));
    }

    #[test]
    fn the_live_feed_wins_and_finds_own_goals() {
        let mut game = sample(3, json!(0), json!(0));
        let player = |id: &str, name: &str| json!({"IdPlayer": id, "PlayerName": [{"Description": name}]});
        let live = json!({
            "MatchTime": "70'", "Period": 5,
            "HomeTeam": {"Score": 2, "Players": [player("1", "Иван 🙂")], "Goals": [{"IdPlayer": "1", "Minute": "5'"}, {"IdPlayer": "2", "Minute": "69'"}, {"IdPlayer": "9"}]},
            "AwayTeam": {"Score": 0, "Players": [player("2", "Bo")], "Goals": null},
        });
        merge(&mut game, &live);
        assert_eq!(goals(&game), Some((2, 0)));
        assert_eq!(game["HomeTeamScorers"][0]["name"], "Иван 🙂");
        assert_eq!(game["HomeTeamScorers"][1], json!({"minute": "69'", "own": true, "name": "Bo"}));
        assert_eq!(game["HomeTeamScorers"][2]["name"], "Unknown player");
        merge(&mut game, &Value::Null);
        assert_eq!(goals(&game), Some((2, 0)));
    }

    #[test]
    fn settings_from_a_file_are_checked() {
        assert_eq!(days("all"), None);
        assert_eq!(days("3"), Some(3));
        assert_eq!(days("x"), Some(0));
        assert_eq!(country_code("ESP"), "ESP");
        assert_eq!(country_code("<b>"), "");
    }
}
