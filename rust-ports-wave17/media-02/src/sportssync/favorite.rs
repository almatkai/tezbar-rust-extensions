//! The favourite team's dashboard and the favourite league in the menu bar.
use super::{
    espn::{self, day, League},
    games::{self, Kind},
    news, standings,
    rows::{grouped, Page, Row, Section},
};
use crate::{
    shared::{list, preference},
    tray::{Entry, Menu},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_port_kit::ui::{clean_line, text};

pub const SCHEDULED: &str = "Scheduled Games";
pub const COMPLETED: &str = "Completed Games";
pub const TRACKER: &str = "Tracker";

/// The league from the settings, or what is wrong with them.
pub fn league(preferences: &Value) -> Result<League, String> {
    let league = espn::league(text(preferences, "league").trim()).ok_or("Choose your favorite league in the settings.")?;
    if league.sport != text(preferences, "sport").trim() {
        return Err("Your favorite league does not belong to your favorite sport. Choose a matching pair in the settings.".into());
    }
    Ok(league)
}

/// What the dashboard offers for a league.
pub fn parts(league: League) -> Vec<(&'static str, &'static str)> {
    let mut parts = vec![];
    if league.id != "wnba" {
        parts.push((SCHEDULED, SCHEDULED));
    }
    parts.push((COMPLETED, COMPLETED));
    if league.sport != "soccer" {
        parts.push((TRACKER, TRACKER));
    }
    parts
}

pub fn team(payload: &Value) -> String {
    preference(payload, "team")
}

fn games(all: &Value, league: League, completed: bool) -> Vec<Section> {
    // A postponed game is neither ahead nor played; like the scoreboard, ESPN lists it as not completed.
    let fits = |game: &&Value| (game["completed"] == true) == completed;
    games::sections(list(all).iter().filter(fits), league, Kind::Favorite, completed)
}

/// Rows of one part of the tracker, or one row that says why there are none.
fn part(title: &str, loaded: Result<Arc<Value>, String>, rows: impl FnOnce(&Value) -> Vec<Row>) -> Vec<Section> {
    let rows = match loaded {
        Ok(data) => rows(&data),
        Err(reason) => vec![Row { title: "This part could not be loaded".into(), subtitle: reason, icon: "⚠️".into(), ..Row::default() }],
    };
    if rows.is_empty() { vec![] } else { vec![Section { title: title.into(), one: "", rows }] }
}

/// Puts the day in front of the kind of the rows: "Dec 25, 2026 · 2 Articles".
fn by_day(loaded: Result<Arc<Value>, String>, one: &'static str, rows: impl Fn(&Value) -> Option<Row>) -> Vec<Section> {
    match loaded {
        Ok(data) => grouped(list(&data).iter().filter_map(|entry| Some((day(text(entry, "date")), rows(entry)?))), one),
        failed => part(&format!("{one}s"), failed, |_| vec![]),
    }
}

async fn tracker(league: League, id: &str, fresh: bool) -> Result<Vec<Section>, String> {
    let (about, tables, injuries, articles, transactions) = tokio::join!(
        league.team(id, fresh),
        league.standings(true, fresh),
        league.injuries(fresh),
        league.articles(200, fresh),
        league.transactions(200, fresh),
    );
    // The team itself decides which articles fit; without it the settings or the connection are wrong.
    let about = about?;
    let calls: Vec<&str> = list(&about["calls"]).iter().filter_map(Value::as_str).filter(|name| !name.is_empty()).collect();
    let mut sections = part("Team Standings", tables, |tables| standings::of_team(tables, league, id));
    sections.extend(part("Injury Status", injuries, |all| {
        let own = list(all).iter().filter(|injury| injury["team"]["id"] == id && !text(injury, "back").is_empty());
        own.map(|injury| news::injury_row(injury, league, false)).collect()
    }));
    sections.extend(by_day(articles, "Article", |article| {
        let fits = calls.iter().any(|name| text(article, "headline").contains(name));
        fits.then(|| news::article_row(article, league, false))
    }));
    sections.extend(by_day(transactions, "Transaction", |entry| (entry["team"]["id"] == id).then(|| news::transaction_row(entry, league, false))));
    Ok(sections)
}

pub async fn page(league: League, id: &str, part: &str, fresh: bool) -> Result<Page, String> {
    let sections = match part {
        TRACKER => tracker(league, id, fresh).await?,
        _ => games(&*league.schedule(id, fresh).await?, league, part == COMPLETED),
    };
    let (hint, nothing) = match part {
        TRACKER => ("Search for an article, player, or transaction", "ESPN has no news about this team at the moment."),
        COMPLETED => ("Search for a game or team", "ESPN lists no completed games of this team."),
        _ => ("Search for a game or team", "ESPN lists no scheduled games of this team."),
    };
    Ok(Page { title: "Favorite Team Dashboard".into(), hint, nothing, sections })
}

// ---- Menu bar ----

fn act(title: &str, data: Value) -> Entry {
    Entry::Action(title.into(), data)
}

fn menu_of(league: &Result<League, String>, games: &Result<Arc<Value>, String>, chosen: &str) -> Menu {
    let remove = act("Remove This Item", json!({"verb": "hide"}));
    let tooltip = "SportsSync".to_owned();
    let (league, games) = match (league, games) {
        (Ok(league), Ok(games)) => (*league, games),
        (Err(reason), _) => {
            let entries = vec![Entry::Label(reason.clone()), act("Open Settings", json!({"verb": "settings"})), Entry::Separator, remove];
            return Menu { title: "⚠️ SportsSync".into(), tooltip, entries };
        }
        (Ok(league), Err(reason)) => {
            let entries = vec![Entry::Label(reason.clone()), act("Try Again", json!({"verb": "refresh"})), Entry::Separator, remove];
            return Menu { title: format!("⚠️ {}", league.id.to_uppercase()), tooltip, entries };
        }
    };
    let one = if league.races() { "Race" } else { "Game" };
    let own = list(games).iter().find(|game| !chosen.is_empty() && game["id"] == chosen);
    let title = own.map_or_else(|| format!("Select a {one}"), |game| games::menu_title(game, league));
    let mut entries = vec![Entry::Label(chrono::Local::now().format("%b %-d, %Y").to_string())];
    // Far more games than any league has on one day; it only bounds a wrong answer.
    entries.extend(list(games).iter().take(60).map(|game| act(&games::menu_title(game, league), json!({"verb": "choose", "id": game["id"]}))));
    if list(games).is_empty() {
        entries.push(Entry::Label(format!("No {}s at the moment", one.to_lowercase())));
    }
    entries.push(Entry::Separator);
    entries.push(act(&format!("Clear Set {one}"), json!({"verb": "clear"})));
    let all = Entry::Submenu(format!("{} {one}s", league.id.to_uppercase()), entries);
    Menu { title: clean_line(&title, 180), tooltip, entries: vec![all, Entry::Separator, remove] }
}

pub async fn menu(preferences: &Value, chosen: &str) -> Menu {
    let league = league(preferences);
    let games = match &league {
        Ok(league) => league.scoreboard("", false).await,
        Err(reason) => Err(reason.clone()),
    };
    menu_of(&league, &games, chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> League {
        espn::league(name).unwrap()
    }

    #[test]
    fn sport_and_league_must_match() {
        let league = |sport: &str, id: &str| league(&json!({"sport": sport, "league": id}));
        assert_eq!(league("hockey", "nhl"), Ok(id("nhl")));
        assert!(league("hockey", "nba").is_err_and(|reason| reason.contains("does not belong")));
        assert!(league("", "").is_err_and(|reason| reason.contains("Choose")));
    }

    #[test]
    fn the_dashboard_offers_what_the_league_has() {
        let parts = |name: &str| parts(id(name)).into_iter().map(|(part, _)| part).collect::<Vec<_>>();
        assert_eq!(parts("nhl"), [SCHEDULED, COMPLETED, TRACKER]);
        assert_eq!((parts("wnba"), parts("ENG.1")), (vec![COMPLETED, TRACKER], vec![SCHEDULED, COMPLETED]));
    }

    #[test]
    fn completed_games_come_latest_first() {
        let event = |date: &str, completed: bool| json!({"id": "1", "date": date, "competitions": [{"status": {"type": {"state": if completed { "post" } else { "pre" }, "completed": completed}}}]});
        let all = games::read(&json!({"events": [event("2026-12-01T12:00Z", true), event("2026-12-03T12:00Z", true), event("2026-12-30T12:00Z", false)]}));
        let titles = |completed| games(&all, id("nba"), completed).into_iter().map(|section| section.title).collect::<Vec<_>>();
        assert_eq!((titles(true), titles(false)), (vec!["Dec 3, 2026".to_owned(), "Dec 1, 2026".into()], vec!["Dec 30, 2026".to_owned()]));
    }

    #[test]
    fn a_failed_part_says_so() {
        let failed = by_day(Err("HTTP 500".into()), "Article", |_| None);
        assert_eq!((failed[0].title.as_str(), failed[0].rows[0].subtitle.as_str()), ("Articles", "HTTP 500"));
        assert!(part("Injury Status", Ok(Arc::new(json!([]))), |_| vec![]).is_empty());
    }

    fn texts(menu: &Menu) -> Vec<String> {
        let Some(Entry::Submenu(title, entries)) = menu.entries.first() else { return vec![] };
        let inner = entries.iter().map(|entry| match entry {
            Entry::Label(text) | Entry::Action(text, _) | Entry::Submenu(text, _) => text.clone(),
            Entry::Separator => "-".into(),
        });
        std::iter::once(title.clone()).chain(inner).collect()
    }

    #[test]
    fn the_chosen_game_is_the_title() {
        let team = |side: &str, short: &str| json!({"homeAway": side, "score": "3", "team": {"abbreviation": short}});
        let raw = json!({"events": [{"id": "9", "status": {"displayClock": "1:00", "period": 3, "type": {"state": "in"}}, "competitions": [{"competitors": [team("home", "TB"), team("away", "ЦСК")]}]}]});
        let games = Ok(Arc::new(games::read(&raw)));
        let nhl = Ok(id("nhl"));
        let live = "ЦСК 3 - TB 3 · P3 1:00";
        assert_eq!([menu_of(&nhl, &games, "9").title, menu_of(&nhl, &games, "8").title, menu_of(&nhl, &games, "").title], [live, "Select a Game", "Select a Game"]);
        let shown = texts(&menu_of(&nhl, &games, "9"));
        assert_eq!((shown[0].as_str(), &shown[2..]), ("NHL Games", &[live.to_owned(), "-".into(), "Clear Set Game".into()][..]));
        let none = texts(&menu_of(&Ok(id("f1")), &Ok(Arc::new(json!([]))), ""));
        assert_eq!((none[0].as_str(), none[2].as_str()), ("F1 Races", "No races at the moment"));
        assert_eq!(menu_of(&nhl, &Err("x".into()), "").title, "⚠️ NHL");
    }
}
