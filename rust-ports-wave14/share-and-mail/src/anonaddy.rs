//! Addy: creates aliases by hand, by default settings or with AI, manages them, and builds the
//! address that sends mail from an alias. Works with addy.io and with one's own server.
use crate::kit;
use kit::{array, confirm, copy, danger, hide, is_email, note, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const NO_KEY: &str = "Add your Addy API key in the extension settings. You create one on the Addy website under Settings, API Keys.";
const FORMATS: [(&str, &str); 4] =
    [("custom", "Custom"), ("random_characters", "Random Characters"), ("random_words", "Random Words"), ("uuid", "UUID")];
const FILTERS: [(&str, &str); 4] = [("all", "All"), ("active", "Active"), ("inactive", "Inactive"), ("deleted", "Deleted")];
const SECTIONS: [&str; 4] = ["Pinned", "Active", "Inactive", "Deleted"];
/// 100 aliases each. More would take too long to fetch at once.
const PAGES: u64 = 20;

struct Addy {
    api: Result<String, Fault>,
    key: Result<String, Fault>,
    close: bool,
}

/// The address of the API, on addy.io or on the server from the settings.
fn api(payload: &Value) -> Result<String, Fault> {
    let raw = text(&payload["preferences"], "endpoint").trim();
    let raw = if raw.is_empty() { "https://app.addy.io" } else { raw };
    let link = web::safe_link(raw).ok_or_else(|| Fault::setup("The Custom URL is not a web address. Correct it in the extension settings."))?;
    Ok(format!("{}/api/v1/", link.trim_end_matches('/')))
}

/// What the list needs of an alias.
fn slim(alias: &Value) -> Value {
    let recipients: Vec<&str> = array(&alias["recipients"]).iter().filter_map(|r| r["email"].as_str()).collect();
    let count = |name: &str| alias[name].as_u64().unwrap_or(0);
    json!({
        "id": kit::id(&alias["id"]), "email": text(alias, "email"), "description": text(alias, "description"),
        "active": alias["active"] == true, "pinned": alias["pinned"] == true, "deleted": alias["deleted_at"].is_string(),
        "mail": format!("{} forwarded, {} blocked", count("emails_forwarded"), count("emails_blocked")),
        "sent": format!("{} replied, {} sent", count("emails_replied"), count("emails_sent")), "recipients": recipients,
    })
}

/// The index in `SECTIONS`. Pinned aliases only have their own section while nothing is filtered.
fn section(alias: &Value, filter: &str) -> usize {
    match (alias["deleted"] == true, alias["active"] == true) {
        (true, _) => 3,
        _ if filter == "all" && alias["pinned"] == true => 0,
        (_, true) => 1,
        _ => 2,
    }
}

/// The address that makes Addy send a message to `recipient` from the alias.
fn send_from(alias: &str, recipient: &str) -> Option<String> {
    if !is_email(alias) || !is_email(recipient) {
        return None;
    }
    let ((local, domain), (user, host)) = (alias.split_once('@')?, recipient.split_once('@')?);
    Some(format!("{local}+{user}={host}@{domain}"))
}

fn shared(options: &Value, domain: &str) -> bool {
    array(&options["sharedDomains"]).iter().any(|d| d == domain)
}

/// The default format, or random characters where a name of one's own would be needed.
fn default_format(options: &Value) -> &str {
    match text(options, "defaultAliasFormat") {
        "" | "custom" => "random_characters",
        format => format,
    }
}

/// The name and the description in the answer of an AI, checked against what Addy accepts.
fn suggestion(answer: &str) -> Result<(String, String), String> {
    let wrong = "The AI did not answer with a usable name. Describe the purpose in other words.";
    let object = answer.find('{').zip(answer.rfind('}')).and_then(|(start, end)| answer.get(start..=end)).ok_or(wrong)?;
    let object: Value = serde_json::from_str(object).map_err(|_| wrong)?;
    let name = text(&object, "local_part").trim().to_lowercase();
    let fine = (3..=20).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !fine || name.starts_with('-') || name.ends_with('-') {
        return Err(wrong.into());
    }
    Ok((name, ui::clean_line(text(&object, "description"), 200)))
}

impl Addy {
    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        let url = format!("{}{path}", self.api.clone()?);
        let own = url.starts_with("http://");
        let mut request = web::Request::new(method, url).bearer(&self.key.clone()?);
        request.allow_http = own;
        Ok(request.header("Accept", "application/json").header("X-Requested-With", "XMLHttpRequest"))
    }

    fn secret(&self) -> &str {
        self.key.as_deref().unwrap_or_default()
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::read(self.request(Method::GET, path)?, self.secret()).await
    }

    async fn change(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        let body = if body.is_null() { web::Body::Empty } else { web::Body::Json(body) };
        kit::write(self.request(method, path)?.body(body), self.secret()).await
    }

    async fn options(&self) -> Result<Value, Fault> {
        let options = self.get("domain-options").await?;
        if text(&options, "defaultAliasDomain").is_empty() && array(&options["data"]).is_empty() {
            return Err("Addy returned no domains for aliases".into());
        }
        Ok(options)
    }

    /// All aliases, and whether there are more than this extension fetches.
    async fn aliases(&self) -> Result<(Vec<Value>, bool), Fault> {
        let (mut all, mut page) = (vec![], 1);
        loop {
            let path = format!("aliases?page%5Bnumber%5D={page}&page%5Bsize%5D=100&with=recipients&filter%5Bdeleted%5D=with");
            let mut data = self.get(&path).await?;
            all.extend(kit::rows(&mut data["data"])?.iter().map(slim));
            let last = data["meta"]["last_page"].as_u64().unwrap_or(1);
            if page >= last || page >= PAGES {
                return Ok((all, page < last));
            }
            page += 1;
        }
    }

    async fn create(&self, body: Value) -> Result<String, Fault> {
        let made = self.change(Method::POST, "aliases", body).await?;
        let email = text(&made["data"], "email");
        if email.is_empty() {
            return Err("Addy did not return the new address. Look at your aliases before trying again.".into());
        }
        Ok(email.to_owned())
    }

    /// Creates an alias with the default domain and format.
    async fn generate(&self) -> Result<String, Fault> {
        let options = self.options().await?;
        self.create(json!({"domain": text(&options, "defaultAliasDomain"), "format": default_format(&options), "description": "Created with Tezbar"})).await
    }

    async fn suggest(&self, ctx: &ExtensionContext, purpose: &str) -> Result<String, Fault> {
        let options = self.options().await?;
        let prompt = format!(
            "Choose a name for an email alias used for the purpose below. Answer with one JSON object and nothing else: \
             {{\"local_part\": \"...\", \"description\": \"...\"}}. local_part has 3 to 20 characters: small Latin letters, digits and hyphens. \
             description has at most 50 characters.\nPurpose: {purpose}"
        );
        let answer = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await;
        let answer = answer.map_err(|_| "Tezbar AI did not answer. Check the AI provider in the Tezbar settings.")?;
        let (name, description) = suggestion(answer.as_str().unwrap_or_default())?;
        let domain = text(&options, "defaultAliasDomain");
        let mut body = json!({"domain": domain, "description": description, "format": "custom", "local_part": name});
        if shared(&options, domain) {
            // Shared domains take no names of one's own.
            body = json!({"domain": domain, "description": description, "format": default_format(&options)});
        }
        self.create(body).await
    }

    /// Copies a new alias and shows it.
    async fn show(&self, ctx: &ExtensionContext, email: String, again: &str) -> After {
        let copied = ui::copy_text(ctx, &email, "").await.is_ok();
        if copied && self.close {
            hide(ctx).await;
        }
        let said = if copied { format!("Copied {email}") } else { "The alias was created, but it could not be copied".into() };
        After::Swap(json!({"kind": "done", "title": "Alias created", "email": email, "again": again}), said)
    }

    /// Changes one alias of the list.
    async fn manage(&self, ctx: &ExtensionContext, verb: &str, id: &Value, screen: &mut Value) -> Result<After, Fault> {
        let rows = screen["rows"].as_array_mut();
        let row = rows.into_iter().flatten().find(|r| r["id"] == *id).ok_or("That alias is no longer in the list")?;
        let (part, email) = (sdk::encode_component(&kit::id(id)), text(row, "email").to_owned());
        match verb {
            "toggle" if row["active"] == true => {
                if !confirm(ctx, &format!("Deactivate {email}?"), "Mail to this alias is thrown away until you activate it again.", "Deactivate").await? {
                    return Ok(After::Redraw);
                }
                self.change(Method::DELETE, &format!("active-aliases/{part}"), Value::Null).await?;
                row["active"] = json!(false);
                Ok(After::Said("Alias deactivated".into()))
            }
            "toggle" => {
                self.change(Method::POST, "active-aliases", json!({"id": id})).await?;
                row["active"] = json!(true);
                Ok(After::Said("Alias activated".into()))
            }
            "pin" if row["pinned"] == true => {
                self.change(Method::DELETE, &format!("pinned-aliases/{part}"), Value::Null).await?;
                row["pinned"] = json!(false);
                Ok(After::Said("Alias unpinned".into()))
            }
            "pin" => {
                self.change(Method::POST, "pinned-aliases", json!({"id": id})).await?;
                row["pinned"] = json!(true);
                Ok(After::Said("Alias pinned".into()))
            }
            "restore" => {
                self.change(Method::PATCH, &format!("aliases/{part}/restore"), Value::Null).await?;
                Ok(After::Changed("Alias restored".into()))
            }
            _ => {
                if !confirm(ctx, &format!("Delete {email}?"), "Mail to it is rejected. You can restore it later from the Deleted section.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                self.change(Method::DELETE, &format!("aliases/{part}"), Value::Null).await?;
                Ok(After::Changed("Alias deleted".into()))
            }
        }
    }
}

impl App for Addy {
    fn home(&self, command: &str) -> Value {
        match command {
            "list-aliases" => json!({"kind": "list", "local": true, "filter": "all"}),
            "create-sender" => json!({"kind": "sender"}),
            "create-alias-ai" => json!({"kind": "ai"}),
            _ => json!({"kind": "create"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => {
                let (rows, cut) = self.aliases().await?;
                screen["rows"] = json!(rows);
                screen["cut"] = json!(cut);
            }
            "sender" => {
                let (mut rows, _) = self.aliases().await?;
                rows.retain(|a| a["deleted"] != true && a["active"] == true);
                screen["rows"] = json!(rows);
                // Nothing selected is normal, so a failure here is not worth a message.
                let selected = kit::read_text(ctx, true).await.unwrap_or_default();
                screen["recipient"] = json!(Some(selected.trim()).filter(|s| is_email(s)));
            }
            "create" => {
                let (options, recipients) = tokio::join!(self.options(), self.get("recipients?filter%5Bverified%5D=true"));
                screen["options"] = options?;
                screen["recipients"] = json!(kit::rows(&mut recipients?["data"])?);
            }
            "edit" => {
                let path = format!("aliases/{}", sdk::encode_component(text(screen, "id")));
                let alias = self.get(&path).await?;
                for name in ["email", "description", "from_name"] {
                    screen[name] = alias["data"][name].clone();
                }
            }
            "ai" => {
                self.key.clone()?;
                self.api.clone()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => draw_list(screen, view),
            "sender" => draw_sender(screen, view),
            "create" => draw_create(screen, view),
            "edit" => {
                let actions = vec![view.submit("Save Changes", "save", screen["id"].clone())];
                let fields = vec![
                    kit::describe("Alias", text(screen, "email")),
                    kit::field("TextField", "description", "Description", json!({"defaultValue": text(screen, "description")})),
                    kit::field("TextField", "from_name", "From Name", json!({"defaultValue": text(screen, "from_name"), "placeholder": "Shown when you send from the alias"})),
                ];
                ("Edit Alias".into(), kit::form("Edit Alias", fields, actions))
            }
            "done" => {
                let email = text(screen, "email");
                let actions = vec![copy(view, "Copy Address", email, "Address copied"), view.action("Start Again", "again", screen["again"].clone())];
                let (title, hint) = (text(screen, "title"), text(screen, "hint"));
                (title.to_owned(), kit::page(&format!("# {title}\n\n{}\n\n{hint}", ui::escape_markdown(email)), actions))
            }
            _ => {
                let actions = vec![view.submit("Create Alias", "suggest", Value::Null)];
                let fields = vec![
                    kit::field("TextField", "purpose", "Purpose", json!({"placeholder": "Newsletters about gardening", "required": true})),
                    kit::describe("What Happens", "Tezbar AI reads the purpose and picks a name. The alias is created and copied."),
                ];
                ("Create Alias with AI".into(), kit::form("Create Alias with AI", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "again" => Ok(After::Swap(json!({"kind": data}), String::new())),
            "copy-alias" => {
                let reply = ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Alias copied").await?;
                if self.close {
                    hide(ctx).await;
                }
                Ok(After::Reply(reply))
            }
            "paste-alias" => {
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
                ui::checked(reply, "Tezbar could not paste the alias")?;
                Ok(After::Reply(ui::hud("Pasted")))
            }
            "toggle" | "pin" | "restore" | "delete" => self.manage(ctx, verb, &data, screen).await,
            "save" => {
                let value = |id: &str| Some(kit::typed(payload, id)).filter(|v| !v.is_empty());
                let path = format!("aliases/{}", sdk::encode_component(data.as_str().unwrap_or_default()));
                self.change(Method::PATCH, &path, json!({"description": value("description"), "from_name": value("from_name")})).await?;
                Ok(After::Done("Alias saved".into()))
            }
            "create" => {
                let (domain, format) = chosen(screen);
                let mut body = json!({"domain": domain, "format": format, "description": kit::typed(payload, "description")});
                if format == "custom" {
                    let name = kit::typed(payload, "local_part");
                    if name.is_empty() || name.contains(['@', ' ']) {
                        return Err("Enter only the part before the @".into());
                    }
                    body["local_part"] = json!(name);
                }
                let recipients = array(&payload["formValues"]["recipient_ids"]);
                if !recipients.is_empty() {
                    body["recipient_ids"] = json!(recipients);
                }
                let email = self.create(body).await?;
                Ok(self.show(ctx, email, "create").await)
            }
            "suggest" => {
                let purpose = ui::clean_line(kit::typed(payload, "purpose"), 500);
                if purpose.chars().count() < 2 {
                    return Err("Describe what the alias is for".into());
                }
                let email = self.suggest(ctx, &purpose).await?;
                Ok(self.show(ctx, email, "ai").await)
            }
            "compose" => {
                let made = send_from(kit::typed(payload, "sender"), kit::typed(payload, "recipient"));
                let made = made.ok_or("Choose an alias and enter the address of the recipient")?;
                ui::copy_text(ctx, &made, "").await?;
                let hint = "Put this address in the To field of a message from your own mailbox. Addy delivers it as if it came from the alias.";
                Ok(After::Swap(json!({"kind": "done", "title": "Address copied", "email": made, "hint": hint, "again": "sender"}), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The domain and the format that the form shows as chosen.
fn chosen(screen: &Value) -> (&str, &str) {
    let options = &screen["options"];
    let domains = array(&options["data"]);
    let wanted = [text(screen, "domain"), text(options, "defaultAliasDomain")];
    let known = wanted.into_iter().find(|d| !d.is_empty() && domains.iter().any(|known| known == d));
    let domain = known.or_else(|| domains.first()?.as_str()).unwrap_or(wanted[1]);
    let format = [text(screen, "format"), text(options, "defaultAliasFormat")].into_iter().find(|f| FORMATS.iter().any(|k| k.0 == *f));
    let format = format.unwrap_or("random_characters");
    (domain, if format == "custom" && shared(options, domain) { "random_characters" } else { format })
}

fn draw_create(screen: &Value, view: &mut View) -> (String, Value) {
    let (domain, format) = chosen(screen);
    let options = &screen["options"];
    let own = !shared(options, domain);
    let domains: Vec<Value> = array(&options["data"]).iter().map(|d| json!([d, d])).collect();
    let formats: Vec<_> = FORMATS.iter().filter(|f| own || f.0 != "custom").collect();
    let people: Vec<Value> = array(&screen["recipients"]).iter().map(|r| json!([kit::id(&r["id"]), r["email"]])).collect();
    let actions = vec![view.submit("Create Alias", "create", Value::Null)];
    let mut fields = vec![
        kit::switch(view, "domain", "Domain", domain, json!(domains)),
        kit::switch(view, "format", "Format", format, json!(formats)),
    ];
    if format == "custom" {
        fields.push(kit::field("TextField", "local_part", "Name", json!({"placeholder": "The part before the @", "required": true})));
    }
    fields.push(kit::field("TextField", "description", "Description", json!({"placeholder": "Optional"})));
    fields.push(kit::field("TagPicker", "recipient_ids", "Recipients", json!({"placeholder": "Optional. Your default otherwise.", "options": people})));
    ("Create Alias".into(), kit::form("Create Alias", fields, actions))
}

fn draw_sender(screen: &Value, view: &mut View) -> (String, Value) {
    let rows = array(&screen["rows"]);
    if rows.is_empty() {
        let actions = vec![refresh(view)];
        return ("No Active Aliases".into(), kit::page("# No active aliases\n\nCreate or activate an alias first, then press Refresh.", actions));
    }
    let options: Vec<Value> = rows
        .iter()
        .map(|a| {
            let (email, about) = (text(a, "email"), ui::clean_line(text(a, "description"), 100));
            json!([email, if about.is_empty() { email.to_owned() } else { format!("{email} · {about}") }])
        })
        .collect();
    let actions = vec![view.submit("Copy Address", "compose", Value::Null)];
    let fields = vec![
        kit::describe("How It Works", "This makes a special address. A message you send to it reaches the recipient from your alias."),
        kit::field("Dropdown", "sender", "Alias", json!({"options": options})),
        kit::field("TextField", "recipient", "Recipient", json!({"defaultValue": text(screen, "recipient"), "placeholder": "someone@example.com", "required": true})),
    ];
    ("Send an Email from an Alias".into(), kit::form("Send an Email from an Alias", fields, actions))
}

fn draw_list(screen: &Value, view: &mut View) -> (String, Value) {
    let filter = text(screen, "filter");
    let wanted = FILTERS.iter().position(|f| f.0 == filter).unwrap_or(0);
    let mut kept: Vec<&Value> = array(&screen["rows"]).iter().filter(|a| wanted == 0 || section(a, filter) == wanted).collect();
    kept.sort_by_key(|a| section(a, filter));
    let (rows, more) = kit::matching(screen, kept, |a| format!("{} {}", text(a, "email"), text(a, "description")));
    let again = refresh(view);
    let mut groups: [Vec<Value>; 4] = Default::default();
    for alias in rows {
        groups[section(alias, filter)].push(draw_alias(alias, view, &again));
    }
    let mut children: Vec<Value> = SECTIONS.iter().zip(groups).filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Aliases Found", "Change the search or the filter.", &[again]));
    }
    let hint = if screen["cut"] == true { "Search your 2000 newest aliases" } else { "Search addresses and descriptions" };
    let mut props = kit::searched(hint, more);
    props["searchBarAccessory"] = kit::choice(view, "Filter", "filter", filter, false, &FILTERS);
    ("My Aliases".into(), kit::list(children, props))
}

fn draw_alias(alias: &Value, view: &mut View, again: &str) -> Value {
    let (id, email, deleted) = (&alias["id"], text(alias, "email"), alias["deleted"] == true);
    let (active, pinned) = (alias["active"] == true, alias["pinned"] == true);
    let mut actions = vec![view.action("Copy to Clipboard", "copy-alias", email), view.action("Paste to Active App", "paste-alias", email)];
    if deleted {
        actions.push(view.action("Restore Alias", "restore", id.clone()));
    } else {
        actions.push(view.action(if active { "Deactivate" } else { "Activate" }, "toggle", id.clone()));
        actions.push(view.action(if pinned { "Unpin Alias" } else { "Pin Alias" }, "pin", id.clone()));
    }
    actions.push(view.action("Edit", "push", json!({"kind": "edit", "id": id})));
    if !deleted {
        actions.push(danger(view, "Delete Alias", "delete", id.clone()));
    }
    actions.push(again.to_owned());
    let mut accessories = vec![tag(if pinned && !deleted { "Pinned" } else { "" }, "yellow"), note(text(alias, "mail")), note(text(alias, "sent"))];
    accessories.extend(array(&alias["recipients"]).iter().take(3).filter_map(Value::as_str).map(|r| tag(r, "secondary")));
    kit::row(&kit::id(id), email, text(alias, "description"), accessories, actions)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Addy {
        api: api(payload),
        key: kit::key(payload, "apiKey", NO_KEY),
        close: payload["preferences"]["closeAfterCopy"] != false,
    };
    if command != "generate-alias" {
        return kit::serve(&app, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let email = app.generate().await.map_err(|fault| fault.message)?;
    let copied = ui::copy_text(ctx, &email, "").await;
    copied.map_err(|_| format!("The alias {email} was created, but it could not be copied"))?;
    Ok(sdk::no_view(&format!("Copied {email}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_comes_from_the_settings() {
        let with = |url: &str| api(&json!({"preferences": {"endpoint": url}}));
        assert_eq!(with(""), Ok("https://app.addy.io/api/v1/".into()));
        assert_eq!(with("http://localhost:8000/addy/"), Ok("http://localhost:8000/addy/api/v1/".into()));
        assert!(with("addy").is_err_and(|f| f.settings));
    }

    #[test]
    fn the_address_to_send_from_an_alias() {
        assert_eq!(send_from("shop@me.addy.io", "help@store.example").as_deref(), Some("shop+help=store.example@me.addy.io"));
        assert_eq!(send_from("shop@me.addy.io", "store"), None);
        assert_eq!(send_from("", "a@b.co"), None);
    }

    #[test]
    fn ai_answers_are_checked() {
        let good = suggestion("Sure!\n```json\n{\"local_part\": \"Garden-News\", \"description\": \"Сад 🌱\"}\n```");
        assert_eq!(good, Ok(("garden-news".into(), "Сад 🌱".into())));
        for bad in ["", "}{", "{}", "{\"local_part\": \"ab\"}", "{\"local_part\": \"сад-и-огород\"}", "{\"local_part\": \"a b c\"}", "{\"local_part\": \"-abc\"}", "{x}"] {
            assert!(suggestion(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shared_domains_offer_no_custom_names() {
        let mut screen = json!({"options": {"data": ["own.co", "shared.co"], "sharedDomains": ["shared.co"], "defaultAliasDomain": "own.co", "defaultAliasFormat": "custom"}});
        assert_eq!(chosen(&screen), ("own.co", "custom"));
        screen["domain"] = json!("shared.co");
        assert_eq!(chosen(&screen), ("shared.co", "random_characters"));
        screen["domain"] = json!("gone.co");
        screen["format"] = json!("uuid");
        assert_eq!(chosen(&screen), ("own.co", "uuid"));
        assert_eq!(chosen(&json!({})), ("", "random_characters"));
    }

    #[test]
    fn sections_follow_the_filter() {
        let pinned = json!({"active": true, "pinned": true});
        assert_eq!((section(&pinned, "all"), section(&pinned, "active")), (0, 1));
        assert_eq!(section(&json!({"pinned": true, "deleted": true}), "all"), 3);
        assert_eq!(section(&json!({}), "all"), 2);
    }
}
