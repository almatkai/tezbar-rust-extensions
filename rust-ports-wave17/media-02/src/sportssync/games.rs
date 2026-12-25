//! Games and races: reading them, their state in words, and lists of them by day.
use super::{
    espn::{self, clock, day, first_href, shown, League},
    rows::{grouped, link_or, open, show as screen, Act, Row, Section},
};
use crate::shared::{int, line, list, picture, show};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::ui::text;

/// ESPN's codes for the flags of the countries with a race.
const FLAGS: [(&str, &str); 31] = [
    ("Australia", "aus"),
    ("Austria", "aut"),
    ("Azerbaijan", "aze"),
    ("Bahrain", "brn"),
    ("Belgium", "bel"),
    ("Brazil", "bra"),
    ("Britain", "gbr"),
    ("Canada", "can"),
    ("China", "chn"),
    ("France", "fra"),
    ("Germany", "ger"),
    ("Great Britain", "gbr"),
    ("Hungary", "hun"),
    ("Italy", "ita"),
    ("Japan", "jpn"),
    ("Malaysia", "mas"),
    ("Mexico", "mex"),
    ("Monaco", "mon"),
    ("Netherlands", "ned"),
    ("Portugal", "por"),
    ("Qatar", "qat"),
    ("Russia", "rus"),
    ("Saudi Arabia", "ksa"),
    ("Singapore", "sgp"),
    ("South Africa", "rsa"),
    ("Spain", "esp"),
    ("Turkey", "tur"),
    ("USA", "usa"),
    ("United Arab Emirates", "uae"),
    ("United Kingdom", "gbr"),
    ("United States", "usa"),
];

fn side(competition: &Value, name: &str, fallback: usize) -> Value {
    let all = list(&competition["competitors"]);
    let one = all.iter().find(|one| one["homeAway"] == name).or_else(|| all.get(fallback)).unwrap_or(&Value::Null);
    let team = &one["team"];
    let logo = [picture(text(team, "logo")), espn::first_picture(&team["logos"])].into_iter().find(|logo| !logo.is_empty());
    json!({
        "id": show(&team["id"]),
        "short": show(&team["abbreviation"]),
        "name": show(&team["displayName"]),
        "logo": logo.unwrap_or_default(),
        "link": first_href(&team["links"]),
        "score": shown(&one["score"]),
    })
}

fn race(event: &Value) -> Value {
    let Some(race) = list(&event["competitions"]).iter().find(|part| part["type"]["abbreviation"] == "Race") else { return Value::Null };
    let drivers = list(&race["competitors"]);
    let first = drivers.iter().find(|driver| driver["order"] == 1).or_else(|| drivers.first()).unwrap_or(&Value::Null);
    json!({
        "date": text(race, "date"),
        "state": text(&race["status"]["type"], "state"),
        "completed": race["status"]["type"]["completed"] == true,
        "lap": show(&race["status"]["period"]),
        "first": show(&first["athlete"]["shortName"]),
    })
}

/// The games of a scoreboard or of a team's schedule.
pub fn read(answer: &Value) -> Value {
    let read = |(index, event): (usize, &Value)| {
        let none = Value::Null;
        let game = list(&event["competitions"]).first().unwrap_or(&none);
        // A scoreboard has the state of the whole event, a schedule only that of the game.
        let status = if event["status"].is_object() { &event["status"] } else { &game["status"] };
        let circuit = list(&event["links"]).iter().map(|link| text(link, "href")).find(|link| link.contains("/circuit/"));
        let address = &event["circuit"]["address"];
        json!({
            "id": show(&event["id"]),
            "number": index + 1,
            "date": text(event, "date"),
            "name": line(text(event, "name")),
            "short": line(text(event, "shortName")),
            "state": text(&status["type"], "state"),
            "completed": status["type"]["completed"] == true,
            "what": line(text(&status["type"], "description")),
            "detail": line(text(&status["type"], "detail")),
            "clock": show(&status["displayClock"]),
            "period": show(&status["period"]),
            "away": side(game, "away", 1),
            "home": side(game, "home", 0),
            "race": race(event),
            "city": show(&address["city"]),
            "country": show(&address["country"]),
            "link": first_href(&event["links"]),
            "circuit": circuit.unwrap_or_default(),
        })
    };
    list(&answer["events"]).iter().take(1500).enumerate().map(read).collect()
}

// ---- In words ----

fn score(game: &Value) -> String {
    let side = |name: &str| {
        let score = text(&game[name], "score");
        format!("{} {}", text(&game[name], "short"), if score.is_empty() { "0" } else { score })
    };
    format!("{} - {}", side("away"), side("home"))
}

/// "P2 11:04", or ESPN's own words for sports without a running clock.
fn progress(game: &Value, league: League) -> String {
    let prefix = match league.sport {
        "hockey" => "P",
        "basketball" | "football" => "Q",
        _ => return text(game, "detail").to_owned(),
    };
    format!("{prefix}{} {}", text(game, "period"), text(game, "clock"))
}

fn off(game: &Value) -> bool {
    game["state"] == "post" && game["completed"] != true
}

fn off_word(game: &Value) -> &str {
    let what = text(game, "what");
    if what.is_empty() { "Postponed" } else { what }
}

fn soon(date: &str, now: DateTime<Utc>) -> bool {
    espn::time(date).is_some_and(|start| start.signed_duration_since(now) <= Duration::minutes(15))
}

/// What is known about a game right now.
pub fn status(game: &Value, league: League, now: DateTime<Utc>) -> String {
    if off(game) {
        return format!("🟠 {}", off_word(game));
    }
    let race = &game["race"];
    let (date, state) = if race.is_object() { (text(race, "date"), text(race, "state")) } else { (text(game, "date"), text(game, "state")) };
    let first = text(race, "first");
    let begins = if race.is_object() { format!("Race {} {}", espn::short_day(date), clock(date)) } else { clock(date) };
    match state {
        "in" if league.races() => format!("🟢 Leader {first} · L{}", text(race, "lap")),
        "in" => format!("🟢 {} · {}", score(game), progress(game, league)),
        "post" if league.races() => format!("🏆 {first}"),
        "post" => format!("Final · {}", score(game)),
        "pre" if soon(date, now) => format!("🟡 Starting Soon · {begins}"),
        _ => begins,
    }
}

/// A game in the menu bar.
pub fn menu_title(game: &Value, league: League) -> String {
    let (race, short) = (&game["race"], text(game, "short"));
    if off(game) {
        return format!("{short} - {}", off_word(game));
    }
    match text(if race.is_object() { race } else { game }, "state") {
        "in" if league.races() => format!("{} · L{}", text(race, "first"), text(race, "lap")),
        "in" => format!("{} · {}", score(game), progress(game, league)),
        "post" if league.races() => format!("{short} - {}", text(race, "first")),
        "post" => format!("{} (Final)", score(game)),
        _ => format!("{short} - {}", clock(text(game, "date"))),
    }
}

// ---- Lists ----

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Scores,
    Team,
    /// The favourite team's games; its actions open ESPN.
    Favorite,
}

fn has_box(league: League) -> bool {
    matches!(league.id, "mlb" | "nhl") || matches!(league.sport, "basketball" | "football")
}

fn actions(game: &Value, league: League, kind: Kind) -> Vec<Act> {
    let (page, id) = (league.page(), text(game, "id"));
    let link = link_or(text(game, "link"), &page);
    if league.races() {
        return vec![open("View Race Details on ESPN", link), open("View Circuit Details on ESPN", link_or(text(game, "circuit"), &page))];
    }
    let mut out = vec![];
    let live = game["state"] == "in";
    if kind == Kind::Scores && live && has_box(league) {
        out.push(screen("View Box Score".into(), "box", league, id));
    }
    if kind != Kind::Favorite && league.sport != "soccer" && (live || game["completed"] == true) {
        out.push(screen("View Play by Play".into(), "plays", league, id));
    }
    out.push(open("View Game Details on ESPN", link));
    for side in ["away", "home"] {
        let team = &game[side];
        let title = format!("View {} Details", if text(team, "name").is_empty() { "Team" } else { text(team, "name") });
        if kind != Kind::Favorite {
            out.push(screen(title, "team", league, text(team, "id")));
        } else if !text(team, "link").is_empty() {
            out.push(open(&title, text(team, "link")));
        }
    }
    out
}

fn row(game: &Value, league: League, kind: Kind, now: DateTime<Utc>) -> Row {
    let races = league.races();
    let name = text(game, "name");
    let title = if name.is_empty() { "Unknown".into() } else if league.sport == "hockey" { name.replace(" at ", " vs ") } else { name.to_owned() };
    let country = text(game, "country");
    let flag = FLAGS.iter().find(|(name, _)| *name == country).map(|(_, code)| format!("https://a.espncdn.com/i/teamlogos/countries/500/{code}.png"));
    let logo = text(&game["away"], "logo");
    let icon = if races { flag.unwrap_or_else(|| league.logo()) } else if logo.is_empty() { league.logo() } else { logo.to_owned() };
    let place: Vec<&str> = [text(game, "city"), country].into_iter().filter(|part| !part.is_empty()).collect();
    let number = if races { format!("🏁 {}", int(&game["number"]).unwrap_or_default()) } else { String::new() };
    Row { title, subtitle: place.join(", "), icon, marks: vec![number, status(game, league, now)], actions: actions(game, league, kind) }
}

/// Games by day, the earliest or the latest day first.
pub fn sections<'a>(games: impl Iterator<Item = &'a Value>, league: League, kind: Kind, latest_first: bool) -> Vec<Section> {
    let mut games: Vec<&Value> = games.collect();
    games.sort_by_key(|game| espn::time(text(game, "date")));
    if latest_first {
        games.reverse();
    }
    let now = Utc::now();
    let one = if league.races() { "Race" } else { "Game" };
    grouped(games.into_iter().map(|game| (day(text(game, "date")), row(game, league, kind, now))), one)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use espn::league;

    fn event(state: &str, completed: bool) -> Value {
        let team = |side: &str, id: &str, short: &str, score: Value| json!({"homeAway": side, "score": score, "team": {"id": id, "abbreviation": short, "displayName": format!("Team {short}"), "logo": format!("https://a.b/{short}.png")}});
        json!({
            "id": "40", "date": "2026-12-25T17:00Z", "name": "Blues at Lightning", "shortName": "STL @ TB",
            "links": [{"href": "https://www.espn.com/nhl/game/_/gameId/40"}],
            "status": {"displayClock": "11:04", "period": 2, "type": {"state": state, "completed": completed, "detail": "Top 5th", "description": "Postponed"}},
            "competitions": [{"competitors": [team("home", "20", "TB", json!("1")), team("away", "19", "STL", json!({"displayValue": "2"}))]}],
        })
    }

    fn grand_prix(state: &str, completed: bool, what: &str) -> Value {
        json!({
            "id": "600", "date": "2026-03-06T12:00Z", "name": "Australian Grand Prix", "shortName": "Australian GP",
            "circuit": {"address": {"city": "Melbourne", "country": "Australia"}},
            "links": [{"href": "https://www.espn.com/f1/race/_/id/600"}, {"href": "https://www.espn.com/f1/circuit/_/id/600"}],
            "status": {"type": {"state": state, "completed": completed, "description": what}},
            "competitions": [
                {"type": {"abbreviation": "FP1"}, "status": {"type": {"state": "post", "completed": true}}},
                {"type": {"abbreviation": "Race"}, "date": "2026-03-08T12:00Z", "status": {"period": 12, "type": {"state": state, "completed": completed}},
                    "competitors": [{"order": 2, "athlete": {"shortName": "L. Norris"}}, {"order": 1, "athlete": {"shortName": "Г. Расселл"}}]},
            ],
        })
    }

    fn one(event: Value) -> Value {
        read(&json!({"events": [event]}))[0].clone()
    }

    fn at(raw: &str) -> DateTime<Utc> {
        espn::time(raw).unwrap()
    }

    #[test]
    fn a_game_is_told_by_its_state() {
        let (nhl, early) = (league("nhl").unwrap(), at("2026-12-25T10:00Z"));
        let words = |state, completed| status(&one(event(state, completed)), nhl, early);
        assert_eq!(words("in", false), "🟢 STL 2 - TB 1 · P2 11:04");
        assert_eq!(words("post", true), "Final · STL 2 - TB 1");
        assert_eq!(words("post", false), "🟠 Postponed");
        assert_eq!(words("pre", false), clock("2026-12-25T17:00Z"));
        assert!(status(&one(event("pre", false)), nhl, at("2026-12-25T16:46Z")).starts_with("🟡 Starting Soon"));
        assert_eq!(status(&one(event("in", false)), league("mlb").unwrap(), early), "🟢 STL 2 - TB 1 · Top 5th");
        assert_eq!(menu_title(&one(event("in", false)), nhl), "STL 2 - TB 1 · P2 11:04");
        assert_eq!(menu_title(&one(event("post", true)), nhl), "STL 2 - TB 1 (Final)");
        assert_eq!(menu_title(&one(event("pre", false)), nhl), format!("STL @ TB - {}", clock("2026-12-25T17:00Z")));
    }

    #[test]
    fn a_race_has_a_leader_and_a_winner() {
        let (f1, early) = (league("f1").unwrap(), at("2026-01-01T00:00Z"));
        let words = |state, completed, what| status(&one(grand_prix(state, completed, what)), f1, early);
        assert_eq!(words("in", false, ""), "🟢 Leader Г. Расселл · L12");
        assert_eq!(words("post", true, "Final"), "🏆 Г. Расселл");
        assert_eq!(words("post", false, "Canceled"), "🟠 Canceled");
        assert_eq!(words("pre", false, ""), format!("Race Mar 8 {}", clock("2026-03-08T12:00Z")));
        assert_eq!(menu_title(&one(grand_prix("post", true, "Final")), f1), "Australian GP - Г. Расселл");
        let found = sections([one(grand_prix("post", true, "Final"))].iter(), f1, Kind::Scores, false);
        let row = &found[0].rows[0];
        assert_eq!((row.subtitle.as_str(), row.marks[0].as_str(), row.icon.as_str()), ("Melbourne, Australia", "🏁 1", "https://a.espncdn.com/i/teamlogos/countries/500/aus.png"));
        assert_eq!(row.actions[1].2, "https://www.espn.com/f1/circuit/_/id/600");
    }

    fn names(state: &str, completed: bool, id: &str, kind: Kind) -> Vec<String> {
        actions(&one(event(state, completed)), league(id).unwrap(), kind).into_iter().map(|(title, _, _)| title).collect()
    }

    #[test]
    fn actions_fit_the_state_and_the_sport() {
        let teams = ["View Game Details on ESPN", "View Team STL Details", "View Team TB Details"];
        assert_eq!(names("in", false, "nhl", Kind::Scores), [&["View Box Score", "View Play by Play"], &teams[..]].concat());
        assert_eq!(names("in", false, "nhl", Kind::Team), [&["View Play by Play"], &teams[..]].concat());
        assert_eq!(names("post", true, "nba", Kind::Scores), [&["View Play by Play"], &teams[..]].concat());
        for (state, completed, id) in [("pre", false, "nhl"), ("post", false, "nhl"), ("in", false, "ENG.1")] {
            assert_eq!(names(state, completed, id, Kind::Scores), teams);
        }
        assert_eq!(names("post", true, "nhl", Kind::Favorite), teams[..1]);
    }

    #[test]
    fn days_are_in_order_and_odd_events_survive() {
        let mut late = event("pre", false);
        late["date"] = json!("2026-12-28T12:00Z");
        let odd = json!({"events": [late, event("post", true), {}, null, {"date": 5, "competitions": "x", "links": {}}]});
        let games = read(&odd);
        let titles = |latest| sections(list(&games).iter(), league("nhl").unwrap(), Kind::Scores, latest).into_iter().map(|section| section.title).collect::<Vec<_>>();
        assert_eq!(titles(false), ["Date unknown", &day("2026-12-25T17:00Z"), "Dec 28, 2026"]);
        assert_eq!(titles(true)[0], "Dec 28, 2026");
        assert_eq!(read(&json!({"events": null})), json!([]));
    }
}
