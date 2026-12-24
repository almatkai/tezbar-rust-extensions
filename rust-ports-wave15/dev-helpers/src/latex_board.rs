//! LaTeX Board: a library of formulas, and your own equations with tags. Pictures of the
//! formulas are drawn by the public CodeCogs service.
mod templates;

use crate::shared::{self, list};
use serde_json::{json, Value};
use templates::TEMPLATES;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const IMAGE: &str = "https://latex.codecogs.com/svg.image";
const STORE: &str = "equations";
const KEY: &str = "equations";
const MOST: usize = 2000;
/// Longer formulas do not fit into the address of a picture.
const LONGEST: usize = 2000;
/// Stored value, name, sign.
const TAGS: [(&str, &str, &str); 7] = [
    ("raycast-blue", "Blue", "\u{1f535}"),
    ("raycast-green", "Green", "\u{1f7e2}"),
    ("raycast-magenta", "Magenta", "\u{1f497}"),
    ("raycast-orange", "Orange", "\u{1f7e0}"),
    ("raycast-purple", "Purple", "\u{1f7e3}"),
    ("raycast-red", "Red", "\u{1f534}"),
    ("raycast-yellow", "Yellow", "\u{1f7e1}"),
];

fn picture(latex: &str, colour: &str) -> String {
    let colour = if colour.is_empty() { String::new() } else { format!("\\color{{{colour}}}") };
    format!("{IMAGE}?{}", sdk::encode_component(&format!("\\large {colour}{latex}")))
}

fn content(latex: &str) -> Value {
    json!({"value": {"source": {"light": picture(latex, "Black"), "dark": picture(latex, "White")}}, "tooltip": shared::cut(latex, 300)})
}

fn tile(id: &str, title: &str, latex: &str, keywords: Vec<&str>, action_ids: Vec<String>) -> Value {
    ui::node(
        "Grid.Item",
        json!({"id": id, "title": title, "content": content(latex), "keywords": keywords, "actionIds": action_ids}),
        vec![],
    )
}

fn grid(columns: u8, placeholder: &str, children: Vec<Value>) -> Value {
    ui::node(
        "Grid",
        json!({"columns": columns, "fit": "contain", "inset": "medium", "aspectRatio": "3/2", "searchBarPlaceholder": placeholder}),
        children,
    )
}

// ---------------------------------------------------------------- Equations

async fn equations(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "Your equations could not be read")?;
    Ok(list(&store[KEY]).to_vec())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if !store[KEY].is_array() {
            store[KEY] = json!([]);
        }
        store[KEY].as_array_mut().map_or(Ok(()), edit)
    })
    .await
    .map(drop)
}

fn position(items: &[Value], id: &Value) -> Result<usize, String> {
    items.iter().position(|item| item["id"] == *id).ok_or_else(|| "This equation no longer exists".into())
}

fn formula(raw: &str) -> Result<String, String> {
    let latex = ui::bounded(raw.trim(), LONGEST * 4);
    if latex.is_empty() {
        return Err("Type the LaTeX of the equation".into());
    }
    if latex.chars().count() > LONGEST {
        return Err(format!("The equation is longer than {LONGEST} characters"));
    }
    Ok(latex)
}

/// The equation typed into the form.
fn typed(values: &Value) -> CoreResult {
    let title = ui::clean_line(ui::text(values, "title"), 300);
    if title.is_empty() {
        return Err("Type a title".into());
    }
    let tags: Vec<&str> = list(&values["tags"]).iter().filter_map(Value::as_str).filter(|t| TAGS.iter().any(|(tag, ..)| tag == t)).collect();
    if tags.is_empty() {
        return Err("Choose at least one tag".into());
    }
    Ok(json!({"title": title, "latex": formula(ui::text(values, "latex"))?, "tags": tags}))
}

async fn save(ctx: &ExtensionContext, values: &Value, id: Option<String>) -> Result<(), String> {
    let mut equation = typed(values)?;
    change(ctx, move |items| {
        if let Some(id) = id {
            let at = position(items, &json!(id))?;
            for key in ["title", "latex", "tags"] {
                items[at][key] = equation[key].take();
            }
            return Ok(());
        }
        if items.len() >= MOST {
            return Err(format!("You can keep up to {MOST} equations"));
        }
        equation["id"] = json!(shared::new_id());
        equation["favorite"] = json!(false);
        items.push(equation);
        Ok(())
    })
    .await
}

async fn export(title: &str, latex: &str) -> CoreResult {
    let reply = web::Request::get(picture(latex, "")).timeout(20).send().await?.success()?;
    if !reply.text().contains("<svg") {
        return Err("The picture service did not answer with a picture".into());
    }
    let name = shared::save_download(shared::file_stem(title, "equation"), "svg", reply.body).await?;
    Ok(ui::toast(&format!("Saved {name} to Downloads"), "", true))
}

// ---------------------------------------------------------------- Screens

fn library(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let wanted = state["category"].as_str().unwrap_or("all").to_owned();
    let mut categories: Vec<&str> = vec![];
    for (category, ..) in TEMPLATES {
        if !categories.contains(category) {
            categories.push(category);
        }
    }
    let shown: Vec<&str> = categories.iter().copied().filter(|c| wanted == "all" || *c == wanted).collect();
    let sections = shown.into_iter().map(|category| {
        let tiles = TEMPLATES.iter().enumerate().filter(|(_, (own, ..))| *own == category).map(|(index, (_, title, latex))| {
            let actions = vec![
                view.action("Copy to Clipboard", "copy", *latex),
                view.action("Create New Equation from Template", "template", index),
                view.action("Export Image", "export", json!([title, latex])),
            ];
            tile(&format!("template-{index}"), title, latex, vec![category, latex], actions)
        });
        ui::node("Grid.Section", json!({"title": category}), tiles.collect())
    });
    let sections: Vec<Value> = sections.collect();
    let options = std::iter::once(("all", "All Categories")).chain(categories.iter().map(|c| (*c, *c)));
    let mut root = grid(6, "Search templates", sections);
    root["props"]["searchBarAccessory"] = view.dropdown("Category", &wanted, "category", options);
    state["screen"] = json!("library");
    shared::finish(view, state, "Search Templates", root)
}

fn board(state: &mut Value, items: &[Value]) -> Value {
    let mut view = ui::View::default();
    let wanted = state["tag"].as_str().unwrap_or("all").to_owned();
    let fits = |item: &&Value| match wanted.as_str() {
        "all" => true,
        "favorite" => item["favorite"] == true,
        tag => list(&item["tags"]).iter().any(|own| own == tag),
    };
    let tiles = items.iter().filter(fits).map(|item| {
        let (id, title, latex) = (&item["id"], ui::text(item, "title"), ui::text(item, "latex"));
        let favorite = item["favorite"] == true;
        let actions = vec![
            view.action("Copy to Clipboard", "copy", latex),
            view.action("Edit Equation", "edit", id.clone()),
            view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", id.clone()),
            view.action("Duplicate Equation", "duplicate", id.clone()),
            view.action("Export Image", "export", json!([title, latex])),
            view.action("Delete Equation", "delete", id.clone()),
            view.action("Delete All Equations", "delete-all", Value::Null),
        ];
        let own = TAGS.iter().filter(|(tag, ..)| list(&item["tags"]).iter().any(|t| t == tag));
        let names: Vec<&str> = own.clone().map(|(_, name, _)| *name).collect();
        let signs: Vec<&str> = own.map(|(.., sign)| *sign).chain(favorite.then_some("\u{2b50}")).collect();
        let mut keywords = names;
        keywords.push(latex);
        let mut tile = tile(ui::text(item, "id"), title, latex, keywords, actions);
        tile["props"]["subtitle"] = json!(signs.join(" "));
        tile
    });
    let mut children: Vec<Value> = tiles.collect();
    if children.is_empty() {
        let text = if items.is_empty() { "Use Create Equation or a template to add one" } else { "No equation has this tag" };
        children.push(ui::empty("Grid.EmptyView", "No equations", text, &[]));
    }
    let tags = TAGS.iter().map(|(tag, name, _)| (*tag, *name));
    let options = [("all", "All Tags"), ("favorite", "Favorites")].into_iter().chain(tags);
    let mut root = grid(4, "Search your equations", children);
    root["props"]["searchBarAccessory"] = view.dropdown("Tag", &wanted, "tag", options);
    state["screen"] = json!("board");
    shared::finish(view, state, "Organize Equations", root)
}

/// The search field takes the formula, and the only tile shows it.
fn sketch(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let child = match formula(&query) {
        Ok(latex) => {
            let actions = vec![
                view.action("Create Equation", "describe", latex.as_str()),
                view.action("Copy to Clipboard", "copy", latex.as_str()),
                view.action("Export Image", "export", json!(["equation", latex])),
            ];
            tile("preview", &shared::cut(&latex, 80), &latex, vec![], actions)
        }
        Err(_) if query.trim().is_empty() => {
            ui::empty("Grid.EmptyView", "Type an equation", "Write LaTeX above, such as \\frac{a}{b}, to see it drawn", &[])
        }
        Err(reason) => ui::empty("Grid.EmptyView", "This cannot be drawn", &reason, &[]),
    };
    let mut root = grid(2, "LaTeX equation", vec![child]);
    root["props"]["__hasServerSearch"] = json!(true);
    root["props"]["filtering"] = json!(false);
    root["props"]["searchText"] = json!(query);
    state["screen"] = json!("sketch");
    shared::finish(view, state, "Create Equation", root)
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let draft = state["draft"].clone();
    let existing = draft["id"].is_string();
    let submit = view.submit(if existing { "Save Equation" } else { "Create Equation" }, "save", Value::Null);
    let tags = TAGS.iter().map(|(tag, name, sign)| ui::node("Form.TagPicker.Item", json!({"value": tag, "title": name, "icon": sign}), vec![]));
    let fields = vec![
        ui::node("Form.TextArea", json!({"id": "latex", "title": "LaTeX", "defaultValue": draft["latex"], "required": true}), vec![]),
        ui::node(
            "Form.TextField",
            json!({"id": "title", "title": "Title", "defaultValue": ui::text(&draft, "title"), "placeholder": "Quadratic formula", "required": true}),
            vec![],
        ),
        ui::node(
            "Form.TagPicker",
            json!({"id": "tags", "title": "Tags", "defaultValue": list(&draft["tags"]), "required": true, "placeholder": "At least one"}),
            tags.collect(),
        ),
    ];
    let back = view.callback("back", Value::Null);
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": back}), fields);
    state["screen"] = json!("form");
    shared::finish(view, state, if existing { "Edit Equation" } else { "Create Equation" }, root)
}

/// The first screen of the command that is open.
async fn home(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    Ok(match ui::text(state, "command") {
        "search-templates" => library(state),
        "organize-equations" => board(state, &equations(ctx).await?),
        _ => sketch(state),
    })
}

/// Edits, copies or removes one equation, or all of them.
async fn manage(ctx: &ExtensionContext, state: &mut Value, verb: &str, id: Value) -> CoreResult {
    let done = match verb {
        "favorite" => {
            change(ctx, move |items| {
                let at = position(items, &id)?;
                items[at]["favorite"] = json!(items[at]["favorite"] != true);
                Ok(())
            })
            .await?;
            return home(ctx, state).await;
        }
        "duplicate" => {
            change(ctx, move |items| {
                let at = position(items, &id)?;
                if items.len() >= MOST {
                    return Err(format!("You can keep up to {MOST} equations"));
                }
                let mut copy = items[at].clone();
                copy["title"] = json!(format!("{} (Copy)", ui::text(&copy, "title")));
                copy["id"] = json!(shared::new_id());
                items.insert(at + 1, copy);
                Ok(())
            })
            .await?;
            "Equation duplicated"
        }
        "delete" => {
            if !shared::confirm(ctx, "Delete this equation?", "It cannot be brought back.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |items| {
                items.retain(|item| item["id"] != id);
                Ok(())
            })
            .await?;
            "Equation deleted"
        }
        _ => {
            let count = equations(ctx).await?.len();
            if !shared::confirm(ctx, "Delete all equations?", &format!("All {count} equations are removed for good."), "Delete All").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, |items| {
                items.clear();
                Ok(())
            })
            .await?;
            "All equations deleted"
        }
    };
    Ok(shared::with_toast(home(ctx, state).await?, done, true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => {
            *state = json!({"command": command, "query": ui::text(payload, "searchText")});
            home(ctx, state).await
        }
        shared::SEARCH if state["screen"] == "sketch" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), LONGEST * 8));
            Ok(sketch(state))
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return if state["screen"] == "form" { Ok(form(state)) } else { home(ctx, state).await };
            };
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied the LaTeX").await,
                "export" => export(data[0].as_str().unwrap_or_default(), data[1].as_str().unwrap_or_default()).await,
                "category" | "tag" => {
                    state[verb.as_str()] = json!(ui::text(&payload["formValues"], "value"));
                    home(ctx, state).await
                }
                "template" => {
                    let known = data.as_u64().and_then(|index| TEMPLATES.get(index as usize));
                    let (_, title, latex) = known.ok_or("This template no longer exists")?;
                    state["draft"] = json!({"title": title, "latex": latex});
                    Ok(form(state))
                }
                "describe" => {
                    state["draft"] = json!({"latex": data});
                    Ok(form(state))
                }
                "edit" => {
                    let items = equations(ctx).await?;
                    state["draft"] = items[position(&items, &data)?].clone();
                    Ok(form(state))
                }
                "save" => {
                    let id = state["draft"]["id"].as_str().map(str::to_owned);
                    let done = if id.is_some() { "Equation saved" } else { "Equation created" };
                    save(ctx, &payload["formValues"], id).await?;
                    state["query"] = json!("");
                    Ok(shared::with_toast(home(ctx, state).await?, done, true))
                }
                "favorite" | "duplicate" | "delete" | "delete-all" => manage(ctx, state, &verb, data).await,
                _ => home(ctx, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_complete_and_balanced() {
        for (index, (category, title, latex)) in TEMPLATES.iter().enumerate() {
            assert!(!category.is_empty() && !title.is_empty(), "{latex}");
            let depth = latex.chars().fold(0, |d, c| d + i32::from(c == '{') - i32::from(c == '}'));
            assert_eq!((depth, latex.matches("\\begin").count()), (0, latex.matches("\\end").count()), "{title}");
            assert!(TEMPLATES[..index].iter().all(|(_, known, _)| known != title), "{title}");
        }
    }

    #[test]
    fn pictures_are_addressed_safely() {
        assert_eq!(picture("a&b #1", "White"), "https://latex.codecogs.com/svg.image?%5Clarge%20%5Ccolor%7BWhite%7Da%26b%20%231");
        assert!(web::safe_link(&picture("я 🙂\n%", "")).is_some());
    }

    #[test]
    fn forms_are_checked() {
        let good = json!({"title": " Привет ", "latex": " x ", "tags": ["raycast-red", "other"]});
        assert_eq!(typed(&good).unwrap(), json!({"title": "Привет", "latex": "x", "tags": ["raycast-red"]}));
        for (key, value) in [("title", json!(" ")), ("latex", json!("")), ("tags", json!(["x"])), ("latex", json!("x".repeat(LONGEST + 1)))] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(typed(&bad).is_err(), "{key}");
        }
    }
}
