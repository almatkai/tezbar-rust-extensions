//! theSVG: brand logos, country flags and UI icons of thesvg.org.
mod format;
mod library;

use crate::kit::{self, After, App, Fact, Fault, Row, View};
use library::Set;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "thesvg";
const SHAPES: [(&str, &str); 3] = [("default", "Default (4:3)"), ("square", "Square"), ("circle", "Circle")];
/// Icons of a search at first, and with every "load more".
const STEP: usize = 100;
const MOST_ICONS: usize = 600;
const LONGEST_SOURCE: usize = 2000;

/// Everything about one file that its actions need.
struct File<'a> {
    url: &'a str,
    slug: &'a str,
    title: &'a str,
    name: String,
    cdn: Option<String>,
}

/// The ways to copy, save and paste one file. Its text is only fetched when it is needed.
fn copies(view: &mut View, file: &File) -> Vec<String> {
    let mut ids = vec![];
    for (title, format) in [
        ("Copy SVG", "svg"),
        ("Copy as JSX Component", "jsx"),
        ("Copy as Data URI", "uri"),
        ("Copy as CSS Background", "css"),
    ] {
        ids.push(view.action(title, "svg", json!({"url": file.url, "as": format, "slug": file.slug, "title": file.title})));
    }
    ids.push(kit::copy(view, "Copy as HTML Img Tag", &format::img(file.url, file.title), "HTML copied"));
    ids.push(kit::copy(view, "Copy as Markdown Image", &format::markdown_image(file.url, file.title), "Markdown copied"));
    if let Some(cdn) = &file.cdn {
        ids.push(kit::copy(view, "Copy jsDelivr CDN URL", cdn, "URL copied"));
    }
    ids.push(kit::copy(view, "Copy Direct URL", file.url, "URL copied"));
    for (title, to) in [("Save SVG to Downloads", "downloads"), ("Save SVG to Desktop", "desktop"), ("Save SVG to Chosen Folder", "chosen")] {
        ids.push(view.action(title, "save", json!({"url": file.url, "name": file.name, "to": to})));
    }
    ids.push(view.action("Paste SVG into Frontmost App", "paste", json!({"url": file.url})));
    ids
}

/// Puts "Show Details" before or after the other actions, as the user prefers.
fn arrange(details_first: bool, details: String, mut ids: Vec<String>, page: String) -> Vec<String> {
    ids.insert(if details_first { 0 } else { ids.len() }, details);
    ids.push(page);
    ids
}

fn details_first(payload: &Value) -> bool {
    payload["preferences"]["primaryAction"] == "showDetails"
}

/// "🇫🇷" for "flag-fr". Regions such as "flag-gb-eng" have no such sign.
fn emoji(slug: &str) -> Option<String> {
    let code = slug.strip_prefix("flag-").filter(|code| code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase()))?;
    code.bytes().map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'a'))).collect()
}

fn code(slug: &str) -> String {
    slug.trim_start_matches("flag-").to_uppercase()
}

/// The folder that "Save SVG to ..." writes to. Test builds only write where the test says.
fn folder(payload: &Value, to: &str) -> Result<PathBuf, Fault> {
    let chosen = kit::setting(payload, "saveFolder").map(PathBuf::from);
    if let ("chosen", Some(folder)) = (to, chosen) {
        if !folder.is_absolute() {
            return Err(Fault::setup("Folder Not Usable", "Choose the save folder again in the extension settings."));
        }
        return Ok(folder);
    }
    #[cfg(feature = "fixture-network")]
    let folder = std::env::var_os(if to == "desktop" { "TEZBAR_PORT_DESKTOP" } else { "TEZBAR_PORT_DOWNLOADS" }).map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    let folder = if to == "desktop" { dirs::desktop_dir() } else { dirs::download_dir() };
    folder.ok_or_else(|| Fault::titled("Folder Not Found", "This computer does not name such a folder. Choose one in the extension settings."))
}

/// Writes a new file and answers its name. A file that is there already is never replaced.
fn save(folder: PathBuf, name: &str, svg: &str) -> Result<String, String> {
    use std::io::{ErrorKind, Write};
    std::fs::create_dir_all(&folder).map_err(|_| "That folder cannot be created")?;
    for attempt in 1..1000 {
        let name = if attempt == 1 { format!("{name}.svg") } else { format!("{name} ({attempt}).svg") };
        let path = folder.join(&name);
        match std::fs::File::options().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(svg.as_bytes()).is_err() {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err("The file could not be written. Check the free space of the disk.".into());
                }
                return Ok(name);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err("The file cannot be saved in that folder".into()),
        }
    }
    Err("That folder already holds too many files with this name".into())
}

struct TheSvg;

impl TheSvg {
    /// Loads the results of a search, for the first time or some more of them.
    async fn search(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = kit::text(screen, "kind").to_owned();
        let shown = screen["limit"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let limit = if screen["appending"] == true { shown.saturating_add(STEP).min(MOST_ICONS) } else { STEP };
        self.remembered(ctx, payload, &kind, screen).await?;
        let query = kit::text(screen, "query").trim().to_lowercase();
        let mut icons = match kind.as_str() {
            "flags" => {
                let all = library::flags(&query).await?;
                screen["total"] = json!(library::flags("").await?.len());
                let shape = kit::text(screen, "choice");
                all.into_iter().filter(|flag| flag["variants"][shape].is_string()).take(limit + 1).collect()
            }
            "ui" => {
                let manifest = library::ui().await?;
                screen["looks"] = manifest["looks"].clone();
                screen["total"] = json!(kit::array(&manifest["icons"]).len());
                if !kit::array(&manifest["looks"]).contains(&screen["choice"]) {
                    screen["choice"] = manifest["looks"][0].clone();
                }
                library::find_ui(&manifest, &query, limit + 1)
            }
            _ => {
                // The menu is a help only; without it the search still works.
                screen["categories"] = library::categories().await.unwrap_or_default();
                library::brands(&query, kit::text(screen, "choice"), limit + 1).await?
            }
        };
        screen["more"] = json!(icons.len() > limit && limit < MOST_ICONS);
        icons.truncate(limit);
        if kind == "ui" {
            icons = library::with_previews(icons, kit::text(screen, "choice")).await;
        }
        screen["limit"] = json!(limit);
        screen["icons"] = Value::Array(icons);
        Ok(())
    }

    /// Reads the choices of the last time, once per window.
    async fn remembered(&self, ctx: &ExtensionContext, payload: &Value, kind: &str, screen: &mut Value) -> Result<(), Fault> {
        if screen["choice"].is_string() {
            return Ok(());
        }
        // A damaged file only loses the last choice.
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_else(|_| json!({}));
        match kind {
            "flags" => {
                let shape = SHAPES.iter().find(|(id, _)| store["shape"] == *id).map_or(SHAPES[0].0, |(id, _)| id);
                screen["choice"] = json!(shape);
            }
            "ui" => screen["choice"] = json!(kit::show_or(&store["look"], "outline")),
            _ => {
                screen["choice"] = json!("all");
                // A new value in the settings wins over the last use of "Toggle Layout".
                let wanted = if payload["preferences"]["layout"] == "grid" { "grid" } else { "list" };
                let layout = if store["layoutPreference"] == wanted { kit::show_or(&store["layout"], wanted) } else { wanted.to_owned() };
                screen["grid"] = json!(layout == "grid");
            }
        }
        Ok(())
    }

    /// Loads one icon with everything its page shows.
    async fn icon(&self, screen: &mut Value) -> Result<(), Fault> {
        let slug = kit::text(screen, "slug").to_owned();
        let set = Set::named(kit::text(screen, "set"));
        let mut about = library::about(set, &slug).await?;
        match kit::text(screen, "kind") {
            "brand" => screen["source"] = json!(library::svg(&library::url(&about, "default")).await.unwrap_or_default()),
            "gallery" if set == Set::Ui => {
                let mut previews = serde_json::Map::new();
                for file in kit::array(&about["files"]) {
                    if let Some(preview) = library::preview(kit::text(file, "url")).await {
                        previews.insert(kit::text(file, "name").to_owned(), preview);
                    }
                }
                about["previews"] = Value::Object(previews);
            }
            "look" => {
                let names: Vec<&str> = kit::array(&about["files"]).iter().map(|file| kit::text(file, "name")).collect();
                let at = names.iter().position(|name| screen["name"] == *name).unwrap_or(0);
                let url = kit::text(&about["files"][at], "url").to_owned();
                screen["at"] = json!(at);
                screen["picture"] = json!(if set == Set::Ui { library::plain_preview(&url).await? } else { kit::picture(&url) });
            }
            _ => {}
        }
        screen["about"] = about;
        Ok(())
    }

    /// One result of a search as a tile or a row.
    fn brand(&self, screen: &Value, icon: &Value, view: &mut View) -> Value {
        let (slug, title) = (kit::text(icon, "slug"), kit::text(icon, "title"));
        let url = library::url(icon, "default");
        let categories: Vec<&str> = kit::array(&icon["categories"]).iter().filter_map(Value::as_str).take(2).collect();
        let ids = vec![
            view.action("Copy SVG", "brand", json!({"slug": slug})),
            kit::copy(view, "Copy Direct URL", &url, "URL copied"),
            kit::copy(view, "Copy jsDelivr URL", &library::cdn(icon, "default"), "URL copied"),
        ];
        let details = view.action("Show Details", "push", json!({"kind": "brand", "set": "brands", "slug": slug}));
        let page = kit::open(view, "Open on theSVG", &library::page(Set::Brands, slug));
        let mut actions = arrange(screen["details"] == true, details, ids, page);
        if screen["details"] != true {
            // Copy SVG stays first and the details second, as in the other order.
            let details = actions.remove(3);
            actions.insert(1, details);
        }
        actions.push(view.action("Toggle Layout", "layout", Value::Null));
        let subtitle = categories.join(", ");
        if screen["grid"] == true {
            return kit::tile(slug, title, &subtitle, json!(url), actions);
        }
        let variants = icon["variants"].as_object().map_or(0, serde_json::Map::len);
        let extras = if variants > 1 { vec![format!("{variants} variants")] } else { vec![] };
        Row { id: slug, title, subtitle: &subtitle, icon: json!(url), extras, actions }.build()
    }

    fn flag(&self, screen: &Value, flag: &Value, view: &mut View) -> Value {
        let (slug, title, shape) = (kit::text(flag, "slug"), kit::text(flag, "title"), kit::text(screen, "choice"));
        let url = library::url(flag, shape);
        let mut ids = copies(view, &File { url: &url, slug, title, name: format!("{slug}-{shape}"), cdn: Some(library::cdn(flag, shape)) });
        if let Some(emoji) = emoji(slug) {
            ids.push(kit::copy(view, &format!("Copy Flag Emoji {emoji}"), &emoji, "Emoji copied"));
        }
        ids.push(kit::copy(view, &format!("Copy Code {}", code(slug)), &code(slug), "Code copied"));
        ids.push(kit::copy(view, "Copy Country Name", title, "Name copied"));
        let details = view.action("Show Details", "push", json!({"kind": "look", "set": "flags", "slug": slug, "name": shape}));
        let page = kit::open(view, "Open on theSVG", &library::page(Set::Flags, slug));
        kit::tile(slug, title, "", json!(url), arrange(screen["details"] == true, details, ids, page))
    }

    fn glyph(&self, screen: &Value, icon: &Value, view: &mut View) -> Value {
        let (slug, title, look) = (kit::text(icon, "slug"), kit::text(icon, "title"), kit::text(screen, "choice"));
        let url = library::ui_url(slug, look);
        let ids = copies(view, &File { url: &url, slug, title, name: format!("{slug}-{look}"), cdn: Some(library::ui_cdn(slug, look)) });
        let details = view.action("Show Details", "push", json!({"kind": "look", "set": "ui", "slug": slug, "name": look}));
        let page = kit::open(view, "Open on theSVG", &library::page(Set::Ui, slug));
        let content = if icon["preview"].is_object() { icon["preview"].clone() } else { json!(url) };
        let browsing = screen["kind"] == "ui" && kit::text(screen, "query").trim().is_empty();
        let subtitle = if browsing { "" } else { kit::text(icon, "category") };
        kit::tile(slug, title, subtitle, content, arrange(screen["details"] == true, details, ids, page))
    }

    fn results(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        let icons = kit::array(&screen["icons"]);
        let mut rows: Vec<Value> = icons
            .iter()
            .map(|icon| match kind {
                "flags" => self.flag(screen, icon, view),
                "ui" | "similar" => self.glyph(screen, icon, view),
                _ => self.brand(screen, icon, view),
            })
            .collect();
        let total = kit::show(&screen["total"]);
        let query = kit::text(screen, "query").trim();
        let (title, search, columns) = match kind {
            "flags" => ("Flags".to_owned(), format!("Search {total} flags by country, ISO code or emoji…"), 8),
            "ui" => ("UI Icons".to_owned(), format!("Search {total} UI icons by name, tag or category…"), 8),
            "similar" => (format!("Similar to {}", kit::text(screen, "title")), String::new(), 8),
            _ => ("Brand Icons".to_owned(), "Search brand icons…".to_owned(), 5),
        };
        if rows.is_empty() {
            let message = if query.is_empty() { "Choose something else in the menu.".to_owned() } else { format!("No results for \"{query}\". Try fewer letters.") };
            rows.push(kit::nothing(screen, "No Icons Found", &message, &[]));
        } else if kind == "ui" && query.is_empty() {
            let subtitle = format!("{} of {total} icons. Type to search them all", icons.len());
            rows = vec![ui::node("Grid.Section", json!({"title": "Essentials", "subtitle": subtitle}), rows)];
        }
        let mut props = if kind == "similar" { json!({}) } else { kit::props(screen, &search, screen["more"] == true) };
        if screen["grid"] == true {
            props = kit::also(props, "columns", columns);
        }
        (title, kit::collection(screen, rows, props))
    }

    fn brand_page(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (icon, source) = (&screen["about"], kit::text(screen, "source"));
        let (slug, title) = (kit::text(icon, "slug"), kit::text(icon, "title"));
        let (direct, cdn, page) = (library::url(icon, "default"), library::cdn(icon, "default"), library::page(Set::Brands, slug));
        let variants: Vec<&String> = icon["variants"].as_object().into_iter().flat_map(serde_json::Map::keys).collect();
        let mut text = format!("# {}\n\n{}\n\n## Variants ({})\n\n", ui::escape_markdown(title), kit::picture(&direct), variants.len());
        let mut ids = vec![];
        for name in &variants {
            let url = library::url(icon, name);
            text.push_str(&format!("- {} – {}\n", ui::escape_markdown(name), kit::md_link("Preview", &url)));
            ids.push(view.action(&format!("Copy {name} SVG"), "svg", json!({"url": url, "as": "svg", "title": format!("{title} ({name})")})));
        }
        if !source.is_empty() {
            let cut = ui::bounded(source, LONGEST_SOURCE);
            let end = if cut.len() < source.len() { "\n… (truncated)" } else { "" };
            // A fence inside the drawing would end the block.
            text.push_str(&format!("\n## SVG Source\n\n```xml\n{}{end}\n```\n", cut.replace("```", "'''")));
        }
        for (label, format) in [("Copy as JSX Component", "jsx"), ("Copy as Data URI", "uri")] {
            ids.push(view.action(label, "svg", json!({"url": direct, "as": format, "slug": slug, "title": title})));
        }
        ids.push(kit::copy(view, "Copy as HTML Img Tag", &format::img(&direct, title), "HTML copied"));
        let hex = kit::text(icon, "hex");
        if !hex.is_empty() {
            ids.push(kit::copy(view, "Copy Hex Color", hex, "Color copied"));
        }
        ids.push(kit::copy(view, "Copy Direct URL", &direct, "URL copied"));
        ids.push(kit::copy(view, "Copy jsDelivr URL", &cdn, "URL copied"));
        ids.push(kit::open(view, "Open on theSVG", &page));
        let site = kit::text(icon, "url");
        if !site.is_empty() {
            ids.push(kit::open(view, "Open Brand Website", site));
        }
        let names: Vec<&str> = variants.iter().map(|name| name.as_str()).collect();
        let facts = vec![
            Fact::Label("Slug", slug.into()),
            Fact::Label("Color", hex.into()),
            Fact::Tags("Categories", kit::array(&icon["categories"]).iter().map(kit::show).collect()),
            Fact::Label("Variants", names.join(", ")),
            Fact::Label("License", kit::text(icon, "license").into()),
            Fact::Line,
            Fact::Link("Website", site.into(), site.into()),
            Fact::Link("theSVG Page", format!("thesvg.org/icon/{slug}"), page),
            Fact::Line,
            Fact::Label("CDN", direct),
            Fact::Label("jsDelivr", cdn),
        ];
        (title.into(), kit::detail(&text, facts, ids))
    }

    /// The page of a flag or a UI icon, which steps through its shapes or looks.
    fn look_page(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let about = &screen["about"];
        let (slug, title, set) = (kit::text(about, "slug"), kit::text(about, "title"), kit::text(screen, "set"));
        let files = kit::array(&about["files"]);
        let at = screen["at"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let current = &about["files"][at];
        let name = kit::text(current, "name");
        let heading = format!("{title} ({name})");
        let file = File { url: kit::text(current, "url"), slug, title: &heading, name: format!("{slug}-{name}"), cdn: None };
        let mut ids = copies(view, &file);
        if files.len() > 1 {
            for (label, step) in [("Next Look", 1), ("Previous Look", files.len() - 1)] {
                ids.push(view.action(label, "step", files[(at + step) % files.len()]["name"].clone()));
            }
            let label = if set == "ui" { "Compare All Looks" } else { "Compare All Shapes" };
            ids.push(view.action(label, "push", json!({"kind": "gallery", "set": set, "slug": slug, "grid": true})));
        }
        if set == "ui" {
            ids.push(view.action("Browse Similar Icons", "push", json!({"kind": "similar", "set": set, "slug": slug, "title": title, "choice": name, "grid": true})));
        }
        let page = library::page(Set::named(set), slug);
        ids.push(kit::open(view, "Open on theSVG", &page));
        let picture = kit::text(screen, "picture");
        let text = format!("# {}\n\n{picture}", ui::escape_markdown(title));
        let marked = |file: &Value| if file["name"] == name { format!("● {name}") } else { kit::show(&file["name"]) };
        let mut facts = vec![Fact::Label("About", kit::text(about, "text").into())];
        facts.push(if set == "ui" { Fact::Label("Category", kit::text(about, "category").into()) } else { Fact::Label("Code", code(slug)) });
        facts.extend([
            Fact::Label("Slug", slug.into()),
            Fact::Tags("Shown now", files.iter().map(marked).collect()),
            Fact::Tags("Tags", kit::array(&about["tags"]).iter().map(kit::show).collect()),
            Fact::Line,
            Fact::Link("Page", "Open on thesvg.org".into(), page),
            Fact::Link("SVG file", format!("{slug}/{name}.svg"), file.url.into()),
        ]);
        let package = if set == "ui" { "@thesvg/ui-react" } else { "@thesvg/flags" };
        facts.push(Fact::Link("npm", package.into(), format!("https://www.npmjs.com/package/{package}")));
        (heading.clone(), kit::detail(&text, facts, ids))
    }

    fn gallery(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let about = &screen["about"];
        let (slug, title) = (kit::text(about, "slug"), kit::text(about, "title"));
        let files = kit::array(&about["files"]);
        let page = library::page(Set::named(kit::text(screen, "set")), slug);
        let mut tiles = vec![];
        for file in files {
            let (name, url) = (kit::text(file, "name"), kit::text(file, "url"));
            let mut ids = copies(view, &File { url, slug, title: &format!("{title} ({name})"), name: format!("{slug}-{name}"), cdn: None });
            ids.push(kit::open(view, "Open on theSVG", &page));
            let preview = &about["previews"][name];
            tiles.push(kit::tile(name, name, "", if preview.is_object() { preview.clone() } else { json!(url) }, ids));
        }
        let section = ui::node("Grid.Section", json!({"title": title, "subtitle": "Press Enter on one to copy it"}), tiles);
        (title.into(), kit::collection(screen, vec![section], json!({"columns": files.len().clamp(1, 8)})))
    }
}

impl App for TheSvg {
    fn home(&self, command: &str, payload: &Value) -> Value {
        let details = details_first(payload);
        match command {
            "search-flags" => json!({"kind": "flags", "search": "remote", "grid": true, "details": details}),
            "search-ui-icons" => json!({"kind": "ui", "search": "remote", "grid": true, "details": details}),
            _ => json!({"kind": "brands", "search": "remote", "details": details}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match kit::text(screen, "kind") {
            "brand" | "look" | "gallery" => self.icon(screen).await,
            "similar" => {
                let manifest = library::ui().await?;
                let found = library::similar(&manifest, kit::text(screen, "slug"));
                screen["icons"] = Value::Array(library::with_previews(found, kit::text(screen, "choice")).await);
                screen["details"] = json!(details_first(payload));
                Ok(())
            }
            _ => self.search(ctx, payload, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "brand" => self.brand_page(screen, view),
            "look" => self.look_page(screen, view),
            "gallery" => self.gallery(screen, view),
            _ => self.results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let title = kit::text(&data, "title");
        match verb {
            "svg" => {
                let svg = library::svg(kit::text(&data, "url")).await?;
                let (text, what) = match kit::text(&data, "as") {
                    "jsx" => (format::jsx(&svg, kit::text(&data, "slug")), "JSX"),
                    "uri" => (format::data_uri(&svg), "data URI"),
                    "css" => (format!("background-image: url(\"{}\");", format::data_uri(&svg)), "CSS background"),
                    _ => (svg, "SVG"),
                };
                kit::copy_text(ctx, &text).await?;
                Ok(After::Said(format!("Copied {title} {what}")))
            }
            "brand" => {
                let icon = library::about(Set::Brands, kit::text(&data, "slug")).await?;
                kit::copy_text(ctx, &library::preferred(&icon, payload).await?).await?;
                Ok(After::Said(format!("Copied {} SVG", kit::text(&icon, "title"))))
            }
            "save" => {
                let folder = folder(payload, kit::text(&data, "to"))?;
                let svg = library::svg(kit::text(&data, "url")).await?;
                let (place, name) = (folder.display().to_string(), kit::text(&data, "name").to_owned());
                let saved = tokio::task::spawn_blocking(move || save(folder, &name, &svg)).await.map_err(|_| "Saving was interrupted")??;
                Ok(After::Said(format!("Saved {saved} in {place}")))
            }
            "paste" => {
                kit::paste(ctx, &library::svg(kit::text(&data, "url")).await?).await?;
                Ok(After::Stay)
            }
            "step" => {
                screen["name"] = data;
                Ok(After::Reload)
            }
            "layout" => {
                let layout = if screen["grid"] == true { "list" } else { "grid" };
                screen["grid"] = json!(layout == "grid");
                let wanted = if payload["preferences"]["layout"] == "grid" { "grid" } else { "list" };
                let keep = move |store: &mut Value| {
                    store["layout"] = json!(layout);
                    store["layoutPreference"] = json!(wanted);
                    Ok(())
                };
                sdk::update_store(ctx, STORE, keep).await?;
                Ok(After::Redraw)
            }
            "choose" => {
                let choice = payload["formValues"]["value"].clone();
                if !choice.is_string() || screen["choice"] == choice {
                    return Ok(After::Stay);
                }
                screen["choice"] = choice.clone();
                let key = match kit::text(screen, "kind") {
                    "flags" => "shape",
                    "ui" => "look",
                    _ => return Ok(After::Reload),
                };
                let keep = move |store: &mut Value| {
                    store[key] = choice;
                    Ok(())
                };
                sdk::update_store(ctx, STORE, keep).await?;
                Ok(After::Reload)
            }
            _ => Ok(After::Redraw),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let choice = kit::text(screen, "choice");
        let (tooltip, options): (&str, Vec<(String, String)>) = match kit::text(screen, "kind") {
            "flags" => ("Flag variant", SHAPES.map(|(id, title)| (id.to_owned(), title.to_owned())).into()),
            "ui" => ("Icon look", kit::array(&screen["looks"]).iter().map(|look| (kit::show(look), kit::show(look))).collect()),
            "brands" => {
                let named = kit::array(&screen["categories"]).iter().map(|category| {
                    let name = kit::show(&category["name"]);
                    (name.clone(), format!("{name} ({})", kit::show(&category["count"])))
                });
                ("Filter by category", std::iter::once(("all".to_owned(), "All Categories".to_owned())).chain(named).collect())
            }
            _ => return None,
        };
        Some(view.dropdown(tooltip, choice, "choose", options.iter().map(|(id, title)| (id.as_str(), title.as_str()))))
    }
}

/// Copies the best match for the name that was typed into the launcher.
async fn copy_icon(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let query = ui::clean_line(kit::text(&payload["argumentValues"], "query"), 200);
    if query.is_empty() {
        return Err("Type the name of a brand, such as github".into());
    }
    let icon = library::best(&query).await?.ok_or_else(|| format!("No icon found for \"{query}\""))?;
    kit::copy_text(ctx, &library::preferred(&icon, payload).await?).await?;
    Ok(sdk::no_view(&format!("Copied {} SVG", kit::text(&icon, "title"))))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "copy-icon" {
        return kit::serve(&TheSvg, ctx, command, op, payload, state).await;
    }
    if op == "extension:run-command" { copy_icon(ctx, payload).await } else { Ok(sdk::unchanged()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_have_signs() {
        assert_eq!((emoji("flag-fr").as_deref(), emoji("flag-gb-eng"), emoji("fr"), emoji("flag-é")), (Some("🇫🇷"), None, None, None));
        assert_eq!(code("flag-gb-eng"), "GB-ENG");
        assert!(library::page(Set::Flags, "flag-fr").starts_with(library::BASE));
    }

    #[test]
    fn saving_never_replaces_a_file() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("новая 📁");
        assert_eq!(save(folder.clone(), "a-default", "1").unwrap(), "a-default.svg");
        assert_eq!(save(folder.clone(), "a-default", "2").unwrap(), "a-default (2).svg");
        assert_eq!(std::fs::read_to_string(folder.join("a-default.svg")).unwrap(), "1");
        assert!(save(folder.join("a-default.svg"), "x", "1").is_err());
    }
}
