//! Status Nerd: one status for Slack, GitLab and GitHub.
mod calendar;
mod ideas;
mod services;

use crate::kit::{self, array, icon, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use services::{Accounts, Status};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LONGEST: usize = 100;
const LONGEST_GITHUB: usize = 80;

struct Nerd {
    accounts: Accounts,
    duration: String,
    calendar: String,
    command: String,
}

fn label(service: &str) -> &str {
    services::NAMES.iter().find(|(id, _)| *id == service).map_or(service, |(_, name)| name)
}

fn joined(list: &[&str]) -> String {
    list.iter().map(|s| label(s)).collect::<Vec<_>>().join(", ")
}

fn same(a: &Value, b: &Value) -> bool {
    a["emoji"] == b["emoji"] && a["text"] == b["text"]
}

fn to_front(list: &Value, entry: Value, max: usize) -> Value {
    let rest = array(list).iter().filter(|e| !same(e, &entry)).cloned();
    let mut out: Vec<Value> = std::iter::once(entry.clone()).chain(rest).collect();
    out.truncate(max);
    json!(out)
}

fn random(list: &[Value], not: &Value) -> Value {
    let others: Vec<&Value> = list.iter().filter(|s| !same(s, not)).collect();
    let pick = getrandom::u32().unwrap_or(0) as usize;
    others.get(pick % others.len().max(1)).map(|s| (*s).clone()).unwrap_or_else(|| ideas::made("speech_balloon", "Lost for words"))
}

fn built_in() -> Vec<Value> {
    ideas::DEFAULTS.iter().map(|(emoji, text)| ideas::made(emoji, text)).collect()
}

fn starts_in(start: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (start - now).num_minutes();
    match minutes {
        i64::MIN..=-1 => "Now".into(),
        0 if start <= now => "Now".into(),
        0 => "In a moment".into(),
        1..=59 => format!("In {minutes} min"),
        _ => format!("In {} h", (minutes + 30) / 60),
    }
}

async fn ask(ctx: &ExtensionContext, prompt: String) -> Result<Vec<Value>, String> {
    let answer = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await?;
    let found = ideas::parse(answer.as_str().unwrap_or_default());
    if found.is_empty() { Err("The AI gave no usable answer. Try once more.".into()) } else { Ok(found) }
}

impl Nerd {
    fn new(preferences: &Value, command: &str) -> Self {
        let duration = text(preferences, "defaultDuration");
        Self {
            accounts: Accounts::new(preferences),
            duration: if duration.is_empty() { "until_1730".into() } else { duration.into() },
            calendar: text(preferences, "calendarIcsUrl").trim().into(),
            command: command.into(),
        }
    }

    fn ready(&self) -> Result<(), Fault> {
        if self.accounts.configured().is_empty() {
            return Err(Fault::setup("Connect a Service", "Enter a token for Slack, GitLab or GitHub in the extension settings.", None));
        }
        Ok(())
    }

    /// Asks, then tells every service on its own. The answer names what worked and what did not.
    async fn publish(&self, ctx: &ExtensionContext, services: &[&str], status: Option<Status>) -> Result<Option<(String, String)>, String> {
        let names = joined(services);
        let (title, message, button) = match &status {
            Some(s) => {
                let until = s.until.map_or("It stays until you change it.".to_owned(), |t| format!("It ends on {}.", stamp(&t.to_rfc3339())));
                (format!("Set your status on {names}?"), format!("{} {}\n\n{until}", ideas::symbol(&s.emoji), s.text), "Set Status")
            }
            None => (format!("Clear your status on {names}?"), "The status that others see now is removed.".into(), "Clear Status"),
        };
        if !kit::confirm(ctx, &title, &message, button).await? {
            return Ok(None);
        }
        let jobs: Vec<String> = services.iter().map(|s| (*s).to_owned()).collect();
        let results = kit::fan_out(jobs, 3, |service| {
            let (accounts, status) = (self.accounts.clone(), status.clone());
            async move {
                let result = accounts.apply(&service, status.as_ref()).await;
                (service, result)
            }
        })
        .await;
        let good: Vec<&str> = results.iter().filter(|(_, r)| r.is_ok()).map(|(s, _)| s.as_str()).collect();
        let bad: Vec<String> = results.iter().filter_map(|(s, r)| Some(format!("{}: {}", label(s), r.as_ref().err()?))).collect();
        if good.is_empty() {
            return Err(bad.join("; "));
        }
        if let Some(status) = status {
            let entry = json!({"emoji": status.emoji, "text": status.text});
            // The status is set; the list of recent ones is an extra.
            let _ = sdk::update_store(ctx, "statuses", move |store| {
                store["recent"] = to_front(&store["recent"], entry, 8);
                Ok(())
            })
            .await;
        }
        let failed = if bad.is_empty() { String::new() } else { format!("Not everywhere. {}", bad.join("; ")) };
        Ok(Some((joined(&good), failed)))
    }

    fn status(&self, entry: &Value, duration: &str) -> Status {
        let duration = if duration.is_empty() || duration == "default" { &self.duration } else { duration };
        Status { emoji: text(entry, "emoji").into(), text: text(entry, "text").into(), until: services::end(duration, &Local::now()) }
    }

    async fn quick(&self, ctx: &ExtensionContext) -> CoreResult {
        self.ready().map_err(|f| f.message)?;
        let clear = self.command == "clear-status";
        let services = if clear { self.accounts.configured() } else { self.accounts.usual() };
        if services.is_empty() {
            return Err("No default service has a token. Check the default services in the extension settings.".into());
        }
        let status = (!clear).then(|| self.status(&random(&built_in(), &Value::Null), ""));
        let shown = status.as_ref().map(|s| format!("{} {}", ideas::symbol(&s.emoji), s.text));
        let Some((done, failed)) = self.publish(ctx, &services, status).await? else {
            return Ok(sdk::no_view("Nothing was changed"));
        };
        let said = shown.map_or_else(|| format!("Status cleared on {done}"), |s| format!("{s} ({done})"));
        Ok(sdk::no_view(format!("{said}. {failed}").trim_end_matches([' ', '.'])))
    }

    async fn load_meeting(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.calendar.is_empty() {
            return Err(Fault::setup("Connect Your Calendar", "Enter the secret iCal address of your calendar in the extension settings. In Google Calendar it is on the settings page of the calendar and ends in basic.ics.", None));
        }
        self.ready()?;
        let address = self.calendar.strip_prefix("webcal://").map_or_else(|| self.calendar.clone(), |rest| format!("https://{rest}"));
        let reply = kit::read(|| web::Request::get(&address).follow().limit(20 * 1024 * 1024).timeout(30)).await?;
        if matches!(reply.status, 401 | 403 | 404) {
            return Err(Fault::setup("Calendar Not Found", format!("The calendar did not open (HTTP {}). Use its secret iCal address, not the public one.", reply.status), None));
        }
        let feed = reply.success()?.text();
        if !feed.contains("BEGIN:VCALENDAR") {
            return Err(Fault::setup("This Is Not a Calendar", "The address does not lead to an iCal file. Check it in the extension settings.", None));
        }
        let now = Utc::now();
        let found = tokio::task::spawn_blocking(move || calendar::pick(&feed, now)).await.map_err(|_| "The calendar could not be read")?;
        let Some(meeting) = found else {
            screen["meeting"] = Value::Null;
            return Ok(());
        };
        screen["meeting"] = json!({"title": meeting.title, "agenda": meeting.agenda, "when": starts_in(meeting.start, now), "until": meeting.end.to_rfc3339()});
        if array(&screen["ideas"]).is_empty() {
            self.think(ctx, screen).await;
        }
        Ok(())
    }

    /// New ideas for the meeting; ready-made ones if there is no AI.
    async fn think(&self, ctx: &ExtensionContext, screen: &mut Value) {
        let tone = sdk::read_store(ctx, "settings").await.unwrap_or_default();
        let meeting = &screen["meeting"];
        let prompt = ideas::prompt(&ideas::from_meeting(text(meeting, "title"), text(meeting, "agenda")), text(&tone, "tone"));
        let (found, note) = match ask(ctx, prompt).await {
            Ok(found) => (found, String::new()),
            Err(error) => (ideas::MEETING.iter().map(|(e, t)| ideas::made(e, t)).collect(), format!("These are ready-made, because the AI did not help: {error}")),
        };
        screen["note"] = json!(note);
        Self::offer(screen, found);
    }

    /// Puts the first idea into the form and keeps the rest for Shuffle.
    fn offer(screen: &mut Value, found: Vec<Value>) {
        screen["at"] = json!(0);
        Self::fill(screen, &found.first().cloned().unwrap_or_default());
        screen["ideas"] = json!(found);
    }

    fn fill(screen: &mut Value, status: &Value) {
        screen["emoji"] = status["emoji"].clone();
        screen["text"] = status["text"].clone();
    }

    /// Keeps the form over a redraw.
    fn keep(screen: &mut Value, payload: &Value) {
        kit::typed(screen, payload);
        for key in ["emoji", "text"] {
            if payload["formValues"][key].is_string() {
                screen[key] = payload["formValues"][key].clone();
            }
        }
    }

    /// The status in the form, checked.
    fn entered(payload: &Value, screen: &mut Value, services: &[&str]) -> Result<Value, Fault> {
        let form = &payload["formValues"];
        let words = ui::clean_line(text(form, "text"), 2000);
        let mut errors = vec![];
        let length = words.chars().count();
        if words.is_empty() {
            errors.push(("text", "Write a status, or shuffle one".to_owned()));
        } else if length > LONGEST {
            errors.push(("text", format!("At most {LONGEST} characters, this has {length}")));
        } else if length > LONGEST_GITHUB && services.contains(&"github") {
            errors.push(("text", format!("GitHub takes at most {LONGEST_GITHUB} characters, this has {length}")));
        }
        let emoji = ideas::shortcode(text(form, "emoji"));
        if emoji.is_none() {
            errors.push(("emoji", "Enter a name such as :coffee:".into()));
        }
        if errors.is_empty() { Ok(json!({"emoji": emoji, "text": words})) } else { Err(kit::invalid(screen, payload, &errors)) }
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let meeting = &screen["meeting"];
        let about_meeting = screen["name"] == "meeting";
        if about_meeting && meeting.is_null() {
            let actions = [kit::refresh(view)];
            let empty = ui::empty("List.EmptyView", "No Meeting Ahead", "Nothing is in your calendar for the next 24 hours.", &actions);
            return Page::new("Meeting Status", kit::list(vec![empty], json!({})));
        }
        let ready = self.accounts.configured();
        let options: Vec<Value> = ready.iter().map(|s| json!([s, label(s)])).collect();
        let mut lengths = vec![];
        if about_meeting {
            lengths.push(json!(["meeting", "Until the Meeting Ends"]));
        }
        let usual = services::DURATIONS.iter().find(|(id, _)| *id == self.duration).map_or("", |(_, title)| title);
        lengths.push(json!(["default", format!("From Settings: {usual}")]));
        lengths.extend(services::DURATIONS.iter().map(|(id, title)| json!([id, title])));
        let mut fields = vec![];
        if about_meeting {
            fields.push(kit::describe("Meeting", &format!("{}: {}", text(meeting, "when"), text(meeting, "title"))));
        }
        fields.push(kit::field("TagPicker", "services", "Services", screen, json!(self.accounts.usual()), json!({"options": options})));
        let length = if about_meeting { "meeting" } else { "default" };
        fields.push(kit::field("Dropdown", "duration", "Duration", screen, json!(length), json!({"options": lengths, "info": "GitLab takes the closest length it knows."})));
        if !about_meeting {
            fields.push(kit::field("TextArea", "notes", "Notes for the AI", screen, json!(""), json!({"placeholder": "A few words about your day"})));
        }
        let count = array(&screen["ideas"]).len();
        let place = screen["at"].as_u64().unwrap_or(0) + 1;
        let idea = if count > 0 { format!("Idea {place} of {count}. Shuffle shows the next one. {}", text(screen, "note")) } else { String::new() };
        if !idea.is_empty() {
            fields.push(kit::describe("Ideas", idea.trim()));
        }
        // `value` replaces what is in the field when an idea is chosen.
        let emoji = json!({"value": text(screen, "emoji"), "placeholder": ":coffee:"});
        fields.push(kit::field("TextField", "emoji", "Emoji", screen, json!(""), emoji));
        fields.push(kit::field("TextField", "text", "Status", screen, json!(""), json!({"value": text(screen, "text"), "placeholder": "What are you up to?"})));
        let set = view.submit("Set Status", "set-status", Value::Null);
        let shuffle = view.submit("Shuffle", "shuffle", Value::Null);
        kit::key(view, "r");
        let think = view.submit(if count > 0 { "Generate Again" } else { "Generate With AI" }, "generate", Value::Null);
        kit::key(view, "g");
        // Without a status, Enter makes one.
        let mut actions = if text(screen, "text").is_empty() { vec![think, shuffle, set] } else { vec![set, shuffle, think] };
        actions.push(view.submit("Save for Later", "keep-status", Value::Null));
        kit::key(view, "s");
        actions.push(view.submit("Change Tone", "change-tone", Value::Null));
        kit::key(view, "t");
        Page::new(if about_meeting { "Meeting Status" } else { "Set Status" }, kit::form(fields, actions))
    }

    fn draw_tone(screen: &Value, view: &mut View) -> Page {
        let first = screen["first"] == true;
        let mut actions = vec![view.submit(if first { "Save and Start" } else { "Save Tone" }, "tone", Value::Null)];
        if first {
            actions.push(view.action("Skip", "tone-skip", Value::Null));
        }
        let mut fields = vec![];
        if first {
            fields.push(kit::describe("Welcome", "How should statuses written by the AI sound? You can change this at any time with Change Tone."));
        }
        let extra = json!({"placeholder": "For example: dry, a bit dramatic, no office talk", "info": "Leave it empty for the usual tone."});
        fields.push(kit::field("TextArea", "tone", "Tone", screen, json!(text(screen, "tone")), extra));
        Page::new("Tone", kit::form(fields, actions))
    }

    fn draw_pick(&self, screen: &Value, view: &mut View) -> Page {
        let new = view.action("Create New Status", "push", json!({"name": "new"}));
        kit::key(view, "n");
        let saved = array(&screen["saved"]);
        let built_in = built_in();
        let mut children = vec![];
        for (group, list) in [("Recent", array(&screen["recent"])), ("Saved", saved), ("Built In", &built_in[..])] {
            let rows: Vec<Value> = list
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let mut actions = vec![
                        view.action("Set Status", "pick", s.clone()),
                        view.action("Edit First", "push", json!({"name": "set", "emoji": s["emoji"], "text": s["text"]})),
                    ];
                    if saved.iter().any(|x| same(x, s)) {
                        actions.push(view.action("Remove From Saved", "unsave", s.clone()));
                    } else {
                        actions.push(view.action("Save for Later", "save", s.clone()));
                    }
                    actions.push(new.clone());
                    let id = format!("{group}{i}");
                    let title = format!("{} {}", ideas::symbol(text(s, "emoji")), text(s, "text"));
                    let accessories = vec![tag(if group == "Recent" && saved.iter().any(|x| same(x, s)) { "Saved" } else { "" }, "yellow")];
                    Row { id: &id, title: &title, icon: icon(if group == "Saved" { "star" } else { "speech-bubble" }, "blue"), accessories, actions, ..Row::default() }.build()
                })
                .collect();
            if !rows.is_empty() {
                children.push(ui::section(group, rows));
            }
        }
        Page::new("Select Status", kit::list(children, json!({"searchBarPlaceholder": "Find a status"})))
    }

    fn draw_new(screen: &Value, view: &mut View) -> Page {
        let save = view.submit("Save Status", "create", Value::Null);
        let options: Vec<Value> = ideas::EMOJI.iter().map(|(name, c)| json!([format!(":{name}:"), format!("{c} {}", name.replace('_', " "))])).collect();
        let fields = vec![
            kit::field("Dropdown", "emoji", "Emoji", screen, json!(ideas::PLAIN), json!({"options": options})),
            kit::field("TextField", "text", "Status", screen, json!(""), json!({"required": true})),
        ];
        Page::new("New Status", kit::form(fields, vec![save]))
    }

    async fn set_from_form(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let ready = self.accounts.configured();
        let chosen: Vec<&str> = array(&form["services"]).iter().filter_map(Value::as_str).filter(|s| ready.contains(s)).collect();
        if chosen.is_empty() {
            return Err(kit::invalid(screen, payload, &[("services", "Choose at least one service".into())]));
        }
        let entry = Self::entered(payload, screen, &chosen)?;
        let mut status = self.status(&entry, text(form, "duration"));
        if text(form, "duration") == "meeting" {
            // A meeting that is over by now must not leave a status that never ends.
            status.until = kit::when(text(&screen["meeting"], "until")).filter(|t| *t > Utc::now()).or_else(|| services::end("1h", &Local::now()));
        }
        self.done(self.publish(ctx, &chosen, Some(status)).await?)
    }

    fn done(&self, result: Option<(String, String)>) -> Result<After, Fault> {
        Ok(match result {
            None => After::Stay,
            Some((good, bad)) if bad.is_empty() => After::Said("Status Set".into(), good),
            Some((good, bad)) => return Err(Fault::titled(&format!("Set on {good}"), bad)),
        })
    }
}

impl App for Nerd {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": match self.command.as_str() { "select-status" => "pick", "meeting-status" => "meeting", _ => "set" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "meeting" => self.load_meeting(ctx, screen).await,
            "pick" => {
                self.ready()?;
                let store = sdk::read_store(ctx, "statuses").await?;
                screen["saved"] = store["saved"].clone();
                screen["recent"] = store["recent"].clone();
                Ok(())
            }
            "set" => {
                self.ready()?;
                let settings = sdk::read_store(ctx, "settings").await?;
                screen["first"] = json!(settings["onboarded"] != true && screen["text"].is_null());
                Ok(())
            }
            "tone" => {
                screen["tone"] = sdk::read_store(ctx, "settings").await?["tone"].take();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "pick" => self.draw_pick(screen, view),
            "new" => Self::draw_new(screen, view),
            "tone" => Self::draw_tone(screen, view),
            "set" if screen["first"] == true => Self::draw_tone(screen, view),
            _ => self.draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "set-status" => {
                Self::keep(screen, payload);
                self.set_from_form(ctx, payload, screen).await
            }
            "shuffle" => {
                Self::keep(screen, payload);
                let found = array(&screen["ideas"]).to_vec();
                if found.is_empty() {
                    let mut list = built_in();
                    list.extend_from_slice(array(&sdk::read_store(ctx, "statuses").await?["saved"]));
                    let now = json!({"emoji": screen["emoji"], "text": screen["text"]});
                    Self::fill(screen, &random(&list, &now));
                } else {
                    let next = (screen["at"].as_u64().unwrap_or(0) as usize + 1) % found.len();
                    screen["at"] = json!(next);
                    Self::fill(screen, &found.get(next).cloned().unwrap_or_default());
                }
                Ok(After::Redraw)
            }
            "generate" => {
                Self::keep(screen, payload);
                if screen["name"] == "meeting" {
                    self.think(ctx, screen).await;
                    return Ok(After::Redraw);
                }
                let tone = sdk::read_store(ctx, "settings").await?;
                let prompt = ideas::prompt(&ideas::from_notes(text(&payload["formValues"], "notes")), text(&tone, "tone"));
                let found = ask(ctx, prompt).await.map_err(|e| Fault::titled("The AI Did Not Help", e))?;
                Self::offer(screen, found);
                Ok(After::Redraw)
            }
            "keep-status" | "create" => {
                Self::keep(screen, payload);
                let entry = Self::entered(payload, screen, &[])?;
                let shown = show(&entry["text"]);
                Self::save(ctx, entry).await?;
                Ok(if verb == "create" { After::Done("Status Saved".into(), shown) } else { After::Said("Status Saved".into(), shown) })
            }
            "change-tone" => {
                Self::keep(screen, payload);
                Ok(After::Push(json!({"name": "tone"})))
            }
            "tone" | "tone-skip" => {
                let tone = ui::bounded(text(&payload["formValues"], "tone").trim(), 1000);
                sdk::update_store(ctx, "settings", move |store| {
                    store["onboarded"] = json!(true);
                    store["tone"] = json!(tone);
                    Ok(())
                })
                .await?;
                if screen["name"] == "set" {
                    screen["first"] = json!(false);
                    screen["values"] = Value::Null;
                    return Ok(After::Redraw);
                }
                Ok(After::Done("Tone Saved".into(), String::new()))
            }
            "pick" => {
                let usual = self.accounts.usual();
                if usual.is_empty() {
                    return Err(Fault::titled("No Default Service", "None of the default services has a token. Check the extension settings, or use Edit First to choose a service."));
                }
                if usual.contains(&"github") && text(&data, "text").chars().count() > LONGEST_GITHUB {
                    return Err(Fault::titled("Too Long for GitHub", format!("GitHub takes at most {LONGEST_GITHUB} characters. Use Edit First.")));
                }
                let result = self.publish(ctx, &usual, Some(self.status(&data, ""))).await?;
                if result.is_some() {
                    self.load(ctx, screen).await?;
                }
                self.done(result)
            }
            "save" => {
                Self::save(ctx, data).await?;
                Ok(After::Reload)
            }
            "unsave" => {
                sdk::update_store(ctx, "statuses", move |store| {
                    store["saved"] = array(&store["saved"]).iter().filter(|s| !same(s, &data)).cloned().collect();
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Nerd {
    async fn save(ctx: &ExtensionContext, entry: Value) -> Result<(), String> {
        sdk::update_store(ctx, "statuses", move |store| {
            store["saved"] = to_front(&store["saved"], entry, 200);
            Ok(())
        })
        .await
        .map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Nerd::new(&payload["preferences"], command);
    if matches!(command, "random-status" | "clear-status") {
        return if op == "extension:run-command" { app.quick(ctx).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shuffle_never_repeats_the_same_status() {
        let list = [ideas::made("tea", "a"), ideas::made("tea", "b")];
        for _ in 0..20 {
            assert_eq!(random(&list, &list[0]), list[1]);
        }
        assert_eq!(random(&[], &Value::Null)["text"], "Lost for words");
    }

    #[test]
    fn recent_statuses_stay_short_and_different() {
        let mut list = json!([]);
        for i in 0..12 {
            list = to_front(&list, ideas::made("tea", &(i % 10).to_string()), 8);
        }
        assert_eq!((array(&list).len(), &list[0]["text"], &list[1]["text"]), (8, &json!("1"), &json!("0")));
    }

    #[test]
    fn meetings_are_announced() {
        let now = Utc::now();
        let shown: Vec<String> = [-90, -5, 30, 300, 5400, 7200].iter().map(|s| starts_in(now + chrono::Duration::seconds(*s), now)).collect();
        assert_eq!(shown, ["Now", "Now", "In a moment", "In 5 min", "In 2 h", "In 2 h"]);
    }

    #[test]
    fn statuses_are_checked_before_they_are_sent() {
        let try_it = |emoji: &str, words: &str, services: &[&str]| Nerd::entered(&json!({"formValues": {"emoji": emoji, "text": words}}), &mut json!({}), services).map_err(|f| f.message);
        assert_eq!(try_it("🔥", " Привет\nмир ", &[]).unwrap()["emoji"], ":fire:");
        assert!(try_it("", "", &[]).unwrap_err().contains("Write a status"));
        assert!(try_it("a b", "x", &[]).unwrap_err().contains(":coffee:"));
        let long = "я".repeat(90);
        assert!(try_it("", &long, &["slack"]).is_ok() && try_it("", &long, &["github"]).unwrap_err().contains("GitHub"));
        assert!(try_it("", &"я".repeat(101), &[]).unwrap_err().contains("100"));
    }
}
