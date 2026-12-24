//! PicGo: uploads pictures with the PicGo-Core of this computer, and manages its configs and plugins.
mod core;

use self::core::{home, web_address, Core, Missing, Places};
use crate::kit::{self, array, id, show, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PREFIX: &str = "picgo-plugin-";
const DOCS: &str = "https://docs.picgo.app/core/";
const PICTURES: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];
const FORMATS: [(&str, &str); 5] = [("url", "URL"), ("markdown", "Markdown"), ("html", "HTML"), ("ubb", "UBB"), ("custom", "Custom")];
const STATE_TIME: Duration = Duration::from_secs(30);

struct PicGo {
    preferences: Value,
    places: Places,
    command: String,
}

/// A package name of a plugin, optionally with a scope.
fn is_plugin(name: &str) -> bool {
    let bare = name.strip_prefix('@').and_then(|n| n.split_once('/')).map_or(name, |(scope, bare)| if scope.is_empty() { "" } else { bare });
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    name.len() <= 214 && bare.strip_prefix(PREFIX).is_some_and(|rest| !rest.is_empty()) && name.chars().all(|c| plain(c) || matches!(c, '@' | '/')) && bare.chars().all(plain)
}

fn short(name: &str) -> String {
    name.replacen(PREFIX, "", 1)
}

fn upload_time(preferences: &Value) -> Duration {
    let wanted = text(preferences, "uploadTimeout").trim().parse::<u64>().unwrap_or(30_000);
    Duration::from_millis(wanted.clamp(5_000, 280_000))
}

fn extension(image: &Value) -> String {
    let own = text(image, "extname");
    if !own.is_empty() {
        return own.to_owned();
    }
    file_of(image).rsplit_once('.').map(|(_, ext)| format!(".{ext}")).unwrap_or_default()
}

fn file_of(image: &Value) -> &str {
    let name = text(image, "fileName");
    if !name.is_empty() {
        return name;
    }
    let path = text(image, "imgUrl").split(['?', '#']).next().unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default()
}

fn stem(image: &Value) -> String {
    let (file, extension) = (file_of(image), extension(image));
    let stem = if extension.is_empty() { file } else { file.strip_suffix(extension.as_str()).unwrap_or(file) };
    if stem.is_empty() { "image".into() } else { stem.to_owned() }
}

/// Replaces the placeholders in one pass, so a file named `$url` stays what it is.
fn fill(template: &str, image: &Value) -> String {
    let (mut out, mut rest) = (String::new(), template);
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let parts = [("$fileName", stem(image)), ("$extName", extension(image)), ("$url", text(image, "imgUrl").to_owned())];
        let (length, value) = parts.into_iter().find(|(name, _)| rest.starts_with(name)).map_or((1, "$".to_owned()), |(name, value)| (name.len(), value));
        out.push_str(&value);
        rest = &rest[length..];
    }
    out + rest
}

fn format(kind: &str, custom: &str, images: &[Value]) -> String {
    let lines = images.iter().map(|image| {
        let url = text(image, "imgUrl");
        match kind {
            "markdown" => format!("![]({url})"),
            "html" => format!("<img src=\"{}\" />", url.replace('&', "&amp;").replace('"', "&quot;")),
            "ubb" => format!("[img]{url}[/img]"),
            "custom" => fill(custom, image),
            _ => url.to_owned(),
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Which of the chosen files cannot be uploaded as a picture.
fn not_pictures(files: &[String]) -> Vec<String> {
    let is_picture = |file: &Path| {
        let known = file.extension().and_then(|e| e.to_str()).is_some_and(|e| PICTURES.contains(&e.to_lowercase().as_str()));
        known && file.is_file()
    };
    files
        .iter()
        .filter(|f| !is_picture(Path::new(f)))
        .map(|f| Path::new(f).file_name().map_or_else(|| f.clone(), |n| n.to_string_lossy().into_owned()))
        .collect()
}

/// Names of the plugins PicGo has installed.
fn installed() -> Vec<String> {
    let raw = home().and_then(|h| std::fs::read(h.join(".picgo").join("package.json")).ok()).unwrap_or_default();
    let info: Value = serde_json::from_slice(&raw).unwrap_or_default();
    info["dependencies"].as_object().into_iter().flatten().map(|(name, _)| name.clone()).filter(|n| n.contains(PREFIX)).collect()
}

/// What the search shows of a package. The desktop app publishes a few under the same prefix that are not plugins.
fn package(found: &Value) -> Option<Value> {
    let package = &found["package"];
    let (name, about) = (text(package, "name"), text(package, "description"));
    if !is_plugin(name) || about.contains("picgo.net") || about.contains("PicGo官方") {
        return None;
    }
    let keywords: Vec<&str> = array(&package["keywords"]).iter().filter_map(Value::as_str).take(30).collect();
    Some(json!({
        "name": name, "about": ui::clean_line(about, 1_000), "version": package["version"], "publisher": package["publisher"]["username"],
        "updated": found["updated"].as_str().or(package["date"].as_str()), "monthly": id(&found["downloads"]["monthly"]),
        "weekly": id(&found["downloads"]["weekly"]), "keywords": keywords.join(", "), "dependents": id(&found["dependents"]),
    }))
}

fn type_of<'a>(screen: &'a Value, name: &str) -> &'a Value {
    array(&screen["state"]["types"]).iter().find(|t| text(t, "type") == name).unwrap_or(&Value::Null)
}

/// Every config with its uploader type.
fn configs(state: &Value) -> impl Iterator<Item = (&str, &Value)> {
    array(&state["types"]).iter().flat_map(|t| array(&t["configs"]).iter().map(move |c| (text(t, "type"), c)))
}

/// Forgets the typed secrets. Which fields are secret is up to the uploader, not to their names.
fn forget_secrets(screen: &mut Value) {
    let types = array(&screen["state"]["types"]);
    let fields = types.iter().flat_map(|t| array(&t["fields"]).iter().filter(|f| f["secret"] == true).map(move |f| format!("{}.{}", text(t, "type"), text(f, "name"))));
    let secret: Vec<String> = fields.collect();
    if let Some(values) = screen["values"].as_object_mut() {
        values.retain(|key, _| !secret.contains(key));
    }
}

fn config_key(kind: &str, config: &Value) -> String {
    format!("{kind}/{}", text(config, "id"))
}

impl PicGo {
    async fn core(&self) -> Result<Core, Missing> {
        let places = self.places.clone();
        tokio::task::spawn_blocking(move || places.find()).await.unwrap_or(Err(Missing::Core(None)))
    }

    /// PicGo-Core for an action. The screens before it have shown how to install it.
    async fn ready(&self) -> Result<Core, Fault> {
        self.core().await.map_err(|_| Fault::setup("PicGo-Core Not Found", "Refresh to see how to install it.", None))
    }

    fn setup(&self, missing: &Value, view: &mut View) -> Page {
        let node = missing["node"] == true;
        let old = text(missing, "old");
        let mut actions = vec![];
        if node {
            actions.push(view.action("Get Node.js", "open", "https://nodejs.org/en/download"));
        } else {
            actions.push(view.action("Install PicGo-Core", "install-core", Value::Null));
        }
        actions.push(kit::refresh(view));
        actions.push(view.action("Open Settings", "settings", Value::Null));
        actions.push(view.action("Read the PicGo Guide", "open", DOCS));
        let (title, text) = if node {
            ("Node.js Is Needed", "PicGo-Core runs on Node.js 20 or newer. Install it, or enter its directory as NPM Path in the extension settings, then refresh.".to_owned())
        } else if old.is_empty() {
            ("PicGo-Core Is Needed", "This extension uploads with PicGo-Core. It can be installed for you, or run `npm install -g picgo` in a terminal and refresh.".to_owned())
        } else {
            ("PicGo-Core Is Too Old", format!("Version {} was found, and version 2 or newer is needed. A newer one can be installed for this extension.", ui::escape_markdown(old)))
        };
        Page::new("Set Up PicGo", kit::detail(&format!("# {title}\n\n{text}"), &[], actions))
    }

    fn upload_form(&self, screen: &Value, view: &mut View) -> Page {
        let state = &screen["state"];
        let options: Vec<Value> = configs(state).map(|(kind, c)| json!([config_key(kind, c), format!("{kind}: {}", text(c, "name"))])).collect();
        if options.is_empty() {
            let first = text(&array(&state["types"]).first().cloned().unwrap_or_default(), "type").to_owned();
            let ids = [
                view.action("Add Config", "push", edit(state, &first, None)),
                view.action("Read the PicGo Guide", "open", DOCS),
                kit::refresh(view),
            ];
            let empty = ui::empty("List.EmptyView", "No Uploader Config", "Say where your pictures go before the first upload.", &ids);
            return Page::new("Upload Images", kit::list(vec![empty], json!({})));
        }
        let fields = vec![
            kit::field("Dropdown", "uploaderConfig", "Uploader Config", screen, screen["config"].clone(), json!({"options": options})),
            kit::field("FilePicker", "files", "Pictures", screen, json!([]),
                json!({"canChooseDirectories": false, "canChooseFiles": true, "allowMultipleSelection": true})),
            kit::describe("", "PNG, JPEG, GIF, WebP, BMP or SVG. The chosen config also becomes the default of PicGo."),
        ];
        let mut actions = vec![view.submit("Upload Images", "upload", Value::Null), view.submit("Upload from Clipboard", "clipboard", Value::Null)];
        actions.push(view.action("Manage Uploader Configs", "push", json!({"kind": "configs"})));
        actions.push(kit::refresh(view));
        actions.push(view.action("Open Settings", "settings", Value::Null));
        Page::new("Upload Images", kit::form(fields, actions))
    }

    fn result(&self, screen: &Value, view: &mut View) -> Page {
        let images = array(&screen["images"]);
        let custom = Some(text(&self.preferences, "customFormat")).filter(|f| !f.trim().is_empty()).unwrap_or("$url");
        let title = format!("{} Picture{} Uploaded", images.len(), if images.len() == 1 { "" } else { "s" });
        if text(screen, "view") == "image_grid" {
            let chosen = Some(text(screen, "format")).filter(|f| !f.is_empty()).unwrap_or("url");
            let label = FORMATS.iter().find(|(kind, _)| *kind == chosen).map_or("URL", |(_, label)| label);
            let all = format(chosen, custom, images);
            let tiles = images.iter().enumerate().map(|(index, image)| {
                let url = text(image, "imgUrl");
                let content = if url.starts_with("https://") { json!(url) } else { json!("Picture") };
                let actions = vec![
                    kit::copy(view, &format!("Copy {label}"), &format(chosen, custom, std::slice::from_ref(image)), "Copied"),
                    kit::copy(view, &format!("Copy All as {label}"), &all, "Copied"),
                    view.action("Show Formats", "view", "format_list"),
                    view.action("Open in Browser", "open", url),
                ];
                let props = json!({"id": index.to_string(), "title": ui::clean_line(file_of(image), 200), "subtitle": ui::clean_line(url, 300), "content": content, "actionIds": actions});
                ui::node("Grid.Item", props, vec![])
            });
            let tiles: Vec<Value> = tiles.collect();
            let dropdown = kit::choice(view, "Format", "format", chosen, "set", &FORMATS);
            return Page::new(title, ui::node("Grid", json!({"columns": 5, "searchBarAccessory": dropdown}), tiles));
        }
        let mut details = vec![];
        for (index, image) in images.iter().enumerate().take(20) {
            if images.len() > 1 {
                details.push(("Picture", (index + 1).to_string()));
            }
            details.extend(image.as_object().into_iter().flatten().take(20).map(|(name, value)| (name.as_str(), show(value))));
        }
        let rows = FORMATS.iter().map(|(kind, label)| {
            let shown = format(kind, custom, images);
            let actions = vec![
                kit::copy(view, &format!("Copy as {label}"), &shown, "Copied"),
                view.action("Show Pictures", "view", "image_grid"),
            ];
            let mut row = Row { id: kind, title: label, icon: kit::icon("link-16", "primaryText"), actions, ..Row::default() }.build();
            kit::aside(&mut row, &kit::code(&shown, 20_000), &details);
            row
        });
        Page::new(title, kit::list(rows.collect(), json!({"isShowingDetail": true})))
    }

    fn configs(&self, screen: &Value, view: &mut View) -> Page {
        let state = &screen["state"];
        let mut sections = vec![];
        let query = text(screen, "query").to_lowercase();
        let first = array(&state["types"]).first().map(|t| text(t, "type")).unwrap_or_default();
        for group in array(&state["types"]) {
            let kind = text(group, "type");
            let matching = array(&group["configs"]).iter().filter(|c| {
                let words = format!("{kind} {}", text(c, "name")).to_lowercase();
                query.split_whitespace().all(|w| words.contains(w))
            });
            let rows: Vec<Value> = matching.take(kit::ROWS).map(|config| self.config_row(state, group, config, view)).collect();
            if !rows.is_empty() {
                sections.push(kit::section(kind, rows.len(), rows));
            }
        }
        let window = kit::window(screen, [], |_| String::new());
        let mut extra = json!({"isShowingDetail": true});
        if sections.is_empty() {
            let ids = [view.action("Add Config", "push", edit(state, first, None)), kit::refresh(view)];
            sections.push(window.nothing("No Uploader Configs", "Add one to say where your pictures go.", &ids));
            extra = json!({});
        }
        Page::new("Uploader Configs", window.list("Search configs", sections, extra))
    }

    fn config_row(&self, state: &Value, group: &Value, config: &Value, view: &mut View) -> Value {
        let (kind, name) = (text(group, "type"), text(config, "name"));
        let target = json!({"type": kind, "id": config["id"], "name": name});
        let current = config["active"] == true && text(state, "uploader") == kind;
        let mut actions = vec![];
        if !current {
            actions.push(view.action("Set as Default", "use", target.clone()));
        }
        actions.extend([
            view.action("Edit Config", "push", edit(state, kind, Some(config))),
            view.action("Add Config", "push", edit(state, kind, None)),
            view.action("Duplicate Config", "copy-config", target.clone()),
            view.action("Open Config File", "file", state["configPath"].clone()),
            kit::danger(view, "Delete Config", "delete-config", target),
            kit::refresh(view),
        ]);
        let values = array(&group["fields"]).iter().map(|field| {
            let value = &config["values"][text(field, "name")];
            let shown = match (field["secret"] == true, value == true) {
                (true, true) => "Set, not shown".to_owned(),
                (true, false) => "Not set".to_owned(),
                _ => show(value),
            };
            (text(field, "title"), if shown.is_empty() { "–".to_owned() } else { shown })
        });
        let mut row = Row {
            id: text(config, "id"),
            title: name,
            icon: kit::icon("cog-16", "primaryText"),
            accessories: vec![kit::tag(if current { "Default" } else { "" }, "green"), kit::note(if config["active"] == true && !current { "Selected" } else { "" })],
            actions,
            ..Row::default()
        }
        .build();
        kit::aside(&mut row, "", &values.collect::<Vec<_>>());
        row
    }

    fn edit_form(&self, screen: &Value, view: &mut View) -> Page {
        let existing = screen["id"].is_string();
        let kind = text(screen, "type");
        let types: Vec<Value> = array(&screen["state"]["types"]).iter().map(|t| json!([t["type"], t["type"]])).collect();
        let mut fields = vec![if existing {
            kit::describe("Uploader", kind)
        } else {
            let change = view.callback("type", Value::Null);
            kit::field("Dropdown", "_uploader", "Uploader", screen, json!(kind), json!({"options": types, "actionId": change}))
        }];
        fields.push(kit::field("TextField", "_configName", "Config Name", screen, screen["name"].clone(), json!({"required": true})));
        for field in array(&type_of(screen, kind)["fields"]) {
            let (name, hint) = (text(field, "name"), text(field, "hint"));
            // Each uploader has fields of its own, and some have the same name.
            let key = format!("{kind}.{name}");
            let secret = field["secret"] == true;
            let value = if existing { &screen["config"][name] } else { &field["default"] };
            let required = field["required"] == true;
            let title = text(field, "title");
            let choices = array(&field["choices"]);
            fields.push(if text(field, "type") == "confirm" {
                kit::field("Checkbox", &key, title, screen, json!(value == true), json!({"label": if hint.is_empty() { title } else { hint }}))
            } else if !choices.is_empty() {
                let chosen = if value.is_null() || value == "" { choices[0][0].clone() } else { json!(show(value)) };
                kit::field("Dropdown", &key, title, screen, chosen, json!({"options": choices}))
            } else if secret {
                let kept = existing && *value == true;
                let hint = if kept { "Leave empty to keep the saved one" } else { hint };
                kit::field("PasswordField", &key, title, screen, json!(""), json!({"placeholder": hint, "required": required && !kept}))
            } else {
                kit::field("TextField", &key, title, screen, json!(show(value)), json!({"placeholder": hint, "required": required}))
            });
        }
        fields.push(kit::describe("", "PicGo makes a saved config its default."));
        let title = if existing { "Edit Config" } else { "Add Config" };
        let submit = view.submit("Save Config", "save", Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }

    fn plugins(&self, screen: &Value, view: &mut View) -> Page {
        let state = &screen["state"];
        let window = kit::window(screen, array(&state["plugins"]), |p| text(p, "name").to_owned());
        let rows: Vec<Value> = window.rows.iter().map(|plugin| {
            let name = text(plugin, "name");
            let kind = Some(text(plugin, "uploader")).filter(|u| !u.is_empty()).map_or_else(|| short(name), str::to_owned);
            let mut actions = vec![];
            // Some plugins only change file names and have nothing to configure.
            if array(&state["types"]).iter().any(|t| text(t, "type") == kind) {
                actions.push(view.action("Add Config", "push", edit(state, &kind, None)));
            }
            actions.extend([
                view.action("Update Plugin", "plugin", json!({"do": "update", "name": name})),
                view.action("Search Plugins", "push", json!({"kind": "search"})),
                kit::danger(view, "Uninstall Plugin", "plugin", json!({"do": "uninstall", "name": name})),
                kit::refresh(view),
            ]);
            Row { id: name, title: &short(name), subtitle: text(plugin, "version"), icon: kit::icon("plug-16", "primaryText"), actions, ..Row::default() }.build()
        }).collect();
        let children = if window.is_empty() {
            let ids = [view.action("Search Plugins", "push", json!({"kind": "search"})), kit::refresh(view)];
            vec![window.nothing("No Plugins", "Plugins add more image hosts to PicGo.", &ids)]
        } else {
            vec![kit::section("Plugins", window.total, rows)]
        };
        Page::new("PicGo Plugins", window.list("Search installed plugins", children, json!({})))
    }

    fn search(&self, screen: &Value, view: &mut View) -> Page {
        // npm has done the searching, so its answer is not filtered again.
        let window = kit::window(screen, array(&screen["rows"]), |_| text(screen, "query").to_owned());
        let known = array(&screen["installed"]);
        let rows: Vec<Value> = window.rows.iter().map(|plugin| {
            let name = text(plugin, "name");
            let here = known.contains(&plugin["name"]);
            let mut actions = vec![];
            if !here {
                actions.push(view.action("Install Plugin", "plugin", json!({"do": "install", "name": name})));
            }
            actions.extend([
                view.action("Open on npm", "open", format!("https://www.npmjs.com/package/{name}")),
                view.action("Open the Plugin List of PicGo", "open", "https://github.com/PicGo/Awesome-PicGo"),
                kit::refresh(view),
            ]);
            let mut row = Row {
                id: name,
                title: &short(name),
                subtitle: text(plugin, "version"),
                icon: kit::icon("plug-16", "primaryText"),
                accessories: vec![kit::tag(if here { "Installed" } else { "" }, "green")],
                actions,
                ..Row::default()
            }
            .build();
            kit::aside(&mut row, "", &[
                ("Name", name.to_owned()),
                ("About", text(plugin, "about").to_owned()),
                ("Version", text(plugin, "version").to_owned()),
                ("Publisher", text(plugin, "publisher").to_owned()),
                ("Updated", kit::stamp(text(plugin, "updated"))),
                ("Downloads a Month", text(plugin, "monthly").to_owned()),
                ("Downloads a Week", text(plugin, "weekly").to_owned()),
                ("Used by", text(plugin, "dependents").to_owned()),
                ("Keywords", text(plugin, "keywords").to_owned()),
            ]);
            row
        }).collect();
        let mut extra = json!({"isShowingDetail": true});
        let children = if window.is_empty() {
            extra = json!({});
            let ids = [kit::refresh(view)];
            vec![window.nothing("No Plugins", "npm returned nothing.", &ids)]
        } else {
            rows
        };
        Page::new("Search Plugins", window.list("Search PicGo plugins on npm", children, extra))
    }

    async fn upload(&self, ctx: &ExtensionContext, clipboard: bool, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let wanted = text(form, "uploaderConfig").to_owned();
        kit::typed(screen, payload);
        let found = configs(&screen["state"]).find(|(kind, c)| config_key(kind, c) == wanted).map(|(kind, c)| (kind.to_owned(), c.clone()));
        let (kind, config) = found.ok_or_else(|| Fault::titled("Choose a Config", "This uploader config no longer exists. Refresh and choose another."))?;
        let files: Vec<String> = array(&form["files"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if clipboard {
            let about = format!("The picture is sent to {} ({kind}).", text(&config, "name"));
            if !kit::confirm(ctx, "Upload the picture on the clipboard?", &about, "Upload").await? {
                return Ok(After::Stay);
            }
        } else {
            if files.is_empty() {
                return Err(kit::invalid(screen, payload, &[("files", "Choose at least one picture".into())]));
            }
            let chosen = files.clone();
            let wrong = tokio::task::spawn_blocking(move || not_pictures(&chosen)).await.unwrap_or_default();
            if !wrong.is_empty() {
                return Err(kit::invalid(screen, payload, &[("files", format!("Not a picture: {}", ui::clean_line(&wrong.join(", "), 300)))]));
            }
        }
        let request = json!({"type": kind, "id": config["id"], "files": if clipboard { Value::Null } else { json!(files) }, "proxy": web_address(&self.preferences, "proxy")?});
        let core = self.ready().await?;
        let answer = core.ask(request, "upload", upload_time(&self.preferences)).await?;
        kit::remember(ctx, "config", &json!(wanted)).await;
        screen["values"] = Value::Null;
        screen["config"] = json!(wanted);
        let images = answer["images"].clone();
        let mut said = "Upload finished".to_owned();
        if self.preferences["autoCopyAfterUpload"] != false {
            // The upload has succeeded, whatever happens to the clipboard.
            said = match ui::copy_text(ctx, &format("url", "", array(&images)), "").await {
                Ok(_) => "Addresses copied".into(),
                Err(_) => "Uploaded, but the addresses could not be copied".into(),
            };
        }
        Ok(After::Push(json!({"kind": "result", "images": images, "view": self.preferences["uploadResultView"], "said": said})))
    }

    async fn save(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let existing = screen["id"].is_string();
        let kind = text(screen, "type").to_owned();
        let name = text(form, "_configName").trim().to_owned();
        let mut errors: Vec<(String, String)> = vec![];
        if name.is_empty() {
            errors.push(("_configName".into(), "Enter a name".into()));
        }
        let mut values = json!({});
        for field in array(&type_of(screen, &kind)["fields"]) {
            let (field_name, key) = (text(field, "name"), format!("{kind}.{}", text(field, "name")));
            let value = &form[&key];
            let kept = existing && field["secret"] == true && screen["config"][field_name] == true;
            if field["required"] == true && !kept && !value.is_boolean() && value.as_str().is_none_or(|v| v.trim().is_empty()) {
                errors.push((key.clone(), format!("Enter {}", text(field, "title"))));
            }
            values[field_name] = value.clone();
        }
        if !errors.is_empty() {
            let errors: Vec<(&str, String)> = errors.iter().map(|(field, error)| (field.as_str(), error.clone())).collect();
            let fault = kit::invalid(screen, payload, &errors);
            forget_secrets(screen);
            return Err(fault);
        }
        kit::typed(screen, payload);
        forget_secrets(screen);
        self.ready().await?.ask(json!({"type": kind, "id": screen["id"], "name": name, "values": values}), "save", STATE_TIME).await?;
        Ok(After::Done(format!("Saved {name}"), String::new()))
    }

    async fn plugin(&self, ctx: &ExtensionContext, data: &Value) -> Result<After, Fault> {
        let (work, name) = (text(data, "do"), text(data, "name"));
        if !is_plugin(name) {
            return Err(Fault::titled("Not a PicGo Plugin", "This package name is not one of a PicGo plugin."));
        }
        let (title, about, button) = match work {
            "install" => ("Install", "Plugins are programs by other people from npm. They run on this computer with your permissions.", "Install"),
            "update" => ("Update", "The newest version is downloaded from npm.", "Update"),
            _ => ("Uninstall", "Its configs stay in PicGo, but cannot be used without it.", "Uninstall"),
        };
        let core = match self.core().await {
            Ok(core) => core,
            Err(_) => return Ok(After::Push(json!({"kind": "setup"}))),
        };
        if !kit::confirm(ctx, &format!("{title} {name}?"), about, button).await? {
            return Ok(After::Stay);
        }
        core.plugin(work, name, &self.preferences).await?;
        let done = match work {
            "install" => "Installed",
            "update" => "Updated",
            _ => "Uninstalled",
        };
        Ok(After::Changed(format!("{done} {}", short(name)), String::new()))
    }
}

/// The form for a new config, or for one that exists.
fn edit(state: &Value, kind: &str, config: Option<&Value>) -> Value {
    let types = json!({"types": state["types"]});
    match config {
        Some(config) => json!({"kind": "edit", "state": types, "type": kind, "id": config["id"], "name": config["name"], "config": config["values"]}),
        None => json!({"kind": "edit", "state": types, "type": kind, "name": ""}),
    }
}

impl App for PicGo {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": match self.command.as_str() {
            "plugin-search" => "search",
            "plugin-management" => "plugins",
            "uploader-management" => "configs",
            _ => "upload",
        }})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "kind") == "search"
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "search" {
            let query = text(screen, "query");
            let words = if query.contains(PREFIX) { query.to_owned() } else { format!("{PREFIX}{query}") };
            let size = if query.is_empty() { "100" } else { "20" };
            let mut url = url::Url::parse("https://registry.npmjs.com/-/v1/search").map_err(|_| "Invalid address")?;
            url.query_pairs_mut().extend_pairs([("text", words.as_str()), ("from", "0"), ("size", size)]);
            let answer = web::Request::get(url.as_str()).timeout(15).json().await.map_err(|error| Fault::titled("npm Did Not Answer", error))?;
            let found = answer["objects"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "npm did not send a list of packages. Try again later."))?;
            screen["rows"] = found.iter().filter_map(package).collect();
            screen["installed"] = json!(tokio::task::spawn_blocking(installed).await.unwrap_or_default());
            return Ok(());
        }
        if matches!(kind.as_str(), "edit" | "result") {
            return Ok(());
        }
        screen["missing"] = Value::Null;
        let core = match self.core().await {
            Ok(core) => core,
            Err(Missing::Node) => {
                screen["missing"] = json!({"node": true});
                return Ok(());
            }
            Err(Missing::Core(old)) => {
                screen["missing"] = json!({"old": old});
                return Ok(());
            }
        };
        if kind == "setup" {
            return Ok(());
        }
        screen["state"] = core.ask(json!({}), "state", STATE_TIME).await?;
        if kind == "upload" {
            let state = &screen["state"];
            let uploader = text(state, "uploader");
            let keys: Vec<String> = configs(state).map(|(kind, c)| config_key(kind, c)).collect();
            let last = kit::remembered(ctx, "config").await;
            let active = configs(state).find(|(kind, c)| *kind == uploader && c["active"] == true).map(|(kind, c)| config_key(kind, c));
            let chosen = Some(last).filter(|l| keys.contains(l)).or(active).or_else(|| keys.first().cloned());
            screen["config"] = json!(chosen);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["missing"].is_object() {
            return self.setup(&screen["missing"], view);
        }
        match text(screen, "kind") {
            "search" => self.search(screen, view),
            "plugins" => self.plugins(screen, view),
            "configs" => self.configs(screen, view),
            "edit" => self.edit_form(screen, view),
            "result" => self.result(screen, view),
            "setup" => {
                let actions = vec![view.action("Continue", "back", Value::Null)];
                Page::new("Set Up PicGo", kit::detail("# PicGo-Core Is Ready\n\nGo back and try again.", &[], actions))
            }
            _ => self.upload_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = text(&data, "name");
        match verb {
            "install-core" => {
                if !kit::confirm(ctx, "Install PicGo-Core?", "npm downloads PicGo-Core 2 and its packages into the data folder of this extension.", "Install").await? {
                    return Ok(After::Stay);
                }
                self.places.install(&self.preferences).await?;
                Ok(After::Changed("PicGo-Core installed".into(), String::new()))
            }
            "upload" | "clipboard" => self.upload(ctx, verb == "clipboard", payload, screen).await,
            "view" => {
                screen["view"] = data;
                Ok(After::Redraw)
            }
            "type" => {
                kit::typed(screen, payload);
                forget_secrets(screen);
                let chosen = text(&payload["formValues"], "_uploader").to_owned();
                if type_of(screen, &chosen).is_object() {
                    screen["type"] = json!(chosen);
                }
                Ok(After::Redraw)
            }
            "save" => self.save(payload, screen).await,
            "use" => {
                self.ready().await?.ask(data.clone(), "use", STATE_TIME).await?;
                // The upload form then also starts with it.
                kit::remember(ctx, "config", &json!(config_key(text(&data, "type"), &data))).await;
                Ok(After::Changed(format!("{name} is the default now"), String::new()))
            }
            "copy-config" => {
                let made = self.ready().await?.ask(data.clone(), "copy", STATE_TIME).await?;
                Ok(After::Changed(format!("Created {}", text(&made, "name")), String::new()))
            }
            "delete-config" => {
                if !kit::confirm(ctx, &format!("Delete the config {name}?"), "Its keys are deleted with it. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                self.ready().await?.ask(data.clone(), "remove", STATE_TIME).await?;
                Ok(After::Changed(format!("Deleted {name}"), String::new()))
            }
            "file" => {
                let reply = ctx.host("host.shell.open", json!({"target": data})).await?;
                ui::checked(reply, "Tezbar could not open the file")?;
                Ok(After::Stay)
            }
            "plugin" => self.plugin(ctx, &data).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = payload["preferences"].clone();
    let places = Places::new(text(&preferences, "npmPath"), &ctx.paths.data_dir);
    kit::serve(&PicGo { preferences, places, command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_names_are_plain_package_names() {
        for good in ["picgo-plugin-s3", "@me/picgo-plugin-web_uploader"] {
            assert!(is_plugin(good), "{good}");
        }
        for bad in ["", "picgo-plugin-", "picgo", "--picgo-plugin-x", "picgo-plugin-x --y", "../picgo-plugin-x", "@/picgo-plugin-x", "@a/b/picgo-plugin-x", "picgo-plugin-х"] {
            assert!(!is_plugin(bad), "{bad}");
        }
        assert_eq!((short("picgo-plugin-s3"), short("@me/picgo-plugin-x")), ("s3".into(), "@me/x".into()));
    }

    #[test]
    fn secrets_are_forgotten_whatever_their_name() {
        let fields = json!([{"name": "pwd", "secret": true}, {"name": "host", "secret": false}]);
        let mut screen = json!({"state": {"types": [{"type": "ftp", "fields": fields}]}, "values": {"ftp.pwd": "hush", "ftp.host": "h"}});
        forget_secrets(&mut screen);
        assert_eq!(screen["values"], json!({"ftp.host": "h"}));
        forget_secrets(&mut Value::Null);
    }

    #[test]
    fn formats() {
        let image = json!({"imgUrl": "https://i.example/a?x=1&y=2", "fileName": "Фото.тест.png", "extname": ".png"});
        let images = [image, json!({"imgUrl": "https://i.example/dir/b.webp?v=1"})];
        assert_eq!(format("markdown", "", &images), "![](https://i.example/a?x=1&y=2)\n![](https://i.example/dir/b.webp?v=1)");
        assert_eq!(format("html", "", &images[..1]), "<img src=\"https://i.example/a?x=1&amp;y=2\" />");
        assert_eq!(format("ubb", "", &images[1..]), "[img]https://i.example/dir/b.webp?v=1[/img]");
        assert_eq!(format("custom", "[$fileName$extName]($url) $5 $", &images), "[Фото.тест.png](https://i.example/a?x=1&y=2) $5 $\n[b.webp](https://i.example/dir/b.webp?v=1) $5 $");
        assert_eq!(fill("$fileName", &json!({"fileName": "$url.png", "extname": ".png", "imgUrl": "u"})), "$url");
        assert_eq!((stem(&json!({})), extension(&json!({}))), ("image".into(), String::new()));
    }

    #[test]
    fn only_existing_pictures_are_uploaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        for name in ["Снимок.PNG", "notes.txt"] {
            std::fs::write(path(name), "x").unwrap();
        }
        assert_eq!(not_pictures(&[path("Снимок.PNG"), path("notes.txt"), path("gone.jpg")]), ["notes.txt", "gone.jpg"]);
    }

    #[test]
    fn times_stay_below_the_limit_of_the_command() {
        let time = |raw: &str| upload_time(&json!({"uploadTimeout": raw})).as_secs();
        assert_eq!((time("30000"), time(""), time("1"), time("99999999")), (30, 30, 5, 280));
    }

    #[test]
    fn packages_that_are_not_plugins_are_left_out() {
        let found = |name: &str, about: &str| package(&json!({"package": {"name": name, "description": about, "version": "1.0.0"}, "downloads": {"monthly": 5}}));
        assert_eq!(found("picgo-plugin-s3", "S3").unwrap()["monthly"], "5");
        assert!(found("picgo-plugin-x", "see picgo.net").is_none() && found("left-pad", "").is_none() && package(&json!(1)).is_none());
    }
}
