//! Show Sun/Moon Times: finds a city in the GeoNames data and calculates its day here.
use crate::{
    astro::{self, Passage, Place},
    clock::{self, Now},
    kit,
};
use chrono::{DateTime, Datelike, Days, Duration, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};
use url::Url;

const STORE: &str = "sun-moon-times";
const KEY: &str = "favorites";
const MAX_FAVORITES: usize = 100;
const SERVICE: &str = "https://public.opendatasoft.com/api/explore/v2.1/catalog/datasets/geonames-all-cities-with-a-population-1000/records";
/// Country names that timeanddate.com writes in its own way.
const COUNTRIES: [(&str, &str); 34] = [
    ("AS", "usa"),
    ("BA", "bosnia-herzegovina"),
    ("BN", "brunei"),
    ("CD", "congo-demrep"),
    ("CI", "cote-divoire"),
    ("CZ", "czech-republic"),
    ("FK", "falkland"),
    ("FO", "faroe"),
    ("GB", "uk"),
    ("GF", "france"),
    ("GG", "uk"),
    ("GU", "usa"),
    ("KP", "north-korea"),
    ("KR", "south-korea"),
    ("KZ", "kazakstan"),
    ("LA", "laos"),
    ("MK", "republic-of-macedonia"),
    ("MP", "usa"),
    ("NC", "france"),
    ("PF", "france"),
    ("PM", "st-pierre-miquelon"),
    ("PS", "palestine"),
    ("RU", "russia"),
    ("SH", "uk"),
    ("SY", "syria"),
    ("SZ", "swaziland"),
    ("TC", "turks-caicos"),
    ("TR", "turkey"),
    ("US", "usa"),
    ("VC", "saint-vincent-and-grenadines"),
    ("VI", "us-virgin"),
    ("VN", "vietnam"),
    ("WF", "france"),
    ("TZ", "tanzania"),
];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct City {
    id: String,
    name: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    code: String,
    latitude: f64,
    longitude: f64,
    #[serde(default)]
    zone: String,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// A city from the service. One without a place on the map is left out.
fn city(record: &Value) -> Option<City> {
    let id = &record["geoname_id"];
    let place = &record["coordinates"];
    let text = |key: &str| ui::clean_line(ui::text(record, key), 200);
    let (latitude, longitude) = (place["lat"].as_f64()?, place["lon"].as_f64()?);
    let real = (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude);
    let city = City {
        id: id.as_str().map_or_else(|| id.to_string(), str::to_owned),
        name: text("name"),
        country: text("cou_name_en"),
        code: text("country_code"),
        latitude,
        longitude,
        zone: text("timezone"),
        rest: Map::new(),
    };
    (real && !city.name.is_empty()).then_some(city)
}

/// The query for the service. Characters with a meaning there are taken out.
fn search_url(query: &str) -> Option<String> {
    let query = ui::clean_line(&query.replace(['"', '\\', '*'], " "), 100);
    if query.is_empty() {
        return None;
    }
    let mut url = Url::parse(SERVICE).ok()?;
    url.query_pairs_mut()
        .append_pair("select", "geoname_id,name,country_code,cou_name_en,coordinates,timezone")
        .append_pair("where", &format!(r#"name like "{query}*" or alternate_names like "{query}*""#))
        .append_pair("order_by", "population desc")
        .append_pair("limit", "50");
    Some(url.into())
}

async fn search(query: &str) -> Result<Vec<City>, String> {
    let Some(url) = search_url(query) else { return Ok(vec![]) };
    let reply = Request::get(url).json().await?;
    let records = reply["results"].as_array().ok_or("The service answered in an unknown form")?;
    Ok(records.iter().take(100).filter_map(city).collect())
}

/// A name as it stands in an address: "São Paulo" is "sao-paulo".
fn slug(name: &str) -> String {
    let mut out = String::new();
    for letter in name.to_lowercase().replace("st. ", "saint ").chars() {
        out.push_str(match letter {
            'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
            'æ' => "ae",
            'ç' | 'ć' | 'č' => "c",
            'ď' | 'đ' | 'ð' => "d",
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'ğ' | 'ģ' => "g",
            'ì'..='ï' | 'ī' | 'ı' | 'į' => "i",
            'ķ' => "k",
            'ł' | 'ļ' | 'ľ' => "l",
            'ñ' | 'ń' | 'ň' | 'ņ' => "n",
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => "o",
            'œ' => "oe",
            'ř' => "r",
            'ś' | 'š' | 'ş' | 'ș' => "s",
            'ß' => "ss",
            'ť' | 'ţ' | 'ț' => "t",
            'ù'..='ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            'a'..='z' | '0'..='9' => {
                out.push(letter);
                continue;
            }
            ' ' | '-' | '/' if !out.is_empty() && !out.ends_with('-') => "-",
            _ => continue,
        });
    }
    out.trim_end_matches('-').to_owned()
}

fn page(city: &City) -> String {
    let known = COUNTRIES.iter().find(|(code, _)| *code == city.code).map(|(_, name)| (*name).to_owned());
    format!("https://www.timeanddate.com/sun/{}/{}", known.unwrap_or_else(|| slug(&city.country)), slug(&city.name))
}

fn minute(at: DateTime<Utc>, zone: Tz) -> String {
    at.with_timezone(&zone).format("%H:%M").to_string()
}

fn passing(at: Option<DateTime<Utc>>, zone: Tz, of: &Passage, whole: Duration, verb: &str) -> String {
    match at {
        Some(at) => minute(at, zone),
        None if of.above >= whole => "Up all day".into(),
        None if of.above.is_zero() => "Down all day".into(),
        None => format!("Does not {verb} on this day"),
    }
}

fn facts(city: &City, date: NaiveDate) -> Vec<(&'static str, String)> {
    let known = city.zone.parse::<Tz>();
    let zone = known.unwrap_or(Tz::UTC);
    let start = |date: NaiveDate| clock::at(zone, date.and_time(NaiveTime::MIN)).with_timezone(&Utc);
    let (from, to) = (start(date), start(date.checked_add_days(Days::new(1)).unwrap_or(date)));
    let day = astro::day(Place { latitude: city.latitude, longitude: city.longitude }, from, to);
    let middle = from + (to - from) / 2;
    let show = |at: DateTime<Utc>| minute(at, zone);
    let sun = |at, verb| passing(at, zone, &day.sun, to - from, verb);
    let moon = |at, verb| passing(at, zone, &day.moon, to - from, verb);
    let twilight = |at: Option<DateTime<Utc>>| at.map_or_else(|| "None on this day".into(), show);
    let north = if city.latitude < 0.0 { "S" } else { "N" };
    let east = if city.longitude < 0.0 { "W" } else { "E" };
    let minutes = day.sun.above.num_minutes();
    let (phase, picture) = astro::PHASES[astro::phase(middle) % 8];
    vec![
        ("Date", date.format("%A, %-d %B %Y").to_string()),
        ("Coordinates", format!("{north} {:.2}, {east} {:.2}", city.latitude.abs(), city.longitude.abs())),
        ("Time Zone", if known.is_ok() { zone.name().to_owned() } else { "Unknown, so times are in UTC".into() }),
        ("", String::new()),
        ("☀️ Sunrise", sun(day.sun.rise, "rise")),
        ("Sunset", sun(day.sun.set, "set")),
        ("Dawn", twilight(day.twilight.rise)),
        ("Dusk", twilight(day.twilight.set)),
        ("", String::new()),
        ("🌙 Moonrise", moon(day.moon.rise, "rise")),
        ("Moonset", moon(day.moon.set, "set")),
        ("Moon Illumination", format!("{:.1}%", astro::illumination(middle) * 100.0)),
        ("Moon Phase", format!("{picture} {phase}")),
        ("", String::new()),
        ("Day Length", format!("{} h {} min", minutes / 60, minutes % 60)),
        ("Solar Noon", show(day.noon)),
        ("Lowest Sun", show(day.midnight)),
    ]
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()?;
    (1800..=2200).contains(&date.year()).then_some(date)
}

fn row(view: &mut View, city: &City, favorite: bool, date: NaiveDate) -> Value {
    let id = city.id.as_str();
    let mut actions = vec![view.action("Open on timeanddate.com", "open", page(city))];
    if favorite {
        actions.push(view.action("Remove from Favorites", "remove", id));
        actions.push(view.action("Move Favorite Up", "up", id));
        actions.push(view.action("Move Favorite Down", "down", id));
    } else {
        actions.push(view.action("Add to Favorites", "add", json!(city)));
    }
    let mut row = ui::list_item(id, &city.name, &city.country, None, actions);
    row["props"]["icon"] = json!(kit::flag(&city.code));
    let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
    detail["metadata"] = kit::metadata("List.Item.Detail", &facts(city, date));
    row["children"] = json!([detail]);
    row
}

fn list(favorites: &[City], state: &mut Value) -> Value {
    let today = Now::read().today();
    let date = parse_date(ui::text(state, "date")).unwrap_or(today);
    let found: Vec<City> = serde_json::from_value(state["cities"].clone()).unwrap_or_default();
    let error = ui::text(state, "error").to_owned();
    let searching = !ui::text(state, "query").trim().is_empty();
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let shown = if searching { &found[..] } else { favorites };
    let is_favorite = |city: &City| favorites.iter().any(|favorite| favorite.id == city.id);
    let rows: Vec<Value> = shown.iter().map(|city| row(&mut view, city, is_favorite(city), date)).collect();
    let children = if !rows.is_empty() {
        vec![ui::section(if searching { "Cities" } else { "Favorites" }, rows)]
    } else if !error.is_empty() {
        vec![ui::empty("List.EmptyView", "Cities could not be loaded", &error, std::slice::from_ref(&refresh))]
    } else if searching {
        vec![ui::empty("List.EmptyView", "No city found", "Try the English name or fewer letters.", std::slice::from_ref(&refresh))]
    } else {
        vec![ui::empty("List.EmptyView", "No favorite cities yet", "Search for a city, then add it to your favorites.", &[])]
    };
    let mut days: Vec<NaiveDate> = (-7..=30).filter_map(|days| today.checked_add_signed(Duration::days(days))).collect();
    if !days.contains(&date) {
        days.insert(0, date);
    }
    let mut options: Vec<(String, String)> = days
        .into_iter()
        .map(|day| (day.to_string(), format!("{day}{}", if day == today { " (Today)" } else { "" })))
        .collect();
    options.insert(0, ("choose".into(), "Choose Date…".into()));
    let options = options.iter().map(|(value, title)| (value.as_str(), title.as_str()));
    let dropdown = view.dropdown("Date", &date.to_string(), "date", options);
    let root = json!({
        "searchBarPlaceholder": "Search a city",
        "searchBarAccessory": dropdown,
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": children.iter().any(|child| child["type"] == "List.Section"),
        "actionIds": [refresh],
    });
    view.finish(state, "Sun and Moon Times", ui::node("List", root, children))
}

fn form(typed: &str, wrong: bool, state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Show This Date", "set-date", Value::Null);
    let error = wrong.then(|| "Enter a date between 1800 and 2200, like 2027-03-31".to_owned());
    let field = kit::field("Form.DatePicker", "date", "Date", typed, "Year-month-day, for example 2027-03-31");
    let root = json!({"actionIds": [submit], "backActionId": view.callback("list", Value::Null)});
    view.finish(state, "Choose Date", ui::node("Form", root, vec![kit::with_error(field, error.as_ref())]))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> Value {
    match kit::load::<City>(ctx, STORE, KEY).await {
        Ok(favorites) => list(&favorites, state),
        Err(error) => kit::problem(View::default(), state, "Your favorites could not be loaded", &error, false),
    }
}

async fn fetch(state: &mut Value) {
    let query = ui::text(state, "query").to_owned();
    let (cities, error) = match search(&query).await {
        Ok(cities) => (cities, String::new()),
        Err(error) => (vec![], error),
    };
    state["cities"] = json!(cities);
    state["error"] = json!(error);
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let id = data.as_str().unwrap_or_default().to_owned();
    let mut text = String::new();
    match verb.as_str() {
        "open" => return ui::open_url(ctx, &id).await,
        "refresh" => fetch(state).await,
        "date" => {
            let value = kit::typed(payload, "value");
            if value == "choose" {
                let present = ui::text(state, "date").to_owned();
                return Ok(form(&present, false, state));
            }
            state["date"] = json!(value);
        }
        "set-date" => {
            let typed = kit::typed(payload, "date");
            if parse_date(&typed).is_none() {
                return Ok(form(&typed, true, state));
            }
            state["date"] = json!(typed);
        }
        "add" => {
            let city: City = serde_json::from_value(data).map_err(|_| "This city cannot be saved")?;
            text = format!("{} added to favorites", city.name);
            kit::edit(ctx, STORE, KEY, move |favorites: &mut Vec<City>| {
                if favorites.iter().any(|favorite| favorite.id == city.id) {
                    return Err(format!("{} is already a favorite", city.name));
                }
                if favorites.len() >= MAX_FAVORITES {
                    return Err(format!("You can have {MAX_FAVORITES} favorites"));
                }
                favorites.push(city);
                Ok(())
            })
            .await?;
        }
        "remove" => {
            let favorites = kit::load::<City>(ctx, STORE, KEY).await?;
            if let Some(city) = favorites.into_iter().find(|city| city.id == id) {
                let question = format!("Remove {} from your favorites?", ui::clean_line(&city.name, 100));
                if !kit::confirm(ctx, &question, "You can add it again at any time.", "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                kit::edit(ctx, STORE, KEY, move |favorites: &mut Vec<City>| {
                    favorites.retain(|favorite| favorite.id != id);
                    Ok(())
                })
                .await?;
                text = format!("{} removed from favorites", city.name);
            }
        }
        "up" | "down" => {
            kit::edit(ctx, STORE, KEY, move |favorites: &mut Vec<City>| {
                let index = favorites.iter().position(|city| city.id == id);
                kit::shift(favorites, index, verb == "up");
                Ok(())
            })
            .await?;
        }
        _ => {}
    }
    Ok(kit::notice(show(ctx, state).await, &text, true))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" | "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            if op == "extension:search-text-changed" {
                // The app cancels this call when another letter is typed.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            fetch(state).await;
            Ok(show(ctx, state).await)
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, lat: Value) -> Value {
        json!({"geoname_id": "1526384", "name": name, "country_code": "KZ", "cou_name_en": "Kazakhstan",
               "coordinates": {"lon": 76.92861, "lat": lat}, "timezone": "Asia/Almaty"})
    }

    fn fact(city: &City, date: &str, name: &str) -> String {
        let facts = facts(city, date.parse().unwrap());
        facts.into_iter().find(|(title, _)| title.ends_with(name)).unwrap().1
    }

    #[test]
    fn a_day_in_almaty() {
        let city = city(&record("Almaty", json!(43.25))).unwrap();
        let of = |name: &str| fact(&city, "2026-06-15", name);
        // The published sunset of 19:33 is for a point 1.7 km further east; see astro.rs.
        assert_eq!(of("Coordinates"), "N 43.25, E 76.93");
        assert_eq!((of("Sunrise"), of("Sunset"), of("Solar Noon")), ("04:11".into(), "19:34".into(), "11:52".into()));
        assert_eq!((of("Day Length"), of("Moon Phase")), ("15 h 22 min".into(), "🌑 New Moon".into()));
    }

    #[test]
    fn polar_days_are_explained() {
        let tromso = City { latitude: 69.65, longitude: 18.96, zone: "Europe/Oslo".into(), ..City::default() };
        assert_eq!(fact(&tromso, "2026-06-20", "Sunrise"), "Up all day");
        assert_eq!(fact(&tromso, "2026-06-20", "Dusk"), "None on this day");
        assert_eq!(fact(&tromso, "2026-12-20", "Sunset"), "Down all day");
        assert_eq!(fact(&tromso, "2026-12-20", "Day Length"), "0 h 0 min");
        let nowhere = City { zone: "Mars/Base".into(), ..City::default() };
        assert!(fact(&nowhere, "2026-12-20", "Time Zone").contains("UTC"));
    }

    #[test]
    fn records_without_a_place_are_left_out() {
        for bad in [json!(null), json!("43"), json!(143.0)] {
            assert!(city(&record("Almaty", bad)).is_none());
        }
        assert!(city(&record("", json!(1.0))).is_none());
        assert!(city(&Value::Null).is_none());
    }

    #[test]
    fn searches_cannot_change_the_query() {
        let url = Url::parse(&search_url(r#"São "x\*" or 1"#).unwrap()).unwrap();
        let filter = url.query_pairs().find(|(key, _)| key == "where").unwrap().1.into_owned();
        assert_eq!(filter, r#"name like "São x or 1*" or alternate_names like "São x or 1*""#);
        assert_eq!((search_url(" \"* "), search_url("")), (None, None));
    }

    #[test]
    fn pages_of_timeanddate() {
        let of = |code: &str, country: &str, name: &str| {
            let city = City { code: code.into(), country: country.into(), name: name.into(), ..City::default() };
            page(&city).replace("https://www.timeanddate.com/sun/", "")
        };
        assert_eq!(of("KZ", "Kazakhstan", "Almaty"), "kazakstan/almaty");
        assert_eq!(of("BR", "Brazil", "São Paulo"), "brazil/sao-paulo");
        assert_eq!(of("US", "United States", "St. Louis"), "usa/saint-louis");
        assert_eq!(of("NZ", "New Zealand", "O'Neil - Łódź"), "new-zealand/oneil-lodz");
    }
}
