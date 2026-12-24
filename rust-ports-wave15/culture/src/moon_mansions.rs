//! The Moon now: phase, sign, the lunar mansions of three traditions and a few old calendars.
//! Everything is computed on this computer.
mod sky;
mod tables;

use crate::shared::{common, Page, ACT, RUN};
use crate::tray::{self, Menu, Source};
use chrono::{Local, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tables::{LODGES, MANSIONS, NAKSHATRAS, PALACES, SIGNS};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// A heading and its rows: symbol, label, text.
type Group = (&'static str, Vec<(&'static str, String, String)>);

struct Now {
    title: String,
    phase: String,
    lit: f64,
    void: bool,
    summary: String,
    groups: Vec<Group>,
}

fn now() -> Now {
    let (utc, local) = (Utc::now(), Local::now());
    let (day, date) = (sky::day(utc), local.date_naive());
    let (moon, sun, ayanamsa) = (sky::moon(day), sky::sun(day), sky::ayanamsa(day));
    let angle = moon - sun;
    let (phase, symbol, grows) = sky::phase(angle);
    let trend = if grows { "waxing" } else { "waning" };
    let lit = sky::lit(angle);
    let days = sky::age(angle).round();
    let sidereal = moon - ayanamsa;
    let sign = |longitude: f64| SIGNS[sky::part(longitude, 12)].1;

    let course = sky::course(day);
    let void = matches!(course, sky::Course::Void(_));
    let course = match course {
        sky::Course::Void(hours) => format!("Void of course until {}", sky::until(local, hours)),
        sky::Course::Aspect(name, hours) => format!("Next: {name} in {hours:.1} h"),
    };

    let mansion = sky::part(moon, 28);
    let [arab, divine, rating, arab_theme] = MANSIONS[mansion];
    let edge = |index: usize| index as f64 * 360.0 / 28.0;
    let nakshatra = sky::part(sidereal, 27);
    let [vedic, ruler, deity, meaning, vedic_theme] = NAKSHATRAS[nakshatra];
    let lodge = sky::lodge(moon);
    let (chinese, character, _, chinese_theme) = LODGES[lodge];
    let (palace, animal, animal_symbol) = PALACES[lodge / 7];
    let (day_element, day_animal, day_symbol) = sky::day_pillar(date);
    let (month_element, month_animal, month_symbol) = sky::month_pillar(date, sun);

    let row = |symbol: &'static str, label: &str, text: String| (symbol, label.to_owned(), text);
    let groups = vec![
        (
            "Moon",
            vec![
                row(symbol, "Phase", format!("{phase}, {trend}")),
                row("✨", "Illumination", format!("{lit:.1}%")),
                row("⏳", "Age", if days == 1.0 { "1 day".into() } else { format!("{days} days") }),
                row(sign(moon), "Tropical", sky::place(moon)),
                row(sign(sidereal), "Sidereal (Lahiri)", sky::place(sidereal)),
                row("📐", "Ayanamsa", format!("{ayanamsa:.3}°")),
                row(if void { "🚫" } else { "✅" }, "Course", course.clone()),
            ],
        ),
        (
            "Calendars",
            vec![
                row("🕌", "Hijri", sky::hijri(date)),
                row(day_symbol, "Chinese day", format!("{day_element} {day_animal}")),
                row(month_symbol, "Chinese month", format!("{month_element} {month_animal}")),
                row("🕉️", "Tithi", sky::tithi(angle)),
                row("🌙", "Masa (approx.)", sky::masa(sun - ayanamsa).into()),
                row("⭐", "Vara", sky::vara(date).into()),
            ],
        ),
        (
            "Arab mansion",
            vec![
                row("🏷️", "Mansion", format!("{}. {arab}", mansion + 1)),
                row("🤲", "Divine name", divine.into()),
                row("📐", "Degrees", format!("{} – {}", sky::place(edge(mansion)), sky::place(edge(mansion + 1)))),
                row("⚖️", "Rating", rating.into()),
                row("💭", "Theme", arab_theme.into()),
            ],
        ),
        (
            "Vedic nakshatra",
            vec![
                row("🕉️", "Nakshatra", format!("{}. {vedic} ({meaning})", nakshatra + 1)),
                row("🪐", "Rulers", format!("{ruler}, {deity}")),
                row("💭", "Theme", vedic_theme.into()),
            ],
        ),
        (
            "Chinese lodge (approx.)",
            vec![
                row(animal_symbol, "Lodge", format!("{}. {chinese} {character}", lodge + 1)),
                row("🏯", "Palace", format!("{palace} ({animal})")),
                row("💭", "Theme", chinese_theme.into()),
            ],
        ),
        (
            "Planets",
            sky::bodies(day)
                .iter()
                .map(|body| {
                    let motion = if body.retrograde { ", retrograde" } else { "" };
                    let (tropical, sidereal) = (sky::place(body.longitude), sky::place(body.longitude - ayanamsa));
                    row(body.symbol, body.name, format!("{tropical} · sidereal {sidereal}{motion}"))
                })
                .collect(),
        ),
    ];
    let summary = format!(
        "{phase} {lit:.1}%, {trend} · {} (tropical) · {} (sidereal) · {course} · Mansion {arab} · Nakshatra {vedic} · Lodge {chinese}",
        sky::place(moon),
        sky::place(sidereal),
    );
    Now { title: symbol.into(), phase: phase.into(), lit, void, summary, groups }
}

fn show(state: &mut Value) -> Value {
    let now = now();
    let mut markdown = format!("# {} {}\n", now.title, now.phase);
    let mut facts = vec![];
    for (heading, rows) in &now.groups {
        markdown.push_str(&format!("\n## {heading}\n\n"));
        if !facts.is_empty() {
            facts.push(("", String::new()));
        }
        for (symbol, label, text) in rows {
            let text = ui::escape_markdown(text);
            markdown.push_str(&format!("- {symbol} **{label}:** {text}\n"));
        }
        // The side panel has room for the short facts only.
        if *heading != "Planets" {
            facts.extend(rows.iter().map(|(symbol, label, text)| (label.as_str(), format!("{symbol} {text}"))));
        }
    }
    let mut view = ui::View::default();
    let actions =
        vec![view.action("Copy Moon Summary", "copy", now.summary.as_str()), view.action("Refresh", "refresh", Value::Null)];
    Page { title: "Moon", markdown, actions, facts, back: false }.show(view, state)
}

/// The menu bar item.
pub struct Moon;

impl Source for Moon {
    const KEY: &'static str = "menu-bar";
    const EVERY: Duration = Duration::from_secs(15 * 60);
    const REFRESH: &'static str = "Refresh";
    const REMOVE: &'static str = "Remove from Menu Bar";

    async fn build(_: &ExtensionContext, _: bool) -> Menu {
        let now = now();
        let mark = if now.void { " VOC" } else { "" };
        let title = format!("{} {:.0}%{mark}", now.title, now.lit);
        let mut menu = Menu { tooltip: format!("{title} · {}", now.phase), title, items: vec![] };
        for (index, (heading, rows)) in now.groups.iter().enumerate() {
            if index > 0 {
                menu.separator();
            }
            menu.label(heading);
            for (symbol, label, text) in rows {
                menu.action(&format!("{symbol} {label}: {text}"), json!({"copy": text}));
            }
        }
        menu.separator();
        menu.command("Show Moon Info", "info");
        menu
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        ui::copy_text(ctx, ui::text(data, "copy"), "Copied").await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "menu-bar" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        tray::enable::<Moon>(ctx).await?;
        return Ok(sdk::no_view("The Moon is in the menu bar"));
    }
    if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
        }
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overview_is_complete() {
        let now = now();
        let headings: Vec<_> = now.groups.iter().map(|(heading, rows)| (*heading, rows.len())).collect();
        let expected = [
            ("Moon", 7),
            ("Calendars", 6),
            ("Arab mansion", 5),
            ("Vedic nakshatra", 3),
            ("Chinese lodge (approx.)", 3),
            ("Planets", 7),
        ];
        assert_eq!(headings, expected);
        assert!((0.0..=100.0).contains(&now.lit));
        assert!(now.summary.contains(&now.phase));
    }
}
