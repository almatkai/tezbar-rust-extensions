//! Search Plugins: the Craft Plugin Store as a grid.
use crate::shared::{self, Fact, Stored};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{self, Request},
};

const API: &str = "https://api.craftcms.com/v1/plugin-store";
const STORE: &str = "https://plugins.craftcms.com";
const DAY: i64 = 24 * 60 * 60;
const PER_REQUEST: u64 = 200;
const PAGE: u64 = 48;

const FILTERS: [(&str, &str); 5] =
    [("all", "All Plugins"), ("free", "Free Editions"), ("paid", "Paid Editions"), ("cloud", "Cloud Compatible"), ("gql", "GraphQL Compatible")];

/// Prices are numbers, or text in some answers. `None` means free.
fn price(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|price| *price > 0.0)
}

fn money(value: f64) -> String {
    if value.fract() == 0.0 { format!("${value:.0}") } else { format!("${value:.2}") }
}

fn plugin(raw: &Value) -> Option<Value> {
    if raw["abandoned"] == true {
        return None;
    }
    let text = |key: &str, max: usize| ui::clean_line(ui::text(raw, key), max);
    let (id, name) = (raw["id"].as_i64()?, text("name", 120));
    if name.is_empty() {
        return None;
    }
    let editions: Vec<Value> = shared::list(&raw["editions"])
        .iter()
        .take(10)
        .map(|edition| {
            let features: Vec<String> =
                shared::list(&edition["features"]).iter().map(|f| ui::clean_line(ui::text(f, "name"), 200)).filter(|f| !f.is_empty()).take(30).collect();
            json!({"name": ui::clean_line(ui::text(edition, "name"), 80), "price": price(&edition["price"]), "renewal": price(&edition["renewalPrice"]), "features": features})
        })
        .collect();
    let keywords: Vec<String> = shared::list(&raw["keywords"]).iter().filter_map(Value::as_str).map(|k| ui::clean_line(k, 60)).take(20).collect();
    let handle = text("handle", 100);
    let support = text("supportLink", 600);
    Some(json!({
        "id": id,
        "name": name,
        "handle": handle,
        "icon": web::safe_link(ui::text(raw, "iconUrl")).filter(|url| url.starts_with("https://")),
        "about": text("shortDescription", 600),
        "developer": text("developerName", 120),
        "developerSlug": text("developerSlug", 120),
        "support": web::safe_link(&support),
        "mail": support.strip_prefix("mailto:").map(|mail| mail.split('?').next().unwrap_or_default()),
        "categories": raw["categoryIds"],
        "keywords": keywords,
        "version": text("version", 60),
        "installs": raw["activeInstalls"].as_u64().unwrap_or(0),
        "package": text("packageName", 160),
        "updated": text("lastUpdate", 40),
        "cloud": raw["cloudTested"] == true,
        "gql": raw["supportsGql"] == true,
        "rating": raw["ratingAvg"].as_f64(),
        "reviews": raw["totalReviews"].as_u64().unwrap_or(0),
        "url": web::safe_link(ui::text(raw, "url")).unwrap_or_else(|| format!("{STORE}/{handle}")),
        "editions": editions,
    }))
}

async fn page(number: u64) -> Result<Value, String> {
    let url = format!("{API}/plugins?page={number}&perPage={PER_REQUEST}&orderBy=popularity");
    let reply = Request::get(url).limit(8 * 1024 * 1024).timeout(30).json().await?;
    if reply["plugins"].is_array() { Ok(reply) } else { Err("The plugin store returned an unknown answer".into()) }
}

/// The whole store: ten requests or so, then every search and filter is local.
async fn fetch() -> Result<Value, String> {
    let (first, core) = tokio::join!(page(1), Request::get(format!("{API}/core-data")).json());
    let first = first?;
    let total = first["totalResults"].as_u64().or_else(|| first["totalResults"].as_str()?.parse().ok()).unwrap_or(0);
    let mut jobs = tokio::task::JoinSet::new();
    for number in 2..=total.div_ceil(PER_REQUEST).min(40) {
        jobs.spawn(async move { (number, page(number).await) });
    }
    let mut pages = vec![(1, first)];
    while let Some(done) = jobs.join_next().await {
        let (number, reply) = done.map_err(|_| "The plugin list could not be read")?;
        pages.push((number, reply?));
    }
    pages.sort_by_key(|(number, _)| *number);
    let mut seen = std::collections::BTreeSet::new();
    let plugins: Vec<Value> = pages
        .iter()
        .flat_map(|(_, page)| shared::list(&page["plugins"]))
        .filter_map(plugin)
        .filter(|plugin| seen.insert(plugin["id"].as_i64()))
        .collect();
    if plugins.is_empty() {
        return Err("The plugin store returned no plugins".into());
    }
    // Without the categories only the category filters are missing.
    let categories: Vec<Value> = core
        .iter()
        .flat_map(|core| shared::list(&core["categories"]))
        .filter_map(|c| Some(json!({"id": c["id"].as_i64()?, "title": ui::clean_line(ui::text(c, "title"), 80)})))
        .collect();
    Ok(json!({"plugins": plugins, "categories": categories}))
}

fn matches(plugin: &Value, filter: &str, query: &str) -> bool {
    let editions = shared::list(&plugin["editions"]);
    let kept = match filter {
        "free" => editions.iter().any(|edition| edition["price"].is_null()),
        "paid" => editions.iter().any(|edition| !edition["price"].is_null()),
        "cloud" | "gql" => plugin[filter] == true,
        _ => match filter.strip_prefix("cat:") {
            Some(id) => id.parse::<i64>().is_ok_and(|id| shared::list(&plugin["categories"]).iter().any(|known| *known == id)),
            None => true,
        },
    };
    let has = |text: &str| text.to_lowercase().contains(query);
    kept && (query.is_empty()
        || ["name", "handle", "developer", "about", "package"].iter().any(|key| has(ui::text(plugin, key)))
        || shared::list(&plugin["keywords"]).iter().any(|k| k.as_str().is_some_and(has)))
}

/// The two install commands. They are pasted into a terminal, so odd characters rule them out.
fn commands(plugin: &Value) -> Option<(String, String)> {
    let (package, version, handle) = (ui::text(plugin, "package"), ui::text(plugin, "version"), ui::text(plugin, "handle"));
    let safe = |text: &str| !text.is_empty() && !text.starts_with('-') && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./+".contains(c));
    if !(safe(package) && safe(version) && safe(handle)) {
        return None;
    }
    let command = |prefix: &str, craft: &str| format!("{prefix}composer require \"{package}:^{version}\" -w && {craft} plugin/install {handle}");
    Some((command("", "php craft"), command("ddev ", "ddev craft")))
}

fn actions(view: &mut View, plugin: &Value, listed: bool) -> Vec<String> {
    let mut ids = vec![];
    if listed {
        ids.push(view.action("View Details", "plugin", plugin["id"].clone()));
    }
    ids.push(view.action("Open in Plugin Store", "open", ui::text(plugin, "url")));
    if let Some(url) = plugin["support"].as_str() {
        ids.push(view.action("Open Support Link", "open", url));
    } else if let Some(mail) = plugin["mail"].as_str() {
        ids.push(shared::copy(view, "Copy Support Address", mail, "Support address copied"));
    }
    if let Some((shell, ddev)) = commands(plugin) {
        ids.push(shared::copy(view, "Copy Shell Command", &shell, "Install command copied"));
        ids.push(shared::copy(view, "Copy DDEV Command", &ddev, "DDEV command copied"));
    }
    ids
}

fn cost(edition: &Value) -> String {
    match (edition["price"].as_f64(), edition["renewal"].as_f64()) {
        (Some(price), Some(renewal)) => format!("{}, then {} a year", money(price), money(renewal)),
        (Some(price), None) => money(price),
        _ => "Free".into(),
    }
}

fn details(state: &mut Value, store: &Value, plugin: &Value) -> Value {
    let mut text = format!("# {}\n\n{}\n", ui::escape_markdown(ui::text(plugin, "name")), ui::escape_markdown(ui::text(plugin, "about")));
    let editions = shared::list(&plugin["editions"]);
    for edition in editions {
        text.push_str(&format!("\n## {}: {}\n\n", ui::escape_markdown(ui::text(edition, "name")), cost(edition)));
        for feature in shared::list(&edition["features"]).iter().filter_map(Value::as_str) {
            text.push_str(&format!("- {}\n", ui::escape_markdown(feature)));
        }
    }
    let owned = |key: &str| ui::text(plugin, key).to_owned();
    let yes = |key: &str| if plugin[key] == true { "Yes" } else { "No" }.to_owned();
    let updated = owned("updated");
    let updated = updated.get(..10).and_then(|day| day.parse::<chrono::NaiveDate>().ok()).map_or(updated.clone(), |day| day.format("%-d %B %Y").to_string());
    let categories = shared::list(&store["categories"])
        .iter()
        .filter(|category| shared::list(&plugin["categories"]).contains(&category["id"]))
        .map(|category| ui::text(category, "title").to_owned())
        .collect();
    let handle = ui::text(plugin, "handle");
    let reviews = plugin["reviews"].as_u64().unwrap_or(0);
    let mut facts = vec![
        Fact::Link("Developer", owned("developer"), format!("{STORE}/developer/{}", ui::text(plugin, "developerSlug"))),
        Fact::Link("Version", owned("version"), format!("{STORE}/{handle}/changelog")),
        Fact::Label("Active Installs", plugin["installs"].to_string()),
        Fact::Label("Last Updated", updated),
    ];
    if reviews > 0 {
        let rating = plugin["rating"].as_f64().map(|r| format!(", {r:.1} of 5")).unwrap_or_default();
        facts.push(Fact::Link("Reviews", format!("{reviews}{rating}"), format!("{STORE}/{handle}/reviews")));
    }
    facts.extend([
        Fact::Line,
        Fact::Label("Craft Cloud", yes("cloud")),
        Fact::Label("GraphQL", yes("gql")),
        Fact::Label("Package", owned("package")),
        Fact::Tags("Categories", categories),
        Fact::Tags("Keywords", shared::list(&plugin["keywords"]).iter().filter_map(Value::as_str).map(str::to_owned).collect()),
    ]);
    let mut view = View::default();
    let mut ids = actions(&mut view, plugin, false);
    ids.push(view.action("Back to Plugins", "back", Value::Null));
    let mut root = shared::detail(&text, facts, &ids);
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    shared::finish(view, state, ui::text(plugin, "name"), root)
}

fn render(state: &mut Value, stored: &Stored) -> Value {
    let store = &*stored.value;
    let plugins = shared::list(&store["plugins"]);
    if let Some(plugin) = plugins.iter().find(|plugin| !state["plugin"].is_null() && plugin["id"] == state["plugin"]) {
        return details(state, store, plugin);
    }
    let query = ui::text(state, "query").to_owned();
    let mut filter = ui::text(state, "filter").to_owned();
    let categories: Vec<(String, &str)> = shared::list(&store["categories"]).iter().map(|c| (format!("cat:{}", c["id"]), ui::text(c, "title"))).collect();
    let options: Vec<(&str, &str)> = FILTERS.into_iter().chain(categories.iter().map(|(id, title)| (id.as_str(), *title))).collect();
    if !options.iter().any(|(id, _)| *id == filter) {
        filter = "all".into();
    }
    let needle = query.to_lowercase();
    let found: Vec<&Value> = plugins.iter().filter(|plugin| matches(plugin, &filter, &needle)).collect();
    let shown = (state["pages"].as_u64().unwrap_or(1).clamp(1, 60) * PAGE) as usize;
    let mut view = View::default();
    let mut tiles = vec![];
    for plugin in found.iter().take(shown) {
        let ids = actions(&mut view, plugin, true);
        let editions = shared::list(&plugin["editions"]);
        let cheapest = editions.iter().filter_map(|edition| edition["price"].as_f64()).reduce(f64::min);
        let free = editions.iter().any(|edition| edition["price"].is_null());
        let cost = match cheapest {
            Some(price) if free => format!("Free or from {}", money(price)),
            Some(price) => format!("From {}", money(price)),
            None => "Free".into(),
        };
        let props = json!({
            "id": format!("plugin-{}", plugin["id"]), "title": plugin["name"], "subtitle": format!("{} · {cost}", ui::text(plugin, "developer")),
            "content": plugin["icon"].as_str().unwrap_or("Box"), "actionIds": ids,
        });
        tiles.push(ui::node("Grid.Item", props, vec![]));
    }
    let refresh = view.action("Refresh Plugins", "refresh", Value::Null);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No plugins found", "Try another word or filter.", std::slice::from_ref(&refresh))]
    } else {
        vec![ui::node("Grid.Section", json!({"title": format!("{} plugins", found.len())}), tiles)]
    };
    let picker = view.dropdown("Filter", &filter, "filter", options.into_iter());
    let props = json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query, "columns": 6, "searchBarAccessory": picker, "actionIds": [refresh],
        "searchBarPlaceholder": "Search Craft plugins", "pagination": {"hasMore": found.len() > shown, "pageSize": PAGE},
    });
    let reply = shared::finish(view, state, "Craft Plugins", ui::node("Grid", props, children));
    match &stored.warning {
        Some(reason) => shared::with_notice(reply, &format!("Showing the saved plugin list. {reason}"), false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        shared::RUN => state["query"] = json!(shared::argument(payload, "term")),
        shared::SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["pages"] = json!(1);
        }
        shared::MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1).saturating_add(1)),
        shared::ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "plugin" => state["plugin"] = data,
                    "back" => state["plugin"] = Value::Null,
                    "filter" => {
                        state["filter"] = json!(shared::picked(payload));
                        state["pages"] = json!(1);
                    }
                    _ => force = true,
                }
            }
        }
        _ => {}
    }
    match shared::cached(ctx, "plugins", DAY, force, fetch()).await {
        Ok(stored) => Ok(render(state, &stored)),
        Err(reason) => Ok(shared::failure(state, "The plugin store could not be loaded", &reason, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        plugin(&json!({
            "id": 7, "name": "Ключ 😀", "handle": "my-key", "packageName": "vendor/my-key", "version": "2.1.0", "developerName": "Dev",
            "categoryIds": [3, 5], "keywords": ["seo"], "supportLink": "mailto:help@example.com?subject=x", "cloudTested": true,
            "editions": [{"name": "Lite", "price": null, "features": []}, {"name": "Pro", "price": "59", "renewalPrice": 29.5, "features": [{"name": "All"}]}],
        }))
        .unwrap()
    }

    #[test]
    fn plugins_are_filtered() {
        let plugin = sample();
        for filter in ["all", "free", "paid", "cloud", "cat:5", "unknown"] {
            assert!(matches(&plugin, filter, ""), "{filter}");
        }
        assert!(!matches(&plugin, "gql", "") && !matches(&plugin, "cat:35", ""));
        assert!(matches(&plugin, "all", "ключ") && matches(&plugin, "all", "seo") && !matches(&plugin, "all", "nothing"));
        assert_eq!(plugin["mail"], "help@example.com");
        assert_eq!(cost(&plugin["editions"][1]), "$59, then $29.50 a year");
    }

    #[test]
    fn install_commands_are_safe_to_paste() {
        let mut plugin = sample();
        assert_eq!(commands(&plugin).unwrap().1, "ddev composer require \"vendor/my-key:^2.1.0\" -w && ddev craft plugin/install my-key");
        for bad in ["a\"; rm -rf /", "$(x)", "", "-x"] {
            plugin["handle"] = json!(bad);
            assert!(commands(&plugin).is_none(), "{bad}");
        }
    }

    #[test]
    fn unusable_plugins_are_skipped() {
        assert!(plugin(&json!({"id": 1, "name": "Old", "abandoned": true})).is_none());
        assert!(plugin(&json!({"id": "x"})).is_none());
        assert!(plugin(&json!(5)).is_none());
    }
}
