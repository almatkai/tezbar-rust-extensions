//! Android versions with their API level, codename and year.
//!
//! Versions, levels and codenames are facts from Google's own table at
//! <https://source.android.com/docs/setup/reference/build-numbers>, read in December 2026.
use crate::kit::{self, fact, linked, note, After, App, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Version {
    name: &'static str,
    api: &'static str,
    codename: &'static str,
    year: &'static str,
    /// The page below `developer.android.com/about/versions/`.
    page: &'static str,
}

const fn version(name: &'static str, api: &'static str, codename: &'static str, year: &'static str, page: &'static str) -> Version {
    Version { name, api, codename, year, page }
}

const VERSIONS: [Version; 17] = [
    version("17", "37", "Cinnamon Bun", "2026", "17"),
    version("16", "36", "Baklava", "2025", "16"),
    version("15", "35", "Vanilla Ice Cream", "2024", "15"),
    version("14", "34", "Upside Down Cake", "2023", "14"),
    version("13", "33", "Tiramisu", "2022", "13"),
    version("12L", "32", "Snow Cone", "2022", "12/12L"),
    version("12", "31", "Snow Cone", "2021", "12"),
    version("11", "30", "Red Velvet Cake", "2020", "11"),
    version("10", "29", "Quince Tart", "2019", "10"),
    version("9", "28", "Pie", "2018", "pie"),
    version("8.1", "27", "Oreo", "2017", "oreo"),
    version("8.0", "26", "Oreo", "2017", "oreo"),
    version("7.1", "25", "Nougat", "2016", "nougat"),
    version("7.0", "24", "Nougat", "2016", "nougat"),
    version("6", "23", "Marshmallow", "2015", "marshmallow"),
    version("5.1", "22", "Lollipop", "2015", "lollipop"),
    version("5.0", "21", "Lollipop", "2014", "lollipop"),
];

struct Versions;

impl App for Versions {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("versions", Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, VERSIONS.iter(), |v| format!("Android {} API {} {}", v.name, v.api, v.codename));
        let mut rows = vec![];
        for v in found {
            let title = format!("Android {}", v.name);
            let page = format!("https://developer.android.com/about/versions/{}", v.page);
            let info = format!("{title} (API Level: {}) - {}", v.api, v.codename);
            let mut actions = vec![kit::copy(view, "Copy Version Info", &info, "Copied Version Info")];
            kit::link(view, &mut actions, "Open in Browser", &page);
            let mut row = Row { id: v.api, title: &title, accessories: vec![note(format!("API {}", v.api))], actions, ..Row::default() }.build();
            let facts = vec![fact("Version", &*title), Fact::Line, fact("API Level", v.api), Fact::Line, fact("Codename", v.codename), Fact::Line, fact("Year", v.year), Fact::Line, linked("Document", &format!("{title} {}", v.codename), &page)];
            kit::aside(&mut row, "", facts);
            rows.push(row);
        }
        let empty = rows.is_empty();
        if empty {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        let mut root = kit::searchable(screen, "Enter Android version, API level or codename", hidden, rows);
        root["props"]["isShowingDetail"] = json!(!empty);
        Page::new("Android Versions", root)
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Versions, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_count_down_without_a_gap() {
        let levels: Vec<u32> = VERSIONS.iter().map(|v| v.api.parse().unwrap()).collect();
        assert_eq!(levels, (21..=37).rev().collect::<Vec<_>>());
        assert!(VERSIONS.windows(2).all(|pair| pair[0].year >= pair[1].year));
    }
}
