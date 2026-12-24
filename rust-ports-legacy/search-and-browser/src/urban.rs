use super::*;

const TITLE: &str = "Search Urban Dictionary";
const WEB: &str = "https://www.urbandictionary.com/define.php?term=";

fn target(term: &str) -> String {
    format!("{WEB}{}", sdk::encode_component(term))
}

async fn lookup(endpoint: &str, term: &str, key: &str) -> CoreResult {
    if term.is_empty() {
        return Ok(json!([]));
    }
    let reply = web::json(&format!(
        "https://api.urbandictionary.com/v0/{endpoint}?term={}",
        sdk::encode_form_query(term),
    ))
    .await?;
    reply
        .get(key)
        .filter(|value| value.is_array())
        .cloned()
        .ok_or_else(|| "Invalid Urban Dictionary reply".into())
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let action = text(route, "operation");
    let term = text(route, "value");
    match operation {
        RUN => {
            let query = text(&payload["argumentValues"], "query").trim();
            validate_query(query)?;
            state["query"] = json!(query);
        }
        SEARCH if !state["term"].is_string() => {
            state["query"] = json!(text(payload, "searchText").trim())
        }
        SEARCH => return Ok(sdk::unchanged()),
        ACTION => match action {
            "define" => {
                state["term"] = json!(term);
                let entries = lookup("define", term, "list").await;
                return Ok(definitions(state, term, entries));
            }
            "retry" => {
                let entries = lookup("define", term, "list").await;
                return Ok(definitions(state, term, entries));
            }
            "back" => {
                state["term"] = Value::Null;
                let saved = state["suggestions"].clone();
                return Ok(suggestions(state, Ok(saved)));
            }
            "open" => return open(ctx, &target(term)).await,
            "copy" => return copy(ctx, term).await,
            _ => return Err("Unknown Urban Dictionary action".into()),
        },
        _ => {}
    }
    let entries = lookup("autocomplete-extra", text(state, "query"), "results").await;
    Ok(suggestions(state, entries))
}

fn actions(view: &mut View, term: &str) -> Vec<String> {
    vec![
        view.action("Open in Browser", "open", term),
        view.action("Copy Term to Clipboard", "copy", term),
    ]
}

fn suggestions(state: &mut Value, entries: CoreResult) -> Value {
    let mut view = View::default();
    let query = text(state, "query").to_owned();
    let mut rows = Vec::new();
    let mut saved = Vec::new();
    if let Ok(ref entries) = entries {
        for (index, entry) in array(entries).iter().take(20).enumerate() {
            let term = text(entry, "term");
            if term.trim().is_empty() || validate_query(term).is_err() {
                continue;
            }
            let preview = clipped(text(entry, "preview"), 220);
            let mut ids = vec![view.action("See Results", "define", term)];
            ids.extend(actions(&mut view, term));
            rows.push(row(
                "List",
                &format!("suggestion-{index}"),
                term,
                &preview,
                ids,
            ));
            saved.push(json!({"term":term,"preview":preview}));
        }
    }
    state["suggestions"] = json!(saved);
    if rows.is_empty() {
        let message = match &entries {
            Err(error) => error.as_str(),
            Ok(_) if query.is_empty() => "Enter a word or phrase",
            _ => "No suggestions",
        };
        rows.push(empty("List", message));
    }
    view.finish(state, TITLE, node("List", list_props(TITLE, &query), rows))
}

fn markdown(value: &str) -> String {
    fn escape(value: &str) -> String {
        let mut out = String::new();
        for ch in value.chars() {
            if ch.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(ch);
        }
        out
    }
    let mut output = String::new();
    let mut rest = value;
    while let Some((prefix, bracket)) = rest.split_once('[') {
        output.push_str(&escape(prefix));
        let Some((term, tail)) = bracket.split_once(']') else {
            output.push_str(&escape(rest.strip_prefix(prefix).unwrap_or(rest)));
            return output;
        };
        if !term.is_empty() && term.len() <= 96 && !term.contains(['[', '\n', '\r']) {
            let url = target(term).replace('(', "%28").replace(')', "%29");
            output.push_str(&format!("[{}]({url})", escape(term)));
        } else {
            output.push_str(&escape(&format!("[{term}]")));
        }
        rest = tail;
    }
    output.push_str(&escape(rest));
    output
}

fn definitions(state: &mut Value, term: &str, entries: CoreResult) -> Value {
    let mut view = View::default();
    let back = view.action("Back to Suggestions", "back", "");
    let ids = actions(&mut view, term);
    let mut rows = Vec::new();
    if let Ok(ref entries) = entries {
        for (index, entry) in array(entries).iter().take(12).enumerate() {
            let definition = clipped(text(entry, "definition"), 1600);
            if definition.trim().is_empty() {
                continue;
            }
            let example = clipped(text(entry, "example"), 900).replace("\r\n", "\n");
            let body = format!(
                "{}\n\n> {}",
                markdown(&definition),
                markdown(&example).replace('\n', "\n> ")
            );
            let title = clipped(&definition.replace(['\r', '\n'], " "), 140);
            let author = clipped(text(entry, "author"), 96);
            let date = clipped(
                text(entry, "written_on")
                    .split('T')
                    .next()
                    .unwrap_or_default(),
                20,
            );
            let up = entry["thumbs_up"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default();
            let down = entry["thumbs_down"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default();
            let metadata = [
                ("Thumbs Up", up),
                ("Thumbs Down", down),
                ("Author", author),
                ("Date", date),
            ]
            .into_iter()
            .map(|(title, text)| {
                node(
                    "List.Item.Detail.Metadata.Label",
                    json!({"title":title,"text":text}),
                    vec![],
                )
            })
            .collect();
            let detail = node(
                "List.Item.Detail",
                json!({"markdown":body}),
                vec![node("List.Item.Detail.Metadata", json!({}), metadata)],
            );
            rows.push(node(
                "List.Item",
                json!({"id":format!("definition-{index}"),"title":title,"actionIds":ids}),
                vec![detail],
            ));
        }
    }
    let mut global = vec![back.clone()];
    if rows.is_empty() {
        let message = match &entries {
            Err(error) => {
                global.insert(0, view.action("Retry Definitions", "retry", term));
                error.as_str()
            }
            Ok(_) => "No definitions found",
        };
        rows.push(empty("List", message));
    }
    let root = node(
        "List",
        json!({"navigationTitle":"Show Definitions","searchBarPlaceholder":format!("Definitions for {term}"),
        "filtering":true,"isShowingDetail":true,"backActionId":back,"actionIds":global}),
        rows,
    );
    view.finish(state, TITLE, root)
}
