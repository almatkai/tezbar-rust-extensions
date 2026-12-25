//! Slack Templated Message: saved messages for channels and threads.
use crate::{kit::{self, entered, text, After, App, Fault, Page, Row, View}, slack::{self, Needs, Slack}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

static NEEDS: Needs = Needs { app: "Tezbar Templates", scopes: &["chat:write", "channels:read", "groups:read", "channels:history", "groups:history"] };
const STORE: &str = "templates";
const FILE: &str = "slack-templates.json";
const LARGEST_FILE: u64 = 5 * 1024 * 1024;
/// Slack cuts longer messages.
const LONGEST: usize = 40_000;
const VARIABLES: &str = "{date}: the date, like 2026-02-23\n{time}: the time, like 14:30\n{user}: your Slack user name";

struct Templates<'a> {
    command: &'a str,
    preferences: &'a Value,
}

// --- the saved templates ------------------------------------------------------------------------

/// A template with the fields the original writes, or `None` if something is missing.
fn template(raw: &Value) -> Option<Value> {
    let mut clean = json!({});
    for name in ["name", "message", "slackChannelId", "slackChannelName"] {
        clean[name] = json!(raw[name].as_str()?);
    }
    match &raw["threadTimestamp"] {
        Value::Null => {}
        Value::String(at) if at.trim().is_empty() => {}
        Value::String(at) => clean["threadTimestamp"] = json!(at),
        _ => return None,
    }
    (!text(&clean, "name").trim().is_empty()).then_some(clean)
}

fn of(store: &Value) -> Vec<Value> {
    kit::array(&store["templates"]).iter().filter_map(template).collect()
}

async fn saved(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    Ok(of(&sdk::read_store(ctx, STORE).await?))
}

fn named(all: &[Value], name: &str) -> Option<usize> {
    all.iter().position(|template| text(template, "name") == name)
}

/// Adds the templates of a file. Returns the new list, and how many were added, replaced and left out.
fn merge(mut all: Vec<Value>, new: Vec<Value>, replace: bool) -> (Vec<Value>, [usize; 3]) {
    let mut counts = [0; 3];
    let known = all.len();
    for template in new {
        match named(&all, text(&template, "name")) {
            // A name that the file has twice counts once, with its last content.
            Some(at) if replace || at >= known => {
                counts[1] += usize::from(at < known);
                all[at] = template;
            }
            Some(_) => counts[2] += 1,
            None => {
                counts[0] += 1;
                all.push(template);
            }
        }
    }
    (all, counts)
}

fn imported(raw: &[u8]) -> Result<Vec<Value>, Fault> {
    let wrong = |message: &str| Fault::titled("Import Failed", message);
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let content: Value = serde_json::from_slice(raw).map_err(|_| wrong("This file is not valid JSON."))?;
    let entries = content.as_array().ok_or_else(|| wrong("This file does not contain a list of templates."))?;
    let found: Option<Vec<Value>> = entries.iter().map(template).collect();
    found.ok_or_else(|| wrong("At least one entry is not a template with a name, a message and a channel."))
}

// --- messages -----------------------------------------------------------------------------------

/// Fills in `{date}`, `{time}` and `{user}`. Anything else in braces stays.
fn filled(message: &str, date: &str, time: &str, user: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let known = after.split_once('}').and_then(|(name, tail)| {
            let value = match name {
                "date" => date,
                "time" => time,
                "user" => user,
                _ => return None,
            };
            Some((value, tail))
        });
        match known {
            Some((value, tail)) => {
                out.push_str(value);
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `#general (Thread)`
fn place(template: &Value) -> String {
    let thread = if text(template, "threadTimestamp").is_empty() { "" } else { " (Thread)" };
    format!("#{}{thread}", text(template, "slackChannelName"))
}

fn downloads() -> Result<PathBuf, Fault> {
    #[cfg(feature = "fixture-network")]
    if let Some(folder) = std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS") {
        return Ok(folder.into());
    }
    dirs::download_dir().or_else(|| dirs::home_dir().map(|home| home.join("Downloads"))).ok_or_else(|| "Your Downloads folder was not found".into())
}

/// The path from the form: absolute, or in the home folder.
fn chosen(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches('"');
    let path = match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(raw),
    };
    path.is_absolute().then_some(path)
}

async fn export(path: PathBuf, all: Vec<Value>, replace: bool) -> Result<(), String> {
    let work = move || -> std::io::Result<()> {
        use std::io::Write;
        let folder = path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(serde_json::to_string_pretty(&all)?.as_bytes())?;
        file.as_file().sync_all()?;
        // A file that appeared since the question is not overwritten.
        if replace { file.persist(path)? } else { file.persist_noclobber(path)? };
        Ok(())
    };
    let done = tokio::task::spawn_blocking(work).await.map_err(|_| "The export was interrupted")?;
    done.map_err(|_| "The file could not be written to your Downloads folder".into())
}

impl Templates<'_> {
    fn slack(&self) -> Result<Slack, Fault> {
        Slack::new(self.preferences, &NEEDS, 3)
    }

    /// The template in the form, checked. `old` is its name before the change.
    async fn checked(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value, old: &str) -> Result<Value, Fault> {
        let name = ui::clean_line(entered(payload, "name"), 300);
        let message = entered(payload, "message").to_owned();
        let channel = entered(payload, "slackChannelId").to_owned();
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        } else if name != old && named(&saved(ctx).await?, &name).is_some() {
            errors.push(("name", "Another template has this name".to_owned()));
        }
        if message.is_empty() {
            errors.push(("message", "Enter a message".to_owned()));
        } else if message.chars().count() > LONGEST {
            errors.push(("message", format!("Slack takes at most {LONGEST} characters")));
        }
        let known = kit::array(&screen["channels"]).iter().find(|known| text(known, "id") == channel).cloned();
        if known.is_none() {
            errors.push(("slackChannelId", "Choose a channel".to_owned()));
        }
        let thread = entered(payload, "threadTimestamp");
        let at = slack::timestamp(thread);
        if !thread.is_empty() && at.is_none() {
            errors.push(("threadTimestamp", "A thread ID looks like p1234567891234567".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        if let Some(at) = at.as_deref().filter(|_| !thread.is_empty()) {
            let found = self.slack()?.ask("conversations.replies", &[("channel", &channel), ("ts", at), ("limit", "1")]).await;
            let exists = match found {
                Ok(answer) => !kit::array(&answer["messages"]).is_empty(),
                Err(fault) if fault.title == "Thread Not Found" => false,
                Err(fault) => return Err(fault),
            };
            if !exists {
                return Err(kit::invalid(screen, payload, &[("threadTimestamp", "This thread does not exist in the channel".into())]));
            }
        }
        let channel_name = known.map(|known| text(&known, "name").to_owned()).unwrap_or_default();
        let mut made = json!({"name": name, "message": message, "slackChannelId": channel, "slackChannelName": channel_name});
        if let Some(at) = at.filter(|_| !thread.is_empty()) {
            made["threadTimestamp"] = json!(at);
        }
        Ok(made)
    }

    /// Asks, then sends once. Slack cannot tell a repeated message from a new one, so an attempt
    /// without an answer is remembered, and the next question says so.
    async fn send(&self, ctx: &ExtensionContext, name: &str) -> Result<After, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let all = of(&store);
        let template = named(&all, name).and_then(|at| all.get(at)).ok_or("This template was deleted")?;
        let slack = self.slack()?;
        let message = text(template, "message");
        let user = if message.contains("{user}") {
            match slack.ask("auth.test", &[]).await {
                Ok(answer) => Some(ui::clean_line(text(&answer, "user"), 200)).filter(|user| !user.is_empty()).unwrap_or("unknown".into()),
                Err(fault) if fault.settings => return Err(fault),
                Err(_) => "unknown".into(),
            }
        } else {
            String::new()
        };
        let now = chrono::Local::now();
        let message = filled(message, &now.format(kit::DAY).to_string(), &now.format("%H:%M").to_string(), &user);
        let doubt = if store["unsure"][name].is_null() {
            ""
        } else {
            "Slack did not answer the last time. The message may already be there: look into the channel before you send it again.\n\n"
        };
        let question = format!("{doubt}{}\n\n{}", place(template), kit::short(&message, 600));
        if !kit::confirm(ctx, "Send This Message?", &question, if doubt.is_empty() { "Send" } else { "Send Again" }).await? {
            return Ok(After::Redraw);
        }
        self.mark(ctx, name, true).await?;
        let mut body = json!({"channel": template["slackChannelId"], "text": message});
        if !text(template, "threadTimestamp").is_empty() {
            body["thread_ts"] = template["threadTimestamp"].clone();
        }
        match slack.tell("chat.postMessage", body).await {
            Ok(_) => {
                self.mark(ctx, name, false).await?;
                Ok(After::Said("Message Sent".into(), place(template)))
            }
            Err(fault) if fault.unsure => Err(Fault { message: "Slack did not answer. The message may have been sent: look into the channel before you try again.".into(), title: "Not Sure If It Was Sent".into(), ..fault }),
            Err(fault) => {
                self.mark(ctx, name, false).await?;
                Err(fault)
            }
        }
    }

    async fn mark(&self, ctx: &ExtensionContext, name: &str, unsure: bool) -> Result<(), String> {
        let name = name.to_owned();
        kit::change(ctx, STORE, move |store| {
            let mut marks = store["unsure"].as_object().cloned().unwrap_or_default();
            if unsure {
                marks.insert(name, json!(true));
            } else {
                marks.remove(&name);
            }
            store["unsure"] = marks.into();
            Ok(())
        })
        .await
    }

    async fn import(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = entered(payload, "filePath");
        let path = match chosen(given) {
            _ if given.is_empty() => return Err(kit::invalid(screen, payload, &[("filePath", "Enter the path of a file".into())])),
            None => return Err(kit::invalid(screen, payload, &[("filePath", "Enter the full path of the file".into())])),
            Some(path) => path,
        };
        if !path.extension().is_some_and(|end| end.eq_ignore_ascii_case("json")) {
            return Err(kit::invalid(screen, payload, &[("filePath", "Choose a file that ends in .json".into())]));
        }
        kit::typed(screen, payload);
        let about = tokio::fs::metadata(&path).await.ok().filter(|about| about.is_file()).ok_or_else(|| Fault::titled("Import Failed", "There is no such file."))?;
        if about.len() > LARGEST_FILE {
            return Err(Fault::titled("Import Failed", "This file is too large to be a list of templates."));
        }
        let raw = tokio::fs::read(&path).await.map_err(|_| Fault::titled("Import Failed", "The file could not be read."))?;
        let (new, replace) = (imported(&raw)?, kit::ticked(payload, "overwrite"));
        let [added, replaced, left] = kit::change(ctx, STORE, move |store| {
            let (all, counts) = merge(of(store), new, replace);
            store["templates"] = all.into();
            Ok(counts)
        })
        .await?;
        let mut parts = vec![format!("{added} added")];
        parts.extend((replaced > 0).then(|| format!("{replaced} updated")));
        parts.extend((left > 0).then(|| format!("{left} left as they were, because the name exists")));
        Ok(After::Said("Import Finished".into(), parts.join(", ")))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let editing = screen["old"].is_object();
        let old = &screen["old"];
        let submit = view.submit(if editing { "Update" } else { "Create" }, "save", Value::Null);
        let again = kit::refresh(view);
        let mut fields = vec![
            kit::field("TextField", "name", "Template Name", screen, json!(text(old, "name")), json!({"placeholder": "Daily standup", "required": true})),
            kit::field("TextArea", "message", "Message", screen, json!(text(old, "message")), json!({"placeholder": "Good morning! It is {date}.", "required": true})),
            kit::field("Dropdown", "slackChannelId", "Channel", screen, json!(text(old, "slackChannelId")), json!({"options": slack::options(&screen["channels"]), "required": true})),
            kit::field("TextField", "threadTimestamp", "Thread ID (Optional)", screen, json!(text(old, "threadTimestamp")), json!({"placeholder": "p1234567891234567"})),
            kit::describe("Variables", VARIABLES),
        ];
        if screen["cut"] == true {
            fields.push(kit::describe("", &format!("Your workspace has more than {} channels. Only the first ones are in the menu.", slack::MOST_CHANNELS)));
        }
        Page::new(if editing { "Edit Template" } else { "Create Slack Template" }, kit::form(fields, vec![submit, again]))
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["templates"]);
        let query = text(screen, "query");
        let mut rows = vec![];
        for template in all.iter().filter(|t| kit::hit(query, &[text(t, "name"), text(t, "slackChannelName"), text(t, "message")])).take(kit::ROWS) {
            let name = text(template, "name");
            let actions = vec![
                view.action("Send", "send", name),
                view.action("Edit", "push", json!({"kind": "form", "old": template})),
                kit::danger(view, "Delete", "delete", json!(name)),
                kit::refresh(view),
            ];
            rows.push(Row { id: name, title: name, subtitle: &place(template), accessories: vec![kit::note(kit::short(text(template, "message"), 50))], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let (title, hint) = if all.is_empty() { ("No Templates", "Create one with the command “Create Slack Template”.") } else { ("No Match", "No template contains these words.") };
            rows.push(ui::empty("List.EmptyView", title, hint, &[]));
        }
        Page::new("Send Slack Message", kit::list(rows, json!({"searchBarPlaceholder": "Search templates"})))
    }
}

impl App for Templates<'_> {
    fn home(&self, _payload: &Value) -> Value {
        match self.command {
            "create-template" => json!({"kind": "form"}),
            "send-message" => json!({"kind": "list", "server": true}),
            "export-templates" => json!({"kind": "export"}),
            _ => json!({"kind": "import"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            _ if screen["searching"] == true => {}
            "form" => {
                let (channels, cut) = self.slack()?.channels().await?;
                if channels.is_empty() {
                    return Err(Fault::titled("No Channels", "Slack shows no channel to this account. Join one first."));
                }
                (screen["channels"], screen["cut"]) = (channels.into(), json!(cut));
            }
            "list" | "export" => screen["templates"] = saved(ctx).await?.into(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "form" => self.draw_form(screen, view),
            "list" => self.draw_list(screen, view),
            "export" => {
                let count = kit::array(&screen["templates"]).len();
                let row = if count == 0 {
                    ui::empty("List.EmptyView", "No Templates", "Create one first. Then you can export it here.", &[])
                } else {
                    let actions = vec![view.action("Export", "export", Value::Null)];
                    let target = downloads().map(|folder| folder.join(FILE).display().to_string()).unwrap_or_default();
                    Row { id: "export", title: &format!("Export {}", kit::count(count, "template")), subtitle: &format!("Save to: {target}"), actions, ..Row::default() }.build()
                };
                Page::new("Export Templates", kit::list(vec![row], json!({"searchBarPlaceholder": "Export templates"})))
            }
            _ => {
                let submit = view.submit("Import", "import", Value::Null);
                let path = downloads().map(|folder| folder.join(FILE).display().to_string()).unwrap_or_default();
                let fields = vec![
                    kit::describe("", "Choose a JSON file that was made with “Export Templates”."),
                    kit::field("TextField", "filePath", "File Path", screen, json!(path), json!({"placeholder": path, "required": true})),
                    kit::field("Checkbox", "overwrite", "Same Name", screen, json!(false), json!({"label": "Update duplicate items"})),
                ];
                Page::new("Import Templates", kit::form(fields, vec![submit]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "send" => self.send(ctx, data.as_str().unwrap_or_default()).await,
            "save" => {
                let old = text(&screen["old"], "name").to_owned();
                let made = self.checked(ctx, payload, screen, &old).await?;
                let editing = !old.is_empty();
                let name = text(&made, "name").to_owned();
                kit::change(ctx, STORE, move |store| {
                    let mut all = of(store);
                    // Looked up again here: another window may have changed the list meanwhile.
                    let taken = named(&all, text(&made, "name"));
                    match named(&all, &old).filter(|_| editing) {
                        _ if taken.is_some() && (!editing || text(&made, "name") != old) => return Err("Another template has this name".into()),
                        Some(at) => all[at] = made,
                        None if editing => return Err("This template was deleted meanwhile".into()),
                        None => all.push(made),
                    }
                    store["templates"] = all.into();
                    Ok(())
                })
                .await?;
                if editing {
                    return Ok(After::Done("Template Updated".into(), name));
                }
                screen["values"] = Value::Null;
                Ok(After::Said("Template Created".into(), name))
            }
            "delete" => {
                let name = data.as_str().unwrap_or_default().to_owned();
                if !kit::confirm(ctx, "Delete This Template?", &format!("“{name}” will be removed. Messages that were sent with it stay in Slack."), "Delete").await? {
                    return Ok(After::Redraw);
                }
                let gone = name.clone();
                kit::change(ctx, STORE, move |store| {
                    let all: Vec<Value> = of(store).into_iter().filter(|template| text(template, "name") != gone).collect();
                    store["templates"] = all.into();
                    Ok(())
                })
                .await?;
                self.mark(ctx, &name, false).await?;
                Ok(After::Changed("Template Deleted".into(), name))
            }
            "export" => {
                let path = downloads()?.join(FILE);
                let all = saved(ctx).await?;
                let exists = tokio::fs::try_exists(&path).await.unwrap_or(true);
                if exists && !kit::confirm(ctx, "Replace the File?", &format!("{} already exists.", path.display()), "Overwrite").await? {
                    return Ok(After::Redraw);
                }
                let count = all.len();
                export(path.clone(), all, exists).await?;
                Ok(After::Said("Export Finished".into(), format!("{} in {}", kit::count(count, "template"), path.display())))
            }
            "import" => self.import(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Templates { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str, message: &str) -> Value {
        json!({"name": name, "message": message, "slackChannelId": "C1", "slackChannelName": "general"})
    }

    #[test]
    fn variables_are_filled_in_once() {
        let fill = |message| filled(message, "2026-02-23", "14:30", "{date}");
        assert_eq!(fill("{date} {time}, {user}! {other} {} {да}"), "2026-02-23 14:30, {date}! {other} {} {да}");
        assert_eq!(fill("{{date}} { {time"), "{2026-02-23} { {time");
        assert_eq!(fill(""), "");
    }

    #[test]
    fn files_are_checked_and_merged() {
        let file = json!([sample("A", "new"), sample("B", "1"), sample("B", "2")]).to_string();
        let new = imported(file.as_bytes()).unwrap();
        let (all, counts) = merge(vec![sample("A", "old")], new.clone(), false);
        assert_eq!((all[0]["message"].as_str(), all[1]["message"].as_str(), all.len(), counts), (Some("old"), Some("2"), 2, [1, 0, 1]));
        let (all, counts) = merge(vec![sample("A", "old")], new, true);
        assert_eq!((all[0]["message"].as_str(), counts), (Some("new"), [1, 1, 0]));
        for bad in ["", "{}", "[1]", "[{\"name\":\"x\"}]", "[{\"name\":\" \",\"message\":\"\",\"slackChannelId\":\"\",\"slackChannelName\":\"\"}]"] {
            assert!(imported(bad.as_bytes()).is_err(), "{bad}");
        }
        let mut threaded = sample("T", "x");
        threaded["threadTimestamp"] = json!(5);
        assert!(template(&threaded).is_none());
        threaded["threadTimestamp"] = json!("1.2");
        assert_eq!(place(&template(&threaded).unwrap()), "#general (Thread)");
        assert!(chosen("templates.json").is_none());
    }
}
