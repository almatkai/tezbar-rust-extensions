//! Shopping lists of Bring!
//!
//! Bring! names an article by a fixed key (its Swiss German name) and translates it for
//! display; own articles are simply their text.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN, SEARCH};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::{Body, Request};
use tokio::sync::Mutex;

const NAME: &str = "Bring!";
const API: &str = "https://api.getbring.com/rest/v2";
const WEB: &str = "https://web.getbring.com";
/// The public key of the Bring! website, the same for everybody.
const SITE_KEY: &str = "cof4Nc6D8saplXjE3h3HXqHH8m7VU2i1Gs0g85Sp";
const OWN: &str = "Eigene Artikel";
const STORE: &str = "bring";
const MOST: usize = 120;

#[derive(Clone)]
struct Session {
    email: String,
    password: String,
    user: String,
    token: String,
    list: String,
}

#[derive(Default)]
struct Catalog {
    locale: String,
    /// Section key, section name and its article keys.
    sections: Vec<(String, String, Vec<String>)>,
    names: HashMap<String, String>,
}

/// Kept in memory only, so the password is sent once per start and never written down.
static SESSION: Mutex<Option<Session>> = Mutex::const_new(None);
static CATALOG: Mutex<Option<Arc<Catalog>>> = Mutex::const_new(None);

fn login(payload: &Value) -> Result<(String, String), String> {
    let (email, password) = (shared::pref(payload, "email"), ui::text(&payload["preferences"], "password").to_owned());
    if email.is_empty() || password.is_empty() {
        return Err("Add the email address and password of your Bring! account in the extension settings.".into());
    }
    Ok((email, password))
}

fn request(method: Method, path: &str) -> Request {
    Request::new(method, format!("{API}{path}")).header("x-bring-api-key", SITE_KEY).header("x-bring-client", "webApp")
}

async fn session(payload: &Value, renew: bool) -> Result<Session, Failure> {
    let (email, password) = login(payload)?;
    let mut current = SESSION.lock().await;
    if let Some(session) = current.as_ref().filter(|s| !renew && s.email == email && s.password == password) {
        return Ok(session.clone());
    }
    let form = vec![("email".to_owned(), email.clone()), ("password".to_owned(), password.clone())];
    let answer = shared::json(request(Method::POST, "/bringauth").body(Body::Form(form)), NAME, &[&password, &email]).await;
    let answer = answer.map_err(|mut failure| {
        failure.unsure = false;
        if matches!(failure.status, 400 | 401 | 403 | 404) {
            failure.text = "Bring! did not accept this email address and password. Check them in the extension settings.".into();
        }
        failure
    })?;
    let field = |key: &str| ui::text(&answer, key).to_owned();
    let session = Session { user: field("uuid"), token: field("access_token"), list: field("bringListUUID"), email, password };
    if session.token.is_empty() || !shared::plain_id(&session.user) {
        return Err("Bring! sent an answer that could not be read. Try again later.".into());
    }
    *current = Some(session.clone());
    Ok(session)
}

/// A request in the user's name. An expired sign-in is renewed once.
async fn api(payload: &Value, method: Method, path: &str, form: Option<Vec<(String, String)>>) -> Result<Value, Failure> {
    for renew in [false, true] {
        let session = session(payload, renew).await?;
        let path = path.replace("{user}", &session.user);
        let body = form.clone().map_or(Body::Empty, Body::Form);
        let request = request(method.clone(), &path).header("x-bring-user-uuid", session.user.as_str()).bearer(&session.token).body(body);
        match shared::call(request, NAME, &[&session.token, &session.password]).await {
            // A change is answered without a body.
            Ok(_) if form.is_some() => return Ok(Value::Null),
            Ok(reply) => return reply.json().map_err(|_| "Bring! sent an answer that could not be read. Try again later.".into()),
            Err(failure) if failure.status == 401 && !renew => {}
            Err(failure) => return Err(failure),
        }
    }
    Err("Bring! ended the sign-in. Try again.".into())
}

fn read_catalog(locale: &str, catalog: &Value, articles: &Value) -> Catalog {
    let mut out = Catalog { locale: locale.to_owned(), ..Default::default() };
    for (key, name) in articles.as_object().into_iter().flatten() {
        if let Some(name) = name.as_str() {
            out.names.insert(key.clone(), name.to_owned());
        }
    }
    for section in shared::rows(&catalog["catalog"], "sections") {
        let mut keys = vec![];
        for item in shared::rows(section, "items") {
            let key = ui::text(item, "itemId");
            if !key.is_empty() {
                out.names.insert(key.to_owned(), ui::text(item, "name").to_owned());
                keys.push(key.to_owned());
            }
        }
        out.sections.push((ui::text(section, "sectionId").to_owned(), ui::text(section, "name").to_owned(), keys));
    }
    out
}

async fn catalog(locale: &str) -> Result<Arc<Catalog>, Failure> {
    let mut current = CATALOG.lock().await;
    if let Some(known) = current.as_ref().filter(|c| c.locale == locale) {
        return Ok(known.clone());
    }
    let get = |kind: &str| shared::json(Request::get(format!("{WEB}/locale/{kind}.{locale}.json")), NAME, &[]);
    let (first, second) = tokio::join!(get("catalog"), get("articles"));
    let fresh = Arc::new(read_catalog(locale, &first?, &second?));
    *current = Some(fresh.clone());
    Ok(fresh)
}

impl Catalog {
    fn name<'a>(&'a self, key: &'a str) -> &'a str {
        self.names.get(key).map(String::as_str).filter(|n| !n.is_empty()).unwrap_or(key)
    }

    fn section_of(&self, key: &str) -> &str {
        self.sections.iter().find(|(_, _, keys)| keys.iter().any(|k| k == key)).map_or(OWN, |(id, ..)| id)
    }
}

/// Bring! names its pictures after the article key.
fn picture(key: &str) -> String {
    let mut name = String::new();
    for c in key.to_lowercase().chars() {
        match c {
            ' ' | '-' => name.push('_'),
            'ä' => name.push_str("ae"),
            'ö' => name.push_str("oe"),
            'ü' => name.push_str("ue"),
            'é' | 'è' | 'ê' => name.push('e'),
            'à' | 'â' => name.push('a'),
            '!' => {}
            c => name.push(c),
        }
    }
    format!("{WEB}/assets/images/items/{}.png", sdk::encode_component(&name))
}

// ---------------------------------------------------------------- data

/// Loads the lists once, then the chosen list.
async fn load(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), Failure> {
    if !state["lists"].is_array() {
        let answer = api(payload, Method::GET, "/bringusers/{user}/lists", None).await?;
        let settings = api(payload, Method::GET, "/bringusersettings/{user}", None).await?;
        let lists: Vec<Value> = shared::rows(&answer, "lists")
            .iter()
            .filter(|l| shared::plain_id(ui::text(l, "listUuid")))
            .map(|l| {
                let own = shared::rows(&settings, "userlistsettings").iter().find(|s| s["listUuid"] == l["listUuid"]);
                let locale = own.and_then(|s| setting(shared::rows(s, "usersettings"), "listArticleLanguage")).filter(|v| shared::plain_id(v));
                json!({"id": l["listUuid"], "name": shared::line_or(ui::text(l, "name"), 60, "List"), "locale": locale.unwrap_or("de-CH")})
            })
            .collect();
        if lists.is_empty() {
            return Err("Your Bring! account has no lists yet. Create one in the Bring! app.".into());
        }
        state["grouped"] = json!(setting(shared::rows(&settings, "usersettings"), "purchaseStyle").is_none_or(|style| style == "grouped"));
        let remembered = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let default = session(payload, false).await?.list;
        let known = |id: &str| lists.iter().any(|l| l["id"] == id);
        let wanted = [ui::text(state, "list"), ui::text(&remembered, "list"), &default].into_iter().find(|id| known(id)).map(str::to_owned);
        state["list"] = wanted.map_or_else(|| lists[0]["id"].clone(), Value::String);
        state["lists"] = json!(lists);
    }
    if !state["items"].is_array() {
        let list = ui::text(state, "list").to_owned();
        let answer = api(payload, Method::GET, &format!("/bringlists/{list}"), None).await?;
        let details = api(payload, Method::GET, &format!("/bringlists/{list}/details"), None).await?;
        state["items"] = shared::rows(&answer, "purchase").iter().map(|i| json!({"key": i["name"], "text": i["specification"]})).collect();
        state["own"] = details
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| !ui::text(d, "itemId").is_empty())
            .map(|d| json!({"key": d["itemId"], "icon": d["userIconItemId"], "section": d["userSectionId"]}))
            .collect();
    }
    Ok(())
}

fn setting<'a>(settings: &'a [Value], key: &str) -> Option<&'a str> {
    settings.iter().find(|s| s["key"] == key).and_then(|s| s["value"].as_str())
}

/// Article keys that fit the typed words, best ones first.
fn find(catalog: &Catalog, more: &[&str], query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let mut seen = std::collections::HashSet::new();
    let mut hits: Vec<(u8, usize, &str)> = vec![];
    for key in more.iter().copied().chain(catalog.sections.iter().flat_map(|(_, _, keys)| keys.iter().map(String::as_str))) {
        let name = catalog.name(key).to_lowercase();
        let rank = if name == query {
            0
        } else if name.starts_with(&query) {
            1
        } else if name.contains(&query) {
            2
        } else {
            continue;
        };
        if seen.insert(key) {
            hits.push((rank, name.chars().count(), key));
        }
    }
    hits.sort_by_key(|(rank, length, _)| (*rank, *length));
    hits.into_iter().take(MOST).map(|(_, _, key)| key.to_owned()).collect()
}

// ---------------------------------------------------------------- view

fn grid_view(catalog: &Catalog, state: &mut Value) -> Value {
    let mut view = View::default();
    let query = ui::text(state, "query").trim().to_owned();
    let items = shared::rows(state, "items").to_vec();
    let own = shared::rows(state, "own").to_vec();
    let mut tile = |key: &str| {
        let on_list = items.iter().find(|i| i["key"] == key);
        let name = shared::line_or(catalog.name(key), 80, "Untitled");
        let icon = own.iter().find(|d| d["key"] == key).map(|d| ui::text(d, "icon")).filter(|i| !i.is_empty()).unwrap_or(key);
        let data = json!({"key": key, "name": name});
        let change = if on_list.is_some() { view.action("Remove from List", "remove", data) } else { view.action("Add to List", "add", data) };
        let ids = vec![change, view.action("Open Bring! in Browser", "open", WEB), view.action("Refresh", "refresh", Value::Null)];
        let text = shared::line_or(on_list.map_or("", |i| ui::text(i, "text")), 60, "");
        let subtitle = match (on_list.is_some(), text.is_empty()) {
            (true, true) if !query.is_empty() => "On the list".to_owned(),
            _ => text,
        };
        node("Grid.Item", json!({"id": format!("item-{key}"), "title": name, "subtitle": subtitle, "content": {"source": picture(icon)}, "actionIds": ids}), vec![])
    };
    let mut sections = vec![];
    let mut add = |title: &str, tiles: Vec<Value>| {
        if !tiles.is_empty() {
            sections.push(node("Grid.Section", json!({"title": title}), tiles));
        }
    };
    if query.is_empty() {
        let keys: Vec<&str> = items.iter().map(|i| ui::text(i, "key")).filter(|k| !k.is_empty()).take(400).collect();
        if state["grouped"] == true {
            let place = |key: &str| {
                let chosen = own.iter().find(|d| d["key"] == key).map(|d| ui::text(d, "section")).filter(|s| !s.is_empty());
                chosen.unwrap_or_else(|| catalog.section_of(key)).to_owned()
            };
            let known = |id: &str| catalog.sections.iter().any(|(section, ..)| section == id);
            for (id, title, _) in &catalog.sections {
                add(title, keys.iter().filter(|k| place(k) == *id).map(|k| tile(k)).collect());
            }
            add(catalog.name(OWN), keys.iter().filter(|k| !known(&place(k))).map(|k| tile(k)).collect());
        } else {
            add("On the List", keys.iter().map(|k| tile(k)).collect());
        }
    } else {
        let more: Vec<&str> = items.iter().chain(&own).map(|i| ui::text(i, "key")).filter(|k| !k.is_empty()).collect();
        let found = find(catalog, &more, &query);
        let exact = found.first().is_some_and(|key| catalog.name(key).to_lowercase() == query.to_lowercase());
        add("Articles", found.iter().map(|key| tile(key)).collect());
        if !exact {
            add("Own Article", vec![tile(&shared::clip(&query, 100))]);
        }
    }
    if sections.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        sections.push(ui::empty("Grid.EmptyView", "The list is empty", "Type what you need and press Enter to add it.", &[refresh]));
    }
    let lists = state["lists"].clone();
    let options = lists.as_array().into_iter().flatten().map(|l| (ui::text(l, "id"), ui::text(l, "name")));
    let choice = view.dropdown("List", ui::text(state, "list"), "list", options);
    let props = json!({"columns": 6, "searchBarPlaceholder": "What do you need?", "__hasServerSearch": true, "filtering": false, "searchBarAccessory": choice});
    view.finish(state, NAME, node("Grid", props, sections))
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    if let Err(text) = login(payload) {
        return shared::setup(state, NAME, &text, "");
    }
    if let Err(failure) = load(ctx, payload, state).await {
        return shared::failed(state, NAME, &failure.text, false);
    }
    let list = shared::rows(state, "lists").iter().find(|l| l["id"] == state["list"]);
    let locale = list.map_or("de-CH", |l| ui::text(l, "locale")).to_owned();
    match catalog(&locale).await {
        Ok(catalog) => grid_view(&catalog, state),
        Err(failure) => shared::failed(state, NAME, &failure.text, false),
    }
}

async fn change(payload: &Value, add: bool, data: &Value, state: &mut Value) -> Result<String, String> {
    let (key, list) = (ui::text(data, "key"), ui::text(state, "list").to_owned());
    let mut form = vec![("uuid".to_owned(), list.clone())];
    if add {
        form.extend([("purchase".to_owned(), key.to_owned()), ("specification".to_owned(), String::new())]);
    } else {
        form.push(("remove".to_owned(), key.to_owned()));
    }
    api(payload, Method::PUT, &format!("/bringlists/{list}"), Some(form)).await?;
    let mut items = shared::rows(state, "items").to_vec();
    items.retain(|i| i["key"] != key);
    if add {
        items.push(json!({"key": key, "text": ""}));
    }
    state["items"] = json!(items);
    Ok(format!("{} {}", if add { "Added" } else { "Removed" }, ui::text(data, "name")))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut said = None;
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({}),
        SEARCH => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200)),
        ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "add" | "remove" => said = Some(change(payload, verb == "add", &data, state).await?),
                    "list" => {
                        let id = payload["formValues"]["value"].clone();
                        state["list"] = id.clone();
                        state["items"] = Value::Null;
                        // Only a convenience for the next start.
                        let _ = sdk::update_store(ctx, STORE, move |store| {
                            store["list"] = id;
                            Ok(())
                        })
                        .await;
                    }
                    "refresh" => {
                        state["lists"] = Value::Null;
                        state["items"] = Value::Null;
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let view = render(ctx, payload, state).await;
    Ok(match said {
        Some(text) => shared::with_toast(view, &text),
        None => view,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Catalog {
        let catalog = json!({"catalog": {"sections": [
            {"sectionId": "Früchte", "name": "Fruit", "items": [{"itemId": "Äpfel", "name": "Apples"}, {"itemId": "Ananas", "name": "Pineapple"}]},
            {"sectionId": "Brot", "name": "Bread", "items": [{"itemId": "Brot", "name": "Bread"}, {"name": 3}]},
        ]}});
        read_catalog("en-US", &catalog, &json!({"Eigene Artikel": "Own items", "Milch": "Milk"}))
    }

    #[test]
    fn articles_are_found_by_their_translated_name() {
        let catalog = sample();
        assert_eq!(find(&catalog, &[], "APPLE"), ["Äpfel", "Ananas"]);
        assert_eq!(find(&catalog, &["Milch", "Хлеб 🍞"], "хлеб"), ["Хлеб 🍞"]);
        assert_eq!(find(&catalog, &["Brot"], "bread"), ["Brot"]);
        assert!(find(&catalog, &[], &"я".repeat(5000)).is_empty());
        assert_eq!((catalog.name("Milch"), catalog.name("Хлеб")), ("Milk", "Хлеб"));
        assert_eq!((catalog.section_of("Brot"), catalog.section_of("Хлеб")), ("Brot", OWN));
        assert!(read_catalog("x", &Value::Null, &json!([])).sections.is_empty());
    }

    #[test]
    fn pictures_use_plain_names() {
        assert_eq!(picture("Äpfel"), format!("{WEB}/assets/images/items/aepfel.png"));
        assert_eq!(picture("Bring! Crème-fraîche x"), format!("{WEB}/assets/images/items/bring_creme_fra%C3%AEche_x.png"));
        assert!(picture("../a?b").ends_with("items/..%2Fa%3Fb.png"));
    }
}
