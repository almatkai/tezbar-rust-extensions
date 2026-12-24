//! Can I PHP: which PHP versions have a feature, and how long each PHP version is supported.
use chrono::NaiveDate;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

use crate::{
    html,
    shared::{self, list, Step},
};

const FEATURES: &str = "https://caniphp.com/features.json";
const RELEASES: &str = "https://endoflife.date/api/php.json";
const SITE: &str = "https://caniphp.com";
/// Every version with a preference of its own.
const VERSIONS: [(&str, &str); 7] = [
    ("7.4", "php_74"),
    ("8.0", "php_80"),
    ("8.1", "php_81"),
    ("8.2", "php_82"),
    ("8.3", "php_83"),
    ("8.4", "php_84"),
    ("8.5", "php_85"),
];

/// Major and minor number; later parts do not matter for a comparison of versions.
fn number(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |part| part.parse().ok())?;
    Some((major, minor))
}

fn supported(feature: &Value, version: &str) -> bool {
    let (Some(added), Some(version)) = (feature["added"].as_str().and_then(number), number(version)) else {
        return false;
    };
    let removed = feature["removed"].as_str().and_then(number);
    added <= version && removed.is_none_or(|removed| version < removed)
}

fn chosen(payload: &Value) -> Vec<&'static str> {
    let on = |key: &str| payload["preferences"][key].as_bool().unwrap_or(!matches!(key, "php_74" | "php_80"));
    VERSIONS.iter().filter(|(_, key)| on(key)).map(|(version, _)| *version).collect()
}

fn name(feature: &Value) -> String {
    ui::clean_line(ui::text(feature, "name"), 300)
}

async fn features(state: &mut Value, screen: &Value, versions: &[&str], fresh: bool) -> Value {
    const TITLE: &str = "Functions and Features";
    let mut view = ui::View::default();
    if versions.is_empty() {
        let actions = [view.action("Open Settings", "settings", Value::Null)];
        let message = shared::Message {
            heading: "No PHP version is chosen",
            text: "Turn on at least one version in the extension settings.",
        };
        return shared::notice(state, view, TITLE, message, &actions);
    }
    let data = match load(fresh).await {
        Ok(data) => data,
        Err(reason) => {
            return shared::failed(state, TITLE, "Could not load the features", &reason, Some(("Open caniphp.com", SITE)));
        }
    };
    let found: Vec<(usize, &Value)> = list(&data)
        .iter()
        .enumerate()
        .filter(|(_, f)| !name(f).is_empty() && versions.iter().any(|v| supported(f, v)))
        .filter(|(_, f)| {
            let keywords = list(&f["keywords"]).iter().filter_map(Value::as_str);
            shared::matches(shared::query(screen), keywords.chain([ui::text(f, "name")]))
        })
        .collect();
    let refresh = [view.action("Refresh", "refresh", Value::Null)];
    if found.is_empty() {
        let message = shared::Message {
            heading: "No features found",
            text: "Try another word, or choose more PHP versions in the extension settings.",
        };
        return shared::notice(state, view, TITLE, message, &refresh);
    }
    let limit = shared::pages(screen) * shared::PAGE;
    let rows = found
        .iter()
        .take(limit)
        .map(|(index, feature)| {
            let marks: Vec<String> = versions
                .iter()
                .map(|v| format!("{} {v}", if supported(feature, v) { "✓" } else { "✗" }))
                .collect();
            let title = name(feature);
            let open = view.action("Show Details", "push", json!({"feature": title}));
            shared::row(&format!("feature-{index}"), &title, "", "", &marks, &[open])
        })
        .collect();
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search functions and features",
            "actionIds": refresh,
            "pagination": {"hasMore": found.len() > limit},
        }),
        rows,
    );
    shared::finish(state, view, TITLE, root)
}

async fn load(fresh: bool) -> Result<std::sync::Arc<Value>, String> {
    let data = shared::get_json("caniphp.com", FEATURES, fresh).await?;
    if data.is_array() { Ok(data) } else { Err("The feature list has changed its format".into()) }
}

fn detail(feature: &Value) -> (String, Vec<Value>) {
    let mut text = format!(
        "# {}\n\n{}\n\n## Compatibility\n",
        ui::escape_markdown(&name(feature)),
        html::prose(ui::text(feature, "description")),
    );
    for (version, _) in VERSIONS {
        let mark = if supported(feature, version) { "✓ available" } else { "✗ not available" };
        text.push_str(&format!("\n- **PHP {version}** {mark}"));
    }
    let since = |key: &str| {
        let raw = ui::clean_line(ui::text(feature, key), 40);
        (!raw.is_empty()).then_some(raw)
    };
    let added = since("added").filter(|v| v != "0.0").unwrap_or_else(|| "Unknown".into());
    let mut facts = vec![
        shared::fact("Detail", "Added in", &added),
        shared::fact("Detail", "Deprecated", &since("deprecated").map_or("No".into(), |v| format!("Since {v}"))),
        shared::fact("Detail", "Removed in", &since("removed").unwrap_or_else(|| "Not removed".into())),
    ];
    let links = list(&feature["resources"]);
    let manual = |link: &&Value| ui::text(link, "url").to_lowercase().contains("php.net");
    for (title, own) in [("php.net", true), ("Resources", false)] {
        for (index, resource) in links.iter().filter(|link| manual(link) == own).take(30).enumerate() {
            if index == 0 {
                facts.push(shared::line("Detail"));
            }
            let title = if index == 0 { title } else { "" };
            let text = ui::clean_line(ui::text(resource, "name"), 200);
            facts.push(shared::link("Detail", title, &text, ui::text(resource, "url")));
        }
    }
    (text, facts)
}

async fn feature(state: &mut Value, wanted: &str, fresh: bool) -> Value {
    let data = load(fresh).await;
    let found = data.as_ref().map(|data| list(data).iter().find(|f| name(f) == wanted));
    let feature = match found {
        Ok(Some(feature)) => feature,
        other => {
            let reason = other.err().cloned().unwrap_or_else(|| "This feature is no longer in the list".into());
            return shared::failed(state, wanted, "Could not load the feature", &reason, Some(("Open caniphp.com", SITE)));
        }
    };
    let mut view = ui::View::default();
    let manual = list(&feature["resources"])
        .iter()
        .map(|link| ui::text(link, "url"))
        .find(|url| url.to_lowercase().contains("php.net"))
        .unwrap_or("https://www.php.net/");
    let actions = [
        view.action("Open php.net", "open", manual),
        view.action("Open caniphp.com", "open", SITE),
        view.action("Copy Name", "copy", wanted),
    ];
    let (markdown, facts) = detail(feature);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::finish(state, view, wanted, root)
}

/// The feed has a date, or `true` and `false` where no date is known.
fn over(value: &Value, today: NaiveDate) -> bool {
    match value {
        Value::Bool(over) => *over,
        Value::String(raw) => shared::date(raw).is_some_and(|day| day < today),
        _ => false,
    }
}

fn status(release: &Value, today: NaiveDate) -> (&'static str, &'static str) {
    if shared::date(ui::text(release, "releaseDate")).is_some_and(|day| day > today) {
        ("⚪", "Not released yet")
    } else if over(&release["eol"], today) {
        ("🔴", "End of life")
    } else if over(&release["support"], today) {
        ("🟡", "Security fixes only")
    } else {
        ("🟢", "Active support")
    }
}

fn when(value: &Value, today: NaiveDate) -> String {
    match value.as_str().and_then(shared::date) {
        Some(day) => format!("{day} ({})", shared::distance(day, today)),
        None => "Unknown".into(),
    }
}

fn announcement(cycle: &str) -> String {
    match number(cycle) {
        Some(version) if version >= (8, 0) => format!("https://www.php.net/releases/{}.{}/en.php", version.0, version.1),
        Some(version) if version >= (5, 1) => format!("https://www.php.net/releases/{}_{}_0.php", version.0, version.1),
        Some((5, 0)) => "https://www.php.net/ChangeLog-5.php#PHP_5_0".into(),
        _ => "https://www.php.net/releases/".into(),
    }
}

async fn versions(state: &mut Value, screen: &Value, fresh: bool) -> Value {
    const TITLE: &str = "PHP Versions";
    const KIND: &str = "List.Item.Detail";
    const PAGE: &str = "https://www.php.net/supported-versions.php";
    let data = match shared::get_json("endoflife.date", RELEASES, fresh).await {
        Ok(data) if data.is_array() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The version list has changed its format".into());
            return shared::failed(state, TITLE, "Could not load the versions", &reason, Some(("Open php.net", PAGE)));
        }
    };
    let today = shared::today();
    let mut view = ui::View::default();
    let general = [view.action("Supported Versions on php.net", "open", PAGE), view.action("Refresh", "refresh", Value::Null)];
    let rows: Vec<Value> = list(&data)
        .iter()
        .filter_map(|release| {
            let cycle = ui::clean_line(release["cycle"].as_str()?, 40);
            let (mark, text) = status(release, today);
            let title = format!("PHP {cycle}");
            if !shared::matches(shared::query(screen), [title.as_str(), text]) {
                return None;
            }
            let facts = vec![
                shared::fact(KIND, "Status", text),
                shared::fact(KIND, "Latest version", &ui::clean_line(ui::text(release, "latest"), 60)),
                shared::fact(KIND, "Active support until", &when(&release["support"], today)),
                shared::fact(KIND, "Security fixes until", &when(&release["eol"], today)),
                shared::line(KIND),
                shared::fact(KIND, "First released", &when(&release["releaseDate"], today)),
                shared::fact(KIND, "Latest version released", &when(&release["latestReleaseDate"], today)),
            ];
            let open = view.action("Release Announcement on php.net", "open", announcement(&cycle));
            let row = shared::row(&cycle, &title, "", mark, &[text.into()], &[open]);
            Some(shared::with_detail(row, None, facts))
        })
        .take(200)
        .collect();
    if rows.is_empty() {
        let message = shared::Message { heading: "No versions found", text: "Try another number, such as 8.4." };
        return shared::notice(state, view, TITLE, message, &general);
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search versions", "actionIds": general});
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    Ok(match (command, screen["feature"].as_str()) {
        ("versions", _) => versions(state, &screen, fresh).await,
        (_, Some(name)) => feature(state, name, fresh).await,
        _ => features(state, &screen, &chosen(payload), fresh).await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        let feature = |added: Value, removed: Value| json!({"added": added, "removed": removed});
        assert!(supported(&feature(json!("8.2"), json!(null)), "8.2"));
        assert!(!supported(&feature(json!("8.2"), json!(null)), "8.1"));
        assert!(supported(&feature(json!("4.0.4"), json!("8.0")), "7.4"));
        assert!(!supported(&feature(json!("4.0.4"), json!("8.0")), "8.0"));
        assert!(supported(&feature(json!("8.9"), json!(null)), "8.10"));
        assert!(!supported(&feature(json!(null), json!(null)), "8.5"));
        assert!(!supported(&json!({}), "8.5"));
    }

    #[test]
    fn support_ends_after_its_last_day() {
        let release = json!({"releaseDate": "2024-11-21", "support": "2026-12-31", "eol": "2028-12-31"});
        let on = |raw: &str| status(&release, shared::date(raw).unwrap()).1;
        assert_eq!(on("2024-01-01"), "Not released yet");
        assert_eq!(on("2026-12-31"), "Active support");
        assert_eq!(on("2027-01-01"), "Security fixes only");
        assert_eq!(on("2029-01-01"), "End of life");
        assert_eq!(status(&json!({"eol": true}), shared::date("2026-01-01").unwrap()).1, "End of life");
    }

    #[test]
    fn announcements_follow_the_layout_of_php_net() {
        assert_eq!(announcement("8.4"), "https://www.php.net/releases/8.4/en.php");
        assert_eq!(announcement("7.4"), "https://www.php.net/releases/7_4_0.php");
        assert_eq!(announcement("5.0"), "https://www.php.net/ChangeLog-5.php#PHP_5_0");
        assert_eq!(announcement("4.4"), "https://www.php.net/releases/");
    }

    #[test]
    fn unset_preferences_use_their_defaults() {
        assert_eq!(chosen(&json!({})), ["8.1", "8.2", "8.3", "8.4", "8.5"]);
        assert_eq!(chosen(&json!({"preferences": {"php_74": true, "php_81": false}})), ["7.4", "8.2", "8.3", "8.4", "8.5"]);
    }

    #[test]
    fn details_survive_missing_and_odd_fields() {
        detail(&json!({}));
        let (text, facts) = detail(&json!({"name": "a_b()", "description": "Use <code>x</code>", "added": "0.0",
            "resources": [{"name": "x", "url": "javascript:1"}, {"name": "m", "url": "https://www.PHP.net/m"}]}));
        assert!(text.contains("a\\_b\\(\\)") && text.contains("`x`"), "{text}");
        assert_eq!(facts[0]["props"]["text"], "Unknown");
        assert_eq!(facts[4]["props"]["title"], "php.net");
        assert_eq!(facts[6]["type"], "Detail.Metadata.Label");
    }
}
