//! A cheat sheet of time complexities, from constant to factorial.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Notation, name, how good it is and the color of that.
const CLASSES: [(&str, &str, &str, &str); 7] = [
    ("O(1)", "Constant time", "Best", "green"),
    ("O(log n)", "Logarithmic time", "Excellent", "green"),
    ("O(n)", "Linear time", "Good", "blue"),
    ("O(n log n)", "Linearithmic time", "Fair", "yellow"),
    ("O(n^2)", "Quadratic time", "Bad", "orange"),
    ("O(2^n)", "Exponential time", "Horrible", "red"),
    ("O(n!)", "Factorial time", "Worst", "red"),
];

struct Sheet;

impl App for Sheet {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("sheet", Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, CLASSES.iter(), |(notation, name, rank, _)| format!("{notation} {name} {rank}"));
        let mut rows: Vec<Value> = found
            .into_iter()
            .map(|(notation, name, rank, color)| {
                let actions = vec![kit::copy(view, "Copy", notation, "Copied")];
                Row { id: notation, title: notation, subtitle: name, accessories: vec![kit::tag(*rank, color)], actions, ..Row::default() }.build()
            })
            .collect();
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        Page::new("Big-O Cheat Sheet", kit::searchable(screen, "Search by notation or name", hidden, rows))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sheet, ctx, op, payload, state).await
}
