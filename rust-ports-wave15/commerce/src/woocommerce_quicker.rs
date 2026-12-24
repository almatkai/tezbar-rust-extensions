//! WooCommerce: orders, customers and products of one or more stores.
use crate::{html, kit::{self, answer, array, id, number, Fault, After, App, Page, Row, View}, secrets};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const PAGE: usize = 20;
const KEY_HELP: &str = "Check the consumer key and secret of this store, and that the key may read everything.";

struct Woo<'a> {
    command: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Woo { command }, ctx, op, payload, state).await
}

/// The saved stores with their keys, favourites first.
async fn stores(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let mut stores = array(&secrets::load(ctx, "stores").await?["stores"]).to_vec();
    stores.sort_by_cached_key(|s| (s["favourite"] != true, text(s, "name").to_lowercase()));
    Ok(stores)
}

/// A store without its keys: only this part may reach a view or the session.
fn public(store: &Value) -> Value {
    let mut shown = store.clone();
    if let Some(fields) = shown.as_object_mut() {
        fields.retain(|name, _| name != "key" && name != "secret");
    }
    shown
}

fn amount(raw: &Value, symbol: &str, store: &Value) -> String {
    let Some(value) = number(raw) else { return kit::show(raw) };
    let format = &store["format"];
    let places = format["places"].as_u64().unwrap_or(2).min(6) as usize;
    let decimal = format["decimal"].as_str().filter(|s| !s.is_empty()).unwrap_or(".");
    let thousands = format["thousands"].as_str().unwrap_or(",");
    let sign = if value < 0.0 { "-" } else { "" };
    let symbol = if symbol.is_empty() { text(format, "symbol").to_owned() } else { html::decode(symbol) };
    format!("{sign}{symbol} {}", kit::grouped(value.abs(), places, decimal, thousands)).trim().to_owned()
}

fn product_price(product: &Value, store: &Value) -> String {
    if kit::show(&product["price"]).is_empty() {
        return "No price".into();
    }
    let range = &product["bundle_price"]["price"];
    if product["type"] == "bundle" && range.is_object() {
        let (low, high) = (amount(&range["min"]["excl_tax"], "", store), amount(&range["max"]["excl_tax"], "", store));
        return if low == high { low } else { format!("{low} – {high}") };
    }
    amount(&product["price"], "", store)
}

fn form_screen(store: Option<&Value>) -> Value {
    json!({"kind": "form", "store": store.map(public)})
}

/// Reads from one store. `local` stores may use http or a certificate they signed themselves.
async fn get(store: &Value, path: &str) -> Result<web::Reply, Fault> {
    let url = format!("{}/wp-json/wc/v3/{path}", text(store, "url"));
    let token = format!("Basic {}", STANDARD.encode(format!("{}:{}", text(store, "key"), text(store, "secret"))));
    let local = store["local"] == true;
    if !local && url.starts_with("http://") {
        return Err(Fault::titled("Not a Secure Address", "The keys would be sent readable by others. Use an https address, or mark the store as local."));
    }
    if local && !cfg!(feature = "fixture-network") {
        return Ok(relaxed(&url, &token).await?);
    }
    let request = || {
        let request = web::Request::get(&url).header("Authorization", token.as_str());
        if local { request.allow_http() } else { request }
    };
    Ok(kit::read(request).await?)
}

/// Like `web::Request`, but accepts any certificate. Only for stores marked as local.
async fn relaxed(url: &str, token: &str) -> Result<web::Reply, String> {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .user_agent("Tezbar-Extension/0.1")
        .build()
        .map_err(|_| "Could not start the HTTP client")?;
    let sent = client.get(url).header("Authorization", token).send().await;
    let mut response = sent.map_err(|_| "Could not reach the store. Check that it is running.")?;
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
        if body.len() + chunk.len() > web::JSON_LIMIT {
            return Err("The store's response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(web::Reply { status, headers, body })
}

fn understand(reply: web::Reply, store: &Value) -> Result<Value, Fault> {
    if reply.status == 404 {
        return Err(Fault::titled("WooCommerce Not Found", "This address has no WooCommerce API. Check the store address, and that WordPress permalinks are not set to Plain.").fix("Edit Store", form_screen(Some(store))));
    }
    let keys = matches!(reply.status, 401 | 403);
    answer(reply, "WooCommerce", KEY_HELP).map_err(|fault| if keys { fault.fix("Edit Store", form_screen(Some(store))) } else { fault })
}

fn store_row(view: &mut View, store: &Value, first: Vec<String>) -> Value {
    let mut actions = first;
    actions.push(view.action("Edit Store", "push", form_screen(Some(store))));
    let mut accessories = vec![];
    if store["local"] == true {
        accessories.push(kit::tag("Local", "blue"));
    }
    if store["favourite"] == true {
        accessories.push(kit::tag("Favorite", "yellow"));
    }
    Row { id: text(store, "id"), title: text(store, "name"), subtitle: text(store, "url"), icon: kit::icon("Globe", "secondaryText"), accessories, actions, ..Row::default() }.build()
}

impl Woo<'_> {
    fn kind(&self) -> &'static str {
        match self.command {
            "woocommerce-customers" => "customers",
            "woocommerce-products" => "products",
            _ => "orders",
        }
    }

    async fn list(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = stores(ctx).await?;
        let wanted = text(&screen["store"], "id").to_owned();
        let store = saved.iter().find(|s| s["id"] == wanted.as_str()).ok_or_else(|| Fault::titled("Store Removed", "This store is no longer saved. Open the command again."))?;
        screen["store"] = public(store);
        let kind = self.kind();
        let filter = match (text(screen, "filter"), kind) {
            ("", "customers") => "all",
            ("", "products") => "any",
            (chosen, _) => chosen,
        };
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let mut path = format!("{kind}?per_page={PAGE}&page={page}");
        if kind == "orders" {
            path.push_str("&orderby=date");
        }
        if !filter.is_empty() {
            path.push_str(&format!("&{}={}", if kind == "customers" { "role" } else { "status" }, kit::enc(filter)));
        }
        if !text(screen, "query").is_empty() {
            path.push_str(&format!("&search={}", kit::enc(text(screen, "query"))));
        }
        let reply = get(store, &path).await?;
        let pages = reply.header("x-wp-totalpages").and_then(|n| n.parse::<u64>().ok());
        let found = understand(reply, store)?;
        let Some(rows) = found.as_array() else {
            return Err(Fault::titled("Unexpected Answer", "The store did not answer with a list. Check the store address."));
        };
        screen["more"] = json!(pages.map_or(rows.len() == PAGE, |pages| page < pages));
        screen["page"] = json!(page);
        kit::collect(screen, rows.clone());
        Ok(())
    }

    fn row(&self, view: &mut View, entry: &Value, store: &Value) -> Value {
        let number = id(&entry["id"]);
        let link = match self.kind() {
            "customers" => format!("{}/wp-admin/user-edit.php?user_id={}", text(store, "url"), kit::enc(&number)),
            _ => format!("{}/wp-admin/post.php?post={}&action=edit", text(store, "url"), kit::enc(&number)),
        };
        let mut actions = vec![view.action("Open in WooCommerce", "open", link.as_str())];
        let again = kit::refresh(view);
        let row_id = format!("entry-{number}");
        let mut row = match self.kind() {
            "customers" => {
                let name = format!("{} {}", text(entry, "first_name"), text(entry, "last_name"));
                let title = [name.trim(), text(entry, "username"), text(entry, "email")].into_iter().find(|s| !s.is_empty()).unwrap_or("Customer").to_owned();
                actions.push(kit::copy(view, "Copy Email", text(entry, "email"), "Copied Email"));
                Row {
                    id: &row_id,
                    title: &title,
                    subtitle: text(entry, "email"),
                    icon: kit::picture(text(entry, "avatar_url"), "Person"),
                    accessories: vec![kit::tag(kit::title_case(text(entry, "role")), "secondaryText")],
                    ..Row::default()
                }
                .actions(actions)
            }
            "products" => {
                let stock = match text(entry, "stock_status") {
                    "instock" => kit::tag("In Stock", "green"),
                    "outofstock" => kit::tag("Out of Stock", "red"),
                    "onbackorder" => kit::tag("On Backorder", "orange"),
                    other => kit::tag(kit::title_case(other), "secondaryText"),
                };
                let subtitle = [text(entry, "sku"), text(entry, "type")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                Row {
                    id: &row_id,
                    title: &html::decode(text(entry, "name")),
                    subtitle,
                    icon: kit::picture(text(&entry["images"][0], "src"), "Square"),
                    accessories: vec![stock, kit::note(product_price(entry, store))],
                    ..Row::default()
                }
                .actions(actions)
            }
            _ => {
                let billing = &entry["billing"];
                let name = format!("{} {}", text(billing, "first_name"), text(billing, "last_name"));
                let status = text(entry, "status");
                let color = match status {
                    "completed" | "processing" => "green",
                    "cancelled" | "failed" | "refunded" => "red",
                    _ => "orange",
                };
                actions.push(kit::copy(view, "Copy Order Number", &number, "Copied Order Number"));
                Row {
                    id: &row_id,
                    title: format!("#{number} {}", name.trim()).trim(),
                    subtitle: text(billing, "email"),
                    icon: kit::icon("Document", "secondaryText"),
                    accessories: vec![
                        kit::note(amount(&entry["total"], text(entry, "currency_symbol"), store)),
                        kit::date([text(entry, "date_created_gmt"), text(entry, "date_created")].into_iter().find(|s| !s.is_empty()).unwrap_or_default()),
                        kit::tag(kit::title_case(status), color),
                    ],
                    ..Row::default()
                }
                .actions(actions)
            }
        };
        if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
            ids.push(json!(again));
        }
        row
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let old_id = text(&screen["store"], "id").to_owned();
        let old = stores(ctx).await?.into_iter().find(|s| s["id"] == old_id.as_str());
        let mut errors = vec![];
        let name = ui::clean_line(kit::given(payload, "name"), 200);
        if name.is_empty() {
            errors.push(("name", "Enter a name for the store.".to_owned()));
        }
        let local = kit::checked(payload, "local");
        let url = kit::server(kit::given(payload, "storeUrl")).unwrap_or_default();
        if url.is_empty() {
            errors.push(("storeUrl", "Enter the address of the store, such as https://mystore.com.".into()));
        } else if url.starts_with("http://") && !local {
            errors.push(("storeUrl", "Use an https address, or mark the store as local.".into()));
        }
        // A saved key goes only to the address it was saved for.
        let same = old.as_ref().is_some_and(|old| old["url"] == url.as_str());
        let mut key = |field: &'static str, name: &str, error: &str| {
            let typed = kit::given(payload, field);
            let kept = old.as_ref().filter(|_| same).map_or("", |old| text(old, name));
            if typed.is_empty() && kept.is_empty() {
                errors.push((field, error.to_owned()));
            }
            if typed.is_empty() { kept.to_owned() } else { typed.to_owned() }
        };
        let consumer = key("consumerKey", "key", "Enter the consumer key.");
        let secret = key("consumerSecret", "secret", "Enter the consumer secret.");
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let mut store = json!({
            "id": if old_id.is_empty() { kit::unique()? } else { old_id },
            "name": name, "url": url, "key": consumer, "secret": secret, "local": local,
            "favourite": kit::checked(payload, "favourite"),
        });
        kit::typed(screen, payload);
        let status = get(&store, "system_status").await.and_then(|reply| understand(reply, &store));
        let status = status.map_err(|fault| Fault::titled("Not Saved", format!("{} {}", fault.title, fault.message)))?;
        let settings = &status["settings"];
        let or = |name: &str, fallback: &str| settings[name].as_str().map_or(fallback.to_owned(), |s| ui::bounded(&html::decode(s), 16));
        store["format"] = json!({
            "symbol": or("currency_symbol", "$"),
            "thousands": or("thousand_separator", ","),
            "decimal": or("decimal_separator", "."),
            "places": number(&settings["number_of_decimals"]).map_or(2, |n| n.clamp(0.0, 6.0) as u64),
        });
        let title = if old.is_some() { "Store Updated" } else { "Store Added" };
        secrets::update(ctx, "stores", move |saved| {
            let mut all = array(&saved["stores"]).to_vec();
            all.retain(|s| s["id"] != store["id"]);
            all.push(store);
            saved["stores"] = json!(all);
            Ok(())
        })
        .await?;
        Ok(After::Done(title.into(), name))
    }
}

impl Row<'_> {
    fn actions(self, actions: Vec<String>) -> Value {
        Row { actions, ..self }.build()
    }
}

impl App for Woo<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.command == "manage-stores" { "stores" } else { "choose" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "form" => Ok(()),
            "list" => self.list(ctx, screen).await,
            kind => {
                let saved = stores(ctx).await?;
                if kind == "choose" {
                    match saved.as_slice() {
                        [] => return Err(Fault::titled("Add a Store First", "Save the address and API keys of a WooCommerce store. Create the keys in WordPress under WooCommerce, Settings, Advanced, REST API.").fix("Add Store", form_screen(None))),
                        [only] => {
                            *screen = json!({"kind": "list", "server": true, "store": public(only), "query": screen["query"]});
                            return self.list(ctx, screen).await;
                        }
                        _ => {}
                    }
                }
                screen["rows"] = saved.iter().map(public).collect();
                Ok(())
            }
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        match text(screen, "kind") {
            "form" => {
                let store = &screen["store"];
                let editing = store.is_object();
                let kept = if editing { "Leave empty to keep the saved one" } else { "" };
                let hint = |sample: &'static str| if editing { kept } else { sample };
                let save = view.submit(if editing { "Save Store" } else { "Add Store" }, "save", Value::Null);
                let fields = vec![
                    kit::field("TextField", "name", "Store Name", screen, store["name"].clone(), json!({"placeholder": "My Store", "required": true})),
                    kit::field("TextField", "storeUrl", "Store URL", screen, store["url"].clone(), json!({"placeholder": "https://mystore.com", "required": true})),
                    kit::field("PasswordField", "consumerKey", "Consumer Key", screen, json!(""), json!({"placeholder": hint("ck_…")})),
                    kit::field("PasswordField", "consumerSecret", "Consumer Secret", screen, json!(""), json!({"placeholder": hint("cs_…")})),
                    kit::field("Checkbox", "favourite", "Favorite", screen, json!(store["favourite"] == true), json!({"label": "List this store first"})),
                    kit::field("Checkbox", "local", "Local Store", screen, json!(store["local"] == true), json!({"label": "Allow http and self-signed certificates"})),
                    kit::describe("About Local Stores", "Turn this on only for a test store on your own computer or network. Nobody checks then that the server is really yours."),
                    kit::describe("About the Keys", "They are saved encrypted on this computer. Saving first checks that the store accepts them."),
                ];
                Page::new(if editing { "Edit Store" } else { "Add Store" }, kit::form(fields, vec![save]))
            }
            "list" => {
                let (store, kind) = (&screen["store"], self.kind());
                let (tooltip, first, options): (&str, &str, &[(&str, &str)]) = match kind {
                    "customers" => ("Filter by role", "all", &[("all", "All"), ("administrator", "Administrator"), ("editor", "Editor"), ("author", "Author"), ("contributor", "Contributor"), ("subscriber", "Subscriber"), ("customer", "Customer"), ("shop_manager", "Shop Manager")]),
                    "products" => ("Filter by status", "any", &[("any", "Any"), ("draft", "Draft"), ("pending", "Pending"), ("private", "Private"), ("publish", "Published")]),
                    _ => ("Filter by status", "", &[("", "All"), ("pending", "Pending"), ("processing", "Processing"), ("on-hold", "On Hold"), ("completed", "Completed"), ("cancelled", "Cancelled"), ("refunded", "Refunded"), ("failed", "Failed")]),
                };
                let chosen = Some(text(screen, "filter")).filter(|s| !s.is_empty()).unwrap_or(first);
                let filter = kit::choice(view, tooltip, "filter", chosen, true, options);
                let mut items: Vec<Value> = rows.iter().map(|entry| self.row(view, entry, store)).collect();
                if items.is_empty() {
                    let again = kit::refresh(view);
                    items.push(ui::empty("List.EmptyView", &format!("No {} Found", kit::title_case(kind)), "Try another search or filter.", &[again]));
                }
                let title = format!("{} · {}", kit::title_case(kind), text(store, "name"));
                Page::new(title, kit::list(items, json!({"searchBarPlaceholder": format!("Search {kind}"), "searchBarAccessory": filter})))
            }
            "choose" => {
                let items = rows
                    .iter()
                    .map(|store| {
                        let open = view.action("Select Store", "push", json!({"kind": "list", "server": true, "store": store}));
                        store_row(view, store, vec![open])
                    })
                    .collect();
                Page::new("Select a Store", kit::list(vec![ui::section("Stores", items)], json!({"searchBarPlaceholder": "Search stores"})))
            }
            _ => {
                let mut items: Vec<Value> = rows
                    .iter()
                    .map(|store| {
                        let mut row = store_row(view, store, vec![]);
                        let star = view.action(if store["favourite"] == true { "Remove from Favorites" } else { "Add to Favorites" }, "favourite", store["id"].clone());
                        let delete = kit::danger(view, "Delete Store", "delete", store.clone());
                        if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
                            ids.extend([json!(star), json!(delete)]);
                        }
                        row
                    })
                    .collect();
                let add = view.action("Add Store", "push", form_screen(None));
                items.push(Row { id: "add", title: "Add New Store", icon: kit::icon("Plus", "secondaryText"), actions: vec![add], ..Row::default() }.build());
                Page::new("Manage Stores", kit::list(items, json!({"searchBarPlaceholder": "Search stores"})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => self.save(ctx, payload, screen).await,
            "favourite" => {
                secrets::update(ctx, "stores", move |saved| {
                    for store in saved["stores"].as_array_mut().into_iter().flatten().filter(|s| s["id"] == data) {
                        store["favourite"] = json!(store["favourite"] != true);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "delete" => {
                let name = text(&data, "name").to_owned();
                if !kit::confirm(ctx, "Delete this store?", &format!("“{name}” and its saved keys are removed from Tezbar. The shop itself does not change."), "Delete").await? {
                    return Ok(After::Stay);
                }
                secrets::update(ctx, "stores", move |saved| {
                    if let Some(all) = saved["stores"].as_array_mut() {
                        all.retain(|s| s["id"] != data["id"]);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Store Deleted".into(), name))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_follow_the_store() {
        let store = json!({"format": {"symbol": "₸", "thousands": " ", "decimal": ",", "places": 0}});
        assert_eq!(amount(&json!("1234567.4"), "", &store), "₸ 1 234 567");
        assert_eq!(amount(&json!("-12.5"), "&euro;", &json!({})), "-€ 12.50");
        assert_eq!(amount(&json!("free"), "", &store), "free");
        let bundle = json!({"type": "bundle", "price": "1", "bundle_price": {"price": {"min": {"excl_tax": "5"}, "max": {"excl_tax": "9"}}}});
        assert_eq!(product_price(&bundle, &json!({"format": {"symbol": "$"}})), "$ 5.00 – $ 9.00");
        assert_eq!(product_price(&json!({"price": ""}), &store), "No price");
    }

    #[test]
    fn keys_stay_out_of_the_session() {
        let shown = public(&json!({"id": "1", "key": "ck_x", "secret": "cs_x", "name": "A"}));
        assert_eq!(shown, json!({"id": "1", "name": "A"}));
    }
}
