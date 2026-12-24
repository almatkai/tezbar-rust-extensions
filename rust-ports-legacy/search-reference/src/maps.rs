use super::*;

const STORE: &str = "maps-history";
const MODES: [(&str, &str); 4] = [
    ("driving", "Driving"),
    ("transit", "Transit"),
    ("walking", "Walking"),
    ("bicycling", "Cycling"),
];
const ORIGINS: [(&str, &str); 3] = [
    ("curloc", "Current Location"),
    ("home", "Home"),
    ("custom", "Custom Address"),
];

fn choice<'a>(value: &'a str, choices: &[(&str, &str)], default: &'a str) -> &'a str {
    if choices.iter().any(|(key, _)| *key == value) {
        value
    } else {
        default
    }
}

fn search_url(query: &str) -> String {
    format!(
        "https://www.google.com/maps/search/?api=1&query={}",
        sdk::encode_component(query)
    )
}

fn directions(origin: &str, destination: &str, mode: &str) -> Result<String, String> {
    if destination.trim().is_empty() {
        return Err("Enter a destination".into());
    }
    if origin.len() + destination.len() > 4096 {
        return Err("Address is too long".into());
    }
    Ok(format!(
        "https://www.google.com/maps/dir/?api=1&origin={}&destination={}&travelmode={mode}",
        sdk::encode_component(origin.trim()),
        sdk::encode_component(destination.trim())
    ))
}

fn clean_input(value: &str) -> String {
    value
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(1024)
        .collect()
}

async fn input(ctx: &ExtensionContext) -> String {
    let selected = ctx
        .host("host.selection.read", json!({"kind":"text"}))
        .await
        .unwrap_or_default();
    let selected = clean_input(selected.as_str().unwrap_or_default());
    if !selected.is_empty() {
        return selected;
    }
    let clipboard = ctx
        .host("host.clipboard.read", json!({"format":"text"}))
        .await
        .unwrap_or_default();
    clean_input(clipboard.as_str().unwrap_or_default())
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
    let mode = choice(text(prefs, "preferredMode"), &MODES, "transit");
    let home = text(prefs, "homeAddress");
    match command {
        "travelHome" if operation == RUN => {
            effect(ctx, "open", &directions("", home, mode)?).await?;
            Ok(sdk::no_view(""))
        }
        "quickSearchMaps" if operation == RUN => {
            let query = text(&payload["argumentValues"], "query").trim();
            let query = if query.is_empty() {
                text(payload, "searchText").trim()
            } else {
                query
            };
            if query.is_empty() || query.len() > 4096 {
                return Err("Enter a place or category up to 4096 bytes".into());
            }
            effect(ctx, "open", &search_url(query)).await?;
            Ok(sdk::no_view(""))
        }
        "travelTo" => {
            let values = &payload["formValues"];
            if operation == RUN {
                state["origin"] = json!(choice(text(prefs, "preferredOrigin"), &ORIGINS, "curloc"));
                state["mode"] = json!(mode);
                if prefs["useSelected"] == true {
                    state["destination"] = json!(input(ctx).await);
                }
            } else if act == "origin" {
                state["origin"] = json!(choice(text(values, "value"), &ORIGINS, "curloc"));
            } else if matches!(act.as_str(), "open" | "copy") {
                let origin = match text(values, "origin") {
                    "curloc" => "",
                    "home" if !home.trim().is_empty() => home,
                    "home" => return Err("Set a home address in extension preferences".into()),
                    "custom" if !text(values, "originAddress").trim().is_empty() => {
                        text(values, "originAddress")
                    }
                    "custom" => return Err("Enter a custom starting address".into()),
                    _ => return Err("Invalid starting location".into()),
                };
                let mode = choice(text(values, "TransportType"), &MODES, mode);
                return effect(
                    ctx,
                    &act,
                    &directions(origin, text(values, "destination"), mode)?,
                )
                .await;
            } else {
                return Ok(sdk::unchanged());
            }
            Ok(form(state))
        }
        "find" => {
            let save = prefs["saveSearchHistory"] != false;
            match operation {
                RUN => {
                    let query = text(&payload["launchContext"], "query");
                    let query = if query.is_empty() {
                        text(payload, "searchText")
                    } else {
                        query
                    };
                    state["query"] = json!(if query.trim().is_empty() {
                        input(ctx).await
                    } else {
                        clean_input(query)
                    });
                }
                SEARCH => state["query"] = json!(text(payload, "searchText")),
                _ => match act.as_str() {
                    "search" | "copy" => {
                        let url = search_url(&value);
                        effect(ctx, if act == "search" { "open" } else { "copy" }, &url).await?;
                        if save && act == "search" {
                            update_history(ctx, STORE, "recent".into(), value, "add", 10).await?;
                        }
                        return Ok(sdk::unchanged());
                    }
                    "again" => state["query"] = json!(value),
                    "remove" | "clear" => {
                        update_history(ctx, STORE, "recent".into(), value, &act, 10).await?;
                    }
                    _ => return Err("Unsupported Maps action".into()),
                },
            }
            let history = if save {
                strings(&sdk::read_store(ctx, STORE).await?["recent"])
            } else {
                vec![]
            };
            Ok(find(state, history))
        }
        _ => Err("Unsupported Maps command".into()),
    }
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    view.action_kind("Open Directions in Browser", "open", "", "submit-form");
    view.action_kind("Copy Directions URL", "copy", "", "submit-form");
    let change = view.callback("origin", "");
    let mut fields = vec![
        node(
            "Form.TextField",
            json!({"id":"destination","title":"Destination","required":true,
            "defaultValue":text(state,"destination"),"placeholder":"Name or Address"}),
            vec![],
        ),
        dropdown(
            "origin",
            "Starting from",
            text(state, "origin"),
            &ORIGINS,
            Some(&change),
        ),
    ];
    if state["origin"] == "custom" {
        fields.push(node(
            "Form.TextField",
            json!({"id":"originAddress","title":"Address","required":true,
            "placeholder":"Name or Address"}),
            vec![],
        ));
    }
    fields.push(dropdown(
        "TransportType",
        "Transport Preference",
        text(state, "mode"),
        &MODES,
        None,
    ));
    view.finish(state, "Get Me Somewhere", node("Form", json!({}), fields))
}

fn dropdown(
    id: &str,
    title: &str,
    value: &str,
    choices: &[(&str, &str)],
    callback: Option<&str>,
) -> Value {
    let mut props = json!({"id":id,"title":title,"defaultValue":value});
    if let Some(callback) = callback {
        props["actionId"] = json!(callback);
    }
    node(
        "Form.Dropdown",
        props,
        choices
            .iter()
            .map(|(value, title)| option("Form.Dropdown.Item", value, title))
            .collect(),
    )
}

fn find(state: &mut Value, history: Vec<String>) -> Value {
    let mut view = View::default();
    let query = text(state, "query");
    let mut rows = vec![];
    if query.trim().is_empty() {
        for item in history.into_iter().take(10) {
            let ids = vec![
                view.action("Open in Browser", "search", &item),
                view.action("Search Again", "again", &item),
                view.action("Copy URL", "copy", &item),
                view.action("Remove Search", "remove", &item),
                view.action("Clear All Searches", "clear", ""),
            ];
            rows.push(row("List", &item, &item, "", ids));
        }
        if rows.is_empty() {
            rows.push(empty("List", "Enter a place or category"));
        }
    } else {
        let query = query.trim();
        let open = view.action("Open in Browser", "search", query);
        let copy = view.action("Copy URL", "copy", query);
        rows.push(row("List", "query", query, "", vec![open, copy]));
    }
    let props = list_props("Search Google Maps…", text(state, "query"));
    view.finish(state, "Search Google Maps", node("List", props, rows))
}
