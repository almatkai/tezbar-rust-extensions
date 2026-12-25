//! Tables of a league: the figures of each team or driver and its place.
use super::{
    espn::{first_href, first_picture, League},
    rows::{link_or, open, show as screen, Act, Row, Section},
};
use crate::shared::{int, list, picture, show};
use serde_json::{json, Map, Value};
use tezbar_port_kit::ui::text;

fn read_entry(entry: &Value) -> Value {
    let (team, athlete) = (&entry["team"], &entry["athlete"]);
    let mut stats = Map::new();
    for stat in list(&entry["stats"]) {
        let value = [show(&stat["summary"]), show(&stat["displayValue"])].into_iter().find(|value| !value.is_empty());
        stats.entry(text(stat, "name")).or_insert(json!(value.unwrap_or_default()));
    }
    let name = [show(&team["displayName"]), show(&athlete["displayName"])].into_iter().find(|name| !name.is_empty());
    let logo = [first_picture(&team["logos"]), picture(text(&athlete["flag"], "href"))].into_iter().find(|logo| !logo.is_empty());
    json!({
        "id": show(&team["id"]),
        "name": name.unwrap_or_else(|| "Unknown".into()),
        "logo": logo.unwrap_or_default(),
        "link": first_href(&team["links"]),
        "stats": stats,
    })
}

/// Every table: one per conference, or a single one for a whole league.
pub fn read(answer: &Value) -> Value {
    let whole = std::slice::from_ref(answer);
    let tables = if answer["standings"].is_object() { whole } else { list(&answer["children"]) };
    let read = |table: &Value| {
        let entries: Vec<Value> = list(&table["standings"]["entries"]).iter().take(500).map(read_entry).collect();
        json!({"name": show(&table["name"]), "entries": entries})
    };
    tables.iter().map(read).collect()
}

fn percent(raw: &str) -> String {
    raw.trim().parse::<f64>().map_or_else(|_| "0.0%".into(), |share| format!("{:.1}%", share * 100.0))
}

fn figures(stats: &Value, league: League) -> String {
    let stat = |name: &str| if text(stats, name).is_empty() { "0" } else { text(stats, name) };
    // ESPN gives no overall record for the NBA, but its parts.
    let record = || if text(stats, "overall").is_empty() { format!("{}-{}", stat("wins"), stat("losses")) } else { text(stats, "overall").to_owned() };
    let played = format!("{} GP", stat("gamesPlayed"));
    let goals = [format!("GF: {}", stat("pointsFor")), format!("GA: {}", stat("pointsAgainst"))];
    let points = [format!("PF: {}", stat("pointsFor")), format!("PA: {}", stat("pointsAgainst"))];
    let share = |name: &str| format!("Pct: {}", percent(stat(name)));
    let parts = match league.sport {
        // Drivers and teams name their points differently.
        "racing" => vec![format!("{} pts", if text(stats, "championshipPts").is_empty() { stat("points") } else { stat("championshipPts") })],
        "hockey" | "soccer" => [vec![played, record(), format!("{} pts", stat("points"))], goals.to_vec()].concat(),
        "baseball" => [vec![played, record(), share("winPercent")], points.to_vec()].concat(),
        _ => {
            let name = if league.id == "wnba" { "leagueWinPercent" } else { "winPercent" };
            [vec![record(), share(name)], points.to_vec(), vec![format!("Dif: {}", stat("differential"))]].concat()
        }
    };
    parts.join(" | ")
}

/// The place with a sign: first, in the playoffs, out of them, last.
fn place(stats: &Value, league: League, size: usize) -> String {
    let ranked = matches!(league.sport, "racing" | "soccer");
    let place = int(&stats[if ranked { "rank" } else { "playoffSeed" }]).unwrap_or_default();
    let playoffs = match league.id {
        "wnba" => 4,
        "nfl" => 7,
        "mlb" => 6,
        _ => 8,
    };
    let sign = match place {
        ..=0 => return "–".into(),
        1 => "🏆",
        _ if ranked || place <= playoffs => "🟢",
        _ if i64::try_from(size).is_ok_and(|size| place >= size) => "🔴",
        _ => "🟠",
    };
    format!("{sign} {place}")
}

fn row(entry: &Value, league: League, size: usize, actions: Vec<Act>) -> Row {
    let logo = text(entry, "logo");
    Row {
        title: text(entry, "name").to_owned(),
        icon: if logo.is_empty() { league.logo() } else { logo.to_owned() },
        marks: vec![figures(&entry["stats"], league), place(&entry["stats"], league, size)],
        actions,
        ..Row::default()
    }
}

pub fn sections(tables: &Value, league: League) -> Vec<Section> {
    let actions = |entry: &Value| {
        let (name, id) = (text(entry, "name"), text(entry, "id"));
        if league.races() {
            return vec![open("View F1 on ESPN", &league.page())];
        }
        [("Details", "team"), ("Roster", "roster"), ("Schedule", "schedule")]
            .map(|(what, view)| screen(format!("View {name} {what}"), view, league, id))
            .to_vec()
    };
    let section = |table: &Value| {
        let entries = list(&table["entries"]);
        let rows = entries.iter().map(|entry| row(entry, league, entries.len(), actions(entry))).collect();
        Section { title: text(table, "name").to_owned(), one: "", rows }
    };
    list(tables).iter().map(section).collect()
}

/// The favourite team's own row. `tables` has one table with the whole league.
pub fn of_team(tables: &Value, league: League, team: &str) -> Vec<Row> {
    let entries = list(tables).iter().flat_map(|table| list(&table["entries"]));
    // Seeds count within a conference, which has half of the league.
    let size = entries.clone().count().div_ceil(2);
    let page = league.page();
    entries
        .filter(|entry| entry["id"] == team)
        .map(|entry| {
            let details = open(&format!("View {} Details on ESPN", text(entry, "name")), link_or(text(entry, "link"), &page));
            row(entry, league, size, vec![details])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sportssync::espn::league;

    fn entry(stats: Value) -> Value {
        let stats: Vec<Value> = stats.as_object().unwrap().iter().map(|(name, value)| json!({"name": name, "displayValue": value})).collect();
        read_entry(&json!({"team": {"id": "7", "displayName": "Team"}, "stats": stats}))
    }

    fn told(id: &str, stats: Value) -> String {
        figures(&entry(stats)["stats"], league(id).unwrap())
    }

    #[test]
    fn each_sport_has_its_figures() {
        let all = json!({"gamesPlayed": "36", "overall": "24-9-3", "points": "51", "pointsFor": "120", "pointsAgainst": "99", "winPercent": ".682", "leagueWinPercent": "0.750", "differential": "+6.8"});
        assert_eq!(told("nhl", all.clone()), "36 GP | 24-9-3 | 51 pts | GF: 120 | GA: 99");
        assert_eq!(told("ENG.1", all.clone()), told("nhl", all.clone()));
        assert_eq!(told("nba", all.clone()), "24-9-3 | Pct: 68.2% | PF: 120 | PA: 99 | Dif: +6.8");
        assert_eq!(told("wnba", all.clone()), "24-9-3 | Pct: 75.0% | PF: 120 | PA: 99 | Dif: +6.8");
        assert_eq!(told("mlb", all.clone()), "36 GP | 24-9-3 | Pct: 68.2% | PF: 120 | PA: 99");
        assert_eq!([told("f1", all), told("f1", json!({"championshipPts": "442"}))], ["51 pts", "442 pts"]);
        assert_eq!(told("nfl", json!({"winPercent": "—"})), "0-0 | Pct: 0.0% | PF: 0 | PA: 0 | Dif: 0");
        assert!(told("nba", json!({"wins": "5", "losses": "27"})).starts_with("5-27 | "));
    }

    #[test]
    fn the_place_shows_who_is_in_the_playoffs() {
        let place = |id: &str, size, seed: &str| place(&json!({"playoffSeed": seed, "rank": seed}), league(id).unwrap(), size);
        assert_eq!([place("nhl", 16, "1"), place("nhl", 16, "8"), place("nhl", 16, "9"), place("nhl", 16, "16")], ["🏆 1", "🟢 8", "🟠 9", "🔴 16"]);
        assert_eq!([place("nfl", 16, "7"), place("nfl", 16, "8"), place("mlb", 15, "7"), place("wnba", 7, "5"), place("nba", 15, "15")], ["🟢 7", "🟠 8", "🟠 7", "🟠 5", "🔴 15"]);
        assert_eq!([place("f1", 20, "20"), place("ENG.1", 20, "20"), place("nba", 15, ""), place("nba", 15, "x")], ["🟢 20", "🟢 20", "–", "–"]);
    }

    #[test]
    fn both_layouts_are_read() {
        let table = |name: &str| json!({"name": name, "standings": {"entries": [{"team": {"id": 7, "displayName": "Ястребы"}}, {"athlete": {"displayName": "Max"}}, null]}});
        let two = read(&json!({"children": [table("East"), table("West")]}));
        assert_eq!((list(&two).len(), &two[1]["name"], &two[0]["entries"][0]["name"], &two[0]["entries"][1]["name"], &two[0]["entries"][2]["name"]), (2, &json!("West"), &json!("Ястребы"), &json!("Max"), &json!("Unknown")));
        let whole = read(&table("NBA"));
        assert_eq!(of_team(&whole, league("nba").unwrap(), "7")[0].title, "Ястребы");
        assert!(of_team(&whole, league("nba").unwrap(), "8").is_empty());
        assert_eq!(read(&json!({})), json!([]));
    }
}
