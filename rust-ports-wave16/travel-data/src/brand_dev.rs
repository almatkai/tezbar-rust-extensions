//! Context.dev (formerly Brand.dev): brands, styleguides and screenshots of companies. What was
//! once retrieved is kept, because every request costs credits.
use crate::shared::{self, list, pairs, plain, Panel, Problem, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.context.dev/v1/brand/";
const SHOWN: usize = 100;
const PAGES: [&str; 9] = ["", "login", "signup", "blog", "careers", "pricing", "terms", "privacy", "contact"];
const BY: [&str; 3] = ["Domain", "Ticker", "Name"];

/// What one command collects.
struct Kind {
    /// Also the name of the store.
    many: &'static str,
    one: &'static str,
    title: &'static str,
    new: &'static str,
    path: &'static str,
}

const BRANDS: Kind = Kind { many: "brands", one: "Brand", title: "Retrieve Brands", new: "Retrieve Brand", path: "retrieve" };
const STYLEGUIDES: Kind =
    Kind { many: "styleguides", one: "Styleguide", title: "Retrieve Styleguides", new: "Retrieve Styleguide", path: "styleguide" };
const SCREENSHOTS: Kind = Kind { many: "screenshots", one: "Screenshot", title: "Take Screenshots", new: "Take Screenshot", path: "screenshot" };

/// The domain in what may be a whole address.
fn domain(raw: &str) -> Option<String> {
    let text = raw.trim().to_lowercase();
    let text = text.split_once("://").map_or(text.as_str(), |(_, rest)| rest);
    let text = text.split(['/', '?', '#']).next()?.trim_end_matches('.');
    let fits = text.contains('.') && !text.starts_with('.') && text.len() < 254 && !text.contains(|c: char| c.is_whitespace() || "@:&=".contains(c));
    fits.then(|| text.to_owned())
}

/// The filled form as a question to the service, or what is wrong with it.
fn question(kind: &Kind, form: &Value) -> Result<Vec<(&'static str, String)>, Problem> {
    let need_domain = |raw: &str| domain(raw).ok_or_else(|| Problem::from("Enter a domain such as apple.com."));
    let value = shared::term(ui::text(form, "value"));
    let quality = || ("prioritize", if form["prioritize"] == "speed" { "speed" } else { "quality" }.to_owned());
    match kind.path {
        "retrieve" => match (ui::text(form, "by"), value.is_empty()) {
            (_, true) => Err("Enter what to search for.".into()),
            ("Ticker", _) => Ok(vec![("ticker", value.to_uppercase())]),
            ("Name", _) => Ok(vec![("name", value)]),
            _ => Ok(vec![("domain", need_domain(&value)?)]),
        },
        "styleguide" => Ok(vec![("domain", need_domain(&value)?), quality()]),
        _ => {
            let full = if form["fullScreenshot"] == true { "true" } else { "false" };
            let mut query = vec![("domain", need_domain(&value)?), ("fullScreenshot", full.into()), quality()];
            let page = ui::text(form, "page");
            if !page.is_empty() && PAGES.contains(&page) {
                query.push(("page", page.to_owned()));
            }
            Ok(query)
        }
    }
}

/// Asks the service and gives the item in the form that is stored.
async fn retrieve(kind: &Kind, payload: &Value, form: &Value) -> Result<Value, Problem> {
    let key = shared::secret(payload, "api_key", "Context.dev", "context.dev")?;
    let query = question(kind, form)?;
    let pairs: Vec<(&str, &str)> = query.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let reply = web::Request::get(shared::address(&format!("{API}{}", kind.path), &pairs)).bearer(key).timeout(90).send().await?;
    let answer = shared::answer(reply, key)?;
    let asked = |name: &str| query.iter().find(|(asked, _)| *asked == name).map(|(_, value)| value.clone()).unwrap_or_default();
    let mut item = match kind.path {
        "retrieve" => answer["brand"].clone(),
        "styleguide" if answer["styleguide"].is_object() => json!({"styleguide": answer["styleguide"]}),
        "screenshot" if web::safe_link(ui::text(&answer, "screenshot")).is_some_and(|link| link.starts_with("https://")) => {
            json!({"screenshot": answer["screenshot"], "screenshotType": answer["screenshotType"], "page": asked("page")})
        }
        _ => Value::Null,
    };
    if !item.is_object() {
        return Err("Context.dev sent an answer this extension cannot read".into());
    }
    let named = [ui::text(&item, "domain"), ui::text(&answer, "domain")].into_iter().find(|name| !name.is_empty()).map(str::to_owned);
    item["domain"] = json!(named.unwrap_or_else(|| asked("domain")));
    if ui::text(&item, "domain").is_empty() {
        return Err("Context.dev sent an answer without a domain".into());
    }
    if kind.path != "retrieve" {
        item["prioritize"] = json!(asked("prioritize"));
    }
    item["created_on"] = json!(shared::stamp());
    Ok(item)
}

async fn items(ctx: &ExtensionContext, kind: &Kind) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, kind.many).await?;
    Ok(list(&store["items"]).iter().filter(|item| item["domain"].is_string()).cloned().collect())
}

async fn change(ctx: &ExtensionContext, kind: &Kind, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let write = move |store: &mut Value| {
        let mut items = list(&store["items"]).to_vec();
        edit(&mut items);
        *store = json!({"items": items});
        Ok(())
    };
    sdk::update_store(ctx, kind.many, write).await.map(|_| ())
}

/// A new brand or styleguide replaces the older one of its domain; screenshots add up.
async fn keep(ctx: &ExtensionContext, kind: &Kind, item: Value) -> Result<(), String> {
    let replace = kind.path != "screenshot";
    let edit = move |items: &mut Vec<Value>| match items.iter_mut().find(|old| replace && old["domain"] == item["domain"]) {
        Some(old) => *old = item,
        None => items.push(item),
    };
    change(ctx, kind, edit).await
}

fn is(item: &Value, wanted: &Value) -> bool {
    item["domain"] == wanted["domain"] && item["created_on"] == wanted["created_on"]
}

fn heading(brand: &Value) -> String {
    let parts = ["title", "slogan"].map(|key| ui::clean_line(ui::text(brand, key), 200));
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" - ")
}

/// A color that the app can draw, or grey.
fn color(raw: &str) -> &str {
    let hex = raw.strip_prefix('#').is_some_and(|hex| matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if hex { raw } else { "secondaryText" }
}

/// All entries of a styleguide part, one level of names deep at a time.
fn facts(panel: &mut Panel, name: &str, value: &Value) {
    if value.is_object() {
        if !name.is_empty() {
            panel.heading(&shared::capital(name));
        }
        for (key, value) in pairs(value) {
            facts(panel, key, value);
        }
    } else if name.to_lowercase().contains("color") || value.as_str().is_some_and(|text| text.starts_with('#')) {
        let text = plain(value);
        let shade = color(&text).to_owned();
        panel.tags(&shared::capital(name), [(text, shade)]);
    } else {
        panel.known(&shared::capital(name), plain(value));
    }
}

fn styleguide(item: &Value) -> Panel {
    let guide = &item["styleguide"];
    let mut panel = Panel::side();
    for (title, key) in [
        ("Colors", "colors"),
        ("Typography", "typography"),
        ("Element Spacing", "elementSpacing"),
        ("Shadows", "shadows"),
        ("Components", "components"),
    ] {
        if guide[key].is_object() {
            panel.heading(title);
            facts(&mut panel, "", &guide[key]);
            panel.gap();
        }
    }
    panel.tags("Mode", [(plain(&guide["mode"]), "blue")]);
    panel.tags("Prioritize", [(plain(&item["prioritize"]), "blue")]);
    panel
}

fn row(view: &mut ui::View, kind: &Kind, item: &Value, delete_first: bool) -> Value {
    let domain = ui::text(item, "domain");
    let id = json!({"domain": domain, "created_on": item["created_on"]});
    let mut actions = vec![];
    match kind.path {
        "retrieve" => {
            actions.push(view.action("View Brand", "view", id.clone()));
            let mut others = [("Remove Brand", "remove", id), ("Search Brand", "form", Value::Null)];
            if !delete_first {
                others.reverse();
            }
            actions.extend(others.map(|(title, verb, data)| view.action(title, verb, data)));
        }
        "styleguide" => {
            for (title, part) in [
                ("Copy Colors as JSON", "colors"),
                ("Copy Typography as JSON", "typography"),
                ("Copy Element Spacing as JSON", "elementSpacing"),
                ("Copy Shadows as JSON", "shadows"),
                ("Copy Components as JSON", "components"),
            ] {
                actions.push(view.action(title, "copy-part", json!([id, part])));
            }
            actions.push(view.action("Search Styleguide", "form", Value::Null));
            actions.push(view.action("Remove Styleguide", "remove", id));
        }
        _ => {
            actions.push(view.action("Take Screenshot", "form", Value::Null));
            actions.push(view.action("Open Screenshot in Browser", "open", ui::text(item, "screenshot")));
            actions.push(view.action("Remove Screenshot", "remove", id));
        }
    }
    let created = ui::text(item, "created_on");
    let subtitle = if kind.path == "retrieve" { heading(item) } else { String::new() };
    let mut row = ui::list_item(&format!("{domain} {created}"), domain, &subtitle, Some(&shared::local(created)), actions);
    match kind.path {
        "retrieve" => {
            if let Some(logo) = item["logos"][0]["url"].as_str().filter(|logo| logo.starts_with("https://")) {
                row["props"]["icon"] = json!(logo);
            }
        }
        "styleguide" => row["children"] = json!([styleguide(item).beside("")]),
        _ => {
            let mut panel = Panel::side();
            panel.tags("Type", [(plain(&item["screenshotType"]), "blue")]);
            let page = plain(&item["page"]);
            panel.known("Page", if page.is_empty() { "Landing page".into() } else { shared::capital(&page) });
            panel.tags("Prioritize", [(plain(&item["prioritize"]), "blue")]);
            row["children"] = json!([panel.beside(&shared::image(ui::text(item, "screenshot")))]);
        }
    }
    row
}

async fn overview(ctx: &ExtensionContext, kind: &Kind, payload: &Value, state: &mut Value) -> CoreResult {
    let items = items(ctx, kind).await?;
    let query = ui::text(state, "query").to_owned();
    let wanted = query.to_lowercase();
    let found = items.iter().filter(|item| format!("{} {}", ui::text(item, "domain"), heading(item)).to_lowercase().contains(&wanted));
    let found: Vec<&Value> = found.take(SHOWN).collect();
    let mut view = ui::View::default();
    let child = if found.is_empty() {
        let mut actions = vec![];
        if kind.path == "retrieve" {
            let what = if query.is_empty() { "Brand".into() } else { format!("\"{query}\"") };
            for by in BY {
                // With a text there is nothing left to fill in.
                let verb = if query.is_empty() { "form" } else { "retrieve" };
                actions.push(view.action(&format!("Search {what} by {by}"), verb, json!({"value": query, "by": by})));
            }
        } else {
            actions.push(view.action(kind.new, "form", json!({"value": query})));
        }
        let title = if items.is_empty() { format!("No {} yet", kind.many) } else { "No results".into() };
        ui::empty("List.EmptyView", &title, &format!("Choose \"{}\" to ask Context.dev.", if kind.path == "retrieve" { "Search" } else { kind.new }), &actions)
    } else {
        let delete_first = payload["preferences"]["action"] != "new";
        let rows = found.iter().map(|item| row(&mut view, kind, item, delete_first)).collect();
        ui::section(&format!("{} {}", items.len(), if items.len() == 1 { kind.one.to_lowercase() } else { kind.many.into() }), rows)
    };
    let mut root = shared::search_list(&query, &format!("Search {}", kind.many), vec![child]);
    root["props"]["isShowingDetail"] = json!(kind.path != "retrieve" && !found.is_empty());
    *state = json!({"query": query});
    Ok(shared::finish(view, state, kind.title, root))
}

fn options(id: &str, title: &str, value: &str, choices: &[(&str, String)]) -> Value {
    let items = choices.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), items.collect())
}

fn form(state: &mut Value, kind: &Kind, given: &Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit(kind.new, "retrieve", Value::Null);
    let settings = view.action("Open Settings", "settings", Value::Null);
    let back = view.callback("back", Value::Null);
    let placeholder = if kind.path == "retrieve" { "apple.com, AAPL or Apple" } else { "apple.com" };
    let title = if kind.path == "retrieve" { "Search" } else { "Domain" };
    let field = json!({"id": "value", "title": title, "placeholder": placeholder, "defaultValue": ui::text(given, "value"), "required": true});
    let mut fields = vec![ui::node("Form.TextField", field, vec![])];
    let quality = options("prioritize", "Prioritize", if given["prioritize"] == "speed" { "speed" } else { "quality" }, &[("quality", "Quality".into()), ("speed", "Speed".into())]);
    match kind.path {
        "retrieve" => {
            let by = BY.iter().find(|by| given["by"] == **by).unwrap_or(&BY[0]);
            fields.push(options("by", "Search By", by, &BY.map(|by| (by, by.to_owned()))));
        }
        "styleguide" => fields.push(quality),
        _ => {
            let full = json!({"id": "fullScreenshot", "title": "", "label": "Full Screenshot", "defaultValue": given["fullScreenshot"] == true,
                "info": "On: the whole page from top to bottom. Off: what a browser window shows first."});
            fields.push(ui::node("Form.Checkbox", full, vec![]));
            let pages = PAGES.map(|page| (page, if page.is_empty() { "Landing Page".into() } else { shared::capital(page) }));
            fields.push(options("page", "Page", ui::text(given, "page"), &pages));
            fields.push(quality);
        }
    }
    let root = ui::node("Form", json!({"actionIds": [submit, settings], "backActionId": back}), fields);
    shared::finish(view, state, kind.new, root)
}

fn brand_markdown(brand: &Value) -> String {
    let stock = ["ticker", "exchange"].map(|key| plain(&brand["stock"][key]));
    let stock = stock.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ");
    let title = [ui::text(brand, "title"), ui::text(brand, "domain")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let mut text = format!("# {}", shared::safe(title));
    if !stock.is_empty() {
        text.push_str(&format!(" ({})", shared::safe(&stock)));
    }
    let description = ui::text(brand, "description");
    if !description.is_empty() {
        text.push_str(&format!("\n\n{}", shared::safe(description)));
    }
    for (title, key) in [("Logos", "logos"), ("Backdrops", "backdrops")] {
        let images = list(&brand[key]).iter().take(12).map(|image| shared::image(ui::text(image, "url"))).filter(|image| !image.is_empty());
        let images = images.collect::<Vec<_>>().join("\n\n");
        if !images.is_empty() {
            text.push_str(&format!("\n\n---\n\n## {title}\n\n{images}"));
        }
    }
    text
}

fn brand_panel(brand: &Value) -> Panel {
    let mut panel = Panel::detail();
    panel.known("Domain", ui::text(brand, "domain"));
    panel.known("Slogan", ui::text(brand, "slogan"));
    let colors = list(&brand["colors"]).iter().take(20).map(|shade| {
        let hex = ui::text(shade, "hex");
        (if ui::text(shade, "name").is_empty() { hex } else { ui::text(shade, "name") }.to_owned(), color(hex))
    });
    panel.tags("Colors", colors);
    for font in list(&brand["fonts"]).iter().take(20) {
        panel.text(&shared::capital(ui::text(font, "usage")), ui::text(font, "name"));
    }
    panel.gap();
    for social in list(&brand["socials"]).iter().take(30) {
        let name = match ui::text(social, "type") {
            "x" => "X".into(),
            "linkedin" => "LinkedIn".into(),
            "youtube" => "YouTube".into(),
            "github" => "GitHub".into(),
            other => shared::capital(other),
        };
        let url = ui::text(social, "url");
        panel.link(&name, url, url);
    }
    panel.gap();
    for (title, key) in [
        ("Street", "street"),
        ("City", "city"),
        ("Country", "country"),
        ("Country Code", "country_code"),
        ("State / Province", "state_province"),
        ("State Code", "state_code"),
        ("Postal Code", "postal_code"),
        ("Additional Info", "additional_info"),
    ] {
        panel.text(title, plain(&brand["address"][key]));
    }
    panel.gap();
    let email = ui::text(brand, "email");
    match shared::mail_link(email, "", "") {
        Some(mail) => panel.link("Email", email, &mail),
        None => panel.known("Email", email),
    }
    panel.known("Phone", ui::text(brand, "phone"));
    if let Some(adult) = brand["is_nsfw"].as_bool() {
        panel.text("Content Rating", if adult { "Not safe for work" } else { "Safe for work" });
    }
    panel.gap();
    for industry in list(&brand["industries"]["eic"]).iter().take(20) {
        panel.text(ui::text(industry, "industry"), ui::text(industry, "subindustry"));
    }
    panel.gap();
    for (name, link) in pairs(&brand["links"]).take(20) {
        let link = link.as_str().unwrap_or_default();
        panel.link(&shared::capital(name), link, link);
    }
    panel
}

fn brand_page(state: &mut Value, brand: &Value) -> Value {
    let mut view = ui::View::default();
    let domain = ui::text(brand, "domain");
    let mut actions = vec![view.action(&format!("Go to {domain}"), "open", format!("https://{domain}"))];
    for (index, logo) in list(&brand["logos"]).iter().take(9).enumerate() {
        actions.push(view.action(&format!("Open Logo {} in Browser", index + 1), "open", ui::text(logo, "url")));
    }
    actions.push(view.action("Copy as JSON", "copy", brand.to_string()));
    let back = view.callback("back", Value::Null);
    let mut root = brand_panel(brand).page(&brand_markdown(brand), &actions);
    root["props"]["backActionId"] = json!(back);
    shared::finish(view, state, domain, root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = match command {
        "retrieve-brands" => &BRANDS,
        "retrieve-styleguides" => &STYLEGUIDES,
        "take-screenshots" => &SCREENSHOTS,
        _ => return Err("Unknown command".into()),
    };
    let (verb, data) = match op {
        RUN => {
            let query = shared::argument(payload, "search");
            *state = json!({"query": query});
            if !query.is_empty() {
                let wanted = domain(&query);
                if let Some(brand) = items(ctx, kind).await?.iter().find(|brand| brand["domain"].as_str() == wanted.as_deref()) {
                    return Ok(brand_page(state, brand));
                }
            }
            return overview(ctx, kind, payload, state).await;
        }
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            return overview(ctx, kind, payload, state).await;
        }
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "form" => return Ok(form(state, kind, &data)),
        "retrieve" => {
            let given = if data.is_object() { data } else { payload["formValues"].clone() };
            let item = match retrieve(kind, payload, &given).await {
                Ok(item) => item,
                Err(problem) => return Ok(shared::notify(form(state, kind, &given), &problem.text, false)),
            };
            keep(ctx, kind, item.clone()).await?;
            state["query"] = json!("");
            let done = format!("{} saved", kind.one);
            let reply = if kind.path == "retrieve" { brand_page(state, &item) } else { overview(ctx, kind, payload, state).await? };
            return Ok(shared::notify(reply, &done, true));
        }
        "view" => {
            if let Some(brand) = items(ctx, kind).await?.iter().find(|item| is(item, &data)) {
                return Ok(brand_page(state, brand));
            }
        }
        "copy-part" => {
            let items = items(ctx, kind).await?;
            let item = items.iter().find(|item| is(item, &data[0])).ok_or("This styleguide was removed")?;
            return ui::copy_text(ctx, &item["styleguide"][data[1].as_str().unwrap_or_default()].to_string(), "Copied").await;
        }
        "remove" => {
            let question = format!("Remove the saved {} of {}?", kind.one.to_lowercase(), ui::text(&data, "domain"));
            if !shared::confirm(ctx, &question, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, kind, move |items| items.retain(|item| !is(item, &data))).await?;
            return Ok(shared::notify(overview(ctx, kind, payload, state).await?, "Removed", true));
        }
        _ => {}
    }
    overview(ctx, kind, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_found_in_an_address() {
        for (raw, wanted) in [("Apple.com", "apple.com"), ("https://www.apple.com/store?x=1", "www.apple.com"), ("пример.рф.", "пример.рф")] {
            assert_eq!(domain(raw).as_deref(), Some(wanted));
        }
        for bad in ["", "apple", ".com", "a b.com", "me@a.com", "a.com&name=x", "https://"] {
            assert_eq!(domain(bad), None, "{bad}");
        }
    }

    #[test]
    fn forms_become_questions() {
        let ask = |kind, form: Value| question(kind, &form).map_err(|problem| problem.text);
        assert_eq!(ask(&BRANDS, json!({"value": "aapl", "by": "Ticker"})), Ok(vec![("ticker", "AAPL".into())]));
        assert_eq!(ask(&BRANDS, json!({"value": "Яндекс", "by": "Name"})), Ok(vec![("name", "Яндекс".into())]));
        assert!(ask(&BRANDS, json!({"value": "apple", "by": "Domain"})).is_err() && ask(&BRANDS, json!({"value": " ", "by": "Name"})).is_err());
        let shot = ask(&SCREENSHOTS, json!({"value": "a.com", "fullScreenshot": true, "page": "blog", "prioritize": "speed"})).unwrap();
        assert_eq!(shot, [("domain", "a.com".into()), ("fullScreenshot", "true".into()), ("prioritize", "speed".into()), ("page", "blog".into())]);
        assert_eq!(ask(&SCREENSHOTS, json!({"value": "a.com", "page": "admin"})).unwrap().len(), 3);
    }

    #[test]
    fn a_brand_is_shown_with_whatever_is_known() {
        let brand = json!({"domain": "a.com", "title": "A*", "stock": {"ticker": "A", "exchange": "NYSE"}, "colors": [{"hex": "#ff0000", "name": "Red"}, {"hex": "red;"}],
            "logos": [{"url": "https://a.com/l.png"}, {"url": "http://a.com/x.png"}], "socials": [{"type": "x", "url": "javascript:1"}], "links": {"blog": null}});
        assert_eq!(brand_markdown(&brand), "# A\\* (A, NYSE)\n\n---\n\n## Logos\n\n![](https://a.com/l.png)");
        let page = brand_panel(&brand).page("", &[]);
        let tags = &page["metadata"]["children"][2]["children"];
        assert_eq!((&tags[0]["props"]["color"], &tags[1]["props"]["color"]), (&json!("#ff0000"), &json!("secondaryText")));
        assert_eq!(brand_markdown(&json!({"domain": "a.com"})), "# a\\.com");
        assert!(!list(&brand_panel(&Value::Null).page("", &[])["metadata"]["children"]).is_empty());
    }

    #[test]
    fn a_styleguide_lists_every_part() {
        let guide = json!({"styleguide": {"mode": "dark", "colors": {"accent": "#ff0000"}, "typography": {"p": {"fontWeight": 400}}, "shadows": null}});
        let panel = styleguide(&guide).beside("");
        let titles: Vec<&str> = list(&panel["metadata"]["children"]).iter().map(|row| ui::text(&row["props"], "title")).collect();
        assert_eq!(titles, ["Colors", "Accent", "", "Typography", "P", "FontWeight", "", "Mode"]);
    }
}
