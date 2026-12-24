//! Better Deal: price per item and per unit, with the last five products for comparison.
use crate::shared;
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "deals";
const KEPT: usize = 5;

/// "$1,299.50", "3,5" or "12 pcs" as a number above zero.
fn number(input: &str) -> Option<f64> {
    let digits: String = input
        .trim()
        .trim_start_matches(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | '.' | ','))
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | ',' | ' ' | '\u{a0}' | '\''))
        .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\''))
        .collect();
    let digits = digits.trim_end_matches(['.', ',']);
    let (commas, dots) = (digits.matches(',').count(), digits.matches('.').count());
    let plain = match (commas, dots) {
        (0, 0 | 1) => digits.to_owned(),
        // The last mark is the decimal one when both are there.
        (_, 1) if digits.rfind('.') > digits.rfind(',') => digits.replace(',', ""),
        (1, _) if dots > 0 => digits.replace('.', "").replace(',', "."),
        // "1,299" is a thousand, "0,125" and "3,5" are not.
        (1, 0) => match digits.split_once(',') {
            Some((whole, rest)) if rest.len() == 3 && (1..=3).contains(&whole.len()) && !whole.starts_with('0') => format!("{whole}{rest}"),
            _ => digits.replace(',', "."),
        },
        (_, 0) => digits.replace(',', ""),
        _ => digits.replace('.', ""),
    };
    plain.parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0 && *n < 1e15)
}

/// Two decimals, and more for a small price: 0.0042 would otherwise be 0.00.
fn money(value: f64) -> String {
    if value >= 0.1 || value <= 0.0 {
        return format!("${value:.2}");
    }
    let places = (-value.log10().floor()) as usize + 2;
    format!("${value:.*}", places.min(12))
}

struct Costs {
    price: f64,
    quantity: f64,
    size: Option<f64>,
}

impl Costs {
    fn of(record: &Value) -> Option<Self> {
        let positive = |key: &str| record[key].as_f64().filter(|n| n.is_finite() && *n > 0.0);
        Some(Self { price: positive("price")?, quantity: positive("quantity")?, size: positive("unitSize") })
    }

    fn item(&self) -> f64 {
        self.price / self.quantity
    }

    fn unit(&self) -> Option<f64> {
        self.size.map(|size| self.item() / size)
    }
}

fn records(store: &Value) -> Vec<(&Value, Costs)> {
    shared::list(&store["items"]).iter().filter_map(|record| Some((record, Costs::of(record)?))).take(KEPT).collect()
}

/// The cheapest record: by unit when every record has a size, else by item.
fn cheapest(records: &[(&Value, Costs)]) -> Option<usize> {
    if records.len() < 2 {
        return None;
    }
    let sized = records.iter().all(|(_, costs)| costs.size.is_some());
    let mixed = records.iter().any(|(_, costs)| costs.size.is_some()) && !sized;
    let cost = |costs: &Costs| if sized { costs.unit().unwrap_or(f64::MAX) } else { costs.item() };
    let best = records.iter().enumerate().min_by(|a, b| cost(&a.1 .1).total_cmp(&cost(&b.1 .1)))?.0;
    // Sizes on some records only: the prices per item cannot be compared.
    (!mixed).then_some(best)
}

fn current(costs: &Costs) -> Value {
    let row = |key: &str, title: &str, text: String| shared::row(key, title, "", &[text], &[]);
    let mut rows = vec![
        row("price", "Price", format!("{} x {}", money(costs.price), costs.quantity)),
        row("item", "Unit Cost", format!("{} per item", money(costs.item()))),
    ];
    if let (Some(size), Some(unit)) = (costs.size, costs.unit()) {
        rows.push(row("size", "Unit Size", size.to_string()));
        rows.push(row("unit", "Cost per Unit Size", format!("{} per unit size", money(unit))));
    }
    ui::section("Current Input", rows)
}

/// `state.current` holds the input of the first command.
fn draw(state: &mut Value, store: &Value) -> Value {
    let mut view = View::default();
    let records = records(store);
    let best = cheapest(&records);
    let mut sections: Vec<Value> = Costs::of(&state["current"]).as_ref().map(current).into_iter().collect();
    if records.is_empty() && sections.is_empty() {
        let text = "Run Calculate Better Deal with a price and a quantity. The last five products appear here.";
        let root = ui::node("List", json!({}), vec![ui::empty("List.EmptyView", "No records yet", text, &[])]);
        return view.finish(state, "Better Deal", root);
    }
    let clear = view.action("Clear All Records", "clear", Value::Null);
    let rows: Vec<Value> = records
        .iter()
        .enumerate()
        .map(|(index, (record, costs))| {
            let id = ui::text(record, "id");
            let actions = [view.action("Delete This Record", "delete", id), clear.clone()];
            let mut notes = vec![format!("{}/item", money(costs.item()))];
            notes.extend(costs.unit().map(|unit| format!("{}/unit size", money(unit))));
            if best == Some(index) {
                notes.insert(0, "Best deal".into());
            }
            let title = format!("{} for {}", money(costs.price), costs.quantity);
            shared::row(&format!("d{index}"), &title, &shared::local(&record["at"], "%-d %b %Y, %H:%M"), &notes, &actions)
        })
        .collect();
    if !rows.is_empty() {
        sections.push(ui::section("Previous Records", rows));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter records"}), sections);
    view.finish(state, "Better Deal", root)
}

async fn add(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let given = &payload["argumentValues"];
    let size = ui::text(given, "unitSize").trim();
    let read = |name: &str, text: &str| number(text).ok_or(format!("{name} must be a number above zero"));
    let price = read("Cost", ui::text(given, "price"))?;
    let quantity = read("Quantity", ui::text(given, "quantity"))?;
    let size = if size.is_empty() { None } else { Some(read("Unit size", size)?) };
    let now = Utc::now();
    let id = format!("{:x}-{:x}", now.timestamp_micros(), crate::random::below(1 << 20)?);
    let record = json!({"id": id, "price": price, "quantity": quantity, "unitSize": size, "at": now.to_rfc3339()});
    state["current"] = record.clone();
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut items = vec![record];
        items.extend(shared::list(&store["items"]).iter().take(KEPT - 1).cloned());
        store["items"] = json!(items);
        Ok(())
    })
    .await?;
    Ok(draw(state, &store))
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, id: Option<String>) -> CoreResult {
    let (title, message, button) = match id {
        Some(_) => ("Delete this record?", "It cannot be restored.", "Delete"),
        None => ("Clear all records?", "They cannot be restored.", "Clear All"),
    };
    if !shared::confirm(ctx, title, message, button).await? {
        return Ok(sdk::unchanged());
    }
    let notice = if id.is_some() { "Record deleted" } else { "All records cleared" };
    let store = sdk::update_store(ctx, STORE, move |store| {
        let mut items = shared::list(&store["items"]).to_vec();
        items.retain(|record| id.as_deref().is_some_and(|id| record["id"] != id));
        store["items"] = json!(items);
        Ok(())
    })
    .await?;
    Ok(shared::with_notice(draw(state, &store), notice, true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            if command == "index" {
                return add(ctx, payload, state).await;
            }
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, id)) if verb == "delete" => return delete(ctx, state, Some(id.as_str().unwrap_or_default().to_owned())).await,
            Some(_) => return delete(ctx, state, None).await,
            None => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    let store = sdk::read_store(ctx, STORE).await?;
    Ok(draw(state, &store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_people_write_them() {
        for (input, expected) in [
            ("4", 4.0),
            (" $3.50 ", 3.5),
            ("3,5", 3.5),
            ("0,125", 0.125),
            ("1,299", 1299.0),
            ("1,299.50", 1299.5),
            ("1.299,50 €", 1299.5),
            ("1,234,567", 1_234_567.0),
            ("1.234.567", 1_234_567.0),
            ("1 000", 1000.0),
            ("€12 pcs", 12.0),
            (".5", 0.5),
            ("500₸", 500.0),
        ] {
            assert_eq!(number(input), Some(expected), "{input}");
        }
        for bad in ["", "0", "-3", "abc", "яблоко", "1-2", "🍎", "$", "99999999999999999999999"] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }

    #[test]
    fn small_prices_keep_their_digits() {
        assert_eq!((money(3.0), money(1299.5), money(0.25)), ("$3.00".into(), "$1299.50".into(), "$0.25".into()));
        assert_eq!((money(0.0042), money(0.012345)), ("$0.00420".into(), "$0.0123".into()));
    }

    #[test]
    fn the_best_deal_needs_comparable_records() {
        let store = |items: Value| json!({"items": items});
        let best = |items: Value| cheapest(&records(&store(items)));
        let record = |price: f64, quantity: f64, size: Value| json!({"price": price, "quantity": quantity, "unitSize": size});
        assert_eq!(best(json!([record(4.0, 2.0, Value::Null), record(3.0, 3.0, Value::Null)])), Some(1));
        // 2 per item but 0.02 per unit beats 1 per item and 0.1 per unit.
        assert_eq!(best(json!([record(1.0, 1.0, json!(10)), record(2.0, 1.0, json!(100))])), Some(1));
        assert_eq!(best(json!([record(1.0, 1.0, json!(10)), record(2.0, 1.0, Value::Null)])), None);
        assert_eq!(best(json!([record(1.0, 1.0, Value::Null), {"price": 0, "quantity": 1}, 5])), None);
    }
}
