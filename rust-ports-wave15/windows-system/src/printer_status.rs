//! Printer Status: what a network printer says about itself over SNMP.
use crate::kit::{self, MAIN_KEY};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[path = "printer_status/snmp.rs"]
mod snmp;
use snmp::{Client, Data};

const MOST_SUPPLIES: usize = 40;
const COLOURS: [(&str, &str); 4] = [("Black", "#3A3A3C"), ("Cyan", "#00AEEF"), ("Magenta", "#EC008C"), ("Yellow", "#FFD400")];

/// The settings that hold an address of a value, with the standard one for each.
const OIDS: [(&str, &str); 17] = [
    ("totalPagesOid", "1.3.6.1.2.1.43.10.2.1.4.1.1"),
    ("blackPagesOid", "1.3.6.1.4.1.253.8.53.13.2.1.6.1.20.34"),
    ("colorPagesOid", "1.3.6.1.4.1.253.8.53.13.2.1.6.1.20.33"),
    ("supplyDescriptionBaseOid", "1.3.6.1.2.1.43.11.1.1.6"),
    ("supplyMaxCapacityBaseOid", "1.3.6.1.2.1.43.11.1.1.8"),
    ("supplyLevelBaseOid", "1.3.6.1.2.1.43.11.1.1.9"),
    ("modelNameOid", "1.3.6.1.2.1.1.1.0"),
    ("serialNumberOid", "1.3.6.1.2.1.43.5.1.1.17.1"),
    ("printerNameOid", "1.3.6.1.2.1.1.5.0"),
    ("wasteTonerBottleOid", "1.3.6.1.2.1.43.11.1.1.9.1.10"),
    ("wasteTonerBottleMaxCapacityOid", "1.3.6.1.2.1.43.11.1.1.8.1.10"),
    ("uptimeOid", "1.3.6.1.2.1.1.3.0"),
    ("printerGeneralStatusOid", "1.3.6.1.2.1.25.3.5.1.1.1"),
    ("printerStatusOid", "1.3.6.1.2.1.43.16.5.1.2.1.1"),
    ("displayMessage2Oid", "1.3.6.1.2.1.43.16.5.1.2.1.2"),
    ("displayMessage3Oid", "1.3.6.1.2.1.43.16.5.1.2.1.3"),
    ("displayMessage4Oid", "1.3.6.1.2.1.43.16.5.1.2.1.4"),
];

/// A printed line: section, label, value.
type Line = (&'static str, String, Option<String>);

/// "printer", "192.168.1.10:1161", "fe80::1" or "[fe80::1]:161" as host and port.
fn address(text: &str) -> Option<(String, u16)> {
    let (host, port) = match text.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((host, "")) => (host, "161"),
        Some((host, tail)) => (host, tail.strip_prefix(':')?),
        None if text.matches(':').count() > 1 => (text, "161"),
        None => text.split_once(':').unwrap_or((text, "161")),
    };
    let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:%".contains(&b));
    (plain && !host.is_empty() && host.len() <= 253).then_some((host.to_owned(), port.parse().ok()?))
}

fn words(data: Option<&Data>) -> Option<String> {
    let text = match data? {
        Data::Missing => return None,
        Data::Number(number) => number.to_string(),
        // Older printers write Latin letters with one byte each.
        Data::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
        },
    };
    Some(ui::clean_line(&text, 400)).filter(|text| !text.is_empty())
}

fn whole(data: Option<&Data>) -> Option<i64> {
    match data? {
        Data::Number(number) => Some(*number),
        other => words(Some(other))?.parse().ok(),
    }
}

/// How full a supply is. Printers use negative numbers for "not known".
fn percent(level: Option<&Data>, most: Option<&Data>) -> Option<i64> {
    let (level, most) = (whole(level)?, whole(most)?);
    (level >= 0 && most > 0).then(|| (level as f64 / most as f64 * 100.0).min(100.0).round() as i64)
}

fn uptime(data: Option<&Data>) -> Option<String> {
    let Some(ticks) = whole(data) else { return words(data) };
    let minutes = ticks.max(0) / 6000;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    let mut parts = vec![];
    for (amount, unit) in [(days, "d"), (hours, "h"), (minutes, "m")] {
        if amount > 0 || (unit == "m" && parts.is_empty()) {
            parts.push(format!("{amount}{unit}"));
        }
    }
    Some(parts.join(" "))
}

fn status(data: Option<&Data>) -> Option<String> {
    Some(match words(data)?.as_str() {
        "1" => "Other".into(),
        "2" => "Unknown".into(),
        "3" => "Idle".into(),
        "4" => "Printing".into(),
        "5" => "Warming up".into(),
        other => other.to_owned(),
    })
}

/// Place in `COLOURS` of the ink that a supply holds, and how sure it is that it is ink at all.
fn colour(description: &str) -> Option<(usize, i32)> {
    let text = description.to_lowercase();
    let has = |words: &[&str]| text.split(|c: char| !c.is_alphanumeric()).any(|word| words.contains(&word));
    let place = [&["black", "noir"][..], &["cyan"], &["magenta"], &["yellow", "jaune"]].iter().position(|names| has(names))?;
    let mut score = 0;
    if ["toner", "cartridge", "cartouche"].iter().any(|word| text.contains(word)) {
        score += 2;
    }
    if ["imaging", "kit", "fuser", "waste", "drum", "transfer"].iter().any(|word| text.contains(word)) {
        score -= 2;
    }
    Some((place, score))
}

/// The row of the supply table for each colour.
fn inks(supplies: &[(String, String)]) -> [Option<&str>; 4] {
    let mut best: [Option<(&str, i32)>; 4] = [None; 4];
    for (index, description) in supplies {
        if let Some((place, score)) = colour(description) {
            if best[place].is_none_or(|(_, known)| score > known) {
                best[place] = Some((index, score));
            }
        }
    }
    best.map(|found| found.map(|(index, _)| index))
}

async fn read(payload: &Value) -> Result<Vec<Line>, String> {
    let host = kit::preference(payload, "printerIp");
    let (name, port) = address(&host).ok_or("Enter the address of the printer in the settings, such as 192.168.1.10.")?;
    let community = match kit::preference(payload, "snmpCommunity") {
        empty if empty.is_empty() => "public".to_owned(),
        community => community,
    };
    let oids: HashMap<&str, String> = OIDS
        .iter()
        .map(|(setting, standard)| {
            let chosen = kit::preference(payload, setting);
            let chosen = chosen.trim_start_matches('.');
            (*setting, if chosen.is_empty() { (*standard).to_owned() } else { chosen.to_owned() })
        })
        .collect();
    let target = tokio::net::lookup_host((name.as_str(), port))
        .await
        .ok()
        .and_then(|mut found| found.next())
        .ok_or("No printer has this address. Check it in the settings.")?;
    let client = Client::open(target, &community, &oids["totalPagesOid"]).await?;

    let supplies: Vec<(String, String)> = client
        .walk(&oids["supplyDescriptionBaseOid"], MOST_SUPPLIES)
        .await?
        .into_iter()
        .filter_map(|(index, value)| Some((index, words(Some(&value))?)))
        .collect();
    let inks = inks(&supplies).map(|index| {
        let index = index?;
        Some([&oids["supplyLevelBaseOid"], &oids["supplyMaxCapacityBaseOid"]].map(|base| format!("{base}.{index}")))
    });
    let mut wanted: Vec<String> =
        OIDS.iter().filter(|(name, _)| !name.contains("BaseOid")).map(|(name, _)| oids[name].clone()).collect();
    wanted.extend(inks.iter().flatten().flatten().cloned());
    wanted.sort();
    wanted.dedup();
    let values = client.get(&wanted).await?;

    let value = |setting: &str| values.get(&oids[setting]);
    let waste = percent(value("wasteTonerBottleOid"), value("wasteTonerBottleMaxCapacityOid"));
    let mut lines: Vec<Line> = vec![
        ("Status", "General Status".into(), status(value("printerGeneralStatusOid"))),
        ("Status", "Waste Toner Bottle".into(), waste.map(|free| format!("{}% used", 100 - free))),
    ];
    for (n, setting) in ["printerStatusOid", "displayMessage2Oid", "displayMessage3Oid", "displayMessage4Oid"].iter().enumerate() {
        lines.push(("Status", format!("Display Line {}", n + 1), words(value(setting))));
    }
    lines.extend([
        ("General Information", "IP Address".to_owned(), Some(host)),
        ("General Information", "Network Name".into(), words(value("printerNameOid"))),
        ("General Information", "Uptime".into(), uptime(value("uptimeOid"))),
        ("General Information", "Model".into(), words(value("modelNameOid"))),
        ("General Information", "Serial Number".into(), words(value("serialNumberOid"))),
    ]);
    for (label, setting) in [("Total", "totalPagesOid"), ("Black & White", "blackPagesOid"), ("Color", "colorPagesOid")] {
        lines.push(("Page Counts", label.into(), words(value(setting)).map(|count| format!("{count} pages"))));
    }
    for ((label, _), ink) in COLOURS.iter().zip(&inks) {
        let level = ink.as_ref().and_then(|[level, most]| percent(values.get(level), values.get(most)));
        lines.push(("Ink Levels", (*label).into(), level.map(|level| format!("{level}%"))));
    }
    // Page counts and ink are what people look for, so a missing one is worth a word.
    lines.retain(|(section, _, value)| value.is_some() || matches!(*section, "Page Counts" | "Ink Levels"));
    Ok(lines)
}

fn show(state: &mut Value, outcome: Result<Vec<Line>, String>) -> Value {
    let mut view = View::default();
    let refresh = view.action(if outcome.is_ok() { "Refresh" } else { "Try Again" }, "refresh", Value::Null);
    kit::shortcut(&mut view, &refresh, &[MAIN_KEY], "r");
    let settings = view.action("Open Settings", "settings", Value::Null);
    let children = match outcome {
        Err(reason) => vec![ui::empty("List.EmptyView", "The printer could not be read", &reason, &[refresh, settings])],
        Ok(lines) => {
            let mut sections: Vec<(&str, Vec<Value>)> = vec![];
            for (section, label, value) in lines {
                let mut ids = vec![];
                if let Some(value) = &value {
                    ids.push(view.action(&format!("Copy {label}"), "copy", value.clone()));
                }
                ids.extend([refresh.clone(), settings.clone()]);
                let shown = value.as_deref().unwrap_or("Not reported");
                let mut item = ui::list_item(&format!("{section}/{label}"), &label, "", Some(shown), ids);
                if let Some((_, tint)) = COLOURS.iter().find(|(name, _)| section == "Ink Levels" && *name == label) {
                    item["props"]["icon"] = json!({"source": "Circle", "tintColor": tint});
                }
                match sections.last_mut() {
                    Some((title, rows)) if *title == section => rows.push(item),
                    _ => sections.push((section, vec![item])),
                }
            }
            sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect()
        }
    };
    let props = json!({"searchBarPlaceholder": "Search printer values"});
    view.finish(state, "Printer Status", ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {}
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => return ui::copy_text(ctx, &kit::word(&data), "Copied").await,
            Some((verb, _)) if verb == "settings" => return kit::open_settings(ctx).await,
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    let outcome = read(payload).await;
    Ok(show(state, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_with_and_without_a_port() {
        let found = |host: &str, port| Some((host.to_owned(), port));
        assert_eq!(address("192.168.1.10"), found("192.168.1.10", 161));
        assert_eq!(address("printer.local:1161"), found("printer.local", 1161));
        assert_eq!(address("fe80::1"), found("fe80::1", 161));
        assert_eq!(address("[fe80::1]:99"), found("fe80::1", 99));
        for bad in ["", "http://printer", "a b", "принтер", "host:port", "host:99999", "[::1]x"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_cartridge_wins_over_the_drum() {
        let supplies = [("1.1", "Black Imaging Kit"), ("1.2", "Cartouche de toner noir"), ("1.3", "Cyan Toner"), ("1.4", "Waste toner"), ("1.5", "Blackout 🙂")]
            .map(|(index, text)| (index.to_owned(), text.to_owned()));
        assert_eq!(inks(&supplies), [Some("1.2"), Some("1.3"), None, None]);
    }

    #[test]
    fn values_read_like_words() {
        let number = |n| Some(Data::Number(n));
        assert_eq!(percent(number(50).as_ref(), number(200).as_ref()), Some(25));
        assert_eq!(percent(number(300).as_ref(), number(200).as_ref()), Some(100));
        assert_eq!(percent(number(-3).as_ref(), number(200).as_ref()), None);
        assert_eq!(percent(number(5).as_ref(), number(-2).as_ref()), None);
        assert_eq!(uptime(number(100 * (86_400 + 7_260)).as_ref()).as_deref(), Some("1d 2h 1m"));
        assert_eq!(uptime(number(5).as_ref()).as_deref(), Some("0m"));
        assert_eq!(status(number(4).as_ref()).as_deref(), Some("Printing"));
        assert_eq!(words(Some(&Data::Text(vec![b'n', 0xe9, 0]))).as_deref(), Some("né"));
        assert_eq!(words(Some(&Data::Text("Готов 🙂\r\n".into()))).as_deref(), Some("Готов 🙂"));
        assert_eq!(words(Some(&Data::Missing)), None);
    }
}
