//! Fantasy Premier League: squads, prices, players, fixtures and mini-leagues from the public
//! data of the game. Only the number of a team is needed, no sign-in.
mod league;
mod pitch;

use crate::{
    kit::{self, array, cell, copy, detail, glyph, key, list, markdown_picture, matches, note, picture, refresh, set, shown, tag, text, After, App, Fact, Fault, Page, Row, View},
    tray::{Menu, Source},
};
use league::{at, count, deadline, known, maybe, price, team_page, whole, Base, Player, DAY_AND_TIME, SITE};
use pitch::Card;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "team";
/// How many players a list of price movers shows from each end.
const MOVERS: usize = 25;
const SORTS: [(&str, &str); 5] = [("points", "Total Points"), ("form", "Form"), ("expected", "Expected Points"), ("price", "Price"), ("owned", "Ownership")];

fn screen(kind: &str, mut extra: Value) -> Value {
    set(&mut extra, "kind", kind);
    extra
}

/// The Team ID of the settings, or the one that was entered in the form.
async fn own_team(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<i64>, String> {
    if let Some(id) = league::team_id(text(preferences, "userTeamId")) {
        return Ok(Some(id));
    }
    Ok(maybe(&sdk::read_store(ctx, STORE).await?["id"]).filter(|id| *id > 0))
}

struct Fpl<'a> {
    command: &'a str,
    preferences: &'a Value,
}

// ---- rows and actions that several screens share

fn club_icon(base: &Base, club: i64) -> Value {
    picture(&base.badge(club), "⚽")
}

/// A mark for a player who may not play.
fn doubt(player: &Player) -> Value {
    if player.available() { Value::Null } else { tag(format!("⚠ {}", player.state().0), player.state().1) }
}

fn star(mine: bool) -> Value {
    if mine { tag("★", "yellow") } else { Value::Null }
}

fn points(value: i64) -> Value {
    tag(format!("{value} pts"), "secondarytext")
}

fn show_player(player: &Player, view: &mut View) -> String {
    view.action("Show Player Details", "push", screen("player", json!({"id": player.id})))
}

fn change_team(view: &mut View) -> String {
    view.action("Change Team ID", "settings", Value::Null)
}

fn position_and_club(base: &Base, player: &Player) -> String {
    format!("{} · {}", base.position(player.position), base.short(player.team))
}

fn keywords(base: &Base, player: &Player) -> Vec<String> {
    vec![player.first.clone(), player.second.clone(), base.club_name(player.team).to_owned(), base.short(player.team).to_owned()]
}

fn is_mine(screen: &Value, player: i64) -> bool {
    array(&screen["squad"]).iter().any(|id| id.as_i64() == Some(player))
}

/// The rows of a filter that needs a squad, when there is none.
fn no_squad(screen: &Value, view: &mut View) -> Value {
    if screen["no_team"] == true {
        let ask = view.action("Set Team ID", "ask", Value::Null);
        return ui::empty("List.EmptyView", "Set Your FPL Team ID", "Your squad is shown here when the extension knows your team.", &[ask]);
    }
    let again = refresh(view);
    let problem = text(screen, "squad_problem");
    if problem.is_empty() {
        ui::empty("List.EmptyView", "No Players Found", "Try another search or filter.", &[again])
    } else {
        ui::empty("List.EmptyView", "Your Squad Could Not Be Loaded", problem, &[again])
    }
}

// ---- screens

fn ask_form(screen: &Value, view: &mut View) -> Page {
    let mut actions = vec![view.submit("Save Team ID", "save", Value::Null), view.action("Open FPL Website", "open", SITE)];
    if screen["no_team"] == true {
        actions.push(view.action("Cancel", "cancel", Value::Null));
    }
    let help = "Open the Points page of your team at fantasy.premierleague.com. The number after /entry/ in the address is the Team ID. You can also paste the whole address.";
    let field = kit::field("TextField", "teamId", "Team ID", screen, json!({"placeholder": "Number or address"}));
    Page::new("FPL Team ID", kit::form(vec![kit::describe("Where to find it", help), field], actions))
}

fn title_of(team: &Value) -> String {
    format!("{} · Gameweek {}", text(team, "name"), whole(&team["week"]))
}

fn next_deadline(base: &Base, team: &Value) -> Option<(String, String)> {
    let next = base.next().filter(|_| team["week"] == team["current"])?;
    Some((format!("{} deadline", next.name), deadline(next.deadline)))
}

fn show_as(screen: &Value, pitch: bool, view: &mut View) -> String {
    let title = if pitch { "Show as Pitch" } else { "Show as List" };
    let next = self::screen("team", json!({"entry": screen["entry"], "week": screen["week"], "team": screen["team"], "pitch": pitch}));
    let id = view.action(title, "push", next);
    key(view, if pitch { "p" } else { "l" });
    id
}

fn squad(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let team = &screen["team"];
    let page = team_page(whole(&screen["entry"]), maybe(&team["week"]));
    let mut overview = vec![];
    let mut line = |id: &str, title: &str, subtitle: &str, icon: &str, accessories: Vec<Value>, view: &mut View| {
        let actions = vec![show_as(screen, true, view), view.action("Open Team on FPL", "open", page.clone()), change_team(view), refresh(view)];
        overview.push(Row { id, title, subtitle, icon: glyph(icon, "primarytext"), accessories, actions, ..Row::default() }.build());
    };
    let hit = whole(&team["hit"]);
    let average = base.week(whole(&team["week"])).and_then(|week| week.average);
    let marks = vec![
        tag(if hit > 0 { format!("-{hit} hit") } else { String::new() }, "red"),
        tag(text(team, "chip"), "purple"),
        note(format!("Avg {}", count(average))),
        note(format!("GW rank {}", count(maybe(&team["rank"])))),
    ];
    line("points", "Gameweek points", &count(maybe(&team["points"])), "🏆", marks, view);
    line("overall", "Overall", &format!("{} pts", count(maybe(&team["total"]))), "📈", vec![note(format!("Rank {}", count(maybe(&team["overall"]))))], view);
    let money = vec![note(format!("Bank {}", price(whole(&team["bank"])))), note(format!("Bench {} pts", whole(&team["bench"])))];
    line("value", "Team value", &price(whole(&team["value"])), "🪙", money, view);
    if let Some((title, when)) = next_deadline(&base, team) {
        line("deadline", &title, &when, "⏱", vec![], view);
    }
    let mut sections = vec![ui::section(&format!("{} · {}", text(team, "name"), text(team, "manager")), overview)];
    for (title, bench) in [("Starting XI", false), ("Bench", true)] {
        let rows = array(&team["rows"]).iter().filter(|row| (whole(&row["place"]) > 11) == bench);
        let rows: Vec<Value> = rows.filter_map(|row| pick(&base, screen, row, &page, view)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    Page::new(title_of(team), list(sections, json!({"searchBarPlaceholder": "Filter squad"})))
}

/// What a player has scored for the team, with the bonus that is not confirmed yet.
fn scored(row: &Value) -> Option<i64> {
    Some((maybe(&row["points"])? + whole(&row["bonus"])) * whole(&row["factor"]))
}

fn game_tag(base: &Base, player: &Player, game: &Value) -> Value {
    let (home, away) = (whole(&game["home"]), whole(&game["away"]));
    let hard = |side: usize| league::difficulty(whole(&game["hard"][side]));
    match player.team {
        club if club == home => tag(format!("{} (H)", base.short(away)), hard(0)),
        club if club == away => tag(format!("{} (A)", base.short(home)), hard(1)),
        // A match for the club the player was at before.
        _ => tag(format!("{} v {}", base.short(home), base.short(away)), "secondarytext"),
    }
}

fn pick(base: &Base, screen: &Value, row: &Value, page: &str, view: &mut View) -> Option<Value> {
    let player = base.player(row["id"].as_i64()?)?;
    let bonus = whole(&row["bonus"]);
    let mut accessories = vec![
        doubt(player),
        tag(if row["captain"] == true { if row["triple"] == true { "TC" } else { "C" } } else { "" }, "yellow"),
        tag(if row["vice"] == true { "V" } else { "" }, "secondarytext"),
        tag(match text(row, "sub") { "in" => "Auto sub in", "out" => "Auto sub out", _ => "" }, "blue"),
        tag(if bonus > 0 { format!("+{bonus} bonus") } else { String::new() }, "yellow"),
    ];
    let games = array(&row["games"]);
    if games.is_empty() {
        accessories.push(tag("Blank", "secondarytext"));
    }
    accessories.extend(games.iter().map(|game| game_tag(base, player, game)));
    accessories.push(note(price(player.price)));
    accessories.push(note(scored(row).map_or_else(|| "-".into(), |points| format!("{points} pts"))));
    let actions = vec![show_player(player, view), view.action("Open Team on FPL", "open", page), show_as(screen, true, view), change_team(view), refresh(view)];
    let id = player.id.to_string();
    Some(Row { id: &id, title: &player.name, subtitle: &position_and_club(base, player), icon: club_icon(base, player.team), accessories, keywords: keywords(base, player), actions }.build())
}

fn cards(base: &Base, team: &Value) -> ([Vec<Card>; 4], Vec<Card>) {
    let (mut lines, mut bench) = ([vec![], vec![], vec![], vec![]], vec![]);
    for row in array(&team["rows"]) {
        let Some(player) = row["id"].as_i64().and_then(|id| base.player(id)) else { continue };
        let factor = whole(&row["factor"]);
        let bonus = whole(&row["bonus"]) * factor;
        let points = match maybe(&row["points"]) {
            Some(points) if bonus > 0 => format!("{} (+{bonus})", points * factor),
            Some(points) => (points * factor).to_string(),
            None => "-".into(),
        };
        let mut card = Card {
            name: player.name.clone(),
            points,
            club: base.short(player.team).to_owned(),
            keeper: player.position == 1,
            badge: if row["captain"] == true { if row["triple"] == true { "T" } else { "C" } } else if row["vice"] == true { "V" } else { "" },
            flagged: !player.available(),
            sub: text(row, "sub").to_owned(),
            label: String::new(),
        };
        if whole(&row["place"]) > 11 {
            // The first one is the second goalkeeper, the others come in by their order.
            let position = base.position(player.position);
            card.label = if bench.is_empty() { position.to_owned() } else { format!("{}. {position}", bench.len()) };
            bench.push(card);
        } else if let Some(line) = usize::try_from(player.position - 1).ok().and_then(|index| lines.get_mut(index)) {
            line.push(card);
        }
    }
    (lines, bench)
}

fn on_pitch(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let team = &screen["team"];
    let of = |field: &str| maybe(&team[field]);
    let week = whole(&team["week"]);
    let info = base.week(week);
    let hit = whole(&team["hit"]);
    let (lines, bench) = cards(&base, team);
    let markdown = format!("# {}\n\n{}", cell(&title_of(team)), pitch::picture(&lines, &bench));
    let mut facts = vec![
        Fact::Label("Points", count(of("points"))),
        Fact::Tags("Chip", if text(team, "chip").is_empty() { vec![] } else { vec![(text(team, "chip").into(), "purple")] }),
        Fact::Label("Average points", count(info.and_then(|week| week.average))),
        Fact::Label("Highest points", count(info.and_then(|week| week.highest))),
        Fact::Label("Gameweek rank", count(of("rank"))),
        Fact::Label("Transfers", if hit > 0 { format!("{} (-{hit})", count(of("transfers"))) } else { count(of("transfers")) }),
        Fact::Line,
        Fact::Label("Manager", text(team, "manager").into()),
        Fact::Label("Overall points", count(of("total"))),
        Fact::Label("Overall rank", count(of("overall"))),
        Fact::Line,
        Fact::Label("Team value", price(whole(&team["value"]))),
        Fact::Label("In the bank", price(whole(&team["bank"]))),
        Fact::Label("Points on bench", count(of("bench"))),
    ];
    if let Some((_, when)) = next_deadline(&base, team) {
        facts.extend([Fact::Line, Fact::Label("Next deadline", when)]);
    }
    let mut actions = vec![show_as(screen, false, view), view.action("Open Team on FPL", "open", team_page(whole(&screen["entry"]), Some(week)))];
    if week > whole(&team["first"]) {
        actions.push(view.action(&format!("Previous Gameweek ({})", week - 1), "week", week - 1));
        key(view, "[");
    }
    if of("current").is_some_and(|current| week < current) {
        actions.push(view.action(&format!("Next Gameweek ({})", week + 1), "week", week + 1));
        key(view, "]");
    }
    actions.extend([change_team(view), refresh(view)]);
    Page::new(title_of(team), detail(&markdown, facts, actions))
}

/// The players of a list screen after its filter, its search and its order.
fn chosen<'a>(base: &'a Base, screen: &Value) -> Vec<&'a Player> {
    let (filter, sort) = (text(screen, "filter"), text(screen, "sort"));
    let query = text(screen, "query");
    let number = |text: &str| text.parse::<f64>().unwrap_or(0.0);
    let wanted = |player: &&Player| match filter {
        "all" => true,
        "mine" => is_mine(screen, player.id),
        position => player.position.to_string() == position,
    };
    let named = |player: &&Player| matches(query, &[&player.name, &player.first, &player.second, base.club_name(player.team), base.short(player.team)]);
    let mut found: Vec<(f64, &Player)> = base
        .players
        .iter()
        .filter(wanted)
        .filter(named)
        .map(|player| {
            let value = match sort {
                "form" => number(&player.form),
                "expected" => number(&player.expected),
                "price" => number(&player.price.to_string()),
                "owned" => number(&player.owned),
                _ => number(&player.points.to_string()),
            };
            (value, player)
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().map(|(_, player)| player).collect()
}

fn players(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let found = chosen(&base, screen);
    let most = shown(screen);
    let sort = text(screen, "sort");
    let mut rows = vec![];
    for player in found.iter().take(most) {
        let mut actions = vec![show_player(player, view), view.action("Open Statistics on FPL", "open", league::STATISTICS)];
        for (value, title) in SORTS.iter().filter(|(value, _)| *value != sort) {
            actions.push(view.action(&format!("Sort by {title}"), "sort", *value));
        }
        actions.push(refresh(view));
        let accessories = vec![
            star(is_mine(screen, player.id)),
            doubt(player),
            note(price(player.price)),
            note(format!("{}%", player.owned)),
            note(format!("Form {}", player.form)),
            points(player.points),
        ];
        let id = player.id.to_string();
        rows.push(Row { id: &id, title: &player.name, subtitle: &position_and_club(&base, player), icon: club_icon(&base, player.team), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let mut nobody = screen.clone();
        if screen["filter"] != "mine" {
            set(&mut nobody, "no_team", false);
            set(&mut nobody, "squad_problem", "");
        }
        rows.push(no_squad(&nobody, view));
    }
    let sorted = SORTS.iter().find(|(value, _)| *value == sort).map_or("Total Points", |(_, title)| title).to_lowercase();
    Page::new("FPL Players", list(rows, kit::searched(screen, &format!("Search players, sorted by {sorted}"), found.len() > most)))
}

/// Who is likely to change in price, the likely risers first.
fn movers<'a>(base: &'a Base, screen: &Value) -> Vec<&'a Player> {
    let scope = text(screen, "filter");
    let mut found: Vec<&Player> = base
        .players
        .iter()
        .filter(|player| if scope == "changed" { player.moved != 0 } else { player.progress != 0.0 })
        .filter(|player| scope != "mine" || is_mine(screen, player.id))
        .collect();
    found.sort_by(|a, b| b.progress.total_cmp(&a.progress));
    if screen["flipped"] == true {
        found.reverse();
    }
    if scope == "all" && found.len() > 2 * MOVERS {
        found.drain(MOVERS..found.len() - MOVERS);
    }
    found
}

fn prices(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let flipped = screen["flipped"] == true;
    let mut rows = vec![];
    for player in movers(&base, screen) {
        let mut actions = vec![show_player(player, view), view.action("Open Transfers on FPL", "open", league::TRANSFERS)];
        actions.push(view.action(if flipped { "Show Risers First" } else { "Show Fallers First" }, "flip", Value::Null));
        actions.push(refresh(view));
        let net = player.bought - player.sold;
        let tonight = player.tonight.map(league::likelihood);
        let accessories = vec![
            star(is_mine(screen, player.id)),
            tag(league::price_change(player.moved), if player.moved > 0 { "green" } else { "red" }),
            note(format!("{}{}", if net > 0 { "+" } else { "" }, count(Some(net)))),
            note(if player.locked { "🔒" } else { "" }),
            note(format!("{:.0}%", player.progress)),
            tonight.map(|(word, color)| tag(format!("Tonight: {word}"), color)).unwrap_or_default(),
        ];
        let id = player.id.to_string();
        let subtitle = format!("{} · {}", position_and_club(&base, player), price(player.price));
        rows.push(Row { id: &id, title: &player.name, subtitle: &subtitle, icon: club_icon(&base, player.team), accessories, keywords: keywords(&base, player), actions }.build());
    }
    let title = match text(screen, "filter") {
        "changed" => "Changed This Gameweek".to_owned(),
        "all" => format!("Price Movers: Top {MOVERS} Each Way"),
        _ => "Price Movers".to_owned(),
    };
    let rows = if rows.is_empty() { vec![no_squad(screen, view)] } else { vec![ui::section(&title, rows)] };
    let placeholder = if flipped { "Most likely to fall first" } else { "Most likely to rise first" };
    Page::new("FPL Price Changes", list(rows, json!({"searchBarPlaceholder": placeholder})))
}

fn week_actions(base: &Base, week: i64, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    for (title, other, letter) in [("Previous", week - 1, "["), ("Next", week + 1, "]")] {
        if base.week(other).is_some() {
            ids.push(view.action(&format!("{title} Gameweek ({other})"), "week", other));
            key(view, letter);
        }
    }
    ids.push(refresh(view));
    ids
}

fn fixtures(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let week = whole(&screen["week"]);
    let mut sections = vec![];
    if let Some(info) = base.week(week).filter(|info| info.deadline.is_some_and(|deadline| deadline > league::now())) {
        let mut actions = vec![view.action("Open Fixtures on FPL", "open", league::fixtures_page(week))];
        actions.extend(week_actions(&base, week, view));
        let row = Row { id: "deadline", title: "Deadline", subtitle: &deadline(info.deadline), icon: glyph("⏱", "primarytext"), accessories: vec![note("↗")], actions, ..Row::default() };
        sections.push(ui::section(&info.name, vec![row.build()]));
    }
    let mut days: Vec<(String, Vec<Value>)> = vec![];
    for game in array(&screen["games"]) {
        let day = at(maybe(&game["kickoff"]), "%A, %-d %B");
        let row = fixture_row(&base, screen, game, view);
        match days.iter_mut().find(|(known, _)| *known == day) {
            Some((_, rows)) => rows.push(row),
            None => days.push((day, vec![row])),
        }
    }
    sections.extend(days.into_iter().map(|(day, rows)| ui::section(&day, rows)));
    if sections.is_empty() {
        let actions = week_actions(&base, week, view);
        sections.push(ui::empty("List.EmptyView", "No Fixtures", "There are no matches in this gameweek.", &actions));
    }
    Page::new(format!("FPL Fixtures: Gameweek {week}"), list(sections, json!({"searchBarPlaceholder": "Filter by team"})))
}

fn fixture_row(base: &Base, screen: &Value, game: &Value, view: &mut View) -> Value {
    let (home, away) = (whole(&game["home"]), whole(&game["away"]));
    let started = game["started"] == true;
    let mine: Vec<String> = base.players.iter().filter(|player| (player.team == home || player.team == away) && is_mine(screen, player.id)).map(|player| player.name.clone()).collect();
    let status = match (game["finished"] == true, started) {
        (true, _) => tag("FT", "secondarytext"),
        (_, true) => tag(format!("{}'", whole(&game["minutes"])), "green"),
        _ => note(maybe(&game["kickoff"]).map_or_else(|| "TBC".into(), |kickoff| at(Some(kickoff), "%H:%M"))),
    };
    let side = |club: i64, index: usize| {
        let hard = whole(&game["hard"][index]);
        tag(format!("{} {hard}", base.short(club)), league::difficulty(hard))
    };
    let accessories = vec![note(if mine.is_empty() { String::new() } else { format!("★ {}", mine.join(", ")) }), side(home, 0), side(away, 1), status];
    let mut keywords = vec![base.club_name(home).to_owned(), base.club_name(away).to_owned()];
    keywords.extend(mine);
    let week = whole(&screen["week"]);
    let mut actions = vec![
        view.action("Show Fixture Details", "push", self::screen("fixture", json!({"game": game, "squad": screen["squad"]}))),
        view.action("Open Fixtures on FPL", "open", league::fixtures_page(week)),
    ];
    actions.extend(week_actions(base, week, view));
    let title = format!("{} {} {}", base.short(home), if started { text(game, "score") } else { "v" }, base.short(away));
    let subtitle = format!("{} v {}", base.club_name(home), base.club_name(away));
    let id = game["id"].to_string();
    Row { id: &id, title: &title, subtitle: &subtitle, icon: club_icon(base, home), accessories, keywords, actions }.build()
}

/// Both squads of one match, with what the players did when it has started.
fn fixture(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let game = &screen["game"];
    let started = game["started"] == true;
    let (home, away) = (whole(&game["home"]), whole(&game["away"]));
    let stats = |player: &Player| &screen["stats"][player.id.to_string()];
    let mut sections = vec![];
    for (club, side, index) in [(home, "H", 0), (away, "A", 1)] {
        let mut squad: Vec<&Player> = base.players.iter().filter(|player| player.team == club && (!started || stats(player).is_object())).collect();
        squad.sort_by_key(|player| std::cmp::Reverse((whole(&stats(player)["points"]), player.points)));
        let mut rows = vec![];
        for player in squad {
            let did = stats(player);
            let mut accessories = vec![star(is_mine(screen, player.id)), doubt(player), note(price(player.price)), note(format!("{}%", player.owned))];
            if did.is_object() {
                let of = |field: &str| whole(&did[field]);
                let some = |sign: &str, value: i64, color: &str| tag(if value > 0 { format!("{sign} {value}") } else { String::new() }, color);
                accessories.extend([
                    note(format!("{}'", of("minutes"))),
                    some("⚽", of("goals"), "green"),
                    some("A", of("assists"), "blue"),
                    some("B", of("bonus"), "yellow"),
                    points(of("points")),
                ]);
            } else {
                accessories.extend([note(format!("Form {}", player.form)), points(player.points)]);
            }
            let actions = vec![show_player(player, view), view.action("Open Fixtures on FPL", "open", league::fixtures_page(maybe(&game["week"]).unwrap_or(1))), refresh(view)];
            let id = player.id.to_string();
            rows.push(Row { id: &id, title: &player.name, subtitle: base.position(player.position), icon: club_icon(&base, club), accessories, keywords: vec![player.first.clone(), player.second.clone()], actions }.build());
        }
        if !rows.is_empty() {
            sections.push(ui::section(&format!("{} ({side}), difficulty {}", base.club_name(club), whole(&game["hard"][index])), rows));
        }
    }
    if sections.is_empty() {
        let again = refresh(view);
        sections.push(ui::empty("List.EmptyView", "No Players Yet", "The players appear here soon after the match has started.", &[again]));
    }
    let score = if started { text(game, "score") } else { "v" };
    let placeholder = format!("{}: filter players", at(maybe(&game["kickoff"]), DAY_AND_TIME));
    Page::new(format!("{} {score} {}", base.club_name(home), base.club_name(away)), list(sections, json!({"searchBarPlaceholder": placeholder})))
}

/// The part of a player's record that is shown.
fn record(answer: &Value) -> Value {
    let next = array(&answer["fixtures"]).iter().take(5).map(|game| {
        let home = game["is_home"] == true;
        json!({"week": maybe(&game["event"]), "home": home, "club": whole(&game[if home { "team_a" } else { "team_h" }]), "hard": whole(&game["difficulty"]), "kickoff": league::moment(&game["kickoff_time"])})
    });
    let weeks = array(&answer["history"]).iter().rev().take(100).map(|week| {
        let of = |field: &str| whole(&week[field]);
        json!({
            "week": of("round"), "fixture": of("fixture"), "club": of("opponent_team"), "home": week["was_home"] == true, "points": of("total_points"), "minutes": of("minutes"),
            "goals": of("goals_scored"), "assists": of("assists"), "clean": of("clean_sheets"), "bonus": of("bonus"), "xg": kit::show(&week["expected_goals"]), "xa": kit::show(&week["expected_assists"]),
            "price": of("value"), "score": format!("{} - {}", count(maybe(&week["team_h_score"])), count(maybe(&week["team_a_score"]))),
        })
    });
    let past = array(&answer["history_past"]).iter().take(30).map(|season| {
        let of = |field: &str| whole(&season[field]);
        json!({"name": kit::show(&season["season_name"]), "from": of("start_cost"), "to": of("end_cost"), "minutes": of("minutes"), "goals": of("goals_scored"), "assists": of("assists"), "points": of("total_points")})
    });
    json!({"next": next.collect::<Vec<_>>(), "weeks": weeks.collect::<Vec<_>>(), "past": past.collect::<Vec<_>>()})
}

fn side(row: &Value) -> &'static str {
    if row["home"] == true { "H" } else { "A" }
}

fn player_text(base: &Base, player: &Player, record: &Value) -> String {
    let mut out = format!("# {}\n\n**{}** · {}\n\n{}", cell(&player.full_name()), cell(base.club_name(player.team)), base.position(player.position), markdown_picture("Photo", &player.photo()));
    if !player.news.is_empty() {
        out.push_str(&format!("\n\n> {}", cell(&player.news)));
    }
    out.push_str("\n\n## Upcoming Fixtures\n");
    for game in array(&record["next"]) {
        let week = maybe(&game["week"]).map_or_else(|| "?".into(), |week| week.to_string());
        let place = if game["home"] == true { "vs" } else { "at" };
        out.push_str(&format!("\n- GW{week} {place} **{}**, difficulty {}, {}", cell(base.short(whole(&game["club"]))), whole(&game["hard"]), at(maybe(&game["kickoff"]), DAY_AND_TIME)));
    }
    if array(&record["next"]).is_empty() {
        out.push_str("\n_None_");
    }
    out.push_str("\n\n## Recent Gameweeks\n");
    if array(&record["weeks"]).is_empty() {
        out.push_str("\n_No appearances yet_");
    } else {
        out.push_str("\n| GW | Opponent | Points | Min | G | A | CS | Bonus | xG | xA |\n|---|---|---|---|---|---|---|---|---|---|");
    }
    for week in array(&record["weeks"]).iter().take(5) {
        let of = |field: &str| whole(&week[field]);
        out.push_str(&format!(
            "\n| {} | {} ({}) | **{}** | {} | {} | {} | {} | {} | {} | {} |",
            of("week"), cell(base.short(of("club"))), side(week), of("points"), of("minutes"), of("goals"), of("assists"), of("clean"), of("bonus"), cell(text(week, "xg")), cell(text(week, "xa")),
        ));
    }
    out
}

fn player(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let Some(player) = screen["id"].as_i64().and_then(|id| base.player(id)) else {
        let again = refresh(view);
        return Page::new("Player", detail("# Player Not Found\n\nThis player is no longer in the game.", vec![], vec![again]));
    };
    let record = &screen["record"];
    let (state, color) = player.state();
    let mut facts = vec![Fact::Tags("Status", vec![(state, color)]), Fact::Label("Price", price(player.price))];
    let change = league::price_change(player.moved_season);
    facts.push(Fact::Label("Price change (season)", if change.is_empty() { "None".into() } else { change }));
    if let Some(tonight) = player.tonight {
        let (word, color) = league::likelihood(tonight);
        let way = match tonight {
            1.. => "Rise",
            0 => "Hold",
            _ => "Fall",
        };
        facts.push(Fact::Tags("Price tonight", vec![(format!("{way} · {word}"), color), (format!("{:.1}%", player.progress), "secondarytext")]));
    }
    let next = array(&record["next"]).iter().map(|game| (format!("{} ({})", base.short(whole(&game["club"])), side(game)), league::difficulty(whole(&game["hard"]))));
    facts.extend([
        Fact::Line,
        Fact::Label("Total points", player.points.to_string()),
        Fact::Label("Points per game", player.per_game.clone()),
        Fact::Label("Form", player.form.clone()),
        Fact::Label("Expected points next GW", player.expected.clone()),
        Fact::Line,
        Fact::Label("Minutes", count(Some(player.minutes))),
        Fact::Label("Goals / Assists", format!("{} / {}", player.goals, player.assists)),
        Fact::Label("xG / xA", format!("{} / {}", player.xg, player.xa)),
        Fact::Label("Clean sheets", player.clean.to_string()),
        Fact::Label("Bonus", player.bonus.to_string()),
        Fact::Label("ICT index", player.ict.clone()),
        Fact::Line,
        Fact::Label("Selected by", format!("{}%", player.owned)),
        Fact::Label("Transfers this GW", format!("+{} / -{}", count(Some(player.bought)), count(Some(player.sold)))),
        Fact::Tags("Next 5 fixtures", next.collect()),
    ]);
    let actions = vec![
        view.action("Show All Gameweeks", "push", self::screen("weeks", json!({"id": player.id, "record": record}))),
        view.action("Open Statistics on FPL", "open", league::STATISTICS),
        copy(view, "Copy Player Name", &player.full_name(), "Name Copied"),
        refresh(view),
    ];
    Page::new(&player.name, detail(&player_text(&base, player, record), facts, actions))
}

fn weeks(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let (id, record) = (whole(&screen["id"]), &screen["record"]);
    let full = base.player(id).map(Player::full_name).unwrap_or_default();
    let own = |view: &mut View| vec![copy(view, "Copy Player Name", &full, "Name Copied"), view.action("Open Statistics on FPL", "open", league::STATISTICS), refresh(view)];
    let mut sections = vec![];
    let mut rows = vec![];
    for week in array(&record["weeks"]) {
        let of = |field: &str| whole(&week[field]);
        let club = base.short(of("club"));
        let color = match of("points") {
            8.. => "green",
            ..=2 => "red",
            _ => "secondarytext",
        };
        let accessories = vec![
            note(format!("{}'", of("minutes"))),
            note(format!("{}G {}A", of("goals"), of("assists"))),
            note(format!("xG {} xA {}", text(week, "xg"), text(week, "xa"))),
            tag(if of("bonus") > 0 { format!("B {}", of("bonus")) } else { String::new() }, "yellow"),
            note(price(of("price"))),
            points(of("points")),
        ];
        let title = format!("GW{} {} {club}", of("week"), if week["home"] == true { "vs" } else { "at" });
        let row_id = format!("week-{}", of("fixture"));
        rows.push(Row { id: &row_id, title: &title, subtitle: text(week, "score"), icon: glyph("●", color), accessories, keywords: vec![club.into()], actions: own(view) }.build());
    }
    if !rows.is_empty() {
        sections.push(ui::section("This Season", rows));
    }
    let mut rows = vec![];
    for season in array(&record["past"]) {
        let of = |field: &str| whole(&season[field]);
        let accessories = vec![note(format!("{}'", count(Some(of("minutes"))))), note(format!("{}G {}A", of("goals"), of("assists"))), points(of("points"))];
        let subtitle = format!("{} → {}", price(of("from")), price(of("to")));
        rows.push(Row { id: text(season, "name"), title: text(season, "name"), subtitle: &subtitle, icon: glyph("⏱", "secondarytext"), accessories, actions: own(view), ..Row::default() }.build());
    }
    if !rows.is_empty() {
        sections.push(ui::section("Past Seasons", rows));
    }
    if sections.is_empty() {
        let again = refresh(view);
        sections.push(ui::empty("List.EmptyView", "No Gameweeks Yet", "This player has no record.", &[again]));
    }
    Page::new(format!("{}: Gameweeks", base.player_name(id)), list(sections, json!({"searchBarPlaceholder": "Filter by opponent"})))
}

fn history(screen: &Value, view: &mut View) -> Page {
    let base = known();
    let (entry, history) = (whole(&screen["entry"]), &screen["history"]);
    let current = array(&history["current"]);
    let chips = array(&history["chips"]);
    let mut sections = vec![];
    let mut rows = vec![];
    for (index, row) in current.iter().enumerate().rev().take(100) {
        let of = |field: &str| whole(&row[field]);
        let week = of("event");
        let average = base.week(week).and_then(|week| week.average);
        let color = match average {
            Some(average) if of("points") >= average + 10 => "green",
            Some(average) if of("points") < average => "red",
            Some(_) => "yellow",
            None => "secondarytext",
        };
        let before = index.checked_sub(1).and_then(|before| maybe(&current[before]["overall_rank"]));
        let (way, _) = league::move_of(maybe(&row["overall_rank"]), before);
        let chip = chips.iter().find(|chip| maybe(&chip["event"]) == Some(week)).map(|chip| league::chip(text(chip, "name"))).unwrap_or_default();
        let hit = of("event_transfers_cost");
        let accessories = vec![
            tag(chip, "purple"),
            tag(if hit > 0 { format!("-{hit}") } else { String::new() }, "red"),
            note(format!("{} FT", of("event_transfers"))),
            note(format!("Bench {}", of("points_on_bench"))),
            note(price(of("value"))),
            note(format!("{} {way}", count(maybe(&row["overall_rank"])))),
        ];
        let moves: Vec<String> = array(&screen["moves"])
            .iter()
            .filter(|transfer| maybe(&transfer["event"]) == Some(week))
            .map(|transfer| format!("{} → {}", base.player_name(whole(&transfer["element_out"])), base.player_name(whole(&transfer["element_in"]))))
            .collect();
        let mut actions = vec![view.action("Show Picks", "push", self::screen("team", json!({"entry": entry, "week": week})))];
        if !moves.is_empty() {
            actions.push(view.action("Show Transfers", "push", self::screen("moves", json!({"moves": moves, "week": week}))));
        }
        actions.extend([view.action("Open on FPL", "open", team_page(entry, Some(week))), change_team(view), refresh(view)]);
        let subtitle = format!("{} pts{}", of("points"), average.map(|average| format!(" (avg {average})")).unwrap_or_default());
        let id = format!("week-{week}");
        rows.push(Row { id: &id, title: &format!("Gameweek {week}"), subtitle: &subtitle, icon: glyph("●", color), accessories, keywords: moves, actions }.build());
    }
    if !rows.is_empty() {
        sections.push(ui::section("This Season", rows));
    }
    let used = chips.iter().map(|chip| {
        let (name, week) = (text(chip, "name"), whole(&chip["event"]));
        Row { id: &format!("{name}-{week}"), title: &league::chip(name), subtitle: &format!("Gameweek {week}"), icon: glyph("★", "yellow"), ..Row::default() }.build()
    });
    let used: Vec<Value> = used.collect();
    if !used.is_empty() {
        sections.push(ui::section("Chips", used));
    }
    let past = array(&history["past"]).iter().rev().take(50).map(|season| {
        let name = kit::show(&season["season_name"]);
        let (total, rank) = (count(maybe(&season["total_points"])), count(maybe(&season["rank"])));
        Row { id: &name, title: &name, subtitle: &format!("{total} pts"), icon: glyph("⏱", "secondarytext"), accessories: vec![note(format!("Rank {rank}"))], ..Row::default() }.build()
    });
    let past: Vec<Value> = past.collect();
    if !past.is_empty() {
        sections.push(ui::section("Past Seasons", past));
    }
    if sections.is_empty() {
        let actions = [refresh(view), change_team(view)];
        sections.push(ui::empty("List.EmptyView", "No Gameweeks Yet", "This team has no history.", &actions));
    }
    Page::new("FPL Gameweek History", list(sections, json!({"searchBarPlaceholder": "Filter gameweeks"})))
}

/// The transfers of one gameweek.
fn moves(screen: &Value) -> Page {
    let rows = array(&screen["moves"]).iter().enumerate().map(|(index, line)| Row { id: &index.to_string(), title: line.as_str().unwrap_or_default(), icon: glyph("⇄", "primarytext"), ..Row::default() }.build());
    Page::new(format!("Transfers: Gameweek {}", whole(&screen["week"])), list(rows.collect(), json!({"searchBarPlaceholder": "Filter transfers"})))
}

fn leagues(screen: &Value, view: &mut View) -> Page {
    let mut sections = vec![];
    for (title, private) in [("Invitational Leagues", true), ("General Leagues", false)] {
        let mut rows = vec![];
        for league in array(&screen["leagues"]).iter().filter(|league| (league["type"] == "x") == private) {
            let of = |field: &str| maybe(&league[field]);
            let (way, color) = league::move_of(of("rank"), of("before"));
            let accessories = vec![tag(way, color), note(format!("#{}", count(of("rank")))), note(of("top").map(|top| format!("Top {top}%")).unwrap_or_default())];
            let id = whole(&league["id"]);
            let actions = vec![
                view.action("Show Standings", "push", self::screen("standings", json!({"league": id, "name": league["name"], "me": screen["entry"]}))),
                view.action("Open League on FPL", "open", league::league_page(id)),
                change_team(view),
                refresh(view),
            ];
            let teams = of("teams").filter(|teams| *teams > 0).map(|teams| format!("{} teams", count(Some(teams)))).unwrap_or_default();
            rows.push(Row { id: &id.to_string(), title: text(league, "name"), subtitle: &teams, icon: glyph(if private { "👥" } else { "🌐" }, "primarytext"), accessories, actions, ..Row::default() }.build());
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let actions = [refresh(view), change_team(view)];
        sections.push(ui::empty("List.EmptyView", "No Leagues", "This team is in no classic league.", &actions));
    }
    Page::new("FPL Mini-Leagues", list(sections, json!({"searchBarPlaceholder": "Filter leagues"})))
}

fn standings(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for row in array(&screen["rows"]) {
        let of = |field: &str| maybe(&row[field]);
        let entry = whole(&row["entry"]);
        let (way, color) = league::move_of(of("rank"), of("last_rank"));
        let first = of("rank") == Some(1);
        let tint = if row["entry"] == screen["me"] { "green" } else if first { "yellow" } else { "secondarytext" };
        let actions = vec![
            view.action("Show Team", "push", self::screen("team", json!({"entry": entry}))),
            view.action("Open Team on FPL", "open", team_page(entry, None)),
            view.action("Open League on FPL", "open", league::league_page(whole(&screen["league"]))),
            refresh(view),
        ];
        let (manager, title) = (text(row, "manager"), format!("{}. {}", count(of("rank")), text(row, "name")));
        let accessories = vec![tag(way, color), note(format!("GW {}", count(of("week")))), note(format!("{} pts", count(of("total"))))];
        rows.push(Row { id: &entry.to_string(), title: &title, subtitle: manager, icon: glyph(if first { "♛" } else { "●" }, tint), accessories, keywords: vec![manager.into()], actions }.build());
    }
    if rows.is_empty() {
        let again = refresh(view);
        rows.push(ui::empty("List.EmptyView", "No Standings Yet", "They appear after the first gameweek of the league.", &[again]));
    }
    let props = json!({"searchBarPlaceholder": "Filter managers", "pagination": {"hasMore": screen["more"] == true, "pageSize": 50}});
    Page::new(text(screen, "name"), list(rows, props))
}

/// One page of the standings: the rows and whether there are more.
async fn standings_page(league: i64, page: i64) -> Result<(Vec<Value>, bool), Fault> {
    let answer = league::ask(&format!("leagues-classic/{league}/standings/?page_standings={page}")).await?;
    let table = &answer["standings"];
    let rows = array(&table["results"]).iter().filter_map(|row| {
        Some(json!({
            "entry": row["entry"].as_i64()?, "name": kit::show(&row["entry_name"]), "manager": kit::show(&row["player_name"]), "rank": maybe(&row["rank"]),
            "last_rank": maybe(&row["last_rank"]), "week": maybe(&row["event_total"]), "total": maybe(&row["total"]),
        }))
    });
    let rows: Vec<Value> = rows.collect();
    let more = table["has_next"] == true && !rows.is_empty();
    Ok((rows, more))
}

impl Fpl<'_> {
    /// Finds out whose squad to mark. Lists work without it, so a problem is only noted.
    async fn load_squad(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let own = own_team(ctx, self.preferences).await?;
        set(screen, "no_team", own.is_none());
        set(screen, "squad_problem", "");
        if let Some(id) = own {
            match league::owned(id).await {
                Ok(squad) => set(screen, "squad", squad),
                Err(fault) => {
                    set(screen, "squad", Value::Null);
                    set(screen, "squad_problem", String::from(fault));
                }
            }
        }
        Ok(())
    }

    /// The screens about one team need its number first; without one the form is shown.
    async fn needs_team(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<Option<i64>, Fault> {
        let id = match maybe(&screen["entry"]) {
            Some(id) => Some(id),
            None => own_team(ctx, self.preferences).await?,
        };
        set(screen, "ask", id.is_none());
        set(screen, "entry", id);
        Ok(id)
    }
}

impl App for Fpl<'_> {
    fn home(&self, payload: &Value) -> Value {
        let query = ui::clean_line(text(payload, "searchText"), 300);
        match self.command {
            "players" => screen("players", json!({"server": true, "query": query, "filter": "all", "sort": "points"})),
            "price-changes" => screen("prices", json!({"filter": "all"})),
            "fixtures" => screen("fixtures", json!({})),
            "history" => screen("history", json!({})),
            "rankings" => screen("leagues", json!({})),
            _ => screen("team", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let again = screen["opened"] == true;
        let kind = text(screen, "kind").to_owned();
        match kind.as_str() {
            // The search looks through what is here already.
            "players" if screen["searching"] == true && !known().players.is_empty() => return Ok(()),
            // A list and a pitch of the same squad.
            "team" if !again && screen["team"].is_object() => {}
            "weeks" if !again => {}
            "moves" => {}
            "team" => {
                if let Some(id) = self.needs_team(ctx, screen).await? {
                    let base = league::base(again).await?;
                    let team = league::team(&base, id, maybe(&screen["week"])).await?;
                    set(screen, "week", team["week"].clone());
                    set(screen, "team", team);
                }
            }
            "history" => {
                if let Some(id) = self.needs_team(ctx, screen).await? {
                    let (history_path, moves_path) = (format!("entry/{id}/history/"), format!("entry/{id}/transfers/"));
                    let (base, history, moves) = tokio::join!(league::base(again), league::ask(&history_path), league::ask(&moves_path));
                    base?;
                    set(screen, "history", history.map_err(|fault| league::no_team(fault, id))?);
                    // The gameweeks are of use without the transfers too.
                    set(screen, "moves", moves.unwrap_or_default());
                }
            }
            "leagues" => {
                if let Some(id) = self.needs_team(ctx, screen).await? {
                    let entry = league::entry(id).await?;
                    let leagues = array(&entry["leagues"]["classic"]).iter().take(500).map(|league| {
                        json!({
                            "id": whole(&league["id"]), "name": kit::show(&league["name"]), "type": league["league_type"], "teams": maybe(&league["rank_count"]),
                            "rank": maybe(&league["entry_rank"]), "before": maybe(&league["entry_last_rank"]), "top": maybe(&league["entry_percentile_rank"]),
                        })
                    });
                    let leagues: Vec<Value> = leagues.collect();
                    set(screen, "leagues", leagues);
                }
            }
            "standings" => {
                let (rows, more) = standings_page(whole(&screen["league"]), 1).await?;
                set(screen, "rows", rows);
                set(screen, "more", more);
                set(screen, "page", 1);
            }
            "fixture" => {
                league::base(again).await?;
                if let (true, Some(week)) = (screen["game"]["started"] == true, maybe(&screen["game"]["week"])) {
                    // The score may have changed since the list was loaded.
                    if again {
                        let games = league::fixtures(week).await?;
                        if let Some(game) = games.iter().filter_map(league::match_day).find(|game| game["id"] == screen["game"]["id"]) {
                            set(screen, "game", game);
                        }
                    }
                    let live = league::ask(&format!("event/{week}/live/")).await?;
                    set(screen, "stats", league::in_match(&live, whole(&screen["game"]["id"]))?);
                }
            }
            "player" | "weeks" => {
                let path = format!("element-summary/{}/", whole(&screen["id"]));
                let (base, answer) = tokio::join!(league::base(again), league::ask(&path));
                base?;
                set(screen, "record", record(&answer?));
            }
            _ => {
                let (base, squad) = tokio::join!(league::base(again), self.load_squad(ctx, screen));
                let base = base?;
                squad?;
                if kind == "fixtures" {
                    let week = maybe(&screen["week"]).or(base.playing()).ok_or_else(|| Fault::titled("No Gameweeks Yet", "The season has not been published yet."))?;
                    set(screen, "week", week);
                    let games: Vec<Value> = league::fixtures(week).await?.iter().filter_map(league::match_day).collect();
                    set(screen, "games", games);
                }
            }
        }
        if kind == "team" && screen["team"].is_object() {
            // The menu needs them too when the squad of another gameweek cannot be loaded.
            for (field, from) in [("first", "first"), ("last", "current")] {
                let week = screen["team"][from].clone();
                set(screen, field, week);
            }
        }
        set(screen, "opened", true);
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] != "standings" {
            set(screen, "shown", shown(screen) + kit::ROWS);
            return Ok(());
        }
        if screen["more"] != true {
            return Ok(());
        }
        let page = whole(&screen["page"]) + 1;
        let (new, more) = standings_page(whole(&screen["league"]), page).await?;
        let mut rows = array(&screen["rows"]).to_vec();
        for row in new {
            // A team can move to the next page while the list is read.
            if rows.iter().all(|known| known["entry"] != row["entry"]) {
                rows.push(row);
            }
        }
        set(screen, "rows", rows);
        set(screen, "more", more);
        set(screen, "page", page);
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        if screen["ask"] == true {
            return None;
        }
        let own = |value: &str, title: &str| (value.to_owned(), title.to_owned());
        let base = known();
        let (title, chosen, verb, options): (_, _, _, Vec<(String, String)>) = match text(screen, "kind") {
            "team" if screen["pitch"] != true => {
                let (first, last) = (whole(&screen["first"]).max(1), whole(&screen["last"]).min(100));
                let weeks: Vec<_> = (first..=last).rev().map(|week| (week.to_string(), format!("Gameweek {week}"))).collect();
                if weeks.is_empty() {
                    return None;
                }
                ("Gameweek", whole(&screen["week"]).to_string(), "week", weeks)
            }
            "fixtures" if !base.weeks.is_empty() => {
                ("Gameweek", whole(&screen["week"]).to_string(), "week", base.weeks.iter().map(|week| (week.id.to_string(), week.name.clone())).collect())
            }
            "players" => {
                let positions = base.positions.iter().map(|(id, _, plural)| (id.to_string(), plural.clone()));
                ("Position", text(screen, "filter").to_owned(), "filter", [own("all", "All Players"), own("mine", "My Squad")].into_iter().chain(positions).collect())
            }
            "prices" => {
                ("Players", text(screen, "filter").to_owned(), "filter", vec![own("all", "All Players"), own("mine", "My Squad"), own("changed", "Changed This Gameweek")])
            }
            _ => return None,
        };
        Some(view.dropdown(title, &chosen, verb, options.iter().map(|(value, title)| (value.as_str(), title.as_str()))))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["ask"] == true {
            return ask_form(screen, view);
        }
        match text(screen, "kind") {
            "players" => players(screen, view),
            "prices" => prices(screen, view),
            "fixtures" => fixtures(screen, view),
            "fixture" => fixture(screen, view),
            "player" => player(screen, view),
            "weeks" => weeks(screen, view),
            "history" => history(screen, view),
            "moves" => moves(screen),
            "leagues" => leagues(screen, view),
            "standings" => standings(screen, view),
            _ if screen["pitch"] == true => on_pitch(screen, view),
            _ => squad(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = text(&payload["formValues"], "value");
        match verb {
            "ask" => set(screen, "ask", true),
            "cancel" => set(screen, "ask", false),
            "flip" => {
                let flipped = screen["flipped"] == true;
                set(screen, "flipped", !flipped);
            }
            "sort" => {
                set(screen, "sort", data);
                set(screen, "shown", Value::Null);
            }
            "filter" => {
                set(screen, "filter", if value.is_empty() { "all".to_owned() } else { ui::clean_line(value, 20) });
                set(screen, "shown", Value::Null);
            }
            "week" => {
                let Some(week) = maybe(&data).or_else(|| value.parse().ok()).filter(|week| (1..=100).contains(week)) else { return Ok(After::Redraw) };
                set(screen, "week", week);
                // Another gameweek needs its squad, but not the players once more.
                set(screen, "team", Value::Null);
                set(screen, "opened", false);
                return Ok(After::Reload);
            }
            "save" => {
                let typed = text(&payload["formValues"], "teamId");
                let Some(id) = league::team_id(typed) else {
                    return Err(kit::invalid(screen, payload, &[("teamId", "Enter the number after /entry/, or paste the whole address".into())]));
                };
                if let Err(fault) = league::entry(id).await {
                    // Only a wrong number is a mistake in the form.
                    let known = !fault.settings;
                    let fault = if known { fault } else { kit::invalid(screen, payload, &[("teamId", format!("There is no FPL team with ID {id}"))]) };
                    return Err(fault);
                }
                kit::change(ctx, STORE, move |store| {
                    set(store, "id", id);
                    Ok(())
                })
                .await?;
                set(screen, "ask", false);
                set(screen, "errors", Value::Null);
                set(screen, "opened", false);
                return Ok(After::Reload);
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

/// The points of the present gameweek in the menu bar.
pub struct Points;

fn points_menu(base: &Base, team: &Value, entry: i64) -> Menu {
    let of = |field: &str| count(maybe(&team[field]));
    let page = json!({"open": team_page(entry, maybe(&team["week"]))});
    let mut menu = Menu::named(&format!("{} points", title_of(team)));
    menu.title = of("points");
    menu.label(&title_of(team));
    let hit = whole(&team["hit"]);
    let average = count(base.week(whole(&team["week"])).and_then(|week| week.average));
    menu.command(&format!("{} points · avg {average}{}", of("points"), if hit > 0 { format!(" · {hit} pt hit") } else { String::new() }), "my-team");
    menu.command(&format!("Overall rank {} · {} pts", of("overall"), of("total")), "history");
    if let Some(next) = base.next() {
        menu.action(&format!("{} deadline: {}", next.name, at(next.deadline, DAY_AND_TIME)), json!({"open": league::TRANSFERS}));
    }
    for (title, bench) in [("Starting XI", false), ("Bench", true)] {
        menu.separator();
        menu.label(title);
        for row in array(&team["rows"]).iter().filter(|row| (whole(&row["place"]) > 11) == bench) {
            let Some(player) = row["id"].as_i64().and_then(|id| base.player(id)) else { continue };
            let mark = match (row["captain"] == true, row["triple"] == true, row["vice"] == true) {
                (true, true, _) => " (TC)",
                (true, ..) => " (C)",
                (_, _, true) => " (V)",
                _ => "",
            };
            let points = scored(row).map_or_else(|| "-".into(), |points| format!("{points} pts"));
            menu.action(&format!("{}{mark}: {points}", player.name), page.clone());
        }
    }
    menu.separator();
    menu.command("Open My Team", "my-team");
    menu.command("Price Changes", "price-changes");
    menu.action("Open on FPL", page);
    menu
}

impl Source for Points {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Fantasy Premier League";
    const EVERY: Duration = Duration::from_secs(15 * 60);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let Some(id) = own_team(ctx, preferences).await? else {
            let mut menu = Menu::named("Set your FPL Team ID");
            menu.title = "FPL".into();
            menu.command("Set Team ID", "my-team");
            return Ok(menu);
        };
        // The averages and deadlines change too, so nothing old is used here.
        let base = league::base(true).await?;
        Ok(points_menu(&base, &league::team(&base, id, None).await?, id))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, text(data, "open")).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if !matches!(command, "open-team" | "menu-bar") {
        return kit::serve(&Fpl { command, preferences }, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if command == "menu-bar" {
        return crate::tray::enable::<Points>(ctx, &json!({"userTeamId": text(preferences, "userTeamId")})).await;
    }
    let id = own_team(ctx, preferences).await?.ok_or("Run the command My Team once and enter your FPL Team ID")?;
    // Without an answer the page of the history still works.
    let week = league::entry(id).await.ok().and_then(|entry| maybe(&entry["current_event"]));
    ui::open_url(ctx, &team_page(id, week)).await?;
    Ok(sdk::no_view("Opened your team"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(count: i64) -> Base {
        let players = (1..=count).map(|id| Player { id, name: format!("P{id}"), team: 1, position: 1 + id % 4, points: id, progress: f64::from(i32::try_from(id - 40).unwrap()), form: format!("{}.5", 100 - id), ..Player::default() });
        Base { players: players.collect(), ..Base::default() }
    }

    #[test]
    fn players_are_filtered_and_sorted() {
        let base = base(8);
        let ids = |screen: Value| chosen(&base, &screen).iter().map(|player| player.id).collect::<Vec<_>>();
        assert_eq!(ids(json!({"filter": "all", "sort": "points"}))[..3], [8, 7, 6]);
        assert_eq!(ids(json!({"filter": "all", "sort": "form"}))[..3], [1, 2, 3]);
        assert_eq!(ids(json!({"filter": "2", "sort": "points"})), [5, 1]);
        assert_eq!(ids(json!({"filter": "mine", "squad": [3, 4]})), [4, 3]);
        assert_eq!(ids(json!({"filter": "all", "query": "p7"})), [7]);
    }

    #[test]
    fn movers_come_from_both_ends() {
        let base = base(80);
        let all = movers(&base, &json!({"filter": "all"}));
        assert_eq!((all.len(), all[0].id, all[24].id, all[25].id, all[49].id), (50, 80, 56, 25, 1));
        assert_eq!(movers(&base, &json!({"filter": "all", "flipped": true}))[0].id, 1);
        assert_eq!(movers(&base, &json!({"filter": "mine", "squad": [40, 41]})).len(), 1);
        assert!(movers(&base, &json!({"filter": "changed"})).is_empty());
    }

    #[test]
    fn bench_cards_are_numbered_after_the_goalkeeper() {
        let rows: Vec<Value> = (1..=5).map(|id| json!({"id": id, "place": id + 9, "factor": 2, "points": 3, "bonus": 1, "captain": id == 1, "triple": false})).collect();
        let (lines, bench) = cards(&base(5), &json!({"rows": rows}));
        assert_eq!(lines.iter().map(Vec::len).sum::<usize>(), 2);
        assert_eq!(bench.iter().map(|card| card.label.as_str()).collect::<Vec<_>>(), ["?", "1. ?", "2. ?"]);
        assert_eq!((bench[0].points.as_str(), lines[1][0].badge), ("6 (+2)", "C"));
    }

    #[test]
    fn records_survive_any_shape() {
        assert_eq!(record(&json!([])), json!({"next": [], "weeks": [], "past": []}));
        let found = record(&json!({"fixtures": [{"is_home": true, "team_a": 4}], "history": [{"round": 1}, {"round": 2, "team_h_score": 3}]}));
        assert_eq!((&found["next"][0]["club"], &found["weeks"][0]["week"], &found["weeks"][0]["score"]), (&json!(4), &json!(2), &json!("3 - -")));
    }
}
