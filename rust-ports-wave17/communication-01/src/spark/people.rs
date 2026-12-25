//! Contacts and what Spark does with their e-mail.
use super::{cli, compose, expect, mail, name, or, words, Spark};
use crate::kit::{self, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// How many of the found contacts are looked up for their settings. Each is one start of `spark`.
const LOOKED_UP: usize = 12;

const CATEGORIES: [(&str, &str, &str); 3] = [
    ("personal", "People", "changeCategoryPersonal"),
    ("notification", "Notifications", "changeCategoryNotification"),
    ("newsletter", "Newsletters", "changeCategoryNewsletters"),
];

/// Nothing when Spark has no contact with this address.
async fn look_up(preferences: Value, email: String) -> Result<Value, Fault> {
    match cli::run(&preferences, &words(&["contact", &cli::plain(&email)]), 30).await {
        Err(fault) if fault.title == cli::PROBLEM => Ok(Value::Null),
        answer => answer,
    }
}

impl Spark<'_> {
    pub async fn load_contacts(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = cli::plain(text(screen, "query"));
        screen["contacts"] = json!([]);
        screen["ready"] = json!(query.chars().count() >= 2);
        if screen["ready"] != true {
            return Ok(());
        }
        if screen["searching"] == true {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let answer = self.ask(&words(&["contacts", &query])).await?;
        let mut found: Vec<Value> = expect(&answer, "contacts")?.iter().filter(|contact| !text(contact, "email").is_empty()).take(kit::ROWS).cloned().collect();
        let emails: Vec<String> = found.iter().take(LOOKED_UP).map(|contact| text(contact, "email").to_owned()).collect();
        let states = kit::fan_out(emails, 4, |email| look_up(self.preferences.clone(), email)).await;
        for (contact, state) in found.iter_mut().zip(states) {
            // Without the settings the contact can still be used.
            contact["state"] = state.unwrap_or_default();
        }
        screen["contacts"] = json!(found);
        Ok(())
    }

    pub async fn load_contact(&self, screen: &mut Value) -> Result<(), Fault> {
        screen["contact"] = look_up(self.preferences.clone(), text(screen, "email").to_owned()).await?;
        Ok(())
    }

    pub async fn change_contact(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (action, email) = (text(data, "do"), text(data, "email"));
        if action == "blockContact" && !kit::confirm(ctx, "Block This Sender?", &format!("Spark moves future e-mails from {email} to Blocked."), "Block").await? {
            return Ok(After::Stay);
        }
        cli::outcome(&self.ask(&words(&["contact-action", action, &cli::plain(email)])).await?, "contacts")?;
        let (said, about) = (text(data, "said").to_owned(), email.to_owned());
        if text(screen, "page") != "contacts" {
            return Ok(After::Changed(said, about));
        }
        // One row changed; the search itself is still right.
        let state = look_up(self.preferences.clone(), email.to_owned()).await.unwrap_or_default();
        for contact in screen["contacts"].as_array_mut().into_iter().flatten().filter(|contact| contact["email"] == *email) {
            contact["state"] = state.clone();
        }
        Ok(After::Said(said, about))
    }
}

/// Each setting as the change that is possible now. Without a known state both ways are not shown,
/// only the one that turns something on.
fn settings(email: &str, state: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    let mut offer = |title: &str, action: &str, said: &str| ids.push(view.action(title, "contact", json!({"do": action, "email": email, "said": said})));
    if state["is_priority"] == true {
        offer("Remove from Priority", "unmarkContactAsPrimary", "Removed from Priority");
    } else {
        offer("Mark as Priority", "markContactAsPrimary", "Marked as Priority");
    }
    if state["blocked"] == true {
        offer("Unblock", "acceptContact", "Unblocked");
    } else if state["accepted"] == false {
        offer("Accept Sender", "acceptContact", "Sender Accepted");
    }
    for (id, title, action) in CATEGORIES {
        if state["category"] != id {
            offer(&format!("Move to {title}"), action, &format!("Future E-mails Go to {title}"));
        }
    }
    if state["notifications"] == true {
        offer("Turn Off Notifications", "unmarkContactAsImportant", "Notifications Off");
    } else {
        offer("Turn On Notifications", "markContactAsImportant", "Notifications On");
    }
    if state["grouped"] == true {
        offer("Ungroup E-mails", "ungroupEmailsFromContact", "E-mails No Longer Grouped");
    } else {
        offer("Group E-mails by Category", "groupEmailsFromContact", "Grouped by Category");
        offer("Group E-mails in the Inbox", "groupEmailsFromContactAndShowInInbox", "Grouped in the Inbox");
    }
    if state["auto_summary"] == true {
        offer("Turn Off Auto-Summary", "disableAutosummaryForContact", "Auto-Summary Off");
    } else {
        offer("Turn On Auto-Summary", "enableAutosummaryForContact", "Auto-Summary On");
    }
    if state["blocked"] != true {
        ids.push(kit::danger(view, "Block", "contact", json!({"do": "blockContact", "email": email, "said": "Sender Blocked"})));
    }
    ids
}

fn actions(email: &str, shown: &str, state: &Value, view: &mut View) -> Vec<String> {
    let from = mail::list(&["search".to_owned(), cli::option("filter", &format!("from:{email}"))], &format!("From {shown}"));
    let mut ids = vec![view.action("Compose E-mail", "push", compose::new(email, "")), view.action("Show E-mails", "push", from)];
    kit::key(view, "e");
    ids.push(kit::copy(view, "Copy E-mail Address", email, "Copied the address"));
    ids.extend(settings(email, state, view));
    ids.push(kit::refresh(view));
    ids
}

pub fn draw_contacts(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for contact in kit::array(&screen["contacts"]) {
        let (email, shown, state) = (text(contact, "email"), name(contact), &contact["state"]);
        let mut ids = vec![view.action("Show Contact", "push", json!({"page": "contact", "email": email}))];
        ids.extend(actions(email, &shown, state, view));
        let mut accessories = vec![];
        if state["is_priority"] == true {
            accessories.push(kit::tag("Priority", "orange"));
        }
        if state["blocked"] == true {
            accessories.push(kit::tag("Blocked", "red"));
        } else if state["accepted"] == false {
            accessories.push(kit::note("New sender"));
        }
        let subtitle = if shown == email { "" } else { email };
        rows.push(Row { id: email, title: &shown, subtitle, icon: kit::icon("person", "secondary"), accessories, actions: ids, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let (title, hint) = if screen["ready"] == true { ("No Contacts Found", "Try another name or address.") } else { ("Search Your Contacts", "Type at least two letters of a name, an address or a domain.") };
        rows.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    Page::new("Contacts", kit::list(rows, json!({"searchBarPlaceholder": "Name, address or domain"})))
}

pub fn draw_contact(screen: &Value, view: &mut View) -> Page {
    let (email, contact) = (text(screen, "email"), &screen["contact"]);
    let shown = or(ui::clean_line(text(contact, "name"), 200), email);
    let ids = actions(email, &shown, contact, view);
    let mut markdown = format!("# {}\n\n{}", ui::escape_markdown(&shown), ui::escape_markdown(email));
    if !contact.is_object() {
        markdown += "\n\nSpark has no contact with this address.";
        return Page::new(shown, kit::detail(&markdown, &[], ids));
    }
    let mut others: Vec<String> = vec![];
    for other in kit::array(&contact["other_emails"]).iter().map(kit::id) {
        if !other.eq_ignore_ascii_case(email) && !others.iter().any(|known| known.eq_ignore_ascii_case(&other)) {
            others.push(other);
        }
    }
    let on = |name: &str| if contact[name] == true { "On" } else { "Off" }.to_owned();
    let category = CATEGORIES.iter().find(|category| contact["category"] == category.0).map_or("None", |category| category.1);
    let gate = if contact["blocked"] == true { "Blocked" } else if contact["accepted"] == true { "Accepted" } else { "New sender" };
    let grouped = if contact["grouped"] != true { "No" } else if contact["grouped_in_inbox"] == true { "Yes, in the Inbox" } else { "Yes, by category" };
    let facts = [
        ("Other Addresses", others.join(", ")),
        ("Category", category.into()),
        ("Priority", kit::show(&contact["is_priority"])),
        ("Notifications", on("notifications")),
        ("GateKeeper", gate.into()),
        ("Grouped", grouped.into()),
        ("Auto-Summary", on("auto_summary")),
    ];
    Page::new(shown, kit::detail(&markdown, &facts, ids))
}
