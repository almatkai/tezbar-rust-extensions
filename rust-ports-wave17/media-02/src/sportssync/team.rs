//! A team: its record and next game, and its roster.
use super::{
    espn::{first_href, first_picture, League},
    rows::{link_or, open, Row, Section},
};
use crate::shared::{detail, label, list, show, tags};
use serde_json::{json, Value};
use tezbar_port_kit::ui::{self, escape_markdown, text};

pub fn read(answer: &Value) -> Value {
    let team = &answer["team"];
    let (records, venue) = (list(&team["record"]["items"]), &team["franchise"]["venue"]);
    let record = |kind: &str| records.iter().find(|record| record["type"] == kind).map(|record| show(&record["summary"]));
    let place: Vec<String> = ["city", "state", "country"].iter().map(|part| show(&venue["address"][part])).filter(|part| !part.is_empty()).collect();
    json!({
        "found": team.is_object(),
        "name": show(&team["displayName"]),
        // Headlines use either of them.
        "calls": [show(&team["name"]), show(&team["nickname"])],
        "logo": first_picture(&team["logos"]),
        "records": {"Overall Record": record("total"), "Home Record": record("home"), "Away Record": record("road")},
        "standing": show(&team["standingSummary"]),
        "next": list(&team["nextEvent"]).first().map(|event| show(&event["shortName"]).replace(" @ ", " vs ")),
        "venue": show(&venue["fullName"]),
        "address": place.join(", "),
        "picture": first_picture(&venue["images"]),
    })
}

/// The page about one team.
pub fn page(team: &Value, view: &mut ui::View, league: League, id: &str) -> Value {
    let name = text(team, "name");
    let screen = |view: &str| json!({"view": view, "league": league.id, "id": id, "q": "", "pages": 1});
    let actions = [
        view.action(&format!("View {name} Roster"), "push", screen("roster")),
        view.action(&format!("View {name} Schedule"), "push", screen("schedule")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let image = [text(team, "picture"), text(team, "logo")].into_iter().find(|image| !image.is_empty());
    let mut markdown = format!("# {}", escape_markdown(name));
    if let Some(image) = image {
        markdown.push_str(&format!("\n\n![]({image})"));
    }
    let mut metadata: Vec<Value> = vec![];
    for title in ["Overall Record", "Home Record", "Away Record"] {
        let record = text(&team["records"], title);
        if !record.is_empty() {
            metadata.extend(tags(title, &[record.to_owned()]));
        }
    }
    metadata.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
    for (title, key) in [("Standings Summary", "standing"), ("Next Event", "next"), ("Venue", "venue"), ("Address", "address")] {
        let value = text(team, key);
        metadata.push(label(title, if value.is_empty() { "Unknown" } else { value }));
    }
    detail(&markdown, metadata, &actions)
}

pub fn read_roster(answer: &Value) -> Value {
    // Some leagues group the players by position.
    let players = list(&answer["athletes"]).iter().flat_map(|entry| match entry["items"].as_array() {
        Some(group) => group.as_slice(),
        None => std::slice::from_ref(entry),
    });
    let read = |player: &Value| {
        json!({
            "name": show(&player["displayName"]),
            "position": show(&player["position"]["displayName"]),
            "jersey": show(&player["jersey"]),
            "height": show(&player["displayHeight"]).replace(' ', ""),
            "weight": show(&player["displayWeight"]),
            "injury": list(&player["injuries"]).first().map(|injury| show(&injury["status"])),
            "picture": crate::shared::picture(text(&player["headshot"], "href")),
            "link": first_href(&player["links"]),
        })
    };
    let coach = list(&answer["coach"]).first().map(|coach| {
        json!({"name": format!("{} {}", show(&coach["firstName"]), show(&coach["lastName"])).trim(), "years": show(&coach["experience"])})
    });
    json!({"players": players.take(400).map(read).collect::<Vec<_>>(), "coach": coach})
}

pub fn roster(roster: &Value, league: League) -> Vec<Section> {
    let or = |raw: &str, otherwise: &str| if raw.is_empty() { otherwise.to_owned() } else { raw.to_owned() };
    let page = league.page();
    let row = |player: &Value| {
        let (name, jersey, injury) = (or(text(player, "name"), "Unknown"), text(player, "jersey"), text(player, "injury"));
        Row {
            subtitle: or(text(player, "position"), "Unknown Position"),
            icon: or(text(player, "picture"), "👤"),
            marks: vec![
                if jersey.is_empty() { String::new() } else { format!("#{jersey}") },
                text(player, "height").to_owned(),
                text(player, "weight").to_owned(),
                if injury.is_empty() { "💚 Healthy".into() } else { format!("🩹 {}", injury.replace('-', " ")) },
            ],
            actions: vec![open(&format!("View {name}'s Profile on ESPN"), link_or(text(player, "link"), &page))],
            title: name,
        }
    };
    let mut sections = vec![Section { title: "Athletes".into(), one: "", rows: list(&roster["players"]).iter().map(row).collect() }];
    let coach = &roster["coach"];
    if !text(coach, "name").is_empty() {
        let years = text(coach, "years");
        let marks = if years.is_empty() { vec![] } else { vec![format!("{years} years of experience")] };
        let row = Row { title: text(coach, "name").to_owned(), icon: "👤".into(), marks, ..Row::default() };
        sections.push(Section { title: "Head Coach".into(), one: "", rows: vec![row] });
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sportssync::espn::league;

    #[test]
    fn a_team_page_shows_what_is_known() {
        let team = read(&json!({"team": {
            "displayName": "Atlanta Hawks", "name": "Hawks", "standingSummary": "4th in East",
            "record": {"items": [{"type": "total", "summary": "18-11"}, {"type": "road", "summary": "8-6"}]},
            "nextEvent": [{"shortName": "CHA @ ATL"}],
            "franchise": {"venue": {"fullName": "State Farm Arena", "address": {"city": "Atlanta", "state": "GA"}}},
        }}));
        let page = page(&team, &mut ui::View::default(), league("nba").unwrap(), "1");
        let texts = page["metadata"].to_string();
        for expected in ["18-11", "Away Record", "4th in East", "CHA vs ATL", "Atlanta, GA"] {
            assert!(texts.contains(expected), "{expected}: {texts}");
        }
        assert!(!texts.contains("Home Record"));
        assert_eq!(page["props"]["markdown"], "# Atlanta Hawks");
        assert_eq!(read(&json!({}))["found"], false);
    }

    #[test]
    fn both_kinds_of_roster_are_read() {
        let player = json!({"displayName": "Иван", "jersey": "8", "displayHeight": "6' 5\"", "displayWeight": "205 lbs", "injuries": [{"status": "Day-To-Day"}]});
        let flat = read_roster(&json!({"athletes": [player, {}], "coach": [{"firstName": "Quin", "lastName": "Snyder", "experience": 12}]}));
        let grouped = read_roster(&json!({"athletes": [{"position": "Centers", "items": [player]}, {"items": []}]}));
        let nba = league("nba").unwrap();
        let (flat, grouped) = (roster(&flat, nba), roster(&grouped, nba));
        assert_eq!(flat[0].rows[0].marks, ["#8", "6'5\"", "205 lbs", "🩹 Day To Day"]);
        assert_eq!((flat[0].rows[1].title.as_str(), flat[0].rows[1].marks[3].as_str()), ("Unknown", "💚 Healthy"));
        assert_eq!((flat[1].rows[0].title.as_str(), flat[1].rows[0].marks[0].as_str()), ("Quin Snyder", "12 years of experience"));
        assert_eq!((grouped.len(), grouped[0].rows.len()), (1, 1));
    }
}
