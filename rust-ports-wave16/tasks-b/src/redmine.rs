//! Open Redmine issues: all, created by the user and assigned to them.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Redmine<'a> {
    command: &'a str,
    account: Result<Account, Fault>,
    /// Priority names in lower case and their color.
    colors: Vec<(String, &'static str)>,
}

struct Account {
    service: Service,
    site: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Redmine { command, account: account(payload), colors: colors(payload) }, ctx, op, payload, state).await
}

fn account(payload: &Value) -> Result<Account, Fault> {
    let missing = "Fill in the address of your Redmine and the API access key from its page “My account” in the extension settings.";
    let key = kit::secret(payload, "token", "Redmine Is Not Set Up", missing, None)?;
    let typed = kit::pref(payload, "domain");
    if typed.is_empty() {
        return Err(Fault::setup("Redmine Is Not Set Up", missing, None));
    }
    let wrong = "The Redmine address in the extension settings is not an address such as mycompany.redmine.org.";
    let site = kit::base_url(&typed).ok_or_else(|| Fault::setup("Check the Address", wrong, None))?;
    Ok(Account { service: Service::new("X-Redmine-API-Key", key.clone(), &key).allow_http(), site })
}

fn colors(payload: &Value) -> Vec<(String, &'static str)> {
    let list = |name: &str, color: &'static str| {
        let names = kit::pref(payload, name).to_lowercase();
        names.split(',').map(|n| (n.trim().to_owned(), color)).filter(|(n, _)| !n.is_empty()).collect::<Vec<_>>()
    };
    [("redIssues", "red"), ("orangeIssues", "orange"), ("blueIssues", "#3B82F6")].into_iter().flat_map(|(name, color)| list(name, color)).collect()
}

/// The number in `#123` or `123`.
fn number(query: &str) -> Option<&str> {
    let digits = query.trim().trim_start_matches('#');
    (!digits.is_empty() && digits.len() < 12 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// What a journal entry of an issue changed, in words.
fn change(detail: &Value) -> String {
    let name = kit::title_case(text(detail, "name").trim_end_matches("_id"));
    match (kit::show(&detail["old_value"]), kit::show(&detail["new_value"])) {
        (_, new) if detail["property"] != "attr" && !new.is_empty() => format!("{}: {new}", kit::title_case(text(detail, "property"))),
        // Ids say nothing to a reader.
        _ if text(detail, "name").ends_with("_id") || name == "Description" => format!("{name} changed"),
        (old, new) if old.is_empty() => format!("{name}: {new}"),
        (old, new) if new.is_empty() => format!("{name} removed: {old}"),
        (old, new) => format!("{name}: {old} → {new}"),
    }
}

impl Redmine<'_> {
    async fn issues(&self, account: &Account, screen: &mut Value) -> Result<(), Fault> {
        let Account { service, site } = account;
        if screen["projects"].is_null() {
            let projects = service.get(&format!("{site}/projects.json?limit=100")).await?;
            screen["projects"] = json!(kit::listed(&projects, "/projects")?);
        }
        let offset = if screen["appending"] == true { screen["more"].as_u64().unwrap_or_default() } else { 0 };
        let mut url = format!("{site}/issues.json?limit=100&offset={offset}&status_id=open&sort=updated_on:desc");
        match self.command {
            "issue" => url.push_str("&assigned_to_id=me"),
            "created-by-me" => {
                if screen["me"].is_null() {
                    screen["me"] = json!(kit::id(&service.get(&format!("{site}/users/current.json")).await?["user"]["id"]));
                }
                url.push_str(&format!("&author_id={}", kit::part(text(screen, "me"))));
            }
            _ => {}
        }
        let project = text(screen, "project");
        if !project.is_empty() {
            url.push_str(&format!("&project_id={}", kit::part(project)));
        }
        let query = text(screen, "query").trim().to_owned();
        if let Some(id) = number(&query) {
            url.push_str(&format!("&issue_id={id}"));
        } else if !query.is_empty() {
            let search = kit::query(&[("q", &query), ("issues", "1"), ("open_issues", "1"), ("limit", "100")]);
            let results = kit::listed(&service.get(&format!("{site}/search.json?{search}")).await?, "/results")?;
            let ids: Vec<String> = results.iter().filter(|r| text(r, "type").starts_with("issue")).map(|r| kit::id(&r["id"])).collect();
            if ids.is_empty() {
                screen["rows"] = json!([]);
                screen["more"] = Value::Null;
                return Ok(());
            }
            url.push_str(&format!("&issue_id={}", ids.join(",")));
        }
        let page = service.get(&url).await?;
        let found = kit::listed(&page, "/issues")?;
        let end = offset + found.len() as u64;
        screen["more"] = if !found.is_empty() && page["total_count"].as_u64().unwrap_or_default() > end { json!(end) } else { Value::Null };
        let mut rows = if offset > 0 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        let known: Vec<Value> = rows.iter().map(|row| row["id"].clone()).collect();
        rows.extend(found.into_iter().filter(|issue| !known.contains(&issue["id"])));
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn color(&self, issue: &Value) -> &'static str {
        let priority = text(&issue["priority"], "name").trim().to_lowercase();
        self.colors.iter().find(|(name, _)| *name == priority).map_or("secondarytext", |(_, color)| color)
    }

    fn actions(&self, view: &mut View, issue: &Value, listed: bool) -> Vec<String> {
        let site = self.account.as_ref().map(|account| account.site.as_str()).unwrap_or_default();
        let (id, subject) = (kit::id(&issue["id"]), kit::short(text(issue, "subject")));
        let url = format!("{site}/issues/{id}");
        let mut actions = vec![];
        if listed {
            actions.push(view.action("Show Issue", "push", json!({"kind": "issue", "id": id})));
        }
        actions.push(view.action("Open in Redmine", "open", json!(url)));
        kit::key(view, "o");
        for (title, field, now) in [("Change Status", "status_id", "status"), ("Assign To", "assigned_to_id", "assigned_to"), ("Change Priority", "priority_id", "priority")] {
            let screen = json!({"kind": "pick", "title": title, "field": field, "id": id, "project": issue["project"]["id"], "current": issue[now]["id"]});
            actions.push(view.action(title, "push", screen));
        }
        actions.push(view.action("Add Note", "push", json!({"kind": "note", "id": id})));
        actions.push(kit::copy(view, "Copy Link", &url, "Link copied"));
        actions.push(kit::copy(view, "Copy Markdown Link", &format!("[{id}: {}]({url})", ui::escape_markdown(&subject)), "Markdown link copied"));
        let html = [("&", "&amp;"), ("<", "&lt;"), (">", "&gt;")].iter().fold(subject, |s, (sign, name)| s.replace(sign, name));
        actions.push(kit::copy(view, "Copy HTML Link", &format!("<a href=\"{url}\">{id}: {html}</a>"), "HTML link copied"));
        actions.push(kit::refresh(view));
        actions
    }
}

impl App for Redmine<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "issues", "server": true})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        let Account { service, site } = account;
        let id = kit::part(&kit::id(&screen["id"]));
        match text(screen, "kind") {
            "issues" => self.issues(account, screen).await?,
            "issue" => {
                let found = service.get(&format!("{site}/issues/{id}.json?include=journals")).await?;
                screen["item"] = found["issue"].clone();
                if !screen["item"].is_object() {
                    return Err("Redmine sent an answer this extension does not understand".into());
                }
            }
            "pick" => {
                screen["options"] = json!(match text(screen, "field") {
                    "status_id" => {
                        let issue = service.get(&format!("{site}/issues/{id}.json?include=allowed_statuses")).await?;
                        // Redmine before version 5 does not say what is allowed.
                        match issue["issue"]["allowed_statuses"].as_array() {
                            Some(allowed) => allowed.clone(),
                            None => kit::listed(&service.get(&format!("{site}/issue_statuses.json")).await?, "/issue_statuses")?,
                        }
                    }
                    "priority_id" => kit::listed(&service.get(&format!("{site}/enumerations/issue_priorities.json")).await?, "/issue_priorities")?,
                    _ => {
                        let project = kit::part(&kit::id(&screen["project"]));
                        let mut people = vec![json!({"id": "", "name": "Nobody"})];
                        for page in 0..10 {
                            let url = format!("{site}/projects/{project}/memberships.json?limit=100&offset={}", page * 100);
                            let members = kit::listed(&service.get(&url).await?, "/memberships")?;
                            let full = members.len() == 100;
                            people.extend(members.iter().map(|m| if m["user"].is_object() { &m["user"] } else { &m["group"] }).filter(|p| p.is_object()).cloned());
                            if !full {
                                break;
                            }
                        }
                        people
                    }
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "issue" => self.issue(&screen["item"], view),
            "pick" => kit::pick_page(screen, view),
            "note" => {
                let send = view.submit("Add Note", "note", Value::Null);
                let field = kit::field("TextArea", "notes", "Note", screen, json!(""), json!({"required": true, "placeholder": "Everybody who can see the issue can read it"}));
                Page::new(format!("Note on #{}", text(screen, "id")), kit::form(vec![field], vec![send]))
            }
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let Account { service, site } = self.account.as_ref().map_err(Clone::clone)?;
        let id = kit::id(&screen["id"]);
        let url = format!("{site}/issues/{}.json", kit::part(&id));
        match verb {
            "pick" => {
                let field = text(screen, "field").to_owned();
                service.send(Method::PUT, &url, Some(json!({"issue": {field: data["id"]}}))).await?;
                Ok(After::Done(format!("#{id} Changed"), format!("{}: {}", text(screen, "title"), text(&data, "name"))))
            }
            "note" => {
                kit::typed(screen, payload);
                let notes = kit::entry(payload, "notes");
                if notes.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("notes", "Write the note".into())]));
                }
                service.send(Method::PUT, &url, Some(json!({"issue": {"notes": notes}}))).await?;
                Ok(After::Done("Note Added".into(), format!("#{id}")))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

impl Redmine<'_> {
    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let mut rows = vec![];
        for issue in kit::array(&screen["rows"]) {
            let (id, subject) = (kit::id(&issue["id"]), kit::short(text(issue, "subject")));
            let place = [text(&issue["project"], "name"), text(&issue["status"], "name")].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
            rows.push(
                Row {
                    id: &id,
                    title: &format!("#{id} · {subject}"),
                    subtitle: &place,
                    icon: kit::icon("dot", self.color(issue)),
                    accessories: vec![kit::note(kit::short(text(&issue["assigned_to"], "name"))), kit::note(time::ago(text(issue, "updated_on")))],
                    actions: self.actions(view, issue, true),
                    ..Row::default()
                }
                .build(),
            );
        }
        let refresh = kit::refresh(view);
        let mut projects = vec![(String::new(), "All Projects".to_owned())];
        projects.extend(kit::pairs(&screen["projects"], "name"));
        let options: Vec<(&str, &str)> = projects.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
        let chooser = kit::choice(view, "Project", "project", text(screen, "project"), true, &options);
        let title = match self.command {
            "issue" => "My Issues",
            "created-by-me" => "Created by Me",
            _ => "Open Issues",
        };
        let mut root = kit::list(kit::rows_or(rows, "No Open Issues", "Nothing matches this project and search.", &[refresh]), kit::searched("Search words or #123", screen));
        root["props"]["searchBarAccessory"] = chooser;
        Page::new(title, root)
    }

    fn issue(&self, issue: &Value, view: &mut View) -> Page {
        let actions = self.actions(view, issue, false);
        let id = kit::id(&issue["id"]);
        let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&kit::short(text(issue, "subject"))), kit::prose(text(issue, "description")));
        let journals: Vec<&Value> = kit::array(&issue["journals"]).iter().rev().take(50).collect();
        if !journals.is_empty() {
            markdown.push_str("\n---\n\n## History\n");
        }
        for journal in journals {
            markdown.push_str(&format!("\n**{}**, {}\n\n", ui::escape_markdown(&kit::short(text(&journal["user"], "name"))), kit::stamp(text(journal, "created_on"))));
            for detail in kit::array(&journal["details"]) {
                markdown.push_str(&format!("- {}\n", ui::escape_markdown(&change(detail))));
            }
            markdown.push_str(&format!("\n{}\n", kit::prose(text(journal, "notes"))));
        }
        let name = |key: &str| text(&issue[key], "name").to_owned();
        let done = issue["done_ratio"].as_u64().map_or_else(String::new, |n| format!("{n}%"));
        let facts = [
            ("Project", name("project")),
            ("Tracker", name("tracker")),
            ("Status", name("status")),
            ("Priority", name("priority")),
            ("Assigned To", name("assigned_to")),
            ("Author", name("author")),
            ("Start", text(issue, "start_date").to_owned()),
            ("Due", text(issue, "due_date").to_owned()),
            ("Done", done),
            ("Changed", kit::stamp(text(issue, "updated_on"))),
        ];
        Page::new(format!("#{id}"), kit::detail(&markdown, &facts, actions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_have_their_colors() {
        let prefs = json!({"preferences": {"redIssues": "Critical, Срочно ,", "blueIssues": "Low"}});
        let app = Redmine { command: "issue", account: Err("x".into()), colors: colors(&prefs) };
        assert_eq!(app.color(&json!({"priority": {"name": "срочно"}})), "red");
        assert_eq!(app.color(&json!({"priority": {"name": "LOW"}})), "#3B82F6");
        assert_eq!(app.color(&json!({})), "secondarytext");
    }

    #[test]
    fn issue_numbers_are_recognized() {
        assert_eq!((number(" #42 "), number("42"), number("42 bugs"), number("#"), number("４２")), (Some("42"), Some("42"), None, None, None));
    }

    #[test]
    fn history_is_in_words() {
        let said = |name: &str, old: Value, new: Value| change(&json!({"property": "attr", "name": name, "old_value": old, "new_value": new}));
        assert_eq!(said("status_id", json!("1"), json!("2")), "Status changed");
        assert_eq!(said("done_ratio", json!("0"), json!("50")), "Done Ratio: 0 → 50");
        assert_eq!(said("due_date", Value::Null, json!("2026-01-02")), "Due Date: 2026-01-02");
        assert_eq!(said("due_date", json!("2026-01-02"), Value::Null), "Due Date removed: 2026-01-02");
        assert_eq!(change(&json!({"property": "attachment", "name": "7", "new_value": "план.pdf"})), "Attachment: план.pdf");
    }
}
