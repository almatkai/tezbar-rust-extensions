//! Send to Kindle: the article in the browser becomes an e-book, goes out by e-mail or through
//! Amazon's app, and rules for each website decide what to leave out and what to put on the cover.
mod article;
mod book;
mod covers;
mod delivery;
mod mail;
mod shelf;
mod skills;

use crate::{files, kit::{self, array, text, After, App, Fact, Fault, Page, Row, Setup, View, ROWS}, pictures, tab};
use article::Article;
use covers::Picture;
use delivery::{Parcel, Way};
use serde_json::{json, Value};
use shelf::Source;
use skills::Skill;
use std::{path::{Path, PathBuf}, sync::Arc};
use tezbar_extension_sdk::{self as sdk, read_store, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

/// What the skills say about one page.
struct Rules {
    filters: Vec<String>,
    covers: Vec<String>,
}

fn rules(all: &[Skill], url: &Url) -> Rules {
    let mut rules = Rules { filters: vec![], covers: vec![] };
    for skill in skills::matching(all, &skills::domain_of(url)) {
        for (list, css) in [(&mut rules.filters, &skill.selector), (&mut rules.covers, &skill.cover_selector)] {
            for one in skills::split(css) {
                if !list.contains(&one) {
                    list.push(one);
                }
            }
        }
    }
    rules
}

async fn read_article(source: &Arc<Source>, filters: Vec<String>) -> Result<Article, Fault> {
    let source = Arc::clone(source);
    let article = kit::blocking(move || article::read(&source.html, &source.url, &filters)).await?;
    article.map_err(|error| Fault::titled("No Article Found", error))
}

/// The cover picture, where it comes from, and how many cover skills are not valid.
async fn choose_cover(source: &Source, selectors: &[String], markdown: &str) -> (Option<Picture>, &'static str, usize) {
    let found = covers::by_skill(&source.html, &source.url, selectors).await;
    if found.cover.is_some() {
        return (found.cover, "Cover Skill", found.invalid);
    }
    for address in book::pictures(markdown).iter().take(5) {
        // A tiny picture only counts visits.
        if let Some(picture) = covers::fetch(address, &source.url).await.filter(|picture| picture.width >= 50 && picture.height >= 50) {
            return (Some(picture), "First article image", found.invalid);
        }
    }
    (None, "No cover found", found.invalid)
}

fn ignored(count: usize) -> String {
    if count == 0 { String::new() } else { format!(" {} not valid CSS and ignored.", if count == 1 { "1 selector is".into() } else { format!("{count} selectors are") }) }
}

/// Changes the skills and hands back what the change returned.
async fn change_skills<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Skill>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, skills::STORE, move |store| {
        let mut all = skills::list(store);
        let result = work(&mut all)?;
        skills::write(store, &all);
        Ok(result)
    })
    .await
}

/// A field that takes over a value brought by another screen.
fn input(kind: &str, id: &str, title: &str, screen: &Value, extra: Value) -> Value {
    let mut field = kit::field(kind, id, title, screen, json!(""), extra);
    field["props"]["value"] = field["props"]["defaultValue"].clone();
    field
}

struct Kindle(Setup);

impl Kindle {
    fn with_cover(&self) -> bool {
        self.0.preferences["shareEpubCover"] != false
    }

    fn with_links(&self) -> bool {
        !self.0.flag("disableArticleLinks")
    }

    /// The command without a view: reads the page, asks, and sends.
    async fn direct(&self, ctx: &ExtensionContext) -> CoreResult {
        let Some(way) = delivery::way(ctx).await? else {
            let params = json!({"commandName": "set-change-sending-method", "launchContext": {}});
            let opened = ctx.host("host.window.launchCommand", params).await.and_then(|reply| ui::checked(reply, ""));
            let hint = "Choose how to send with “Set / Change Sending Method”";
            return if opened.is_ok() { Ok(sdk::no_view(hint)) } else { Err(format!("{hint} first")) };
        };
        let (_, source) = shelf::open("", "").await?;
        let rules = rules(&skills::all(ctx).await?, &source.url);
        let article = read_article(&source, rules.filters).await?;
        let mut invalid = article.invalid;
        let mut cover = None;
        if self.with_cover() {
            let (picture, _, wrong) = choose_cover(&source, &rules.covers, &article.markdown).await;
            cover = picture.map(|picture| picture.bytes);
            invalid += wrong;
        }
        if let Way::Email(account) = &way {
            let message = format!("“{}” goes as an e-book to {}, from {}.", article.title, account.kindle, account.sender);
            if !kit::confirm(ctx, "Send to Kindle?", &message, "Send").await? {
                return Ok(sdk::no_view("Nothing was sent"));
            }
        }
        let site = skills::site_of(&source.url);
        let parcel = Parcel { url: &source.url, site: &site, title: &article.title, markdown: &article.markdown, language: &article.language, cover, links: self.with_links() };
        let (_, message) = delivery::deliver(ctx, &way, parcel).await?;
        Ok(sdk::no_view(&format!("{message}{}", ignored(invalid))))
    }

    async fn load_preview(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let way = delivery::way(ctx).await?;
        screen["setup"] = json!(way.is_none());
        let Some(way) = way else { return load_setup(ctx, screen).await };
        screen["address"] = json!(way.address());
        let result = self.read_page(ctx, screen).await;
        if result.is_err() {
            // The next attempt starts with the page that the browser shows then.
            screen["page"] = Value::Null;
            screen["url"] = Value::Null;
        }
        result
    }

    /// Reads the article again only when the filters changed, so an edited text stays.
    async fn read_page(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (page, source) = shelf::open(text(screen, "page"), text(screen, "url")).await?;
        let same = screen["page"] == page.as_str();
        screen["page"] = json!(page);
        screen["url"] = json!(source.url.as_str());
        let rules = rules(&skills::all(ctx).await?, &source.url);
        if !same || screen["filters"] != json!(rules.filters) {
            let article = read_article(&source, rules.filters.clone()).await?;
            screen["title"] = json!(article.title);
            screen["markdown"] = json!(article.markdown);
            screen["language"] = json!(article.language);
            screen["invalid"] = json!(article.invalid);
            screen["filters"] = json!(rules.filters);
            screen["covers"] = Value::Null;
        }
        if !self.with_cover() {
            screen["method"] = json!("Disabled by preference");
        } else if screen["covers"] != json!(rules.covers) {
            let (picture, method, invalid) = choose_cover(&source, &rules.covers, text(screen, "markdown")).await;
            source.set_cover(picture.map(|picture| picture.bytes));
            screen["method"] = json!(method);
            screen["invalidCovers"] = json!(invalid);
            screen["covers"] = json!(rules.covers);
        }
        screen["hasCover"] = json!(source.cover().is_some());
        Ok(())
    }

    fn draw_preview(&self, screen: &Value, view: &mut View) -> Page {
        let (title, page, url) = (text(screen, "title"), &screen["page"], &screen["url"]);
        let (body, address) = (text(screen, "markdown"), text(screen, "address"));
        let markdown = format!("# {}\n\n{body}", ui::escape_markdown(title));
        let site = Url::parse(text(screen, "url")).map(|url| skills::site_of(&url)).unwrap_or_default();
        let send = if screen["sent"] == true { "Send Again" } else { "Send to Kindle" };
        let mut ids = vec![view.action(send, "send", json!({"address": address}))];
        if screen["hasCover"] == true {
            ids.push(view.action("View Cover", "push", json!({"kind": "cover", "page": page, "url": url, "title": title, "method": screen["method"]})));
        }
        ids.extend([
            view.action("Add Cover Skill", "push", json!({"kind": "covers", "page": page, "url": url})),
            view.action("Add Filter Skill", "push", json!({"kind": "selectors", "page": page, "url": url, "server": true})),
            view.action("Edit Content", "push", json!({"kind": "edit", "values": {"title": title, "content": body}})),
            view.action("Copy Original Source Code", "copy-source", Value::Null),
            view.action("Copy Markdown", "copy-markdown", Value::Null),
            kit::danger(view, "Reset Cover Skills for This Domain", "reset", "cover"),
            kit::danger(view, "Reset Filter Skills for This Domain", "reset", "filter"),
            kit::danger(view, "Reset All Skills for This Domain", "reset", "all"),
            view.action("Reveal Output Folder", "reveal", Value::Null),
        ]);
        let invalid = [&screen["invalid"], &screen["invalidCovers"]].into_iter().filter_map(Value::as_u64).sum::<u64>();
        let facts = vec![
            Fact::Label("Kindle Title", title.into()),
            Fact::Label("Domain", site),
            Fact::Label("Send To", if address.is_empty() { "Send to Kindle app".into() } else { address.into() }),
            Fact::Label("Cover", if screen["hasCover"] == true { "Included".into() } else { "None".into() }),
            Fact::Label("Cover Method", text(screen, "method").into()),
            Fact::Label("Skills", ignored(usize::try_from(invalid).unwrap_or_default())),
        ];
        Page::new(title, kit::detail(&ui::bounded(&markdown, 900_000), facts, ids))
    }

    async fn send(&self, ctx: &ExtensionContext, data: &Value, screen: &mut Value) -> Result<After, Fault> {
        let way = delivery::way(ctx).await?.ok_or("Choose how to send first")?;
        if data["address"] != way.address() {
            screen["address"] = json!(way.address());
            return Err(Fault::titled("Address Changed", "The sending method was changed in the meantime. Check the address and send again."));
        }
        let (page, source) = shelf::open(text(screen, "page"), text(screen, "url")).await?;
        screen["page"] = json!(page);
        let cover = source.cover().filter(|_| self.with_cover()).map(|bytes| bytes.to_vec());
        let site = skills::site_of(&source.url);
        let parcel = Parcel { url: &source.url, site: &site, title: text(screen, "title"), markdown: text(screen, "markdown"), language: text(screen, "language"), cover, links: self.with_links() };
        let (title, message) = delivery::deliver(ctx, &way, parcel).await?;
        screen["sent"] = json!(true);
        Ok(After::Said(title, message))
    }
}

async fn load_setup(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let saved = delivery::saved(ctx).await?;
    screen["method"] = json!(if saved["sendMethod"] == "email" { "email" } else { "app" });
    screen["known"] = json!(saved["sendMethod"] == "email");
    let mut values = saved;
    for (name, default) in [("smtpPort", "465"), ("smtpSecurity", "ssl")] {
        if text(&values, name).is_empty() {
            values[name] = json!(default);
        }
    }
    screen["values"] = values;
    Ok(())
}

fn draw_setup(screen: &Value, view: &mut View) -> Page {
    let method = text(screen, "method");
    let live = kit::live(view, "method");
    let options = json!([["app", "Send to Kindle app"], ["email", "Email (Recommended)"]]);
    let mut fields = vec![
        kit::describe("Set up delivery", "Choose how your articles get to the Kindle. You can change this at any time."),
        ui::node("Form.Dropdown", json!({"id": "sendMethod", "title": "Delivery Method", "value": method, "defaultValue": method, "actionId": live}), array(&options).iter().map(|o| ui::node("Form.Dropdown.Item", json!({"value": o[0], "title": o[1]}), vec![])).collect()),
    ];
    if method == "email" {
        let field = |kind: &str, id: &str, title: &str, extra: Value| kit::field(kind, id, title, screen, json!(""), extra);
        let hint = if screen["known"] == true { "Saved. Leave empty to keep it" } else { "" };
        fields.extend([
            field("TextField", "kindleEmail", "Kindle Address", json!({"placeholder": "yourname@kindle.com"})),
            field("TextField", "senderEmail", "Sender Address", json!({"placeholder": "you@example.com"})),
            field("TextField", "smtpHost", "SMTP Server", json!({"placeholder": "smtp.example.com"})),
            field("TextField", "smtpPort", "SMTP Port", json!({"placeholder": "465"})),
            field("Dropdown", "smtpSecurity", "SMTP Security", json!({"options": [["ssl", "SSL/TLS"], ["starttls", "STARTTLS"], ["none", "None"]]})),
            field("TextField", "smtpUsername", "SMTP Username", json!({"placeholder": "you@example.com"})),
            field("PasswordField", "smtpPassword", "SMTP Password", json!({"placeholder": hint})),
            kit::describe("Before the first mail", "Add your sender address to the approved list in your Amazon account. With “None” your password travels unprotected."),
            kit::describe("Gmail", "Server smtp.gmail.com, port 587, STARTTLS, your address as username and an app password from your Google account."),
        ]);
    } else {
        fields.push(kit::describe("Send to Kindle app", "Needs Amazon's own app on this computer. It opens with the finished book, and you send it from there."));
    }
    let ids = vec![
        view.submit(if method == "email" { "Test and Save" } else { "Save" }, "save-setup", Value::Null),
        view.action("Open Amazon Email Guide", "open", delivery::AMAZON),
        view.action("Open Gmail SMTP Guide", "open", delivery::GMAIL),
        view.action("Open Gmail App Password Guide", "open", delivery::APP_PASSWORDS),
    ];
    Page::new("Choose Delivery Mode", kit::form(fields, ids))
}

fn draw_cover(screen: &Value) -> Page {
    let markdown = screen["picture"].as_str().map_or("The picture cannot be shown.".into(), |picture| format!("![Cover]({picture})"));
    let facts = vec![Fact::Label("Title", text(screen, "title").into()), Fact::Label("Method", text(screen, "method").into())];
    Page::new("Cover Preview", kit::detail(&markdown, facts, vec![]))
}

fn draw_covers(screen: &Value, view: &mut View) -> Page {
    let mut children = vec![];
    for (place, item) in array(&screen["items"]).iter().enumerate() {
        let (css, width, height) = (text(item, "css"), &item["width"], &item["height"]);
        let ids = vec![view.action("Add Cover CSS Selector", "add-cover", css), kit::copy(view, "Copy CSS Selector", css, "Copied to clipboard"), view.action("Open Source Image", "open", item["link"].clone())];
        let title = if *height == 0 { format!("{width} px wide") } else { format!("{width}×{height}") };
        children.push(ui::node("Grid.Item", json!({"id": format!("cover-{place}"), "title": title, "subtitle": css, "content": {"source": item["preview"]}, "actionIds": ids}), vec![]));
    }
    if children.is_empty() {
        let again = kit::refresh(view);
        children.push(ui::empty("Grid.EmptyView", "No Image Found", "The page has no picture that is at least 400 pixels wide.", &[again]));
    }
    Page::new("Add Cover Skill", ui::node("Grid", json!({"columns": 3, "aspectRatio": "2/3", "fit": "fill", "searchBarPlaceholder": "Search by selector"}), children))
}

fn draw_selectors(screen: &Value, view: &mut View) -> Page {
    let (query, all) = (text(screen, "query"), array(&screen["items"]));
    let added = kit::strings(&screen["added"]);
    let everything = screen["everything"] == true;
    let short = article::recommended(all);
    let hidden = all.len().saturating_sub(short.len());
    let fits: Vec<&Value> = if !query.trim().is_empty() {
        all.iter().filter(|item| kit::matches(query, &[text(item, "css"), text(item, "text")])).collect()
    } else if everything { all.iter().collect() } else { short };
    let mut rows = vec![];
    for item in fits.iter().take(ROWS) {
        let css = text(item, "css");
        let is_added = added.iter().any(|one| one == css);
        let mut ids = vec![kit::copy(view, "Copy CSS Selector", css, "Copied to clipboard")];
        if !is_added {
            ids.insert(0, view.action("Add Filter CSS Selector", "add-filter", css));
        }
        let elements = kit::plural(item["matches"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or_default(), "element");
        let icon = if is_added { kit::icon("checkmark", "green") } else { Value::Null };
        let mut row = Row { id: css, title: css, subtitle: &elements, icon, actions: ids, ..Row::default() }.build();
        let picture = item["image"].as_str().map_or(String::new(), |image| format!("\n\n![Picture]({image})"));
        let number = |name: &str| item[name].to_string();
        let facts = vec![
            Fact::Label("CSS Selector", css.into()), Fact::Label("Found on the Page", elements.clone()), Fact::Label("Confidence", number("confidence")),
            Fact::Label("Specificity", number("exact")), Fact::Label("Risk", number("risk")), Fact::Label("Domain", text(screen, "domain").into()),
            Fact::Label("Status", if is_added { "Added to filters".into() } else { String::new() }),
        ];
        kit::aside(&mut row, &format!("### Content Preview\n\n{}{picture}", ui::escape_markdown(text(item, "text"))), facts);
        rows.push(row);
    }
    if hidden > 0 && query.trim().is_empty() {
        let title = if everything { "Show Recommended Only".to_owned() } else { format!("Load All Selectors ({hidden} hidden)") };
        let id = view.action(if everything { "Show Recommended Only" } else { "Load All Selectors" }, "toggle", Value::Null);
        rows.push(Row { id: "toggle", title: &title, actions: vec![id], ..Row::default() }.build());
    }
    let mut children = vec![];
    if rows.is_empty() {
        let message = if all.is_empty() { "The article has no element that could be named." } else { "Try part of a selector, or words from the text." };
        let again = kit::refresh(view);
        children.push(ui::empty("List.EmptyView", "No Selectors Found", message, &[again]));
    } else {
        children.push(ui::section(&kit::heading("Selectors", fits.len().min(ROWS), fits.len()), rows));
    }
    Page::new("Add Filter Skill", kit::list(children, kit::searchable(screen, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search selector or preview"}))))
}

fn draw_edit(screen: &Value, view: &mut View) -> Page {
    let fields = vec![input("TextField", "title", "Title", screen, json!({})), input("TextArea", "content", "Content (Markdown)", screen, json!({}))];
    let submit = view.submit("Save", "save-edit", Value::Null);
    Page::new("Edit Article", kit::form(fields, vec![submit]))
}

fn draw_skills(screen: &Value, view: &mut View) -> Page {
    let (query, all) = (text(screen, "query"), array(&screen["items"]));
    let fits: Vec<&Value> = all.iter().filter(|skill| kit::matches(query, &[text(skill, "domain"), text(skill, "selector"), text(skill, "coverSelector")])).collect();
    let add = view.action("Add a Skill", "push", json!({"kind": "skill"}));
    let export = view.action("Export All Skills JSON", "push", json!({"kind": "export", "values": {"fileName": "send-to-kindle-skills.json"}}));
    let import = view.action("Import All Skills JSON", "push", json!({"kind": "import", "all": true}));
    let mut rows = vec![];
    for skill in fits.iter().take(ROWS) {
        let (id, domain, selector, cover) = (text(skill, "id"), text(skill, "domain"), text(skill, "selector"), text(skill, "coverSelector"));
        let values = json!({"domain": domain, "selector": selector, "coverSelector": cover});
        let ids = vec![
            view.action("Edit", "push", json!({"kind": "skill", "id": id, "values": values})),
            kit::danger(view, "Delete", "delete-skill", skill["id"].clone()),
            add.clone(),
            view.action("Export Skill JSON", "push", export_one(id, domain)),
            export.clone(),
            import.clone(),
        ];
        let subtitle = [selector.to_owned(), if cover.is_empty() { String::new() } else { format!("Cover: {cover}") }];
        let subtitle = subtitle.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" • ");
        rows.push(Row { id, title: domain, subtitle: &subtitle, icon: kit::icon("globe", "blue"), actions: ids, ..Row::default() }.build());
    }
    let children = if rows.is_empty() {
        let (title, message) = if all.is_empty() { ("No Skills Yet", "A skill says what to leave out of the articles of a website, and which picture is their cover.") } else { ("Nothing Found", "Try another domain or selector.") };
        vec![ui::empty("List.EmptyView", title, message, &[add, import])]
    } else {
        vec![ui::section(&kit::heading("Skills", rows.len(), fits.len()), rows)]
    };
    Page::new("My Skills", kit::list(children, kit::searchable(screen, json!({"searchBarPlaceholder": "Search domain or filter"}))))
}

fn export_one(id: &str, domain: &str) -> Value {
    let plain: String = domain.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-') { c } else { '-' }).collect();
    json!({"kind": "export", "id": id, "values": {"fileName": format!("skill-{plain}.json")}})
}

fn draw_skill(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        input("TextField", "domain", "Domain", screen, json!({"placeholder": "example.com", "info": "The website this skill is for. It also counts for the parts of the website, such as news.example.com."})),
        input("TextArea", "selector", "CSS Filter", screen, json!({"placeholder": ".sidebar, .ads", "info": "What to leave out of the article, as CSS selectors with commas between them."})),
        input("TextArea", "coverSelector", "Cover CSS", screen, json!({"placeholder": ".hero img, .article-cover img", "info": "Where the cover picture is. The first selector that finds one wins."})),
    ];
    let id = text(screen, "id");
    let ids = if id.is_empty() {
        vec![view.submit("Save Skill", "save-skill", Value::Null), view.action("Import Skill JSON", "push", json!({"kind": "import"}))]
    } else {
        vec![view.submit("Update", "save-skill", Value::Null), view.action("Export Skill JSON", "push", export_one(id, text(&screen["values"], "domain")))]
    };
    Page::new(if id.is_empty() { "Add a Skill" } else { "Edit Skill" }, kit::form(fields, ids))
}

fn draw_import(screen: &Value, view: &mut View) -> Page {
    let field = kit::field("FilePicker", "files", "JSON File", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true}));
    let title = if screen["all"] == true { "Import All Skills" } else { "Import Skill" };
    let submit = view.submit(title, "import", Value::Null);
    Page::new(title, kit::form(vec![field], vec![submit]))
}

fn draw_export(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        kit::field("FilePicker", "directory", "Output Folder", screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": true, "canChooseFiles": false})),
        kit::field("TextField", "fileName", "Filename", screen, json!(""), json!({})),
    ];
    let title = if screen["id"].is_string() { "Export Skill" } else { "Export All Skills" };
    let submit = view.submit(title, "export", Value::Null);
    Page::new(title, kit::form(fields, vec![submit]))
}

fn draw_history(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for entry in array(&screen["items"]).iter().take(ROWS) {
        let (url, time) = (text(entry, "url"), entry["timestamp"].as_i64().and_then(chrono::DateTime::from_timestamp_millis));
        let time = time.map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        let ids = vec![view.action("Open in Browser", "open", url), kit::danger(view, "Remove from History", "remove", url), kit::danger(view, "Clear All History", "clear", Value::Null)];
        rows.push(Row { id: url, title: text(entry, "title"), subtitle: &time, icon: kit::icon("clock", "blue"), actions: ids, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let again = kit::refresh(view);
        rows.push(ui::empty("List.EmptyView", "No History", "Articles that you send to your Kindle appear here.", &[again]));
    }
    Page::new("Send to Kindle History", kit::list(rows, json!({"searchBarPlaceholder": "Search articles"})))
}

async fn save_skill(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let values = &payload["formValues"];
    let (selector, cover) = (text(values, "selector").trim().to_owned(), text(values, "coverSelector").trim().to_owned());
    let domain = skills::typed_domain(text(values, "domain")).unwrap_or_default();
    let mut errors = vec![];
    if domain.is_empty() {
        errors.push(("domain", "Enter a domain such as example.com".to_owned()));
    }
    if selector.is_empty() && cover.is_empty() {
        errors.push(("selector", "Enter a selector here or for the cover".into()));
    }
    for (field, css) in [("selector", &selector), ("coverSelector", &cover)] {
        if css.len() > 4000 {
            errors.push((field, "This is too long".into()));
        } else if let Some(wrong) = skills::split(css).iter().find(|css| crate::html::selector(css).is_none()) {
            errors.push((field, format!("“{}” is not a CSS selector", ui::clean_line(wrong, 60))));
        }
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    let id = text(screen, "id").to_owned();
    let message = format!("For {domain}");
    let title = change_skills(ctx, move |all| {
        if id.is_empty() {
            return Ok(if skills::add(all, &domain, &selector, &cover) { "Skill Saved" } else { "Skill Updated" });
        }
        skills::update(all, &id, &domain, &selector, &cover).map(|()| "Skill Updated")
    })
    .await?;
    Ok(After::Done(title.into(), message))
}

async fn import(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let Some(file) = kit::chosen(&payload["formValues"]["files"]).into_iter().next() else {
        return Err(kit::invalid(screen, payload, &[("files", "Choose a JSON file".into())]));
    };
    let read = kit::blocking(move || skills::import(&files::load(Path::new(&file), 5_000_000)?)).await?;
    let mut found = read.map_err(|error| Fault::titled("Import Failed", error))?;
    if screen["all"] != true {
        // A single skill fills the form and is saved from there.
        let skill = found.swap_remove(0);
        let values = json!({"domain": skill.domain, "selector": skill.selector, "coverSelector": skill.cover_selector});
        return Ok(After::Give(json!({"values": values, "errors": null}), "Skill Imported".into(), "Check it and save.".into()));
    }
    let count = found.len();
    change_skills(ctx, move |all| {
        for skill in &found {
            skills::add(all, &skill.domain, &skill.selector, &skill.cover_selector);
        }
        Ok(())
    })
    .await?;
    Ok(After::Done("Skills Imported".into(), kit::plural(count, "skill")))
}

async fn export(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let values = &payload["formValues"];
    let folder = kit::chosen(&values["directory"]).first().map(PathBuf::from).filter(|folder| folder.is_absolute() && folder.is_dir());
    let name = text(values, "fileName").trim();
    let name = name.get(..name.len().saturating_sub(5)).filter(|_| name.to_lowercase().ends_with(".json")).unwrap_or(name).to_owned();
    let mut errors = vec![];
    if folder.is_none() {
        errors.push(("directory", "Choose a folder that exists".to_owned()));
    }
    if name.is_empty() {
        errors.push(("fileName", "Enter a filename".into()));
    }
    let (Some(folder), true) = (folder, errors.is_empty()) else { return Err(kit::invalid(screen, payload, &errors)) };
    let id = screen["id"].as_str();
    let mut all = skills::all(ctx).await?;
    all.retain(|skill| id.is_none_or(|id| skill.id == id));
    if all.is_empty() {
        return Err("There is no skill to export".into());
    }
    let file = serde_json::to_vec_pretty(&skills::export(&all, id.is_some())).map_err(|_| "The skills could not be written")?;
    let path = files::save(folder, &name, "send-to-kindle-skills", ".json", file).await?;
    Ok(After::Done("Skills Exported".into(), path.to_string_lossy().into_owned()))
}

impl App for Kindle {
    fn home(&self, payload: &Value) -> Value {
        match self.0.command.as_str() {
            "add-filter" => json!({"kind": "skill"}),
            "my-filters" => json!({"kind": "skills", "server": true, "query": text(payload, "searchText")}),
            "history" => json!({"kind": "history"}),
            "set-change-sending-method" => json!({"kind": "setup"}),
            _ => json!({"kind": "preview"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "preview" => self.load_preview(ctx, screen).await?,
            "setup" => load_setup(ctx, screen).await?,
            "cover" => {
                let (_, source) = shelf::open(text(screen, "page"), text(screen, "url")).await?;
                let cover = match source.cover() {
                    Some(bytes) => covers::as_cover(bytes.to_vec()).await,
                    None => None,
                };
                screen["picture"] = match cover {
                    Some(cover) => json!(pictures::preview(cover, 900).await),
                    None => Value::Null,
                };
            }
            "covers" => {
                let (_, source) = shelf::open(text(screen, "page"), text(screen, "url")).await?;
                screen["items"] = covers::candidates(source.html.clone(), source.url.clone()).await?.into();
            }
            "selectors" if screen["searching"] == true && screen["items"].is_array() => {}
            "selectors" => {
                let (_, source) = shelf::open(text(screen, "page"), text(screen, "url")).await?;
                screen["domain"] = json!(skills::site_of(&source.url));
                screen["added"] = json!(rules(&skills::all(ctx).await?, &source.url).filters);
                if !screen["items"].is_array() {
                    screen["items"] = kit::blocking(move || article::suggestions(&source.html, &source.url, &[])).await?.into();
                }
            }
            "skill" if screen["values"].is_null() => {
                // Without a page in the browser the field stays empty.
                let page = tab::current().await.ok().and_then(|url| Url::parse(&url).ok());
                screen["values"] = json!({"domain": page.map(|url| skills::domain_of(&url)).unwrap_or_default(), "selector": "", "coverSelector": ""});
            }
            "skills" => screen["items"] = json!(skills::all(ctx).await?),
            "history" => screen["items"] = read_store(ctx, delivery::HISTORY).await?["entries"].take(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "setup" => draw_setup(screen, view),
            "preview" if screen["setup"] == true => draw_setup(screen, view),
            "cover" => draw_cover(screen),
            "covers" => draw_covers(screen, view),
            "selectors" => draw_selectors(screen, view),
            "edit" => draw_edit(screen, view),
            "skills" => draw_skills(screen, view),
            "skill" => draw_skill(screen, view),
            "import" => draw_import(screen, view),
            "export" => draw_export(screen, view),
            "history" => draw_history(screen, view),
            _ => self.draw_preview(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "send" => return self.send(ctx, &data, screen).await,
            "method" => {
                let method = text(&payload["formValues"], "value");
                screen["method"] = json!(if method == "email" { "email" } else { "app" });
            }
            "save-setup" => {
                let message = delivery::save(ctx, screen, payload).await?;
                screen["values"] = Value::Null;
                return Ok(After::Changed("Delivery Mode Saved".into(), message));
            }
            "copy-source" | "copy-markdown" => {
                let copied = if verb == "copy-source" {
                    shelf::open(text(screen, "page"), text(screen, "url")).await?.1.html.clone()
                } else {
                    format!("# {}\n\n{}", ui::escape_markdown(text(screen, "title")), text(screen, "markdown"))
                };
                kit::effect(ctx, "host.clipboard.write", json!({"text": copied}), "Tezbar could not copy this").await?;
                return kit::said("Copied to Clipboard", if verb == "copy-source" { "The HTML of the page" } else { "The article as Markdown" });
            }
            "reset" => {
                let site = Url::parse(text(screen, "url")).map(|url| skills::site_of(&url)).map_err(|_| "This page has no domain")?;
                let what = match given.as_str() {
                    "cover" => "cover",
                    "filter" => "filter",
                    _ => "cover and filter",
                };
                if !kit::confirm(ctx, "Reset Skills?", &format!("The {what} skills for {site} are deleted."), "Reset").await? {
                    return Ok(After::Stay);
                }
                change_skills(ctx, move |all| {
                    skills::reset(all, &site, &given);
                    Ok(())
                })
                .await?;
                return Ok(After::Changed("Skills Reset".into(), "The preview was made again.".into()));
            }
            "reveal" => {
                let folder = delivery::folder(ctx);
                let made = folder.clone();
                kit::blocking(move || std::fs::create_dir_all(made)).await?.map_err(|_| "The folder for the books could not be created")?;
                files::reveal(ctx, &folder).await?;
                return Ok(After::Stay);
            }
            "add-cover" | "add-filter" => {
                let site = Url::parse(text(screen, "url")).map(|url| skills::site_of(&url)).map_err(|_| "This page has no domain")?;
                let (cover, message) = (verb == "add-cover", format!("{given} for {site}"));
                let new = change_skills(ctx, move |all| Ok(if cover { skills::add(all, &site, "", &given) } else { skills::add(all, &site, &given, "") })).await?;
                let title = if new { "Skill Created" } else { "Skill Updated" }.to_owned();
                return Ok(if cover { After::Done(title, message) } else { After::Changed(title, message) });
            }
            "toggle" => screen["everything"] = json!(screen["everything"] != true),
            "save-edit" => {
                let title = ui::clean_line(text(&payload["formValues"], "title"), 300);
                let title = if title.is_empty() { "Reading" } else { &title };
                let fields = json!({"title": title, "markdown": text(&payload["formValues"], "content").trim()});
                return Ok(After::Give(fields, "Article Changed".into(), "The book gets this text.".into()));
            }
            "save-skill" => return save_skill(ctx, payload, screen).await,
            "delete-skill" => {
                let Some(skill) = skills::all(ctx).await?.into_iter().find(|skill| skill.id == given) else {
                    return Ok(After::Reload);
                };
                let what = [skill.selector.as_str(), skill.cover_selector.as_str()].into_iter().filter(|css| !css.is_empty()).collect::<Vec<_>>().join("\n");
                if !kit::confirm(ctx, "Delete This Skill?", &format!("{}\n{what}", skill.domain), "Delete").await? {
                    return Ok(After::Stay);
                }
                change_skills(ctx, move |all| {
                    all.retain(|skill| skill.id != given);
                    Ok(())
                })
                .await?;
                return Ok(After::Changed("Skill Deleted".into(), skill.domain));
            }
            "import" => return import(ctx, payload, screen).await,
            "export" => return export(ctx, payload, screen).await,
            "remove" => {
                delivery::forget(ctx, Some(given)).await?;
                return Ok(After::Changed("Entry Removed".into(), String::new()));
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear All History?", "The list of sent articles is deleted. The books on your Kindle stay.", "Clear").await? {
                    return Ok(After::Stay);
                }
                delivery::forget(ctx, None).await?;
                return Ok(After::Changed("History Cleared".into(), String::new()));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Kindle(Setup::new(command, op, payload, state));
    if command == "send-to-kindle" {
        // This command has no view, and a second call must never send a second mail.
        return if op == "extension:run-command" { app.direct(ctx).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&app, ctx, op, payload, state).await
}
