//! SimpleLogin: random and chosen aliases, and the list of all aliases with search and filters.
use crate::kit;
use kit::{array, confirm, copy, light, note, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://app.simplelogin.io/api";
const PRICING: &str = "https://app.simplelogin.io/dashboard/pricing";
const PAGE: usize = 20;
const NO_KEY: &str = "Add your SimpleLogin API key in the extension settings.";

struct SimpleLogin {
    key: Result<String, Fault>,
}

impl SimpleLogin {
    fn request(&self, method: Method, path: &str) -> Result<web::Request, Fault> {
        let key = self.key.clone()?;
        Ok(web::Request::new(method, format!("{API}{path}")).header("Authentication", key))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::read(self.request(Method::GET, path)?, self.secret()).await
    }

    async fn change(&self, method: Method, path: &str, body: Value) -> Result<Value, Fault> {
        kit::write(self.request(method, path)?.body(web::Body::Json(body)), self.secret()).await
    }

    fn secret(&self) -> &str {
        self.key.as_deref().unwrap_or_default()
    }

    async fn random(&self) -> Result<String, Fault> {
        let alias = self.change(Method::POST, "/alias/random/new", json!({"note": "Created with Tezbar"})).await?;
        address(&alias)
    }

    async fn load_aliases(&self, screen: &mut Value) -> Result<(), Fault> {
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(0) + 1 } else { 0 };
        let mut path = format!("/v2/aliases?page_id={page}");
        if let filter @ ("enabled" | "disabled" | "pinned") = text(screen, "filter") {
            path.push_str(&format!("&{filter}=true"));
        }
        // The service takes the search as a request body, so this read is a POST.
        let request = self.request(Method::POST, &path)?.body(web::Body::Json(json!({"query": text(screen, "query")})));
        let request = if text(screen, "query").is_empty() { request.body(web::Body::Empty) } else { request };
        let rows = kit::rows(&mut kit::read(request, self.secret()).await?["aliases"])?;
        screen["page"] = json!(page);
        screen["more"] = json!(rows.len() == PAGE);
        kit::collect(screen, rows);
        Ok(())
    }
}

/// The address of a new alias. Without one there is nothing to copy.
fn address(alias: &Value) -> Result<String, Fault> {
    let email = [text(alias, "email"), text(alias, "alias")].into_iter().find(|e| !e.is_empty());
    email.map(str::to_owned).ok_or_else(|| "The service did not return the new address".into())
}

fn prefix_problem(prefix: &str) -> Option<&'static str> {
    if prefix.is_empty() {
        return Some("Enter a prefix for the alias");
    }
    let fine = prefix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    (!fine).then_some("The prefix may only have small Latin letters, digits, dots, dashes and underscores")
}

fn mailboxes(alias: &Value) -> String {
    array(&alias["mailboxes"]).iter().map(|m| text(m, "email")).collect::<Vec<_>>().join(", ")
}

impl App for SimpleLogin {
    fn home(&self, command: &str) -> Value {
        if command == "my-aliases" { json!({"kind": "list", "server": true, "filter": "all"}) } else { json!({"kind": "form"}) }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "list" => self.load_aliases(screen).await?,
            "form" => {
                let (options, boxes) = tokio::join!(self.get("/v5/alias/options"), self.get("/v2/mailboxes"));
                let mut boxes = kit::rows(&mut boxes?["mailboxes"])?;
                boxes.retain(|m| m["verified"] == true);
                screen["options"] = options?;
                screen["mailboxes"] = json!(boxes);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => draw_list(screen, view),
            "done" => {
                let email = text(screen, "email");
                let actions = vec![copy(view, "Copy Alias", email, "Alias copied"), view.action("Create Another Alias", "again", Value::Null)];
                ("Alias Created".into(), kit::page(&format!("# Alias created\n\n{}", ui::escape_markdown(email)), actions))
            }
            _ => draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "create" => {
                let prefix = kit::typed(payload, "alias_prefix");
                if let Some(problem) = prefix_problem(prefix) {
                    return Err(problem.into());
                }
                let suffix = text(&payload["formValues"], "signed_suffix");
                let boxes: Vec<u64> = array(&payload["formValues"]["mailbox_ids"]).iter().filter_map(|b| b.as_str()?.parse().ok()).collect();
                if suffix.is_empty() || boxes.is_empty() {
                    return Err("Choose a suffix and at least one mailbox".into());
                }
                let mut body = json!({"alias_prefix": prefix, "signed_suffix": suffix, "mailbox_ids": boxes});
                for name in ["note", "name"] {
                    if !kit::typed(payload, name).is_empty() {
                        body[name] = json!(kit::typed(payload, name));
                    }
                }
                let email = address(&self.change(Method::POST, "/v3/alias/custom/new", body).await?)?;
                let said = match ui::copy_text(ctx, &email, "").await {
                    Ok(_) => format!("Copied {email}"),
                    Err(_) => "The alias was created, but it could not be copied".into(),
                };
                Ok(After::Swap(json!({"kind": "done", "email": email}), said))
            }
            "pin" | "toggle" => {
                let id = data.as_u64().unwrap_or_default();
                let rows = screen["rows"].as_array_mut();
                let row = rows.into_iter().flatten().find(|r| r["id"] == id).ok_or("That alias is no longer in the list")?;
                if verb == "pin" {
                    let pinned = row["pinned"] != true;
                    self.change(Method::PATCH, &format!("/aliases/{id}"), json!({"pinned": pinned})).await?;
                    row["pinned"] = json!(pinned);
                    return Ok(After::Said(if pinned { "Alias pinned" } else { "Alias unpinned" }.into()));
                }
                if row["enabled"] == true {
                    let title = format!("Disable {}?", text(row, "email"));
                    if !confirm(ctx, &title, "Mail to this alias is blocked until you enable it again.", "Disable").await? {
                        return Ok(After::Redraw);
                    }
                }
                let reply = self.change(Method::POST, &format!("/aliases/{id}/toggle"), json!({})).await?;
                let enabled = reply["enabled"].as_bool().ok_or("The service did not say whether the alias is on. Refresh the list.")?;
                row["enabled"] = json!(enabled);
                Ok(After::Said(if enabled { "Alias enabled" } else { "Alias disabled" }.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn draw_form(screen: &Value, view: &mut View) -> (String, Value) {
    let title = "Create Custom Alias";
    let options = &screen["options"];
    if options["can_create"] == false {
        let actions = vec![view.action("Upgrade Plan", "open", PRICING), refresh(view)];
        let markdown = "# No more aliases\n\nYour plan does not allow another alias. Upgrade it or delete an alias you no longer need.";
        return (title.into(), kit::page(markdown, actions));
    }
    let boxes = array(&screen["mailboxes"]);
    let suffixes: Vec<Value> = array(&options["suffixes"]).iter().map(|s| json!([s["signed_suffix"], s["suffix"]])).collect();
    if boxes.is_empty() || suffixes.is_empty() {
        let actions = vec![refresh(view)];
        let markdown = "# An alias cannot be created yet\n\nThe account needs a verified mailbox and a domain for aliases.";
        return (title.into(), kit::page(markdown, actions));
    }
    let chosen: Vec<String> = boxes.iter().filter(|m| m["default"] == true).take(1).map(|m| kit::id(&m["id"])).collect();
    let choices: Vec<Value> = boxes.iter().map(|m| json!([kit::id(&m["id"]), m["email"]])).collect();
    let actions = vec![view.submit("Create Alias", "create", Value::Null)];
    let suggestion = text(options, "prefix_suggestion");
    let fields = vec![
        kit::field("TextField", "alias_prefix", "Alias Prefix", json!({"defaultValue": suggestion, "placeholder": "shop", "required": true})),
        kit::field("Dropdown", "signed_suffix", "Suffix", json!({"options": suffixes})),
        kit::field("TagPicker", "mailbox_ids", "Mailboxes", json!({"defaultValue": chosen, "options": choices, "required": true})),
        kit::field("TextField", "name", "Display Name", json!({"placeholder": "Optional"})),
        kit::field("TextArea", "note", "Note", json!({"placeholder": "Optional"})),
    ];
    (title.into(), kit::form(title, fields, actions))
}

fn draw_list(screen: &Value, view: &mut View) -> (String, Value) {
    let again = refresh(view);
    let mut children: Vec<Value> = array(&screen["rows"])
        .iter()
        .map(|alias| {
            let (email, boxes) = (text(alias, "email"), mailboxes(alias));
            let (pinned, enabled) = (alias["pinned"] == true, alias["enabled"] == true);
            let actions = vec![
                copy(view, "Copy Alias", email, "Alias copied"),
                copy(view, "Copy All Mailboxes", &boxes, "Mailboxes copied"),
                view.action(if pinned { "Unpin" } else { "Pin" }, "pin", alias["id"].clone()),
                view.action(if enabled { "Disable" } else { "Enable" }, "toggle", alias["id"].clone()),
                again.clone(),
            ];
            let count = |name: &str, unit: &str| note(format!("{} {unit}", alias[name].as_u64().unwrap_or(0)));
            let mut accessories = vec![tag(if pinned { "Pinned" } else { "" }, "yellow")];
            if !enabled {
                accessories.push(light("Disabled", false));
            }
            accessories.extend([count("nb_forward", "forwarded"), count("nb_reply", "replied"), count("nb_block", "blocked")]);
            kit::row(&kit::id(&alias["id"]), email, &boxes, accessories, actions)
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Aliases Found", "Change the search or the filter.", &[again]));
    }
    let mut props = kit::searched("Search aliases", screen["more"] == true);
    let options = [("all", "All"), ("enabled", "Enabled"), ("disabled", "Disabled"), ("pinned", "Pinned")];
    props["searchBarAccessory"] = kit::choice(view, "Filter", "filter", text(screen, "filter"), true, &options);
    ("My Aliases".into(), kit::list(children, props))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = SimpleLogin { key: kit::key(payload, "apiKey", NO_KEY) };
    if (op, command) != ("extension:run-command", "create-random-alias") {
        return kit::serve(&app, ctx, command, op, payload, state).await;
    }
    let email = app.random().await.map_err(|fault| fault.message)?;
    let copied = ui::copy_text(ctx, &email, "").await;
    copied.map_err(|_| format!("The alias {email} was created, but it could not be copied"))?;
    Ok(sdk::no_view(&format!("Copied {email}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_follow_the_rules_of_the_service() {
        for good in ["shop", "a.b-c_1"] {
            assert_eq!(prefix_problem(good), None);
        }
        for bad in ["", "Shop", "магазин", "a b", "a@b", "🙂"] {
            assert!(prefix_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn damaged_rows_still_draw() {
        let screen = json!({"kind": "list", "filter": "all", "rows": [{}, {"id": 1, "mailboxes": [{}], "nb_block": "x"}]});
        draw_list(&screen, &mut View::default());
        draw_form(&json!({"options": {"suffixes": [{}]}, "mailboxes": [{}]}), &mut View::default());
    }
}
