//! Masked addresses of a Fastmail account, through JMAP.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SESSION: &str = "https://api.fastmail.com/jmap/session";
const CORE: &str = "urn:ietf:params:jmap:core";
const MASKED: &str = "https://www.fastmail.com/dev/maskedemail";
const TOKENS: (&str, &str) = ("Open Fastmail Tokens", "https://app.fastmail.com/settings/security/tokens");
const SERVICE: &str = "Fastmail";
const STATES: [(&str, &str, &str); 4] =
    [("enabled", "Active", "green"), ("pending", "Pending", "yellow"), ("disabled", "Blocked", "orange"), ("deleted", "Deleted", "red")];

struct Client {
    token: String,
    api: String,
    account: String,
}

fn no_access() -> Fault {
    Fault::setup("No Access to Masked Email", "The token is valid but may not use masked email. Create one with the Masked Email scope.", Some(TOKENS))
}

/// The address for requests and the account, from the session description.
fn endpoint(session: &Value) -> Result<(String, String), Fault> {
    let account = text(&session["primaryAccounts"], MASKED);
    if account.is_empty() {
        return Err(no_access());
    }
    // The token must not go to any other server.
    let api = url::Url::parse(text(session, "apiUrl"))
        .ok()
        .filter(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| host == "fastmail.com" || host.ends_with(".fastmail.com")))
        .ok_or_else(|| Fault::titled("Unreadable Answer", "Fastmail did not say where to send requests. Try again later."))?;
    Ok((api.into(), account.into()))
}

impl Client {
    async fn open(token: &str) -> Result<Self, Fault> {
        if token.is_empty() {
            return Err(Fault::setup("Add Your Fastmail Token", "Create an API token with the Masked Email scope in Fastmail and paste it in the extension settings.", Some(TOKENS)));
        }
        let reply = kit::read(|| Request::get(SESSION).bearer(token)).await?;
        if reply.status == 401 {
            return Err(Fault::setup("Token Refused", "Fastmail did not accept the API token. Check it in the extension settings.", Some(TOKENS)));
        }
        let (api, account) = endpoint(&kit::judge(reply, SERVICE)?)?;
        Ok(Self { token: token.into(), api, account })
    }

    fn request(&self, method: &str, mut arguments: Value) -> Request {
        arguments["accountId"] = json!(self.account);
        let body = json!({"using": [CORE, MASKED], "methodCalls": [[method, arguments, "0"]]});
        Request::post(self.api.as_str(), body).bearer(&self.token)
    }

    async fn all(&self) -> Result<Value, Fault> {
        let reply = kit::read(|| self.request("MaskedEmail/get", json!({"ids": null}))).await?;
        Ok(result(&kit::judge(reply, SERVICE)?)?["list"].clone())
    }

    async fn set(&self, arguments: Value) -> Result<Value, Fault> {
        result(&kit::judge(kit::write(self.request("MaskedEmail/set", arguments)).await?, SERVICE)?)
    }

    async fn create(&self, wish: &Wish) -> Result<String, Fault> {
        let mut new = json!({"state": "pending", "description": wish.description, "forDomain": wish.domain});
        if !wish.prefix.is_empty() {
            new["emailPrefix"] = json!(wish.prefix);
        }
        let answer = self.set(json!({"create": {"new": new}})).await?;
        let email = ui::clean_line(text(&answer["created"]["new"], "email"), 320);
        if email.contains('@') { Ok(email) } else { Err(refusal(&answer["notCreated"]["new"])) }
    }

    async fn change(&self, id: &str, state: &str) -> Result<(), Fault> {
        let answer = self.set(json!({"update": {id: {"state": state}}})).await?;
        if answer["updated"].as_object().is_some_and(|done| done.contains_key(id)) {
            return Ok(());
        }
        Err(refusal(&answer["notUpdated"][id]))
    }
}

/// The arguments of the only method answer.
fn result(answer: &Value) -> Result<Value, Fault> {
    let first = &answer["methodResponses"][0];
    if first[0] == "error" {
        return Err(if first[1]["type"] == "forbidden" { no_access() } else { refusal(&first[1]) });
    }
    Ok(first[1].clone())
}

fn refusal(error: &Value) -> Fault {
    let reason = [text(error, "description"), text(error, "type")].into_iter().find(|part| !part.is_empty()).unwrap_or("Fastmail gave no reason");
    let reason = if reason == "rateLimit" { "Too many addresses were created. Try again later" } else { reason };
    Fault::titled("Fastmail Refused This", ui::clean_line(reason, 300))
}

struct Wish {
    prefix: String,
    description: String,
    domain: String,
}

fn prefix(raw: &str) -> Result<String, String> {
    let prefix = raw.trim().to_lowercase();
    if prefix.len() > 64 || !prefix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return Err("The prefix may have at most 64 characters: a-z, 0-9 and _".into());
    }
    Ok(prefix)
}

/// `shop.example` and `https://shop.example/cart` both become `https://shop.example`.
fn origin(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    url::Url::parse(&full)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some_and(|host| host.contains('.')))
        .map(|url| url.origin().ascii_serialization())
        .ok_or_else(|| "Enter a website such as shop.example".into())
}

fn entry(raw: &Value) -> Option<Value> {
    let email = ui::clean_line(text(raw, "email"), 320);
    let id = text(raw, "id");
    if email.is_empty() || id.is_empty() {
        return None;
    }
    Some(json!({
        "id": id, "email": email, "state": text(raw, "state"),
        "domain": ui::clean_line(text(raw, "forDomain"), 300), "description": ui::clean_line(text(raw, "description"), 500),
        "created": text(raw, "createdAt"), "last": text(raw, "lastMessageAt"), "by": ui::clean_line(text(raw, "createdBy"), 200),
    }))
}

fn rank(state: &str) -> usize {
    STATES.iter().position(|(name, ..)| *name == state).unwrap_or(STATES.len())
}

/// Usable addresses first, and the newest first among them.
fn sort(entries: &mut [Value]) {
    let time = |entry: &Value| DateTime::parse_from_rfc3339(text(entry, "created")).map(|at| at.timestamp()).unwrap_or_default();
    entries.sort_by_key(|entry| (rank(text(entry, "state")), -time(entry)));
}

struct Masks {
    token: String,
    prefix: String,
    creating: bool,
}

impl App for Masks {
    fn home(&self, _payload: &Value) -> Value {
        if self.creating { json!({"kind": "form"}) } else { json!({"kind": "list", "server": true, "query": "", "filter": "all"}) }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "form" {
            // Without a token the form would only lead to an error at the end.
            return if self.token.is_empty() { Client::open("").await.map(|_| ()) } else { Ok(()) };
        }
        if screen["searching"] == true && screen["entries"].is_array() {
            return Ok(());
        }
        let list = Client::open(&self.token).await?.all().await?;
        let mut entries: Vec<Value> = kit::array(&list).iter().filter_map(entry).collect();
        sort(&mut entries);
        screen["entries"] = json!(entries);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "form" { self.form(screen, view) } else { list(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => {
                let typed = |name: &str| text(&payload["formValues"], name).to_owned();
                let (prefix, domain) = (prefix(&typed("prefix")), origin(&typed("domain")));
                let errors: Vec<(&str, String)> =
                    [("prefix", &prefix), ("domain", &domain)].into_iter().filter_map(|(field, value)| Some((field, value.as_ref().err()?.clone()))).collect();
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                let wish = Wish { prefix: prefix?, description: ui::clean_line(&typed("description"), 500), domain: domain? };
                let email = Client::open(&self.token).await?.create(&wish).await?;
                *screen = json!({"kind": "form", "made": email});
                // The address exists now. It stays on screen even when the clipboard is busy.
                Ok(match sdk::copy(ctx, &email).await {
                    Ok(_) => After::Said("Masked Email Copied".into(), email),
                    Err(_) => After::Redraw,
                })
            }
            "another" => {
                *screen = json!({"kind": "form"});
                Ok(After::Redraw)
            }
            "filter" => {
                screen["filter"] = payload["formValues"]["value"].clone();
                Ok(After::Redraw)
            }
            "state" => {
                let (id, email, state) = (text(&data, "id"), text(&data, "email"), text(&data, "state"));
                if state == "deleted" {
                    let question = format!("Mail to {email} will bounce. You can restore the address later.");
                    if !kit::confirm(ctx, "Delete this masked email?", &question, "Delete").await? {
                        return Ok(After::Stay);
                    }
                }
                Client::open(&self.token).await?.change(id, state).await?;
                let said = match state {
                    "deleted" => "Masked Email Deleted",
                    "disabled" => "Masked Email Blocked",
                    _ => "Masked Email Active",
                };
                Ok(After::Changed(said.into(), email.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Masks {
    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let made = text(screen, "made");
        if !made.is_empty() {
            let markdown = format!("# {}\n\nThe address is ready. It stays pending until the first mail arrives. Fastmail deletes it when no mail arrives within 24 hours.", ui::escape_markdown(made));
            let actions = vec![kit::copy(view, "Copy Address", made, "Copied the address"), view.action("Create Another", "another", Value::Null)];
            return Page::new("Masked Email Created", kit::detail(&markdown, &[], actions));
        }
        let create = view.submit("Create Masked Email", "create", Value::Null);
        // A broken default would make every attempt fail, so it is shown to be corrected.
        let fields = vec![
            kit::field("TextField", "description", "Description", screen, json!(""), json!({"placeholder": "What is it for?"})),
            kit::field("TextField", "domain", "Website", screen, json!(""), json!({"placeholder": "shop.example"})),
            kit::field("TextField", "prefix", "Prefix", screen, json!(self.prefix), json!({"placeholder": "Optional", "info": "The address starts with this. Only a-z, 0-9 and _"})),
        ];
        Page::new("Create Masked Email", kit::form(fields, vec![create]))
    }
}

fn list(screen: &Value, view: &mut View) -> Page {
    let (query, filter) = (text(screen, "query"), text(screen, "filter"));
    let filter = if filter.is_empty() { "all" } else { filter };
    let options = [("all", "All")].into_iter().chain(STATES.iter().map(|(state, name, _)| (*state, *name)));
    let dropdown = view.dropdown("Filter by status", filter, "filter", options);
    let fitting: Vec<&Value> = kit::array(&screen["entries"])
        .iter()
        .filter(|e| filter == "all" || text(e, "state") == filter)
        .filter(|e| kit::matches(query, &[text(e, "email"), text(e, "description"), text(e, "domain")]))
        .collect();
    let refresh = kit::refresh(view);
    let rows: Vec<Value> = fitting.iter().take(kit::ROWS).map(|entry| row(entry, &refresh, view)).collect();
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No Masked Emails", "Nothing fits the search and the filter.", &[refresh])]
    } else if fitting.len() > kit::ROWS {
        vec![ui::section(&format!("First {} of {}. Type to narrow down.", kit::ROWS, fitting.len()), rows)]
    } else {
        rows
    };
    let mut root = kit::list(children, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search masked emails"}));
    root["props"]["searchBarAccessory"] = dropdown;
    Page::new("Masked Emails", root)
}

fn row(entry: &Value, refresh: &str, view: &mut View) -> Value {
    let (id, email, state) = (text(entry, "id"), text(entry, "email"), text(entry, "state"));
    let (_, name, color) = STATES.get(rank(state)).copied().unwrap_or((state, "Unknown", "secondary"));
    let change = |to: &str| json!({"id": id, "email": email, "state": to});
    let mut actions = vec![kit::copy(view, "Copy Address", email, "Copied the address")];
    match state {
        "deleted" => actions.push(view.action("Restore", "state", change("enabled"))),
        "disabled" => actions.push(view.action("Unblock", "state", change("enabled"))),
        _ => actions.push(view.action("Block", "state", change("disabled"))),
    }
    if state != "pending" {
        actions.push(view.action("Open in Fastmail", "open", format!("https://app.fastmail.com/settings/masked/{}", sdk::encode_component(id))));
    }
    if state != "deleted" {
        actions.push(kit::danger(view, "Delete", "state", change("deleted")));
    }
    actions.push(refresh.to_owned());
    let last = kit::moment(text(entry, "last"), "%-d %b %Y");
    let mut accessories = vec![kit::note(if last.is_empty() { String::new() } else { format!("Last mail {last}") })];
    accessories.push(kit::tag(name, color));
    let subtitle = [text(entry, "description"), text(entry, "domain"), text(entry, "by")].into_iter().find(|part| !part.is_empty()).unwrap_or_default();
    Row { id, title: email, subtitle, icon: kit::icon("envelope", color), accessories, actions, ..Row::default() }.build()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let token = text(preferences, "api_token").trim();
    let saved = text(preferences, "create_prefix").trim();
    if command != "create-quick" {
        let app = Masks { token: token.into(), prefix: ui::clean_line(saved, 200), creating: command == "create" };
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let prefix = prefix(saved).map_err(|error| format!("Default Prefix in the extension settings: {error}"))?;
    let wish = Wish { prefix, description: String::new(), domain: String::new() };
    let email = Client::open(token).await?.create(&wish).await?;
    if sdk::copy(ctx, &email).await.is_err() {
        return Ok(sdk::no_view(&format!("Created {email}, but it could not be copied")));
    }
    Ok(sdk::no_view(&format!("Copied {email}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_and_websites() {
        assert_eq!(prefix(" Shop_1 "), Ok("shop_1".into()));
        assert_eq!(prefix(""), Ok(String::new()));
        for bad in ["a-b", "имя", "😀", &"a".repeat(65)] {
            assert!(prefix(bad).is_err(), "{bad}");
        }
        assert_eq!(origin("shop.example/cart?x=1"), Ok("https://shop.example".into()));
        assert_eq!(origin("http://shop.example:8080/a"), Ok("http://shop.example:8080".into()));
        assert_eq!(origin(" "), Ok(String::new()));
        assert!(origin("shop").is_err() && origin("ftp://a.example").is_err());
    }

    #[test]
    fn the_token_only_goes_to_fastmail() {
        let session = |api: &str| json!({"apiUrl": api, "primaryAccounts": {MASKED: "u1"}});
        assert_eq!(endpoint(&session("https://api.fastmail.com/jmap/api/")).unwrap().1, "u1");
        for bad in ["https://evil.example/", "https://notfastmail.com/", "http://api.fastmail.com/", ""] {
            assert!(endpoint(&session(bad)).is_err(), "{bad}");
        }
        assert_eq!(endpoint(&json!({})).unwrap_err().title, "No Access to Masked Email");
    }

    #[test]
    fn active_and_new_addresses_come_first() {
        let of = |id: &str, state: &str, created: &str| json!({"id": id, "state": state, "created": created});
        let mut list = [of("a", "deleted", "2026-01-05T00:00:00Z"), of("b", "enabled", "2025-01-01T00:00:00Z"), of("c", "enabled", "2026-01-01T00:00:00Z"), of("d", "odd", ""), of("e", "pending", "")];
        sort(&mut list);
        assert_eq!(list.iter().map(|e| text(e, "id")).collect::<String>(), "cbead");
    }

    #[test]
    fn refusals_say_why() {
        assert_eq!(result(&json!({"methodResponses": [["error", {"type": "forbidden"}, "0"]]})).unwrap_err().title, "No Access to Masked Email");
        for odd in [json!([]), json!("x"), json!(null), json!({"methodResponses": []}), json!({"methodResponses": [["x"]]})] {
            assert!(result(&odd).is_ok_and(|answer| answer.is_null()), "{odd}");
        }
        assert!(refusal(&json!({"type": "rateLimit"})).message.contains("later"));
        assert!(refusal(&Value::Null).message.contains("no reason"));
    }
}
