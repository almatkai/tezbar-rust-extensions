//! Catppuccin: the colour palette, and the ports and userstyles of the theme.
//! The palette comes from the project's own repository, the lists from the API of the extension's author.
use crate::{
    color,
    shared::{self, Budget, Catalog, Draw, Step, Want, Window},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DOCS: &str = "https://github.com/catppuccin/catppuccin/tree/main/docs";
const PALETTE_URL: &str = "https://raw.githubusercontent.com/catppuccin/palette/main/palette.json";
const API: &str = "https://catppuccin.dvh.sh";
const OWN_ICONS: &str =
    "https://raw.githubusercontent.com/catppuccin/website/69e2f3ee385279ea34e84c2c42703ed997eab40c/src/icons/ports";
const FLAVORS: [(&str, &str); 4] = [("latte", "Latte"), ("frappe", "Frappé"), ("macchiato", "Macchiato"), ("mocha", "Mocha")];
const MOST_PAGES: u64 = 40;

static PALETTE: Catalog = Catalog::new("palette");
static PORTS: Catalog = Catalog::new("ports");
static STYLES: Catalog = Catalog::new("userstyles");

// ---------------------------------------------------------------- Palette

/// `{flavor: [[id, name, hex, "h, s%, l%"]]}`, in the order of the palette.
fn parse_palette(source: &Value) -> Option<Value> {
    let mut palette = json!({});
    for (flavor, _) in FLAVORS {
        let mut colors: Vec<_> = source[flavor]["colors"].as_object()?.iter().collect();
        colors.sort_by_key(|(_, entry)| entry["order"].as_u64());
        let entry = |(id, entry): (&String, &Value)| {
            let hex = color::hex(color::parse_hex(ui::text(entry, "hex"))?);
            let part = |key: &str| entry["hsl"][key].as_f64();
            let hsl = format!("{:.2}, {:.2}%, {:.2}%", part("h")?, part("s")? * 100.0, part("l")? * 100.0);
            Some(json!([id, ui::text(entry, "name"), hex, hsl]))
        };
        palette[flavor] = Value::Array(colors.into_iter().filter_map(entry).collect());
        if shared::list(&palette[flavor]).is_empty() {
            return None;
        }
    }
    Some(palette)
}

async fn fetch_palette() -> Result<Value, String> {
    let source = web::Request::get(PALETTE_URL).json().await?;
    parse_palette(&source).ok_or_else(|| "The palette has changed and could not be read".into())
}

fn part(entry: &Value, at: usize) -> &str {
    entry[at].as_str().unwrap_or_default()
}

fn preferred(payload: &Value) -> &'static str {
    let flavor = ui::text(&payload["preferences"], "flavor");
    FLAVORS.iter().find(|(id, _)| *id == flavor).map_or("mocha", |(id, _)| id)
}

/// The last choice in the menu counts only until the preferred flavor changes.
fn choice_key(payload: &Value) -> String {
    format!("flavor-{}", preferred(payload))
}

async fn palette(ctx: &ExtensionContext, payload: &Value, state: &mut Value, draw: Draw) -> Value {
    let title = "Catppuccin Palette";
    let loaded = match PALETTE.load(ctx, 7 * 24, draw.force, fetch_palette()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, title, &reason),
    };
    let top = shared::top(state);
    let (query, chosen) = (ui::text(top, "q").to_lowercase(), ui::text(top, "flavor"));
    let chosen = if chosen == "all" || FLAVORS.iter().any(|(id, _)| *id == chosen) { chosen } else { preferred(payload) };
    let mut view = ui::View::default();
    let mut tiles = Vec::new();
    for (flavor, flavor_name) in FLAVORS.iter().filter(|(id, _)| chosen == "all" || chosen == *id) {
        for entry in shared::list(&loaded.data[flavor]) {
            let (id, name, hex) = (part(entry, 0), part(entry, 1), part(entry, 2));
            let title = if chosen == "all" { format!("{flavor_name} {name}") } else { name.to_owned() };
            let Some([r, g, b]) = color::parse_hex(hex) else { continue };
            if !shared::has_words(&format!("{} {id} {hex}", title.to_lowercase()), &query) {
                continue;
            }
            let actions = [
                view.action("Copy HEX", "copy", hex),
                view.action("Copy RGB", "copy", format!("rgb({r}, {g}, {b})")),
                view.action("Copy HSL", "copy", format!("hsl({})", part(entry, 3))),
                view.action("Copy Name", "copy", name),
                view.action("Copy Identifier", "copy", id),
            ];
            let props = json!({
                "id": format!("{flavor}-{id}"),
                "title": title,
                "subtitle": hex,
                "content": {"color": hex},
                "actionIds": actions,
            });
            tiles.push(ui::node("Grid.Item", props, vec![]));
        }
    }
    let mut props = shared::searchable(state, "Search colors");
    let columns = ui::text(&payload["preferences"], "gridSize").parse::<u64>().ok();
    props["columns"] = json!(columns.filter(|n| *n > 0).unwrap_or(8).min(8));
    let options = std::iter::once(("all", "All Flavors")).chain(FLAVORS);
    props["searchBarAccessory"] = view.dropdown("Flavor", chosen, "flavor", options);
    if tiles.is_empty() {
        tiles.push(ui::empty("Grid.EmptyView", "No colors found", "Search by name or by hex code", &[]));
    }
    draw.reply(shared::finish_loaded(view, state, title, ui::node("Grid", props, tiles)), loaded.stale.as_deref())
}

// ---------------------------------------------------------------- Ports and userstyles

async fn page(kind: &'static str, number: u64) -> Result<Value, String> {
    web::Request::get(format!("{API}/{kind}?page={number}&per_page=100")).json().await
}

/// The names in a list that holds either plain texts or objects with a name.
fn labels(value: &Value) -> Vec<&str> {
    let names = shared::list(value).iter().filter_map(|entry| entry.as_str().or_else(|| entry["name"].as_str()));
    names.filter(|name| !name.is_empty()).collect()
}

/// What the lists show, in one shape for ports and userstyles.
fn parse_entry(kind: &str, source: &Value) -> Option<Value> {
    let key = ["identifier", "key"].iter().map(|key| ui::text(source, key)).find(|key| !key.is_empty())?;
    let name = Some(ui::text(source, "name")).filter(|name| !name.is_empty()).unwrap_or(key);
    let mut links = vec![];
    let mut add = |title: &str, url: &str| {
        if let Some(url) = web::safe_link(url) {
            links.push(json!([title, url]));
        }
    };
    let github = if kind == "ports" {
        format!("https://github.com/catppuccin/{}", sdk::encode_component(key))
    } else {
        format!("https://github.com/catppuccin/userstyles/tree/main/styles/{}", sdk::encode_component(key))
    };
    if kind == "ports" {
        add("Open Repository", Some(ui::text(&source["repository"], "url")).filter(|url| !url.is_empty()).unwrap_or(&github));
        for link in shared::list(&source["links"]) {
            add(&format!("Open {}", ui::clean_line(ui::text(link, "name"), 80)), ui::text(link, "url"));
        }
    } else {
        add("Open on GitHub", &github);
        add("Open Website", ui::text(source, "link"));
    }
    Some(json!({
        "key": key,
        "name": ui::clean_line(name, 200),
        "categories": labels(&source["categories"]),
        "platform": labels(&source["platform"]),
        "color": source["color"],
        "icon": source["icon"],
        "archived": source["is-archived"] == true,
        "maintainers": shared::list(&source["current-maintainers"]).len(),
        "website": web::safe_link(ui::text(source, "link")),
        "note": source["note"],
        "links": links,
    }))
}

async fn fetch_entries(kind: &'static str) -> Result<Value, String> {
    let first = page(kind, 1).await?;
    let last = first["pagination"]["total_pages"].as_u64().unwrap_or(1).min(MOST_PAGES);
    let mut running = tokio::task::JoinSet::new();
    for number in 2..=last {
        running.spawn(async move { (number, page(kind, number).await) });
    }
    let mut pages = vec![(1, first)];
    while let Some(done) = running.join_next().await {
        let (number, page) = done.map_err(|_| "The download was interrupted")?;
        pages.push((number, page?));
    }
    pages.sort_by_key(|(number, _)| *number);
    let entries: Vec<_> =
        pages.iter().flat_map(|(_, page)| shared::list(&page[kind])).filter_map(|entry| parse_entry(kind, entry)).collect();
    if entries.is_empty() {
        return Err("The list has changed and could not be read".into());
    }
    Ok(Value::Array(entries))
}

/// Where the icon of a port is, already in the colour of the theme if the service can do that.
fn icon(name: &str, hex: &str) -> Option<Want> {
    let plain = !name.is_empty() && !name.contains("..") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b));
    plain.then(|| match name.ends_with(".svg") {
        true => Want::new(&format!("own-{name}"), format!("{OWN_ICONS}/{name}")),
        false => {
            let digits = hex.trim_start_matches('#');
            Want::new(&format!("brand-{name}-{digits}"), format!("https://cdn.simpleicons.org/{name}/{digits}"))
        }
    })
}

fn row(view: &mut ui::View, kind: &str, entry: &Value) -> Value {
    let mut actions = Vec::new();
    for link in shared::list(&entry["links"]) {
        actions.push(view.action(part(link, 0), "open", part(link, 1)));
    }
    let mut tags: Vec<String> = Vec::new();
    let categories = shared::strings(&entry["categories"]).join(", ");
    let subtitle = if kind == "ports" {
        tags.push(categories);
        if entry["archived"] == true {
            tags.push("Archived".into());
        }
        let platform = shared::strings(&entry["platform"]).join(", ");
        if platform.is_empty() { "Any platform".into() } else { platform }
    } else {
        if let Some(website) = entry["website"].as_str() {
            actions.push(view.action("Copy Website Link", "copy", website));
            let short = website.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.");
            tags.push(short.trim_end_matches('/').chars().take(60).collect());
        }
        if let Some(note) = entry["note"].as_str().filter(|note| !note.is_empty()) {
            actions.push(view.action("Copy Note", "copy", note));
        }
        let count = entry["maintainers"].as_u64().unwrap_or_default();
        tags.push(format!("{count} {}", if count == 1 { "maintainer" } else { "maintainers" }));
        categories
    };
    let name = ui::text(entry, "name");
    let mut row = ui::list_item(ui::text(entry, "key"), name, &subtitle, None, actions);
    row["props"]["accessories"] = tags.into_iter().filter(|tag| !tag.is_empty()).map(|tag| json!({"tag": tag})).collect();
    row
}

async fn entries(ctx: &ExtensionContext, payload: &Value, state: &mut Value, kind: &'static str, draw: Draw) -> Value {
    let (title, noun, catalog) =
        if kind == "ports" { ("Catppuccin Ports", "ports", &PORTS) } else { ("Catppuccin Userstyles", "userstyles", &STYLES) };
    // Without the palette the lists still work, only in grey.
    let (loaded, palette) = tokio::join!(catalog.load(ctx, 24, draw.force, fetch_entries(kind)), PALETTE.load(ctx, 7 * 24, false, fetch_palette()));
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, title, &reason),
    };
    let palette = palette.map(|palette| palette.data).unwrap_or_default();
    let colors = shared::list(&palette[preferred(payload)]);
    let hex = |entry: &Value| {
        let find = |id: &str| colors.iter().find(|color| part(color, 0) == id).map(|color| part(color, 2));
        find(ui::text(entry, "color")).or_else(|| find("blue")).unwrap_or("#8e8e93")
    };
    let query = ui::text(shared::top(state), "q").to_owned();
    let words = |entry: &Value| {
        let lists = ["categories", "platform"].map(|key| shared::strings(&entry[key]).join(" "));
        format!("{} {} {}", ui::text(entry, "name"), ui::text(entry, "key"), lists.join(" ")).to_lowercase()
    };
    let mut found: Vec<_> = shared::list(&loaded.data).iter().filter(|entry| shared::has_words(&words(entry), &query)).collect();
    if !query.is_empty() {
        found.sort_by_key(|entry| shared::closeness(ui::text(entry, "name"), &query));
    }
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let icons: Vec<_> = page.iter().map(|entry| icon(ui::text(entry, "icon"), hex(entry))).collect();
    let wants: Vec<_> = icons.iter().flatten().cloned().collect();
    let mut drawings = shared::svgs(ctx, &wants).await.into_iter();
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut rows = Vec::new();
    for (entry, icon) in page.iter().zip(&icons) {
        let mut row = row(&mut view, kind, entry);
        let drawing = icon.as_ref().and_then(|_| drawings.next().flatten());
        let picture = budget.take(drawing.and_then(|svg| shared::tinted(&svg, hex(entry))));
        row["props"]["icon"] = picture.unwrap_or_else(|| color::dot(color::parse_hex(hex(entry)).unwrap_or_default(), 1.0));
        rows.push(row);
    }
    let mut props = shared::searchable(state, &format!("Search {noun}"));
    window.apply(&mut view, &mut props);
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", &format!("No {noun} found"), "Try another name, category or platform", &[])]
    } else {
        vec![ui::section(&window.title(noun), rows)]
    };
    draw.reply(shared::finish_loaded(view, state, title, ui::node("List", props, children)), loaded.stale.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command == "open-docs" {
        if op == "extension:run-command" {
            ui::open_url(ctx, DOCS).await?;
            return Ok(sdk::no_view("Opened the Catppuccin documentation"));
        }
        return Ok(sdk::unchanged());
    }
    if command != "search-palette" {
        shared::typing(op).await;
    }
    let first = match op {
        "extension:run-command" => json!({"flavor": shared::recall(ctx, &choice_key(payload)).await}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) => {
            if verb == "flavor" {
                let flavor = ui::text(&payload["formValues"], "value");
                shared::pick(state, "flavor", flavor);
                shared::remember(ctx, &choice_key(payload), flavor).await;
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    Ok(match command {
        "search-palette" => palette(ctx, payload, state, draw).await,
        "search-ports" => entries(ctx, payload, state, "ports", draw).await,
        _ => entries(ctx, payload, state, "userstyles", draw).await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_keeps_its_order() {
        let color = |order: u64, hex: &str| json!({"name": "N", "order": order, "hex": hex, "hsl": {"h": 9.6, "s": 0.5555, "l": 0.9}});
        let flavor = json!({"colors": {"base": color(2, "#1e1e2e"), "rosewater": color(1, "#F5E0DC"), "odd": color(3, "red")}});
        let mut source = json!({"latte": flavor, "frappe": flavor, "macchiato": flavor, "mocha": flavor});
        let palette = parse_palette(&source).unwrap();
        assert_eq!(palette["mocha"], json!([["rosewater", "N", "#f5e0dc", "9.60, 55.55%, 90.00%"], ["base", "N", "#1e1e2e", "9.60, 55.55%, 90.00%"]]));
        source["latte"] = json!(null);
        assert_eq!(parse_palette(&source), None);
    }

    #[test]
    fn ports_and_userstyles_get_one_shape() {
        let port = parse_entry("ports", &json!({
            "key": "hyper", "name": "Hyper", "categories": [{"name": "Terminals"}, "cli"], "platform": ["linux"],
            "repository": {"url": "https://github.com/catppuccin/hyper"}, "is-archived": true,
            "links": [{"name": "npm", "url": "https://npmjs.com/x"}, {"name": "bad", "url": "javascript:1"}],
        })).unwrap();
        assert_eq!(port["links"], json!([["Open Repository", "https://github.com/catppuccin/hyper"], ["Open npm", "https://npmjs.com/x"]]));
        assert_eq!((&port["categories"], &port["archived"]), (&json!(["Terminals", "cli"]), &json!(true)));
        let style = parse_entry("userstyles", &json!({"key": "a b", "link": "https://a.org", "current-maintainers": ["x"]})).unwrap();
        assert_eq!((&style["name"], &style["maintainers"]), (&json!("a b"), &json!(1)));
        assert_eq!(style["links"][0][1], "https://github.com/catppuccin/userstyles/tree/main/styles/a%20b");
        assert_eq!(parse_entry("ports", &json!({"name": "no key"})), None);
    }

    #[test]
    fn only_plain_icon_names_are_requested() {
        assert!(icon("gnuemacs", "#fff").is_some() && icon("cursors.svg", "#fff").is_some());
        assert!(["", "../x.svg", "a/b", "имя", "a b"].iter().all(|name| icon(name, "#fff").is_none()));
    }

    #[test]
    fn an_unknown_flavor_means_mocha() {
        assert_eq!(preferred(&json!({"preferences": {"flavor": "latte"}})), "latte");
        assert_eq!(preferred(&json!({"preferences": {"flavor": "espresso"}})), "mocha");
    }
}
