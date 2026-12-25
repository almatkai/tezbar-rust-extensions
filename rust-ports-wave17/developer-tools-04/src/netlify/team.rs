//! What belongs to a team: running builds, people, invitations and the audit log.
use super::{api::{self, segment, team_page, Netlify}, sites};
use crate::kit::{self, array, field, given, id, number, tag, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

const ROLES: &str = "https://docs.netlify.com/manage/workspaces-and-account/members/roles-and-permissions/";
/// The roles that may do least come first.
const MODEST: [&str; 4] = ["Reviewer", "Developer", "Collaborator", "Owner"];

fn role_name(role: &str) -> &str {
    if role == "Controller" { "Billing Admin" } else { role }
}

// --- builds ---------------------------------------------------------------------------------

pub async fn load_builds(netlify: &Netlify, team: &Value, screen: &mut Value) -> Result<(), Fault> {
    let answer = netlify.get(&format!("/{}/builds/status", segment(text(team, "id"))), &[]).await?;
    let status = if answer.is_array() { &answer[0] } else { &answer };
    if !status.is_object() {
        return Err(Fault::titled("No Build Status", "Netlify has no build status for this team."));
    }
    let minutes = &status["minutes"];
    let included = [&minutes["included_minutes_with_packs"], &minutes["included_minutes"]].into_iter().find_map(number).filter(|n| *n > 0.0);
    screen["rows"] = json!([
        ["Builds", "Running", "code", count(&status["active"])],
        ["Builds", "Queued", "clock", count(&status["enqueued"])],
        ["Build Minutes", "Used", "circle", used(number(&minutes["current"]), included)],
        ["Build Minutes", "Period Ends", "calendar", kit::moment(text(minutes, "period_end_date"), kit::DAY)],
        ["Build Minutes", "Last Counted", "clock", kit::moment(text(minutes, "last_updated_at"), kit::MINUTE)],
    ]);
    Ok(())
}

fn count(value: &Value) -> String {
    number(value).map_or_else(|| "Unknown".into(), |n| format!("{n:.0}"))
}

fn used(current: Option<f64>, included: Option<f64>) -> String {
    match (current, included) {
        (None, _) => "Unknown".into(),
        (Some(now), None) => format!("{now:.0} min"),
        (Some(now), Some(all)) => format!("{now:.0} of {all:.0} min ({:.0}%)", now / all * 100.0),
    }
}

pub fn draw_builds(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter().filter(|row| row[3] != ""), |row| format!("{} {}", id(&row[0]), id(&row[1])));
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|row| {
            let ids = vec![view.action("Open Team in Netlify", "open", team_page(&screen["team"], "")), kit::refresh(view)];
            let title = id(&row[1]);
            (id(&row[0]), Row { id: &title, title: &title, subtitle: "", icon: kit::icon(&id(&row[2]), "blue"), accessories: vec![kit::note(id(&row[3]))], actions: ids }.build())
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Build Status", "", &[kit::refresh(view)]));
    }
    let mut root = kit::searchable(screen, "Search the build status", hidden, children);
    api::team_dropdown(view, screen, &mut root);
    Page::new("Build Status", root)
}

// --- people -------------------------------------------------------------------------------------

/// Whether a time lies in the last thirty days.
fn recent(raw: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(raw).is_ok_and(|at| (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).num_days() <= 30)
}

fn person(section: &str, raw: &Value, page: &str) -> Value {
    let name = [text(raw, "full_name"), text(raw, "email"), text(raw, "provider_slug")].into_iter().find(|name| !name.is_empty()).unwrap_or("Unknown");
    let picture = Some(text(raw, "avatar")).filter(|link| !link.contains(".gravatar.")).and_then(web::safe_link).unwrap_or_default();
    json!({"id": format!("{page}-{}", id(&raw["id"])), "section": section, "page": page, "name": name, "email": text(raw, "email"), "picture": picture})
}

pub async fn load_people(netlify: &Netlify, team: &Value, screen: &mut Value) -> Result<(), Fault> {
    let base = format!("/{}", segment(text(team, "slug")));
    let (members_path, committers_path, reviewers_path) = (format!("{base}/members"), format!("{base}/committers"), format!("{base}/reviewers"));
    let (members, committers, reviewers) = tokio::join!(netlify.get(&members_path, &[]), netlify.maybe(&committers_path, &[]), netlify.maybe(&reviewers_path, &[]));
    let mut rows: Vec<Value> = array(&members?)
        .iter()
        .map(|raw| {
            let mut row = person("Team Members", raw, "members");
            row["tag"] = json!(if raw["pending"] == true { "Invited" } else { role_name(text(raw, "role")) });
            row["access"] = json!(match text(raw, "site_access") { "selected" => "Some sites", "none" => "No sites", _ => "" });
            row["profiles"] = raw["connected_accounts"].clone();
            row
        })
        .collect();
    rows.extend(array(&committers?.unwrap_or_default()).iter().filter(|raw| id(&raw["member_id"]).is_empty() && recent(text(raw, "last_seen"))).map(|raw| {
        let mut row = person("Git Contributors", raw, "contributors");
        row["access"] = json!(kit::moment(text(raw, "last_seen"), kit::DAY));
        row["profiles"] = json!({text(raw, "provider"): text(raw, "provider_slug")});
        row
    }));
    rows.extend(array(&reviewers?.unwrap_or_default()).iter().map(|raw| {
        let mut row = person("Reviewers", raw, "reviewers");
        row["tag"] = json!(if raw["state"] == "pending" { "Invited" } else { "Approved" });
        row
    }));
    let order = |row: &Value| ["members", "contributors", "reviewers"].iter().position(|page| row["page"] == *page);
    rows.sort_by_key(|row| (order(row), text(row, "name").to_lowercase()));
    screen["rows"] = json!(rows);
    Ok(())
}

/// The public page of a Git account. Self-hosted services have no known address.
fn profile(provider: &str, name: &str) -> Option<(&'static str, String)> {
    let (title, host) = match provider {
        "github" => ("Open GitHub Profile", "github.com"),
        "gitlab" => ("Open GitLab Profile", "gitlab.com"),
        "bitbucket" => ("Open Bitbucket Profile", "bitbucket.org"),
        _ => return None,
    };
    (!name.is_empty()).then(|| (title, format!("https://{host}/{}", segment(name))))
}

pub fn draw_people(screen: &Value, view: &mut View) -> Page {
    let team = &screen["team"];
    let invite = json!({"kind": "invite"});
    let words = |row: &&Value| ["name", "email", "tag", "section"].map(|key| text(row, key)).join("\n") + &row["profiles"].as_object().map(|all| all.values().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), words);
    let rows: Vec<(String, Value)> = rows
        .into_iter()
        .map(|row| {
            let mut ids = vec![view.action("Manage in Netlify", "open", team_page(team, &format!("/{}", text(row, "page"))))];
            for (provider, name) in row["profiles"].as_object().into_iter().flatten() {
                if let Some((title, url)) = profile(provider, name.as_str().unwrap_or_default()) {
                    ids.push(view.action(title, "open", url));
                }
            }
            if !text(row, "email").is_empty() {
                ids.push(kit::copy(view, "Copy Email Address", text(row, "email"), "Copied the email address"));
            }
            ids.push(view.action("Invite Team Members", "push", invite.clone()));
            ids.push(kit::refresh(view));
            let icon = match text(row, "picture") { "" => kit::icon("person", "blue"), url => json!({"source": url}) };
            let mark = text(row, "tag");
            let accessories = vec![kit::note(text(row, "access")), tag(mark, if mark == "Invited" { "orange" } else { "blue" })];
            let subtitle = if row["email"] == row["name"] { "" } else { text(row, "email") };
            (text(row, "section").to_owned(), Row { id: text(row, "id"), title: text(row, "name"), subtitle, icon, accessories, actions: ids }.build())
        })
        .collect();
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = vec![view.action("Invite Team Members", "push", invite), kit::refresh(view)];
        children.push(kit::nothing(screen, "No Team Members", "Netlify lists nobody in this team.", &ids));
    }
    let mut root = kit::searchable(screen, "Search by name, email, role or Git account", hidden, children);
    api::team_dropdown(view, screen, &mut root);
    Page::new("Team Members", root)
}

// --- invitations -------------------------------------------------------------------------------

pub async fn load_invite(netlify: &Netlify, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    if screen["owned"].is_null() {
        api::choose_team(netlify, ctx, screen).await?;
        let owned: Vec<Value> = array(&screen["teams"]).iter().filter(|team| team["role"] == "Owner" && team["saml"] != true).cloned().collect();
        let Some(first) = owned.first() else {
            return Err(Fault {
                link: Some(("Create a Team".into(), format!("{}/teams/new", api::APP))),
                ..Fault::titled("No Team to Invite To", "Only owners of a team can invite people, and teams that enforce single sign-on take no invitations.")
            });
        };
        if !owned.iter().any(|team| team["slug"] == screen["team"]["slug"]) {
            screen["team"] = first.clone();
        }
        (screen["owned"], screen["teams"]) = (json!(owned), Value::Null);
    }
    if screen["sites"].is_null() {
        // The sites only matter for access to some of them.
        let (sites, more) = sites::fetch(netlify, text(&screen["team"], "slug"), "", 1).await?;
        screen["sites"] = sites.iter().map(|site| json!([site["id"], site["name"]])).collect();
        screen["cut"] = json!(more);
    }
    Ok(())
}

fn default_role(team: &Value) -> &'static str {
    let allowed = array(&team["allowed"]);
    MODEST.into_iter().find(|role| allowed.iter().any(|one| one == role)).unwrap_or("Owner")
}

pub fn draw_invite(screen: &Value, view: &mut View) -> Page {
    let team = &screen["team"];
    let role = match text(screen, "role") { "" => default_role(team), role => role };
    let mut roles: Vec<Value> = kit::strings(&team["allowed"]).iter().map(|role| json!([role, role_name(role)])).collect();
    if roles.is_empty() {
        roles.push(json!([role, role_name(role)]));
    }
    let everywhere = screen["everywhere"].as_bool().unwrap_or(true);
    let (pick_team, pick_role, pick_access) = (view.callback("invite-team", Value::Null), view.callback("invite-role", Value::Null), view.callback("invite-access", Value::Null));
    let teams: Vec<Value> = array(&screen["owned"]).iter().map(|team| json!([team["slug"], team["name"]])).collect();
    let mut fields = vec![
        kit::describe("Billing", "On older plans every new member can raise the bill of the team."),
        field("Dropdown", "team", "Team", screen, team["slug"].clone(), json!({"value": team["slug"], "actionId": pick_team, "options": teams, "info": "Teams you own that do not enforce single sign-on."})),
        field("TextArea", &kit::slot(screen, "emails"), "Email Addresses", screen, json!(text(screen, "left")), json!({"required": true, "placeholder": "a@example.com, b@example.com", "info": "Separate addresses with commas or new lines."})),
        field("Dropdown", "role", "Role", screen, json!(role), json!({"value": role, "actionId": pick_role, "options": roles})),
    ];
    if role != "Owner" {
        fields.push(field("Checkbox", "everywhere", "Access", screen, json!(everywhere), json!({"value": everywhere, "actionId": pick_access, "label": "All sites, including future ones"})));
        if !everywhere {
            let info = if screen["cut"] == true { "Only the 100 sites changed last are listed. Choose others in Netlify." } else { "" };
            fields.push(field("TagPicker", "sites", "Sites", screen, json!([]), json!({"options": screen["sites"], "info": info})));
        }
    }
    let ids = vec![view.submit("Send Invitations", "send-invites", Value::Null), view.action("About the Roles", "open", ROLES)];
    Page::new("Invite Team Members", kit::form(fields, ids))
}

fn looks_like_email(raw: &str) -> bool {
    let Some((name, host)) = raw.split_once('@') else { return false };
    !name.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains('@') && !raw.contains(char::is_whitespace) && raw.len() <= 254
}

fn emails(raw: &str) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    for one in raw.split([',', ';', '\n', '\r']).map(str::trim).filter(|one| !one.is_empty()) {
        if !all.iter().any(|known| known.eq_ignore_ascii_case(one)) {
            all.push(one.to_owned());
        }
    }
    all
}

/// The callbacks of the form. Another team has other roles and sites.
pub fn choose(verb: &str, payload: &Value, screen: &mut Value) -> Result<Option<After>, Fault> {
    let value = &payload["formValues"]["value"];
    match verb {
        "invite-role" => screen["role"] = value.clone(),
        "invite-access" => screen["everywhere"] = json!(value == true),
        "invite-team" => {
            let team = array(&screen["owned"]).iter().find(|team| team["slug"] == *value).cloned().ok_or("This team is not in the list any more")?;
            (screen["team"], screen["role"], screen["sites"]) = (team, Value::Null, Value::Null);
            return Ok(Some(After::Reload));
        }
        _ => return Ok(None),
    }
    Ok(Some(After::Redraw))
}

pub async fn invite(netlify: &Netlify, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let slot = kit::slot(screen, "emails");
    let people = emails(given(payload, &slot));
    let role = given(payload, "role").to_owned();
    let all = role == "Owner" || kit::ticked(payload, "everywhere");
    let sites = if all { vec![] } else { kit::chosen(payload, "sites") };
    let mut errors = vec![];
    match people.iter().find(|one| !looks_like_email(one)) {
        _ if people.is_empty() => errors.push((slot.as_str(), "Enter at least one address".to_owned())),
        Some(wrong) => errors.push((slot.as_str(), format!("“{}” is not an email address", ui::clean_line(wrong, 80)))),
        None if people.len() > 100 => errors.push((slot.as_str(), "Invite at most 100 people at a time".to_owned())),
        None => {}
    }
    if !all && sites.is_empty() {
        errors.push(("sites", "Choose at least one site".into()));
    }
    // The form may still show the team that was chosen before.
    if given(payload, "team") != text(&screen["team"], "slug") || role.is_empty() {
        errors.push(("team", "Choose the team again".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let path = format!("/{}/members", segment(text(&screen["team"], "slug")));
    let access = if all { "all" } else { "selected" };
    let jobs: Vec<(String, Value)> = people.iter().map(|email| (email.clone(), json!({"email": email, "role": role, "site_access": access, "site_ids": sites}))).collect();
    let results = kit::fan_out(jobs, 4, |(email, body)| {
        let (netlify, path) = (netlify.clone(), path.clone());
        async move { (email, netlify.send(Method::POST, &path, &[], body).await) }
    })
    .await;
    let sent = results.iter().filter(|(_, result)| result.is_ok()).count();
    let failed: Vec<(String, Fault)> = results.into_iter().filter_map(|(email, result)| Some((email, result.err()?))).collect();
    let Some((_, fault)) = failed.first() else {
        // The form starts afresh: the same people must not be invited twice.
        kit::next_round(screen);
        (screen["left"], screen["values"]) = (Value::Null, Value::Null);
        return Ok(After::Said(if sent == 1 { "Invitation Sent" } else { "Invitations Sent" }.into(), people.join(", ")));
    };
    if sent == 0 {
        return Err(fault.clone());
    }
    let message = format!("{sent} of {} invitations were sent. {}", people.len(), fault.message);
    kit::next_round(screen);
    screen["left"] = json!(failed.iter().map(|(email, _)| email.as_str()).collect::<Vec<_>>().join("\n"));
    Ok(After::Partly("Not Everybody Was Invited".into(), message))
}

// --- audit log ------------------------------------------------------------------------------------

pub async fn load_audit(netlify: &Netlify, team: &Value, screen: &mut Value) -> Result<(), Fault> {
    let answer = netlify.get(&format!("/accounts/{}/audit", segment(text(team, "slug"))), &[("page", "1"), ("per_page", "100")]).await?;
    screen["rows"] = array(&answer)
        .iter()
        .map(|raw| {
            let entry = &raw["payload"];
            json!({"id": id(&raw["id"]), "action": text(entry, "action"), "person": text(entry, "actor_name"), "about": text(entry, "log_type"), "at": text(entry, "timestamp"), "traits": entry["traits"]})
        })
        .collect();
    Ok(())
}

fn action_icon(action: &str) -> Value {
    let action = action.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| action.contains(word));
    if has(&["delete", "remove", "revoke"]) {
        kit::icon("trash", "red")
    } else if has(&["create", "add", "invite"]) {
        kit::icon("plus", "green")
    } else if has(&["login", "logged", "sign"]) {
        kit::icon("key", "blue")
    } else {
        kit::icon("document", "blue")
    }
}

pub fn draw_audit(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| format!("{}\n{}\n{}\n{}", kit::title_case(text(row, "action")), text(row, "action"), text(row, "person"), text(row, "about")));
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let ids = vec![
                view.action("Show Details", "push", json!({"kind": "entry", "entry": row})),
                view.action("Open Audit Log in Netlify", "open", team_page(&screen["team"], "/log")),
                kit::refresh(view),
            ];
            let accessories = vec![kit::note(text(row, "person")), kit::note(kit::moment(text(row, "at"), kit::MINUTE)), tag(kit::title_case(text(row, "about")), "secondarytext")];
            Row { id: text(row, "id"), title: &kit::title_case(text(row, "action")), subtitle: "", icon: action_icon(text(row, "action")), accessories, actions: ids }.build()
        })
        .collect();
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Entries", "Nothing is recorded for this team yet.", &[kit::refresh(view)]));
    }
    let mut root = kit::searchable(screen, "Search the last 100 entries by action or person", hidden, children);
    api::team_dropdown(view, screen, &mut root);
    Page::new("Audit Log", root)
}

pub fn draw_entry(screen: &Value, view: &mut View) -> Page {
    let entry = &screen["entry"];
    let title = kit::title_case(text(entry, "action"));
    let details = if entry["traits"].is_null() { String::new() } else { serde_json::to_string_pretty(&entry["traits"]).unwrap_or_default() };
    let mut markdown = format!("# {}\n", ui::escape_markdown(&title));
    let mut ids = vec![];
    if !details.is_empty() {
        markdown.push_str(&format!("\n{}\n", kit::fenced(&ui::bounded(&details, 200_000), "json")));
        ids.push(kit::copy(view, "Copy Details", &details, "Copied the details"));
    }
    ids.push(kit::copy(view, "Copy Action", text(entry, "action"), "Copied the action"));
    let rows = [("Person", text(entry, "person").to_owned()), ("About", kit::title_case(text(entry, "about"))), ("Time", kit::moment(text(entry, "at"), kit::MINUTE))];
    Page::new(title, kit::detail(&markdown, &rows, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_split_and_checked() {
        assert_eq!(emails(" a@b.co, c@d.co\r\nA@B.CO\n\n;e@f.co"), ["a@b.co", "c@d.co", "e@f.co"]);
        assert!(looks_like_email("имя@почта.рф") && looks_like_email("a+b@c.example.org"));
        for wrong in ["", "a", "@b.co", "a@b", "a@.co", "a@b.", "a b@c.co", "a@b@c.co"] {
            assert!(!looks_like_email(wrong), "{wrong}");
        }
    }

    #[test]
    fn the_most_modest_allowed_role_is_the_default() {
        assert_eq!(default_role(&json!({"allowed": ["Owner", "Collaborator", "Developer"]})), "Developer");
        assert_eq!((default_role(&json!({})), role_name("Controller"), role_name("Owner")), ("Owner", "Billing Admin", "Owner"));
    }

    #[test]
    fn minutes_and_counts() {
        assert_eq!((used(Some(30.4), Some(300.0)), used(Some(5.0), None), used(None, Some(1.0))), ("30 of 300 min (10%)".into(), "5 min".into(), "Unknown".into()));
        assert_eq!((count(&json!(0)), count(&json!("2")), count(&Value::Null)), ("0".into(), "2".into(), "Unknown".into()));
        assert!(recent(&chrono::Utc::now().to_rfc3339()) && !recent("2020-01-01T00:00:00Z") && !recent(""));
        assert_eq!((profile("github", "я"), profile("azure", "x"), profile("gitlab", "")), (Some(("Open GitHub Profile", "https://github.com/%D1%8F".into())), None, None));
    }
}
