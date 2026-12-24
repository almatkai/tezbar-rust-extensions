//! Google Scholar: the advanced search as a form, with the last ten searches.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://scholar.google.com/";
const STORE: &str = "recent";
const FIELDS: [&str; 10] = [
    "allWords", "exactPhrase", "atLeastOne", "withoutWords", "wordOccurrence", "authors", "publication", "startYear",
    "endYear", "sortBy",
];
const PLACES: [(&str, &str); 2] = [("any", "Anywhere in the article"), ("title", "In the title")];
const ORDERS: [(&str, &str); 2] = [("relevance", "Relevance"), ("date", "Date (newest first)")];

fn address(search: &Value) -> String {
    let field = |name: &str| ui::text(search, name);
    let by_date = field("sortBy") == "date";
    // Scholar sorts by date only within the last year, where a range of years has no meaning.
    let year = |name: &str| if by_date { "" } else { field(name) };
    kit::link(
        &format!("{SITE}scholar"),
        &[
            ("as_q", field("allWords")),
            ("as_epq", field("exactPhrase")),
            ("as_oq", field("atLeastOne")),
            ("as_eq", field("withoutWords")),
            ("as_occt", if field("wordOccurrence") == "title" { "title" } else { "any" }),
            ("as_sauthors", field("authors")),
            ("as_publication", field("publication")),
            ("as_ylo", year("startYear")),
            ("as_yhi", year("endYear")),
            ("hl", "en"),
            ("as_sdt", "0,5"),
            ("scisbd", if by_date { "1" } else { "" }),
        ],
    )
}

/// The submitted form, or what is wrong with it.
fn submitted(payload: &Value) -> Result<Value, String> {
    let mut search = json!({});
    for name in FIELDS {
        search[name] = json!(kit::entered(payload, name));
    }
    let filled = ["allWords", "exactPhrase", "atLeastOne", "authors", "publication"];
    if filled.iter().all(|name| ui::text(&search, name).is_empty()) {
        return Err("Enter a word, a phrase, an author or a publication".into());
    }
    let year = |name: &str| match ui::text(&search, name) {
        "" => Ok(None),
        text if text.len() == 4 && !text.starts_with('+') => text.parse::<u16>().map(Some).map_err(|_| "Years need four digits, such as 2020"),
        _ => Err("Years need four digits, such as 2020"),
    };
    if let (Some(from), Some(to)) = (year("startYear")?, year("endYear")?) {
        if from > to {
            return Err("The first year is after the last one".into());
        }
    }
    if web::safe_link(&address(&search)).is_none() {
        return Err("The search is too long. Shorten it.".into());
    }
    Ok(search)
}

fn summary(search: &Value) -> String {
    let field = |name: &str| ui::text(search, name);
    let mut parts = vec![];
    for name in ["allWords", "exactPhrase", "atLeastOne", "publication"] {
        if !field(name).is_empty() {
            parts.push(field(name).to_owned());
            break;
        }
    }
    if !field("authors").is_empty() {
        parts.push(format!("by {}", field("authors")));
    }
    match (field("startYear"), field("endYear")) {
        ("", "") => {}
        (from, "") => parts.push(format!("(from {from})")),
        ("", to) => parts.push(format!("(until {to})")),
        (from, to) => parts.push(format!("({from}-{to})")),
    }
    ui::clean_line(&parts.join(" "), 120)
}

fn recent(store: &Value) -> Vec<Value> {
    kit::list(&store["searches"]).iter().filter(|s| !summary(s).is_empty()).take(10).cloned().collect()
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.submit("Search in Browser", "search", Value::Null)];
    actions.push(view.action("Open Google Scholar", "open", SITE));
    let text = |id: &str, title: &str, hint: &str| kit::text_field("TextField", id, title, hint, "");
    let mut fields = vec![
        text("allWords", "All of These Words", "machine learning"),
        text("exactPhrase", "This Exact Phrase", "deep learning"),
        text("atLeastOne", "Any of These Words", "neural network"),
        text("withoutWords", "None of These Words", "survey"),
        kit::choice("wordOccurrence", "Words Appear", "any", PLACES.into_iter()),
        kit::separator(),
        text("authors", "Author", "Marie Curie"),
        text("publication", "Publication", "Nature"),
        kit::separator(),
        kit::choice("sortBy", "Sort By", "relevance", ORDERS.into_iter()),
        text("startYear", "From Year", "2020"),
        text("endYear", "To Year", "2026"),
        kit::describe("", "Sorting by date shows only the last year, so it ignores the two years above."),
    ];
    let searches = recent(&state["recent"]);
    if !searches.is_empty() {
        let lines: Vec<_> = searches.iter().take(5).map(summary).collect();
        fields.push(kit::separator());
        fields.push(kit::describe("Recent Searches", &lines.join("\n")));
        for (search, line) in searches.iter().zip(&lines) {
            actions.push(view.action(&format!("Search Again: {line}"), "again", search.clone()));
        }
        actions.push(kit::danger(&mut view, "Clear Recent Searches", "clear", Value::Null));
    }
    kit::finish(view, state, "Google Scholar", kit::form("Google Scholar", fields, actions))
}

async fn open(ctx: &ExtensionContext, state: &mut Value, search: Value) -> CoreResult {
    ui::open_url(ctx, &address(&search)).await?;
    let saved = sdk::update_store(ctx, STORE, move |store| {
        let mut searches = recent(store);
        searches.retain(|other| *other != search);
        searches.insert(0, search);
        searches.truncate(10);
        store["searches"] = json!(searches);
        Ok(())
    });
    match saved.await {
        Ok(store) => {
            state["recent"] = store;
            Ok(draw(state))
        }
        Err(_) => Ok(ui::toast("Opened, but the recent searches could not be saved", "", false)),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN => *state = json!({"recent": sdk::read_store(ctx, STORE).await.unwrap_or_default()}),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "search" => return open(ctx, state, submitted(payload)?).await,
                "again" => return open(ctx, state, data).await,
                "clear" => {
                    let question = "This removes the list of recent searches.";
                    if !kit::confirm(ctx, "Clear recent searches?", question, "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    crate::history::clear(ctx, STORE).await?;
                    state["recent"] = Value::Null;
                    return Ok(kit::with_notice(draw(state), "Recent searches cleared", true));
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(values: Value) -> Result<Value, String> {
        submitted(&json!({"formValues": values}))
    }

    #[test]
    fn addresses_hold_only_what_was_entered() {
        let search = with(json!({"allWords": " квант  физика ", "authors": "O'Neil", "startYear": "2020", "wordOccurrence": "title"}));
        assert_eq!(
            address(&search.unwrap()),
            "https://scholar.google.com/scholar?as_q=%D0%BA%D0%B2%D0%B0%D0%BD%D1%82+%D1%84%D0%B8%D0%B7%D0%B8%D0%BA%D0%B0\
             &as_occt=title&as_sauthors=O%27Neil&as_ylo=2020&hl=en&as_sdt=0%2C5"
        );
        let dated = address(&json!({"allWords": "x", "startYear": "2020", "sortBy": "date"}));
        assert!(dated.ends_with("scisbd=1") && !dated.contains("2020"), "{dated}");
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(with(json!({"withoutWords": "x"})).unwrap_err().contains("Enter a word"));
        for year in ["20", "abcd", "20 0", "+202", "двад"] {
            let told = with(json!({"allWords": "x", "endYear": year}));
            assert!(told.unwrap_err().contains("four digits"), "{year}");
        }
        assert!(with(json!({"allWords": "x", "startYear": "2021", "endYear": "2020"})).is_err());
        let long = "ж".repeat(1000);
        assert!(with(json!({"allWords": long, "exactPhrase": long, "atLeastOne": long, "authors": long, "publication": long})).is_err());
    }

    #[test]
    fn a_summary_names_the_search() {
        assert_eq!(summary(&json!({"authors": "Curie", "startYear": "1900", "endYear": "1910"})), "by Curie (1900-1910)");
        assert_eq!(summary(&json!({"exactPhrase": "a b", "endYear": "1910"})), "a b (until 1910)");
        assert_eq!(recent(&json!({"searches": [1, {}, {"allWords": "x"}]})).len(), 1);
    }
}
