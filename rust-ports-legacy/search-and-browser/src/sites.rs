use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const TITLE: &str = "Search Websites";
const STORE: &str = "website-search";
const LIMIT: usize = 80;

#[derive(Clone, Deserialize, Serialize)]
struct Site {
    title: String,
    url: String,
}

#[derive(Deserialize, Serialize)]
struct SavedSites {
    items: Vec<Site>,
    default: Option<String>,
}

impl Default for SavedSites {
    fn default() -> Self {
        Self {
            default: Some("Google".into()),
            items: [
                ("Bing", "https://www.bing.com/search?q={}"),
                ("DuckDuckGo", "https://duckduckgo.com/?q={}"),
                ("GitHub", "https://github.com/search?q={}"),
                ("Google", "https://www.google.com/search?q={}"),
                ("StackOverflow", "https://stackoverflow.com/search?q={}"),
                ("Twitter", "https://twitter.com/search?q={}"),
                ("Wikipedia (en)", "https://en.wikipedia.org/wiki/{}"),
                ("YouTube", "https://www.youtube.com/results?search_query={}"),
            ]
            .into_iter()
            .map(|(title, url)| Site {
                title: title.into(),
                url: url.into(),
            })
            .collect(),
        }
    }
}

fn decode(data: &Value) -> Result<SavedSites, String> {
    match data.get("sites") {
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|_| "Saved sites could not be read".into()),
        None => Ok(SavedSites::default()),
    }
}

fn fill(template: &str, query: &str) -> Option<Url> {
    template.split_once("{}")?;
    let probe = web::url(&template.replacen("{}", "tezbar_query_marker", 1))?;
    if probe.host_str()?.contains("tezbar_query_marker") {
        return None;
    }
    let target = web::url(&template.replacen("{}", &sdk::encode_component(query), 1))?;
    (target.origin() == probe.origin()).then_some(target)
}

fn search_url(site: Option<&Site>, text: &str) -> Option<Url> {
    if let Some(url) = web::likely_url(text) {
        return Some(url);
    }
    if web::explicit_scheme(text) {
        return None;
    }
    fill(&site?.url, text)
}

async fn modify(
    ctx: &ExtensionContext,
    old: &str,
    replacement: Option<Site>,
    is_default: bool,
) -> Result<(), String> {
    let old = old.to_owned();
    sdk::update_store(ctx, STORE, move |data| {
        let mut saved = decode(data)?;
        let position = saved.items.iter().position(|site| site.title == old);
        if !old.is_empty() && position.is_none() {
            return Err("This site was changed in another session".into());
        }
        if let Some(site) = replacement {
            if position.is_none() && saved.items.len() >= LIMIT {
                return Err("At most 80 websites can be saved".into());
            }
            let title_key = site.title.to_lowercase();
            if saved.items.iter().enumerate().any(|(index, other)| {
                Some(index) != position
                    && (other.title.to_lowercase() == title_key || other.url == site.url)
            }) {
                return Err("A site with this title or URL template already exists".into());
            }
            if is_default {
                saved.default = Some(site.title.clone());
            } else if saved.default.as_deref() == Some(&old) {
                saved.default = None;
            }
            if let Some(position) = position {
                saved.items[position] = site;
            } else {
                saved.items.push(site);
            }
            saved.items.sort_by_key(|site| site.title.to_lowercase());
        } else if let Some(position) = position {
            saved.items.remove(position);
            if saved.default.as_deref() == Some(&old) {
                saved.default = None;
            }
        }
        data["sites"] = json!(saved);
        Ok(())
    })
    .await?;
    Ok(())
}

fn bang<'a>(site: Option<&Site>, query: &'a str, enabled: bool) -> Option<(&'a str, &'a str)> {
    let parts = query.split_once(char::is_whitespace).unwrap_or((query, ""));
    let token = parts.0.strip_prefix('!')?;
    if !enabled
        || token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let url = fill(&site?.url, "")?;
    url.host_str()?
        .split('.')
        .any(|label| label == "duckduckgo")
        .then_some((parts.0, parts.1.trim_start()))
}

async fn fetch(provider: &str, text: &str) -> Result<Vec<String>, String> {
    let q = sdk::encode_component(text);
    match provider {
        "ddg" => {
            let entries = web::json(&format!("https://duckduckgo.com/ac/?q={q}&type=list")).await?;
            let terms = entries
                .get(1)
                .and_then(Value::as_array)
                .ok_or("Invalid DuckDuckGo suggestions")?;
            Ok(terms
                .iter()
                .take(24)
                .filter_map(Value::as_str)
                .filter(|term| term.len() <= MAX_QUERY)
                .map(decode_entities)
                .collect())
        }
        "google" => {
            let xml = web::get(&format!(
                "https://google.com/complete/search?output=toolbar&q={q}"
            ))
            .await?;
            let doc = roxmltree::Document::parse(&xml).map_err(|_| "Invalid Google suggestions")?;
            Ok(doc
                .descendants()
                .filter(|node| node.has_tag_name("suggestion"))
                .take(24)
                .filter_map(|node| node.attribute("data"))
                .filter(|term| term.len() <= MAX_QUERY)
                .map(str::to_owned)
                .collect())
        }
        _ => Ok(vec![]),
    }
}

fn decode_entities(value: &str) -> String {
    let mut rest = value;
    let mut out = String::new();
    while let Some((before, tail)) = rest.split_once('&') {
        out.push_str(before);
        let decoded = tail.split_once(';').and_then(|(entity, after)| {
            let ch = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                _ if entity.starts_with("#x") => {
                    char::from_u32(u32::from_str_radix(&entity[2..], 16).ok()?)?
                }
                _ if entity.starts_with('#') => char::from_u32(entity[1..].parse().ok()?)?,
                _ => return None,
            };
            Some((ch, after))
        });
        if let Some((ch, after)) = decoded {
            out.push(ch);
            rest = after;
        } else {
            out.push('&');
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    let action = text(route, "operation");
    let value = text(route, "value");
    if action == "open" {
        return open(ctx, value).await;
    }
    let mut saved = decode(&sdk::read_store(ctx, STORE).await?)?;
    match operation {
        RUN => {
            if prefs["prefillFromClipboard"] == true {
                if let Some(query) = clipboard(ctx)
                    .await
                    .filter(|query| validate_query(query).is_ok())
                {
                    state["query"] = json!(query);
                }
            }
            state["selected"] = json!(saved.default);
        }
        SEARCH if state["screen"] == "manage" => {
            state["filter"] = json!(text(payload, "searchText"))
        }
        SEARCH if state["screen"] != "edit" => {
            state["query"] = json!(text(payload, "searchText").trim())
        }
        SEARCH => return Ok(sdk::unchanged()),
        ACTION => match action {
            "select" => {
                let title = text(&payload["formValues"], "value");
                if !saved.items.iter().any(|site| site.title == title) {
                    return Err("Search site no longer exists".into());
                }
                state["selected"] = json!(title);
            }
            "manage" => {
                state["screen"] = json!("manage");
                state["filter"] = json!("");
            }
            "search" => state["screen"] = Value::Null,
            "edit" => return Ok(form(state, &saved, value)),
            "save" => {
                let fields = &payload["formValues"];
                let title = text(fields, "title").trim();
                let url = text(fields, "url").trim();
                if title.is_empty() || title.len() > 128 || title.chars().any(char::is_control) {
                    return Err("Enter a site title up to 128 bytes".into());
                }
                if url.len() > 2048 || fill(url, "example").is_none() {
                    return Err("Enter a valid HTTP or HTTPS URL template containing {} in the path, query, or fragment".into());
                }
                let is_default = fields["default"] == true;
                modify(
                    ctx,
                    value,
                    Some(Site {
                        title: title.into(),
                        url: url.into(),
                    }),
                    is_default,
                )
                .await?;
                if is_default || state["selected"] == value {
                    state["selected"] = json!(title);
                }
                saved = decode(&sdk::read_store(ctx, STORE).await?)?;
                state["screen"] = json!("manage");
            }
            "delete" => {
                if !confirm(ctx, &format!("Delete {value}?"), "Delete").await? {
                    return Ok(sdk::unchanged());
                }
                modify(ctx, value, None, false).await?;
                saved = decode(&sdk::read_store(ctx, STORE).await?)?;
                state["screen"] = json!("manage");
            }
            _ => return Err("Unknown website search action".into()),
        },
        _ => {}
    }
    if state["screen"] == "manage" {
        return Ok(manager(state, &saved));
    }
    let site = saved
        .items
        .iter()
        .find(|site| site.title == state["selected"].as_str().unwrap_or_default())
        .or_else(|| {
            saved
                .items
                .iter()
                .find(|site| Some(site.title.as_str()) == saved.default.as_deref())
        })
        .or_else(|| saved.items.first());
    let query = text(state, "query").to_owned();
    let provider = prefs["searchSuggestionsProvider"].as_str().unwrap_or("ddg");
    let parts = bang(site, &query, prefs["interpretDdgBangs"] == true);
    let suggest_for = parts.map_or(query.as_str(), |(_, term)| term);
    let suggestions = if !suggest_for.is_empty()
        && site.is_some()
        && web::likely_url(&query).is_none()
        && !web::explicit_scheme(&query)
    {
        fetch(provider, suggest_for).await
    } else {
        Ok(vec![])
    };
    Ok(render_search(
        state,
        &saved,
        site,
        &query,
        parts,
        suggestions,
    ))
}

fn render_search(
    state: &mut Value,
    saved: &SavedSites,
    site: Option<&Site>,
    query: &str,
    bang: Option<(&str, &str)>,
    suggestions: Result<Vec<String>, String>,
) -> Value {
    let mut view = View::default();
    let manage = view.action("Manage Sites", "manage", "");
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut primary = None;
    let fallback = suggestions.as_deref().unwrap_or_default();
    let terms = std::iter::once(query.to_owned()).chain(
        fallback
            .iter()
            .map(|term| bang.map_or_else(|| term.clone(), |(bang, _)| format!("{bang} {term}"))),
    );
    for term in terms.filter(|term| !term.is_empty() && validate_query(term).is_ok()) {
        if !seen.insert(term.to_lowercase()) {
            continue;
        }
        let id = format!("term-{}", rows.len());
        let mut actions = vec![manage.clone()];
        if let Some(url) = search_url(site, &term) {
            let title = if web::likely_url(&term).is_some() {
                "Open URL".to_owned()
            } else {
                format!(
                    "Search on {}",
                    site.expect("template requires a site").title
                )
            };
            let open = view.action(&title, "open", url.as_str());
            primary.get_or_insert_with(|| open.clone());
            actions.insert(0, open);
        }
        rows.push(row("List", &id, &term, "", actions));
    }
    if let Err(message) = suggestions {
        rows.push(row(
            "List",
            "provider-status",
            "Suggestions unavailable",
            &message,
            vec![manage.clone()],
        ));
    }
    if rows.is_empty() {
        rows.push(empty(
            "List",
            if site.is_some() {
                "Enter search text"
            } else {
                "Add a website in Manage Sites"
            },
        ));
    }
    let mut props = list_props(TITLE, query);
    let select = view.callback("select", "");
    let options = saved
        .items
        .iter()
        .map(|site| {
            node(
                "List.Dropdown.Item",
                json!({"value":site.title,"title":site.title}),
                vec![],
            )
        })
        .collect();
    props["searchBarAccessory"] = node(
        "List.Dropdown",
        json!({"actionId":select,"tooltip":"Search site",
        "value":site.map(|s|s.title.as_str())}),
        options,
    );
    let mut global = primary.into_iter().collect::<Vec<_>>();
    global.push(manage);
    props["actionIds"] = json!(global);
    view.finish(state, TITLE, node("List", props, rows))
}

fn manager(state: &mut Value, saved: &SavedSites) -> Value {
    let mut view = View::default();
    let back = view.action("Back to Search", "search", "");
    let add = view.action("Add New Site", "edit", "");
    let query = text(state, "filter");
    let needle = query.to_lowercase();
    let mut rows: Vec<Value> = saved
        .items
        .iter()
        .enumerate()
        .filter(|(_, site)| site.title.to_lowercase().contains(&needle))
        .map(|(index, site)| {
            let edit = view.action("Edit Site", "edit", &site.title);
            let delete = view.action("Delete Site", "delete", &site.title);
            let mut item = row(
                "List",
                &format!("site-{index}"),
                &site.title,
                &site.url,
                vec![edit, add.clone(), delete, back.clone()],
            );
            if saved.default.as_deref() == Some(&site.title) {
                item["props"]["accessories"] = json!([{"text":"Default site"}]);
            }
            item
        })
        .collect();
    if rows.is_empty() {
        rows.push(empty("List", "No matching saved sites"));
    }
    let mut props = list_props("Filter saved sites", query);
    props["navigationTitle"] = json!("Manage Sites");
    props["backActionId"] = json!(back);
    props["actionIds"] = json!([add, back]);
    view.finish(state, "Manage Sites", node("List", props, rows))
}

fn form(state: &mut Value, saved: &SavedSites, name: &str) -> Value {
    state["screen"] = json!("edit");
    let mut view = View::default();
    let site = saved.items.iter().find(|site| site.title == name);
    let title = if site.is_some() {
        "Edit Site"
    } else {
        "Add New Site"
    };
    let back = view.action("Back to Manage Sites", "manage", "");
    let save = view.action("Save", "save", name);
    let mut ids = vec![back.clone()];
    if let Some(site) = site {
        ids.insert(0, view.action("Delete Site", "delete", &site.title));
    }
    let fields = vec![
        node(
            "Form.TextField",
            json!({"id":"title","title":"Title","value":site.map(|s|s.title.as_str()).unwrap_or_default()}),
            vec![],
        ),
        node(
            "Form.TextField",
            json!({"id":"url","title":"URL Template","placeholder":"https://example.com/search?q={}",
            "value":site.map(|s|s.url.as_str()).unwrap_or_default()}),
            vec![],
        ),
        node(
            "Form.Checkbox",
            json!({"id":"default","title":"Default Site","label":"Make this the default site",
            "value":saved.default.as_deref()==Some(name)}),
            vec![],
        ),
    ];
    view.finish(state,title,node("Form",json!({"navigationTitle":title,"submitActionId":save,"actionIds":ids,"backActionId":back}),fields))
}
