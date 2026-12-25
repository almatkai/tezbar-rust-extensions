//! Opens social profiles by name, looks for a name on many sites and keeps a history of both.
mod apps;
mod catalog;
mod check;
mod links;
mod search;
mod settings_file;

use crate::{
    kit::{self, array, count, note, tag, text, After, App as Screens, Fault, Page, Row, View},
    times,
};
use apps::{App, SEARCH};
use catalog::{Grade, Platform};
use check::{Log, Status};
use search::{Entry, Findings};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Notify;

const PAGE: usize = 100;
const ALL: &str = "__all__";
const STARRED: &str = "__starred__";

struct Opened {
    line: String,
    warning: Option<String>,
}

/// A reason why a name may be wrong. The rules can lag behind a site, so it forbids nothing.
fn warning(catalog: &catalog::Catalog, app: &App, profile: &str) -> Option<String> {
    let pattern = catalog.check(app).1;
    (!check::fits(pattern.as_deref(), links::clean(profile))).then(|| format!("This does not look like a {} username", app.name))
}

/// Opens a profile in the browser and records it.
async fn open_profile(ctx: &ExtensionContext, profile: &str, id: &str) -> Result<Opened, Fault> {
    let failed = |why: String| Fault::titled("Profile Not Opened", why);
    let catalog = catalog::load(ctx, false).await?;
    let app = apps::data(ctx).await?.find(id, &catalog).ok_or_else(|| failed("This app does not exist any more".into()))?;
    let name = links::complete(app.handle_domain.as_deref(), profile);
    kit::open(ctx, &links::build(&app.url_template, &name).map_err(failed)?).await?;
    let opened = Opened { line: format!("Opened @{name} on {}", app.name), warning: warning(&catalog, &app, &name) };
    let now = chrono::Utc::now().timestamp_millis();
    apps::edit(ctx, move |data| {
        data.record(&name, &app.value, &app.name, now);
        Ok(())
    })
    .await
    .map_err(|why| Fault::titled("Opened, but Not Saved in the History", why))?;
    Ok(opened)
}

/// Adds a site of the catalog under its own id.
async fn add_site(ctx: &ExtensionContext, id: &str) -> Result<String, Fault> {
    let catalog = catalog::load(ctx, false).await?;
    let app = catalog.site(id).and_then(|site| site.app()).ok_or("This site has no page for a profile")?;
    let app = apps::edit(ctx, move |data| data.add(app)).await.map_err(|why| Fault::titled("App Not Added", why))?;
    Ok(format!("Added {} to My Apps", app.name))
}

// ---- The update of the catalog, one at a time ----

struct Update {
    progress: String,
    result: Option<Result<String, String>>,
    stop: Arc<Notify>,
}

static UPDATE: Mutex<Option<Update>> = Mutex::new(None);

fn update() -> MutexGuard<'static, Option<Update>> {
    UPDATE.lock().unwrap_or_else(|broken| broken.into_inner())
}

/// Closing the window ends the update in the middle.
struct Unfinished;

impl Drop for Unfinished {
    fn drop(&mut self) {
        let mut update = update();
        if update.as_ref().is_some_and(|update| update.result.is_none()) {
            *update = None;
        }
    }
}

fn start_update(ctx: &ExtensionContext) -> Result<(), String> {
    let stop = Arc::new(Notify::new());
    {
        let mut update = update();
        if update.as_ref().is_some_and(|update| update.result.is_none()) {
            return Ok(());
        }
        *update = Some(Update { progress: "Downloading the list of the Sherlock project".into(), result: None, stop: stop.clone() });
    }
    let (session, screen) = (ctx.clone(), ctx.clone());
    let drawn = Mutex::new(Instant::now());
    let progress = Arc::new(move |done: usize, total: usize| {
        if let Some(update) = update().as_mut() {
            update.progress = format!("Tested {done} of {}", count(total, "site"));
        }
        if let Ok(mut drawn) = drawn.lock() {
            if drawn.elapsed() > Duration::from_millis(900) {
                *drawn = Instant::now();
                let _ = screen.invalidate();
            }
        }
    });
    ctx.spawn(async move {
        let _unfinished = Unfinished;
        let result = tokio::select! {
            result = catalog::update(&session, progress) => result.map(|line| format!("Catalog updated: {line}")).map_err(String::from),
            () = stop.notified() => Ok("Update canceled, the catalog is unchanged".into()),
        };
        if let Some(update) = update().as_mut() {
            update.result = Some(result);
        }
        let _ = session.invalidate();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    })
}

// ---- Screens ----

/// With the settings of this call.
struct Profiles<'a> {
    command: &'a str,
    preferences: &'a Value,
}

fn find_screen(profile: &str, everywhere: bool, start: bool) -> Value {
    json!({"kind": "find", "server": true, "query": "", "profile": links::clean(profile), "everywhere": everywhere, "start": start, "shown": PAGE})
}

/// What the results of a search need of an entry.
fn brief(entry: &Entry, profile: &str) -> Value {
    let handle = links::complete(entry.domain.as_deref(), profile);
    let url = entry.template.as_deref().and_then(|template| links::build(template, &handle).ok()).unwrap_or_default();
    let host = url::Url::parse(&url).ok().and_then(|url| url.host_str().map(|host| host.trim_start_matches("www.").to_owned()));
    let icon = entry.template.as_deref().map(links::icon_host);
    json!({"key": entry.key, "name": entry.name, "url": url, "handle": handle, "host": host, "icon": icon, "mine": entry.mine, "nsfw": entry.nsfw})
}

impl Profiles<'_> {
    fn nsfw(&self) -> bool {
        self.preferences["includeNsfw"] == true
    }

    async fn load_find(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let profile = text(screen, "profile").to_owned();
        if screen["start"] != true {
            if screen["entries"].is_null() {
                let entries = Self::restore(ctx, screen, &profile).await?;
                if entries.is_empty() {
                    // Nothing is kept for this name, so a new search for it is offered.
                    screen["query"] = json!(profile);
                }
                screen["entries"] = json!(entries);
            }
            return Ok(());
        }
        let catalog = catalog::load(ctx, true).await?;
        let everywhere = screen["everywhere"] == true;
        let entries = search::entries(everywhere, &apps::data(ctx).await?, &catalog, self.nsfw());
        let (name, now) = (profile.clone(), chrono::Utc::now().timestamp_millis());
        apps::edit(ctx, move |data| {
            data.record(&name, SEARCH, "Find Profile", now);
            Ok(())
        })
        .await?;
        search::forget(&screen["run"]);
        let shown: Vec<Value> = entries.iter().map(|entry| brief(entry, &profile)).collect();
        screen["run"] = json!(search::start(ctx, &profile, everywhere, entries, Log::of(self.preferences))?);
        screen["entries"] = json!(shown);
        screen["saved"] = Value::Null;
        screen["start"] = json!(false);
        // The search field now filters the results.
        screen["query"] = json!("");
        screen["shown"] = json!(PAGE);
        Ok(())
    }

    /// Shows what an earlier search found, except on sites that are asked differently today.
    async fn restore(ctx: &ExtensionContext, screen: &mut Value, profile: &str) -> Result<Vec<Value>, Fault> {
        let Some(findings) = search::saved(ctx, profile).await? else { return Ok(vec![]) };
        let catalog = catalog::load(ctx, false).await?;
        let entries = search::entries(findings.everywhere, &apps::data(ctx).await?, &catalog, true);
        let same = |entry: &&Entry| findings.outcomes.contains_key(&entry.key) && findings.checked.get(&entry.key) == Some(&entry.identity());
        let entries: Vec<Value> = entries.iter().filter(same).map(|entry| brief(entry, &findings.profile)).collect();
        if !entries.is_empty() {
            screen["profile"] = json!(findings.profile);
            screen["everywhere"] = json!(findings.everywhere);
            screen["saved"] = json!(findings);
        }
        Ok(entries)
    }

    async fn load_history(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let mut kept = apps::remembered(ctx, "historyView").await?;
        if screen["query"].is_null() {
            screen["query"] = json!(text(&kept, "query"));
            let filter = text(&kept, "filter");
            screen["filter"] = json!(if filter.is_empty() { ALL } else { filter });
        }
        let now = json!({"query": screen["query"], "filter": screen["filter"]});
        if kept.take() != now {
            apps::remember(ctx, "historyView", now).await?;
        }
        let catalog = catalog::load(ctx, false).await?;
        let mut data = apps::data(ctx).await?;
        apps::newest_first(&mut data.history);
        let own: Vec<App> = data.apps();
        let item = |visit: &apps::Visit| {
            let looked = visit.app == SEARCH;
            let app = own.iter().find(|app| app.value == visit.app);
            let site = if app.is_none() { catalog.site(&visit.app).and_then(|site| site.app()) } else { None };
            let app = app.or(site.as_ref()).filter(|_| !looked);
            let url = app.and_then(|app| links::build(&app.url_template, &links::complete(app.handle_domain.as_deref(), &visit.profile)).ok());
            json!({
                "profile": visit.profile, "app": visit.app, "count": visit.count, "timestamp": visit.timestamp,
                "name": app.map_or(&visit.app_name, |app| &app.name),
                "url": url.unwrap_or_default(), "icon": app.map(|app| links::icon_host(&app.url_template)),
                "star": data.starred.contains(&visit.key()), "looked": looked, "site": site.is_some(),
            })
        };
        screen["items"] = data.history.iter().map(item).collect::<Vec<_>>().into();
        Ok(())
    }

    async fn load_catalog(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // A finished update is told once.
        let finished = {
            let mut update = update();
            let result = update.as_mut().and_then(|update| update.result.take());
            if result.is_some() {
                *update = None;
            }
            result
        };
        if let Some(result) = finished {
            screen["news"] = json!(result.unwrap_or_else(|why| format!("Catalog not updated. {why}")));
        }
        let catalog = catalog::load(ctx, true).await?;
        let data = apps::data(ctx).await?;
        let own: Vec<(String, String)> = data.apps().into_iter().map(|app| (app.value, links::comparable(&app.url_template))).collect();
        let (query, filter) = (text(screen, "query"), text(screen, "filter"));
        let mut sites: Vec<(&catalog::Site, &str, bool)> = vec![];
        for site in &catalog.sites {
            let Some(template) = site.url_template.as_deref() else { continue };
            if (site.nsfw && !self.nsfw()) || !kit::matches(query, &[&site.name, template, &site.homepage]) {
                continue;
            }
            let same = links::comparable(template);
            let added = own.iter().any(|(id, own)| *id == site.id || *own == same);
            let grade = json!(site.reliability);
            if filter == ALL || (filter == "added" && added) || grade == filter {
                sites.push((site, template, added));
            }
        }
        sites.sort_by_key(|(site, _, _)| site.name.to_lowercase());
        let shown = kit::number(&screen["shown"]).map_or(PAGE, |shown| shown as usize);
        let total = sites.len();
        let row = |(site, template, added): (&catalog::Site, &str, bool)| {
            let platform = site.platform.map(Platform::title);
            json!({"id": site.id, "name": site.name, "template": template, "homepage": site.homepage, "nsfw": site.nsfw,
                "platform": platform, "grade": site.reliability, "added": added})
        };
        let rows: Vec<Value> = sites.into_iter().take(shown).map(row).collect();
        screen["rows"] = json!(rows);
        screen["total"] = json!(total);
        screen["about"] = json!(format!("{} {}", if catalog.updated { "updated" } else { "tested" }, catalog.tested));
        Ok(())
    }

    async fn load_open(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let last = apps::remembered(ctx, "last").await?;
        let mut data = apps::data(ctx).await?;
        apps::newest_first(&mut data.history);
        let mut names: Vec<&str> = vec![];
        for visit in &data.history {
            if !names.contains(&visit.profile.as_str()) {
                names.push(&visit.profile);
            }
        }
        names.truncate(10);
        let visible = data.visible();
        let wanted = [text(screen, "app"), text(&last, "app")];
        let chosen = wanted.iter().find_map(|id| visible.iter().find(|app| app.value == *id)).or(visible.first());
        let profile = Some(text(screen, "profile")).filter(|name| !name.is_empty()).unwrap_or(text(&last, "profile")).to_owned();
        let catalog = catalog::load(ctx, false).await?;
        screen["warning"] = json!(chosen.filter(|_| !profile.is_empty()).and_then(|app| warning(&catalog, app, &links::complete(app.handle_domain.as_deref(), &profile))));
        screen["app"] = json!(chosen.map(|app| &app.value));
        screen["profile"] = json!(profile);
        screen["names"] = json!(names);
        screen["apps"] = visible.iter().map(|app| json!([app.value, app.name])).collect::<Vec<_>>().into();
        Ok(())
    }

    async fn load_manage(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let data = apps::data(ctx).await?;
        let mut all = data.apps();
        all.sort_by_key(|app| app.name.to_lowercase());
        let row = |app: &App| json!({"app": app, "visible": data.is_shown(&app.value), "default": apps::is_default(&app.value)});
        screen["rows"] = all.iter().map(row).collect::<Vec<_>>().into();
        Ok(())
    }

    async fn save_app(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let (name, template) = (text(values, "name").trim(), text(values, "url").trim());
        let id = text(screen, "id").to_owned();
        let mut wrong = vec![];
        if name.is_empty() {
            wrong.push(("name", "Enter a name".to_owned()));
        }
        if let Some(problem) = links::problem(template) {
            wrong.push(("url", problem.to_owned()));
        }
        let domain = text(values, "handleDomain").trim();
        let chosen = text(values, "platform");
        if chosen == Platform::AtProto.id() && !domain.is_empty() && !links::is_domain(domain) {
            wrong.push(("handleDomain", "Enter a domain, for example bsky.social".to_owned()));
        }
        if !wrong.is_empty() {
            return Err(kit::invalid(screen, payload, &wrong));
        }
        // A site that does not answer is saved without a platform.
        let platform = if chosen == "detect" { catalog::detect(template).await.unwrap_or_default() } else { Platform::named(chosen) };
        let input = App {
            name: ui::clean_line(name, 200),
            value: String::new(),
            url_template: template.into(),
            platform,
            nsfw: values["nsfw"] == true,
            handle_domain: (platform == Some(Platform::AtProto) && !domain.is_empty()).then(|| domain.to_owned()),
        };
        let edited = !id.is_empty();
        let saved = apps::edit(ctx, move |data| if edited { data.edit(&id, input) } else { data.add(input) }).await;
        let app = saved.map_err(|why| kit::invalid(screen, payload, &[("url", why)]))?;
        let platform = platform.map(|platform| format!(" · {}", platform.title())).unwrap_or_default();
        Ok(After::Done(format!("{}: {}{platform}", if edited { "App updated" } else { "App added" }, app.name)))
    }

    async fn import(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = payload["formValues"]["file"][0].as_str().unwrap_or_default();
        let path = PathBuf::from(chosen);
        if chosen.is_empty() || !settings_file::is_yaml(&path) {
            let hint = if chosen.is_empty() { "Choose a file to import" } else { "Choose a .yaml or .yml file that @ Profile exported" };
            return Err(kit::invalid(screen, payload, &[("file", hint.into())]));
        }
        let failed = |why: String| Fault::titled("Import Failed", why);
        let content = kit::blocking(move || settings_file::read(&path)).await.map_err(failed)?;
        // Without the catalog the import still works, only its sites are not recognised.
        let catalog = match catalog::load(ctx, true).await {
            Ok(catalog) => catalog,
            Err(_) => catalog::load(ctx, false).await?,
        };
        let summary = apps::edit(ctx, move |data| settings_file::merge(&content, data, &catalog)).await.map_err(failed)?;
        if summary.failed > 0 {
            return Err(Fault::titled("Imported with Problems", format!("{} · {}", summary.line(), summary.first_problem)));
        }
        Ok(After::Done(format!("Import complete: {}", summary.line())))
    }

    async fn act_history(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (profile, app) = (text(data, "profile").to_owned(), text(data, "app").to_owned());
        match verb {
            "filter" => {
                let filter = data.as_str().unwrap_or(text(&payload["formValues"], "value"));
                screen["filter"] = json!(if filter.is_empty() { ALL } else { filter });
                Ok(After::Reload)
            }
            "only" => {
                screen["query"] = data.clone();
                screen["filter"] = json!(ALL);
                Ok(After::Reload)
            }
            "clear-query" => {
                screen["query"] = json!("");
                Ok(After::Reload)
            }
            "star" => {
                let added = apps::edit(ctx, move |data| Ok(data.star(&profile, &app))).await?;
                Ok(After::Changed(if added { "Added to Favorites" } else { "Removed from Favorites" }.into()))
            }
            "delete-visit" => {
                if !kit::confirm(ctx, "Delete History Item", &format!("@{profile} on {} is removed from the history.", text(data, "name")), "Delete").await? {
                    return Ok(After::Stay);
                }
                let key = apps::pair(&profile, &app);
                apps::edit(ctx, move |data| {
                    data.history.retain(|visit| visit.key() != key);
                    Ok(())
                })
                .await?;
                Ok(After::Changed(format!("Deleted @{profile} from the history")))
            }
            "clear-stars" => {
                if !kit::confirm(ctx, "Clear Favorites", "All stars are removed. The history stays.", "Clear").await? {
                    return Ok(After::Stay);
                }
                apps::edit(ctx, |data| {
                    data.starred.clear();
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Favorites cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Screens for Profiles<'_> {
    fn home(&self, payload: &Value) -> Value {
        match self.command {
            "find-profile" => {
                let profile = links::clean(text(&payload["argumentValues"], "profile"));
                find_screen(profile, false, !profile.is_empty())
            }
            "manage-apps" => json!({"kind": "manage"}),
            "history" => json!({"kind": "history", "server": true}),
            "import-apps" => json!({"kind": "import"}),
            _ => json!({"kind": "open"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "find" => self.load_find(ctx, screen).await,
            "history" => Self::load_history(ctx, screen).await,
            "catalog" => self.load_catalog(ctx, screen).await,
            "open" => Self::load_open(ctx, screen).await,
            "manage" => Self::load_manage(ctx, screen).await,
            _ => Ok(()),
        }
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["shown"] = json!(kit::number(&screen["shown"]).map_or(PAGE, |shown| shown as usize) + PAGE);
        if screen["kind"] == "catalog" { self.load_catalog(ctx, screen).await } else { Ok(()) }
    }

    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<bool, Fault> {
        match text(screen, "kind") {
            "find" => Ok(!screen["run"].is_null()),
            "catalog" => {
                let finished = match update().as_ref() {
                    Some(update) => update.result.is_some(),
                    None => return Ok(false),
                };
                if finished {
                    self.load_catalog(ctx, screen).await?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "find" => draw_find(screen, view),
            "history" => draw_history(screen, view),
            "catalog" => draw_catalog(screen, view),
            "manage" => draw_manage(screen, view),
            "app" => draw_app(screen, view),
            "import" => draw_import(screen, view),
            "exported" => draw_exported(screen, view),
            "edit" => draw_edit(screen, view),
            _ => draw_open(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "visit" => Ok(After::Changed(open_profile(ctx, text(&data, "profile"), text(&data, "app")).await?.line)),
            "add-site" => {
                let id = data.as_str().unwrap_or_default();
                let said = add_site(ctx, id).await?;
                for entry in screen["entries"].as_array_mut().into_iter().flatten().filter(|entry| entry["key"] == id) {
                    if let Some(entry) = entry.as_object_mut() {
                        entry.insert("mine".into(), json!(true));
                    }
                }
                Ok(After::Changed(said))
            }
            "recent" => {
                let name = text(&payload["formValues"], "value");
                if !name.is_empty() {
                    // The app replaces a typed text only when it gets another value than before.
                    screen["picked"] = json!(if screen["picked"] == name { format!("@{name}") } else { name.to_owned() });
                }
                Ok(After::Redraw)
            }
            "open-form" => {
                let values = &payload["formValues"];
                let first = array(&screen["names"]).first().and_then(Value::as_str).unwrap_or_default();
                let profile = Some(text(values, "profile").trim()).filter(|name| !name.is_empty()).unwrap_or(first).to_owned();
                let app = text(values, "app").to_owned();
                if links::clean(&profile).is_empty() || app.is_empty() {
                    return Err(Fault::titled("Something Is Missing", "Enter a profile and choose an app."));
                }
                let opened = open_profile(ctx, &profile, &app).await?;
                apps::remember(ctx, "last", json!({"profile": profile, "app": app})).await?;
                screen["profile"] = json!(profile);
                screen["app"] = json!(app);
                Ok(After::Changed(opened.warning.map(|why| format!("{}. {why}", opened.line)).unwrap_or(opened.line)))
            }
            "find" => {
                let fresh = find_screen(text(&data, "profile"), data["everywhere"] == true, true);
                let run = screen["run"].take();
                *screen = fresh;
                screen["run"] = run;
                Ok(After::Reload)
            }
            "cancel" => {
                search::cancel(&screen["run"]);
                Ok(After::Redraw)
            }
            "clear" => {
                search::forget(&screen["run"]);
                search::forget_last(ctx).await?;
                *screen = find_screen("", false, false);
                screen["entries"] = json!([]);
                Ok(After::Redraw)
            }
            "toggle" => {
                let (id, visible) = (text(&data, "id").to_owned(), data["visible"] == true);
                apps::edit(ctx, move |data| {
                    data.shown.insert(id, !visible);
                    Ok(())
                })
                .await?;
                Ok(After::Changed(format!("{} is now {}", text(&data, "name"), if visible { "hidden" } else { "shown" })))
            }
            "delete-app" => {
                let (id, name) = (text(&data, "id").to_owned(), text(&data, "name"));
                if !kit::confirm(ctx, "Delete Custom App", &format!("\"{name}\" is deleted. This cannot be undone."), "Delete").await? {
                    return Ok(After::Stay);
                }
                apps::edit(ctx, move |data| {
                    data.remove(&id);
                    Ok(())
                })
                .await?;
                Ok(After::Changed(format!("App deleted: {name}")))
            }
            "export" => {
                let path = settings_file::export(ctx, self.preferences).await.map_err(|why| Fault::titled("Export Failed", why))?;
                Ok(After::Push(json!({"kind": "exported", "path": path})))
            }
            "reveal" => {
                let reply = ctx.host("host.shell.reveal", json!({"path": screen["path"]})).await?;
                ui::checked(reply, "Tezbar could not show the file")?;
                Ok(After::Stay)
            }
            "save-app" => Self::save_app(ctx, payload, screen).await,
            "import" => Self::import(ctx, payload, screen).await,
            "rename" => {
                let (old, app) = (text(screen, "profile").to_owned(), text(screen, "app").to_owned());
                let catalog = catalog::load(ctx, false).await?;
                let domain = apps::data(ctx).await?.find(&app, &catalog).and_then(|app| app.handle_domain);
                let new = links::complete(domain.as_deref(), text(&payload["formValues"], "profile"));
                if new.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("profile", "Enter a profile".into())]));
                }
                let said = format!("Profile updated: @{new}");
                apps::edit(ctx, move |data| {
                    data.rename(&old, &app, &new);
                    Ok(())
                })
                .await?;
                Ok(After::Done(said))
            }
            "show" => {
                screen["filter"] = json!(Some(text(&payload["formValues"], "value")).filter(|filter| !filter.is_empty()).unwrap_or(ALL));
                screen["shown"] = json!(PAGE);
                Ok(After::Reload)
            }
            "update" => {
                screen["news"] = Value::Null;
                start_update(ctx)?;
                Ok(After::Redraw)
            }
            "stop-update" => {
                if let Some(update) = update().as_ref() {
                    update.stop.notify_one();
                }
                Ok(After::Redraw)
            }
            _ => Self::act_history(ctx, verb, &data, payload, screen).await,
        }
    }
}

// ---- Find Profile ----

fn took(milliseconds: i64) -> String {
    let seconds = ((milliseconds + 500) / 1000).max(1);
    if seconds < 60 { format!("{seconds}s") } else { format!("{}m {}s", seconds / 60, seconds % 60) }
}

fn summary(findings: &Findings, searching: bool) -> (String, String) {
    let number = |wanted: &[Status]| findings.outcomes.values().filter(|status| wanted.contains(status)).count();
    let (found, failed) = (number(&[Status::Found]), number(&[Status::Blocked, Status::Error]));
    let answered = found + number(&[Status::NotFound]);
    let (name, total, done) = (&findings.profile, count(findings.total, "site"), findings.outcomes.len());
    let unanswered = if failed > 0 { format!(", {failed} could not be checked") } else { String::new() };
    if searching {
        (format!("Looking for @{name}…"), format!("{done} of {total}, found {found}"))
    } else if findings.canceled {
        ("Search canceled".into(), format!("Checked {done} of {total}, found {found}"))
    } else if answered == 0 && failed > 0 {
        (format!("Could not check @{name}"), format!("None of the {} that were asked answered", count(failed, "site")))
    } else if found > 0 {
        (format!("Found @{name} on {}", count(found, "site")), format!("Checked {total} in {}{unanswered}", took(findings.duration_ms)))
    } else {
        (format!("@{name} was not found"), format!("No profile on the {} that answered{unanswered}", count(answered, "site")))
    }
}

fn result_row(entry: &Value, status: Status, view: &mut View, more: &[String]) -> Value {
    let (key, url, handle) = (text(entry, "key"), text(entry, "url"), text(entry, "handle"));
    let mut actions = vec![];
    if url.is_empty() {
        actions.push(view.action("Copy Username", "copy", handle));
    } else {
        actions.push(view.action(&format!("Open @{handle} on {}", text(entry, "name")), "visit", json!({"profile": handle, "app": key})));
        actions.push(view.action("Copy Profile URL", "copy", url));
        if entry["mine"] != true {
            actions.push(view.action("Add to My Apps", "add-site", key));
        }
    }
    actions.extend_from_slice(more);
    let mut accessories = vec![];
    if entry["nsfw"] == true {
        accessories.push(tag("NSFW", "red"));
    }
    accessories.extend(match status {
        Status::Blocked => Some(note("The site refused the check")),
        Status::Error => Some(note("The site did not answer")),
        Status::Unchecked if !url.is_empty() => Some(note("Open it to see")),
        _ => None,
    });
    if entry["mine"] == true {
        accessories.push(note("✓ My Apps"));
    }
    let subtitle = match (url.is_empty(), status) {
        (false, _) => url,
        (true, Status::Found) => "The name is taken",
        (true, Status::Unchecked) => "A valid name",
        _ => "",
    };
    Row { id: key, title: text(entry, "name"), subtitle, icon: kit::site_icon(text(entry, "icon")), accessories, actions, ..Row::default() }.build()
}

fn draw_find(screen: &Value, view: &mut View) -> Page {
    let live = search::run(&screen["run"]);
    let searching = live.as_ref().is_some_and(|run| run.searching);
    let trouble = live.as_ref().map(|run| run.trouble.clone()).unwrap_or_default();
    let findings: Option<Findings> = live.map(|run| run.findings).or_else(|| serde_json::from_value(screen["saved"].clone()).ok());
    let query = text(screen, "query").trim();
    let mut children = vec![];

    let typed = links::clean(query);
    if !typed.is_empty() {
        let look = |everywhere: bool| json!({"profile": typed, "everywhere": everywhere});
        let ids = vec![
            view.action(&format!("Find @{typed}"), "find", look(false)),
            view.action(&format!("Search Everywhere for @{typed}"), "find", look(true)),
        ];
        let row = Row { id: "new", title: &format!("Find @{typed}"), subtitle: "On your apps and the usual sites", icon: json!("🔎"), actions: ids, ..Row::default() };
        children.push(ui::section("New Search", vec![row.build()]));
    }
    let Some(findings) = findings else {
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "Find a Profile", "Type a username, then press Enter to look for it on many sites.", &[]));
        }
        return Page::new("Find Profile", kit::list(children, kit::searching(text(screen, "query"), "Username to find…")));
    };

    let look = |everywhere: bool| json!({"profile": findings.profile, "everywhere": everywhere});
    let mut shared = vec![];
    if searching {
        shared.push(view.action("Cancel Search", "cancel", Value::Null));
    } else {
        shared.push(view.action("Search Again", "find", look(findings.everywhere)));
        kit::shortcut(view, "r");
    }
    shared.push(view.action(&format!("Search Everywhere for @{}", findings.profile), "find", look(true)));
    shared.push(view.action("Clear Search", "clear", Value::Null));
    let (title, subtitle) = summary(&findings, searching);
    let subtitle = if trouble.is_empty() { subtitle } else { format!("{subtitle}. The findings could not be saved") };
    if query.is_empty() {
        let row = Row { id: "status", title: &title, subtitle: &subtitle, icon: json!(if searching { "⏳" } else { "👤" }), actions: shared.clone(), ..Row::default() };
        children.push(ui::section("Search", vec![row.build()]));
    }

    let filter = query.to_lowercase();
    let fits = |entry: &&Value| filter.is_empty() || text(entry, "name").to_lowercase().contains(&filter) || text(entry, "host").contains(&filter);
    let entries: Vec<&Value> = array(&screen["entries"]).iter().filter(fits).collect();
    let mut room = kit::number(&screen["shown"]).map_or(PAGE, |shown| shown as usize);
    let mut left = false;
    let groups: [(&str, &[Status]); 5] = [
        ("Found", &[Status::Found]),
        ("Could Not Check", &[Status::Blocked, Status::Error]),
        ("Not Checked", &[Status::Unchecked]),
        ("Not Found", &[Status::NotFound]),
        ("Username Not Allowed", &[Status::Invalid]),
    ];
    for (title, wanted) in groups {
        let rows = entries.iter().filter_map(|entry| Some((*entry, *findings.outcomes.get(text(entry, "key"))?)));
        let rows: Vec<_> = rows.filter(|(_, status)| wanted.contains(status)).collect();
        if rows.is_empty() {
            continue;
        }
        let title = format!("{title} · {}", count(rows.len(), "site"));
        left |= rows.len() > room;
        let shown: Vec<Value> = rows.into_iter().take(room).map(|(entry, status)| result_row(entry, status, view, &shared)).collect();
        room -= shown.len();
        if !shown.is_empty() {
            children.push(ui::section(&title, shown));
        }
    }
    let mut props = kit::searching(text(screen, "query"), "Filter the results, or type a new name");
    props["pagination"] = json!({"hasMore": left, "pageSize": PAGE});
    Page::new(format!("Find Profile · @{}", findings.profile), kit::list(children, props))
}

// ---- History ----

fn draw_history(screen: &Value, view: &mut View) -> Page {
    let (query, filter) = (text(screen, "query"), text(screen, "filter"));
    let items = array(&screen["items"]);
    let mut options = vec![(ALL, "Show All"), (STARRED, "Favorites")];
    let mut known: Vec<(&str, &str)> = vec![];
    for item in items {
        if !known.iter().any(|(id, _)| *id == text(item, "app")) {
            known.push((text(item, "app"), text(item, "name")));
        }
    }
    known.sort_by_key(|(_, name)| name.to_lowercase());
    // The remembered app may have no entry any more.
    if !known.iter().chain(&options).any(|(id, _)| *id == filter) {
        known.push((filter, filter));
    }
    options.extend(known);

    let wanted = |item: &&Value| {
        let shown = filter == ALL || (filter == STARRED && item["star"] == true) || item["app"] == filter;
        let query = query.trim().to_lowercase();
        shown && ["profile", "name", "app"].iter().any(|key| text(item, key).to_lowercase().contains(&query))
    };
    let items: Vec<&Value> = items.iter().filter(wanted).collect();
    let unstar = kit::danger(view, "Clear Favorites", "clear-stars", Value::Null);
    let all = [view.action("Clear Search", "clear-query", Value::Null), view.action("Clear App Filter", "filter", ALL)];
    let mut rows = vec![];
    for item in &items {
        let (profile, app, name, url) = (text(item, "profile"), text(item, "app"), text(item, "name"), text(item, "url"));
        let looked = item["looked"] == true;
        let this = json!({"profile": profile, "app": app, "name": name});
        let mut actions = vec![];
        if looked {
            actions.push(view.action(&format!("Show Findings for @{profile}"), "push", find_screen(profile, false, false)));
        } else {
            actions.push(view.action(&format!("Open @{profile} on {name}"), "visit", this.clone()));
            actions.push(view.action(&format!("Edit @{profile}"), "push", json!({"kind": "edit", "profile": profile, "app": app, "name": name})));
        }
        actions.push(view.action(&format!("Open @{profile} on…"), "push", json!({"kind": "open", "profile": profile})));
        actions.push(view.action(&format!("Find @{profile} Everywhere"), "push", find_screen(profile, true, true)));
        if !url.is_empty() {
            actions.push(view.action("Copy Profile URL", "copy", url));
        }
        if item["site"] == true {
            actions.push(view.action(&format!("Add {name} to My Apps"), "add-site", app));
        }
        let star = item["star"] == true;
        actions.push(view.action(if star { "Remove from Favorites" } else { "Add to Favorites" }, "star", this.clone()));
        actions.push(kit::danger(view, "Delete History Item", "delete-visit", this));
        actions.push(unstar.clone());
        actions.push(view.action(&format!("Show Only @{profile}"), "only", profile));
        actions.push(view.action(&format!("Show Only {name}"), "filter", app));
        actions.extend(all.clone());
        let when = kit::number(&item["timestamp"]).map(|time| times::ago(time / 1000.0)).unwrap_or_default();
        let accessories = vec![note(if star { "⭐" } else { "" }), note(format!("{}×", item["count"])), note(when)];
        let icon = if looked { json!("🔎") } else { kit::site_icon(text(item, "icon")) };
        rows.push(Row { id: &apps::pair(profile, app), title: &format!("@{profile}"), subtitle: name, icon, accessories, actions, ..Row::default() }.build());
    }
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No History Found", "No opened profile matches. Clear the search or the filter to see all.", &all)]
    } else {
        vec![ui::section(&format!("Recent Profiles · {}", count(rows.len(), "item")), rows)]
    };
    let mut root = kit::list(children, kit::searching(query, "Search by profile or app"));
    root["props"]["searchBarAccessory"] = view.dropdown("Filter by App", filter, "filter", options.into_iter());
    Page::new("History", root)
}

fn draw_edit(screen: &Value, view: &mut View) -> Page {
    let title = format!("Edit Profile on {}", text(screen, "name"));
    let field = kit::field("TextField", "profile", "Profile", screen, screen["profile"].clone(), json!({"placeholder": "Profile name"}));
    let ids = vec![view.submit("Update Profile", "rename", Value::Null), view.action("Cancel", "back", Value::Null)];
    Page::new(title, kit::form(vec![field], ids))
}

// ---- Apps ----

fn app_screen(app: &Value) -> Value {
    json!({"kind": "app", "id": app["value"], "app": app})
}

fn draw_open(screen: &Value, view: &mut View) -> Page {
    let mut hints = json!({"placeholder": "Name, with or without @"});
    if screen["picked"].is_string() {
        hints["value"] = screen["picked"].clone();
    }
    let mut fields = vec![kit::field("TextField", "profile", "Profile", screen, screen["profile"].clone(), hints)];
    let names = array(&screen["names"]).iter().filter_map(Value::as_str);
    let mut recent = vec![json!(["", "Select a recent profile…"])];
    recent.extend(names.map(|name| json!([name, format!("@{name}")])));
    if recent.len() > 1 {
        let changed = view.callback("recent", Value::Null);
        fields.push(kit::field("Dropdown", "recentProfile", "Recent Profiles", screen, json!(""), json!({"options": recent, "actionId": changed})));
    }
    let mut ids = vec![];
    if array(&screen["apps"]).is_empty() {
        fields.push(kit::describe("No Apps Shown", "All apps are hidden. Show some of them in Manage Apps."));
    } else {
        fields.push(kit::field("Dropdown", "app", "App", screen, screen["app"].clone(), json!({"options": screen["apps"]})));
        ids.push(view.submit("Open Profile", "open-form", Value::Null));
    }
    if let Some(warning) = screen["warning"].as_str() {
        fields.push(kit::describe("Heads Up", &format!("{warning}. You can still open it.")));
    }
    ids.push(view.action("Manage Apps", "push", json!({"kind": "manage"})));
    ids.push(view.action("Open History", "push", json!({"kind": "history", "server": true})));
    ids.push(view.action("Add Custom App", "push", app_screen(&Value::Null)));
    Page::new("Open Profile", kit::form(fields, ids))
}

fn draw_manage(screen: &Value, view: &mut View) -> Page {
    let shared = [
        view.action("Add Custom App", "push", app_screen(&Value::Null)),
        view.action("Import from Catalog…", "push", json!({"kind": "catalog", "server": true, "query": "", "filter": ALL, "shown": PAGE})),
        view.action("Import Apps…", "push", json!({"kind": "import"})),
        view.action("Export Apps", "export", Value::Null),
    ];
    let (mut defaults, mut custom) = (vec![], vec![]);
    for row in array(&screen["rows"]) {
        let (app, visible) = (&row["app"], row["visible"] == true);
        let (id, name, template) = (text(app, "value"), text(app, "name"), text(app, "urlTemplate"));
        let this = json!({"id": id, "name": name, "visible": visible});
        let mut actions = vec![view.action(if visible { "Hide" } else { "Show" }, "toggle", this.clone())];
        if visible {
            actions.push(view.action(&format!("Open Profile on {name}…"), "push", json!({"kind": "open", "app": id})));
        }
        if row["default"] != true {
            actions.push(view.action("Edit", "push", app_screen(app)));
            actions.push(kit::danger(view, "Delete", "delete-app", this));
        }
        actions.extend(shared.clone());
        let nsfw = (app["nsfw"] == true).then(|| tag("NSFW", "red"));
        let shown = if visible { tag("Shown", "green") } else { tag("Hidden", "secondary") };
        let accessories = nsfw.into_iter().chain([shown]).collect();
        let icon = kit::site_icon(&links::icon_host(template));
        let row = Row { id, title: name, subtitle: template, icon, accessories, actions, ..Row::default() }.build();
        if apps::is_default(id) { defaults.push(row) } else { custom.push(row) }
    }
    if custom.is_empty() {
        let actions = shared.to_vec();
        custom.push(Row { id: "none", title: "No Custom Apps", subtitle: "Add sites of your own", icon: json!("➕"), actions, ..Row::default() }.build());
    }
    let sections = vec![ui::section("Default Apps", defaults), ui::section("Custom Apps", custom)];
    Page::new("Manage Apps", kit::list(sections, json!({"searchBarPlaceholder": "Search apps"})))
}

fn draw_app(screen: &Value, view: &mut View) -> Page {
    let app = &screen["app"];
    let edited = !text(screen, "id").is_empty();
    let mut platforms = vec![json!(["detect", "Detect Automatically"]), json!(["none", "None"])];
    platforms.extend(Platform::ALL.map(|platform| json!([platform.id(), platform.title()])));
    let platform = app["platform"].as_str().unwrap_or("detect");
    let fields = vec![
        kit::field("TextField", "name", "Name", screen, json!(text(app, "name")), json!({"placeholder": "My Network"})),
        kit::field("TextField", "url", "URL Template", screen, json!(text(app, "urlTemplate")), json!({"placeholder": "https://example.com/{profile}"})),
        kit::describe("", "Write {profile} in the place of the username."),
        kit::field("Dropdown", "platform", "Platform", screen, json!(platform), json!({"options": platforms})),
        kit::describe("", "With the software of the site, Find Profile can check it. When it is detected, the site is asked while the app is saved."),
        kit::field("TextField", "handleDomain", "Handle Domain", screen, json!(text(app, "handleDomain")), json!({"placeholder": "bsky.social"})),
        kit::describe("", "Only for the AT Protocol: the server that a name without a dot belongs to."),
        kit::field("Checkbox", "nsfw", "Content", screen, json!(app["nsfw"] == true), json!({"label": "NSFW"})),
    ];
    let title = if edited { "Update App" } else { "Add App" };
    let ids = vec![view.submit(title, "save-app", Value::Null)];
    Page::new(title, kit::form(fields, ids))
}

fn draw_import(screen: &Value, view: &mut View) -> Page {
    let mut props = json!({"id": "file", "title": "Export File", "allowMultipleSelection": false, "canChooseDirectories": false});
    if let Some(error) = screen["errors"]["file"].as_str() {
        props["error"] = json!(error);
    }
    let fields = vec![
        ui::node("Form.FilePicker", props, vec![]),
        kit::describe("", "The apps, their visibility and the history of the file are added to yours. Nothing is removed."),
    ];
    let ids = vec![view.submit("Import", "import", Value::Null)];
    Page::new("Import Apps", kit::form(fields, ids))
}

fn draw_exported(screen: &Value, view: &mut View) -> Page {
    let path = text(screen, "path");
    let ids = vec![view.action("Show in Folder", "reveal", Value::Null), view.action("Copy Path", "copy", path)];
    let markdown = format!("# Apps Exported\n\n{}", ui::escape_markdown(&settings_file::shown(Path::new(path))));
    Page::new("Export Apps", kit::detail(&markdown, vec![], ids))
}

/// The word and the colour for a grade.
fn label(grade: &Value) -> (&'static str, &'static str) {
    match grade.as_str() {
        Some("works") => ("Searchable", "green"),
        Some("unverified") => ("Unconfirmed", "orange"),
        _ => ("Open Only", "secondary"),
    }
}

fn draw_catalog(screen: &Value, view: &mut View) -> Page {
    let filter = text(screen, "filter");
    let running = update().as_ref().filter(|update| update.result.is_none()).map(|update| update.progress.clone());
    let updating = match running {
        Some(_) => view.action("Cancel Update", "stop-update", Value::Null),
        None => {
            let id = view.action("Update Catalog", "update", Value::Null);
            kit::shortcut(view, "r");
            id
        }
    };
    let mut children = vec![];
    let line = running.as_deref().map(|progress| ("Updating the catalog…", progress)).or_else(|| Some(("Update", screen["news"].as_str()?)));
    if let Some((title, subtitle)) = line {
        children.push(ui::section("Catalog", vec![Row { id: "update", title, subtitle, icon: json!("🔄"), actions: vec![updating.clone()], ..Row::default() }.build()]));
    }
    let mut rows = vec![];
    for site in array(&screen["rows"]) {
        let (id, template) = (text(site, "id"), text(site, "template"));
        let added = site["added"] == true;
        let mut actions = vec![];
        if !added {
            actions.push(view.action("Add to My Apps", "add-site", id));
        }
        actions.push(view.action("Open Site", "open", text(site, "homepage")));
        actions.push(updating.clone());
        let mut accessories = vec![];
        if site["nsfw"] == true {
            accessories.push(tag("NSFW", "red"));
        }
        accessories.push(tag(text(site, "platform"), "blue"));
        // The filter already says it for all rows.
        if site["grade"] != filter {
            let (word, color) = label(&site["grade"]);
            accessories.push(tag(word, color));
        }
        if added && filter != "added" {
            accessories.push(note("✓ My Apps"));
        }
        let icon = kit::site_icon(&links::icon_host(template));
        rows.push(Row { id, title: text(site, "name"), subtitle: template, icon, accessories, actions, ..Row::default() }.build());
    }
    let total = kit::number(&screen["total"]).map_or(0, |total| total as usize);
    let more = rows.len() < total;
    if rows.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Sites Found", "Try other words or another filter.", &[updating]));
    } else {
        children.push(ui::section(&format!("Sherlock Catalog · {} · {}", count(total, "site"), text(screen, "about")), rows));
    }
    let grades = [Grade::Works, Grade::Unverified, Grade::Unreliable].map(|grade| json!(grade));
    let grades = grades.iter().map(|grade| (grade.as_str().unwrap_or_default(), label(grade).0));
    let options = std::iter::once((ALL, "All Sites")).chain(grades).chain([("added", "In My Apps")]);
    let mut root = kit::list(children, kit::searching(text(screen, "query"), "Search sites"));
    root["props"]["searchBarAccessory"] = view.dropdown("Filter Sites", filter, "show", options);
    root["props"]["pagination"] = json!({"hasMore": more, "pageSize": PAGE});
    Page::new("Import from Catalog", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        for screen in array(&state["stack"]) {
            search::forget(&screen["run"]);
        }
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    if command == "quick-open" || command == "export-apps" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        if command == "export-apps" {
            let path = settings_file::export(ctx, preferences).await?;
            return Ok(sdk::no_view(&format!("Apps exported to {}", settings_file::shown(&path))));
        }
        let given = &payload["argumentValues"];
        return Ok(sdk::no_view(&open_profile(ctx, text(given, "profile"), text(given, "app")).await?.line));
    }
    let app = Profiles { command, preferences };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_summed_up() {
        let of = |statuses: &[Status], canceled: bool| {
            let outcomes = statuses.iter().enumerate().map(|(index, status)| (index.to_string(), *status)).collect();
            Findings { profile: "анна".into(), total: 5, duration_ms: 64_600, canceled, outcomes, ..Findings::default() }
        };
        use Status::{Blocked, Error, Found, NotFound};
        assert_eq!(summary(&of(&[Found, NotFound, Error], false), false), ("Found @анна on 1 site".into(), "Checked 5 sites in 1m 5s, 1 could not be checked".into()));
        assert_eq!(summary(&of(&[NotFound, NotFound], false), false), ("@анна was not found".into(), "No profile on the 2 sites that answered".into()));
        assert_eq!(summary(&of(&[Blocked, Error], false), false).0, "Could not check @анна");
        assert_eq!(summary(&of(&[Found], true), false).1, "Checked 1 of 5 sites, found 1");
        assert_eq!(summary(&of(&[Found], false), true).1, "1 of 5 sites, found 1");
        assert_eq!(took(20), "1s");
    }
}
