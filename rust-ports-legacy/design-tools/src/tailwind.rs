use crate::*;
use flate2::read::GzDecoder;
use regex::Regex;
use serde::Deserialize;
use std::sync::LazyLock;

static DOCS: LazyLock<Value> =
    LazyLock::new(|| bundled(include_str!("../data/tailwind-docs.json")));
static COMPONENTS: LazyLock<Value> =
    LazyLock::new(|| bundled(include_str!("../data/tailwind-components.json")));
static COLORS: LazyLock<Value> =
    LazyLock::new(|| bundled(include_str!("../data/tailwind-colors.json")));
#[derive(Deserialize)]
struct ClassEntry {
    selector: String,
    classes: String,
}

static CLASSES: LazyLock<Vec<ClassEntry>> = LazyLock::new(|| {
    let data = include_bytes!("../data/tailwind-classes.json.gz");
    serde_json::from_reader(GzDecoder::new(&data[..])).expect("valid bundled Tailwind classes")
});
static SPACING_UNITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+\.?\d*)r?em").unwrap());

const VERSIONS: [(&str, &str); 5] = [
    ("v4", "Latest - V4"),
    ("v3", "V3"),
    ("v2", "V2"),
    ("v1", "V1"),
    ("v0", "V0"),
];

fn bundled(data: &str) -> Value {
    serde_json::from_str(data).expect("valid bundled Tailwind data")
}

pub async fn handle(call: Call<'_>) -> CoreResult {
    match call.op() {
        "copy" | "open" => {
            return effect(
                call.ctx,
                call.op(),
                call.value().as_str().unwrap_or_default(),
            )
            .await
        }
        "version" => {
            let version = text(call.values(), "value").to_owned();
            if !VERSIONS.iter().any(|(id, _)| *id == version) {
                return Err("Unknown Tailwind version".into());
            }
            call.state["version"] = json!(version);
            sdk::update_store(call.ctx, "tailwind", move |store| {
                store["version"] = json!(version);
                Ok(())
            })
            .await?;
        }
        _ if call.operation == RUN && call.command == "search-documentation" => {
            let store = sdk::read_store(call.ctx, "tailwind").await?;
            call.state["version"] = store["version"].clone();
        }
        _ => {}
    }
    let (title, filter, kind, rows) = match call.command {
        "search-documentation" => (
            "Search Documentation",
            "Search Tailwind CSS Documentation…",
            "List",
            docs as Renderer,
        ),
        "search-classes" => (
            "Search Classes",
            "Search all classes…",
            "List",
            classes as Renderer,
        ),
        "search-colors" => (
            "Search Colors",
            "Search colors by name and shade…",
            "Grid",
            colors as Renderer,
        ),
        "search-components" => (
            "Search Components",
            "Search by category, section or page…",
            "List",
            components as Renderer,
        ),
        _ => return Err("Unknown Tailwind command".into()),
    };
    let mut view = View::default();
    let query = text(call.state, "query");
    let mut props = search_props(query, filter);
    if call.command == "search-documentation" {
        let selected = selected_version(call.state);
        let action = view.callback("version", Value::Null);
        props["searchBarAccessory"] = node(
            "List.Dropdown",
            json!({"actionId":action,"value":selected}),
            VERSIONS
                .iter()
                .map(|(id, title)| option("List.Dropdown.Item", id, title))
                .collect(),
        );
    } else if kind == "Grid" {
        props["columns"] = json!(8);
    }
    let mut children = rows(&mut view, call.state, query);
    if children.is_empty() {
        children.push(node(
            &format!("{kind}.EmptyView"),
            json!({"title":"No results"}),
            vec![],
        ));
    }
    Ok(view.finish(call.state, title, node(kind, props, children)))
}

type Renderer = fn(&mut View, &Value, &str) -> Vec<Value>;

fn selected_version(state: &Value) -> &str {
    let selected = text(state, "version");
    VERSIONS
        .iter()
        .find(|(id, _)| *id == selected)
        .map_or("v4", |(id, _)| *id)
}

fn docs(view: &mut View, state: &Value, query: &str) -> Vec<Value> {
    DOCS[selected_version(state)]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(section, entries)| {
            let rows = entries
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| matches(query, &format!("{} {section}", text(entry, "title"))))
                .map(|entry| link(view, entry))
                .collect::<Vec<_>>();
            (!rows.is_empty()).then(|| node("List.Section", json!({"title":section}), rows))
        })
        .collect()
}

fn components(view: &mut View, _: &Value, query: &str) -> Vec<Value> {
    let mut sections = Map::new();
    for entry in COMPONENTS.as_array().into_iter().flatten() {
        let category = text(entry, "category");
        let section = text(entry, "section");
        if !matches(
            query,
            &format!("{} {section} {category}", text(entry, "title")),
        ) {
            continue;
        }
        let group = sections
            .entry(format!("{category}/{section}"))
            .or_insert_with(|| {
                node(
                    "List.Section",
                    json!({"title":section,"subtitle":category}),
                    vec![],
                )
            });
        group["children"]
            .as_array_mut()
            .unwrap()
            .push(link(view, entry));
    }
    sections.into_iter().map(|(_, group)| group).collect()
}

fn link(view: &mut View, entry: &Value) -> Value {
    let url = text(entry, "url");
    let actions = vec![
        view.action("Open in Browser", "open", url),
        view.action("Copy URL", "copy", url),
    ];
    item("List.Item", url, text(entry, "title"), "", actions)
}

fn classes(view: &mut View, state: &Value, query: &str) -> Vec<Value> {
    let prefs = &state["prefs"];
    CLASSES
        .iter()
        .filter(|v| v.selector.contains(query) || v.classes.contains(query))
        .take(100)
        .map(|v| {
            let selector = v.selector.as_str();
            let css = v.classes.as_str();
            let css = if prefs["measuringUnit"] == "px" {
                SPACING_UNITS
                    .replace_all(css, |c: &regex::Captures<'_>| {
                        format!(
                            "{}px",
                            (c[1].parse::<f64>().unwrap_or_default() * 16.0).floor()
                        )
                    })
                    .into_owned()
            } else {
                css.to_owned()
            };
            let actions = copy_actions(
                view,
                pref(prefs, "defaultAction", "selector"),
                vec![
                    ("selector", "Copy Selector", selector.to_owned()),
                    ("css", "Copy CSS", css.clone()),
                    ("class", "Copy Class Name", selector.replacen('.', "", 1)),
                ],
            );
            item("List.Item", selector, selector, &css, actions)
        })
        .collect()
}

fn colors(view: &mut View, state: &Value, query: &str) -> Vec<Value> {
    let default = pref(&state["prefs"], "defaultAction", "color-name");
    COLORS
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(family, shades)| {
            let rows = shades
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(shade, value)| {
                    let name = format!("{family}-{shade}");
                    let hex = text(value, "hex");
                    if !matches(
                        query,
                        &format!("{family} {shade} {name} {family}{shade} {hex}"),
                    ) {
                        return None;
                    }
                    let mut values = vec![("color-name", "Copy Color Name", name.clone())];
                    for (id, title, prefix) in [
                        ("bg-class", "Copy Background Class", "bg"),
                        ("text-class", "Copy Text Class", "text"),
                        ("border-class", "Copy Border Class", "border"),
                        ("shadow-class", "Copy Shadow Class", "shadow"),
                        ("ring-class", "Copy Ring Class", "ring"),
                        ("outline-class", "Copy Outline Class", "outline"),
                    ] {
                        values.push((id, title, format!("{prefix}-{name}")));
                    }
                    for (id, title, key) in [
                        ("value-hex", "Copy Hex Value", "hex"),
                        ("value-rgb", "Copy RGB Value", "rgb"),
                        ("value-hsl", "Copy HSL Value", "hsl"),
                        ("value-oklch", "Copy OKLCH Value", "oklch"),
                    ] {
                        values.push((id, title, text(value, key).to_owned()));
                    }
                    let mut row = item(
                        "Grid.Item",
                        &name,
                        shade,
                        hex,
                        copy_actions(view, default, values),
                    );
                    row["props"]["content"] = json!({"color":hex});
                    Some(row)
                })
                .collect::<Vec<_>>();
            let mut title = family.clone();
            title[..1].make_ascii_uppercase();
            (!rows.is_empty()).then(|| node("Grid.Section", json!({"title":title}), rows))
        })
        .collect()
}

fn copy_actions(
    view: &mut View,
    default: &str,
    mut entries: Vec<(&str, &str, String)>,
) -> Vec<String> {
    if let Some(index) = entries.iter().position(|(id, _, _)| *id == default) {
        let primary = entries.remove(index);
        entries.insert(0, primary);
    }
    entries
        .into_iter()
        .map(|(_, title, content)| view.action(title, "copy", content))
        .collect()
}
