//! Fotcast: football matches of a day, from the public pages of fotmob.com, and favorite teams
//! and leagues that stay on this computer.
//!
//! FotMob's own list of all matches of a day is closed to apps. The day is therefore put
//! together from the calendars of well-known leagues and of the user's favorites.
use crate::shared::{self, age, first, id, int, list, show, Step};
use chrono::{DateTime, Days, Duration as Span, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "FotMob";
const SITE: &str = "https://www.fotmob.com";
const SUGGEST: &str = "https://apigw.fotmob.com/searchapi/suggest";
const IMAGES: &str = "https://images.fotmob.com/image_resources/logo";
const STORE: &str = "favorites";
/// A page carries all that the website shows, up to 2.2 MB when this was written.
const PAGE_LIMIT: usize = 12 * 1024 * 1024;
const AT_ONCE: usize = 4;
/// Calendars change rarely, except while a match is on.
const CALENDAR: Duration = Duration::from_secs(600);
const LIVE: Duration = Duration::from_secs(45);
const MAX_LOADED: usize = 8;
const MAX_FAVORITES: usize = 200;

/// Always shown, in this order: Champions League, Premier League, LaLiga, Bundesliga, Serie A,
/// Ligue 1 and Europa League.
const LEAGUES: [&str; 7] = ["42", "47", "87", "54", "55", "53", "73"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Team,
    League,
}

impl Kind {
    fn of(name: &str) -> Self {
        if name == "leagues" { Kind::League } else { Kind::Team }
    }

    /// The name in addresses and in the store.
    fn folder(self) -> &'static str {
        if self == Kind::League { "leagues" } else { "teams" }
    }

    fn image(self, id: &str) -> String {
        format!("{IMAGES}/{}/{id}.png", if self == Kind::League { "leaguelogo" } else { "teamlogo" })
    }

    fn link(self, id: &str) -> String {
        format!("{SITE}/{}/{id}", self.folder())
    }
}

fn digits(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (!raw.is_empty() && raw.len() <= 12 && raw.bytes().all(|b| b.is_ascii_digit())).then(|| raw.to_owned())
}

// ---- Pages ----

/// One match in the same form whichever page it came from.
fn game(raw: &Value, league: &str, league_name: &str) -> Option<Value> {
    let side = |key: &str| json!({"id": id(&raw[key]["id"]), "name": show(&raw[key]["name"])});
    let status = &raw["status"];
    let score = show(&status["scoreStr"]).replace(' ', "").replace('-', "–");
    Some(json!({
        "id": digits(&show(&raw["id"]))?, "league": league, "leagueName": league_name,
        "home": side("home"), "away": side("away"), "score": score,
        "status": {
            "utcTime": status["utcTime"], "started": status["started"], "finished": status["finished"],
            "cancelled": status["cancelled"], "liveTime": status["liveTime"], "reason": status["reason"],
            "matchTimeTbd": status["matchTimeTbd"],
        },
    }))
}

fn calendar_of(kind: Kind, id: &str, props: &Value) -> Value {
    if kind == Kind::League {
        let name = show(&props["details"]["name"]);
        let games: Vec<Value> =
            list(&props["fixtures"]["allMatches"]).iter().filter_map(|raw| game(raw, id, &name)).collect();
        return json!({"name": name, "country": show(&props["details"]["country"]), "games": games});
    }
    let team = &props["fallback"][format!("team-{id}")];
    let games: Vec<Value> = list(&team["fixtures"]["allFixtures"]["fixtures"])
        .iter()
        .filter_map(|raw| {
            let cup = &raw["tournament"];
            game(raw, &digits(&show(&cup["leagueId"])).unwrap_or_default(), &show(&cup["name"]))
        })
        .collect();
    json!({"name": show(&team["details"]["name"]), "games": games})
}

fn lineup_of(team: &Value) -> Value {
    let players = |key: &str| -> Vec<Value> {
        list(&team[key])
            .iter()
            .map(|p| {
                let played = &p["performance"];
                json!({"name": show(&p["name"]), "number": show(&p["shirtNumber"]), "rating": show(&played["rating"])})
            })
            .collect()
    };
    json!({
        "formation": show(&team["formation"]), "coach": show(&team["coach"]["name"]),
        "starters": players("starters"), "subs": players("subs"),
    })
}

fn match_of(props: &Value) -> Value {
    let content = &props["content"];
    let facts = &content["matchFacts"];
    let lineup = &content["lineup"];
    let numbers = list(&content["stats"]["Periods"]["All"]["stats"])
        .iter()
        .find(|group| group["key"] == "top_stats")
        .map(|group| group["stats"].clone());
    json!({
        "general": props["general"], "teams": props["header"]["teams"], "status": props["header"]["status"],
        "info": facts["infoBox"], "events": facts["events"]["events"], "numbers": numbers,
        "home": lineup_of(&lineup["homeTeam"]), "away": lineup_of(&lineup["awayTeam"]),
    })
}

/// Loads a page and keeps of it what `pick` returns.
async fn page(
    url: String,
    max_age: Duration,
    pick: impl FnOnce(&Value) -> Value + Send + 'static,
) -> Result<Arc<Value>, String> {
    shared::cached(&url, max_age, async {
        // A short address leads to the one with the name in it.
        let request = web::Request::get(&url).follow().limit(PAGE_LIMIT).timeout(20);
        let reply = shared::send(SERVICE, request).await?;
        let read = move || {
            let data: Value = serde_json::from_str(shared::embedded(&reply.body, "__NEXT_DATA__")?).ok()?;
            Some(pick(&data["props"]["pageProps"]))
        };
        let read = tokio::task::spawn_blocking(read).await.ok().flatten();
        read.ok_or_else(|| "FotMob's page has changed and cannot be read".to_owned())
    })
    .await
}

/// Whether the score of this match can change any minute.
fn on(game: &Value, now: DateTime<Utc>) -> bool {
    let status = &game["status"];
    let start = shared::utc(ui::text(status, "utcTime"));
    status["finished"] != true
        && status["cancelled"] != true
        && start.is_some_and(|start| start <= now + Span::minutes(1) && now - start < Span::hours(4))
}

async fn calendar(kind: Kind, id: String, fresh: bool) -> Result<Arc<Value>, String> {
    let url = match kind {
        Kind::League => format!("{SITE}/leagues/{id}/fixtures"),
        Kind::Team => format!("{SITE}/teams/{id}/fixtures"),
    };
    let load = |max_age: Duration| {
        let id = id.clone();
        page(url.clone(), max_age, move |props| calendar_of(kind, &id, props))
    };
    let known = load(if fresh { LIVE } else { CALENDAR }).await?;
    if show(&known["name"]).is_empty() {
        return Err("FotMob's page has changed and cannot be read".into());
    }
    if list(&known["games"]).iter().any(|game| on(game, Utc::now())) {
        return load(LIVE).await;
    }
    Ok(known)
}

// ---- Favorites ----

async fn favorites(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE).await.map_err(|_| "Your favorites could not be read".into())
}

fn saved(store: &Value, kind: Kind) -> Vec<(String, String)> {
    list(&store[kind.folder()])
        .iter()
        .filter_map(|entry| Some((digits(&show(&entry["id"]))?, show(&entry["name"]))))
        .collect()
}

fn is_favorite(store: &Value, kind: Kind, key: &str) -> bool {
    list(&store[kind.folder()]).iter().any(|entry| id(&entry["id"]) == key)
}

/// Adds or removes one. Answers what it did.
async fn toggle(ctx: &ExtensionContext, data: &Value) -> Result<String, String> {
    let kind = Kind::of(ui::text(data, "kind"));
    let key = digits(&show(&data["id"])).ok_or("That cannot be a favorite")?;
    let name = show(&data["name"]);
    let entry = json!({"id": key, "name": name});
    let added = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let result = added.clone();
    sdk::update_store(ctx, STORE, move |store| {
        let mut entries = list(&store[kind.folder()]).to_vec();
        let before = entries.len();
        entries.retain(|old| id(&old["id"]) != key);
        if entries.len() == before {
            if before >= MAX_FAVORITES {
                return Err(format!("You can keep up to {MAX_FAVORITES} favorites of a kind"));
            }
            entries.push(entry);
            added.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        store[kind.folder()] = json!(entries);
        Ok(())
    })
    .await?;
    let now = if result.load(std::sync::atomic::Ordering::Relaxed) { "is now" } else { "is no longer" };
    Ok(format!("{name} {now} a favorite"))
}

fn favorite_action(view: &mut ui::View, store: &Value, kind: Kind, key: &str, name: &str) -> Option<String> {
    if key.is_empty() || name.is_empty() {
        return None;
    }
    let verb = if is_favorite(store, kind, key) { "Unfavorite" } else { "Favorite" };
    Some(view.action(&format!("{verb} {name}"), "favorite", json!({"kind": kind.folder(), "id": key, "name": name})))
}

// ---- Matches of a day ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Upcoming,
    Live,
    Finished,
    Off,
}

fn phase(status: &Value, now: DateTime<Utc>) -> (Phase, String) {
    let reason = first(&[show(&status["reason"]["long"]), show(&status["reason"]["short"])]);
    if status["cancelled"] == true {
        return (Phase::Off, first(&[reason, "Cancelled".into()]));
    }
    if status["finished"] == true {
        let plain = reason.is_empty() || reason.eq_ignore_ascii_case("full-time");
        return (Phase::Finished, if plain { "Full time".into() } else { reason });
    }
    if status["started"] != true {
        return (Phase::Upcoming, String::new());
    }
    // A match that never got its final whistle is not live for ever.
    if shared::utc(ui::text(status, "utcTime")).is_some_and(|start| now - start > Span::hours(6)) {
        return (Phase::Finished, "Result not confirmed".into());
    }
    let clock: String = first(&[show(&status["liveTime"]["short"]), reason])
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}'))
        .map(|c| if c == '’' { '\'' } else { c })
        .collect();
    let label = match clock.as_str() {
        "" => "Live".into(),
        "HT" => "Half-time".into(),
        "Pen" | "PEN" => "Penalties".into(),
        minute => format!("Live {}{}", minute, if minute.ends_with(|c: char| c.is_ascii_digit()) { "'" } else { "" }),
    };
    (Phase::Live, label)
}

fn versus(game: &Value, phase: Phase) -> String {
    let name = |side: &str| first(&[show(&game[side]["name"]), "To be decided".into()]);
    let score = show(&game["score"]);
    match phase {
        Phase::Live | Phase::Finished if !score.is_empty() => format!("{} {score} {}", name("home"), name("away")),
        _ => format!("{} – {}", name("home"), name("away")),
    }
}

fn clock(status: &Value) -> String {
    match shared::utc(ui::text(status, "utcTime")) {
        Some(time) if status["matchTimeTbd"] != true => time.with_timezone(&Local).format("%H:%M").to_string(),
        _ => "Time open".into(),
    }
}

/// The day on screen; empty or unreadable means today.
fn chosen_day(screen: &Value) -> NaiveDate {
    ui::text(screen, "date").parse().unwrap_or_else(|_| shared::today())
}

/// What the actions of every row on the day screen need.
struct Day {
    store: Value,
    common: Vec<String>,
    now: DateTime<Utc>,
}

impl Day {
    fn row(&self, view: &mut ui::View, game: &Value) -> Value {
        let key = show(&game["id"]);
        let (phase, label) = phase(&game["status"], self.now);
        let mut actions = vec![
            view.action("Show Match", "push", json!({"v": "match", "id": key})),
            view.action("Open Match in FotMob", "open", format!("{SITE}/match/{key}")),
        ];
        let sides = [("home", Kind::Team), ("away", Kind::Team)].map(|(side, kind)| {
            (kind, show(&game[side]["id"]), show(&game[side]["name"]))
        });
        let league = (Kind::League, show(&game["league"]), show(&game["leagueName"]));
        let all = [&sides[0], &sides[1], &league];
        for (kind, key, name) in all {
            actions.extend(favorite_action(view, &self.store, *kind, key, name));
        }
        for (kind, key, name) in all {
            if !key.is_empty() && !name.is_empty() {
                actions.push(view.action(&format!("Open {name} in FotMob"), "open", kind.link(key)));
            }
        }
        actions.extend_from_slice(&self.common);
        let icon = if phase == Phase::Live { "🔴".into() } else { sides[0].0.image(&sides[0].1) };
        let row =
            shared::row(&key, &versus(game, phase), "", &icon, &[label, clock(&game["status"])], &actions);
        shared::keywords(row, &[show(&game["leagueName"])])
    }
}

/// Puts matches into titled groups: favorite teams, favorite leagues, then the rest in the
/// order of `known`, then by name.
fn grouped(games: Vec<Value>, store: &Value, known: &[(String, String)]) -> Vec<(String, Vec<Value>)> {
    let mut groups: Vec<((usize, String), String, Vec<Value>)> = vec![];
    for game in games {
        let (league, name) = (show(&game["league"]), show(&game["leagueName"]));
        let team = ["home", "away"].iter().any(|side| is_favorite(store, Kind::Team, &show(&game[*side]["id"])));
        let place = known.iter().position(|(id, _)| *id == league).unwrap_or(known.len());
        let (rank, title) = match (team, is_favorite(store, Kind::League, &league)) {
            (true, _) => ((0, String::new()), "★ Your Teams".to_owned()),
            (_, true) => ((1 + place, name.clone()), format!("★ {name}")),
            _ => ((1000 + place, name.clone()), name),
        };
        match groups.iter_mut().find(|(known, _, _)| *known == rank) {
            Some((_, _, games)) => games.push(game),
            None => groups.push((rank, title, vec![game])),
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
        .into_iter()
        .map(|(_, title, mut games)| {
            games.sort_by_key(|game| (show(&game["status"]["utcTime"]), show(&game["home"]["name"])));
            (first(&[title, "Other matches".into()]), games)
        })
        .collect()
}

async fn day(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let store = favorites(ctx).await?;
    let mut sources: Vec<(Kind, String)> = vec![];
    let own = |kind: Kind| saved(&store, kind).into_iter().take(MAX_LOADED).map(move |(id, _)| (kind, id));
    let usual = LEAGUES.iter().map(|id| (Kind::League, (*id).to_owned()));
    for source in own(Kind::League).chain(own(Kind::Team)).chain(usual) {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    let mut pages = vec![];
    for some in sources.chunks(AT_ONCE) {
        let running: Vec<_> =
            some.iter().cloned().map(|(kind, id)| tokio::spawn(calendar(kind, id, fresh))).collect();
        for task in running {
            pages.push(task.await.unwrap_or_else(|_| Err("FotMob's page could not be read".into())));
        }
    }
    if let Some(Err(reason)) = pages.iter().find(|page| page.is_err()).filter(|_| pages.iter().all(Result::is_err)) {
        return Err(reason.clone());
    }

    let (date, today, now) = (chosen_day(screen), shared::today(), Utc::now());
    let mut known: Vec<(String, String)> = vec![];
    let (mut seen, mut games, mut missing) = (BTreeSet::new(), vec![], 0);
    for ((kind, id), page) in sources.iter().zip(&pages) {
        let Ok(page) = page else {
            missing += 1;
            continue;
        };
        if *kind == Kind::League {
            known.push((id.clone(), show(&page["name"])));
        }
        for game in list(&page["games"]) {
            let start = shared::utc(ui::text(&game["status"], "utcTime"));
            let that_day = start.is_some_and(|start| start.with_timezone(&Local).date_naive() == date);
            if that_day && seen.insert(show(&game["id"])) {
                games.push(game.clone());
            }
        }
    }
    let live = games.iter().any(|game| on(game, now));

    let mut view = ui::View::default();
    let mut options = shared::pairs(&[("all", "All Leagues"), ("favorites", "Favorites")]);
    options.extend(known.iter().cloned());
    let selected = ui::text(screen, "league");
    let selected = if options.iter().any(|(id, _)| id == selected) { selected } else { "all" };
    let dropdown = shared::choice(&mut view, "League", selected, "league", Some("league"), &options);
    games.retain(|game| match selected {
        "all" => true,
        "favorites" => {
            is_favorite(&store, Kind::League, &show(&game["league"]))
                || ["home", "away"].iter().any(|side| is_favorite(&store, Kind::Team, &show(&game[*side]["id"])))
        }
        league => game["league"] == league,
    });

    let mut common = vec![];
    for (title, target) in [("Next Day", date.checked_add_days(Days::new(1))), ("Previous Day", date.checked_sub_days(Days::new(1)))] {
        if let Some(target) = target {
            let target = if target == today { String::new() } else { target.to_string() };
            common.push(view.action(title, "set", json!({"date": target})));
        }
    }
    if date != today {
        common.push(view.action("Go to Today", "set", json!({"date": ""})));
    }
    common.push(view.action("Choose Date", "push", json!({"v": "date"})));
    common.push(view.action("Manage Favorites", "push", json!({"v": "favorites", "q": ""})));
    common.push(view.action("Refresh", "refresh", Value::Null));

    let title = format!("Matches: {}", shared::day(date, today));
    if games.is_empty() {
        let text = match (selected, missing) {
            ("favorites", _) => "None of your favorite teams and leagues play on this day.".to_owned(),
            (_, 0) => "There are no matches on this day in the leagues shown here. Add favorites to see more leagues.".into(),
            _ => format!("No matches found, but {} could not be loaded. Choose Refresh to try again.", shared::count(missing, "calendar")),
        };
        return Ok(shared::notice(state, view, &title, &text, &common, Some(dropdown)));
    }
    let day = Day { store, common, now };
    let mut sections: Vec<Value> = grouped(games, &day.store, &known)
        .into_iter()
        .map(|(title, games)| ui::section(&title, games.iter().take(100).map(|game| day.row(&mut view, game)).collect()))
        .collect();
    if missing > 0 {
        let text = format!("{} could not be loaded", shared::count(missing, "calendar"));
        sections.push(ui::section("Incomplete", vec![shared::row("missing", &text, "Choose Refresh to try again", "⚠️", &[], &day.common)]));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter by team or league", "searchBarAccessory": dropdown, "actionIds": day.common}),
        sections,
    );
    Ok(shared::finish_live(state, view, &title, root, live))
}

fn date_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [view.submit("Show Matches", "date", Value::Null)];
    let field = json!({"id": "date", "title": "Date", "type": "date", "value": shared::today().to_string()});
    let root = ui::node("Form", json!({"actionIds": actions}), vec![ui::node("Form.DatePicker", field, vec![])]);
    shared::finish(state, view, "Choose Date", root)
}

// ---- One match ----

fn event(event: &Value, home: &str, away: &str) -> Option<String> {
    let minute = show(&event["timeStr"]).replace(' ', "");
    let minute = if minute.is_empty() { minute } else { format!("**{minute}'** ") };
    let side = ui::escape_markdown(if event["isHome"] == true { home } else { away });
    let who = ui::escape_markdown(&first(&[show(&event["nameStr"]), show(&event["player"]["name"]), "Unknown player".into()]));
    let pair = |score: &Value| match (int(&score[0]), int(&score[1])) {
        (Some(h), Some(a)) => format!(" ({h}–{a})"),
        _ => String::new(),
    };
    Some(match ui::text(event, "type") {
        "Goal" if event["isPenaltyShootoutEvent"] == true => {
            format!("- Shoot-out: {who}, {side}{}", pair(&event["penShootoutScore"]))
        }
        "Goal" => {
            let how = match (event["ownGoal"] == true, event["goalDescription"] == "Penalty") {
                (true, _) => ", own goal",
                (_, true) => ", penalty",
                _ => "",
            };
            format!("- {minute}⚽ {who}, {side}{how}{}", pair(&event["newScore"]))
        }
        "MissedPenalty" => format!("- {minute}Missed penalty: {who}, {side}"),
        "Card" => {
            let card = match ui::text(event, "card") {
                "Yellow" => "🟨",
                "Red" => "🟥",
                "YellowRed" => "🟨🟥",
                _ => return None,
            };
            format!("- {minute}{card} {who}, {side}")
        }
        "Substitution" => {
            let (on, off) = (show(&event["swap"][0]["name"]), show(&event["swap"][1]["name"]));
            if on.is_empty() || off.is_empty() {
                return None;
            }
            format!("- {minute}🔁 {} for {}, {side}", ui::escape_markdown(&on), ui::escape_markdown(&off))
        }
        _ => return None,
    })
}

fn lineup(name: &str, team: &Value) -> String {
    let player = |player: &Value| {
        let rating = show(&player["rating"]);
        let rating = if rating.is_empty() || rating == "0" { String::new() } else { format!(", rated {rating}") };
        ui::escape_markdown(format!("{} {}{rating}", show(&player["number"]), show(&player["name"])).trim())
    };
    let starters: Vec<String> = list(&team["starters"]).iter().take(11).map(|p| format!("- {}", player(p))).collect();
    if starters.is_empty() {
        return String::new();
    }
    let formation = show(&team["formation"]);
    let formation = if formation.is_empty() { formation } else { format!(" ({formation})") };
    let mut out = format!("\n### {}\n\n{}\n", ui::escape_markdown(&format!("{name}{formation}")), starters.join("\n"));
    let bench: Vec<String> = list(&team["subs"]).iter().take(20).map(player).collect();
    if !bench.is_empty() {
        out.push_str(&format!("\n**Bench:** {}\n", bench.join("; ")));
    }
    let coach = show(&team["coach"]);
    if !coach.is_empty() {
        out.push_str(&format!("\n**Coach:** {}\n", ui::escape_markdown(&coach)));
    }
    out
}

fn numbers(stats: &Value) -> Vec<String> {
    list(stats)
        .iter()
        .filter_map(|stat| {
            let (h, a) = (show(&stat["stats"][0]), show(&stat["stats"][1]));
            let title = show(&stat["title"]);
            let percent = if title == "Ball possession" { "%" } else { "" };
            (!h.is_empty() && !a.is_empty())
                .then(|| format!("- {}", ui::escape_markdown(&format!("{title}: {h}{percent} – {a}{percent}"))))
        })
        .take(20)
        .collect()
}

async fn match_view(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let key = digits(&show(&screen["id"])).ok_or("This match has no usable number")?;
    let data = page(format!("{SITE}/match/{key}"), age(fresh), match_of).await?;
    let general = &data["general"];
    if show(&general["matchId"]).is_empty() {
        return Err("FotMob has no page for this match".into());
    }
    let store = favorites(ctx).await?;
    let mut status = if data["status"].is_object() { data["status"].clone() } else { json!({}) };
    if ui::text(&status, "utcTime").is_empty() {
        status["utcTime"] = general["matchTimeUTCDate"].clone();
    }
    let (phase, label) = phase(&status, Utc::now());
    let side = |index: usize, key: &str| {
        let (shown, fallback) = (&data["teams"][index], &general[key]);
        (first(&[id(&shown["id"]), id(&fallback["id"])]), first(&[show(&shown["name"]), show(&fallback["name"])]))
    };
    let (home, away) = (side(0, "homeTeam"), side(1, "awayTeam"));
    let score = match (int(&data["teams"][0]["score"]), int(&data["teams"][1]["score"])) {
        (Some(h), Some(a)) => format!("{h}–{a}"),
        _ => String::new(),
    };
    let name = versus(&json!({"home": {"name": home.1}, "away": {"name": away.1}, "score": score}), phase);
    let start = shared::utc(ui::text(&status, "utcTime")).map(shared::local_moment).unwrap_or_default();
    let headline = if phase == Phase::Upcoming { format!("Kick-off: {start}") } else { label.clone() };
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&headline));
    let lines: Vec<String> = list(&data["events"]).iter().filter_map(|e| event(e, &home.1, &away.1)).take(120).collect();
    let line_ups = lineup(&home.1, &data["home"]) + &lineup(&away.1, &data["away"]);
    for (title, text) in [("Events", lines.join("\n")), ("Numbers", numbers(&data["numbers"]).join("\n")), ("Line-ups", line_ups)] {
        if !text.is_empty() {
            markdown.push_str(&format!("\n## {title}\n\n{text}\n"));
        }
    }

    let mut view = ui::View::default();
    let league = (first(&[id(&general["parentLeagueId"]), id(&general["leagueId"])]), show(&general["leagueName"]));
    let mut actions = vec![view.action("Open Match in FotMob", "open", format!("{SITE}/match/{key}"))];
    for (kind, (key, name)) in [(Kind::Team, &home), (Kind::Team, &away), (Kind::League, &league)] {
        actions.extend(favorite_action(&mut view, &store, kind, key, name));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let round = match show(&general["leagueRoundName"]) {
        round if !round.is_empty() && round.bytes().all(|b| b.is_ascii_digit()) => format!("Round {round}"),
        round => round,
    };
    let info = &data["info"];
    let ground = &info["Stadium"];
    let rows = shared::labels(
        "Detail",
        &[
            ("Status", first(&[label, "Not started".into()])),
            ("Kick-off", start),
            ("Competition", league.1.clone()),
            ("Round", round),
            ("Stadium", shared::joined(&[show(&ground["name"]), show(&ground["city"])], ", ")),
            ("Referee", show(&info["Referee"]["text"])),
            ("Attendance", int(&info["Attendance"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
        ],
    );
    Ok(shared::finish_live(state, view, &name, shared::detail(&markdown, &actions, rows), phase == Phase::Live))
}

// ---- Favorites screen ----

/// Suggestions of one sort. Their text is "Name|id".
fn hits(found: &Value, group: &str) -> Vec<(String, String, String)> {
    list(&found[group])
        .iter()
        .flat_map(|group| list(&group["options"]))
        .filter_map(|option| {
            let text = show(&option["text"]);
            let (name, tail) = text.rsplit_once('|').unwrap_or((&text, ""));
            let data = &option["payload"];
            let id = digits(&first(&[show(&data["id"]), tail.to_owned()]))?;
            Some((id, name.to_owned(), first(&[show(&data["leagueName"]), show(&data["countryCode"])])))
        })
        .take(25)
        .collect()
}

async fn manage(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let store = favorites(ctx).await?;
    let searching = query.chars().count() > 1;
    let found = if searching {
        shared::settle_typing().await;
        shared::get(SERVICE, &shared::address(SUGGEST, &[("term", &query), ("lang", "en")]), age(fresh)).await?
    } else {
        Arc::new(Value::Null)
    };
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut sections = vec![];
    for (kind, group, plural) in [(Kind::Team, "teamSuggest", "Teams"), (Kind::League, "leagueSuggest", "Leagues")] {
        let entries = if searching {
            hits(&found, group)
        } else {
            saved(&store, kind).into_iter().map(|(id, name)| (id, name, String::new())).collect()
        };
        let rows: Vec<Value> = entries
            .iter()
            .map(|(key, name, note)| {
                let mut actions: Vec<String> = favorite_action(&mut view, &store, kind, key, name).into_iter().collect();
                actions.push(view.action("Open in FotMob", "open", kind.link(key)));
                actions.push(refresh.clone());
                let star = if is_favorite(&store, kind, key) { "★".into() } else { String::new() };
                shared::row(&format!("{}-{key}", kind.folder()), name, note, &kind.image(key), &[star], &actions)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(plural, rows));
        }
    }
    if sections.is_empty() {
        let (title, text) = if searching {
            ("Nothing found", format!("FotMob knows no team or league called “{query}”."))
        } else {
            ("No favorites yet", "Type at least two letters to find teams and leagues.".to_owned())
        };
        return Ok(shared::notice(state, view, title, &text, &[refresh], None));
    }
    let props = json!({"searchBarPlaceholder": "Search teams and leagues", "actionIds": [refresh]});
    Ok(shared::finish(state, view, "Favorites", ui::node("List", props, sections)))
}

// ---- Command ----

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "matches" => json!({"v": "day", "date": "", "league": shared::remembered(ctx, "league").await}),
        "favorites" => json!({"v": "favorites", "q": ""}),
        _ => return Err("Unknown command".into()),
    };
    let mut message = None;
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "favorite" => message = Some(toggle(ctx, &data).await?),
                "date" => {
                    // The app may add a time to the date.
                    let given = ui::text(&payload["formValues"], "date").get(..10).unwrap_or_default();
                    let date: NaiveDate = given.parse().map_err(|_| "Enter a date such as 2026-12-31")?;
                    shared::pop(state);
                    shared::change_top(state, &json!({"date": date.to_string()}));
                }
                _ => {}
            }
            (false, false)
        }
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "date" => Ok(date_form(state)),
        "match" => match_view(ctx, state, &screen, fresh).await,
        "favorites" => manage(ctx, state, &screen, fresh).await,
        _ => day(ctx, state, &screen, fresh).await,
    };
    let mut reply = shown.unwrap_or_else(|reason| shared::failed(state, auto, "Could not load FotMob", &reason, SITE));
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

    #[test]
    fn every_match_state_has_words() {
        let now = at("2026-12-26T14:00:00Z");
        for (given, expected, label) in [
            (json!({}), Phase::Upcoming, ""),
            (json!({"started": true, "liveTime": {"short": "67\u{200e}’\u{200e}"}}), Phase::Live, "Live 67'"),
            (json!({"started": true, "liveTime": {"short": "45+2"}}), Phase::Live, "Live 45+2'"),
            (json!({"started": true, "liveTime": {"short": "HT"}}), Phase::Live, "Half-time"),
            (json!({"started": true}), Phase::Live, "Live"),
            (json!({"started": true, "finished": true, "reason": {"long": "Full-Time"}}), Phase::Finished, "Full time"),
            (json!({"finished": true, "reason": {"long": "After extra time"}}), Phase::Finished, "After extra time"),
            (json!({"cancelled": true, "reason": {"long": "Postponed"}}), Phase::Off, "Postponed"),
        ] {
            let mut status = given.clone();
            status["utcTime"] = json!("2026-12-26T12:30:00Z");
            assert_eq!(phase(&status, now), (expected, label.to_owned()), "{given}");
        }
        assert_eq!(phase(&json!({"started": true, "utcTime": "2026-12-20T12:30:00Z"}), now).0, Phase::Finished);
    }

    #[test]
    fn only_a_running_match_is_loaded_often() {
        let now = at("2026-12-26T14:00:00Z");
        let game = |start: &str, finished: bool| json!({"status": {"utcTime": start, "finished": finished}});
        assert!(on(&game("2026-12-26T13:00:00Z", false), now));
        assert!(!on(&game("2026-12-26T13:00:00Z", true), now));
        assert!(!on(&game("2026-12-26T18:00:00Z", false), now));
        assert!(!on(&game("2026-12-25T13:00:00Z", false), now));
        assert!(!on(&json!({}), now));
    }

    #[test]
    fn favorites_come_first() {
        let game = |id: &str, league: &str, name: &str, home: &str| {
            json!({"id": id, "league": league, "leagueName": name, "home": {"id": home}, "away": {"id": "0"}})
        };
        let store = json!({"teams": [{"id": "7"}], "leagues": [{"id": "9"}]});
        let known = [("47".to_owned(), "Premier League".to_owned())];
        let games = vec![game("1", "5", "Кубок", "1"), game("2", "47", "Premier League", "2"), game("3", "9", "Liga", "3"), game("4", "47", "Premier League", "7")];
        let titles: Vec<String> = grouped(games, &store, &known).into_iter().map(|(title, _)| title).collect();
        assert_eq!(titles, ["★ Your Teams", "★ Liga", "Premier League", "Кубок"]);
    }

    #[test]
    fn calendars_of_leagues_and_teams_look_the_same() {
        let raw = json!({"id": 5, "home": {"id": 1, "name": "A"}, "away": {"id": 2, "name": "B"},
            "status": {"scoreStr": "3 - 0"}, "tournament": {"leagueId": 47, "name": "Premier League"}});
        let league = calendar_of(Kind::League, "47", &json!({"details": {"name": "Premier League"}, "fixtures": {"allMatches": [raw, {}]}}));
        let team = calendar_of(Kind::Team, "1", &json!({"fallback": {"team-1": {"details": {"name": "A"}, "fixtures": {"allFixtures": {"fixtures": [raw]}}}}}));
        assert_eq!(league["games"], team["games"]);
        assert_eq!(versus(&league["games"][0], Phase::Finished), "A 3–0 B");
        assert_eq!(versus(&league["games"][0], Phase::Upcoming), "A – B");
        assert_eq!(calendar_of(Kind::Team, "1", &Value::Null)["name"], "");
    }

    #[test]
    fn events_become_lines() {
        let line = |value: Value| event(&value, "A*", "B");
        assert_eq!(
            line(json!({"type": "Goal", "timeStr": "45 + 4", "isHome": false, "nameStr": "X", "goalDescription": "Penalty", "newScore": [2, 1]})).as_deref(),
            Some("- **45+4'** ⚽ X, B, penalty (2–1)")
        );
        assert_eq!(line(json!({"type": "Card", "timeStr": 9, "isHome": true, "nameStr": "Y", "card": "Red"})).as_deref(), Some("- **9'** 🟥 Y, A\\*"));
        assert_eq!(line(json!({"type": "Substitution", "swap": [{}, {}]})), None);
        assert_eq!(line(json!(null)), None);
    }

    #[test]
    fn suggestions_split_name_and_id() {
        let found = json!({"teamSuggest": [{"options": [{"text": "A|B|12", "payload": {}}, {"text": "bad|x"}, {"text": "C", "payload": {"id": 7}}]}]});
        let names: Vec<_> = hits(&found, "teamSuggest").into_iter().map(|(id, name, _)| (id, name)).collect();
        assert_eq!(names, [("12".to_owned(), "A|B".to_owned()), ("7".to_owned(), "C".to_owned())]);
        assert_eq!(digits("١٢"), None);
    }
}
