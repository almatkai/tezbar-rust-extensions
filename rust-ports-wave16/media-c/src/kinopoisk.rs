//! Kinopoisk: film search through the unofficial Kinopoisk API, with the user's own token.
use crate::shared::{self, Step, ASIDE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "https://kinopoiskapiunofficial.tech";

fn film(item: &Value) -> Option<Value> {
    // The service writes "null" where it has nothing.
    let field = |name: &str| Some(shared::show(&item[name])).filter(|text| text != "null").unwrap_or_default();
    let number = shared::int(&item["filmId"]).filter(|n| *n > 0)?;
    let title = match (field("nameRu"), field("nameEn")) {
        (ru, en) if ru.is_empty() => en,
        (ru, en) if en.is_empty() || en == ru => ru,
        (ru, en) => format!("{ru} ({en})"),
    };
    let about = shared::prose(&item["description"], 3000);
    let kind = match field("type").as_str() {
        "TV_SERIES" => "TV series",
        "MINI_SERIES" => "Mini series",
        "TV_SHOW" => "TV show",
        "VIDEO" => "Video",
        "FILM" => "Film",
        _ => "",
    };
    (!title.is_empty()).then(|| {
        json!({
            "id": number, "title": title, "about": if about == "null" { "" } else { &about }, "year": field("year"), "kind": kind,
            "rating": field("rating"), "votes": item["ratingVoteCount"], "length": field("filmLength"), "genres": genres(item, "genres", "genre"),
            "countries": genres(item, "countries", "country"), "link": format!("https://www.kinopoisk.ru/film/{number}/"),
            "poster": shared::picture(&item["posterUrl"]), "small": shared::picture(&item["posterUrlPreview"]),
        })
    })
}

fn genres(item: &Value, list: &str, name: &str) -> Vec<String> {
    shared::list(&item[list]).iter().map(|entry| shared::show(&entry[name])).filter(|text| !text.is_empty()).take(12).collect()
}

/// The films of an answer, those with a rating first.
fn films(answer: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = shared::list(&answer["films"]).iter().filter_map(film).collect();
    out.sort_by_key(|film| ui::text(film, "rating").is_empty());
    out
}

async fn search(token: &str, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let mut view = ui::View::default();
    if query.is_empty() {
        return Ok(shared::notice(state, view, "Search Kinopoisk", "Type the title of a film or a series", &[], None));
    }
    let load = |page: i64, _| {
        let url = format!("{SERVICE}/api/v2.1/films/search-by-keyword?keyword={}&page={page}", sdk::encode_component(&query));
        async move {
            let request = web::Request::get(&url).header("X-API-KEY", token);
            shared::cached(&shared::account_key(token, &url), fresh, async {
                let reply = request.send().await?;
                match reply.status {
                    402 => Err("The daily limit of your Kinopoisk API token is used up. Try again tomorrow.".into()),
                    // The service answers a search without results with 404.
                    404 => Ok(json!({"films": []})),
                    _ => reply.success()?.json(),
                }
            })
            .await
        }
    };
    let more = |page: &Value, number: i64| shared::int(&page["pagesCount"]).is_some_and(|all| number < all);
    let found = match shared::pages(shared::wanted(state), load, more).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Kinopoisk", &reason, "")),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, film) in found.pages.iter().flat_map(|page| films(page)).enumerate() {
        let field = |name: &str| ui::text(&film, name).to_owned();
        let mut actions = vec![
            view.action("Open in Browser", "open", field("link")),
            view.action("Copy Link", "copy", field("link")),
            view.action("Copy Title", "copy", field("title")),
        ];
        if !field("poster").is_empty() {
            actions.push(view.action("Open Poster", "open", field("poster")));
        }
        let rating = if field("rating").is_empty() { String::new() } else { format!("★ {}", field("rating")) };
        let mut row = shared::row(&format!("film-{index}"), &field("title"), "", &field("small"), std::slice::from_ref(&rating), &actions);
        let votes = shared::int(&film["votes"]).filter(|n| *n > 0).map(|n| format!(" ({})", shared::count(n, "vote"))).unwrap_or_default();
        let mut facts = shared::labels(
            ASIDE,
            &[
                ("Year", field("year")),
                ("Kind", field("kind")),
                ("Length", field("length")),
                ("Rating", if rating.is_empty() { rating } else { format!("{rating}{votes}") }),
                ("Countries", shared::joined(&film["countries"])),
            ],
        );
        facts.extend(shared::tags(ASIDE, "Genres", &shared::names(&film["genres"])));
        let about = if field("about").is_empty() { "No description.".into() } else { ui::escape_markdown(&field("about")) };
        shared::aside(&mut row, &format!("{}{about}", shared::figure(&field("small"))), facts);
        rows.push(row);
    }
    let mut reply = if rows.is_empty() {
        shared::notice(state, view, "Nothing found", "Try another title or spelling", &[refresh], None)
    } else {
        shared::finish(state, view, "Kinopoisk", ui::node("List", json!({"searchBarPlaceholder": "Film or series", "isShowingDetail": true}), rows))
    };
    found.attach(state, &mut reply);
    Ok(reply)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
        Step::Done(reply) => return Ok(reply),
    };
    let Some(token) = shared::key(payload, "token") else {
        return Ok(shared::needs_key(state, "Add your API token", "Kinopoisk search needs a token from kinopoiskapiunofficial.tech. Paste it in the extension settings.", SERVICE));
    };
    search(&token, state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn films_with_a_rating_come_first() {
        let found = films(&json!({"films": [
            {"filmId": 1, "nameRu": "Без оценки", "rating": "null"},
            {"filmId": 2, "nameRu": "Дюна", "nameEn": "Dune", "rating": "7.8", "description": "null", "genres": [{"genre": "фантастика"}], "type": "FILM"},
            {"filmId": 3, "nameEn": "Alien", "rating": 8.1},
            {"filmId": 4}, {"nameRu": "Без номера"}, null]}));
        assert_eq!(found.iter().map(|film| ui::text(film, "title")).collect::<Vec<_>>(), ["Дюна (Dune)", "Alien", "Без оценки"]);
        assert_eq!((found[0]["about"].as_str(), &found[0]["genres"], found[1]["rating"].as_str()), (Some(""), &json!(["фантастика"]), Some("8.1")));
        assert_eq!(found[0]["link"], "https://www.kinopoisk.ru/film/2/");
        assert!(films(&json!({"films": "x"})).is_empty() && films(&Value::Null).is_empty());
    }
}
