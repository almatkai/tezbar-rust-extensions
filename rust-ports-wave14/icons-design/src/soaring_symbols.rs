//! Soaring Symbols: airline and alliance marks as SVG, and facts about airlines.
//! Everything comes from the `soaring-symbols` npm package at run time.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod countries;

const TITLE: &str = "Soaring Symbols";
const VERSION: &str = "https://data.jsdelivr.com/v1/packages/npm/soaring-symbols/resolved?specifier=0.6";
const PACKAGE: &str = "https://cdn.jsdelivr.net/npm/soaring-symbols";
const AIRLINE_MARKS: [&str; 4] = ["logo", "logo-stacked", "icon", "tail"];
const ALLIANCE_MARKS: [&str; 2] = ["icon", "logo"];

static DATA: Catalog = Catalog::new("collection");

fn safe(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 120
        && !part.starts_with('.')
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Entries that have a name, and a folder name that cannot leave the package.
fn usable(entries: Value) -> Vec<Value> {
    let entries = match entries {
        Value::Array(entries) => entries,
        _ => vec![],
    };
    entries.into_iter().filter(|e| safe(ui::text(e, "slug")) && !ui::text(e, "name").is_empty()).collect()
}

async fn fetch() -> Result<Value, String> {
    let release = web::Request::get(VERSION).json().await?;
    let version = Some(ui::text(&release, "version")).filter(|v| safe(v)).ok_or("The collection was not found")?;
    let file = |name: &str| web::Request::get(format!("{PACKAGE}@{version}/dist/{name}.json")).json();
    let (airlines, alliances) = tokio::try_join!(file("airlines"), file("alliances"))?;
    let (airlines, alliances) = (usable(airlines), usable(alliances));
    if airlines.is_empty() || alliances.is_empty() {
        return Err("The collection has changed and could not be read".into());
    }
    Ok(json!({"version": version, "airlines": airlines, "alliances": alliances}))
}

struct Collection<'a> {
    version: &'a str,
    airlines: &'a [Value],
    alliances: &'a [Value],
}

impl<'a> Collection<'a> {
    fn of(data: &'a Value) -> Self {
        Self {
            version: ui::text(data, "version"),
            airlines: shared::list(&data["airlines"]),
            alliances: shared::list(&data["alliances"]),
        }
    }

    fn airline(&self, slug: &str) -> Option<&'a Value> {
        self.airlines.iter().find(|airline| ui::text(airline, "slug") == slug)
    }

    fn alliance(&self, name: &str) -> Option<&'a Value> {
        self.alliances.iter().find(|alliance| ui::text(alliance, "name") == name)
    }

    /// Members now. A disbanded alliance has none left, so everyone who flew in it counts.
    fn members(&self, alliance: &Value) -> Vec<&'a Value> {
        let name = ui::text(alliance, "name");
        let was = |airline: &Value| shared::list(&airline["alliance_history"]).iter().any(|item| item["alliance"] == name);
        let is = |airline: &&Value| airline["alliance"] == name || (alliance["defunct"] == true && was(airline));
        self.airlines.iter().filter(is).collect()
    }

    fn url(&self, path: &str) -> String {
        format!("{PACKAGE}@{}/dist/{path}.svg", self.version)
    }

    fn want(&self, path: &str) -> Want {
        Want::new(&format!("symbol-{}-{path}", self.version), self.url(path))
    }
}

/// Names of the items in a list of `{name, ...}`.
fn names(list: &Value) -> Vec<&str> {
    shared::list(list).iter().map(|item| ui::text(item, "name")).filter(|name| !name.is_empty()).collect()
}

fn years(item: &Value) -> String {
    match (item["founded"].as_i64(), item["ceased"].as_i64()) {
        (Some(from), Some(to)) => format!("{from}\u{2013}{to}"),
        (Some(from), None) => from.to_string(),
        (None, Some(to)) => format!("until {to}"),
        (None, None) => String::new(),
    }
}

fn ended(airline: &Value) -> Option<String> {
    let year = airline["ceased"].as_i64().map(|year| format!("Ceased {year}"));
    year.or_else(|| (airline["defunct"] == true).then(|| "Ceased".into()))
}

/// Codes first, then names, then everything else that is known about an airline.
fn rank(airline: &Value, query: &str) -> Option<u8> {
    let query = query.trim();
    if query.is_empty() {
        return Some(0);
    }
    let codes = [ui::text(airline, "iata"), ui::text(airline, "icao")];
    if codes.iter().any(|code| code.eq_ignore_ascii_case(query)) {
        return Some(0);
    }
    let name = ui::text(airline, "name");
    let also = [names(&airline["aliases"]), names(&airline["former"])].concat();
    let country = countries::name(ui::text(airline, "country"));
    let mut words = vec![name, codes[0], codes[1], ui::text(airline, "callsign"), country];
    words.extend(also);
    words.extend(shared::strings(&airline["hubs"]));
    shared::has_words(&words.join(" ").to_lowercase(), query).then(|| {
        if shared::has_words(&name.to_lowercase(), query) { shared::closeness(name, query) + 1 } else { 4 }
    })
}

fn sorted<'a>(airlines: Vec<&'a Value>, query: &str) -> Vec<&'a Value> {
    let mut found: Vec<(u8, &Value)> = airlines.into_iter().filter_map(|a| Some((rank(a, query)?, a))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, airline)| airline).collect()
}

// ---------------------------------------------------------------- Marks

/// The file that shows best in each theme: icon before logo, color before monochrome.
fn preview(assets: &Value, folder: &str) -> Option<(String, String)> {
    let mark = ["icon", "logo", "logo-stacked", "tail"].into_iter().find(|mark| assets[*mark].is_object())?;
    let info = &assets[mark];
    let usual = if info["color"] == true { mark.to_owned() } else { format!("{mark}-mono") };
    let dark = if info["dark"] == true { format!("{mark}-dark") } else { usual.clone() };
    Some((format!("{folder}/{usual}"), format!("{folder}/{dark}")))
}

async fn previews(
    ctx: &ExtensionContext,
    collection: &Collection<'_>,
    kind: &str,
    entries: &[&Value],
) -> Vec<Option<Value>> {
    let paths: Vec<_> = entries
        .iter()
        .map(|entry| preview(&entry["assets"], &format!("{kind}/{}", ui::text(entry, "slug"))))
        .map(|pair| pair.unwrap_or_default())
        .collect();
    let mut wants: Vec<Want> = Vec::new();
    for (light, dark) in &paths {
        wants.extend((!light.is_empty()).then(|| collection.want(light)));
        wants.extend((light != dark).then(|| collection.want(dark)));
    }
    let mut found = shared::svgs(ctx, &wants).await.into_iter();
    let mut pictures = Vec::new();
    for (light, dark) in &paths {
        let first = if light.is_empty() { None } else { found.next().flatten() };
        let second = if light == dark { None } else { found.next().flatten() };
        pictures.push(first.and_then(|svg| shared::picture_pair(&svg, second.as_deref().unwrap_or(&svg))));
    }
    pictures
}

struct Mark {
    path: String,
    file: String,
    section: String,
    kind: &'static str,
}

fn marks(folder: &str, prefix: &str, types: &[&str], assets: &Value) -> Vec<Mark> {
    let mut found = Vec::new();
    for mark in types {
        let kinds = [("color", "", "Color"), ("mono", "-mono", "Monochrome"), ("dark", "-dark", "Dark Background")];
        for (key, suffix, kind) in kinds {
            if assets[*mark][key] == true {
                let section = match *mark {
                    "logo-stacked" => "Stacked Logo",
                    "icon" => "Icon",
                    "tail" => "Tail",
                    _ => "Logo",
                };
                found.push(Mark {
                    path: format!("{folder}/{mark}{suffix}"),
                    file: format!("{prefix}-{mark}{suffix}.svg"),
                    section: section.into(),
                    kind,
                });
            }
        }
    }
    found
}

/// Sets of marks to choose from: the current one, then older ones, newest first.
fn sets(airline: &Value) -> Vec<(String, String)> {
    let mut sets = vec![("current".to_owned(), "Current".to_owned())];
    for old in shared::list(&airline["history"]).iter().rev() {
        let Some(since) = old["since"].as_i64() else { continue };
        let years = match old["until"].as_i64() {
            Some(until) => format!("{since}\u{2013}{until}"),
            None => format!("From {since}"),
        };
        let name = ui::text(old, "name");
        let title = if name.is_empty() || airline["name"] == name { years } else { format!("{name}, {years}") };
        sets.push((since.to_string(), title));
    }
    sets
}

fn airline_marks(airline: &Value, set: &str) -> Vec<Mark> {
    let slug = ui::text(airline, "slug");
    let folder = format!("airlines/{slug}");
    let since = set.parse::<i64>().ok();
    let old = shared::list(&airline["history"]).iter().find(|old| since.is_some() && old["since"].as_i64() == since);
    if let Some(old) = old {
        return marks(&format!("{folder}/history/{set}"), &format!("{slug}-{set}"), &AIRLINE_MARKS, &old["assets"]);
    }
    let mut found = marks(&folder, slug, &AIRLINE_MARKS, &airline["assets"]);
    for tail in shared::list(&airline["tails"]) {
        let own = ui::text(tail, "slug");
        if safe(own) {
            let mut more =
                marks(&format!("{folder}/tails/{own}"), &format!("{slug}-{own}"), &["tail"], &tail["assets"]);
            for mark in &mut more {
                mark.section = format!("Tail: {}", ui::clean_line(ui::text(tail, "name"), 80));
            }
            found.extend(more);
        }
    }
    found
}

// ---------------------------------------------------------------- Screens

fn website(view: &mut ui::View, entry: &Value) -> Option<String> {
    let site = web::safe_link(ui::text(entry, "website"))?;
    Some(view.action("Open Website", "open", site))
}

/// The alliance menu, shared by the grid and the list.
fn menu(view: &mut ui::View, collection: &Collection, chosen: &str) -> Value {
    let title = |alliance: &Value| {
        let name = ui::text(alliance, "name").to_owned();
        (name.clone(), if alliance["defunct"] == true { format!("{name} (disbanded)") } else { name })
    };
    let mut options = vec![(String::new(), "All Airlines".to_owned())];
    options.extend(collection.alliances.iter().filter(|a| a["defunct"] != true).map(title));
    options.extend(collection.alliances.iter().filter(|a| a["defunct"] == true).map(title));
    view.dropdown("Alliance", chosen, "alliance", options.iter().map(|(id, title)| (id.as_str(), title.as_str())))
}

/// Airlines of the chosen alliance that match the search, and the name of the choice.
fn chosen<'a>(state: &Value, collection: &Collection<'a>) -> (Vec<&'a Value>, String) {
    let name = ui::text(shared::top(state), "alliance");
    let airlines = match collection.alliance(name) {
        Some(alliance) => collection.members(alliance),
        None => collection.airlines.iter().collect(),
    };
    (sorted(airlines, ui::text(shared::top(state), "q")), name.to_owned())
}

async fn airlines(ctx: &ExtensionContext, state: &mut Value, collection: &Collection<'_>) -> Value {
    let (mut found, alliance) = chosen(state, collection);
    if !alliance.is_empty() {
        // A stable sort: airlines that still fly come first.
        found.sort_by_key(|airline| airline["defunct"] == true);
    }
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let pictures = previews(ctx, collection, "airlines", page).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let (mut flying, mut ceased) = (Vec::new(), Vec::new());
    for (airline, picture) in page.iter().zip(pictures) {
        let (name, slug) = (ui::text(airline, "name"), ui::text(airline, "slug"));
        let mut ids = vec![view.action("Show Assets", "push", json!({"view": "assets", "airline": slug, "set": "current"}))];
        ids.extend(website(&mut view, airline));
        ids.push(view.action("Copy Name", "copy", name));
        let cargo = (airline["cargo"] == true).then(|| "Cargo".to_owned());
        let notes = [Some(ui::text(airline, "iata").to_owned()).filter(|code| !code.is_empty()), cargo, ended(airline)];
        let notes = notes.into_iter().flatten().collect::<Vec<_>>().join(", ");
        let picture = budget.take(picture).unwrap_or_else(shared::placeholder);
        let gone = !alliance.is_empty() && airline["defunct"] == true;
        (if gone { &mut ceased } else { &mut flying }).push(shared::tile(slug, name, &notes, picture, ids));
    }
    let mut props = shared::searchable(state, "Search by name, code, country or hub");
    props["columns"] = json!(5);
    props["searchBarAccessory"] = menu(&mut view, collection, &alliance);
    window.apply(&mut view, &mut props);
    let mut shelves = Vec::new();
    if !flying.is_empty() {
        let title = window.title("airlines");
        let title = if alliance.is_empty() { title } else { format!("{alliance}: {title}") };
        shelves.push(shared::shelf(&title, flying));
    }
    if !ceased.is_empty() {
        shelves.push(shared::shelf(&format!("Ceased while in {alliance}"), ceased));
    }
    if shelves.is_empty() {
        shelves.push(ui::empty("Grid.EmptyView", "No airlines found", "Try another name, code or alliance", &[]));
    }
    shared::finish(view, state, "Airlines", ui::node("Grid", props, shelves))
}

async fn alliances(ctx: &ExtensionContext, state: &mut Value, collection: &Collection<'_>) -> Value {
    let query = ui::text(shared::top(state), "q").to_owned();
    let found: Vec<&Value> = collection
        .alliances
        .iter()
        .filter(|alliance| shared::has_words(&ui::text(alliance, "name").to_lowercase(), &query))
        .collect();
    let pictures = previews(ctx, collection, "alliances", &found).await;
    let mut view = ui::View::default();
    let (mut active, mut disbanded) = (Vec::new(), Vec::new());
    for (alliance, picture) in found.into_iter().zip(pictures) {
        let (name, slug) = (ui::text(alliance, "name"), ui::text(alliance, "slug"));
        let members = collection.members(alliance);
        let gone = alliance["defunct"] == true;
        let count = if gone {
            format!("{} flew in it", members.len())
        } else {
            let flying = members.iter().filter(|airline| airline["defunct"] != true).count();
            format!("{flying} airline{}", if flying == 1 { "" } else { "s" })
        };
        let mut ids = vec![
            view.action("Show Member Airlines", "push", json!({"view": "airlines", "alliance": name})),
            view.action("Show Assets", "push", json!({"view": "assets", "of": slug})),
        ];
        ids.extend(website(&mut view, alliance));
        let notes = [years(alliance), count].into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ");
        let tile = shared::tile(slug, name, &notes, picture.unwrap_or_else(shared::placeholder), ids);
        (if gone { &mut disbanded } else { &mut active }).push(tile);
    }
    let mut shelves = Vec::new();
    for (title, tiles) in [("Alliances", active), ("Disbanded", disbanded)] {
        if !tiles.is_empty() {
            shelves.push(shared::shelf(title, tiles));
        }
    }
    if shelves.is_empty() {
        shelves.push(ui::empty("Grid.EmptyView", "No alliances found", "Try another name", &[]));
    }
    let mut props = shared::searchable(state, "Search alliances");
    props["columns"] = json!(4);
    shared::finish(view, state, "Alliances", ui::node("Grid", props, shelves))
}

/// All files of one airline or alliance.
async fn assets(ctx: &ExtensionContext, state: &mut Value, collection: &Collection<'_>) -> Value {
    let screen = shared::top(state).clone();
    let slug = ui::text(&screen, "of");
    let alliance = collection.alliances.iter().find(|a| !slug.is_empty() && ui::text(a, "slug") == slug);
    let airline = collection.airline(ui::text(&screen, "airline"));
    let Some(entry) = alliance.or(airline) else {
        return shared::trouble(state, TITLE, "This entry is no longer in the collection.");
    };
    let set = ui::text(&screen, "set");
    let found = match alliance {
        Some(_) => marks(&format!("alliances/{slug}"), slug, &ALLIANCE_MARKS, &entry["assets"]),
        None => airline_marks(entry, set),
    };
    let query = ui::text(&screen, "q");
    let found: Vec<Mark> =
        found.into_iter().filter(|m| shared::has_words(&format!("{} {}", m.section, m.kind).to_lowercase(), query)).collect();
    let wants: Vec<Want> = found.iter().map(|mark| collection.want(&mark.path)).collect();
    let drawings = shared::svgs(ctx, &wants).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut shelves: Vec<(String, Vec<Value>)> = Vec::new();
    for (mark, svg) in found.iter().zip(drawings) {
        let url = collection.url(&mark.path);
        let key = format!("symbol-{}-{}", collection.version, mark.path);
        let ids = vec![
            view.action("Copy SVG", "copy-svg", shared::art(&key, &url)),
            view.action("Download SVG", "save", shared::download(&url, &mark.file)),
            view.action("Copy SVG URL", "copy", url),
        ];
        let picture = svg.and_then(|svg| match mark.kind {
            "Dark Background" => shared::picture(&shared::backed(&svg, "#1c1c1e", shared::ICON)),
            _ => shared::picture(&svg),
        });
        let picture = budget.take(picture).unwrap_or_else(shared::placeholder);
        let tile = shared::tile(&mark.file, mark.kind, "", picture, ids);
        match shelves.last_mut().filter(|(title, _)| *title == mark.section) {
            Some((_, tiles)) => tiles.push(tile),
            None => shelves.push((mark.section.clone(), vec![tile])),
        }
    }
    let mut props = shared::searchable(state, "Search logos, icons and tails");
    props["columns"] = json!(4);
    props["actionIds"] = json!(website(&mut view, entry).into_iter().collect::<Vec<_>>());
    let sets = sets(entry);
    if sets.len() > 1 {
        let options = sets.iter().map(|(id, title)| (id.as_str(), title.as_str()));
        props["searchBarAccessory"] = view.dropdown("Period", set, "set", options);
    }
    let children = if shelves.is_empty() {
        let hint = if query.is_empty() { "The collection has no artwork for this entry" } else { "Try another word" };
        vec![ui::empty("Grid.EmptyView", "No artwork found", hint, &[])]
    } else {
        shelves.into_iter().map(|(title, tiles)| shared::shelf(&title, tiles)).collect()
    };
    shared::finish(view, state, ui::text(entry, "name"), ui::node("Grid", props, children))
}

const PANEL: &str = "List.Item.Detail";

fn facts(airline: &Value, collection: &Collection) -> Vec<Value> {
    let slug = ui::text(airline, "slug");
    let mut rows = Vec::new();
    let mut fact = |title: &str, text: &str| {
        if !text.is_empty() {
            rows.push(shared::label(PANEL, title, &ui::clean_line(text, 400)));
        }
    };
    fact("Name", ui::text(airline, "name"));
    fact("Also Known As", &names(&airline["aliases"]).join(", "));
    fact("Tagline", ui::text(&airline["branding"], "tagline"));
    fact("IATA", ui::text(airline, "iata"));
    fact("ICAO", ui::text(airline, "icao"));
    fact("Callsign", ui::text(airline, "callsign"));
    fact(if airline["ceased"].is_null() { "Founded" } else { "Operated" }, &years(airline));
    fact("Country", countries::name(ui::text(airline, "country")));
    fact("Alliance", ui::text(airline, "alliance"));
    let past = shared::list(&airline["alliance_history"]).iter().map(|item| {
        let span = [&item["since"], &item["until"]].map(|year| year.as_i64().map(|y| y.to_string()).unwrap_or_default());
        format!("{} ({})", ui::text(item, "alliance"), span.join("\u{2013}"))
    });
    fact("Former Alliances", &past.collect::<Vec<_>>().join(", "));
    fact("Formerly", &names(&airline["former"]).join(", "));

    let mut status = Vec::new();
    if airline["flag_carrier"] == true {
        let several = shared::strings(&airline["flag_carrier_countries"]);
        let several: Vec<&str> = several.into_iter().map(countries::name).collect();
        status.push(if several.is_empty() { "Flag carrier".into() } else { format!("Flag carrier of {}", several.join(", ")) });
    }
    let model = ui::text(airline, "business_model").replace('-', " ");
    status.extend((!model.is_empty()).then_some(model));
    status.extend((airline["cargo"] == true).then(|| "cargo".to_owned()));
    status.extend(ended(airline));
    let named = |slugs: Vec<&str>| -> Vec<String> {
        slugs.into_iter().filter_map(|s| collection.airline(s)).map(|a| ui::text(a, "name").to_owned()).collect()
    };
    let owned = |gone: bool| {
        let own = collection.airlines.iter().filter(|a| a["parent"] == slug && (a["defunct"] == true) == gone);
        own.map(|a| ui::text(a, "name").to_owned()).collect::<Vec<_>>()
    };
    let single = |key: &str| named(vec![ui::text(airline, key)]);
    for (title, tags) in [
        ("Status", status),
        ("Hubs", shared::strings(&airline["hubs"]).into_iter().map(str::to_owned).collect()),
        ("Part Of", single("parent")),
        ("Subsidiaries", owned(false)),
        ("Former Subsidiaries", owned(true)),
        ("Succeeded By", single("successor")),
        ("Preceded By", named(shared::strings(&airline["predecessors"]))),
    ] {
        if !tags.is_empty() {
            rows.push(shared::tags(PANEL, title, tags.iter().map(String::as_str)));
        }
    }
    let site = ui::text(airline, "website");
    if !site.is_empty() {
        rows.push(shared::link(PANEL, "Website", site.trim_start_matches("https://"), site));
    }
    rows
}

async fn info(ctx: &ExtensionContext, state: &mut Value, collection: &Collection<'_>) -> Value {
    let (found, alliance) = chosen(state, collection);
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let pictures = previews(ctx, collection, "airlines", page).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut rows = Vec::new();
    for (airline, picture) in page.iter().zip(pictures) {
        let (name, slug) = (ui::text(airline, "name"), ui::text(airline, "slug"));
        let codes = [ui::text(airline, "iata"), ui::text(airline, "icao")];
        let mut ids: Vec<String> = website(&mut view, airline).into_iter().collect();
        ids.push(view.action("Show Assets", "push", json!({"view": "assets", "airline": slug, "set": "current"})));
        for (title, code) in [("Copy IATA Code", codes[0]), ("Copy ICAO Code", codes[1]), ("Copy Name", name)] {
            if !code.is_empty() {
                ids.push(view.action(title, "copy", code));
            }
        }
        let mut row = ui::list_item(slug, name, "", Some(codes[0]), ids);
        row["props"]["icon"] = budget.take(picture).unwrap_or_else(shared::placeholder);
        let mut detail = ui::node(PANEL, json!({}), vec![]);
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts(airline, collection));
        row["children"] = json!([detail]);
        rows.push(row);
    }
    let mut props = shared::searchable(state, "Search by name, code, country or hub");
    props["isShowingDetail"] = json!(!rows.is_empty());
    props["searchBarAccessory"] = menu(&mut view, collection, &alliance);
    window.apply(&mut view, &mut props);
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No airlines found", "Try another name, code or alliance", &[])]
    } else {
        vec![ui::section(&window.title("airlines"), rows)]
    };
    shared::finish(view, state, "Airline Information", ui::node("List", props, children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let view = match command {
        "browse-alliances" => "alliances",
        "airline-info" => "info",
        _ => "airlines",
    };
    let draw = match shared::step(ctx, op, payload, state, json!({"view": view, "alliance": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, _) => {
            if matches!(verb.as_str(), "alliance" | "set") {
                shared::set(state, &verb, ui::text(&payload["formValues"], "value"));
                shared::set(state, "start", 0);
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    let loaded = match DATA.load(ctx, 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(shared::trouble(state, TITLE, &reason)),
    };
    let collection = Collection::of(&loaded.data);
    let view = ui::text(shared::top(state), "view").to_owned();
    let reply = match view.as_str() {
        "assets" => assets(ctx, state, &collection).await,
        "alliances" => alliances(ctx, state, &collection).await,
        "info" => info(ctx, state, &collection).await,
        _ => airlines(ctx, state, &collection).await,
    };
    Ok(draw.reply(reply, loaded.stale.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({"version": "0.6.6", "airlines": [
            {"name": "Korean Air", "slug": "korean-air", "iata": "KE", "icao": "KAL", "country": "KR", "alliance": "SkyTeam",
             "former": [{"name": "Korean Air Lines"}], "hubs": ["ICN"], "founded": 1962,
             "assets": {"logo": {"color": true, "mono": true, "dark": true}, "tail": {"mono": true}},
             "tails": [{"name": "Dots", "slug": "dots", "assets": {"tail": {"color": true}}}, {"slug": "../x"}],
             "history": [{"since": 1984, "until": 2025, "name": "Korean Air", "assets": {"icon": {"color": true}}},
                         {"since": 1990, "until": 1999, "name": "Old", "assets": {}}]},
            {"name": "Jin Air", "slug": "jin-air", "iata": "LJ", "country": "KR", "parent": "korean-air", "assets": {},
             "alliance_history": [{"alliance": "Value Alliance"}]},
            {"name": "Ceased Air", "slug": "ceased", "iata": "K1", "country": "SE", "alliance": "SkyTeam", "defunct": true,
             "founded": 1950, "ceased": 2001, "assets": {"icon": {"mono": true}}}],
            "alliances": [{"name": "SkyTeam", "slug": "skyteam"}, {"name": "Value Alliance", "slug": "value", "defunct": true}]})
    }

    #[test]
    fn codes_and_names_rank_before_other_facts() {
        let data = sample();
        let collection = Collection::of(&data);
        let found = |q: &str| {
            let all = collection.airlines.iter().collect();
            sorted(all, q).iter().map(|a| ui::text(a, "slug").to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(found("ke"), ["korean-air"]);
        assert_eq!(found("korea"), ["korean-air", "jin-air"]);
        assert_eq!(found("sweden air"), ["ceased"]);
        assert_eq!(found("icn"), ["korean-air"]);
        assert_eq!(found("").len(), 3);
        assert!(found("Аэрофлот ✈").is_empty());
    }

    #[test]
    fn disbanded_alliances_keep_their_former_members() {
        let data = sample();
        let collection = Collection::of(&data);
        let members = |at: usize| collection.members(&collection.alliances[at]).len();
        assert_eq!((members(0), members(1)), (2, 1));
    }

    #[test]
    fn marks_include_older_sets_and_other_tails() {
        let data = sample();
        let airline = &data["airlines"][0];
        let files = |set: &str| airline_marks(airline, set).into_iter().map(|mark| mark.file).collect::<Vec<_>>();
        assert_eq!(
            files("current"),
            ["korean-air-logo.svg", "korean-air-logo-mono.svg", "korean-air-logo-dark.svg", "korean-air-tail-mono.svg", "korean-air-dots-tail.svg"]
        );
        assert_eq!(files("1984"), ["korean-air-1984-icon.svg"]);
        assert_eq!(airline_marks(airline, "1984")[0].path, "airlines/korean-air/history/1984/icon");
        let titles: Vec<_> = sets(airline).into_iter().map(|(_, title)| title).collect();
        assert_eq!(titles, ["Current", "Old, 1990\u{2013}1999", "1984\u{2013}2025"]);
        assert_eq!(preview(&airline["assets"], "a").unwrap(), ("a/logo".into(), "a/logo-dark".into()));
        assert_eq!(preview(&json!({"icon": {"mono": true}}), "a").unwrap().0, "a/icon-mono");
        assert!(preview(&json!({}), "a").is_none());
    }

    #[test]
    fn facts_name_related_airlines() {
        let data = sample();
        let collection = Collection::of(&data);
        let text = |at: usize| json!(facts(&collection.airlines[at], &collection)).to_string();
        assert!(text(0).contains("Subsidiaries") && text(0).contains("South Korea"));
        assert!(text(1).contains("Part Of") && text(1).contains("Korean Air"));
        assert!(text(2).contains("1950\u{2013}2001") && text(2).contains("Ceased 2001"));
        assert_eq!(usable(json!([{"slug": "../x", "name": "X"}, {"slug": "a"}, 5])).len(), 0);
    }
}
