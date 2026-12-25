//! Beta groups and the testers of a group or of a single build.
use super::{api::{attribute, many, one, Apple}, builds::{self, READY}};
use crate::kit::{self, array, field, given, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const FILE_LIMIT: u64 = 1024 * 1024;
/// The most people one form invites.
const MOST: usize = 500;

// --- groups ----------------------------------------------------------------------------------

pub async fn load_groups(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    let found = apple.all("/betaGroups", &[("filter[app]", &app), ("limit", "200")]).await?;
    let mut rows: Vec<Value> = found
        .data
        .iter()
        .map(|group| {
            let about = &group["attributes"];
            json!({
                "id": id(&group["id"]), "name": text(about, "name"), "internal": about["isInternalGroup"] == true, "every": about["hasAccessToAllBuilds"] == true,
                "link": if about["publicLinkEnabled"] == true { text(about, "publicLink") } else { "" }, "created": text(about, "createdDate"),
            })
        })
        .collect();
    rows.sort_by_key(|group| (group["internal"] != true, text(group, "name").to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw_groups(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |group| text(group, "name").to_owned());
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|group| {
            let mut ids = vec![view.action("Show Testers", "push", kit::listing("testers", json!({"app": app, "group": group})))];
            ids.push(view.action("Show Builds", "push", kit::listing("builds", json!({"app": app, "group": group}))));
            if group["every"] != true {
                ids.push(view.action("Manage Builds", "push", json!({"kind": "group-builds", "app": app, "group": group})));
            }
            ids.push(view.action("Add Testers", "push", json!({"kind": "add-testers", "app": app, "group": group})));
            ids.push(view.action("New Beta Group", "push", json!({"kind": "new-group", "app": app})));
            if !text(group, "link").is_empty() {
                ids.push(kit::copy(view, "Copy Public Link", text(group, "link"), "Copied the public link"));
            }
            ids.push(kit::danger(view, "Delete Beta Group", "delete-group", group.clone()));
            ids.push(kit::refresh(view));
            let accessories = vec![tag(if group["every"] == true { "All Builds" } else { "" }, "blue"), tag(if text(group, "link").is_empty() { "" } else { "Public Link" }, "orange"), kit::note(kit::moment(text(group, "created"), kit::DAY))];
            let row = Row { id: text(group, "id"), title: text(group, "name"), subtitle: "", icon: kit::icon("people", "blue"), accessories, actions: ids };
            ((if group["internal"] == true { "Internal Groups" } else { "External Groups" }).to_owned(), row.build())
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("New Beta Group", "push", json!({"kind": "new-group", "app": app})), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Beta Groups", "This app has no beta group yet.", &ids));
    }
    Page::new(format!("Beta Groups: {}", text(app, "name")), kit::searchable(screen, "Search beta groups", hidden, children))
}

pub fn draw_new_group(screen: &Value, view: &mut View) -> Page {
    let internal = screen["external"] != true;
    let kind = if internal { "internal" } else { "external" };
    let pick = view.callback("group-kind", Value::Null);
    let mut fields = vec![
        field("TextField", "name", "Name", screen, json!(""), json!({"required": true})),
        field("Dropdown", "kind", "Kind of Group", screen, json!(kind), json!({"value": kind, "actionId": pick, "options": [["internal", "Internal: people of your team"], ["external", "External: anybody"]]})),
    ];
    if internal {
        fields.push(field("Checkbox", "every", "Builds", screen, json!(true), json!({"label": "Give the group every build", "info": "This cannot be changed later."})));
    }
    let ids = vec![view.submit("Create Group", "save-group", Value::Null)];
    Page::new("New Beta Group", kit::form(fields, ids))
}

pub async fn save_group(apple: &Apple, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let name = ui::clean_line(given(payload, "name"), 400);
    if name.is_empty() {
        return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
    }
    kit::typed(screen, payload);
    let internal = given(payload, "kind") != "external";
    let mut attributes = json!({"name": name, "isInternalGroup": internal});
    if internal {
        attributes["hasAccessToAllBuilds"] = json!(kit::ticked(payload, "every"));
    }
    let body = json!({"data": {"type": "betaGroups", "attributes": attributes, "relationships": {"app": one("apps", text(&screen["app"], "id"))}}});
    apple.send(Method::POST, "/betaGroups", body).await?;
    kit::done("Created the Group", name)
}

pub async fn delete_group(apple: &Apple, ctx: &ExtensionContext, group: &Value) -> Result<After, Fault> {
    let name = text(group, "name");
    if !kit::confirm(ctx, &format!("Delete the beta group {name}?"), "Its testers lose access to the builds they have through this group. This cannot be undone.", "Delete Group").await? {
        return Ok(After::Stay);
    }
    apple.delete(&format!("/betaGroups/{}", text(group, "id"))).await?;
    kit::changed("Deleted the Group", name)
}

// --- testers ------------------------------------------------------------------------------------

fn tester(row: &Value) -> Value {
    let link = attribute(row, "inviteType") == "PUBLIC_LINK";
    let name = format!("{} {}", attribute(row, "firstName"), attribute(row, "lastName"));
    let name = match name.trim() {
        "" if link => "Anonymous",
        "" => attribute(row, "email"),
        name => name,
    };
    json!({"id": id(&row["id"]), "name": name, "email": attribute(row, "email"), "link": link, "state": attribute(row, "state")})
}

fn target(screen: &Value) -> (&'static str, &str) {
    if screen["group"].is_object() { ("betaGroups", text(&screen["group"], "id")) } else { ("builds", text(&screen["build"], "id")) }
}

pub async fn load_testers(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let (kind, number) = target(screen);
    let number = number.to_owned();
    let (found, usage) = if kind == "builds" {
        (apple.all(&format!("/builds/{number}/individualTesters"), &[("limit", "200")]).await?, HashMap::new())
    } else {
        let found = apple.all("/betaTesters", &[("filter[betaGroups]", &number), ("limit", "200")]).await?;
        // How often people test is an extra: without an answer the rows just do not show it.
        let usage = apple.all(&format!("/betaGroups/{number}/metrics/betaTesterUsages"), &[("groupBy", "betaTesters"), ("limit", "200")]).await.unwrap_or_default();
        let usage = usage.data.iter().map(|row| (id(&row["dimensions"]["betaTesters"]["data"]["id"]), row["dataPoints"][0]["values"].clone())).collect();
        (found, usage)
    };
    let mut rows: Vec<Value> = found.data.iter().map(tester).collect();
    for row in &mut rows {
        row["usage"] = usage.get(text(row, "id")).cloned().unwrap_or_default();
    }
    rows.sort_by_key(|row| (row["link"] == true, text(row, "name").to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw_testers(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let add = json!({"kind": "add-testers", "app": app, "group": screen["group"], "build": screen["build"]});
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "name"), text(row, "email")));
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|row| {
            let email = text(row, "email");
            let mut ids = vec![view.action("Add Testers", "push", add.clone())];
            if !email.is_empty() {
                ids.push(kit::copy(view, "Copy Email", email, "Copied the email address"));
            }
            ids.push(kit::danger(view, "Remove Tester", "remove-tester", row.clone()));
            ids.push(kit::refresh(view));
            let (state, color) = match text(row, "state") {
                "INSTALLED" => ("Installed", "green"),
                "ACCEPTED" => ("Accepted", "blue"),
                "INVITED" => ("Invited", "orange"),
                "DECLINED" | "REVOKED" => ("Declined", "red"),
                "NOT_INVITED" => ("No Builds Available", "secondarytext"),
                _ => ("", "secondarytext"),
            };
            let usage: Vec<String> = [("sessionCount", "sessions"), ("crashCount", "crashes"), ("feedbackCount", "reports")]
                .iter()
                .filter_map(|(key, word)| Some(format!("{} {word}", row["usage"][*key].as_u64().filter(|count| *count > 0)?)))
                .collect();
            let subtitle = if email == text(row, "name") { "" } else { email };
            let built = Row { id: text(row, "id"), title: text(row, "name"), subtitle, icon: kit::icon("person", "blue"), accessories: vec![kit::note(usage.join(", ")), tag(state, color)], actions: ids }.build();
            ((if row["link"] == true { "Through the Public Link" } else { "Invited by Email" }).to_owned(), built)
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Add Testers", "push", add), kit::refresh(view)];
        let message = if screen["group"].is_object() { "This group has no testers yet." } else { "Nobody was invited to this build individually. Testers of its groups are not listed here." };
        children.push(kit::nothing(screen, "No Testers", message, &ids));
    }
    let place = if screen["group"].is_object() { text(&screen["group"], "name").to_owned() } else { builds::title(&screen["build"]) };
    Page::new(format!("Testers: {place}"), kit::searchable(screen, "Search testers", hidden, children))
}

pub async fn remove_tester(apple: &Apple, ctx: &ExtensionContext, row: &Value, screen: &Value) -> Result<After, Fault> {
    let (kind, number) = target(screen);
    let name = text(row, "name");
    let place = if kind == "builds" { builds::title(&screen["build"]) } else { format!("the group {}", text(&screen["group"], "name")) };
    if !kit::confirm(ctx, &format!("Remove {name}?"), &format!("{name} can no longer test through {place}."), "Remove Tester").await? {
        return Ok(After::Stay);
    }
    apple.send(Method::DELETE, &format!("/betaTesters/{}/relationships/{kind}", text(row, "id")), many(kind, &[number.to_owned()])).await?;
    kit::changed("Removed the Tester", name)
}

// --- more testers ------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Person {
    first: String,
    last: String,
    email: String,
}

pub fn valid_email(raw: &str) -> bool {
    let Some((name, host)) = raw.split_once('@') else { return false };
    !name.is_empty() && host.contains('.') && !host.contains('@') && !host.starts_with('.') && !host.ends_with('.') && raw.len() <= 254 && !raw.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, ',' | ';' | '<' | '>' | '"'))
}

/// People from CSV text: one per line, in any order of first name, last name and email address.
/// The first line may hold headings.
fn people(raw: &str) -> Result<Vec<Person>, String> {
    let mut found: Vec<Person> = vec![];
    for (index, line) in raw.trim_start_matches('\u{feff}').lines().enumerate() {
        let parts: Vec<String> = line.split([',', ';', '\t']).map(|part| ui::clean_line(part.trim().trim_matches('"'), 200)).filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        // Everything may also stand in one line: name, name, address, name, name, address.
        for group in parts.chunks(if parts.len() > 3 { 3 } else { parts.len() }) {
            let Some(email) = group.iter().find(|part| valid_email(part)) else {
                if index == 0 && !line.contains('@') {
                    break;
                }
                return Err(format!("Line {}: there is no valid email address in “{}”", index + 1, ui::clean_line(&group.join(", "), 80)));
            };
            let mut names = group.iter().filter(|part| *part != email).cloned();
            let person = Person { first: names.next().unwrap_or_default(), last: names.next().unwrap_or_default(), email: email.clone() };
            if !found.iter().any(|known| known.email.eq_ignore_ascii_case(&person.email)) {
                found.push(person);
            }
        }
        if found.len() > MOST {
            return Err(format!("Add at most {MOST} people at once"));
        }
    }
    Ok(found)
}

pub async fn load_add(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let app = text(&screen["app"], "id").to_owned();
    let (kind, number) = target(screen);
    let number = number.to_owned();
    let options: Vec<Value> = if kind == "builds" {
        let (path, of_app) = (format!("/builds/{number}/individualTesters"), [("filter[apps]", app.as_str()), ("limit", "200")]);
        let (present, known) = tokio::join!(apple.all(&path, &[("limit", "200")]), apple.all("/betaTesters", &of_app));
        let present: HashSet<String> = present?.data.iter().map(|row| id(&row["id"])).collect();
        known?.data.iter().map(tester).filter(|row| !present.contains(text(row, "id")) && !text(row, "email").is_empty()).collect()
    } else {
        let users = [("filter[roles]", "ACCOUNT_HOLDER,ADMIN,APP_MANAGER,DEVELOPER,MARKETING"), ("filter[visibleApps]", app.as_str()), ("limit", "200")];
        let of_group = [("filter[betaGroups]", number.as_str()), ("limit", "200")];
        let (present, users) = tokio::join!(apple.all("/betaTesters", &of_group), apple.all("/users", &users));
        let present: HashSet<String> = present?.data.iter().map(|row| attribute(row, "email").to_lowercase()).collect();
        // A key that may not see the team can still invite by address.
        let users = users.unwrap_or_default();
        users.data.iter().map(|user| json!({"id": id(&user["id"]), "name": format!("{} {}", attribute(user, "firstName"), attribute(user, "lastName")).trim(), "first": attribute(user, "firstName"), "last": attribute(user, "lastName"), "email": attribute(user, "username")})).filter(|user| valid_email(text(user, "email")) && !present.contains(&text(user, "email").to_lowercase())).collect()
    };
    let review = kind == "builds" && text(&screen["build"], "external") == READY;
    screen["notes"] = if review { json!(builds::notes(apple, &number).await?) } else { json!([]) };
    screen["options"] = json!(options);
    Ok(())
}

pub fn draw_add(screen: &Value, view: &mut View) -> Page {
    let options: Vec<Value> = array(&screen["options"]).iter().map(|row| json!([row["id"], if text(row, "name") == text(row, "email") { text(row, "email").to_owned() } else { format!("{} ({})", text(row, "name"), text(row, "email")) }])).collect();
    let group = screen["group"].is_object();
    let mut fields = vec![];
    if !options.is_empty() {
        fields.push(field("TagPicker", &kit::slot(screen, "known"), if group { "People of Your Team" } else { "Testers of This App" }, screen, json!([]), json!({"options": options})));
    }
    if group && screen["group"]["internal"] == true {
        fields.push(kit::describe("Internal Group", "Only people of your App Store Connect team can join it."));
    }
    fields.push(field("TextArea", &kit::slot(screen, "people"), "New Testers", screen, json!(""), json!({"placeholder": "Anna, Petrova, anna@example.com", "info": "One person per line: first name, last name, email address."})));
    fields.push(field("FilePicker", &kit::slot(screen, "file"), "CSV File", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "info": "The same three columns in a file."})));
    fields.extend(builds::note_fields(screen));
    if !array(&screen["notes"]).is_empty() {
        fields.push(kit::describe("Beta Review", "After testers were added, the build is sent to Apple for beta review."));
    }
    let ids = vec![view.submit("Add Testers", "save-testers", Value::Null)];
    Page::new("Add Testers", kit::form(fields, ids))
}

async fn read_file(path: &str) -> Result<String, String> {
    let about = tokio::fs::metadata(path).await.map_err(|_| "This file cannot be read")?;
    if !about.is_file() || about.len() > FILE_LIMIT {
        return Err("Choose a CSV file of at most 1 MB".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| "This file cannot be read")?;
    String::from_utf8(bytes).map_err(|_| "This file is not text in UTF-8".into())
}

pub async fn save_add(apple: &Apple, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let (known, typed, file) = (kit::slot(screen, "known"), kit::slot(screen, "people"), kit::slot(screen, "file"));
    let mut new = people(given(payload, &typed)).map_err(|error| kit::invalid(screen, payload, &[(typed.as_str(), error)]))?;
    if let Some(path) = kit::chosen(payload, &file).first() {
        let more = match read_file(path).await {
            Ok(text) => people(&text),
            Err(error) => Err(error),
        };
        new.extend(more.map_err(|error| kit::invalid(screen, payload, &[(file.as_str(), error)]))?);
    }
    let picked = kit::chosen(payload, &known);
    let picked: Vec<Value> = array(&screen["options"]).iter().filter(|row| picked.iter().any(|id| row["id"] == id.as_str())).cloned().collect();
    let (kind, number) = target(screen);
    let number = number.to_owned();
    // Team members are invited by address like everybody else; testers of the app are just added.
    if kind == "betaGroups" {
        new.extend(picked.iter().map(|user| Person { first: text(user, "first").into(), last: text(user, "last").into(), email: text(user, "email").into() }));
    }
    let mut seen = HashSet::new();
    new.retain(|person| seen.insert(person.email.to_lowercase()));
    if new.is_empty() && picked.is_empty() {
        return Err(kit::invalid(screen, payload, &[(typed.as_str(), "Choose or enter at least one person".into())]));
    }
    kit::typed(screen, payload);
    let mut done = vec![];
    builds::save_notes(apple, payload, screen).await?;
    if kind == "builds" && !picked.is_empty() {
        let ids: Vec<String> = picked.iter().map(|row| text(row, "id").to_owned()).collect();
        apple.send(Method::POST, &format!("/builds/{number}/relationships/individualTesters"), many("betaTesters", &ids)).await?;
        done.push(format!("added {}", kit::plural(ids.len(), "known tester")));
    }
    let results = kit::fan_out(new, 4, |person| {
        let (apple, number) = (apple.clone(), number.clone());
        async move {
            let mut attributes = json!({"email": person.email});
            for (key, value) in [("firstName", &person.first), ("lastName", &person.last)] {
                if !value.is_empty() {
                    attributes[key] = json!(value);
                }
            }
            let body = json!({"data": {"type": "betaTesters", "attributes": attributes, "relationships": {kind: many(kind, &[number])}}});
            apple.send(Method::POST, "/betaTesters", body).await.map(drop).map_err(|fault| (person, fault))
        }
    })
    .await;
    let invited = results.iter().filter(|result| result.is_ok()).count();
    if invited > 0 {
        done.push(format!("invited {}", kit::counted(invited, "person", "people")));
    }
    let failed: Vec<(Person, Fault)> = results.into_iter().filter_map(Result::err).collect();
    let mut problem = None;
    if !array(&screen["notes"]).is_empty() && !done.is_empty() {
        match builds::submit_for_review(apple, &number).await {
            Ok(_) => done.push("sent the build to beta review".into()),
            Err(fault) => problem = Some(fault),
        }
    }
    if let Some((person, fault)) = failed.first() {
        let left: Vec<String> = failed.iter().map(|(person, _)| [&person.first, &person.last, &person.email].into_iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(", ")).collect();
        problem = Some(Fault::titled("Testers Not Added", format!("{} failed. {}: {}", kit::counted(failed.len(), "address", "addresses"), person.email, fault.message)));
        // Only the others are left in the form.
        kit::next_round(screen);
        screen["values"] = json!({kit::slot(screen, "people"): left.join("\n")});
    }
    match problem {
        Some(fault) => builds::partly(&done, fault),
        None => kit::done("Added the Testers", done.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_read_from_csv() {
        let person = |first: &str, last: &str, email: &str| Person { first: first.into(), last: last.into(), email: email.into() };
        let found = people("\u{feff}First,Last,Email\r\nАнна, Петрова ,anna@a.example\n\n\"Bob\";;BOB@a.example\nbob@a.example\nc@a.example\tCy\tX").unwrap();
        assert_eq!(found, [person("Анна", "Петрова", "anna@a.example"), person("Bob", "", "BOB@a.example"), person("Cy", "X", "c@a.example")]);
        assert_eq!(people("A,B,a@a.example,C,D,c@a.example").unwrap().len(), 2);
        assert_eq!(people(" \n").unwrap(), []);
        assert!(people("A,B,a@a.example\nC,D,nobody").unwrap_err().starts_with("Line 2"));
        assert!(people("a@b").unwrap_err().starts_with("Line 1"));
        let many: String = (0..600).map(|n| format!("p{n}@a.example\n")).collect();
        assert!(people(&many).is_err());
    }

    #[test]
    fn testers_have_a_name() {
        let named = |attributes: Value| text(&tester(&json!({"id": "1", "attributes": attributes})), "name").to_owned();
        assert_eq!(named(json!({"firstName": "Анна", "lastName": null, "email": "a@a.example"})), "Анна");
        assert_eq!(named(json!({"inviteType": "PUBLIC_LINK"})), "Anonymous");
        assert_eq!(named(json!({"email": "a@a.example"})), "a@a.example");
        assert!(valid_email("я@почта.рф") && !valid_email("a@b@c.de") && !valid_email("a b@c.de") && !valid_email("@c.de"));
    }
}
