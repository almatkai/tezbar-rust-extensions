//! The public data of the Fantasy Premier League: requests, the values that are used and how they
//! are written.
use crate::kit::{array, grouped, judge, number, read, show, text, Fault};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tezbar_port_kit::web::Request;

pub const SITE: &str = "https://fantasy.premierleague.com";
pub const TRANSFERS: &str = "https://fantasy.premierleague.com/transfers";
pub const STATISTICS: &str = "https://fantasy.premierleague.com/statistics";

/// The page of a team in one gameweek, or its history.
pub fn team_page(entry: i64, week: Option<i64>) -> String {
    match week {
        Some(week) => format!("{SITE}/entry/{entry}/event/{week}"),
        None => format!("{SITE}/entry/{entry}/history"),
    }
}

pub fn league_page(league: i64) -> String {
    format!("{SITE}/leagues/{league}/standings/c")
}

pub fn fixtures_page(week: i64) -> String {
    format!("{SITE}/fixtures/{week}")
}

/// A Team ID as a number, or in a pasted address of the site.
pub fn team_id(typed: &str) -> Option<i64> {
    let digits = match typed.split_once("entry/") {
        Some((_, rest)) => rest.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default(),
        None => typed.trim(),
    };
    digits.parse().ok().filter(|id| *id > 0)
}

/// A whole number, also when the service wrote it as text.
pub fn whole(value: &Value) -> i64 {
    maybe(value).unwrap_or(0)
}

pub fn maybe(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

pub async fn ask(path: &str) -> Result<Value, Fault> {
    judge(read(|| Request::get(format!("{SITE}/api/{path}"))).await?, "The Fantasy Premier League")
}

fn strange() -> Fault {
    Fault::titled("Unreadable Answer", "The Fantasy Premier League sent something this extension does not know. Try again later.")
}

/// A team. A wrong Team ID is explained.
pub async fn entry(id: i64) -> Result<Value, Fault> {
    let answer = ask(&format!("entry/{id}/")).await.map_err(|fault| no_team(fault, id))?;
    if answer.is_object() { Ok(answer) } else { Err(strange()) }
}

pub fn no_team(fault: Fault, id: i64) -> Fault {
    if fault.title != "Not Found" {
        return fault;
    }
    Fault::setup(&format!("No FPL Team with ID {id}"), "Check the Team ID in the settings of this extension.", None)
}

#[derive(Clone, Default, Debug)]
pub struct Player {
    pub id: i64,
    pub code: i64,
    pub first: String,
    pub second: String,
    pub name: String,
    pub team: i64,
    pub position: i64,
    /// Tenths of a million.
    pub price: i64,
    pub moved: i64,
    pub moved_season: i64,
    pub points: i64,
    pub per_game: String,
    pub form: String,
    pub owned: String,
    pub expected: String,
    pub bought: i64,
    pub sold: i64,
    pub minutes: i64,
    pub goals: i64,
    pub assists: i64,
    pub clean: i64,
    pub bonus: i64,
    pub xg: String,
    pub xa: String,
    pub ict: String,
    pub status: String,
    pub news: String,
    pub chance: Option<i64>,
    pub progress: f64,
    /// From -5, a sure fall, to 5, a sure rise.
    pub tonight: Option<i64>,
    pub locked: bool,
}

impl Player {
    fn read(raw: &Value) -> Option<Self> {
        let all = |field: &str| whole(&raw[field]);
        let word = |field: &str| show(&raw[field]);
        Some(Self {
            id: raw["id"].as_i64()?,
            code: all("code"),
            first: word("first_name"),
            second: word("second_name"),
            name: word("web_name"),
            team: all("team"),
            position: all("element_type"),
            price: all("now_cost"),
            moved: all("cost_change_event"),
            moved_season: all("cost_change_start"),
            points: all("total_points"),
            per_game: word("points_per_game"),
            form: word("form"),
            owned: word("selected_by_percent"),
            expected: word("ep_next"),
            bought: all("transfers_in_event"),
            sold: all("transfers_out_event"),
            minutes: all("minutes"),
            goals: all("goals_scored"),
            assists: all("assists"),
            clean: all("clean_sheets"),
            bonus: all("bonus"),
            xg: word("expected_goals"),
            xa: word("expected_assists"),
            ict: word("ict_index"),
            status: word("status"),
            news: word("news"),
            chance: maybe(&raw["chance_of_playing_next_round"]),
            progress: number(&raw["price_change_percent"]).unwrap_or(0.0),
            tonight: maybe(&raw["price_change_projections"][0]["likelihood"]),
            locked: !raw["price_change_locked_until"].is_null(),
        })
    }

    pub fn photo(&self) -> String {
        format!("https://resources.premierleague.com/premierleague/photos/players/110x140/p{}.png", self.code)
    }

    pub fn full_name(&self) -> String {
        format!("{} {}", self.first, self.second).trim().to_owned()
    }

    pub fn available(&self) -> bool {
        self.status == "a"
    }

    pub fn state(&self) -> (String, &'static str) {
        let word = match self.status.as_str() {
            "a" => "Available",
            "d" => "Doubtful",
            "i" => "Injured",
            "s" => "Suspended",
            "u" => "Unavailable",
            "n" => "Not in the squad",
            other => other,
        };
        match self.chance {
            Some(chance) if self.status == "d" => (format!("{word} ({chance}%)"), "yellow"),
            _ => (word.into(), if self.available() { "green" } else if self.status == "d" { "yellow" } else { "red" }),
        }
    }
}

#[derive(Default, Debug)]
pub struct Club {
    pub id: i64,
    code: i64,
    pub name: String,
    pub short: String,
}

#[derive(Default, Debug)]
pub struct Week {
    pub id: i64,
    pub name: String,
    pub deadline: Option<i64>,
    pub average: Option<i64>,
    pub highest: Option<i64>,
    pub finished: bool,
    current: bool,
    next: bool,
}

/// Everything that is the same for all teams.
#[derive(Default, Debug)]
pub struct Base {
    pub players: Vec<Player>,
    pub clubs: Vec<Club>,
    /// Id, short name and plural.
    pub positions: Vec<(i64, String, String)>,
    pub weeks: Vec<Week>,
}

impl Base {
    fn read(answer: &Value) -> Option<Self> {
        let clubs = array(&answer["teams"]).iter().filter_map(|raw| Some(Club { id: raw["id"].as_i64()?, code: whole(&raw["code"]), name: show(&raw["name"]), short: show(&raw["short_name"]) }));
        let positions = array(&answer["element_types"]).iter().filter_map(|raw| Some((raw["id"].as_i64()?, show(&raw["singular_name_short"]), show(&raw["plural_name"]))));
        let weeks = array(&answer["events"]).iter().filter_map(|raw| {
            Some(Week {
                id: raw["id"].as_i64()?,
                name: show(&raw["name"]),
                deadline: moment(&raw["deadline_time"]),
                average: maybe(&raw["average_entry_score"]),
                highest: maybe(&raw["highest_score"]),
                finished: raw["finished"] == true,
                current: raw["is_current"] == true,
                next: raw["is_next"] == true,
            })
        });
        Some(Self { players: answer["elements"].as_array()?.iter().filter_map(Player::read).collect(), clubs: clubs.collect(), positions: positions.collect(), weeks: weeks.collect() })
    }

    pub fn player(&self, id: i64) -> Option<&Player> {
        self.players.iter().find(|player| player.id == id)
    }

    pub fn player_name(&self, id: i64) -> String {
        self.player(id).map_or_else(|| format!("#{id}"), |player| player.name.clone())
    }

    fn club(&self, id: i64) -> Option<&Club> {
        self.clubs.iter().find(|club| club.id == id)
    }

    pub fn short(&self, club: i64) -> &str {
        self.club(club).map_or("?", |club| &club.short)
    }

    pub fn club_name(&self, club: i64) -> &str {
        self.club(club).map_or("Unknown club", |club| &club.name)
    }

    pub fn badge(&self, club: i64) -> String {
        self.club(club).map(|club| format!("https://resources.premierleague.com/premierleague/badges/70/t{}.png", club.code)).unwrap_or_default()
    }

    pub fn position(&self, id: i64) -> &str {
        self.positions.iter().find(|(known, ..)| *known == id).map_or("?", |(_, short, _)| short)
    }

    pub fn week(&self, id: i64) -> Option<&Week> {
        self.weeks.iter().find(|week| week.id == id)
    }

    pub fn next(&self) -> Option<&Week> {
        self.weeks.iter().find(|week| week.next)
    }

    /// The gameweek whose matches matter most now.
    pub fn playing(&self) -> Option<i64> {
        let current = self.weeks.iter().find(|week| week.current);
        current.filter(|week| !week.finished).or(self.next()).or(current).map(|week| week.id)
    }
}

static BASE: Mutex<Option<(Instant, Arc<Base>)>> = Mutex::new(None);

/// The data that was loaded last, or nothing yet.
pub fn known() -> Arc<Base> {
    BASE.lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(|(_, base)| base.clone()).unwrap_or_default()
}

/// The players, clubs and gameweeks. They are almost 2 MB, so a new screen uses them again.
pub async fn base(again: bool) -> Result<Arc<Base>, Fault> {
    let recent = BASE.lock().unwrap_or_else(PoisonError::into_inner).as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(300)).map(|(_, base)| base.clone());
    if let Some(base) = recent.filter(|_| !again) {
        return Ok(base);
    }
    let base = Arc::new(Base::read(&ask("bootstrap-static/").await?).ok_or_else(strange)?);
    *BASE.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), base.clone()));
    Ok(base)
}

pub fn match_day(raw: &Value) -> Option<Value> {
    let score = |field: &str| maybe(&raw[field]).unwrap_or(0);
    Some(json!({
        "id": raw["id"].as_i64()?, "week": maybe(&raw["event"]), "home": raw["team_h"].as_i64()?, "away": raw["team_a"].as_i64()?,
        "score": format!("{} - {}", score("team_h_score"), score("team_a_score")),
        "started": raw["started"] == true || raw["finished"] == true, "finished": raw["finished"] == true, "minutes": whole(&raw["minutes"]),
        "kickoff": moment(&raw["kickoff_time"]), "hard": [whole(&raw["team_h_difficulty"]), whole(&raw["team_a_difficulty"])],
    }))
}

pub async fn fixtures(week: i64) -> Result<Vec<Value>, Fault> {
    let answer = ask(&format!("fixtures/?event={week}")).await?;
    answer.as_array().cloned().ok_or_else(strange)
}

/// Bonus points that the match statistics promise before they are given: 3, 2 and 1 for the best
/// three, and players with equal statistics take the places after them.
fn bonus(fixtures: &[Value]) -> HashMap<i64, i64> {
    let mut bonus = HashMap::new();
    for fixture in fixtures.iter().filter(|fixture| fixture["started"] == true && fixture["finished"] != true) {
        let both = |name: &str| -> Vec<(i64, i64)> {
            let found = array(&fixture["stats"]).iter().find(|stat| stat["identifier"] == name).unwrap_or(&Value::Null);
            array(&found["h"]).iter().chain(array(&found["a"])).filter_map(|one| Some((one["element"].as_i64()?, whole(&one["value"])))).collect()
        };
        if !both("bonus").is_empty() {
            continue;
        }
        let ranked = both("bps");
        for (player, value) in &ranked {
            let better = ranked.iter().filter(|(_, other)| other > value).count();
            if let Some(award) = [3, 2, 1].get(better) {
                bonus.insert(*player, *award);
            }
        }
    }
    bonus
}

/// What a player did in one gameweek, or in one of its matches.
fn did(raw: &Value) -> Value {
    let of = |field: &str| whole(&raw[field]);
    json!({"minutes": of("minutes"), "goals": of("goals_scored"), "assists": of("assists"), "bonus": of("bonus"), "points": of("total_points")})
}

fn live(answer: &Value) -> Result<HashMap<i64, &Value>, Fault> {
    let players = answer["elements"].as_array().ok_or_else(strange)?;
    Ok(players.iter().filter_map(|one| Some((one["id"].as_i64()?, one))).collect())
}

/// The statistics of the players in one match, by id. With two matches in a gameweek the totals
/// are for both, so the part of this match is added up from the explanation.
pub fn in_match(answer: &Value, fixture: i64) -> Result<Value, Fault> {
    let mut found = serde_json::Map::new();
    for (id, one) in live(answer)? {
        let parts = array(&one["explain"]);
        let stats = if parts.len() > 1 {
            let Some(part) = parts.iter().find(|part| part["fixture"].as_i64() == Some(fixture)) else { continue };
            let of = |name: &str| array(&part["stats"]).iter().filter(|stat| stat["identifier"] == name).map(|stat| whole(&stat["value"])).sum::<i64>();
            let points: i64 = array(&part["stats"]).iter().map(|stat| whole(&stat["points"])).sum();
            json!({"minutes": of("minutes"), "goals": of("goals_scored"), "assists": of("assists"), "bonus": of("bonus"), "points": points})
        } else {
            did(&one["stats"])
        };
        if whole(&stats["minutes"]) > 0 {
            found.insert(id.to_string(), stats);
        }
    }
    Ok(found.into())
}

/// The squad of a team in one gameweek with everything that is shown of it.
pub fn squad(base: &Base, entry: &Value, week: i64, picks: &Value, live_answer: &Value, fixtures: &[Value]) -> Result<Value, Fault> {
    let live = live(live_answer)?;
    let bonus = bonus(fixtures);
    let chosen = picks["picks"].as_array().ok_or_else(strange)?;
    let subs = |field: &str| -> HashSet<i64> { array(&picks["automatic_subs"]).iter().filter_map(|sub| sub[field].as_i64()).collect() };
    let (subs_in, subs_out) = (subs("element_in"), subs("element_out"));
    let (mut rows, mut total, mut any) = (vec![], 0, false);
    for pick in chosen.iter().take(20) {
        let Some(id) = pick["element"].as_i64() else { continue };
        let stats = live.get(&id).copied().unwrap_or(&Value::Null);
        let games = games(base.player(id).map_or(0, |player| player.team), stats, fixtures);
        let started = games.iter().any(|game| game["started"] == true || game["finished"] == true);
        let (extra, factor) = (bonus.get(&id).copied().unwrap_or(0), whole(&pick["multiplier"]));
        let points = (started && stats["stats"].is_object()).then(|| whole(&stats["stats"]["total_points"]));
        if let Some(points) = points {
            any = true;
            // The factor is 0 on the bench, unless the bench counts too.
            total += (points + extra) * factor;
        }
        rows.push(json!({
            "id": id, "place": whole(&pick["position"]), "factor": factor.max(1), "points": points, "bonus": extra,
            "captain": pick["is_captain"], "vice": pick["is_vice_captain"], "triple": factor == 3,
            "sub": if subs_in.contains(&id) { "in" } else if subs_out.contains(&id) { "out" } else { "" },
            "games": games.iter().filter_map(|game| match_day(game)).collect::<Vec<_>>(),
        }));
    }
    let history = &picks["entry_history"];
    let info = base.week(week);
    let hit = whole(&history["event_transfers_cost"]);
    // The own total of the service is right only when the gameweek is over.
    let points = if any && !info.is_some_and(|week| week.finished) { Some(total - hit) } else { maybe(&history["points"]) };
    let of = |field: &str| maybe(&history[field]);
    Ok(json!({
        "name": show(&entry["name"]), "manager": format!("{} {}", show(&entry["player_first_name"]), show(&entry["player_last_name"])).trim(),
        "week": week, "first": maybe(&entry["started_event"]).unwrap_or(1), "current": maybe(&entry["current_event"]),
        "points": points, "hit": hit, "transfers": of("event_transfers"), "chip": chip(text(picks, "active_chip")),
        "rank": of("rank"), "overall": of("overall_rank"), "total": of("total_points"), "value": of("value"), "bank": of("bank"), "bench": of("points_on_bench"),
        "rows": rows,
    }))
}

/// The matches of a player in a gameweek: those of the club, unless points came from others,
/// because the player has changed clubs since.
fn games<'a>(club: i64, stats: &Value, fixtures: &'a [Value]) -> Vec<&'a Value> {
    let own: Vec<&Value> = fixtures.iter().filter(|game| [&game["team_h"], &game["team_a"]].iter().any(|side| side.as_i64() == Some(club))).collect();
    let scored: Vec<&Value> = array(&stats["explain"]).iter().map(|part| &part["fixture"]).collect();
    if scored.iter().all(|id| own.iter().any(|game| game["id"] == **id)) {
        return own;
    }
    fixtures.iter().filter(|game| scored.iter().any(|id| game["id"] == **id)).collect()
}

/// Everything about the squad of one team in one gameweek. Without a gameweek it is the present one.
pub async fn team(base: &Base, id: i64, week: Option<i64>) -> Result<Value, Fault> {
    let entry = entry(id).await?;
    let Some(week) = week.or(maybe(&entry["current_event"])) else {
        return Err(Fault::titled("No Gameweek Yet", format!("{} has no gameweek with points yet.", show(&entry["name"]))));
    };
    let (picks_path, live_path) = (format!("entry/{id}/event/{week}/picks/"), format!("event/{week}/live/"));
    let (picks, live, fixtures) = tokio::join!(ask(&picks_path), ask(&live_path), fixtures(week));
    let picks = picks.map_err(|fault| match fault.title.as_str() {
        "Not Found" => Fault::titled("No Squad", format!("This team has no squad for gameweek {week}.")),
        _ => fault,
    })?;
    squad(base, &entry, week, &picks, &live?, &fixtures?)
}

/// The ids of the players a team has now.
pub async fn owned(id: i64) -> Result<Vec<i64>, Fault> {
    let Some(week) = maybe(&entry(id).await?["current_event"]) else { return Ok(vec![]) };
    let picks = ask(&format!("entry/{id}/event/{week}/picks/")).await?;
    Ok(array(&picks["picks"]).iter().filter_map(|pick| pick["element"].as_i64()).collect())
}

// ---- how values are written

/// "£7.7m" for 77.
pub fn price(tenths: i64) -> String {
    let (sign, size) = (if tenths < 0 { "-" } else { "" }, tenths.unsigned_abs());
    format!("{sign}£{}.{}m", size / 10, size % 10)
}

/// A change of a price with its sign, or nothing.
pub fn price_change(tenths: i64) -> String {
    match tenths {
        0 => String::new(),
        1.. => format!("+{}", price(tenths)),
        _ => price(tenths),
    }
}

/// A number with commas, or a dash.
pub fn count(value: Option<i64>) -> String {
    value.map_or_else(|| "-".into(), |value| number(&json!(value)).map(grouped).unwrap_or_default())
}

/// How a rank has changed, with a color.
pub fn move_of(now: Option<i64>, before: Option<i64>) -> (String, &'static str) {
    match (now, before.filter(|before| *before != 0)) {
        (Some(now), Some(before)) if now == before => ("=".into(), "secondarytext"),
        (Some(now), Some(before)) if now < before => (format!("↑ {}", count(before.checked_sub(now))), "green"),
        (Some(now), Some(before)) => (format!("↓ {}", count(now.checked_sub(before))), "red"),
        _ => (String::new(), "secondarytext"),
    }
}

pub fn moment(raw: &Value) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw.as_str()?).ok().map(|time| time.timestamp_millis())
}

/// A time on this computer's clock.
pub fn at(moment: Option<i64>, format: &str) -> String {
    let time = moment.and_then(DateTime::from_timestamp_millis);
    time.map_or_else(|| "To be confirmed".into(), |time| time.with_timezone(&Local).format(format).to_string())
}

pub const DAY_AND_TIME: &str = "%a %-d %b, %H:%M";

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn left(moment: i64, now: i64) -> String {
    let minutes = (moment - now + 30_000).div_euclid(60_000);
    match minutes {
        ..0 => String::new(),
        0..60 => format!(" ({minutes} min left)"),
        60..2880 => format!(" ({} h left)", (minutes + 30) / 60),
        _ => format!(" ({} days left)", (minutes + 720) / 1440),
    }
}

pub fn deadline(moment: Option<i64>) -> String {
    format!("{}{}", at(moment, DAY_AND_TIME), moment.map(|moment| left(moment, now())).unwrap_or_default())
}

/// The color of a difficulty from 1 to 5.
pub fn difficulty(value: i64) -> &'static str {
    match value {
        1 | 2 => "green",
        3 => "secondarytext",
        4 => "red",
        _ => "magenta",
    }
}

pub fn chip(name: &str) -> String {
    match name {
        "wildcard" => "Wildcard",
        "freehit" => "Free Hit",
        "bboost" => "Bench Boost",
        "3xc" => "Triple Captain",
        "manager" => "Assistant Manager",
        other => other,
    }
    .into()
}

/// How sure a price change is, with a color.
pub fn likelihood(value: i64) -> (&'static str, &'static str) {
    let color = match value {
        4.. => "green",
        ..=-4 => "red",
        3 | -3 => "yellow",
        _ => "secondarytext",
    };
    let word = match value.unsigned_abs() {
        5.. => "Very likely",
        4 => "Likely",
        3 => "Possible",
        2 => "Unlikely",
        _ => "Very unlikely",
    };
    (word, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> Base {
        Base::read(&json!({
            "teams": [{"id": 1, "code": 3, "name": "Northtown", "short_name": "NOR"}, {"id": 2, "code": 4, "name": "Southport", "short_name": "SOU"}],
            "element_types": [{"id": 1, "singular_name_short": "GKP", "plural_name": "Goalkeepers"}],
            "events": [{"id": 1, "name": "Gameweek 1", "finished": true}, {"id": 2, "name": "Gameweek 2", "is_current": true, "average_entry_score": 40}, {"id": 3, "is_next": true}],
            "elements": [{"id": 10, "web_name": "Keeper", "team": 1, "element_type": 1}, {"id": 11, "web_name": "Mover", "team": 2}, {"web_name": "no id"}],
        }))
        .unwrap()
    }

    #[test]
    fn team_ids_are_read_from_numbers_and_addresses() {
        let good = ["1234", " 7 ", "https://fantasy.premierleague.com/entry/99/event/3", "entry/5"].map(team_id);
        assert_eq!(good, [Some(1234), Some(7), Some(99), Some(5)]);
        assert!(["", "abc", "-4", "0", "1.5", "entry/", "99999999999999999999999"].iter().all(|bad| team_id(bad).is_none()));
    }

    #[test]
    fn provisional_bonus_follows_the_rules_for_ties() {
        let played = |values: &[i64]| {
            let bps: Vec<Value> = values.iter().enumerate().map(|(id, value)| json!({"element": id, "value": value})).collect();
            let found = bonus(&[json!({"started": true, "stats": [{"identifier": "bonus", "h": [], "a": []}, {"identifier": "bps", "h": bps, "a": []}]})]);
            (0..5).map(|id| found.get(&id).copied().unwrap_or(0)).collect::<Vec<_>>()
        };
        assert_eq!(played(&[10, 9, 8, 7]), [3, 2, 1, 0, 0]);
        assert_eq!(played(&[10, 10, 8, 7]), [3, 3, 1, 0, 0]);
        assert_eq!(played(&[10, 9, 9, 7]), [3, 2, 2, 0, 0]);
        assert_eq!(played(&[10, 9, 8, 8, 8]), [3, 2, 1, 1, 1]);
        let confirmed = json!({"started": true, "stats": [{"identifier": "bonus", "h": [{"element": 1, "value": 3}], "a": []}, {"identifier": "bps", "h": [{"element": 1, "value": 3}]}]});
        assert!(bonus(&[confirmed, json!({"started": false}), json!(null)]).is_empty());
    }

    #[test]
    fn points_of_a_running_gameweek_are_added_up() {
        let base = world();
        let picks = json!({"active_chip": "3xc", "entry_history": {"points": 1, "event_transfers_cost": 4, "rank": null}, "automatic_subs": [{"element_in": 11, "element_out": 10}],
            "picks": [{"element": 10, "position": 1, "multiplier": 3, "is_captain": true}, {"element": 11, "position": 12, "multiplier": 0}, {"position": 3}]});
        let live = json!({"elements": [{"id": 10, "stats": {"total_points": 6, "minutes": 90}, "explain": [{"fixture": 5}]}, {"id": 11, "stats": {"total_points": 2}, "explain": [{"fixture": 5}]}]});
        let fixtures = [json!({"id": 5, "team_h": 1, "team_a": 9, "started": true, "stats": [{"identifier": "bps", "h": [{"element": 10, "value": 30}], "a": []}]}), json!({"id": 6, "team_h": 2, "team_a": 9})];
        let entry = json!({"name": "Eleven", "current_event": 2, "started_event": 1});
        let found = squad(&base, &entry, 2, &picks, &live, &fixtures).unwrap();
        assert_eq!((&found["points"], &found["chip"], &found["hit"]), (&json!((6 + 3) * 3 - 4), &json!("Triple Captain"), &json!(4)));
        assert_eq!((&found["rows"][0]["bonus"], &found["rows"][0]["sub"], &found["rows"][1]["sub"]), (&json!(3), &json!("out"), &json!("in")));
        // The second player scored in a match of an earlier club.
        assert_eq!((&found["rows"][1]["games"][0]["id"], &found["rows"][1]["points"]), (&json!(5), &json!(2)));
        let over = squad(&base, &entry, 1, &picks, &live, &fixtures).unwrap();
        assert_eq!(over["points"], 1);
        assert!(squad(&base, &entry, 1, &json!([]), &live, &fixtures).is_err() && squad(&base, &entry, 1, &picks, &json!(null), &fixtures).is_err());
    }

    #[test]
    fn a_double_gameweek_is_split_by_match() {
        let part = |fixture: i64, points: i64| json!({"fixture": fixture, "stats": [{"identifier": "minutes", "value": 90, "points": 2}, {"identifier": "goals_scored", "value": 1, "points": points}]});
        let live = json!({"elements": [
            {"id": 1, "stats": {"minutes": 180, "total_points": 12}, "explain": [part(5, 4), part(6, 4)]},
            {"id": 2, "stats": {"minutes": 90, "total_points": 3}, "explain": [part(5, 4)]},
            {"id": 3, "stats": {"minutes": 0}, "explain": []},
        ]});
        let found = in_match(&live, 5).unwrap();
        assert_eq!((&found["1"]["points"], &found["1"]["minutes"], &found["2"]["points"], &found["3"]), (&json!(6), &json!(90), &json!(3), &Value::Null));
        assert!(in_match(&json!({}), 5).is_err());
    }

    #[test]
    fn the_right_gameweek_is_chosen() {
        let mut base = world();
        assert_eq!(base.playing(), Some(2));
        base.weeks[1].finished = true;
        assert_eq!(base.playing(), Some(3));
        base.weeks.pop();
        assert_eq!((base.playing(), Base::default().playing()), (Some(2), None));
        assert_eq!((base.short(9), base.position(1), base.player_name(99)), ("?", "GKP", "#99".to_owned()));
        assert!(Base::read(&json!({"elements": {}})).is_none() && Base::read(&json!([])).is_none());
    }

    #[test]
    fn values_are_written_like_on_the_site() {
        assert_eq!([77, 5, 1022, 0].map(price), ["£7.7m", "£0.5m", "£102.2m", "£0.0m"]);
        assert_eq!([3, 0, -12].map(price_change), ["+£0.3m", "", "-£1.2m"]);
        assert_eq!(move_of(Some(10), Some(1500)).0, "↑ 1,490");
        assert_eq!(move_of(Some(9), Some(3)), ("↓ 6".into(), "red"));
        assert_eq!((move_of(Some(9), Some(0)).0, move_of(None, Some(3)).0, move_of(Some(3), Some(3)).0), (String::new(), String::new(), "=".into()));
        assert_eq!([-60_000, 0, 59 * 60_000, 47 * 3_600_000, 72 * 3_600_000].map(|ahead| left(ahead, 0)), ["", " (0 min left)", " (59 min left)", " (47 h left)", " (3 days left)"]);
        assert_eq!([5, 4, 3, 2, 0, -4].map(|value| likelihood(value).0), ["Very likely", "Likely", "Possible", "Unlikely", "Very unlikely", "Likely"]);
        assert_eq!((at(None, "%H"), at(Some(i64::MAX), "%H")), ("To be confirmed".into(), "To be confirmed".into()));
        let doubtful = Player { status: "d".into(), chance: Some(75), ..Player::default() };
        assert_eq!(doubtful.state(), ("Doubtful (75%)".into(), "yellow"));
    }
}
