//! The list of transactions: searching, sorting, grouping and drawing.
use super::api;
use crate::{
    kit::{self, text, Fact, Page, Row, View},
    money::{self, Style},
};
use serde_json::{json, Value};
use std::cmp::Reverse;
use tezbar_port_kit::ui;

const MARKS: [&str; 4] = ["account", "amount", "type", "category"];

#[derive(Debug, PartialEq)]
struct Mark {
    kind: &'static str,
    value: String,
    negative: bool,
}

/// A search like `coffee account:checking -category:fun type:outflow`.
#[derive(Debug, Default, PartialEq)]
struct Query {
    payee: String,
    marks: Vec<Mark>,
}

/// A mark at the start of `rest`: its kind, whether it excludes, and its length.
fn mark(rest: &str) -> Option<(&'static str, bool, usize)> {
    let (negative, name) = rest.strip_prefix('-').map_or((false, rest), |name| (true, name));
    let kind = MARKS.into_iter().find(|kind| {
        name.get(..kind.len()).is_some_and(|start| start.eq_ignore_ascii_case(kind)) && name.get(kind.len()..).is_some_and(|end| end.starts_with(':'))
    })?;
    Some((kind, negative, kind.len() + 1 + usize::from(negative)))
}

fn parse(query: &str) -> Query {
    let mut before = ' ';
    let mut starts = vec![];
    for (index, sign) in query.char_indices() {
        if before.is_whitespace() {
            if let Some((kind, negative, length)) = query.get(index..).and_then(mark) {
                starts.push((index, index + length, kind, negative));
            }
        }
        before = sign;
    }
    let first = starts.first().map_or(query.len(), |start| start.0);
    let mut marks: Vec<Mark> = vec![];
    for (position, (_, from, kind, negative)) in starts.iter().enumerate() {
        let to = starts.get(position + 1).map_or(query.len(), |next| next.0);
        let value = query.get(*from..to).unwrap_or_default().trim().trim_matches('"').to_lowercase();
        // The last one of a kind counts. An unfinished one does not hide everything meanwhile.
        if !value.is_empty() {
            marks.retain(|mark| mark.kind != *kind);
            marks.push(Mark { kind, value, negative: *negative });
        }
    }
    Query { payee: query.get(..first).unwrap_or_default().trim().to_owned(), marks }
}

pub fn milli(row: &Value) -> i64 {
    row["amount"].as_i64().unwrap_or(0)
}

impl Mark {
    fn fits(&self, row: &Value, style: &Style) -> bool {
        let named = |name: &str| text(row, name).to_lowercase().contains(&self.value) != self.negative;
        match self.kind {
            "account" => named("account_name"),
            "category" => row["category_name"].is_string() && named("category_name"),
            "type" => match self.value.as_str() {
                "inflow" => (milli(row) >= 0) != self.negative,
                "outflow" => (milli(row) < 0) != self.negative,
                _ => false,
            },
            // Something that is no number yet excludes nothing.
            _ => money::typed(&self.value, style).map_or(true, |amount| (milli(row) == amount) != self.negative),
        }
    }
}

/// The transactions to show, in order.
fn chosen<'a>(screen: &'a Value, style: &Style) -> Vec<&'a Value> {
    let query = parse(text(screen, "query"));
    let (kind, flow) = (text(screen, "type"), text(screen, "flow"));
    // YNAB sends the oldest first.
    let mut rows: Vec<&Value> = kit::array(&screen["rows"])
        .iter()
        .rev()
        .filter(|row| kind != "unreviewed" || row["approved"] != true)
        .filter(|row| match flow {
            "inflow" => milli(row) >= 0,
            "outflow" => milli(row) < 0,
            _ => true,
        })
        .filter(|row| query.marks.iter().all(|mark| mark.fits(row, style)))
        .filter(|row| kit::matches(&query.payee, &[text(row, "payee_name")]))
        .collect();
    match text(screen, "sort") {
        "amount_desc" => rows.sort_by_key(|row| Reverse(milli(row))),
        "amount_asc" => rows.sort_by_key(|row| milli(row)),
        "date_asc" => rows.sort_by_key(|row| text(row, "date").to_owned()),
        _ => rows.sort_by_key(|row| Reverse(text(row, "date").to_owned())),
    }
    rows
}

/// Groups in the order in which they first appear.
fn grouped<'a>(rows: Vec<&'a Value>, by: &str) -> Vec<(String, Vec<&'a Value>)> {
    let field = format!("{by}_name");
    let mut groups: Vec<(String, Vec<&Value>)> = vec![];
    for row in rows {
        let name = ui::clean_line(text(row, &field), 200);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, members)) => members.push(row),
            None => groups.push((name, vec![row])),
        }
    }
    groups
}

pub fn payee(row: &Value) -> String {
    let name = ui::clean_line(text(row, "payee_name"), 200);
    if name.is_empty() { "No Payee".into() } else { name }
}

pub fn is_split(row: &Value) -> bool {
    !kit::array(&row["subtransactions"]).is_empty()
}

pub fn is_transfer(row: &Value) -> bool {
    row["transfer_account_id"].is_string()
}

/// The categories as tags. The parts of a split start with the largest.
fn categories(row: &Value) -> Vec<(String, &'static str)> {
    let mut parts: Vec<&Value> = kit::array(&row["subtransactions"]).iter().collect();
    if parts.is_empty() {
        parts.push(row);
    }
    parts.sort_by_key(|part| Reverse(milli(part).unsigned_abs()));
    let name = |index: usize, part: &Value| match text(part, "category_name") {
        "" => ("Not Specified".to_owned(), "red"),
        "Uncategorized" => ("Uncategorized".to_owned(), "secondaryText"),
        name => (name.to_owned(), api::colour(index)),
    };
    parts.into_iter().take(30).enumerate().map(|(index, part)| name(index, part)).collect()
}

fn facts(row: &Value, style: &Style, scheduled: bool) -> Vec<Fact> {
    let flag = text(row, "flag_color");
    let mut facts = vec![Fact::Label("Account", text(row, "account_name").into()), Fact::Label("Amount", money::write(milli(row), style))];
    if scheduled {
        facts.push(Fact::Label("Frequency", frequency(text(row, "frequency"))));
        facts.push(Fact::Label("Next Date", api::long(text(row, "date_next"))));
    } else {
        facts.push(Fact::Label("Date", api::long(text(row, "date"))));
    }
    facts.push(Fact::Tags(if is_split(row) { "Categories" } else { "Category" }, categories(row)));
    facts.push(Fact::Line);
    if scheduled {
        facts.push(Fact::Label("First Date", api::long(text(row, "date_first"))));
    } else {
        facts.push(Fact::Label("Status", kit::title_case(text(row, "cleared"))));
        facts.push(Fact::Label("Review", if row["approved"] == true { "Approved" } else { "Not reviewed yet" }.into()));
    }
    facts.push(Fact::Tags("Flag", api::flag(flag).map(|flag| (kit::title_case(flag), flag)).into_iter().collect()));
    facts.push(Fact::Line);
    facts.push(Fact::Label("Memo", text(row, "memo").into()));
    facts
}

/// "Repeats every other week".
pub fn frequency(raw: &str) -> String {
    if raw.is_empty() || raw == "never" {
        return "Never repeats".into();
    }
    let mut words = String::from("Repeats ");
    for sign in raw.chars().take(60) {
        if sign.is_ascii_uppercase() || sign.is_ascii_digit() {
            words.push(' ');
        }
        words.push(sign.to_ascii_lowercase());
    }
    words
}

fn item(row: &Value, screen: &Value, style: &Style, scheduled: bool, actions: Vec<String>) -> Value {
    let flag = api::flag(text(row, "flag_color")).filter(|_| screen["flags"] == true);
    let mut notes = vec![];
    if screen["detail"] != true {
        if scheduled {
            notes.push(kit::note(frequency(text(row, "frequency"))));
        } else if row["approved"] != true {
            notes.push(kit::tag("Unreviewed", "orange"));
        }
        for (shown, name, colour) in [(row["cleared"] == "reconciled", "Reconciled", "green"), (is_transfer(row), "Transfer", "blue"), (is_split(row), "Split", "purple")] {
            if shown {
                notes.push(kit::tag(name, colour));
            }
        }
        if let Some(flag) = flag {
            notes.push(kit::tag("⚑", flag));
        }
        notes.push(kit::note(api::near(text(row, if scheduled { "date_next" } else { "date" }), api::today())));
    }
    let mut item = Row {
        id: text(row, "id"),
        title: &payee(row),
        subtitle: &money::write(milli(row), style),
        icon: if milli(row) > 0 { kit::glyph("＋", "green") } else { kit::glyph("−", "red") },
        accessories: notes,
        actions,
        ..Row::default()
    }
    .build();
    if screen["detail"] == true {
        kit::aside(&mut item, "", facts(row, style, scheduled));
    }
    item
}

/// Actions that change the list and not one row. All rows share them.
fn list_actions(screen: &Value, scheduled: bool, view: &mut View) -> Vec<String> {
    let mut ids = vec![view.action(if screen["detail"] == true { "Hide Details" } else { "Show Details" }, "detail", Value::Null)];
    ids.push(view.action(if screen["flags"] == true { "Hide Flags" } else { "Show Flags" }, "flags", Value::Null));
    if !scheduled {
        let mut choices = |field: &'static str, options: &[(&str, &str)]| {
            for (value, title) in options {
                let title = if screen[field] == *value { format!("{title} ✓") } else { (*title).to_owned() };
                ids.push(view.action(&title, "arrange", json!([field, value])));
            }
        };
        choices("group", &[("category", "Group by Category"), ("payee", "Group by Payee"), ("account", "Group by Account")]);
        choices("sort", &[("amount_desc", "Sort by Amount, Highest First"), ("amount_asc", "Sort by Amount, Lowest First"), ("date_desc", "Sort by Date, Newest First"), ("date_asc", "Sort by Date, Oldest First")]);
        choices("flow", &[("inflow", "Only Inflow"), ("outflow", "Only Outflow")]);
        choices("period", &[("day", "Show Last Day"), ("week", "Show Last Week"), ("month", "Show Last Month"), ("quarter", "Show Last Quarter"), ("year", "Show Last Year")]);
    }
    ids.push(kit::refresh(view));
    ids
}

fn create(view: &mut View) -> String {
    let id = view.action("Create New Transaction", "push", json!({"kind": "entry", "mode": "create"}));
    kit::key(view, "n");
    id
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let budget = &screen["budget"];
    let (style, kind) = (api::style(budget), text(screen, "type"));
    let scheduled = kind == "scheduled";
    let menu = view.dropdown("Transactions", if kind.is_empty() { "all" } else { kind }, "type", [("all", "Past Transactions"), ("unreviewed", "Unreviewed"), ("scheduled", "Scheduled")].into_iter());
    let period = text(screen, "period");
    let hint = match kind {
        "scheduled" => "Search scheduled transactions".to_owned(),
        "unreviewed" => format!("Search unreviewed transactions in the last {period}"),
        _ => format!("Search transactions in the last {period}"),
    };
    let rows = if scheduled {
        let query = text(screen, "query");
        kit::array(&screen["scheduled"]).iter().filter(|row| kit::matches(query, &[text(row, "payee_name"), text(row, "account_name"), text(row, "category_name"), &money::write(milli(row), &style)])).collect()
    } else {
        chosen(screen, &style)
    };
    let mut props = kit::searched(screen, &hint, rows.len());
    props["searchBarAccessory"] = menu;
    let shared = list_actions(screen, scheduled, view);
    if rows.is_empty() {
        let (title, message) = match kind {
            "scheduled" => ("No Scheduled Transactions", "“Schedule Transaction” adds one."),
            "unreviewed" => ("All Reviewed", "There is nothing left to review in this period."),
            _ => ("No Transactions", "Nothing fits. Change the search or the period, or create a transaction."),
        };
        let mut actions = vec![create(view)];
        actions.extend(shared);
        let empty = vec![ui::empty("List.EmptyView", title, message, &actions)];
        return Page::new("Transactions", kit::list(empty, props));
    }
    props["isShowingDetail"] = json!(screen["detail"] == true);
    let mut room = kit::limit(screen);
    let new = create(view);
    let mut draw = |rows: &[&Value], view: &mut View| -> Vec<Value> {
        let shown = rows.iter().take(room);
        room = room.saturating_sub(rows.len());
        shown.map(|row| {
            let (id, account) = (kit::id(&row["id"]), kit::id(&row["account_id"]));
            let mut actions = shared.iter().take(1).cloned().collect::<Vec<_>>();
            if !scheduled {
                actions.push(view.action("Edit Transaction", "edit", id.as_str()));
                kit::key(view, "e");
                if row["approved"] != true {
                    actions.push(view.action("Approve Transaction", "approve", id.as_str()));
                }
            }
            actions.push(view.action("Open in YNAB", "open", api::site(budget, &account)));
            if !scheduled {
                actions.push(kit::danger(view, "Delete Transaction", "delete", json!(id)));
            }
            actions.push(new.clone());
            actions.extend(shared.iter().skip(1).cloned());
            item(row, screen, &style, scheduled, actions)
        })
        .collect()
    };
    let group = text(screen, "group");
    let children = if group.is_empty() || scheduled {
        draw(&rows, view)
    } else {
        let mut sections = vec![];
        for (name, members) in grouped(rows, group) {
            let total = money::sum(members.iter().map(|row| milli(row))).map(|total| money::write(total, &style)).unwrap_or_default();
            let drawn = draw(&members, view);
            if !drawn.is_empty() {
                sections.push(ui::section(&format!("{} · {total}", if name.is_empty() { "None" } else { &name }), drawn));
            }
        }
        sections
    };
    let title = match text(screen, "empty-period") {
        "" => "Transactions".to_owned(),
        empty => format!("Transactions of the Last {} (None in the Last {})", kit::title_case(period), kit::title_case(empty)),
    };
    Page::new(title, kit::list(children, props))
}

/// Puts a changed transaction into the list fetched before.
pub fn patch(rows: &mut Vec<Value>, new: Value) {
    let id = kit::id(&new["id"]);
    let place = rows.iter().position(|row| kit::id(&row["id"]) == id);
    match place {
        Some(place) if new["deleted"] == true => {
            rows.remove(place);
        }
        Some(place) => {
            if let Some(row) = rows.get_mut(place) {
                *row = new;
            }
        }
        None if new["deleted"] != true => rows.push(new),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Value {
        json!([
            {"id": "1", "date": "2026-01-01", "amount": -5_000, "payee_name": "Кафе Мост", "account_name": "Checking", "category_name": "Fun 😀", "approved": true},
            {"id": "2", "date": "2026-01-03", "amount": 20_000, "payee_name": "Work", "account_name": "Savings Two", "category_name": null, "approved": false},
            {"id": "3", "date": "2026-01-02", "amount": -7_250, "payee_name": "Shop", "account_name": "Checking", "category_name": "Food", "approved": true},
        ])
    }

    fn ids(extra: Value) -> String {
        let mut screen = json!({"rows": rows()});
        for (name, value) in extra.as_object().into_iter().flatten() {
            kit::set(&mut screen, name, value.clone());
        }
        chosen(&screen, &api::style(&api::dollars())).iter().map(|row| text(row, "id")).collect()
    }

    #[test]
    fn searches_understand_marks() {
        assert_eq!(parse("Кафе account:My Bank -category:\"Fun\" type:").payee, "Кафе");
        assert_eq!(parse("a account:My Bank -Category:Fun").marks, [Mark { kind: "account", value: "my bank".into(), negative: false }, Mark { kind: "category", value: "fun".into(), negative: true }]);
        assert_eq!(parse("myaccount:x"), Query { payee: "myaccount:x".into(), marks: vec![] });
        for (query, found) in [("", "231"), ("кафе", "1"), ("account:checking", "31"), ("-account:checking", "2"), ("account:savings two type:inflow", "2"), ("type:outflow", "31"), ("-type:outflow", "2"), ("type:x", ""), ("category:fun", "1"), ("-category:fun", "3"), ("amount:-7.25", "3"), ("amount:7.25", ""), ("amount:abc", "231"), ("account:", "231"), ("shop account:savings", "")] {
            assert_eq!(ids(json!({"query": query})), found, "{query}");
        }
        assert_eq!(ids(json!({"query": "я".repeat(5000)})), "");
    }

    #[test]
    fn lists_are_sorted_filtered_and_grouped() {
        for (field, value, order) in [("sort", "date_asc", "132"), ("sort", "amount_desc", "213"), ("sort", "amount_asc", "312"), ("flow", "inflow", "2"), ("flow", "outflow", "31"), ("type", "unreviewed", "2")] {
            assert_eq!(ids(json!({field: value})), order, "{value}");
        }
        let all = rows();
        let groups = grouped(kit::array(&all).iter().collect(), "account");
        assert_eq!(groups.iter().map(|(name, rows)| (name.as_str(), rows.len())).collect::<Vec<_>>(), [("Checking", 2), ("Savings Two", 1)]);
        assert_eq!(chosen(&json!(null), &api::style(&Value::Null)).len(), 0);
    }

    #[test]
    fn changes_are_put_into_the_list() {
        let mut list = kit::array(&rows()).to_vec();
        patch(&mut list, json!({"id": "2", "approved": true}));
        patch(&mut list, json!({"id": "1", "deleted": true}));
        patch(&mut list, json!({"id": "9"}));
        patch(&mut list, json!({"id": "8", "deleted": true}));
        assert_eq!(list.iter().map(|row| text(row, "id")).collect::<String>(), "239");
        assert_eq!(list[0]["approved"], true);
    }

    #[test]
    fn details_name_every_category() {
        let split = json!({"amount": -10, "subtransactions": [{"amount": -3, "category_name": "A"}, {"amount": -7, "category_name": null}]});
        assert_eq!(categories(&split), [("Not Specified".into(), "red"), ("A".into(), "blue")]);
        assert_eq!((frequency("everyOtherWeek"), frequency("every4Weeks"), frequency("never")), ("Repeats every other week".into(), "Repeats every 4 weeks".into(), "Never repeats".into()));
        assert_eq!(payee(&json!({"payee_name": null})), "No Payee");
    }
}
