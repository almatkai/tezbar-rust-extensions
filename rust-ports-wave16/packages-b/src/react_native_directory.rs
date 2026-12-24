//! React Native Directory: search, sort and filter libraries, with their facts beside the list.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://reactnative.directory/api/libraries";
const PER_PAGE: usize = 25;
const SPEC: Spec = Spec {
    title: "Search Libraries",
    placeholder: "Search libraries",
    hint: "The directory has no libraries to show",
};

/// The choices beside the search field. Those of the first group are orders, the rest filters.
const CHOICES: [(&str, &[(&str, &str)]); 6] = [
    (
        "Sort By",
        &[
            ("relevance", "Relevance"),
            ("updated", "Last Updated"),
            ("added", "Recently Added"),
            ("released", "Recently Released"),
            ("quality", "Quality"),
            ("popularity", "Popularity Gain"),
            ("issues", "Issues"),
            ("downloads", "Downloads"),
            ("stars", "Stars"),
            ("dependencies", "Dependencies"),
            ("size", "Package Size"),
        ],
    ),
    (
        "Platform",
        &[
            ("android", "Android"),
            ("ios", "iOS"),
            ("macos", "macOS"),
            ("tvos", "tvOS"),
            ("visionos", "visionOS"),
            ("web", "Web"),
            ("windows", "Windows"),
        ],
    ),
    ("Module Type", &[("expoModule", "Expo Module"), ("nitroModule", "Nitro Module"), ("turboModule", "Turbo Module")]),
    (
        "Status",
        &[
            ("newArchitecture", "Supports New Architecture"),
            ("hasNativeCode", "Uses Native Code"),
            ("configPlugin", "Has Expo Config Plugin"),
            ("hasExample", "Has Example"),
            ("hasImage", "Has Image Preview"),
            ("hasTypes", "Has TypeScript Types"),
            ("nightlyProgram", "Tested in Nightly Program"),
            ("wasRecentlyUpdated", "Recently Updated"),
            ("isMaintained", "Maintained"),
            ("isPopular", "Popular"),
        ],
    ),
    (
        "Compatibility",
        &[
            ("expoGo", "Works with Expo Go"),
            ("fireos", "Works with Fire OS"),
            ("horizon", "Works with Meta Horizon OS"),
            ("vegaos", "Works with Vega OS"),
        ],
    ),
    ("Type", &[("skipLibs", "Hide Libraries"), ("skipTools", "Hide Development Tools"), ("skipTemplates", "Hide Templates")]),
];

fn known(choice: &str) -> bool {
    CHOICES.iter().any(|(_, items)| items.iter().any(|(value, _)| *value == choice))
}

fn request_url(state: &Value, page: u64) -> String {
    let (query, choice) = (ui::text(state, "query"), ui::text(state, "choice"));
    let is_order = CHOICES[0].1.iter().any(|(value, _)| *value == choice);
    let direction = if state["direction"] == "ascending" { "ascending" } else { "descending" };
    let (offset, limit) = (((page - 1) * PER_PAGE as u64).to_string(), PER_PAGE.to_string());
    let mut asked = vec![
        ("order", if is_order { choice } else { "relevance" }),
        ("direction", direction),
        ("offset", offset.as_str()),
        ("limit", limit.as_str()),
    ];
    if !query.is_empty() {
        asked.insert(0, ("search", query));
    }
    if !is_order && known(choice) {
        asked.push((choice, "true"));
    }
    kit::address(API, &asked)
}

fn read(reply: &Value) -> Result<Found, String> {
    let all = reply["libraries"].as_array().ok_or("React Native Directory returned an unexpected answer")?;
    let rows = all.iter().filter(|l| !ui::text(&l["github"], "name").is_empty()).cloned().collect();
    Ok(Found { rows, more: all.len() >= PER_PAGE })
}

async fn fetch(state: &Value, page: u64) -> Result<Found, String> {
    web::Request::get(request_url(state, page)).timeout(20).json().await.and_then(|reply| read(&reply))
}

async fn search(state: &mut Value) {
    let found = fetch(state, 1).await;
    kit::keep(state, found);
}

// ---------------------------------------------------------------- One library

fn name(library: &Value) -> &str {
    ui::text(&library["github"], "name")
}

/// The npm name; the directory leaves it out when it equals the library's name.
fn package(library: &Value) -> &str {
    Some(ui::text(library, "npmPkg")).filter(|n| !n.is_empty()).unwrap_or_else(|| name(library))
}

/// True for `true` and for a text such as "new-arch-only".
fn set(value: &Value) -> bool {
    value == &json!(true) || value.as_str().is_some_and(|text| !text.is_empty())
}

fn compatibility(library: &Value) -> Vec<(&'static str, &'static str)> {
    let mut found = vec![];
    if set(&library["dev"]) {
        found.push(("Development Tool", "purple"));
    }
    if set(&library["template"]) {
        found.push(("Template", "magenta"));
    }
    if found.is_empty() {
        let new = set(&library["newArchitecture"]) || set(&library["github"]["newArchitecture"]);
        found.push(if new { ("New Architecture", "blue") } else { ("Old Architecture", "yellow") });
    }
    if set(&library["expoGo"]) {
        found.push(("Expo Go", "primaryText"));
    }
    found
}

fn platforms(library: &Value) -> Vec<(&'static str, &'static str)> {
    [
        ("android", "Android", "green"),
        ("ios", "iOS", "primaryText"),
        ("web", "Web", "magenta"),
        ("windows", "Windows", "blue"),
        ("macos", "macOS", "primaryText"),
        ("tvos", "tvOS", "primaryText"),
        ("visionos", "visionOS", "primaryText"),
        ("fireos", "Fire OS", "orange"),
        ("vegaos", "Vega OS", "orange"),
        ("horizon", "Horizon OS", "purple"),
    ]
    .into_iter()
    .filter(|(key, ..)| set(&library[*key]))
    .map(|(_, title, colour)| (title, colour))
    .collect()
}

/// npm counts 1000 bytes to a kilobyte.
fn size(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.2} kB", bytes as f64 / 1e3),
        _ => format!("{:.2} MB", bytes as f64 / 1e6),
    }
}

fn facts(kind: &str, library: &Value, author: Option<&str>) -> Vec<Value> {
    let github = &library["github"];
    let (repository, npm) = (ui::text(&github["urls"], "repo"), format!("https://www.npmjs.com/package/{}", kit::path(package(library))));
    let mut rows = vec![kit::tags(kind, "Compatibility", &compatibility(library))];
    let on = platforms(library);
    if !on.is_empty() {
        rows.push(kit::tags(kind, "Platforms", &on));
    }
    let module = match ui::text(github, "moduleType") {
        "expo" => Some(("Expo Module", "purple")),
        "turbo" => Some(("Turbo Module", "orange")),
        "nitro" => Some(("Nitro Module", "red")),
        _ => None,
    };
    if let Some(module) = module {
        rows.push(kit::tags(kind, "Module type", &[module]));
    }
    if let Some(popularity) = library["popularity"].as_f64() {
        let score = (popularity * 100.0).round();
        let (said, colour) = if popularity > 0.1 { (format!("Hot ({score})"), "orange") } else { (score.to_string(), "secondaryText") };
        rows.push(kit::tags(kind, "Popularity gain", &[(&said, colour)]));
    }
    if let Some(author) = author {
        rows.push(kit::label(kind, "Author", author));
    }
    if set(&library["unmaintained"]) {
        rows.push(kit::label(kind, "Maintenance", "Not actively maintained"));
    }
    rows.push(kit::separator(kind));
    let homepage = ui::text(&github["urls"], "homepage");
    if !homepage.is_empty() {
        rows.push(kit::link(kind, "Website", &kit::short(homepage, 60), homepage));
    }
    for (index, example) in kit::list(&library["examples"]).iter().filter_map(Value::as_str).take(5).enumerate() {
        rows.push(kit::link(kind, &format!("Example {}", index + 1), &kit::short(example, 60), example));
    }
    for (title, has) in [
        ("Native code", set(&github["hasNativeCode"])),
        ("TypeScript types", set(&github["hasTypes"])),
        ("Config plugin", set(&library["configPlugin"]) || set(&github["configPlugin"])),
    ] {
        if has {
            rows.push(kit::label(kind, title, "Yes"));
        }
    }
    let licence = kit::line(&github["license"], "name", 100);
    if !licence.is_empty() {
        rows.push(kit::label(kind, "License", if licence == "Other" { "Unrecognized license" } else { &licence }));
    }
    rows.push(kit::separator(kind));
    let score = format!("{} / 100", library["score"].as_f64().unwrap_or_default().round());
    rows.push(kit::link(kind, "Directory score", &score, "https://reactnative.directory/scoring"));
    let stats = &github["stats"];
    if let Some(day) = kit::day(ui::text(stats, "updatedAt")) {
        rows.push(kit::label(kind, "Updated", &kit::ago(day, kit::today())));
    }
    let number = |value: &Value| value.as_u64().map(kit::thousands);
    if let Some(bytes) = library["npm"]["size"].as_u64().filter(|n| *n > 0) {
        rows.push(kit::link(kind, "Package size", &size(bytes), &format!("{npm}?activeTab=code")));
    }
    for (title, count, target) in [
        ("Monthly downloads", number(&library["npm"]["downloads"]), npm.clone()),
        ("Dependencies", number(&stats["dependencies"]), format!("{npm}?activeTab=dependencies")),
        ("Stars", number(&stats["stars"]), format!("{repository}/stargazers")),
        ("Forks", number(&stats["forks"]), format!("{repository}/forks")),
        ("Watchers", number(&stats["subscribers"]), format!("{repository}/watchers")),
        ("Issues", number(&stats["issues"]), format!("{repository}/issues")),
    ] {
        if let Some(count) = count {
            rows.push(kit::link(kind, title, &count, &target));
        }
    }
    let topics: Vec<(&str, &str)> =
        kit::list(&github["topics"]).iter().filter_map(Value::as_str).take(20).map(|t| (t, "blue")).collect();
    if !topics.is_empty() {
        rows.push(kit::separator(kind));
        rows.push(kit::tags(kind, "Topics", &topics));
    }
    rows
}

fn describe(library: &Value) -> String {
    let mut out = format!(
        "# {}\n\n{}\n",
        ui::escape_markdown(&ui::clean_line(name(library), 200)),
        ui::escape_markdown(&kit::line(&library["github"], "description", 2000))
    );
    for image in kit::list(&library["images"]).iter().filter_map(Value::as_str).filter_map(kit::image).take(6) {
        out.push_str(&format!("\n{image}\n"));
    }
    out
}

fn actions(view: &mut ui::View, library: &Value) -> Vec<String> {
    let (name, npm, source) = (name(library), kit::path(package(library)), ui::text(library, "githubUrl"));
    let homepage = web::safe_link(ui::text(&library["github"]["urls"], "homepage"));
    let mut ids = vec![];
    kit::open(view, &mut ids, "Open Documentation", homepage.as_deref().unwrap_or(source));
    for (tool, command) in [
        ("expo", "npx expo install"),
        ("npm", "npm install"),
        ("yarn", "yarn add"),
        ("pnpm", "pnpm add"),
        ("bun", "bun add"),
    ] {
        ids.push(view.action(&format!("Copy Install Command for {tool}"), "copy", format!("{command} {}", package(library))));
    }
    kit::open(view, &mut ids, "View on GitHub", source);
    kit::open(view, &mut ids, "View on npm", &format!("https://www.npmjs.com/package/{npm}"));
    ids.push(view.action("Copy Library Name", "copy", name));
    kit::open(view, &mut ids, "Analyze on Bundlephobia", &format!("https://bundlephobia.com/package/{npm}"));
    kit::open(view, &mut ids, "Analyze on pkg-size.dev", &format!("https://pkg-size.dev/{npm}"));
    kit::open(view, &mut ids, "Check on Snyk", &format!("https://security.snyk.io/package/npm/{}", sdk::encode_component(package(library))));
    ids
}

// ---------------------------------------------------------------- Screens

fn picker(view: &mut ui::View, chosen: &str) -> Value {
    let id = view.callback("choice", Value::Null);
    let sections = CHOICES
        .iter()
        .map(|(title, items)| {
            let items = items
                .iter()
                .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
                .collect();
            ui::node("List.Dropdown.Section", json!({"title": title}), items)
        })
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": "Sort or filter", "value": chosen, "actionId": id}), sections)
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let beside = state["beside"] != false;
    let kind = "List.Item.Detail";
    let rows: Vec<Value> = kit::list(&state["rows"])
        .iter()
        .enumerate()
        .map(|(index, library)| {
            let github = &library["github"];
            let mut ids = actions(&mut view, library);
            ids.insert(1.min(ids.len()), view.action(if beside { "Hide Details" } else { "Show Details" }, "beside", !beside));
            ids.push(view.action("Show Details with Author", "details", index));
            let unmaintained = if set(&library["unmaintained"]) { "unmaintained" } else { "" };
            let id = format!("{}#{}", ui::text(library, "githubUrl"), name(library));
            if beside {
                let mut row = kit::row(&id, "raycast-Box", name(library), "", &[unmaintained], ids);
                let metadata = ui::node("List.Item.Detail.Metadata", json!({}), facts(kind, library, None));
                row["children"] = json!([ui::node(kind, json!({"markdown": describe(library)}), vec![metadata])]);
                return row;
            }
            let count = |value: &Value| value.as_u64().map(kit::compact).unwrap_or_default();
            let stars = format!("\u{2605} {}", count(&github["stats"]["stars"]));
            let downloads = library["npm"]["downloads"].as_u64().map(|n| format!("{}/month", kit::compact(n))).unwrap_or_default();
            let on: Vec<&str> = platforms(library).iter().map(|(title, _)| *title).filter(|t| matches!(*t, "Android" | "iOS" | "Web")).collect();
            let notes = [unmaintained, &stars, &downloads, &on.join(", ")];
            kit::row(&id, "raycast-Box", name(library), &kit::line(github, "description", 300), &notes, ids)
        })
        .collect();
    let props = json!({
        "isShowingDetail": beside && !rows.is_empty(),
        "searchBarAccessory": picker(&mut view, ui::text(state, "choice")),
    });
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, props)
}

/// The author is only known to npm, one request per library, so it has a screen of its own.
async fn details(state: &mut Value) -> Value {
    state["screen"] = json!("details");
    let library = state["library"].clone();
    let url = format!("https://registry.npmjs.org/{}/latest", kit::path(package(&library)));
    let author = web::Request::get(url).json().await.map(|page| {
        let author = page["author"]["name"].as_str().or_else(|| page["author"].as_str()).unwrap_or("Not stated");
        ui::clean_line(author, 200)
    });
    let author = author.unwrap_or_else(|reason| format!("Not available. {reason}"));
    let mut view = ui::View::default();
    let ids = actions(&mut view, &library);
    kit::detail(view, state, name(&library), &describe(&library), facts("Detail", &library, Some(&author)), ids)
}

async fn remember(ctx: &ExtensionContext, key: &'static str, value: Value) {
    // Losing a remembered choice only means picking it again.
    let _ = sdk::update_store(ctx, "choices", move |store| {
        store[key] = value;
        Ok(())
    })
    .await;
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::above(op, state) && op != kit::ACT {
        return Ok(sdk::unchanged());
    }
    state["direction"] = json!(ui::text(&payload["preferences"], "libraries_sort_order"));
    if op == kit::RUN {
        let store = sdk::read_store(ctx, "choices").await.unwrap_or_default();
        state["choice"] = json!(store["choice"].as_str().filter(|c| known(c)).unwrap_or("relevance"));
        state["beside"] = json!(store["beside"] != false);
    }
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(state, next).await?;
            // Several libraries can share a repository, so the whole entry is compared.
            state["page"] = json!(next);
            let rows = state["rows"].as_array_mut().ok_or("Search again")?;
            for library in found.rows {
                if !rows.contains(&library) {
                    rows.push(library);
                }
            }
            // Each row carries its facts; more of them would exceed the size of a view.
            state["more"] = json!(found.more && kit::list(&state["rows"]).len() < 200);
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match (verb.as_str(), ui::text(state, "screen")) {
                ("details", _) => {
                    let index = data.as_u64().and_then(|i| usize::try_from(i).ok()).unwrap_or(usize::MAX);
                    state["library"] = kit::list(&state["rows"]).get(index).cloned().ok_or("This library is no longer in the list")?;
                    return Ok(details(state).await);
                }
                ("refresh", "details") => return Ok(details(state).await),
                ("choice", _) => {
                    let choice = ui::text(&payload["formValues"], "value");
                    if known(choice) {
                        state["choice"] = json!(choice);
                        remember(ctx, "choice", json!(choice)).await;
                        search(state).await;
                    }
                }
                ("beside", _) => {
                    state["beside"] = data.clone();
                    remember(ctx, "beside", data).await;
                }
                ("refresh", _) => search(state).await,
                _ => state["screen"] = json!("list"),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_order_and_a_filter_ask_differently() {
        let mut state = json!({"query": "a&b", "choice": "stars", "direction": "ascending"});
        assert_eq!(request_url(&state, 1), format!("{API}?search=a%26b&order=stars&direction=ascending&offset=0&limit=25"));
        (state["choice"], state["query"], state["direction"]) = (json!("skipTools"), json!(""), json!("odd"));
        assert_eq!(request_url(&state, 3), format!("{API}?order=relevance&direction=descending&offset=50&limit=25&skipTools=true"));
        state["choice"] = json!("api_key");
        assert!(!request_url(&state, 1).contains("api_key"));
    }

    #[test]
    fn tags_follow_the_library() {
        let names = |found: Vec<(&'static str, &'static str)>| found.into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(names(compatibility(&json!({"newArchitecture": "new-arch-only", "expoGo": true}))), ["New Architecture", "Expo Go"]);
        assert_eq!(names(compatibility(&json!({"dev": true}))), ["Development Tool"]);
        assert_eq!(names(compatibility(&json!({}))), ["Old Architecture"]);
        assert_eq!(names(platforms(&json!({"ios": true, "web": false, "vegaos": "yes"}))), ["iOS", "Vega OS"]);
    }

    #[test]
    fn facts_survive_missing_fields() {
        let text = json!(facts("Detail", &json!({}), None)).to_string();
        assert!(text.contains("0 / 100") && !text.contains("Stars"), "{text}");
        let full = json!({"github": {"name": "x", "urls": {"repo": "https://github.com/x/x"}, "stats": {"stars": 1234}}, "npmPkg": "@x/x", "npm": {"size": 3645768}});
        let text = json!(facts("Detail", &full, Some("Ann"))).to_string();
        for part in ["1,234", "https://github.com/x/x/stargazers", "3.65 MB", "package/@x/x?activeTab=code", "Ann"] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }
}
