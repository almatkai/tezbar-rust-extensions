//! Daily Sites: a collection of web addresses with categories, kept on this computer.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    markup,
    sites_xml::{self, Site, NONE},
};
use serde_json::{json, Value};
use std::{collections::HashSet, io::{ErrorKind, Read, Write}, path::{Path, PathBuf}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "sites";
const LIST: &str = "sites";
/// More tabs than this at once ask first.
const MANY: usize = 10;
const OWN: &str = "custom";

struct Sites {
    command: String,
    folder: String,
}

fn pack(site: &Site) -> Value {
    json!({"name": site.name, "url": site.url, "category": site.category})
}

/// Entries whose address is no web address are not shown or opened, but stay in the file.
fn unpack(row: &Value) -> Option<Site> {
    sites_xml::site(text(row, "name"), text(row, "url"), text(row, "category"))
}

async fn all(ctx: &ExtensionContext) -> Result<Vec<Site>, Fault> {
    let mut sites: Vec<Site> = kit::entries(ctx, STORE, LIST).await?.iter().filter_map(unpack).collect();
    sites.sort_by_key(|site| site.name.to_lowercase());
    Ok(sites)
}

fn categories(sites: &[Site]) -> Vec<String> {
    let mut names: Vec<String> = sites.iter().map(|site| site.category.clone()).filter(|name| name != NONE).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

fn short(url: &str) -> &str {
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    url.strip_prefix("www.").unwrap_or(url).trim_end_matches('/')
}

/// `~` is the user's own folder, as in the original's default.
fn folder(entered: &str) -> Option<PathBuf> {
    let entered = entered.trim();
    let path = match entered.strip_prefix('~').map(|rest| rest.trim_start_matches(['/', '\\'])) {
        Some("Documents") => dirs::document_dir().or_else(|| dirs::home_dir().map(|home| home.join("Documents")))?,
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(entered),
    };
    path.is_absolute().then_some(path)
}

/// `typed.xml`, when every system accepts the name.
fn file_name(typed: &str) -> Option<String> {
    let stem = typed.strip_suffix(".xml").unwrap_or(typed).trim();
    let device = stem.split('.').next().unwrap_or_default().trim().to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")));
    let odd = stem.is_empty() || stem.starts_with('.') || stem.ends_with('.') || stem.chars().count() > 80;
    let bad = stem.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c));
    (!reserved && !odd && !bad).then(|| format!("{stem}.xml"))
}

enum Saved {
    Yes,
    Exists,
}

/// Writes a file completely or not at all. A file that is already there is replaced only on demand.
fn save(folder: &Path, name: &str, xml: &str, replace: bool) -> Result<Saved, String> {
    if !folder.is_dir() {
        return Err("This folder does not exist".into());
    }
    let trouble = |_| "The file could not be written. Check the folder and the free space.".to_owned();
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(trouble)?;
    temp.write_all(xml.as_bytes()).and_then(|()| temp.as_file().sync_all()).map_err(trouble)?;
    let target = folder.join(name);
    if replace {
        return temp.persist(&target).map(|_| Saved::Yes).map_err(|error| trouble(error.error));
    }
    match temp.persist_noclobber(&target) {
        Ok(_) => Ok(Saved::Yes),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(Saved::Exists),
        Err(error) => Err(trouble(error.error)),
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let missing = |_| "The file could not be opened".to_owned();
    let file = std::fs::File::open(path).map_err(missing)?;
    if !file.metadata().map_err(missing)?.is_file() {
        return Err("Choose a file, not a folder".into());
    }
    let mut bytes = vec![];
    file.take(sites_xml::LIMIT + 1).read_to_end(&mut bytes).map_err(|_| "The file could not be read")?;
    if bytes.len() as u64 > sites_xml::LIMIT {
        return Err("The file is larger than 5 MB".into());
    }
    Ok(bytes)
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Working with the file was interrupted")?
}

/// The title of the page, or a name made from its address when the page does not tell.
async fn page_name(url: &str) -> String {
    let mut request = Request::get(url).follow().timeout(6).limit(2 * 1024 * 1024);
    if url.to_ascii_lowercase().starts_with("http://") {
        request = request.allow_http();
    }
    let page = request.send().await.ok().filter(|reply| reply.ok());
    let title = page.map(|reply| markup::title(&reply.text())).unwrap_or_default();
    // A page that first checks for robots shows a title of its own.
    if title.is_empty() || title.to_lowercase().contains("just a moment") { sites_xml::named_after(url) } else { title }
}

/// The fields of the site form. The app keeps what was typed as long as a field keeps its id, so
/// the form for another site has ids of its own.
fn ids(screen: &Value) -> [String; 4] {
    let round = screen["round"].as_u64().map_or(String::new(), |round| format!("-{round}"));
    ["url", "name", "category", "customCategory"].map(|field| format!("{field}{round}"))
}

fn site_form(screen: &Value, view: &mut View) -> Page {
    let site = &screen["site"];
    let editing = site.is_object();
    let own = screen["category"] == OWN;
    let mut options = vec![json!([NONE, "Uncategorized"]), json!([OWN, "New Category…"])];
    options.extend(kit::array(&screen["categories"]).iter().map(|name| json!([name, name])));
    let submit = view.submit(if editing { "Save Changes" } else { "Add Site" }, "save", Value::Null);
    let changed = kit::live(view, "category");
    let start = |name: &str, usual: &str| json!(site[name].as_str().unwrap_or(usual));
    let [url, name, category, custom] = ids(screen);
    let mut fields = vec![
        kit::field("TextField", &url, "URL", screen, start("url", "https://"), json!({"placeholder": "https://example.com"})),
        kit::field("TextField", &name, "Name", screen, start("name", ""), json!({"placeholder": "Leave empty to use the page title"})),
        kit::field("Dropdown", &category, "Category", screen, start("category", NONE), json!({"options": options, "actionId": changed})),
    ];
    if own {
        fields.push(kit::field("TextField", &custom, "New Category", screen, json!(""), json!({"placeholder": "News"})));
    }
    Page::new(if editing { "Edit Site" } else { "Add Site" }, kit::form(fields, vec![submit]))
}

impl Sites {
    async fn save_site(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let [url_field, name_field, category_field, custom_field] = ids(screen);
        let Some(url) = sites_xml::address(kit::given(payload, &url_field)) else {
            return Err(kit::invalid(screen, payload, &[(&url_field, "Enter a web address that starts with https:// or http://".into())]));
        };
        let chosen = kit::given(payload, &category_field);
        let category = if chosen == OWN { kit::given(payload, &custom_field) } else { chosen };
        let old = text(&screen["site"], "url").to_owned();
        if url != old && all(ctx).await?.iter().any(|site| site.url == url) {
            return Err(kit::invalid(screen, payload, &[(&url_field, "This address is already in your collection".into())]));
        }
        let mut name = kit::given(payload, &name_field).to_owned();
        if name.is_empty() {
            name = page_name(&url).await;
        }
        let site = sites_xml::site(&name, &url, category).ok_or("This address cannot be saved")?;
        let (row, before) = (pack(&site), old.clone());
        kit::edit(ctx, STORE, LIST, move |rows| {
            if row["url"] != before && rows.iter().any(|other| other["url"] == row["url"]) {
                return Err("This address is already in your collection".into());
            }
            match rows.iter_mut().find(|other| !before.is_empty() && other["url"] == before) {
                Some(other) => *other = row,
                None => rows.push(row),
            }
            Ok(())
        }).await?;
        if !old.is_empty() {
            return kit::done("Site Saved", site.name);
        }
        // The site is saved before the question, so closing the question loses nothing.
        if kit::confirm(ctx, "Add Another Site?", &format!("“{}” is in your collection.", site.name), "Add Another").await.unwrap_or(false) {
            let mut next = json!({"kind": "site", "below": screen["below"], "round": screen["round"].as_u64().unwrap_or(1).saturating_add(1)});
            let [_, _, category, _] = ids(&next);
            next["values"] = json!({category: site.category});
            return Ok(After::Next(next, "Site Added".into(), site.name));
        }
        self.leave(screen, "Site Added", site.name)
    }

    /// Back to the list below, or to a new list when the form was opened as a command.
    fn leave(&self, screen: &Value, title: &str, message: String) -> Result<After, Fault> {
        if screen["below"] == true {
            return kit::done(title, message);
        }
        Ok(After::Next(kit::listing("list", json!({})), title.into(), message))
    }

    async fn import(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let Some(path) = kit::chosen(payload, "file").into_iter().next() else {
            return Err(kit::invalid(screen, payload, &[("file", "Choose an XML file".into())]));
        };
        let (sites, unusable) = blocking(move || sites_xml::read(&read_file(Path::new(&path))?)).await.map_err(|error| Fault::titled("Not Imported", error))?;
        let found = sites.len();
        let added = kit::edit(ctx, STORE, LIST, move |rows| {
            let mut known: HashSet<String> = rows.iter().map(|row| text(row, "url").to_owned()).collect();
            let before = rows.len();
            rows.extend(sites.iter().filter(|site| known.insert(site.url.clone())).map(pack));
            Ok(rows.len() - before)
        }).await?;
        let mut message = format!("{} added", kit::plural(added, "site"));
        if found > added {
            message += &format!(", {} already there", found - added);
        }
        if unusable > 0 {
            message += &format!(", {unusable} without a usable web address left out");
        }
        self.leave(screen, "Import Finished", message)
    }

    async fn export(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let mut errors = vec![];
        let target = folder(kit::given(payload, "folder"));
        if target.is_none() {
            errors.push(("folder", "Enter the full path of a folder".to_owned()));
        }
        let name = file_name(kit::given(payload, "filename"));
        if name.is_none() {
            errors.push(("filename", "Use a file name without characters like / : * ?".into()));
        }
        let (Some(target), Some(name)) = (target, name) else { return Err(kit::invalid(screen, payload, &errors)) };
        let sites = all(ctx).await?;
        let xml = sites_xml::write(&sites);
        let write = |replace| {
            let (target, name, xml) = (target.clone(), name.clone(), xml.clone());
            blocking(move || save(&target, &name, &xml, replace))
        };
        let refused = |error: String| Fault::titled("Not Exported", error);
        if matches!(write(false).await.map_err(refused)?, Saved::Exists) {
            if !kit::confirm(ctx, &format!("Replace {name}?"), &format!("{} already has a file with this name.", target.display()), "Replace").await? {
                return Ok(After::Stay);
            }
            write(true).await.map_err(refused)?;
        }
        self.leave(screen, "Sites Exported",format!("{} in {}", kit::plural(sites.len(), "site"), target.join(&name).display()))
    }

    async fn open_all(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let urls: Vec<&str> = kit::array(data).iter().filter_map(Value::as_str).collect();
        if urls.len() > MANY && !kit::confirm(ctx, &format!("Open {} Sites?", urls.len()), "Each one opens in a tab of its own.", "Open All").await? {
            return Ok(After::Stay);
        }
        for url in &urls {
            ui::open_url(ctx, url).await?;
        }
        kit::said("Sites Opened", kit::plural(urls.len(), "site"))
    }
}

/// The sites that fit the category and the search.
fn filtered<'a>(screen: &Value, sites: &'a [Site]) -> Vec<&'a Site> {
    let (category, query) = (text(screen, "category"), text(screen, "query"));
    let fits = |site: &&Site| (category.is_empty() || site.category == category) && kit::matches(query, &format!("{} {} {}", site.name, site.url, site.category));
    sites.iter().filter(fits).collect()
}

impl App for Sites {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "addsite" => json!({"kind": "site"}),
            "importsites" => json!({"kind": "import"}),
            "exportsites" => json!({"kind": "export"}),
            _ => kit::listing("list", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let sites = all(ctx).await?;
        let names = categories(&sites);
        match text(screen, "kind") {
            "list" => {
                // A category that lost its last site would otherwise hide all others.
                if !names.iter().any(|name| *name == text(screen, "category")) {
                    screen["category"] = json!("");
                }
                screen["rows"] = sites.iter().map(pack).collect();
            }
            "export" => screen["count"] = json!(sites.len()),
            _ => {}
        }
        screen["categories"] = json!(names);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "site" => return site_form(screen, view),
            "import" => {
                let submit = view.submit("Import", "import", Value::Null);
                let fields = vec![
                    kit::field("FilePicker", "file", "XML File", screen, json!([]), json!({"allowMultipleSelection": false})),
                    kit::describe("", "Choose a file that Export Sites made. Sites you already have stay as they are."),
                ];
                return Page::new("Import Sites", kit::form(fields, vec![submit]));
            }
            "export" => {
                let submit = view.submit("Export", "export", Value::Null);
                let start = folder(&self.folder).map_or_else(|| self.folder.clone(), |path| path.display().to_string());
                let fields = vec![
                    kit::field("TextField", "folder", "Folder", screen, json!(start), json!({"placeholder": "Full path of a folder"})),
                    kit::field("TextField", "filename", "File Name", screen, json!("dailysites"), json!({"placeholder": "dailysites"})),
                    kit::describe("", &format!("Writes {} to an .xml file with this name.", kit::plural(screen["count"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0), "site"))),
                ];
                return Page::new("Export Sites", kit::form(fields, vec![submit]));
            }
            _ => {}
        }
        let sites: Vec<Site> = kit::array(&screen["rows"]).iter().filter_map(unpack).collect();
        let shown = filtered(screen, &sites);
        let urls: Vec<&str> = shown.iter().map(|site| site.url.as_str()).collect();
        let (found, more) = kit::window(&json!({"shown": screen["shown"]}), shown.iter(), |_| String::new());
        // One route for all rows: a list of all addresses per row would grow with the square.
        let everything = (!urls.is_empty()).then(|| view.action("Open All Filtered Sites", "all", json!(urls)));
        let mut rows = vec![];
        for (index, site) in found.into_iter().enumerate() {
            let mut ids = vec![];
            kit::link(view, &mut ids, "Open in Browser", &site.url);
            ids.extend(everything.clone());
            ids.push(kit::copy(view, "Copy URL", &site.url, "URL copied"));
            ids.push(view.action("Edit Site", "push", json!({"kind": "site", "below": true, "site": pack(site)})));
            ids.push(kit::danger(view, "Delete Site", "delete", pack(site)));
            let category = if site.category == NONE { "" } else { &site.category };
            rows.push(Row {
                id: &format!("site-{index}"),
                title: &site.name,
                subtitle: short(&site.url),
                icon: kit::icon("raycast-globe", "blue"),
                accessories: vec![kit::tag(category, "#4a8df8")],
                actions: ids,
            }.build());
        }
        let mut manage = vec![
            view.action("Add Site", "push", json!({"kind": "site", "below": true})),
            view.action("Import Sites", "push", json!({"kind": "import", "below": true})),
            view.action("Export Sites", "push", json!({"kind": "export", "below": true})),
        ];
        if !sites.is_empty() {
            manage.push(kit::danger(view, "Delete All Sites", "clear", sites.len()));
        }
        let note = match (sites.is_empty(), rows.is_empty()) {
            (true, _) => "Add your first site or import a list",
            (_, true) => "No site fits; add, import, export or delete sites",
            _ => "Add, import, export or delete sites",
        };
        rows.push(Row { id: "manage", title: "Manage Sites", subtitle: note, icon: kit::icon("raycast-gear", "secondary-text"), actions: manage, ..Row::default() }.build());
        let mut root = kit::searchable("Search by name, URL or category", more, vec![ui::section("Your Sites", rows)]);
        let names = std::iter::once(("", "All Categories")).chain(kit::array(&screen["categories"]).iter().filter_map(|name| Some((name.as_str()?, name.as_str()?))));
        root["props"]["searchBarAccessory"] = view.dropdown("Category", text(screen, "category"), "filter", names);
        Page::new("Daily Sites", root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => screen["category"] = json!(kit::given(payload, "value")),
            // Only decides whether the field for a new category is there.
            "category" => {
                let chosen = kit::given(payload, "value").to_owned();
                let [_, _, field, _] = ids(screen);
                screen["values"][field] = json!(chosen);
                screen["category"] = json!(chosen);
            }
            "save" => return self.save_site(ctx, payload, screen).await,
            "import" => return self.import(ctx, payload, screen).await,
            "export" => return self.export(ctx, payload, screen).await,
            "all" => return self.open_all(ctx, &data).await,
            "delete" => {
                let name = text(&data, "name").to_owned();
                if !kit::confirm(ctx, &format!("Delete “{}”?", ui::clean_line(&name, 100)), text(&data, "url"), "Delete").await? {
                    return Ok(After::Stay);
                }
                let url = data["url"].clone();
                kit::edit(ctx, STORE, LIST, move |rows| {
                    rows.retain(|row| row["url"] != url);
                    Ok(())
                }).await?;
                return kit::changed("Site Deleted", name);
            }
            _ => {
                let count = data.as_u64().unwrap_or_default();
                if !kit::confirm(ctx, "Delete All Sites?", &format!("This removes every site from your collection ({count}). Export them first if you may need them again."), "Delete All").await? {
                    return Ok(After::Stay);
                }
                kit::edit(ctx, STORE, LIST, |rows| {
                    rows.clear();
                    Ok(())
                }).await?;
                return kit::changed("All Sites Deleted", "");
            }
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Sites { command: command.into(), folder: text(&payload["preferences"], "xmlFolder").into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_folders_are_checked() {
        assert_eq!(file_name("Мои сайты.xml").as_deref(), Some("Мои сайты.xml"));
        for bad in ["", ".xml", "..", "../x", "a:b", "nul", "COM1", "x\ny", &"a".repeat(90)] {
            assert_eq!(file_name(bad), None, "{bad}");
        }
        assert!(folder("~/Documents").is_some() && folder("~").is_some());
        assert_eq!((folder("sub/folder"), folder("")), (None, None));
    }

    #[test]
    fn a_file_is_replaced_only_on_demand() {
        let place = tempfile::tempdir().unwrap();
        assert!(matches!(save(place.path(), "a.xml", "one", false), Ok(Saved::Yes)));
        assert!(matches!(save(place.path(), "a.xml", "two", false), Ok(Saved::Exists)));
        assert_eq!(std::fs::read_to_string(place.path().join("a.xml")).unwrap(), "one");
        assert!(matches!(save(place.path(), "a.xml", "two", true), Ok(Saved::Yes)));
        assert_eq!(read_file(&place.path().join("a.xml")).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(place.path()).unwrap().count(), 1);
        assert!(save(&place.path().join("no"), "a.xml", "", false).is_err() && read_file(place.path()).is_err());
    }

    #[test]
    fn the_filter_reads_name_address_and_category() {
        let site = |name: &str, category: &str| sites_xml::site(name, &format!("https://{}.example", name.len()), category).unwrap();
        let sites = [site("Мост", "Новости"), site("Shop", ""), site("Blog", "news")];
        let count = |screen: Value| filtered(&screen, &sites).len();
        assert_eq!((count(json!({})), count(json!({"category": "news"})), count(json!({"query": "новости"})), count(json!({"query": "4.example"}))), (3, 1, 1, 2));
        assert_eq!(categories(&sites), ["news", "Новости"]);
        assert_eq!(short("https://www.a.example/x/"), "a.example/x");
    }
}
