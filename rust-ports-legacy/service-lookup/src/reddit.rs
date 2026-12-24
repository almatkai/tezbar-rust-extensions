use super::*;

const STORE: &str = "reddit-search";
const API: &str = "https://oauth.reddit.com/";
const BROWSER: &str = "https://www.reddit.com/";
const SORTS: &[(&str, &str)] = &[
    ("relevance", "Relevance"),
    ("hot", "Hot"),
    ("top", "Top"),
    ("new", "New"),
    ("comments", "Comments"),
];

fn subreddit(input: &str) -> Option<String> {
    let input = input.trim();
    let link = Url::parse(input).ok();
    let path = match link.as_ref() {
        Some(url)
            if matches!(url.scheme(), "http" | "https")
                && matches!(
                    url.host_str(),
                    Some(
                        "reddit.com"
                            | "www.reddit.com"
                            | "old.reddit.com"
                            | "new.reddit.com"
                            | "m.reddit.com"
                    )
                )
                && url.username().is_empty()
                && url.password().is_none() =>
        {
            url.path().strip_prefix("/r/")?
        }
        Some(_) => return None,
        None => input
            .strip_prefix("/r/")
            .or_else(|| input.strip_prefix("r/"))
            .unwrap_or(input),
    };
    let name = path.trim_end_matches('/');
    (name.len() <= 21
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then(|| name.to_ascii_lowercase())
}

fn browser_search(sub: &str, query: &str, sort: &str, communities: bool) -> Url {
    let mut url = Url::parse(BROWSER).expect("valid Reddit URL");
    if !sub.is_empty() {
        url.path_segments_mut().unwrap().extend(["r", sub, ""]);
    }
    if !query.is_empty() || communities {
        url.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push("search")
            .push("");
        url.query_pairs_mut().append_pair("q", query);
        if !sub.is_empty() {
            url.query_pairs_mut().append_pair("restrict_sr", "1");
        }
        if communities {
            url.query_pairs_mut().append_pair("type", "communities");
        } else if !sort.is_empty() {
            url.query_pairs_mut().append_pair("sort", sort);
        }
    }
    url
}

fn post_target(permalink: &str) -> Option<String> {
    let path = permalink.strip_prefix("/r/")?;
    let url = Url::parse(&format!("{BROWSER}r/{path}")).ok()?;
    (url.path().starts_with("/r/") && url.path().contains("/comments/")).then(|| url.to_string())
}

async fn search(
    payload: &Value,
    query: &str,
    sub: &str,
    sort: &str,
    communities: bool,
) -> CoreResult {
    let limit = pref(payload, "resultLimit")
        .parse::<u32>()
        .unwrap_or(50)
        .clamp(1, 100)
        .to_string();
    let mut params = vec![("q", query), ("limit", &limit), ("raw_json", "1")];
    let path = if communities {
        vec!["subreddits", "search"]
    } else {
        params.extend([("sort", sort), ("type", "link")]);
        if sub.is_empty() {
            vec!["search"]
        } else {
            params.push(("restrict_sr", "true"));
            vec!["r", sub, "search"]
        }
    };
    let url = web::endpoint(API, &path, &params)?;
    web::request(
        "Reddit",
        url,
        pref(payload, "redditToken"),
        pref(payload, "redditUserAgent"),
        None,
    )
    .await
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
    value: &Value,
) -> CoreResult {
    if command == "quick-search-subreddit" {
        if operation != RUN {
            return Ok(sdk::unchanged());
        }
        let args = &payload["argumentValues"];
        let name =
            subreddit(text(args, "subreddit")).ok_or("Enter a valid subreddit name or URL")?;
        let query = text(args, "query").trim();
        if query.len() > 512 {
            return Err("Search text must be at most 512 bytes".into());
        }
        let target = browser_search(&name, query, "", false);
        effect(ctx, "open", target.as_str()).await?;
        return Ok(sdk::no_view(""));
    }

    if verb == "detail" {
        let mut view = View::default();
        let body = text(value, "body");
        let markdown = format!(
            "# {}\n\n{}",
            markdown_text(text(value, "title")),
            if body.is_empty() {
                "Open the post on Reddit to read the discussion.".into()
            } else {
                markdown_text(body)
            }
        );
        let mut actions = view.links(text(value, "url"));
        let back = view.action("Back", "back", Value::Null);
        actions.push(back.clone());
        let root = node(
            "Detail",
            json!({"markdown":markdown,"actionIds":actions,"backActionId":back}),
            vec![],
        );
        return Ok(view.finish(state, "Reddit Post", root));
    }

    let store = sdk::read_store(ctx, STORE).await?;
    let mut favorites = store["favorites"].as_array().cloned().unwrap_or_default();
    let mut fetch = matches!(operation, RUN | SEARCH | REFRESH) || verb == "refresh";
    match verb {
        "favorite" | "unfavorite" => {
            let name = value
                .as_str()
                .and_then(subreddit)
                .ok_or("Invalid subreddit")?;
            let add = verb == "favorite";
            let updated = sdk::update_store(ctx, STORE, move |store| {
                let mut names = store["favorites"].as_array().cloned().unwrap_or_default();
                names.retain(|saved| saved != &name);
                if add {
                    names.insert(0, json!(name));
                }
                names.truncate(100);
                store["favorites"] = json!(names);
                Ok(())
            })
            .await?;
            favorites = updated["favorites"].as_array().cloned().unwrap_or_default();
        }
        "scope" => {
            state["savedCommunityQuery"] = state["query"].clone();
            state["savedCommunityResults"] = state["results"].clone();
            state["sub"] = value.clone();
            state["query"] = json!("");
            fetch = true;
        }
        "unscoped" => {
            state["sub"] = Value::Null;
            state["query"] = state["savedCommunityQuery"].clone();
            state["results"] = state["savedCommunityResults"].clone();
        }
        "sort" => {
            let sort = text(&payload["formValues"], "value");
            if !SORTS.iter().any(|(option, _)| *option == sort) {
                return Err("Unknown Reddit sort order".into());
            }
            state["sort"] = json!(sort);
            fetch = true;
        }
        "" | "back" | "refresh" => {}
        _ => return Err("Unsupported Reddit action".into()),
    }
    if operation == SEARCH {
        state["query"] = payload["searchText"].clone();
    }
    let query = text(state, "query").trim().to_owned();
    let sub = text(state, "sub").to_owned();
    let sort = state["sort"].as_str().unwrap_or("relevance").to_owned();
    let communities = command == "search-subreddits" && sub.is_empty();
    let title = if communities {
        "Search Subreddits"
    } else {
        "Search Reddit"
    };
    let configured =
        !pref(payload, "redditToken").is_empty() && !pref(payload, "redditUserAgent").is_empty();
    if fetch {
        state["results"] = if configured && !query.is_empty() {
            let response = search(payload, &query, &sub, &sort, communities).await?;
            json!(array(
                &response["data"]["children"],
                "Invalid Reddit listing"
            )?)
        } else {
            json!([])
        };
    }

    let mut view = View::default();
    let mut props = list_props(
        if sub.is_empty() {
            "Search Reddit..."
        } else {
            "Search this subreddit..."
        },
        &query,
        true,
    );
    let target = browser_search(&sub, &query, &sort, communities);
    let mut globals = vec![view.action("Search on Reddit", "open", json!(target.as_str()))];
    if !sub.is_empty() {
        let back = view.action("Back to Subreddits", "unscoped", Value::Null);
        props["backActionId"] = json!(back);
        globals.push(back);
    }
    if configured && !query.is_empty() {
        globals.push(view.action("Refresh Results", "refresh", Value::Null));
    }
    if !communities {
        let change = view.bind("sort", Value::Null);
        props["searchBarAccessory"] = dropdown(&change, "Sort", &sort, SORTS);
    }
    props["actionIds"] = json!(globals);
    let mut rows = vec![];
    let mut seen = std::collections::HashSet::new();
    if query.is_empty() && command == "search-subreddits" && communities {
        for name in favorites
            .iter()
            .filter_map(|name| name.as_str().and_then(subreddit))
        {
            if seen.insert(name.clone()) {
                rows.push(community_row(&mut view, &name, "Favorite", true));
            }
        }
    }
    for entry in state["results"].as_array().into_iter().flatten() {
        let item = &entry["data"];
        if communities {
            if let Some(name) = subreddit(text(item, "display_name")) {
                if seen.insert(name.clone()) {
                    let description = text(item, "public_description");
                    let favorite = favorites.iter().any(|entry| entry == &name);
                    rows.push(community_row(&mut view, &name, description, favorite));
                }
            }
        } else if let Some(url) = post_target(text(item, "permalink")) {
            let name = text(item, "title");
            if name.is_empty() || !seen.insert(url.clone()) {
                continue;
            }
            let mut actions = view.links(&url);
            let body: String = text(item, "selftext").chars().take(10_000).collect();
            actions.push(view.action(
                "Show Post Details",
                "detail",
                json!({"title":name,"body":body,"url":url}),
            ));
            let community = text(item, "subreddit");
            let score = item["score"].as_i64().unwrap_or_default();
            let comments = item["num_comments"].as_u64().unwrap_or_default();
            rows.push(row(
                &url,
                name,
                &format!("r/{community} | {score} points | {comments} comments"),
                &actions,
            ));
        }
    }

    let empty = if !configured {
        "Set a Reddit OAuth access token and app user agent for native search"
    } else if query.is_empty() {
        "Enter a search term"
    } else {
        "No matching Reddit results"
    };
    Ok(view.finish(state, title, list(props, rows, empty)))
}

fn community_row(view: &mut View, name: &str, description: &str, favorite: bool) -> Value {
    let target = browser_search(name, "", "", false);
    let mut actions = view.links(target.as_str());
    actions.insert(
        0,
        view.action("Search This Subreddit", "scope", json!(name)),
    );
    actions.push(if favorite {
        view.action("Remove Favorite", "unfavorite", json!(name))
    } else {
        view.action("Add Favorite", "favorite", json!(name))
    });
    row(
        name,
        &format!("r/{name}"),
        &description.chars().take(240).collect::<String>(),
        &actions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subreddit_scope_and_search_are_encoded() {
        for input in [
            "rust",
            "r/Rust",
            "/r/rust/",
            "https://old.reddit.com/r/rust/?a=b",
        ] {
            assert_eq!(subreddit(input).as_deref(), Some("rust"));
        }
        for input in [
            "https://example.test/r/rust",
            "/r/rust/comments/abc",
            "r/rust?x",
            "r/rust%2f",
        ] {
            assert!(subreddit(input).is_none());
        }
        let url = browser_search("rust", "a&b", "new", false);
        assert_eq!(url.path(), "/r/rust/search/");
        assert_eq!(url.query_pairs().next().unwrap().1, "a&b");
    }
}
