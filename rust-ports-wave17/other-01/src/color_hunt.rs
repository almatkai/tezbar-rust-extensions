//! Color Hunt: browse the palettes of colorhunt.co, filter them by tag and keep favorites here.
use crate::kit::{self, array, copy, refresh, text, After, App, Fault, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::fmt::Write;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://colorhunt.co";
const STORE: &str = "favorites";
/// How many palettes one list holds at most.
const MOST: usize = 400;
const SORTS: [(&str, &str); 6] = [
    ("new", "New"),
    ("random", "Random"),
    ("favorite", "My Favorites"),
    ("popular-month", "Popular This Month"),
    ("popular-year", "Popular This Year"),
    ("popular-all", "Popular of All Time"),
];
/// The tags the site knows.
const COLORS: &str = "blue teal mint green sage yellow beige brown orange peach red maroon pink purple navy black grey white";
const COLLECTIONS: &str = "pastel vintage retro neon gold light dark warm cold summer fall winter spring happy nature earth night space \
                           rainbow gradient sunset sky sea kids skin food cream coffee wedding christmas halloween";

struct ColorHunt;

/// The four colors of a palette code, or `None` if it is not one.
fn colors(code: &str) -> Option<[&str; 4]> {
    let fine = code.len() == 24 && code.bytes().all(|b| b.is_ascii_hexdigit());
    fine.then(|| [&code[..6], &code[6..12], &code[12..18], &code[18..]])
}

fn rgb(hex: &str) -> String {
    let part = |at: usize| hex.get(at..at + 2).and_then(|two| u8::from_str_radix(two, 16).ok()).unwrap_or_default();
    format!("rgb({}, {}, {})", part(0), part(2), part(4))
}

/// The palette as stripes that get thinner towards the bottom, as an SVG address.
fn picture(code: &str, width: u32, height: u32) -> String {
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 10 14\" preserveAspectRatio=\"none\">");
    for (color, (y, part)) in colors(code).into_iter().flatten().zip([(0, 5), (5, 4), (9, 3), (12, 2)]) {
        // The small overlap hides the seam that rounding would leave.
        let part = if y == 12 { f32::from(part as u8) } else { f32::from(part as u8) + 0.1 };
        let _ = write!(svg, "<rect y=\"{y}\" width=\"10\" height=\"{part}\" fill=\"#{color}\"/>");
    }
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg + "</svg>"))
}

fn feed(sort: &str, tags: &str, step: u64) -> Vec<(String, String)> {
    let (sort, days) = match sort {
        "popular-month" => ("popular", "30"),
        "popular-year" => ("popular", "365"),
        "popular-all" => ("popular", "4000"),
        "random" => ("random", "30"),
        _ => ("new", "30"),
    };
    let fields = [("step", step.to_string()), ("sort", sort.into()), ("tags", tags.into()), ("timeframe", days.into())];
    fields.map(|(name, value)| (name.to_owned(), value)).into()
}

async fn ask(page: &str, fields: Vec<(String, String)>) -> Result<web::Reply, Fault> {
    let request = web::Request::new(reqwest::Method::POST, format!("{SITE}/php/{page}.php")).body(web::Body::Form(fields));
    Ok(request.send().await?.success()?)
}

/// The palettes of a page that are not in `known` yet.
fn fresh(page: &[Value], known: &[Value]) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for item in page {
        let code = text(item, "code").to_lowercase();
        let seen = |row: &&Value| text(row, "code") == code;
        if colors(&code).is_some() && !known.iter().any(|row| seen(&row)) && !found.iter().any(|row| seen(&row)) {
            found.push(json!({"code": code, "likes": kit::id(&item["likes"]), "date": ui::clean_line(text(item, "date"), 60)}));
        }
    }
    found
}

async fn favorites(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    let codes = array(&store["codes"]).iter().filter(|code| code.as_str().is_some_and(|code| colors(code).is_some()));
    Ok(codes.cloned().collect())
}

async fn keep(ctx: &ExtensionContext, code: &str, wanted: bool) -> Result<(), String> {
    let code = json!(colors(code).ok_or("This is not a palette").map(|_| code)?);
    sdk::update_store(ctx, STORE, move |store| {
        let mut codes = array(&store["codes"]).to_vec();
        codes.retain(|known| *known != code);
        if wanted {
            codes.insert(0, code);
        }
        *store = json!({"codes": codes});
        Ok(())
    })
    .await?;
    Ok(())
}

/// The chosen values of a tag field that the site knows.
fn chosen(payload: &Value, field: &str, known: &str) -> Vec<String> {
    let known: Vec<&str> = known.split_whitespace().collect();
    array(&payload["formValues"][field]).iter().filter_map(Value::as_str).filter(|tag| known.contains(tag)).map(str::to_owned).collect()
}

impl ColorHunt {
    async fn load_feed(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["favorites"] = json!(favorites(ctx).await?);
        if screen["sort"] == "favorite" {
            screen["rows"] = array(&screen["favorites"]).iter().map(|code| json!({"code": code, "likes": "", "date": ""})).collect();
            screen["more"] = json!(false);
            return Ok(());
        }
        let step = if screen["appending"] == true { screen["step"].as_u64().unwrap_or_default() + 1 } else { 0 };
        let page = kit::rows(&ask("feed", feed(text(screen, "sort"), &tags(screen).join("-"), step)).await?.json()?)?;
        let known = if screen["appending"] == true { array(&screen["rows"]).to_vec() } else { vec![] };
        let new = fresh(&page, &known);
        // A page without anything new would be asked for again and again.
        screen["more"] = json!(!new.is_empty() && known.len() + new.len() < MOST);
        screen["step"] = json!(step);
        kit::collect(screen, new);
        Ok(())
    }

    fn draw_feed(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let tags = tags(screen);
        let filter = view.action("Filter by Tag", "push", json!({"kind": "tags", "sort": screen["sort"], "tags": tags}));
        let sorts = view.dropdown("Sort by", text(screen, "sort"), "sort", SORTS.into_iter());
        let mine = array(&screen["favorites"]);
        let mut cells = vec![];
        for row in array(&screen["rows"]) {
            let code = text(row, "code");
            let favorite = mine.iter().any(|known| known == code);
            let actions = vec![
                view.action("View Details", "push", json!({"kind": "palette", "code": code, "likes": row["likes"], "date": row["date"]})),
                self.star(view, code, favorite),
                self.like(view, code),
                copy(view, "Copy All Colors", &list_of(code), "Colors copied"),
                view.action("Open on Color Hunt", "open", format!("{SITE}/palette/{code}")),
                filter.clone(),
                again.clone(),
            ];
            let likes = text(row, "likes");
            let title = match (likes.is_empty(), favorite) {
                (true, _) => format!("#{}", code[..6].to_uppercase()),
                (false, true) => format!("❤ {likes} ★"),
                (false, false) => format!("❤ {likes}"),
            };
            let props = json!({
                "id": code, "title": title, "subtitle": text(row, "date"), "content": picture(code, 184, 92),
                "keywords": colors(code).into_iter().flatten().map(str::to_uppercase).collect::<Vec<_>>(), "actionIds": actions,
            });
            cells.push(ui::node("Grid.Item", props, vec![]));
        }
        let children = if cells.is_empty() {
            let (title, body) = match screen["sort"] == "favorite" {
                true => ("No Favorites Yet", "Add a palette to your favorites to find it here."),
                false => ("No Palettes Found", "Color Hunt has no palette with all of these tags."),
            };
            vec![ui::empty("Grid.EmptyView", title, body, &[filter, again])]
        } else {
            let title = if tags.is_empty() { String::new() } else { format!("Tags: {}", tags.join(", ")) };
            vec![ui::node("Grid.Section", json!({"title": title}), cells)]
        };
        let props = json!({
            "columns": 5, "inset": "zero", "searchBarPlaceholder": "Filter by color code", "searchBarAccessory": sorts,
            "pagination": {"hasMore": screen["more"] == true},
        });
        ("Search Palettes".into(), ui::node("Grid", props, children))
    }

    fn draw_tags(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let tags = tags(screen);
        let picker = |id: &str, title: &str, known: &str| {
            let options: Vec<Value> = known.split_whitespace().map(|tag| json!([tag, capital(tag)])).collect();
            let set: Vec<&String> = tags.iter().filter(|tag| known.split_whitespace().any(|known| known == *tag)).collect();
            kit::field("TagPicker", id, title, json!({"options": options, "defaultValue": set}))
        };
        let fields = vec![picker("colors", "Colors", COLORS), picker("collections", "Collections", COLLECTIONS)];
        let actions = vec![view.submit("Show Palettes", "filter", Value::Null), view.action("Clear All Tags", "clear", Value::Null)];
        ("Filter by Tag".into(), kit::form("Filter by Tag", fields, actions))
    }

    fn draw_palette(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let code = text(screen, "code");
        let favorite = screen["favorite"] == true;
        let mut actions = vec![copy(view, "Copy All Colors", &list_of(code), "Colors copied")];
        let mut lines = String::new();
        let mut tags = vec![];
        for color in colors(code).into_iter().flatten() {
            let hex = format!("#{}", color.to_uppercase());
            let _ = write!(lines, "\n- `{hex}` · `{}`", rgb(color));
            tags.push(ui::node("Detail.Metadata.TagList.Item", json!({"text": hex, "color": hex}), vec![]));
        }
        for color in colors(code).into_iter().flatten() {
            let hex = format!("#{}", color.to_uppercase());
            actions.push(copy(view, &format!("Copy {hex}"), &hex, "Color copied"));
        }
        for color in colors(code).into_iter().flatten() {
            actions.push(copy(view, &format!("Copy {}", rgb(color)), &rgb(color), "Color copied"));
        }
        actions.extend([self.star(view, code, favorite), self.like(view, code)]);
        actions.extend([view.action("Open on Color Hunt", "open", format!("{SITE}/palette/{code}")), refresh(view)]);
        let mut markdown = format!("![Palette]({})\n{lines}", picture(code, 475, 350));
        if screen["note"].is_string() {
            let _ = write!(markdown, "\n\n{}", ui::escape_markdown(text(screen, "note")));
        }
        let mut meta = vec![ui::node("Detail.Metadata.TagList", json!({"title": "Colors"}), tags)];
        for (title, value) in [("Tags", text(screen, "tags")), ("Likes", text(screen, "likes")), ("Added", text(screen, "date"))] {
            if !value.is_empty() {
                meta.push(ui::node("Detail.Metadata.Label", json!({"title": title, "text": value}), vec![]));
            }
        }
        let mut root = kit::page(&markdown, actions);
        root["metadata"] = ui::node("Detail.Metadata", json!({}), meta);
        ("Palette".into(), root)
    }

    fn star(&self, view: &mut View, code: &str, favorite: bool) -> String {
        let title = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
        view.action(title, "keep", json!({"code": code, "wanted": !favorite}))
    }

    fn like(&self, view: &mut View, code: &str) -> String {
        view.action("Like on Color Hunt…", "like", json!({"code": code}))
    }
}

fn tags(screen: &Value) -> Vec<String> {
    array(&screen["tags"]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

fn list_of(code: &str) -> String {
    colors(code).into_iter().flatten().map(|color| format!("#{}", color.to_uppercase())).collect::<Vec<_>>().join(", ")
}

impl App for ColorHunt {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "feed", "sort": "new", "tags": []})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "feed" => self.load_feed(ctx, screen).await,
            "palette" => {
                let code = text(screen, "code").to_owned();
                screen["favorite"] = json!(favorites(ctx).await?.iter().any(|known| *known == code));
                let found = async { Ok::<_, Fault>(ask("single", vec![("single".into(), code)]).await?.json()?[0].take()) }.await;
                screen["note"] = Value::Null;
                match found {
                    Ok(about) if about.is_object() => {
                        screen["tags"] = json!(ui::clean_line(text(&about, "tags"), 300).replace(' ', ", "));
                        screen["likes"] = json!(kit::id(&about["likes"]));
                        screen["date"] = json!(ui::clean_line(text(&about, "date"), 60));
                    }
                    // The colors are known without the site, so the page stays useful.
                    Ok(_) => screen["note"] = json!("Color Hunt has no details about this palette."),
                    Err(fault) => screen["note"] = json!(format!("The details could not be loaded. {}", fault.message)),
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "tags" => self.draw_tags(screen, view),
            "palette" => self.draw_palette(screen, view),
            _ => self.draw_feed(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let code = text(&data, "code");
        match verb {
            "sort" => {
                let sort = text(&payload["formValues"], "value");
                let Some((sort, _)) = SORTS.iter().find(|(known, _)| *known == sort) else { return Ok(After::Redraw) };
                if screen["sort"] == *sort {
                    return Ok(After::Redraw);
                }
                *screen = json!({"kind": "feed", "sort": sort, "tags": screen["tags"]});
                Ok(After::Reload)
            }
            "filter" | "clear" => {
                let mut tags = vec![];
                if verb == "filter" {
                    tags = chosen(payload, "colors", COLORS);
                    tags.extend(chosen(payload, "collections", COLLECTIONS));
                }
                // Favorites are only known by their colors, so tags look through the whole site.
                let sort = if screen["sort"] == "favorite" { json!("new") } else { screen["sort"].clone() };
                Ok(After::Swap(json!({"kind": "feed", "sort": sort, "tags": tags}), String::new()))
            }
            "keep" => {
                let wanted = data["wanted"] == true;
                keep(ctx, code, wanted).await?;
                let mine = favorites(ctx).await?;
                screen["favorite"] = json!(wanted);
                screen["favorites"] = json!(mine);
                if screen["sort"] == "favorite" {
                    self.load_feed(ctx, screen).await?;
                }
                Ok(After::Said(if wanted { "Added to favorites" } else { "Removed from favorites" }.into()))
            }
            "like" => {
                colors(code).ok_or("This is not a palette")?;
                let sure = kit::confirm(ctx, "Like this palette on Color Hunt?", "Tezbar tells colorhunt.co that you like it. The site has no way to take that back.", "Like").await?;
                if !sure {
                    return Ok(After::Redraw);
                }
                ask("like", vec![("code".into(), code.to_owned())]).await?;
                keep(ctx, code, true).await?;
                screen["favorite"] = json!(true);
                screen["favorites"] = json!(favorites(ctx).await?);
                Ok(After::Said("Liked and added to favorites".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&ColorHunt, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "157a7a0b43520f1c38fa932c";

    #[test]
    fn a_code_is_four_colors() {
        assert_eq!(colors(CODE), Some(["157a7a", "0b4352", "0f1c38", "fa932c"]));
        for bad in ["", "157a7a", "157a7a0b43520f1c38fa932g", "ééééééééééééé", "157a7a0b43520f1c38fa932c0"] {
            assert_eq!(colors(bad), None, "{bad}");
        }
        assert_eq!(rgb("fa932c"), "rgb(250, 147, 44)");
        assert_eq!(list_of(CODE), "#157A7A, #0B4352, #0F1C38, #FA932C");
    }

    #[test]
    fn the_picture_has_a_stripe_for_each_color() {
        let data = picture(CODE, 10, 14);
        let svg = STANDARD.decode(data.trim_start_matches("data:image/svg+xml;base64,")).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert_eq!(svg.matches("<rect").count(), 4, "{svg}");
        assert!(svg.ends_with("height=\"2\" fill=\"#fa932c\"/></svg>"), "{svg}");
        assert_eq!(String::from_utf8(STANDARD.decode(&picture("<x>", 1, 1)[26..]).unwrap()).unwrap().matches("rect").count(), 0);
    }

    #[test]
    fn repeats_and_odd_rows_are_left_out() {
        let page = [json!({"code": CODE.to_uppercase(), "likes": 3}), json!({"code": CODE}), json!({"code": "x"}), json!(1)];
        assert_eq!(fresh(&page, &[]), [json!({"code": CODE, "likes": "3", "date": ""})]);
        assert!(fresh(&page, &[json!({"code": CODE})]).is_empty());
    }

    #[test]
    fn only_known_tags_are_sent() {
        let payload = json!({"formValues": {"colors": ["blue", "x&y=1"], "collections": "pastel"}});
        assert_eq!(chosen(&payload, "colors", COLORS), ["blue"]);
        assert!(chosen(&payload, "collections", COLLECTIONS).is_empty());
        assert_eq!(COLLECTIONS.split_whitespace().count(), 31);
        assert_eq!(feed("popular-year", "blue", 2)[3].1, "365");
    }
}
