//! The apps of the account: their status in the App Store, and the list the other commands start from.
use super::api::{attribute, one, Apple};
use crate::kit::{self, array, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::ExtensionContext;

const WEB: &str = "https://appstoreconnect.apple.com/apps";
const PENDING: &str = "PENDING_DEVELOPER_RELEASE";
const PLATFORMS: [(&str, &str); 5] = [("", "All Platforms"), ("IOS", "iOS"), ("MAC_OS", "macOS"), ("TV_OS", "tvOS"), ("VISION_OS", "visionOS")];
const FILTERS: [(&str, &str); 7] = [
    ("", "All Apps"), ("READY_FOR_SALE", "Ready for Sale"), ("IN_REVIEW", "In Review"), ("WAITING_FOR_REVIEW", "Waiting for Review"),
    (PENDING, "Pending Developer Release"), ("PREPARE_FOR_SUBMISSION", "Prepare for Submission"), ("REJECTED", "Rejected"),
];

pub fn platform(name: &str) -> String {
    PLATFORMS.iter().find(|(value, _)| !name.is_empty() && *value == name).map_or_else(|| kit::title_case(name), |(_, title)| (*title).to_owned())
}

fn state(name: &str) -> (String, &'static str) {
    let color = match name {
        "READY_FOR_SALE" | "PREORDER_READY_FOR_SALE" | "ACCEPTED" => "green",
        "IN_REVIEW" | "WAITING_FOR_REVIEW" | "PROCESSING_FOR_APP_STORE" | "READY_FOR_REVIEW" => "blue",
        PENDING | "PENDING_APPLE_RELEASE" | "PENDING_CONTRACT" | "WAITING_FOR_EXPORT_COMPLIANCE" => "orange",
        "REJECTED" | "METADATA_REJECTED" | "INVALID_BINARY" | "DEVELOPER_REJECTED" | "REMOVED_FROM_SALE" | "DEVELOPER_REMOVED_FROM_SALE" => "red",
        _ => "secondarytext",
    };
    let title = match name {
        "" => "No Version".to_owned(),
        "READY_FOR_SALE" => "Ready for Sale".to_owned(),
        name => FILTERS.iter().find(|(value, _)| *value == name).map_or_else(|| kit::title_case(name), |(_, title)| (*title).to_owned()),
    };
    (title, color)
}

/// The address of an app icon from the template Apple gives.
pub fn icon_url(template: &str) -> Option<String> {
    let url = template.replace("{w}", "128").replace("{h}", "128").replace("{c}", "bb").replace("{f}", "png");
    (url.starts_with("https://") && !url.contains('{')).then_some(url)
}

pub fn picture(row: &Value) -> Value {
    match row["icon"].as_str() {
        Some(url) => json!({"source": url}),
        None => kit::icon("app", "blue"),
    }
}

/// The newest icon of each app. Only builds have one, and an app without builds stays without.
async fn icons(apple: &Apple, ids: Vec<String>) -> HashMap<String, String> {
    let parts: Vec<String> = ids.chunks(25).map(|part| part.join(",")).collect();
    let answers = kit::fan_out(parts, 4, |part| {
        let apple = apple.clone();
        async move { apple.get("/builds", &[("filter[app]", &part), ("sort", "-uploadedDate"), ("limit", "200"), ("fields[builds]", "iconAssetToken,app"), ("include", "app")]).await }
    })
    .await;
    let mut found = HashMap::new();
    for answer in answers.into_iter().flatten() {
        for build in &answer.data {
            if let Some(url) = icon_url(text(&build["attributes"]["iconAssetToken"], "templateUrl")) {
                found.entry(id(&build["relationships"]["app"]["data"]["id"])).or_insert(url);
            }
        }
    }
    found
}

/// Name, bundle and versions of every app, newest version first.
pub async fn load(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let status = screen["kind"] == "status";
    let versions = [("limit", "200"), ("include", "appStoreVersions"), ("fields[appStoreVersions]", "platform,versionString,appStoreState,releaseType,createdDate")];
    let found = apple.all("/apps", if status { &versions } else { &versions[..1] }).await?;
    let icons = icons(apple, found.data.iter().map(|app| id(&app["id"])).collect()).await;
    let mut rows: Vec<Value> = found
        .data
        .iter()
        .map(|app| {
            let mut versions: Vec<Value> = found
                .of(app, "appStoreVersions")
                .into_iter()
                .map(|version| {
                    json!({
                        "id": id(&version["id"]), "platform": attribute(version, "platform"), "version": attribute(version, "versionString"),
                        "state": attribute(version, "appStoreState"), "release": attribute(version, "releaseType"), "created": attribute(version, "createdDate"),
                    })
                })
                .collect();
            versions.sort_by_key(|version| std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(text(version, "created")).map(|at| at.timestamp()).unwrap_or(i64::MIN)));
            let number = id(&app["id"]);
            json!({"id": number, "name": attribute(app, "name"), "bundle": attribute(app, "bundleId"), "icon": icons.get(&number), "versions": versions})
        })
        .collect();
    rows.sort_by_key(|app| text(app, "name").to_lowercase());
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn words(app: &Value) -> String {
    format!("{} {}", text(app, "name"), text(app, "bundle"))
}

fn app_actions(view: &mut View, app: &Value) -> Vec<String> {
    let number = text(app, "id");
    vec![
        view.action("Open in App Store Connect", "open", format!("{WEB}/{number}")),
        kit::copy(view, "Copy Bundle ID", text(app, "bundle"), "Copied the bundle ID"),
        kit::copy(view, "Copy App ID", number, "Copied the app ID"),
        kit::refresh(view),
    ]
}

/// The list "Manage Builds", "Manage Beta Groups" and "Edit Test Information" begin with.
pub fn draw_choice(screen: &Value, view: &mut View) -> Page {
    let next = text(screen, "next");
    let label = match next {
        "builds" => "Show Builds",
        "groups" => "Show Beta Groups",
        _ => "Edit Test Information",
    };
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |app| words(app));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|app| {
            let about = json!({"id": app["id"], "name": app["name"]});
            let target = if next == "info" { json!({"kind": next, "app": about}) } else { kit::listing(next, json!({"app": about})) };
            let mut ids = vec![view.action(label, "push", target)];
            ids.extend(app_actions(view, app));
            Row { id: text(app, "id"), title: text(app, "name"), subtitle: text(app, "bundle"), icon: picture(app), accessories: vec![], actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        children.push(none(screen, view));
    }
    Page::new("Choose an App", kit::searchable(screen, "Search apps", hidden, children))
}

fn none(screen: &Value, view: &mut View) -> Value {
    let ids = vec![kit::refresh(view), view.action("Manage API Keys", "push", kit::listing("keys", json!({})))];
    kit::nothing(screen, "No Apps", "The API key in use sees no app.", &ids)
}

/// The newest version of an app, of one platform if the user chose one.
fn latest<'a>(app: &'a Value, platform: &str) -> Option<&'a Value> {
    array(&app["versions"]).iter().find(|version| platform.is_empty() || version["platform"] == platform)
}

/// The apps and versions that fit the filters.
fn filtered(screen: &Value) -> Vec<(&Value, &Value)> {
    let (platform, wanted) = (text(screen, "platform"), text(screen, "state"));
    array(&screen["rows"])
        .iter()
        .filter_map(|app| {
            let version = latest(app, platform).unwrap_or(&Value::Null);
            // An app without a version for the chosen platform is not on that platform.
            let fits = (platform.is_empty() || version.is_object()) && (wanted.is_empty() || version["state"] == wanted);
            fits.then_some((app, version))
        })
        .collect()
}

/// The versions among the shown ones that only wait for the developer: app name and version.
fn waiting(screen: &Value) -> Vec<Value> {
    filtered(screen)
        .into_iter()
        .filter(|(_, version)| version["state"] == PENDING)
        .map(|(app, version)| json!({"id": version["id"], "name": format!("{} {} ({})", text(app, "name"), text(version, "version"), platform(text(version, "platform")))}))
        .collect()
}

pub fn draw_status(screen: &Value, view: &mut View) -> Page {
    let wanted = text(screen, "state");
    let pending = waiting(screen);
    let (rows, hidden) = kit::window(screen, filtered(screen).into_iter(), |(app, _)| words(app));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|(app, version)| {
            let (title, color) = state(text(version, "state"));
            let mut ids = vec![view.action("Show Details", "push", json!({"kind": "app", "app": app}))];
            if version["state"] == PENDING {
                ids.push(view.action("Release This Version", "release", json!([waiting_name(app, version)])));
            }
            if pending.len() > 1 {
                ids.push(view.action(&format!("Release All Pending ({})", pending.len()), "release", json!(pending)));
            }
            ids.extend(app_actions(view, app));
            ids.extend(FILTERS.iter().filter(|(value, _)| *value != wanted).map(|(value, title)| view.action(&format!("Filter: {title}"), "status-filter", *value)).collect::<Vec<_>>());
            let accessories = vec![kit::note(platform(text(version, "platform"))), kit::note(text(version, "version")), tag(title, color)];
            Row { id: text(app, "id"), title: text(app, "name"), subtitle: text(app, "bundle"), icon: picture(app), accessories, actions: ids }.build()
        })
        .collect();
    if children.is_empty() && wanted.is_empty() {
        children.push(none(screen, view));
    } else if children.is_empty() {
        let ids = vec![view.action("Show All Apps", "status-filter", ""), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Matching Apps", &format!("No app has the status {}.", state(wanted).0), &ids));
    }
    let mut root = kit::searchable(screen, "Search apps", hidden, children);
    root["props"]["searchBarAccessory"] = view.dropdown("Platform", text(screen, "platform"), "platform", PLATFORMS.into_iter());
    let title = if wanted.is_empty() { "App Status".to_owned() } else { format!("App Status: {}", state(wanted).0) };
    Page::new(title, root)
}

fn waiting_name(app: &Value, version: &Value) -> Value {
    json!({"id": version["id"], "name": format!("{} {} ({})", text(app, "name"), text(version, "version"), platform(text(version, "platform")))})
}

pub fn draw_app(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let versions = array(&app["versions"]);
    let pending: Vec<Value> = versions.iter().filter(|version| version["state"] == PENDING).map(|version| waiting_name(app, version)).collect();
    let mut ids = vec![];
    for one in &pending {
        ids.push(view.action(&format!("Release {}", text(one, "name")), "release", json!([one])));
    }
    ids.extend(app_actions(view, app));
    // This screen shows what the list below it fetched.
    ids.pop();
    let mut markdown = format!("# {}\n\n", tezbar_port_kit::ui::escape_markdown(text(app, "name")));
    if versions.is_empty() {
        markdown.push_str("This app has no App Store version yet.");
    }
    for version in versions.iter().take(20) {
        let about = [
            state(text(version, "state")).0,
            match text(version, "release") {
                "MANUAL" => "released by hand".into(),
                "AFTER_APPROVAL" => "released after approval".into(),
                "SCHEDULED" => "released at a set time".into(),
                other => kit::title_case(other),
            },
            kit::moment(text(version, "created"), kit::DAY),
        ];
        let about: Vec<String> = about.into_iter().filter(|part| !part.is_empty()).collect();
        markdown.push_str(&format!("- **{} {}** · {}\n", platform(text(version, "platform")), tezbar_port_kit::ui::escape_markdown(text(version, "version")), about.join(" · ")));
    }
    let rows = [("Bundle ID", text(app, "bundle").to_owned()), ("App ID", text(app, "id").to_owned())];
    Page::new(text(app, "name"), kit::detail(&markdown, &rows, ids))
}

/// Releases versions that wait for it. Each one is asked for once.
pub async fn release(apple: &Apple, ctx: &ExtensionContext, versions: &Value, screen: &Value) -> Result<After, Fault> {
    let versions = array(versions).to_vec();
    let names: Vec<String> = versions.iter().map(|one| text(one, "name").to_owned()).collect();
    let title = if names.len() == 1 { format!("Release {}?", names[0]) } else { format!("Release {}?", kit::plural(names.len(), "app version")) };
    if !kit::confirm(ctx, &title, &format!("{}\n\nThey become available in the App Store. This cannot be undone.", names.join("\n")), "Release").await? {
        return Ok(After::Stay);
    }
    let results = kit::fan_out(versions, 4, |version| {
        let apple = apple.clone();
        async move {
            let body = json!({"data": {"type": "appStoreVersionReleaseRequests", "relationships": {"appStoreVersion": one("appStoreVersions", text(&version, "id"))}}});
            apple.send(Method::POST, "/appStoreVersionReleaseRequests", body).await.map_err(|fault| format!("{}: {}", text(&version, "name"), fault.message))
        }
    })
    .await;
    let all = results.len();
    let failed: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    if !failed.is_empty() {
        return Ok(After::Partly("Not Every Version Was Released".into(), format!("{} of {all} released. {}", all - failed.len(), failed.join(" "))));
    }
    // The status in the App Store changes some minutes later.
    let message = format!("{} asked for. The App Store needs a while to show it", kit::plural(all, "release"));
    if screen["kind"] == "status" { kit::changed("Release Requested", message) } else { kit::done("Release Requested", message) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(platform: &str, state: &str) -> Value {
        json!({"platform": platform, "state": state, "rows": [
            {"id": "1", "name": "Магазин", "versions": [{"id": "a", "platform": "MAC_OS", "version": "2", "state": "IN_REVIEW"}, {"id": "b", "platform": "IOS", "version": "1", "state": PENDING}]},
            {"id": "2", "name": "Empty", "versions": []}]})
    }

    #[test]
    fn filters_look_at_the_newest_version() {
        let names = |platform: &str, state: &str| filtered(&screen(platform, state)).iter().map(|(app, version)| format!("{}{}", text(app, "id"), text(version, "id"))).collect::<Vec<_>>().join(",");
        assert_eq!((names("", ""), names("IOS", ""), names("", PENDING), names("IOS", PENDING), names("TV_OS", "")), ("1a,2".into(), "1b".into(), String::new(), "1b".into(), String::new()));
        assert_eq!(waiting(&screen("IOS", ""))[0]["name"], "Магазин 1 (iOS)");
        assert!(waiting(&screen("", "")).is_empty());
    }

    #[test]
    fn names_and_icons() {
        assert_eq!((state("SOMETHING_NEW").0, state("").0, platform("MAC_OS"), platform("")), ("Something New".into(), "No Version".into(), "macOS".into(), String::new()));
        assert_eq!(icon_url("https://is1.example/a/{w}x{h}{c}.{f}").as_deref(), Some("https://is1.example/a/128x128bb.png"));
        assert_eq!((icon_url(""), icon_url("https://a.example/{z}")), (None, None));
    }
}
