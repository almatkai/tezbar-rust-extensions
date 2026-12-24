//! PayNow.gg: products, tags, orders and webhooks of the stores saved here.
use crate::{kit::{self, answer, array, id, number, Fault, After, App, Page, Row, View}, secrets};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const API: &str = "https://api.paynow.gg/v1/stores";
const PAGE: usize = 100;

struct PayNow<'a> {
    command: &'a str,
    currency: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let currency = text(&payload["preferences"], "currency");
    let app = PayNow { command, currency: if currency.is_empty() { "USD" } else { currency }.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

async fn stores(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(array(&secrets::load(ctx, "stores").await?["stores"]).to_vec())
}

fn public(store: &Value) -> Value {
    json!({"id": store["id"], "name": store["name"], "slug": store["slug"]})
}

/// The store chosen last, or the first one.
fn current<'a>(stores: &'a [Value], chosen: &Value) -> Option<&'a Value> {
    stores.iter().find(|s| s["id"] == *chosen).or(stores.first())
}

fn form_screen(store: Option<&Value>) -> Value {
    json!({"kind": "form", "store": store.map(public)})
}

fn dashboard(kind: &str, entry: &str, store: &Value) -> String {
    format!("https://dashboard.paynow.gg/{kind}/{}?s={}", kit::enc(entry), kit::enc(text(store, "slug")))
}

fn recurrence(product: &Value) -> String {
    let scale = text(product, "subscription_interval_scale");
    if !matches!(scale, "day" | "week" | "month" | "year") {
        return "period".into();
    }
    match product["subscription_interval_value"].as_u64() {
        Some(count) if count > 1 => format!("{count} {scale}s"),
        _ => scale.into(),
    }
}

fn price(product: &Value, currency: &str) -> String {
    let Some(cents) = number(&product["price"]) else { return String::new() };
    let shown = kit::money(cents / 100.0, currency);
    let only_subscription = product["allow_subscription"] == true && product["allow_one_time_purchase"] != true;
    if only_subscription { format!("{shown}/{}", recurrence(product)) } else { shown }
}

fn availability(product: &Value, now: chrono::DateTime<chrono::Utc>) -> &'static str {
    if product["is_hidden"] == true {
        "Hidden"
    } else if kit::when(text(product, "enabled_at")).is_some_and(|t| t > now) {
        "Scheduled"
    } else if kit::when(text(product, "enabled_until")).is_some_and(|t| t < now) {
        "Expired"
    } else {
        "Active"
    }
}

fn names(entries: &Value) -> Vec<String> {
    array(entries).iter().map(|entry| ui::clean_line(text(entry, "name"), 100)).collect()
}

fn state_color(state: &str) -> &'static str {
    match state {
        "success" => "green",
        "failed" => "red",
        _ => "yellow",
    }
}

fn events(webhook: &Value) -> usize {
    text(webhook, "subscribed_to").split(',').filter(|s| !s.trim().is_empty()).count()
}

/// Keeps the parts the views use. The signing secret of a webhook is dropped here.
fn slim(kind: &str, entry: &Value) -> Value {
    let wanted: &[&str] = match kind {
        "webhooks" => &["id", "url", "type", "subscribed_to"],
        "tags" => &["id", "name", "slug", "description", "enabled", "image_url", "created_at", "updated_at"],
        "products" => &[
            "id", "name", "slug", "label", "price", "image_url", "allow_one_time_purchase", "allow_subscription", "subscription_interval_value",
            "subscription_interval_scale", "is_hidden", "enabled_at", "enabled_until", "tags", "created_at", "updated_at",
        ],
        _ => return entry.clone(),
    };
    wanted.iter().map(|name| ((*name).to_owned(), entry[*name].clone())).collect::<serde_json::Map<_, _>>().into()
}

impl PayNow<'_> {
    async fn get(&self, store: &Value, path: &str) -> Result<Value, Fault> {
        let url = format!("{API}/{}/{path}", kit::enc(text(store, "id")));
        let reply = kit::read(|| web::Request::get(&url).header("Authorization", format!("APIKey {}", text(store, "apiKey")))).await?;
        let edit = matches!(reply.status, 401 | 403 | 404);
        answer(reply, "PayNow", "Check the store ID and the API key of this store.")
            .map_err(|fault| if edit { fault.fix("Edit Store", form_screen(Some(store))) } else { fault })
    }

    fn store_filter(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let stores = array(&screen["stores"]);
        (stores.len() > 1).then(|| view.dropdown("Select store", text(&screen["store"], "id"), "store", stores.iter().map(|s| (text(s, "id"), text(s, "name")))))
    }

    fn entry(&self, view: &mut View, kind: &str, entry: &Value, store: &Value) -> Value {
        let entry_id = id(&entry["id"]);
        let link = dashboard(kind, &entry_id, store);
        let next = if kind == "webhooks" { ("View Events", "events") } else { ("View Details", "details") };
        let mut actions = vec![view.action(next.0, "push", json!({"kind": next.1, "of": kind, "entry": entry, "store": store}))];
        let mut keywords = vec![entry_id.clone(), text(entry, "slug").to_owned()];
        let (title, subtitle, icon, accessories) = match kind {
            "orders" => {
                let lines = array(&entry["lines"]);
                let title = match lines {
                    [only] => text(only, "product_name").to_owned(),
                    _ => format!("{} items", lines.len()),
                };
                let customer = &entry["customer"];
                for person in [customer, &customer["profile"], &customer["steam"], &customer["minecraft"]] {
                    keywords.extend([id(&person["id"]), text(person, "name").to_owned()]);
                }
                keywords.extend([id(&customer["xbox_xuid"]), id(&entry["subscription_id"]), text(entry, "type").to_owned()]);
                let status = text(entry, "status");
                let declined = text(&entry["last_payment_error"], "decline_code");
                let mut accessories = vec![];
                if matches!(status, "canceled" | "refunded" | "chargeback") {
                    accessories.push(kit::tag(kit::title_case(status), "red"));
                } else if !declined.is_empty() {
                    accessories.push(kit::tag(kit::title_case(declined), "red"));
                } else if status == "created" {
                    accessories.push(kit::tag("Not Paid", "orange"));
                }
                accessories.extend([kit::date(text(entry, "created_at")), kit::note(text(entry, "total_amount_str"))]);
                (title, text(entry, "pretty_id").to_owned(), kit::picture(text(&customer["profile"], "avatar_url"), "Person"), accessories)
            }
            "products" => {
                let tags = names(&entry["tags"]);
                keywords.extend(tags.iter().cloned());
                keywords.push(text(entry, "label").into());
                for (flag, words) in [("allow_subscription", "subscription recurring"), ("allow_one_time_purchase", "one-time purchase")] {
                    if entry[flag] == true {
                        keywords.push(words.into());
                    }
                }
                let mut accessories: Vec<Value> = tags.iter().take(3).map(|tag| kit::tag(tag.as_str(), "secondaryText")).collect();
                accessories.push(kit::note(price(entry, &self.currency)));
                (text(entry, "name").to_owned(), String::new(), kit::picture(text(entry, "image_url"), "Square"), accessories)
            }
            "tags" => (text(entry, "name").to_owned(), text(entry, "slug").to_owned(), kit::picture(text(entry, "image_url"), "Folder"), vec![]),
            _ => {
                let count = events(entry);
                let to = if text(entry, "type").to_lowercase().starts_with("discord") { "Discord" } else { "JSON" };
                (text(entry, "url").to_owned(), String::new(), kit::icon("Globe", "secondaryText"), vec![kit::tag(to, "blue"), kit::note(if count == 1 { "1 event".into() } else { format!("{count} events") })])
            }
        };
        let noun = match kind { "orders" => "Order", "products" => "Product", "tags" => "Tag", _ => "Webhook" };
        actions.push(kit::copy(view, &format!("Copy {noun} ID"), &entry_id, "Copied ID"));
        if kind == "orders" {
            actions.push(kit::copy(view, "Copy Order Pretty ID", text(entry, "pretty_id"), "Copied ID"));
        }
        actions.push(view.action("Open in Dashboard", "open", link));
        actions.push(kit::refresh(view));
        keywords.retain(|word| !word.is_empty());
        Row { id: &entry_id, title: &title, subtitle: &subtitle, icon, accessories, keywords, actions }.build()
    }

    fn details(&self, screen: &Value, view: &mut View) -> Page {
        let (entry, kind) = (&screen["entry"], text(screen, "of"));
        let entry_id = id(&entry["id"]);
        let link = dashboard(kind, &entry_id, &screen["store"]);
        let mut rows = vec![("ID", entry_id)];
        let mut title = text(entry, "name").to_owned();
        if kind == "orders" {
            title = text(entry, "pretty_id").to_owned();
            rows.extend([
                ("Pretty ID", title.clone()),
                ("Status", kit::title_case(text(entry, "status"))),
                ("Total", text(entry, "total_amount_str").to_owned()),
                ("Payment Problem", text(&entry["last_payment_error"], "message").to_owned()),
                ("Customer", text(&entry["customer"]["profile"], "name").to_owned()),
            ]);
            let bought: Vec<String> = array(&entry["lines"]).iter().map(|line| format!("{} × {}", id(&line["quantity"]), text(line, "product_name"))).collect();
            rows.push(("Items", bought.join(", ")));
        } else {
            rows.extend([("Name", title.clone()), ("Slug", text(entry, "slug").to_owned())]);
        }
        if kind == "products" {
            let sold = match (entry["allow_one_time_purchase"] == true, entry["allow_subscription"] == true) {
                (true, true) => "One-time or Subscription",
                (true, false) => "One-time",
                (false, true) => "Subscription",
                _ => "",
            };
            rows.extend([
                ("Status", availability(entry, chrono::Utc::now()).to_owned()),
                ("Tags", names(&entry["tags"]).join(", ")),
                ("Price", price(entry, &self.currency)),
                ("Sold As", sold.to_owned()),
            ]);
        }
        if kind == "tags" {
            rows.push(("Description", text(entry, "description").to_owned()));
        }
        rows.extend([("Created", kit::stamp(text(entry, "created_at"))), ("Updated", kit::stamp(text(entry, "updated_at"))), ("Image URL", text(entry, "image_url").to_owned())]);
        let items = kit::facts(view, &rows, Some(("Open in Dashboard", &link)));
        Page::new(title, kit::list(items, json!({"searchBarPlaceholder": "Search details"})))
    }

    fn event(&self, screen: &Value, view: &mut View) -> Page {
        let event = &screen["entry"];
        let payload = serde_json::to_string_pretty(&event["payload"]).unwrap_or_default();
        let ids = vec![
            kit::copy(view, "Copy Event Payload", &event["payload"].to_string(), "Copied Payload"),
            kit::copy(view, "Copy Event ID", &id(&event["id"]), "Copied ID"),
        ];
        let mut rows: Vec<(String, String)> = vec![
            ("ID".into(), id(&event["id"])),
            ("Webhook ID".into(), id(&event["webhook_id"])),
            ("Event".into(), text(event, "event").into()),
            ("State".into(), kit::title_case(text(event, "state"))),
            ("Sent".into(), kit::stamp(text(event, "created_at"))),
            ("Next Retry".into(), kit::stamp(text(event, "next_retry"))),
        ];
        for (index, attempt) in array(&event["executions"]).iter().take(20).enumerate() {
            let line = [format!("HTTP {}", id(&attempt["status_code"])), kit::stamp(text(attempt, "started_at"))].join(", ");
            rows.push((format!("Attempt {}", index + 1), line));
        }
        let rows: Vec<(&str, String)> = rows.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
        Page::new(format!("Event {}", id(&event["id"])), kit::detail(&fenced(&payload), &rows, ids))
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let saved = stores(ctx).await?;
        let old_id = text(&screen["store"], "id").to_owned();
        let old = saved.iter().find(|s| !old_id.is_empty() && s["id"] == old_id.as_str());
        let store_id = if old_id.is_empty() { kit::given(payload, "id").to_owned() } else { old_id.clone() };
        let (name, slug) = (ui::clean_line(kit::given(payload, "name"), 200), ui::clean_line(kit::given(payload, "slug"), 200));
        let typed = kit::given(payload, "apiKey");
        let api_key = if typed.is_empty() { old.map_or("", |s| text(s, "apiKey")) } else { typed }.to_owned();
        let mut errors = vec![];
        if store_id.is_empty() || store_id.len() > 64 || !store_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            errors.push(("id", "Enter the store ID from the PayNow dashboard.".to_owned()));
        } else if old_id.is_empty() && saved.iter().any(|s| s["id"] == store_id.as_str()) {
            errors.push(("id", "This store is already saved.".into()));
        }
        for (field, value, what) in [("name", &name, "a name"), ("slug", &slug, "the store slug"), ("apiKey", &api_key, "the API key")] {
            if value.is_empty() {
                errors.push((field, format!("Enter {what}.")));
            }
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let store = json!({"id": store_id, "name": name, "slug": slug, "apiKey": api_key});
        secrets::update(ctx, "stores", move |saved| {
            let mut all = array(&saved["stores"]).to_vec();
            match all.iter_mut().find(|s| s["id"] == store["id"]) {
                Some(place) => *place = store,
                None => all.push(store),
            }
            saved["stores"] = json!(all);
            Ok(())
        })
        .await?;
        Ok(After::Done(if old_id.is_empty() { "Store Added" } else { "Store Updated" }.into(), name))
    }
}

fn fenced(json: &str) -> String {
    let longest = json.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}json\n{}\n{fence}", ui::bounded(json, 200_000))
}

impl App for PayNow<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command.trim_start_matches("list-")})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "form" | "details" | "event") {
            return Ok(());
        }
        let saved = stores(ctx).await?;
        let chosen = kit::recall(ctx, "current-store").await;
        let store = current(&saved, &chosen);
        if kind == "stores" {
            screen["current"] = store.map_or(Value::Null, |s| s["id"].clone());
            screen["rows"] = saved.iter().map(public).collect();
            return Ok(());
        }
        let store = store.ok_or_else(|| Fault::titled("Add a Store First", "Save the ID, slug and API key of a PayNow store. You find them in the PayNow dashboard.").fix("Add Store", form_screen(None)))?;
        if kind == "events" {
            let id = text(&screen["store"], "id").to_owned();
            let store = saved.iter().find(|s| s["id"] == id.as_str()).unwrap_or(store);
            let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(0) + 1 } else { 0 };
            let hook = kit::enc(&kit::id(&screen["entry"]["id"]));
            let suffix = if page > 0 { format!("?page={page}") } else { String::new() };
            let found = self.get(store, &format!("webhooks/{hook}/history{suffix}")).await?;
            let known: Vec<String> = if page > 0 { array(&screen["rows"]).iter().map(|e| kit::id(&e["id"])).collect() } else { vec![] };
            let fresh: Vec<Value> = array(&found["history"]).iter().filter(|e| !known.contains(&kit::id(&e["id"]))).cloned().collect();
            screen["more"] = json!(fresh.len() >= 10);
            screen["page"] = found["page"].as_u64().filter(|_| page == 0).map_or(json!(page), |n| json!(n));
            kit::collect(screen, fresh);
            return Ok(());
        }
        screen["store"] = public(store);
        screen["stores"] = saved.iter().map(public).collect();
        let path = if kind == "orders" {
            let after = array(&screen["rows"]).last().map(|o| id(&o["id"])).filter(|_| screen["appending"] == true);
            format!("orders?limit={PAGE}{}", after.map_or_else(String::new, |last| format!("&after={}", kit::enc(&last))))
        } else {
            kind.clone()
        };
        let found = self.get(store, &path).await?;
        let Some(rows) = found.as_array() else {
            return Err(Fault::titled("Unexpected Answer", "PayNow did not answer with a list. Try again later."));
        };
        screen["more"] = json!(kind == "orders" && rows.len() == PAGE);
        kit::collect(screen, rows.iter().map(|entry| slim(&kind, entry)).collect());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (kind, rows) = (text(screen, "kind"), array(&screen["rows"]));
        match kind {
            "details" => self.details(screen, view),
            "event" => self.event(screen, view),
            "form" => {
                let store = &screen["store"];
                let editing = store.is_object();
                let save = view.submit(if editing { "Save Store" } else { "Add Store" }, "save", Value::Null);
                let mut fields = vec![if editing {
                    kit::describe("ID", text(store, "id"))
                } else {
                    kit::field("TextField", "id", "ID", screen, json!(""), json!({"placeholder": "123456789012345678", "required": true}))
                }];
                fields.extend([
                    kit::field("TextField", "name", "Name", screen, store["name"].clone(), json!({"placeholder": "My Cool Store", "required": true})),
                    kit::field("TextField", "slug", "Slug", screen, store["slug"].clone(), json!({"placeholder": "my-cool-store", "required": true})),
                    kit::field("PasswordField", "apiKey", "API Key", screen, json!(""), json!({"placeholder": if editing { "Leave empty to keep the saved one" } else { "pnapi_v1_…" }})),
                    kit::describe("Slug", "It opens the right store in the dashboard. Turn on “Include active store in URLs” in your PayNow account settings for this."),
                    kit::describe("API Key", "It is saved encrypted on this computer."),
                ]);
                Page::new(if editing { "Edit Store" } else { "Add Store" }, kit::form(fields, vec![save]))
            }
            "stores" => {
                let add = view.action("Add Store", "push", form_screen(None));
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|store| {
                        let is_current = store["id"] == screen["current"];
                        let mut actions = vec![];
                        if !is_current {
                            actions.push(view.action("Set as Current Store", "use", store["id"].clone()));
                        }
                        actions.extend([
                            view.action("Edit Store", "push", form_screen(Some(store))),
                            add.clone(),
                            kit::copy(view, "Copy Store ID", text(store, "id"), "Copied Store ID"),
                            kit::danger(view, "Remove Store", "remove", store.clone()),
                        ]);
                        let accessories = if is_current { vec![kit::tag("Current", "green")] } else { vec![] };
                        Row { id: text(store, "id"), title: text(store, "name"), subtitle: text(store, "slug"), icon: kit::icon("Globe", "secondaryText"), accessories, actions, ..Row::default() }.build()
                    })
                    .collect();
                if items.is_empty() {
                    items.push(ui::empty("List.EmptyView", "No Stores Yet", "Add a PayNow store to see its products and orders.", &[add]));
                }
                Page::new("PayNow Stores", kit::list(items, json!({"searchBarPlaceholder": "Search stores"})))
            }
            _ => {
                let store = &screen["store"];
                let mut items: Vec<Value> = if kind == "events" {
                    rows.iter()
                        .map(|event| {
                            let event_id = id(&event["id"]);
                            let state = text(event, "state");
                            let actions = vec![
                                view.action("View Event Details", "push", json!({"kind": "event", "entry": event})),
                                kit::copy(view, "Copy Event ID", &event_id, "Copied ID"),
                                kit::copy(view, "Copy Event Payload", &event["payload"].to_string(), "Copied Payload"),
                                kit::refresh(view),
                            ];
                            let accessories = vec![kit::tag(kit::title_case(state), state_color(state)), kit::date(text(event, "created_at"))];
                            Row { id: &event_id, title: &event_id, subtitle: text(event, "event"), accessories, actions, ..Row::default() }.build()
                        })
                        .collect()
                } else {
                    rows.iter().map(|entry| self.entry(view, kind, entry, store)).collect()
                };
                if items.is_empty() {
                    let again = kit::refresh(view);
                    items.push(ui::empty("List.EmptyView", &format!("No {}", kit::title_case(kind)), "PayNow has nothing to show here yet.", &[again]));
                }
                let mut props = json!({"searchBarPlaceholder": format!("Search {kind}")});
                if let Some(filter) = self.store_filter(screen, view) {
                    props["searchBarAccessory"] = filter;
                }
                Page::new(format!("{} · {}", kit::title_case(kind), text(store, "name")), kit::list(items, props))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => self.save(ctx, payload, screen).await,
            "use" | "store" => {
                let chosen = if verb == "store" { payload["formValues"]["value"].clone() } else { data };
                kit::remember(ctx, "current-store", &chosen).await?;
                Ok(After::Reload)
            }
            "remove" => {
                let name = text(&data, "name").to_owned();
                if !kit::confirm(ctx, "Remove this store?", &format!("“{name}” and its saved API key are removed from Tezbar. The store itself does not change."), "Remove").await? {
                    return Ok(After::Stay);
                }
                secrets::update(ctx, "stores", move |saved| {
                    if let Some(all) = saved["stores"].as_array_mut() {
                        all.retain(|s| s["id"] != data["id"]);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Store Removed".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_name_their_period() {
        let product = |value: u64, once: bool| json!({"price": 1999, "allow_subscription": true, "allow_one_time_purchase": once, "subscription_interval_value": value, "subscription_interval_scale": "month"});
        assert_eq!(price(&product(1, false), "EUR"), "€19.99/month");
        assert_eq!(price(&product(3, false), "USD"), "$19.99/3 months");
        assert_eq!(price(&product(1, true), "USD"), "$19.99");
        assert_eq!(price(&json!({}), "USD"), "");
    }

    #[test]
    fn availability_depends_on_the_time() {
        let now = kit::when("2024-06-01").unwrap();
        for (product, expected) in [
            (json!({}), "Active"),
            (json!({"is_hidden": true}), "Hidden"),
            (json!({"enabled_at": "2024-07-01T00:00:00Z"}), "Scheduled"),
            (json!({"enabled_until": "2024-05-01T00:00:00Z"}), "Expired"),
        ] {
            assert_eq!(availability(&product, now), expected);
        }
    }

    #[test]
    fn stores_and_webhooks() {
        let stores = [json!({"id": "1"}), json!({"id": "2"})];
        assert_eq!(current(&stores, &json!("2")), Some(&stores[1]));
        assert_eq!(current(&stores, &json!("gone")), Some(&stores[0]));
        assert_eq!(current(&[], &json!(null)), None);
        let hook = slim("webhooks", &json!({"id": "1", "url": "u", "secret": "whsec", "subscribed_to": "OnRefund,OnChargeback"}));
        assert!(!hook.to_string().contains("whsec"));
        assert_eq!((events(&hook), events(&json!({}))), (2, 0));
        assert!(fenced("{\"a\": \"```\"}").starts_with("````json\n"));
    }
}
