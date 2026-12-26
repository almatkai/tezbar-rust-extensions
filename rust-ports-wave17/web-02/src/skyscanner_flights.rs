//! Flight searches on Skyscanner, from a sentence or from a form.
//!
//! The airports come from the OpenFlights project (Open Database License) and are kept for a month.
//! A sentence is read by the AI the user has set up in Tezbar; everything else works without one.
use crate::kit::{self, text, After, App, Fault, Row, View};
use chrono::{Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const LIST: &str = "https://raw.githubusercontent.com/jpatokal/openflights/master/data/airports.dat";
const STORE: &str = "airports";
const MONTH: i64 = 30 * 86_400;
/// Codes of Skyscanner for all airports of a city together.
const CITIES: [(&str, &str); 37] = [
    ("new york", "NYC"), ("los angeles", "LAXA"), ("chicago", "CHI"), ("houston", "HOUA"), ("washington", "WAS"), ("miami", "MIAA"),
    ("dallas", "DFWA"), ("seattle", "SEAA"), ("atlanta", "ATLA"), ("las vegas", "LASA"), ("philadelphia", "PHLA"), ("san diego", "SANA"),
    ("toronto", "YTOA"), ("montreal", "YMQA"), ("vancouver", "YVRA"), ("london", "LOND"), ("paris", "PAR"), ("rome", "ROM"),
    ("stockholm", "STO"), ("moscow", "MOW"), ("istanbul", "ISTA"), ("tokyo", "TYO"), ("beijing", "BJS"), ("shanghai", "CSHA"),
    ("singapore", "SINS"), ("seoul", "SEL"), ("bangkok", "BKKT"), ("dubai", "DXBA"), ("osaka", "OSA"), ("kuala lumpur", "KULM"),
    ("melbourne", "MELA"), ("sao paulo", "SAO"), ("rio de janeiro", "RIO"), ("buenos aires", "BUE"), ("johannesburg", "JNBA"),
    ("são paulo", "SAO"), ("montréal", "YMQA"),
];

#[derive(Clone, Debug, PartialEq)]
struct Airport {
    code: String,
    name: String,
    city: String,
    country: String,
}

// ---- Airports ----

/// The fields of a line in which some are in quotation marks.
fn fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in line.chars() {
        let last = out.len() - 1;
        match c {
            _ if escaped => {
                out[last].push(c);
                escaped = false;
            }
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(String::new()),
            c => out[last].push(c),
        }
    }
    out
}

fn read_list(raw: &str) -> Vec<Airport> {
    let one = |line: &str| {
        let fields = fields(line);
        let part = |index: usize| fields.get(index).map(|field| ui::clean_line(field, 200)).unwrap_or_default();
        let code = part(4);
        (code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())).then(|| Airport { code, name: part(1), city: part(2), country: part(3) })
    };
    raw.lines().filter_map(one).take(20_000).collect()
}

fn from_store(saved: &Value) -> Vec<Airport> {
    let part = |row: &Value, index: usize| row[index].as_str().unwrap_or_default().to_owned();
    kit::array(&saved["rows"]).iter().map(|row| Airport { code: part(row, 0), name: part(row, 1), city: part(row, 2), country: part(row, 3) }).filter(|airport| airport.code.len() == 3).collect()
}

/// Every airport with a code: from memory, from the copy on this computer, or from the project.
async fn airports(ctx: &ExtensionContext) -> Result<Arc<Vec<Airport>>, Fault> {
    static KNOWN: Mutex<Option<Arc<Vec<Airport>>>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(list) = known().clone() {
        return Ok(list);
    }
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut list = from_store(&saved);
    let fresh = saved["at"].as_i64().is_some_and(|at| (0..MONTH).contains(&(Utc::now().timestamp() - at)));
    if list.is_empty() || !fresh {
        let reply = kit::read(|| Request::get(LIST).limit(6 << 20)).await.map_err(Fault::from);
        let news = reply.and_then(|reply| if reply.ok() { Ok(read_list(&reply.text())) } else { Err(kit::refused(reply.status, "The airport list")) });
        match news {
            Ok(news) if !news.is_empty() => {
                let rows: Vec<Value> = news.iter().map(|a| json!([a.code, a.name, a.city, a.country])).collect();
                let copy = json!({"at": Utc::now().timestamp(), "rows": rows});
                // Without the copy the list is fetched again next time.
                let _ = sdk::update_store(ctx, STORE, move |saved| {
                    *saved = copy;
                    Ok(())
                })
                .await;
                list = news;
            }
            // An old copy is better than none.
            _ if !list.is_empty() => {}
            Err(fault) => return Err(fault),
            Ok(_) => return Err(kit::unreadable("The airport list")),
        }
    }
    let list = Arc::new(list);
    *known() = Some(list.clone());
    Ok(list)
}

/// How well an airport fits what was typed; 0 is not at all.
fn score(airport: &Airport, wanted: &str) -> u32 {
    let lower = [&airport.code, &airport.name, &airport.city, &airport.country].map(|part| part.to_lowercase());
    let [code, name, city, country] = lower.each_ref().map(String::as_str);
    let word = |hay: &str| hay.split(|c: char| !c.is_alphanumeric()).any(|word| word == wanted);
    [
        (code == wanted, 1000),
        (city == wanted, 900),
        (city.starts_with(wanted), 500),
        (code.starts_with(wanted), 450),
        (word(city), 400),
        (word(name), 250),
        (name.starts_with(wanted), 200),
        (city.contains(wanted), 100),
        (country.starts_with(wanted), 75),
        (name.contains(wanted), 50),
        (country.contains(wanted), 25),
        (code.contains(wanted), 10),
    ]
    .iter()
    .filter(|(fits, _)| *fits)
    .map(|(_, points)| *points)
    .max()
    .unwrap_or(0)
}

fn search<'a>(list: &'a [Airport], typed: &str) -> Vec<&'a Airport> {
    let wanted = typed.trim().to_lowercase();
    if wanted.chars().count() < 2 {
        return vec![];
    }
    let mut found: Vec<(u32, &Airport)> = list.iter().map(|airport| (score(airport, &wanted), airport)).filter(|(points, _)| *points > 0).collect();
    found.sort_by_key(|(points, _)| std::cmp::Reverse(*points));
    found.into_iter().map(|(_, airport)| airport).take(50).collect()
}

fn city_code(typed: &str) -> Option<&'static str> {
    let wanted = typed.trim().to_lowercase();
    CITIES.iter().find(|(city, code)| *city == wanted || code.eq_ignore_ascii_case(&wanted)).map(|(_, code)| *code)
}

/// The code for a place that the AI named: of the whole city, or of the best airport.
fn code_for(list: &[Airport], place: &str) -> Option<String> {
    let city = place.split(',').next().unwrap_or(place);
    city_code(city).map(str::to_owned).or_else(|| search(list, place).first().or(search(list, city).first()).map(|airport| airport.code.clone()))
}

// ---- Sentences ----

/// Two codes such as "JFK to LAX" or "JFK-LAX", and the rest of the sentence. Codes in small
/// letters count only at the start, because many are also ordinary words.
fn codes(sentence: &str, known: impl Fn(&str) -> bool) -> Option<(String, String, String)> {
    let mut words: Vec<(usize, usize)> = vec![];
    let mut begin = None;
    for (at, c) in sentence.char_indices().chain([(sentence.len(), ' ')]) {
        match (c.is_alphanumeric(), begin) {
            (true, None) => begin = Some(at),
            (false, Some(start)) => {
                words.push((start, at));
                begin = None;
            }
            _ => {}
        }
    }
    let word = |index: usize| words.get(index).map_or("", |(start, end)| &sentence[*start..*end]);
    let gap = |index: usize| match (words.get(index), words.get(index + 1)) {
        (Some((_, end)), Some((start, _))) => sentence[*end..*start].trim(),
        _ => "",
    };
    for first in 0..words.len() {
        let last = if word(first + 1).eq_ignore_ascii_case("to") && gap(first).is_empty() && gap(first + 1).is_empty() {
            first + 2
        } else if ["-", "–", "—", "→", "->", ">"].contains(&gap(first)) {
            first + 1
        } else {
            continue;
        };
        let pair = [word(first), word(last)];
        let looks = pair.iter().all(|word| word.len() == 3 && word.bytes().all(|b| b.is_ascii_uppercase() || first == 0 && b.is_ascii_lowercase()));
        let [from, to] = pair.map(str::to_ascii_uppercase);
        if looks && known(&from) && known(&to) {
            let rest = format!("{} {}", &sentence[..words[first].0], &sentence[words[last].1..]);
            return Some((from, to, ui::clean_line(&rest, 1000)));
        }
    }
    None
}

#[derive(Debug, Default, PartialEq)]
struct Trip {
    from: String,
    to: String,
    departure: String,
    back: String,
    adults: u64,
    stops: String,
}

fn prompt(sentence: &str, today: NaiveDate) -> String {
    format!(
        "Someone describes a flight they are looking for. Read out the details. Today is {} ({}).\n\n\
         Answer with one JSON object and nothing else:\n\
         {{\"originLocation\": string, \"destinationLocation\": string, \"departureDate\": string, \"returnDate\": string, \"adults\": number, \"stops\": string}}\n\n\
         originLocation and destinationLocation: the name of the city, or of the airport when one is named; for an airport code, the name of its city.\n\
         departureDate and returnDate: written as YYYY-MM-DD. Work out words such as tomorrow or next Friday from today's date. returnDate only for a return trip.\n\
         adults: 1 to 8, and 1 when nothing is said.\n\
         stops: \"direct\" for non-stop flights, \"multiStop\" when stops are wanted, otherwise \"any\".\n\
         Use an empty string for everything that is not said.\n\nThe description:\n{sentence}",
        today.format("%Y-%m-%d"),
        today.format("%A"),
    )
}

fn read_trip(answer: &str) -> Option<Trip> {
    let json = answer.get(answer.find('{')?..=answer.rfind('}')?)?;
    let read: Value = serde_json::from_str(json).ok().filter(Value::is_object)?;
    let part = |name: &str| ui::clean_line(text(&read, name), 200);
    let day = |name: &str| kit::typed_day(text(&read, name)).map(|day| day.to_string()).unwrap_or_default();
    let adults = read["adults"].as_u64().or_else(|| text(&read, "adults").parse().ok()).filter(|n| (1..=8).contains(n)).unwrap_or(1);
    let stops = Some(text(&read, "stops")).filter(|stops| ["direct", "multiStop"].contains(stops)).unwrap_or("any").to_owned();
    Some(Trip { from: part("originLocation"), to: part("destinationLocation"), departure: day("departureDate"), back: day("returnDate"), adults, stops })
}

// ---- Skyscanner ----

fn address(from: &str, to: &str, departure: NaiveDate, back: Option<NaiveDate>, adults: u64, stops: &str) -> String {
    let day = |day: NaiveDate| day.format("%y%m%d").to_string();
    let mut path = format!("{}/{}/{}/", sdk::encode_component(&from.to_lowercase()), sdk::encode_component(&to.to_lowercase()), day(departure));
    if let Some(back) = back {
        path.push_str(&format!("{}/", day(back)));
    }
    let stops = match stops {
        "direct" => "&stops=!oneStop,!twoPlusStops",
        "multiStop" => "&stops=!direct",
        _ => "",
    };
    format!(
        "https://www.skyscanner.com/transport/flights/{path}?adultsv2={adults}&cabinclass=economy&childrenv2=&rtn={}&preferdirects=false&outboundaltsenabled=false&inboundaltsenabled=false{stops}",
        u8::from(back.is_some()),
    )
}

/// Both days of a trip, or the form field that is wrong and why.
fn days(departure: &str, back: &str, today: NaiveDate) -> Result<(NaiveDate, Option<NaiveDate>), (&'static str, String)> {
    let first = kit::typed_day(departure).ok_or(("departureDate", "Type the date like 2027-01-31".to_owned()))?;
    if first < today {
        return Err(("departureDate", "The departure is in the past".into()));
    }
    if back.trim().is_empty() {
        return Ok((first, None));
    }
    let last = kit::typed_day(back).ok_or(("returnDate", "Type the date like 2027-01-31, or nothing for one way".to_owned()))?;
    if last < first { Err(("returnDate", "The return is before the departure".into())) } else { Ok((first, Some(last))) }
}

enum Place {
    Code(String),
    Several(Vec<Value>),
}

/// What a form field for a place means. A code works even when the list of airports is not there.
fn place(list: Result<&[Airport], &Fault>, typed: &str) -> Result<Place, String> {
    let typed = typed.trim();
    let upper = typed.to_uppercase();
    let code_like = typed.len() == 3 && typed.bytes().all(|b| b.is_ascii_alphabetic());
    let list = match list {
        Ok(list) => list,
        Err(_) if code_like => return Ok(Place::Code(upper)),
        Err(fault) => return Err(format!("{} Type a three-letter airport code instead.", fault.message)),
    };
    if list.iter().any(|airport| airport.code == upper) || city_code(typed).is_some_and(|code| code.eq_ignore_ascii_case(typed)) {
        return Ok(Place::Code(upper));
    }
    let found = search(list, typed);
    match found.as_slice() {
        [] => Err("No airport fits. Type a city, an airport or a three-letter code.".into()),
        [one] => Ok(Place::Code(one.code.clone())),
        many => Ok(Place::Several(many.iter().map(|a| json!({"code": a.code, "name": a.name, "city": a.city, "country": a.country})).collect())),
    }
}

struct Flights;

impl Flights {
    /// Shows the form below the sentence, filled with what is known.
    fn fall_back(screen: &mut Value, trip: Trip, list: &[Airport], why: &str) -> Fault {
        let found = |place: String| code_for(list, &place).filter(|code| code.len() == 3).unwrap_or(place);
        screen["values"] = json!({
            "freeText": screen["values"]["freeText"], "origin": found(trip.from), "destination": found(trip.to),
            "departureDate": trip.departure, "returnDate": trip.back, "adults": trip.adults.max(1).to_string(),
            "stops": if trip.stops.is_empty() { "any" } else { &trip.stops },
        });
        screen["errors"] = Value::Null;
        screen["details"] = json!(true);
        Fault::titled("Fill In the Form", why)
    }

    async fn sentence(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let sentence = ui::clean_line(text(&screen["values"], "freeText"), 1000);
        screen["errors"] = Value::Null;
        if sentence.chars().count() < 5 {
            screen["errors"] = json!({"freeText": "For example: New York to London tomorrow"});
            return Err(Fault::titled("Say a Little More", "For example: New York to London tomorrow."));
        }
        let list = airports(ctx).await?;
        let today = Local::now().date_naive();
        let known = codes(&sentence, |code| list.iter().any(|airport| airport.code == code));
        let mut trip = match &known {
            // Only two codes: no AI is needed to know that it is about today.
            Some((_, _, rest)) if rest.is_empty() => Trip { departure: today.to_string(), ..Trip::default() },
            _ => {
                let question = known.as_ref().map_or(sentence.as_str(), |(_, _, rest)| rest);
                let answer = kit::ask_ai(ctx, &prompt(question, today)).await;
                match answer.map(|answer| read_trip(&answer)) {
                    Ok(Some(trip)) => trip,
                    failed => {
                        let (from, to) = known.map(|(from, to, _)| (from, to)).unwrap_or_default();
                        let why = failed.err().map_or("The AI did not understand this sentence.".to_owned(), |fault| fault.message);
                        return Err(Self::fall_back(screen, Trip { from, to, ..Trip::default() }, &list, &why));
                    }
                }
            }
        };
        if let Some((from, to, _)) = known {
            (trip.from, trip.to) = (from, to);
            if trip.departure.is_empty() {
                trip.departure = today.to_string();
            }
        }
        let missing: Vec<&str> = [("the origin", &trip.from), ("the destination", &trip.to), ("the date", &trip.departure)].iter().filter(|(_, value)| value.is_empty()).map(|(name, _)| *name).collect();
        if !missing.is_empty() {
            let why = format!("The sentence does not say {}.", missing.join(" and "));
            return Err(Self::fall_back(screen, trip, &list, &why));
        }
        let (Some(from), Some(to)) = (code_for(&list, &trip.from), code_for(&list, &trip.to)) else {
            return Err(Self::fall_back(screen, trip, &list, "No airport was found for one of the places."));
        };
        if from == to {
            return Err(Self::fall_back(screen, trip, &list, "The origin and the destination are the same."));
        }
        match days(&trip.departure, &trip.back, today) {
            Err((_, why)) => Err(Self::fall_back(screen, trip, &list, &format!("{why}."))),
            Ok((first, last)) => {
                ui::open_url(ctx, &address(&from, &to, first, last, trip.adults.max(1), &trip.stops)).await?;
                Ok(After::Said("Opened Skyscanner".into()))
            }
        }
    }

    /// Opens the search of the form, or asks which of several airports is meant.
    async fn form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let list = airports(ctx).await;
        let list = list.as_ref().map(|list| list.as_slice());
        let values = screen["values"].clone();
        let mut places = vec![];
        for side in ["origin", "destination"] {
            match place(list, text(&values, side)) {
                Ok(Place::Code(code)) => places.push(code),
                Ok(Place::Several(found)) => {
                    screen["errors"] = Value::Null;
                    screen["choosing"] = json!({"side": side, "typed": ui::clean_line(text(&values, side), 100), "found": found});
                    return Ok(After::Redraw);
                }
                Err(why) => return Err(wrong(screen, side, why)),
            }
        }
        let [from, to] = [0, 1].map(|index| places.get(index).cloned().unwrap_or_default());
        if from == to {
            return Err(wrong(screen, "destination", "This is the same place as the origin".into()));
        }
        let (first, last) = days(text(&values, "departureDate"), text(&values, "returnDate"), Local::now().date_naive()).map_err(|(field, why)| wrong(screen, field, why))?;
        let adults = text(&values, "adults").parse::<u64>().ok().filter(|n| (1..=8).contains(n));
        let adults = adults.ok_or_else(|| wrong(screen, "adults", "Choose a number from 1 to 8".into()))?;
        screen["errors"] = Value::Null;
        ui::open_url(ctx, &address(&from, &to, first, last, adults, text(&values, "stops"))).await?;
        Ok(After::Said("Opened Skyscanner".into()))
    }

    fn chooser(choosing: &Value, screen: &Value, view: &mut View) -> (String, Value) {
        let typed = text(choosing, "typed");
        let rows = kit::array(&choosing["found"]).iter().map(|airport| {
            let code = text(airport, "code");
            let choose = view.action("Choose Airport", "choose", code);
            let subtitle = [text(airport, "city"), text(airport, "country")].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(", ");
            Row { id: code, title: text(airport, "name"), subtitle: &subtitle, icon: kit::icon("✈️", ""), extras: vec![code.into()], actions: vec![choose] }.build()
        });
        let rows: Vec<Value> = rows.collect();
        let mut root = kit::collection(screen, rows, json!({"searchBarPlaceholder": "Search airports..."}));
        root["props"]["backActionId"] = json!(view.callback("unchoose", Value::Null));
        (format!("{} for “{typed}”", if choosing["side"] == "origin" { "Origin" } else { "Destination" }), root)
    }
}

fn wrong(screen: &mut Value, field: &str, why: String) -> Fault {
    let fault = Fault::titled("Check the Form", why.clone());
    screen["errors"] = Value::Object([(field.to_owned(), json!(why))].into_iter().collect());
    fault
}

/// A field that shows what the state says. The state follows every submit, so nothing typed is lost.
fn field(kind: &str, id: &str, title: &str, screen: &Value, extra: Value) -> Value {
    let mut node = kit::field(kind, id, title, screen, json!(""), extra);
    if let Some(props) = node["props"].as_object_mut() {
        let value = props.get("defaultValue").cloned().unwrap_or_default();
        props.insert("value".into(), value);
    }
    node
}

impl App for Flights {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        let manual = command == "search-flights-manual";
        json!({"manual": manual, "details": manual, "values": {"freeText": "", "origin": "", "destination": "", "departureDate": "", "returnDate": "", "adults": "1", "stops": "any"}})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["choosing"].is_object() {
            return Self::chooser(&screen["choosing"], screen, view);
        }
        let (manual, details) = (screen["manual"] == true, screen["details"] == true);
        let (mut children, mut actions) = (vec![], vec![]);
        if details {
            actions.push(view.submit("Search on Skyscanner", "form", Value::Null));
        }
        if !manual {
            // Only a submit sends what was typed.
            actions.push(view.submit(if details { "Try the Sentence Again" } else { "Search Flights" }, "sentence", Value::Null));
            children.push(field("TextField", "freeText", "Where are we going?", screen, json!({"placeholder": "NYC to LA next Monday for 2"})));
        }
        if details {
            if !manual {
                children.push(ui::node("Form.Separator", json!({}), vec![]));
            }
            // The app checks required fields before every submit, also before that of the sentence.
            let place = json!({"placeholder": "City, airport or code", "required": manual});
            let adults: Vec<Value> = (1..=8).map(|n: u8| json!([n.to_string(), n.to_string()])).collect();
            children.extend([
                field("TextField", "origin", "Origin", screen, place.clone()),
                field("TextField", "destination", "Destination", screen, place),
                field("DatePicker", "departureDate", "Departure Date", screen, json!({"required": manual})),
                field("DatePicker", "returnDate", "Return Date (Optional)", screen, json!({})),
                field("Dropdown", "adults", "Adults", screen, json!({"options": adults})),
                field("Dropdown", "stops", "Stops", screen, json!({"options": [["any", "Any"], ["direct", "Direct Only"], ["multiStop", "With Stops"]]})),
                kit::describe("", "Airports: OpenFlights, Open Database License"),
            ]);
        }
        ("Search Flights".into(), kit::form(children, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let Some(values) = screen["values"].as_object_mut() {
            for (name, value) in payload["formValues"].as_object().into_iter().flatten() {
                // An empty date arrives as null.
                values.insert(name.clone(), json!(value.as_str().unwrap_or_default()));
            }
        }
        match verb {
            "sentence" => self.sentence(ctx, screen).await,
            "form" => self.form(ctx, screen).await,
            "choose" => {
                let side = text(&screen["choosing"], "side").to_owned();
                if let Some(values) = screen["values"].as_object_mut() {
                    values.insert(side, data);
                }
                screen["choosing"] = Value::Null;
                self.form(ctx, screen).await
            }
            _ => {
                screen["choosing"] = Value::Null;
                Ok(After::Redraw)
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Flights, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = concat!(
        "507,\"London Heathrow Airport\",\"London\",\"United Kingdom\",\"LHR\",\"EGLL\",51.4,-0.4,83,0,\"E\",\"Europe/London\",\"airport\",\"OurAirports\"\n",
        "502,\"London Gatwick Airport\",\"London\",\"United Kingdom\",\"LGW\",\"EGKK\",1,2\n",
        "3797,\"John F Kennedy, \\\"JFK\\\" Airport\",\"New York\",\"United States\",\"JFK\",\"KJFK\",1,2\n",
        "3484,\"Los Angeles International Airport\",\"Los Angeles\",\"United States\",\"LAX\",\"KLAX\",1,2\n",
        "9,\"Alma-Ata\",\"Алматы\",\"Kazakhstan\",\"ALA\",\"UAAA\",1,2\n",
        "10,\"No Code\",\"Nowhere\",\"X\",\\N,\"ABCD\",1,2\n",
        "broken line\n\n",
    );

    fn day(raw: &str) -> NaiveDate {
        kit::typed_day(raw).unwrap()
    }

    #[test]
    fn the_list_is_read_and_searched() {
        let list = read_list(SAMPLE);
        assert_eq!(list.iter().map(|a| a.code.as_str()).collect::<Vec<_>>(), ["LHR", "LGW", "JFK", "LAX", "ALA"]);
        assert_eq!(list[2].name, "John F Kennedy, \"JFK\" Airport");
        let found = |typed: &str| search(&list, typed).iter().map(|a| a.code.clone()).collect::<Vec<_>>();
        assert_eq!(found("lgw"), ["LGW"]);
        assert_eq!(found("London"), ["LHR", "LGW"]);
        assert_eq!(found("алм"), ["ALA"]);
        assert_eq!(found("united s"), ["JFK", "LAX"]);
        assert!(found("l").is_empty() && found("").is_empty() && found("👋👋").is_empty());
        assert_eq!(code_for(&list, "London, United Kingdom").as_deref(), Some("LOND"));
        assert_eq!(code_for(&list, "Heathrow").as_deref(), Some("LHR"));
        assert_eq!(code_for(&list, "Atlantis"), None);
    }

    #[test]
    fn codes_in_a_sentence() {
        let known = |code: &str| ["JFK", "LAX", "HOW", "FLY"].contains(&code);
        let read = |sentence: &str| codes(sentence, known).map(|(from, to, rest)| format!("{from} {to} {rest}"));
        assert_eq!(read("JFK to LAX").as_deref(), Some("JFK LAX "));
        assert_eq!(read("jfk-lax tomorrow").as_deref(), Some("JFK LAX tomorrow"));
        assert_eq!(read("Билет JFK → LAX на 2026-12-30").as_deref(), Some("JFK LAX Билет на 2026-12-30"));
        assert_eq!((read("tell me how to fly there"), read("JFK to XYZ"), read(""), read("JFK to"), read("👋 → 👋")), (None, None, None, None, None));
    }

    #[test]
    fn answers_of_an_ai_are_checked() {
        let trip = read_trip("Sure!\n```json\n{\"originLocation\":\" Paris \",\"destinationLocation\":\"Rome\",\"departureDate\":\"2027-02-03\",\"returnDate\":\"soon\",\"adults\":99,\"stops\":\"direct\"}\n```").unwrap();
        assert_eq!(trip, Trip { from: "Paris".into(), to: "Rome".into(), departure: "2027-02-03".into(), back: String::new(), adults: 1, stops: "direct".into() });
        assert_eq!(read_trip("{}").unwrap(), Trip { adults: 1, stops: "any".into(), ..Trip::default() });
        for bad in ["", "no", "}{", "{x}", "[1]"] {
            assert_eq!(read_trip(bad), None, "{bad}");
        }
    }

    #[test]
    fn addresses_and_days() {
        let start = "https://www.skyscanner.com/transport/flights/";
        let end = "&preferdirects=false&outboundaltsenabled=false&inboundaltsenabled=false";
        assert_eq!(address("JFK", "LOND", day("2027-02-03"), None, 1, "any"), format!("{start}jfk/lond/270203/?adultsv2=1&cabinclass=economy&childrenv2=&rtn=0{end}"));
        assert_eq!(
            address("JFK", "LAX", day("2027-02-03"), Some(day("2027-02-10")), 3, "direct"),
            format!("{start}jfk/lax/270203/270210/?adultsv2=3&cabinclass=economy&childrenv2=&rtn=1{end}&stops=!oneStop,!twoPlusStops")
        );
        let today = day("2027-01-01");
        assert_eq!(days("2027-01-01", "", today), Ok((today, None)));
        assert_eq!(days("2026-12-31", "", today).unwrap_err().0, "departureDate");
        assert_eq!(days("2027-01-05", "2027-01-04", today).unwrap_err().0, "returnDate");
        assert!(days("завтра", "", today).is_err() && days("2027-01-05", "x", today).is_err());
    }

    #[test]
    fn places_of_the_form() {
        let list = read_list(SAMPLE);
        let code = |typed: &str| match place(Ok(&list), typed) {
            Ok(Place::Code(code)) => code,
            Ok(Place::Several(found)) => format!("{} airports", found.len()),
            Err(why) => why,
        };
        assert_eq!([code(" lhr "), code("nyc"), code("los ang"), code("london")], ["LHR", "NYC", "LAX", "2 airports"]);
        assert!(code("Атлантида").starts_with("No airport"));
        let gone = Fault::from("Not there.");
        assert!(matches!(place(Err(&gone), "jfk"), Ok(Place::Code(code)) if code == "JFK"));
        assert!(place(Err(&gone), "london").is_err_and(|why| why.contains("three-letter")));
    }
}
