//! Disney characters from the community service at disneyapi.dev, with favourites kept here.
use crate::kit::{self, address, array, aside, copy, judge, key, markdown_picture, matches, number, picture, read, refresh, set, show, text, After, App, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::{Mutex, PoisonError}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const API: &str = "https://api.disneyapi.dev/character";
const STORE: &str = "favourites";
const TITLE: &str = "Disney Characters";
/// A view can hold about 20,000 parts; the panels of the rows count too.
const MOST_PARTS: usize = 15_000;
/// The groups of the service: field and heading.
const GROUPS: [(&str, &str); 7] = [
    ("films", "Films"),
    ("shortFilms", "Short Films"),
    ("tvShows", "TV Shows"),
    ("videoGames", "Video Games"),
    ("parkAttractions", "Park Attractions"),
    ("allies", "Allies"),
    ("enemies", "Enemies"),
];
const MODES: [(&str, &str); 4] = [("characters", "All Characters"), ("films", "By Film"), ("tvShows", "By TV Show"), ("favourites", "Favourites")];

/// The ids of the favourites, for all screens that are open.
static STARRED: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn starred(id: Option<i64>) -> bool {
    let known = STARRED.lock().unwrap_or_else(PoisonError::into_inner);
    id.is_some_and(|id| known.as_ref().is_some_and(|known| known.contains(&id)))
}

fn remember(favourites: &[Value]) {
    let ids = favourites.iter().filter_map(|one| one["id"].as_i64()).collect();
    *STARRED.lock().unwrap_or_else(PoisonError::into_inner) = Some(ids);
}

/// A character in the form that is shown and saved.
fn character(raw: &Value) -> Option<Value> {
    let id = raw["_id"].as_i64()?;
    let name = show(&raw["name"]);
    if name.is_empty() {
        return None;
    }
    let link = |field: &str| web::safe_link(text(raw, field)).unwrap_or_default();
    let mut one = json!({"id": id, "name": name, "wiki": link("sourceUrl"), "picture": link("imageUrl")});
    for (field, _) in GROUPS {
        let mut seen = HashSet::new();
        let names: Vec<String> = array(&raw[field]).iter().filter_map(Value::as_str).map(|name| ui::clean_line(name, 300)).filter(|name| !name.is_empty() && seen.insert(name.clone())).take(300).collect();
        set(&mut one, field, names);
    }
    Some(one)
}

/// The characters of an answer and whether there is another page.
fn parse(answer: &Value, page: u64) -> Result<(Vec<Value>, bool), Fault> {
    let one;
    let records = match &answer["data"] {
        Value::Array(records) => records.as_slice(),
        Value::Object(_) => {
            one = [answer["data"].clone()];
            &one
        }
        Value::Null if answer.is_object() => &[],
        _ => return Err(Fault::titled("Unreadable Answer", "The Disney service sent something this extension does not know. Try again later.")),
    };
    let info = &answer["info"];
    let more = match number(&info["totalPages"]) {
        Some(total) => f64::from(u32::try_from(page).unwrap_or(u32::MAX)) < total,
        None => info["nextPage"].is_string(),
    };
    Ok((records.iter().filter_map(character).collect(), more && !records.is_empty()))
}

/// The service reads the values as regular expressions.
fn escaped(value: &str) -> String {
    let mut out = String::new();
    for letter in value.chars() {
        if ".*+?^${}()|[]\\".contains(letter) {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

/// The first page of a search, or a later one.
fn request(screen: &Value, page: u64) -> String {
    let query = escaped(text(screen, "query"));
    let (kind, title) = (text(&screen["within"], "kind"), escaped(text(&screen["within"], "title")));
    let mode = text(screen, "mode");
    let page = page.to_string();
    let mut pairs = vec![("page", page.as_str()), ("pageSize", "50")];
    if !kind.is_empty() {
        pairs.push((kind, &title));
    }
    if !query.is_empty() {
        pairs.push((if matches!(mode, "films" | "tvShows") { mode } else { "name" }, &query));
    }
    address(API, &pairs)
}

async fn fetch(screen: &Value, page: u64) -> Result<(Vec<Value>, bool), Fault> {
    let url = request(screen, page);
    parse(&judge(read(|| Request::get(&url)).await?, "The Disney service")?, page)
}

async fn favourites(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let saved = array(&sdk::read_store(ctx, STORE).await?["characters"]).to_vec();
    remember(&saved);
    Ok(saved)
}

/// A search by title needs a title first.
fn waits(screen: &Value) -> bool {
    matches!(text(screen, "mode"), "films" | "tvShows") && text(screen, "query").is_empty()
}

/// The page of the character in the wiki, or a search for the name there.
fn wiki(one: &Value) -> (String, &'static str) {
    match text(one, "wiki") {
        "" => (address("https://disney.fandom.com/wiki/Special:Search", &[("query", text(one, "name"))]), "Search Character Wiki"),
        url => (url.to_owned(), "Open Character Wiki"),
    }
}

fn names(one: &Value, field: &str) -> Vec<String> {
    array(&one[field]).iter().map(show).collect()
}

fn facts(one: &Value) -> Vec<Fact> {
    let mut facts: Vec<Fact> = GROUPS
        .iter()
        .map(|(field, title)| {
            let all = names(one, field);
            let rest = all.len().saturating_sub(40);
            let mut tags: Vec<(String, &'static str)> = all.into_iter().take(40).map(|name| (name, "secondarytext")).collect();
            if rest > 0 {
                tags.push((format!("+{rest}"), "secondarytext"));
            }
            Fact::Tags(title, tags)
        })
        .collect();
    let (url, _) = wiki(one);
    let name = text(one, "name");
    let label = if text(one, "wiki").is_empty() { format!("Search for {name}") } else { name.to_owned() };
    facts.push(Fact::Link("Disney Wiki", label, url));
    facts
}

/// A list of characters that appear in one film or show.
fn within(kind: &str, title: &str) -> Value {
    json!({"server": true, "mode": "characters", "query": "", "within": {"kind": kind, "title": title}})
}

struct Disney {
    pictures: bool,
}

impl Disney {
    fn actions(&self, one: &Value, local: bool, view: &mut View) -> Vec<String> {
        let (url, open) = wiki(one);
        let star = if starred(one["id"].as_i64()) { "Remove from Favourites" } else { "Add to Favourites" };
        let mut ids = vec![view.action(open, "open", url.clone()), view.action(star, "star", one.clone())];
        key(view, "d");
        for (field, title, back) in [("films", "Browse Films", "Films"), ("tvShows", "Browse TV Shows", "TV Shows")] {
            if !array(&one[field]).is_empty() {
                let heading = format!("{back} with {}", text(one, "name"));
                ids.push(view.action(title, "push", json!({"titles": one[field], "kind": field, "heading": heading})));
            }
        }
        ids.push(copy(view, "Copy Character Name", text(one, "name"), "Name Copied"));
        key(view, "c");
        ids.push(copy(view, "Copy Wiki Link", &url, "Link Copied"));
        if !local {
            ids.push(refresh(view));
        }
        ids
    }

    fn row(&self, one: &Value, local: bool, view: &mut View) -> Value {
        let id = one["id"].to_string();
        let icon = if self.pictures { picture(text(one, "picture"), "♙") } else { kit::glyph("♙", "secondarytext") };
        let accessories = if starred(one["id"].as_i64()) { vec![kit::tag("★", "yellow")] } else { vec![] };
        let mut row = Row { id: &id, title: text(one, "name"), icon, accessories, actions: self.actions(one, local, view), ..Row::default() }.build();
        let art = if self.pictures { markdown_picture("Character", text(one, "picture")) } else { String::new() };
        aside(&mut row, &art, facts(one));
        row
    }
}

impl App for Disney {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "mode": "characters", "query": ui::clean_line(text(payload, "searchText"), 300), "top": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["titles"].is_array() {
            return Ok(());
        }
        let saved = favourites(ctx).await?;
        let (found, more) = if text(screen, "mode") == "favourites" {
            (saved, false)
        } else if waits(screen) {
            (vec![], false)
        } else {
            kit::settle(screen).await;
            fetch(screen, 1).await?
        };
        set(screen, "found", found);
        set(screen, "page", 1);
        set(screen, "more", more);
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["more"] != true {
            return Ok(());
        }
        let page = screen["page"].as_u64().unwrap_or(1) + 1;
        let (new, more) = fetch(screen, page).await?;
        // The service repeats characters from page to page.
        let mut found = array(&screen["found"]).to_vec();
        let mut known: HashSet<i64> = found.iter().filter_map(|one| one["id"].as_i64()).collect();
        found.extend(new.into_iter().filter(|one| one["id"].as_i64().is_some_and(|id| known.insert(id))));
        set(screen, "found", found);
        set(screen, "page", page);
        set(screen, "more", more);
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        (screen["top"] == true).then(|| view.dropdown("Browse Characters", text(screen, "mode"), "mode", MODES.into_iter()))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["titles"].is_array() {
            let titles = names(screen, "titles");
            let rows = titles.iter().enumerate().map(|(index, title)| {
                let open = view.action("Show Characters", "push", within(text(screen, "kind"), title));
                Row { id: &format!("title-{index}"), title, icon: kit::glyph("🎬", "primarytext"), actions: vec![open], ..Row::default() }.build()
            });
            let rows = rows.collect();
            return Page::new(text(screen, "heading"), kit::list(rows, json!({"searchBarPlaceholder": "Search titles"})));
        }
        let (mode, query, title) = (text(screen, "mode"), text(screen, "query"), text(&screen["within"], "title"));
        let local = mode == "favourites";
        let all = array(&screen["found"]);
        let found = all.iter().filter(|one| {
            let appearances = ["films", "tvShows", "shortFilms"].map(|field| names(one, field).join("\n"));
            !local || matches(query, &[text(one, "name"), &appearances.join("\n")])
        });
        let mut parts = 0;
        let mut rows = vec![];
        for one in found {
            parts += 12 + GROUPS.iter().map(|(field, _)| array(&one[*field]).len().min(41)).sum::<usize>();
            if parts > MOST_PARTS {
                break;
            }
            rows.push(self.row(one, local, view));
        }
        let placeholder = match mode {
            _ if !title.is_empty() => format!("Search characters in {title}"),
            "films" => "Search by film title".into(),
            "tvShows" => "Search by TV show title".into(),
            "favourites" => "Search your favourites".into(),
            _ => "Search Disney characters".into(),
        };
        let mut props = kit::searched(screen, &placeholder, screen["more"] == true && parts <= MOST_PARTS);
        set(&mut props, "isShowingDetail", !rows.is_empty());
        if rows.is_empty() {
            let (heading, hint) = match mode {
                "favourites" if all.is_empty() => ("No Favourites Yet", "Add a character with the action Add to Favourites."),
                "favourites" => ("No Matching Favourites", "Try another character, film or show."),
                "films" | "tvShows" if waits(screen) => ("Type a Title", "The characters that appear in it are listed here."),
                _ => ("No Characters Found", "Try another search."),
            };
            let mut ids = vec![];
            if !local && !waits(screen) {
                ids.push(refresh(view));
            }
            if screen["top"] == true && !local {
                ids.push(view.action("Show Favourites", "favourites", Value::Null));
            }
            rows.push(ui::empty("List.EmptyView", heading, hint, &ids));
        }
        Page::new(if title.is_empty() { TITLE.to_owned() } else { format!("Characters in {title}") }, kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let mode = match verb {
            "star" => {
                let id = data["id"].as_i64();
                let name = text(&data, "name").to_owned();
                let (added, all) = kit::change(ctx, STORE, move |store| {
                    let mut all = array(&store["characters"]).to_vec();
                    let before = all.len();
                    all.retain(|one| one["id"].as_i64() != id);
                    let added = all.len() == before;
                    if added {
                        all.push(data);
                    }
                    set(store, "characters", all.clone());
                    Ok((added, all))
                })
                .await?;
                remember(&all);
                if text(screen, "mode") == "favourites" {
                    set(screen, "found", all);
                }
                return Ok(After::Said(if added { "Added to Favourites" } else { "Removed from Favourites" }.into(), name));
            }
            "favourites" => "favourites",
            _ => text(&payload["formValues"], "value"),
        };
        if MODES.iter().any(|(known, _)| *known == mode) {
            *screen = json!({"server": true, "mode": mode, "query": "", "top": true});
        }
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let pictures = payload["preferences"]["showImages"] != false;
    kit::serve(&Disney { pictures }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_carry_escaped_filters() {
        let find = |mode: &str, query: &str, within: Value| request(&json!({"mode": mode, "query": query, "within": within}), 2);
        assert_eq!(find("characters", "", Value::Null), "https://api.disneyapi.dev/character?page=2&pageSize=50");
        let odd = url::Url::parse(&find("characters", "a.b (c)&page=9", Value::Null)).unwrap();
        let sent: Vec<(String, String)> = odd.query_pairs().into_owned().collect();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2], ("name".to_owned(), r"a\.b \(c\)&page=9".to_owned()));
        assert!(find("films", "Лес", Value::Null).contains("&films=%D0%9B"));
        assert!(find("characters", "Ann", json!({"kind": "tvShows", "title": "What?"})).ends_with("&tvShows=What%5C%3F&name=Ann"));
    }

    #[test]
    fn answers_of_every_shape_are_read() {
        let raw = json!({"_id": 5, "name": " Pip\n", "films": ["A", "A", "", 7], "sourceUrl": "javascript:x", "imageUrl": "https://i.example/p.png"});
        let (many, more) = parse(&json!({"info": {"totalPages": 3}, "data": [raw, {"_id": "x", "name": "n"}, {"_id": 6}, null]}), 2).unwrap();
        assert!(many.len() == 1 && more);
        assert_eq!((&many[0]["films"], &many[0]["wiki"], &many[0]["name"]), (&json!(["A"]), &json!(""), &json!("Pip")));
        assert_eq!(parse(&json!({"info": {"totalPages": 3}, "data": raw}), 3).unwrap(), (many, false));
        assert_eq!(parse(&json!({"data": [], "info": {"nextPage": "http://x"}}), 1).unwrap(), (vec![], false));
        assert_eq!(parse(&json!({"data": null}), 1).unwrap().0.len(), 0);
        for bad in [json!([]), json!({"data": "x"}), json!("x")] {
            assert!(parse(&bad, 1).is_err(), "{bad}");
        }
    }

    #[test]
    fn without_a_link_the_wiki_is_searched() {
        assert_eq!(wiki(&json!({"name": "Pip & Co"})).0, "https://disney.fandom.com/wiki/Special:Search?query=Pip%20%26%20Co");
        assert_eq!(wiki(&json!({"name": "Pip", "wiki": "https://w.example/Pip"})), ("https://w.example/Pip".into(), "Open Character Wiki"));
    }
}
