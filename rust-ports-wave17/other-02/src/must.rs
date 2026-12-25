//! The "Want to Watch" list of a user of Must.
use crate::kit::{self, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::{self, Request};

const SERVICE: &str = "Must";
/// Titles asked for in one request, and altogether.
const CHUNK: usize = 300;
const MOST: usize = 3000;

struct Must;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Must, ctx, command, op, payload, state).await
}

async fn wanted(username: &str) -> Result<Vec<Value>, Fault> {
    let reply = Request::get(format!("https://mustapp.com/api/users/uri/{}", sdk::encode_component(username))).send().await?;
    if reply.status == 404 {
        return Err(Fault::setup("User Not Found", format!("Must knows no user called “{username}”. Check the username in the settings.")));
    }
    let user = kit::judge(&reply, SERVICE)?;
    let ids = &user["lists"]["want"];
    if user["is_private"] == true && !ids.is_array() {
        return Err(Fault::setup("Private Profile", format!("The profile of “{username}” is private, so Must does not show its list.")));
    }
    let id = kit::show(&user["id"]);
    if id.is_empty() || !ids.is_array() {
        return Err(Fault::titled("Unknown Answer", "Must answered in a format this extension does not know."));
    }
    let ids: Vec<Value> = kit::array(ids).iter().filter(|id| id.is_number()).take(MOST).cloned().collect();
    let chunks: Vec<Vec<Value>> = ids.chunks(CHUNK).map(<[Value]>::to_vec).collect();
    let answers = kit::fan_out(chunks, 3, |chunk| {
        let url = format!("https://mustapp.com/api/users/id/{id}/products?embed=product");
        async move {
            let reply = Request::post(url, json!({"ids": chunk})).limit(16 << 20).timeout(25).send().await?;
            if reply.status == 403 {
                return Err(Fault::setup("Private Profile", "Must does not show the list of this user."));
            }
            kit::judge(&reply, SERVICE)
        }
    })
    .await;
    let mut titles = vec![];
    for answer in answers {
        titles.extend(kit::array(&answer?).iter().filter_map(product));
    }
    Ok(titles)
}

/// What the list needs of one entry.
fn product(entry: &Value) -> Option<Value> {
    let product = &entry["product"];
    let id = kit::show(&product["id"]);
    let poster = text(product, "poster_file_path");
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "title": kit::show(&product["title"]),
            "episodes": product["items_count"].as_u64().unwrap_or(0),
            "poster": if poster.starts_with('/') { format!("https://image.tmdb.org/t/p/w342{poster}") } else { String::new() },
            "trailer": web::safe_link(text(product, "trailer_url")),
        })
    })
}

fn series(one: &Value) -> bool {
    one["episodes"].as_u64() > Some(0)
}

fn row(one: &Value, view: &mut View, poster: bool) -> Value {
    let (id, title) = (text(one, "id"), text(one, "title"));
    let page = format!("https://mustapp.com/p/{id}");
    let trailer = one["trailer"].as_str();
    let mut actions = vec![view.action("Open on Must", "open", page.as_str())];
    actions.extend(trailer.map(|url| view.action("Open Trailer", "open", url)));
    actions.push(view.action("Toggle Poster", "poster", Value::Null));
    actions.push(kit::copy(view, "Copy Name", title, "Name Copied"));
    actions.push(kit::copy(view, "Copy Must URL", &page, "Address Copied"));
    actions.extend(trailer.map(|url| kit::copy(view, "Copy Trailer URL", url, "Address Copied")));
    actions.push(kit::refresh(view));
    let picture = text(one, "poster");
    let episodes = one["episodes"].as_u64().unwrap_or(0);
    let mut item = Row {
        id,
        title,
        icon: if picture.is_empty() { kit::icon("play", "secondary") } else { json!({"source": picture}) },
        accessories: vec![kit::note(match episodes {
            0 => String::new(),
            1 => "1 episode".into(),
            n => format!("{n} episodes"),
        })],
        actions,
        ..Row::default()
    }
    .build();
    if poster {
        let markdown = if picture.is_empty() { "There is no poster for this title.".into() } else { format!("![Poster]({picture})") };
        kit::aside(&mut item, &markdown, vec![]);
    }
    item
}

impl App for Must {
    fn home(&self, _: &str) -> Value {
        json!({"search": "here", "filter": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let username = kit::setting(payload, "username").map(|name| name.trim_start_matches('@')).filter(|name| !name.is_empty());
        let username = username.ok_or_else(|| Fault::setup("Username Missing", "Enter your Must username in the settings."))?;
        screen["titles"] = json!(wanted(username).await?);
        screen["poster"] = sdk::read_store(ctx, "view").await?["poster"].clone();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let filter = text(screen, "filter");
        let poster = screen["poster"] == true;
        let titles = kit::array(&screen["titles"]);
        let (shows, movies): (Vec<&Value>, Vec<&Value>) = titles.iter().partition(|one| series(one));
        let (all_shows, all_movies) = (shows.len(), movies.len());
        let wanted = shows.into_iter().filter(|_| filter != "movies").chain(movies.into_iter().filter(|_| filter != "series"));
        let (found, more) = kit::visible(screen, wanted, |one| text(one, "title").to_owned());
        let mut children = vec![view.dropdown("Filter", filter, "filter", [("", "All"), ("series", "Series"), ("movies", "Movies")].into_iter())];
        let some = !found.is_empty();
        if some {
            let (shows, movies): (Vec<&Value>, Vec<&Value>) = found.into_iter().partition(|one| series(one));
            for (name, count, group) in [("Series", all_shows, shows), ("Movies", all_movies, movies)] {
                let rows = group.into_iter().map(|one| row(one, view, poster)).collect();
                children.extend(kit::section(name, &count.to_string(), rows));
            }
        } else {
            let (title, hint) = if titles.is_empty() { ("Nothing to Watch", "The “Want to Watch” list is empty.") } else { ("No Match", "Try another word or filter.") };
            children.push(tezbar_port_kit::ui::empty("List.EmptyView", title, hint, &[kit::refresh(view)]));
        }
        let mut props = kit::props(screen, "Search entries", more);
        props["isShowingDetail"] = json!(poster && some);
        ("Watch List".into(), kit::list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => {
                screen["filter"] = json!(text(&payload["formValues"], "value"));
                screen["shown"] = json!(kit::ROWS);
            }
            "poster" => {
                let poster = screen["poster"] != true;
                sdk::update_store(ctx, "view", move |store| {
                    *store = json!({"poster": poster});
                    Ok(())
                })
                .await?;
                screen["poster"] = json!(poster);
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_read_carefully() {
        let one = product(&json!({"product": {"id": 7, "title": "Сериал 🎬", "items_count": 3, "poster_file_path": "/a.jpg", "trailer_url": "javascript:x"}})).unwrap();
        assert_eq!(one, json!({"id": "7", "title": "Сериал 🎬", "episodes": 3, "poster": "https://image.tmdb.org/t/p/w342/a.jpg", "trailer": null}));
        assert!(series(&one) && !series(&product(&json!({"product": {"id": 8, "items_count": null}})).unwrap()));
        assert_eq!(product(&json!({"product": null})), None);
    }
}
