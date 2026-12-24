//! Gumroad Sales: the seller's sales and products.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Meta, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.gumroad.com/v2";
const TOKEN_PAGE: (&str, &str) = ("Create a Token", "https://app.gumroad.com/settings/advanced");
const FILTERS: [(&str, &str); 2] = [("all_sales", "All Sales"), ("hide_zero", "Hide $0 Sales")];

struct Gumroad;

async fn call(prefs: &Value, path: &str, params: &[(&str, &str)]) -> Result<Value, Fault> {
    let token = pref(prefs, "token");
    if token.is_empty() {
        return Err(Fault::setup("Add a Gumroad access token in the extension settings. Create an application on Gumroad's advanced settings page and generate a token there.", Some(TOKEN_PAGE)));
    }
    let mut all = vec![("access_token", token)];
    all.extend(params);
    let reply = web::Request::get(format!("{API}{path}?{}", kit::query(&all))).send().await?;
    if reply.status == 401 {
        return Err(Fault::setup("Gumroad does not accept this token. Create a new one and save it in the extension settings.", Some(TOKEN_PAGE)));
    }
    if reply.status == 403 {
        return Err(Fault::setup("This token may not read sales. Create one with the view_sales permission.", Some(TOKEN_PAGE)));
    }
    let body = reply.success()?.json()?;
    if body["success"] == false {
        let reason = kit::show(&body["message"]).replace(token, "***");
        return Err(if reason.is_empty() { "Gumroad refused the request".into() } else { format!("Gumroad says: {reason}").into() });
    }
    Ok(body)
}

fn sale(raw: &Value) -> Option<Value> {
    let id = kit::show(&raw["id"]);
    let show = |key: &str| kit::show(&raw[key]);
    (!id.is_empty()).then(|| {
        json!({"id": id, "product": show("product_name"), "price": num(&raw["price"]).unwrap_or(0.0), "total": show("formatted_total_price"),
            "date": show("created_at"), "email": kit::first([show("email"), show("purchase_email")]), "order": show("order_id"),
            "quantity": show("quantity"), "referrer": show("referrer"), "variant": show("variants_and_quantity").replace(['(', ')'], ""),
            "refunded": raw["refunded"] == true || raw["partially_refunded"] == true, "disputed": raw["disputed"] == true || raw["chargedback"] == true})
    })
}

fn product(raw: &Value) -> Option<Value> {
    let id = kit::show(&raw["id"]);
    let show = |key: &str| kit::show(&raw[key]);
    let options = kit::array(&raw["variants"]).iter().flat_map(|variant| {
        let title = kit::first([kit::show(&variant["title"]), "Variant".into()]);
        kit::array(&variant["options"]).iter().map(move |o| json!([title, kit::show(&o["name"])]))
    });
    (!id.is_empty()).then(|| {
        json!({"id": id, "name": show("name"), "price": show("formatted_price"), "sales": num(&raw["sales_count"]).unwrap_or(0.0),
            "url": kit::first([show("short_url"), show("url")]), "image": show("thumbnail_url"), "published": raw["published"] == true,
            "tags": kit::array(&raw["tags"]).iter().take(30).map(kit::show).collect::<Vec<_>>(), "options": options.take(50).collect::<Vec<_>>(),
            "about": plain(raw["description"].as_str().unwrap_or_default())})
    })
}

async fn products(prefs: &Value) -> Result<Vec<Value>, Fault> {
    let body = call(prefs, "/products", &[]).await?;
    let found = body["products"].as_array().ok_or("Gumroad sent an answer this version does not understand")?;
    Ok(found.iter().filter_map(product).collect())
}

/// The key of the next page. Older answers have it only inside an address.
fn next_key(body: &Value) -> Option<String> {
    let key = kit::show(&body["next_page_key"]);
    if !key.is_empty() {
        return Some(key);
    }
    let link = Url::parse("https://api.gumroad.com").ok()?.join(body["next_page_url"].as_str()?).ok()?;
    let key = link.query_pairs().find(|(name, _)| name == "page_key").map(|(_, value)| value.into_owned());
    key.filter(|k| !k.is_empty())
}

/// The text of an HTML description, with paragraphs and lists kept.
fn plain(html: &str) -> String {
    let html = ui::bounded(html, 100_000);
    let mut out = String::new();
    let mut rest = html.as_str();
    let mut hidden = false;
    while let Some((before, tail)) = rest.split_once('<') {
        if !hidden {
            out += before;
        }
        let Some((tag, after)) = tail.split_once('>') else {
            // Not a tag, just a character.
            out.push('<');
            rest = tail;
            continue;
        };
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default().to_lowercase();
        match name.as_str() {
            "script" | "style" => hidden = !closing,
            "li" if !closing => out += "\n• ",
            "br" => out.push('\n'),
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "blockquote" | "figure" => out += "\n\n",
            _ => {}
        }
        rest = after;
    }
    if !hidden {
        out += rest;
    }
    let mut text = String::new();
    let mut blank = true;
    for line in decode(&out).lines().map(str::trim) {
        if !line.is_empty() || !blank {
            text += line;
            text.push('\n');
        }
        blank = line.is_empty();
    }
    text.trim().to_owned()
}

fn decode(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, tail)) = rest.split_once('&') {
        out += before;
        let entity = tail.split_once(';').filter(|(name, _)| (2..=8).contains(&name.len()));
        let known = entity.and_then(|(name, after)| {
            let number = name.strip_prefix("#x").or(name.strip_prefix("#X")).map(|hex| u32::from_str_radix(hex, 16)).or_else(|| name.strip_prefix('#').map(str::parse));
            let decoded = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => char::from_u32(number?.ok()?)?,
            };
            Some((decoded, after))
        });
        match known {
            Some((decoded, after)) => {
                out.push(decoded);
                rest = after;
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out + rest
}

impl Gumroad {
    fn sales(screen: &Value, view: &mut View) -> (String, Value) {
        let filter = text(screen, "filter");
        let hide = filter == "hide_zero";
        let menu = view.callback("filter", Value::Null);
        let option = |value: &str, title: &str| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
        let mut sections = vec![ui::node("List.Dropdown.Section", json!({"title": "Price"}), FILTERS.iter().map(|(v, t)| option(v, t)).collect())];
        let products = kit::array(&screen["products"]);
        if !products.is_empty() {
            let options = products.iter().map(|p| option(text(p, "id"), text(p, "name"))).collect();
            sections.push(ui::node("List.Dropdown.Section", json!({"title": "Products"}), options));
        }
        let more = screen["more"] == true;
        let mut props = json!({"searchBarPlaceholder": "Filter the loaded sales", "pagination": {"hasMore": more}});
        props["searchBarAccessory"] = ui::node("List.Dropdown", json!({"tooltip": "Filter Sales", "value": filter, "actionId": menu}), sections);
        let mut common = vec![match hide {
            true => view.action("Show All Sales", "filter-to", "all_sales"),
            false => view.action("Hide $0 Sales", "filter-to", "hide_zero"),
        }];
        if more {
            common.push(view.action("Load More", "more", Value::Null));
        }
        common.push(kit::refresh(view));
        let sales: Vec<&Value> = kit::array(&screen["sales"]).iter().filter(|s| !hide || num(&s["price"]) > Some(0.0)).collect();
        if sales.is_empty() {
            let hint = if more { "None in what is loaded. Load more to look further back." } else { "Sales appear here." };
            common.reverse();
            let empty = ui::empty("List.EmptyView", "No sales", hint, &common[..common.len() - 1]);
            return ("Sales".into(), kit::list(vec![empty], props));
        }
        let mut rows = vec![];
        for sale in sales {
            let email = text(sale, "email");
            let mut actions = vec![view.action("Show Details", "push", json!({"kind": "sale", "sale": sale}))];
            if !email.is_empty() {
                actions.push(kit::copy(view, "Copy Customer Email", email, "Email copied"));
            }
            actions.extend(common.iter().cloned());
            let notes = vec![state(sale).into(), text(sale, "total").to_owned()];
            let keywords = vec![email.to_owned(), text(sale, "order").to_owned()];
            rows.push(Row { id: text(sale, "id"), title: text(sale, "product"), subtitle: &kit::day(text(sale, "date")), icon: json!("\u{1f4b0}"), notes, keywords, actions }.build());
        }
        ("Sales".into(), kit::list(vec![ui::section("Sales", rows)], props))
    }

    fn sale(sale: &Value, view: &mut View) -> (String, Value) {
        let (name, total, email) = (text(sale, "product"), text(sale, "total"), text(sale, "email"));
        let markdown = format!("# {}\n\n## {}\n\n{}\n", ui::escape_markdown(name), ui::escape_markdown(total), state(sale));
        let label = |title, key: &str| Meta::Label(title, text(sale, key).into());
        let facts = [
            Meta::Tags("Price", vec![(total.into(), "Green")]),
            label("Order Number", "order"),
            Meta::Label("Date", kit::moment(text(sale, "date"))),
            Meta::Rule,
            label("Email", "email"),
            label("Quantity", "quantity"),
            label("Referrer", "referrer"),
            label("Variant", "variant"),
        ];
        let actions = if email.is_empty() { vec![] } else { vec![kit::copy(view, "Copy Customer Email", email, "Email copied")] };
        (name.into(), kit::detail(&markdown, &facts, actions))
    }

    fn products(screen: &Value, view: &mut View) -> (String, Value) {
        let refresh = kit::refresh(view);
        let found: Vec<&Value> = {
            let query = text(screen, "query");
            let named = |p: &&Value| kit::matches(query, &[text(p, "name"), &kit::array(&p["tags"]).iter().map(kit::show).collect::<Vec<_>>().join(" ")]);
            kit::array(&screen["products"]).iter().filter(named).collect()
        };
        let limit = kit::limit(screen);
        let props = kit::own_search("Search products", found.len() > limit);
        if found.is_empty() {
            let empty = ui::empty("List.EmptyView", "No products", "Nothing matches, or you have no products yet.", &[refresh]);
            return ("Products".into(), kit::list(vec![empty], props));
        }
        let mut rows = vec![];
        for product in found.into_iter().take(limit) {
            let id = text(product, "id");
            let mut actions = vec![view.action("Show Details", "product", id)];
            actions.extend(links(view, product));
            actions.push(refresh.clone());
            let sales = num(&product["sales"]).unwrap_or(0.0);
            let notes = vec![if product["published"] == true { "" } else { "Not Published" }.into(), format!("{} sales", kit::grouped(sales, 0))];
            let icon = kit::picture(text(product, "image"), "\u{1f4e6}");
            rows.push(Row { id, title: text(product, "name"), subtitle: text(product, "price"), icon, notes, actions, ..Row::default() }.build());
        }
        ("Products".into(), kit::list(vec![ui::section("Products", rows)], props))
    }

    fn product(product: &Value, view: &mut View) -> (String, Value) {
        let (name, url) = (text(product, "name"), text(product, "url"));
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(name));
        if let Some(image) = web::safe_link(text(product, "image")).filter(|i| i.starts_with("https:") && !i.contains([')', '(', ' '])) {
            markdown += &format!("![Thumbnail]({image})\n\n");
        }
        markdown += &ui::escape_markdown(text(product, "about")).replace('\n', "\n\n");
        let mut facts = vec![
            Meta::Tags("Price", vec![(text(product, "price").into(), "Green")]),
            Meta::Link("Product URL", url.trim_start_matches("https://").into(), url.into()),
            Meta::Tags("Tags", kit::array(&product["tags"]).iter().map(|t| (kit::show(t), "Blue")).collect()),
            Meta::Label("ID", text(product, "id").into()),
            Meta::Rule,
            Meta::Label("Sales", kit::grouped(num(&product["sales"]).unwrap_or(0.0), 0)),
            Meta::Label("Status", if product["published"] == true { "Published" } else { "Not Published" }.into()),
        ];
        let options = kit::array(&product["options"]);
        if !options.is_empty() {
            facts.push(Meta::Rule);
            facts.push(Meta::Label("Options", options.iter().map(|o| format!("{}: {}", kit::show(&o[0]), kit::show(&o[1]))).collect::<Vec<_>>().join(", ")));
        }
        let actions = links(view, product);
        (name.into(), kit::detail(&markdown, &facts, actions))
    }
}

fn state(sale: &Value) -> &'static str {
    match (sale["disputed"] == true, sale["refunded"] == true) {
        (true, _) => "Disputed",
        (_, true) => "Refunded",
        _ => "",
    }
}

fn links(view: &mut View, product: &Value) -> Vec<String> {
    match text(product, "url") {
        "" => vec![],
        url => vec![kit::copy(view, "Copy Product URL", url, "Link copied"), view.action("Open in Browser", "open", url)],
    }
}

impl App for Gumroad {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        match command {
            "view-products" => json!({"kind": "products", "local": true}),
            _ => json!({"kind": "sales", "filter": "all_sales"}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "products" => screen["products"] = json!(products(prefs).await?),
            "sales" => {
                let appending = screen["appending"] == true;
                let filter = text(screen, "filter").to_owned();
                let next = text(screen, "next").to_owned();
                let mut params = vec![];
                if !FILTERS.iter().any(|(value, _)| *value == filter) {
                    params.push(("product_id", filter.as_str()));
                }
                if appending {
                    params.push(("page_key", next.as_str()));
                }
                let names = async {
                    // Only for the menu, so the sales are shown without them if this fails.
                    let wanted = !appending && (screen["products"].is_null() || screen["force"] == true);
                    if wanted { products(prefs).await.ok() } else { None }
                };
                let (body, names) = tokio::join!(call(prefs, "/sales", &params), names);
                let body = body?;
                let mut sales = if appending { kit::array(&screen["sales"]).to_vec() } else { vec![] };
                for sale in kit::array(&body["sales"]).iter().filter_map(sale) {
                    if !sales.iter().any(|s| s["id"] == sale["id"]) {
                        sales.push(sale);
                    }
                }
                if let Some(names) = names {
                    screen["products"] = names.iter().map(|p| json!({"id": p["id"], "name": p["name"]})).collect();
                }
                let key = next_key(&body).filter(|key| !appending || *key != next);
                screen["more"] = json!(key.is_some());
                screen["next"] = json!(key);
                screen["sales"] = json!(sales);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "sale" => Self::sale(&screen["sale"], view),
            "product" => Self::product(&screen["product"], view),
            "products" => Self::products(screen, view),
            _ => Self::sales(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let filter = match act.verb {
            "filter" => text(act.values, "value").to_owned(),
            "filter-to" => kit::show(&act.data),
            "product" => {
                let product = kit::array(&screen["products"]).iter().find(|p| p["id"] == act.data).ok_or("This product is gone. Refresh the list.")?;
                return Ok(After::Push(json!({"kind": "product", "product": product})));
            }
            _ => return Ok(After::Redraw),
        };
        let price = |value: &str| FILTERS.iter().any(|(known, _)| *known == value);
        let same = price(text(screen, "filter")) && price(&filter);
        screen["filter"] = json!(filter);
        // Both price filters show the same loaded sales.
        Ok(if same { After::Redraw } else { After::Replace(screen.clone()) })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Gumroad, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_become_text() {
        let html = "<h1>Книга</h1><p>Tom &amp; Jerry&#39;s <b>best</b> 🎉</p><ul><li>one</li><li>two</li></ul><script>alert(1)</script>5 < 6 &unknown; &#xZZ;";
        assert_eq!(plain(html), "Книга\n\nTom & Jerry's best 🎉\n\n• one\n• two\n\n5 < 6 &unknown; &#xZZ;");
        assert_eq!((plain(""), plain("<"), plain("a<br>b")), (String::new(), "<".into(), "a\nb".into()));
        assert!(plain(&"<p>я".repeat(100_000)).len() <= 100_000);
    }

    #[test]
    fn the_next_page_is_found_in_either_form() {
        assert_eq!(next_key(&json!({"next_page_key": "k-1"})).as_deref(), Some("k-1"));
        assert_eq!(next_key(&json!({"next_page_url": "/v2/sales?product_id=x&page_key=20-3%3D"})).as_deref(), Some("20-3="));
        for none in [json!({}), json!({"next_page_url": null}), json!({"next_page_url": "/v2/sales"}), json!([])] {
            assert_eq!(next_key(&none), None);
        }
    }

    #[test]
    fn broken_entries_are_skipped() {
        assert_eq!((sale(&json!({"email": "x"})), product(&json!(5))), (None, None));
        let kept = product(&json!({"id": "a", "sales_count": "1200", "variants": [{"options": [{"name": "Large"}]}, null], "tags": null})).unwrap();
        assert_eq!((num(&kept["sales"]), &kept["options"]), (Some(1200.0), &json!([["Variant", "Large"]])));
    }
}
