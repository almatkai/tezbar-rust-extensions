//! Eurovision Song Contest: contests, entries, votes, wins and countries since 1956.
use crate::shared::{self, count, first, id, int, list, show, Step};
use chrono::{Datelike, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "The Eurovision database";
const API: &str = "https://eurovisionapi.runasp.net/api/senior/contests";
const DAY: Duration = Duration::from_secs(24 * 3600);
const AT_ONCE: usize = 6;
/// Store with a short form of every contest, for the screens that need all of them.
const STORE: &str = "contests";
/// Entries were chosen in 2020, but the contest did not take place.
const CANCELLED: i64 = 2020;

const COUNTRIES: [(&str, &str); 59] = [
    ("AD", "Andorra"), ("AL", "Albania"), ("AM", "Armenia"), ("AN", "Netherlands Antilles"), ("AT", "Austria"),
    ("AU", "Australia"), ("AZ", "Azerbaijan"), ("BA", "Bosnia and Herzegovina"), ("BE", "Belgium"), ("BG", "Bulgaria"),
    ("BY", "Belarus"), ("CH", "Switzerland"), ("CS", "Serbia and Montenegro"), ("CY", "Cyprus"), ("CZ", "Czechia"),
    ("DD", "East Germany"), ("DE", "Germany"), ("DK", "Denmark"), ("EE", "Estonia"), ("ES", "Spain"), ("FI", "Finland"),
    ("FR", "France"), ("GB", "United Kingdom"), ("GB-WLS", "Wales"), ("GE", "Georgia"), ("GR", "Greece"),
    ("HR", "Croatia"), ("HU", "Hungary"), ("IE", "Ireland"), ("IL", "Israel"), ("IS", "Iceland"), ("IT", "Italy"),
    ("KZ", "Kazakhstan"), ("LT", "Lithuania"), ("LU", "Luxembourg"), ("LV", "Latvia"), ("MA", "Morocco"), ("MC", "Monaco"),
    ("MD", "Moldova"), ("ME", "Montenegro"), ("MK", "North Macedonia"), ("MT", "Malta"), ("NL", "Netherlands"),
    ("NO", "Norway"), ("PL", "Poland"), ("PT", "Portugal"), ("RO", "Romania"), ("RS", "Serbia"), ("RU", "Russia"),
    ("SE", "Sweden"), ("SI", "Slovenia"), ("SK", "Slovakia"), ("SM", "San Marino"), ("SU", "Soviet Union"),
    ("TR", "Türkiye"), ("UA", "Ukraine"), ("WLD", "Rest of the World"), ("YU", "Yugoslavia"), ("ZR", "Zaire"),
];
/// Codes of states that do not exist any more have no flag.
const NO_FLAG: [&str; 6] = ["AN", "CS", "DD", "SU", "YU", "ZR"];

/// "SE" as "🇸🇪 Sweden". An unknown code is shown as it is.
fn country(code: &str) -> String {
    let name = COUNTRIES.iter().find(|(known, _)| *known == code).map_or(code, |(_, name)| name);
    let flag: String = match code {
        "WLD" => "🌍".into(),
        "GB-WLS" => "🏴󠁧󠁢󠁷󠁬󠁳󠁿".into(),
        code if code.len() == 2 && !NO_FLAG.contains(&code) && code.bytes().all(|b| b.is_ascii_uppercase()) => {
            code.bytes().filter_map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'A'))).collect()
        }
        _ => String::new(),
    };
    shared::joined(&[flag, name.to_owned()], " ")
}

fn round_name(key: &str) -> String {
    match key {
        "final" => "Final".into(),
        "semifinal" => "Semi-final".into(),
        "semifinal1" => "Semi-final 1".into(),
        "semifinal2" => "Semi-final 2".into(),
        other => shared::capital(&ui::clean_line(other, 40)),
    }
}

fn place(number: i64) -> String {
    let ending = match (number % 10, number % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    let medal = match number {
        1 => "🏆 ",
        2 => "🥈 ",
        3 => "🥉 ",
        _ => "",
    };
    format!("{medal}{number}{ending}")
}

// ---- One contest ----

async fn contest(year: i64, max_age: Duration) -> Result<Arc<Value>, String> {
    shared::cached(&format!("eurovision:{year}"), max_age, async {
        let request = web::Request::get(format!("{API}/{year}")).timeout(25);
        let data = shared::send(SERVICE, request).await?.json()?;
        if data["contestants"].is_array() { Ok(data) } else { Err("The Eurovision database sent an answer without entries".into()) }
    })
    .await
}

fn round<'a>(contest: &'a Value, name: &str) -> &'a Value {
    list(&contest["rounds"]).iter().find(|round| round["name"] == name).unwrap_or(&Value::Null)
}

/// The rounds that took place, in their order on television, the final first.
fn rounds(contest: &Value) -> Vec<String> {
    let mut names: Vec<String> = list(&contest["rounds"])
        .iter()
        .filter(|round| !list(&round["performances"]).is_empty())
        .map(|round| show(&round["name"]))
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_by_key(|name| (name != "final", name.clone()));
    names
}

fn performance<'a>(contest: &'a Value, round_name: &str, entry: &Value) -> Option<&'a Value> {
    let all = list(&round(contest, round_name)["performances"]);
    all.iter().find(|performance| int(&performance["contestantId"]).is_some_and(|id| Some(id) == int(entry)))
}

fn entry<'a>(contest: &'a Value, number: &Value) -> Option<&'a Value> {
    list(&contest["contestants"]).iter().find(|entry| int(&entry["id"]).is_some_and(|id| Some(id) == int(number)))
}

fn score<'a>(performance: &'a Value, name: &str) -> &'a Value {
    list(&performance["scores"]).iter().find(|score| score["name"] == name).unwrap_or(&Value::Null)
}

fn points(performance: &Value, name: &str) -> String {
    int(&score(performance, name)["points"]).map(|points| format!("{points} points")).unwrap_or_default()
}

/// The parts of a contest that the overviews need.
fn slim(contest: &Value) -> Value {
    let entries: Vec<Value> = list(&contest["contestants"])
        .iter()
        .map(|entry| {
            let last = performance(contest, "final", &entry["id"]);
            json!({
                "id": int(&entry["id"]), "country": show(&entry["country"]), "artist": show(&entry["artist"]), "song": show(&entry["song"]),
                "place": last.and_then(|last| int(&last["place"])),
                "points": last.and_then(|last| int(&score(last, "total")["points"])),
            })
        })
        .collect();
    json!({"city": show(&contest["city"]), "country": show(&contest["country"]), "held": !rounds(contest).is_empty(), "entries": entries})
}

fn winners(contest: &Value) -> impl Iterator<Item = &Value> {
    list(&contest["entries"]).iter().filter(|entry| entry["place"] == 1)
}

// ---- All contests ----
//
// The database gives one contest at a time and needs a second or two for each. They are loaded
// in the background, a few at once, and kept. The screens show what is there and fill up.

struct Loader {
    running: bool,
    failed: BTreeSet<i64>,
    reason: String,
}

static LOADER: Mutex<Loader> = Mutex::new(Loader { running: false, failed: BTreeSet::new(), reason: String::new() });

struct All {
    /// Every year of the contest, the newest first.
    years: Vec<i64>,
    known: BTreeMap<i64, Value>,
    loading: bool,
    failed: usize,
    reason: String,
}

async fn load_years(ctx: ExtensionContext, years: Vec<i64>) {
    for (index, some) in years.chunks(AT_ONCE).enumerate() {
        let running: Vec<_> = some.iter().map(|year| tokio::spawn(contest(*year, shared::FRESH))).collect();
        let (mut loaded, mut failed, mut reason) = (vec![], vec![], String::new());
        for (year, task) in some.iter().zip(running) {
            match task.await.unwrap_or_else(|_| Err("The contest could not be read".into())) {
                Ok(data) => loaded.push((*year, json!({"at": Utc::now().timestamp(), "contest": slim(&data)}))),
                Err(error) => {
                    failed.push(*year);
                    reason = error;
                }
            }
        }
        // When the service is down there is no point in asking for the other years.
        let down = index == 0 && loaded.is_empty();
        let saved = sdk::update_store(&ctx, STORE, move |store| {
            for (year, data) in loaded {
                store[year.to_string()] = data;
            }
            Ok(())
        });
        if let Err(error) = saved.await {
            failed = some.to_vec();
            reason = error;
        }
        if let Ok(mut loader) = LOADER.lock() {
            loader.failed.extend(if down { years.clone() } else { failed });
            if !reason.is_empty() {
                loader.reason = reason;
            }
        }
        if down {
            break;
        }
        let _ = ctx.invalidate();
    }
    if let Ok(mut loader) = LOADER.lock() {
        loader.running = false;
    }
    let _ = ctx.invalidate();
}

/// Whether a stored contest should be loaded again. Old results hardly change.
fn outdated(year: i64, stored: &Value, now: i64, this_year: i64) -> bool {
    let days = if year < this_year { 90 } else { 1 };
    !stored["contest"].is_object() || int(&stored["at"]).is_none_or(|at| !(0..days * 24 * 3600).contains(&(now - at)))
}

async fn years(max_age: Duration) -> Result<Vec<i64>, String> {
    let data = shared::get(SERVICE, &format!("{API}/years"), max_age).await?;
    let mut years: Vec<i64> = list(&data).iter().filter_map(int).filter(|year| (1956..2200).contains(year)).collect();
    years.sort_unstable_by(|a, b| b.cmp(a));
    years.dedup();
    if years.is_empty() { Err("The Eurovision database sent no years".into()) } else { Ok(years) }
}

/// What is known of all contests. It starts the loading of the rest.
async fn all(ctx: &ExtensionContext, fresh: bool) -> Result<All, String> {
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let known: BTreeMap<i64, Value> = store
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(year, data)| Some((year.parse().ok()?, data["contest"].is_object().then(|| data["contest"].clone())?)))
        .collect();
    let years = match years(if fresh { shared::FRESH } else { DAY }).await {
        Ok(years) => years,
        Err(reason) if known.is_empty() => return Err(reason),
        Err(_) => known.keys().rev().copied().collect(),
    };
    let (now, this_year) = (Utc::now().timestamp(), i64::from(shared::today().year()));
    let mut loader = LOADER.lock().map_err(|_| "The contests could not be loaded")?;
    if fresh && !loader.running {
        loader.failed.clear();
        loader.reason.clear();
    }
    let wanted: Vec<i64> = years
        .iter()
        .copied()
        .filter(|year| !loader.failed.contains(year) && outdated(*year, &store[year.to_string()], now, this_year))
        .collect();
    if !wanted.is_empty() && !loader.running {
        loader.running = true;
        if let Err(reason) = ctx.spawn(load_years(ctx.clone(), wanted)) {
            loader.running = false;
            return Err(reason);
        }
    }
    let failed = years.iter().filter(|year| !known.contains_key(year) && loader.failed.contains(year)).count();
    Ok(All { loading: loader.running, failed, reason: loader.reason.clone(), years, known })
}

/// A row that says what is missing, so that an unfinished list does not look complete.
fn progress(all: &All, refresh: &str) -> Option<Value> {
    let actions = [refresh.to_owned()];
    if all.loading && all.known.len() < all.years.len() {
        let text = format!("{} of {}", all.known.len(), count(all.years.len(), "contest"));
        return Some(shared::row("progress", "Loading…", "", "", &[text], &actions));
    }
    (all.failed > 0).then(|| {
        let title = format!("{} could not be loaded", count(all.failed, "contest"));
        shared::row("progress", &title, &all.reason, "", &["Refresh to try again".into()], &actions)
    })
}

/// Completes a list that is made from all contests.
fn finish_all(state: &mut Value, view: ui::View, title: &str, mut root: Value, status: Option<Value>, loading: bool) -> Value {
    if let (Some(status), Some(rows)) = (status, root["children"].as_array_mut()) {
        rows.insert(0, status);
    }
    shared::finish_live(state, view, title, root, loading)
}

// ---- Screens of all contests ----

fn contests(state: &mut Value, all: &All) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = all
        .years
        .iter()
        .map(|year| {
            let known = all.known.get(year).unwrap_or(&Value::Null);
            let winner = winners(known).map(|entry| country(ui::text(entry, "country"))).collect::<Vec<_>>().join(", ");
            let host = shared::joined(&[show(&known["city"]), country(ui::text(known, "country"))], ", ");
            let mut actions = vec![view.action("Show Contest", "push", json!({"v": "contest", "year": year}))];
            let note = match (*year == CANCELLED, winner.is_empty()) {
                (true, _) => "Cancelled".to_owned(),
                (_, false) => format!("🏆 {winner}"),
                (_, true) if known.is_object() => "No results yet".to_owned(),
                _ => String::new(),
            };
            if *year != CANCELLED && known["held"] != false {
                actions.push(view.action("Show Results", "push", json!({"v": "results", "year": year})));
            }
            actions.push(view.action("Show Entries", "push", json!({"v": "entries", "year": year})));
            actions.push(refresh.clone());
            shared::row(&year.to_string(), &year.to_string(), &host, "", &[note], &actions)
        })
        .collect();
    let status = progress(all, &refresh);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search by year, city or country"}), rows);
    finish_all(state, view, "Eurovision Contests", root, status, all.loading)
}

fn entry_actions(view: &mut ui::View, year: i64, number: &Value) -> Vec<String> {
    vec![
        view.action("Show Entry", "push", json!({"v": "entry", "year": year, "id": number})),
        view.action("Show Contest", "push", json!({"v": "contest", "year": year})),
    ]
}

/// "Loreen – Tattoo" with place and points.
fn entry_row(view: &mut ui::View, year: i64, entry: &Value, with_country: bool) -> Value {
    let actions = entry_actions(view, year, &entry["id"]);
    let (artist, song) = (show(&entry["artist"]), show(&entry["song"]));
    let result = match int(&entry["place"]) {
        Some(number) => place(number),
        None if year == CANCELLED => "Cancelled".into(),
        None => "Not in the final".into(),
    };
    let points = int(&entry["points"]).map(|points| format!("{points} points")).unwrap_or_default();
    let title = if with_country { format!("{year}: {}", country(ui::text(entry, "country"))) } else { year.to_string() };
    let subtitle = shared::joined(&[artist, song], ", ");
    shared::row(&format!("{year}-{}", show(&entry["id"])), &title, &subtitle, "", &[points, result], &actions)
}

fn wins(state: &mut Value, screen: &Value, all: &All) -> Value {
    let by_year = screen["by"] == "year";
    let mut view = ui::View::default();
    let options = shared::pairs(&[("country", "By Country"), ("year", "By Year")]);
    let dropdown = shared::choice(&mut view, "Order", if by_year { "year" } else { "country" }, "by", None, &options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = if by_year {
        let won = all.known.iter().rev().flat_map(|(year, contest)| winners(contest).map(|entry| (*year, entry)));
        won.map(|(year, entry)| entry_row(&mut view, year, entry, true)).collect()
    } else {
        let mut table: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
        for (year, contest) in &all.known {
            for entry in winners(contest) {
                table.entry(ui::text(entry, "country")).or_default().push(*year);
            }
        }
        let mut table: Vec<_> = table.into_iter().collect();
        table.sort_by_key(|(code, years)| (std::cmp::Reverse(years.len()), country_name(code)));
        table
            .iter()
            .map(|(code, years)| {
                let open = view.action("Show Winners", "push", json!({"v": "winners", "country": code}));
                let when = years.iter().rev().map(i64::to_string).collect::<Vec<_>>().join(", ");
                shared::row(code, &country(code), &when, "", &[count(years.len(), "win")], &[open, refresh.clone()])
            })
            .collect()
    };
    let status = progress(all, &refresh);
    let root = ui::node("List", json!({"searchBarAccessory": dropdown, "searchBarPlaceholder": "Search countries and winners"}), rows);
    finish_all(state, view, "Eurovision Winners", root, status, all.loading)
}

fn country_name(code: &str) -> &str {
    COUNTRIES.iter().find(|(known, _)| *known == code).map_or(code, |(_, name)| name)
}

fn countries(state: &mut Value, all: &All) -> Value {
    #[derive(Default)]
    struct Record {
        entries: usize,
        wins: usize,
        first: i64,
        last: i64,
    }
    let mut table: BTreeMap<&str, Record> = BTreeMap::new();
    for (year, contest) in &all.known {
        for entry in list(&contest["entries"]).iter().filter(|entry| !ui::text(entry, "country").is_empty()) {
            let record = table.entry(ui::text(entry, "country")).or_insert(Record { first: *year, ..Record::default() });
            record.entries += 1;
            record.wins += usize::from(entry["place"] == 1);
            record.last = *year;
        }
    }
    let mut table: Vec<_> = table.into_iter().collect();
    table.sort_by_key(|(code, _)| country_name(code));
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = table
        .iter()
        .map(|(code, record)| {
            let open = view.action("Show Entries", "push", json!({"v": "country", "country": code}));
            let years = if record.first == record.last { record.first.to_string() } else { format!("{} to {}", record.first, record.last) };
            let wins = if record.wins > 0 { format!("🏆 {}", record.wins) } else { String::new() };
            let entries = if record.entries == 1 { "1 entry".to_owned() } else { format!("{} entries", record.entries) };
            shared::row(code, &country(code), &years, "", &[wins, entries], &[open, refresh.clone()])
        })
        .collect();
    let status = progress(all, &refresh);
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search countries"}), rows);
    finish_all(state, view, "Eurovision Countries", root, status, all.loading)
}

/// All entries of one country, or only its winners.
fn of_country(state: &mut Value, screen: &Value, all: &All) -> Value {
    let code = ui::text(screen, "country");
    let only_winners = screen["v"] == "winners";
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (year, contest) in all.known.iter().rev() {
        for entry in list(&contest["entries"]).iter().filter(|entry| entry["country"] == code) {
            if !only_winners || entry["place"] == 1 {
                rows.push(entry_row(&mut view, *year, entry, false));
            }
        }
    }
    let status = progress(all, &refresh);
    let title = format!("{}: {}", country_name(code), if only_winners { "Winners" } else { "Entries" });
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search by year, artist or song"}), rows);
    finish_all(state, view, &title, root, status, all.loading)
}

// ---- Screens of one contest ----

fn date(raw: &Value) -> String {
    raw.as_str().and_then(|text| text.parse::<NaiveDate>().ok()).map(|date| date.format("%-d %B %Y").to_string()).unwrap_or_default()
}

fn names(value: &Value) -> String {
    ui::clean_line(&list(value).iter().map(show).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", "), 500)
}

fn wikipedia(year: i64) -> String {
    format!("https://en.wikipedia.org/wiki/Eurovision_Song_Contest_{year}")
}

fn about(state: &mut Value, year: i64, data: &Value) -> Value {
    let mut view = ui::View::default();
    let held = !rounds(data).is_empty();
    let mut actions = vec![];
    if held {
        actions.push(view.action("Show Results", "push", json!({"v": "results", "year": year})));
    }
    actions.push(view.action("Show Entries", "push", json!({"v": "entries", "year": year})));
    actions.push(view.action("Open in Wikipedia", "open", wikipedia(year)));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let short = slim(data);
    let winner: Vec<String> = winners(&short)
        .map(|entry| {
            let parts = [country(ui::text(entry, "country")), show(&entry["artist"]), show(&entry["song"])];
            shared::joined(&parts, ", ")
        })
        .collect();
    let host = shared::joined(&[show(&data["city"]), country(ui::text(data, "country"))], ", ");
    let mut markdown = format!("# Eurovision Song Contest {year}\n\n");
    if !show(&data["slogan"]).is_empty() {
        markdown.push_str(&format!("*{}*\n\n", ui::escape_markdown(&show(&data["slogan"]))));
    }
    let logo = shared::picture(&data["logoUrl"]);
    if !logo.is_empty() {
        markdown.push_str(&format!("![Logo]({logo})\n\n"));
    }
    match winner.as_slice() {
        [] if year == CANCELLED => markdown.push_str("This contest was cancelled because of the COVID-19 pandemic.\n"),
        [] => markdown.push_str("There are no results yet.\n"),
        [one] => markdown.push_str(&format!("**Winner:** {}\n", ui::escape_markdown(one))),
        shared => {
            markdown.push_str("**Winners:**\n\n");
            shared.iter().for_each(|one| markdown.push_str(&format!("- {}\n", ui::escape_markdown(one))));
        }
    }
    let intended = ui::text(data, "intendedCountry");
    let on_behalf = if intended.is_empty() || intended == ui::text(data, "country") { String::new() } else { country(intended) };
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Host", host),
            ("On Behalf Of", on_behalf),
            ("Arena", show(&data["arena"])),
            ("Entries", list(&data["contestants"]).len().to_string()),
            ("Semi-final 1", date(&round(data, "semifinal1")["date"])),
            ("Semi-final 2", date(&round(data, "semifinal2")["date"])),
            ("Semi-final", date(&round(data, "semifinal")["date"])),
            ("Final", date(&round(data, "final")["date"])),
            ("Presenters", names(&data["presenters"])),
            ("Broadcaster", names(&data["broadcasters"])),
        ],
    );
    rows.extend(shared::link("Detail", "More", "Wikipedia", &wikipedia(year)));
    shared::finish(state, view, &format!("Eurovision {year}"), shared::detail(&markdown, &actions, rows))
}

fn entries(state: &mut Value, year: i64, data: &Value, years: &[i64]) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let options: Vec<(String, String)> = years.iter().map(|year| (year.to_string(), year.to_string())).collect();
    let dropdown = shared::choice(&mut view, "Year", &year.to_string(), "year", None, &options);
    let title = format!("Entries of {year}");
    let short = slim(data);
    let mut all: Vec<&Value> = list(&short["entries"]).iter().collect();
    if all.is_empty() {
        return shared::notice(state, view, &title, "The entries of this contest are not known yet.", &[refresh], Some(dropdown));
    }
    all.sort_by_key(|entry| country_name(ui::text(entry, "country")).to_owned());
    let rows = all
        .iter()
        .map(|entry| {
            let mut actions = entry_actions(&mut view, year, &entry["id"]);
            actions.push(refresh.clone());
            let result = int(&entry["place"]).map(place).unwrap_or_default();
            let artist = shared::joined(&[show(&entry["artist"]), show(&entry["song"])], ", ");
            shared::row(&show(&entry["id"]), &country(ui::text(entry, "country")), &artist, "", &[result], &actions)
        })
        .collect();
    let props = json!({"searchBarAccessory": dropdown, "searchBarPlaceholder": "Search by country, artist or song"});
    shared::finish(state, view, &title, ui::node("List", props, rows))
}

fn results(state: &mut Value, screen: &Value, year: i64, data: &Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let title = format!("Results of {year}");
    let held = rounds(data);
    let Some(chosen) = held.iter().find(|name| *name == ui::text(screen, "round")).or(held.first()) else {
        let text = if year == CANCELLED { "This contest was cancelled." } else { "There are no results yet." };
        return shared::notice(state, view, &title, text, &[refresh], None);
    };
    let options: Vec<(String, String)> = held.iter().map(|name| (name.clone(), round_name(name))).collect();
    let dropdown = shared::choice(&mut view, "Round", chosen, "round", None, &options);
    let mut shows: Vec<&Value> = list(&round(data, chosen)["performances"]).iter().collect();
    shows.sort_by_key(|show| (int(&show["place"]).unwrap_or(i64::MAX), int(&show["running"])));
    let final_known = held.iter().any(|name| name == "final");
    let rows = shows
        .iter()
        .filter_map(|performance_here| {
            let number = &performance_here["contestantId"];
            let entry = entry(data, number)?;
            let mut actions = vec![];
            if !votes_of(performance_here).is_empty() {
                actions.push(view.action("Show Votes", "push", json!({"v": "votes", "year": year, "round": chosen, "id": number})));
            }
            actions.extend(entry_actions(&mut view, year, number));
            actions.push(refresh.clone());
            let qualified = chosen != "final" && final_known && performance(data, "final", number).is_some();
            let note = if qualified { "✓ In the final" } else { "" };
            let artist = shared::joined(&[show(&entry["artist"]), show(&entry["song"])], ", ");
            let texts = [note.into(), points(performance_here, "total"), int(&performance_here["place"]).map(place).unwrap_or_default()];
            Some(shared::row(&show(number), &country(ui::text(entry, "country")), &artist, "", &texts, &actions))
        })
        .collect();
    let props = json!({"searchBarAccessory": dropdown, "searchBarPlaceholder": "Search by country, artist or song"});
    shared::finish(state, view, &title, ui::node("List", props, rows))
}

/// The kinds of points for which the votes of each country are known.
fn votes_of(performance: &Value) -> Vec<(&'static str, &'static str, &Value)> {
    let kinds = [("jury", "Jury"), ("public", "Public"), ("total", "Points")];
    let found: Vec<_> = kinds
        .into_iter()
        .map(|(key, title)| (key, title, &score(performance, key)["votes"]))
        .filter(|(_, _, votes)| votes.as_object().is_some_and(|votes| !votes.is_empty()))
        .collect();
    // The total is only useful where jury and public are not separate.
    if found.len() > 1 { found.into_iter().filter(|(key, ..)| *key != "total").collect() } else { found }
}

fn votes(state: &mut Value, screen: &Value, year: i64, data: &Value) -> Result<Value, String> {
    let missing = "The votes for this entry are not in the database";
    let entry = entry(data, &screen["id"]).ok_or(missing)?;
    let chosen = ui::text(screen, "round");
    let shown = performance(data, chosen, &screen["id"]).ok_or(missing)?;
    let mut view = ui::View::default();
    let mut actions = entry_actions(&mut view, year, &screen["id"]);
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let mut sections = vec![];
    let totals: Vec<Value> = [("total", "All Points"), ("jury", "Jury"), ("public", "Public")]
        .iter()
        .filter(|(key, _)| !points(shown, key).is_empty())
        .map(|(key, title)| shared::row(key, title, "", "", &[points(shown, key)], &actions))
        .collect();
    sections.push(ui::section(&round_name(chosen), totals));
    for (key, title, votes) in votes_of(shown) {
        let mut given: Vec<(&String, i64)> = votes.as_object().into_iter().flatten().filter_map(|(code, n)| Some((code, int(n)?))).collect();
        given.sort_by_key(|(code, points)| (std::cmp::Reverse(*points), country_name(code)));
        let rows = given
            .iter()
            .filter(|(_, points)| *points > 0)
            .map(|(code, points)| shared::row(&format!("{key}-{code}"), &country(code), "", "", &[points.to_string()], &actions))
            .collect();
        sections.push(ui::section(&format!("{title} by Country"), rows));
    }
    let title = format!("Votes for {} in {year}", country_name(ui::text(entry, "country")));
    Ok(shared::finish(state, view, &title, ui::node("List", json!({"searchBarPlaceholder": "Search countries"}), sections)))
}

/// The page of a video for an address that is meant for embedding.
fn video(raw: &Value) -> Option<String> {
    let link = url::Url::parse(raw.as_str()?).ok()?;
    let known = matches!(link.host_str()?, "www.youtube.com" | "youtube.com" | "www.youtube-nocookie.com" | "youtube-nocookie.com");
    match link.path().strip_prefix("/embed/") {
        Some(key) if known && !id(&json!(key)).is_empty() => Some(format!("https://www.youtube.com/watch?v={key}")),
        _ => web::safe_link(link.as_str()),
    }
}

async fn song(state: &mut Value, screen: &Value, year: i64, data: &Value, max_age: Duration) -> Result<Value, String> {
    let number = int(&screen["id"]).filter(|number| *number >= 0).ok_or("This entry is not in the database")?;
    let entry = entry(data, &screen["id"]).ok_or("This entry is not in the database")?;
    let more = shared::get(SERVICE, &format!("{API}/{year}/contestants/{number}"), max_age).await?;
    let mut view = ui::View::default();
    let (artist, title, code) = (show(&entry["artist"]), show(&entry["song"]), ui::text(entry, "country"));
    let mut actions = vec![];
    if let Some(link) = list(&more["videoUrls"]).iter().find_map(video) {
        actions.push(view.action("Watch Video", "open", link));
    }
    actions.push(view.action("Copy Artist and Song", "copy", shared::joined(&[artist.clone(), title.clone()], " - ")));
    let mut markdown = format!("# {}\n\n**{}**, {} in {year}\n\n", ui::escape_markdown(&title), ui::escape_markdown(&artist), country(code));
    for name in rounds(data) {
        let Some(shown) = performance(data, &name, &screen["id"]) else { continue };
        let result = [int(&shown["place"]).map(place).unwrap_or_default(), points(shown, "total")];
        let running = int(&shown["running"]).map(|n| format!("sung as number {n}")).unwrap_or_default();
        markdown.push_str(&format!("- {}: {}\n", round_name(&name), shared::joined(&[result.to_vec(), vec![running]].concat(), ", ")));
        if !votes_of(shown).is_empty() {
            let open = json!({"v": "votes", "year": year, "round": name, "id": number});
            actions.push(view.action(&format!("Show Votes of the {}", round_name(&name)), "push", open));
        }
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    // The first text is the one that was sung; translations have other types.
    let sung = list(&more["lyrics"]).iter().find(|text| int(&text["type"]) == Some(0));
    if let Some(words) = sung.map(|text| ui::bounded(ui::text(text, "content"), 20_000)).filter(|words| !words.trim().is_empty()) {
        // Two spaces at the end of a line keep the line break.
        markdown.push_str(&format!("\n## Lyrics\n\n{}\n", ui::escape_markdown(&words).replace('\n', "  \n")));
    }
    let languages = sung.map(|text| list(&text["languages"]).iter().map(|l| shared::capital(&show(l))).collect::<Vec<_>>().join(", "));
    let tempo = int(&more["bpm"]).filter(|bpm| *bpm > 0).map(|bpm| format!("{bpm} bpm")).unwrap_or_default();
    let rows = shared::labels(
        "Detail",
        &[
            ("Country", country(code)),
            ("Language", languages.unwrap_or_default()),
            ("Writers", names(&more["writers"])),
            ("Composers", names(&more["composers"])),
            ("Lyricists", names(&more["lyricists"])),
            ("Conductor", show(&more["conductor"])),
            ("Stage Director", show(&more["stageDirector"])),
            ("Backing Vocals", names(&more["backings"])),
            ("Dancers", names(&more["dancers"])),
            ("Key", show(&more["tone"])),
            ("Tempo", tempo),
            ("Broadcaster", show(&more["broadcaster"])),
            ("Commentators", names(&more["commentators"])),
            ("Spokesperson", show(&more["spokesperson"])),
        ],
    );
    let heading = first(&[title, "Entry".into()]);
    Ok(shared::finish(state, view, &heading, shared::detail(&markdown, &actions, rows)))
}

async fn one_contest(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let max_age = if fresh { shared::FRESH } else { DAY };
    let known = if screen["v"] == "entries" { years(max_age).await? } else { vec![] };
    let year = int(&screen["year"]).or(known.first().copied()).filter(|year| (1956..2200).contains(year)).ok_or("Unknown year")?;
    let data = contest(year, max_age).await?;
    Ok(match ui::text(screen, "v") {
        "contest" => about(state, year, &data),
        "entries" => entries(state, year, &data, &known),
        "results" => results(state, screen, year, &data),
        "votes" => votes(state, screen, year, &data)?,
        _ => song(state, screen, year, &data, max_age).await?,
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "explore-contests" => json!({"v": "contests"}),
        "explore-entries" => json!({"v": "entries", "year": ""}),
        "wins-leaderboard" => json!({"v": "wins", "by": "country"}),
        "explore-countries" => json!({"v": "countries"}),
        _ => return Err("Unknown command".into()),
    };
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        // An automatic refresh only shows what the loader has added.
        Step::Show { fresh, auto } => (fresh && !auto, auto),
        Step::Verb(..) => (false, false),
    };
    let screen = shared::top(state);
    let view = ui::text(&screen, "v");
    let shown = if ["contests", "wins", "winners", "countries", "country"].contains(&view) {
        all(ctx, fresh).await.map(|all| match view {
            "contests" => contests(state, &all),
            "wins" => wins(state, &screen, &all),
            "countries" => countries(state, &all),
            _ => of_country(state, &screen, &all),
        })
    } else {
        one_contest(state, &screen, fresh).await
    };
    Ok(shown.unwrap_or_else(|reason| shared::failed(state, auto, "Could not load Eurovision", &reason, "")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "city": "Malmö", "country": "SE",
            "contestants": [{"id": 0, "country": "SE", "artist": "A", "song": "S"}, {"id": 1, "country": "YU", "artist": "Б", "song": "Песня"}],
            "rounds": [
                {"name": "semifinal2", "performances": [{"contestantId": 1, "place": 11, "scores": []}]},
                {"name": "final", "performances": [{"contestantId": 0, "place": 1, "scores": [
                    {"name": "total", "points": 20, "votes": {"FI": 20}}, {"name": "jury", "points": 12, "votes": {"FI": 12}}, {"name": "public", "points": 8, "votes": {"FI": 8, "WLD": 0}}
                ]}]},
                {"name": "semifinal1", "performances": []}
            ]
        })
    }

    #[test]
    fn countries_have_names_and_flags() {
        assert_eq!(country("SE"), "🇸🇪 Sweden");
        assert_eq!((country("YU"), country("WLD"), country("")), ("Yugoslavia".into(), "🌍 Rest of the World".into(), String::new()));
        assert_eq!((country("XX"), country("ж")), ("🇽🇽 XX".into(), "ж".into()));
        let codes: BTreeSet<&str> = COUNTRIES.iter().map(|(code, _)| *code).collect();
        assert_eq!(codes.len(), COUNTRIES.len());
    }

    #[test]
    fn places_are_ordinals() {
        let texts = [1, 2, 3, 4, 11, 12, 13, 21, 22, 111].map(place);
        assert_eq!(texts, ["🏆 1st", "🥈 2nd", "🥉 3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "111th"]);
    }

    #[test]
    fn a_contest_becomes_short() {
        let short = slim(&sample());
        assert_eq!(short["entries"][0], json!({"id": 0, "country": "SE", "artist": "A", "song": "S", "place": 1, "points": 20}));
        assert_eq!(short["entries"][1]["place"], Value::Null);
        assert_eq!(winners(&short).count(), 1);
        assert_eq!(slim(&Value::Null)["held"], false);
        assert_eq!(rounds(&sample()), ["final", "semifinal2"]);
    }

    #[test]
    fn votes_are_split_only_when_they_are_known_so() {
        let contest = sample();
        let keys = |shown: &Value| votes_of(shown).iter().map(|(key, ..)| *key).collect::<Vec<_>>();
        assert_eq!(keys(performance(&contest, "final", &json!("0")).unwrap()), ["jury", "public"]);
        assert_eq!(keys(&json!({"scores": [{"name": "total", "votes": {"FI": 3}}, {"name": "jury", "votes": null}]})), ["total"]);
        assert!(keys(&Value::Null).is_empty());
    }

    #[test]
    fn stored_contests_get_old() {
        let day = 24 * 3600;
        let stored = json!({"at": 1000 * day, "contest": {}});
        for (year, days, expected) in [(2025, 1000, false), (2025, 1089, false), (2025, 1090, true), (2026, 1002, true), (2025, 999, true)] {
            assert_eq!(outdated(year, &stored, days * day, 2026), expected, "{year} {days}");
        }
        assert!(outdated(2000, &Value::Null, 0, 2026));
    }

    #[test]
    fn videos_open_on_their_page() {
        assert_eq!(video(&json!("https://www.youtube-nocookie.com/embed/BE2Fj0W4jP4")).unwrap(), "https://www.youtube.com/watch?v=BE2Fj0W4jP4");
        assert_eq!(video(&json!("https://vimeo.example/1")).unwrap(), "https://vimeo.example/1");
        assert_eq!((video(&json!("javascript:alert(1)")), video(&Value::Null)), (None, None));
    }
}
