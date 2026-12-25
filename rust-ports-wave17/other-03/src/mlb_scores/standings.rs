//! The standings of both leagues by division.
use super::{get, API, SERVICE};
use crate::kit::{self, Fault, Row, View};
use chrono::{Datelike, Local};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const LEAGUES: [(&str, u64); 2] = [("AL", 103), ("NL", 104)];

/// "White Sox" is "whitesox" in the addresses of mlb.com.
fn slug(team: &Value) -> String {
    let name = ["clubName", "teamName", "name"].into_iter().map(|key| kit::text(team, key)).find(|name| !name.is_empty()).unwrap_or_default();
    name.to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect()
}

fn find(list: &Value, id: &Value) -> Value {
    kit::array(list).iter().find(|entry| entry["id"] == *id).cloned().unwrap_or_default()
}

/// The divisions in the order of the page, each with its teams.
fn sections(records: &[Value], divisions: &Value, teams: &Value, first: &str) -> Vec<Value> {
    let mut sections = vec![];
    for record in records {
        let league = LEAGUES.iter().find(|(_, id)| record["league"]["id"].as_u64() == Some(*id));
        let Some((league, _)) = league else { continue };
        let name = kit::show_or(&find(divisions, &record["division"]["id"])["nameShort"], "Division");
        let place = ["east", "central", "west"].iter().position(|part| name.to_lowercase().contains(part)).unwrap_or(99);
        let mut rows: Vec<Value> = kit::array(&record["teamRecords"]).to_vec();
        rows.sort_by_key(|row| kit::show(&row["divisionRank"]).parse::<u32>().unwrap_or(u32::MAX));
        for row in &mut rows {
            if let Some(row) = row.as_object_mut() {
                let slug = slug(&find(teams, &row.get("team").cloned().unwrap_or_default()["id"]));
                row.insert("slug".into(), json!(slug));
            }
        }
        // Without names of divisions the league still tells the sections apart.
        let name = if name == "Division" { format!("{league} Division") } else { name };
        sections.push((*league != first, place, json!({"name": name, "teams": rows})));
    }
    sections.sort_by_key(|(other, place, _)| (*other, *place));
    sections.into_iter().map(|(_, _, section)| section).collect()
}

pub async fn load(screen: &mut Value) -> Result<(), Fault> {
    let season = Local::now().year();
    let table = format!("{API}/v1/standings?leagueId=103,104&season={season}&standingsTypes=regularSeason");
    let (divisions, teams) = (format!("{API}/v1/divisions"), format!("{API}/v1/teams?sportId=1&activeStatus=yes"));
    let (table, divisions, teams) = tokio::join!(get(&table), get(&divisions), get(&teams));
    let table = table?;
    let records = table["records"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
    // Names of divisions and addresses of teams are extras; the table is useful without them.
    let (divisions, teams) = (divisions.unwrap_or_default(), teams.unwrap_or_default());
    screen["sections"] = Value::Array(sections(records, &divisions["divisions"], &teams["teams"], kit::text(screen, "first")));
    screen["season"] = json!(season);
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> (String, Value) {
    let season = kit::show(&screen["season"]);
    let mut nodes = vec![];
    for section in kit::array(&screen["sections"]) {
        let mut rows = vec![];
        for team in kit::array(&section["teams"]) {
            let (id, name, slug) = (kit::show(&team["team"]["id"]), kit::show(&team["team"]["name"]), kit::text(team, "slug"));
            let page = if slug.is_empty() { format!("team/{id}") } else { slug.to_owned() };
            let actions = vec![
                kit::open(view, "Open Team on MLB", &format!("https://www.mlb.com/{page}")),
                kit::copy(view, "Copy Team Name", &name, "Team name copied"),
                kit::refresh(view),
            ];
            let back = kit::show(&team["divisionGamesBack"]);
            let back = if matches!(back.as_str(), "" | "-") { "–".into() } else { format!("{back} GB") };
            let extras = vec![
                format!("W {}", kit::show_or(&team["wins"], "0")),
                format!("L {}", kit::show_or(&team["losses"], "0")),
                kit::show_or(&team["winningPercentage"], "0.000"),
                back,
            ];
            let icon = json!(format!("https://www.mlbstatic.com/team-logos/{id}.svg"));
            rows.push(Row { id: &id, title: &name, subtitle: "", icon, extras, actions }.build());
        }
        nodes.push(ui::section(kit::text(section, "name"), rows));
    }
    if nodes.is_empty() {
        let refresh = kit::refresh(view);
        nodes.push(kit::nothing(screen, "No Standings Yet", &format!("MLB has no standings for the {season} season yet."), &[refresh]));
    }
    ("MLB Standings".into(), kit::collection(screen, nodes, json!({"searchBarPlaceholder": format!("Season {season} MLB Standings")})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divisions_are_ordered() {
        let record = |league: u64, division: u64| json!({"league": {"id": league}, "division": {"id": division}, "teamRecords": [{"team": {"id": 2, "name": "B"}, "divisionRank": "10"}, {"team": {"id": 1, "name": "A"}, "divisionRank": "2"}, null]});
        let records = [record(103, 1), record(103, 2), record(104, 3), record(5, 4)];
        let divisions = json!([{"id": 1, "nameShort": "AL West"}, {"id": 2, "nameShort": "AL East"}, {"id": 3, "nameShort": "NL Central"}]);
        let teams = json!([{"id": 1, "clubName": "White Sox"}, {"id": 2, "teamName": "D-backs é"}]);
        let found = sections(&records, &divisions, &teams, "NL");
        let names: Vec<&str> = found.iter().map(|section| kit::text(section, "name")).collect();
        assert_eq!(names, ["NL Central", "AL East", "AL West"]);
        assert_eq!((&found[0]["teams"][0]["slug"], &found[0]["teams"][1]["slug"]), (&json!("whitesox"), &json!("dbacks")));
        let plain = sections(&records, &Value::Null, &Value::Null, "AL");
        assert_eq!((plain.len(), kit::text(&plain[0], "name")), (3, "AL Division"));
    }
}
