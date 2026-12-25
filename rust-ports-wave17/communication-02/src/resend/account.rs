//! API keys, domains and contacts of Resend.
use super::{date, or, part, reference, Api, SITE};
use crate::kit::{self, entered, text, After, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const REGIONS: [(&str, &str); 4] =
    [("us-east-1", "North Virginia (us-east-1)"), ("eu-west-1", "Ireland (eu-west-1)"), ("sa-east-1", "São Paulo (sa-east-1)"), ("ap-northeast-1", "Tokyo (ap-northeast-1)")];
/// Remembers the segment that was looked at last.
const STORE: &str = "choices";

pub async fn load(ctx: &ExtensionContext, api: &Api, screen: &mut Value) -> Result<(), Fault> {
    match text(screen, "kind") {
        "api_keys" => api.page(screen, "keys", "/api-keys?limit=100").await,
        "domains" => api.page(screen, "domains", "/domains?limit=100").await,
        "key-new" => {
            // Without the names of the domains the key can still be made for all of them.
            let domains = api.get("/domains?limit=100").await.unwrap_or_default();
            screen["domains"] = kit::objects(&domains["data"]).into();
            Ok(())
        }
        "contacts" => {
            if screen["appending"] != true {
                let answer = api.get("/segments?limit=100").await?;
                screen["segments"] = kit::objects(&answer["data"]).into();
            }
            if screen["segment"].is_null() {
                screen["segment"] = sdk::read_store(ctx, STORE).await?["segment"].clone();
            }
            let known = |id: &Value| id.is_string() && kit::array(&screen["segments"]).iter().any(|segment| segment["id"] == *id);
            if !known(&screen["segment"]) {
                screen["segment"] = screen["segments"][0]["id"].clone();
            }
            let Some(segment) = screen["segment"].as_str().map(part) else {
                screen["contacts"] = json!([]);
                return Ok(());
            };
            api.page(screen, "contacts", &format!("/segments/{segment}/contacts?limit=100")).await
        }
        _ => Ok(()),
    }
}

// --- views --------------------------------------------------------------------------------------

fn keys(screen: &Value, view: &mut View) -> Page {
    let new = json!({"kind": "key-new"});
    let mut rows = vec![];
    for key in kit::array(&screen["keys"]) {
        let (id, name) = (text(key, "id"), or(text(key, "name"), "Unnamed Key"));
        let mut actions = vec![kit::copy(view, "Copy ID to Clipboard", id, "ID copied"), kit::copy(view, "Copy Name to Clipboard", name, "Name copied")];
        actions.push(kit::danger(view, "Delete API Key", "key-delete", json!({"id": id, "name": name})));
        actions.push(view.action("Create New API Key", "push", new.clone()));
        kit::key(view, "n");
        actions.push(kit::refresh(view));
        actions.push(reference(view, "api-keys/list-api-keys"));
        rows.push(Row { id, title: name, subtitle: id, icon: kit::icon("key", "secondary"), accessories: vec![date(key, "created_at")], actions, ..Row::default() }.build());
    }
    let create = vec![view.action("Create New API Key", "push", new), kit::refresh(view), reference(view, "api-keys/create-api-key")];
    let title = kit::count(rows.len(), "API Key");
    let more = Row { id: "new", title: "Create New API Key", icon: kit::icon("plus", "blue"), actions: create, ..Row::default() }.build();
    Page::new("API Keys", kit::list(vec![ui::section(&title, rows), ui::section("Actions", vec![more])], json!({"searchBarPlaceholder": "Search key"})))
}

fn status(domain: &Value) -> Value {
    let color = match text(domain, "status") {
        "verified" => "green",
        "pending" => "yellow",
        "failed" => "red",
        _ => "orange",
    };
    kit::tag(kit::title_case(text(domain, "status")), color)
}

fn domains(screen: &Value, view: &mut View) -> Page {
    let new = json!({"kind": "domain-new"});
    let mut rows = vec![];
    for domain in kit::array(&screen["domains"]) {
        let (id, name) = (text(domain, "id"), text(domain, "name"));
        let about = json!({"id": id, "name": name});
        let mut actions = vec![kit::copy(view, "Copy ID to Clipboard", id, "ID copied"), kit::copy(view, "Copy Name to Clipboard", name, "Name copied")];
        actions.push(view.action("View Domain in Dashboard", "open", format!("{SITE}/domains/{}", part(id))));
        kit::key(view, "o");
        if domain["status"] != "pending" {
            actions.push(view.action("Verify Domain", "domain-verify", about.clone()));
        }
        actions.push(kit::danger(view, "Delete Domain", "domain-delete", about));
        actions.push(view.action("Add New Domain", "push", new.clone()));
        kit::key(view, "n");
        actions.push(kit::refresh(view));
        actions.push(reference(view, "domains/list-domains"));
        let region = REGIONS.iter().find(|(value, _)| domain["region"] == *value).map_or("", |(_, title)| title);
        let accessories = vec![status(domain), kit::note(region), date(domain, "created_at")];
        rows.push(Row { id, title: name, subtitle: id, icon: kit::icon("globe", "blue"), accessories, actions, ..Row::default() }.build());
    }
    let children = if rows.is_empty() {
        let actions = [view.action("Add New Domain", "push", new), kit::refresh(view), reference(view, "domains/create-domain")];
        ui::empty("List.EmptyView", "No Domains Yet", "Add a domain and its DNS records to send from your own address.", &actions)
    } else {
        ui::section(&kit::count(rows.len(), "domain"), rows)
    };
    Page::new("Domains", kit::list(vec![children], json!({"searchBarPlaceholder": "Search domain"})))
}

fn records(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for (index, record) in kit::array(&screen["records"]).iter().take(kit::ROWS).enumerate() {
        let of = |field: &str| kit::id(&record[field]);
        let value = record["value"].as_str().unwrap_or_default();
        let priority = if record["priority"].is_null() { String::new() } else { of("priority") };
        let mut whole = format!("name: {} | record: {} | type: {} | ttl: {} | value: {value}", of("name"), of("record"), of("type"), of("ttl"));
        if !priority.is_empty() {
            whole.push_str(&format!(" | priority: {priority}"));
        }
        let mut actions = vec![kit::copy(view, "Copy Entire Record to Clipboard", &whole, "Record copied")];
        for (title, value) in [("Name", of("name").as_str()), ("Value", value), ("Type", &of("type")), ("TTL", &of("ttl")), ("Priority", &priority)] {
            if !value.is_empty() {
                actions.push(kit::copy(view, &format!("Copy {title} to Clipboard"), value, &format!("{title} copied")));
            }
        }
        actions.push(view.action("View Domain in Dashboard", "open", format!("{SITE}/domains/{}", part(text(screen, "id")))));
        let notes = [("", of("type")), ("TTL: ", of("ttl")), ("Priority: ", priority)];
        let accessories = notes.into_iter().filter(|(_, value)| !value.is_empty()).map(|(word, value)| kit::note(format!("{word}{value}"))).collect();
        rows.push(Row { id: &format!("record-{index}"), title: &of("name"), subtitle: value, accessories, actions, ..Row::default() }.build());
    }
    let name = text(screen, "name");
    let title = format!("{name}: add these DNS records. Later you find them only in the dashboard.");
    Page::new(format!("DNS Records of {name}"), kit::list(vec![ui::section(&title, rows)], json!({"searchBarPlaceholder": "Search DNS record"})))
}

fn full_name(contact: &Value) -> String {
    format!("{} {}", text(contact, "first_name"), text(contact, "last_name")).trim().to_owned()
}

fn contacts(screen: &Value, view: &mut View) -> Page {
    let segment = text(screen, "segment");
    let new = json!({"kind": "contact", "segment": segment});
    let mut rows = vec![];
    for contact in kit::array(&screen["contacts"]) {
        let (id, email) = (text(contact, "id"), text(contact, "email"));
        let mut actions = vec![view.action("Edit Contact", "push", json!({"kind": "contact", "segment": segment, "contact": contact}))];
        kit::key(view, "e");
        actions.push(view.action("Create Contact", "push", new.clone()));
        kit::key(view, "n");
        actions.push(kit::copy(view, "Copy Email Address", email, "Address copied"));
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Remove from Segment", "contact-remove", json!({"id": id, "email": email})));
        actions.push(kit::danger(view, "Delete Contact", "contact-delete", json!({"id": id, "email": email})));
        let gone = contact["unsubscribed"] == true;
        let icon = if gone { kit::icon("circle", "red") } else { kit::icon("checkmark", "green") };
        let accessories = vec![kit::note(if gone { "Unsubscribed" } else { "" })];
        rows.push(Row { id, title: email, subtitle: &full_name(contact), icon, accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(if segment.is_empty() {
            let actions = [kit::refresh(view), view.action("Open Resend", "open", SITE)];
            ui::empty("List.EmptyView", "No Segments", "Contacts are shown by segment. Create one in the Resend dashboard first.", &actions)
        } else {
            let actions = [view.action("Create Contact", "push", new), kit::refresh(view)];
            ui::empty("List.EmptyView", "No Contacts", "This segment is empty.", &actions)
        });
    }
    let segments = kit::array(&screen["segments"]).iter().map(|segment| (text(segment, "id"), or(text(segment, "name"), "Untitled")));
    let segments = view.dropdown("Select Segment", segment, "segment", segments);
    Page::new("Contacts", kit::list(rows, json!({"searchBarPlaceholder": "Search contact", "searchBarAccessory": segments})))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let input = |id: &str, title: &str, value: &str, hint: &str| kit::field("TextField", id, title, screen, json!(value), json!({"placeholder": hint}));
    match text(screen, "kind") {
        "api_keys" => keys(screen, view),
        "domains" => domains(screen, view),
        "records" => records(screen, view),
        "contacts" => contacts(screen, view),
        "key-new" => {
            let actions = vec![view.submit("Create API Key", "key-create", Value::Null), reference(view, "api-keys/create-api-key")];
            let domains = kit::array(&screen["domains"]).iter().map(|domain| json!([kit::id(&domain["id"]), text(domain, "name")]));
            let domains: Value = std::iter::once(json!(["all", "All domains"])).chain(domains).collect();
            let fields = vec![
                input("name", "Name", "", "My app"),
                kit::field("Dropdown", "permission", "Permission", screen, json!("full_access"), json!({"options": [["full_access", "Full access"], ["sending_access", "Sending access"]]})),
                kit::describe("", "Full access: may read and change everything.\nSending access: may only send e-mails."),
                kit::field("Dropdown", "domain_id", "Allowed Domain", screen, json!("all"), json!({"options": domains})),
                kit::describe("", "The domain counts only for keys with sending access."),
            ];
            Page::new("Create API Key", kit::form(fields, actions))
        }
        "domain-new" => {
            let actions = vec![view.submit("Add Domain", "domain-create", Value::Null), reference(view, "domains/create-domain")];
            let regions: Vec<Value> = REGIONS.iter().map(|(value, title)| json!([value, title])).collect();
            let fields = vec![input("name", "Name", "", "updates.example.com"), kit::field("Dropdown", "region", "Region", screen, json!(REGIONS[0].0), json!({"options": regions}))];
            Page::new("Add Domain", kit::form(fields, actions))
        }
        _ => {
            let contact = &screen["contact"];
            let editing = contact.is_object();
            let submit = view.submit(if editing { "Update Contact" } else { "Create Contact" }, "contact-save", Value::Null);
            let mail = if editing { kit::describe("Email", text(contact, "email")) } else { input("email", "Email", "", "jane@example.com") };
            let gone = json!(contact["unsubscribed"] == true);
            let fields = vec![
                mail,
                input("firstName", "First Name", text(contact, "first_name"), "Jane"),
                input("lastName", "Last Name", text(contact, "last_name"), "Doe"),
                kit::field("Checkbox", "unsubscribed", "", screen, gone, json!({"label": "Unsubscribed"})),
            ];
            Page::new(if editing { "Edit Contact" } else { "Create Contact" }, kit::form(fields, vec![submit]))
        }
    }
}

// --- changes ------------------------------------------------------------------------------------

async fn create_key(ctx: &ExtensionContext, api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let name = ui::clean_line(entered(payload, "name"), 200);
    if name.is_empty() {
        return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
    }
    kit::typed(screen, payload);
    let mut body = json!({"name": name, "permission": or(entered(payload, "permission"), "full_access")});
    let domain = entered(payload, "domain_id");
    if body["permission"] == "sending_access" && !domain.is_empty() && domain != "all" {
        body["domain_id"] = json!(domain);
    }
    if !kit::sendable(ctx, screen).await? {
        return Ok(After::Redraw);
    }
    let answer = api.send(Method::POST, "/api-keys", Body::Json(body)).await;
    let answer = kit::sent(screen, answer)?;
    let token = text(&answer, "token");
    if token.is_empty() {
        return Err(Fault::titled("No Token", "Resend made the key but did not send its token. Delete the key and create another one."));
    }
    // The token is never shown, only copied.
    if !kit::confirm(ctx, "Copy Token?", "The key was created. This is the only time its token can be copied.", "Copy").await? {
        return Ok(After::Done("API Key Created".into(), format!("The token of “{name}” was not copied.")));
    }
    let copied = sdk::copy(ctx, token).await.and_then(|reply| ui::checked(reply, "no"));
    let message = if copied.is_ok() { "Its token is on the clipboard.".into() } else { format!("Its token could not be copied. Delete “{name}” and create another key.") };
    Ok(After::Done("API Key Created".into(), message))
}

pub async fn act(ctx: &ExtensionContext, api: &Api, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let id = part(text(data, "id"));
    let name = text(data, if data["email"].is_string() { "email" } else { "name" }).to_owned();
    match verb {
        "segment" => {
            let segment = json!(kit::choice(payload));
            screen["segment"] = segment.clone();
            kit::change(ctx, STORE, move |store| {
                store["segment"] = segment;
                Ok(())
            })
            .await?;
            Ok(After::Reload)
        }
        "key-create" => create_key(ctx, api, payload, screen).await,
        "key-delete" => {
            if !kit::confirm(ctx, "Delete This API Key?", &format!("“{name}” will stop working at once, everywhere it is used."), "Delete").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::DELETE, &format!("/api-keys/{id}"), Body::Empty).await?;
            Ok(After::Changed("API Key Deleted".into(), name))
        }
        "domain-create" => {
            let name = entered(payload, "name").to_lowercase();
            if !name.contains('.') || name.contains(char::is_whitespace) || name.contains('/') || name.contains('@') {
                return Err(kit::invalid(screen, payload, &[("name", "Enter a domain like updates.example.com".into())]));
            }
            kit::typed(screen, payload);
            if !kit::sendable(ctx, screen).await? {
                return Ok(After::Redraw);
            }
            let answer = api.send(Method::POST, "/domains", Body::Json(json!({"name": name, "region": or(entered(payload, "region"), REGIONS[0].0)}))).await;
            let answer = kit::sent(screen, answer)?;
            let next = json!({"kind": "records", "id": kit::id(&answer["id"]), "name": name, "records": kit::objects(&answer["records"])});
            Ok(After::Replace(next, "Domain Added".into(), name))
        }
        "domain-verify" => {
            api.send(Method::POST, &format!("/domains/{id}/verify"), Body::Empty).await?;
            Ok(After::Changed("Verification Started".into(), "Resend sends you an e-mail when it is done.".into()))
        }
        "domain-delete" => {
            if !kit::confirm(ctx, "Delete This Domain?", &format!("“{name}” will be removed from Resend. You can no longer send from it."), "Delete").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::DELETE, &format!("/domains/{id}"), Body::Empty).await?;
            Ok(After::Changed("Domain Deleted".into(), name))
        }
        "contact-remove" => {
            if !kit::confirm(ctx, "Remove from Segment?", &format!("{name} stays in your contacts, but leaves this segment."), "Remove").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::DELETE, &format!("/contacts/{id}/segments/{}", part(text(screen, "segment"))), Body::Empty).await?;
            Ok(After::Changed("Contact Removed from Segment".into(), name))
        }
        "contact-delete" => {
            if !kit::confirm(ctx, "Delete This Contact?", &format!("{name} will be deleted from your account and all segments. This cannot be undone."), "Delete Contact").await? {
                return Ok(After::Redraw);
            }
            api.send(Method::DELETE, &format!("/contacts/{id}"), Body::Empty).await?;
            Ok(After::Changed("Contact Deleted".into(), name))
        }
        _ => {
            let mut body = json!({"first_name": entered(payload, "firstName"), "last_name": entered(payload, "lastName"), "unsubscribed": kit::ticked(payload, "unsubscribed")});
            if screen["contact"].is_object() {
                kit::typed(screen, payload);
                let path = format!("/contacts/{}", part(text(&screen["contact"], "id")));
                api.send(Method::PATCH, &path, Body::Json(body)).await?;
                return Ok(After::Done("Contact Updated".into(), text(&screen["contact"], "email").to_owned()));
            }
            let email = entered(payload, "email").to_owned();
            if !kit::valid_address(&email) {
                return Err(kit::invalid(screen, payload, &[("email", "Enter an e-mail address".into())]));
            }
            kit::typed(screen, payload);
            body["email"] = json!(email);
            body["segments"] = json!([{"id": screen["segment"]}]);
            api.send(Method::POST, "/contacts", Body::Json(body)).await?;
            Ok(After::Done("Contact Created".into(), email))
        }
    }
}
