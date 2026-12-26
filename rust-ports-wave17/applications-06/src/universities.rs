//! Universities: searches the public list of universities by name and shows one on a map.
use crate::kit::{self, array, text, After, App, Call, Fact, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const SHOWN: usize = 300;
const PLACEHOLDER: &str = "Search universities by name";

fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    web::safe_link(&if raw.starts_with("http") { raw.to_owned() } else { format!("http://{raw}") })
}

/// One entry for every name, sorted by country.
fn universities(reply: &Value) -> Option<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut found = vec![];
    for entry in reply.as_array()? {
        let (name, country) = (ui::clean_line(text(entry, "name"), 300), ui::clean_line(text(entry, "country"), 100));
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        let pages: Vec<String> = array(&entry["web_pages"]).iter().filter_map(|page| address(page.as_str()?)).take(5).collect();
        found.push(json!({"name": name, "country": country, "pages": pages}));
    }
    // The order within a country stays as it was.
    found.sort_by_cached_key(|one| text(one, "country").to_lowercase());
    Some(found)
}

/// A map with the university in its middle, as a data address. The key stays out of the page.
async fn map(call: Call<'_>, name: &str, country: &str) -> Result<String, Fault> {
    const GEOAPIFY: &str = "Geoapify";
    let key = kit::key(call.preferences(), "apiKey", "Geoapify API key")?;
    let place = format!("{name}, {country}");
    let url = kit::address("https://api.geoapify.com/v1/geocode/search", &[("text", &place), ("format", "json"), ("limit", "1"), ("apiKey", &key)]);
    let reply = kit::judge(kit::read(|| Request::get(&url)).await?, GEOAPIFY)?;
    let found = &reply["results"][0];
    let (Some(lon), Some(lat)) = (found["lon"].as_f64(), found["lat"].as_f64()) else {
        return Err(Fault::titled("No Place Found", "Geoapify does not know where this university is."));
    };
    let marker = format!("lonlat:{lon},{lat};type:material;color:#ffbd03;size:large;icon:graduation-cap;icontype:awesome");
    let options = [("style", "osm-bright"), ("scaleFactor", "2"), ("zoom", "12.5"), ("width", "600"), ("height", "300"), ("marker", &marker), ("apiKey", &key)];
    let url = kit::address("https://maps.geoapify.com/v1/staticmap", &options);
    let picture = kit::accepted(kit::read(|| Request::get(&url).limit(1_200_000)).await?, GEOAPIFY)?.body;
    let kind = match picture.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, ..] => "jpeg",
        _ => return Err(kit::unreadable(GEOAPIFY)),
    };
    Ok(format!("data:image/{kind};base64,{}", STANDARD.encode(picture)))
}

struct Universities;

impl App for Universities {
    fn home(&self, _call: Call) -> Value {
        json!({"server": true, "query": ""})
    }

    async fn load(&self, _call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        screen["map"] = Value::Null;
        if query.is_empty() {
            screen["found"] = json!([]);
            return Ok(());
        }
        let url = kit::address("https://universities.hipolabs.com/search", &[("name", &query)]);
        let service = "The university list";
        let reply = kit::judge(kit::read(|| Request::get(&url)).await?, service)?;
        screen["found"] = json!(universities(&reply).ok_or_else(|| kit::unreadable(service))?);
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let details = screen["details"] == true;
        let found = array(&screen["found"]);
        let refresh = kit::refresh(view, "Refresh");
        let mut countries: BTreeMap<usize, (&str, Vec<Value>)> = BTreeMap::new();
        let mut last = None;
        for (index, one) in found.iter().take(SHOWN).enumerate() {
            let (name, country) = (text(one, "name"), text(one, "country"));
            let pages: Vec<&str> = array(&one["pages"]).iter().filter_map(Value::as_str).collect();
            let shown = screen["map"]["name"] == name;
            let mut actions = vec![];
            if let Some(page) = pages.first() {
                actions.push(view.action("Open Website", "open", *page));
            }
            let place = json!({"name": name, "country": country});
            if details && !shown {
                actions.push(view.action("Show on Map", "map", place.clone()));
            }
            actions.push(view.action("Toggle Details", "details", place));
            actions.push(refresh.clone());
            let accessories = if details { vec![] } else { vec![kit::note(pages.first().copied().unwrap_or_default())] };
            let mut item = Row { id: &format!("university-{index}"), title: name, icon: json!("🎓"), accessories, actions, ..Row::default() }.build();
            if details {
                let picture = if shown { format!("\n\n![Map]({})", text(&screen["map"], "picture")) } else { String::new() };
                let mut facts = vec![Fact::label("Country", country)];
                let title = if pages.len() > 1 { "Websites" } else { "Website" };
                facts.extend(pages.iter().enumerate().map(|(index, page)| Fact::link(if index == 0 { title } else { "" }, page, *page)));
                kit::aside(&mut item, &format!("# {}{picture}", ui::escape_markdown(name)), facts);
            }
            // The list is sorted by country, so a section ends where the next country begins.
            if last.is_none_or(|(known, _)| known != country) {
                last = Some((country, index));
            }
            let start = last.map_or(index, |(_, start)| start);
            countries.entry(start).or_insert_with(|| (country, vec![])).1.push(item);
        }
        let children = if countries.is_empty() {
            let (title, hint) = if query.trim().is_empty() { ("Search for a University", "Type a name or a part of it.") } else { ("No Results", "Try another name. The list has names in English and in the language of the country.") };
            vec![ui::empty("List.EmptyView", title, hint, &[refresh])]
        } else {
            countries.into_values().map(|(country, rows)| ui::section(if country.is_empty() { "Other" } else { country }, rows)).collect()
        };
        let mut props = kit::searching(query, PLACEHOLDER);
        props["isShowingDetail"] = json!(details && !found.is_empty());
        let title = if found.len() > SHOWN { format!("The First {SHOWN} of {} Universities", found.len()) } else { "Universities".into() };
        Page::new(title, kit::list(children, props))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" if screen["details"] == true => {
                screen["details"] = json!(false);
                return Ok(After::Redraw);
            }
            "details" | "map" => {}
            _ => return Ok(After::Redraw),
        }
        screen["details"] = json!(true);
        if screen["map"]["name"] != data["name"] {
            // Without a map the details are still there.
            let picture = map(call, text(&data, "name"), text(&data, "country")).await?;
            screen["map"] = json!({"name": data["name"], "picture": picture});
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Universities, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_appears_once() {
        let reply = json!([
            {"name": "B", "country": "Kazakhstan", "web_pages": ["www.b.example", "javascript:x"]},
            {"name": "A\n1", "country": "Austria", "web_pages": ["https://a.example/"]},
            {"name": "B", "country": "Peru"}, {"country": "x"}, 5
        ]);
        let found = universities(&reply).unwrap();
        assert_eq!(found, vec![
            json!({"name": "A 1", "country": "Austria", "pages": ["https://a.example/"]}),
            json!({"name": "B", "country": "Kazakhstan", "pages": ["http://www.b.example/"]}),
        ]);
        assert!(universities(&json!({"error": 1})).is_none());
    }
}
