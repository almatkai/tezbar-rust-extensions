//! A searchable, paged list; every list of this extension is one.
use super::espn::League;
use crate::shared::{self, change_top, count, matches, query, wanted};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const PAGE: usize = 100;
const MOST_PAGES: usize = 15;

/// Title, verb and data of an action.
pub type Act = (String, &'static str, Value);

#[derive(Default)]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub marks: Vec<String>,
    pub actions: Vec<Act>,
}

pub struct Section {
    pub title: String,
    /// What the rows are, such as "Game"; the heading then tells how many there are.
    pub one: &'static str,
    pub rows: Vec<Row>,
}

/// Rows with the same heading, in their order.
pub fn grouped(rows: impl Iterator<Item = (String, Row)>, one: &'static str) -> Vec<Section> {
    let mut sections: Vec<Section> = vec![];
    for (title, row) in rows {
        match sections.iter_mut().find(|section| section.title == title) {
            Some(section) => section.rows.push(row),
            None => sections.push(Section { title, one, rows: vec![row] }),
        }
    }
    sections
}

pub struct Page {
    pub title: String,
    pub hint: &'static str,
    /// Shown when there are no rows at all.
    pub nothing: &'static str,
    pub sections: Vec<Section>,
}

fn found(section: &Section, search: &str) -> Vec<usize> {
    let fits = |row: &Row| {
        let marks = row.marks.join(" ");
        matches(search, &[&row.title, &row.subtitle, &marks, &section.title])
    };
    section.rows.iter().enumerate().filter(|(_, row)| fits(row)).map(|(index, _)| index).collect()
}

pub fn draw(state: &mut Value, mut view: ui::View, page: Page, menu: Option<Value>) -> Value {
    let search = query(state);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let found: Vec<(&Section, Vec<usize>)> = page.sections.iter().map(|section| (section, found(section, &search))).collect();
    let total: usize = found.iter().map(|(_, rows)| rows.len()).sum();
    if total == 0 {
        let text = if search.is_empty() { page.nothing } else { "Nothing fits the search text." };
        return shared::notice(state, view, "No Results Found", text, &[refresh], menu);
    }
    let most = total.div_ceil(PAGE).min(MOST_PAGES);
    let pages = usize::try_from(wanted(state)).unwrap_or(1).clamp(1, most);
    let (mut left, mut key, mut sections) = (pages * PAGE, 0, vec![]);
    for (section, rows) in found {
        let mut nodes = vec![];
        for row in rows.iter().filter_map(|index| section.rows.get(*index)).take(left) {
            let mut actions: Vec<String> = row.actions.iter().map(|(title, verb, data)| view.action(title, verb, data.clone())).collect();
            actions.push(refresh.clone());
            nodes.push(shared::row(&key.to_string(), &row.title, &row.subtitle, &row.icon, &row.marks, &actions));
            key += 1;
        }
        left -= nodes.len();
        if !nodes.is_empty() {
            let heading = if section.one.is_empty() { section.title.clone() } else { format!("{} · {}", section.title, count(rows.len(), section.one)) };
            sections.push(ui::section(&heading, nodes));
        }
    }
    let mut props = json!({"searchBarPlaceholder": page.hint, "pagination": {"hasMore": pages < most}});
    if let Some(menu) = menu {
        props["searchBarAccessory"] = menu;
    }
    change_top(state, &json!({"pages": pages}));
    shared::finish(state, view, &page.title, ui::node("List", props, sections))
}

// ---- Actions that several lists have ----

pub fn open(title: &str, url: &str) -> Act {
    (title.to_owned(), "open", json!(url))
}

/// Opens a screen about one team, a game or an article.
pub fn show(title: String, view: &str, league: League, id: &str) -> Act {
    (title, "push", json!({"view": view, "league": league.id, "id": id, "q": "", "pages": 1}))
}

/// The link, or the page of the league when ESPN gave none.
pub fn link_or<'a>(link: &'a str, page: &'a str) -> &'a str {
    if link.is_empty() { page } else { link }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rows: usize) -> Page {
        let row = |index: usize| (if index < 90 { "A" } else { "B" }.to_owned(), Row { title: format!("Команда {index}"), marks: vec!["Final".into()], ..Row::default() });
        Page { title: "T".into(), hint: "", nothing: "No games.", sections: grouped((0..rows).map(row), "Game") }
    }

    fn drawn(state: &mut Value, rows: usize) -> Value {
        draw(state, ui::View::default(), page(rows), None)
    }

    #[test]
    fn long_lists_come_in_pages_and_can_be_searched() {
        let mut state = json!({"nav": [{"q": "", "pages": 1}]});
        let reply = drawn(&mut state, 250);
        let sections = shared::list(&reply["root"]["children"]);
        assert_eq!([&sections[0]["props"]["title"], &sections[1]["props"]["title"]], ["A · 90 Games", "B · 160 Games"]);
        assert_eq!((shared::list(&sections[1]["children"]).len(), &reply["root"]["props"]["pagination"]["hasMore"]), (10, &json!(true)));
        state["nav"][0]["pages"] = json!(99);
        assert_eq!(drawn(&mut state, 250)["root"]["props"]["pagination"]["hasMore"], false);
        assert_eq!(state["nav"][0]["pages"], 3);
        state["nav"][0]["q"] = json!("команда 24 final");
        let reply = drawn(&mut state, 250);
        assert_eq!(shared::list(&reply["root"]["children"][0]["children"]).len(), 1);
    }

    #[test]
    fn an_empty_list_says_why() {
        let mut state = json!({"nav": [{"q": "", "pages": 1}]});
        assert_eq!(drawn(&mut state, 0)["root"]["children"][0]["props"]["description"], "No games.");
        state["nav"][0]["q"] = json!("🏀");
        assert_eq!(drawn(&mut state, 5)["root"]["children"][0]["props"]["description"], "Nothing fits the search text.");
    }
}
