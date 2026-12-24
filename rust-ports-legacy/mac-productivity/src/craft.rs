use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
};

pub const COMMANDS: &[&str] = &["search", "dailyNotes", "addToDailyNote", "manageSpaces"];
const STORE: &str = "craft-settings";
const BUNDLES: &[&str] = &["com.lukilabs.lukiapp", "com.lukilabs.lukiapp-setapp"];

struct Space {
    id: String,
    path: PathBuf,
    title: String,
    primary: bool,
    enabled: bool,
}

fn space_id(filename: &str) -> Option<&str> {
    filename
        .as_bytes()
        .windows(36)
        .enumerate()
        .filter(|(_, chars)| {
            chars.iter().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        })
        .next_back()
        .and_then(|(start, _)| filename.get(start..start + 36))
}

fn spaces(prefs: &Value, store: &Value) -> Result<Vec<Space>, String> {
    let choice = text(prefs, "application");
    if !choice.is_empty() && !BUNDLES.contains(&choice) {
        return Err("Choose the regular or Setapp Craft bundle ID".into());
    }
    let home = home()?;
    let root = BUNDLES
        .iter()
        .filter(|bundle| choice.is_empty() || **bundle == choice)
        .map(|bundle| {
            home.join(format!(
                "Library/Containers/{bundle}/Data/Library/Application Support/{bundle}"
            ))
        })
        .find(|root| root.join("Search").is_dir())
        .ok_or(
            "Craft search index missing. Open Craft, let it sync, and check macOS file access.",
        )?;
    let realms: HashSet<String> = fs::read_dir(&root)
        .map_err(|_| "Could not inspect the Craft container")?
        .flatten()
        .filter_map(|entry| {
            let filename = entry.file_name().into_string().ok()?;
            let parts = filename
                .strip_suffix(".realm")?
                .split('_')
                .collect::<Vec<_>>();
            if parts.len() != 3 {
                return None;
            }
            let id = parts[1].rsplit("||").next()?;
            (space_id(id) == Some(id)).then(|| id.to_owned())
        })
        .collect();
    let mut found = BTreeMap::<String, Space>::new();
    for entry in fs::read_dir(root.join("Search"))
        .map_err(|_| "Could not access Craft search indexes")?
        .flatten()
    {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let filename = name(&path);
        let Some(id) = filename.strip_suffix(".sqlite").and_then(space_id) else {
            continue;
        };
        if !realms.is_empty() && !realms.contains(id) {
            continue;
        }
        let primary = !filename.contains("||");
        let title = text(&store["spaces"][id], "name");
        let space = Space {
            id: id.into(),
            path: path.clone(),
            primary,
            enabled: true,
            title: if title.is_empty() {
                if primary {
                    "Primary Space".into()
                } else {
                    id.into()
                }
            } else {
                title.into()
            },
        };
        match found.get(id) {
            Some(previous)
                if (previous.primary && !space.primary)
                    || (previous.primary == space.primary && previous.path <= space.path) =>
            {
                ()
            }
            _ => {
                found.insert(id.into(), space);
            }
        }
    }
    let mut result = found.into_values().collect::<Vec<_>>();
    result.sort_by_key(|space| !space.primary);
    if let Some(first) = result.first_mut() {
        first.primary = true;
    }
    for (index, space) in result.iter_mut().enumerate() {
        space.primary = index == 0;
        space.enabled = space.primary || store["spaces"][&space.id]["enabled"] != false;
    }
    Ok(result)
}

fn change_space<'a>(spaces: &'a [Space], id: &str) -> Result<&'a Space, String> {
    spaces
        .iter()
        .find(|space| space.id == id)
        .ok_or("Craft Space is no longer available".into())
}

fn selected<'a>(spaces: &'a [Space], value: &str) -> Option<&'a Space> {
    spaces
        .iter()
        .find(|space| space.enabled && space.id == value)
        .or_else(|| spaces.iter().find(|space| space.primary))
}

fn open_query(space: &Space, query: &str) -> String {
    link(
        "craftdocs://openByQuery",
        &[("query", query), ("spaceId", &space.id)],
    )
}

fn block_link(space: &Space, id: &str) -> String {
    link(
        "craftdocs://open",
        &[("blockId", id), ("spaceId", &space.id)],
    )
}

fn fts(query: &str) -> Option<String> {
    let terms = query
        .split_whitespace()
        .take(24)
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>();
    if terms.is_empty() {
        return None;
    }
    let phrase = terms.join(" ");
    let prefixes = terms.join("* ");
    Some(format!(
        "{{content exactMatchContent}} : (({phrase}) OR ({prefixes}*))"
    ))
}

async fn lookup(
    space: &Space,
    query: &str,
    docs_only: bool,
    limit: u32,
) -> Result<Vec<Value>, String> {
    let columns =
        "id, substr(content, 1, 3000) AS content, substr(exactMatchContent, 1, 3000) AS exact,
        entityType, documentId";
    let (source, order) = if let Some(query) = fts(query) {
        (
            format!("BlockSearch({})", sql_string(&query)),
            "rank + customRank",
        )
    } else {
        ("BlockSearch".to_owned(), "customRank")
    };
    let filter = if docs_only {
        "WHERE entityType = 'document'"
    } else {
        ""
    };
    sqlite(
        &space.path,
        &format!("SELECT {columns} FROM {source} {filter} ORDER BY {order} LIMIT {limit};"),
    )
    .await
}

fn choices(spaces: &[Space]) -> impl Iterator<Item = (String, String)> + '_ {
    spaces
        .iter()
        .filter(|space| space.enabled)
        .map(|space| (space.id.clone(), space.title.clone()))
}

fn accessory(view: &mut View, root: &mut Value, spaces: &[Space], current: &str, all: bool) {
    let mut items = choices(spaces).collect::<Vec<_>>();
    if all {
        items.insert(0, ("all".into(), "All Spaces".into()));
    }
    if items.len() < 2 {
        return;
    }
    let action = view.add("Select Space", "Action", "select-space", Value::Null);
    root["props"]["searchBarAccessory"] = node(
        "List.Dropdown",
        json!({"tooltip":"Space","value":current,"actionId":action}),
        items
            .into_iter()
            .map(|(value, title)| {
                node(
                    "List.Dropdown.Item",
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    );
}

async fn search(state: &mut Value, spaces: &[Space]) -> CoreResult {
    let query = text(state, "query");
    let filter = text(state, "space");
    let detailed = state["prefs"]["useDetailedView"] == true;
    let mut view = View::default();
    let mut rows = Vec::new();
    let mut unavailable = 0;
    for space in spaces
        .iter()
        .filter(|s| s.enabled && (filter.is_empty() || filter == "all" || filter == s.id))
    {
        let Ok(matches) = lookup(space, query, detailed && query.is_empty(), 40).await else {
            unavailable += 1;
            continue;
        };
        let mut docs = HashSet::new();
        for result in matches {
            let id = text(&result, "id");
            let doc_id = pref(&result, "documentId", id);
            let this_doc = result["entityType"] == "document";
            if id.is_empty() || (detailed && !docs.insert(doc_id.to_owned())) {
                continue;
            }
            let url = block_link(space, if detailed && !this_doc { doc_id } else { id });
            let mut actions = vec![
                view.button("Open in Craft", "open", url.clone()),
                view.button("Copy Block Link", "copy", url),
            ];
            if detailed {
                actions.push(view.button(
                    "Preview Document",
                    "preview",
                    json!({"space":space.id,"id":doc_id}),
                ));
            }
            let content = text(&result, "content");
            let title = content
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("Untitled")
                .chars()
                .take(180)
                .collect::<String>();
            rows.push(row(
                "List.Item",
                &format!("block-{}", rows.len()),
                &title,
                &space.title,
                actions,
            ));
            if rows.len() >= 120 {
                break;
            }
        }
        if rows.len() >= 120 {
            break;
        }
    }
    if !query.trim().is_empty() {
        if let Some(space) = selected(spaces, filter) {
            let url = link(
                "craftdocs://createdocument",
                &[
                    ("spaceId", &space.id),
                    ("title", query.trim()),
                    ("content", ""),
                    ("folderId", ""),
                ],
            );
            let action = view.button("Create Document", "open", url);
            rows.push(row(
                "List.Item",
                "create-document",
                "Create Document",
                &space.title,
                vec![action],
            ));
        }
    }
    let mut root = collection(
        None,
        query,
        "Search Craft documents and blocks",
        rows,
        "No matching Craft blocks",
    );
    accessory(
        &mut view,
        &mut root,
        spaces,
        if filter.is_empty() { "all" } else { filter },
        true,
    );
    let mut result = view.finish(state, "Search Blocks", root);
    if unavailable > 0 {
        result["message"] = json!(format!("Could not read {unavailable} Craft search index(es). Check permissions and app version."));
    }
    Ok(result)
}

async fn date_for(query: &str) -> Option<String> {
    let lower = query.to_lowercase();
    let query = lower.trim();
    if matches!(query, "today" | "tomorrow" | "yesterday") {
        return Some(query.into());
    }
    if let Some((period, day)) = query.split_once(' ') {
        if matches!(period, "last" | "next") {
            let offset = if period == "last" { '-' } else { '+' };
            if let Some(weekday) = [
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday",
                "sunday",
            ]
            .into_iter()
            .find(|candidate| *candidate == day)
            {
                let arg = format!("-v{offset}{}", &weekday[..3]);
                return system("/bin/date", &[&arg, "+%Y-%m-%d"])
                    .await
                    .ok()
                    .map(|date| date.trim().into());
            }
        }
    }
    if query.len() == 10
        && query.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        let parsed = system("/bin/date", &["-j", "-f", "%Y-%m-%d", query, "+%Y-%m-%d"])
            .await
            .ok()?;
        if parsed.trim() == query {
            return Some(query.into());
        }
    }
    None
}

async fn daily(state: &mut Value, spaces: &[Space]) -> CoreResult {
    let select = selected(spaces, text(state, "space")).ok_or("No enabled Craft Spaces")?;
    let query = text(state, "query");
    let mut view = View::default();
    let mut rows = Vec::new();
    if query.trim().is_empty() {
        for (key, title) in [
            ("today", "Today"),
            ("yesterday", "Yesterday"),
            ("tomorrow", "Tomorrow"),
        ] {
            let action = view.button("Open Daily Note", "open", open_query(select, key));
            rows.push(row("List.Item", key, title, &select.title, vec![action]));
        }
    } else if let Some(date) = date_for(query).await {
        let action = view.button("Open Daily Note", "open", open_query(select, &date));
        rows.push(row("List.Item", "date", &date, &select.title, vec![action]));
    }
    let mut root = collection(
        None,
        query,
        "Enter a date",
        rows,
        "Enter a date such as YYYY-MM-DD or last Monday",
    );
    accessory(&mut view, &mut root, spaces, &select.id, false);
    Ok(view.finish(state, "Daily Notes", root))
}

async fn formatted_time(pattern: &str) -> Result<String, String> {
    let clock = system("/bin/date", &["+%H %M %S"]).await?;
    let numbers = clock
        .split_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Could not read local time")?;
    let [h, m, s] = numbers.as_slice() else {
        return Err("Could not read local time".into());
    };
    let hour = (h + 11) % 12 + 1;
    let symbols = [
        ("HH", format!("{h:02}")),
        ("hh", format!("{hour:02}")),
        ("mm", format!("{m:02}")),
        ("ss", format!("{s:02}")),
        ("H", h.to_string()),
        ("h", hour.to_string()),
        ("m", m.to_string()),
        ("s", s.to_string()),
        ("A", if *h >= 12 { "PM".into() } else { "AM".into() }),
        ("a", if *h >= 12 { "pm".into() } else { "am".into() }),
    ];
    let mut formatted = String::new();
    let mut rest = pattern;
    while !rest.is_empty() {
        if let Some((key, value)) = symbols.iter().find(|(key, _)| rest.starts_with(key)) {
            formatted.push_str(value);
            rest = &rest[key.len()..];
        } else if let Some(character) = rest.chars().next() {
            formatted.push(character);
            rest = &rest[character.len_utf8()..];
        }
    }
    Ok(formatted)
}

async fn append(
    ctx: &ExtensionContext,
    prefs: &Value,
    values: &Value,
    spaces: &[Space],
) -> CoreResult {
    let raw = text(values, "content");
    if raw.trim().is_empty() {
        return Err("Enter content to add".into());
    }
    let space = change_space(spaces, text(values, "spaceId"))?;
    if !space.enabled {
        return Err("This Craft Space is disabled".into());
    }
    let timestamp = if prefs["addTimestamp"] == false {
        String::new()
    } else {
        format!(
            "**{}**",
            formatted_time(pref(prefs, "timeFormat", "HH:mm")).await?
        )
    };
    let content = format!(
        "{timestamp}{}{raw}{}",
        pref(prefs, "contentPrefix", ": "),
        text(prefs, "contentSuffix")
    );
    let date = system("/bin/date", &["+%Y.%m.%d"]).await?;
    let candidate = lookup(space, date.trim(), true, 8)
        .await
        .unwrap_or_default();
    let note = candidate
        .iter()
        .find(|note| {
            ["content", "exact"]
                .into_iter()
                .any(|field| text(note, field).trim() == date.trim())
        })
        .map(|note| text(note, "id"))
        .filter(|id| !id.is_empty());
    effect(ctx, "host.clipboard.write", json!({"text":content})).await?;
    let (target, message) = if let Some(id) = note {
        let index = if prefs["appendPosition"] == "beginning" {
            "0"
        } else {
            "999999"
        };
        (
            link(
                "craftdocs://createblock",
                &[
                    ("parentBlockId", id),
                    ("spaceId", &space.id),
                    ("content", &content),
                    ("index", index),
                ],
            ),
            "Sent content to the Daily Note and copied it",
        )
    } else {
        (
            open_query(space, "today"),
            "Copied content and opened today's Daily Note for pasting",
        )
    };
    open(ctx, &target).await?;
    Ok(sdk::no_view(message))
}

fn manage(state: &mut Value, spaces: &[Space]) -> CoreResult {
    let mut view = View::default();
    let query = text(state, "query");
    let mut rows = Vec::new();
    for space in spaces {
        let lower = query.to_lowercase();
        if !space.title.to_lowercase().contains(&lower) && !space.id.contains(&lower) {
            continue;
        }
        let mut actions = vec![
            view.button("Rename Space", "rename", &space.id[..]),
            view.button("Copy Space ID", "copy", &space.id[..]),
        ];
        if !space.primary {
            actions.push(view.button(
                if space.enabled {
                    "Disable Space"
                } else {
                    "Enable Space"
                },
                "toggle",
                &space.id[..],
            ));
        }
        let subtitle = if space.primary {
            "Primary"
        } else if space.enabled {
            "Enabled"
        } else {
            "Disabled"
        };
        rows.push(row("List.Item", &space.id, &space.title, subtitle, actions));
    }
    let root = collection(
        None,
        query,
        "Search Spaces",
        rows,
        "No matching Craft Spaces",
    );
    Ok(view.finish(state, "Manage Spaces", root))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let mut store = sdk::read_store(ctx, STORE).await?;
    let prefs = &state["prefs"];
    let spaces = match spaces(prefs, &store) {
        Ok(value) if !value.is_empty() => value,
        Ok(_) => return Err("No synced Craft Spaces were found".into()),
        Err(err) => return Err(err),
    };
    let form = &payload["formValues"];
    let verb = text(route, "verb");
    let route_value = text(route, "value");
    if op == RUN {
        state["space"] = store["selection"][command].clone();
    }
    if verb == "select-space" {
        let id = text(form, "value");
        if !(command == "search" && id == "all") && !change_space(&spaces, id)?.enabled {
            return Err("This Craft Space is disabled".into());
        }
        let key = command.to_owned();
        let id = id.to_owned();
        state["space"] = json!(id);
        sdk::update_store(ctx, STORE, move |data| {
            data["selection"][key] = json!(id);
            Ok(())
        })
        .await?;
    } else if cmd_uses_selection(command)
        && !spaces
            .iter()
            .any(|space| space.enabled && state["space"] == space.id)
    {
        state["space"] = if command == "search" {
            json!("all")
        } else {
            Value::Null
        };
    }
    match command {
        "search" if verb == "preview" => {
            let detail = &route["value"];
            let space = change_space(&spaces, text(detail, "space"))?;
            let id = text(detail, "id");
            let sql = format!("SELECT substr(content, 1, 2000) AS content FROM BlockSearch WHERE documentId={} LIMIT 40;",sql_string(id));
            let blocks = sqlite(&space.path, &sql).await?;
            let body = blocks
                .iter()
                .map(|block| text(block, "content"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut view = View::default();
            view.button("Open in Craft", "open", block_link(space, id));
            view.button("Back to Search", "back", "");
            let root = node(
                "Detail",
                json!({"markdown":super::bear::plain_preview(&body)}),
                vec![],
            );
            Ok(view.finish(state, "Craft Document", root))
        }
        "search" => search(state, &spaces).await,
        "dailyNotes" => daily(state, &spaces).await,
        "addToDailyNote" if verb == "append" => append(ctx, &state["prefs"], form, &spaces).await,
        "addToDailyNote" => {
            let space = selected(&spaces, text(state, "space")).ok_or("No enabled Craft Spaces")?;
            let fields = vec![
                dropdown("spaceId", "Craft Space", &space.id, choices(&spaces)),
                field("Form.TextArea", "content", "Content", json!(""), true),
            ];
            Ok(View::default().form(
                state,
                "Add to Daily Note",
                "Add to Daily Note",
                "append",
                fields,
            ))
        }
        "manageSpaces" if verb == "rename" => {
            let space = change_space(&spaces, route_value)?;
            state["rename"] = json!(space.id);
            let mut view = View::default();
            view.button("Back to Spaces", "back", "");
            let current = text(&store["spaces"][&space.id], "name");
            Ok(view.form(
                state,
                "Rename Space",
                "Save Name",
                "save-name",
                vec![field(
                    "Form.TextField",
                    "name",
                    "Name",
                    json!(current),
                    false,
                )],
            ))
        }
        "manageSpaces" if matches!(verb, "save-name" | "toggle") => {
            let id = if verb == "toggle" {
                route_value
            } else {
                text(state, "rename")
            };
            let space = change_space(&spaces, id)?;
            let id = id.to_owned();
            let toggle = verb == "toggle";
            if toggle && space.primary {
                return Err("The primary Space cannot be disabled".into());
            }
            let new_name = text(form, "name").trim().to_owned();
            if new_name.len() > 120 || new_name.chars().any(char::is_control) {
                return Err("Enter a shorter valid Space name".into());
            }
            store = sdk::update_store(ctx, STORE, move |data| {
                let entry = &mut data["spaces"][id];
                if toggle {
                    entry["enabled"] = json!(entry["enabled"] == false);
                } else {
                    entry["name"] = json!(new_name);
                }
                Ok(())
            })
            .await?;
            manage(state, &self::spaces(&state["prefs"], &store)?)
        }
        "manageSpaces" => manage(state, &spaces),
        _ => Err("Unknown Craft command".into()),
    }
}

fn cmd_uses_selection(command: &str) -> bool {
    matches!(command, "search" | "dailyNotes")
}
