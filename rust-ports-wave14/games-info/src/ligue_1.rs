//! Ligue 1: standings, matches and clubs of the two top French leagues.
use crate::shared::{self, Step};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const API: &str = "https://ma-api.ligue1.fr";
const SITE: &str = "https://ligue1.com";
const FIRST_SEASON: i32 = 2023;
/// Competition number and name.
const LEAGUES: [(&str, &str); 2] = [("1", "Ligue 1"), ("4", "Ligue 2")];

/// A season runs from July to May and is named after the year it starts.
fn season_year(today: NaiveDate) -> i32 {
    if today.month() >= 7 { today.year() } else { today.year() - 1 }
}

/// Splits "2026_1" into season and competition; anything unknown becomes the current Ligue 1.
fn chosen(value: &str, today: NaiveDate) -> (i32, &'static str) {
    let current = season_year(today);
    let parsed = value.split_once('_').and_then(|(season, league)| {
        let season = season.parse().ok().filter(|year| (FIRST_SEASON..=current).contains(year))?;
        Some((season, LEAGUES.into_iter().find(|(key, _)| *key == league)?.0))
    });
    parsed.unwrap_or((current, "1"))
}

fn menu(view: &mut ui::View, season: i32, league: &str) -> Value {
    let options: Vec<(String, String)> = (FIRST_SEASON..=season_year(shared::today()))
        .rev()
        .flat_map(|year| LEAGUES.iter().map(move |(key, name)| (format!("{year}_{key}"), format!("{name} {year}/{}", year + 1))))
        .collect();
    // Another season or league starts at its own game week again.
    shared::choice(view, "Season and league", &format!("{season}_{league}"), "season", None, &options)
}

async fn get(path: &str, fresh: bool) -> Result<Arc<Value>, String> {
    shared::get("Ligue 1", &format!("{API}/{path}"), shared::age(fresh)).await
}

async fn standings(season: i32, league: &str, fresh: bool) -> Result<Vec<Value>, String> {
    let data = get(&format!("championship-standings/{league}/general?season={season}"), fresh).await?;
    let mut teams: Vec<Value> =
        data["standings"].as_object().ok_or("Ligue 1 sent an answer this extension does not understand")?.values().cloned().collect();
    teams.sort_by_key(|team| shared::int(&team["rank"]).unwrap_or(i64::MAX));
    Ok(teams)
}

/// Club ids carry the season ("l1_championship_club_2026_13"); only the last number stays.
fn club_number(club: &Value) -> &str {
    ui::text(club, "clubId").rsplit('_').next().unwrap_or_default()
}

fn results(team: &Value) -> Vec<(String, &'static str)> {
    shared::list(&team["seasonResults"])
        .iter()
        .take(10)
        .map(|result| {
            let letter = shared::show(&result["resultLetter"]).to_uppercase();
            let color = match letter.as_str() {
                "W" => "green",
                "L" => "red",
                _ => "secondaryText",
            };
            (letter, color)
        })
        .collect()
}

async fn table(state: &mut Value, season: i32, league: &str, favorite: &str, fresh: bool) -> Result<Value, String> {
    let teams = standings(season, league, fresh).await?;
    let mut view = ui::View::default();
    let dropdown = menu(&mut view, season, league);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = teams.iter().map(|team| team_row(&mut view, team, favorite, &refresh)).collect();
    if rows.is_empty() {
        let text = "There is no table for this season yet.";
        return Ok(shared::notice(state, view, "Standings", text, &[refresh], Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        rows,
    );
    Ok(shared::finish(state, view, "Standings", root))
}

fn team_row(view: &mut ui::View, team: &Value, favorite: &str, refresh: &str) -> Value {
    const KIND: &str = "List.Item.Detail";
    let club = &team["clubIdentity"];
    let (name, value) = (shared::show(&club["name"]), |key: &str| shared::show(&team[key]));
    let trend = match (shared::int(&team["rank"]), shared::int(&team["gameWeekStartingRank"])) {
        (Some(now), Some(before)) if now < before => "↑",
        (Some(now), Some(before)) if now > before => "↓",
        _ => "",
    };
    let mine = !favorite.is_empty() && club_number(team) == favorite;
    let accessories = [if mine { "★".into() } else { String::new() }, trend.into(), format!("{} pts", value("points"))];
    let actions = [
        view.action("Open ligue1.com", "open", SITE),
        view.action("Copy Club Name", "copy", name.as_str()),
        refresh.to_owned(),
    ];
    let title = format!("{}. {name}", value("rank"));
    let row = shared::row(ui::text(team, "clubId"), &title, "", &shared::picture(&club["assets"]["logo"]["small"]), &accessories, &actions);
    let mut facts =
        shared::labels(KIND, &[("Played", value("played")), ("Won", value("wins")), ("Drawn", value("draws")), ("Lost", value("losses"))]);
    facts.push(shared::separator(KIND));
    facts.extend(shared::labels(
        KIND,
        &[("Goals For", value("forGoals")), ("Goals Against", value("againstGoals")), ("Goal Difference", value("goalsDifference"))],
    ));
    facts.push(shared::separator(KIND));
    facts.extend(shared::tags(KIND, "Form", &results(team)));
    shared::keywords(shared::with_detail(row, "", facts), &[shared::show(&club["shortName"]), shared::show(&club["trigram"])])
}

// ---- Matches ----

/// In a league of n clubs every game week has n/2 matches and there are 2(n-1) weeks.
fn weeks(matches: usize) -> i64 {
    (matches as i64 * 4 - 2).max(1)
}

fn match_row(game: &Value, actions: &[String]) -> Value {
    let (home, away) = (&game["home"], &game["away"]);
    let name = |side: &Value| shared::first(&[shared::show(&side["clubIdentity"]["name"]), "TBD".into()]);
    let live = game["isLive"] == true;
    let time = shared::utc(ui::text(game, "date")).filter(|_| game["dateTimeUnknown"] != true);
    let title = time.map_or("TBC".into(), |time| time.with_timezone(&Local).format("%H:%M").to_string());
    let subtitle = if game["period"] == "preMatch" {
        format!("{} - {}", name(home), name(away))
    } else {
        format!("{} {} - {} {}", name(home), shared::show(&home["score"]), shared::show(&away["score"]), name(away))
    };
    let (icon, status) = match (live, ui::text(game, "period")) {
        (true, _) => ("Livestream", format!("Live {}", shared::show(&game["matchTime"]))),
        (_, "fullTime") => ("CheckCircle", "Finished".into()),
        _ => ("Calendar", String::new()),
    };
    let row = shared::row(&shared::id(&game["matchId"]), &title, &subtitle, icon, &[status.trim().to_owned()], actions);
    let words: Vec<String> = [home, away]
        .iter()
        .flat_map(|side| ["shortName", "trigram"].map(|key| shared::show(&side["clubIdentity"][key])))
        .collect();
    shared::keywords(row, &words)
}

async fn matches(state: &mut Value, screen: &Value, season: i32, league: &str, fresh: bool) -> Result<Value, String> {
    let week = match shared::int(&screen["week"]).filter(|week| (1..=60).contains(week)) {
        Some(week) => week,
        None => {
            let near = get(&format!("championship-calendar/{league}/nearest-game-weeks"), fresh).await?;
            let current = &near["nearestGameWeeks"]["currentGameWeek"]["gameWeekNumber"];
            shared::int(current).filter(|week| (1..=60).contains(week)).unwrap_or(1)
        }
    };
    let data = get(&format!("championship-matches/championship/{league}/game-week/{week}?season={season}"), fresh).await?;
    let games = shared::list(&data["matches"]);
    let mut view = ui::View::default();
    let dropdown = menu(&mut view, season, league);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut around = vec![];
    for other in [week - 1, week + 1] {
        // With no matches to count, the week before is the way back.
        if other >= 1 && (other < week || other <= weeks(games.len())) {
            around.push(view.action(&format!("Game Week {other}"), "set", json!({"week": other})));
        }
    }
    around.push(refresh.clone());
    let mut sections: Vec<(NaiveDate, Vec<Value>)> = vec![];
    let mut undated = vec![];
    let mut sorted: Vec<&Value> = games.iter().filter(|game| !shared::id(&game["matchId"]).is_empty()).take(60).collect();
    sorted.sort_by_key(|game| shared::utc(ui::text(game, "date")));
    for game in sorted {
        let mut actions = vec![view.action("Open in Browser", "open", format!("{SITE}/match-sheet/{}", shared::id(&game["matchId"])))];
        actions.extend(around.iter().cloned());
        let row = match_row(game, &actions);
        match shared::utc(ui::text(game, "date")).map(|time| time.with_timezone(&Local).date_naive()) {
            Some(date) => match sections.last_mut() {
                Some((last, rows)) if *last == date => rows.push(row),
                _ => sections.push((date, vec![row])),
            },
            None => undated.push(row),
        }
    }
    let mut children: Vec<Value> =
        sections.into_iter().map(|(date, rows)| ui::section(&shared::day(date, shared::today()), rows)).collect();
    if !undated.is_empty() {
        children.push(ui::section("Date not set", undated));
    }
    let title = format!("Game Week {week} | Fixtures & Results");
    if children.is_empty() {
        return Ok(shared::notice(state, view, &title, "No matches are planned for this game week.", &around, Some(dropdown)));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": around}),
        children,
    );
    Ok(shared::finish(state, view, &title, root))
}

// ---- Clubs ----

async fn clubs(state: &mut Value, season: i32, league: &str, fresh: bool) -> Result<Value, String> {
    let mut teams = standings(season, league, fresh).await?;
    teams.sort_by_key(|team| shared::show(&team["clubIdentity"]["name"]).to_lowercase());
    let mut view = ui::View::default();
    let dropdown = menu(&mut view, season, league);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let cells: Vec<Value> = teams
        .iter()
        .map(|team| {
            let club = &team["clubIdentity"];
            let name = shared::show(&club["name"]);
            let props = json!({
                "id": team["clubId"], "title": name, "content": shared::picture(&club["assets"]["logo"]["medium"]),
                "keywords": [shared::show(&club["shortName"]), shared::show(&club["trigram"])],
                "actionIds": [view.action("Copy Club Name", "copy", name.as_str()), refresh.clone()],
            });
            ui::node("Grid.Item", props, vec![])
        })
        .collect();
    if cells.is_empty() {
        return Ok(shared::notice(state, view, "Clubs", "There are no clubs for this season yet.", &[refresh], Some(dropdown)));
    }
    let root = ui::node(
        "Grid",
        json!({"columns": 5, "inset": "md", "searchBarPlaceholder": "Filter clubs", "searchBarAccessory": dropdown, "actionIds": [refresh]}),
        cells,
    );
    Ok(shared::finish(state, view, "Clubs", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let before = ui::text(&shared::top(state), "season").to_owned();
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": command, "season": "", "week": null})).await? {
        Step::Show(fresh) => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let mut screen = shared::top(state);
    if op == "extension:invoke-action" && ui::text(&screen, "season") != before {
        // Another league or season starts at its own game week.
        screen["week"] = Value::Null;
        state["nav"] = json!([screen]);
    }
    let (season, league) = chosen(ui::text(&screen, "season"), shared::today());
    let favorite = ui::text(&payload["preferences"], "club");
    let shown = match command {
        "result" => matches(state, &screen, season, league, fresh).await,
        "club" => clubs(state, season, league, fresh).await,
        _ => table(state, season, league, favorite, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        // An old season or week that does not load must not be a dead end.
        let mut view = ui::View::default();
        let dropdown = menu(&mut view, season, league);
        let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
        if !screen["week"].is_null() {
            actions.push(view.action("Current Game Week", "set", json!({"week": null})));
        }
        actions.push(view.action("Open in Browser", "open", SITE));
        shared::notice(state, view, "Could not load Ligue 1", &reason, &actions, Some(dropdown))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_season_starts_in_july() {
        assert_eq!((season_year(day("2026-06-30")), season_year(day("2026-07-01"))), (2025, 2026));
        assert_eq!(chosen("2024_4", day("2026-12-24")), (2024, "4"));
        for bad in ["", "2022_1", "2027_1", "2025_9", "x_1", "2025"] {
            assert_eq!(chosen(bad, day("2026-12-24")), (2026, "1"), "{bad}");
        }
    }

    #[test]
    fn the_number_of_weeks_follows_the_number_of_clubs() {
        assert_eq!((weeks(9), weeks(10), weeks(0)), (34, 38, 1));
        assert_eq!(club_number(&json!({"clubId": "l1_championship_club_2026_13"})), "13");
        assert_eq!(club_number(&json!({})), "");
    }

    #[test]
    fn matches_show_scores_only_after_kick_off() {
        let side = |name: &str, score: i64| json!({"score": score, "clubIdentity": {"name": name, "trigram": "ABC"}});
        let mut game = json!({"matchId": "m_1", "date": "2026-12-11T19:45:00.000Z", "period": "preMatch", "home": side("Lens", 0), "away": side("Nice", 0)});
        assert_eq!(match_row(&game, &[])["props"]["subtitle"], "Lens - Nice");
        game["period"] = json!("fullTime");
        game["home"]["score"] = json!(3);
        assert_eq!(match_row(&game, &[])["props"]["subtitle"], "Lens 3 - 0 Nice");
        game["dateTimeUnknown"] = json!(true);
        assert_eq!(match_row(&game, &[])["props"]["title"], "TBC");
        match_row(&json!({}), &[]);
    }
}
