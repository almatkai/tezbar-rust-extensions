//! Avatar: pictures made from any text, by DiceBear and Multiavatar.
mod multiavatar;

use crate::{
    files::{self, Public},
    kit::{self, text, After, App, Fault, View},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const DICEBEAR: &str = "https://api.dicebear.com/8.x";
const STORE: &str = "avatar";
const FIRST_SEED: &str = "your-custom-seed";
const MULTI: &str = "multiavatar";
/// The generator is published for this use. Its designs may not be passed on, so it is read from
/// the package when it is needed and never part of Tezbar.
const GENERATOR: Public = Public {
    name: "multiavatar.js",
    url: "https://cdn.jsdelivr.net/npm/@multiavatar/multiavatar@1.0.7/multiavatar.js",
    limit: 1024 * 1024,
    days: 90,
    good: |text| multiavatar::draw(text, "a").is_some(),
};

struct Style {
    id: &'static str,
    title: &'static str,
    designer: &'static str,
    licence: &'static str,
}

const fn style(id: &'static str, title: &'static str, designer: &'static str, licence: &'static str) -> Style {
    Style { id, title, designer, licence }
}

const BY: &str = "CC BY 4.0";
const STYLES: [Style; 17] = [
    style("adventurer", "Adventurer", "Lisa Wischofsky", BY),
    style("adventurer-neutral", "Adventurer Neutral", "Lisa Wischofsky", BY),
    style("avataaars", "Avataaars", "Pablo Stanley", "Free for personal and commercial use"),
    style("big-ears", "Big Ears", "The Visual Team", BY),
    style("big-ears-neutral", "Big Ears Neutral", "The Visual Team", BY),
    style("big-smile", "Big Smile", "Ashley Seo", BY),
    style("bottts", "Bottts", "Pablo Stanley", "Free for personal and commercial use"),
    style("croodles", "Croodles", "vijay verma", BY),
    style("croodles-neutral", "Croodles Neutral", "vijay verma", BY),
    style("identicon", "Identicon", "Florian Körner", "CC0 1.0"),
    style("initials", "Initials", "Florian Körner", "CC0 1.0"),
    style("micah", "Micah", "Micah Lanier", BY),
    style("miniavs", "Miniavs", "Webpixels", BY),
    style("open-peeps", "Open Peeps", "Pablo Stanley", "CC0 1.0"),
    style("personas", "Personas", "Draftbit", BY),
    style("pixel-art", "Pixel Art", "Florian Körner", "CC0 1.0"),
    style("pixel-art-neutral", "Pixel Art Neutral", "Florian Körner", "CC0 1.0"),
];

/// Field, title, smallest, largest and usual value, and the name DiceBear has for it.
const NUMBERS: [(&str, &str, i64, i64, i64); 5] =
    [("radius", "Radius", 0, 50, 0), ("scale", "Scale", 0, 200, 100), ("rotate", "Rotate", 0, 360, 0), ("translateX", "Translate X", -100, 100, 0), ("translateY", "Translate Y", -100, 100, 0)];

struct Avatars;

fn seed(screen: &Value) -> &str {
    Some(text(screen, "query").trim()).filter(|s| !s.is_empty()).unwrap_or(FIRST_SEED)
}

fn number(options: &Value, name: &str) -> Option<i64> {
    let (.., least, most, usual) = NUMBERS.iter().copied().find(|(field, ..)| *field == name)?;
    text(options, name).trim().parse().ok().filter(|n| (least..=most).contains(n) && *n != usual)
}

fn background(options: &Value) -> Option<&str> {
    text(options, "background").trim().strip_prefix('#').filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The address of a DiceBear picture. `format` is `svg` or `png`.
fn dicebear(style: &str, format: &str, seed: &str, options: &Value) -> String {
    let address = format!("{DICEBEAR}/{style}/{format}");
    let Ok(mut url) = Url::parse(&address) else { return address };
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("seed", seed);
        if let Some(colour) = background(options) {
            query.append_pair("backgroundColor", &colour.to_lowercase());
        }
        for (name, ..) in NUMBERS {
            if let Some(value) = number(options, name) {
                query.append_pair(name, &value.to_string());
            }
        }
        if options["flip"] == true {
            query.append_pair("flip", "true");
        }
    }
    url.into()
}

fn address(style: &str, format: &str, screen: &Value) -> String {
    dicebear(style, format, seed(screen), &screen["options"])
}

/// The picture itself, ready for a file.
async fn picture(ctx: &ExtensionContext, style: &str, format: &str, screen: &Value) -> Result<Vec<u8>, Fault> {
    if style == MULTI {
        let (generator, seed, png) = (files::public(ctx, &GENERATOR, false).await?, seed(screen).to_owned(), format == "png");
        let made = files::blocking(move || {
            let svg = multiavatar::draw(&generator, &seed).ok_or("This avatar could not be drawn")?;
            if png { multiavatar::png(&svg) } else { Ok(svg.into_bytes()) }
        });
        return Ok(made.await?);
    }
    let url = address(style, format, screen);
    let reply = kit::read(|| web::Request::get(url.as_str()).limit(4 * 1024 * 1024).timeout(20)).await.map_err(|error| Fault::titled("No Connection", error))?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "DiceBear"));
    }
    let good = if format == "png" { reply.body.starts_with(b"\x89PNG") } else { reply.text().contains("<svg") };
    if good { Ok(reply.body) } else { Err(Fault::titled("Unreadable Answer", "DiceBear sent something that is not a picture.")) }
}

/// The file that is put on the clipboard. The clipboard only refers to it, so it has to stay; an
/// older one is replaced.
async fn clipboard_file(ctx: &ExtensionContext, style: &str, format: &str, bytes: Vec<u8>) -> Result<String, String> {
    let folder = ctx.paths.data_dir.join("clipboard");
    let file = folder.join(format!("{}.{format}", files::safe_stem(style)));
    files::blocking(move || {
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, bytes)).map_err(|error| format!("Could not keep the picture: {error}"))?;
        Ok(file.to_string_lossy().into_owned())
    })
    .await
}

impl Avatars {
    fn entry(&self, screen: &Value, style: &Style, content: Value, view: &mut View) -> Value {
        let id = style.id;
        let mut ids = vec![];
        let (site, licence) = if id == MULTI { ("https://multiavatar.com", "https://multiavatar.com/license") } else { ("https://www.dicebear.com/", "https://www.dicebear.com/licenses/") };
        // Multiavatar has no address that other programs are allowed to load.
        if id != MULTI {
            for (title, format) in [("Copy SVG URL", "svg"), ("Copy PNG URL", "png")] {
                ids.push(kit::copy(view, title, &address(id, format, screen), "URL Copied"));
            }
        }
        ids.push(view.action("Copy SVG Code", "code", id));
        for (title, format) in [("Copy SVG Avatar", "svg"), ("Copy PNG Avatar", "png")] {
            ids.push(view.action(title, "file", json!([id, format])));
        }
        for (title, format) in [("Download SVG Avatar", "svg"), ("Download PNG Avatar", "png")] {
            ids.push(view.action(title, "download", json!([id, format])));
        }
        ids.push(view.action("Random Seed", "random", Value::Null));
        kit::key(view, &["cmd"], "r");
        ids.push(view.action("Advanced Options", "push", json!({"kind": "options"})));
        kit::key(view, &["cmd"], "e");
        ids.push(view.action("Reset Options", "reset", Value::Null));
        if id != MULTI {
            ids.push(view.action("Show Avatar in Browser", "open", address(id, "svg", screen)));
        }
        let name = if id == MULTI { "Multiavatar" } else { "DiceBear" };
        ids.push(view.action(&format!("Open {name}"), "open", site));
        ids.push(view.action(&format!("Open {name} License"), "open", licence));
        ids.push(view.action("Open Settings", "settings", "extensions"));
        if screen["layout"] != "List" {
            return ui::node("Grid.Item", json!({"id": id, "title": style.title, "content": content, "actionIds": ids}), vec![]);
        }
        let mut row = kit::row(id, style.title, "", "", &[], ids);
        row["props"]["icon"] = content;
        let mut lines = vec![kit::fact(kit::SIDE, "Seed", seed(screen)), kit::fact(kit::SIDE, "Designer", style.designer), kit::fact(kit::SIDE, "License", style.licence)];
        let shown = if id == MULTI { text(screen, "multi").to_owned() } else { address(id, "svg", screen) };
        if id != MULTI {
            lines.push(kit::fact(kit::SIDE, "URL", &shown));
        }
        kit::aside(&mut row, &if shown.is_empty() { String::new() } else { format!("![{}]({shown})", style.title) }, lines);
        row
    }

    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut fields = vec![kit::field("TextField", "background", "Background Color", screen, "", json!({"placeholder": "#FFFFFF"}))];
        for (name, title, least, most, usual) in NUMBERS {
            fields.push(kit::field("TextField", name, title, screen, "", json!({"placeholder": format!("{least} to {most}, usually {usual}")})));
        }
        fields.push(kit::field("Checkbox", "flip", "Flip", screen, false, json!({"label": "Mirror the avatar"})));
        fields.push(kit::describe("", "These options are for DiceBear. Multiavatar has none."));
        let id = view.submit("Save Options", "options", Value::Null);
        ("Advanced Options".into(), ui::node("Form", json!({"actionIds": [id]}), fields))
    }
}

impl App for Avatars {
    fn home(&self, payload: &Value) -> Value {
        let settings = &payload["preferences"];
        let list = text(settings, "layout") == "List";
        let columns = text(settings, "columns").parse::<u64>().unwrap_or(7).clamp(1, 8);
        json!({"kind": "avatars", "server": true, "grid": !list, "layout": if list { "List" } else { "Grid" }, "columns": columns, "query": "", "source": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        if screen["kind"] == "options" {
            if screen["values"].is_null() {
                screen["values"] = saved["options"].clone();
            }
            return Ok(());
        }
        screen["options"] = saved["options"].clone();
        if screen["source"] == "dicebear" {
            return Ok(());
        }
        // DiceBear's pictures do not depend on this, so a problem is only said in its place.
        let made = picture(ctx, MULTI, "svg", screen).await;
        let made = made.and_then(|svg| String::from_utf8(svg).map_err(|_| "This avatar could not be drawn".into()));
        (screen["multi"], screen["trouble"]) = match made {
            Ok(svg) => (json!(kit::svg_uri(&svg)), Value::Null),
            Err(fault) => (Value::Null, json!(fault.message)),
        };
        Ok(())
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let mut props = kit::searched(screen, "Enter a seed. Do not use personal data.");
        if screen["layout"] == "List" {
            props["isShowingDetail"] = json!(true);
        } else {
            props["columns"] = screen["columns"].clone();
        }
        let options = [("all", "All"), (MULTI, "Multiavatar"), ("dicebear", "DiceBear")];
        props["searchBarAccessory"] = view.dropdown("Source", text(screen, "source"), "source", options.into_iter());
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "options" {
            return self.form(screen, view);
        }
        let kind = if screen["layout"] == "List" { "List" } else { "Grid" };
        let source = text(screen, "source");
        let mut children = vec![];
        if source != "dicebear" {
            let known = style(MULTI, "Multiavatar", "Gie Katon", "Multiavatar License");
            let item = if screen["multi"].is_string() {
                self.entry(screen, &known, json!({"source": screen["multi"]}), view)
            } else {
                let ids = vec![kit::refresh(view)];
                let props = json!({"id": MULTI, "title": "Multiavatar could not be loaded", "subtitle": screen["trouble"], "content": {"source": "raycast-warning"}, "icon": "raycast-warning", "actionIds": ids});
                ui::node(&format!("{kind}.Item"), props, vec![])
            };
            children.push(ui::node(&format!("{kind}.Section"), json!({"title": "Multiavatar"}), vec![item]));
        }
        if source != MULTI {
            let items = STYLES.iter().map(|style| self.entry(screen, style, json!({"source": address(style.id, "svg", screen)}), view)).collect();
            children.push(ui::node(&format!("{kind}.Section"), json!({"title": "DiceBear"}), items));
        }
        ("Generate Avatar".into(), ui::node(kind, self.frame(screen, view), children))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, format) = (data[0].as_str().unwrap_or_default().to_owned(), if data[1] == "png" { "png" } else { "svg" });
        match verb {
            "source" => {
                screen["source"] = json!(text(&payload["formValues"], "value"));
                Ok(After::Reload)
            }
            "random" => {
                screen["query"] = json!(kit::fresh_id());
                Ok(After::Reload)
            }
            "code" => {
                let svg = picture(ctx, data.as_str().unwrap_or_default(), "svg", screen).await?;
                ui::checked(sdk::copy(ctx, &String::from_utf8_lossy(&svg)).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("SVG Code Copied".into(), String::new()))
            }
            "file" => {
                let path = clipboard_file(ctx, &id, format, picture(ctx, &id, format, screen).await?).await?;
                let reply = if format == "png" {
                    ctx.host("host.clipboard.writeImage", json!({"path": path})).await?
                } else {
                    ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?
                };
                ui::checked(reply, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Avatar Copied".into(), format.to_uppercase()))
            }
            "download" => {
                let bytes = picture(ctx, &id, format, screen).await?;
                let stem = files::safe_stem(&format!("{id}-{}", seed(screen)));
                let path = files::save(files::downloads()?, stem, format, bytes).await?;
                Ok(After::Said("Avatar Saved".into(), path.to_string_lossy().into_owned()))
            }
            "options" => {
                let values = kit::typed(payload, screen);
                let mut problems = vec![];
                if !text(&values, "background").trim().is_empty() && background(&values).is_none() {
                    problems.push(("background", "Use a color with six digits, such as #FFCC00".to_owned()));
                }
                for (name, title, least, most, _) in NUMBERS {
                    let raw = text(&values, name).trim();
                    if !raw.is_empty() && !raw.parse::<i64>().is_ok_and(|n| (least..=most).contains(&n)) {
                        problems.push((name, format!("{title} has to be a number from {least} to {most}")));
                    }
                }
                kit::wrong(screen, problems)?;
                sdk::update_store(ctx, STORE, move |store| {
                    *store = json!({"options": values});
                    Ok(())
                })
                .await?;
                Ok(After::Return("Options Saved".into(), String::new()))
            }
            "reset" => {
                sdk::update_store(ctx, STORE, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Options Reset".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Avatars, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_carry_only_good_options() {
        assert_eq!(dicebear("micah", "svg", "a b&c=я", &Value::Null), "https://api.dicebear.com/8.x/micah/svg?seed=a+b%26c%3D%D1%8F");
        let options = json!({"background": "#FFcc00", "radius": "50", "scale": "100", "rotate": "999", "translateX": "-7", "translateY": "x", "flip": true});
        assert_eq!(dicebear("micah", "png", "s", &options), "https://api.dicebear.com/8.x/micah/png?seed=s&backgroundColor=ffcc00&radius=50&translateX=-7&flip=true");
        assert_eq!(background(&json!({"background": "#FFF&x"})), None);
        assert_eq!(seed(&json!({"query": "  "})), FIRST_SEED);
    }
}
