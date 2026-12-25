//! The games of today and the page of one game.
use super::{get, API, SERVICE};
use crate::kit::{self, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

/// A list needs little of the 700 KB that MLB keeps for a game.
const FIELDS: &str = "gamePk,gameData,datetime,dateTime,status,abstractGameCode,detailedState,teams,away,home,id,name,abbreviation,\
    liveData,linescore,inningState,currentInningOrdinal,runs,plays,currentPlay,result,description";
const MOST_GAMES: usize = 40;
const AT_ONCE: usize = 6;

fn address(game: &Value) -> String {
    format!("https://www.mlb.com/gameday/{}", kit::show(game))
}

/// "L" for a live game, "P" before it and "F" after it.
fn phase(feed: &Value) -> String {
    kit::text(&feed["gameData"]["status"], "abstractGameCode").to_uppercase()
}

/// Live games first, then those to come, then the finished ones.
fn rank(feed: &Value) -> u8 {
    match phase(feed).as_str() {
        "L" => 0,
        "P" => 1,
        "F" => 2,
        _ => 3,
    }
}

fn starts(feed: &Value) -> String {
    kit::moment(&feed["gameData"]["datetime"]["dateTime"]).map(|at| kit::local(at, "%Y-%m-%d %H:%M")).unwrap_or_default()
}

/// Live games change all the time, the others hardly ever.
pub fn due(screen: &Value, now: i64) -> bool {
    let live = match kit::text(screen, "kind") {
        "games" => kit::array(&screen["games"]).iter().any(|game| rank(game) == 0),
        "game" => rank(&screen["feed"]) == 0,
        _ => return false,
    };
    let wait = if live { 14_000 } else { 10 * 60 * 1000 };
    screen["at"].as_i64().is_none_or(|at| now.saturating_sub(at) >= wait)
}

pub async fn load_all(screen: &mut Value) -> Result<(), Fault> {
    let schedule = get(&format!("{API}/v1/schedule?sportId=1")).await?;
    let days = schedule["dates"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
    let today = days.first().map(|day| kit::array(&day["games"])).unwrap_or_default();
    let ids: Vec<u64> = today.iter().filter_map(|game| game["gamePk"].as_u64()).take(MOST_GAMES).collect();
    let feeds = kit::fan_out(ids.clone(), AT_ONCE, |id| async move { get(&format!("{API}/v1.1/game/{id}/feed/live?fields={FIELDS}")).await }).await;
    if let (Some(Err(fault)), true) = (feeds.first(), feeds.iter().all(Result::is_err)) {
        return Err(fault.clone());
    }
    let mut games: Vec<Value> = ids.iter().zip(feeds).map(|(id, feed)| feed.unwrap_or_else(|_| json!({"gamePk": id, "missing": true}))).collect();
    games.sort_by_key(rank);
    screen["games"] = Value::Array(games);
    Ok(())
}

pub fn draw_all(screen: &Value, view: &mut View) -> (String, Value) {
    let mut rows = vec![];
    for game in kit::array(&screen["games"]) {
        let id = kit::show(&game["gamePk"]);
        let mut actions = vec![];
        if game["missing"] != true {
            actions.push(view.action("Show Game", "push", json!({"kind": "game", "game": game["gamePk"]})));
        }
        actions.push(kit::open(view, "Open in MLB", &address(&game["gamePk"])));
        actions.push(kit::refresh(view));
        if game["missing"] == true {
            let row = Row { id: &id, title: "This game could not be loaded", icon: kit::icon("warning", "orange"), actions, ..Row::default() };
            rows.push(row.build());
            continue;
        }
        let (teams, live) = (&game["gameData"]["teams"], &game["liveData"]);
        let title = format!("{} @ {}", kit::show_or(&teams["away"]["abbreviation"], "?"), kit::show_or(&teams["home"]["abbreviation"], "?"));
        let status = kit::text(&game["gameData"]["status"], "detailedState");
        let (score, phase) = (&live["linescore"]["teams"], phase(game));
        let subtitle = if phase == "P" {
            format!("{}, {status}", starts(game))
        } else if score["away"]["runs"].is_number() {
            format!("{}-{}, {status}", kit::show(&score["away"]["runs"]), kit::show_or(&score["home"]["runs"], "0"))
        } else {
            status.to_owned()
        };
        let mut extras = vec![];
        if phase == "L" || phase == "P" {
            extras.push(kit::text(&live["plays"]["currentPlay"]["result"], "description").to_owned());
        }
        let inning = kit::text(&live["linescore"], "currentInningOrdinal");
        if phase == "L" && !inning.is_empty() {
            extras.push(format!("{} {inning}", if live["linescore"]["inningState"] == "Top" { "▲" } else { "▼" }));
        }
        let icon = kit::icon("⚾", if phase == "L" { "green" } else { "secondary" });
        rows.push(Row { id: &id, title: &title, subtitle: &subtitle, icon, extras, actions }.build());
    }
    if rows.is_empty() {
        let actions = [kit::open(view, "Open MLB Schedule", "https://www.mlb.com/schedule"), kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Games Today", "MLB has no games on its schedule for today.", &actions));
    }
    ("MLB Scores".into(), kit::collection(screen, rows, json!({"searchBarPlaceholder": "Search teams"})))
}

pub async fn load(screen: &mut Value) -> Result<(), Fault> {
    let id = screen["game"].as_u64().ok_or("This game has no number")?;
    let mut feed = get(&format!("{API}/v1.1/game/{id}/feed/live")).await?;
    // The page needs the newest play only; the list of all plays is most of the answer.
    let play = feed.pointer_mut("/liveData/plays/currentPlay").map(Value::take).unwrap_or_default();
    if let Some(live) = feed.get_mut("liveData").and_then(Value::as_object_mut) {
        live.insert("plays".into(), json!({"currentPlay": play}));
    }
    screen["feed"] = json!({"copyright": feed["copyright"], "gameData": {"datetime": feed["gameData"]["datetime"], "status": feed["gameData"]["status"], "teams": feed["gameData"]["teams"]}, "liveData": feed["liveData"]});
    Ok(())
}

/// The runs of every inning with the sums. "X" marks a half that was not played (yet).
fn innings(feed: &Value) -> String {
    let score = &feed["liveData"]["linescore"];
    let played = kit::array(&score["innings"]);
    let count = played.len().clamp(9, 40);
    let numbers: Vec<String> = (1..=count).map(|n| n.to_string()).collect();
    let head: Vec<&str> = [" "].into_iter().chain(numbers.iter().map(String::as_str)).chain(["R", "H", "E"]).collect();
    let row = |side: &str| -> Vec<String> {
        let runs = (0..count).map(|n| played.get(n).map_or("X".into(), |inning| kit::show_or(&inning[side]["runs"], "X")));
        let sums = ["runs", "hits", "errors"].map(|key| format!("**{}**", kit::show_or(&score["teams"][side][key], "0")));
        [kit::md(&feed["gameData"]["teams"][side]["abbreviation"])].into_iter().chain(runs).chain(sums).collect()
    };
    kit::table(&head, &[row("away"), row("home")])
}

/// "2/4": two numbers of one player.
fn pair(stats: &Value, keys: &[&str]) -> String {
    keys.iter().map(|key| ui::escape_markdown(&kit::show_or(&stats[*key], "n/a"))).collect::<Vec<_>>().join("/")
}

fn box_score(feed: &Value, side: &str) -> String {
    let (mut batting, mut pitching) = (vec![], vec![]);
    for player in feed["liveData"]["boxscore"]["teams"][side]["players"].as_object().into_iter().flatten().map(|(_, player)| player).take(100) {
        let name = kit::md(&player["person"]["fullName"]);
        let bat = &player["stats"]["batting"];
        if !bat["atBats"].is_null() {
            let position = kit::md(&player["position"]["abbreviation"]);
            batting.push(vec![format!("{name} ({position})"), pair(bat, &["hits", "atBats"]), pair(bat, &["runs", "rbi"]), pair(bat, &["baseOnBalls", "strikeOuts"])]);
        }
        let pitch = &player["stats"]["pitching"];
        if !pitch["inningsPitched"].is_null() {
            let walks = pair(pitch, &["baseOnBalls", "strikeOuts"]);
            pitching.push(vec![name, pair(pitch, &["inningsPitched", "runsScoredPer9"]), pair(pitch, &["hits", "runs", "earnedRuns"]), walks]);
        }
    }
    format!(
        "### {}\n\n**Batting (this game)**\n\n{}**Pitching (this game)**\n\n{}",
        kit::md(&feed["gameData"]["teams"][side]["name"]),
        kit::table(&["Player", "H/AB", "R/RBI", "BB/SO"], &batting),
        kit::table(&["Player", "IP/Runs per 9", "H/R/ER", "BB/SO"], &pitching),
    )
}

fn plural(count: &Value, word: &str) -> String {
    format!("{} {word}{}", kit::show_or(count, "0"), if count.as_u64() == Some(1) { "" } else { "s" })
}

pub fn draw(screen: &Value, view: &mut View) -> (String, Value) {
    let feed = &screen["feed"];
    let (teams, live, phase) = (&feed["gameData"]["teams"], &feed["liveData"], phase(feed));
    let (score, play) = (&live["linescore"], &live["plays"]["currentPlay"]);
    let runs = |side: &str| score["teams"][side]["runs"].as_u64().unwrap_or(0);
    let side = |own: &str, other: &str| {
        let text = format!("{} ({})", kit::md(&teams[own]["name"]), runs(own));
        if phase == "F" && runs(own) > runs(other) { format!("*{text}* 🏆") } else { text }
    };
    let mut text = format!("# {} @ {}\n\n", side("away", "home"), side("home", "away"));
    if phase == "P" {
        text.push_str(&format!("Starts at: {}\n\n", ui::escape_markdown(&starts(feed))));
    }
    text.push_str(&format!("{}\n\n", kit::md(&feed["gameData"]["status"]["detailedState"])));
    if phase == "L" && play.is_object() {
        let matchup = &play["matchup"];
        let (hand, pitcher) = (kit::md(&matchup["pitchHand"]["code"]), kit::md(&matchup["pitcher"]["fullName"]));
        let (batter, bat) = (kit::md(&matchup["batter"]["fullName"]), kit::md(&matchup["batSide"]["code"]));
        text.push_str(&format!("**Current Matchup:** ({hand}HP) {pitcher} vs {batter} ({bat})\n\n"));
        let latest = kit::md(&play["result"]["description"]);
        if !latest.is_empty() {
            text.push_str(&format!("**Latest:** {latest}\n\n"));
        }
    }
    text.push_str(&innings(feed));
    if phase == "L" {
        let base = |key: &str, name: &str| format!("{} {name}", if score["offense"][key].is_object() { "◆" } else { "◇" });
        text.push_str(&format!("**Bases:** {} · {} · {}\n\n", base("first", "1st"), base("second", "2nd"), base("third", "3rd")));
        text.push_str(&format!("## Box\n\n{}{}", box_score(feed, "away"), box_score(feed, "home")));
    }
    text.push_str(&format!("---\n\n{}\n", kit::md(&feed["copyright"])));
    let mut facts = vec![];
    if phase == "L" && play.is_object() {
        let count = &play["count"];
        let inning = format!("{} {}", kit::text(score, "inningState"), kit::text(score, "currentInningOrdinal"));
        let state = format!("{inning}. {}. {}, {}.", plural(&count["outs"], "Out"), plural(&count["balls"], "Ball"), plural(&count["strikes"], "Strike"));
        facts.push(Fact::Label("Game Details", state));
        let pitches: Vec<&Value> = kit::array(&play["playEvents"]).iter().filter(|event| event["isPitch"] == true).collect();
        for (index, pitch) in pitches.iter().enumerate().rev().take(40) {
            let title = if index + 1 == pitches.len() { "Pitch Sequence" } else { "" };
            facts.push(Fact::Label(title, format!("{}. {}", index + 1, kit::text(&pitch["details"], "description"))));
        }
    }
    let title = format!("{} @ {}", kit::show(&teams["away"]["abbreviation"]), kit::show(&teams["home"]["abbreviation"]));
    let actions = vec![kit::open(view, "Open in MLB", &address(&screen["game"])), kit::refresh(view)];
    (title, kit::detail(&text, facts, actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(code: &str) -> Value {
        json!({
            "copyright": "Copyright MLB", "gameData": {
                "status": {"abstractGameCode": code, "detailedState": "In Progress"}, "datetime": {"dateTime": "2026-09-10T16:15:00Z"},
                "teams": {"away": {"name": "Rays", "abbreviation": "TB"}, "home": {"name": "Braves | 🪓", "abbreviation": "ATL"}},
            },
            "liveData": {
                "linescore": {"inningState": "Top", "currentInningOrdinal": "10th", "offense": {"second": {"id": 1}}, "teams": {"away": {"runs": 1, "hits": 6}, "home": {"runs": 3}},
                    "innings": (1..=10).map(|n| if n == 10 { json!({"away": {"runs": 0}, "home": {}}) } else { json!({"away": {"runs": 0}, "home": {"runs": 1}}) }).collect::<Vec<_>>()},
                "plays": {"currentPlay": {"count": {"outs": 1, "balls": 2, "strikes": 0}, "result": {}, "playEvents": [
                    {"isPitch": true, "details": {"description": "Ball"}}, {"isPitch": false}, {"isPitch": true, "details": {"description": "Foul"}}]}},
                "boxscore": {"teams": {"away": {"players": {"ID1": {"person": {"fullName": "A B"}, "position": {"abbreviation": "DH"}, "stats": {"batting": {"atBats": 4, "hits": 2}, "pitching": {}}}}}}},
            },
        })
    }

    #[test]
    fn a_live_game_is_drawn() {
        let screen = json!({"kind": "game", "game": 5, "feed": feed("L")});
        let (title, page) = draw(&screen, &mut View::default());
        let text = kit::text(&page["props"], "markdown").replace('\\', "");
        assert_eq!(title, "TB @ ATL");
        for part in ["# Rays (1) @ Braves | 🪓 (3)", "| TB | 0 |", "| ATL | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | X | **3** | **0** | **0** |", "◇ 1st · ◆ 2nd · ◇ 3rd", "| A B (DH) | 2/4 | n/a/n/a |", "Copyright MLB"] {
            assert!(text.contains(part), "{part} is missing in {text}");
        }
        let facts = page["metadata"].to_string();
        assert!(facts.contains("Top 10th. 1 Out. 2 Balls, 0 Strikes.") && facts.contains("2. Foul") && facts.contains("1. Ball"));
    }

    #[test]
    fn other_games_are_drawn_without_a_play() {
        for code in ["P", "F", "", "Л"] {
            let mut feed = feed(code);
            feed["liveData"] = Value::Null;
            let text = draw(&json!({"feed": feed}), &mut View::default()).1.to_string();
            assert!(text.contains("| X | X |") && !text.contains("Box"), "{text}");
        }
        let finished = draw(&json!({"feed": feed("F")}), &mut View::default()).1.to_string();
        assert!(finished.contains("🏆"));
    }

    #[test]
    fn refresh_times() {
        let screen = |code: &str| json!({"kind": "games", "at": 0, "games": [feed("F"), feed(code)]});
        assert_eq!([due(&screen("L"), 15_000), due(&screen("P"), 15_000), due(&screen("P"), 600_000), due(&json!({"kind": "players"}), 600_000)], [true, false, true, false]);
    }
}
