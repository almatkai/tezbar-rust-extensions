//! Moon Phase: the present phase and how much of the Moon is lit.
use crate::{astro, clock::Now, tray::Menu};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Label, value and picture of each fact.
fn facts(now: Now) -> [(&'static str, String, &'static str); 3] {
    let (phase, picture) = astro::PHASES[astro::phase(now.utc) % 8];
    let lit = astro::illumination(now.utc) * 100.0;
    [
        ("Current Time", now.local().format("%-d %b %Y, %-I:%M %p").to_string(), "🕓"),
        ("Moon Phase", phase.to_owned(), picture),
        ("Moon Status", format!("{lit:.1}% visible"), "✨"),
    ]
}

pub fn menu(now: Now) -> Menu {
    let facts = facts(now);
    let mut menu = Menu::new(&facts[1].1);
    menu.title = facts[1].2.into();
    menu.icon = format!("resources/tray/phase-{}.png", astro::phase(now.utc) % 8);
    for (label, value, _) in facts {
        let text = format!("{label}: {value}");
        menu.action(&text, json!({"copy": text}));
    }
    menu.separator();
    menu.command("Open Moon Phase Info", "info");
    menu
}

fn list(state: &mut Value) -> Value {
    let mut view = View::default();
    let rows = facts(Now::read()).into_iter().map(|(label, value, picture)| {
        let copy = view.action(&format!("Copy {label}"), "copy", value.as_str());
        let mut row = ui::list_item(label, label, &value, None, vec![copy]);
        row["props"]["icon"] = json!(picture);
        row
    });
    let rows = rows.collect();
    view.finish(state, "Moon Phase", ui::node("List", json!({"searchBarPlaceholder": "Search facts"}), rows))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(list(state)),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((_, text)) => ui::copy_text(ctx, text.as_str().unwrap_or_default(), "Copied").await,
            None => Ok(list(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    #[test]
    fn facts_at_a_full_moon() {
        let [time, phase, status] = facts(now("2026-12-24T01:30:00Z", "Europe/London"));
        assert_eq!((time.1.as_str(), phase.1.as_str(), phase.2), ("24 Dec 2026, 1:30 AM", "Full Moon", "🌕"));
        assert!(status.1.starts_with("99.9") || status.1.starts_with("100.0"), "{}", status.1);
    }

    #[test]
    fn the_menu_shows_the_same_phase_as_its_icon() {
        let menu = menu(now("2026-06-20T00:00:00+02:00", "Europe/Oslo"));
        assert_eq!((menu.title.as_str(), menu.icon.as_str()), ("🌒", "resources/tray/phase-1.png"));
    }
}
