use super::*;

const OMDB: &str = "https://www.omdbapi.com/";
const SUGGEST: &str = "https://v3.sg.media-imdb.com/";

fn title_id(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

async fn omdb(token: &str, pairs: &[(&str, &str)]) -> CoreResult {
    let mut query = vec![("apikey", token)];
    query.extend_from_slice(pairs);
    let url = web::endpoint(OMDB, &[], &query)?;
    let data = web::get("OMDb", url, "").await?;
    match text(&data, "Response") {
        "True" => Ok(data),
        "False" if text(&data, "Error").ends_with("not found!") => Ok(Value::Null),
        "False" => Err("OMDb rejected the request. Check the API key and quota.".into()),
        _ => Err("Unexpected OMDb response".into()),
    }
}

async fn game_search(query: &str) -> Result<Vec<Value>, String> {
    let name = format!("{query}.json");
    let url = web::endpoint(SUGGEST, &["suggestion", "titles", "x", &name], &[])?;
    let data = web::get("IMDb Suggestions", url, "").await?;
    Ok(data["d"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = text(item, "id");
            let kind = text(item, "qid");
            let label = text(item, "q");
            let game =
                kind.eq_ignore_ascii_case("videoGame") || label.eq_ignore_ascii_case("video game");
            (game && title_id(id)).then(|| {
                json!({
                    "imdbID":id, "Title":item["l"], "Type":"game",
                    "Year":item["y"].as_u64().map(|year| year.to_string()).unwrap_or_default(),
                    "Actors":item["s"],
                })
            })
        })
        .collect())
}

pub async fn handle(
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
    value: &Value,
) -> CoreResult {
    let title = match command {
        "movies" => "Search Movies",
        "series" => "Search TV Series",
        "games" => "Search Games",
        _ => "Search IMDb",
    };
    let token = pref(payload, "token");
    if verb == "detail" {
        let id = text(value, "imdbID");
        let details = if text(value, "Type") == "game" || token.is_empty() {
            value.clone()
        } else {
            let details = omdb(token, &[("i", id), ("plot", "full")]).await?;
            if details.is_null() {
                value.clone()
            } else {
                details
            }
        };
        let mut view = View::default();
        let target = format!("https://www.imdb.com/title/{id}/");
        let mut actions = view.links(&target);
        let back = view.action("Back to Search", "back", Value::Null);
        actions.push(back.clone());
        let mut markdown = format!("# {}", markdown_text(text(&details, "Title")));
        let plot = text(&details, "Plot");
        if !plot.is_empty() && plot != "N/A" {
            markdown.push_str(&format!("\n\n{}", markdown_text(plot)));
        }
        for (key, label) in [
            ("Year", "Year"),
            ("Type", "Type"),
            ("Genre", "Genre"),
            ("Runtime", "Runtime"),
            ("Director", "Director"),
            ("Actors", "Cast"),
            ("imdbRating", "IMDb Rating"),
            ("totalSeasons", "Seasons"),
        ] {
            let value = text(&details, key);
            if !value.is_empty() && value != "N/A" {
                markdown.push_str(&format!("\n\n**{label}** {}", markdown_text(value)));
            }
        }
        let root = node(
            "Detail",
            json!({"markdown":markdown,"actionIds":actions,"backActionId":back}),
            vec![],
        );
        return Ok(view.finish(state, title, root));
    }

    if operation == RUN {
        state["query"] = payload["argumentValues"]["search"].clone();
    } else if operation == SEARCH {
        state["query"] = payload["searchText"].clone();
    } else if verb != "back" {
        return Ok(sdk::unchanged());
    }
    let query = text(state, "query").trim().to_owned();
    if query.len() > 512 {
        return Err("Search text must be at most 512 bytes".into());
    }
    let only_games = command == "games";
    let include_games =
        only_games || (command == "combined" && payload["preferences"]["includeGames"] == true);
    if verb != "back" {
        let mut data = vec![];
        let mut warning = String::new();
        if !query.is_empty() {
            if !only_games && !token.is_empty() {
                let mut pairs = vec![("s", query.as_str())];
                match command {
                    "movies" => pairs.push(("type", "movie")),
                    "series" => pairs.push(("type", "series")),
                    _ => {}
                }
                let result = omdb(token, &pairs).await?;
                if !result.is_null() {
                    data.extend(
                        array(&result["Search"], "Invalid OMDb title results")?
                            .iter()
                            .cloned(),
                    );
                }
            }
            if include_games {
                match game_search(&query).await {
                    Ok(games) => data.extend(games),
                    Err(error) if !only_games && !data.is_empty() => warning = error,
                    Err(error) => return Err(error),
                }
            }
        }
        state["results"] = json!(data);
        state["warning"] = json!(warning);
    }

    let mut view = View::default();
    let mut props = list_props("Search by title...", &query, true);
    let mut browser = Url::parse("https://www.imdb.com/find/").expect("valid IMDb URL");
    browser.query_pairs_mut().append_pair("q", &query);
    let fallback = view.action("Search IMDb in Browser", "open", json!(browser.as_str()));
    props["actionIds"] = json!([fallback]);
    let mut rows = vec![];
    let mut seen = std::collections::HashSet::new();
    for entry in state["results"].as_array().into_iter().flatten() {
        let id = text(entry, "imdbID");
        let name = text(entry, "Title");
        let kind = text(entry, "Type");
        if !title_id(id)
            || name.is_empty()
            || (kind == "game" && !include_games)
            || !seen.insert(id)
        {
            continue;
        }
        let target = format!("https://www.imdb.com/title/{id}/");
        let mut actions = view.links(&target);
        let detail = view.action("Show Details", "detail", entry.clone());
        if pref(payload, "openIn") == "browser" {
            actions.push(detail);
        } else {
            actions.insert(0, detail);
        }
        let subtitle = [text(entry, "Year"), kind]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        rows.push(row(id, name, &subtitle, &actions));
    }
    let notice = if token.is_empty() && !only_games {
        "Set your OMDb API token for movie and TV results"
    } else {
        text(state, "warning")
    };
    if !notice.is_empty() && !rows.is_empty() {
        rows.push(row("notice", notice, "", &[]));
    }
    let empty = if !notice.is_empty() {
        notice
    } else if query.is_empty() {
        "Type a title to search"
    } else {
        "No matching titles"
    };
    Ok(view.finish(state, title, list(props, rows, empty)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_ids_cannot_change_the_browser_path() {
        assert!(title_id("tt00123"));
        for id in ["tt", "nm001", "tt1/2", "tt1?x", "tt\u{ff11}"] {
            assert!(!title_id(id));
        }
    }
}
