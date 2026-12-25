//! LEGO Bricks: colors, minifigures, sets and parts from the Rebrickable catalog.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const API: &str = "https://rebrickable.com/api/v3/lego";
const SERVICE: &str = "Rebrickable";
const NO_PICTURE: &str = "https://rebrickable.com/static/img/nil.png";
const NO_FIGURE: &str = "https://rebrickable.com/static/img/nil_mf.jpg";
/// Rows a list may grow to.
const MOST_ROWS: usize = 1000;

/// The address of a page. Pages count from 1.
fn address(kind: &str, query: &str, page: u64) -> String {
    let search = sdk::encode_component(query.trim());
    match kind {
        // There are a few hundred colors, so one answer holds all of them.
        "colors" => format!("{API}/colors/?page_size=1000"),
        "latest-sets" => format!("{API}/sets/?ordering=-year&search={search}&page={page}"),
        _ => format!("{API}/{kind}/?search={search}&page={page}"),
    }
}

/// Keeps of an entry what the lists show.
fn entry(kind: &str, raw: &Value) -> Value {
    let text = |key: &str| kit::show(&raw[key]);
    let picture = |key: &str, fallback: &str| raw[key].as_str().and_then(web::safe_link).filter(|url| url.starts_with("https://")).unwrap_or_else(|| fallback.into());
    match kind {
        "colors" => json!({"name": text("name"), "rgb": text("rgb")}),
        "minifigs" => json!({
            "id": text("set_num"), "name": text("name"), "line": format!("{} parts", text("num_parts")),
            "picture": picture("set_img_url", NO_FIGURE), "link": raw["set_url"],
        }),
        "parts" => json!({"id": text("part_num"), "name": text("name"), "line": text("part_num"), "picture": picture("part_img_url", NO_PICTURE), "link": raw["part_url"]}),
        _ => json!({
            "id": text("set_num"), "name": text("name"), "year": text("year"), "parts": text("num_parts"),
            "picture": picture("set_img_url", NO_PICTURE), "link": raw["set_url"],
        }),
    }
}

/// "#05131D", when it really is a color.
fn color(rgb: &str) -> Option<String> {
    let hex = rgb.trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("#{hex}"))
}

fn judge(reply: &web::Reply) -> Result<Value, Fault> {
    if matches!(reply.status, 401 | 403) {
        let fault = Fault::setup("API Key Not Accepted", "Rebrickable does not know this key. Copy it again into the extension settings.");
        return Err(fault.link("Open Rebrickable API Page", "https://rebrickable.com/api/"));
    }
    kit::judge(reply, SERVICE)
}

struct Lego;

impl Lego {
    fn colors(&self, screen: &Value, view: &mut View) -> (Vec<Value>, bool) {
        let (found, more) = kit::visible(screen, kit::array(&screen["items"]).iter(), |item| kit::text(item, "name").to_owned());
        let mut tiles = vec![];
        for (index, item) in found.into_iter().enumerate() {
            let rgb = kit::text(item, "rgb");
            let content = color(rgb).map_or(json!(NO_PICTURE), |hex| json!({"color": hex}));
            let actions = vec![kit::copy(view, "Copy Color", rgb, "Color copied"), kit::refresh(view)];
            tiles.push(kit::tile(&index.to_string(), kit::text(item, "name"), rgb, content, actions));
        }
        (tiles, more)
    }

    fn pictures(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut tiles = vec![];
        for (index, item) in kit::array(&screen["items"]).iter().enumerate() {
            let mut actions = vec![];
            if let Some(link) = item["link"].as_str() {
                actions.push(kit::open(view, "Open in Browser", link));
            }
            actions.push(kit::refresh(view));
            let id = format!("{index}-{}", kit::text(item, "id"));
            tiles.push(kit::tile(&id, kit::text(item, "name"), kit::text(item, "line"), item["picture"].clone(), actions));
        }
        tiles
    }

    fn sets(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let mut rows = vec![];
        for (index, set) in kit::array(&screen["items"]).iter().enumerate() {
            let (number, name, year) = (kit::text(set, "id"), kit::text(set, "name"), kit::text(set, "year"));
            let mut actions = vec![];
            if let Some(link) = set["link"].as_str() {
                actions.push(kit::open(view, "View on Rebrickable", link));
            }
            actions.push(kit::refresh(view));
            let id = format!("{index}-{number}");
            let mut row = Row { id: &id, title: name, subtitle: "", icon: set["picture"].clone(), extras: vec![year.into()], actions }.build();
            let facts = vec![
                Fact::Label("Name", name.into()),
                Fact::Label("Release year", year.into()),
                Fact::Label("Num. of parts", kit::text(set, "parts").into()),
                Fact::Label("Set number", number.into()),
            ];
            kit::aside(&mut row, &kit::picture(kit::text(set, "picture")), facts);
            rows.push(row);
        }
        rows
    }
}

impl App for Lego {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": command, "search": if command == "colors" { "here" } else { "remote" }, "grid": !command.ends_with("sets")})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let key = kit::key(payload, "apiKey").ok_or_else(|| {
            let fault = Fault::setup("API Key Missing", "Create a free key on the Rebrickable API page and enter it in the extension settings.");
            fault.link("Open Rebrickable API Page", "https://rebrickable.com/api/")
        })?;
        let kind = kit::text(screen, "kind").to_owned();
        let appending = screen["appending"] == true;
        let page = if appending { screen["page"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let request = web::Request::get(address(&kind, kit::text(screen, "query"), page)).header("Authorization", format!("key {key}")).header("Accept", "application/json");
        let reply = request.send().await?;
        let answer = judge(&reply)?;
        let new = answer["results"].as_array().ok_or_else(|| kit::unreadable(SERVICE))?;
        let mut items = if appending { kit::array(&screen["items"]).to_vec() } else { vec![] };
        items.extend(new.iter().map(|raw| entry(&kind, raw)));
        screen["more"] = json!(kind != "colors" && answer["next"].is_string() && items.len() < MOST_ROWS);
        screen["page"] = json!(page);
        screen["items"] = Value::Array(items);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        let (title, search, columns) = match kind {
            "colors" => ("LEGO Colors", "Search for LEGO Colors...", 7),
            "minifigs" => ("LEGO Minifigures", "Search for LEGO Minifigures...", 5),
            "parts" => ("LEGO Parts", "Search for LEGO parts...", 5),
            "latest-sets" => ("Latest LEGO Sets", "Search for LEGO Sets...", 0),
            _ => ("LEGO Sets", "Search for LEGO Sets...", 0),
        };
        let (mut rows, more) = match kind {
            "colors" => self.colors(screen, view),
            "minifigs" | "parts" => (self.pictures(screen, view), screen["more"] == true),
            _ => (self.sets(screen, view), screen["more"] == true),
        };
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "Nothing Found", "Rebrickable has nothing with this name. Try fewer words.", &[]));
        }
        let props = kit::props(screen, search, more);
        let props = if columns > 0 { kit::also(props, "columns", columns) } else { kit::also(props, "isShowingDetail", true) };
        (title.into(), kit::collection(screen, rows, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Lego, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_hold_the_query() {
        assert!(address("sets", " замок & 🏰 ", 3).ends_with("/sets/?search=%D0%B7%D0%B0%D0%BC%D0%BE%D0%BA%20%26%20%F0%9F%8F%B0&page=3"));
        assert!(address("latest-sets", "", 1).contains("ordering=-year&search=&page=1"));
    }

    #[test]
    fn entries_tolerate_gaps() {
        let set = entry("sets", &json!({"set_num": "001-1", "year": 1965, "num_parts": 43, "set_img_url": "http://e.org/a.jpg"}));
        assert_eq!((&set["year"], &set["parts"], &set["picture"]), (&json!("1965"), &json!("43"), &json!(NO_PICTURE)));
        assert_eq!(entry("minifigs", &Value::Null)["picture"], NO_FIGURE);
        assert_eq!(entry("parts", &json!({"part_num": "3001", "name": "Кирпич 🧱"}))["line"], "3001");
    }

    #[test]
    fn only_real_colors_are_drawn() {
        assert_eq!((color("05131D").as_deref(), color("#fff"), color("x\"}{"), color("")), (Some("#05131D"), None, None, None));
    }
}
