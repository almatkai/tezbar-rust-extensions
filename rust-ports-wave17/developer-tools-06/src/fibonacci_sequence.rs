//! Fibonacci numbers to choose story points from.
use crate::kit::{self, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Fibonacci;

/// The numbers that appear in the first `count` terms, each one once.
fn numbers(count: usize) -> Vec<u64> {
    let mut found: Vec<u64> = std::iter::successors(Some((1u64, 1u64)), |(a, b)| Some((*b, a.checked_add(*b)?))).map(|(a, _)| a).take(count).collect();
    found.dedup();
    found
}

impl App for Fibonacci {
    fn home(&self) -> Value {
        json!({"kind": "numbers", "search": true})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let wanted = numbers(16).into_iter().map(|n| n.to_string()).filter(|n| kit::matches(kit::text(screen, "query"), n));
        let mut rows: Vec<Value> = wanted
            .map(|number| {
                let actions = vec![view.action("Copy to Clipboard", "copy", number.as_str()), view.action("Paste", "paste", number.as_str())];
                kit::row(&number, &number, kit::icon("№", "blue"), vec![], actions)
            })
            .collect();
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        Page::new("Fibonacci Sequence", kit::list(screen, "Search numbers…", false, rows))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Fibonacci, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::numbers;

    #[test]
    fn sixteen_terms_without_the_double_one() {
        assert_eq!(numbers(16), [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987]);
        assert!(numbers(500).len() < 100, "stops before the numbers overflow");
    }
}
