//! A palette as text for other programs.
use crate::kit::{self, text};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

/// Every format with the title of its action.
pub fn all(palette: &Value, now: DateTime<Utc>) -> [(&'static str, String); 4] {
    [
        ("Copy Colors as JSON", as_json(palette, now)),
        ("Copy Colors as CSS Classes", css_classes(palette)),
        ("Copy Colors as CSS Variables", css_variables(palette)),
        ("Copy Colors as Plain Text", plain(palette)),
    ]
}

/// A name that CSS accepts at the start of a class or variable.
fn slug(palette: &Value) -> String {
    let name: String = text(palette, "name").to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    if name.starts_with(|c: char| c.is_ascii_lowercase()) { name } else { format!("palette-{name}") }
}

fn created(palette: &Value) -> &str {
    text(palette, "createdAt").split('T').next().unwrap_or_default()
}

/// The facts above the CSS. A "*/" in a text of the user would end the comment too early.
fn head(palette: &Value) -> String {
    let safe = |key: &str| text(palette, key).replace("*/", "* /");
    let about = if safe("description").is_empty() { String::new() } else { format!("\n/* {} */", safe("description")) };
    format!("/* {} ({} palette, {}) */{about}\n", safe("name"), text(palette, "mode"), created(palette))
}

fn css_classes(palette: &Value) -> String {
    let slug = slug(palette);
    let rules = kit::strings(&palette["colors"]).into_iter().zip(1..).map(|(colour, n)| {
        format!("\n.{slug}-color-{n} {{\n  color: {colour};\n}}\n\n.{slug}-bg-{n} {{\n  background-color: {colour};\n}}\n")
    });
    head(palette) + &rules.collect::<String>()
}

fn css_variables(palette: &Value) -> String {
    let slug = slug(palette);
    let lines = kit::strings(&palette["colors"]).into_iter().zip(1..).map(|(colour, n)| format!("  --{slug}-{n}: {colour};\n"));
    format!("{}:root {{\n{}}}\n\n/* Use one with: color: var(--{slug}-1); */\n", head(palette), lines.collect::<String>())
}

fn as_json(palette: &Value, now: DateTime<Utc>) -> String {
    let mut copy = json!({"copiedAt": now.to_rfc3339(), "copyFormat": "JSON"});
    for name in ["name", "description", "mode", "keywords", "colors", "createdAt"] {
        copy[name] = palette[name].clone();
    }
    serde_json::to_string_pretty(&copy).unwrap_or_default()
}

fn plain(palette: &Value) -> String {
    let colours = kit::strings(&palette["colors"]);
    let keywords = kit::strings(&palette["keywords"]).join(", ");
    let mut out = format!("{}\n\n", text(palette, "name"));
    for (title, value) in [("Description", text(palette, "description")), ("Mode", text(palette, "mode")), ("Created", created(palette)), ("Keywords", &keywords)] {
        if !value.is_empty() {
            out.push_str(&format!("{title}: {value}\n"));
        }
    }
    out.push_str(&format!("\nColors ({}):\n", colours.len()));
    for (colour, n) in colours.iter().zip(1..) {
        out.push_str(&format!("{n:>2}. {colour}\n"));
    }
    out
}

/// Coolors only reads six digits.
pub fn coolors(palette: &Value) -> String {
    let full = |colour: String| {
        let hex = colour.trim_start_matches('#').to_lowercase();
        if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex }
    };
    format!("https://coolors.co/{}", kit::strings(&palette["colors"]).into_iter().map(full).collect::<Vec<_>>().join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_has_the_colours() {
        let palette = json!({"name": "2026 */ Лето", "description": "a */ b", "mode": "dark", "keywords": ["warm"], "colors": ["#FFF", "#1E90FF"], "createdAt": "2026-06-01T10:00:00+00:00"});
        for (title, copied) in all(&palette, Utc::now()) {
            assert!(copied.contains("#1E90FF") && copied.contains("2026-06-01"), "{title}: {copied}");
        }
        let css = css_classes(&palette);
        let name = format!("palette-2026{}", "-".repeat(8));
        assert!(css.contains(&format!(".{name}-color-1 {{\n  color: #FFF;")), "{css}");
        assert_eq!(css.matches("*/").count(), 2);
        assert!(css_variables(&palette).contains(&format!("  --{name}-2: #1E90FF;")), "{}", css_variables(&palette));
        assert_eq!(coolors(&palette), "https://coolors.co/ffffff-1e90ff");
        let read: Value = serde_json::from_str(&as_json(&palette, Utc::now())).unwrap();
        assert_eq!((&read["colors"][0], &read["mode"]), (&json!("#FFF"), &json!("dark")));
        for (_, copied) in all(&json!(null), Utc::now()) {
            assert!(!copied.is_empty());
        }
    }
}
