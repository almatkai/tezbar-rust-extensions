//! SportsSync: scores, schedules, standings and news from ESPN.
mod espn;
mod favorite;
mod game;
mod games;
mod news;
mod rows;
mod standings;
mod team;

use crate::{
    shared::{self, change_top, chosen, list, open_settings, remember, top, Step},
    tray::Menu,
};
use chrono::Datelike;
use espn::League;
use rows::Page;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

type Choices = &'static [(&'static str, &'static str)];

const STORE: &str = "settings";
const PERIOD: &str = "selectedPeriod";
const GAME: &str = "selectedGame";

const SOCCER: Choices = &[("ENG.1", "EPL"), ("uefa.champions", "UEFA"), ("ESP.1", "SLL"), ("GER.1", "GER"), ("ITA.1", "ITA")];
const PLAIN: Choices = &[("Articles", "Articles"), ("Injuries", "Injuries"), ("Transactions", "Transactions")];

/// What a command shows first: the kind of screen, the key that remembers its menu, and the menu.
fn command_screen(command: &str) -> Option<(&'static str, &'static str, Choices)> {
    Some(match command {
        "nhl-scores-and-schedule" => ("scores", "", &[("nhl", "NHL")]),
        "nhl-standings" => ("standings", "", &[("nhl", "NHL")]),
        "nhl-tracker" => ("tracker", "nhlTrackerDropdown", PLAIN),
        "basketball-scores-and-schedule" => (
            "scores",
            "basketballScoresDropdown",
            &[("nba", "NBA"), ("wnba", "WNBA"), ("mens-college-basketball", "NCAA M"), ("womens-college-basketball", "NCAA W")],
        ),
        "basketball-standings" => ("standings", "basketballStandingsDropdown", &[("nba", "NBA"), ("wnba", "WNBA")]),
        "basketball-tracker" => (
            "tracker",
            "basketballTrackerDropdown",
            &[
                ("NBA Articles", "NBA Articles"),
                ("NBA Injuries", "NBA Injuries"),
                ("NBA Transactions", "NBA Transactions"),
                ("WNBA Articles", "WNBA Articles"),
                ("WNBA Injuries", "WNBA Injuries"),
                ("WNBA Transactions", "WNBA Transactions"),
                ("NCAA M Articles", "NCAA M Articles"),
                ("NCAA W Articles", "NCAA W Articles"),
            ],
        ),
        "football-scores-and-schedule" => ("scores", "footballScoresDropdown", &[("nfl", "NFL"), ("college-football", "NCAA")]),
        "football-standings" => ("standings", "", &[("nfl", "NFL")]),
        "football-tracker" => (
            "tracker",
            "footballTrackerDropdown",
            &[("NFL Articles", "NFL Articles"), ("NFL Injuries", "NFL Injuries"), ("NFL Transactions", "NFL Transactions"), ("NCAA Articles", "NCAA Articles")],
        ),
        "mlb-scores-and-schedule" => ("scores", "", &[("mlb", "MLB")]),
        "mlb-standings" => ("standings", "", &[("mlb", "MLB")]),
        "mlb-tracker" => ("tracker", "mlbTrackerDropdown", PLAIN),
        "soccer-scores-and-schedule" => ("scores", "soccerScoresDropdown", SOCCER),
        "soccer-standings" => ("standings", "soccerStandingsDropdown", SOCCER),
        "soccer-news" => ("tracker", "", &[("EPL Articles", "EPL Articles")]),
        "f1-results-and-schedule" => ("scores", "", &[("f1", "F1")]),
        "f1-standings" => ("standings", "", &[("f1", "F1")]),
        "f1-news" => ("tracker", "", &[("F1 Articles", "F1 Articles")]),
        "favorite-team-dashboard" => ("dashboard", "favoriteTeamDropdown", &[]),
        _ => return None,
    })
}

/// The league of a tracker choice such as "NCAA W Articles", and what to list.
fn tracked(command: &str, choice: &str) -> (&'static str, String) {
    let (name, part) = choice.rsplit_once(' ').unwrap_or(("", choice));
    let league = match name {
        "NBA" => "nba",
        "WNBA" => "wnba",
        "NCAA M" => "mens-college-basketball",
        "NCAA W" => "womens-college-basketball",
        "NFL" => "nfl",
        "NCAA" => "college-football",
        "EPL" => "ENG.1",
        "F1" => "f1",
        _ if command.starts_with("mlb") => "mlb",
        _ => "nhl",
    };
    (league, part.to_owned())
}

fn title(command: &str) -> &'static str {
    match command.split('-').next().unwrap_or_default() {
        "nhl" => "NHL",
        "basketball" => "Basketball",
        "football" => "Football",
        "mlb" => "MLB",
        "soccer" => "Soccer",
        _ => "F1",
    }
}

async fn scores(command: &str, league: League, fresh: bool) -> Result<Page, String> {
    let year = chrono::Local::now().year().to_string();
    let games = league.scoreboard(if league.races() { &year } else { "" }, fresh).await?;
    let (name, hint, nothing) = if league.races() {
        ("Results and Schedule", "Search for a race or circuit", "ESPN lists no races this year.")
    } else {
        ("Scores and Schedule", "Search for a game or team", "ESPN lists no games at the moment.")
    };
    let sections = games::sections(list(&games).iter(), league, games::Kind::Scores, false);
    Ok(Page { title: format!("{} {name}", title(command)), hint, nothing, sections })
}

async fn tables(command: &str, league: League, fresh: bool) -> Result<Page, String> {
    Ok(Page {
        title: format!("{} Standings", title(command)),
        hint: if league.races() { "Search for a driver or team" } else { "Search for a team" },
        nothing: "ESPN has no standings at the moment.",
        sections: standings::sections(&*league.standings(false, fresh).await?, league),
    })
}

async fn tracker(command: &str, choice: &str, fresh: bool) -> Result<Page, String> {
    let (league, part) = tracked(command, choice);
    let league = espn::league(league).ok_or("Unknown league")?;
    let (hint, nothing, sections) = match part.as_str() {
        "Injuries" => ("Search for a player, or team", "ESPN lists no injuries.", news::injuries(&*league.injuries(fresh).await?, league)),
        "Transactions" => ("Search for a player, or team", "ESPN lists no transactions.", news::transactions(&*league.transactions(75, fresh).await?, league)),
        _ => ("Search for an article", "ESPN has no articles at the moment.", news::articles(&*league.articles(50, fresh).await?, league)),
    };
    let name = if command.ends_with("news") { "News" } else { "Tracker" };
    Ok(Page { title: format!("{} {name}", title(command)), hint, nothing, sections })
}

/// The screens behind the first one; each knows its league and an id.
async fn inner(ctx: &ExtensionContext, screen: &Value, state: &mut Value, fresh: bool) -> Result<Value, String> {
    let (kind, id) = (text(screen, "view"), text(screen, "id"));
    let mut view = ui::View::default();
    let league = espn::league(text(screen, "league")).ok_or("Unknown league")?;
    let page = match kind {
        "team" => {
            let team = league.team(id, fresh).await?;
            if team["found"] != true {
                return Err("ESPN has no details about this team.".into());
            }
            let root = team::page(&team, &mut view, league, id);
            return Ok(shared::finish(state, view, text(&team, "name"), root));
        }
        "article" => {
            let article = espn::article(id, fresh).await?;
            if article["found"] != true {
                return Err("ESPN no longer has this article.".into());
            }
            let root = news::page(&article, &mut view, text(screen, "link"));
            return Ok(shared::finish(state, view, "Article", root));
        }
        "box" => {
            let game = league.game(id, fresh).await?;
            let root = game::box_score(&game, &mut view, league, id);
            return Ok(shared::finish(state, view, "Box Score", root));
        }
        "plays" => {
            let game = league.game(id, fresh).await?;
            let periods = game::periods(&game, league);
            let wanted = match screen["period"].as_str() {
                Some(period) => period.to_owned(),
                None => text(&sdk::read_store(ctx, STORE).await.unwrap_or_default(), PERIOD).to_owned(),
            };
            // The remembered period may belong to another sport or not have begun yet.
            let period = periods.iter().find(|period| **period == wanted).or(periods.first()).cloned().unwrap_or_default();
            let choices: Vec<(&str, &str)> = periods.iter().map(|period| (period.as_str(), period.as_str())).collect();
            let menu = (!choices.is_empty()).then(|| shared::menu(&mut view, "Period", &period, "period", Value::Null, &choices));
            return Ok(rows::draw(state, view, game::play_by_play(&game, league, &period), menu));
        }
        "roster" => Page {
            title: "Roster".into(),
            hint: "Search for a player or coach",
            nothing: "ESPN has no roster of this team.",
            sections: team::roster(&*league.roster(id, fresh).await?, league),
        },
        _ => Page {
            title: "Schedule".into(),
            hint: "Search for a game or team",
            nothing: "ESPN lists no games of this team.",
            sections: games::sections(list(&*league.schedule(id, fresh).await?).iter(), league, games::Kind::Team, false),
        },
    };
    Ok(rows::draw(state, view, page, None))
}

fn setup(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    shared::notice(state, view, "Check Your Favorites", reason, &actions, None)
}

async fn draw(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = top(state);
    let Some((kind, _, choices)) = command_screen(command) else { return Err("Unknown command".into()) };
    if text(&screen, "view") != "root" {
        return Ok(match inner(ctx, &screen, state, fresh).await {
            Ok(reply) => reply,
            Err(reason) => shared::failed(state, ui::View::default(), "Could Not Load This Page", &reason, None),
        });
    }
    let choice = text(&screen, "choice").to_owned();
    let (mut choices, mut favorite) = (choices.to_vec(), None);
    if kind == "dashboard" {
        let league = match favorite::league(&payload["preferences"]) {
            Ok(league) if league.races() => return Ok(setup(state, "There is no dashboard for F1 teams. Choose another sport and league in the settings.")),
            Ok(league) => league,
            Err(reason) => return Ok(setup(state, &reason)),
        };
        choices = favorite::parts(league);
        favorite = Some(league);
    }
    // A remembered choice that is no longer offered falls back to the first one.
    let choice = choices.iter().map(|(value, _)| *value).find(|value| *value == choice).or(choices.first().map(|(value, _)| *value)).unwrap_or_default();
    let mut view = ui::View::default();
    let menu = (choices.len() > 1).then(|| shared::menu(&mut view, "Sort by", choice, "choose", Value::Null, &choices));
    let league = || espn::league(choice).ok_or("Unknown league");
    let page = match (kind, favorite) {
        ("scores", _) => scores(command, league()?, fresh).await,
        ("standings", _) => tables(command, league()?, fresh).await,
        (_, Some(favorite)) => favorite::page(favorite, &favorite::team(payload), choice, fresh).await,
        _ => tracker(command, choice, fresh).await,
    };
    Ok(match page {
        Ok(page) => rows::draw(state, view, page, menu),
        Err(reason) if favorite.is_some() => {
            let actions = [view.action("Refresh", "refresh", Value::Null), view.action("Open Settings", "settings", Value::Null)];
            let reason = format!("{reason}\nCheck that the team in the settings plays in your favorite league.");
            shared::notice(state, view, "Could Not Load Your Team", &reason, &actions, menu)
        }
        Err(reason) => shared::failed(state, view, "Could Not Load This Page", &reason, menu),
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = command_screen(command).map(|(_, key, _)| key).unwrap_or_default();
    let mut root = json!({"view": "root", "choice": "", "q": "", "pages": 1});
    if op == "extension:run-command" && !key.is_empty() {
        root["choice"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()[key].clone();
    }
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, _) => {
            let choice = chosen(payload).unwrap_or_default();
            let (screen_key, store_key) = if verb == "period" { ("period", PERIOD) } else { ("choice", key) };
            if !choice.is_empty() {
                change_top(state, &json!({screen_key: choice, "pages": 1}));
                if !store_key.is_empty() {
                    remember(ctx, STORE, store_key, json!(choice)).await?;
                }
            }
            false
        }
    };
    draw(ctx, command, payload, state, fresh).await
}

// ---- Menu bar ----

pub async fn menu(ctx: &ExtensionContext, preferences: &Value) -> Menu {
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    favorite::menu(preferences, text(&saved, GAME)).await
}

/// A click in the menu, other than removing it.
pub async fn clicked(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    match text(data, "verb") {
        "choose" => remember(ctx, STORE, GAME, data["id"].clone()).await?,
        "clear" => remember(ctx, STORE, GAME, Value::Null).await?,
        "settings" => return open_settings(ctx).await,
        _ => {}
    }
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_choice_leads_to_a_league() {
        for command in ["nhl-scores-and-schedule", "basketball-scores-and-schedule", "basketball-standings", "football-scores-and-schedule", "soccer-standings", "f1-standings"] {
            let (_, _, choices) = command_screen(command).unwrap();
            assert!(choices.iter().all(|(id, _)| espn::league(id).is_some()), "{command}");
        }
        assert!(command_screen("x").is_none());
    }

    #[test]
    fn a_tracker_choice_names_league_and_part() {
        let told = |command: &str, choice: &str| {
            let (league, part) = tracked(command, choice);
            format!("{league} {part}")
        };
        assert_eq!(told("basketball-tracker", "WNBA Injuries"), "wnba Injuries");
        assert_eq!(told("basketball-tracker", "NCAA W Articles"), "womens-college-basketball Articles");
        assert_eq!(told("football-tracker", "NCAA Articles"), "college-football Articles");
        assert_eq!([told("mlb-tracker", "Transactions"), told("nhl-tracker", "Injuries")], ["mlb Transactions", "nhl Injuries"]);
        assert_eq!([told("soccer-news", "EPL Articles"), told("f1-news", "F1 Articles")], ["ENG.1 Articles", "f1 Articles"]);
    }
}
