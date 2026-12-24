//! Sendy: brands, their lists, and the status of one subscriber.
use crate::kit::{self, id, Fault, After, App, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

/// What Sendy answers for an address it knows. Everything else is a problem.
const STATES: [&str; 6] = ["Subscribed", "Unsubscribed", "Unconfirmed", "Bounced", "Soft bounced", "Complained"];

#[derive(Clone)]
struct Sendy {
    server: Option<String>,
    key: String,
    check: bool,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let set = &payload["preferences"];
    let app = Sendy {
        server: kit::server(text(set, "sendy_url")),
        key: text(set, "api_key").trim().to_owned(),
        check: command == "check-subscriber-status",
    };
    kit::serve(&app, ctx, op, payload, state).await
}

/// `{"brand1": {"id", "name"}, "brand2": …}` in its order.
fn entries(reply: &Value) -> Vec<Value> {
    let mut found: Vec<(&String, &Value)> = reply.as_object().into_iter().flatten().filter(|(_, v)| v.is_object()).collect();
    found.sort_by_key(|(name, _)| (name.trim_start_matches(char::is_alphabetic).parse::<u64>().unwrap_or(u64::MAX), name.as_str()));
    let mut rows: Vec<Value> = found.iter().map(|(_, entry)| json!({"id": id(&entry["id"]), "name": ui::clean_line(text(entry, "name"), 200)})).collect();
    if let Some(list) = reply.as_array() {
        rows.extend(list.iter().map(|entry| json!({"id": id(&entry["id"]), "name": ui::clean_line(text(entry, "name"), 200)})));
    }
    rows
}

fn problem(said: &str) -> Fault {
    let line = ui::clean_line(said, 200);
    match line.to_lowercase() {
        low if low.contains("api key") => Fault::setup("Sendy Rejected the Key", "Copy the API key from the Sendy settings page into the extension settings.", None),
        low if low.is_empty() || low.starts_with('<') => Fault::setup("This Is Not Sendy", "The server did not answer like Sendy. Check the Sendy URL in the extension settings.", None),
        _ => Fault::titled("Sendy Said No", line),
    }
}

impl Sendy {
    /// Sendy answers with JSON, a bare number, or a sentence, always with status 200.
    async fn ask(&self, path: &str, fields: &[(&str, &str)]) -> Result<String, Fault> {
        let server = self.server.as_deref().ok_or_else(|| Fault::setup("Check the Sendy URL", "Set the address of your Sendy installation in the extension settings, such as https://example.com/sendy.", None))?;
        let mut form = vec![("api_key".to_owned(), self.key.clone())];
        form.extend(fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())));
        let request = || web::Request::new(reqwest::Method::POST, format!("{server}/api/{path}")).body(web::Body::Form(form.clone())).allow_http();
        let reply = kit::read(request).await?;
        match reply.status {
            200..=299 => Ok(reply.text().trim().to_owned()),
            300..=399 | 404 => Err(problem("")),
            status => Err(Fault::titled("Sendy Is Having Problems", format!("It answered with HTTP {status}. Try again later."))),
        }
    }

    async fn rows(&self, path: &str, fields: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        let said = self.ask(path, fields).await?;
        match serde_json::from_str::<Value>(&said) {
            Ok(reply) => Ok(entries(&reply)),
            Err(_) if said.to_lowercase().starts_with("no ") && said.to_lowercase().contains("found") => Ok(vec![]),
            Err(_) => Err(problem(&said)),
        }
    }

    async fn lists(&self, brand: &str) -> Result<Vec<Value>, Fault> {
        self.rows("lists/get-lists.php", &[("brand_id", brand), ("include_hidden", "no")]).await
    }

    fn icon(&self, brand: &str) -> Value {
        kit::picture(&format!("{}/uploads/logos/{}.png", self.server.as_deref().unwrap_or_default(), kit::enc(brand)), "Globe")
    }
}

impl App for Sendy {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.check { "check" } else { "brands" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Add Your API Key", "Set your Sendy address and API key in the extension settings. The key is on the Sendy settings page.", None));
        }
        match text(screen, "kind") {
            "lists" => {
                let lists = self.lists(text(&screen["brand"], "id")).await?;
                let app = self.clone();
                let counted = kit::fan_out(lists, 4, move |mut list| {
                    let app = app.clone();
                    async move {
                        // One list that cannot be counted does not hide the others.
                        let count = app.ask("subscribers/active-subscriber-count.php", &[("list_id", text(&list, "id"))]).await;
                        list["active"] = json!(count.ok().and_then(|said| said.parse::<u64>().ok()));
                        list
                    }
                })
                .await;
                screen["rows"] = json!(counted);
            }
            "check" => {
                let brands = self.rows("brands/get-brands.php", &[]).await?;
                let app = self.clone();
                let found = kit::fan_out(brands, 4, move |brand| {
                    let app = app.clone();
                    async move {
                        let lists = app.lists(text(&brand, "id")).await?;
                        let title = |list: &Value| format!("{} · {}", text(&brand, "name"), text(list, "name"));
                        Ok::<_, Fault>(lists.iter().map(|list| json!([list["id"], title(list)])).collect::<Vec<_>>())
                    }
                })
                .await;
                let lists: Vec<Vec<Value>> = found.into_iter().collect::<Result<_, _>>()?;
                screen["rows"] = json!(lists.concat());
            }
            _ => screen["rows"] = json!(self.rows("brands/get-brands.php", &[]).await?),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = kit::array(&screen["rows"]);
        match text(screen, "kind") {
            "check" => {
                if rows.is_empty() {
                    let again = kit::refresh(view);
                    return Page::new("Check Subscriber Status", kit::list(vec![ui::empty("List.EmptyView", "No Lists Yet", "Create a list in Sendy first.", &[again])], json!({})));
                }
                let ids = vec![view.submit("Check Subscriber Status", "check", Value::Null), kit::refresh(view)];
                let mut fields = vec![
                    kit::field("Dropdown", "listId", "List", screen, rows[0][0].clone(), json!({"options": rows})),
                    kit::field("TextField", "email", "Email", screen, json!(""), json!({"placeholder": "name@example.com", "required": true})),
                ];
                if let Some(result) = screen["result"].as_str() {
                    fields.push(kit::describe("Result", result));
                }
                Page::new("Check Subscriber Status", kit::form(fields, ids))
            }
            "lists" => {
                let again = kit::refresh(view);
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|list| {
                        let count = list["active"].as_u64().map_or_else(|| kit::note("Count unavailable"), |n| kit::tag(format!("{n} active"), "green"));
                        let actions = vec![kit::copy(view, "Copy List ID", text(list, "id"), "Copied List ID"), again.clone()];
                        Row { id: text(list, "id"), title: text(list, "name"), icon: kit::icon("Document", "secondaryText"), accessories: vec![count], actions, ..Row::default() }.build()
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("List.EmptyView", "No Lists", "This brand has no visible lists.", &[again]));
                }
                Page::new(format!("Lists · {}", text(&screen["brand"], "name")), kit::list(items, json!({"searchBarPlaceholder": "Search lists"})))
            }
            _ => {
                let again = kit::refresh(view);
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|brand| {
                        let brand_id = text(brand, "id");
                        let link = format!("{}/app?i={}", self.server.as_deref().unwrap_or_default(), kit::enc(brand_id));
                        let actions = vec![view.action("Search Lists", "push", json!({"kind": "lists", "brand": brand})), view.action("Open in Browser", "open", link), again.clone()];
                        let title = Some(text(brand, "name")).filter(|s| !s.is_empty()).unwrap_or("Untitled");
                        ui::node("Grid.Item", json!({"id": brand_id, "title": title, "content": self.icon(brand_id), "actionIds": actions}), vec![])
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("Grid.EmptyView", "No Brands Yet", "Create a brand in Sendy first.", &[again]));
                }
                Page::new("Sendy Brands", ui::node("Grid", json!({"searchBarPlaceholder": "Search brands"}), items))
            }
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "check" {
            return Ok(After::Redraw);
        }
        let (list, email) = (kit::given(payload, "listId"), kit::given(payload, "email"));
        screen["result"] = Value::Null;
        if email.is_empty() || !email.contains('@') || email.len() > 320 {
            return Err(kit::invalid(screen, payload, &[("email", "Enter an email address.".into())]));
        }
        if list.is_empty() {
            return Err(kit::invalid(screen, payload, &[("listId", "Choose a list.".into())]));
        }
        kit::typed(screen, payload);
        let said = self.ask("subscribers/subscription-status.php", &[("list_id", list), ("email", email)]).await?;
        let answer = if STATES.iter().any(|state| said.eq_ignore_ascii_case(state)) {
            said
        } else if said.to_lowercase().contains("email does not exist") {
            "Not in this list".to_owned()
        } else {
            return Err(problem(&said));
        };
        screen["result"] = json!(format!("{}: {answer}", ui::clean_line(email, 320)));
        Ok(After::Said(answer, ui::clean_line(email, 200)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_keep_their_order() {
        let reply = json!({"brand10": {"id": "10", "name": "Ten"}, "brand2": {"id": 2, "name": "Два \u{1F600}"}, "x": 1});
        assert_eq!(entries(&reply), [json!({"id": "2", "name": "Два \u{1F600}"}), json!({"id": "10", "name": "Ten"})]);
        assert!(entries(&json!([])).is_empty() && entries(&json!(5)).is_empty());
    }

    #[test]
    fn problems_are_explained() {
        assert!(problem("Invalid API key").settings);
        assert_eq!(problem("<html>").title, "This Is Not Sendy");
        assert_eq!(problem("List does not exist").message, "List does not exist");
    }
}
