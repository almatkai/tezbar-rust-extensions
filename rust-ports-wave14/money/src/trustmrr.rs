//! TrustMRR: browse startups with verified revenue and read one in detail.
//!
//! The service allows ten requests a minute, so answers are kept for five minutes.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Meta, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://trustmrr.com/api/v1";
const KEY_PAGE: (&str, &str) = ("Get an API Key", "https://trustmrr.com/docs/api");
const STORE: &str = "answers";
const FRESH_SECONDS: i64 = 300;
const SORTS: [(&str, &str); 11] = [
    ("revenue-desc", "Revenue: High to Low"),
    ("revenue-asc", "Revenue: Low to High"),
    ("price-desc", "Price: High to Low"),
    ("price-asc", "Price: Low to High"),
    ("multiple-asc", "Multiple: Low to High"),
    ("multiple-desc", "Multiple: High to Low"),
    ("growth-desc", "Growth: High to Low"),
    ("growth-asc", "Growth: Low to High"),
    ("listed-desc", "Recently Listed"),
    ("listed-asc", "Oldest Listings"),
    ("best-deal", "Best Deal"),
];
const CATEGORIES: [(&str, &str); 32] = [
    ("all", "All Categories"),
    ("ai", "AI"),
    ("saas", "SaaS"),
    ("developer-tools", "Developer Tools"),
    ("fintech", "Fintech"),
    ("marketing", "Marketing"),
    ("ecommerce", "Ecommerce"),
    ("productivity", "Productivity"),
    ("design-tools", "Design Tools"),
    ("no-code", "No-Code"),
    ("analytics", "Analytics"),
    ("crypto-web3", "Crypto & Web3"),
    ("education", "Education"),
    ("health-fitness", "Health & Fitness"),
    ("social-media", "Social Media"),
    ("content-creation", "Content Creation"),
    ("sales", "Sales"),
    ("customer-support", "Customer Support"),
    ("recruiting", "Recruiting"),
    ("real-estate", "Real Estate"),
    ("travel", "Travel"),
    ("legal", "Legal"),
    ("security", "Security"),
    ("iot-hardware", "IoT Hardware"),
    ("green-tech", "Green Tech"),
    ("entertainment", "Entertainment"),
    ("games", "Games"),
    ("community", "Community"),
    ("news-magazines", "News & Magazines"),
    ("utilities", "Utilities"),
    ("marketplace", "Marketplace"),
    ("mobile-apps", "Mobile Apps"),
];

struct TrustMrr;

fn known(options: &'static [(&str, &str)], value: &Value) -> (&'static str, &'static str) {
    *options.iter().find(|(key, _)| value == key).unwrap_or(&options[0])
}

/// The service counts in cents. Whole amounts are shown without them.
fn usd(value: &Value) -> String {
    let Some(cents) = num(value) else { return "-".into() };
    let amount = kit::dollars(cents / 100.0);
    amount.strip_suffix(".00").map(str::to_owned).unwrap_or(amount)
}

fn page(slug: &str) -> String {
    format!("https://trustmrr.com/startup/{}", sdk::encode_component(slug))
}

/// The slug in what the user typed: the slug itself or the address of the startup's page.
fn slug(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let path = raw.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let slug = match path.split_once("trustmrr.com/startup/") {
        Some((_, slug)) => slug,
        None if path.contains('/') => return None,
        None => path,
    };
    let valid = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    ((1..=200).contains(&slug.len()) && slug.chars().all(valid)).then(|| slug.to_lowercase())
}

async fn call(ctx: &ExtensionContext, prefs: &Value, path: String, force: bool) -> Result<Value, Fault> {
    let key = pref(prefs, "apiKey");
    if key.is_empty() {
        return Err(Fault::setup("Add your TrustMRR API key in the extension settings. It starts with tmrr_.", Some(KEY_PAGE)));
    }
    let now = Utc::now().timestamp();
    let fresh = move |answer: &Value| (0..FRESH_SECONDS).contains(&(now - answer["at"].as_i64().unwrap_or(0)));
    if !force {
        let mut saved = sdk::read_store(ctx, STORE).await.unwrap_or_default()[&path].take();
        if fresh(&saved) {
            return Ok(saved["body"].take());
        }
    }
    let reply = web::Request::get(format!("{API}{path}")).bearer(key).send().await?;
    match reply.status {
        401 | 403 => return Err(Fault::setup("TrustMRR does not accept this API key. Check it in the extension settings.", Some(KEY_PAGE))),
        404 => return Err("TrustMRR has no startup with this name. Copy the last part of its page address.".into()),
        429 => return Err("TrustMRR allows ten requests a minute. Wait a moment, then refresh.".into()),
        _ => {}
    }
    let body = reply.success()?.json()?;
    let copy = body.clone();
    let _ = sdk::update_store(ctx, STORE, move |store| {
        if let Some(answers) = store.as_object_mut() {
            answers.retain(|_, answer| fresh(answer));
        }
        store[path] = json!({"at": now, "body": copy});
        Ok(())
    })
    .await;
    Ok(body)
}

fn startup(raw: &Value) -> Option<Value> {
    let slug = kit::show(&raw["slug"]);
    if slug.is_empty() {
        return None;
    }
    let show = |key: &str| kit::show(&raw[key]);
    Some(json!({
        "slug": slug, "name": kit::first([show("name"), slug.clone()]), "icon": show("icon"), "website": show("website"),
        "category": show("category"), "country": show("country"), "revenue": raw["revenue"]["last30Days"], "sale": raw["onSale"] == true,
    }))
}

impl TrustMrr {
    fn list(screen: &Value, view: &mut View) -> (String, Value) {
        let (sort, category) = (known(&SORTS, &screen["sort"]), known(&CATEGORIES, &screen["category"]));
        let sorts = view.action(&format!("Sort: {}", sort.1), "push", json!({"kind": "sorts", "local": true, "current": sort.0}));
        let refresh = kit::refresh(view);
        let more = screen["more"] == true;
        let mut props = json!({"searchBarPlaceholder": "Filter the loaded startups", "pagination": {"hasMore": more}});
        props["searchBarAccessory"] = view.dropdown("Category", category.0, "category", CATEGORIES.into_iter());
        let mut tail = vec![sorts];
        if sort.0 != SORTS[0].0 || category.0 != "all" {
            tail.push(view.action("Reset Filters", "reset", Value::Null));
        }
        if more {
            tail.push(view.action("Load More", "more", Value::Null));
        }
        tail.push(refresh);
        let startups = kit::array(&screen["startups"]);
        if startups.is_empty() {
            let empty = ui::empty("List.EmptyView", "No startups", "Choose another category or refresh.", &tail);
            return ("TrustMRR".into(), kit::list(vec![empty], props));
        }
        let mut rows = vec![];
        for startup in startups {
            let slug = text(startup, "slug");
            let mut actions = vec![view.action("View Details", "push", json!({"kind": "startup", "slug": slug}))];
            if !text(startup, "website").is_empty() {
                actions.push(view.action("Open Website", "open", text(startup, "website")));
            }
            actions.push(view.action("Open on TrustMRR", "open", page(slug)));
            actions.push(kit::copy(view, "Copy Slug", slug, "Slug copied"));
            actions.extend(tail.iter().cloned());
            let place: Vec<&str> = [text(startup, "category"), text(startup, "country")].into_iter().filter(|t| !t.is_empty()).collect();
            let notes = vec![if startup["sale"] == true { "For Sale".into() } else { String::new() }, usd(&startup["revenue"])];
            let keywords = vec![slug.to_owned(), text(startup, "category").to_owned()];
            let icon = kit::picture(text(startup, "icon"), "\u{1f3e2}");
            rows.push(Row { id: slug, title: text(startup, "name"), subtitle: &place.join(" - "), icon, notes, keywords, actions }.build());
        }
        let total = num(&screen["total"]).map_or_else(String::new, |n| format!(" · {} total", kit::grouped(n, 0)));
        let title = format!("{}{total} · {} · revenue of 30 days", category.1, sort.1);
        ("TrustMRR".into(), kit::list(vec![ui::section(&title, rows)], props))
    }

    fn sorts(screen: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let rows = SORTS
            .iter()
            .filter(|(_, title)| kit::matches(query, &[title]))
            .map(|(key, title)| {
                let mark = if screen["current"] == *key { "✓" } else { "" };
                let actions = vec![view.action("Sort by This", "sort", *key)];
                Row { id: key, title, notes: vec![mark.into()], actions, ..Row::default() }.build()
            })
            .collect();
        ("Sort Startups".into(), kit::list(rows, kit::own_search("Search sort orders", false)))
    }

    fn detail(screen: &Value, view: &mut View) -> (String, Value) {
        let (data, slug) = (&screen["startup"], text(screen, "slug"));
        let name = kit::first([kit::show(&data["name"]), slug.into()]);
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(&name));
        markdown += &format!("{}\n\n", ui::escape_markdown(&ui::bounded(text(data, "description"), 20_000)));
        let tech: Vec<(String, String)> = kit::array(&data["techStack"]).iter().take(50).map(|t| (kit::show(&t["slug"]), kit::show(&t["category"]))).collect();
        if !tech.is_empty() {
            markdown += "## Tech Stack\n\n";
            for (name, kind) in &tech {
                markdown += &format!("- {}{}\n", ui::escape_markdown(name), if kind.is_empty() { String::new() } else { format!(": {}", ui::escape_markdown(kind)) });
            }
        }
        let people = kit::array(&data["cofounders"]);
        if !people.is_empty() {
            markdown += "\n## Cofounders\n\n";
            for person in people.iter().take(50) {
                let names = [kit::show(&person["xName"]), format!("@{}", kit::show(&person["xHandle"]))];
                let line: Vec<String> = names.iter().filter(|n| n.len() > 1).map(|n| ui::escape_markdown(n)).collect();
                markdown += &format!("- {}\n", line.join(" "));
            }
        }
        let count = |key: &str| num(&data[key]).map_or_else(|| "-".into(), |n| kit::grouped(n, 0));
        let yes = |key: &str| if data[key] == true { "Yes" } else { "No" }.to_owned();
        let facts = [
            Meta::Label("Slug", slug.into()),
            Meta::Label("Category", kit::show(&data["category"])),
            Meta::Label("Country", kit::show(&data["country"])),
            Meta::Label("Founded", kit::day(text(data, "foundedDate"))),
            Meta::Label("For Sale", yes("onSale")),
            Meta::Rule,
            Meta::Label("Revenue, 30 Days", usd(&data["revenue"]["last30Days"])),
            Meta::Label("MRR", usd(&data["revenue"]["mrr"])),
            Meta::Label("Revenue, Total", usd(&data["revenue"]["total"])),
            Meta::Label("Asking Price", usd(&data["askingPrice"])),
            // Both are sent as percentages already.
            Meta::Label("Growth, 30 Days", num(&data["growth30d"]).map_or_else(|| "-".into(), |n| kit::percent(n, 1))),
            Meta::Label("Profit Margin", num(&data["profitMarginLast30Days"]).map_or_else(|| "-".into(), |n| format!("{n}%"))),
            Meta::Rule,
            Meta::Label("Payment Provider", kit::show(&data["paymentProvider"])),
            Meta::Label("Merchant of Record", yes("isMerchantOfRecord")),
            Meta::Label("Customers", count("customers")),
            Meta::Label("Active Subscriptions", count("activeSubscriptions")),
            Meta::Tags("Tech", tech.into_iter().map(|(name, _)| (name, "Blue")).collect()),
        ];
        let mut actions = vec![];
        if !text(data, "website").is_empty() {
            actions.push(view.action("Open Website", "open", text(data, "website")));
        }
        actions.push(view.action("Open on TrustMRR", "open", page(slug)));
        actions.push(kit::copy(view, "Copy Slug", slug, "Slug copied"));
        actions.push(kit::refresh(view));
        if screen["asked"] == true {
            actions.push(view.action("Search Another Startup", "back", Value::Null));
        }
        actions.push(view.action("Edit API Key", "settings", Value::Null));
        (name, kit::detail(&markdown, &facts, actions))
    }

    fn form(view: &mut View) -> (String, Value) {
        let help = "Enter the last part of the startup's page address on trustmrr.com, or paste the whole address.";
        let fields = vec![
            ui::node("Form.Description", json!({"text": help}), vec![]),
            kit::field("TextField", "slug", "Startup", json!(""), json!({"placeholder": "datafast", "required": true})),
        ];
        let submit = view.submit("Get Startup", "find", Value::Null);
        ("Get Startup".into(), kit::form(fields, vec![submit]))
    }
}

impl App for TrustMrr {
    fn home(&self, command: &str, _payload: &Value) -> Value {
        json!({"kind": if command == "get-startup" { "form" } else { "list" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        let force = screen["force"] == true;
        match text(screen, "kind") {
            "startup" => {
                let mut body = call(ctx, prefs, format!("/startups/{}", sdk::encode_component(text(screen, "slug"))), force).await?;
                if !body["data"].is_object() {
                    return Err("TrustMRR sent an empty answer. Try again later.".into());
                }
                screen["startup"] = body["data"].take();
            }
            "list" => {
                if screen["appending"] != true {
                    let saved = kit::choices(ctx).await;
                    screen["sort"] = json!(known(&SORTS, &saved["sort"]).0);
                    screen["category"] = json!(known(&CATEGORIES, &saved["category"]).0);
                }
                let next = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(0) + 1 } else { 1 };
                let number = next.to_string();
                let mut params = vec![("page", number.as_str()), ("limit", "10"), ("sort", text(screen, "sort"))];
                if screen["category"] != "all" {
                    params.push(("category", text(screen, "category")));
                }
                let body = call(ctx, prefs, format!("/startups?{}", kit::query(&params)), force).await?;
                let found = body["data"].as_array().ok_or("TrustMRR sent an answer this version does not understand")?;
                let mut startups = if next == 1 { vec![] } else { kit::array(&screen["startups"]).to_vec() };
                for startup in found.iter().filter_map(startup) {
                    // The order may shift between two requests.
                    if !startups.iter().any(|s| s["slug"] == startup["slug"]) {
                        startups.push(startup);
                    }
                }
                screen["startups"] = json!(startups);
                screen["page"] = json!(next);
                screen["more"] = json!(body["meta"]["hasMore"] == true && !found.is_empty());
                screen["total"] = body["meta"]["total"].clone();
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "form" => Self::form(view),
            "sorts" => Self::sorts(screen, view),
            "startup" => Self::detail(screen, view),
            _ => Self::list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        match act.verb {
            "find" => {
                let slug = slug(text(act.values, "slug")).ok_or("Enter a startup such as datafast, or the address of its page.")?;
                Ok(After::Push(json!({"kind": "startup", "slug": slug, "asked": true})))
            }
            "category" => {
                let category = known(&CATEGORIES, &act.values["value"]).0;
                kit::remember(ctx, "category", json!(category)).await?;
                Ok(After::Replace(screen.clone()))
            }
            "reset" => {
                kit::remember(ctx, "category", Value::Null).await?;
                kit::remember(ctx, "sort", Value::Null).await?;
                Ok(After::Replace(json!({"kind": "list"})))
            }
            "sort" => {
                kit::remember(ctx, "sort", act.data).await?;
                Ok(After::Done(None))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&TrustMrr, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_startup_is_found_by_slug_or_address() {
        for raw in ["datafast", " DataFast ", "https://trustmrr.com/startup/datafast?x=1#y", "trustmrr.com/startup/datafast/"] {
            assert_eq!(slug(raw).as_deref(), Some("datafast"), "{raw}");
        }
        for bad in ["", "  ", "a/b", "https://example.com/datafast", "two words", "https://trustmrr.com/startup/a/b"] {
            assert_eq!(slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn cents_become_dollars() {
        assert_eq!((usd(&json!(123_456_700)), usd(&json!(150)), usd(&Value::Null)), ("$1,234,567".into(), "$1.50".into(), "-".into()));
    }

    #[test]
    fn unknown_choices_fall_back() {
        assert_eq!(known(&SORTS, &json!("growth-asc")).1, "Growth: Low to High");
        assert_eq!(known(&SORTS, &json!("нет")).0, "revenue-desc");
        assert_eq!(known(&CATEGORIES, &Value::Null).0, "all");
    }

    #[test]
    fn broken_entries_are_skipped() {
        assert_eq!(startup(&json!({"name": "x"})), None);
        let kept = startup(&json!({"slug": "a", "revenue": null, "onSale": "yes"})).unwrap();
        assert_eq!((text(&kept, "name"), kept["sale"].as_bool()), ("a", Some(false)));
    }
}
