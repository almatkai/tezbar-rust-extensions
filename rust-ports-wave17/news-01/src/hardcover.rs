//! Hardcover: books, reading status, ratings and lists of the user's account.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::net::{self, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.hardcover.app/v1/graphql";
const SITE: &str = "https://hardcover.app";
/// Books per page of a search, as in the original.
const PAGE: u64 = 25;
const LOOK: &str = "Look at hardcover.app before you try again.";

/// The states that Hardcover's website offers, too.
const STATUSES: [(u64, &str); 4] = [(1, "Want to Read"), (2, "Currently Reading"), (3, "Read"), (5, "Did Not Finish")];
const RATINGS: [&str; 10] = ["0.5", "1", "1.5", "2", "2.5", "3", "3.5", "4", "4.5", "5"];

/// The fields of a book in a list or on a shelf.
const BOOK: &str = r#"book {
    id title description slug release_date rating ratings_count
    image { url }
    contributions { author { name } }
    taggings(where: {tag: {tag_category: {category: {_eq: "Genre"}}}}, distinct_on: tag_id) { tag { tag } }
    featured_book_series { position series { name slug } }
}"#;

struct Hardcover;

struct Api(Service);

/// The first reason in an answer; also in one that calls itself a success.
fn reason(answer: &Value) -> Option<String> {
    let first = &answer["errors"][0]["message"];
    first.as_str().or(answer["error"].as_str()).or(answer["message"].as_str()).map(str::to_owned)
}

impl Api {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let how = "Copy your API key from the account settings on hardcover.app and enter it in the extension settings.";
        // Hardcover used to hand out keys with this word in front.
        let raw = kit::pref(payload, "api_key");
        let bare = raw.strip_prefix("Bearer").unwrap_or(&raw);
        let key = kit::token(&json!({"preferences": {"api_key": bare}}), "api_key", "API Key", how)?;
        Ok(Self(Service { name: "Hardcover", reason, secret: key }))
    }

    fn request(&self, query: &str, variables: &Value) -> web::Request {
        web::Request::post(API, json!({"query": query, "variables": variables})).bearer(&self.0.secret).limit(24_000_000).timeout(30)
    }

    /// The data in an answer, or the reason why there is none.
    fn data(&self, answer: &Value) -> Result<Value, Fault> {
        if let Some(said) = self.0.said(answer) {
            return Err(Fault::titled("Request Refused", format!("Hardcover: {said}")));
        }
        answer.get("data").filter(|data| data.is_object()).cloned().ok_or_else(|| self.0.strange())
    }

    async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        self.data(&self.0.read(|| self.request(query, &variables)).await?)
    }

    /// Sends one change and returns what became of the field `name`.
    async fn change(&self, name: &str, query: &str, variables: Value) -> Result<Value, Fault> {
        let answer = self.0.change(self.request(query, &variables), LOOK).await?;
        let mut data = self.data(&answer)?;
        let done = data.get_mut(name).map(Value::take).unwrap_or_default();
        let errors = [&done["error"], &done["errors"]].into_iter().find_map(|error| match error {
            Value::String(said) if !said.is_empty() => Some(said.clone()),
            Value::Array(all) if !all.is_empty() => Some(all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
            _ => None,
        });
        match errors {
            Some(said) => Err(Fault::titled("Request Refused", format!("Hardcover: {}", kit::line(&said)))),
            None if !done.is_object() => Err(Fault::titled("Not Changed", "Hardcover changed nothing. It may be gone already; refresh and look again.")),
            None => Ok(done),
        }
    }
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|number| number.is_finite())
}

/// An id that is written as a number or, in search results, as text.
fn id(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

/// `#1.5 in Name`
fn series(value: &Value) -> String {
    let name = kit::line(text(&value["series"], "name"));
    match number(&value["position"]) {
        Some(position) if !name.is_empty() => format!("#{position} in {name}"),
        _ => String::new(),
    }
}

/// A book from the search or from a shelf in one form.
fn book(value: &Value) -> Option<Value> {
    let authors: Vec<String> = kit::array(&value["contributions"]).iter().map(|one| kit::line(text(&one["author"], "name"))).filter(|name| !name.is_empty()).take(50).collect();
    let genres = kit::array(&value["genres"]).iter().filter_map(Value::as_str).chain(kit::array(&value["taggings"]).iter().map(|one| text(&one["tag"], "tag")));
    let genres: Vec<String> = genres.map(kit::line).filter(|genre| !genre.is_empty()).take(40).collect();
    let part = if value["featured_series"].is_object() { &value["featured_series"] } else { &value["featured_book_series"] };
    let rating = number(&value["rating"]).map(|rating| format!("★{rating:.2} • {} Ratings", id(&value["ratings_count"]).unwrap_or(0)));
    let title = kit::line(text(value, "title"));
    Some(json!({
        "id": id(&value["id"])?, "title": if title.is_empty() { "Untitled".to_owned() } else { title }, "slug": text(value, "slug"), "authors": authors.join(", "),
        "series": series(part), "series_slug": text(&part["series"], "slug"), "image": text(&value["image"], "url"),
        "about": kit::plain(text(value, "description"), 8000), "release": kit::line(text(value, "release_date")), "rating": rating.unwrap_or_default(), "genres": genres,
    }))
}

fn subtitle(book: &Value) -> String {
    [text(book, "authors"), text(book, "series")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" • ")
}

fn page_of(book: &Value) -> String {
    format!("{SITE}/books/{}", net::part(text(book, "slug")))
}

/// Rows out of `list`, whose entries hold a book and an id of their own.
fn shelf(list: &Value) -> Vec<Value> {
    let rows = kit::array(list).iter().filter_map(|one| Some(json!({"entry": id(&one["id"])?, "book": book(&one["book"])?})));
    rows.take(5000).collect()
}

async fn search(payload: &Value, screen: &mut Value, page: u64) -> Result<(), Fault> {
    let api = Api::new(payload)?;
    let query = text(screen, "query").trim().to_owned();
    if query.is_empty() {
        (screen["rows"], screen["next"]) = (json!([]), Value::Null);
        return Ok(());
    }
    const FIND: &str = r#"query Search($query: String!, $page: Int!, $size: Int!) { search(query: $query, query_type: "book", page: $page, per_page: $size) { results } }"#;
    let data = api.ask(FIND, json!({"query": query, "page": page, "size": PAGE})).await?;
    let results = &data["search"]["results"];
    let hits = kit::array(&results["hits"]);
    let mut rows = if page > 1 { kit::array(&screen["rows"]).to_vec() } else { vec![] };
    for book in hits.iter().take(100).filter_map(|hit| book(&hit["document"])) {
        if !rows.iter().any(|row: &Value| row["book"]["id"] == book["id"]) {
            rows.push(json!({"book": book}));
        }
    }
    let more = !hits.is_empty() && page.saturating_mul(PAGE) < results["found"].as_u64().unwrap_or(0);
    screen["next"] = if more { json!(page.saturating_add(1)) } else { Value::Null };
    screen["rows"] = Value::Array(rows);
    Ok(())
}

/// What the account knows about the book of a detail screen.
async fn own(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let api = Api::new(payload)?;
    let me = api.ask("query { me { id lists { id name } } }", json!({})).await?;
    let me = &me["me"][0];
    let user = id(&me["id"]).ok_or_else(|| api.0.strange())?;
    const FIND: &str = r#"query Own($book: Int!, $user: Int!) { books(where: {id: {_eq: $book}}) {
        user_books(where: {user_id: {_eq: $user}}) { id rating user_book_status { status } }
        list_books(where: {list: {user_id: {_eq: $user}}}) { id list { id name } }
    } }"#;
    let data = api.ask(FIND, json!({"book": screen["book"]["id"], "user": user})).await?;
    let found = &data["books"][0];
    let entry = &found["user_books"][0];
    let named = |value: &Value| Some(json!({"id": id(&value["id"])?, "name": kit::line(text(value, "name"))}));
    let on: Vec<Value> = kit::array(&found["list_books"]).iter().filter_map(|one| Some(json!({"entry": id(&one["id"])?, "list": named(&one["list"])?}))).collect();
    let free = kit::array(&me["lists"]).iter().filter_map(named).filter(|list| !on.iter().any(|one| one["list"]["id"] == list["id"]));
    screen["own"] = json!({
        "entry": id(&entry["id"]), "status": kit::line(text(&entry["user_book_status"], "status")), "rating": number(&entry["rating"]).filter(|rating| *rating > 0.0),
        "free": free.collect::<Vec<_>>(), "on": on,
    });
    Ok(())
}

async fn load_shelf(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let api = Api::new(payload)?;
    let query = format!("query Shelf($status: Int!) {{ me {{ user_books(where: {{user_book_status: {{id: {{_eq: $status}}}}}}, order_by: {{date_added: desc}}) {{ id {BOOK} }} }} }}");
    let data = api.ask(&query, json!({"status": screen["status"]})).await?;
    screen["rows"] = kit::aside_work(move || shelf(&data["me"][0]["user_books"])).await?.into();
    Ok(())
}

async fn load_lists(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let api = Api::new(payload)?;
    let data = api.ask("query { me { username lists { id slug name books_count } } }", json!({})).await?;
    let me = &data["me"][0];
    let lists = kit::array(&me["lists"]).iter().filter_map(|list| {
        Some(json!({"id": id(&list["id"])?, "slug": text(list, "slug"), "name": kit::line(text(list, "name")), "count": list["books_count"].as_u64().unwrap_or(0)}))
    });
    screen["rows"] = lists.take(5000).collect();
    screen["user"] = json!(text(me, "username"));
    Ok(())
}

async fn load_list(payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let api = Api::new(payload)?;
    let query = format!("query Books($list: Int!) {{ me {{ lists(where: {{id: {{_eq: $list}}}}) {{ list_books(order_by: {{position: asc}}) {{ id {BOOK} }} }} }} }}");
    let data = api.ask(&query, json!({"list": screen["list"]["id"]})).await?;
    let list = &data["me"][0]["lists"][0];
    if !list.is_object() {
        return Err(Fault::titled("List Not Found", "This list is not in your account any more."));
    }
    let list = list.clone();
    screen["rows"] = kit::aside_work(move || shelf(&list["list_books"])).await?.into();
    Ok(())
}

/// Books of the search, of a shelf or of a list.
fn books(screen: &Value, view: &mut View) -> Page {
    let kind = text(screen, "kind");
    let (rows, more) = if kind == "search" {
        kit::chosen(screen, |_| true)
    } else {
        kit::matching(screen, |row| format!("{} {}", text(&row["book"], "title"), subtitle(&row["book"])))
    };
    let again = kit::refresh(view);
    let mut items = vec![];
    for row in rows {
        let book = &row["book"];
        let mut actions = vec![view.action("Show Details", "push", json!({"kind": "book", "book": book})), view.action("View on Hardcover", "open", page_of(book))];
        if kind == "shelf" {
            actions.push(view.action("Update Reading Status", "push", json!({"kind": "pick", "what": "status", "book": book["id"]})));
            actions.push(view.action("Update Rating", "push", json!({"kind": "pick", "what": "rating", "book": book["id"]})));
            actions.push(kit::danger(view, "Remove", "forget", row["entry"].clone()));
        }
        if kind == "list" {
            actions.push(kit::danger(view, "Remove Book", "unlist", json!({"entry": row["entry"], "name": book["title"], "ask": true})));
        }
        actions.push(again.clone());
        items.push(Row { id: &book["id"].to_string(), title: text(book, "title"), subtitle: &subtitle(book), icon: kit::picture(text(book, "image"), "📖"), actions, ..Row::default() }.build());
    }
    let asked = !text(screen, "query").trim().is_empty();
    let (title, hint) = match kind {
        "search" if !asked => ("Search Books", "Type a title or an author."),
        "search" => ("No Books Found", "Try a different search."),
        _ if asked => ("No Books Found", "Nothing here matches the search."),
        _ => ("No Books Yet", "Books that you add on Hardcover appear here."),
    };
    let items = kit::rows_or(items, title, hint, &[again]);
    let title = match kind {
        "search" => "Search Books",
        "list" => text(&screen["list"], "name"),
        _ => STATUSES.iter().find(|(id, _)| screen["status"] == *id).map_or("Books", |(_, title)| title),
    };
    Page::new(title, kit::list(items, kit::searched("Search books", screen, more)))
}

fn lists(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| text(row, "name").to_owned());
    let create = view.action("Create List", "push", json!({"kind": "create"}));
    let again = kit::refresh(view);
    let user = text(screen, "user");
    let mut items = vec![];
    for row in rows {
        let mut actions = vec![view.action("Show Books", "push", json!({"kind": "list", "local": true, "list": row}))];
        if !user.is_empty() {
            actions.push(view.action("View on Hardcover", "open", format!("{SITE}/@{}/lists/{}", net::part(user), net::part(text(row, "slug")))));
        }
        actions.push(create.clone());
        actions.push(kit::danger(view, "Delete List", "delete-list", row.clone()));
        actions.push(again.clone());
        let count = kit::count(row["count"].as_u64().and_then(|count| usize::try_from(count).ok()).unwrap_or(0), "book");
        items.push(Row { id: &row["id"].to_string(), title: text(row, "name"), subtitle: &count, icon: kit::glyph("☰"), actions, ..Row::default() }.build());
    }
    let items = kit::rows_or(items, "No Lists Found", "Create one, or try another search.", &[create, again]);
    Page::new("Manage Lists", kit::list(items, kit::searched("Search lists", screen, more)))
}

fn detail(screen: &Value, view: &mut View) -> Page {
    let (book, own) = (&screen["book"], &screen["own"]);
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(book, "title")));
    if !text(book, "authors").is_empty() {
        markdown.push_str(&format!("*by {}*\n\n", ui::escape_markdown(text(book, "authors"))));
    }
    if let Some(cover) = web::safe_link(text(book, "image")) {
        markdown.push_str(&format!("![Book cover]({})\n\n", cover.replace('(', "%28").replace(')', "%29")));
    }
    if !text(screen, "trouble").is_empty() {
        markdown.push_str(&format!("> {}\n\n", ui::escape_markdown(text(screen, "trouble"))));
    }
    markdown.push_str(&kit::prose(text(book, "about")));

    let on = kit::array(&own["on"]);
    let names: Vec<&str> = on.iter().map(|one| text(&one["list"], "name")).collect();
    let genres: Vec<&str> = kit::array(&book["genres"]).iter().filter_map(Value::as_str).collect();
    let facts = [
        kit::fact("Added to List(s)", names.join(", ")),
        kit::fact("Reading Status", text(own, "status")),
        kit::fact("Your Rating", number(&own["rating"]).map(|rating| format!("★{rating:.2}")).unwrap_or_default()),
        kit::fact("Series", text(book, "series")),
        kit::fact("Release date", text(book, "release")),
        kit::fact("Average Rating", text(book, "rating")),
        kit::fact("Genres", genres.join(", ")),
    ];
    let mut actions = vec![view.action("View on Hardcover", "open", page_of(book))];
    if own.is_object() {
        actions.push(view.action("Update Reading Status", "push", json!({"kind": "pick", "what": "status", "book": book["id"]})));
        actions.push(view.action("Update Rating", "push", json!({"kind": "pick", "what": "rating", "book": book["id"]})));
        if !text(own, "status").is_empty() && own["entry"].is_u64() {
            actions.push(kit::danger(view, "Remove", "forget", own["entry"].clone()));
        }
        if !kit::array(&own["free"]).is_empty() {
            actions.push(view.action("Add Book to List", "push", json!({"kind": "pick", "what": "add", "book": book["id"], "lists": own["free"]})));
        }
        if !on.is_empty() {
            actions.push(view.action("Remove Book from List", "push", json!({"kind": "pick", "what": "drop", "lists": on})));
        }
    }
    if !text(book, "series").is_empty() && !text(book, "series_slug").is_empty() {
        actions.push(view.action("View Series on Hardcover", "open", format!("{SITE}/series/{}", net::part(text(book, "series_slug")))));
    }
    actions.push(kit::refresh(view));
    Page::new(text(book, "title"), kit::detail(&markdown, &facts, actions))
}

/// One choice: a status, a rating or a list. Choosing it sends the change.
fn pick(screen: &Value, view: &mut View) -> Page {
    let book = &screen["book"];
    let (title, options): (&str, Vec<(String, &str, Value)>) = match text(screen, "what") {
        "status" => ("Update Reading Status", STATUSES.iter().map(|(id, title)| ((*title).to_owned(), "status", json!({"book": book, "status": id, "name": title}))).collect()),
        "rating" => {
            let remove = ("Remove rating".to_owned(), "rate", json!({"book": book, "rating": ""}));
            let rate = |rating: &&str| ((*rating).to_owned(), "rate", json!({"book": book, "rating": rating}));
            ("Update Rating", std::iter::once(remove).chain(RATINGS.iter().map(rate)).collect())
        }
        "add" => {
            let lists = kit::array(&screen["lists"]).iter();
            ("Add Book to List", lists.map(|list| (text(list, "name").to_owned(), "enlist", json!({"book": book, "list": list["id"], "name": list["name"]}))).collect())
        }
        _ => {
            let lists = kit::array(&screen["lists"]).iter();
            ("Remove Book from List", lists.map(|one| (text(&one["list"], "name").to_owned(), "unlist", json!({"entry": one["entry"], "name": one["list"]["name"]}))).collect())
        }
    };
    let mut items = vec![];
    for (number, (name, verb, data)) in options.into_iter().enumerate() {
        let choose = view.action(title, verb, data);
        items.push(Row { id: &number.to_string(), title: &name, icon: kit::glyph("○"), actions: vec![choose], ..Row::default() }.build());
    }
    let items = kit::rows_or(items, "Nothing to Choose", "Go back and refresh.", &[]);
    Page::new(title, kit::list(items, json!({"searchBarPlaceholder": title, "filtering": true})))
}

fn create_form(screen: &Value, view: &mut View) -> Page {
    let privacy = json!({"options": [["1", "Public"], ["2", "Friends only"], ["3", "Private"]]});
    let look = json!({"options": [["Card", "Card"], ["Table", "Table"], ["Shelf", "Shelf"]]});
    let ranked = json!({"label": "Show the position of every book, which can be changed"});
    let fields = vec![
        kit::input("name", "List Name", screen, "", ""),
        kit::input("description", "Description", screen, "", ""),
        kit::field("Dropdown", "privacy_setting_id", "Privacy Setting", screen, json!("1"), privacy),
        kit::field("Dropdown", "default_view", "Default View", screen, json!("Card"), look),
        kit::field("Checkbox", "ranked", "Ordered List?", screen, json!(false), ranked),
    ];
    Page::new("Create List", kit::form(fields, vec![view.submit("Create List", "create", Value::Null)]))
}

async fn create(api: &Api, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let name = kit::entry(payload, "name").to_owned();
    if name.is_empty() {
        kit::check(screen, vec![("name".into(), "Give the list a name".into())])?;
    }
    let privacy = kit::entry(payload, "privacy_setting_id").parse::<u64>().ok().filter(|id| (1..=3).contains(id)).ok_or("Choose who can see the list")?;
    let look = ["Card", "Table", "Shelf"].into_iter().find(|look| *look == kit::entry(payload, "default_view")).ok_or("Choose a default view")?;
    const MAKE: &str = "mutation Create($name: String, $view: String, $about: String, $privacy: Int, $ranked: Boolean) { insert_list(object: {name: $name, default_view: $view, description: $about, privacy_setting_id: $privacy, ranked: $ranked}) { errors id } }";
    let variables = json!({"name": name, "view": look, "about": kit::entry(payload, "description"), "privacy": privacy, "ranked": kit::ticked(payload, "ranked")});
    api.change("insert_list", MAKE, variables).await?;
    Ok(After::Done("List Created".into(), name))
}

async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let api = Api::new(payload)?;
    let name = text(data, "name");
    match verb {
        "status" => {
            const SET: &str = "mutation Status($book: Int!, $status: Int) { insert_user_book(object: {book_id: $book, status_id: $status}) { id error } }";
            api.change("insert_user_book", SET, json!({"book": data["book"], "status": data["status"]})).await?;
            Ok(After::Done("Reading Status Updated".into(), name.into()))
        }
        "rate" => {
            const SET: &str = "mutation Rating($book: Int!, $rating: numeric) { insert_user_book(object: {book_id: $book, rating: $rating}) { id error } }";
            let rating = text(data, "rating");
            api.change("insert_user_book", SET, json!({"book": data["book"], "rating": rating})).await?;
            Ok(After::Done("Rating Updated".into(), if rating.is_empty() { "Rating removed".into() } else { format!("{rating} stars") }))
        }
        "enlist" => {
            const ADD: &str = "mutation Add($list: Int!, $book: Int!) { insert_list_book(object: {list_id: $list, book_id: $book}) { id } }";
            api.change("insert_list_book", ADD, json!({"list": data["list"], "book": data["book"]})).await?;
            Ok(After::Done("Book Added".into(), format!("Added to {name}")))
        }
        "unlist" => {
            let ask = data["ask"] == true;
            if ask && !kit::confirm(ctx, "Remove Book?", &format!("{name} will be removed from the list {}.", text(&screen["list"], "name")), "Remove").await? {
                return Ok(After::Stay);
            }
            const DROP: &str = "mutation Drop($id: Int!) { delete_list_book(id: $id) { id } }";
            api.change("delete_list_book", DROP, json!({"id": data["entry"]})).await?;
            Ok(if ask { After::Changed("Book Removed".into(), name.into()) } else { After::Done("Book Removed".into(), format!("Removed from {name}")) })
        }
        "forget" => {
            if !kit::confirm(ctx, "Remove This Book?", "This removes your review, rating and status.", "Remove").await? {
                return Ok(After::Stay);
            }
            const DROP: &str = "mutation Forget($id: Int!) { delete_user_book(id: $id) { id } }";
            api.change("delete_user_book", DROP, json!({"id": data})).await?;
            Ok(After::Changed("Book Removed".into(), "Review, rating and status are gone".into()))
        }
        "delete-list" => {
            if !kit::confirm(ctx, "Delete List?", &format!("{name} will be deleted from your account."), "Delete").await? {
                return Ok(After::Stay);
            }
            const DROP: &str = "mutation Delete($id: Int!) { delete_list(id: $id) { success } }";
            let done = api.change("delete_list", DROP, json!({"id": data["id"]})).await?;
            if done["success"] != true {
                return Err(Fault::titled("Not Deleted", "Hardcover did not delete this list."));
            }
            Ok(After::Changed("List Deleted".into(), name.into()))
        }
        "create" => create(&api, payload, screen).await,
        _ => Err(Fault::unknown()),
    }
}

impl App for Hardcover {
    fn home(&self, payload: &Value) -> Value {
        let shelf = |status: u64| json!({"kind": "shelf", "status": status, "local": true});
        match text(payload, "command") {
            "want-to-read-books" => shelf(1),
            "currently-reading-books" => shelf(2),
            "read-books" => shelf(3),
            "did-not-finish-books" => shelf(5),
            "manage-lists" => json!({"kind": "lists", "local": true}),
            "create-list" => json!({"kind": "create"}),
            _ => json!({"kind": "search", "server": true}),
        }
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "search" => search(payload, screen, 1).await,
            "shelf" => load_shelf(payload, screen).await,
            "lists" => load_lists(payload, screen).await,
            "list" => load_list(payload, screen).await,
            "book" => {
                // The book itself is known already and worth showing without the rest.
                (screen["own"], screen["trouble"]) = (Value::Null, Value::Null);
                match own(payload, screen).await {
                    Err(fault) if !fault.settings => screen["trouble"] = json!(format!("Your status and lists could not be loaded. {}", fault.message)),
                    done => done?,
                }
                Ok(())
            }
            _ => Api::new(payload).map(drop),
        }
    }

    async fn more(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let page = screen["next"].as_u64().unwrap_or(1);
        search(payload, screen, page).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "lists" => lists(screen, view),
            "book" => detail(screen, view),
            "pick" => pick(screen, view),
            "create" => create_form(screen, view),
            _ => books(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        act(ctx, verb, &data, payload, screen).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Hardcover, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn books_of_both_forms_look_the_same() {
        let found = json!({"id": "12", "title": "Чай 📖", "slug": "tea", "contributions": [{"author": {"name": "A"}}, {"author": null}, {"author": {"name": "B"}}], "rating": 4.126, "ratings_count": 9,
            "genres": ["Fiction"], "featured_series": {"position": 1.0, "series": {"name": "Cups", "slug": "cups"}}, "image": {"url": "https://a.example/c.jpg"}});
        let shelved = json!({"id": 12, "title": "Чай 📖", "slug": "tea", "contributions": [{"author": {"name": "A"}}, {"author": {"name": "B"}}], "rating": "4.126", "ratings_count": 9,
            "taggings": [{"tag": {"tag": "Fiction"}}, {"tag": null}], "featured_book_series": {"position": 1, "series": {"name": "Cups", "slug": "cups"}}, "image": {"url": "https://a.example/c.jpg"}});
        let read = book(&found).unwrap();
        assert_eq!(Some(&read), book(&shelved).as_ref());
        assert_eq!((subtitle(&read).as_str(), text(&read, "rating")), ("A, B • #1 in Cups", "★4.13 • 9 Ratings"));
        let bare = book(&json!({"id": 1, "featured_series": {"position": null, "series": {"name": "X"}}, "contributions": null})).unwrap();
        assert_eq!((text(&bare, "title"), subtitle(&bare), text(&bare, "rating")), ("Untitled", String::new(), ""));
        assert!(book(&json!(null)).is_none() && book(&json!({"id": "x"})).is_none());
    }

    #[test]
    fn half_positions_and_odd_shelves() {
        assert_eq!(series(&json!({"position": 1.5, "series": {"name": "N"}})), "#1.5 in N");
        assert_eq!(series(&json!(5)), "");
        assert_eq!(shelf(&json!([{"id": 1, "book": null}, {"id": 2, "book": {"id": 3}}, 5])).len(), 1);
        assert!(shelf(&json!({"a": 1})).is_empty());
    }

    #[test]
    fn a_reason_is_found_in_every_form() {
        assert_eq!(reason(&json!({"errors": [{"message": "a"}]})).as_deref(), Some("a"));
        assert_eq!(reason(&json!({"error": "b"})).as_deref(), Some("b"));
        assert_eq!(reason(&json!({"data": {}})), None);
        assert_eq!(reason(&json!([])), None);
    }
}
