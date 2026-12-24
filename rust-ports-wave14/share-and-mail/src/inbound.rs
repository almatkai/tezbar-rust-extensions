//! Inbound: domains, their addresses and DNS records, endpoints for incoming mail, and sending.
use crate::kit;
use kit::{array, confirm, copy, danger, is_email, light, note, plural, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://inbound.new/api/v2/";
const NO_KEY: &str = "Add your Inbound API key in the extension settings.";
const KINDS: [(&str, &str); 3] = [("webhook", "Webhook"), ("email", "Email"), ("email_group", "Email Group")];

struct Inbound {
    key: Result<String, Fault>,
}

impl Inbound {
    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        Ok(web::Request::new(method, format!("{API}{path}")).bearer(&self.key.clone()?))
    }

    fn secret(&self) -> &str {
        self.key.as_deref().unwrap_or_default()
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        kit::write(self.request(Method::POST, path)?.body(web::Body::Json(body)), self.secret()).await
    }

    async fn page(&self, path: &str, screen: &mut Value) -> Result<(), Fault> {
        let offset = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        let sign = if path.contains('?') { '&' } else { '?' };
        let request = self.request(Method::GET, &format!("{path}{sign}limit=100&offset={offset}"))?;
        let mut data = kit::read(request, self.secret()).await?;
        let found = kit::rows(&mut data["data"])?;
        let pagination = &data["pagination"];
        let total = pagination["total"].as_u64().unwrap_or(0) as usize;
        let more = pagination["hasMore"].as_bool().unwrap_or(offset + found.len() < total);
        screen["more"] = json!(more && !found.is_empty());
        kit::collect(screen, found);
        Ok(())
    }

    /// Asks, then deletes one thing.
    async fn delete(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (path, detail) = match text(data, "what") {
            "domain" => ("domains", "Its email addresses and their data are deleted with it. This cannot be undone."),
            "address" => ("email-addresses", "It stops receiving mail. This cannot be undone."),
            _ => ("endpoints", "Mail that goes to it is no longer delivered. This cannot be undone."),
        };
        if !confirm(ctx, &format!("Delete {}?", text(data, "name")), detail, "Delete").await? {
            return Ok(After::Redraw);
        }
        let path = format!("{path}/{}", part(&data["id"]));
        kit::write(self.request(Method::DELETE, &path)?, self.secret()).await?;
        Ok(After::Changed(format!("Deleted {}", text(data, "name"))))
    }

    async fn send(&self, ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
        let mail = message(payload)?;
        let to = array(&mail["to"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        let copies = array(&mail["cc"]).len() + array(&mail["bcc"]).len();
        let copies = if copies > 0 { format!(" and {copies} more in copy") } else { String::new() };
        let detail = format!("From {} to {to}{copies}. Subject: {}", text(&mail, "from"), text(&mail, "subject"));
        if !confirm(ctx, "Send this email?", &detail, "Send").await? {
            return Ok(After::Redraw);
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "No random numbers are available, so nothing was sent")?;
        let once: String = random.iter().map(|b| format!("{b:02x}")).collect();
        // With this header the service sends the message once, even if the request reaches it twice.
        let request = self.request(Method::POST, "emails")?.header("Idempotency-Key", once).body(web::Body::Json(mail));
        let sent = kit::write(request, self.secret()).await?;
        Ok(After::Swap(json!({"kind": "sent", "to": to, "id": kit::id(&sent["id"])}), "Email sent".into()))
    }
}

fn part(id: &Value) -> String {
    sdk::encode_component(&kit::id(id))
}

/// The addresses in a comma-separated field.
fn addresses(raw: &str, field: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = raw.split([',', ';', '\n']).map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned).collect();
    match list.iter().find(|a| !is_email(bare(a))) {
        Some(bad) => Err(format!("{field}: “{}” is not an email address", ui::clean_line(bad, 100))),
        None => Ok(list),
    }
}

/// The address in `Name <address>`.
fn bare(raw: &str) -> &str {
    raw.strip_suffix('>').and_then(|r| r.rsplit_once('<')).map_or(raw, |(_, address)| address)
}

/// The message as the service wants it, without empty fields.
fn message(payload: &Value) -> Result<Value, String> {
    let (from, subject) = (kit::typed(payload, "from"), kit::typed(payload, "subject"));
    if !is_email(bare(from)) {
        return Err("Enter the address to send from".into());
    }
    if subject.is_empty() {
        return Err("Enter a subject".into());
    }
    let mut mail = json!({"from": from, "subject": subject});
    for (id, title) in [("to", "To"), ("cc", "CC"), ("bcc", "BCC"), ("replyTo", "Reply To")] {
        let list = addresses(kit::typed(payload, id), title)?;
        if !list.is_empty() {
            mail[id] = json!(list);
        }
    }
    if mail["to"].is_null() {
        return Err("Enter at least one recipient".into());
    }
    for id in ["text", "html"] {
        if !kit::typed(payload, id).is_empty() {
            mail[id] = json!(text(&payload["formValues"], id));
        }
    }
    if mail["text"].is_null() && mail["html"].is_null() {
        return Err("Enter a text or an HTML body".into());
    }
    Ok(mail)
}

/// The request for a new endpoint of the chosen kind.
fn endpoint(kind: &str, payload: &Value) -> Result<Value, String> {
    let name = kit::typed(payload, "name");
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let whole = |id: &str, title: &str, max: u32| {
        let number = kit::typed(payload, id).parse::<u32>().ok().filter(|n| *n <= max);
        number.ok_or_else(|| format!("{title} must be a whole number up to {max}"))
    };
    let mut config = match kind {
        "webhook" => {
            let url = web::safe_link(kit::typed(payload, "url")).ok_or("Enter the web address of the webhook")?;
            let timeout = whole("timeout", "Timeout", 300)?.max(1);
            json!({"url": url, "timeout": timeout, "retryAttempts": whole("retryAttempts", "Retries", 10)?})
        }
        "email" => {
            let to = kit::typed(payload, "forwardTo");
            if !is_email(to) {
                return Err("Enter the address to forward to".into());
            }
            json!({"forwardTo": to})
        }
        _ => {
            let mut emails = addresses(kit::typed(payload, "emails"), "Addresses")?;
            let mut seen = vec![];
            emails.retain(|e| !seen.contains(&e.to_lowercase()) && { seen.push(e.to_lowercase()); true });
            if emails.is_empty() || emails.len() > 50 {
                return Err("Enter 1 to 50 addresses".into());
            }
            json!({"emails": emails})
        }
    };
    if kind != "webhook" {
        for id in ["senderName", "subjectPrefix"] {
            if !kit::typed(payload, id).is_empty() {
                config[id] = json!(kit::typed(payload, id));
            }
        }
        config["includeAttachments"] = json!(payload["formValues"]["includeAttachments"] == true);
    }
    let mut body = json!({"name": name, "type": kind, "config": config});
    if !kit::typed(payload, "description").is_empty() {
        body["description"] = json!(kit::typed(payload, "description"));
    }
    Ok(body)
}

impl App for Inbound {
    fn home(&self, command: &str) -> Value {
        json!({"kind": match command {
            "endpoints" => "endpoints",
            "send-email" => "compose",
            _ => "domains",
        }})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let domain = part(&screen["domain"]["id"]);
        match text(screen, "kind") {
            "domains" => self.page("domains", screen).await,
            "endpoints" => self.page("endpoints", screen).await,
            "addresses" => self.page(&format!("email-addresses?domainId={domain}"), screen).await,
            "dns" => {
                let mut data = kit::read(self.request(Method::GET, &format!("domains/{domain}/dns-records"))?, self.secret()).await?;
                screen["rows"] = json!(kit::rows(&mut data["records"])?);
                Ok(())
            }
            // The form needs no request, but a missing key should show before anything is typed.
            "compose" => self.key.clone().map(|_| ()),
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "domains" | "endpoints" | "addresses" | "dns" => draw_list(screen, view),
            "new-domain" => {
                let actions = vec![view.submit("Add Domain", "add-domain", Value::Null)];
                let field = kit::field("TextField", "domain", "Domain", json!({"placeholder": "example.com", "required": true}));
                ("Add Domain".into(), kit::form("Add Domain", vec![field], actions))
            }
            "new-address" => {
                let actions = vec![view.submit("Add Email Address", "add-address", screen["domain"].clone())];
                let fields = vec![
                    kit::field("TextField", "address", "Name", json!({"placeholder": "hello", "required": true})),
                    kit::describe("Domain", &format!("@{}", text(&screen["domain"], "domain"))),
                ];
                ("Add Email Address".into(), kit::form("Add Email Address", fields, actions))
            }
            "new-endpoint" => draw_endpoint_form(screen, view),
            "sent" => {
                let mut actions = vec![view.action("Send Another Email", "again", Value::Null)];
                if !text(screen, "id").is_empty() {
                    actions.push(copy(view, "Copy Email ID", text(screen, "id"), "ID copied"));
                }
                ("Email Sent".into(), kit::page(&format!("# Email sent\n\nTo {}", ui::escape_markdown(text(screen, "to"))), actions))
            }
            _ => {
                let actions = vec![view.submit("Send Email", "send", Value::Null)];
                let line = |id: &str, title: &str, hint: &str, required: bool| kit::field("TextField", id, title, json!({"placeholder": hint, "required": required}));
                let fields = vec![
                    line("from", "From", "Name <hello@example.com>", true),
                    line("to", "To", "Separate several addresses with commas", true),
                    line("subject", "Subject", "", true),
                    kit::field("TextArea", "text", "Text", json!({"placeholder": "Plain text. Fill in this, the HTML, or both."})),
                    kit::field("TextArea", "html", "HTML", json!({"placeholder": "<p>Hello</p>"})),
                    line("cc", "CC", "Optional", false),
                    line("bcc", "BCC", "Optional", false),
                    line("replyTo", "Reply To", "Optional", false),
                ];
                ("Send Email".into(), kit::form("Send Email", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "delete" => self.delete(ctx, &data).await,
            "send" => self.send(ctx, payload).await,
            "again" => Ok(After::Swap(json!({"kind": "compose"}), String::new())),
            "add-domain" => {
                let domain = kit::typed(payload, "domain").to_lowercase();
                if !domain.contains('.') || domain.contains(['/', ' ', '@']) {
                    return Err("Enter a domain such as example.com".into());
                }
                self.post("domains", json!({"domain": domain})).await?;
                Ok(After::Done(format!("Added {domain}")))
            }
            "add-address" => {
                let address = format!("{}@{}", kit::typed(payload, "address"), text(&data, "domain"));
                if !is_email(&address) {
                    return Err("Enter only the part before the @".into());
                }
                self.post("email-addresses", json!({"domainId": data["id"], "address": address})).await?;
                Ok(After::Done(format!("Added {address}")))
            }
            "add-endpoint" => {
                let body = endpoint(chosen_kind(screen), payload)?;
                self.post("endpoints", body).await?;
                Ok(After::Done("Endpoint created".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn chosen_kind(screen: &Value) -> &'static str {
    KINDS.iter().find(|k| screen["type"] == k.0).map_or("webhook", |k| k.0)
}

fn draw_endpoint_form(screen: &Value, view: &mut View) -> (String, Value) {
    let kind = chosen_kind(screen);
    let actions = vec![view.submit("Create Endpoint", "add-endpoint", Value::Null)];
    let line = |id: &str, title: &str, hint: &str, required: bool| kit::field("TextField", id, title, json!({"placeholder": hint, "required": required}));
    let number = |id: &str, title: &str, value: &str| kit::field("TextField", id, title, json!({"defaultValue": value, "required": true}));
    let mut fields = vec![
        line("name", "Name", "Support inbox", true),
        kit::switch(view, "type", "Type", kind, json!(KINDS)),
        line("description", "Description", "Optional", false),
    ];
    match kind {
        "webhook" => fields.extend([
            line("url", "URL", "https://example.com/hook", true),
            number("timeout", "Timeout in Seconds", "30"),
            number("retryAttempts", "Retries", "3"),
        ]),
        "email" => fields.push(line("forwardTo", "Forward To", "me@example.com", true)),
        _ => fields.push(kit::field("TextArea", "emails", "Addresses", json!({"placeholder": "Separated by commas, up to 50", "required": true}))),
    }
    if kind != "webhook" {
        fields.push(line("senderName", "Sender Name", "Optional", false));
        fields.push(line("subjectPrefix", "Subject Prefix", "Optional", false));
        fields.push(kit::field("Checkbox", "includeAttachments", "Attachments", json!({"label": "Forward attachments", "defaultValue": true})));
    }
    ("Create Endpoint".into(), kit::form("Create Endpoint", fields, actions))
}

fn draw_list(screen: &Value, view: &mut View) -> (String, Value) {
    let (kind, domain) = (text(screen, "kind"), &screen["domain"]);
    let again = refresh(view);
    let add = match kind {
        "domains" => vec![view.action("Add Domain", "push", json!({"kind": "new-domain"}))],
        "addresses" => vec![view.action("Add Email Address", "push", json!({"kind": "new-address", "domain": domain}))],
        "endpoints" => vec![view.action("Create Endpoint", "push", json!({"kind": "new-endpoint"}))],
        _ => vec![],
    };
    let mut common = add;
    common.push(again);
    let rows = array(&screen["rows"]);
    let mut children: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| match kind {
            "domains" => domain_row(row, view, &common),
            "addresses" => address_row(row, view, &common),
            "endpoints" => endpoint_row(row, view, &common),
            _ => record_row(index, row, domain, view, &common),
        })
        .collect();
    let (title, empty, hint) = match kind {
        "domains" => ("Domains".to_owned(), "No Domains", "Add a domain to receive mail on it."),
        "addresses" => (text(domain, "domain").to_owned(), "No Email Addresses", "Add an address to this domain."),
        "endpoints" => ("Endpoints".to_owned(), "No Endpoints", "An endpoint says where incoming mail goes."),
        _ => (format!("{}: DNS Records", text(domain, "domain")), "No DNS Records Yet", "Refresh in a moment."),
    };
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", empty, hint, &common));
    }
    (title, kit::list(children, json!({"searchBarPlaceholder": "Filter", "pagination": {"hasMore": screen["more"] == true}})))
}

fn remove(view: &mut View, title: &str, what: &str, id: &Value, name: &str) -> String {
    danger(view, title, "delete", json!({"what": what, "id": id, "name": name}))
}

fn domain_row(row: &Value, view: &mut View, common: &[String]) -> Value {
    let name = text(row, "domain");
    let domain = json!({"id": row["id"], "domain": name});
    let mut actions = vec![
        view.action("View Email Addresses", "push", json!({"kind": "addresses", "domain": domain})),
        view.action("View DNS Records", "push", json!({"kind": "dns", "domain": domain})),
    ];
    actions.extend_from_slice(common);
    actions.push(remove(view, "Delete Domain", "domain", &row["id"], name));
    let verified = row["status"] == "verified";
    let count = row["stats"]["totalEmailAddresses"].as_u64().unwrap_or(0) as usize;
    let accessories = vec![
        note(plural(count, "email")),
        note(kit::stamp(text(row, "updatedAt"))),
        light(if verified { "Active" } else { "Inactive" }, verified),
    ];
    kit::row(&kit::id(&row["id"]), name, "", accessories, actions)
}

fn address_row(row: &Value, view: &mut View, common: &[String]) -> Value {
    let address = text(row, "address");
    let mut actions = vec![copy(view, "Copy Email Address", address, "Address copied")];
    actions.extend_from_slice(common);
    actions.push(remove(view, "Delete Email Address", "address", &row["id"], address));
    let routing = &row["routing"];
    let route = match text(routing, "type") {
        "" | "none" => "Store in Inbound".to_owned(),
        kind if text(routing, "name").is_empty() => kind.to_owned(),
        kind => format!("{kind}: {}", text(routing, "name")),
    };
    kit::row(&kit::id(&row["id"]), address, "", vec![note(route)], actions)
}

fn endpoint_row(row: &Value, view: &mut View, common: &[String]) -> Value {
    let (name, config, kind) = (text(row, "name"), &row["config"], text(row, "type"));
    let group = if array(&row["groupEmails"]).is_empty() { array(&config["emails"]) } else { array(&row["groupEmails"]) };
    let target = match kind {
        "webhook" => text(config, "url").to_owned(),
        "email" => text(config, "forwardTo").to_owned(),
        _ => group.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
    };
    let mut actions = vec![copy(view, "Copy Target", &target, "Target copied")];
    actions.extend_from_slice(common);
    actions.push(remove(view, "Delete Endpoint", "endpoint", &row["id"], name));
    let title = KINDS.iter().find(|k| k.0 == kind).map_or(kind, |k| k.1);
    let active = row["isActive"] == true;
    let sent = row["deliveryStats"]["total"].as_u64().unwrap_or(0);
    let accessories = vec![note(format!("{sent} delivered")), tag(title, "blue"), light(if active { "Active" } else { "Inactive" }, active)];
    kit::row(&kit::id(&row["id"]), name, &target, accessories, actions)
}

fn record_row(index: usize, row: &Value, domain: &Value, view: &mut View, common: &[String]) -> Value {
    let (name, root) = (text(row, "name"), text(domain, "domain"));
    let short = name.strip_suffix(root).map(|n| n.trim_end_matches('.')).filter(|_| !root.is_empty()).unwrap_or(name);
    let short = if short.is_empty() { "@" } else { short };
    let mut actions = vec![
        copy(view, "Copy Value", text(row, "value"), "Value copied"),
        copy(view, "Copy Name", short, "Name copied"),
        view.action("Open in Browser", "open", format!("https://inbound.new/emails/{}", part(&domain["id"]))),
    ];
    actions.extend_from_slice(common);
    kit::row(&format!("record-{index}"), short, text(row, "value"), vec![tag(text(row, "recordType"), "blue")], actions)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Inbound { key: kit::key(payload, "api_key", NO_KEY) }, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(values: Value) -> Value {
        json!({"formValues": values})
    }

    #[test]
    fn messages_leave_out_empty_fields() {
        let good = json!({"from": "Я <a@b.co>", "to": "c@d.co, e@f.co", "subject": "Тема 🙂", "text": " hi ", "html": "", "cc": " "});
        let expected = json!({"from": "Я <a@b.co>", "to": ["c@d.co", "e@f.co"], "subject": "Тема 🙂", "text": " hi "});
        assert_eq!(message(&form(good.clone())), Ok(expected));
        for (id, bad, words) in [
            ("from", "nobody", "send from"),
            ("to", "", "recipient"),
            ("to", "a@b.co, nobody", "nobody"),
            ("subject", " ", "subject"),
            ("text", "", "body"),
            ("bcc", "x", "BCC"),
        ] {
            let mut values = good.clone();
            values[id] = json!(bad);
            assert!(message(&form(values)).is_err_and(|e| e.contains(words)), "{id}: {bad}");
        }
    }

    #[test]
    fn endpoints_have_the_shape_of_their_kind() {
        let hook = json!({"name": "n", "url": "https://x.example/h", "timeout": "30", "retryAttempts": "0"});
        let made = endpoint("webhook", &form(hook.clone())).unwrap();
        assert_eq!(made, json!({"name": "n", "type": "webhook", "config": {"url": "https://x.example/h", "timeout": 30, "retryAttempts": 0}}));
        for (id, bad) in [("url", "ftp://x"), ("timeout", "301"), ("timeout", "-1"), ("retryAttempts", "11"), ("name", "")] {
            let mut values = hook.clone();
            values[id] = json!(bad);
            assert!(endpoint("webhook", &form(values)).is_err(), "{id}: {bad}");
        }
        let mail = endpoint("email", &form(json!({"name": "n", "forwardTo": "a@b.co", "senderName": "S", "includeAttachments": true}))).unwrap();
        assert_eq!(mail["config"], json!({"forwardTo": "a@b.co", "senderName": "S", "includeAttachments": true}));
        let group = endpoint("email_group", &form(json!({"name": "n", "emails": "a@b.co, A@B.co\nc@d.co"}))).unwrap();
        assert_eq!(group["config"], json!({"emails": ["a@b.co", "c@d.co"], "includeAttachments": false}));
        let many = (0..51).map(|n| format!("a{n}@b.co")).collect::<Vec<_>>().join(",");
        assert!(endpoint("email_group", &form(json!({"name": "n", "emails": many}))).is_err());
    }

    #[test]
    fn damaged_rows_still_draw() {
        for kind in ["domains", "addresses", "endpoints", "dns"] {
            draw_list(&json!({"kind": kind, "rows": [{}, null, {"id": 1, "config": []}]}), &mut View::default());
        }
    }
}
