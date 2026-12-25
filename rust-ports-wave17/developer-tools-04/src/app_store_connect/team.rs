//! The people of the App Store Connect team and the invitations that are still open.
use super::{api::{attribute, many, Apple}, testers::valid_email};
use crate::kit::{self, array, field, given, id, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const ROLES: [(&str, &str); 7] = [
    ("ADMIN", "Admin"), ("APP_MANAGER", "App Manager"), ("DEVELOPER", "Developer"), ("MARKETING", "Marketing"), ("SALES", "Sales"),
    ("CUSTOMER_SUPPORT", "Customer Support"), ("FINANCE", "Finance"),
];
const CREATE_APPS: &str = "CREATE_APPS";
const OWNER: &str = "ACCOUNT_HOLDER";

fn person(row: &Value, invited: bool) -> Value {
    let about = &row["attributes"];
    json!({
        "id": id(&row["id"]), "invited": invited, "first": text(about, "firstName"), "last": text(about, "lastName"),
        "email": if invited { text(about, "email") } else { text(about, "username") }, "roles": about["roles"],
        "all_apps": about["allAppsVisible"], "provisioning": about["provisioningAllowed"], "expires": attribute(row, "expirationDate"),
    })
}

fn name(row: &Value) -> String {
    let name = format!("{} {}", text(row, "first"), text(row, "last"));
    match name.trim() {
        "" => text(row, "email").to_owned(),
        name => name.to_owned(),
    }
}

fn role(name: &str) -> String {
    ROLES.iter().find(|(value, _)| *value == name).map_or_else(|| kit::title_case(name), |(_, title)| (*title).to_owned())
}

pub async fn load(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let limit = [("limit", "200")];
    let (users, invited) = tokio::join!(apple.all("/users", &limit), apple.all("/userInvitations", &limit));
    let mut rows: Vec<Value> = invited?.data.iter().map(|row| person(row, true)).collect();
    rows.extend(users?.data.iter().map(|row| person(row, false)));
    rows.sort_by_key(|row| (row["invited"] != true, name(row).to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{} {} {}", name(row), text(row, "email"), kit::strings(&row["roles"]).iter().map(|one| role(one)).collect::<Vec<_>>().join(" ")));
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|row| {
            let invited = row["invited"] == true;
            let roles = kit::strings(&row["roles"]);
            let mut ids = vec![];
            if !invited {
                ids.push(view.action("Edit Team Member", "push", json!({"kind": "member", "person": row})));
            }
            ids.push(kit::copy(view, "Copy Email", text(row, "email"), "Copied the email address"));
            ids.push(view.action("Invite Team Member", "push", json!({"kind": "invite"})));
            ids.push(view.action("Open Users and Access", "open", "https://appstoreconnect.apple.com/access/users"));
            if invited {
                ids.push(kit::danger(view, "Revoke Invitation", "remove-member", row.clone()));
            } else if !roles.iter().any(|one| one == OWNER) {
                ids.push(kit::danger(view, "Remove Team Member", "remove-member", row.clone()));
            }
            ids.push(kit::refresh(view));
            let label = name(row);
            let titles: Vec<String> = roles.iter().map(|one| role(one)).collect();
            let until = if invited { kit::moment(text(row, "expires"), kit::DAY) } else { String::new() };
            let accessories = vec![kit::note(if until.is_empty() { until } else { format!("until {until}") }), tag(titles.join(", "), "blue")];
            let subtitle = if label == text(row, "email") { "" } else { text(row, "email") };
            let built = Row { id: text(row, "id"), title: &label, subtitle, icon: kit::icon(if invited { "envelope" } else { "person" }, if invited { "orange" } else { "blue" }), accessories, actions: ids }.build();
            ((if invited { "Invited" } else { "Team Members" }).to_owned(), built)
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Invite Team Member", "push", json!({"kind": "invite"})), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Team Members", "The API key in use sees nobody.", &ids));
    }
    Page::new("Team Members", kit::searchable(screen, "Search by name, email or role", hidden, children))
}

pub async fn load_form(apple: &Apple, screen: &mut Value) -> Result<(), Fault> {
    let apps = apple.all("/apps", &[("limit", "200"), ("fields[apps]", "name")]).await?;
    let mut apps: Vec<Value> = apps.data.iter().map(|app| json!([id(&app["id"]), attribute(app, "name")])).collect();
    apps.sort_by_key(|app| app[1].as_str().unwrap_or_default().to_lowercase());
    screen["apps"] = json!(apps);
    if screen["kind"] == "member" {
        let path = format!("/users/{}", text(&screen["person"], "id"));
        let user = apple.get(&path, &[("include", "visibleApps"), ("limit[visibleApps]", "50")]).await?;
        let Some(row) = user.data.first() else {
            return Err(Fault::titled("Not Found", "This person is not in the team any more."));
        };
        screen["person"] = person(row, false);
        // At most 50 apps come along with the person; the rest is asked for separately.
        let visible = apple.all(&format!("{path}/visibleApps"), &[("limit", "200")]).await.unwrap_or_default();
        let visible = if visible.data.is_empty() { user.of(row, "visibleApps").into_iter().cloned().collect() } else { visible.data };
        screen["visible"] = visible.iter().map(|app| id(&app["id"])).collect();
    }
    Ok(())
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let edits = screen["kind"] == "member";
    let person = &screen["person"];
    let saved = kit::strings(&person["roles"]);
    let owner = saved.iter().any(|one| one == OWNER);
    let mut fields = vec![];
    if edits {
        fields.push(kit::describe("Team Member", &format!("{}\n{}", name(person), text(person, "email"))));
    } else {
        fields.push(field("TextField", "first", "First Name", screen, json!(""), json!({"required": true})));
        fields.push(field("TextField", "last", "Last Name", screen, json!(""), json!({"required": true})));
        fields.push(field("TextField", "email", "Email", screen, json!(""), json!({"required": true})));
    }
    if owner {
        fields.push(kit::describe("Role", "The account holder keeps every role."));
    } else {
        let roles: Vec<&String> = saved.iter().filter(|one| ROLES.iter().any(|(value, _)| value == one)).collect();
        let options: Vec<Value> = ROLES.iter().map(|(value, title)| json!([value, title])).collect();
        fields.push(field("TagPicker", "roles", "Roles", screen, json!(roles), json!({"options": options})));
        fields.push(field("Checkbox", "create", "Apps", screen, json!(saved.iter().any(|one| one == CREATE_APPS)), json!({"label": "May create apps", "info": "For the roles App Manager, Developer and Marketing."})));
    }
    let all = screen["all_apps"].as_bool().unwrap_or(!edits || person["all_apps"] == true);
    let pick = view.callback("all-apps", Value::Null);
    fields.push(field("Checkbox", "all_apps", "Access", screen, json!(all), json!({"value": all, "actionId": pick, "label": "Sees all apps"})));
    if !all {
        fields.push(field("TagPicker", "apps", "Visible Apps", screen, if edits { screen["visible"].clone() } else { json!([]) }, json!({"options": screen["apps"]})));
    }
    fields.push(field("Checkbox", "provisioning", "Certificates", screen, json!(person["provisioning"] == true), json!({"label": "May use certificates, identifiers and profiles"})));
    let ids = vec![view.submit(if edits { "Save Changes" } else { "Send Invitation" }, "save-member", Value::Null)];
    Page::new(if edits { "Edit Team Member" } else { "Invite Team Member" }, kit::form(fields, ids))
}

/// The roles to send. Roles this form does not know are kept.
fn roles(saved: &[String], chosen: Vec<String>, create: bool) -> Vec<String> {
    let mut roles = chosen;
    roles.extend(saved.iter().filter(|one| *one != CREATE_APPS && !ROLES.iter().any(|(value, _)| value == one)).cloned());
    if create {
        roles.push(CREATE_APPS.into());
    }
    roles
}

pub async fn save(apple: &Apple, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let edits = screen["kind"] == "member";
    let saved = kit::strings(&screen["person"]["roles"]);
    let owner = saved.iter().any(|one| one == OWNER);
    let chosen = kit::chosen(payload, "roles");
    let all = kit::ticked(payload, "all_apps");
    let apps = kit::chosen(payload, "apps");
    let (first, last, email) = (ui::clean_line(given(payload, "first"), 200), ui::clean_line(given(payload, "last"), 200), given(payload, "email").to_owned());
    let mut errors = vec![];
    if !edits {
        for (id, value) in [("first", &first), ("last", &last)] {
            if value.is_empty() {
                errors.push((id, "Enter the name".to_owned()));
            }
        }
        if !valid_email(&email) {
            errors.push(("email", "Enter an email address".into()));
        }
    }
    if !owner && chosen.is_empty() {
        errors.push(("roles", "Choose at least one role".into()));
    }
    let create = kit::ticked(payload, "create");
    if !owner && create && !chosen.iter().any(|one| matches!(one.as_str(), "ADMIN" | "APP_MANAGER" | "DEVELOPER" | "MARKETING")) {
        errors.push(("create", "None of the chosen roles can create apps".into()));
    }
    if !all && apps.is_empty() {
        errors.push(("apps", "Choose at least one app, or let the person see all apps".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let mut attributes = json!({"allAppsVisible": all, "provisioningAllowed": kit::ticked(payload, "provisioning")});
    if !owner {
        attributes["roles"] = json!(roles(&saved, chosen, create));
    }
    let mut data = json!({"type": if edits { "users" } else { "userInvitations" }});
    if !all {
        data["relationships"] = json!({"visibleApps": many("apps", &apps)});
    }
    if edits {
        let number = text(&screen["person"], "id");
        (data["id"], data["attributes"]) = (json!(number), attributes);
        apple.send(Method::PATCH, &format!("/users/{number}"), json!({"data": data})).await?;
        return kit::done("Saved the Team Member", name(&screen["person"]));
    }
    (attributes["firstName"], attributes["lastName"], attributes["email"]) = (json!(first), json!(last), json!(email));
    data["attributes"] = attributes;
    apple.send(Method::POST, "/userInvitations", json!({"data": data})).await?;
    kit::done("Sent the Invitation", email)
}

pub async fn remove(apple: &Apple, ctx: &ExtensionContext, row: &Value) -> Result<After, Fault> {
    let (invited, name) = (row["invited"] == true, name(row));
    let (title, message, button, path) = if invited {
        (format!("Revoke the invitation of {name}?"), "The link in the email stops working.", "Revoke", "userInvitations")
    } else {
        (format!("Remove {name} from the team?"), "The person loses access to App Store Connect. They have to be invited again to come back.", "Remove", "users")
    };
    if !kit::confirm(ctx, &title, message, button).await? {
        return Ok(After::Stay);
    }
    apple.delete(&format!("/{path}/{}", text(row, "id"))).await?;
    kit::changed(if invited { "Revoked the Invitation" } else { "Removed the Team Member" }, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_roles_survive_an_edit() {
        let saved = ["ADMIN", "CLOUD_MANAGED_APP_DISTRIBUTION", CREATE_APPS].map(str::to_owned);
        assert_eq!(roles(&saved, vec!["SALES".into()], false), ["SALES", "CLOUD_MANAGED_APP_DISTRIBUTION"]);
        assert_eq!(roles(&[], vec!["DEVELOPER".into()], true), ["DEVELOPER", CREATE_APPS]);
        assert_eq!((role("APP_MANAGER"), role("SOME_ROLE")), ("App Manager".into(), "Some Role".into()));
    }

    #[test]
    fn people_without_a_name_show_their_address() {
        let row = person(&json!({"id": "1", "attributes": {"username": "a@a.example"}}), false);
        assert_eq!(name(&row), "a@a.example");
        assert_eq!(name(&person(&json!({"attributes": {"firstName": "Анна", "email": "x"}}), true)), "Анна");
    }
}
