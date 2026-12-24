//! The public catalog of a Shopify storefront: products, collections, pages and articles.
use crate::{html, kit::{self, array, id, number, Fault, After, App, Page, Row, View}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const DEFAULT_STORE: &str = "https://demostore.mock.shop";
const PAGE: usize = 100;
/// Shopify does not page past this many products.
const REACH: usize = 25_000;

struct Shop {
    /// `None` when the address in the settings is not usable.
    store: Option<String>,
    search: bool,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Shop { store: origin(text(&payload["preferences"], "storeUrl")), search: command == "search" };
    kit::serve(&app, ctx, op, payload, state).await
}

fn origin(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let mut store = kit::server(if raw.is_empty() { DEFAULT_STORE } else { raw })?;
    for tail in ["/products.json", "/products"] {
        if store.to_lowercase().ends_with(tail) {
            store.truncate(store.len() - tail.len());
        }
    }
    Some(store)
}

fn tags(value: &Value) -> Vec<String> {
    match value {
        Value::Array(list) => list.iter().filter_map(Value::as_str).map(|s| ui::clean_line(s, 100)).collect(),
        Value::String(list) => list.split(',').map(|s| ui::clean_line(s, 100)).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

/// Only what the grid shows; a full product is far bigger.
fn brief(product: &Value) -> Value {
    let variant = &product["variants"][0];
    let image = [&product["images"][0]["src"], &product["featured_image"]["url"], &product["featured_image"], &product["image"]["src"], &product["image"]];
    let price = [&variant["price"], &product["price"]].into_iter().find_map(number);
    let available = match array(&product["variants"]) {
        [] => product["available"].clone(),
        variants => json!(variants.iter().any(|v| v["available"] == true)),
    };
    json!({
        "id": id(&product["id"]),
        "handle": text(product, "handle"),
        "title": html::decode(text(product, "title")),
        "vendor": text(product, "vendor"),
        "kind": first(product, &["product_type", "type"]),
        "image": image.iter().find_map(|v| v.as_str()),
        "price": price,
        "available": available,
        "tags": tags(&product["tags"]).into_iter().take(20).collect::<Vec<_>>(),
        "url": text(product, "url"),
    })
}

fn first<'a>(value: &'a Value, names: &[&str]) -> &'a str {
    names.iter().map(|name| text(value, name)).find(|s| !s.is_empty()).unwrap_or_default()
}

/// `true` in stock, `false` sold out, `null` unknown.
fn stock(available: &Value) -> &'static str {
    match available.as_bool() {
        Some(true) => "Available",
        Some(false) => "Sold Out",
        None => "",
    }
}

fn join(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

fn price(value: &Value, currency: &str) -> String {
    number(value).map_or_else(String::new, |amount| kit::money(amount, currency))
}

/// Merges `.json` (pictures, text) with `.js` (stock, prices in cents) of one product.
fn variants(product: &Value, live: &Value) -> Vec<Value> {
    array(&product["variants"])
        .iter()
        .map(|variant| {
            let now = array(&live["variants"]).iter().find(|v| id(&v["id"]) == id(&variant["id"]));
            let cents = now.and_then(|v| number(&v["price"])).map(|cents| cents / 100.0);
            json!({
                "id": id(&variant["id"]),
                "title": ui::clean_line(text(variant, "title"), 200),
                "price": cents.or_else(|| number(&variant["price"])),
                "available": now.map_or(&variant["available"], |v| &v["available"]),
            })
        })
        .collect()
}

impl Shop {
    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let store = self.store.as_deref().ok_or_else(|| {
            Fault::setup("Check the Store Address", "The store address in the extension settings is not a web address, such as https://mystore.myshopify.com.", None)
        })?;
        let reply = kit::read(|| web::Request::get(format!("{store}{path}")).follow().allow_http()).await?;
        match reply.status {
            200..=299 => reply.json().map_err(|_| closed_shop()),
            401 | 403 | 404 => Err(closed_shop()),
            429 => Err(Fault::titled("Too Many Requests", "The store is limiting requests. Wait a moment and refresh.")),
            status => Err(Fault::titled("The Store Did Not Answer", format!("It replied with HTTP {status}. Try again later."))),
        }
    }

    async fn currency(&self, screen: &mut Value) -> String {
        if !screen["currency"].is_string() {
            // Without it prices are shown in dollars, as the storefront does.
            let known = self.get("/meta.json").await.ok().map(|meta| text(&meta, "currency").to_owned());
            let plain = known.filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic()));
            screen["currency"] = json!(plain.unwrap_or_else(|| "USD".into()));
        }
        text(screen, "currency").to_owned()
    }

    async fn suggest(&self, query: &str, kinds: &str, currency: &str) -> Result<Value, Fault> {
        let reply = self.get(&format!("/search/suggest.json?q={}&resources%5Btype%5D={}&currency={currency}", kit::enc(query), kit::enc(kinds))).await?;
        let found = reply["resources"]["results"].clone();
        if found.is_object() { Ok(found) } else { Err(closed_shop()) }
    }

    async fn browse(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let currency = self.currency(screen).await;
        if !screen["collections"].is_array() {
            let saved = kit::recall(ctx, "collection").await;
            // The choice belongs to one store.
            if text(&saved, "store") == self.store.as_deref().unwrap_or_default() {
                screen["collection"] = saved["handle"].clone();
            }
            let reply = self.get("/collections.json?limit=250").await?;
            let slim = |c: &Value| json!([text(c, "handle"), html::decode(text(c, "title"))]);
            screen["collections"] = array(&reply["collections"]).iter().map(slim).collect();
        }
        let query = text(screen, "query").to_owned();
        if query.chars().count() >= 2 {
            let found = self.suggest(&query, "product", &currency).await?;
            screen["more"] = json!(false);
            kit::collect(screen, array(&found["products"]).iter().map(brief).collect());
            return Ok(());
        }
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) as usize + 1 } else { 1 };
        let folder = match text(screen, "collection") {
            "" => String::new(),
            handle => format!("/collections/{}", kit::enc(handle)),
        };
        let reply = self.get(&format!("{folder}/products.json?currency={currency}&limit={PAGE}&page={page}")).await?;
        let Some(found) = reply["products"].as_array() else { return Err(closed_shop()) };
        let known: Vec<String> = if page > 1 { array(&screen["rows"]).iter().map(|p| id(&p["id"])).collect() } else { vec![] };
        let fresh: Vec<Value> = found.iter().map(brief).filter(|p| !known.contains(&id(&p["id"]))).collect();
        // A store that repeats its last page has nothing more.
        screen["more"] = json!(found.len() >= PAGE && !fresh.is_empty() && page * PAGE < REACH);
        screen["page"] = json!(page);
        kit::collect(screen, fresh);
        Ok(())
    }

    async fn find(&self, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        screen["found"] = Value::Null;
        if query.chars().count() < 2 {
            return Ok(());
        }
        let currency = self.currency(screen).await;
        let mut found = self.suggest(&query, "product,page,collection,article", &currency).await?;
        if array(&found["collections"]).is_empty() {
            // Many stores leave collections out of their suggestions.
            let all = self.get("/collections.json?limit=250").await.unwrap_or_default();
            let word = query.to_lowercase();
            let matching = array(&all["collections"]).iter().filter(|c| text(c, "title").to_lowercase().contains(&word) || text(c, "handle").contains(&word));
            found["collections"] = matching
                .take(20)
                .map(|c| json!({"title": c["title"], "handle": c["handle"], "body": c["description"], "url": format!("/collections/{}", text(c, "handle"))}))
                .collect();
        }
        let mut others = vec![];
        for kind in ["pages", "collections", "articles"] {
            others.extend(array(&found[kind]).iter().map(|entry| {
                json!({
                    "kind": kind,
                    "title": html::decode(text(entry, "title")),
                    "handle": text(entry, "handle"),
                    "preview": html::plain(first(entry, &["body", "summary_html"]), 140),
                    "author": text(entry, "author"),
                    "url": text(entry, "url"),
                })
            }));
        }
        screen["found"] = json!({
            "products": array(&found["products"]).iter().map(brief).collect::<Vec<_>>(),
            "others": others,
        });
        Ok(())
    }

    fn link(&self, path: &str) -> String {
        let store = self.store.as_deref().unwrap_or(DEFAULT_STORE);
        // Suggestions carry tracking parameters after the address.
        format!("{store}{}", path.split('?').next().unwrap_or_default())
    }

    fn product_link(&self, handle: &str) -> String {
        self.link(&format!("/products/{}", kit::enc(handle)))
    }

    fn product_actions(&self, view: &mut View, product: &Value) -> Vec<String> {
        let (handle, link) = (text(product, "handle"), self.product_link(text(product, "handle")));
        vec![
            view.action("Open Product Details", "push", json!({"kind": "product", "handle": handle})),
            view.action("Open in Browser", "open", link.as_str()),
            kit::copy(view, "Copy Product Handle", handle, "Copied Handle"),
            kit::copy(view, "Copy Product URL", &link, "Copied URL"),
        ]
    }

    fn product_row(&self, view: &mut View, product: &Value, currency: &str) -> Value {
        Row {
            id: &format!("product-{}", id(&product["id"])),
            title: text(product, "title"),
            subtitle: &join(&[&price(&product["price"], currency), stock(&product["available"]), text(product, "vendor")]),
            icon: kit::picture(text(product, "image"), "Square"),
            accessories: vec![kit::tag(text(product, "kind"), "blue")],
            actions: self.product_actions(view, product),
            ..Row::default()
        }
        .build()
    }

    fn draw_grid(&self, screen: &Value, view: &mut View) -> Page {
        let (currency, searching) = (text(screen, "currency"), text(screen, "query").chars().count() >= 2);
        let chosen = text(screen, "collection");
        let mut options = vec![("", "All Products")];
        options.extend(array(&screen["collections"]).iter().filter_map(|c| Some((c[0].as_str()?, c[1].as_str()?))));
        if !options.iter().any(|(handle, _)| *handle == chosen) {
            options.push((chosen, chosen));
        }
        let filter = view.dropdown("Filter by collection", chosen, "collection", options.into_iter());
        let again = kit::refresh(view);
        let mut items: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|product| {
                let mut actions = self.product_actions(view, product);
                actions.push(again.clone());
                let image = web::safe_link(text(product, "image")).map_or_else(|| kit::icon("Square", "secondaryText"), |url| json!(url));
                ui::node(
                    "Grid.Item",
                    json!({
                        "id": id(&product["id"]),
                        "title": ui::clean_line(text(product, "title"), 300),
                        "subtitle": join(&[&price(&product["price"], currency), stock(&product["available"])]),
                        "content": image,
                        "keywords": product["tags"],
                        "actionIds": actions,
                    }),
                    vec![],
                )
            })
            .collect();
        if items.is_empty() {
            let hint = if searching { "Try another word." } else { "This store or collection has no published products." };
            items.push(ui::empty("Grid.EmptyView", "No Products", hint, &[again]));
        }
        let props = json!({"columns": 3, "inset": "lg", "searchBarPlaceholder": "Search products", "searchBarAccessory": filter});
        Page::new("Browse Shop", ui::node("Grid", props, items))
    }

    fn draw_found(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let empty = |title: &str, hint: &str, ids: &[String]| vec![ui::empty("List.EmptyView", title, hint, ids)];
        let found = &screen["found"];
        let mut children = vec![];
        let products = array(&found["products"]);
        if !products.is_empty() {
            children.push(ui::section("Products", products.iter().map(|p| self.product_row(view, p, text(screen, "currency"))).collect()));
        }
        for (kind, title, one, symbol, color) in [
            ("pages", "Pages", "Page", "Document", "green"),
            ("collections", "Collections", "Collection", "Folder", "purple"),
            ("articles", "Articles", "Article", "Document", "orange"),
        ] {
            let rows: Vec<Value> = array(&found["others"])
                .iter()
                .filter(|entry| entry["kind"] == kind)
                .map(|entry| {
                    let (url, handle) = (self.link(text(entry, "url")), text(entry, "handle"));
                    let author = if text(entry, "author").is_empty() { String::new() } else { format!("By {}", text(entry, "author")) };
                    Row {
                        id: &format!("{kind}-{handle}"),
                        title: text(entry, "title"),
                        subtitle: &join(&[text(entry, "preview"), &author]),
                        icon: kit::icon(symbol, color),
                        accessories: vec![kit::tag(one, color)],
                        actions: vec![
                            view.action("Open in Browser", "open", url.as_str()),
                            kit::copy(view, &format!("Copy {one} URL"), &url, "Copied URL"),
                            kit::copy(view, &format!("Copy {one} Handle"), handle, "Copied Handle"),
                        ],
                        ..Row::default()
                    }
                    .build()
                })
                .collect();
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        if children.is_empty() {
            let again = kit::refresh(view);
            children = if query.chars().count() < 2 {
                empty("Search the Store", "Type at least two letters to find products, pages, collections and articles.", &[])
            } else {
                empty("Nothing Found", "Try another word.", &[again])
            };
        }
        Page::new("Search Store", kit::list(children, json!({"searchBarPlaceholder": "Search products, pages, collections and articles"})))
    }

    fn draw_product(&self, screen: &Value, view: &mut View) -> Page {
        let (product, currency) = (&screen["product"], text(screen, "currency"));
        let handle = first(product, &["handle"]);
        let handle = if handle.is_empty() { text(screen, "handle") } else { handle };
        let (title, link) = (html::decode(text(product, "title")), self.product_link(handle));
        let images: Vec<String> = array(&product["images"]).iter().filter_map(|image| web::safe_link(text(image, "src"))).collect();
        let shown = (screen["image"].as_u64().unwrap_or(0) as usize).min(images.len().saturating_sub(1));
        let mut ids = vec![
            view.action("Open in Browser", "open", link.as_str()),
            kit::copy(view, "Copy Product Handle", handle, "Copied Handle"),
            kit::copy(view, "Copy Storefront Link", &link, "Copied Link"),
            view.action("View Recommendations", "push", json!({"kind": "recommendations", "id": id(&product["id"]), "title": title, "currency": currency})),
        ];
        let mut markdown = String::new();
        if let Some(image) = images.get(shown) {
            markdown = format!("![Product image]({image})\n\n");
            for (label, step) in [("Next Image", shown + 1), ("Previous Image", shown.wrapping_sub(1))] {
                if step < images.len() {
                    ids.push(view.action(label, "image", step));
                }
            }
            ids.push(kit::copy(view, "Copy Image URL", image, "Copied Image URL"));
            ids.push(view.action("Open Image in Browser", "open", image.as_str()));
        }
        let all = array(&screen["variants"]);
        let single = all.len() == 1;
        let mut rows: Vec<(String, String)> = vec![
            ("Price".into(), all.first().map_or_else(String::new, |v| price(&v["price"], currency))),
            ("Availability".into(), all.first().map_or("", |v| stock(&v["available"])).into()),
            ("Vendor".into(), text(product, "vendor").into()),
            ("Type".into(), text(product, "product_type").into()),
            ("Tags".into(), tags(&product["tags"]).join(", ")),
            ("Images".into(), if images.len() > 1 { format!("{} of {}", shown + 1, images.len()) } else { String::new() }),
        ];
        for variant in all.iter().take(50) {
            let name = if single { "This Product" } else { text(variant, "title") };
            let checkout = self.link(&format!("/cart/{}:1", kit::enc(text(variant, "id"))));
            ids.push(kit::copy(view, &format!("Copy Checkout Link: {name}"), &checkout, "Copied Checkout Link"));
            ids.push(view.action(&format!("Open Checkout: {name}"), "open", checkout));
            if !single {
                rows.push((name.into(), join(&[&price(&variant["price"], currency), stock(&variant["available"])])));
            }
        }
        ids.push(kit::refresh(view));
        markdown.push_str(&format!("# {}\n\n{}", ui::escape_markdown(&title), html::to_markdown(text(product, "body_html"), 100_000)));
        let rows: Vec<(&str, String)> = rows.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
        Page::new(if title.is_empty() { "Product".into() } else { title }, kit::detail(&markdown, &rows, ids))
    }
}

fn closed_shop() -> Fault {
    Fault::setup(
        "This Store Has No Public Catalog",
        "The address did not answer with a Shopify catalog. Set the address of a Shopify store in the extension settings, such as https://mystore.myshopify.com. Some stores switch their public catalog off.",
        None,
    )
}

impl App for Shop {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.search { "search" } else { "browse" }, "server": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "browse" => self.browse(ctx, screen).await,
            "search" => self.find(screen).await,
            "recommendations" => {
                let path = format!("/recommendations/products.json?product_id={}&currency={}", kit::enc(text(screen, "id")), kit::enc(text(screen, "currency")));
                let reply = self.get(&path).await?;
                let rows = array(&reply["products"]).iter().map(|product| {
                    let mut row = brief(product);
                    // These prices are in cents, unlike everywhere else.
                    row["price"] = json!(number(&product["price"]).map(|cents| cents / 100.0));
                    row["available"] = product["available"].clone();
                    row
                });
                screen["rows"] = rows.collect();
                Ok(())
            }
            _ => {
                let currency = self.currency(screen).await;
                let handle = kit::enc(text(screen, "handle"));
                let product = self.get(&format!("/products/{handle}.json?currency={currency}")).await?["product"].clone();
                if !product.is_object() {
                    return Err(Fault::titled("Not Found", "The store has no such product any more."));
                }
                let live = self.get(&format!("/products/{handle}.js?currency={currency}")).await.unwrap_or_default();
                screen["variants"] = json!(variants(&product, &live));
                screen["product"] = product;
                Ok(())
            }
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "browse" => self.draw_grid(screen, view),
            "search" => self.draw_found(screen, view),
            "recommendations" => {
                let mut rows: Vec<Value> = array(&screen["rows"]).iter().map(|p| self.product_row(view, p, text(screen, "currency"))).collect();
                if rows.is_empty() {
                    let again = kit::refresh(view);
                    rows.push(ui::empty("List.EmptyView", "No Recommendations", "The store suggests nothing for this product.", &[again]));
                }
                Page::new(format!("Recommendations · {}", text(screen, "title")), kit::list(rows, json!({"searchBarPlaceholder": "Filter recommendations"})))
            }
            _ => self.draw_product(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "image" => {
                screen["image"] = data;
                Ok(After::Redraw)
            }
            "collection" => {
                let handle = text(&payload["formValues"], "value");
                screen["collection"] = json!(handle);
                kit::remember(ctx, "collection", &json!({"store": self.store, "handle": handle})).await?;
                Ok(After::Reload)
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_addresses() {
        for (raw, expected) in [
            ("", DEFAULT_STORE),
            ("shop.example", "https://shop.example"),
            ("https://shop.example/en/products.json?x=1", "https://shop.example/en"),
            ("http://shop.example/Products/", "http://shop.example"),
        ] {
            assert_eq!(origin(raw).as_deref(), Some(expected), "{raw}");
        }
        assert_eq!((origin("javascript:alert(1)"), origin("https://u:p@shop.example")), (None, None));
    }

    #[test]
    fn products_from_both_sources() {
        let listed = brief(&json!({"id": 1, "title": "Tea &amp; Чай", "variants": [{"price": "5.00", "available": false}, {"available": true}], "images": [{"src": "a"}], "tags": "x, y,,"}));
        assert_eq!((&listed["title"], &listed["price"], &listed["available"], &listed["image"]), (&json!("Tea & Чай"), &json!(5.0), &json!(true), &json!("a")));
        assert_eq!(listed["tags"], json!(["x", "y"]));
        let suggested = brief(&json!({"id": 2, "price": "7.5", "available": false, "variants": [], "featured_image": {"url": "b"}, "type": "T"}));
        assert_eq!((&suggested["price"], &suggested["available"], &suggested["image"], &suggested["kind"]), (&json!(7.5), &json!(false), &json!("b"), &json!("T")));
        assert_eq!(brief(&json!(null))["price"], Value::Null);
    }

    #[test]
    fn live_data_wins() {
        let product = json!({"variants": [{"id": 1, "title": "S", "price": "9.00"}, {"id": 2, "title": "M", "price": "9.00", "available": true}]});
        let merged = variants(&product, &json!({"variants": [{"id": 1, "price": 1250, "available": false}]}));
        assert_eq!((&merged[0]["price"], &merged[0]["available"]), (&json!(12.5), &json!(false)));
        assert_eq!((&merged[1]["price"], &merged[1]["available"]), (&json!(9.0), &json!(true)));
        assert_eq!(join(&["", "a", "b"]), "a · b");
    }
}