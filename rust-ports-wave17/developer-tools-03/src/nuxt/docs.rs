//! The lists that nuxt.com publishes: documentation pages, Nuxt UI components and modules.
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const DOCS: &str = "https://nuxt.com/llms.txt";
const UI: &str = "https://ui.nuxt.com/llms.txt";
const MODULES: &str = "https://api.nuxt.com/modules";
const UI_DOCS: &str = "https://ui.nuxt.com/docs";
const FRESH: Duration = Duration::from_secs(30 * 60);

/// HTML elements that Nuxt UI styles, with their place in its documentation.
const ELEMENTS: [(&str, &str); 16] = [
    ("h1", "headers-and-text#heading-1"),
    ("h2", "headers-and-text#heading-2"),
    ("h3", "headers-and-text#heading-3"),
    ("h4", "headers-and-text#heading-4"),
    ("p", "headers-and-text#paragraph"),
    ("strong", "headers-and-text#strong"),
    ("em", "headers-and-text#emphasis"),
    ("a", "headers-and-text#links"),
    ("blockquote", "headers-and-text#blockquotes"),
    ("hr", "headers-and-text#horizontal-rules"),
    ("ul", "lists-and-tables#unordered-list"),
    ("ol", "lists-and-tables#ordered-list"),
    ("table", "lists-and-tables#table"),
    ("img", "images-and-embeds"),
    ("code", "code"),
    ("pre", "code"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub description: String,
    /// The part of the address after the root of the documentation; also the id of the row.
    pub path: String,
    pub address: String,
    pub markdown: String,
    pub group: String,
    pub prose: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub name: String,
    pub npm: String,
    pub description: String,
    pub category: String,
    pub icon: Option<String>,
    pub github: Option<String>,
    pub website: Option<String>,
}

impl Page {
    /// The name to write in a template.
    pub fn component(&self, prefix: &str) -> String {
        if self.prose { format!("Prose{}", self.title) } else { format!("{prefix}{}", self.title) }
    }

    fn slug(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }
}

type Known = HashMap<&'static str, (Instant, Arc<str>)>;
static CACHE: Mutex<Option<Known>> = Mutex::new(None);

pub fn forget() {
    *CACHE.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

async fn fetch(address: &'static str) -> Result<Arc<str>, String> {
    let known = CACHE.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|all| all.get(address).cloned());
    if let Some((_, text)) = known.filter(|(at, _)| at.elapsed() < FRESH) {
        return Ok(text);
    }
    let reply = Request::get(address).follow().limit(8 * 1024 * 1024).timeout(20).send().await?.success()?;
    let text: Arc<str> = reply.text().into();
    CACHE.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(address, (Instant::now(), text.clone()));
    Ok(text)
}

/// A list the site sent, or a clear message when its form is a new one.
fn some<T>(list: Vec<T>) -> Result<Vec<T>, String> {
    if list.is_empty() {
        // The next attempt has to ask the site again.
        forget();
        return Err("The site answered, but not with the expected list. Try again later.".into());
    }
    Ok(list)
}

pub async fn pages() -> Result<Vec<Page>, String> {
    some(parse_pages(&fetch(DOCS).await?))
}

pub async fn components() -> Result<Vec<Page>, String> {
    let mut all = some(parse_components(&fetch(UI).await?))?;
    all.extend(ELEMENTS.iter().map(|(name, place)| {
        let page = place.split('#').next().unwrap_or(place);
        let mut title = (*name).to_owned();
        if let Some(first) = title.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        Page {
            title,
            description: format!("The <{name}> element"),
            path: format!("element/{name}"),
            address: format!("{UI_DOCS}/typography/{place}"),
            markdown: format!("https://ui.nuxt.com/raw/docs/typography/{page}.md"),
            group: PROSE.into(),
            prose: true,
        }
    }));
    Ok(all)
}

pub async fn modules() -> Result<Vec<Module>, String> {
    let value: Value = serde_json::from_str(&fetch(MODULES).await?).map_err(|_| {
        forget();
        "The list of modules could not be read. Try again later."
    })?;
    some(parse_modules(&value))
}

const PROSE: &str = "Prose Components";

/// A line `- [Title](address): description`.
fn entry(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.trim().strip_prefix("- [")?;
    let (title, rest) = rest.split_once("](")?;
    let (address, rest) = rest.split_once(')')?;
    Some((title.trim(), address, rest.trim_start_matches(':').trim()))
}

fn words(slug: &str) -> String {
    let word = |part: &str| match part {
        "api" | "ai" | "cli" | "seo" => part.to_uppercase(),
        _ => part.chars().take(1).flat_map(char::to_uppercase).chain(part.chars().skip(1)).collect(),
    };
    slug.split('-').map(word).collect::<Vec<_>>().join(" ")
}

fn parse_pages(text: &str) -> Vec<Page> {
    let page = |line: &str| {
        let (title, markdown, description) = entry(line)?;
        // The newest version is the only one in the list, so its number is taken from there.
        let rest = markdown.strip_prefix("https://nuxt.com/raw/docs/")?.strip_suffix(".md")?;
        let (version, path) = rest.split_once('/')?;
        if !version.starts_with(|c: char| c.is_ascii_digit()) || !clean(path) {
            return None;
        }
        let folder: Vec<String> = path.rsplit_once('/').map(|(folder, _)| folder).unwrap_or(path).split('/').map(words).collect();
        Some(Page {
            title: ui::clean_line(title, 200),
            description: ui::clean_line(description, 400),
            path: path.into(),
            address: format!("https://nuxt.com/docs/{version}/{path}"),
            markdown: markdown.into(),
            group: folder.join(" › "),
            prose: false,
        })
    };
    unique(text.lines().filter_map(page).collect())
}

/// Whether a path has only the characters of the pages of the site.
fn clean(path: &str) -> bool {
    !path.is_empty() && !path.contains("..") && path.chars().all(|c| c.is_ascii_alphanumeric() || "-_/.".contains(c))
}

fn unique(mut pages: Vec<Page>) -> Vec<Page> {
    let mut seen = std::collections::HashSet::new();
    pages.retain(|page| seen.insert(page.path.clone()));
    pages
}

fn parse_components(text: &str) -> Vec<Page> {
    let page = |line: &str| {
        let (title, markdown, description) = entry(line)?;
        let path = markdown.strip_prefix("https://ui.nuxt.com/raw/docs/")?.strip_suffix(".md")?;
        let (folder, name) = path.split_once('/')?;
        let prose = folder == "typography";
        // Among the pages about text only those of a component are named after one.
        let named = !prose || title.starts_with("Prose");
        if !(prose || folder == "components") || !named || !clean(name) || name.contains('/') {
            return None;
        }
        let title = title.strip_prefix("Prose").unwrap_or(title);
        Some(Page {
            title: ui::clean_line(title, 100),
            description: ui::clean_line(description, 400),
            path: path.into(),
            address: format!("{UI_DOCS}/{path}"),
            markdown: markdown.into(),
            group: if prose { PROSE } else { "Components" }.into(),
            prose,
        })
    };
    unique(text.lines().filter_map(page).collect())
}

fn parse_modules(value: &Value) -> Vec<Module> {
    let link = |value: &Value| value.as_str().and_then(web::safe_link);
    let module = |value: &Value| {
        let name = ui::clean_line(ui::text(value, "name"), 200);
        let npm = ui::clean_line(ui::text(value, "npm"), 214);
        if name.is_empty() {
            return None;
        }
        let icon = ui::text(value, "icon");
        let icon = match icon {
            "" => None,
            full if full.starts_with("https://") => web::safe_link(full),
            file if !clean(file) => None,
            file if file.ends_with(".svg") => Some(format!("https://raw.githubusercontent.com/nuxt/modules/main/icons/{file}")),
            file => Some(format!("https://ipx.nuxt.com/s_80,f_auto/gh/nuxt/modules/main/icons/{file}")),
        };
        Some(Module {
            npm: if npm.is_empty() { name.clone() } else { npm },
            description: ui::clean_line(ui::text(value, "description"), 400),
            category: ui::clean_line(ui::text(value, "category"), 100),
            icon,
            github: link(&value["github"]),
            website: link(&value["website"]).filter(|site| Some(site) != link(&value["github"]).as_ref()),
            name,
        })
    };
    let mut seen = std::collections::HashSet::new();
    let all = value["modules"].as_array().into_iter().flatten().filter_map(module);
    all.filter(|module| seen.insert(module.name.clone())).collect()
}

/// `InputMenu`, `inputMenu` and `input menu` as `input-menu`.
fn kebab(name: &str) -> String {
    let mut out = String::new();
    let mut last = ' ';
    for c in name.trim().chars() {
        if c.is_uppercase() && (last.is_lowercase() || last.is_ascii_digit()) {
            out.push('-');
        }
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
        last = c;
    }
    out.trim_matches('-').to_owned()
}

/// The theme section of a component. `name` can carry the prefix of the project, `Prose`, or the
/// brackets of a tag.
pub fn theme(pages: &[Page], name: &str, prefix: &str) -> Option<String> {
    let name = name.trim().trim_start_matches(['<', '/']).split([' ', '\n', '>', '/']).next().unwrap_or_default();
    let address = |page: &Page| if page.prose { page.address.clone() } else { format!("{}#theme", page.address) };
    let find = |name: &str, prose: bool| pages.iter().find(|page| page.prose == prose && page.slug() == kebab(name)).map(address);
    if let Some(rest) = name.strip_prefix("Prose").or_else(|| name.strip_prefix("prose")).map(|rest| rest.trim_start_matches('-')).filter(|rest| !rest.is_empty()) {
        return find(rest, true);
    }
    // `User` begins with the usual prefix, but the rest is no component.
    let short = Some(prefix).filter(|p| !p.is_empty()).and_then(|prefix| name.strip_prefix(prefix)).unwrap_or(name);
    [short, name].into_iter().find_map(|name| find(name, false)).or_else(|| find(name, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "# Nuxt UI\n- [Button](https://ui.nuxt.com/raw/docs/components/button.md): A button.\n- [InputMenu](https://ui.nuxt.com/raw/docs/components/input-menu.md)\n- [User](https://ui.nuxt.com/raw/docs/components/user.md): Привет\n- [Introduction](https://ui.nuxt.com/raw/docs/typography.md): x\n- [Code](https://ui.nuxt.com/raw/docs/typography/code.md): x\n- [ProseCardGroup](https://ui.nuxt.com/raw/docs/typography/card-group.md): Cards\n- [Bad](https://evil.example/raw/docs/components/a.md)\n- [Bad](https://ui.nuxt.com/raw/docs/components/../a.md)\n- [broken\n";

    #[test]
    fn components_are_found_by_every_spelling() {
        let pages = parse_components(LIST);
        let names: Vec<String> = pages.iter().map(|page| page.component("U")).collect();
        assert_eq!(names, ["UButton", "UInputMenu", "UUser", "ProseCardGroup"]);
        let theme = |name: &str| theme(&pages, name, "U").map(|a| a.replace(UI_DOCS, ""));
        for name in ["UButton", "button", "<UButton label=\"a\">", "</UButton>", "Button"] {
            assert_eq!(theme(name).as_deref(), Some("/components/button#theme"), "{name}");
        }
        assert_eq!(theme("input menu"), None);
        assert_eq!(theme("inputMenu").as_deref(), Some("/components/input-menu#theme"));
        assert_eq!(theme("User").as_deref(), Some("/components/user#theme"));
        assert_eq!(theme("ProseCardGroup").as_deref(), Some("/typography/card-group"));
        assert_eq!(theme("card-group").as_deref(), Some("/typography/card-group"));
        for name in ["", "Кнопка 👋", "Prose", "missing", "<"] {
            assert_eq!(theme(name), None, "{name}");
        }
    }

    #[test]
    fn pages_have_sections() {
        let text = "- [Introduction](https://nuxt.com/raw/docs/4.x/getting-started/introduction.md): Goal\n- [useFetch](https://nuxt.com/raw/docs/4.x/api/composables/use-fetch.md): Fetch\n- [Blog](https://nuxt.com/raw/blog/v4.md)\n- [Community](https://nuxt.com/raw/docs/4.x/community.md)";
        let pages = parse_pages(text);
        assert_eq!(pages.iter().map(|p| p.group.as_str()).collect::<Vec<_>>(), ["Getting Started", "API › Composables", "Community"]);
        assert_eq!(pages[1].address, "https://nuxt.com/docs/4.x/api/composables/use-fetch");
        assert!(parse_pages("<html>").is_empty());
    }

    #[test]
    fn modules_survive_missing_fields() {
        let value = serde_json::json!({"modules": [
            {"name": "a11y", "npm": "@nuxt/a11y", "icon": "nuxt.svg", "github": "https://github.com/nuxt/a11y", "website": "https://github.com/nuxt/a11y", "category": "Devtools"},
            {"name": "b", "icon": "b.png", "website": "javascript:1"}, {"npm": "none"}, 5, {"name": "b"}, {"name": "c", "icon": "../x"}
        ]});
        let modules = parse_modules(&value);
        assert_eq!(modules.iter().map(|m| m.npm.as_str()).collect::<Vec<_>>(), ["@nuxt/a11y", "b", "c"]);
        assert!(modules[0].website.is_none() && modules[0].github.is_some() && modules[1].website.is_none());
        assert!(modules[1].icon.as_deref().unwrap().contains("ipx") && modules[2].icon.is_none());
        assert!(parse_modules(&serde_json::json!([])).is_empty());
    }
}
