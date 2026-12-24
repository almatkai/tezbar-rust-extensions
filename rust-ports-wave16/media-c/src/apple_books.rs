//! Apple Books: books and audiobooks from Apple's public store search.
use crate::shared::{self, Step, ASIDE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HINT: &str = "Title, author or narrator";
const KINDS: [(&str, &str); 2] = [("ebook", "Books"), ("audiobook", "Audiobooks")];

/// One entry of the store, books and audiobooks alike.
fn book(item: &Value) -> Option<Value> {
    let first = |names: [&str; 2]| names.iter().map(|name| shared::show(&item[*name])).find(|text| !text.is_empty()).unwrap_or_default();
    let title = first(["trackName", "collectionName"]);
    if title.is_empty() {
        return None;
    }
    let mut price = first(["formattedPrice", ""]);
    if let Some(amount) = shared::num(&item["collectionPrice"]).filter(|_| price.is_empty()) {
        price = if amount > 0.0 { format!("{amount:.2} {}", shared::show(&item["currency"])) } else { "Free".into() };
    }
    let genres = match shared::names(&item["genres"]) {
        list if list.is_empty() => vec![shared::show(&item["primaryGenreName"])],
        list => list,
    };
    Some(json!({
        "id": first(["trackId", "collectionId"]), "title": title, "author": shared::show(&item["artistName"]),
        "link": first(["trackViewUrl", "collectionViewUrl"]), "authorLink": shared::show(&item["artistViewUrl"]),
        "cover": shared::picture(&item["artworkUrl100"]), "price": price,
        "rating": item["averageUserRating"], "votes": item["userRatingCount"],
        "released": shared::day(&shared::show(&item["releaseDate"])), "tracks": item["trackCount"],
        "genres": genres, "about": shared::clip(&shared::paragraphs(item["description"].as_str().unwrap_or_default()), 3000),
        "kind": if item["wrapperType"] == "audiobook" { "Audiobook" } else { "Book" },
    }))
}

fn panel(book: &Value) -> (String, Vec<Value>) {
    // The store keeps every cover in any size that the address asks for.
    let cover = ui::text(book, "cover").replace("/100x100bb", "/400x400bb");
    let text = format!("{}{}", shared::figure(&cover), ui::escape_markdown(ui::text(book, "about")));
    let mut facts = shared::labels(ASIDE, &[("Type", shared::show(&book["kind"]))]);
    match shared::link_row(ASIDE, "Author", ui::text(book, "author"), ui::text(book, "authorLink")) {
        Some(link) => facts.push(link),
        None => facts.extend(shared::labels(ASIDE, &[("Author", shared::show(&book["author"]))])),
    }
    let votes = shared::int(&book["votes"]).map(|n| format!(" ({})", shared::count(n, "rating"))).unwrap_or_default();
    facts.extend(shared::labels(
        ASIDE,
        &[
            ("Price", shared::show(&book["price"])),
            ("Rating", shared::num(&book["rating"]).map(|n| format!("{n} / 5{votes}")).unwrap_or_default()),
            ("Released", shared::show(&book["released"])),
            ("Tracks", shared::int(&book["tracks"]).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()),
        ],
    ));
    facts.extend(shared::tags(ASIDE, "Genres", &shared::names(&book["genres"])));
    (text, facts)
}

async fn search(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let saved = shared::choices(ctx).await;
    let kind = if saved["kind"] == "audiobook" { "audiobook" } else { "ebook" };
    let details = saved["details"] != false;
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Type", kind, "keep", json!({"key": "kind"}), &KINDS);
    if query.is_empty() {
        return Ok(shared::notice(state, view, "Search Apple Books", "Type a title, an author or a narrator", &[], Some(menu)));
    }
    let url = format!("https://itunes.apple.com/search?term={}&media={kind}&limit=25", sdk::encode_component(&query));
    let found = match shared::get("Apple Books", &url, fresh).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Apple Books", &reason, "")),
    };
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, book) in shared::list(&found["results"]).iter().filter_map(book).enumerate() {
        let field = |name: &str| ui::text(&book, name).to_owned();
        let mut actions = vec![];
        for (title, verb, value) in [
            ("Open Book", "open", field("link")),
            ("Open Author", "open", field("authorLink")),
            ("Copy Link", "copy", field("link")),
            ("Copy Title", "copy", field("title")),
            ("Copy Description", "copy", field("about")),
            ("Copy Cover Link", "copy", field("cover")),
        ] {
            if !value.is_empty() {
                actions.push(view.action(title, verb, value));
            }
        }
        let toggle = if details { "Hide Details" } else { "Show Details" };
        actions.insert(actions.len().min(1), view.action(toggle, "keep", json!({"key": "details", "value": !details})));
        let (subtitle, notes) = if details { (String::new(), vec![]) } else { (field("price"), vec![field("author")]) };
        let mut row = shared::row(&format!("{index}-{}", field("id")), &field("title"), &subtitle, &field("cover"), &notes, &actions);
        if details {
            let (text, facts) = panel(&book);
            shared::aside(&mut row, &text, facts);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Nothing found", "Try other words, or switch between books and audiobooks", &[refresh], Some(menu)));
    }
    let props = json!({"searchBarPlaceholder": HINT, "isShowingDetail": details, "searchBarAccessory": menu});
    Ok(shared::finish(state, view, "Apple Books", ui::node("List", props, rows)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => search(ctx, state, fresh).await,
        Step::Verb(..) => search(ctx, state, false).await,
        Step::Done(reply) => Ok(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn books_and_audiobooks_become_the_same_kind_of_entry() {
        let ebook = json!({"trackId": 1, "trackName": "Дюна", "artistName": "Frank Herbert", "formattedPrice": "$9.99",
            "genres": ["Sci-Fi"], "description": "<b>A</b> desert<br />world", "averageUserRating": 4.5, "releaseDate": "2003-08-26T07:00:00Z"});
        let entry = book(&ebook).unwrap();
        assert_eq!((entry["price"].as_str(), entry["about"].as_str()), (Some("$9.99"), Some("A desert\n\nworld")));
        assert_eq!((entry["released"].as_str(), entry["kind"].as_str()), (Some("Aug 26, 2003"), Some("Book")));
        let audio = json!({"wrapperType": "audiobook", "collectionId": 2, "collectionName": "Dune", "collectionPrice": 14.99, "currency": "USD",
            "trackCount": 1, "primaryGenreName": "Fiction"});
        let entry = book(&audio).unwrap();
        assert_eq!((entry["price"].as_str(), entry["id"].as_str(), &entry["genres"]), (Some("14.99 USD"), Some("2"), &json!(["Fiction"])));
        assert_eq!(book(&json!({"collectionName": "x", "collectionPrice": 0})).unwrap()["price"], "Free");
        for odd in [json!(null), json!({}), json!([1]), json!({"trackName": 5, "genres": 7})] {
            let _ = book(&odd).map(|entry| panel(&entry));
        }
    }
}
