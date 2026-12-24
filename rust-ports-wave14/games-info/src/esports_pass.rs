//! Esports Pass: matches, results and tournaments across several games.
use crate::shared::{self, Step};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const API: &str = "https://lobby.maisesports.com.br/featured";
const SITE: &str = "https://esportspass.co";
const GAMES: [(&str, &str); 4] =
    [("", "All games"), ("league-of-legends", "League of Legends"), ("valorant", "VALORANT"), ("cs-go", "Counter-Strike")];

async fn load(what: &str, game: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = shared::address(&format!("{API}/{what}"), &[("videogame", game)]);
    let data = shared::get("Esports Pass", &url, shared::age(fresh)).await?;
    match (data.is_array(), data["error"].as_str()) {
        (true, _) => Ok(data),
        (_, Some(reason)) => Err(format!("Esports Pass reports a problem: {}", ui::clean_line(reason, 200))),
        _ => Err("Esports Pass sent an answer this extension does not understand".into()),
    }
}

fn team(side: &Value) -> String {
    shared::first(&[shared::show(&side["name"]), "TBD".into()])
}

fn tournament(item: &Value) -> String {
    format!("{} {}", shared::show(&item["league"]["name"]), shared::show(&item["serie"]["full_name"])).trim().to_owned()
}

fn row(view: &mut ui::View, item: &Value, start: DateTime<Utc>, results: bool, refresh: &str) -> Option<Value> {
    let slug = shared::id(&item["slug"]);
    if slug.is_empty() {
        return None;
    }
    let names = format!("{} vs {}", team(&item["teamA"]), team(&item["teamB"]));
    let (title, subtitle) = if results {
        let score = |key: &str| shared::first(&[shared::show(&item[key]), "?".into()]);
        (names, format!("({}-{})", score("teamAscore"), score("teamBscore")))
    } else if item["status"] == "running" {
        ("Live now".into(), names)
    } else {
        (start.with_timezone(&Local).format("%H:%M").to_string(), names)
    };
    let actions = [view.action("Open in Browser", "open", format!("{SITE}/matches/{slug}")), refresh.to_owned()];
    let words = [shared::show(&item["teamA"]["acronym"]), shared::show(&item["teamB"]["acronym"]), shared::show(&item["videoGame"]["name"])];
    let row = shared::row(&slug, &title, &subtitle, &shared::picture(&item["league"]["image_url"]), &[tournament(item)], &actions);
    Some(shared::keywords(row, &words))
}

/// A day with the matches that start on it.
type Day<'a> = (NaiveDate, Vec<(DateTime<Utc>, &'a Value)>);

/// Matches by local day: soonest first, or latest first for results.
fn by_day(data: &Value, results: bool) -> Vec<Day<'_>> {
    let mut all: Vec<_> = shared::list(data)
        .iter()
        .take(300)
        .filter_map(|item| Some((shared::utc(ui::text(item, "scheduled_at"))?, item)))
        .collect();
    all.sort_by_key(|(start, _)| *start);
    if results {
        all.reverse();
    }
    let mut days: Vec<Day> = vec![];
    for (start, item) in all {
        let date = start.with_timezone(&Local).date_naive();
        match days.last_mut() {
            Some((last, items)) if *last == date => items.push((start, item)),
            _ => days.push((date, vec![(start, item)])),
        }
    }
    days
}

async fn show(state: &mut Value, command: &str, game: &str, fresh: bool) -> Result<Value, String> {
    let (path, title, nothing) = match command {
        "results" => ("results", "Esports Results", "There are no recent results for this game."),
        "tournaments" => ("series", "Esports Tournaments", "No tournaments are announced for this game right now."),
        _ => ("matches", "Esports Matches", "No matches are announced for this game right now."),
    };
    let data = load(path, game, fresh).await?;
    let mut view = ui::View::default();
    let save = format!("{command}-game");
    let dropdown = shared::choice(&mut view, "Filter by game", game, "game", Some(&save), &shared::pairs(&GAMES));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let sections: Vec<Value> = if command == "tournaments" {
        let rows: Vec<Value> = shared::list(&data)
            .iter()
            .take(200)
            .filter_map(|item| {
                let slug = shared::id(&item["slug"]);
                if slug.is_empty() {
                    return None;
                }
                let name = format!("{} {}", shared::show(&item["league"]["name"]), shared::show(&item["full_name"]));
                let actions = [view.action("Open in Browser", "open", format!("{SITE}/leagues/{slug}")), refresh.clone()];
                let icon = shared::picture(&item["league"]["image_url"]);
                Some(shared::row(&slug, name.trim(), "", &icon, &[shared::show(&item["videoGame"]["name"])], &actions))
            })
            .collect();
        let heading = shared::count(rows.len(), "tournament");
        if rows.is_empty() { vec![] } else { vec![ui::section(&heading, rows)] }
    } else {
        let results = command == "results";
        by_day(&data, results)
            .into_iter()
            .map(|(date, items)| {
                let rows: Vec<Value> =
                    items.into_iter().filter_map(|(start, item)| row(&mut view, item, start, results, &refresh)).collect();
                ui::section(&shared::day(date, shared::today()), rows)
            })
            .filter(|section| !shared::list(&section["children"]).is_empty())
            .collect()
    };
    if sections.is_empty() {
        let website = view.action("Open Esports Pass", "open", SITE);
        return Ok(shared::notice(state, view, "Nothing here", nothing, &[refresh, website], Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter by team or tournament", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        sections,
    );
    Ok(shared::finish(state, view, title, root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut root = json!({"v": command, "game": ""});
    if op == "extension:run-command" {
        root["game"] = json!(shared::remembered(ctx, &format!("{command}-game")).await);
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    let game = GAMES.into_iter().find(|(key, _)| *key == ui::text(&screen, "game")).unwrap_or(GAMES[0]).0;
    let shown = show(state, command, game, fresh).await;
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, "Could not load Esports Pass", &reason, SITE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_are_grouped_by_day_in_reading_order() {
        let data = json!([
            {"slug": "b", "scheduled_at": "2026-01-03T12:00:00Z"}, {"slug": "a", "scheduled_at": "2026-01-01T12:00:00Z"},
            {"slug": "c", "scheduled_at": "2026-01-03T12:30:00Z"}, {"slug": "d", "scheduled_at": null},
        ]);
        let order = |results| -> Vec<Vec<&str>> {
            by_day(&data, results).iter().map(|(_, items)| items.iter().map(|(_, item)| ui::text(item, "slug")).collect()).collect()
        };
        assert_eq!(order(false), [vec!["a"], vec!["b", "c"]]);
        assert_eq!(order(true), [vec!["c", "b"], vec!["a"]]);
    }

    #[test]
    fn unknown_teams_and_scores_are_readable() {
        let mut view = ui::View::default();
        let item = json!({"slug": "x", "teamA": {"name": "Команда"}, "teamB": null, "teamAscore": 2});
        let row = row(&mut view, &item, Utc::now(), true, "r").unwrap();
        assert_eq!((&row["props"]["title"], &row["props"]["subtitle"]), (&json!("Команда vs TBD"), &json!("(2-?)")));
        assert!(super::row(&mut view, &json!({"slug": "../x"}), Utc::now(), true, "r").is_none());
    }
}
