//! Design Skills: the DESIGN.md files of getdesign.md, to read, copy or install.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::sync::Mutex;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://getdesign.md";
const SERVICE: &str = "getdesign.md";
/// The site keeps its whole collection in one script of several megabytes.
const SCRIPT: usize = 24 * 1024 * 1024;
const FILE: usize = 1024 * 1024;
/// Install counts are asked for one by one, so they are kept for a day.
const FRESH: i64 = 24 * 60 * 60;
const AT_ONCE: usize = 10;

const CATEGORIES: [(&str, &str); 10] = [
    ("ai-ml", "AI & LLM Platforms"),
    ("developer-tools", "Developer Tools & IDEs"),
    ("backend-devops", "Backend, Database & DevOps"),
    ("productivity-saas", "Productivity & SaaS"),
    ("design-creative", "Design & Creative Tools"),
    ("fintech", "Fintech & Crypto"),
    ("ecommerce-retail", "E-commerce & Retail"),
    ("media-consumer", "Media & Consumer Tech"),
    ("automotive", "Automotive"),
    ("other", "Other"),
];

/// Counts that the background task found and no screen has taken over yet.
static FOUND: Mutex<Vec<(String, u64)>> = Mutex::new(vec![]);

struct Designs;

fn category(id: &str) -> (&'static str, &'static str) {
    CATEGORIES.into_iter().find(|(known, _)| *known == id).unwrap_or(CATEGORIES[9])
}

/// Reads `key:"value"` at the start of `text`; answers with the value and what follows it.
fn part<'a>(text: &'a str, key: &str) -> Option<(String, &'a str)> {
    let quoted = text.strip_prefix(key)?.strip_prefix(":\"")?;
    let (mut value, mut escaped) = (String::new(), false);
    for (at, c) in quoted.char_indices().take(4000) {
        match c {
            _ if escaped => {
                value.push(c);
                escaped = false;
            }
            '\\' => escaped = true,
            '"' => return Some((ui::clean_line(&value, 1000), &quoted[at + 1..])),
            _ => value.push(c),
        }
    }
    None
}

/// The entries in the script of the site:
/// `{slug:"x/DESIGN",name:"X",description:"…",owner:"x",category:"ai-ml",…`.
fn from_script(script: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for (start, _) in script.match_indices("{slug:\"") {
        let entry = || {
            let (slug, rest) = part(&script[start + 1..], "slug")?;
            let (name, rest) = part(rest.strip_prefix(',')?, "name")?;
            let (about, rest) = part(rest.strip_prefix(',')?, "description")?;
            let (_, rest) = part(rest.strip_prefix(',')?, "owner")?;
            let (kind, _) = part(rest.strip_prefix(',')?, "category")?;
            let slug = slug.strip_suffix("/DESIGN").filter(|slug| kit::plain_name(slug))?;
            Some(json!({"slug": slug, "name": name, "about": about, "category": category(&kind).0}))
        };
        if let Some(entry) = entry().filter(|entry| !found.iter().any(|known| known["slug"] == entry["slug"])) {
            found.push(entry);
        }
        if found.len() == 2000 {
            break;
        }
    }
    found
}

/// The site map names every design, though not what it is about.
fn from_map(xml: &str) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    for piece in xml.split(&format!("{SITE}/")).skip(1) {
        let slug = piece.split_once("/design-md").map(|(slug, _)| slug).filter(|slug| kit::plain_name(slug) && *slug != "getdesign.md");
        let Some(slug) = slug.filter(|slug| found.len() < 2000 && !found.iter().any(|known| known["slug"] == *slug)) else { continue };
        let capital = |word: &str| word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect::<String>();
        let name = slug.split(['-', '.']).filter(|word| !word.is_empty()).map(capital).collect::<Vec<_>>().join(" ");
        found.push(json!({"slug": slug, "name": name, "about": "", "category": "other"}));
    }
    found
}

/// The address of the script. It changes with every version of the site.
fn script_address(html: &str) -> Option<String> {
    html.split("/assets/main-").skip(1).find_map(|piece| {
        let name = piece.split_once(".js").map(|(name, _)| name).filter(|name| kit::plain_name(name))?;
        Some(format!("{SITE}/assets/main-{name}.js"))
    })
}

async fn collection() -> Result<Vec<Value>, Fault> {
    let from_site = async {
        let html = kit::fetch_text(&format!("{SITE}/"), SERVICE, 4 * FILE).await?;
        let url = script_address(&html).ok_or_else(|| kit::unreadable(SERVICE))?;
        Ok::<_, Fault>(from_script(&kit::fetch_text(&url, SERVICE, SCRIPT).await?))
    };
    let mut designs = match from_site.await {
        Ok(designs) if !designs.is_empty() => designs,
        _ => from_map(&kit::fetch_text(&format!("{SITE}/sitemap.xml"), SERVICE, 4 * FILE).await?),
    };
    if designs.is_empty() {
        return Err(kit::unreadable(SERVICE));
    }
    designs.sort_by_cached_key(|design| kit::text(design, "name").to_lowercase());
    Ok(designs)
}

fn file(slug: &str) -> String {
    format!("{SITE}/design-md/{slug}/DESIGN.md")
}

fn page(slug: &str) -> String {
    format!("{SITE}/{slug}/design-md")
}

fn command(slug: &str) -> String {
    format!("npx getdesign@latest add {slug}")
}

async fn content(slug: &str) -> Result<String, Fault> {
    kit::fetch_text(&file(slug), SERVICE, FILE).await.map_err(|fault| fault.link("Open on getdesign.md", &page(slug)))
}

async fn installs(slug: String) -> Option<(String, u64)> {
    let answer = kit::fetch(&format!("{SITE}/api/cli/downloads?brand={slug}"), SERVICE).await.ok()?;
    let count = answer["downloadCount"].as_u64().filter(|_| answer["ok"] == true)?;
    Some((slug, count))
}

/// Asks for the counts in the background; they appear as they come in.
fn count_installs(ctx: &ExtensionContext, slugs: Vec<String>) {
    kit::lock(&FOUND).clear();
    let task = ctx.clone();
    // Without the task the list has no counts, and nothing else is missing.
    let _ = ctx.spawn(async move {
        let mut all = Map::new();
        for some in slugs.chunks(AT_ONCE) {
            let counts: Vec<(String, u64)> = kit::fan_out(some.to_vec(), AT_ONCE, installs).await.into_iter().flatten().collect();
            if counts.is_empty() {
                // The service does not answer; do not go on asking.
                break;
            }
            all.extend(counts.iter().map(|(slug, count)| (slug.clone(), json!(count))));
            kit::lock(&FOUND).extend(counts);
            if task.invalidate().is_err() {
                // Nobody is looking any more.
                return;
            }
        }
        if !all.is_empty() {
            // The counts are on screen already, so a failure to keep them changes nothing.
            let entry = json!({"at": Utc::now().timestamp(), "counts": all});
            let _ = kit::change(&task, "installs", move |_| entry).await;
        }
    });
}

fn detail_page(screen: &Value, view: &mut View) -> (String, Value) {
    let design = &screen["design"];
    let (slug, name, text) = (kit::text(design, "slug"), kit::text(design, "name"), kit::text(screen, "text"));
    let facts = vec![
        Fact::Label("Name", name.into()),
        Fact::Label("Slug", slug.into()),
        Fact::Tags("Category", vec![(category(kit::text(design, "category")).1.into(), String::new())]),
        Fact::Label("Description", kit::text(design, "about").into()),
        Fact::Line,
        Fact::Label("Install", command(slug)),
        Fact::Link("getdesign.md".into(), "Open".into(), page(slug)),
    ];
    let actions = vec![
        kit::copy(view, "Copy Install Command", &command(slug), "Install command copied"),
        view.action("Copy DESIGN.md Content", "content", slug),
        kit::copy(view, "Copy DESIGN.md URL", &file(slug), "URL copied"),
        kit::open(view, "Open on getdesign.md", &page(slug)),
        kit::refresh(view),
    ];
    (name.into(), kit::detail(text, facts, actions))
}

fn row(screen: &Value, design: &Value, favourite: bool, view: &mut View) -> Value {
    let (slug, name) = (kit::text(design, "slug"), kit::text(design, "name"));
    let actions = vec![
        kit::copy(view, "Copy Install Command", &command(slug), "Install command copied"),
        view.action("View DESIGN.md", "push", json!({"kind": "design", "design": design})),
        view.action("Copy DESIGN.md Content", "content", slug),
        view.action(if favourite { "Remove from Favorites" } else { "Add to Favorites" }, "favourite", slug),
        kit::open(view, "Open on getdesign.md", &page(slug)),
        kit::copy(view, "Copy DESIGN.md URL", &file(slug), "URL copied"),
        kit::refresh(view),
    ];
    let installs = screen["installs"][slug].as_u64().map(|count| format!("{} installs", kit::compact(count))).unwrap_or_default();
    let icon = if favourite { kit::icon("star", "yellow") } else { kit::icon("document", "secondaryText") };
    let keywords = vec![slug.into(), category(kit::text(design, "category")).1.into()];
    Row { id: slug, title: name, subtitle: kit::text(design, "about"), icon, extras: vec![installs], keywords, actions }.build()
}

impl App for Designs {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "list", "search": "here", "query": "", "category": "all", "installs": {}, "favourites": []})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "design" {
            screen["text"] = json!(content(kit::text(&screen["design"], "slug")).await?);
            return Ok(());
        }
        let (favourites, chosen, installs) = tokio::join!(kit::saved(ctx, "favourites"), kit::saved(ctx, "category"), kit::saved(ctx, "installs"));
        screen["favourites"] = favourites;
        screen["category"] = json!(chosen.as_str().unwrap_or("all"));
        let designs = collection().await?;
        let known = installs["counts"].as_object().cloned().unwrap_or_default();
        let age = Utc::now().timestamp().saturating_sub(installs["at"].as_i64().unwrap_or(0));
        let slugs: Vec<String> = designs.iter().map(|design| kit::text(design, "slug").to_owned()).collect();
        if !(0..FRESH).contains(&age) || slugs.iter().all(|slug| !known.contains_key(slug)) {
            count_installs(ctx, slugs);
        }
        // Old counts are better than none until the new ones come in.
        screen["installs"] = Value::Object(known);
        screen["rows"] = json!(designs);
        Ok(())
    }

    fn tick(&self, screen: &mut Value) -> bool {
        if !screen["rows"].is_array() {
            return false;
        }
        let found = std::mem::take(&mut *kit::lock(&FOUND));
        let some = !found.is_empty();
        if let Some(installs) = screen["installs"].as_object_mut() {
            installs.extend(found.into_iter().map(|(slug, count)| (slug, json!(count))));
        }
        some
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let all = kit::array(&screen["rows"]);
        if all.is_empty() {
            return None;
        }
        let count = |id: &str| all.iter().filter(|design| design["category"] == id).count();
        let options = CATEGORIES.iter().filter(|(id, _)| count(id) > 0).map(|(id, title)| ((*id).to_owned(), format!("{title} ({})", count(id)))).collect();
        let every = vec![("all".to_owned(), format!("All Categories ({})", all.len()))];
        Some(kit::choices(view, "Filter by Category", kit::text(screen, "category"), vec![("", every), ("Categories", options)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "design" {
            return detail_page(screen, view);
        }
        let chosen = kit::text(screen, "category");
        let is_favourite = |design: &Value| kit::array(&screen["favourites"]).contains(&design["slug"]);
        let rows = kit::array(&screen["rows"]);
        let wanted = |favourite: bool| rows.iter().filter(move |design| (chosen == "all" || design["category"] == chosen) && is_favourite(design) == favourite);
        let words = |design: &Value| format!("{} {} {} {}", kit::text(design, "name"), kit::text(design, "slug"), kit::text(design, "about"), category(kit::text(design, "category")).1);
        let (found, more) = kit::visible(screen, wanted(true).chain(wanted(false)), words);
        let mut sections = vec![];
        for (title, favourite) in [("Favorites", true), ("All Design Skills", false)] {
            let rows: Vec<Value> = found.iter().filter(|design| is_favourite(design) == favourite).map(|design| row(screen, design, favourite, view)).collect();
            if !rows.is_empty() {
                sections.push(ui::section(title, rows));
            }
        }
        if sections.is_empty() {
            let refresh = kit::refresh(view);
            sections.push(kit::nothing("No Design Skills Found", "Try another search or another category.", &[refresh]));
        }
        ("Design Skills".into(), kit::list(sections, kit::props(screen, "Search design skills", more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "content" => {
                let text = if screen["kind"] == "design" { kit::text(screen, "text").to_owned() } else { content(data.as_str().unwrap_or_default()).await? };
                kit::copy_text(ctx, &text).await?;
                return Ok(After::Said("DESIGN.md copied".into()));
            }
            "favourite" => {
                let change = move |saved: Value| {
                    let mut favourites = saved.as_array().cloned().unwrap_or_default();
                    match favourites.iter().position(|slug| *slug == data) {
                        Some(at) => drop(favourites.remove(at)),
                        None => favourites.push(data),
                    }
                    json!(favourites)
                };
                screen["favourites"] = kit::change(ctx, "favourites", change).await?;
            }
            "choose" => {
                let chosen = kit::text(&payload["formValues"], "value");
                if chosen == "all" || CATEGORIES.iter().any(|(id, _)| *id == chosen) {
                    let chosen = json!(chosen);
                    screen["category"] = chosen.clone();
                    kit::change(ctx, "category", move |_| chosen).await?;
                }
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Designs, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_is_read() {
        let script = r#"x=[{slug:"acme/DESIGN",name:"Acme \"Дом\"",description:"Warm, 🏠.",owner:"acme",category:"ai-ml",tags:[]},{slug:"b.app/DESIGN",name:"B",description:"",owner:"b.app",category:"new"},{slug:"acme/DESIGN",name:"Again",description:"",owner:"a",category:"ai-ml"},{slug:"../x/DESIGN",name:"",description:"",owner:"",category:""},{slug:"c/DESIGN",name:"open"#;
        let found = from_script(script);
        assert_eq!(found[0], json!({"slug": "acme", "name": "Acme \"Дом\"", "about": "Warm, 🏠.", "category": "ai-ml"}));
        assert_eq!((found.len(), &found[1]["slug"], &found[1]["category"]), (2, &json!("b.app"), &json!("other")));
        assert!(from_script("{slug:\"").is_empty());
    }

    #[test]
    fn the_site_map_is_the_way_out() {
        let xml = "<loc>https://getdesign.md/linear.app/design-md</loc><loc>https://getdesign.md/linear.app/design-md/x</loc><loc>https://getdesign.md/getdesign.md/design-md</loc><loc>https://getdesign.md/about</loc><loc>https://getdesign.md/a-b/design-md</loc>";
        let names: Vec<_> = from_map(xml).iter().map(|design| kit::text(design, "name").to_owned()).collect();
        assert_eq!(names, ["Linear App", "A B"]);
    }

    #[test]
    fn the_script_is_found() {
        assert_eq!(script_address(r#"<script src="/assets/main-Ab_1-x.js">"#).as_deref(), Some("https://getdesign.md/assets/main-Ab_1-x.js"));
        assert_eq!((script_address("/assets/main-<b>.js"), script_address("")), (None, None));
    }
}
