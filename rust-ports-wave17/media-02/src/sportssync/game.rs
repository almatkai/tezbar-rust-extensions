//! One game: its box score and its plays.
use super::{
    espn::{first_picture, League},
    rows::{show as screen, Act, Page, Row, Section},
};
use crate::shared::{detail, int, label, line, list, picture, show};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use tezbar_port_kit::ui::{self, clean_line, escape_markdown, text};

// ---- Reading ----

/// Figures by name; those of baseball as `group.name`.
fn stats(team: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for stat in list(&team["statistics"]) {
        let name = text(stat, "name");
        if stat["stats"].is_array() {
            for inner in list(&stat["stats"]) {
                out.insert(format!("{name}.{}", text(inner, "name")), json!(show(&inner["displayValue"])));
            }
        } else {
            out.entry(name).or_insert(json!(show(&stat["displayValue"])));
        }
    }
    out
}

fn read_team(team: &Value) -> Value {
    let logo = [picture(text(&team["team"], "logo")), first_picture(&team["team"]["logos"])].into_iter().find(|logo| !logo.is_empty());
    json!({"id": show(&team["team"]["id"]), "name": show(&team["team"]["displayName"]), "logo": logo.unwrap_or_default(), "stats": stats(team)})
}

/// The best players of a team by category, as "Name (figures)".
fn leaders(answer: &Value, team: &Value) -> Map<String, Value> {
    let groups = list(&answer["leaders"]).iter().find(|group| show(&group["team"]["id"]) == show(&team["id"]));
    let mut out = Map::new();
    for group in groups.map(|group| list(&group["leaders"])).unwrap_or_default() {
        if let Some(best) = list(&group["leaders"]).first() {
            let (name, value) = (show(&best["athlete"]["shortName"]), show(&best["displayValue"]));
            if !name.is_empty() {
                out.insert(text(group, "name").to_owned(), json!(format!("{name} ({value})")));
            }
        }
    }
    out
}

/// Football keeps its plays inside drives.
fn plays(answer: &Value) -> Vec<&Value> {
    let drives = &answer["drives"];
    let drives = list(&drives["previous"]).iter().chain(std::iter::once(&drives["current"]));
    let within = drives.flat_map(|drive| list(&drive["plays"]));
    let mut seen = HashSet::new();
    list(&answer["plays"]).iter().chain(within).filter(|play| play.is_object() && (play["id"].is_null() || seen.insert(show(&play["id"])))).take(3000).collect()
}

/// The pitcher or batter of the latest play that has one, with two figures of the game.
fn on_field(answer: &Value, plays: &[&Value], role: &str, group: &str, figures: [&str; 2]) -> Option<String> {
    let of = |play: &&Value| list(&play["participants"]).iter().find(|one| one["type"] == role).map(|one| show(&one["athlete"]["id"]));
    let id = plays.iter().rev().find_map(of).filter(|id| !id.is_empty())?;
    let groups = list(&answer["boxscore"]["players"]).iter().flat_map(|team| list(&team["statistics"])).filter(|stats| stats["type"] == group);
    let (names, player) = groups.flat_map(|stats| list(&stats["athletes"]).iter().map(move |player| (&stats["names"], player))).find(|(_, player)| show(&player["athlete"]["id"]) == id)?;
    let figure = |name: &str| {
        let at = list(names).iter().position(|known| known == name)?;
        Some(format!("{} {name}", show(list(&player["stats"]).get(at)?)))
    };
    let known: Vec<String> = figures.iter().filter_map(|name| figure(name)).collect();
    let name = show(&player["athlete"]["shortName"]);
    Some(if known.is_empty() { name } else { format!("{name} ({})", known.join(", ")) })
}

pub fn read(answer: &Value) -> Value {
    let teams = list(&answer["boxscore"]["teams"]);
    let team = |side: &str, fallback: usize| {
        let team = teams.iter().find(|team| team["homeAway"] == side).or_else(|| teams.get(fallback)).unwrap_or(&Value::Null);
        let mut out = read_team(team);
        out["leaders"] = Value::Object(leaders(answer, &team["team"]));
        out
    };
    let plays = plays(answer);
    let read_play = |play: &&Value| {
        json!({
            "kind": line(text(&play["type"], "text")),
            "text": clean_line(text(play, "text"), 600),
            "period": int(&play["period"]["number"]).unwrap_or_default(),
            "half": show(&play["period"]["type"]),
            "clock": show(&play["clock"]["displayValue"]),
            "team": show(&play["team"]["id"]),
        })
    };
    let situation = &answer["situation"];
    let base = |name: &str, title: &'static str| (!situation[name].is_null()).then_some(title);
    let bases: Vec<&str> = [base("onFirst", "1st"), base("onSecond", "2nd"), base("onThird", "3rd")].into_iter().flatten().collect();
    json!({
        "away": team("away", 0),
        "home": team("home", 1),
        "plays": plays.iter().map(read_play).collect::<Vec<_>>(),
        "pitcher": on_field(answer, &plays, "pitcher", "pitching", ["IP", "ERA"]),
        "batter": on_field(answer, &plays, "batter", "batting", ["AB", "AVG"]),
        "bases": bases.join(" "),
        "balls": int(&situation["balls"]).unwrap_or_default(),
        "strikes": int(&situation["strikes"]).unwrap_or_default(),
        "outs": int(&situation["outs"]).unwrap_or_default().clamp(0, 3),
    })
}

// ---- Box score ----

struct Figure {
    title: &'static str,
    name: &'static str,
    /// A share that is shown behind the figure.
    share: &'static str,
    /// Whether the better team gets a trophy.
    contest: bool,
}

const fn figure(title: &'static str, name: &'static str) -> Figure {
    Figure { title, name, share: "", contest: false }
}

const BASKETBALL: [Figure; 4] = [
    Figure { title: "FG", name: "fieldGoalsMade-fieldGoalsAttempted", share: "fieldGoalPct", contest: true },
    Figure { title: "3PT", name: "threePointFieldGoalsMade-threePointFieldGoalsAttempted", share: "threePointFieldGoalPct", contest: true },
    Figure { title: "FT", name: "freeThrowsMade-freeThrowsAttempted", share: "freeThrowPct", contest: true },
    figure("Turnovers", "turnovers"),
];
const FOOTBALL: [Figure; 4] = [figure("Total Yards", "totalYards"), figure("Turnovers", "turnovers"), figure("Penalties", "totalPenaltiesYards"), figure("3rd Downs", "thirdDownEff")];
const HOCKEY: [Figure; 6] = [
    Figure { title: "Hits", name: "hits", share: "", contest: true },
    Figure { title: "Shots", name: "shotsTotal", share: "", contest: true },
    Figure { title: "Takeaways", name: "takeaways", share: "", contest: true },
    figure("Powerplay %", "powerPlayPct"),
    figure("Face-off %", "faceoffPercent"),
    figure("Penalties", "penalties"),
];
const BASEBALL: [Figure; 2] = [figure("Hits", "batting.hits"), figure("Errors", "fielding.errors")];

/// The figures of a sport, and the categories of its best players.
fn sheet(league: League) -> (&'static [Figure], &'static [(&'static str, &'static str)]) {
    match league.sport {
        "basketball" => (&BASKETBALL, &[("Leading Scorers", "points"), ("Leading Assists", "assists"), ("Leading Rebounders", "rebounds")]),
        "football" => (&FOOTBALL, &[("QB", "passingYards"), ("WR", "receivingYards"), ("RB", "rushingYards")]),
        "hockey" => (&HOCKEY, &[("Leading Scorers", "goals"), ("Leading Assists", "assists"), ("Leading Points", "points")]),
        _ => (&BASEBALL, &[]),
    }
}

fn figures(team: &Value, other: &Value, sheet: &[Figure]) -> String {
    let value = |team: &Value, name: &str| {
        let value = text(&team["stats"], name).to_owned();
        if value.is_empty() { "0".to_owned() } else { value }
    };
    let row = |figure: &Figure| {
        let judged = if figure.share.is_empty() { figure.name } else { figure.share };
        let [own, theirs] = [team, other].map(|team| value(team, judged).parse::<f64>().unwrap_or_default());
        let share = if figure.share.is_empty() { String::new() } else { format!(" ({}%)", value(team, figure.share)) };
        let trophy = if figure.contest && own > theirs { " 🏆" } else { "" };
        format!("- {}: {}{trophy}", figure.title, escape_markdown(&format!("{}{share}", value(team, figure.name))))
    };
    sheet.iter().map(row).collect::<Vec<_>>().join("\n")
}

fn team_actions(game: &Value, league: League) -> Vec<Act> {
    let sides = [("away", "Away Team"), ("home", "Home Team")].map(|(side, unnamed)| (&game[side], unnamed));
    let known = sides.into_iter().filter(|(team, _)| !text(team, "id").is_empty());
    known.map(|(team, unnamed)| screen(format!("View {} Details", if text(team, "name").is_empty() { unnamed } else { text(team, "name") }), "team", league, text(team, "id"))).collect()
}

pub fn box_score(game: &Value, view: &mut ui::View, league: League, id: &str) -> Value {
    let (sheet, best) = sheet(league);
    let (away, home) = (&game["away"], &game["home"]);
    let last = list(&game["plays"]).iter().rev().map(|play| text(play, "text")).find(|play| !play.is_empty()).unwrap_or("No plays yet");
    let team = |team: &Value, other: &Value, side: &str| format!("### {} ({side})\n{}", escape_markdown(text(team, "name")), figures(team, other, sheet));
    let markdown = format!("### Last Play\n> {}\n\n---\n\n{}\n\n{}", escape_markdown(last), team(home, away, "Home"), team(away, home, "Away"));
    let leader = |team: &Value, key: &str| if text(&team["leaders"], key).is_empty() { "No data".to_owned() } else { text(&team["leaders"], key).to_owned() };
    let mut metadata = vec![];
    for (title, key) in best {
        if league.sport == "football" {
            metadata.push(label(&format!("Home {title}"), &leader(home, key)));
            metadata.push(label(&format!("Away {title}"), &leader(away, key)));
        } else {
            metadata.push(label(title, &format!("{}, {}", leader(home, key), leader(away, key))));
        }
    }
    if league.sport == "baseball" {
        let or = |raw: &str, otherwise: &str| if raw.is_empty() { otherwise.to_owned() } else { raw.to_owned() };
        let outs = usize::try_from(int(&game["outs"]).unwrap_or_default()).unwrap_or_default().min(3);
        metadata.push(label("Pitcher", &or(text(game, "pitcher"), "No pitcher data")));
        metadata.push(label("Batter", &or(text(game, "batter"), "No batter data")));
        metadata.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
        metadata.push(label("Bases", &or(text(game, "bases"), "None")));
        metadata.push(label("Count", &format!("{}-{}", int(&game["balls"]).unwrap_or_default(), int(&game["strikes"]).unwrap_or_default())));
        metadata.push(label("Outs", &format!("{}{}", "●".repeat(outs), "○".repeat(3 - outs))));
    }
    let (title, verb, data) = screen("View Play by Play".into(), "plays", league, id);
    let mut actions = vec![view.action(&title, verb, data), view.action("Refresh", "refresh", Value::Null)];
    actions.extend(team_actions(game, league).into_iter().map(|(title, verb, data)| view.action(&title, verb, data)));
    detail(&markdown, metadata, &actions)
}

// ---- Play by play ----

fn prefix(league: League) -> &'static str {
    match league.sport {
        "basketball" | "football" => "Q",
        "baseball" => "Inning ",
        _ => "P",
    }
}

/// The periods with plays, as the values of the menu.
pub fn periods(game: &Value, league: League) -> Vec<String> {
    let numbers: BTreeSet<i64> = list(&game["plays"]).iter().filter_map(|play| int(&play["period"])).filter(|number| *number > 0).collect();
    numbers.into_iter().take(60).map(|number| format!("{}{number}", prefix(league))).collect()
}

fn sign(play: &Value, league: League) -> &'static str {
    let (kind, said) = (text(play, "kind"), text(play, "text"));
    let has = |words: &[&str]| words.iter().any(|word| kind.contains(word));
    if has(&["Period Start", "Start Period", "Start Inning"]) {
        return "▶️";
    }
    if has(&["Period End", "Shootout End", "End Period", "End Inning", "End of Game", "End Game"]) {
        return "🏁";
    }
    match league.sport {
        "hockey" if kind == "Goal" => "🚨",
        "hockey" if kind == "Fighting" || said.contains("Fighting") => "🥊",
        "hockey" if kind == "Penalty" => "⏳",
        "hockey" if said.contains("saved") => "🧤",
        "basketball" if said.contains("makes free throw") => "🎯",
        "basketball" if said.contains("misses free throw") => "❌",
        "basketball" if kind == "Substitution" => "🔄",
        "basketball" if has(&["Timeout"]) => "⏳",
        "basketball" if has(&["Foul"]) => "🟥",
        "baseball" if kind == "Play Result" => "🎯",
        "baseball" if kind == "Strike Swinging" => "💨",
        "baseball" if kind == "Strike Looking" => "👀",
        "baseball" if kind == "Foul Ball" => "🟡",
        _ => "",
    }
}

/// The plays of one period, the latest first.
pub fn play_by_play(game: &Value, league: League, period: &str) -> Page {
    let logo = |id: &str| {
        let team = [&game["away"], &game["home"]].into_iter().find(|team| !id.is_empty() && text(team, "id") == id);
        team.map(|team| text(team, "logo").to_owned()).filter(|logo| !logo.is_empty()).unwrap_or_else(|| league.logo())
    };
    let row = |play: &Value| {
        let when = if league.sport == "baseball" { text(play, "half").to_owned() } else { format!("{period} {}", text(play, "clock")) };
        let (said, kind) = (text(play, "text"), text(play, "kind"));
        Row {
            title: [said, kind, "No Description Available"].into_iter().find(|text| !text.is_empty()).unwrap_or_default().to_owned(),
            subtitle: if said.is_empty() { String::new() } else { kind.to_owned() },
            icon: logo(text(play, "team")),
            marks: vec![sign(play, league).to_owned(), when.trim().to_owned()],
            actions: team_actions(game, league),
        }
    };
    let within = |play: &&Value| format!("{}{}", prefix(league), int(&play["period"]).unwrap_or_default()) == period;
    let rows: Vec<Row> = list(&game["plays"]).iter().rev().filter(within).map(row).collect();
    Page {
        title: "Play by Play".into(),
        hint: "Search for a play",
        nothing: "There are no plays yet.",
        sections: vec![Section { title: format!("Play by Play for {period}"), one: "Play", rows }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sportssync::espn::league;

    fn team(side: &str, id: &str, stats: Value) -> Value {
        json!({"homeAway": side, "team": {"id": id, "displayName": format!("Team {id}"), "logo": format!("https://a.b/{id}.png")}, "statistics": stats})
    }

    fn text_of(game: &Value, id: &str) -> (String, String) {
        let page = box_score(game, &mut ui::View::default(), league(id).unwrap(), "1");
        (text(&page["props"], "markdown").to_owned(), page["metadata"].to_string())
    }

    #[test]
    fn basketball_compares_the_shares() {
        let stats = |made: &str, share: &str| json!([{"name": "fieldGoalsMade-fieldGoalsAttempted", "displayValue": made}, {"name": "fieldGoalPct", "displayValue": share}, {"name": "turnovers", "displayValue": "10"}]);
        let best = |id: &str, name: &str| json!({"team": {"id": id}, "leaders": [{"name": "points", "leaders": [{"displayValue": "23", "athlete": {"shortName": name}}]}]});
        let game = read(&json!({
            "boxscore": {"teams": [team("away", "28", stats("34-92", "37")), team("home", "27", stats("40-80", "50"))]},
            "leaders": [best("27", "A. Dybantsa"), best("28", "Б. Инграм")],
            "plays": [{"text": "Jump ball"}, {"text": "Dunk *wow*"}, {"type": {"text": "End Game"}}],
        }));
        let (markdown, facts) = text_of(&game, "nba");
        assert!(markdown.starts_with("### Last Play\n> Dunk \\*wow\\*\n\n---\n\n### Team 27 (Home)\n- FG: 40\\-80 \\(50%\\) 🏆\n"), "{markdown}");
        assert!(markdown.contains("### Team 28 (Away)\n- FG: 34\\-92 \\(37%\\)\n- 3PT: 0 \\(0%\\)\n"), "{markdown}");
        assert!(facts.contains("A. Dybantsa (23), Б. Инграм (23)") && facts.contains("No data, No data"), "{facts}");
    }

    #[test]
    fn football_finds_plays_in_drives() {
        let play = |id: u32, period: u32, said: &str| json!({"id": id, "text": said, "period": {"number": period}, "clock": {"displayValue": "10:00"}, "type": {"text": "Rush"}});
        let game = read(&json!({"drives": {"previous": [{"plays": [play(1, 1, "a"), play(2, 2, "b")]}], "current": {"plays": [play(2, 2, "b"), play(3, 2, "c")]}}}));
        let nfl = league("nfl").unwrap();
        assert_eq!(periods(&game, nfl), ["Q1", "Q2"]);
        let page = play_by_play(&game, nfl, "Q2");
        assert_eq!(page.sections[0].rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["c", "b"]);
        assert_eq!(page.sections[0].rows[0].marks, ["", "Q2 10:00"]);
        assert!(text_of(&game, "nfl").1.contains("Home QB"));
    }

    #[test]
    fn baseball_knows_who_plays() {
        let stats = json!([{"name": "batting", "stats": [{"name": "hits", "displayValue": "9"}]}, {"name": "fielding", "stats": [{"name": "errors", "displayValue": "1"}]}]);
        let game = read(&json!({
            "boxscore": {"teams": [team("away", "30", stats)], "players": [{"statistics": [
                {"type": "batting", "names": ["H-AB", "AB", "AVG"], "athletes": [{"athlete": {"id": "1", "shortName": "Y. Diaz"}, "stats": ["1-4", "4", ".305"]}]},
                {"type": "pitching", "names": ["IP", "ERA"], "athletes": [{"athlete": {"id": "2", "shortName": "С. Стрейдер"}, "stats": ["6.0"]}]},
            ]}]},
            "plays": [{"participants": [{"athlete": {"id": "1"}, "type": "batter"}, {"athlete": {"id": "2"}, "type": "pitcher"}], "period": {"type": "Top", "number": 9}}, {}],
            "situation": {"balls": 3, "strikes": 2, "outs": 2, "onFirst": {"playerId": 5}, "onThird": {"playerId": 6}},
        }));
        let (markdown, facts) = text_of(&game, "mlb");
        assert!(markdown.contains("### Team 30 (Away)\n- Hits: 9\n- Errors: 1"), "{markdown}");
        for expected in ["Y. Diaz (4 AB, .305 AVG)", "С. Стрейдер (6.0 IP)", "1st 3rd", "3-2", "●●○"] {
            assert!(facts.contains(expected), "{expected}: {facts}");
        }
        assert_eq!(periods(&game, league("mlb").unwrap()), ["Inning 9"]);
    }

    #[test]
    fn an_empty_answer_is_not_an_error() {
        for id in ["nhl", "nba", "nfl", "mlb"] {
            let game = read(&json!({"plays": "x", "drives": 5, "boxscore": {"teams": [null]}}));
            assert!(text_of(&game, id).0.contains("No plays yet"));
            assert!(periods(&game, league(id).unwrap()).is_empty());
        }
    }

    #[test]
    fn plays_have_a_sign() {
        let sign = |id: &str, kind: &str, said: &str| sign(&json!({"kind": kind, "text": said}), league(id).unwrap());
        assert_eq!([sign("nhl", "Goal", ""), sign("nhl", "Shot", "Shot saved by X"), sign("nba", "Shooting Foul", ""), sign("mlb", "Foul Ball", ""), sign("nba", "End Game", ""), sign("nfl", "Rush", "")], ["🚨", "🧤", "🟥", "🟡", "🏁", ""]);
    }
}
