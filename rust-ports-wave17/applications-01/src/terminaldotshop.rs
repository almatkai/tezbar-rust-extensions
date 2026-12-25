//! Terminal Shop: coffee, cart, checkout and subscriptions through the public API of the shop.
//!
//! Card numbers are never typed here. The shop gives an address of its own page for them.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const API: &str = "https://api.terminal.shop";
/// The shop lists nothing without a region, and nothing for Europe at the moment.
const REGION: &str = "na";

fn money(cents: &Value) -> String {
    let Some(cents) = cents.as_i64() else { return String::new() };
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}${}.{:02}", cents / 100, cents % 100)
}

fn count(items: u64) -> String {
    if items == 1 { "1 item".into() } else { format!("{items} items") }
}

fn quantity(cart: &Value, variant: &str) -> u64 {
    kit::array(&cart["items"]).iter().filter(|item| item["productVariantID"] == variant).filter_map(|item| item["quantity"].as_u64()).fold(0, u64::saturating_add)
}

fn total_items(cart: &Value) -> u64 {
    kit::array(&cart["items"]).iter().filter_map(|item| item["quantity"].as_u64()).fold(0, u64::saturating_add)
}

/// Product and variant behind the id of a variant.
fn variant<'a>(products: &'a Value, id: &str) -> Option<(&'a Value, &'a Value)> {
    kit::array(products).iter().find_map(|product| Some((product, kit::array(&product["variants"]).iter().find(|one| one["id"] == id)?)))
}

fn variant_name(products: &Value, id: &str) -> String {
    variant(products, id).map_or_else(|| "Unknown Product".into(), |(product, one)| {
        let several = kit::array(&product["variants"]).len() > 1;
        let extra = if several { format!(" ({})", text(one, "name")) } else { String::new() };
        ui::clean_line(&format!("{}{extra}", text(product, "name")), 200)
    })
}

fn address_line(address: &Value) -> String {
    let parts = ["street1", "street2", "city", "province", "zip", "country"];
    ui::clean_line(&parts.map(|part| text(address, part)).into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(", "), 500)
}

fn card_line(card: &Value) -> String {
    ui::clean_line(&format!("{} •••• {}", kit::title_case(text(card, "brand")), kit::id(&card["last4"])), 100)
}

fn expiry(card: &Value) -> String {
    match (card["expiration"]["month"].as_u64(), card["expiration"]["year"].as_u64()) {
        (Some(month), Some(year)) => format!("until {month:02}/{year}"),
        _ => String::new(),
    }
}

fn by_id<'a>(list: &'a Value, id: &Value) -> Option<&'a Value> {
    kit::array(list).iter().find(|one| id.is_string() && one["id"] == *id)
}

struct Shop<'a>(&'a Value);

impl Shop<'_> {
    fn token(&self) -> &str {
        text(self.0, "accessToken").trim()
    }

    fn setup(title: &str, message: &str) -> Fault {
        Fault::setup(title, format!("{message} Create a token in a terminal with the command: ssh terminal.shop -t tokens"), None)
    }

    fn request(&self, method: Method, path: &str, body: Option<Value>) -> Request {
        let mut request = Request::new(method, format!("{API}{path}")).header("x-terminal-region", REGION);
        if !self.token().is_empty() {
            request = request.bearer(self.token());
        }
        match body {
            Some(body) => request.body(Body::Json(body)),
            None => request,
        }
    }

    fn judge(reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
        if matches!(reply.status, 401 | 403) {
            return Err(Self::setup("Not Signed In", "Terminal Shop did not accept the access token from the settings."));
        }
        if matches!(reply.status, 400 | 409 | 422) {
            let answer = reply.json().unwrap_or_default();
            let said = [text(&answer, "message"), text(&answer["error"], "message")].into_iter().find(|said| !said.is_empty()).unwrap_or("It gave no reason.");
            return Err(Fault::titled("Terminal Shop Refused", ui::clean_line(said, 500)));
        }
        Ok(kit::judge(reply, "Terminal Shop")?["data"].clone())
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        Self::judge(kit::read(|| self.request(Method::GET, path, None)).await?)
    }

    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        if self.token().is_empty() {
            return Err(Self::setup("Connect Terminal Shop", "This needs an access token in the settings."));
        }
        Self::judge(kit::write(self.request(method, path, body)).await?)
    }

    async fn load_home(&self, screen: &mut Value) -> Result<(), Fault> {
        screen["products"] = self.get("/product").await?;
        screen["signedIn"] = json!(!self.token().is_empty());
        if !self.token().is_empty() {
            screen["cart"] = self.get("/cart").await?;
            screen["subscriptions"] = self.get("/subscription").await?;
        }
        Ok(())
    }

    /// Everything the last page before an order has to show.
    async fn load_review(&self, screen: &mut Value) -> Result<(), Fault> {
        screen["products"] = self.get("/product").await?;
        screen["addresses"] = self.get("/address").await?;
        screen["cards"] = self.get("/card").await?;
        if screen["purpose"] == "cart" {
            screen["cart"] = self.get("/cart").await?;
        }
        if !screen["key"].is_string() {
            // The same key in a repeated attempt makes the shop place the order only once.
            screen["key"] = json!(kit::random_hex(16)?);
        }
        Ok(())
    }

    async fn order(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let Some(review) = Review::of(screen) else {
            return Err(Fault::titled("Something Is Missing", "Choose an address and a card first."));
        };
        let message = format!("{}\nTo: {}\nCard: {}\n\nThe card is charged.", review.price, review.address, review.card);
        if screen["purpose"] != "cart" {
            if !kit::confirm(ctx, &format!("Subscribe to {}?", review.name), &message, "Subscribe").await? {
                return Ok(After::Stay);
            }
            let body = json!({"id": screen["variant"], "productVariantID": screen["variant"], "quantity": 1, "cardID": screen["card"], "addressID": screen["address"]});
            self.change(Method::POST, "/subscription", Some(body)).await?;
            return Ok(After::Fresh(json!({"kind": "done", "title": "Subscribed", "message": format!("You are subscribed to {}.", review.name)})));
        }
        if !kit::confirm(ctx, "Place This Order?", &message, "Place Order").await? {
            return Ok(After::Stay);
        }
        let request = self.request(Method::POST, "/cart/convert", None).header("idempotency-key", text(screen, "key"));
        let order = Self::judge(kit::write(request).await?)?;
        let order = if order["order"].is_object() { order["order"].clone() } else { order };
        Ok(After::Fresh(json!({"kind": "order", "order": order, "products": screen["products"]})))
    }

    async fn add_address(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let value = |name: &str| ui::clean_line(text(form, name), 300);
        let mut errors: Vec<(&str, String)> = vec![];
        for (name, title) in [("name", "name"), ("street1", "street"), ("city", "city"), ("zip", "ZIP or postal code")] {
            if value(name).is_empty() {
                errors.push((name, format!("Enter the {title}")));
            }
        }
        let country = value("country").to_uppercase();
        if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
            errors.push(("country", "Enter the two letters of the country, such as US".into()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let mut body = json!({"country": country});
        for name in ["name", "street1", "street2", "city", "province", "zip", "phone"] {
            let value = value(name);
            if !value.is_empty() {
                body[name] = json!(value);
            }
        }
        self.change(Method::POST, "/address", Some(body)).await?;
        Ok(After::Done("Address Saved".into(), String::new()))
    }

    fn draw_home(&self, screen: &Value, view: &mut View) -> Page {
        let (products, cart) = (&screen["products"], &screen["cart"]);
        let shared = [
            view.action("Open Cart", "push", json!({"kind": "cart"})),
            view.action("Manage Addresses", "push", json!({"kind": "addresses", "purpose": "manage"})),
            view.action("Manage Cards", "push", json!({"kind": "cards", "purpose": "manage"})),
            kit::refresh(view),
            view.action("Open Settings", "settings", Value::Null),
        ];
        let mut children = vec![];
        if screen["signedIn"] != true {
            let actions = vec![shared[4].clone(), kit::copy(view, "Copy Terminal Command", "ssh terminal.shop -t tokens", "Copied command")];
            children.push(Row { id: "connect", title: "Connect your account to order", subtitle: "An access token is needed", icon: kit::icon("person", "orange"), actions, ..Row::default() }.build());
        } else if total_items(cart) > 0 {
            let accessories = vec![kit::note(money(&cart["subtotal"]))];
            let title = format!("Your cart: {}", count(total_items(cart)));
            children.push(Row { id: "cart", title: &title, icon: json!("🛒"), accessories, actions: shared.to_vec(), ..Row::default() }.build());
        }
        let (mut featured, mut others) = (vec![], vec![]);
        for product in kit::array(products) {
            let variants = kit::array(&product["variants"]);
            let only = product["subscription"] == "required";
            let mut actions = vec![];
            let mut held = 0;
            for one in variants {
                let id = text(one, "id");
                let (size, have) = (if variants.len() > 1 { format!(" {}", text(one, "name")) } else { String::new() }, quantity(cart, id));
                held += have;
                if !only {
                    actions.push(view.action(&format!("Add{size} to Cart"), "quantity", json!({"variant": id, "quantity": have + 1})));
                    if have > 0 {
                        actions.push(view.action(&format!("Remove One{size} From Cart"), "quantity", json!({"variant": id, "quantity": have - 1})));
                    }
                }
                if only || product["subscription"] == "allowed" {
                    actions.push(view.action(&format!("Subscribe{size}"), "push", json!({"kind": "addresses", "purpose": "subscription", "variant": id})));
                }
            }
            actions.push(view.action("Show Description", "push", json!({"kind": "product", "product": product})));
            actions.extend_from_slice(&shared);
            let subscribed = kit::array(&screen["subscriptions"]).iter().any(|one| variants.iter().any(|v| v["id"] == one["productVariantID"]));
            let mut accessories = vec![];
            if subscribed {
                accessories.push(kit::tag("Subscribed", "green"));
            } else if only {
                accessories.push(kit::tag("Subscription Only", "purple"));
            }
            if held > 0 {
                accessories.push(kit::tag(format!("{held} in Cart"), "blue"));
            }
            accessories.push(kit::note(variants.first().map(|one| money(&one["price"])).unwrap_or_default()));
            let row = Row {
                id: text(product, "id"), title: text(product, "name"), subtitle: variants.first().map_or("", |one| text(one, "name")),
                icon: json!("☕"), accessories, actions, ..Row::default()
            };
            let star = &product["tags"]["featured"];
            if *star == true || star == "true" { featured.push(row.build()) } else { others.push(row.build()) }
        }
        if featured.is_empty() && others.is_empty() {
            children = vec![ui::empty("List.EmptyView", "No Products", "The shop lists nothing at the moment. Try again later.", &shared[3..])];
        }
        for (title, rows) in [("Featured", featured), ("Originals", others)] {
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        Page::new("Terminal Shop", kit::list(children, json!({"searchBarPlaceholder": "Filter products"})))
    }
}

/// What the user agrees to.
struct Review {
    name: String,
    price: String,
    address: String,
    card: String,
}

impl Review {
    fn of(screen: &Value) -> Option<Self> {
        let cart = screen["purpose"] == "cart";
        let from = if cart { &screen["cart"] } else { screen };
        let (address, card) = if cart { (&from["addressID"], &from["cardID"]) } else { (&screen["address"], &screen["card"]) };
        let address = by_id(&screen["addresses"], address)?;
        let card = by_id(&screen["cards"], card)?;
        let (name, price) = if cart {
            let amount = &from["amount"];
            let total = if amount["total"].is_i64() {
                amount["total"].clone()
            } else {
                json!(amount["subtotal"].as_i64().or(from["subtotal"].as_i64())?.checked_add(amount["shipping"].as_i64().unwrap_or(0))?)
            };
            let shipping = if amount["shipping"].is_i64() { format!("including {} for shipping", money(&amount["shipping"])) } else { "shipping may be added".into() };
            (count(total_items(from)), format!("{}, {shipping}", money(&total)))
        } else {
            let (_, one) = variant(&screen["products"], text(screen, "variant"))?;
            (variant_name(&screen["products"], text(screen, "variant")), format!("{} for each delivery, shipping may be added", money(&one["price"])))
        };
        let address = format!("{}, {}", kit::show(&address["name"]), address_line(address));
        Some(Self { name, price, address, card: card_line(card) })
    }
}

fn draw_cart(screen: &Value, view: &mut View) -> Page {
    let cart = &screen["cart"];
    let refresh = kit::refresh(view);
    if total_items(cart) == 0 {
        let empty = ui::empty("List.EmptyView", "Your Cart Is Empty", "Go back and add some coffee.", &[refresh]);
        return Page::new("Cart", kit::list(vec![empty], json!({})));
    }
    let checkout = view.action("Check Out", "push", json!({"kind": "addresses", "purpose": "cart"}));
    let clear = kit::danger(view, "Empty Cart", "empty", Value::Null);
    let mut rows = vec![];
    for item in kit::array(&cart["items"]) {
        let (id, have) = (text(item, "productVariantID"), item["quantity"].as_u64().unwrap_or(0));
        let actions = vec![
            checkout.clone(),
            view.action("Add One More", "quantity", json!({"variant": id, "quantity": have + 1})),
            view.action("Remove One", "quantity", json!({"variant": id, "quantity": have.saturating_sub(1)})),
            view.action("Remove From Cart", "quantity", json!({"variant": id, "quantity": 0})),
            clear.clone(),
            refresh.clone(),
        ];
        let accessories = vec![kit::note(format!("{have} ×")), kit::note(money(&item["subtotal"]))];
        rows.push(Row { id, title: &variant_name(&screen["products"], id), icon: json!("☕"), accessories, actions, ..Row::default() }.build());
    }
    let total = Row { id: "checkout", title: "Check Out", icon: kit::icon("arrowright", "green"), accessories: vec![kit::note(money(&cart["subtotal"]))], actions: vec![checkout, clear, refresh], ..Row::default() };
    let children = vec![ui::section("Items", rows), ui::section("Total Without Shipping", vec![total.build()])];
    Page::new("Cart", kit::list(children, json!({"searchBarPlaceholder": "Filter items"})))
}

/// The lists of addresses and cards: to choose from during a checkout, or to manage.
fn draw_choice(screen: &Value, view: &mut View) -> Page {
    let addresses = screen["kind"] == "addresses";
    let manage = screen["purpose"] == "manage";
    let refresh = kit::refresh(view);
    let add = if addresses { view.action("Add Address", "push", json!({"kind": "address-form"})) } else { view.action("Add Card in Browser", "collect", Value::Null) };
    let mut rows = vec![];
    for one in kit::array(&screen["list"]) {
        let id = text(one, "id");
        let (title, subtitle, note) = if addresses { (kit::show(&one["name"]), address_line(one), String::new()) } else { (card_line(one), String::new(), expiry(one)) };
        let mut actions = vec![];
        if !manage {
            actions.push(view.action(if addresses { "Ship to This Address" } else { "Pay With This Card" }, "choose", id));
        }
        actions.push(add.clone());
        actions.push(refresh.clone());
        let what = json!({"id": id, "name": if addresses { &subtitle } else { &title }});
        actions.push(kit::danger(view, if addresses { "Delete Address" } else { "Delete Card" }, "delete", what));
        let icon = if addresses { json!("🏠") } else { json!("💳") };
        rows.push(Row { id, title: &title, subtitle: &subtitle, icon, accessories: vec![kit::note(note)], actions, ..Row::default() }.build());
    }
    let (title, label, hint) = if addresses {
        (if manage { "Addresses" } else { "Choose an Address" }, "Add Address", "")
    } else {
        (if manage { "Cards" } else { "Choose a Card" }, "Add Card in Browser", "Refresh this list afterwards")
    };
    rows.push(Row { id: "add", title: label, subtitle: hint, icon: kit::icon("plus", "blue"), actions: vec![add, refresh], ..Row::default() }.build());
    Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": "Filter"})))
}

fn draw_review(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let cart = screen["purpose"] == "cart";
    let Some(review) = Review::of(screen).filter(|_| !cart || total_items(&screen["cart"]) > 0) else {
        let markdown = "# Nothing to Order\n\nThe cart is empty, or its address or card is no longer there. Go back and choose again.";
        return Page::new("Check Out", kit::detail(markdown, &[], vec![refresh]));
    };
    let order = view.action(if cart { "Place Order" } else { "Subscribe" }, "order", Value::Null);
    let mut markdown = format!("# {}\n\n", if cart { "Check Your Order".into() } else { ui::escape_markdown(&format!("Subscribe to {}", review.name)) });
    if cart {
        for item in kit::array(&screen["cart"]["items"]) {
            let name = variant_name(&screen["products"], text(item, "productVariantID"));
            markdown += &format!("- {} × {}: {}\n", item["quantity"].as_u64().unwrap_or(0), ui::escape_markdown(&name), money(&item["subtotal"]));
        }
    }
    let rows = [("Total", review.price), ("Ship To", review.address), ("Card", review.card)];
    Page::new("Check Out", kit::detail(&markdown, &rows, vec![order, refresh]))
}

fn draw_order(screen: &Value, view: &mut View) -> Page {
    let order = &screen["order"];
    let mut markdown = "# Thank You!\n\nYour order was placed.\n\n".to_owned();
    for item in kit::array(&order["items"]) {
        let name = Some(kit::show(&item["description"])).filter(|name| !name.is_empty()).unwrap_or_else(|| variant_name(&screen["products"], text(item, "productVariantID")));
        markdown += &format!("- {} × {}\n", item["quantity"].as_u64().unwrap_or(0), ui::escape_markdown(&name));
    }
    let mut actions = vec![];
    if !text(&order["tracking"], "url").is_empty() {
        actions.push(view.action("Track Package", "open", text(&order["tracking"], "url")));
    }
    let id = kit::id(&order["id"]);
    actions.push(kit::copy(view, "Copy Order Number", &id, "Copied order number"));
    actions.push(kit::refresh(view));
    let tracking = format!("{} {}", kit::show(&order["tracking"]["service"]), kit::id(&order["tracking"]["number"]));
    let rows = [("Order", id), ("Coffee", money(&order["amount"]["subtotal"])), ("Shipping", money(&order["amount"]["shipping"])), ("Tracking", tracking.trim().to_owned())];
    Page::new("Order Placed", kit::detail(&markdown, &rows, actions))
}

fn draw_address_form(screen: &Value, view: &mut View) -> Page {
    let submit = view.submit("Save Address", "save-address", Value::Null);
    let fields = [
        ("name", "Name", "", true), ("street1", "Street", "", true), ("street2", "Street, Line 2", "Optional", false), ("city", "City", "", true),
        ("province", "State or Province", "Optional", false), ("zip", "ZIP or Postal Code", "", true), ("country", "Country", "Two letters, such as US", true),
        ("phone", "Phone", "Optional", false),
    ];
    let fields = fields
        .map(|(id, title, hint, required)| kit::field("TextField", id, title, screen, json!(if id == "country" { "US" } else { "" }), json!({"placeholder": hint, "required": required})))
        .to_vec();
    Page::new("Add Address", kit::form(fields, vec![submit]))
}

impl App for Shop<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "home"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "cart" | "addresses" | "cards" | "review") && self.token().is_empty() {
            return Err(Self::setup("Connect Terminal Shop", "This needs an access token in the settings."));
        }
        match kind.as_str() {
            "home" => self.load_home(screen).await,
            "cart" => {
                screen["products"] = self.get("/product").await?;
                screen["cart"] = self.get("/cart").await?;
                Ok(())
            }
            "addresses" => self.get("/address").await.map(|list| screen["list"] = list),
            "cards" => self.get("/card").await.map(|list| screen["list"] = list),
            "review" => self.load_review(screen).await,
            "order" => {
                let id = kit::id(&screen["order"]["id"]);
                // The order is placed already: what is known of it stays when this fails.
                if let Ok(order) = self.get(&format!("/order/{}", sdk::encode_component(&id))).await {
                    if order["id"] == id.as_str() {
                        screen["order"] = order;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "cart" => draw_cart(screen, view),
            "addresses" | "cards" => draw_choice(screen, view),
            "address-form" => draw_address_form(screen, view),
            "review" => draw_review(screen, view),
            "order" => draw_order(screen, view),
            "done" => {
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(screen, "title")), ui::escape_markdown(text(screen, "message")));
                Page::new(text(screen, "title"), kit::detail(&markdown, &[], vec![]))
            }
            "product" => {
                let product = &screen["product"];
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(product, "name")), ui::escape_markdown(&ui::bounded(text(product, "description"), 10_000)));
                let prices: Vec<(&str, String)> = kit::array(&product["variants"]).iter().map(|one| (text(one, "name"), money(&one["price"]))).collect();
                Page::new(text(product, "name"), kit::detail(&markdown, &prices, vec![]))
            }
            _ => self.draw_home(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "quantity" => {
                let number = data["quantity"].as_u64().unwrap_or(0);
                self.change(Method::PUT, "/cart/item", Some(json!({"productVariantID": data["variant"], "quantity": number}))).await?;
                let message = if number == 0 { "Removed from the cart".into() } else { format!("{number} in the cart") };
                Ok(After::Changed("Cart Changed".into(), message))
            }
            "empty" => {
                if !kit::confirm(ctx, "Empty the Cart?", "Everything in it is removed.", "Empty Cart").await? {
                    return Ok(After::Stay);
                }
                self.change(Method::DELETE, "/cart", None).await?;
                Ok(After::Changed("Cart Emptied".into(), String::new()))
            }
            "choose" => {
                let addresses = screen["kind"] == "addresses";
                let mut next = json!({"kind": if addresses { "cards" } else { "review" }, "purpose": screen["purpose"], "variant": screen["variant"], "address": screen["address"]});
                next[if addresses { "address" } else { "card" }] = data.clone();
                if screen["purpose"] == "cart" {
                    let (path, field) = if addresses { ("/cart/address", "addressID") } else { ("/cart/card", "cardID") };
                    let mut body = json!({});
                    body[field] = data;
                    self.change(Method::PUT, path, Some(body)).await?;
                }
                Ok(After::Push(next))
            }
            "collect" => {
                let answer = self.change(Method::POST, "/card/collect", None).await?;
                ui::open_url(ctx, text(&answer, "url")).await?;
                Ok(After::Said("Enter the Card in the Browser".into(), "Refresh this list when you are done.".into()))
            }
            "delete" => {
                let addresses = screen["kind"] == "addresses";
                let (title, path) = if addresses { ("Delete Address?", "/address/") } else { ("Delete Card?", "/card/") };
                if !kit::confirm(ctx, title, &format!("{} is removed from your account.", text(&data, "name")), "Delete").await? {
                    return Ok(After::Stay);
                }
                self.change(Method::DELETE, &format!("{path}{}", sdk::encode_component(text(&data, "id"))), None).await?;
                Ok(After::Changed(if addresses { "Address Deleted" } else { "Card Deleted" }.into(), String::new()))
            }
            "save-address" => self.add_address(payload, screen).await,
            "order" => self.order(ctx, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Shop(&payload["preferences"]), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_exact() {
        assert_eq!([json!(2200), json!(5), json!(-150), json!(i64::MIN), json!(null), json!("x")].map(|v| money(&v)), ["$22.00", "$0.05", "-$1.50", "-$92233720368547758.08", "", ""]);
    }

    #[test]
    fn products_and_cart() {
        let products = json!([{"name": "Cron ☕", "variants": [{"id": "a", "name": "12oz"}, {"id": "b", "name": "1kg"}]}, {"name": "404", "variants": [{"id": "c", "name": "12oz"}]}]);
        assert_eq!(["a", "b", "c", "x"].map(|id| variant_name(&products, id)), ["Cron ☕ (12oz)", "Cron ☕ (1kg)", "404", "Unknown Product"]);
        let cart = json!({"items": [{"productVariantID": "a", "quantity": 2}, {"productVariantID": "b", "quantity": 1}, 7]});
        assert_eq!((quantity(&cart, "a"), quantity(&cart, "z"), total_items(&cart), total_items(&json!(null))), (2, 0, 3, 0));
        assert_eq!((count(1), count(3)), ("1 item".into(), "3 items".into()));
    }

    #[test]
    fn a_review_needs_everything() {
        let screen = json!({
            "purpose": "cart", "addresses": [{"id": "s1", "name": "Анна", "street1": "Main 1", "city": "Oslo", "country": "NO"}],
            "cards": [{"id": "c1", "brand": "visa", "last4": "4242", "expiration": {"month": 3, "year": 2030}}],
            "cart": {"subtotal": 4400, "amount": {"subtotal": 4400, "shipping": 800}, "addressID": "s1", "cardID": "c1", "items": [{"productVariantID": "a", "quantity": 2}]},
        });
        let review = Review::of(&screen).unwrap();
        assert_eq!((review.price.as_str(), review.address.as_str(), review.card.as_str()), ("$52.00, including $8.00 for shipping", "Анна, Main 1, Oslo, NO", "Visa •••• 4242"));
        assert_eq!(expiry(&screen["cards"][0]), "until 03/2030");
        for missing in ["addressID", "cardID"] {
            let mut other = screen.clone();
            other["cart"][missing] = json!(null);
            assert!(Review::of(&other).is_none(), "{missing}");
        }
    }
}
