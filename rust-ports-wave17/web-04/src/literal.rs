//! Literal: the books of a reader at literal.club, by reading status, and reviews. The extension
//! signs in with the email and password of the settings and keeps only the token it gets for them,
//! encrypted.
use crate::{
    kit::{self, fact, text, After, App, Fact, Fault, Page, Row, View},
    net::Service,
    secrets,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://literal.club/graphql/";
const SECRET: &str = "literal";
const KEPT: &str = "literal-status";
const LOOK: &str = "Look at the book on literal.club before you try again.";

const LOGIN: &str = "mutation login($email: String!, $password: String!) { login(email: $email, password: $password) { token } }";
const PARTS: &str = "fragment BookParts on Book { id slug title subtitle description isbn10 isbn13 language pageCount publishedDate publisher cover authors { id name } }";
const BOOKS: &str = "query myReadingStates { myReadingStates { id status bookId profileId createdAt book { ...BookParts } } }";
const BOOK: &str = "query GetBookByIsbn($isbn13: String!) { book(where: { isbn13: $isbn13 }) { ...BookParts } }";
const STATUS: &str = "mutation updateReadingState($bookId: String!, $readingStatus: ReadingStatus!) { updateReadingState(bookId: $bookId, readingStatus: $readingStatus) { id status } }";
const REVIEW: &str = "mutation createReview($bookId: String!, $text: String, $spoiler: Boolean!, $rating: Float!, $tags: [String!]) \
    { createReview(bookId: $bookId, text: $text, spoiler: $spoiler, rating: $rating, tags: $tags) { id } }";

/// The menu, and what the actions call the same statuses.
const STATUSES: [(&str, &str, &str); 4] =
    [("WANTS_TO_READ", "Want To Read", "Want to Read"), ("IS_READING", "Reading", "Reading"), ("FINISHED", "Finished", "Finished"), ("DROPPED", "Stopped Reading", "Stopped Reading")];

struct Literal;

/// A refusal, and whether signing in again may help.
type Refusal = (bool, Fault);

fn service(secret: String) -> Service {
    Service { name: "Literal", reason: |answer| answer["errors"][0]["message"].as_str().map(str::to_owned), secret }
}

/// GraphQL reports most problems inside an answer that looks good.
fn judge(service: &Service, reply: &web::Reply) -> Result<Value, Refusal> {
    let answer = reply.json().unwrap_or_default();
    let error = &answer["errors"][0];
    if error["extensions"]["code"] == "UNAUTHENTICATED" || reply.status == 401 {
        return Err((true, Fault::setup("Sign-In Needed", "Literal did not accept the sign-in. Check your email and password in the extension settings.")));
    }
    if error.is_object() {
        return Err((false, Fault::titled("Literal Refused This", service.said(&answer).unwrap_or("It gave no reason.".into()))));
    }
    if !reply.ok() {
        return Err((false, service.refused(reply)));
    }
    let data = answer["data"].clone();
    if data.is_object() { Ok(data) } else { Err((false, service.strange())) }
}

fn request(token: &str, query: &str, variables: &Value) -> web::Request {
    let request = web::Request::post(API, json!({"query": query, "variables": variables})).timeout(20);
    if token.is_empty() { request } else { request.bearer(token) }
}

async fn sign_in(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let email = kit::pref(payload, "email");
    let password = text(&payload["preferences"], "password").to_owned();
    if email.is_empty() || password.is_empty() {
        return Err(Fault::setup("Sign-In Needed", "Enter the email and the password of your Literal account in the extension settings."));
    }
    let service = service(password.clone());
    let reply = request("", LOGIN, &json!({"email": email, "password": password})).send().await;
    let reply = reply.map_err(|error| Fault::titled("No Connection", format!("Literal did not answer. {error}")))?;
    let data = judge(&service, &reply).map_err(|(_, fault)| Fault::setup("Could Not Sign In", fault.message))?;
    let token = text(&data["login"], "token").to_owned();
    if token.is_empty() || token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::setup("Could Not Sign In", "Literal gave no sign-in for this email and password. Check them in the extension settings."));
    }
    secrets::save(ctx, SECRET, json!({"token": token, "email": email})).await?;
    Ok(token)
}

/// The saved token, if it belongs to the account in the settings, or a new one.
async fn token(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let kept = secrets::load(ctx, SECRET).await.unwrap_or_default();
    if !text(&kept, "token").is_empty() && text(&kept, "email") == kit::pref(payload, "email") {
        return Ok(text(&kept, "token").to_owned());
    }
    sign_in(ctx, payload).await
}

/// A read. An old token is replaced once.
async fn read(ctx: &ExtensionContext, payload: &Value, query: &str, variables: Value) -> Result<Value, Fault> {
    let query = format!("{query} {PARTS}");
    let mut token = token(ctx, payload).await?;
    for last in [false, true] {
        let service = service(token.clone());
        let reply = service.ask(|| request(&token, &query, &variables).limit(12 * 1024 * 1024)).await?;
        match judge(&service, &reply) {
            Err((true, _)) if !last => token = sign_in(ctx, payload).await?,
            result => return result.map_err(|(_, fault)| fault),
        }
    }
    Err(Fault::unknown())
}

/// A change, which is sent once.
async fn change(ctx: &ExtensionContext, payload: &Value, query: &str, variables: Value) -> Result<(), Fault> {
    let token = token(ctx, payload).await?;
    let service = service(token.clone());
    let reply = request(&token, query, &variables).send().await.map_err(|error| crate::net::unsure(&error, LOOK))?;
    // Without the JSON of the service nobody knows how far it came.
    if reply.status >= 500 || (reply.ok() && !reply.json().is_ok_and(|answer| answer.is_object())) {
        return Err(crate::net::unsure("Literal had a problem while it answered.", LOOK));
    }
    match judge(&service, &reply) {
        Ok(_) => Ok(()),
        Err((true, _)) => {
            secrets::remove(ctx, SECRET).await?;
            Err(Fault::titled("Not Sent", "Your sign-in at Literal had ended, so nothing was changed. The next attempt signs in again."))
        }
        Err((false, fault)) => Err(fault),
    }
}

/// What the screens need of a book.
fn book(raw: &Value) -> Value {
    let short = |key: &str| kit::line(&kit::id(&raw[key]));
    let authors = kit::array(&raw["authors"]).iter().take(20).map(|author| json!({"id": kit::id(&author["id"]), "name": kit::line(text(author, "name"))}));
    json!({
        "id": kit::id(&raw["id"]), "slug": kit::id(&raw["slug"]), "title": short("title"), "subtitle": short("subtitle"), "description": kit::plain(text(raw, "description"), 8000),
        "isbn10": short("isbn10"), "isbn13": short("isbn13"), "language": short("language"), "pageCount": short("pageCount"), "publishedDate": short("publishedDate"), "publisher": short("publisher"),
        "cover": web::safe_link(text(raw, "cover")), "authors": authors.collect::<Vec<_>>(),
    })
}

/// Newest first, each once.
fn states(answer: &Value) -> Option<Vec<Value>> {
    let mut seen = std::collections::HashSet::new();
    let rows = answer["myReadingStates"].as_array()?.iter().rev().filter(|state| state["book"].is_object());
    Some(rows.filter(|state| seen.insert(state.to_string())).take(5000).map(|state| json!({"id": kit::id(&state["id"]), "status": text(state, "status"), "book": book(&state["book"])})).collect())
}

fn title(book: &Value) -> &str {
    Some(text(book, "title")).filter(|title| !title.is_empty()).unwrap_or("Book")
}

fn page_of(book: &Value) -> Option<String> {
    Some(text(book, "slug")).filter(|slug| !slug.is_empty()).map(|slug| format!("https://literal.club/book/{}", crate::net::part(slug)))
}

/// What can be done with a book, in the list and on its own page.
fn actions(book: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    if let Some(link) = page_of(book) {
        ids.push(view.action("Open in Browser", "open", link));
    }
    for (status, _, name) in [STATUSES[2], STATUSES[1], STATUSES[0], STATUSES[3]] {
        ids.push(view.action(&format!("Set Status: {name}"), "status", json!({"id": book["id"], "status": status, "title": title(book)})));
    }
    ids.push(view.action("Create Review", "push", json!({"kind": "review", "id": book["id"], "title": title(book)})));
    kit::key(view, "n");
    ids
}

/// `2003-07-13T00:00:00.000Z` as `13/7/2003`
fn day(raw: &str) -> String {
    let date = raw.get(..10).and_then(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
    date.map_or_else(String::new, |date| date.format("%-d/%-m/%Y").to_string())
}

fn details(book: &Value, view: &mut View) -> Page {
    let mut out = format!("## {}\n\n", ui::escape_markdown(title(book)));
    if !text(book, "subtitle").is_empty() {
        out.push_str(&format!("### *{}*\n\n", ui::escape_markdown(text(book, "subtitle"))));
    }
    if let Some(cover) = book["cover"].as_str() {
        out.push_str(&format!("![]({})\n\n", cover.replace('(', "%28").replace(')', "%29")));
    }
    if !text(book, "description").is_empty() {
        out.push_str(&format!("## Description\n\n{}", kit::prose(text(book, "description"))));
    }
    let mut facts = vec![];
    if let Some(author) = kit::array(&book["authors"]).first() {
        facts.push(Fact::Link("Author".into(), text(author, "name").into(), format!("https://literal.club/author/{}", crate::net::part(text(author, "id")))));
    }
    let pages = text(book, "pageCount");
    facts.extend([
        fact("Page Count", if matches!(pages, "" | "0") { String::new() } else { format!("{pages} pages") }),
        fact("Edition Release Date", day(text(book, "publishedDate"))),
        fact("Publisher", text(book, "publisher")),
        fact("ISBN", text(book, "isbn10")),
        fact("ISBN13", text(book, "isbn13")),
        fact("Language", text(book, "language")),
    ]);
    let ids = actions(book, view);
    Page::new(title(book), kit::detail(&out, &facts, ids))
}

fn review_form(screen: &Value, view: &mut View) -> Page {
    let stars: Vec<Value> = (1..=5).map(|n| json!([n.to_string(), "★".repeat(n)])).collect();
    let fields = vec![
        kit::describe("Review", text(screen, "title")),
        kit::field("TextArea", "text", "", screen, json!(""), json!({"placeholder": "What do you think of the book?"})),
        kit::field("Dropdown", "rating", "Rating", screen, json!("3"), json!({"options": stars})),
        kit::field("Checkbox", "spoiler", "", screen, json!(false), json!({"label": "This contains a spoiler"})),
    ];
    let submit = view.submit("Submit Review", "review", Value::Null);
    let site = view.action("Open Literal", "open", "https://literal.club");
    Page::new("Create Review", kit::form(fields, vec![submit, site]))
}

async fn review(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let words = kit::plain(kit::entry(payload, "text"), 50_000);
    let rating = kit::entry(payload, "rating").parse::<u8>().ok().filter(|rating| (1..=5).contains(rating));
    let Some(rating) = rating else {
        kit::check(screen, vec![("rating".into(), "Choose one to five stars".into())])?;
        return Err(Fault::unknown());
    };
    let name = text(screen, "title");
    if !kit::confirm(ctx, "Publish this review?", &format!("Other people at Literal will see your review of \"{name}\" with {}.", kit::count(rating.into(), "star")), "Publish").await? {
        return Ok(After::Redraw);
    }
    let variables = json!({"bookId": screen["id"], "text": words, "spoiler": kit::ticked(payload, "spoiler"), "rating": rating, "tags": []});
    change(ctx, payload, REVIEW, variables).await?;
    Ok(After::Done("Review sent".into(), name.into()))
}

impl App for Literal {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "books", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "books" => {
                if !STATUSES.iter().any(|(status, ..)| screen["status"] == *status) {
                    let kept = kit::remembered(ctx, KEPT).await.filter(|kept| STATUSES.iter().any(|(status, ..)| status == kept));
                    screen["status"] = json!(kept.unwrap_or("IS_READING".into()));
                }
                let answer = read(ctx, payload, BOOKS, json!({})).await?;
                screen["rows"] = states(&answer).ok_or_else(|| service(String::new()).strange())?.into();
            }
            "book" => {
                let isbn = text(&screen["book"], "isbn13");
                // Some editions have no such number. The list knows the same about them.
                if !isbn.is_empty() {
                    let answer = read(ctx, payload, BOOK, json!({"isbn13": isbn})).await?;
                    if answer["book"].is_object() {
                        // The id comes from the list, because an edition can have two entries.
                        let mut found = book(&answer["book"]);
                        found["id"] = screen["book"]["id"].clone();
                        screen["book"] = found;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = kit::options(&STATUSES.map(|(status, title, _)| (status, title)));
        let menu = kit::Choice { tooltip: "Select Status", key: "status", selected: text(screen, "status"), reload: false, keep: Some(KEPT) };
        (screen["kind"] == "books").then(|| menu.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "book" => return details(&screen["book"], view),
            "review" => return review_form(screen, view),
            "out" => {
                let again = view.action("Sign In Again", "in", Value::Null);
                return Page::new("Literal", kit::detail("# Logged Out\n\nThe sign-in was removed from this computer. The next time you open this command, it signs in with the email and password of the settings.", &[], vec![again]));
            }
            _ => {}
        }
        let query = text(screen, "query");
        let author = |book: &Value| Some(text(&book["authors"][0], "name").to_owned()).filter(|name| !name.is_empty()).unwrap_or("Author".into());
        let (found, more) = kit::chosen(screen, |state| state["status"] == screen["status"] && kit::fits(query, &format!("{} {}", title(&state["book"]), author(&state["book"]))));
        let mut rows = vec![];
        for state in found {
            let book = &state["book"];
            let mut ids = vec![view.action("Show Details", "push", json!({"kind": "book", "book": book}))];
            ids.extend(actions(book, view));
            ids.push(kit::refresh(view));
            ids.push(view.action("Logout", "logout", Value::Null));
            kit::key(view, "l");
            rows.push(Row { id: text(state, "id"), title: title(book), subtitle: &author(book), icon: kit::picture(text(book, "cover"), "📖"), actions: ids, ..Row::default() }.build());
        }
        let ids = [kit::refresh(view), view.action("Logout", "logout", Value::Null)];
        let rows = kit::rows_or(rows, "No Books", "There are no books with this status that fit the search. Choose another status in the menu.", &ids);
        Page::new("Search Books", kit::list(rows, kit::searched("Search books...", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "status" => {
                change(ctx, payload, STATUS, json!({"bookId": data["id"], "readingStatus": data["status"]})).await?;
                Ok(After::Changed("Successfully updated".into(), text(&data, "title").into()))
            }
            "review" => review(ctx, payload, screen).await,
            "logout" => {
                if !kit::confirm(ctx, "Are you sure you want to logout?", "The saved sign-in is removed from this computer.", "Logout").await? {
                    return Ok(After::Redraw);
                }
                secrets::remove(ctx, SECRET).await?;
                *screen = json!({"kind": "out"});
                Ok(After::Said("Logged out successfully".into(), String::new()))
            }
            "in" => {
                *screen = self.home(payload);
                Ok(After::Reload)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Literal, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: Value) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }
    }

    #[test]
    fn refusals_inside_good_answers_are_found() {
        let service = service("pass-word".into());
        let ended = json!({"errors": [{"message": "Unauthenticated user", "extensions": {"code": "UNAUTHENTICATED"}}], "data": null});
        assert!(judge(&service, &reply(200, ended.clone())).unwrap_err().0 && judge(&service, &reply(400, ended)).unwrap_err().0);
        let (again, fault) = judge(&service, &reply(200, json!({"errors": [{"message": "No pass-word\nhere"}]}))).unwrap_err();
        assert_eq!((again, fault.message.as_str()), (false, "No ••• here"));
        assert!(!judge(&service, &reply(502, json!("x"))).unwrap_err().0);
        assert!(judge(&service, &reply(200, json!({"data": 3}))).is_err());
        assert_eq!(judge(&service, &reply(200, json!({"data": {"a": 1}}))).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn books_come_newest_first_and_once() {
        let state = |id: &str| json!({"id": id, "status": "FINISHED", "book": {"id": id, "title": "Т\n🙂", "cover": "file:///srv/x", "authors": null, "pageCount": 12}});
        let rows = states(&json!({"myReadingStates": [state("1"), state("2"), state("2"), {"id": "3", "book": null}]})).unwrap();
        assert_eq!(rows.iter().map(|row| text(row, "id")).collect::<String>(), "21");
        assert_eq!((&rows[0]["book"]["title"], &rows[0]["book"]["cover"], &rows[0]["book"]["pageCount"]), (&json!("Т 🙂"), &Value::Null, &json!("12")));
        assert!(states(&json!({"myReadingStates": null})).is_none());
    }

    #[test]
    fn days_and_addresses() {
        assert_eq!([day("2003-07-13T00:00:00.000Z"), day("2003"), day("вчера!!"), day("")], ["13/7/2003", "", "", ""]);
        assert_eq!(page_of(&json!({"slug": "a/../b?c"})).unwrap(), "https://literal.club/book/a%2F..%2Fb%3Fc");
        assert_eq!(page_of(&json!({"slug": ""})), None);
    }
}
