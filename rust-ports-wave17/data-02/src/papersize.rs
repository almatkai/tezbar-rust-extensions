//! Paper sizes. The ISO series are computed; the others are defined in inches or millimetres.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const INCH: f64 = 25.4;

#[derive(Debug, PartialEq)]
struct Paper {
    name: String,
    metric: String,
    imperial: String,
    category: &'static str,
}

/// At most one decimal, and none when it is zero.
fn plain(value: f64) -> String {
    let short = format!("{:.1}", (value * 10.0).round() / 10.0);
    short.strip_suffix(".0").map(str::to_owned).unwrap_or(short)
}

fn metric(name: impl Into<String>, category: &'static str, width: u32, height: u32) -> Paper {
    let inches = |mm: u32| plain(f64::from(mm) / INCH);
    Paper { name: name.into(), metric: format!("{width} x {height} mm"), imperial: format!("{} x {} in", inches(width), inches(height)), category }
}

fn imperial(name: &str, category: &'static str, width: f64, height: f64) -> Paper {
    let mm = |inches: f64| format!("{:.0}", inches * INCH);
    Paper { name: name.into(), metric: format!("{} x {} mm", mm(width), mm(height)), imperial: format!("{} x {} in", plain(width), plain(height)), category }
}

/// Every size of an ISO series is the one before, cut in half across its longer side.
fn series(letter: char, category: &'static str, (mut width, mut height): (u32, u32), last: u32) -> impl Iterator<Item = Paper> {
    (0..=last).map(move |number| {
        let paper = metric(format!("{letter}{number}"), category, width, height);
        (width, height) = (height / 2, width);
        paper
    })
}

fn papers() -> Vec<Paper> {
    let mut all: Vec<Paper> = series('A', "ISO - A", (841, 1189), 10)
        .chain(series('B', "ISO - B", (1000, 1414), 10))
        .chain(series('C', "ISO - C", (917, 1297), 6))
        .collect();
    for (name, width, height) in [("Letter", 8.5, 11.0), ("Legal", 8.5, 14.0), ("Tabloid", 11.0, 17.0), ("Executive", 7.25, 10.5)] {
        all.push(imperial(name, "North American", width, height));
    }
    for (name, width, height) in [("ARCH A", 9.0, 12.0), ("ARCH B", 12.0, 18.0), ("ARCH C", 18.0, 24.0), ("ARCH D", 24.0, 36.0), ("ARCH E", 36.0, 48.0)] {
        all.push(imperial(name, "Architectural", width, height));
    }
    all.push(metric("Chinese 16K", "Chinese", 184, 260));
    all.push(metric("JIS B5", "Japanese", 182, 257));
    all.push(Paper { metric: "609.6 x 914.4 mm".into(), ..imperial("Billboard", "Billboard", 24.0, 36.0) });
    all.push(metric("Postcard", "Postcard", 100, 148));
    all
}

struct Papers;

impl App for Papers {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "papers"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _: &Value, view: &mut View) -> Page {
        let all = papers();
        let rows = all.iter().map(|paper| {
            let mut actions = vec![kit::copy(view, "Copy Metric Size", &paper.metric, "Metric Size Copied")];
            kit::key(view, &["cmd"], "m");
            actions.push(kit::copy(view, "Copy Imperial Size", &paper.imperial, "Imperial Size Copied"));
            kit::key(view, &["cmd"], "i");
            let subtitle = format!("Category: {}", paper.category);
            Row {
                id: &paper.name,
                title: &paper.name,
                subtitle: &subtitle,
                icon: kit::icon("document", "secondary-text"),
                accessories: vec![kit::note(format!("Metric: {}", paper.metric)), kit::note(format!("Imperial: {}", paper.imperial))],
                actions,
            }
            .build()
        });
        Page::new("Paper Search", kit::list(rows.collect(), json!({"searchBarPlaceholder": "Search paper sizes..."})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Papers, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_the_standard_ones() {
        let all = papers();
        let of = |name: &str| all.iter().find(|p| p.name == name).map(|p| (p.metric.as_str(), p.imperial.as_str())).unwrap();
        for (name, metric, imperial) in [
            ("A0", "841 x 1189 mm", "33.1 x 46.8 in"),
            ("A4", "210 x 297 mm", "8.3 x 11.7 in"),
            ("A8", "52 x 74 mm", "2 x 2.9 in"),
            ("A10", "26 x 37 mm", "1 x 1.5 in"),
            ("B1", "707 x 1000 mm", "27.8 x 39.4 in"),
            ("B10", "31 x 44 mm", "1.2 x 1.7 in"),
            ("C5", "162 x 229 mm", "6.4 x 9 in"),
            ("C6", "114 x 162 mm", "4.5 x 6.4 in"),
            ("Letter", "216 x 279 mm", "8.5 x 11 in"),
            ("Legal", "216 x 356 mm", "8.5 x 14 in"),
            ("Tabloid", "279 x 432 mm", "11 x 17 in"),
            ("Executive", "184 x 267 mm", "7.3 x 10.5 in"),
            ("ARCH E", "914 x 1219 mm", "36 x 48 in"),
            ("Chinese 16K", "184 x 260 mm", "7.2 x 10.2 in"),
            ("Billboard", "609.6 x 914.4 mm", "24 x 36 in"),
            ("Postcard", "100 x 148 mm", "3.9 x 5.8 in"),
        ] {
            assert_eq!(of(name), (metric, imperial), "{name}");
        }
        assert_eq!(all.len(), 42);
    }
}
