//! Usage figures as one page of tables.
use super::{top, top_mut, App};
use crate::shared as s;
use serde_json::{json, Value};
use tezbar_port_kit::ui::{self, View};

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

impl App<'_> {
    pub async fn load_stats(&self, state: &mut Value) {
        let result = self.api.get("api/v1/users/me/stats").await;
        let screen = top_mut(state);
        screen["error"] = Value::Null;
        match result {
            Ok(stats) if stats["numBookmarks"].is_number() => screen["stats"] = stats,
            Ok(_) => screen["error"] = json!("Karakeep sent figures that could not be read. The server may be too old."),
            Err(failure) => screen["error"] = json!(failure.text),
        }
    }

    pub fn stats_view(&self, state: &mut Value) -> Value {
        if let Some(view) = self.error_view(state) {
            return view;
        }
        let mut view = View::default();
        view.action("Refresh", "refresh", Value::Null);
        view.action("Open in Browser", "open", self.api.page("settings/stats"));
        let stats = &top(state)["stats"];
        let mut out = format!("# {}\n\n", self.word("Your Library"));
        let count = |key: &str| number(&stats[key]);
        out.push_str(&self.table(
            "Item",
            "Count",
            [("Bookmarks", "numBookmarks"), ("Favorites", "numFavorites"), ("Archived", "numArchived"), ("Tags", "numTags"), ("Lists", "numLists"), ("Highlights", "numHighlights")]
                .map(|(title, key)| (self.word(title).to_owned(), count(key)))
                .to_vec(),
        ));
        let kinds = &stats["bookmarksByType"];
        out.push_str(&self.part("Kinds", "Kind", [("Links", "link"), ("Notes", "text"), ("Files", "asset")]
            .map(|(title, key)| (self.word(title).to_owned(), number(&kinds[key])))
            .to_vec()));
        let activity = &stats["bookmarkingActivity"];
        out.push_str(&self.part("Saved Recently", "Period", [("This week", "thisWeek"), ("This month", "thisMonth"), ("This year", "thisYear")]
            .map(|(title, key)| (self.word(title).to_owned(), number(&activity[key])))
            .to_vec()));
        out.push_str(&self.part("Top Websites", "Website", named(stats, "topDomains", "domain")));
        out.push_str(&self.part("Top Tags", "Tag", named(stats, "tagUsage", "name")));
        out.push_str(&self.part("Saved From", "Source", named(stats, "bookmarksBySource", "source")));
        let days = s::rows(activity, "byDayOfWeek")
            .iter()
            .filter_map(|row| Some((self.word(DAYS.get(row["day"].as_u64()? as usize)?).to_owned(), number(&row["count"]))))
            .collect();
        out.push_str(&self.part("By Day", "Day", days));
        let hours = s::rows(activity, "byHour")
            .iter()
            .filter_map(|row| Some((format!("{:02}:00", row["hour"].as_u64().filter(|h| *h < 24)?), number(&row["count"]))))
            .filter(|(_, count)| *count > 0)
            .collect();
        out.push_str(&self.part("By Hour", "Hour", hours));
        let sizes = s::rows(stats, "assetsByType");
        if !sizes.is_empty() {
            let total = s::bytes_text(stats["totalAssetSize"].as_f64().unwrap_or(0.0));
            out.push_str(&format!("## {}\n\n{}: {total}\n\n| {} | {} | {} |\n| --- | ---: | ---: |\n", self.word("Storage"), self.word("Total"), self.word("Kind"), self.word("Count"), self.word("Size")));
            for row in sizes.iter().take(20) {
                let size = s::bytes_text(row["totalSize"].as_f64().unwrap_or(0.0));
                out.push_str(&format!("| {} | {} | {size} |\n", cell(ui::text(row, "type")), number(&row["count"])));
            }
        }
        let root = s::detail(&mut view, out, vec![], false);
        self.finish(view, state, "My Stats", root)
    }

    fn part(&self, title: &str, first: &str, rows: Vec<(String, u64)>) -> String {
        if rows.is_empty() {
            return String::new();
        }
        format!("## {}\n\n{}", self.word(title), self.table(first, "Count", rows))
    }

    /// A table whose last column shows the share of the largest row.
    fn table(&self, first: &str, second: &str, rows: Vec<(String, u64)>) -> String {
        let most = rows.iter().map(|(_, count)| *count).max().unwrap_or(0).max(1);
        let mut out = format!("| {} | {} | |\n| --- | ---: | --- |\n", self.word(first), self.word(second));
        for (name, count) in rows {
            out.push_str(&format!("| {} | {count} | {} |\n", cell(&name), bar(count, most)));
        }
        out.push('\n');
        out
    }
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

fn bar(count: u64, most: u64) -> String {
    let full = (u128::from(count) * 12).div_ceil(u128::from(most.max(1))).min(12);
    "▇".repeat(full as usize)
}

fn cell(text: &str) -> String {
    let text = s::clip(&ui::clean_line(text, 500), 60);
    if text.is_empty() { "–".into() } else { ui::escape_markdown(&text) }
}

fn named(stats: &Value, key: &str, name: &str) -> Vec<(String, u64)> {
    s::rows(stats, key).iter().take(10).map(|row| (ui::text(row, name).to_owned(), number(&row["count"]))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_and_cells() {
        assert_eq!(bar(0, 0), "");
        assert_eq!(bar(1, 1000).chars().count(), 1);
        assert_eq!(bar(u64::MAX, u64::MAX).chars().count(), 12);
        assert_eq!(cell("a|b\n"), "a\\|b");
        assert_eq!(cell(""), "–");
    }

    #[test]
    fn odd_figures_do_not_break_the_page() {
        assert_eq!(named(&json!({"topDomains": [{"domain": 5, "count": -1}]}), "topDomains", "domain"), [(String::new(), 0)]);
        assert!(named(&json!({"topDomains": "x"}), "topDomains", "domain").is_empty());
    }
}
