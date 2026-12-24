use super::*;
use chrono::Local;
use std::collections::HashSet;
use url::Url;

const STORE: &str = "wikipedia";
const FIXTURE: &str = "TEZBAR_WIKIPEDIA_FIXTURE_ORIGIN";
const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("simple", "Simple English"),
    ("es", "Spanish"),
    ("de", "German"),
    ("fr", "French"),
    ("ja", "Japanese"),
    ("ru", "Russian"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("fa", "Persian"),
    ("ar", "Arabic"),
    ("pl", "Polish"),
    ("nl", "Dutch"),
    ("tr", "Turkish"),
    ("el", "Greek"),
    ("uk", "Ukrainian"),
    ("zh", "Chinese"),
    ("zh-hk", "Chinese (Hong Kong)"),
    ("zh-mo", "Chinese (Macau)"),
    ("zh-my", "Chinese (Malaysia)"),
    ("zh-sg", "Chinese (Singapore)"),
    ("zh-tw", "Chinese (Taiwan)"),
    ("zh-cn", "Chinese (China)"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("ca", "Catalan"),
    ("eu", "Basque"),
    ("gl", "Galician"),
    ("oc", "Occitan"),
    ("an", "Aragonese"),
    ("ast", "Asturian"),
];

fn known(language: &str) -> bool {
    LANGUAGES.iter().any(|(code, _)| *code == language)
}

fn base(language: &str) -> String {
    // The variants share the Chinese wiki. Accept-Language selects the variant.
    let host = language.split('-').next().unwrap_or("en");
    format!("https://{host}.wikipedia.org/")
}

fn endpoint(language: &str, route: &str) -> Result<Url, String> {
    web::endpoint(FIXTURE, &base(language), route)
}

fn page_url(language: &str, title: &str) -> String {
    format!(
        "{}wiki/{}",
        base(language),
        sdk::encode_component(&title.replace(' ', "_"))
    )
}

async fn search(language: &str, query: &str) -> CoreResult {
    let mut url = endpoint(language, "/w/api.php")?;
    url.query_pairs_mut().extend_pairs([
        ("action", "query"),
        ("list", "search"),
        ("format", "json"),
        ("srsearch", query),
        ("srlimit", "9"),
    ]);
    let data = web::json(url, Some(language)).await?;
    let entries = data["query"]["search"]
        .as_array()
        .ok_or("Invalid Wikipedia search result")?;
    let mut seen = HashSet::new();
    let rows: Vec<_> = entries
        .iter()
        .filter(|entry| {
            !text(entry, "title").is_empty()
                && seen.insert(
                    entry["pageid"]
                        .as_u64()
                        .map_or_else(|| text(entry, "title").to_owned(), |id| id.to_string()),
                )
        })
        .take(9)
        .collect();
    Ok(json!(rows))
}

async fn article(ctx: &ExtensionContext, language: &str, title: &str) -> CoreResult {
    if title.trim().is_empty() || title.len() > 2048 {
        return Err("Enter a Wikipedia article title".into());
    }
    let mut url = endpoint(language, "/w/api.php")?;
    url.query_pairs_mut().extend_pairs([
        ("action", "parse"),
        ("format", "json"),
        ("formatversion", "2"),
        ("redirects", "1"),
        ("prop", "text|langlinks"),
        ("disableeditsection", "1"),
        ("disabletoc", "1"),
        ("page", title),
    ]);
    let data = web::json(url, Some(language)).await?;
    let parsed = &data["parse"];
    let html = parsed["text"]
        .as_str()
        .ok_or("Wikipedia article unavailable")?;
    let title = parsed["title"].as_str().unwrap_or(title);
    let base = base(language);
    let markdown = html2md::parse_html(html)
        .replace("](/wiki/", &format!("]({base}wiki/"))
        .replace("](./", &format!("]({base}wiki/"))
        .replace("](//", "](https://");
    if markdown.trim().is_empty() {
        return Err("Wikipedia returned an empty article".into());
    }
    if markdown.len() > 1_500_000 {
        return Err("Wikipedia article is too large to display".into());
    }
    update_history(
        ctx,
        STORE,
        format!("recent-{language}"),
        title.into(),
        "add",
        20,
    )
    .await?;
    Ok(
        json!({"title":title,"markdown":format!("# {}\n\n{markdown}", markdown_title(title)),
        "languages":parsed["langlinks"]}),
    )
}

fn markdown_title(title: &str) -> String {
    title
        .replace(['\r', '\n'], " ")
        .replace(['[', ']', '<', '>'], "")
}

async fn discovery(
    ctx: &ExtensionContext,
    command: &str,
    language: &str,
    browser: bool,
) -> CoreResult {
    let route = if command == "random-page" {
        "/api/rest_v1/page/random/summary".into()
    } else {
        format!(
            "/api/rest_v1/feed/featured/{}",
            Local::now().format("%Y/%m/%d")
        )
    };
    let response = web::json(endpoint(language, &route)?, Some(language)).await?;
    let page = if command == "random-page" {
        &response
    } else {
        &response["tfa"]
    };
    let title = page["title"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .ok_or("No article available for this Wikipedia edition")?;
    if browser {
        let expected = base(language);
        let canonical = page["content_urls"]["desktop"]["page"]
            .as_str()
            .filter(|url| url.starts_with(&expected) && url.len() < 8192);
        let target = canonical
            .map(str::to_owned)
            .unwrap_or_else(|| page_url(language, title));
        effect(ctx, "open", &target).await?;
    } else {
        let reply = ctx
            .host(
                "host.window.launchCommand",
                json!({"commandName":"open-page",
            "launchContext":{"title":title,"language":language}}),
            )
            .await?;
        if reply == false || reply["ok"] == false || reply["success"] == false {
            return Err("Tezbar could not launch the article reader".into());
        }
    }
    Ok(sdk::no_view(""))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    (act, value): Action,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let browser = prefs["openIn"] == "browser";
    if operation == RUN {
        let store = sdk::read_store(ctx, STORE).await?;
        let launch = &payload["launchContext"];
        let from_launch = text(launch, "language");
        let stored = text(&store, "language");
        let language = if known(from_launch) {
            from_launch
        } else if known(stored) {
            stored
        } else {
            "en"
        };
        state["language"] = json!(language);
        state["articles"] = json!([]);
        state["index"] = json!(0);
        let title = payload["argumentValues"]["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| launch["title"].as_str())
            .unwrap_or_else(|| text(payload, "searchText"));
        match command {
            "random-page" | "featured-page" => {
                return discovery(ctx, command, language, browser).await
            }
            "open-page" => navigate(ctx, state, language, title.trim()).await?,
            "search-page" => state["query"] = json!(title),
            _ => return Err("Unknown Wikipedia command".into()),
        }
    } else if operation == SEARCH {
        if state["articles"].as_array().is_some_and(|a| !a.is_empty()) {
            return Ok(sdk::unchanged());
        }
        state["query"] = payload["searchText"].clone();
    } else {
        let language = text(state, "language").to_owned();
        match act.as_str() {
            "open" | "copy" => return effect(ctx, &act, &value).await,
            "read" => navigate(ctx, state, &language, &value).await?,
            "read-language" => {
                let (language, title) =
                    value.split_once('\n').ok_or("Invalid language selection")?;
                if !known(language) {
                    return Err("Unknown Wikipedia language".into());
                }
                navigate(ctx, state, language, title).await?;
            }
            "language" => {
                let new = text(&payload["formValues"], "value");
                if !known(new) {
                    return Err("Unknown Wikipedia language".into());
                }
                state["language"] = json!(new);
                let new = new.to_owned();
                sdk::update_store(ctx, STORE, move |store| {
                    store["language"] = json!(new);
                    Ok(())
                })
                .await?;
            }
            "back" => {
                state["articles"] = json!([]);
                state["index"] = json!(0);
            }
            "history" => {
                state["index"] = json!(value
                    .parse::<usize>()
                    .map_err(|_| "Invalid history entry")?)
            }
            "remove" | "clear" => {
                update_history(ctx, STORE, format!("recent-{language}"), value, &act, 20).await?;
            }
            _ => return Err("Unsupported Wikipedia action".into()),
        }
    }
    if state["articles"].as_array().is_some_and(|a| !a.is_empty()) {
        return Ok(render_article(state, command));
    }

    let lang = text(state, "language");
    let query = text(state, "query");
    let recent = query.trim().is_empty();
    let data = if recent {
        let store = sdk::read_store(ctx, STORE).await?;
        Value::Array(
            strings(&store[format!("recent-{lang}")])
                .into_iter()
                .take(20)
                .map(|title| json!({"title":title}))
                .collect(),
        )
    } else {
        search(lang, query.trim()).await?
    };
    let kind = if prefs["viewType"] == "grid" {
        "Grid"
    } else {
        "List"
    };
    let mut view = View::default();
    let switch = view.callback("language", "");
    let mut props = list_props("Search Wikipedia pages…", query);
    props["searchBarAccessory"] = node(
        "List.Dropdown",
        json!({"tooltip":"Language","value":lang,"actionId":switch}),
        LANGUAGES
            .iter()
            .map(|(code, title)| option("List.Dropdown.Item", code, title))
            .collect(),
    );
    let mut browser_search =
        Url::parse(&format!("{}w/index.php", base(lang))).map_err(|e| e.to_string())?;
    browser_search.query_pairs_mut().extend_pairs([
        ("fulltext", "1"),
        ("profile", "advanced"),
        ("search", query),
        ("title", "Special:Search"),
        ("ns0", "1"),
    ]);
    let search = view.action("Search in Browser", "open", browser_search.as_str());
    props["actionIds"] = json!([search]);
    let mut rows = vec![];
    for item in data.as_array().into_iter().flatten() {
        let title = text(item, "title");
        let url = page_url(lang, title);
        let read = view.action("Show Details", "read", title);
        let open = view.action("Open in Browser", "open", &url);
        let mut ids = if browser {
            vec![open, read]
        } else {
            vec![read, open]
        };
        ids.extend([search.clone(), view.action("Copy URL", "copy", &url)]);
        if recent {
            ids.extend([
                view.action("Remove Recent Article", "remove", title),
                view.action("Clear Recent Articles", "clear", ""),
            ]);
        }
        let mut item = row(kind, title, title, "", ids);
        item["props"]["icon"] = json!("Icon.Document");
        if kind == "Grid" {
            item["props"]["content"] = json!("Icon.Document");
        }
        rows.push(item);
    }
    let children = if rows.is_empty() {
        vec![empty(
            kind,
            if recent {
                "No recent articles"
            } else {
                "No matching articles"
            },
        )]
    } else {
        vec![node(
            &format!("{kind}.Section"),
            json!({"title":if recent {"Recent Articles"} else {"Results"}}),
            rows,
        )]
    };
    Ok(view.finish(state, "Wikipedia", node(kind, props, children)))
}

async fn navigate(
    ctx: &ExtensionContext,
    state: &mut Value,
    language: &str,
    title: &str,
) -> Result<(), String> {
    let mut entry = article(ctx, language, title).await?;
    entry["language"] = json!(language);
    let index = state["index"].as_u64().unwrap_or(0) as usize;
    let entries = state["articles"]
        .as_array_mut()
        .ok_or("Missing article history")?;
    entries.truncate(index + 1);
    entries.push(entry);
    if entries.len() > 5 {
        entries.remove(0);
    }
    state["index"] = json!(entries.len() - 1);
    Ok(())
}

fn render_article(state: &mut Value, command: &str) -> Value {
    let index = state["index"].as_u64().unwrap_or(0) as usize;
    let entries = state["articles"]
        .as_array()
        .expect("render requires article history");
    let article = &entries[index];
    let title = text(article, "title").to_owned();
    let url = page_url(text(article, "language"), &title);
    let mut view = View::default();
    view.action("Open in Browser", "open", &url);
    view.action("Copy URL", "copy", &url);
    let mut props = json!({"markdown":article["markdown"]});
    if index > 0 {
        props["backActionId"] =
            json!(view.action("Previous Article", "history", &(index - 1).to_string()));
    }
    if index + 1 < entries.len() {
        view.action("Next Article", "history", &(index + 1).to_string());
    }
    if command == "search-page" {
        let back = view.action("Back to Search", "back", "");
        if index == 0 {
            props["backActionId"] = json!(back);
        }
    }
    for entry in article["languages"].as_array().into_iter().flatten() {
        let code = text(entry, "lang");
        let name = text(entry, "title");
        if known(code) && !name.is_empty() {
            let display = LANGUAGES
                .iter()
                .find(|(lang, _)| *lang == code)
                .map(|(_, label)| *label)
                .unwrap_or(code);
            view.action(
                &format!("Read in {display}"),
                "read-language",
                &format!("{code}\n{name}"),
            );
        }
    }
    let root = node("Detail", props, vec![]);
    view.finish(state, &title, root)
}
