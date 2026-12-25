//! The search for players and the page of one player.
use super::{get, API, SERVICE};
use crate::{
    kit::{self, Fact, Fault, Row, View},
    markup,
};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web};

/// The search behind mlb.com. Key and name are public: every browser that opens the site gets them.
const SEARCH: &str = "https://yvo49oxzy7-dsn.algolia.net/1/indexes/*/queries";
const SEARCH_APP: &str = "YVO49OXZY7";
const SEARCH_KEY: &str = "2305f7af47eda36d30e1fa05f9986e56";
const LONGEST_TEXT: usize = 20_000;
const MOST_SEASONS: usize = 60;

fn headshot(id: u64, width: u32) -> String {
    format!("https://img.mlbstatic.com/mlb-photos/image/upload/d_people:generic:headshot:83:current.png,w_{width},q_auto:best/v1/people/{id}/headshot/83/current")
}

/// A note of mlb.com, whose sentences are separated by three dots, as a list.
fn note(html: &str) -> String {
    let html = ui::bounded(html, LONGEST_TEXT);
    ui::bounded(&markup::markdown(&html.replace("...", "<li>").replace('…', "<li>")), LONGEST_TEXT)
}

/// The texts about a player that only the search knows: title, count and markdown.
fn notes(hit: &Value) -> Vec<Value> {
    let mut notes = vec![];
    let biography = kit::text(hit, "biography");
    if !biography.trim().is_empty() {
        notes.push(json!(["Biography", "", note(biography)]));
    }
    for (title, key) in [("Highlights", "highlight"), ("Prospect Bio", "prospectBio")] {
        let parts = kit::array(&hit[key]).iter().take(50).map(|part| note(kit::text(part, "contentText")));
        let texts: Vec<String> = parts.filter(|text| !text.is_empty()).collect();
        if !texts.is_empty() {
            notes.push(json!([title, texts.len().to_string(), ui::bounded(&texts.join("\n\n"), LONGEST_TEXT)]));
        }
    }
    notes
}

fn hits(answer: &Value) -> Option<Vec<Value>> {
    let mut found: Vec<&Value> = answer["results"][0]["hits"].as_array()?.iter().filter(|hit| hit["playerId"].is_u64()).collect();
    found.sort_by_key(|hit| Reverse(hit["lastUpdatedDate"].as_i64()));
    let brief = |hit: &Value| {
        json!({
            "id": hit["playerId"], "name": kit::show(&hit["title"]), "url": web::safe_link(kit::text(hit, "url")), "position": kit::show(&hit["position"]),
            "at": hit["lastUpdatedDate"], "notes": notes(hit),
        })
    };
    Some(found.into_iter().map(brief).collect())
}

pub async fn search(screen: &mut Value) -> Result<(), Fault> {
    let query = kit::text(screen, "query").trim().to_owned();
    screen["hits"] = json!([]);
    if query.chars().count() < 2 {
        return Ok(());
    }
    let params = format!("filters=culture%3Aen-us&query={}&facets=%5B%5D&tagFilters=", sdk::encode_component(&query));
    let body = json!({"requests": [{"indexName": "mlb-players", "params": params}]});
    let request = web::Request::post(SEARCH, body).header("x-algolia-api-key", SEARCH_KEY).header("x-algolia-application-id", SEARCH_APP);
    let answer = kit::judge(&request.send().await?, "The player search of MLB")?;
    screen["hits"] = Value::Array(hits(&answer).ok_or_else(|| kit::unreadable("The player search of MLB"))?);
    Ok(())
}

pub fn draw_search(screen: &Value, view: &mut View) -> (String, Value) {
    let mut rows = vec![];
    for hit in kit::array(&screen["hits"]) {
        let (id, name) = (hit["id"].as_u64().unwrap_or(0), kit::text(hit, "name"));
        let number = id.to_string();
        let mut actions = vec![view.action("View Player Details", "push", json!({"kind": "player", "id": id, "notes": hit["notes"]}))];
        if let Some(url) = hit["url"].as_str() {
            actions.push(kit::open(view, "View Player Profile", url));
        }
        actions.push(kit::copy(view, "Copy Player ID", &number, "Player ID copied"));
        if let Some(url) = hit["url"].as_str() {
            actions.push(kit::copy(view, "Copy Player URL", url, "URL copied"));
        }
        let updated = hit["at"].as_i64().map(|at| kit::local(at, "%b %-d, %Y")).unwrap_or_default();
        rows.push(Row { id: &number, title: name, subtitle: kit::text(hit, "position"), icon: json!(headshot(id, 200)), extras: vec![updated], actions }.build());
    }
    if rows.is_empty() {
        let short = kit::text(screen, "query").trim().chars().count() < 2;
        let (title, message) = if short { ("Search MLB Players", "Type at least two letters of a name.") } else { ("No Players Found", "Try a different search term.") };
        rows.push(kit::nothing(screen, title, message, &[]));
    }
    ("Search MLB Players".into(), kit::collection(screen, rows, kit::props(screen, "Search MLB players...", false)))
}

/// The seasons or sums of one kind. Some blocks of statistics have no group.
fn splits(player: &Value, kind: &str, group: &str) -> Vec<Value> {
    let found = kit::array(&player["stats"]).iter().find(|block| block["type"]["displayName"] == kind && block["group"]["displayName"] == group);
    found.map(|block| kit::array(&block["splits"]).to_vec()).unwrap_or_default()
}

pub async fn load(screen: &mut Value) -> Result<(), Fault> {
    let id = screen["id"].as_u64().ok_or("This player has no number")?;
    let stats = "stats(group=%5Bhitting,pitching%5D,type=%5ByearByYear,yearByYearAdvanced,careerRegularSeason,careerAdvanced,availableStats%5D,team(league),leagueListId=mlb_hist)";
    let mut answer = get(&format!("{API}/v1/people/{id}?hydrate=currentTeam,team,{stats}&site=en")).await?;
    let player = answer.pointer_mut("/people/0").map(Value::take).filter(Value::is_object);
    let mut player = player.ok_or_else(|| Fault::titled("Player Not Found", format!("{SERVICE} has no data for this player.")))?;
    let mut seasons = json!({});
    for group in ["hitting", "pitching"] {
        let mut years = splits(&player, "yearByYear", group);
        years.sort_by_key(|year| Reverse(kit::show(&year["season"]).parse::<u32>().unwrap_or(0)));
        years.truncate(MOST_SEASONS);
        seasons[group] = json!(years);
        seasons[format!("{group}Career")] = splits(&player, "career", group).first().map(|sum| sum["stat"].clone()).unwrap_or_default();
    }
    if let Some(player) = player.as_object_mut() {
        player.remove("stats");
    }
    screen["seasons"] = seasons;
    screen["player"] = player;
    Ok(())
}

fn birthday(born: NaiveDate, today: NaiveDate) -> bool {
    (born.month(), born.day()) == (today.month(), today.day())
}

fn overview(player: &Value, seasons: &Value, today: NaiveDate) -> (String, Vec<Fact>) {
    let number = kit::show(&player["primaryNumber"]);
    let number = if number.is_empty() { number } else { format!(" #{number}") };
    let title = ui::escape_markdown(&format!("{}{number}", kit::show(&player["fullName"])));
    let mut text = format!("{}\n\n# {title}\n\n", kit::picture(&headshot(player["id"].as_u64().unwrap_or(0), 200)));
    let (hitting, pitching) = (&seasons["hittingCareer"], &seasons["pitchingCareer"]);
    let pitcher = player["primaryPosition"]["abbreviation"] == "P" && pitching.is_object();
    let row = |stat: &Value, columns: &[(&str, &str, &str)]| {
        let heads: Vec<&str> = columns.iter().map(|(head, _, _)| *head).collect();
        kit::table(&heads, &[columns.iter().map(|(_, key, otherwise)| ui::escape_markdown(&kit::show_or(&stat[*key], otherwise))).collect()])
    };
    if pitcher {
        let columns = [("Games", "gamesPlayed", "-"), ("W", "wins", "0"), ("L", "losses", "0"), ("ERA", "era", "0.00"), ("IP", "inningsPitched", "0.0"), ("SO", "strikeOuts", "0")];
        text.push_str(&row(pitching, &columns));
    } else if hitting.is_object() {
        let columns = [("Games", "gamesPlayed", "-"), ("AB", "atBats", "0"), ("AVG", "avg", ".000"), ("HR", "homeRuns", "0"), ("RBI", "rbi", "0"), ("OPS", "ops", ".000")];
        text.push_str(&row(hitting, &columns));
    }
    let weight = kit::show(&player["weight"]);
    let born = kit::typed_day(kit::text(player, "birthDate"));
    let born = born.map_or("Unknown".to_owned(), |day| format!("{}{}", day.format("%B %-d, %Y"), if birthday(day, today) { " 🎂" } else { "" }));
    let facts = vec![
        Fact::Label("Status", if player["active"] == true { "✅ Active" } else { "❌ Inactive" }.into()),
        Fact::Label("Draft Year", kit::show_or(&player["draftYear"], "N/A")),
        Fact::Label("Team", kit::show_or(&player["currentTeam"]["name"], "Retired/Not Active")),
        Fact::Label("Position", kit::show_or(&player["primaryPosition"]["name"], "Unknown")),
        Fact::Line,
        Fact::Label("Age", kit::show_or(&player["currentAge"], "Unknown")),
        Fact::Label("Height", kit::show_or(&player["height"], "Unknown")),
        Fact::Label("Weight", if weight.is_empty() { "Unknown".into() } else { format!("{weight} lbs") }),
        Fact::Line,
        Fact::Label("Birth Date", born),
        Fact::Label("Birthplace", place(player, &["birthCity", "birthStateProvince", "birthCountry"])),
    ];
    (text, facts)
}

fn place(player: &Value, keys: &[&str]) -> String {
    keys.iter().map(|key| kit::show(&player[*key])).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

type Column = (&'static str, &'static str, &'static str);
const PITCHING: [&[Column]; 3] = [
    &[("ERA", "era", "0.00"), ("WHIP", "whip", "0.00")],
    &[("IP", "inningsPitched", "0.0"), ("Hits", "hits", "0"), ("Runs", "runs", "0"), ("Earned Runs", "earnedRuns", "0"), ("Home Runs", "homeRuns", "0")],
    &[
        ("Strikeouts", "strikeOuts", "0"),
        ("Walks", "baseOnBalls", "0"),
        ("K/9", "strikeoutsPer9Inn", "0.00"),
        ("BB/9", "walksPer9Inn", "0.00"),
        ("HR/9", "homeRunsPer9", "0.00"),
    ],
];
const RELIEF: [Column; 4] = [("Saves", "saves", "0"), ("Save Opps", "saveOpportunities", "0"), ("Holds", "holds", "0"), ("Blown Saves", "blownSaves", "0")];
const HITTING: [&[Column]; 3] = [
    &[("Games", "gamesPlayed", "0"), ("Batting Avg", "avg", ".000"), ("OBP", "obp", ".000"), ("SLG", "slg", ".000"), ("OPS", "ops", ".000")],
    &[
        ("At Bats", "atBats", "0"),
        ("Hits", "hits", "0"),
        ("Doubles", "doubles", "0"),
        ("Triples", "triples", "0"),
        ("Home Runs", "homeRuns", "0"),
        ("RBI", "rbi", "0"),
        ("Runs", "runs", "0"),
    ],
    &[("Walks", "baseOnBalls", "0"), ("Strikeouts", "strikeOuts", "0"), ("Stolen Bases", "stolenBases", "0"), ("Caught Stealing", "caughtStealing", "0"), ("BABIP", "babip", ""), ("GO/AO", "groundOutsToAirouts", "")],
];

fn facts(stat: &Value, pitching: bool) -> Vec<Fact> {
    let fact = |(title, key, otherwise): &Column| Fact::Label(title, kit::show_or(&stat[*key], otherwise));
    let mut facts = vec![];
    if pitching {
        facts.push(Fact::Label("Games", kit::show_or(&stat["gamesPlayed"], "0")));
        facts.push(Fact::Label("Games Started", kit::show_or(&stat["gamesStarted"], "0")));
        facts.push(Fact::Label("W-L", format!("{}-{}", kit::show_or(&stat["wins"], "0"), kit::show_or(&stat["losses"], "0"))));
    }
    for (index, block) in if pitching { PITCHING } else { HITTING }.iter().enumerate() {
        if index > 0 {
            facts.push(Fact::Line);
        }
        facts.extend(block.iter().map(fact));
    }
    if pitching {
        facts.push(Fact::Line);
        facts.extend(RELIEF.iter().map(fact));
        // Rare events are only worth a line when they happened.
        let rare = [("Complete Games", "completeGames", ""), ("Shutouts", "shutouts", "")];
        facts.extend(rare.iter().filter(|(_, key, _)| stat[*key].as_u64().is_some_and(|n| n > 0)).map(fact));
    }
    facts
}

fn season(view: &mut View, index: usize, player: &Value, split: &Value, pitching: bool) -> Value {
    let (year, stat, id) = (kit::show(&split["season"]), &split["stat"], kit::show(&player["id"]));
    let of = |key: &str, otherwise: &str| kit::show_or(&stat[key], otherwise);
    let team = kit::show(&split["team"]["name"]);
    let short = kit::show_or(&split["team"]["abbreviation"], &team);
    let name = kit::show(&player["fullName"]);
    let (wins, era, innings) = (format!("{}-{}", of("wins", "0"), of("losses", "0")), of("era", "0.00"), of("inningsPitched", "0.0"));
    let (average, runs, batted) = (of("avg", ".000"), of("homeRuns", "0"), of("rbi", "0"));
    let games = of("gamesPlayed", "0");
    let (label, extras, summary) = if pitching {
        let summary = format!("{name} {year} Pitching Stats: {games} G, {wins}, {era} ERA, {innings} IP, {} K", of("strikeOuts", "0"));
        ("Pitching", vec![wins, format!("{era} ERA"), format!("{innings} IP")], summary)
    } else {
        let summary = format!("{name} {year} Hitting Stats: {games} G, {average} AVG, {runs} HR, {batted} RBI, {} OPS", of("ops", ".000"));
        ("Hitting", vec![average, format!("{runs} HR"), format!("{batted} RBI")], summary)
    };
    let actions = vec![
        kit::open(view, "View Season Stats on MLB.com", &format!("https://www.mlb.com/player/{id}/stats/{}", sdk::encode_component(&year))),
        kit::copy(view, "Copy Season Stats", &summary, "Season stats copied"),
        kit::open(view, "View on MLB.com", &format!("https://www.mlb.com/player/{id}")),
    ];
    let row_id = format!("{label}-{index}-{year}");
    let mut row = Row { id: &row_id, title: &year, subtitle: &short, icon: kit::icon("calendar", "blue"), extras, actions }.build();
    let heading = format!("# {year} {label} Season{}", if team.is_empty() { String::new() } else { format!(" – {}", ui::escape_markdown(&team)) });
    kit::aside(&mut row, &heading, facts(stat, pitching));
    row
}

pub fn draw(screen: &Value, view: &mut View) -> (String, Value) {
    let (player, seasons) = (&screen["player"], &screen["seasons"]);
    let (name, id) = (kit::show(&player["fullName"]), kit::show(&player["id"]));
    let actions = vec![
        kit::open(view, "View on MLB.com", &format!("https://www.mlb.com/player/{id}")),
        kit::copy(view, "Copy Player ID", &id, "Player ID copied"),
        kit::refresh(view),
    ];
    let position = kit::text(&player["primaryPosition"], "abbreviation");
    let home = place(player, if player["birthStateProvince"].is_string() { &["birthCity", "birthStateProvince"] } else { &["birthCity", "birthCountry"] });
    let mut row = Row { id: "overview", title: "Overview", subtitle: position, icon: kit::icon("person", "blue"), extras: vec![home], actions }.build();
    let (text, facts) = overview(player, seasons, Local::now().date_naive());
    kit::aside(&mut row, &text, facts);
    let mut rows = vec![row];
    for note in kit::array(&screen["notes"]) {
        let title = note[0].as_str().unwrap_or_default();
        let actions = vec![kit::open(view, "View on MLB.com", &format!("https://www.mlb.com/player/{id}"))];
        let subtitle = note[1].as_str().unwrap_or_default();
        let mut row = Row { id: title, title, subtitle, icon: kit::icon("document", "secondary"), extras: vec![], actions }.build();
        kit::aside(&mut row, note[2].as_str().unwrap_or_default(), vec![]);
        rows.push(row);
    }
    let team = kit::show_or(&player["currentTeam"]["name"], "Retired/Not Active");
    let mut nodes = vec![ui::node("List.Section", json!({"title": "Player Information", "subtitle": team}), rows)];
    // "TWP" is a player who both pitches and hits.
    let groups: &[(&str, &str, bool)] = if matches!(position, "P" | "TWP") { &[("Pitching Stats", "pitching", true), ("Hitting Stats", "hitting", false)] } else { &[("Hitting Stats", "hitting", false)] };
    for (title, key, pitching) in groups {
        let rows: Vec<Value> = kit::array(&seasons[*key]).iter().enumerate().map(|(index, split)| season(view, index, player, split, *pitching)).collect();
        if !rows.is_empty() {
            nodes.push(ui::section(title, rows));
        }
    }
    (name, kit::collection(screen, nodes, json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter seasons..."})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_become_lists() {
        assert_eq!(note("Вышел в финал 🎉...Hit <b>40</b> homers…Done"), "Вышел в финал 🎉\n- Hit **40** homers\n- Done");
        assert!(note(&"я...".repeat(50_000)).len() <= LONGEST_TEXT);
        let found = notes(&json!({"biography": null, "highlight": [{"contentText": "<p>a...b</p>"}, {}], "prospectBio": "x"}));
        assert_eq!(found, [json!(["Highlights", "1", "a\n- b"])]);
    }

    #[test]
    fn hits_are_sorted_and_checked() {
        let answer = json!({"results": [{"hits": [{"playerId": 1, "title": "Old", "lastUpdatedDate": 5}, {"playerId": "x"}, {"playerId": 2, "title": "New", "lastUpdatedDate": 9, "url": "javascript:x"}]}]});
        let found = hits(&answer).unwrap();
        assert_eq!((found.len(), &found[0]["name"], &found[0]["url"]), (2, &json!("New"), &Value::Null));
        assert!(hits(&json!({"results": []})).is_none());
    }

    #[test]
    fn birthdays() {
        let day = |raw: &str| kit::typed_day(raw).unwrap();
        assert!(birthday(day("1994-07-05"), day("2026-07-05")) && !birthday(day("1994-07-05"), day("2026-07-06")));
        let player = json!({"id": 1, "fullName": "A", "birthDate": "1994-07-05"});
        let (_, facts) = overview(&player, &json!({}), day("2026-07-05"));
        assert!(facts.iter().any(|fact| matches!(fact, Fact::Label("Birth Date", text) if text == "July 5, 1994 🎂")));
    }

    #[test]
    fn blocks_without_a_group_are_skipped() {
        let player = json!({"stats": [{"type": {"displayName": "gameTypeStats"}}, {"type": {"displayName": "yearByYear"}, "group": {"displayName": "hitting"}, "splits": [{"season": "2020"}]}]});
        assert_eq!((splits(&player, "yearByYear", "hitting").len(), splits(&player, "yearByYear", "pitching").len()), (1, 0));
    }
}
