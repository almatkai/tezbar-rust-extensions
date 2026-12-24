//! Binge Clock: how long it takes to watch a whole series or a film.
//!
//! Since 2026 the service answers searches only for signed-in members (HTTP 401). The command
//! says so. It works again as soon as the service answers without an account.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://www.bingeclock.com";
const MEMBERS_ONLY: &str = "Binge Clock now answers searches only for signed-in members, and apps cannot sign in. You can still search on its website.";

#[derive(Debug, PartialEq)]
struct Title {
    name: String,
    link: String,
    image: String,
    show: bool,
    /// Days, hours and minutes, as the service counts them.
    time: [i64; 3],
    years: String,
    episodes: i64,
}

fn title(item: &Value) -> Option<Title> {
    let show = match ui::text(item, "media_type") {
        "show" => true,
        "film" => false,
        _ => return None,
    };
    let slug = shared::show(&item["urlname"]);
    let name = shared::unescape(&shared::show(&item["title"]));
    if slug.is_empty() || name.is_empty() {
        return None;
    }
    let count = |key: &str| shared::int(&item[key]).filter(|n| (0..1_000_000).contains(n)).unwrap_or(0);
    let kind = if show { "shows" } else { "films" };
    let picture = shared::show(&item["pic_name"]);
    let image = if item["haspic"] == "y" && !picture.is_empty() {
        let file = sdk::encode_component(&picture);
        shared::picture(&json!(format!("https://background-images-{kind}-hero.nyc3.cdn.digitaloceanspaces.com/background-images-{kind}-hero/{file}.webp")))
    } else {
        String::new()
    };
    let year = |key: &str| Some(count(key)).filter(|n| *n > 0).or(Some(count("year")).filter(|n| *n > 0));
    let years = match (year("from_year"), year("to_year")) {
        (Some(from), Some(to)) if from != to => format!("{from}–{to}"),
        (Some(year), _) | (None, Some(year)) => year.to_string(),
        _ => String::new(),
    };
    let path = if show { "s" } else { "film/title" };
    Some(Title {
        name,
        link: format!("{SITE}/{path}/{}/", sdk::encode_component(&slug)),
        image,
        show,
        time: [count("how_long_day"), count("how_long_hour"), count("how_long_minute")],
        years,
        episodes: count("episodes"),
    })
}

fn minutes(time: [i64; 3]) -> i64 {
    (time[0] * 24 + time[1]) * 60 + time[2]
}

fn short(time: [i64; 3]) -> String {
    let parts: Vec<String> = time.iter().zip(["d", "h", "m"]).filter(|(n, _)| **n > 0).map(|(n, unit)| format!("{n}{unit}")).collect();
    if parts.is_empty() { "Unknown".into() } else { parts.join(" ") }
}

fn long(time: [i64; 3]) -> String {
    let parts: Vec<String> = time
        .iter()
        .zip(["day", "hour", "minute"])
        .filter(|(n, _)| **n > 0)
        .map(|(n, unit)| format!("{n} {unit}{}", if *n == 1 { "" } else { "s" }))
        .collect();
    if parts.is_empty() { "unknown".into() } else { parts.join(", ") }
}

const FILTERS: [(&str, &str); 3] = [("all", "All"), ("show", "TV Shows"), ("film", "Movies")];

async fn draw(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let saved = shared::choices(ctx).await;
    let filter = Some(ui::text(&saved, "mediaFilter")).filter(|f| FILTERS.iter().any(|(known, _)| known == f)).unwrap_or("all");
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Type", filter, "mediaFilter", Value::Null, &FILTERS);
    if query.chars().count() < 2 {
        return Ok(shared::notice(state, view, "Search for a movie or TV show", "Type at least two characters", &[], Some(menu)));
    }
    let url = format!("{SITE}/api/search_new/{}", sdk::encode_component(&query));
    let load = async {
        let reply = web::Request::get(&url).send().await?;
        if matches!(reply.status, 401 | 403) { Err(MEMBERS_ONLY.into()) } else { reply.success()?.json() }
    };
    let data = match shared::cached(&url, fresh, load).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not search Binge Clock", &reason, SITE)),
    };
    let grid = ui::text(&saved, "layout") == "grid";
    let panel = saved["isShowingDetail"] != false;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let toggle_layout = view.action(if grid { "Show as List" } else { "Show as Grid" }, "layout", if grid { "list" } else { "grid" });
    let toggle_panel = view.action(if panel { "Hide Details" } else { "Show Details" }, "isShowingDetail", !panel);
    let all: Vec<Title> = shared::list(&data["results"]).iter().filter_map(title).take(100).collect();
    let mut rows = vec![];
    for (index, item) in all.iter().enumerate().filter(|(_, item)| filter == "all" || item.show == (filter == "show")) {
        let mut actions = vec![
            view.action("Open in Browser", "open", item.link.as_str()),
            view.action("Copy Watch Time", "copy", format!("{}: {}", item.name, long(item.time))),
            view.action("Copy Link", "copy", item.link.as_str()),
        ];
        if !grid {
            actions.push(toggle_panel.clone());
        }
        actions.push(toggle_layout.clone());
        let (key, glyph) = (format!("title-{index}"), if item.show { "📺" } else { "🎬" });
        if grid {
            let subtitle = [item.years.as_str(), &short(item.time)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
            rows.push(shared::tile(&key, &item.name, &subtitle, &item.image, glyph, &actions));
            continue;
        }
        let icon = if item.image.is_empty() { glyph } else { &item.image };
        let subtitle = if panel { String::new() } else { short(item.time) };
        let mut row = shared::row(&key, &item.name, &subtitle, icon, std::slice::from_ref(&item.years), &actions);
        if panel {
            let total = minutes(item.time);
            let text = format!("{}# {}\n\n**{}**\n", shared::figure(&item.image), ui::escape_markdown(&item.name), long(item.time));
            let known = |n: i64, text: String| if n > 0 { text } else { String::new() };
            let facts = [
                ("Type", if item.show { "TV show" } else { "Movie" }.to_owned()),
                ("Years", item.years.clone()),
                ("Episodes", known(item.episodes, shared::thousands(item.episodes))),
                ("In minutes", known(total, shared::thousands(total))),
                ("In hours", known(total, format!("{:.1}", total as f64 / 60.0))),
            ];
            let mut side = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
            side["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), shared::labels("List.Item.Detail", &facts));
            row["children"] = json!([side]);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        let (title, text) = if all.is_empty() { ("No results", "Try another title") } else { ("Nothing of this type", "Choose another type or title") };
        return Ok(shared::notice(state, view, title, text, &[refresh, toggle_layout], Some(menu)));
    }
    let heading = format!("Results for “{query}”");
    let props = json!({"searchBarPlaceholder": "Movie or TV show", "searchBarAccessory": menu});
    let root = if grid {
        let mut props = props;
        props["columns"] = json!(3);
        props["aspectRatio"] = json!("4/3");
        ui::node("Grid", props, vec![ui::node("Grid.Section", json!({"title": heading}), rows)])
    } else {
        let mut props = props;
        props["isShowingDetail"] = json!(panel);
        ui::node("List", props, vec![ui::section(&heading, rows)])
    };
    Ok(shared::finish(state, view, "Binge Clock", root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "layout" => shared::choose(ctx, "layout", data).await?,
                "isShowingDetail" => shared::choose(ctx, "isShowingDetail", data).await?,
                _ => shared::choose(ctx, "mediaFilter", json!(shared::chosen(payload))).await?,
            };
            false
        }
    };
    draw(ctx, state, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_read_from_mixed_types() {
        let item = title(&json!({
            "media_type": "show", "title": "Grey&#39;s &amp; Co", "urlname": "greys co", "haspic": "y", "pic_name": "greys",
            "how_long_day": "1,012", "how_long_hour": 5, "how_long_minute": "", "from_year": "2005", "to_year": 2024.0, "episodes": "1,430",
        }))
        .unwrap();
        assert_eq!((item.name.as_str(), item.link.as_str()), ("Grey's & Co", "https://www.bingeclock.com/s/greys%20co/"));
        assert_eq!((item.time, item.years.as_str(), item.episodes), ([1012, 5, 0], "2005–2024", 1430));
        assert!(item.image.ends_with("/greys.webp"));
        assert_eq!(title(&json!({"media_type": "person", "title": "x", "urlname": "x"})), None);
        assert_eq!(title(&json!({"media_type": "film"})), None);
    }

    #[test]
    fn times_are_written_out() {
        assert_eq!((short([1, 0, 5]), long([1, 0, 5])), ("1d 5m".into(), "1 day, 5 minutes".into()));
        assert_eq!((short([0, 0, 0]), long([0, 2, 1])), ("Unknown".into(), "2 hours, 1 minute".into()));
        assert_eq!(minutes([1, 1, 1]), 1501);
    }
}
