//! The TestFlight builds of an app: who can test them, export compliance and expiry.
use super::{api::{attribute, many, one, Apple}, apps::{icon_url, picture, platform}};
use crate::kit::{self, array, field, given, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

const FIELDS: &str = "processingState,iconAssetToken,uploadedDate,version,betaGroups,buildAudienceType,expirationDate,expired,buildBetaDetail";
pub const READY: &str = "READY_FOR_BETA_SUBMISSION";
const COMPLIANCE: &str = "MISSING_EXPORT_COMPLIANCE";

/// The newest versions of an app that have builds.
pub async fn versions(apple: &Apple, app: &str) -> Result<Vec<Value>, Fault> {
    let query = [("filter[app]", app), ("sort", "-version"), ("limit", "30"), ("fields[preReleaseVersions]", "version,platform")];
    let found = apple.get("/preReleaseVersions", &query).await?;
    Ok(found
        .data
        .iter()
        .map(|version| {
            let (system, number) = (attribute(version, "platform"), attribute(version, "version"));
            json!({"key": format!("{system}|{number}"), "platform": system, "version": number})
        })
        .collect())
}

pub async fn fetch(apple: &Apple, app: &str, version: &Value, group: &str) -> Result<Vec<Value>, Fault> {
    let mut query = vec![
        ("filter[app]", app), ("filter[preReleaseVersion.platform]", text(version, "platform")), ("filter[preReleaseVersion.version]", text(version, "version")),
        ("sort", "-uploadedDate"), ("limit", "25"), ("include", "buildBetaDetail,betaGroups"), ("fields[builds]", FIELDS),
        ("fields[buildBetaDetails]", "externalBuildState,internalBuildState"),
    ];
    if !group.is_empty() {
        query.push(("filter[betaGroups]", group));
    }
    let found = apple.get("/builds", &query).await?;
    Ok(found
        .data
        .iter()
        .map(|build| {
            let detail = found.of(build, "buildBetaDetail").first().copied().cloned().unwrap_or_default();
            let groups: Vec<Value> = found.of(build, "betaGroups").iter().map(|group| json!({"id": id(&group["id"]), "name": attribute(group, "name")})).collect();
            json!({
                "id": id(&build["id"]), "number": attribute(build, "version"), "processing": attribute(build, "processingState"),
                "uploaded": attribute(build, "uploadedDate"), "expires": attribute(build, "expirationDate"), "expired": build["attributes"]["expired"] == true,
                "icon": icon_url(text(&build["attributes"]["iconAssetToken"], "templateUrl")),
                "external": attribute(&detail, "externalBuildState"), "internal": attribute(&detail, "internalBuildState"), "groups": groups,
            })
        })
        .collect())
}

/// Why nobody can be given this build now, or nothing.
pub fn closed(build: &Value) -> Option<&'static str> {
    if build["expired"] == true || text(build, "external") == "EXPIRED" {
        return Some("it has expired");
    }
    match text(build, "processing") {
        "VALID" => {}
        "PROCESSING" => return Some("Apple still processes it"),
        _ => return Some("Apple could not process it"),
    }
    match text(build, "external") {
        "PROCESSING" => Some("Apple still processes it"),
        "PROCESSING_EXCEPTION" => Some("Apple could not process it"),
        COMPLIANCE => Some("its export compliance is not declared"),
        _ => None,
    }
}

fn state(name: &str) -> (String, &'static str) {
    let color = match name {
        "IN_BETA_TESTING" | "BETA_APPROVED" | "READY_FOR_BETA_TESTING" => "green",
        "IN_BETA_REVIEW" | "WAITING_FOR_BETA_REVIEW" | "PROCESSING" => "blue",
        COMPLIANCE | READY | "IN_EXPORT_COMPLIANCE_REVIEW" => "orange",
        "EXPIRED" | "PROCESSING_EXCEPTION" | "BETA_REJECTED" => "red",
        _ => "secondarytext",
    };
    (kit::title_case(name), color)
}

/// The version the user picked, otherwise the newest.
pub fn chosen(screen: &Value) -> Value {
    let versions = array(&screen["versions"]);
    versions.iter().find(|version| version["key"] == screen["version"]).or(versions.first()).cloned().unwrap_or_default()
}

pub async fn load(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    screen["versions"] = json!(versions(apple, &app).await?);
    let version = chosen(screen);
    if version.is_null() {
        screen["rows"] = json!([]);
        return Ok(());
    }
    let rows = fetch(apple, &app, &version, text(&screen["group"], "id")).await?;
    // How a build is used is an extra: without an answer the row just does not show it.
    let rows = kit::fan_out(rows, 6, |mut build| {
        let apple = apple.clone();
        async move {
            let path = format!("/builds/{}/metrics/betaBuildUsages", text(&build, "id"));
            if let Ok(usage) = apple.get(&path, &[]).await {
                build["usage"] = usage.data.first().map(|row| row["dataPoints"][0]["values"].clone()).unwrap_or_default();
            }
            build
        }
    })
    .await;
    screen["rows"] = json!(rows);
    Ok(())
}

fn days_left(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw).ok().map(|at| (at.timestamp() - chrono::Utc::now().timestamp()).div_euclid(86_400)).filter(|days| *days >= 0)
}

pub fn version_dropdown(view: &mut View, screen: &Value) -> Value {
    let options: Vec<(String, String)> = array(&screen["versions"]).iter().map(|version| (text(version, "key").to_owned(), version_name(version))).collect();
    view.dropdown("Version", text(&chosen(screen), "key"), "version", options.iter().map(|(value, title)| (value.as_str(), title.as_str())))
}

pub fn version_name(version: &Value) -> String {
    format!("{} {}", platform(text(version, "platform")), text(version, "version"))
}

pub fn title(build: &Value) -> String {
    let remark = match text(build, "processing") {
        "VALID" | "" => String::new(),
        other => format!(" ({})", kit::title_case(other)),
    };
    format!("Build {}{remark}", text(build, "number"))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let system = text(&chosen(screen), "platform").replace('_', "").to_lowercase();
    let page = format!("https://appstoreconnect.apple.com/apps/{}/testflight/{}", text(app, "id"), if system.is_empty() { "ios" } else { &system });
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |build| format!("{} {}", title(build), array(&build["groups"]).iter().map(|group| text(group, "name")).collect::<Vec<_>>().join(" ")));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|build| {
            let mut ids = vec![];
            if closed(build).is_none() {
                ids.push(view.action("Manage Beta Groups", "push", json!({"kind": "build-groups", "app": app, "build": build})));
                ids.push(view.action("Manage Individual Testers", "push", kit::listing("testers", json!({"app": app, "build": build}))));
            }
            if text(build, "external") == COMPLIANCE && build["expired"] != true {
                ids.push(view.action("Declare: No Special Encryption", "compliance", json!({"id": build["id"], "uses": false})));
                ids.push(view.action("Declare: Uses Non-Exempt Encryption", "compliance", json!({"id": build["id"], "uses": true})));
            }
            ids.push(view.action("Open in App Store Connect", "open", page.as_str()));
            ids.push(kit::copy(view, "Copy Build Number", text(build, "number"), "Copied the build number"));
            if build["expired"] != true {
                ids.push(kit::danger(view, "Expire Build", "expire", build.clone()));
            }
            ids.push(kit::refresh(view));
            let usage: Vec<String> = [("installCount", "installs"), ("sessionCount", "sessions"), ("crashCount", "crashes")]
                .iter()
                .filter_map(|(key, word)| Some(format!("{} {word}", build["usage"][*key].as_u64()?)))
                .collect();
            let (state, color) = if build["expired"] == true { ("Expired".to_owned(), "red") } else { state(text(build, "external")) };
            let expiry = days_left(text(build, "expires")).filter(|_| build["expired"] != true).map(|days| format!("{days} days left")).unwrap_or_default();
            let groups: Vec<&str> = array(&build["groups"]).iter().map(|group| text(group, "name")).collect();
            let accessories = vec![kit::note(usage.join(", ")), kit::note(expiry), tag(state, color)];
            Row { id: text(build, "id"), title: &title(build), subtitle: &groups.join(", "), icon: picture(build), accessories, actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        let ids = vec![kit::refresh(view), view.action("Open in App Store Connect", "open", page.as_str())];
        let place = if screen["group"].is_object() { "This group has no build of the chosen version." } else { "This app has no TestFlight build of the chosen version." };
        children.push(kit::nothing(screen, "No Builds", place, &ids));
    }
    let mut root = kit::searchable(screen, "Search builds and groups", hidden, children);
    if !array(&screen["versions"]).is_empty() {
        root["props"]["searchBarAccessory"] = version_dropdown(view, screen);
    }
    let place = if screen["group"].is_object() { text(&screen["group"], "name") } else { text(app, "name") };
    Page::new(format!("Builds: {place}"), root)
}

// --- what to test ------------------------------------------------------------------------------

/// The test notes of a build in every language it has: id, language and text.
pub async fn notes(apple: &Apple, build: &str) -> Result<Vec<Value>, Fault> {
    let found = apple.get(&format!("/builds/{build}/betaBuildLocalizations"), &[("fields[betaBuildLocalizations]", "locale,whatsNew"), ("limit", "40")]).await?;
    Ok(found.data.iter().map(|note| json!({"id": id(&note["id"]), "locale": attribute(note, "locale"), "text": attribute(note, "whatsNew")})).collect())
}

pub fn note_fields(screen: &Value) -> Vec<Value> {
    let notes = array(&screen["notes"]);
    notes
        .iter()
        .map(|note| {
            let title = if notes.len() == 1 { "What to Test".to_owned() } else { format!("What to Test ({})", text(note, "locale")) };
            field("TextArea", &format!("note-{}", text(note, "id")), &title, screen, note["text"].clone(), json!({"required": true}))
        })
        .collect()
}

/// Sends the notes that were changed. External testers need them.
pub async fn save_notes(apple: &Apple, payload: &Value, screen: &mut Value) -> Result<bool, Fault> {
    let mut changed = false;
    for index in 0..array(&screen["notes"]).len() {
        let note = screen["notes"][index].clone();
        let typed = given(payload, &format!("note-{}", text(&note, "id")));
        if typed == text(&note, "text").trim() {
            continue;
        }
        let body = json!({"data": {"type": "betaBuildLocalizations", "id": note["id"], "attributes": {"whatsNew": typed}}});
        apple.send(Method::PATCH, &format!("/betaBuildLocalizations/{}", text(&note, "id")), body).await?;
        screen["notes"][index]["text"] = json!(typed);
        changed = true;
    }
    Ok(changed)
}

pub async fn submit_for_review(apple: &Apple, build: &str) -> Result<Value, Fault> {
    let body = json!({"data": {"type": "betaAppReviewSubmissions", "relationships": {"build": one("builds", build)}}});
    apple.send(Method::POST, "/betaAppReviewSubmissions", body).await
}

// --- the groups of a build ------------------------------------------------------------------------

pub async fn load_groups(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    let found = apple.all("/betaGroups", &[("filter[app]", &app), ("limit", "200")]).await?;
    let groups: Vec<Value> = found
        .data
        .iter()
        // Groups that get every build cannot be changed for a single one.
        .filter(|group| group["attributes"]["hasAccessToAllBuilds"] != true)
        .map(|group| json!({"id": id(&group["id"]), "name": attribute(group, "name"), "internal": group["attributes"]["isInternalGroup"] == true}))
        .collect();
    screen["everybody"] = json!(found.data.len() - groups.len());
    screen["options"] = json!(groups);
    screen["notes"] = json!(notes(apple, text(&screen["build"], "id")).await?);
    screen["now"] = array(&screen["build"]["groups"]).iter().map(|group| group["id"].clone()).filter(|one| groups.iter().any(|group| group["id"] == *one)).collect();
    Ok(())
}

pub fn draw_groups(screen: &Value, view: &mut View) -> Page {
    let options: Vec<Value> = array(&screen["options"]).iter().map(|group| json!([group["id"], format!("{}{}", text(group, "name"), if group["internal"] == true { " (internal)" } else { "" })])).collect();
    let mut fields = vec![];
    if screen["everybody"].as_u64().is_some_and(|count| count > 0) {
        fields.push(kit::describe("Internal Groups", "Internal groups that receive all builds are not listed: they have this build already."));
    }
    fields.push(field("TagPicker", "groups", "Beta Groups", screen, screen["now"].clone(), json!({"options": options})));
    fields.extend(note_fields(screen));
    if text(&screen["build"], "external") == READY {
        fields.push(kit::describe("Beta Review", "When an external group is added, the build is sent to Apple for beta review."));
    }
    let ids = vec![view.submit("Save Groups", "save-build-groups", Value::Null)];
    Page::new(format!("Beta Groups of {}", title(&screen["build"])), kit::form(fields, ids))
}

/// Says what was done before something failed. Nothing done is a plain failure.
pub fn partly(done: &[String], fault: Fault) -> Result<After, Fault> {
    if done.is_empty() {
        return Err(fault);
    }
    Ok(After::Partly("Only a Part Was Done".into(), format!("{}. Then: {}", done.join(", "), fault.message)))
}

pub async fn save_groups(apple: &Apple, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (wanted, now) = (kit::chosen(payload, "groups"), kit::strings(&screen["now"]));
    let named = |id: &String| array(&screen["options"]).iter().find(|group| group["id"] == id.as_str()).cloned().unwrap_or_default();
    let added: Vec<Value> = wanted.iter().filter(|id| !now.contains(id)).map(named).collect();
    let removed: Vec<Value> = now.iter().filter(|id| !wanted.contains(id)).map(named).collect();
    let build = screen["build"].clone();
    let number = text(&build, "id").to_owned();
    if !removed.is_empty() {
        let names: Vec<&str> = removed.iter().map(|group| text(group, "name")).collect();
        if !kit::confirm(ctx, &format!("Take {} away?", title(&build)), &format!("These groups can no longer test it: {}.", names.join(", ")), "Take Away").await? {
            return Ok(After::Stay);
        }
    }
    kit::typed(screen, payload);
    let mut done = vec![];
    match save_notes(apple, payload, screen).await {
        Ok(true) => done.push("saved the test notes".to_owned()),
        Ok(false) => {}
        Err(fault) => return Err(fault),
    }
    let data = json!({"data": [{"type": "builds", "id": number}]});
    for (method, group) in added.iter().map(|group| (Method::POST, group)).chain(removed.iter().map(|group| (Method::DELETE, group))) {
        let adds = method == Method::POST;
        if let Err(fault) = apple.send(method, &format!("/betaGroups/{}/relationships/builds", text(group, "id")), data.clone()).await {
            return partly(&done, fault);
        }
        let mut now = kit::strings(&screen["now"]);
        now.retain(|id| *id != text(group, "id"));
        if adds {
            now.push(text(group, "id").to_owned());
        }
        screen["now"] = json!(now);
        done.push(format!("{} {}", if adds { "added" } else { "removed" }, text(group, "name")));
    }
    if text(&build, "external") == READY && added.iter().any(|group| group["internal"] != true) {
        if let Err(fault) = submit_for_review(apple, &number).await {
            return partly(&done, fault);
        }
        done.push("sent the build to beta review".into());
    }
    kit::done(if done.is_empty() { "Nothing to Change" } else { "Saved" }, done.join(", "))
}

// --- single changes of a build -----------------------------------------------------------------------

async fn change(apple: &Apple, build: &str, attributes: Value) -> Result<Value, Fault> {
    apple.send(Method::PATCH, &format!("/builds/{build}"), json!({"data": {"type": "builds", "id": build, "attributes": attributes}})).await
}

pub async fn compliance(apple: &Apple, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
    let uses = data["uses"] == true;
    let (title, message) = if uses {
        ("Declare non-exempt encryption?", "You state that this build uses encryption that is not exempt from export rules. Apple may ask for documents before it can be tested.")
    } else {
        ("Declare no special encryption?", "You state that this build uses no encryption, or only encryption that is exempt from export rules.")
    };
    if !kit::confirm(ctx, title, message, "Declare").await? {
        return Ok(After::Stay);
    }
    change(apple, text(data, "id"), json!({"usesNonExemptEncryption": uses})).await?;
    kit::changed("Saved the Declaration", "The state of the build follows in a moment")
}

pub async fn expire(apple: &Apple, ctx: &ExtensionContext, build: &Value) -> Result<After, Fault> {
    let name = title(build);
    if !kit::confirm(ctx, &format!("Expire {name}?"), "Testers can no longer install or open it. An expired build cannot be brought back.", "Expire Build").await? {
        return Ok(After::Stay);
    }
    change(apple, text(build, "id"), json!({"expired": true})).await?;
    kit::changed(&format!("Expired {name}"), "")
}

// --- the builds of a group ---------------------------------------------------------------------------

pub async fn load_of_group(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    if screen["versions"].is_null() {
        screen["versions"] = json!(versions(apple, &app).await?);
    }
    let version = chosen(screen);
    let rows = if version.is_null() { vec![] } else { fetch(apple, &app, &version, "").await? };
    let group = &screen["group"]["id"];
    screen["now"] = rows.iter().filter(|build| array(&build["groups"]).iter().any(|one| one["id"] == *group)).map(|build| build["id"].clone()).collect();
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw_of_group(screen: &Value, view: &mut View) -> Page {
    let name = text(&screen["group"], "name");
    let versions: Vec<Value> = array(&screen["versions"]).iter().map(|version| json!([version["key"], version_name(version)])).collect();
    if versions.is_empty() {
        let ids = vec![kit::refresh(view)];
        return Page::new(name, kit::detail("# No Builds\n\nThis app has no TestFlight build yet.", &[], ids));
    }
    let key = chosen(screen)["key"].clone();
    let pick = view.callback("group-version", Value::Null);
    let options: Vec<Value> = array(&screen["rows"]).iter().map(|build| json!([build["id"], title(build)])).collect();
    let mut fields = vec![
        field("Dropdown", "version", "Version", screen, key.clone(), json!({"value": key, "actionId": pick, "options": versions})),
        field("TagPicker", &kit::slot(screen, "builds"), "Builds", screen, screen["now"].clone(), json!({"options": options, "info": "The newest 25 builds of the version."})),
    ];
    if screen["group"]["internal"] != true {
        fields.push(kit::describe("Beta Review", "A build that external testers have not had before is sent to Apple for beta review."));
    }
    let ids = vec![view.submit("Save Builds", "save-group-builds", Value::Null)];
    Page::new(format!("Builds for {name}"), kit::form(fields, ids))
}

pub async fn save_of_group(apple: &Apple, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let slot = kit::slot(screen, "builds");
    let (wanted, now, rows) = (kit::chosen(payload, &slot), kit::strings(&screen["now"]), array(&screen["rows"]).to_vec());
    let group = screen["group"].clone();
    let added: Vec<&Value> = rows.iter().filter(|build| wanted.iter().any(|id| build["id"] == id.as_str()) && !now.iter().any(|id| build["id"] == id.as_str())).collect();
    let removed: Vec<&Value> = rows.iter().filter(|build| now.iter().any(|id| build["id"] == id.as_str()) && !wanted.iter().any(|id| build["id"] == id.as_str())).collect();
    if let Some((build, why)) = added.iter().find_map(|build| Some((build, closed(build)?))) {
        return Err(kit::invalid(screen, payload, &[(slot.as_str(), format!("{} cannot be added: {why}", title(build)))]));
    }
    if !removed.is_empty() {
        let names: Vec<String> = removed.iter().map(|build| title(build)).collect();
        if !kit::confirm(ctx, &format!("Take builds away from {}?", text(&group, "name")), &format!("The group can no longer test: {}.", names.join(", ")), "Take Away").await? {
            return Ok(After::Stay);
        }
    }
    let path = format!("/betaGroups/{}/relationships/builds", text(&group, "id"));
    let mut done = vec![];
    for (method, builds, word) in [(Method::POST, &added, "added"), (Method::DELETE, &removed, "removed")] {
        if builds.is_empty() {
            continue;
        }
        let ids: Vec<String> = builds.iter().map(|build| text(build, "id").to_owned()).collect();
        if let Err(fault) = apple.send(method, &path, many("builds", &ids)).await {
            return partly(&done, fault);
        }
        done.push(format!("{word} {}", kit::plural(ids.len(), "build")));
    }
    if group["internal"] != true {
        for build in added.iter().filter(|build| text(build, "external") == READY) {
            if let Err(fault) = submit_for_review(apple, text(build, "id")).await {
                return partly(&done, fault);
            }
            done.push(format!("sent {} to beta review", title(build)));
        }
    }
    kit::done(if done.is_empty() { "Nothing to Change" } else { "Saved" }, done.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_is_given_only_when_it_can_be_tested() {
        let build = |processing: &str, external: &str, expired: bool| json!({"processing": processing, "external": external, "expired": expired, "number": "7"});
        assert_eq!(closed(&build("VALID", READY, false)), None);
        for (processing, external, expired) in [("VALID", READY, true), ("VALID", "EXPIRED", false), ("PROCESSING", "", false), ("FAILED", "", false), ("INVALID", "", false), ("VALID", COMPLIANCE, false), ("VALID", "PROCESSING_EXCEPTION", false)] {
            assert!(closed(&build(processing, external, expired)).is_some(), "{processing} {external} {expired}");
        }
        assert_eq!((title(&build("VALID", "", false)), title(&build("PROCESSING", "", false))), ("Build 7".into(), "Build 7 (Processing)".into()));
        assert_eq!((days_left("bad"), days_left("2020-01-01T00:00:00Z")), (None, None));
        assert!(days_left("2199-01-01T00:00:00Z").is_some_and(|days| days > 1000));
    }

    #[test]
    fn the_newest_version_is_shown_first() {
        let versions = json!([{"key": "IOS|2", "platform": "IOS", "version": "2"}, {"key": "TV_OS|1", "platform": "TV_OS", "version": "1"}]);
        assert_eq!(version_name(&chosen(&json!({"versions": versions}))), "iOS 2");
        assert_eq!(version_name(&chosen(&json!({"versions": versions, "version": "TV_OS|1"}))), "tvOS 1");
        assert!(chosen(&json!({})).is_null());
        assert!(partly(&[], Fault::titled("a", "b")).is_err() && partly(&["x".into()], Fault::titled("a", "b")).is_ok());
    }
}
