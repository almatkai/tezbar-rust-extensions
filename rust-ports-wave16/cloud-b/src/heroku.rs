//! Heroku: apps with their builds, logs and config vars.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, words, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Body};

const KEYS: (&str, &str) = ("Get an API Key", "https://dashboard.heroku.com/account");
const PAGES: usize = 10;
/// The form field of a value. It may be a password, and the kit does not keep fields of such names.
const SECRET: &str = "secretValue";
const LOG_LINES: u32 = 200;
/// The app asks again at the `refreshMs` of the manifest.
const POLL: u64 = 10_000;

struct Heroku {
    preferences: Value,
}

/// The lines of a log, newest last, cut from the front if there are too many.
fn tail(log: &str, max: usize) -> &str {
    let log = log.trim_end();
    let mut start = log.len().saturating_sub(max);
    while !log.is_char_boundary(start) {
        start += 1;
    }
    let cut = &log[start..];
    match cut.split_once('\n') {
        Some((_, rest)) if start > 0 => rest,
        _ => cut,
    }
}

fn new_variable(form: &Value) -> Result<(String, String), Vec<(&'static str, String)>> {
    let (key, value) = (text(form, "key").trim(), text(form, SECRET));
    let mut errors = vec![];
    if key.is_empty() || key.contains(['=', '\0']) || key.contains(char::is_whitespace) {
        errors.push(("key", "Enter a name without spaces or =".to_owned()));
    }
    if value.is_empty() {
        errors.push((SECRET, "Enter a value".into()));
    }
    if errors.is_empty() { Ok((key.into(), value.into())) } else { Err(errors) }
}

impl Heroku {
    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "apiKey", "Heroku API key", Some(KEYS))?;
        Ok(Api::new("https://api.heroku.com")
            .with("Accept", "application/vnd.heroku+json; version=3")
            .signed("Authorization", "Bearer ", &key))
    }

    /// Heroku sends a list in parts, and names the next one in a header.
    async fn all(&self, path: &str) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut range) = (self.api()?, vec![], None::<String>);
        for _ in 0..PAGES {
            let request = || {
                let request = api.request(Method::GET, path);
                match &range {
                    Some(range) => request.header("Range", range.as_str()),
                    None => request,
                }
            };
            let reply = api.accepted(kit::read(request).await?)?;
            rows.extend(api.json(&reply)?.as_array().ok_or("Heroku answered without a list")?.iter().cloned());
            match reply.header("next-range") {
                Some(next) => range = Some(next.to_owned()),
                None => return Ok((rows, false)),
            }
        }
        Ok((rows, true))
    }

    /// Logs are at an address of their own, which carries its own permission. The key stays here.
    async fn log(&self, address: &str) -> Result<String, Fault> {
        let reply = kit::read(|| web::Request::get(address).header("Accept", "text/plain")).await?;
        Ok(reply.success().map_err(|error| Fault::titled("The Log Cannot Be Read", error))?.text())
    }

    fn config(app: &str) -> Result<String, Fault> {
        Ok(format!("/apps/{}/config-vars", kit::part(app)?))
    }

    fn draw_apps(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let create = view.action("Create App", "open", "https://dashboard.heroku.com/new-app");
        let search = |app: &Value| [text(app, "name"), text(&app["region"], "name"), text(&app["team"], "name")].join(" ");
        let window = kit::window(screen, array(&screen["rows"]), search);
        let mut rows = vec![];
        for app in &window.rows {
            let (id, name, web) = (text(app, "id"), text(app, "name"), text(app, "web_url"));
            let dashboard = format!("https://dashboard.heroku.com/apps/{}", enc(name));
            let mut actions = vec![view.action("Open Dashboard", "open", dashboard)];
            if !web.is_empty() {
                actions.push(view.action("Open App", "open", web));
            }
            let below = |screen: &str| json!({"name": screen, "app": id, "title": name});
            actions.extend([
                view.action("Show Builds", "push", below("builds")),
                view.action("Show Logs", "push", below("logs")),
                view.action("Show Config Vars", "push", below("config")),
                copy(view, "Copy App Name", name, "Name copied"),
                create.clone(),
                again.clone(),
            ]);
            let updated = stamp(text(app, "updated_at"));
            let accessories = vec![
                note(show(&app["region"]["name"])),
                if app["maintenance"] == true { tag("Maintenance", "yellow") } else { Value::Null },
                note(if updated.is_empty() { updated } else { format!("Updated {updated}") }),
            ];
            let team = show(&app["team"]["name"]);
            rows.push(Row { id, title: name, subtitle: &team, icon: icon("box", "purple"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Apps", "Apps of your Heroku account appear here.", &[create, again]));
        }
        Page::new("Apps", window.list("Search apps", rows, json!({})))
    }

    fn draw_builds(screen: &Value, view: &mut View) -> Page {
        let (again, app, title) = (refresh(view), text(screen, "app"), text(screen, "title"));
        let window = kit::window(screen, array(&screen["rows"]), |b| {
            format!("{} {} {}", text(b, "status"), text(&b["user"], "email"), text(&b["source_blob"], "version"))
        });
        let mut days: Vec<(String, Vec<Value>)> = vec![];
        for build in &window.rows {
            let (id, status, created) = (text(build, "id"), text(build, "status"), stamp(text(build, "created_at")));
            let color = match status {
                "succeeded" => "green",
                "failed" => "red",
                _ => "yellow",
            };
            let version: String = text(&build["source_blob"], "version").chars().take(12).collect();
            let by = show(&build["user"]["email"]);
            let actions = vec![
                view.action("Show Build Log", "push", json!({"name": "build", "app": app, "build": id, "title": title})),
                view.action("Open in Heroku", "open", format!("https://dashboard.heroku.com/apps/{}/activity/builds/{}", enc(title), enc(id))),
                copy(view, "Copy Build ID", id, "ID copied"),
                again.clone(),
            ];
            let heading = if by.is_empty() { "Build".to_owned() } else { by };
            let accessories = vec![note(created.clone()), tag(words(status), color)];
            let row = Row { id, title: &heading, subtitle: &version, icon: icon("hammer", color), accessories, actions, ..Row::default() }.build();
            // "Jan 5, 2026 10:00" without the time.
            let day = created.rsplit_once(' ').map_or("Unknown Date", |(day, _)| day).to_owned();
            match days.last_mut().filter(|(last, _)| *last == day) {
                Some((_, rows)) => rows.push(row),
                None => days.push((day, vec![row])),
            }
        }
        let mut children: Vec<Value> = days.into_iter().map(|(day, rows)| kit::section(&day, rows.len(), rows)).collect();
        if children.is_empty() {
            children.push(window.nothing("No Builds", "This app was never built.", &[again]));
        }
        Page::new(format!("Builds of {title}"), window.list("Search builds", children, json!({})))
    }

    /// A log. It is asked for again while it can still grow.
    fn draw_log(screen: &Value, view: &mut View) -> Page {
        let (log, title) = (text(screen, "log"), text(screen, "title"));
        let mut actions = vec![refresh(view)];
        if !log.is_empty() {
            actions.insert(0, copy(view, "Copy Log", log, "Log copied"));
        }
        let page = text(screen, "name");
        let (heading, empty) = if page == "logs" { ("Logs", "The app has written nothing lately.") } else { ("Build Log", "The build has written nothing.") };
        let running = screen["running"] == true;
        let body = if running {
            "The build is still running. Its log appears here when it is done.".to_owned()
        } else if log.is_empty() {
            empty.to_owned()
        } else {
            kit::code(log, 200_000)
        };
        let rows = [("App", title.to_owned()), ("Status", words(text(screen, "status")))];
        let mut shown = Page::new(format!("{heading} of {title}"), kit::detail(&body, &rows, actions));
        shown.poll = (page == "logs" || running).then_some(POLL);
        shown
    }

    fn draw_config(screen: &Value, view: &mut View) -> Page {
        let (again, title) = (refresh(view), text(screen, "title"));
        let form = |key: &str| json!({"name": "config-form", "app": screen["app"], "title": title, "key": key});
        let add = view.action("New Config Var", "push", form(""));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |v| text(v, "key").to_owned());
        let mut rows = vec![];
        for variable in &window.rows {
            let (key, value) = (text(variable, "key"), text(variable, "value"));
            let actions = vec![
                copy(view, "Copy Value", value, "Value copied"),
                copy(view, "Copy Name", key, "Name copied"),
                copy(view, "Copy as NAME=value", &format!("{key}={value}"), "Config var copied"),
                view.action("Change Value", "push", form(key)),
                add.clone(),
                again.clone(),
                danger(view, "Delete Config Var", "delete-variable", key.into()),
            ];
            rows.push(Row { id: key, title: key, icon: icon("key", "purple"), accessories: vec![note("Value hidden")], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Config Vars", "This app has no config vars.", &[add, again]));
        }
        Page::new(format!("Config Vars of {title}"), window.list("Search names", rows, json!({})))
    }

    fn draw_config_form(screen: &Value, view: &mut View) -> Page {
        let key = text(screen, "key");
        let name = if key.is_empty() {
            kit::field("TextField", "key", "Name", screen, json!(""), json!({"placeholder": "LOG_LEVEL", "required": true}))
        } else {
            kit::describe("Name", key)
        };
        let value = kit::field("TextArea", SECRET, "New Value", screen, json!(""), json!({"required": true}));
        let about = kit::describe("", "Heroku restarts the app when a config var changes.");
        let title = if key.is_empty() { "New Config Var" } else { "Change Value" };
        let actions = vec![view.submit("Save", "save-variable", Value::Null)];
        Page::new(title, kit::form(vec![kit::describe("App", text(screen, "title")), name, value, about], actions))
    }
}

impl App for Heroku {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "apps"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let app = text(screen, "app").to_owned();
        match text(screen, "name") {
            "apps" => {
                let (mut rows, cut) = self.all("/apps").await?;
                rows.sort_by(|a, b| text(b, "updated_at").cmp(text(a, "updated_at")));
                (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
            }
            "builds" => {
                let (mut rows, cut) = self.all(&format!("/apps/{}/builds", kit::part(&app)?)).await?;
                rows.sort_by(|a, b| text(b, "created_at").cmp(text(a, "created_at")));
                (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
            }
            "build" => {
                let build = self.api()?.get(&format!("/apps/{}/builds/{}", kit::part(&app)?, kit::part(text(screen, "build"))?)).await?;
                screen["status"] = json!(text(&build, "status"));
                // The log of a running build stays open until the end, so wait for that.
                screen["running"] = json!(text(&build, "status") == "pending");
                if screen["running"] == false {
                    screen["log"] = json!(tail(&self.log(text(&build, "output_stream_url")).await?, 190_000));
                }
            }
            "logs" => {
                let (api, path) = (self.api()?, format!("/apps/{}/log-sessions", kit::part(&app)?));
                let ask = || api.request(Method::POST, &path).body(Body::Json(json!({"lines": LOG_LINES, "tail": false})));
                let session = api.json(&api.accepted(kit::read(ask).await?)?)?;
                screen["log"] = json!(tail(&self.log(text(&session, "logplex_url")).await?, 190_000));
            }
            "config" => {
                let vars = self.api()?.get(&Self::config(&app)?).await?;
                let vars = vars.as_object().ok_or("Heroku answered without config vars")?;
                let mut rows: Vec<Value> = vars.iter().map(|(key, value)| json!({"key": key, "value": value})).collect();
                rows.sort_by(|a, b| text(a, "key").cmp(text(b, "key")));
                screen["rows"] = json!(rows);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "builds" => Self::draw_builds(screen, view),
            "build" | "logs" => Self::draw_log(screen, view),
            "config" => Self::draw_config(screen, view),
            "config-form" => Self::draw_config_form(screen, view),
            _ => Self::draw_apps(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (api, title, path) = (self.api()?, text(screen, "title").to_owned(), Self::config(text(screen, "app"))?);
        match verb {
            "save-variable" => {
                let mut form = payload["formValues"].clone();
                let old = text(screen, "key").to_owned();
                if !old.is_empty() {
                    form["key"] = json!(old);
                }
                let (key, value) = new_variable(&form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                if old.is_empty() {
                    if !api.get(&path).await?[&key].is_null() {
                        return Err(kit::invalid(screen, payload, &[("key", "The app already has this config var".into())]));
                    }
                } else if !kit::confirm(ctx, &format!("Change {key} of {title}?"), "The old value is lost, and Heroku restarts the app.", "Change").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::PATCH, &path, Body::Json(json!({&key: value}))).await?;
                Ok(After::Done("Config Var Saved".into(), key))
            }
            "delete-variable" => {
                let key = data.as_str().unwrap_or_default();
                if !kit::confirm(ctx, &format!("Delete {key} from {title}?"), "Its value is lost, and Heroku restarts the app.", "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::PATCH, &path, Body::Json(json!({key: null}))).await?;
                Ok(After::Changed("Config Var Deleted".into(), ui::clean_line(key, 200)))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Heroku { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_log_keeps_its_last_whole_lines() {
        assert_eq!(tail("one\ntwo\n", 100), "one\ntwo");
        assert_eq!(tail("one\nдва\nтри", 11), "три");
        assert_eq!(tail(&"я".repeat(50), 11), "я".repeat(5));
        assert_eq!(tail("", 5), "");
    }

    #[test]
    fn names_of_config_vars_are_checked() {
        assert_eq!(new_variable(&json!({"key": " LOG_LEVEL ", "secretValue": " a=b "})), Ok(("LOG_LEVEL".into(), " a=b ".into())));
        for (form, field) in [(json!({"key": "", "secretValue": "x"}), "key"), (json!({"key": "A B", "secretValue": "x"}), "key"), (json!({"key": "A=", "secretValue": "x"}), "key"), (json!({"key": "A"}), SECRET)] {
            assert_eq!(new_variable(&form).unwrap_err()[0].0, field);
        }
    }
}
