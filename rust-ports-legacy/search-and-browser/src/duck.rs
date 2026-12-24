use super::*;
use std::collections::HashSet;

const TITLE: &str = "DuckDuckGo Search";
const STORE: &str = "duckduckgo-search";
const MAX_HISTORY: usize = 60;
const BANGS: &[(&str, &str, &str)] = &[
    ("g", "Google", "https://google.com/search?q="),
    ("gi", "Google Images", "https://www.google.com/search?q="),
    (
        "yt",
        "YouTube",
        "https://www.youtube.com/results?search_query=",
    ),
    ("w", "Wikipedia", "https://en.wikipedia.org/wiki/"),
    ("wde", "Wikipedia (DE)", "https://de.wikipedia.org/wiki/"),
    ("imdb", "IMDB", "https://www.imdb.com/find?q="),
    (
        "a",
        "Amazon.com",
        "https://www.amazon.com/s/?field-keywords=",
    ),
    (
        "ade",
        "Amazon.de",
        "https://www.amazon.de/s/?field-keywords=",
    ),
    ("e", "eBay", "https://www.ebay.com/sch/i.html?_nkw="),
    ("ede", "ebay.de", "https://www.ebay.de/sch/i.html?_nkw="),
    (
        "so",
        "Stack Overflow",
        "https://stackoverflow.com/search?q=",
    ),
    ("gh", "GitHub", "https://github.com/search?q="),
    ("zillow", "Zillow", "https://www.zillow.com/homes/"),
    ("t", "Twitter", "https://twitter.com/search?q="),
    ("r", "Reddit", "https://www.reddit.com/search?q="),
    ("nf", "Netflix", "https://www.netflix.com/search?q="),
    ("y", "Yahoo", "https://search.yahoo.com/search?p="),
    ("b", "Bing", "https://www.bing.com/search?q="),
    ("gif", "Giphy", "https://giphy.com/search/"),
    ("wp", "WordPress", "https://wordpress.org/search/"),
    (
        "mdn",
        "MDN Web Docs",
        "https://developer.mozilla.org/search?q=",
    ),
    ("npm", "npm", "https://www.npmjs.com/search?q="),
    (
        "wiktionary",
        "Wiktionary",
        "https://en.wiktionary.org/wiki/",
    ),
    ("d", "Dictionary.com", "https://www.dictionary.com/browse/"),
    (
        "ud",
        "Urban Dictionary",
        "https://www.urbandictionary.com/define.php?term=",
    ),
    ("etsy", "Etsy", "https://www.etsy.com/search?q="),
    (
        "ae",
        "AliExpress",
        "https://www.aliexpress.com/wholesale?SearchText=",
    ),
];

fn target(query: &str) -> (String, String) {
    if let Some(bang) = query.strip_prefix('!') {
        let (code, term) = bang.split_once(' ').unwrap_or((bang, ""));
        if let Some((_, site, base)) = BANGS.iter().find(|(key, ..)| *key == code) {
            return if term.trim().is_empty() {
                let url = Url::parse(base).expect("valid pinned bang URL");
                (format!("Go to {site}"), url.origin().ascii_serialization())
            } else {
                (
                    format!("Search {site}"),
                    format!("{base}{}", sdk::encode_component(term)),
                )
            };
        }
    }
    (
        "Search DuckDuckGo".into(),
        format!("https://duckduckgo.com/?q={}", sdk::encode_component(query)),
    )
}

fn history(data: &Value) -> Vec<String> {
    array(&data["history"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|query| !query.trim().is_empty() && validate_query(query).is_ok())
        .take(MAX_HISTORY)
        .map(str::to_owned)
        .collect()
}

async fn change_history(ctx: &ExtensionContext, action: &str, query: &str) -> CoreResult {
    let query = query.to_owned();
    let action = action.to_owned();
    sdk::update_store(ctx, STORE, move |data| {
        let mut entries = history(data);
        match action.as_str() {
            "open" if !entries.contains(&query) => entries.insert(0, query),
            "remove" => entries.retain(|entry| entry != &query),
            "clear" => entries.clear(),
            _ => {}
        }
        entries.truncate(MAX_HISTORY);
        data["history"] = json!(entries);
        Ok(())
    })
    .await
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let remember = payload["preferences"]["rememberSearchHistory"] != false;
    let act = text(route, "operation");
    let value = text(route, "value");
    match operation {
        SEARCH => state["query"] = json!(text(payload, "searchText").trim()),
        ACTION => match act {
            "open" => {
                open(ctx, &target(value).1).await?;
                if remember {
                    change_history(ctx, act, value).await?;
                }
                let _ = ctx
                    .host("host.window.visibility", json!({"visible":false}))
                    .await;
                return Ok(sdk::unchanged());
            }
            "copy-url" => {
                let url = web::url(&target(value).1).ok_or("Invalid search URL")?;
                return copy(ctx, url.as_str()).await;
            }
            "copy-query" => return copy(ctx, value).await,
            "remove" if remember => {
                change_history(ctx, act, value).await?;
            }
            "clear" if remember => {
                if !confirm(ctx, "Clear DuckDuckGo search history?", "Delete").await? {
                    return Ok(sdk::unchanged());
                }
                change_history(ctx, act, value).await?;
            }
            _ => return Err("Unsupported history action".into()),
        },
        _ => {}
    }
    let query = text(state, "query").to_owned();
    let mut entries = Vec::new();
    if !query.is_empty() {
        entries.push((query.clone(), false));
    }
    let saved = if remember {
        history(&sdk::read_store(ctx, STORE).await?)
    } else {
        vec![]
    };
    let needle = query.to_lowercase();
    entries.extend(
        saved
            .iter()
            .filter(|item| item.to_lowercase().contains(&needle))
            .cloned()
            .map(|x| (x, true)),
    );
    let mut notice = None;
    if operation == SEARCH && !query.is_empty() {
        match web::json(&format!(
            "https://duckduckgo.com/ac/?q={}",
            sdk::encode_component(&query)
        ))
        .await
        {
            Ok(data) if data.is_array() => {
                let mut seen = HashSet::from([query.as_str()]);
                seen.extend(saved.iter().map(String::as_str));
                entries.extend(
                    array(&data)
                        .iter()
                        .filter_map(|item| item["phrase"].as_str())
                        .filter(|phrase| {
                            !phrase.trim().is_empty()
                                && validate_query(phrase).is_ok()
                                && seen.insert(phrase)
                        })
                        .take(15)
                        .map(|phrase| (phrase.to_owned(), false)),
                );
            }
            _ => notice = Some("Suggestions unavailable"),
        }
    } else if act == "remove" || act == "clear" {
        // Keep the current provider rows while applying local history changes.
        let mut seen: HashSet<String> = entries.iter().map(|(phrase, _)| phrase.clone()).collect();
        entries.extend(
            array(&state["suggestions"])
                .iter()
                .filter_map(Value::as_str)
                .filter(|phrase| seen.insert((*phrase).to_owned()))
                .map(|phrase| (phrase.to_owned(), false)),
        );
    }
    let suggestions: Vec<_> = entries
        .iter()
        .filter(|(phrase, is_history)| !*is_history && phrase != &query)
        .map(|(phrase, _)| phrase)
        .collect();
    state["suggestions"] = json!(suggestions);
    Ok(render(
        state,
        &query,
        &entries,
        remember && !saved.is_empty(),
        notice,
    ))
}

fn render(
    state: &mut Value,
    query: &str,
    entries: &[(String, bool)],
    has_history: bool,
    notice: Option<&str>,
) -> Value {
    let mut view = View::default();
    let clear = has_history.then(|| view.action("Clear All History", "clear", ""));
    let mut rows = Vec::new();
    for (index, (phrase, history)) in entries.iter().enumerate() {
        let mut actions = vec![
            view.action("Open in Browser", "open", phrase),
            view.action("Copy URL to Clipboard", "copy-url", phrase),
            view.action("Copy Suggestion to Clipboard", "copy-query", phrase),
        ];
        if *history {
            actions.push(view.action("Remove from History", "remove", phrase));
        }
        actions.extend(clear.clone());
        let description = target(phrase).0;
        let subtitle = if *history {
            format!("{description} · History")
        } else {
            description
        };
        rows.push(row(
            "List",
            &format!("query-{index}"),
            phrase,
            &subtitle,
            actions,
        ));
    }
    if let Some(notice) = notice {
        rows.push(row(
            "List",
            "status",
            notice,
            "You can still open the search in your browser.",
            vec![],
        ));
    }
    if rows.is_empty() {
        rows.push(empty("List", "Search DuckDuckGo"));
    }
    let mut props = list_props("Search DuckDuckGo or enter a URL...", query);
    if let Some(clear) = clear {
        props["actionIds"] = json!([clear]);
    }
    view.finish(state, TITLE, node("List", props, rows))
}
