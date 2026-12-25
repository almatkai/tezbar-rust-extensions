//! The budget of the current month: categories, their goals and the month as a whole.
use super::api;
use crate::{
    kit::{self, text, Fact, Page, Row, View},
    money::{self, Style},
};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

fn milli(category: &Value, name: &str) -> i64 {
    category[name].as_i64().unwrap_or(0)
}

/// How a category stands, with its colour.
type Standing = (&'static str, &'static str);
const FUNDED: Standing = ("Funded", "green");
const UNDER: Standing = ("Underfunded", "yellow");
const OVER: Standing = ("Overspent", "red");
const NEUTRAL: Standing = ("Neutral", "secondaryText");

fn standing(category: &Value) -> Standing {
    if milli(category, "balance") < 0 {
        return OVER;
    }
    let done = category["goal_percentage_complete"].as_i64().unwrap_or(0);
    match text(category, "goal_type") {
        "TB" if done >= 100 => FUNDED,
        "TB" if done > 0 => UNDER,
        "TB" => NEUTRAL,
        "" if milli(category, "budgeted") < 0 => OVER,
        "" => NEUTRAL,
        _ if done >= 100 || category["goal_under_funded"] == 0 => FUNDED,
        _ => UNDER,
    }
}

/// The target of a category in words, such as "$50.00 every 2 months".
fn goal(category: &Value, style: &Style) -> String {
    let kind = text(category, "goal_type");
    if kind.is_empty() {
        return "No goal".into();
    }
    let target = money::write(milli(category, "goal_target"), style);
    let month = ["goal_target_date", "goal_target_month"].into_iter().map(|name| text(category, name)).find(|day| !day.is_empty()).unwrap_or_default();
    let every = |times: i64, unit: &str| if times == 1 { format!("{target} every {unit}") } else { format!("{target} every {times} {unit}s") };
    let times = category["goal_cadence_frequency"].as_i64();
    match (category["goal_cadence"].as_i64(), times) {
        (Some(0), _) if month.is_empty() => format!("{target} once"),
        (Some(0), _) => format!("{target} by {}", api::long(month)),
        (Some(1), Some(times)) => every(times, "month"),
        (Some(2), Some(times)) => every(times, "week"),
        (Some(13), Some(times)) => every(times, "year"),
        (Some(cadence @ 3..=12), _) => every(cadence - 1, "month"),
        (Some(14), _) => every(2, "year"),
        (Some(_), _) => target,
        (None, _) => match kind {
            "TB" => format!("Budget {target} at any time"),
            "TBD" if !month.is_empty() => format!("Budget {target} by {}", api::date(month).map_or_else(String::new, |day| day.format("%B %Y").to_string())),
            "NEED" => format!("Save and spend {target}"),
            "DEBT" => format!("Pay off {target} a month"),
            _ => format!("Budget {target} a month"),
        },
    }
}

/// "●●●○○○○○○○ 30%".
fn progress(category: &Value) -> String {
    let Some(done) = category["goal_percentage_complete"].as_i64() else { return "No goal".into() };
    let full = usize::try_from((done.clamp(0, 100) + 5) / 10).unwrap_or(0).min(10);
    format!("{}{} {done}%", "●".repeat(full), "○".repeat(10 - full))
}

/// The search that finds the transactions of a name: without emoji, which are hard to type.
pub fn search(mark: &str, name: &str) -> String {
    let plain: String = name.chars().filter(|c| c.is_alphanumeric() || c.is_ascii_punctuation() || *c == ' ').collect();
    let plain = plain.trim().to_lowercase();
    format!("{mark}:{}", if plain.is_empty() { name.to_lowercase() } else { plain })
}

fn row(category: &Value, screen: &Value, style: &Style, shared: &[String], view: &mut View) -> Value {
    let (id, name) = (kit::id(&category["id"]), ui::clean_line(text(category, "name"), 200));
    let (state, colour) = standing(category);
    let shown = |field: &str| money::write(milli(category, field), style);
    let mut actions: Vec<String> = shared.iter().take(2).cloned().collect();
    actions.push(view.action("Show Related Transactions", "push", json!({"kind": "transactions", "server": true, "query": search("category", &name)})));
    kit::key(view, "t");
    actions.push(view.action("Edit Category", "push", json!({"kind": "category", "category": category})));
    kit::key(view, "e");
    actions.push(view.action("Create New Transaction", "push", json!({"kind": "entry", "mode": "create", "category": id})));
    kit::key(view, "n");
    actions.extend(shared.iter().skip(2).cloned());
    let detail = screen["detail"] == true;
    let accessories = if detail {
        vec![]
    } else if screen["progress"] == true {
        vec![kit::tag(progress(category), colour)]
    } else {
        let goal = if text(category, "goal_type").is_empty() { String::new() } else { goal(category, style) };
        vec![kit::note(goal), kit::tag(shown("balance"), colour)]
    };
    let mut item = Row { id: &id, title: &name, accessories, actions, ..Row::default() }.build();
    if detail {
        let activity = shown("activity");
        let mut facts = vec![
            Fact::Label("Balance", shown("balance")),
            Fact::Label("Activity", if milli(category, "activity") > 0 { format!("+{activity}") } else { activity }),
            Fact::Label("Budgeted", shown("budgeted")),
            Fact::Label("Goal", goal(category, style)),
            Fact::Tags("Status", vec![(state.into(), colour)]),
        ];
        let created = text(category, "goal_creation_month");
        if !created.is_empty() {
            facts.extend([
                Fact::Line,
                Fact::Label("Goal Created", api::long(created)),
                Fact::Label("Completed", format!("{}%", category["goal_percentage_complete"].as_i64().unwrap_or(0))),
                Fact::Label("Months to Go", category["goal_months_to_budget"].as_i64().filter(|months| *months > 0).map(|months| months.to_string()).unwrap_or_default()),
            ]);
        }
        kit::aside(&mut item, "", facts);
    }
    item
}

fn month_name(day: &str) -> String {
    api::date(day).map_or_else(String::new, |day| day.format("%B %Y").to_string())
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let budget = &screen["budget"];
    let style = api::style(budget);
    let shared = vec![
        view.action(if screen["detail"] == true { "Hide Details" } else { "Show Details" }, "detail", Value::Null),
        view.action("Show Monthly Budget", "push", json!({"kind": "month"})),
        view.action(if screen["progress"] == true { "Hide Progress" } else { "Show Progress" }, "progress", Value::Null),
        view.action("Open in YNAB", "open", api::site(budget, "")),
        kit::refresh(view),
    ];
    let mut room = 600usize;
    let mut sections = vec![];
    for group in kit::array(&screen["rows"]) {
        if group["hidden"] == true || text(group, "name") == "Internal Master Category" {
            continue;
        }
        let shown = kit::array(&group["categories"]).iter().filter(|category| category["hidden"] != true && category["deleted"] != true);
        let rows: Vec<Value> = shown.take(room).map(|category| row(category, screen, &style, &shared, view)).collect();
        room -= rows.len();
        if !rows.is_empty() {
            sections.push(ui::section(&ui::clean_line(text(group, "name"), 200), rows));
        }
    }
    let any = !sections.is_empty();
    if !any {
        sections.push(ui::empty("List.EmptyView", "No Categories", "Add categories to this budget in YNAB, then refresh.", &shared));
    }
    let month = month_name(text(screen, "month"));
    Page::new(format!("{} · {month}", text(budget, "name")), kit::list(sections, json!({"isShowingDetail": any && screen["detail"] == true, "searchBarPlaceholder": format!("Search categories in {month}")})))
}

pub fn month(screen: &Value, view: &mut View) -> Page {
    let (style, month) = (api::style(&screen["budget"]), &screen["data"]);
    let name = month_name(text(month, "month"));
    let shown = |field: &str| ui::escape_markdown(&money::write(milli(month, field), &style));
    let markdown = format!(
        "# {name}\n\n- **Budgeted**: {}\n- **Activity**: {}\n- **Age of Money**: {} days\n- **Ready to Assign**: {}\n- **Income**: {}",
        shown("budgeted"), shown("activity"), milli(month, "age_of_money"), shown("to_be_budgeted"), shown("income")
    );
    let actions = vec![view.action("Open in YNAB", "open", api::site(&screen["budget"], "")), kit::refresh(view)];
    Page::new(format!("Budget of {name}"), kit::detail(&markdown, vec![], actions))
}

pub fn form(screen: &Value, view: &mut View) -> Page {
    let (style, category) = (api::style(&screen["budget"]), &screen["category"]);
    let title = if style.symbol.is_empty() { "Budgeted".to_owned() } else { format!("Budgeted ({})", style.symbol.trim()) };
    let fields = vec![
        kit::describe(&ui::clean_line(text(category, "name"), 200), "The amount assigned to this category in the current month."),
        kit::field("TextField", "budgeted", &title, screen, json!(money::write(milli(category, "budgeted"), &api::bare(&style))), json!({"required": true})),
    ];
    let actions = vec![view.submit("Change Budget…", "assign", Value::Null)];
    Page::new("Edit Category", kit::form(fields, actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_are_put_into_words() {
        let style = api::style(&api::dollars());
        for (extra, words) in [
            (json!({}), "No goal"),
            (json!({"goal_type": "TB"}), "Budget $50.00 at any time"),
            (json!({"goal_type": "TBD", "goal_target_month": "2026-08-01"}), "Budget $50.00 by August 2026"),
            (json!({"goal_type": "NEED"}), "Save and spend $50.00"),
            (json!({"goal_type": "MF"}), "Budget $50.00 a month"),
            (json!({"goal_type": "DEBT"}), "Pay off $50.00 a month"),
            (json!({"goal_type": "NEED", "goal_cadence": 1, "goal_cadence_frequency": 1}), "$50.00 every month"),
            (json!({"goal_type": "NEED", "goal_cadence": 2, "goal_cadence_frequency": 3}), "$50.00 every 3 weeks"),
            (json!({"goal_type": "NEED", "goal_cadence": 4}), "$50.00 every 3 months"),
            (json!({"goal_type": "NEED", "goal_cadence": 14}), "$50.00 every 2 years"),
            (json!({"goal_type": "NEED", "goal_cadence": 0}), "$50.00 once"),
            (json!({"goal_type": "NEED", "goal_cadence": 0, "goal_target_date": "2026-05-03"}), "$50.00 by May 3, 2026"),
        ] {
            let mut category = extra;
            kit::set(&mut category, "goal_target", json!(50_000));
            assert_eq!(goal(&category, &style), words);
        }
    }

    #[test]
    fn standings_and_progress() {
        let of = |category: Value| standing(&category).0;
        assert_eq!(of(json!({"balance": -1, "goal_type": "TB", "goal_percentage_complete": 100})), "Overspent");
        assert_eq!((of(json!({"goal_type": "TB", "goal_percentage_complete": 5})), of(json!({"goal_type": "TB"}))), ("Underfunded", "Neutral"));
        assert_eq!((of(json!({"goal_type": "NEED", "goal_under_funded": 0})), of(json!({"goal_type": "MF", "goal_percentage_complete": 40}))), ("Funded", "Underfunded"));
        assert_eq!((of(json!({"budgeted": -5})), of(json!(null))), ("Overspent", "Neutral"));
        assert_eq!(progress(&json!({"goal_percentage_complete": 34})), "●●●○○○○○○○ 34%");
        assert_eq!((progress(&json!({"goal_percentage_complete": 900})), progress(&json!({}))), ("●●●●●●●●●● 900%".into(), "No goal".into()));
        assert_eq!((search("category", "🛒 Продукты & Co"), search("account", "😀")), ("category:продукты & co".into(), "account:😀".into()));
    }
}
