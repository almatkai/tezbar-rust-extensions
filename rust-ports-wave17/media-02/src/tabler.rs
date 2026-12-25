//! Tabler: search the Tabler icons, copy or save them.
use crate::shared::{self, cached, change_top, list, query, show, top, wanted, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://tabler.io/api/icons";
const PICTURES: &str = "https://raw.githubusercontent.com/tabler/tabler-icons/master/icons";
const STYLES: [(&str, &str); 3] = [("all", "All Styles"), ("outline", "Outline"), ("filled", "Filled")];
const MOST_PAGES: i64 = 60;

/// Names are used in addresses and file names, so nothing else than a plain one is accepted.
fn icon_name(icon: &Value) -> Option<&str> {
    icon["name"].as_str().filter(|name| (1..=100).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
}

fn svg<'a>(icon: &'a Value, style: &str) -> Option<&'a str> {
    icon["styles"][style]["svg"].as_str().filter(|svg| svg.trim_start().starts_with("<svg") && svg.len() <= 200_000)
}

/// "&#xeac1;"
fn character(icon: &Value, style: &str) -> Option<String> {
    let code = icon["styles"][style]["unicode"].as_str()?;
    ((1..=6).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("&#x{code};"))
}

fn address(search: &str, style: &str, page: i64) -> Result<Url, String> {
    let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
    {
        let mut pairs = url.query_pairs_mut();
        if !search.is_empty() {
            pairs.append_pair("search", search);
        }
        if style != "all" {
            pairs.append_pair("style", style);
        }
        pairs.append_pair("page", &page.to_string());
    }
    Ok(url)
}

async fn load(search: &str, style: &str, page: i64, fresh: bool) -> Result<(Vec<Value>, bool), String> {
    let url = address(search, style, page)?;
    let data = cached(url.as_str(), fresh, async {
        let data = web::Request::get(url.as_str()).json().await?;
        if !data["icons"].is_array() {
            return Err("Tabler sent an answer Tezbar could not read".into());
        }
        Ok(data)
    })
    .await?;
    Ok((list(&data["icons"]).to_vec(), data["pagination"]["hasNextPage"] == true && page < MOST_PAGES))
}

/// Actions carry only what identifies the icon; the drawings stay in the cache. A page of 110 icons
/// with several drawings each would otherwise be stored in every view.
fn tile(view: &mut ui::View, icon: &Value, page: i64) -> Option<Value> {
    let name = icon_name(icon)?;
    let (outline, filled) = (svg(icon, "outline").is_some(), svg(icon, "filled").is_some());
    let mut actions = vec![];
    for (style, title, there) in [("outline", "Outline", outline), ("filled", "Filled", filled)] {
        if there {
            let data = json!({"name": name, "style": style, "page": page});
            actions.push(view.action(&format!("Copy {title} SVG"), "copy-svg", data.clone()));
            actions.push(view.action(&format!("Download {title} SVG"), "download", data));
        }
    }
    actions.push(view.action("Copy Name", "copy", name));
    for (style, title) in [("outline", "Outline"), ("filled", "Filled")] {
        if let Some(character) = character(icon, style) {
            actions.push(view.action(&format!("Copy {title} HTML Char"), "copy", character));
        }
    }
    let style = if outline || !filled { "outline" } else { "filled" };
    let subtitle = if outline && filled { "Outline, Filled" } else { "" };
    let content = format!("{PICTURES}/{style}/{name}.svg");
    Some(ui::node("Grid.Item", json!({"id": name, "title": name, "subtitle": subtitle, "content": content, "actionIds": actions}), vec![]))
}

async fn draw(state: &mut Value, fresh: bool) -> CoreResult {
    let (search, style) = (query(state), show(&top(state)["style"]));
    let style = STYLES.iter().map(|(value, _)| *value).find(|value| *value == style).unwrap_or("all");
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Style", style, "set", json!({"$": "style", "pages": 1}), &STYLES);
    let (mut tiles, mut seen, mut more, mut loaded, mut problem) = (vec![], std::collections::HashSet::new(), true, 0, None);
    for page in 1..=wanted(state).clamp(1, MOST_PAGES) {
        match load(&search, style, page, fresh).await {
            Ok((icons, next)) => {
                for icon in &icons {
                    if icon_name(icon).is_some_and(|name| seen.insert(name.to_owned())) {
                        tiles.extend(tile(&mut view, icon, page));
                    }
                }
                (loaded, more) = (page, next);
            }
            Err(reason) if page == 1 => return Ok(shared::failed(state, view, "The icons could not be loaded", &reason, Some(menu))),
            Err(reason) => {
                problem = Some(reason);
                break;
            }
        }
        if !more {
            break;
        }
    }
    if tiles.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        return Ok(shared::notice(state, view, "No icons found", "Try another word or another style.", &[refresh], Some(menu)));
    }
    change_top(state, &json!({"pages": loaded}));
    let props = json!({"columns": 8, "searchBarAccessory": menu, "searchBarPlaceholder": "Search icons", "pagination": {"hasMore": more}});
    let mut reply = shared::finish(state, view, "Tabler Icons", ui::node("Grid", props, tiles));
    if let Some(reason) = problem {
        reply["effects"] = ui::toast("Could not load more", &reason, false)["effects"].clone();
    }
    Ok(reply)
}

/// The drawing an action refers to.
async fn drawing(state: &Value, data: &Value) -> Result<String, String> {
    let page = shared::int(&data["page"]).unwrap_or(1);
    let (search, style) = (query(state), show(&top(state)["style"]));
    let (icons, _) = load(&search, &style, page, false).await?;
    icons
        .iter()
        .find(|icon| icon["name"] == data["name"])
        .and_then(|icon| svg(icon, ui::text(data, "style")))
        .map(str::to_owned)
        .ok_or_else(|| "That icon is no longer in the list".into())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": "", "style": "all", "pages": 1})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            let svg = drawing(state, &data).await?;
            if verb == "copy-svg" {
                return ui::copy_text(ctx, &svg, "SVG copied").await;
            }
            let path = shared::save(ui::text(&data, "name"), "svg", svg.into_bytes()).await?;
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // The file is there even when the folder cannot be shown.
            let _ = shared::reveal(ctx, &path).await;
            return Ok(ui::toast("Downloaded", &name, true));
        }
    };
    draw(state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_icons_are_accepted() {
        assert_eq!(icon_name(&json!({"name": "home-2"})), Some("home-2"));
        for bad in [json!("../x"), json!("a/b"), json!(""), json!("дом"), json!(null), json!("a".repeat(101))] {
            assert_eq!(icon_name(&json!({"name": bad})), None);
        }
        let icon = json!({"styles": {"outline": {"unicode": "eac1", "svg": "<svg></svg>"}, "filled": {"unicode": "x;<b>", "svg": "no"}}});
        assert_eq!((character(&icon, "outline").as_deref(), character(&icon, "filled")), (Some("&#xeac1;"), None));
        assert_eq!((svg(&icon, "outline"), svg(&icon, "filled"), svg(&json!(null), "outline")), (Some("<svg></svg>"), None, None));
    }

    #[test]
    fn the_address_leaves_out_what_is_not_set() {
        assert_eq!(address("", "all", 1).unwrap().query(), Some("page=1"));
        assert_eq!(address("a&b дом", "filled", 2).unwrap().query(), Some("search=a%26b+%D0%B4%D0%BE%D0%BC&style=filled&page=2"));
    }
}
