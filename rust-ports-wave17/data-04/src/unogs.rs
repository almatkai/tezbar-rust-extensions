//! Finds films and series of Netflix in the database of uNoGS, with the countries that have them.
use crate::kit::{self, array, fact, given, number, text, App, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const HOST: &str = "unogs-unogs-v1.p.rapidapi.com";
const KEYS: (&str, &str) = ("Get a RapidAPI Key", "https://rapidapi.com/unogs/api/unogs/");

/// The database keeps names with the signs of HTML in them.
fn plain(raw: &str) -> String {
    ui::bounded(&raw.replace("&#39;", "'").replace("&quot;", "\"").replace("&amp;", "&"), 5000)
}

/// The flag of a country with a code of two letters.
fn flag(code: &str) -> String {
    let letters = code.trim().to_ascii_uppercase();
    if letters.len() != 2 || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return String::new();
    }
    letters.bytes().filter_map(|b| char::from_u32(0x1f1e6 + u32::from(b - b'A'))).collect()
}

fn listed(raw: &str) -> String {
    let parts: Vec<&str> = raw.split(',').map(str::trim).filter(|part| !part.is_empty()).collect();
    if parts.is_empty() { "None listed".into() } else { ui::escape_markdown(&plain(&parts.join(", "))) }
}

/// What a result needs later, all of it as text.
fn small(title: &Value) -> Value {
    let field = |name: &str| plain(&kit::show(&title[name]));
    json!({
        "id": kit::id(&title["netflix_id"]), "title": field("title"), "kind": field("title_type"), "year": field("year"), "date": field("title_date"),
        "synopsis": plain(text(title, "synopsis")), "runtime": number(&title["runtime"]), "rating": number(&title["rating"]),
        "imdb": field("imdb_id"), "poster": field("poster"),
    })
}

fn describe(title: &Value, countries: &[Value]) -> String {
    let mut out = format!("# {}\n\n## Countries\n\n", ui::escape_markdown(text(title, "title")));
    if countries.is_empty() {
        out += "No country has it at the moment.\n";
    }
    for country in countries {
        let name = ui::escape_markdown(&plain(text(country, "country")));
        out += &format!("- {} {name}\n  - Audio: {}\n  - Subtitles: {}\n", flag(text(country, "country_code")), listed(text(country, "audio")), listed(text(country, "subtitle")));
    }
    let synopsis = text(title, "synopsis");
    if !synopsis.is_empty() {
        out += &format!("\n## Details\n\n{}\n", ui::escape_markdown(synopsis));
    }
    if let Some(poster) = web::safe_link(text(title, "poster")).filter(|url| url.starts_with("https://")) {
        out += &format!("\n![Poster](<{}>)\n", poster.replace(['<', '>'], ""));
    }
    out
}

struct Unogs;

impl Unogs {
    async fn ask(screen: &Value, path: &str, pairs: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        let key = text(screen, "key");
        if key.is_empty() {
            return Err(Fault::setup("RapidAPI Key Missing", "Subscribe to uNoGS at RapidAPI and enter your key in the settings.", Some(KEYS)));
        }
        let address = kit::address(&format!("https://{HOST}/{path}"), pairs);
        let reply = kit::read(|| web::Request::get(&address).header("x-rapidapi-host", HOST).header("X-RapidAPI-Key", key)).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(Fault::setup("Key Not Accepted", "RapidAPI did not accept the key for uNoGS. Check the key and your subscription.", Some(KEYS)));
        }
        let answer = kit::judge(reply, "uNoGS")?;
        // Without a result the service leaves the list out.
        if !answer.is_object() {
            return Err(Fault::titled("Unexpected Answer", "uNoGS answers in another form than before."));
        }
        Ok(array(&answer["results"]).to_vec())
    }
}

impl App for Unogs {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "form", "key": text(&payload["preferences"], "rapidApiKey").trim()})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "results" => {
                let found = Self::ask(screen, "search/titles", &[("order_by", "date"), ("title", text(screen, "title"))]).await?;
                screen["rows"] = found.iter().map(small).filter(|title| !text(title, "title").is_empty()).collect();
            }
            "title" => {
                let id = text(&screen["title"], "id").to_owned();
                screen["countries"] = json!(Self::ask(screen, "title/countries", &[("netflix_id", &id)]).await?);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let netflix = |view: &mut View, title: &Value| {
            let id = text(title, "id");
            let mut actions = vec![];
            if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                kit::link(view, &mut actions, "Open in Browser", &format!("https://www.netflix.com/title/{id}"));
            }
            actions
        };
        match text(screen, "kind") {
            "results" => {
                let (titles, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |title| ["title", "imdb", "year", "synopsis"].map(|name| text(title, name)).join(" "));
                let mut children = vec![];
                for (at, title) in titles.into_iter().enumerate() {
                    let mut actions = vec![view.action("Show Details", "push", json!({"kind": "title", "key": screen["key"], "title": title}))];
                    actions.extend(netflix(view, title));
                    let icon = json!(if text(title, "kind") == "movie" { "🎬" } else { "📺" });
                    let id = format!("{at}-{}", text(title, "id"));
                    children.push(Row { id: &id, title: text(title, "title"), subtitle: text(title, "date"), icon, accessories: vec![kit::note(text(title, "year"))], actions }.build());
                }
                if children.is_empty() {
                    children.push(kit::nothing(screen, "No Results", "uNoGS knows no title like this.", &[]));
                }
                Page::new(text(screen, "title"), kit::searchable(screen, "Filter by title, year or IMDb ID", hidden, children))
            }
            "title" => {
                let title = &screen["title"];
                // The database has the length in seconds, and ratings of up to five stars.
                let minutes = number(&title["runtime"]).filter(|seconds| *seconds > 0.0).map(|seconds| format!("{:.0} min", seconds / 60.0));
                let facts = vec![
                    fact("Type", kit::title_case(text(title, "kind"))),
                    fact("Year", text(title, "year")),
                    fact("Length", minutes.unwrap_or_default()),
                    fact("Rating", number(&title["rating"]).filter(|stars| *stars > 0.0).map(|stars| format!("{stars:.1}/5")).unwrap_or_default()),
                    fact("Added", text(title, "date")),
                    fact("IMDb ID", text(title, "imdb")),
                ];
                let actions = netflix(view, title);
                Page::new(text(title, "title"), kit::detail(&describe(title, array(&screen["countries"])), facts, actions))
            }
            _ => {
                let field = kit::field("TextField", "title", "Netflix Title", screen, json!(""), json!({"placeholder": "Name of a film or series", "required": true}));
                let submit = view.submit("Search on uNoGS", "search", Value::Null);
                Page::new("Search uNoGS", kit::form(vec![field], vec![submit]))
            }
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let title = ui::clean_line(given(payload, "title"), 200);
        if title.is_empty() {
            return Err(kit::invalid(screen, payload, &[("title", "Enter a title".into())]));
        }
        kit::typed(screen, payload);
        Ok(After::Push(kit::listing("results", json!({"key": screen["key"], "title": title}))))
    }
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Unogs, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countries_have_flags_and_languages() {
        assert_eq!((flag("de "), flag("DEU"), flag("ß"), flag("1A")), ("🇩🇪".into(), String::new(), String::new(), String::new()));
        assert_eq!((listed("English,German [Original]"), listed(" , ")), ("English, German \\[Original\\]".into(), "None listed".into()));
        let title = small(&json!({"title": "It&#39;s <b>Мир</b> 😀", "synopsis": "A &amp; b", "poster": "https://a.example/p.jpg", "netflix_id": 7}));
        let shown = describe(&title, &[json!({"country": "Spain", "country_code": "ES", "audio": "Spanish", "subtitle": null}), json!(5)]);
        assert!(shown.contains("# It's \\<b\\>Мир") && shown.contains("- 🇪🇸 Spain\n  - Audio: Spanish\n  - Subtitles: None listed"), "{shown}");
        assert!(shown.contains("A \\& b") && shown.contains("![Poster](<https://a.example/p.jpg>)"));
        assert!(describe(&small(&json!([1])), &[]).contains("No country"));
        assert!(!describe(&small(&json!({"title": "x", "poster": "javascript:1"})), &[]).contains("Poster"));
    }
}
