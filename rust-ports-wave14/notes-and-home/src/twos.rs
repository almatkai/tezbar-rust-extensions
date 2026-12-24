//! Lists and things of Twos.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN, SEARCH};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web::{self, Body, Request};

const NAME: &str = "Twos";
const WEB: &str = "https://writethingsdown.com";
const API: &str = "https://writethingsdown.com/api/v1";
const KEY_PAGE: &str = "https://writethingsdown.com/settings";
const APP: &str = "NewTwos";
const BUNDLE: &str = "com.twosballer.mobile";
const MOST: usize = 100;
const TYPES: [(&str, &str); 6] =
    [("", "Default"), ("todo", "To-do"), ("note", "Note"), ("dash", "Dash"), ("number", "Number"), ("bullet", "Bullet")];

fn key(payload: &Value) -> Result<String, String> {
    shared::credential(payload, "apiKey", "Twos API key")
}

async fn api(method: Method, path: &str, body: Option<Value>, key: &str) -> Result<Value, Failure> {
    let request = Request::new(method, format!("{API}{path}")).bearer(key).body(body.map_or(Body::Empty, Body::Json));
    shared::json(request, NAME, &[key]).await
}

fn list_name(list: &Value) -> String {
    let title = shared::line_or(ui::text(list, "title"), 200, "Untitled List");
    match shared::line_or(ui::text(list, "emoji"), 8, "") {
        emoji if emoji.is_empty() => title,
        emoji => format!("{emoji} {title}"),
    }
}

/// A photo without words still needs a name.
fn thing_name(thing: &Value) -> String {
    let bare = shared::rows(thing, "photos").is_empty() && ui::text(thing, "photo_text").is_empty();
    let fallback = shared::line_or(ui::text(thing, "photo_text"), 200, if bare { "(empty)" } else { "Photo" });
    shared::line_or(&shared::strip_html(ui::text(thing, "text")), 200, &fallback)
}

/// (browser, app) links of a list, or of one thing in it.
fn links(list: &str, thing: &str) -> (String, String) {
    if list.is_empty() {
        return (format!("{WEB}/lists"), "twos://lists".into());
    }
    let list = sdk::encode_component(list);
    let focus = if thing.is_empty() { String::new() } else { format!("?focus={}", sdk::encode_component(thing)) };
    (format!("{WEB}/list/{list}{focus}"), format!("twos://list/{list}{focus}"))
}

async fn has_app(ctx: &ExtensionContext) -> bool {
    let apps = ctx.host("host.apps.list", json!({})).await.unwrap_or_default();
    let apps = apps.as_array().or_else(|| apps["apps"].as_array()).cloned().unwrap_or_default();
    apps.iter().any(|app| ui::text(app, "name").trim_end_matches(".app") == APP || app["bundleId"] == BUNDLE)
}

async fn open(ctx: &ExtensionContext, target: &Value, place: &str) -> CoreResult {
    let (page, app) = links(ui::text(target, "list"), ui::text(target, "thing"));
    if place == "app" || (place != "browser" && has_app(ctx).await) {
        return shared::open_app(ctx, &app, APP).await;
    }
    ui::open_url(ctx, &page).await
}

// ---------------------------------------------------------------- screens

async fn search_view(payload: &Value, key: &str, state: &mut Value) -> Result<Value, Failure> {
    let query = ui::text(state, "query").trim().to_owned();
    if !state["lists"].is_array() {
        let answer = api(Method::GET, "/lists", None, key).await?;
        state["lists"] = answer["lists"].as_array().map_or(json!([]), |lists| json!(lists));
    }
    if !state["found"].is_object() && !query.is_empty() {
        state["found"] = api(Method::GET, &format!("/search?query={}", sdk::encode_component(&query)), None, key).await?;
    }
    let source = if query.is_empty() { &*state } else { &state["found"] };
    let lists = shared::rows(source, "lists").iter().take(MOST).cloned().collect::<Vec<_>>();
    let things = if query.is_empty() { vec![] } else { shared::rows(source, "things").iter().take(MOST).cloned().collect() };
    let mut view = View::default();
    let place = shared::pref(payload, "openIn");
    let opens = |view: &mut View, target: Value| {
        let first = match place.as_str() {
            "app" => "Open in NewTwos",
            "browser" => "Open in Browser",
            _ => "Open in Twos",
        };
        let mut ids = vec![view.action(first, "go", json!({"target": target, "in": place}))];
        if place != "browser" {
            ids.push(view.action("Open in Browser", "go", json!({"target": target, "in": "browser"})));
        }
        if place != "app" {
            ids.push(view.action("Open in NewTwos", "go", json!({"target": target, "in": "app"})));
        }
        ids
    };
    let mut sections = vec![];
    if !lists.is_empty() {
        let mut rows = vec![];
        for list in &lists {
            let id = shared::plain(&list["id"]);
            let mut ids = opens(&mut view, json!({"list": id}));
            ids.push(view.action("Add Thing Here", "add", json!({"list": id})));
            ids.push(view.action("Copy Title", "copy", ui::text(list, "title")));
            rows.push(ui::list_item(&format!("list-{id}"), &list_name(list), "", None, ids));
        }
        sections.push(ui::section(if query.is_empty() { "Recent Lists" } else { "Lists" }, rows));
    }
    if !things.is_empty() {
        let mut rows = vec![];
        for (index, thing) in things.iter().enumerate() {
            let (id, list) = (shared::plain(&thing["id"]), shared::plain(&thing["list_id"]));
            let done = thing["completed"] == true;
            let mut ids = opens(&mut view, json!({"list": list, "thing": id}));
            if thing["type"] == "todo" {
                let title = if done { "Mark Incomplete" } else { "Mark Complete" };
                ids.push(view.action(title, "complete", json!({"id": id, "index": index, "to": !done})));
            }
            let name = thing_name(thing);
            let link = web::safe_link(ui::text(thing, "url"));
            if let Some(link) = &link {
                ids.push(view.action("Open Link", "open", link.as_str()));
            }
            ids.push(view.action("Copy Text", "copy", name.as_str()));
            ids.push(view.action("Create Thing", "add", json!({"text": query})));
            let parent = state["lists"].as_array().into_iter().flatten().chain(&lists).find(|l| shared::plain(&l["id"]) == list);
            let subtitle = parent.map(list_name).unwrap_or_default();
            // Shown when only the address matched, so the hit makes sense.
            let accessory = if done {
                "Done".to_owned()
            } else {
                link.filter(|_| !shared::matches(&query, &[&name])).map(|l| shared::clip(&l, 40)).unwrap_or_default()
            };
            rows.push(ui::list_item(&format!("thing-{index}"), &name, &subtitle, Some(&accessory), ids));
        }
        sections.push(ui::section("Things", rows));
    }
    if sections.is_empty() {
        let ids = [view.action("Create Thing", "add", json!({"text": query})), view.action("Refresh", "refresh", Value::Null)];
        let (head, text) = if query.is_empty() { ("No lists yet", "Create one with Create List.") } else { ("Nothing found", "Press Enter to write it down as a new thing.") };
        sections.push(ui::empty("List.EmptyView", head, text, &ids));
    }
    view.action("Refresh", "refresh", Value::Null);
    let props = json!({"searchBarPlaceholder": "Search lists and things", "__hasServerSearch": true, "filtering": false});
    Ok(view.finish(state, "Twos", shared::list(props, sections)))
}

async fn thing_form(key: &str, back: bool, state: &mut Value) -> Result<Value, Failure> {
    let answer = api(Method::GET, "/lists", None, key).await?;
    let lists: Vec<(String, String)> = shared::rows(&answer, "lists").iter().map(|l| (shared::plain(&l["id"]), list_name(l))).filter(|(id, _)| !id.is_empty()).collect();
    let Some((first, _)) = lists.first() else { return Err("You have no lists yet. Create one with Create List.".into()) };
    let wanted = ui::text(&state["form"], "list");
    let chosen = if lists.iter().any(|(id, _)| id == wanted) { wanted } else { first };
    let mut view = View::default();
    view.submit("Add Thing", "save-thing", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let mut root = ui::node("Form", json!({}), vec![
        shared::choice("list_id", "List", chosen, lists.iter().map(|(id, name)| (id.as_str(), name.as_str()))),
        shared::required(shared::input("TextArea", "text", "Text", ui::text(&state["form"], "text"), "What do you want to remember?")),
        shared::choice("type", "Type", "", TYPES),
        shared::input("TextField", "url", "Link", "", "https://example.com"),
    ]);
    if back {
        shared::go_back(&mut view, &mut root);
    }
    Ok(view.finish(state, "Add Thing", root))
}

fn list_form(state: &mut Value) -> Value {
    let mut view = View::default();
    view.submit("Create List", "save-list", Value::Null);
    view.action("Open Settings", "settings", Value::Null);
    let root = ui::node("Form", json!({}), vec![
        shared::required(shared::input("TextField", "title", "Title", "", "Groceries")),
        shared::input("TextField", "emoji", "Emoji", "", "🛒"),
    ]);
    view.finish(state, "Create List", root)
}

fn saved(state: &mut Value, title: &str, text: &str, target: Value) -> Value {
    let mut view = View::default();
    view.action("Open in Twos", "go", json!({"target": target, "in": Value::Null}));
    view.action("Add Another", "again", Value::Null);
    let root = shared::detail(&format!("# {title}\n\n{}", shared::preview(text)), vec![]);
    view.finish(state, title, root)
}

async fn save_thing(key: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (list, text, kind, url) = (shared::typed(payload, "list_id"), shared::typed(payload, "text"), shared::typed(payload, "type"), shared::typed(payload, "url"));
    if text.is_empty() {
        return Err("Write something first".into());
    }
    let mut body = json!({"list_id": list, "text": text});
    if TYPES.iter().any(|(known, _)| *known == kind) && !kind.is_empty() {
        body["type"] = json!(kind);
    }
    if !url.is_empty() {
        body["url"] = json!(web::safe_link(&url).ok_or("The link must start with http:// or https://")?);
    }
    let answer = api(Method::POST, "/things", Some(body), key).await?;
    let made = if answer["thing"].is_object() { &answer["thing"] } else { &answer };
    let id = shared::plain(&made["id"]);
    state["form"] = json!({"list": list});
    state["found"] = Value::Null;
    Ok(saved(state, "Thing added", &text, json!({"list": list, "thing": id})))
}

async fn save_list(key: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (title, emoji) = (shared::typed(payload, "title"), shared::typed(payload, "emoji"));
    if title.is_empty() {
        return Err("Give the list a title".into());
    }
    let mut body = json!({"title": title});
    if !emoji.is_empty() {
        body["emoji"] = json!(emoji);
    }
    let answer = api(Method::POST, "/lists", Some(body), key).await?;
    let made = if answer["list"].is_object() { &answer["list"] } else { &answer };
    Ok(saved(state, "List created", &title, json!({"list": shared::plain(&made["id"])})))
}

async fn render(command: &str, payload: &Value, state: &mut Value) -> Value {
    let key = match key(payload) {
        Ok(key) => key,
        Err(text) => {
            let text = format!("{text} In Twos, find it under Settings, Advanced, API Keys.");
            return shared::setup(state, NAME, &text, KEY_PAGE);
        }
    };
    let inside = command == "search-things" && state["form"].is_object();
    let result = match command {
        "create-list" => return list_form(state),
        "search-things" if !inside => search_view(payload, &key, state).await,
        _ => thing_form(&key, inside, state).await,
    };
    result.unwrap_or_else(|failure| match command {
        "search-things" if !inside => shared::failed_search(state, NAME, &failure.text),
        _ => shared::failed(state, NAME, &failure.text, inside),
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({}),
        SEARCH => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            state["found"] = Value::Null;
        }
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(render(command, payload, state).await) };
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "go" => {
                    let place = data["in"].as_str().map_or_else(|| shared::pref(payload, "openIn"), str::to_owned);
                    return open(ctx, &data["target"], &place).await;
                }
                "save-thing" => return save_thing(&key(payload)?, payload, state).await,
                "save-list" => return save_list(&key(payload)?, payload, state).await,
                "complete" => {
                    let path = format!("/things/{}", sdk::encode_component(ui::text(&data, "id")));
                    api(Method::PATCH, &path, Some(json!({"completed": data["to"]})), &key(payload)?).await?;
                    let index = data["index"].as_u64().unwrap_or(u64::MAX) as usize;
                    if let Some(thing) = state["found"]["things"].as_array_mut().and_then(|t| t.get_mut(index)) {
                        thing["completed"] = data["to"].clone();
                    }
                }
                "add" => state["form"] = data,
                "back" => state["form"] = Value::Null,
                "refresh" => {
                    state["lists"] = Value::Null;
                    state["found"] = Value::Null;
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(render(command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn things_always_have_a_name() {
        for (thing, name) in [
            (json!({"text": "Молоко <b>x</b>"}), "Молоко x"),
            (json!({"text": "", "photo_text": "Чек"}), "Чек"),
            (json!({"text": null, "photos": ["p"]}), "Photo"),
            (json!({}), "(empty)"),
        ] {
            assert_eq!(thing_name(&thing), name);
        }
        assert_eq!(list_name(&json!({"title": "Дом", "emoji": "🏠"})), "🏠 Дом");
        assert_eq!(list_name(&json!({})), "Untitled List");
    }

    #[test]
    fn ids_cannot_leave_their_place_in_a_link() {
        assert_eq!(links("a b", "t/1"), (format!("{WEB}/list/a%20b?focus=t%2F1"), "twos://list/a%20b?focus=t%2F1".into()));
        assert_eq!(links("", "x").0, format!("{WEB}/lists"));
    }
}
