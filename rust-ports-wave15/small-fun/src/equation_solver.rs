//! Equation Solver: type an equation, see the answer and the steps.
mod solver;

use serde_json::{json, Value};
use solver::Solution;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, ui::View};

const TITLE: &str = "Equation Solver";
const EXAMPLES: [&str; 4] = ["3x + 7 = 22", "1/x + 1/3 = 1/2", "(12 - Vout)/4 = Vout/8", "z^2 - 7z + 10 = 0"];

const SUPPORTED: &str = "**Supported**

- one unknown with any name, such as x, y or Vout
- equations of degree 1 and 2
- the signs + - * / ^ and brackets, decimals, and short forms like 2x or 3(x + 2)
- the unknown in a divisor, such as 1/x

**Not supported:** several unknowns, higher degrees, roots, logarithms and trigonometry.
";

fn escaped(text: &str) -> String {
    ui::escape_markdown(&ui::clean_line(text, 1000))
}

fn working(equation: &str, solution: &Solution) -> String {
    let steps: Vec<_> =
        solution.steps.iter().enumerate().map(|(i, step)| format!("{}. {}", i + 1, escaped(step))).collect();
    format!(
        "# {}\n\n**Equation:** {}\n\n**Standard form:** {}\n\n## Steps\n\n{}\n",
        escaped(&solution.answer),
        escaped(equation),
        escaped(&solution.standard),
        steps.join("\n"),
    )
}

fn result_row(view: &mut View, equation: &str, result: Result<Solution, String>) -> Value {
    let (title, note, icon, markdown, actions) = match result {
        Ok(solution) => {
            let both = format!("{equation}  →  {}", solution.answer);
            let actions = vec![
                view.action("Copy Answer", "copy", solution.answer.as_str()),
                view.action("Copy Equation and Answer", "copy", both),
            ];
            let markdown = working(equation, &solution);
            (solution.answer, ui::clean_line(equation, 300), "✅", markdown, actions)
        }
        Err(reason) => {
            let title = "This cannot be solved yet";
            let markdown = format!("# {title}\n\n{}\n\n{SUPPORTED}", escaped(&reason));
            (title.into(), reason, "⚠️", markdown, vec![view.action("Copy Equation", "copy", equation)])
        }
    };
    let mut row = ui::list_item("result", &title, &note, None, actions);
    row["props"]["icon"] = json!(icon);
    row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
    row
}

async fn solve(equation: &str) -> Result<Solution, String> {
    let equation = equation.to_owned();
    tokio::task::spawn_blocking(move || solver::solve(&equation)).await.map_err(|_| "This equation is not supported")?
}

async fn show(state: &mut Value) -> Value {
    let mut view = View::default();
    let typed = ui::text(state, "query").trim().to_owned();
    // An example is shown while the search field is still empty.
    let example = ui::text(state, "example").to_owned();
    let equation = if typed.is_empty() { example.clone() } else { typed.clone() };
    let mut props = json!({
        "searchBarPlaceholder": "Type an equation, for example x + 15 = 20",
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": !equation.is_empty(),
    });
    let section = if equation.is_empty() {
        let mut rows = vec![];
        for example in EXAMPLES {
            let answer = solve(example).await.map(|solution| solution.answer).unwrap_or_default();
            let actions = vec![view.action("Solve This Example", "example", example), view.action("Copy Example", "copy", example)];
            let mut row = ui::list_item(example, example, &answer, None, actions);
            row["props"]["icon"] = json!("🧮");
            rows.push(row);
        }
        ui::section("Examples", rows)
    } else {
        if typed.is_empty() {
            props["backActionId"] = json!(view.callback("back", Value::Null));
        }
        let result = solve(&equation).await;
        ui::section("Result", vec![result_row(&mut view, &equation, result)])
    };
    view.finish(state, TITLE, ui::node("List", props, vec![section]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": "", "example": ""});
            Ok(show(state).await)
        }
        "extension:search-text-changed" => {
            // One byte more than the solver accepts is enough to see that it is too long.
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 4096));
            state["example"] = json!("");
            Ok(show(state).await)
        }
        "extension:invoke-action" => {
            match ui::route(state, payload) {
                Some((verb, data)) if verb == "copy" => {
                    return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await;
                }
                Some((verb, data)) if verb == "example" => state["example"] = data,
                Some((verb, _)) if verb == "back" => state["example"] = json!(""),
                _ => {}
            }
            Ok(show(state).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_example_has_an_answer() {
        let answers = EXAMPLES.map(|example| solver::solve(example).unwrap().answer);
        assert_eq!(answers, ["x = 5", "x = 6", "Vout = 8", "z = 5 or z = 2"]);
    }

    #[test]
    fn working_is_safe_markdown() {
        let text = working("x_1*2 = 4", &solver::solve("x_1*2 = 4").unwrap());
        assert!(text.contains("# x\\_1 = 2") && text.contains("x\\_1\\*2 = 4"), "{text}");
    }
}
