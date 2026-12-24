//! IATA Code Decoder: airports, airlines and aircraft by the start of their IATA code.
//!
//! The author's lookup server no longer answers, so the lists that it served are read from its
//! public repository and searched here by the same rule.
use crate::{
    dataset::{self, Loaded, Source},
    regions,
    shared::{self, ACT, RUN, SEARCH},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SHOWN: usize = 50;

struct Kind {
    source: Source,
    title: &'static str,
    one: &'static str,
    example: &'static str,
    /// No code of this kind is longer.
    length: usize,
}

const AIRPORTS: Kind = Kind {
    source: Source {
        name: "airports",
        url: "https://raw.githubusercontent.com/timrogers/iata-code-decoder-api/main/data/airports.json",
        days: 7,
        reduce: airports,
    },
    title: "Airports",
    one: "airport",
    example: "SFO",
    length: 3,
};

const AIRLINES: Kind = Kind {
    source: Source {
        name: "airlines",
        url: "https://raw.githubusercontent.com/timrogers/iata-code-decoder-api/main/data/airlines.json",
        days: 7,
        reduce: airlines,
    },
    title: "Airlines",
    one: "airline",
    example: "B6",
    length: 2,
};

const AIRCRAFT: Kind = Kind {
    source: Source {
        name: "aircraft",
        url: "https://raw.githubusercontent.com/timrogers/iata-code-decoder-api/main/data/aircraft.json",
        days: 7,
        reduce: aircraft,
    },
    title: "Aircraft",
    one: "aircraft",
    example: "738",
    length: 3,
};

/// Keeps the entries that have a code, with only the named fields.
fn keep(data: &Value, fields: &[&str]) -> Option<Vec<Value>> {
    let rows = data.as_array()?.iter().filter(|row| !ui::text(row, "iata_code").is_empty());
    Some(rows.map(|row| fields.iter().map(|field| ((*field).to_owned(), row[*field].clone())).collect()).collect())
}

fn airports(data: &Value) -> Option<Vec<Value>> {
    keep(data, &["iata_code", "name", "city_name", "iata_country_code", "latitude", "longitude"])
}

fn airlines(data: &Value) -> Option<Vec<Value>> {
    keep(data, &["iata_code", "name", "logo_symbol_url", "conditions_of_carriage_url"])
}

fn aircraft(data: &Value) -> Option<Vec<Value>> {
    keep(data, &["iata_code", "name"])
}

fn found<'a>(rows: &'a [Value], kind: &Kind, query: &str) -> Vec<&'a Value> {
    let code = query.to_ascii_uppercase();
    if code.is_empty() || code.chars().count() > kind.length {
        return vec![];
    }
    rows.iter().filter(|row| ui::text(row, "iata_code").to_ascii_uppercase().starts_with(&code)).take(SHOWN).collect()
}

fn place(airport: &Value) -> String {
    let code = ui::text(airport, "iata_country_code");
    let country = format!("{} {}", regions::name(code).unwrap_or(code), shared::flag(code));
    let parts = [ui::text(airport, "city_name").trim(), country.trim()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

fn row(view: &mut ui::View, index: usize, item: &Value) -> Value {
    let name = ui::clean_line(ui::text(item, "name"), 300);
    let mut actions = vec![];
    if let (Some(latitude), Some(longitude)) = (item["latitude"].as_f64(), item["longitude"].as_f64()) {
        actions.push(view.action("Open in Google Maps", "open", format!("https://maps.google.com/maps?q={latitude},{longitude}")));
    }
    actions.push(view.action("Copy Name to Clipboard", "copy", name.as_str()));
    let conditions = ui::text(item, "conditions_of_carriage_url");
    if !conditions.is_empty() {
        actions.push(view.action("Open Conditions of Carriage", "open", conditions));
    }
    let place = place(item);
    let mut row = ui::list_item(&index.to_string(), ui::text(item, "iata_code"), &name, Some(&place), actions);
    let logo = ui::text(item, "logo_symbol_url");
    if logo.starts_with("https://") {
        row["props"]["icon"] = json!(logo);
    }
    row
}

fn show(state: &mut Value, kind: &Kind, loaded: Result<Loaded, shared::Problem>) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let mut notice = None;
    let child = match loaded {
        Err(problem) => {
            let title = format!("Could not load the {} list", kind.one);
            shared::failed(&mut view, &title, &shared::outcome(Err(problem)))
        }
        Ok(loaded) => {
            notice = loaded.old;
            let found = found(&loaded.rows, kind, &query);
            if query.is_empty() {
                let refresh = [view.action("Refresh", "refresh", Value::Null)];
                let text = format!("For example {}. The first letters are enough.", kind.example);
                ui::empty("List.EmptyView", &format!("Type an {} code", kind.one), &text, &refresh)
            } else if found.is_empty() {
                let refresh = [view.action("Refresh", "refresh", Value::Null)];
                let text = format!("IATA {} codes have {} characters.", kind.one, kind.length);
                ui::empty("List.EmptyView", &format!("No {} code starts with \"{query}\"", kind.one), &text, &refresh)
            } else {
                let rows: Vec<Value> = found.iter().enumerate().map(|(index, item)| row(&mut view, index, item)).collect();
                ui::section(&format!("{} ({})", kind.title, rows.len()), rows)
            }
        }
    };
    let root = shared::search_list(&query, &format!("Enter an {} IATA code", kind.one), vec![child]);
    let reply = shared::finish(view, state, kind.title, root);
    match notice {
        Some(notice) => shared::notify(reply, &notice, false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = match command {
        "airports" => &AIRPORTS,
        "airlines" => &AIRLINES,
        "aircraft" => &AIRCRAFT,
        _ => return Err("Unknown command".into()),
    };
    let mut fresh = false;
    match op {
        RUN => *state = json!({"query": shared::term(ui::text(payload, "searchText"))}),
        SEARCH => state["query"] = json!(shared::term(ui::text(payload, "searchText"))),
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            fresh = verb == "refresh";
        }
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = dataset::load(ctx, &kind.source, fresh).await;
    Ok(show(state, kind, loaded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_from_the_start() {
        let rows = keep(
            &json!([{"iata_code": "SFO", "name": "a", "id": 1}, {"iata_code": "SF", "name": "b"}, {"iata_code": null}, {"iata_code": "OSF"}]),
            &["iata_code", "name"],
        )
        .unwrap();
        assert_eq!(rows[0], json!({"iata_code": "SFO", "name": "a"}));
        assert_eq!(rows.len(), 3);
        for (query, count) in [("sf", 2), ("SFO", 1), ("sfoo", 0), ("", 0), ("ж", 0), ("🛫🛫🛫🛫", 0)] {
            assert_eq!(found(&rows, &AIRPORTS, query).len(), count, "{query}");
        }
        assert!(keep(&json!({"data": []}), &[]).is_none());
    }

    #[test]
    fn an_airport_names_its_country() {
        assert_eq!(place(&json!({"city_name": "Oslo", "iata_country_code": "NO"})), "Oslo, Norway 🇳🇴");
        assert_eq!(place(&json!({"iata_country_code": "XK"})), "XK 🇽🇰");
        assert_eq!(place(&json!({})), "");
    }
}