//! NFL: the games of the week, the latest news and the teams, from ESPN's public feeds.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://site.api.espn.com/apis/site/v2/sports/football/nfl";

/// Loads a feed and checks that it has the list the screen needs.
async fn feed(path: &str, needs: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = format!("{API}/{path}");
    shared::cached(&url, shared::age(fresh), async {
        let data = shared::send("ESPN", web::Request::get(&url).limit(8 * 1024 * 1024)).await?.json()?;
        if data.pointer(needs).is_some_and(Value::is_array) { Ok(data) } else { Err("ESPN's feed has changed and cannot be read".into()) }
    })
    .await
}

// ---- Schedule ----

/// The home or away team of a game. The order in the feed is not fixed.
fn side<'a>(event: &'a Value, which: &str) -> &'a Value {
    let teams = shared::list(&event["competitions"][0]["competitors"]);
    let fallback = teams.get(usize::from(which == "away"));
    teams.iter().find(|team| team["homeAway"] == which).or(fallback).unwrap_or(&Value::Null)
}

fn overall(team: &Value) -> String {
    shared::show(&team["records"][0]["summary"])
}

/// "FINAL 21-17" with the away team first, as in "Away at Home", or the running score.
fn score(event: &Value) -> String {
    let kind = &event["status"]["type"];
    let points = || format!("{}-{}", shared::show(&side(event, "away")["score"]), shared::show(&side(event, "home")["score"]));
    match (kind["completed"] == true, ui::text(kind, "state")) {
        (true, _) => format!("FINAL {}", points()),
        (false, "in") => format!("LIVE {}", points()),
        _ => String::new(),
    }
}

fn schedule(state: &mut Value, data: &Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut events: Vec<&Value> = shared::list(&data["events"]).iter().filter(|event| event["id"].is_string()).take(100).collect();
    if events.is_empty() {
        return shared::notice(state, view, "No games", "ESPN lists no games for this week.", &[refresh]);
    }
    events.sort_by_key(|event| shared::utc(ui::text(event, "date")));
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for event in events {
        let page = game_page(event);
        let mut actions = vec![view.action("View Game Details", "push", json!({"v": "game", "id": event["id"]}))];
        actions.extend(page.map(|page| view.action("Open in Browser", "open", page)));
        actions.push(refresh.clone());
        let notes = [score(event), shared::local(&event["date"], "%H:%M")];
        let row = shared::row(ui::text(event, "id"), &shared::show(&event["name"]), &shared::show(&event["shortName"]), &notes, &actions);
        let row = shared::with_icon(row, &shared::picture(&side(event, "home")["team"]["logo"]));
        let day = shared::local(&event["date"], "%A, %-d %B");
        match days.last_mut().filter(|(known, _)| *known == day) {
            Some((_, rows)) => rows.push(row),
            None => days.push((day, vec![row])),
        }
    }
    let sections = days.into_iter().map(|(day, rows)| ui::section(if day.is_empty() { "Time not known" } else { &day }, rows)).collect();
    let title = match shared::int(&data["week"]["number"]) {
        Some(week) => format!("NFL Week {week}"),
        None => "NFL Schedule".into(),
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter games", "actionIds": [refresh]}), sections);
    shared::finish(state, view, &title, root)
}

fn game_page(event: &Value) -> Option<String> {
    shared::list(&event["links"]).iter().find_map(|link| web::safe_link(ui::text(link, "href")))
}

/// The best passer, rusher and receiver of both teams.
fn leaders(event: &Value) -> String {
    let mut out = String::new();
    for (name, heading) in [("passing", "Passing"), ("rushing", "Rushing"), ("receiving", "Receiving")] {
        let lines: Vec<String> = ["away", "home"]
            .iter()
            .filter_map(|which| {
                let groups = shared::list(&side(event, which)["leaders"]);
                let best = &groups.iter().find(|group| ui::text(group, "name").starts_with(name))?["leaders"][0];
                let player = shared::show(&best["athlete"]["displayName"]);
                if player.is_empty() {
                    return None;
                }
                let player = shared::markdown_link(&player, ui::text(&best["athlete"]["links"][0], "href"));
                let place = ui::escape_markdown(&shared::show(&best["athlete"]["position"]["abbreviation"]));
                Some(format!("- {player} {place}: {}\n", ui::escape_markdown(&shared::show(&best["displayValue"]))))
            })
            .collect();
        if !lines.is_empty() {
            out.push_str(&format!("\n### {heading} Leaders\n\n{}", lines.concat()));
        }
    }
    out
}

fn game_text(event: &Value) -> String {
    let (away, home) = (side(event, "away"), side(event, "home"));
    let logo = |team: &Value| match shared::picture(&team["team"]["logo"]) {
        link if link.is_empty() => String::new(),
        link => format!("![Logo](<{link}>) "),
    };
    let name = |team: &Value| {
        let record = overall(team);
        let record = if record.is_empty() { record } else { format!(" ({record})") };
        ui::escape_markdown(&format!("{}{record}", shared::show(&team["team"]["displayName"])))
    };
    let mut out = format!("{}{}\n\n## {} at {}\n", logo(away), logo(home), name(away), name(home));
    let links: Vec<String> = shared::list(&event["links"])
        .iter()
        .take(12)
        .filter(|link| web::safe_link(ui::text(link, "href")).is_some())
        .map(|link| format!("- {}\n", shared::markdown_link(&shared::show(&link["text"]), ui::text(link, "href"))))
        .collect();
    if !links.is_empty() {
        out.push_str(&format!("\n### Useful Links\n\n{}", links.concat()));
    }
    out.push_str(&leaders(event));
    let game = &event["competitions"][0];
    let notes: Vec<String> = shared::list(&game["notes"]).iter().map(|note| shared::show(&note["headline"])).filter(|n| !n.is_empty()).collect();
    if !notes.is_empty() {
        out.push_str(&format!("\n### Notes\n\n{}\n", ui::escape_markdown(&notes.join("; "))));
    }
    let tickets = &game["tickets"][0];
    if web::safe_link(ui::text(&tickets["links"][0], "href")).is_some() {
        let summary = ui::escape_markdown(&shared::show(&tickets["summary"]));
        out.push_str(&format!("\n### Tickets\n\n{summary} {}\n", shared::markdown_link("Buy Tickets", ui::text(&tickets["links"][0], "href"))));
    }
    out
}

fn game(state: &mut Value, data: &Value, id: &Value) -> Value {
    let Some(event) = shared::list(&data["events"]).iter().find(|event| event["id"] == *id) else {
        let mut view = ui::View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return shared::notice(state, view, "Game not found", "This game is no longer in this week's schedule.", &[refresh]);
    };
    let mut view = ui::View::default();
    let mut actions: Vec<String> = game_page(event).map(|page| view.action("Open in Browser", "open", page)).into_iter().collect();
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let game = &event["competitions"][0];
    let networks: Vec<String> =
        shared::list(&game["broadcasts"]).iter().flat_map(|broadcast| shared::list(&broadcast["names"])).map(shared::show).collect();
    let weather = [shared::int(&event["weather"]["temperature"]).map(|degrees| format!("{degrees}\u{b0}F")), Some(shared::show(&event["weather"]["displayValue"]))];
    let weather: Vec<String> = weather.into_iter().flatten().filter(|text| !text.is_empty()).collect();
    let (away, home) = (side(event, "away"), side(event, "home"));
    let team = |team: &Value| format!("{} Record", shared::show(&team["team"]["abbreviation"]));
    let rows = shared::labels(
        "Detail",
        &[
            ("Game Score", score(event)),
            ("Status", shared::show(&event["status"]["type"]["description"])),
            ("Game Time", shared::local(&event["date"], "%A, %-d %B, %H:%M")),
            ("Venue", shared::show(&game["venue"]["fullName"])),
            ("Networks", networks.join(", ")),
            ("Weather", weather.join(", ")),
            (team(away).as_str(), overall(away)),
            (team(home).as_str(), overall(home)),
        ],
    );
    let root = shared::detail(&game_text(event), &actions, rows);
    shared::finish(state, view, &shared::show(&event["name"]), root)
}

// ---- News ----

fn news(state: &mut Value, data: &Value, title: &str) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = shared::list(&data["articles"])
        .iter()
        .take(100)
        .enumerate()
        .filter_map(|(index, article)| {
            let headline = shared::show(&article["headline"]);
            if headline.is_empty() {
                return None;
            }
            let mut actions = vec![];
            if let Some(link) = web::safe_link(ui::text(&article["links"]["web"], "href")) {
                actions.push(view.action("Open in Browser", "open", link.as_str()));
                actions.push(view.action("Copy Link", "copy", link));
            }
            actions.push(refresh.clone());
            let about = shared::shorten(&shared::show(&article["description"]), 120);
            let row = shared::row(&format!("n{index}"), &headline, &about, &[shared::local(&article["published"], "%-d %b %H:%M")], &actions);
            Some(shared::with_icon(row, &shared::picture(&article["images"][0]["url"])))
        })
        .collect();
    if rows.is_empty() {
        return shared::notice(state, view, "No news", "ESPN has no articles here at the moment.", &[refresh]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter news", "actionIds": [refresh]}), rows);
    shared::finish(state, view, title, root)
}

// ---- Teams ----

const TEAMS: &str = "/sports/0/leagues/0/teams";

fn teams(data: &Value) -> Vec<&Value> {
    let entries = data.pointer(TEAMS).map(shared::list).unwrap_or_default();
    // The id becomes a part of an address.
    let usable = |team: &&Value| ui::text(team, "id").parse::<u32>().is_ok() && team["displayName"].is_string();
    entries.iter().map(|entry| &entry["team"]).filter(usable).collect()
}

fn team_links(team: &Value) -> Vec<(String, String)> {
    let usable = |link: &Value| Some((shared::show(&link["text"]), web::safe_link(ui::text(link, "href"))?));
    shared::list(&team["links"]).iter().filter_map(usable).filter(|(text, _)| !text.is_empty()).take(20).collect()
}

fn all_teams(state: &mut Value, data: &Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = teams(data)
        .into_iter()
        .take(100)
        .map(|team| {
            let (id, name) = (ui::text(team, "id"), shared::show(&team["displayName"]));
            let actions = [
                view.action("View Team Details", "push", json!({"v": "team", "id": id})),
                view.action("View Team News", "push", json!({"v": "news", "id": id, "name": name})),
                refresh.clone(),
            ];
            let row = shared::row(id, &name, &shared::show(&team["abbreviation"]), &[], &actions);
            shared::with_icon(row, &shared::picture(&team["logos"][0]["href"]))
        })
        .collect();
    if rows.is_empty() {
        return shared::notice(state, view, "No teams", "ESPN lists no teams at the moment.", &[refresh]);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter teams", "actionIds": [refresh]}), rows);
    shared::finish(state, view, "NFL Teams", root)
}

fn team(state: &mut Value, data: &Value, id: &Value) -> Value {
    let Some(team) = teams(data).into_iter().find(|team| team["id"] == *id) else { return all_teams(state, data) };
    let name = shared::show(&team["displayName"]);
    let links = team_links(team);
    let mut view = ui::View::default();
    let mut actions: Vec<String> = links.first().map(|(_, link)| view.action("Open in Browser", "open", link.as_str())).into_iter().collect();
    actions.push(view.action("View Team News", "push", json!({"v": "news", "id": id, "name": name})));
    let logo = shared::picture(&team["logos"][0]["href"]);
    let mut markdown = if logo.is_empty() { String::new() } else { format!("![Logo](<{logo}>)\n\n") };
    markdown.push_str(&format!("## {}\n\n### Links\n\n", ui::escape_markdown(&name)));
    for (text, link) in &links {
        markdown.push_str(&format!("- {}\n", shared::markdown_link(text, link)));
    }
    let rows = shared::labels("Detail", &[("City", shared::show(&team["location"])), ("Short name", shared::show(&team["abbreviation"]))]);
    shared::finish(state, view, &name, shared::detail(&markdown, &actions, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (root, title) = match command {
        "nfl-schedule" => ("schedule", "NFL Schedule"),
        "nfl-news" => ("news", "NFL News"),
        _ => ("teams", "NFL Teams"),
    };
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": root})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    let screen = shared::top(state);
    let team_name = ui::text(&screen, "name");
    let drawn = match ui::text(&screen, "v") {
        "schedule" => feed("scoreboard", "/events", fresh).await.map(|data| schedule(state, &data)),
        "game" => feed("scoreboard", "/events", fresh).await.map(|data| game(state, &data, &screen["id"])),
        "news" if team_name.is_empty() => feed("news", "/articles", fresh).await.map(|data| news(state, &data, title)),
        "news" => {
            let path = format!("news?team={}", ui::text(&screen, "id"));
            feed(&path, "/articles", fresh).await.map(|data| news(state, &data, &format!("{team_name} News")))
        }
        "team" => feed("teams", TEAMS, fresh).await.map(|data| team(state, &data, &screen["id"])),
        _ => feed("teams", TEAMS, fresh).await.map(|data| all_teams(state, &data)),
    };
    Ok(drawn.unwrap_or_else(|reason| shared::failed(state, title, &reason)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(state: &str, completed: bool) -> Value {
        json!({"status": {"type": {"state": state, "completed": completed}}, "competitions": [{"competitors": [
            {"homeAway": "away", "score": "17", "team": {"displayName": "Away [A]"}, "records": [{"summary": "3-1"}],
             "leaders": [{"name": "rushingLeader", "leaders": [{"displayValue": "5 CAR", "athlete": {"displayName": "Ann", "links": [{"href": "javascript:1"}]}}]}]},
            {"homeAway": "home", "score": "21", "team": {"displayName": "Home"}},
        ]}]})
    }

    #[test]
    fn the_score_starts_with_the_away_team() {
        assert_eq!(score(&event("post", true)), "FINAL 17-21");
        assert_eq!(score(&event("in", false)), "LIVE 17-21");
        assert_eq!(score(&event("pre", false)), "");
    }

    #[test]
    fn a_game_without_optional_parts_is_shown() {
        let text = game_text(&event("pre", false));
        assert!(text.contains("## Away \\[A\\] \\(3\\-1\\) at Home\n") && text.contains("- Ann : 5 CAR"), "{text}");
        assert!(!text.contains("Tickets") && !text.contains("Notes") && !text.contains("javascript"), "{text}");
        assert!(game_text(&Value::Null).contains(" at "));
    }

    #[test]
    fn a_team_needs_a_number_and_a_name() {
        let data = json!({"sports": [{"leagues": [{"teams": [{"team": {"id": "1&x=2", "displayName": "A"}}, {"team": {"id": "21", "displayName": "B"}}, {"team": {"id": "3"}}, 4]}]}]});
        assert_eq!(teams(&data).len(), 1);
        assert!(teams(&Value::Null).is_empty());
    }
}
