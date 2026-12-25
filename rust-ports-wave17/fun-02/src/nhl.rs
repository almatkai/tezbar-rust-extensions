//! NHL: the scores of the week, the standings with rosters and schedules, and the players.
use crate::{
    art,
    shared::{self, int, list, show},
};
use chrono::{DateTime, Datelike, Local, NaiveDate, Utc};
use chrono_tz::Tz;
use futures_util::future::try_join_all;
use serde_json::{json, Value};
use std::{cmp::Reverse, sync::Arc};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View, web::Request};

const TITLE: &str = "NHL";
const API: &str = "https://api-web.nhle.com/v1";
const SEARCH: &str = "https://search.d3.nhle.com/api/v1/search/player";
const STORIES: &str = "https://forge-dapi.d3.nhle.com/v2/content/en-us/players";
const SITE: &str = "https://www.nhl.com";
const PANEL: &str = "Detail";

/// The settings that every screen needs.
struct Wishes {
    zone: Tz,
    team: String,
}

impl Wishes {
    fn read(preferences: &Value) -> Self {
        let team = match ui::text(preferences, "team") {
            // The club has a new name and with it a new code.
            "UHC" => "UTA",
            code if is_team(code) => code,
            _ => "",
        };
        Self { zone: ui::text(preferences, "timezone").parse().unwrap_or(Tz::America__New_York), team: team.to_owned() }
    }
}

// ---- The service ----

async fn load(url: String, fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(&url, shared::age(fresh), async { shared::send("The NHL", Request::get(url.as_str()).timeout(15)).await?.json() }).await
}

async fn nhl(route: &str, fresh: bool) -> Result<Arc<Value>, String> {
    load(format!("{API}/{route}"), fresh).await
}

fn is_team(code: &str) -> bool {
    (2..=4).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// A text that may stand alone or in several languages.
fn word(value: &Value) -> String {
    show(if value.is_object() { &value["default"] } else { value })
}

fn person(value: &Value) -> String {
    let name = word(&value["name"]);
    if name.is_empty() && value.is_object() { format!("{} {}", word(&value["firstName"]), word(&value["lastName"])).trim().to_owned() } else { name }
}

/// The address of a page that the service names only by its path.
fn page(path: &Value) -> Option<String> {
    path.as_str().filter(|path| path.starts_with('/') && !path.starts_with("//") && path.len() < 1000).map(|path| format!("{SITE}{path}"))
}

// ---- Texts ----

fn md(value: &Value) -> String {
    ui::escape_markdown(&word(value))
}

/// A number, or a dash if there is none.
fn number(value: &Value) -> String {
    let text = show(value);
    if text.is_empty() { "-".into() } else { text }
}

fn percent(value: &Value, digits: usize) -> String {
    value.as_f64().map_or("-".into(), |share| format!("{:.digits$}%", share * 100.0))
}

fn decimal(value: &Value, digits: usize) -> String {
    value.as_f64().map_or("-".into(), |number| format!("{number:.digits$}"))
}

fn table(head: &[&str], rows: &[Vec<String>]) -> String {
    let line = |cells: &[String]| format!("| {} |\n", cells.join(" | "));
    let head: Vec<String> = head.iter().map(|text| (*text).to_owned()).collect();
    let mut out = line(&head);
    out.push_str(&line(&vec!["---".to_owned(); head.len()]));
    rows.iter().for_each(|row| out.push_str(&line(row)));
    out.push('\n');
    out
}

fn time(raw: &Value, zone: Tz, now: DateTime<Utc>) -> String {
    let Some(time) = raw.as_str().and_then(shared::utc) else { return String::new() };
    let time = time.with_timezone(&zone);
    let today = time.date_naive() == now.with_timezone(&zone).date_naive();
    time.format(if today { "%-I:%M %p" } else { "%m/%d/%Y, %-I:%M %p" }).to_string()
}

fn period(number: &Value) -> String {
    match int(number) {
        Some(number @ 1..=9) => {
            let ending = ["st", "nd", "rd"].get(number as usize - 1).unwrap_or(&"th");
            format!("{number}{ending} Period")
        }
        Some(number) => format!("Period {number}"),
        None => String::new(),
    }
}

fn height(inches: &Value) -> String {
    int(inches).filter(|inches| *inches > 0).map(|inches| format!("{}' {}\"", inches / 12, inches % 12)).unwrap_or_default()
}

fn weight(pounds: &Value) -> String {
    int(pounds).filter(|pounds| *pounds > 0).map(|pounds| format!("{pounds} lb")).unwrap_or_default()
}

/// The flag for a country as hockey abbreviates it.
fn flag(country: &str) -> String {
    let code = match country {
        "AUS" => "AU",
        "AUT" => "AT",
        "BLR" => "BY",
        "CAN" => "CA",
        "CZE" => "CZ",
        "DEN" | "DNK" => "DK",
        "EST" => "EE",
        "FIN" => "FI",
        "FRA" => "FR",
        "GBR" => "GB",
        "GER" | "DEU" => "DE",
        "HUN" => "HU",
        "ITA" => "IT",
        "JPN" => "JP",
        "KAZ" => "KZ",
        "KOR" => "KR",
        "LAT" | "LVA" => "LV",
        "LTU" => "LT",
        "NED" | "NLD" => "NL",
        "NOR" => "NO",
        "POL" => "PL",
        "RUS" => "RU",
        "SLO" | "SVN" => "SI",
        "SUI" | "CHE" => "CH",
        "SVK" => "SK",
        "SWE" => "SE",
        "UKR" => "UA",
        "USA" => "US",
        _ => return String::new(),
    };
    code.chars().filter_map(|letter| char::from_u32(0x1F1E6 + u32::from(letter) - u32::from('A'))).collect()
}

fn birthplace(player: &Value) -> String {
    let country = show(&player["birthCountry"]);
    let land = format!("{country} {}", flag(&country)).trim().to_owned();
    [word(&player["birthCity"]), land].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

fn age(born: &str, today: NaiveDate) -> Option<u32> {
    today.years_since(born.parse().ok()?)
}

fn season(id: &Value) -> String {
    let id = show(id);
    if id.len() == 8 && id.is_ascii() { format!("{}-{}", &id[2..4], &id[6..]) } else { id }
}

// ---- Games ----

fn score(team: &Value) -> Option<i64> {
    int(&team["score"])
}

/// The state of a game beside its title.
fn standing(game: &Value) -> String {
    let period = period(&game["periodDescriptor"]["number"]);
    match ui::text(game, "gameState") {
        "FUT" => String::new(),
        "PRE" => "Pre-Game".into(),
        "CRIT" if game["otInUse"] == true => format!("Overtime: {period}"),
        "LIVE" | "CRIT" => period,
        _ => "Final".into(),
    }
}

fn when(game: &Value, zone: Tz, now: DateTime<Utc>) -> String {
    let (left, start) = (show(&game["clock"]["timeRemaining"]), time(&game["startTimeUTC"], zone, now));
    if game["clock"]["inIntermission"] == true {
        format!("Intermission: {left}")
    } else if !left.is_empty() {
        format!("{left} remaining")
    } else if matches!(ui::text(game, "gameState"), "FUT" | "PRE") {
        format!("{start} Game Start")
    } else {
        start
    }
}

/// What the page of a game needs from the list it was opened from.
fn game_screen(game: &Value) -> Value {
    let tickets = if game["gameState"] == "FUT" { shared::picture(&game["ticketsLink"]) } else { String::new() };
    json!({"s": "game", "id": int(&game["id"]), "center": page(&game["gameCenterLink"]), "tickets": tickets, "recap": page(&game["threeMinRecap"])})
}

fn game_links(view: &mut View, screen: &Value) -> Vec<String> {
    [("center", "Open in Game Center"), ("tickets", "Find Tickets"), ("recap", "Three Min Recap")]
        .into_iter()
        .filter(|(key, _)| !ui::text(screen, key).is_empty())
        .map(|(key, title)| view.action(title, "open", ui::text(screen, key)))
        .collect()
}

fn game_actions(view: &mut View, game: &Value) -> Vec<String> {
    let screen = game_screen(game);
    let mut actions = if screen["id"].is_i64() { vec![view.action("Show Game", "push", screen.clone())] } else { vec![] };
    actions.extend(game_links(view, &screen));
    actions
}

fn scores(state: &mut Value, board: &Value, wishes: &Wishes, now: DateTime<Utc>) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let (mut view, mut sections) = (View::default(), vec![]);
    let today = now.with_timezone(&wishes.zone).date_naive();
    let day = |game: &Value| game["startTimeUTC"].as_str().and_then(shared::utc).map(|time| time.with_timezone(&wishes.zone).date_naive());
    let games: Vec<&Value> = list(&board["gamesByDate"]).iter().flat_map(|date| list(&date["games"])).take(200).collect();
    let mine = |game: &Value| [&game["homeTeam"], &game["awayTeam"]].iter().any(|team| team["abbrev"] == wishes.team.as_str());
    type Group<'a> = (&'a str, &'a dyn Fn(&Value) -> bool);
    let groups: [Group; 4] = [
        ("Favorite Team", &|game| day(game) == Some(today) && mine(game)),
        ("Today's Games", &|game| day(game) == Some(today)),
        ("Earlier this week", &|game| day(game).is_some_and(|day| day < today)),
        ("Later this week", &|game| day(game).is_some_and(|day| day > today)),
    ];
    for (title, belongs) in groups {
        let mut rows = vec![];
        for game in games.iter().filter(|game| belongs(game)) {
            let (away, home) = (&game["awayTeam"], &game["homeTeam"]);
            let name = format!("{} @ {}", word(&away["name"]), word(&home["name"]));
            if !shared::matches(&format!("{name} {} {}", show(&away["abbrev"]), show(&home["abbrev"])), &query) {
                continue;
            }
            let side = |team: &Value| format!("{} {}", show(&team["abbrev"]), show(&team["score"])).trim().to_owned();
            let facts = [when(game, wishes.zone, now), side(away), "vs".into(), side(home)];
            let actions = game_actions(&mut view, game);
            rows.push(shared::row(&format!("{title}-{}", show(&game["id"])), &name, &standing(game), &facts, &actions));
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", if query.is_empty() { "No games this week" } else { "No such game" }, "", &[]));
    }
    shared::finish(state, view, "NHL Scores", ui::node("List", json!({"searchBarPlaceholder": "Filter games"}), sections))
}

// ---- One game ----

const LABELS: [(&str, &str); 19] = [
    ("sog", "Shots on Goal"),
    ("faceoffWinningPctg", "Faceoff Winning Percentage"),
    ("faceoffWins", "Faceoff Wins"),
    ("powerPlay", "Power Play"),
    ("powerPlayPctg", "Power Play Percentage"),
    ("ppPctg", "Power Play Percentage"),
    ("pkPctg", "Penalty Kill Percentage"),
    ("goalsForPerGamePlayed", "Goals For Per Game"),
    ("goalsAgainstPerGamePlayed", "Goals Against Per Game"),
    ("ppPctgRank", "Power Play Rank"),
    ("pkPctgRank", "Penalty Kill Rank"),
    ("faceoffWinningPctgRank", "Faceoff Win Percentage Rank"),
    ("goalsForPerGamePlayedRank", "Goals For Rank"),
    ("goalsAgainstPerGamePlayedRank", "Goals Against Rank"),
    ("pim", "Penalty Minutes"),
    ("hits", "Hits"),
    ("blockedShots", "Blocked Shots"),
    ("giveaways", "Giveaways"),
    ("takeaways", "Takeaways"),
];

fn stat(category: &str, value: &Value) -> String {
    if category.ends_with("Pctg") {
        percent(value, 2)
    } else if value.is_number() {
        number(value)
    } else {
        ui::escape_markdown(&number(value))
    }
}

/// The numbers of both teams side by side: of this game, or of the season before it.
fn comparison(rail: &Value, game: &Value, before: bool) -> String {
    let line = |(key, label): &(&str, &str)| {
        let (away, home) = if before {
            (&rail["teamSeasonStats"]["awayTeam"][*key], &rail["teamSeasonStats"]["homeTeam"][*key])
        } else {
            let found = list(&rail["teamGameStats"]).iter().find(|row| row["category"] == *key)?;
            (&found["awayValue"], &found["homeValue"])
        };
        (!home.is_null()).then(|| vec![stat(key, away), (*label).to_owned(), stat(key, home)])
    };
    let rows: Vec<Vec<String>> = LABELS.iter().filter_map(line).collect();
    if rows.is_empty() {
        return "No data available\n\n".into();
    }
    table(&[&md(&game["awayTeam"]["abbrev"]), "", &md(&game["homeTeam"]["abbrev"])], &rows)
}

fn team_name(team: &Value) -> String {
    let name = md(&team["commonName"]);
    format!("{} {}", md(&team["abbrev"]), if name.is_empty() { md(&team["name"]) } else { name })
}

/// Goals or shots by period with their sum.
fn by_period(periods: &Value, game: &Value) -> String {
    let periods: Vec<&Value> = list(periods).iter().take(12).collect();
    if periods.is_empty() {
        return "No data available\n\n".into();
    }
    let numbers: Vec<String> = (1..=periods.len()).map(|number| number.to_string()).collect();
    let mut head = vec![""];
    head.extend(numbers.iter().map(String::as_str));
    head.push("T");
    let row = |side: &str, team: &Value| {
        let total: i64 = periods.iter().filter_map(|period| int(&period[side])).fold(0, i64::saturating_add);
        let mut cells = vec![team_name(team)];
        cells.extend(periods.iter().map(|period| number(&period[side])));
        cells.push(total.to_string());
        cells
    };
    table(&head, &[row("away", &game["awayTeam"]), row("home", &game["homeTeam"])])
}

fn goals(game: &Value) -> String {
    let mut out = "## Scoring\n\n".to_owned();
    for part in list(&game["summary"]["scoring"]).iter().take(12) {
        out.push_str(&format!("### {}\n\n", period(&part["periodDescriptor"]["number"])));
        let goals = list(&part["goals"]);
        if goals.is_empty() {
            out.push_str("No goals this period.\n");
        }
        for goal in goals.iter().take(40) {
            let result = format!("{} - {}", number(&goal["awayScore"]), number(&goal["homeScore"]));
            let clip = shared::picture(&goal["highlightClipSharingUrl"]);
            let result = if clip.is_empty() || clip.contains([')', '(']) { result } else { format!("[{result}]({clip})") };
            let kind = md(&goal["shotType"]);
            let mut line = format!("- {} | **{result}** | `{}`", md(&goal["teamAbbrev"]), show(&goal["timeInPeriod"]).replace('`', ""));
            if !kind.is_empty() {
                line.push_str(&format!(" | {kind}"));
            }
            line.push_str(&format!(" | {} {} ({})", md(&goal["firstName"]), md(&goal["lastName"]), number(&goal["goalsToDate"])));
            if goal["strength"] == "pp" {
                line.push_str(" PPG");
            }
            let assists: Vec<String> = list(&goal["assists"]).iter().take(2).map(|assist| format!("A: {} ({})", md(&assist["name"]), number(&assist["assistsToDate"]))).collect();
            if !assists.is_empty() {
                line.push_str(&format!(" | {}", assists.join(", ")));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

fn penalties(game: &Value) -> String {
    let mut out = "## Penalties\n\n".to_owned();
    for part in list(&game["summary"]["penalties"]).iter().take(12) {
        out.push_str(&format!("### {}\n\n", period(&part["periodDescriptor"]["number"])));
        let penalties = list(&part["penalties"]);
        if penalties.is_empty() {
            out.push_str("No penalties this period.\n");
        }
        for penalty in penalties.iter().take(60) {
            // A penalty of the bench has no player, and one for delaying the game has no victim.
            let player = |key: &str| {
                let name = person(&penalty[key]);
                ui::escape_markdown(&if name.is_empty() { word(&penalty[key]) } else { name })
            };
            let (by, against) = (player("committedByPlayer"), player("drawnBy"));
            out.push_str(&format!(
                "- {} | `{}` | {} ({}:00) - {}{}\n",
                md(&penalty["teamAbbrev"]),
                show(&penalty["timeInPeriod"]).replace('`', ""),
                if by.is_empty() { "Bench" } else { &by },
                number(&penalty["duration"]),
                md(&penalty["descKey"]).replace("\\-", " "),
                if against.is_empty() { String::new() } else { format!(" against {against}") },
            ));
        }
        out.push('\n');
    }
    out
}

fn stars(game: &Value) -> String {
    let stars: Vec<&Value> = list(&game["summary"]["threeStars"]).iter().take(3).collect();
    if stars.is_empty() {
        return String::new();
    }
    let photos: Vec<String> = stars.iter().map(|star| shared::picture(&star["headshot"])).filter(|link| !link.is_empty() && !link.contains([')', '('])).map(|link| format!("![]({link})")).collect();
    let rows: Vec<Vec<String>> = stars
        .iter()
        .map(|star| {
            let numbers = if star["position"] == "G" {
                format!("GAA: {} SV%: {}", decimal(&star["goalsAgainstAverage"], 2), percent(&star["savePctg"], 1))
            } else {
                format!("G: {} A: {} P: {}", number(&star["goals"]), number(&star["assists"]), number(&star["points"]))
            };
            let player = [md(&star["teamAbbrev"]), ui::escape_markdown(&person(star)), number(&star["sweaterNo"]), md(&star["position"])].join(" • ");
            vec![player, numbers]
        })
        .collect();
    format!("## Stars of the Game\n\n{}\n\n{}", photos.join(" "), table(&["Player", "Stats"], &rows))
}

fn last_ten(rail: &Value, game: &Value) -> String {
    let mut out = "## Last 10 Games\n\n".to_owned();
    for side in ["awayTeam", "homeTeam"] {
        let record = &rail["last10Record"][side];
        out.push_str(&format!("### {}: {}, {}{}\n\n", team_name(&game[side]), number(&record["record"]), show(&record["streakType"]), show(&record["streak"])));
        let results: Vec<String> = list(&record["pastGameResults"])
            .iter()
            .take(10)
            .map(|past| {
                let sign = match ui::text(past, "gameResult") {
                    "W" | "OTW" | "SOW" => "✅",
                    "L" => "❌",
                    "OTL" | "SOL" => "⭕",
                    _ => "",
                };
                format!("{} {sign}", md(&past["opponentAbbrev"]))
            })
            .collect();
        out.push_str(&format!("{}\n\n", results.join(" · ")));
    }
    out
}

fn game_text(game: &Value, rail: &Value, zone: Tz, now: DateTime<Utc>) -> String {
    let (away, home) = (&game["awayTeam"], &game["homeTeam"]);
    let start = format!("{} Game Start", time(&game["startTimeUTC"], zone, now));
    let with = |team: &Value, extra: String| format!("{}{}", team_name(team), if extra.is_empty() { extra } else { format!(" ({extra})") });
    if matches!(ui::text(game, "gameState"), "FUT" | "PRE") {
        return format!(
            "# {} @ {}\n\n{start}\n\n{}## Season Stats\n\n{}",
            with(away, md(&away["record"])),
            with(home, md(&home["record"])),
            last_ten(rail, game),
            comparison(rail, game, true)
        );
    }
    let points = |team: &Value| score(team).map(|score| score.to_string()).unwrap_or_default();
    let clock = &game["clock"];
    let time = if matches!(ui::text(game, "gameState"), "LIVE" | "CRIT") {
        let pause = if clock["inIntermission"] == true { " Intermission" } else { "" };
        format!("{}{pause}: Time Remaining: {} - {start}", period(&game["periodDescriptor"]["number"]), number(&clock["timeRemaining"]))
    } else {
        start
    };
    format!(
        "# {} @ {}\n\n{time}\n\n{}---\n\n{}## Game Stats\n\n{}{}## Line Score\n\n{}## Shots on Goal\n\n{}",
        with(away, points(away)),
        with(home, points(home)),
        goals(game),
        penalties(game),
        comparison(rail, game, false),
        stars(game),
        by_period(&rail["linescore"]["byPeriod"], game),
        by_period(&rail["shotsByPeriod"], game),
    )
}

fn player_link(view: &mut View, name: &str, slug: &str) -> String {
    view.action(&format!("View {name} on Game Center"), "open", format!("{SITE}/player/{}", tezbar_extension_sdk::encode_component(slug)))
}

fn game_page(state: &mut Value, screen: &Value, game: &Value, rail: &Value, zone: Tz) -> Value {
    let mut view = View::default();
    let mut actions = game_links(&mut view, screen);
    for star in list(&game["summary"]["threeStars"]).iter().take(3) {
        actions.push(player_link(&mut view, &person(star), &show(&star["playerId"])));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let root = shared::detail(&game_text(game, rail, zone, Utc::now()), &actions, vec![]);
    shared::finish(state, view, TITLE, root)
}

// ---- Standings ----

const DIVISIONS: [(&str, &str); 4] = [("Eastern", "Atlantic"), ("Eastern", "Metropolitan"), ("Western", "Central"), ("Western", "Pacific")];

fn division<'a>(rows: &'a [Value], conference: &str, division: &str) -> Vec<&'a Value> {
    let mut teams: Vec<&Value> = rows.iter().filter(|team| team["conferenceName"] == conference && team["divisionName"] == division).collect();
    let number = |team: &Value, key: &str| int(&team[key]).unwrap_or(0);
    teams.sort_by_key(|team| (Reverse(number(team, "points")), number(team, "gamesPlayed"), Reverse(number(team, "regulationWins")), Reverse(number(team, "regulationPlusOtWins"))));
    teams
}

fn team_actions(view: &mut View, team: &Value) -> Vec<String> {
    let code = word(&team["teamAbbrev"]);
    let mut actions = vec![];
    if is_team(&code) {
        actions.push(view.action("View Roster", "push", json!({"s": "roster", "team": code, "season": int(&team["seasonId"]), "q": ""})));
        actions.push(view.action("View Schedule", "push", json!({"s": "schedule", "team": code, "q": ""})));
    }
    let name: String = word(&team["teamCommonName"]).to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect();
    actions.push(view.action("Open in Browser", "open", format!("{SITE}/{name}")));
    actions
}

fn favorite(view: &mut View, all: &[Value], indicator: &Value, code: &str) -> Value {
    let Some(team) = all.iter().find(|team| team["teamAbbrev"]["default"] == code) else {
        return shared::row("favorite", "Team not found", code, &[], &[]);
    };
    let among = |key: &str| all.iter().filter(|other| other[key] == team[key]).count();
    let mut facts = vec![
        format!("{}: {}/{}", show(&team["divisionName"]), number(&team["divisionSequence"]), among("divisionName")),
        format!("{}: {}/{}", show(&team["conferenceName"]), number(&team["conferenceSequence"]), among("conferenceName")),
        format!("{} pts", number(&team["points"])),
    ];
    if let Some(place) = int(&team["wildcardSequence"]).filter(|place| *place > 0 && *indicator == true) {
        facts.push(format!("WC: {place}"));
    }
    let left = int(&team["gamesPlayed"]).map_or(0, |played| 82_i64.saturating_sub(played).max(0));
    let actions = team_actions(view, team);
    shared::with_icon(shared::row("favorite", &word(&team["teamName"]), &format!("{left} games remaining"), &facts, &actions), &logo(team))
}

fn logo(team: &Value) -> String {
    shared::picture(&team["teamLogo"])
}

fn standings(state: &mut Value, data: &Value, wishes: &Wishes) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let all = list(&data["standings"]);
    let (mut view, mut sections) = (View::default(), vec![]);
    if !wishes.team.is_empty() && query.is_empty() && !all.is_empty() {
        let row = favorite(&mut view, all, &data["wildCardIndicator"], &wishes.team);
        sections.push(ui::section("Favorite Team", vec![row]));
    }
    for (conference, name) in DIVISIONS {
        let mut rows = vec![];
        for team in division(all, conference, name).into_iter().take(40) {
            let title = word(&team["teamName"]);
            if !shared::matches(&format!("{title} {}", word(&team["teamAbbrev"])), &query) {
                continue;
            }
            let share = decimal(&team["pointPctg"], 3);
            let facts: Vec<String> = [("GP", "gamesPlayed"), ("W", "wins"), ("L", "losses"), ("P", "points"), ("P%", ""), ("RW", "regulationWins"), ("ROW", "regulationPlusOtWins"), ("GF", "goalFor"), ("GA", "goalAgainst"), ("GD", "goalDifferential")]
                .iter()
                .map(|(short, key)| format!("{short}:{}", if key.is_empty() { share.clone() } else { number(&team[*key]) }))
                .collect();
            let actions = team_actions(&mut view, team);
            rows.push(shared::with_icon(shared::row(&word(&team["teamAbbrev"]), &title, "", &facts, &actions), &logo(team)));
        }
        if !rows.is_empty() {
            sections.push(ui::section(&format!("{conference}: {name}"), rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", if query.is_empty() { "No standings yet" } else { "No such team" }, "", &[]));
    }
    shared::finish(state, view, "NHL Standings", ui::node("List", json!({"searchBarPlaceholder": "Filter teams"}), sections))
}

// ---- Schedule ----

/// The months from October to May: first the current one and what follows, then the past ones.
fn months(today: NaiveDate) -> Vec<(i32, u32)> {
    let start = if today.month() >= 7 { today.year() } else { today.year().saturating_sub(1) };
    let mut months: Vec<(i32, u32)> = (10..=12).map(|month| (start, month)).chain((1..=5).map(|month| (start.saturating_add(1), month))).collect();
    if let Some(at) = months.iter().position(|month| *month == (today.year(), today.month())) {
        months.rotate_left(at);
    }
    months
}

/// The title and the line below it for a day with a game.
fn cell(day: u32, game: &Value, team: &str, zone: Tz) -> (String, String) {
    let home = game["homeTeam"]["abbrev"] == team;
    let (us, them) = if home { (&game["homeTeam"], &game["awayTeam"]) } else { (&game["awayTeam"], &game["homeTeam"]) };
    let title = format!("{day:02} {} {}", if home { "vs" } else { "@" }, show(&them["abbrev"]));
    match (score(us), score(them)) {
        (Some(ours), Some(theirs)) => {
            let result = match ours.cmp(&theirs) {
                std::cmp::Ordering::Greater => " (W)",
                std::cmp::Ordering::Less => " (L)",
                std::cmp::Ordering::Equal => "",
            };
            (format!("{title}{result}"), format!("{}-{}", number(&game["homeTeam"]["score"]), number(&game["awayTeam"]["score"])))
        }
        _ => {
            let start = game["startTimeUTC"].as_str().and_then(shared::utc);
            (title, start.map(|time| time.with_timezone(&zone).format("%-I:%M %p").to_string()).unwrap_or_default())
        }
    }
}

fn schedule(state: &mut Value, team: &str, loaded: &[((i32, u32), Arc<Value>)], zone: Tz) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let (mut view, mut sections, blank) = (View::default(), vec![], art::uri(8, 8, ""));
    for ((year, month), data) in loaded {
        let Some(first) = NaiveDate::from_ymd_opt(*year, *month, 1) else { continue };
        let name = first.format("%B %Y").to_string();
        let empty = |id: String, title: &str| ui::node("Grid.Item", json!({"id": id, "title": title, "content": blank, "actionIds": []}), vec![]);
        let mut cells = vec![];
        if query.is_empty() {
            // The columns are the days of the week from Sunday on.
            cells.extend((0..first.weekday().num_days_from_sunday()).map(|at| empty(format!("{name}-before-{at}"), "")));
        }
        for date in first.iter_days().take_while(|date| date.month() == *month) {
            let game = list(&data["games"]).iter().find(|game| game["gameDate"] == date.to_string());
            let Some(game) = game else {
                if query.is_empty() {
                    cells.push(empty(date.to_string(), &format!("{:02}", date.day())));
                }
                continue;
            };
            let (title, below) = cell(date.day(), game, team, zone);
            let other = if game["homeTeam"]["abbrev"] == team { &game["awayTeam"] } else { &game["homeTeam"] };
            if !shared::matches(&format!("{title} {} {} {name}", word(&other["placeName"]), word(&other["commonName"])), &query) {
                continue;
            }
            let actions = game_actions(&mut view, game);
            let content = Some(shared::picture(&other["logo"])).filter(|link| !link.is_empty()).unwrap_or_else(|| blank.clone());
            cells.push(ui::node("Grid.Item", json!({"id": date.to_string(), "title": title, "subtitle": below, "content": content, "actionIds": actions}), vec![]));
        }
        if !cells.is_empty() {
            sections.push(ui::node("Grid.Section", json!({"title": name}), cells));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("Grid.EmptyView", "No such game", "Search for a team, a city or a month.", &[]));
    }
    let props = json!({"columns": 7, "searchBarPlaceholder": format!("Search schedule for {team}"), "searchText": query, "filtering": false, "__hasServerSearch": true});
    shared::finish(state, view, &format!("{team} Schedule"), ui::node("Grid", props, sections))
}

// ---- Players ----

fn player_row(view: &mut View, player: &Value) -> Option<Value> {
    let id = int(&player["playerId"]).or_else(|| int(&player["id"])).filter(|id| *id > 0)?;
    let name = person(player);
    let mut facts = vec![birthplace(player)];
    let last = show(&player["lastSeasonId"]);
    if last.len() == 8 && last.is_ascii() {
        facts.push(format!("Last Played: {}", &last[4..]));
    }
    facts.extend([height(&player["heightInInches"]), weight(&player["weightInPounds"])]);
    let shirt = show(&player["sweaterNumber"]);
    let about = [show(&player["teamAbbrev"]), if shirt.is_empty() { shirt } else { format!("#{shirt}") }, show(&player["positionCode"])];
    let about: Vec<String> = about.into_iter().filter(|text| !text.is_empty()).collect();
    let actions = [view.action(&format!("View {name}"), "push", json!({"s": "player", "id": id})), player_link(view, &name, &id.to_string())];
    let photo = shared::picture(&player["headshot"]);
    let old = format!("https://assets.nhle.com/mugs/nhl/{last}/{}/{id}.png", show(&player["lastTeamAbbrev"]));
    let icon = if photo.is_empty() && last.len() == 8 { shared::picture(&json!(old)) } else { photo };
    Some(shared::with_icon(shared::row(&id.to_string(), &name, &about.join(", "), &facts, &actions), &icon))
}

fn players(state: &mut Value, title: &str, groups: &[(&str, &Value)]) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let (mut view, mut sections) = (View::default(), vec![]);
    for (name, players) in groups {
        let found = list(players).iter().take(100).filter(|player| shared::matches(&format!("{} {}", person(player), show(&player["teamAbbrev"])), &query));
        let rows: Vec<Value> = found.filter_map(|player| player_row(&mut view, player)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(name, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No players found", "Check the spelling of the name.", &[]));
    }
    shared::finish(state, view, title, ui::node("List", json!({"searchBarPlaceholder": "Filter players"}), sections))
}

fn is_goalie(player: &Value) -> bool {
    player["position"] == "G"
}

/// One line of numbers for a season or a whole career.
fn numbers(player: &Value, stats: &Value, title: &str) -> String {
    if !stats.is_object() {
        return String::new();
    }
    let plain = |keys: &[&str]| -> Vec<String> { keys.iter().map(|key| number(&stats[*key])).collect() };
    let table = if is_goalie(player) {
        let mut row = plain(&["gamesPlayed", "wins", "losses", "shutouts"]);
        row.extend([decimal(&stats["goalsAgainstAvg"], 3), percent(&stats["savePctg"], 2)]);
        table(&["GP", "W", "L", "SO", "GAA", "SV%"], &[row])
    } else {
        table(&["GP", "G", "A", "P", "+/-"], &[plain(&["gamesPlayed", "goals", "assists", "points", "plusMinus"])])
    };
    format!("**{title}**\n\n{table}")
}

fn joined(row: &Value, keys: &[&str]) -> String {
    keys.iter().map(|key| number(&row[*key])).collect::<Vec<_>>().join("/")
}

fn last_five(player: &Value) -> String {
    let games: Vec<&Value> = list(&player["last5Games"]).iter().take(5).collect();
    if games.is_empty() {
        return String::new();
    }
    let game = |game: &Value| {
        let place = if game["homeRoadFlag"] == "H" { "vs" } else { "@" };
        let decision = md(&game["decision"]);
        let mut text = format!("{} {place} {}", md(&game["gameDate"]), md(&game["opponentAbbrev"]));
        if let Some(id) = int(&game["gameId"]) {
            text = format!("[{text}]({SITE}/gamecenter/{id})");
        }
        if decision.is_empty() { text } else { format!("{text} ({decision})") }
    };
    let rows: Vec<Vec<String>> = games
        .iter()
        .map(|row| {
            if is_goalie(player) {
                vec![game(row), joined(row, &["shotsAgainst", "goalsAgainst"]), percent(&row["savePctg"], 2), number(&row["toi"])]
            } else {
                vec![game(row), joined(row, &["goals", "assists", "points", "plusMinus"]), joined(row, &["pim", "powerPlayGoals", "shorthandedGoals"]), joined(row, &["shifts", "toi"])]
            }
        })
        .collect();
    let head: [&str; 4] = if is_goalie(player) { ["Date", "SA/GA", "SV%", "TOI"] } else { ["Date", "G/A/P/+-", "PIM/PPG/SHG", "SHIFT/TOI"] };
    format!("## Last 5 Games\n\n{}", table(&head, &rows))
}

/// All seasons, the newest first. Only for players who have reached the NHL or the AHL.
fn career(player: &Value) -> String {
    let seasons = list(&player["seasonTotals"]);
    if !seasons.iter().any(|row| row["leagueAbbrev"] == "NHL" || row["leagueAbbrev"] == "AHL") {
        return String::new();
    }
    let rows: Vec<Vec<String>> = seasons
        .iter()
        .rev()
        .take(120)
        .map(|row| {
            let mut cells = vec![format!("{} {}, {}", season(&row["season"]), md(&row["leagueAbbrev"]), md(&row["teamName"]))];
            if is_goalie(player) {
                cells.extend([
                    joined(row, &["gamesPlayed", "gamesStarted"]),
                    joined(row, &["wins", "losses", "ties"]),
                    format!("{}/{}/{}", number(&row["shotsAgainst"]), decimal(&row["goalsAgainstAvg"], 2), percent(&row["savePctg"], 2)),
                ]);
            } else {
                cells.extend([
                    joined(row, &["gamesPlayed", "goals", "assists", "points", "plusMinus"]),
                    joined(row, &["pim", "powerPlayGoals", "shorthandedGoals"]),
                    format!("{}/{}/{}", number(&row["shots"]), percent(&row["shootingPctg"], 2), percent(&row["faceoffWinningPctg"], 2)),
                ]);
            }
            cells
        })
        .collect();
    let head: [&str; 4] = if is_goalie(player) { ["Season/League", "GP/GS", "W/L/T", "SA/GAA/SV%"] } else { ["Season/League", "GP/G/A/P/+-", "PIM/PPG/SHG", "S/S%/FO%"] };
    format!("## Career\n\n{}", table(&head, &rows))
}

fn awards(player: &Value) -> String {
    let awards = list(&player["awards"]);
    if awards.is_empty() {
        return String::new();
    }
    let mut out = "## Awards\n\n".to_owned();
    for award in awards.iter().take(40) {
        let rows: Vec<Vec<String>> = list(&award["seasons"])
            .iter()
            .take(40)
            .map(|row| {
                let id = show(&row["seasonId"]);
                let years = if id.len() == 8 && id.is_ascii() { format!("{}-{}", &id[..4], &id[4..]) } else { id };
                vec![years, number(&row["gamesPlayed"]), number(&row["plusMinus"])]
            })
            .collect();
        out.push_str(&table(&[&md(&award["trophy"]), "GP", "+/-"], &rows));
    }
    out
}

fn facts(player: &Value, today: NaiveDate) -> Vec<Value> {
    let trophies: Vec<String> = list(&player["awards"])
        .iter()
        .take(40)
        .map(|award| {
            let name = word(&award["trophy"]).replace("Trophy", "").replace("Award", "").trim().to_owned();
            match list(&award["seasons"]).len() {
                0 | 1 => name,
                times => format!("{name} ×{times}"),
            }
        })
        .collect();
    let born = show(&player["birthDate"]);
    let years = (player["isActive"] == true).then(|| age(&born, today)).flatten();
    let draft = &player["draftDetails"];
    let mut out: Vec<Value> = shared::tags(PANEL, "Awards", &trophies).into_iter().collect();
    out.extend(shared::labels(
        PANEL,
        &[
            ("Birthplace", birthplace(player)),
            ("Height", height(&player["heightInInches"])),
            ("Weight", weight(&player["weightInPounds"])),
            ("Birthdate", years.map_or(born.clone(), |years| format!("{born} (Age: {years})"))),
            (if is_goalie(player) { "Catches" } else { "Shoots" }, show(&player["shootsCatches"])),
            ("Draft", if draft.is_object() { format!("{}, {} ({} Overall), R{}, P{}", number(&draft["year"]), number(&draft["teamAbbrev"]), number(&draft["overallPick"]), number(&draft["round"]), number(&draft["pickInRound"])) } else { String::new() }),
        ],
    ));
    out
}

fn player_text(player: &Value, story: &Value) -> String {
    let shirt = int(&player["sweaterNumber"]).map(|number| format!(" #{number}")).unwrap_or_default();
    let mut out = format!("# {}{shirt}, {}\n\n", ui::escape_markdown(&person(player)), md(&player["position"]));
    for photo in ["headshot", "heroImage"].map(|key| shared::picture(&player[key])) {
        if !photo.is_empty() && !photo.contains(['(', ')']) {
            out.push_str(&format!("![]({photo})\n\n"));
        }
    }
    let honours = [("inHHOF", "Member of the Hockey Hall of Fame"), ("inTop100AllTime", "One of the 100 Greatest NHL Players")];
    for (_, text) in honours.iter().filter(|(key, _)| int(&player[*key]) == Some(1) || player[*key] == true) {
        out.push_str(&format!("🏅 {text}\n\n"));
    }
    let featured = &player["featuredStats"];
    let year: String = show(&featured["season"]).chars().skip(4).collect();
    out.push_str(&numbers(player, &featured["regularSeason"]["subSeason"], &format!("{year} Season Stats")));
    out.push_str(&numbers(player, &featured["regularSeason"]["career"], "Career"));
    out.push_str(&numbers(player, &featured["playoffs"]["subSeason"], &format!("{year} Playoffs")));
    out.push_str(&numbers(player, &featured["playoffs"]["career"], "Career Playoffs"));
    out.push_str(&last_five(player));
    out.push_str(&career(player));
    out.push_str(&awards(player));
    // The biography is Markdown of the NHL's editors.
    let story = ui::bounded(ui::text(&story["items"][0]["fields"], "biography"), 20_000);
    if !story.trim().is_empty() {
        out.push_str(&format!("## Biography\n\n{}\n", ui::escape_markdown(&story).replace("\\*\\*", "**")));
    }
    out
}

fn player_page(state: &mut Value, player: &Value, story: &Value) -> Value {
    let mut view = View::default();
    let slug = show(&player["playerSlug"]);
    let slug = if slug.is_empty() { show(&player["playerId"]) } else { slug };
    let actions = [player_link(&mut view, &person(player), &slug)];
    let root = shared::detail(&player_text(player, story), &actions, facts(player, Local::now().date_naive()));
    shared::finish(state, view, TITLE, root)
}

// ---- Screens ----

fn search_address(screen: &Value) -> String {
    let pattern = format!("{}*", ui::text(screen, "name"));
    let mut query = vec![("culture", "en-us"), ("limit", "100"), ("q", pattern.as_str())];
    // The service finds everybody only when it is not asked for either kind.
    if screen["active"] == true {
        query.push(("active", "true"));
    }
    shared::address(SEARCH, &query)
}

async fn draw(state: &mut Value, wishes: &Wishes, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let team = ui::text(&screen, "team");
    Ok(match ui::text(&screen, "s") {
        "scores" => {
            let board = nhl("scoreboard/now", fresh).await?;
            scores(state, &board, wishes, Utc::now())
        }
        "standings" => {
            let data = nhl(&format!("standings/{}", Utc::now().format("%Y-%m-%d")), fresh).await?;
            standings(state, &data, wishes)
        }
        "game" => {
            let id = int(&screen["id"]).ok_or("That game has no page")?;
            let (landing, rail) = (format!("gamecenter/{id}/landing"), format!("gamecenter/{id}/right-rail"));
            let (game, rail) = tokio::try_join!(nhl(&landing, fresh), nhl(&rail, fresh))?;
            game_page(state, &screen, &game, &rail, wishes.zone)
        }
        "roster" => {
            let season = int(&screen["season"]).map_or("current".into(), |season| season.to_string());
            let roster = nhl(&format!("roster/{team}/{season}"), fresh).await?;
            players(state, &format!("{team} Roster"), &[("Forwards", &roster["forwards"]), ("Defensemen", &roster["defensemen"]), ("Goalies", &roster["goalies"])])
        }
        "schedule" => {
            let loads = months(Local::now().date_naive()).into_iter().map(|(year, month)| async move {
                Ok::<_, String>(((year, month), nhl(&format!("club-schedule/{team}/month/{year}-{month:02}"), fresh).await?))
            });
            let loaded = try_join_all(loads).await?;
            schedule(state, team, &loaded, wishes.zone)
        }
        "player" => {
            let id = int(&screen["id"]).ok_or("That player has no page")?;
            let route = format!("player/{id}/landing");
            let story = shared::address(STORIES, &[("tags.slug", &format!("playerid-{id}"))]);
            // Many players have no biography, and a page without it is still a page.
            let (player, story) = tokio::join!(nhl(&route, fresh), load(story, fresh));
            player_page(state, &*player?, &story.unwrap_or_default())
        }
        _ => {
            if ui::text(&screen, "name").is_empty() {
                return Ok(shared::notice(state, View::default(), "Search Players", "Enter the name of a player to search for.", &[]));
            }
            let found = load(search_address(&screen), fresh).await?;
            players(state, "Search Players", &[("Players", &found)])
        }
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let wishes = Wishes::read(&payload["preferences"]);
    let values = &payload["argumentValues"];
    let root = match command {
        "nhlScores" => json!({"s": "scores", "q": ""}),
        "nhlStandings" => json!({"s": "standings", "q": ""}),
        _ => json!({"s": "search", "q": "", "name": ui::clean_line(ui::text(values, "name"), 100), "active": ui::text(values, "playerType") != "false"}),
    };
    let fresh = match shared::step(ctx, op, payload, state, root).await? {
        shared::Step::Done(reply) => return Ok(reply),
        shared::Step::Show(fresh) => fresh,
        shared::Step::Other => false,
    };
    match draw(state, &wishes, fresh).await {
        Ok(view) => Ok(view),
        Err(error) => Ok(shared::failed(state, TITLE, &error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn settings_have_safe_defaults() {
        for (team, expected) in [("UHC", "UTA"), ("PIT", "PIT"), ("default", ""), ("../x", ""), ("", "")] {
            assert_eq!(Wishes::read(&json!({"team": team})).team, expected);
        }
        assert_eq!(Wishes::read(&json!({"timezone": "America/Denver"})).zone, Tz::America__Denver);
        assert_eq!(Wishes::read(&json!(null)).zone, Tz::America__New_York);
    }

    #[test]
    fn times_follow_the_chosen_zone() {
        let start = json!("2026-12-26T23:00:00Z");
        assert_eq!(time(&start, Tz::America__New_York, at("2026-12-26T15:00:00Z")), "6:00 PM");
        assert_eq!(time(&start, Tz::America__Los_Angeles, at("2026-12-26T03:00:00Z")), "12/26/2026, 3:00 PM");
        assert_eq!(time(&json!("soon"), Tz::America__New_York, Utc::now()), "");
    }

    #[test]
    fn states_of_a_game() {
        let game = |state: &str, number: i64| json!({"gameState": state, "periodDescriptor": {"number": number}, "otInUse": true});
        for (state, number, expected) in [("OFF", 3, "Final"), ("FUT", 1, ""), ("PRE", 1, "Pre-Game"), ("LIVE", 2, "2nd Period"), ("CRIT", 4, "Overtime: 4th Period"), ("NEW", 11, "Final")] {
            assert_eq!(standing(&game(state, number)), expected);
        }
        assert_eq!((period(&json!(1)), period(&json!(3)), period(&json!(12)), period(&json!(null))), ("1st Period".into(), "3rd Period".into(), "Period 12".into(), String::new()));
        let mut live = game("LIVE", 1);
        live["clock"] = json!({"timeRemaining": "05:12", "inIntermission": false});
        assert_eq!(when(&live, Tz::America__New_York, Utc::now()), "05:12 remaining");
        live["clock"]["inIntermission"] = json!(true);
        assert_eq!(when(&live, Tz::America__New_York, Utc::now()), "Intermission: 05:12");
    }

    #[test]
    fn the_season_starts_with_the_current_month() {
        let months = |date: &str| super::months(date.parse().unwrap());
        assert_eq!(months("2026-12-25")[..4], [(2026, 12), (2027, 1), (2027, 2), (2027, 3)]);
        assert_eq!(months("2026-12-25")[6..], [(2026, 10), (2026, 11)]);
        assert_eq!(months("2027-05-01")[0], (2027, 5));
        // In summer there is no current month: the next season, or in June the last one.
        assert_eq!((months("2027-08-01")[0], months("2027-06-15")[0]), ((2027, 10), (2026, 10)));
    }

    #[test]
    fn days_with_a_game_show_the_result_for_the_team() {
        let game = |away: Value, home: Value| json!({"startTimeUTC": "2026-12-03T01:00:00Z", "awayTeam": {"abbrev": "PIT", "score": away}, "homeTeam": {"abbrev": "STL", "score": home}});
        let zone = Tz::America__New_York;
        assert_eq!(cell(2, &game(json!(3), json!(2)), "PIT", zone), ("02 @ STL (W)".into(), "2-3".into()));
        assert_eq!(cell(2, &game(json!(3), json!(0)), "STL", zone), ("02 vs PIT (L)".into(), "0-3".into()));
        assert_eq!(cell(2, &game(json!(null), json!(null)), "STL", zone), ("02 vs PIT".into(), "8:00 PM".into()));
    }

    #[test]
    fn divisions_are_ordered_by_points_then_games() {
        let team = |name: &str, points: i64, played: i64, wins: i64| json!({"conferenceName": "Eastern", "divisionName": "Atlantic", "n": name, "points": points, "gamesPlayed": played, "regulationWins": wins});
        let rows = [team("c", 40, 30, 10), team("b", 40, 30, 12), team("a", 40, 29, 1), team("d", 50, 35, 1)];
        let names: Vec<&str> = division(&rows, "Eastern", "Atlantic").into_iter().map(|team| ui::text(team, "n")).collect();
        assert_eq!(names, ["d", "a", "b", "c"]);
        assert!(division(&rows, "Western", "Atlantic").is_empty());
    }

    #[test]
    fn numbers_stand_under_their_own_team() {
        let game = json!({"awayTeam": {"abbrev": "OTT"}, "homeTeam": {"abbrev": "CHI"}});
        let rail = json!({"teamGameStats": [{"category": "hits", "awayValue": 25, "homeValue": 29}, {"category": "powerPlayPctg", "awayValue": 0.2, "homeValue": 0.0}, {"category": "new", "awayValue": 1, "homeValue": 2}]});
        let text = comparison(&rail, &game, false);
        assert!(text.contains("| OTT |  | CHI |") && text.contains("| 25 | Hits | 29 |") && text.contains("| 20.00% | Power Play Percentage | 0.00% |") && !text.contains("new"), "{text}");
        let season = json!({"teamSeasonStats": {"awayTeam": {"goalsForPerGamePlayed": 3.11, "ppPctgRank": 25}, "homeTeam": {"goalsForPerGamePlayed": 3.32, "ppPctgRank": 14}}});
        let text = comparison(&season, &game, true);
        assert!(text.contains("| 3.11 | Goals For Per Game | 3.32 |") && text.contains("| 25 | Power Play Rank | 14 |"), "{text}");
        assert!(comparison(&json!(null), &game, true).starts_with("No data"));
        assert!(by_period(&json!([{"away": 2, "home": 0}, {"away": 1, "home": 4}]), &game).contains("| 2 | 1 | 3 |"));
    }

    #[test]
    fn small_facts() {
        assert_eq!((height(&json!(71)), height(&json!(null)), weight(&json!(206))), ("5' 11\"".into(), String::new(), "206 lb".into()));
        assert_eq!((flag("CAN"), flag("SUI"), flag("SVK"), flag("X")), ("🇨🇦".into(), "🇨🇭".into(), "🇸🇰".into(), String::new()));
        assert_eq!(birthplace(&json!({"birthCity": {"default": "Omsk"}, "birthCountry": "RUS"})), "Omsk, RUS 🇷🇺");
        let today = "2026-12-25".parse().unwrap();
        assert_eq!((age("1987-08-07", today), age("1987-12-26", today), age("x", today)), (Some(39), Some(38), None));
        assert_eq!((season(&json!(20262027)), season(&json!("жжжж")), season(&json!(null))), ("26-27".into(), "жжжж".into(), String::new()));
        assert_eq!((page(&json!("/video/x")), page(&json!("//evil.example")), page(&json!("https://x"))), (Some("https://www.nhl.com/video/x".into()), None, None));
        assert!(search_address(&json!({"name": "a&b", "active": true})).ends_with("q=a%26b*&active=true"));
        assert!(!search_address(&json!({"name": "x", "active": false})).contains("active"));
    }

    #[test]
    fn empty_answers_still_make_pages() {
        for odd in [json!(null), json!([]), json!("x"), json!({"summary": {"scoring": [5, {"goals": [null]}], "penalties": [{"penalties": [{}]}], "threeStars": [null]}, "awards": [1], "last5Games": [2], "seasonTotals": [{"leagueAbbrev": "NHL"}], "gameState": "OFF"})] {
            assert!(game_text(&odd, &odd, Tz::America__New_York, Utc::now()).starts_with("# "));
            assert!(player_text(&odd, &odd).starts_with("# "));
            let mut state = json!({"nav": [{"q": ""}]});
            let wishes = Wishes::read(&json!({"team": "PIT"}));
            for view in [scores(&mut state.clone(), &odd, &wishes, Utc::now()), standings(&mut state.clone(), &odd, &wishes), players(&mut state, "T", &[("P", &odd)])] {
                assert_eq!(view["root"]["type"], "List");
            }
            assert!(facts(&odd, Local::now().date_naive()).len() <= 4);
        }
    }
}
