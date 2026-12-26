//! Braid: pages of the documentation of SEEK's design system, and its icons.
//!
//! The list of pages comes from the original extension's repository and the icons from Braid's own;
//! copies stay on this computer.
use crate::kit::{self, array, list, text, After, App, Call, Fault, Page, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DOCS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/braid/src/resources/docs-map.json";
const ICONS: &str = "https://api.github.com/repos/seek-oss/braid-design-system/contents/packages/icons/svg";
const RAW: &str = "https://raw.githubusercontent.com/seek-oss/braid-design-system/refs/heads/master";
const KEYWORDS: &str = "site/src/App/routes/foundations/iconography/iconsKeywords.ts";
const SITE: &str = "https://seek-oss.github.io/braid-design-system/components";
const DAY: i64 = 86_400_000;
const LARGEST_ICON: usize = 50_000;
const MOST_ICONS: usize = 600;

fn file(ctx: &ExtensionContext, name: &str) -> PathBuf {
    ctx.paths.data_dir.join(format!("braid-{name}.json"))
}

/// A copy that is missing or damaged is only fetched again.
async fn saved(ctx: &ExtensionContext, name: &str) -> Value {
    let bytes = tokio::fs::read(file(ctx, name)).await.unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

async fn save(ctx: &ExtensionContext, name: &str, value: &Value) {
    let (path, folder, text) = (file(ctx, name), ctx.paths.data_dir.clone(), value.to_string());
    let write = move || {
        let new = tempfile::NamedTempFile::new_in(folder).ok()?;
        std::fs::write(new.path(), text).ok()?;
        new.persist(path).ok()
    };
    let _ = tokio::task::spawn_blocking(write).await;
}

/// The sections of the documentation with their pages.
fn sections(raw: &Value) -> Vec<Value> {
    let section = |part: &Value| {
        let pages = array(&part["items"]).iter().filter_map(|page| {
            let (name, url) = (ui::clean_line(text(page, "name"), 200), web::safe_link(text(page, "url"))?);
            (!name.is_empty() && url.starts_with("https://")).then(|| json!({"name": name, "url": url}))
        });
        let pages: Vec<Value> = pages.take(500).collect();
        (!pages.is_empty()).then(|| json!({"title": ui::clean_line(text(part, "section"), 100), "pages": pages}))
    };
    array(raw).iter().filter_map(section).take(50).collect()
}

struct Docs;

impl App for Docs {
    fn home(&self, _: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        // The address names one fixed version, so a copy never gets old.
        let mut docs = sections(&saved(call.ctx, "docs").await);
        if docs.is_empty() {
            let raw = kit::judge(kit::read(|| web::Request::get(DOCS)).await?, "GitHub")?;
            docs = sections(&raw);
            if docs.is_empty() {
                return Err(Fault::titled("Unreadable Answer", "The list of pages is empty. Try again later."));
            }
            save(call.ctx, "docs", &raw).await;
        }
        screen["docs"] = json!(docs);
        Ok(())
    }

    fn draw(&self, _: Call, screen: &Value, view: &mut View) -> Page {
        let sections = array(&screen["docs"]).iter().map(|section| {
            let pages = array(&section["pages"]);
            let title = text(section, "title");
            let rows = pages.iter().map(|page| {
                let url = text(page, "url");
                let actions = view.link_actions("Open in Browser", "Copy URL", url);
                Row { id: url, title: text(page, "name"), icon: json!("📘"), keywords: vec![title.to_owned()], actions, ..Row::default() }.build()
            });
            let rows = rows.collect();
            ui::section(&format!("{title} · {}", kit::count(pages.len(), "page")), rows)
        });
        let sections = sections.collect();
        Page::new("Search Docs", list(sections, json!({"searchBarPlaceholder": "Search the Braid documentation"})))
    }

    async fn act(&self, _: Call<'_>, _: &str, _: Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

/// The component of an icon file: `bulletList.svg` is `IconBulletList`. Files with a dash or a
/// second dot are variants for a state or a platform and have no component of their own.
fn component(file: &str) -> Option<String> {
    let name = file.strip_suffix(".svg").filter(|name| !name.is_empty() && name.len() < 80 && name.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let (first, rest) = name.split_at_checked(1)?;
    Some(format!("Icon{}{rest}", first.to_uppercase()))
}

/// Black becomes white, and shapes without a colour of their own get one.
fn darken(svg: &str) -> String {
    let mut svg = svg.to_owned();
    for part in ["fill", "stroke"] {
        for black in ["#000", "black"] {
            svg = svg.replace(&format!("{part}=\"{black}\""), &format!("{part}=\"#ffffff\""));
        }
    }
    let mut out = String::with_capacity(svg.len() + 200);
    let mut rest = svg.as_str();
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        out.push_str(before);
        let (tag, after) = tag.split_at(tag.find('>').unwrap_or(tag.len()));
        let shape = ["<path", "<rect", "<circle"].iter().any(|name| tag.strip_prefix(name).is_some_and(|rest| rest.starts_with([' ', '\n', '\t', '/'])));
        if shape && !tag.contains("fill=") {
            let (body, slash) = tag.strip_suffix('/').map_or((tag, ""), |body| (body, "/"));
            out.push_str(&format!("{} fill=\"#ffffff\"{slash}", body.trim_end()));
        } else {
            out.push_str(tag);
        }
        rest = after;
        if let Some(after) = rest.strip_prefix('>') {
            out.push('>');
            rest = after;
        }
    }
    out + rest
}

/// Reads `Name: ['a', "b"],` lines of the TypeScript file, whatever stands around them.
fn keywords(source: &str) -> Map<String, Value> {
    let mut found = Map::new();
    let Some((_, body)) = source.split_once("iconsKeywords").and_then(|(_, rest)| rest.split_once('{')) else { return found };
    let mut rest = body;
    while let Some((key, after)) = rest.split_once('[') {
        let key: String = key.trim_end().trim_end_matches(':').chars().rev().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '\'' | '"')).collect();
        let key: String = key.chars().rev().filter(|c| c.is_ascii_alphanumeric()).collect();
        let (mut words, mut open, mut word, mut end) = (vec![], None, String::new(), after.len());
        for (at, c) in after.char_indices() {
            match open {
                None if c == ']' => {
                    end = at;
                    break;
                }
                None if matches!(c, '\'' | '"') => open = Some(c),
                Some(quote) if c == quote => {
                    words.push(ui::clean_line(&std::mem::take(&mut word), 100));
                    open = None;
                }
                Some(_) => word.push(c),
                None => {}
            }
        }
        if key.starts_with("Icon") && found.len() < MOST_ICONS {
            words.truncate(50);
            found.insert(key, json!(words));
        }
        rest = after.get(end..).unwrap_or_default();
    }
    found
}

fn image(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// The icons from GitHub. Pictures that did not change are taken from the last copy.
async fn fetch(old: &Value) -> Result<Value, Fault> {
    let listing = async { kit::judge(kit::read(|| web::Request::get(ICONS).header("Accept", "application/vnd.github+json")).await?, "GitHub") };
    let words = async { kit::accepted(kit::read(|| web::Request::get(format!("{RAW}/{KEYWORDS}"))).await?, "GitHub").map(|reply| reply.text()) };
    let (listing, words) = tokio::join!(listing, words);
    let listing = listing?;
    let files: Vec<(String, String, String)> = array(&listing)
        .iter()
        .filter(|file| file["type"] == "file")
        .filter_map(|file| Some((component(text(file, "name"))?, text(file, "name").to_owned(), text(file, "sha").to_owned())))
        .take(MOST_ICONS)
        .collect();
    if files.is_empty() {
        return Err(Fault::titled("No Icons Found", "Braid may have moved its icons to another folder."));
    }
    let total = files.len();
    let known = |sha: &str| array(&old["icons"]).iter().find(|icon| icon["sha"] == sha).map(|icon| text(icon, "svg").to_owned());
    let jobs = files.into_iter().map(|(name, file, sha)| (known(&sha), name, file, sha)).collect();
    let icons = kit::fan_out(jobs, 12, |(known, name, file, sha)| async move {
        let svg = match known {
            Some(svg) => svg,
            None => {
                let reply = kit::read(|| web::Request::get(format!("{RAW}/packages/icons/svg/{file}")).limit(LARGEST_ICON)).await.ok()?;
                kit::accepted(reply, "GitHub").ok()?.text()
            }
        };
        svg.trim_start().starts_with("<svg").then(|| json!({"name": name, "sha": sha, "svg": svg}))
    })
    .await;
    let icons: Vec<Value> = icons.into_iter().flatten().collect();
    if icons.is_empty() {
        return Err(Fault::titled("Icons Not Loaded", "GitHub gave the list of icons but none of the pictures. Try again later."));
    }
    // An incomplete copy is shown, and completed the next time.
    let complete = icons.len() == total && words.is_ok();
    let words = words.map(|source| keywords(&source)).unwrap_or_default();
    Ok(json!({"at": if complete { kit::now() } else { 0 }, "missing": total - icons.len(), "icons": icons, "keywords": words}))
}

struct Icons;

impl App for Icons {
    fn home(&self, _: Call) -> Value {
        json!({})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let old = saved(call.ctx, "icons").await;
        let any = !array(&old["icons"]).is_empty();
        let fresh = (0..DAY).contains(&kit::now().saturating_sub(old["at"].as_i64().unwrap_or_default()));
        screen["note"] = json!("");
        // Refresh asks again even when the copy is new.
        if any && fresh && screen["data"].is_null() {
            screen["data"] = old;
            return Ok(());
        }
        screen["data"] = match fetch(&old).await {
            Ok(new) => {
                save(call.ctx, "icons", &new).await;
                new
            }
            Err(_) if any => {
                screen["note"] = json!("Older copy, GitHub cannot be reached");
                old
            }
            Err(fault) => return Err(fault),
        };
        Ok(())
    }

    fn draw(&self, _: Call, screen: &Value, view: &mut View) -> Page {
        let data = &screen["data"];
        let again = kit::refresh(view);
        let icons = array(&data["icons"]);
        let cells = icons.iter().map(|icon| {
            let (name, svg) = (text(icon, "name"), text(icon, "svg"));
            let short = name.strip_prefix("Icon").unwrap_or(name);
            let mut words = vec![json!(name), json!(short)];
            words.extend(array(&data["keywords"][name]).iter().cloned());
            let actions = [
                view.action("Paste Icon JSX", "paste", format!("<{name} />")),
                view.action("Open in Browser", "open", format!("{SITE}/{name}")),
                view.action("Copy Icon Name", "copy", name),
                again.clone(),
            ];
            let content = json!({"source": {"light": image(svg), "dark": image(&darken(svg))}});
            ui::node("Grid.Item", json!({"id": name, "title": short, "content": content, "keywords": words, "actionIds": actions}), vec![])
        });
        let cells = cells.collect();
        let mut title = kit::count(icons.len(), "icon");
        let missing = data["missing"].as_u64().unwrap_or_default();
        if missing > 0 {
            title.push_str(&format!(" · {missing} not loaded"));
        }
        if !text(screen, "note").is_empty() {
            title.push_str(&format!(" · {}", text(screen, "note")));
        }
        let grid = ui::node("Grid", json!({"columns": 8, "inset": "large", "searchBarPlaceholder": "Search by name or keyword"}), vec![ui::node("Grid.Section", json!({"title": title}), cells)]);
        Page::new("Search Iconography", grid)
    }

    async fn act(&self, _: Call<'_>, _: &str, _: Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "search-docs" {
        kit::serve(&Docs, ctx, op, payload, state).await
    } else {
        kit::serve(&Icons, ctx, op, payload, state).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_become_components() {
        assert_eq!(["AI.svg", "add.svg", "bulletList.svg"].map(|file| component(file).unwrap()), ["IconAI", "IconAdd", "IconBulletList"]);
        for other in ["arrow-down.ios.svg", "chevron.web.svg", "bookmark-active.svg", "index.ts", ".svg", "a/b.svg", "é.svg"] {
            assert_eq!(component(other), None, "{other}");
        }
    }

    #[test]
    fn dark_icons_are_white() {
        assert_eq!(darken("<svg a=\"1\"><path d=\"M1\"/><rect x=\"1\" fill=\"#000\" /><circle r=\"1\"></circle><g stroke=\"black\"/></svg>"),
            "<svg a=\"1\"><path d=\"M1\" fill=\"#ffffff\"/><rect x=\"1\" fill=\"#ffffff\" /><circle r=\"1\" fill=\"#ffffff\"></circle><g stroke=\"#ffffff\"/></svg>");
        assert_eq!(darken("<path d=\"é"), "<path d=\"é fill=\"#ffffff\"");
        assert_eq!(darken("<pathology/>"), "<pathology/>");
    }

    #[test]
    fn keywords_are_read_from_typescript() {
        let source = "import x;\n// c\nexport const iconsKeywords: Record<IconName, NonEmptyArray<string>> = {\n  IconAI: ['gpt', '!'],\n  // note\n  'IconB': [\n    \"rich ] text\",\n  ],\n};\nconst other = ['x'];";
        assert_eq!(Value::Object(keywords(source)), json!({"IconAI": ["gpt", "!"], "IconB": ["rich ] text"]}));
        for odd in ["", "iconsKeywords", "iconsKeywords = {", "iconsKeywords = { IconA: ['x", "iconsKeywords = { [ [ ] é"] {
            assert!(keywords(odd).len() <= 1, "{odd}");
        }
    }

    #[test]
    fn only_web_pages_are_listed() {
        let raw = json!([{"section": "A", "items": [{"name": "x", "url": "https://a.example/x"}, {"name": "y", "url": "javascript:1"}, {"name": "", "url": "https://a.example"}, 5]}, {"section": "B", "items": []}, null]);
        assert_eq!(sections(&raw), [json!({"title": "A", "pages": [{"name": "x", "url": "https://a.example/x"}]})]);
    }
}
