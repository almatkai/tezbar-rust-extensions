//! Bikes and docks at the stations of Lyft's bike-sharing systems (public GBFS feeds).
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    tray::{self, Menu, Source},
};
use serde_json::{json, Value};
use std::{collections::HashMap, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use tokio::sync::Mutex;

const SERVICE: &str = "The bike-share feed";
const STORE: &str = "stations";
/// Typing in the search field uses the stations of the last download for this long.
const FRESH: Duration = Duration::from_secs(60);
const MOST_IN_MENU: usize = 15;

/// Preference value, the feed's key and the name of the system.
const REGIONS: [(&str, &str, &str); 5] = [
    ("BAY", "bay", "Bay Wheels"),
    ("BKN", "bkn", "Citi Bike"),
    ("CHI", "chi", "Divvy"),
    ("DC", "dca-cabi", "Capital Bikeshare"),
    ("PDX", "pdx", "Biketown"),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct Station {
    id: String,
    name: String,
    lat: f64,
    lon: f64,
    classic: i64,
    electric: i64,
    docks: i64,
    renting: bool,
    reported: i64,
}

type Region = (&'static str, &'static str, &'static str);

fn region(preferences: &Value) -> Result<Region, Fault> {
    REGIONS
        .into_iter()
        .find(|(value, _, _)| *value == text(preferences, "region"))
        .ok_or_else(|| Fault::setup("Choose a Region", "Pick your bike-share system in the extension settings.", None))
}

fn count(value: &Value) -> i64 {
    kit::number(value).map_or(0, |n| n.clamp(0.0, 100_000.0) as i64)
}

/// GBFS writes flags as true or as 1.
fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or(count(value) == 1)
}

fn merge(information: &Value, status: &Value) -> Vec<Station> {
    let states: HashMap<&str, &Value> =
        kit::array(&status["data"]["stations"]).iter().map(|s| (text(s, "station_id"), s)).collect();
    kit::array(&information["data"]["stations"])
        .iter()
        .filter_map(|about| {
            let id = text(about, "station_id");
            let state = states.get(id).filter(|_| !id.is_empty())?;
            let electric = count(&state["num_ebikes_available"]);
            Some(Station {
                id: id.to_owned(),
                name: ui::clean_line(text(about, "name"), 200),
                lat: kit::number(&about["lat"])?,
                lon: kit::number(&about["lon"])?,
                // The total includes the electric ones.
                classic: (count(&state["num_bikes_available"]) - electric).max(0),
                electric,
                docks: count(&state["num_docks_available"]),
                renting: flag(&state["is_renting"]),
                reported: kit::number(&state["last_reported"]).unwrap_or(0.0) as i64,
            })
        })
        .collect()
}

async fn download(key: &'static str) -> Result<Vec<Station>, Fault> {
    let feed = |name: &'static str| async move {
        let url = format!("https://gbfs.lyft.com/gbfs/2.3/{key}/en/{name}.json");
        kit::judge(kit::read(|| Request::get(url.as_str()).limit(16 * 1024 * 1024)).await?, SERVICE)
    };
    let (information, status) = tokio::join!(feed("station_information"), feed("station_status"));
    let stations = merge(&information?, &status?);
    if stations.is_empty() {
        return Err(Fault::titled("No Stations", format!("{SERVICE} lists no stations at the moment.")));
    }
    Ok(stations)
}

struct Downloaded {
    key: &'static str,
    at: Instant,
    stations: Vec<Station>,
}

/// Runs `pick` over the stations, downloading them unless `reuse` allows the last download.
async fn stations<T>(key: &'static str, reuse: bool, pick: impl FnOnce(&[Station]) -> T) -> Result<T, Fault> {
    static LAST: Mutex<Option<Downloaded>> = Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some(saved) = last.as_ref().filter(|saved| reuse && saved.key == key && saved.at.elapsed() < FRESH) {
        return Ok(pick(&saved.stations));
    }
    let stations = download(key).await?;
    let picked = pick(&stations);
    *last = Some(Downloaded { key, at: Instant::now(), stations });
    Ok(picked)
}

/// Favourites first and in their own order, then the matches by name.
fn select(stations: &[Station], favorites: &[String], query: &str) -> (Vec<Station>, usize) {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let fits = |station: &&Station| {
        let name = station.name.to_lowercase();
        words.iter().all(|word| name.contains(word))
    };
    let mut chosen: Vec<Station> =
        favorites.iter().filter_map(|id| stations.iter().find(|s| &s.id == id)).filter(fits).cloned().collect();
    let mut others: Vec<&Station> = stations.iter().filter(|s| !favorites.contains(&s.id)).filter(fits).collect();
    others.sort_by(|a, b| a.name.cmp(&b.name));
    let total = chosen.len() + others.len();
    chosen.extend(others.into_iter().cloned());
    chosen.truncate(kit::ROWS);
    (chosen, total)
}

fn maps(station: &Value) -> String {
    format!("https://google.com/maps?q={},{}", station["lat"], station["lon"])
}

fn ago(reported: i64, now: i64) -> String {
    match (now - reported).max(0) {
        _ if reported <= 0 => String::new(),
        seconds if seconds < 60 => "Just now".into(),
        seconds if seconds < 3600 => format!("{} min ago", seconds / 60),
        seconds if seconds < 86_400 => format!("{} h ago", seconds / 3600),
        seconds => format!("{} days ago", seconds / 86_400),
    }
}

fn color(bikes: i64, renting: bool) -> &'static str {
    match bikes {
        _ if !renting => "red",
        ..=0 => "red",
        1..=2 => "orange",
        3..=5 => "yellow",
        _ => "green",
    }
}

fn ids(value: &Value) -> Vec<String> {
    kit::array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

struct Stations {
    region: Result<Region, Fault>,
}

fn row(station: &Value, favorite: bool, details: bool, refresh: &str, view: &mut View) -> Value {
    let (id, name) = (text(station, "id"), text(station, "name"));
    let of = |key: &str| station[key].as_i64().unwrap_or(0);
    let renting = station["renting"] == true;
    let (classic, electric, docks) = (of("classic"), of("electric"), of("docks"));
    let facts = [
        ("Classic Bikes", classic.to_string()),
        ("E-Bikes", electric.to_string()),
        ("Free Docks", docks.to_string()),
        ("Renting", if renting { "Yes" } else { "No" }.to_owned()),
        ("Last Report", ago(of("reported"), chrono::Utc::now().timestamp())),
    ];
    let actions = vec![
        view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null),
        view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", json!({"id": id, "name": name})),
        view.action("Open in Google Maps", "open", maps(station)),
        refresh.to_owned(),
    ];
    let short = vec![
        if renting { Value::Null } else { kit::tag("Not renting", "red") },
        kit::note(format!("{classic} classic")),
        kit::note(format!("{electric} electric")),
        kit::note(format!("{docks} docks")),
    ];
    let mut item = Row {
        id,
        title: name,
        icon: kit::icon("circle", color(classic + electric, renting)),
        accessories: if details { vec![] } else { short },
        actions,
        ..Row::default()
    }
    .build();
    if details {
        kit::aside(&mut item, &format!("## {}", ui::escape_markdown(name)), &facts);
    }
    item
}

impl App for Stations {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": "", "details": false})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (region, key, _) = self.region.clone()?;
        let favorites = ids(&sdk::read_store(ctx, STORE).await?["favorites"][region]);
        let query = text(screen, "query").to_owned();
        let (chosen, total) = stations(key, screen["searching"] == true, |all| select(all, &favorites, &query)).await?;
        screen["rows"] = chosen
            .iter()
            .map(|s| json!({"id": s.id, "name": s.name, "lat": s.lat, "lon": s.lon, "classic": s.classic, "electric": s.electric,
                            "docks": s.docks, "renting": s.renting, "reported": s.reported}))
            .collect();
        screen["total"] = json!(total);
        screen["favorites"] = json!(favorites);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let name = self.region.as_ref().map_or("Stations", |(_, _, name)| *name);
        let refresh = kit::refresh(view);
        let details = screen["details"] == true;
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": details,
            "searchBarPlaceholder": format!("Search {name} stations"),
        });
        let rows = kit::array(&screen["rows"]);
        if rows.is_empty() {
            let nothing = ui::empty("List.EmptyView", "No Station Found", "No station name contains these words.", &[refresh]);
            return Page::new(name, kit::list(vec![nothing], props));
        }
        let favorites = ids(&screen["favorites"]);
        let (mut liked, mut others) = (vec![], vec![]);
        for station in rows {
            let favorite = favorites.iter().any(|id| id == text(station, "id"));
            let item = row(station, favorite, details, &refresh, view);
            if favorite { liked.push(item) } else { others.push(item) }
        }
        let total = screen["total"].as_u64().unwrap_or(0) as usize;
        let title = if total > rows.len() { format!("Stations (first {} of {total}, type to search)", rows.len()) } else { "Stations".into() };
        let mut sections = vec![];
        for (title, items) in [("Favorites", liked), (title.as_str(), others)] {
            if !items.is_empty() {
                sections.push(ui::section(title, items));
            }
        }
        Page::new(name, kit::list(sections, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "favorite" => {
                let (region, _, _) = self.region.clone()?;
                let id = text(&data, "id").to_owned();
                let added = kit::change(ctx, STORE, move |store| Ok(toggle(store, region, &id))).await?;
                let store = sdk::read_store(ctx, STORE).await?;
                screen["favorites"] = store["favorites"][region].clone();
                tray::wake();
                let title = if added { "Added to Favorites" } else { "Removed from Favorites" };
                Ok(After::Said(title.into(), text(&data, "name").into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// Adds or removes a favourite. True when it was added.
fn toggle(store: &mut Value, region: &str, id: &str) -> bool {
    let mut favorites = ids(&store["favorites"][region]);
    let known = favorites.iter().any(|other| other == id);
    if known {
        favorites.retain(|other| other != id);
        if store["pinned"][region] == id {
            store["pinned"][region] = Value::Null;
        }
    } else {
        favorites.push(id.to_owned());
    }
    store["favorites"][region] = json!(favorites);
    !known
}

/// The favourites in the menu bar.
pub struct Favorites;

fn menu_of(name: &str, favorites: &[Station], pinned: &str) -> Menu {
    let mut menu = Menu::named(&format!("{name}: favorite stations"));
    if favorites.is_empty() {
        menu.label("No favorite stations yet");
    }
    let (first, rest): (Vec<&Station>, Vec<&Station>) = favorites.iter().take(MOST_IN_MENU).partition(|s| s.id == pinned);
    for station in first.into_iter().chain(rest) {
        let on_top = station.id == pinned;
        if on_top {
            menu.title = format!("{} / {}", station.classic, station.electric);
            menu.tooltip = format!("{}: {} classic, {} electric, {} docks", station.name, station.classic, station.electric, station.docks);
        }
        menu.label(&station.name);
        let state = if station.renting {
            format!("{} classic, {} electric, {} docks", station.classic, station.electric, station.docks)
        } else {
            format!("Not renting, {} docks", station.docks)
        };
        menu.action(&state, json!({"open": maps(&json!({"lat": station.lat, "lon": station.lon}))}));
        menu.action(if on_top { "Unpin" } else { "Pin to Menu Bar" }, json!({"pin": if on_top { "" } else { station.id.as_str() }}));
    }
    menu.separator();
    menu.command("Search Stations", "station-status");
    menu
}

impl Source for Favorites {
    const KEY: &'static str = "favorite-stations";
    const NAME: &'static str = "Favorite Stations";
    const EVERY: Duration = Duration::from_secs(600);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let (region, key, name) = region(preferences).map_err(|fault| fault.message)?;
        let store = sdk::read_store(ctx, STORE).await?;
        let favorites = ids(&store["favorites"][region]);
        let mut chosen = vec![];
        if !favorites.is_empty() {
            chosen = stations(key, true, |all| -> Vec<Station> {
                favorites.iter().filter_map(|id| all.iter().find(|s| &s.id == id)).cloned().collect()
            })
            .await
            .map_err(|fault| fault.message)?;
        }
        Ok(Some(menu_of(name, &chosen, text(&store["pinned"], region))))
    }

    async fn clicked(ctx: &ExtensionContext, preferences: &Value, data: &Value) -> Result<(), String> {
        if let Some(url) = data["open"].as_str() {
            return ui::open_url(ctx, url).await.map(|_| ());
        }
        let Some(id) = data["pin"].as_str().map(str::to_owned) else { return Ok(()) };
        let (region, _, _) = region(preferences).map_err(|fault| fault.message)?;
        sdk::update_store(ctx, STORE, move |store| {
            store["pinned"][region] = json!(id);
            Ok(())
        })
        .await
        .map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let region = region(&payload["preferences"]);
    if command == Favorites::KEY {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let (value, _, _) = region.map_err(|fault| fault.message)?;
        return tray::enable::<Favorites>(ctx, &json!({"region": value})).await;
    }
    kit::serve(&Stations { region }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feeds() -> (Value, Value) {
        let about = |id: &str, name: &str| json!({"station_id": id, "name": name, "lat": 40.7, "lon": -74.0});
        let state = |id: &str, all: i64, electric: i64| json!({"station_id": id, "num_bikes_available": all, "num_ebikes_available": electric,
                                                              "num_docks_available": 4, "is_renting": 1, "last_reported": 1_700_000_000});
        (json!({"data": {"stations": [about("b", "W 4 St"), about("a", "Broadway"), about("lost", "No state"), {"station_id": "x"}, null]}}),
         json!({"data": {"stations": [state("a", 5, 2), state("b", 1, 3), state("x", 1, 1)]}}))
    }

    #[test]
    fn both_feeds_become_one_list() {
        let (about, state) = feeds();
        let stations = merge(&about, &state);
        assert_eq!(stations.len(), 2);
        assert_eq!((stations[1].classic, stations[1].electric), (3, 2));
        assert_eq!(stations[0].classic, 0, "more electric bikes than bikes");
        assert!(merge(&json!(null), &json!([])).is_empty());
    }

    #[test]
    fn favorites_come_first_and_search_looks_at_names() {
        let (about, state) = feeds();
        let all = merge(&about, &state);
        let names = |favorites: &[String], query: &str| select(&all, favorites, query).0.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(names(&[], ""), ["a", "b"]);
        assert_eq!(names(&["b".into(), "gone".into()], ""), ["b", "a"]);
        assert_eq!(names(&["b".into()], "BROAD"), ["a"]);
        assert!(names(&[], "мост 🌉").is_empty());
        let many = vec![Station::default(); 500];
        assert_eq!((select(&many, &[], "").0.len(), select(&many, &[], "").1), (kit::ROWS, 500));
    }

    #[test]
    fn removing_a_favorite_unpins_it() {
        let mut store = json!({});
        assert!(toggle(&mut store, "DC", "1") && toggle(&mut store, "DC", "2"));
        store["pinned"]["DC"] = json!("1");
        assert!(!toggle(&mut store, "DC", "1"));
        assert_eq!(store, json!({"favorites": {"DC": ["2"]}, "pinned": {"DC": null}}));
    }

    #[test]
    fn the_pinned_station_is_the_title() {
        let (about, state) = feeds();
        let stations = merge(&about, &state);
        assert_eq!(menu_of("Citi Bike", &stations, "a").title, "3 / 2");
        assert_eq!(menu_of("Citi Bike", &stations, "").title, "");
    }

    #[test]
    fn times_and_colors() {
        assert_eq!((ago(100, 130).as_str(), ago(100, 700).as_str(), ago(0, 1).as_str()), ("Just now", "10 min ago", ""));
        assert_eq!(ago(200, 100), "Just now");
        assert_eq!((color(0, true), color(2, true), color(9, true), color(9, false)), ("red", "orange", "green", "red"));
    }
}
