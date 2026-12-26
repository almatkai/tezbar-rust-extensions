//! Finds recipes with foodle.recipes and reads them from the data their pages have for search engines.
use crate::kit::{self, array, fact, text, App, After, Fact, Fault, Page, Row, View};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://foodle.recipes/";
/// Pages of recipes are heavy with scripts.
const PAGE_LIMIT: usize = 12 * 1024 * 1024;

fn pattern(source: &str) -> Regex {
    // Every pattern is a constant that the tests use.
    Regex::new(source).unwrap_or_else(|_| unreachable!("constant pattern"))
}

static LINK: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?is)<a\b[^>]*?\bhref\s*=\s*["']([^"']*)["'][^>]*>(.*?)</a>"#));
static TITLE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)<h2\b[^>]*>(.*?)</h2>"));
static SOURCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)<cite\b[^>]*>(.*?)</cite>"));
static TIME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)<time\b[^>]*>(.*?)</time>"));
static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<!--.*?-->|</?[a-zA-Z][^>]*>"));
static INLINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)</?(?:a|b|i|u|em|span|strong|sub|sup)(?:\s[^>]*)?>"));
static ENTITY: LazyLock<Regex> = LazyLock::new(|| pattern(r"&(#[xX]?)?([0-9a-zA-Z]{1,8});"));
static DATA: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?is)<script\b[^>]*\btype\s*=\s*["']?application/ld\+json["']?[^>]*>(.*?)</script>"#));
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^P(?:([0-9]+)Y)?(?:([0-9]+)M)?(?:([0-9]+)W)?(?:([0-9]+)D)?(?:T(?:([0-9]+)H)?(?:([0-9]+)M)?(?:([0-9]+)(?:[.][0-9]+)?S)?)?$"));

/// The characters behind the names and numbers HTML has for them.
fn entities(raw: &str) -> String {
    let read = |found: &regex::Captures| {
        let value = &found[2];
        let sign = match found.get(1).map(|kind| kind.as_str().len()) {
            Some(1) => value.parse().ok().and_then(char::from_u32),
            Some(_) => u32::from_str_radix(value, 16).ok().and_then(char::from_u32),
            None => match value {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "deg" => Some('°'),
                "frac12" => Some('½'),
                "frac14" => Some('¼'),
                "frac34" => Some('¾'),
                "ndash" => Some('–'),
                "mdash" => Some('—'),
                "rsquo" => Some('’'),
                "lsquo" => Some('‘'),
                "eacute" => Some('é'),
                _ => None,
            },
        };
        sign.map_or_else(|| found[0].to_owned(), String::from)
    };
    ENTITY.replace_all(raw, read).into_owned()
}

/// Text of a page or of its data on one line. Some sites encode their texts twice.
fn plain(raw: &str) -> String {
    let once = entities(raw);
    // Bold and linked words belong to the text around them, other tags separate it.
    let joined = INLINE.replace_all(&once, "");
    ui::clean_line(&entities(&TAG.replace_all(&joined, " ")), 5000)
}

/// The recipes in a page of results, or nothing when the page has no place for results.
fn results(page: &str) -> Option<Vec<Value>> {
    let (_, list) = page.split_once(r#"id="results""#)?;
    let list = list.split("</main>").next()?;
    let first = |pattern: &Regex, inside: &str| pattern.captures(inside).map(|found| plain(&found[1])).unwrap_or_default();
    let recipes = LINK.captures_iter(list).filter_map(|link| {
        let url = web::safe_link(&entities(&link[1]))?;
        let name = Some(first(&TITLE, &link[2])).filter(|name| !name.is_empty()).unwrap_or_else(|| plain(&link[2]));
        (!name.is_empty()).then(|| json!({"name": name, "url": url, "source": first(&SOURCE, &link[2]), "time": first(&TIME, &link[2])}))
    });
    Some(recipes.collect())
}

fn is_recipe(value: &Value) -> bool {
    value["@type"] == "Recipe" || array(&value["@type"]).iter().any(|kind| kind == "Recipe")
}

/// The recipe in the data of a page: alone, in a list, or in a graph.
fn recipe(page: &str) -> Option<Value> {
    let blocks = DATA.captures_iter(page).filter_map(|found| serde_json::from_str::<Value>(found[1].trim()).ok());
    for block in blocks {
        let entries = [std::slice::from_ref(&block), array(&block), array(&block["@graph"])].concat();
        let nested = entries.iter().flat_map(|entry| array(&entry["@graph"]));
        if let Some(found) = entries.iter().chain(nested).find(|entry| is_recipe(entry)) {
            return Some(found.clone());
        }
    }
    None
}

/// "PT1H30M" in words. A text that is no such duration stays as it is.
fn duration(raw: &str) -> String {
    let raw = plain(raw);
    let Some(found) = DURATION.captures(&raw) else { return raw };
    let units = ["year", "month", "week", "day", "hour", "minute", "second"];
    let parts = units.iter().enumerate().filter_map(|(at, unit)| {
        let count: usize = found.get(at + 1)?.as_str().parse().ok()?;
        (count > 0).then(|| kit::plural(count, unit))
    });
    parts.collect::<Vec<_>>().join(", ")
}

/// A text, a number or a list of them.
fn words(value: &Value) -> String {
    match value {
        Value::Array(list) => list.iter().map(words).filter(|one| !one.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(_) => plain(text(value, "name")),
        other => plain(&kit::show(other)),
    }
}

fn picture(value: &Value) -> Option<String> {
    let first = value.as_array().and_then(|list| list.first()).unwrap_or(value);
    let url = first.as_str().unwrap_or_else(|| text(first, "url"));
    web::safe_link(url).filter(|url| url.starts_with("https://"))
}

/// The steps of a recipe. Some sites group them into sections with a name.
fn steps(value: &Value, depth: usize) -> Vec<String> {
    if depth > 4 {
        return vec![];
    }
    match value {
        Value::Array(list) => list.iter().flat_map(|one| steps(one, depth + 1)).collect(),
        Value::String(all) => entities(&TAG.replace_all(all, "\n")).lines().map(plain).filter(|line| !line.is_empty()).collect(),
        Value::Object(_) if value["itemListElement"].is_array() => steps(&value["itemListElement"], depth + 1),
        Value::Object(_) => {
            let step = Some(plain(text(value, "text"))).filter(|step| !step.is_empty()).unwrap_or_else(|| plain(text(value, "name")));
            if step.is_empty() { vec![] } else { vec![step] }
        }
        _ => vec![],
    }
}

/// Only what is shown is kept of the data.
fn readable(recipe: &Value) -> Value {
    let ingredients = match &recipe["recipeIngredient"] {
        Value::String(one) => vec![plain(one)],
        list => array(list).iter().map(words).filter(|one| !one.is_empty()).collect(),
    };
    json!({
        "description": plain(text(recipe, "description")), "ingredients": ingredients, "steps": steps(&recipe["recipeInstructions"], 0),
        "image": picture(&recipe["image"]), "author": words(&recipe["author"]), "yield": words(&recipe["recipeYield"]), "category": words(&recipe["recipeCategory"]),
        "prep": duration(text(recipe, "prepTime")), "cook": duration(text(recipe, "cookTime")), "total": duration(text(recipe, "totalTime")),
    })
}

fn markdown(name: &str, recipe: &Value) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(name));
    if !recipe.is_object() {
        return out + "\nThis page has no recipe that can be read here. Open it in your browser.\n";
    }
    if let Some(image) = recipe["image"].as_str() {
        out += &format!("\n![Photo](<{}>)\n", image.replace(['<', '>'], ""));
    }
    let description = text(recipe, "description");
    if !description.is_empty() {
        out += &format!("\n## Description\n\n{}\n", ui::escape_markdown(description));
    }
    for (title, field, numbered) in [("Ingredients", "ingredients", false), ("Instructions", "steps", true)] {
        let lines = kit::strings(&recipe[field]);
        if !lines.is_empty() {
            out += &format!("\n## {title}\n\n");
        }
        for (at, line) in lines.iter().enumerate() {
            let sign = if numbered { format!("{}.", at + 1) } else { "-".into() };
            out += &format!("{sign} {}\n", ui::escape_markdown(line));
        }
    }
    out
}

struct Foodle<'a> {
    command: &'a str,
}

impl Foodle<'_> {
    fn by_name(&self) -> bool {
        self.command == "recipe-for"
    }
}

impl App for Foodle<'_> {
    fn home(&self, payload: &Value) -> Value {
        let argument = if self.by_name() { "name" } else { "ingredients" };
        json!({"kind": "search", "server": true, "query": ui::clean_line(text(&payload["argumentValues"], argument), 300)})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "recipe" {
            let url = text(screen, "url").to_owned();
            // Links to pages of a recipe often lead to a newer address of it.
            let reply = kit::read(|| web::Request::get(&url).header("Accept", "text/html").follow().limit(PAGE_LIMIT).timeout(15)).await;
            screen["recipe"] = match reply {
                Ok(reply) if reply.ok() => recipe(&reply.text()).map_or(Value::Null, |found| readable(&found)),
                Ok(reply) => return Err(Fault { link: Some(("Open in Browser".into(), url)), ..Fault::titled("Page Not Available", format!("The website of this recipe answered with HTTP {}.", reply.status)) }),
                Err(error) => return Err(Fault { link: Some(("Open in Browser".into(), url)), ..Fault::titled("Page Not Available", error) }),
            };
            return Ok(());
        }
        let query = text(screen, "query").to_owned();
        screen["rows"] = json!([]);
        if query.is_empty() {
            return Ok(());
        }
        let address = kit::address(SITE, &[("f", if self.by_name() { "t" } else { "i" }), ("q", &query)]);
        let reply = kit::read(|| web::Request::get(&address)).await?;
        if !reply.ok() {
            kit::judge(reply, "Foodle")?;
            return Ok(());
        }
        let found = results(&reply.text()).ok_or_else(|| Fault::titled("Unexpected Page", "Foodle has changed its website, so its results cannot be read here."))?;
        screen["rows"] = json!(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "recipe" {
            let recipe = &screen["recipe"];
            let facts = vec![
                fact("Author", text(recipe, "author")),
                Fact::Line,
                fact("Prep Time", text(recipe, "prep")),
                fact("Cook Time", text(recipe, "cook")),
                fact("Total Time", text(recipe, "total")),
                Fact::Line,
                fact("Yield", text(recipe, "yield")),
                fact("Category", text(recipe, "category")),
            ];
            let mut actions = vec![];
            kit::link(view, &mut actions, "Open in Browser", text(screen, "url"));
            actions.push(kit::copy(view, "Copy Link", text(screen, "url"), "Copied the link"));
            return Page::new(text(screen, "name"), kit::detail(&markdown(text(screen, "name"), recipe), facts, actions));
        }
        let mut children = vec![];
        for recipe in array(&screen["rows"]) {
            let (name, url) = (text(recipe, "name"), text(recipe, "url"));
            let mut actions = vec![view.action("Preview", "push", json!({"kind": "recipe", "name": name, "url": url}))];
            kit::link(view, &mut actions, "Open in Browser", url);
            actions.push(kit::copy(view, "Copy Link", url, "Copied the link"));
            children.push(Row { id: url, title: name, subtitle: text(recipe, "source"), icon: json!("🍽"), accessories: vec![kit::note(text(recipe, "time"))], actions }.build());
        }
        if children.is_empty() {
            children.push(kit::nothing(screen, "Search Foodle", if self.by_name() { "Type the name of a dish." } else { "Type what you want to cook with." }, &[]));
        }
        let hint = if self.by_name() { "Search recipes by name" } else { "Search recipes by ingredients" };
        let mut root = kit::searchable(screen, hint, false, children);
        // The argument of the command stands in the search field when the command opens.
        if screen["searching"] != true {
            root["props"]["searchText"] = screen["query"].clone();
        }
        Page::new("Foodle Recipes", root)
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Foodle { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_read_from_the_page() {
        let page = r#"<a href="/">Foodle</a><main><div id="results"><a href="https://a.example/x?a=1&amp;b=2"><article><h2>Müsli &amp; <b>Milk</b></h2><div><time>1h</time> <cite>a.example</cite></div></article></a>
            <a href='https://b.example/y'>No heading</a><a href="javascript:x">Bad</a><a href="https://c.example/"> </a><button>More</button></div></main><footer><a href="https://d.example">Us</a></footer>"#;
        let found = results(page).unwrap();
        assert_eq!(found, [
            json!({"name": "Müsli & Milk", "url": "https://a.example/x?a=1&b=2", "source": "a.example", "time": "1h"}),
            json!({"name": "No heading", "url": "https://b.example/y", "source": "", "time": ""}),
        ]);
        assert_eq!(results(r#"<main><div id="results"></div></main>"#), Some(vec![]));
        assert_eq!(results("<html>Sorry</html>"), None);
    }

    #[test]
    fn a_recipe_is_found_in_every_form_of_the_data() {
        let entry = r#"{"@type":["Recipe","NewsArticle"],"name":"Суп 🍲"}"#;
        for data in [entry.to_owned(), format!("[{{}},{entry}]"), format!(r#"{{"@graph":[{{"@type":"WebPage"}},{entry}]}}"#), format!(r#"[{{"@graph":[{entry}]}}]"#)] {
            let page = format!("<script type='application/ld+json'>not json</script><SCRIPT id=x type=\"application/ld+json\">\n{data}\n</SCRIPT>");
            assert_eq!(recipe(&page).unwrap()["name"], "Суп 🍲", "{data}");
        }
        for page in ["", r#"<script type="application/ld+json">{"@type":"Person"}</script>"#, r#"<script type="application/ld+json">5</script>"#] {
            assert_eq!(recipe(page), None);
        }
    }

    #[test]
    fn a_recipe_becomes_readable() {
        let shown = readable(&json!({
            "description": "Good &amp;#39;n&#39; <i>quick</i>", "recipeIngredient": ["1 &frac12; cups", 2, null], "author": [{"name": "Ann"}, "Bo"],
            "recipeInstructions": [{"@type": "HowToSection", "name": "First", "itemListElement": [{"@type": "HowToStep", "text": "Mix <b>it</b>."}]}, "Bake.\nEat."],
            "image": [{"url": "https://a.example/i.jpg"}], "recipeYield": 4, "prepTime": "PT1H5M", "cookTime": "about an hour", "totalTime": "P1DT0M", "recipeCategory": ["Main", "Soup"],
        }));
        assert_eq!(text(&shown, "description"), "Good 'n' quick");
        assert_eq!((&shown["ingredients"], &shown["steps"]), (&json!(["1 ½ cups", "2"]), &json!(["Mix it.", "Bake.", "Eat."])));
        assert_eq!(["author", "yield", "prep", "cook", "total", "category"].map(|name| text(&shown, name)), ["Ann, Bo", "4", "1 hour, 5 minutes", "about an hour", "1 day", "Main, Soup"]);
        let page = markdown("A *b*", &shown);
        assert!(page.contains("# A \\*b\\*") && page.contains("\n2. Bake\\.\n") && page.contains("(<https://a.example/i.jpg>)"), "{page}");
        assert!(markdown("A", &Value::Null).contains("browser"));
        assert_eq!(readable(&json!({"recipeInstructions": 5, "image": {"url": "file:///x"}}))["image"], Value::Null);
    }
}
