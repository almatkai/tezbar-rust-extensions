//! Dutch License Plate Search: vehicles in the open data of the Dutch vehicle authority.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DATASET: &str = "https://opendata.rdw.nl/resource/m9d7-ebf2.json";
const FIELDS: &str = "kenteken,merk,handelsbenaming,eerste_kleur,aantal_cilinders,cilinderinhoud,lengte,breedte,\
massa_ledig_voertuig,massa_rijklaar,toegestane_maximum_massa_voertuig,maximum_massa_trekken_ongeremd,\
maximum_trekken_massa_geremd,datum_eerste_toelating_dt,datum_eerste_tenaamstelling_in_nederland_dt,\
vervaldatum_apk_dt,wam_verzekerd,tellerstandoordeel,catalogusprijs,bruto_bpm";

/// The condition for a text, quoted so that it stays a text.
fn condition(query: &str) -> Option<String> {
    let text = query.to_uppercase().replace('\'', "''").replace(['%', '\\'], "");
    let text = text.trim();
    // Plates are stored without the dashes people write.
    let plate: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if plate.is_empty() {
        return None;
    }
    Some(format!("kenteken LIKE '{plate}%' or merk LIKE '%{text}%' or handelsbenaming LIKE '%{text}%'"))
}

/// The service sends most numbers as texts.
fn number(car: &Value, key: &str) -> Option<String> {
    let text = car[key].as_str().map(str::to_owned).or_else(|| car[key].as_number().map(|n| n.to_string()))?;
    let whole = text.split('.').next().unwrap_or_default();
    let valid = !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) && whole.bytes().any(|b| b != b'0');
    valid.then_some(text)
}

fn measure(car: &Value, key: &str, unit: &str) -> String {
    let whole = number(car, key).and_then(|n| n.split('.').next().map(|n| shared::grouped(n, ',')));
    whole.map_or_else(|| "Unknown".into(), |n| format!("{n} {unit}").trim().to_owned())
}

fn euro(car: &Value, key: &str) -> String {
    number(car, key).and_then(|n| shared::amount(&n)).map_or_else(|| "Unknown".into(), |n| format!("€ {n}"))
}

fn known(text: String) -> String {
    if text.trim().is_empty() { "Unknown".into() } else { text }
}

fn facts(car: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| known(ui::text(car, key).to_owned());
    let date = |key: &str| known(shared::day(ui::text(car, key)));
    let blank = || ("", String::new());
    vec![
        ("License plate", text("kenteken")),
        ("Brand", text("merk")),
        ("Trade name", text("handelsbenaming")),
        ("Color", text("eerste_kleur")),
        blank(),
        ("Number of cylinders", measure(car, "aantal_cilinders", "")),
        ("Cylinder capacity", measure(car, "cilinderinhoud", "cm³")),
        blank(),
        ("Length", measure(car, "lengte", "cm")),
        ("Width", measure(car, "breedte", "cm")),
        ("Empty vehicle mass", measure(car, "massa_ledig_voertuig", "kg")),
        ("Mass in running order", measure(car, "massa_rijklaar", "kg")),
        ("Maximum permitted mass", measure(car, "toegestane_maximum_massa_voertuig", "kg")),
        ("Unbraked towing mass", measure(car, "maximum_massa_trekken_ongeremd", "kg")),
        ("Braked towing mass", measure(car, "maximum_trekken_massa_geremd", "kg")),
        blank(),
        ("First admission", date("datum_eerste_toelating_dt")),
        ("First registration in the Netherlands", date("datum_eerste_tenaamstelling_in_nederland_dt")),
        ("APK expiration date", date("vervaldatum_apk_dt")),
        ("Insured", text("wam_verzekerd")),
        ("Odometer check", text("tellerstandoordeel")),
        blank(),
        ("Catalog price", euro(car, "catalogusprijs")),
        ("Gross BPM", euro(car, "bruto_bpm")),
    ]
}

async fn load(state: &mut Value) {
    let Some(condition) = condition(ui::text(state, "query")) else {
        state["result"] = Value::Null;
        return;
    };
    let condition = sdk::encode_component(&condition);
    let url = format!("{DATASET}?$select={FIELDS}&$where={condition}&$limit=25");
    state["result"] = match web::Request::get(url).json().await {
        Ok(rows) if rows.is_array() => json!({"rows": rows}),
        Ok(_) => json!({"error": "RDW sent an answer this extension cannot read"}),
        Err(error) => json!({"error": error}),
    };
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let result = &state["result"];
    let cars = list(&result["rows"]);
    let content = if let Some(error) = result["error"].as_str() {
        shared::failure(&mut view, "Could not search", error, "", false)
    } else if result.is_null() {
        ui::empty("List.EmptyView", "Type a license plate, brand or model", "For example AB-123-C, Volvo or Golf.", &[])
    } else if cars.is_empty() {
        ui::empty("List.EmptyView", "No vehicles found", &format!("Nothing is registered under \"{query}\"."), &[])
    } else {
        let rows = cars.iter().enumerate().map(|(index, car)| {
            let plate = ui::text(car, "kenteken");
            let actions = vec![
                view.action("Copy License Plate", "copy", plate),
                view.action("Refresh", "refresh", Value::Null),
            ];
            let (model, brand) = (ui::text(car, "handelsbenaming"), ui::text(car, "merk"));
            let mut row = ui::list_item(&index.to_string(), plate, model, Some(brand), actions);
            row["children"] = json!([shared::side_panel("", &facts(car))]);
            row
        });
        ui::section("Vehicles", rows.collect())
    };
    let mut root = shared::search_list(&query, "Search by license plate, brand or model", vec![content]);
    root["props"]["isShowingDetail"] = json!(!cars.is_empty());
    shared::finish(view, state, "Dutch License Plates", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => *state = json!({"query": ""}),
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            if !ui::text(state, "query").is_empty() {
                shared::pause().await;
            }
            load(state).await;
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                load(state).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_stays_inside_its_quotes() {
        let expected = "kenteken LIKE 'O''NEILL%' or merk LIKE '%O''NEI-LL%' or handelsbenaming LIKE '%O''NEI-LL%'";
        assert_eq!(condition("o'nei-ll%").as_deref(), Some(expected));
        assert!(condition("ab-123-c").is_some_and(|c| c.starts_with("kenteken LIKE 'AB123C%' or")));
        for empty in ["", "  ", "%", "-"] {
            assert_eq!(condition(empty), None, "{empty}");
        }
    }

    #[test]
    fn numbers_come_as_texts_or_numbers() {
        let car = json!({"a": "1995", "b": 667, "c": "0", "d": "ж", "e": "750.5", "f": -3});
        assert_eq!(measure(&car, "a", "cm³"), "1,995 cm³");
        assert_eq!(euro(&car, "b"), "€ 667,00");
        assert_eq!(euro(&car, "e"), "€ 750,50");
        for key in ["c", "d", "f", "missing"] {
            assert_eq!(measure(&car, key, "kg"), "Unknown", "{key}");
        }
    }
}
