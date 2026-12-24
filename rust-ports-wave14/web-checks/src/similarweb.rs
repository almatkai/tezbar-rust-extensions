//! Similarweb: the retirement notice, and saved snapshots to read and copy.
//!
//! The lookups behind this extension have ended. A snapshot that was copied out of the original
//! extension can be added here from the clipboard.
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

use crate::shared::{self, list, Message, Step};

const STORE: &str = "website-history";
const TITLE: &str = "Similarweb History";
const NONE: &str = "Not available";
const KEPT: usize = 300;
const LONGEST: usize = 512 * 1024;

fn number(value: &Value) -> Option<f64> {
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())?;
    number.is_finite().then_some(number)
}

fn line(value: &Value) -> String {
    ui::clean_line(value.as_str().unwrap_or_default(), 1000)
}

/// 1234567 as "1.23M".
fn compact(value: f64) -> String {
    for (size, unit) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if value.abs() >= size {
            return format!("{:.2}{unit}", value / size);
        }
    }
    format!("{value:.0}")
}

/// Shares come as parts of one; a larger number already is a percentage.
fn percent(value: f64) -> String {
    format!("{:.2}%", if value > 1.0 { value } else { value * 100.0 })
}

fn rank(value: &Value, context: &str) -> String {
    match number(&value["Rank"]).filter(|n| (1.0..1e15).contains(n)) {
        Some(place) if context.is_empty() => format!("#{}", shared::thousands(place as u64)),
        Some(place) => format!("#{} ({})", shared::thousands(place as u64), ui::escape_markdown(context)),
        None => NONE.into(),
    }
}

/// Months in order, the latest last.
fn months(data: &Value) -> Vec<(String, f64)> {
    let mut rows: Vec<(String, f64)> = data["EstimatedMonthlyVisits"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(month, visits)| Some((ui::clean_line(month, 20), number(visits)?)))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.split_off(rows.len().saturating_sub(6))
}

fn visits(data: &Value) -> Option<String> {
    let latest = months(data).last().map(|(_, visits)| *visits);
    latest.or_else(|| number(&data["Engagments"]["Visits"])).map(compact)
}

/// Rows of an array of objects as (name, value).
fn shares(value: &Value, names: &[&str]) -> Vec<(String, String)> {
    list(value)
        .iter()
        .filter_map(|row| {
            let name = names.iter().find_map(|key| {
                let text = line(&row[*key]);
                let text = if text.is_empty() { row[*key].as_i64().map(|n| n.to_string())? } else { text };
                Some(text)
            })?;
            let share = number(&row["Value"]).map(percent);
            let volume = || number(&row["Volume"]).or_else(|| number(&row["EstimatedValue"])).map(compact);
            Some((name, share.or_else(volume).unwrap_or_else(|| "Listed".into())))
        })
        .take(10)
        .collect()
}

fn report(snapshot: &Value) -> String {
    let data = &snapshot["data"];
    let known = &data["Engagments"];
    let mut out = format!("# {}\n", ui::escape_markdown(ui::text(snapshot, "domain")));
    for key in ["Title", "Description"] {
        let text = line(&data[key]);
        if !text.is_empty() {
            out.push_str(&format!("\n{}\n", ui::escape_markdown(&text)));
        }
    }
    let mut section = |title: &str, rows: Vec<(String, String)>| {
        if !rows.is_empty() {
            out.push_str(&format!("\n## {title}\n"));
            for (label, value) in rows {
                out.push_str(&format!("\n- **{}** {value}", ui::escape_markdown(&label)));
            }
            out.push('\n');
        }
    };
    let row = |label: &str, value: Option<String>| (label.to_owned(), value.unwrap_or_else(|| NONE.into()));
    let category = Some(line(&data["Category"])).filter(|text| !text.is_empty());
    section(
        "Overview",
        vec![
            row("Visits", visits(data)),
            row("Global rank", Some(rank(&data["GlobalRank"], ""))),
            row("Country rank", Some(rank(&data["CountryRank"], &line(&data["CountryRank"]["CountryCode"])))),
            row("Category rank", Some(rank(&data["CategoryRank"], &line(&data["CategoryRank"]["Category"])))),
            row("Category", category.map(|text| ui::escape_markdown(&text))),
        ],
    );
    let time = number(&known["TimeOnSite"]).map(|seconds| {
        let seconds = seconds.clamp(0.0, 1e9).round() as u64;
        format!("{}m {}s", seconds / 60, seconds % 60)
    });
    let pages = number(&known["PagesPerVisit"]).or_else(|| number(&known["PagePerVisit"]));
    section(
        "Engagement",
        vec![
            row("Bounce rate", number(&known["BounceRate"]).map(percent)),
            row("Pages per visit", pages.map(|n| format!("{n:.2}"))),
            row("Time on site", time),
        ],
    );
    section("Monthly visits", months(data).into_iter().map(|(month, n)| (month, compact(n))).collect());
    let sources = data["TrafficSources"].as_object().into_iter().flatten();
    let mut sources: Vec<(String, f64)> =
        sources.filter_map(|(name, share)| Some((ui::clean_line(name, 60), number(share)?))).collect();
    sources.sort_by(|a, b| b.1.total_cmp(&a.1));
    section("Traffic sources", sources.into_iter().map(|(name, share)| (name, percent(share))).collect());
    section("Top countries", shares(&data["TopCountryShares"], &["CountryCode", "Country"]));
    section("Top keywords", shares(&data["TopKeywords"], &["Name"]));
    section("AI traffic", shares(&data["AiTraffic"], &["Name"]));
    out.push_str(&format!("\nSaved {}", ui::escape_markdown(&saved_at(snapshot))));
    out
}

fn saved_at(snapshot: &Value) -> String {
    match chrono::DateTime::parse_from_rfc3339(ui::text(snapshot, "fetchedAt")) {
        Ok(at) => at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => "at an unknown time".into(),
    }
}

/// A host name, also when a whole address was given.
fn domain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let host = raw.split(['/', '?', '#']).next()?.to_lowercase();
    let good = host.contains('.')
        && host.len() <= 253
        && !host.starts_with('.')
        && host.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    good.then_some(host)
}

/// Reads the JSON that "Copy Stored JSON" of the original extension makes, or a whole snapshot.
fn import(text: &str) -> Result<Value, String> {
    const HELP: &str = "Copy the stored JSON of a snapshot first";
    if text.len() > LONGEST {
        return Err("The clipboard holds too much text for a snapshot".into());
    }
    let value: Value = serde_json::from_str(text.trim()).map_err(|_| HELP)?;
    let whole = value["data"].is_object() && value["domain"].is_string();
    let (name, data) = if whole {
        (ui::text(&value, "domain"), value["data"].clone())
    } else {
        let name = ["Domain", "SiteName"].iter().map(|key| ui::text(&value, key)).find(|name| !name.is_empty());
        (name.ok_or(HELP)?, value.clone())
    };
    let name = domain(name).ok_or("The snapshot does not name a website")?;
    let known = value["fetchedAt"].as_str().filter(|at| whole && chrono::DateTime::parse_from_rfc3339(at).is_ok());
    let at = known.map_or_else(|| Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true), str::to_owned);
    Ok(json!({"domain": name, "fetchedAt": at, "data": data}))
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let done = sdk::update_store(ctx, STORE, move |store| {
        let mut snapshots = list(&store["snapshots"]).to_vec();
        edit(&mut snapshots);
        store["snapshots"] = json!(snapshots);
        Ok(())
    });
    done.await.map(|_| ()).map_err(|_| "The history could not be saved".into())
}

fn notice(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open History", "push", json!({"q": ""})),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let text = "# Similarweb lookups have ended\n\nThe service behind this extension is retired, so no website can be \
                looked up any more. **Open History** shows the snapshots that are saved here, and can add one that you \
                copied out of the original extension.";
    shared::finish(state, view, "Similarweb", ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![]))
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let screen = shared::top(state);
    let store = match sdk::read_store(ctx, STORE).await {
        Ok(store) => store,
        Err(_) => return shared::failed(state, TITLE, "Could not open the history", "The history file could not be read", None),
    };
    let all = list(&store["snapshots"]);
    let mut view = ui::View::default();
    let add = view.action("Add Snapshot from Clipboard", "add", Value::Null);
    let usable = |s: &&Value| s["data"].is_object() && domain(ui::text(s, "domain")).is_some();
    let found: Vec<&Value> =
        all.iter().filter(usable).filter(|s| shared::matches(shared::query(&screen), [ui::text(s, "domain")])).collect();
    if found.is_empty() {
        let message = if all.is_empty() {
            Message { heading: "No saved snapshots", text: "Copy the stored JSON of a snapshot in the original extension, then add it here." }
        } else {
            Message { heading: "No snapshots found", text: "Try another website." }
        };
        return shared::notice(state, view, TITLE, message, &[add]);
    }
    let plain = screen["plain"] == true;
    let label = if plain { "Show Details" } else { "Hide Details" };
    let limit = shared::pages(&screen) * 40;
    let rows = found
        .iter()
        .take(limit)
        .map(|snapshot| {
            let name = ui::text(snapshot, "domain");
            let actions = [
                view.action(label, "set", json!({"plain": !plain})),
                view.action("Open Website", "open", format!("https://{name}")),
                view.action("Copy Stored JSON", "copy-json", name),
                view.action("Delete Snapshot", "delete", name),
                view.action("Clear All History", "clear", Value::Null),
            ];
            let mut facts = vec![];
            if plain {
                let place = rank(&snapshot["data"]["GlobalRank"], "");
                facts.push(if place == NONE { String::new() } else { place });
                facts.push(visits(&snapshot["data"]).map(|n| format!("{n} visits")).unwrap_or_default());
                facts.push(saved_at(snapshot));
            }
            let row = shared::row(name, name, "", "🌐", &facts, &actions);
            if plain { row } else { shared::with_detail(row, Some(report(snapshot)), vec![]) }
        })
        .collect();
    let props = json!({
        "isShowingDetail": !plain,
        "searchBarPlaceholder": "Search saved snapshots",
        "actionIds": [add],
        "pagination": {"hasMore": found.len() > limit},
    });
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if command == "history" { json!({"q": ""}) } else { json!({"notice": true}) };
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Show { .. } => {}
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => {
            let name = data.as_str().unwrap_or_default().to_owned();
            let done = match verb.as_str() {
                "add" => {
                    let snapshot = import(&shared::clipboard(ctx).await?)?;
                    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The history file could not be read")?;
                    let known = |s: &Value| s["domain"] == snapshot["domain"];
                    let name = ui::text(&snapshot, "domain").to_owned();
                    if list(&store["snapshots"]).iter().any(known) {
                        let message = "The saved snapshot of this website is replaced.";
                        if !shared::confirm(ctx, &format!("Replace {name}?"), message, "Replace").await? {
                            return Ok(sdk::unchanged());
                        }
                    } else if list(&store["snapshots"]).len() >= KEPT {
                        return Err("The history is full. Delete a snapshot first.".into());
                    }
                    change(ctx, move |all| {
                        all.retain(|s| s["domain"] != snapshot["domain"]);
                        all.insert(0, snapshot);
                    })
                    .await?;
                    format!("Added {name}")
                }
                "copy-json" => {
                    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The history file could not be read")?;
                    let found = list(&store["snapshots"]).iter().find(|s| s["domain"] == name.as_str());
                    let found = found.ok_or("This snapshot is no longer saved")?;
                    let text = serde_json::to_string_pretty(&found["data"]).map_err(|_| "The snapshot could not be read")?;
                    return ui::copy_text(ctx, &text, "Copied").await;
                }
                "delete" => {
                    let title = format!("Delete the snapshot of {name}?");
                    if !shared::confirm(ctx, &title, "It cannot be loaded again.", "Delete").await? {
                        return Ok(sdk::unchanged());
                    }
                    change(ctx, move |all| all.retain(|s| s["domain"] != name.as_str())).await?;
                    "Snapshot deleted".to_owned()
                }
                _ => {
                    let message = "Every saved snapshot is deleted. They cannot be loaded again.";
                    if !shared::confirm(ctx, "Clear all history?", message, "Clear History").await? {
                        return Ok(sdk::unchanged());
                    }
                    change(ctx, Vec::clear).await?;
                    "History cleared".to_owned()
                }
            };
            return shared::with_notice(history(ctx, state).await, &done, true);
        }
    }
    Ok(if shared::top(state)["notice"] == true { notice(state) } else { history(ctx, state).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "Domain": "Example.com", "Title": "Пример | 😀", "Category": "news",
            "GlobalRank": {"Rank": 1234}, "CountryRank": {"Rank": "56", "CountryCode": "KZ"}, "CategoryRank": {"Rank": null},
            "Engagments": {"Visits": "9900000", "BounceRate": 0.4567, "PagePerVisit": 3.456, "TimeOnSite": "125.4"},
            "EstimatedMonthlyVisits": {"2026-02-01": 2_000_000, "2026-01-01": 1500, "2026-03-01": 1_234_567},
            "TrafficSources": {"Social": 0.1, "Direct": 0.6},
            "TopCountryShares": [{"Country": 840, "Value": 0.5}, {"Value": 0.1}],
            "TopKeywords": [{"Name": "ex", "Volume": 12345}, {"Name": "y"}],
        })
    }

    #[test]
    fn a_report_names_every_number() {
        let text = report(&import(&sample().to_string()).unwrap());
        for part in [
            "**Visits** 1.23M", "**Global rank** #1,234", "#56 (KZ)", "**Category rank** Not available", "45.67%", "3.46",
            "2m 5s", "**840** 50.00%", "**ex** 12.35K", "**y** Listed", "Пример \\| 😀",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert!(text.find("Direct") < text.find("Social") && text.find("2026\\-01") < text.find("2026\\-03"), "{text}");
        assert!(!text.contains("AI traffic"));
    }

    #[test]
    fn snapshots_are_imported_in_both_forms() {
        assert_eq!(import(&sample().to_string()).unwrap()["domain"], "example.com");
        let whole = json!({"domain": "a.b", "fetchedAt": "2025-01-02T03:04:05Z", "source": "argument", "data": {"x": 1}});
        assert_eq!(import(&whole.to_string()).unwrap(), json!({"domain": "a.b", "fetchedAt": "2025-01-02T03:04:05Z", "data": {"x": 1}}));
        for bad in ["", "text", "[]", "{}", "{\"Domain\": \"no host\"}", "{\"Domain\": 1}", "null", "{\"domain\":\"../x\",\"data\":{}}"] {
            assert!(import(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn odd_values_do_not_panic() {
        for data in [json!({}), json!({"GlobalRank": 1, "Engagments": [], "EstimatedMonthlyVisits": 3, "TopKeywords": [1, null]})] {
            report(&json!({"domain": "a.b", "data": data}));
        }
        assert_eq!([0.0, 999.0, 1500.0, -2e6, 3.2e12].map(compact), ["0", "999", "1.50K", "-2.00M", "3.20T"]);
        assert_eq!(rank(&json!({"Rank": -5}), ""), NONE);
    }
}
