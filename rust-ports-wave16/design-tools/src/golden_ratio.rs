//! Golden Ratio: divide and extend a length by the golden or the silver ratio.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const GOLDEN: f64 = 1.618_033_988_75;
const SILVER: f64 = std::f64::consts::SQRT_2;

struct Lengths {
    shorter: String,
    longer: String,
    small_part: String,
    large_part: String,
}

fn lengths(number: f64, ratio: f64) -> Lengths {
    let small = number / (1.0 + ratio);
    let text = |value: f64| format!("{value:.2}");
    Lengths { shorter: text(number / ratio), longer: text(number * ratio), small_part: text(small), large_part: text(number - small) }
}

/// The length as a rectangle divided in two: a square, and what is left beside it.
fn drawing(parts: &Lengths, number: f64, golden: bool) -> String {
    let (square, rest) = if golden { (&parts.large_part, &parts.small_part) } else { (&parts.small_part, &parts.large_part) };
    format!(
        "<svg width=\"{number:.2}\" height=\"{square}\" xmlns=\"http://www.w3.org/2000/svg\">\n  \
         <rect width=\"{square}\" height=\"{square}\" fill=\"skyblue\" />\n  \
         <rect x=\"{square}\" width=\"{rest}\" height=\"{square}\" fill=\"lightcoral\" />\n</svg>"
    )
}

fn show(state: &mut Value, golden: bool) -> Value {
    let (title, ratio) = if golden { ("Golden Ratio", GOLDEN) } else { ("Silver Ratio", SILVER) };
    let mut view = ui::View::default();
    let query = ui::text(shared::top(state), "q");
    // Below this every result would be 0.00.
    let number = shared::amount(query).filter(|n| *n >= 0.02);
    let children = match number {
        None => {
            let hint = "Its sides and parts in this ratio appear here";
            vec![ui::empty("List.EmptyView", "Type a number greater than zero", hint, &[])]
        }
        Some(number) => {
            let parts = lengths(number, ratio);
            let total = format!("{}, {}, {}", parts.small_part, parts.large_part, shared::short(number, 4));
            let split = format!("{} + {}", parts.small_part, parts.large_part);
            [
                ("Short Side", parts.shorter.as_str(), parts.shorter.clone()),
                ("Long Side", parts.longer.as_str(), parts.longer.clone()),
                ("Total", split.as_str(), total),
                ("SVG Rectangle", "A rectangle divided in this ratio", drawing(&parts, number, golden)),
            ]
            .into_iter()
            .map(|(name, shown, copied)| {
                let copy = if name == "SVG Rectangle" { "Copy SVG".to_owned() } else { format!("Copy {name}") };
                let actions = vec![view.action(&copy, "copy", copied)];
                ui::list_item(name, name, shown, None, actions)
            })
            .collect()
        }
    };
    let props = shared::searchable(state, "Type a number");
    shared::finish(view, state, title, ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Step::Done(reply) = shared::step(ctx, op, payload, state, json!({})).await? {
        return Ok(reply);
    }
    Ok(show(state, command == "golden-ratio"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_is_divided_and_extended() {
        let golden = lengths(100.0, GOLDEN);
        assert_eq!([golden.shorter, golden.longer], ["61.80", "161.80"]);
        assert_eq!([golden.small_part, golden.large_part], ["38.20", "61.80"]);
        let silver = lengths(100.0, SILVER);
        assert_eq!([silver.shorter, silver.longer], ["70.71", "141.42"]);
        assert_eq!([silver.small_part, silver.large_part], ["41.42", "58.58"]);
    }

    #[test]
    fn the_drawing_starts_with_a_square() {
        let svg = drawing(&lengths(100.0, GOLDEN), 100.0, true);
        assert!(svg.starts_with("<svg width=\"100.00\" height=\"61.80\" xmlns="), "{svg}");
        assert!(svg.contains("<rect x=\"61.80\" width=\"38.20\" height=\"61.80\""), "{svg}");
        assert!(drawing(&lengths(100.0, SILVER), 100.0, false).contains("height=\"41.42\""));
    }
}
