//! Spark: mail, calendar and contacts of Spark Desktop, through the `spark` program it installs.
//! Every screen shows what that program answers; nothing is read from Spark's own files.
use crate::kit::{self, text, After, App, Fault, Page, View};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod calendar;
mod cli;
mod codes;
mod compose;
mod mail;
mod people;

/// Remembers which view, range and account was shown last.
const STORE: &str = "views";

// --- helpers of all screens ---------------------------------------------------------------------

fn local(at: NaiveDateTime) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&at).earliest()
}

/// A time as Spark writes it, in the time zone of this computer.
fn when(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Local));
    }
    let time = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"].iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok());
    local(time.or_else(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))?)
}

/// A time as the user types it. Without a time of day it is nine in the morning.
fn typed_time(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim().replace('T', " ");
    let time = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(&raw, format).ok());
    local(time.or_else(|| NaiveDate::parse_from_str(&raw, "%Y-%m-%d").ok()?.and_hms_opt(9, 0, 0))?)
}

/// The form the options of `spark` take.
fn written(at: DateTime<Local>) -> String {
    at.format("%Y-%m-%dT%H:%M").to_string()
}

/// Short, for the end of a row.
fn brief(raw: &str) -> String {
    let (Some(at), now) = (when(raw), Local::now()) else { return String::new() };
    let format = if at.date_naive() == now.date_naive() {
        "%H:%M"
    } else if at.year() == now.year() {
        "%-d %b"
    } else {
        "%-d %b %Y"
    };
    at.format(format).to_string()
}

fn full_time(raw: &str) -> String {
    when(raw).map(|at| at.format("%-d %b %Y, %H:%M").to_string()).unwrap_or_default()
}

fn day(at: DateTime<Local>) -> String {
    at.format("%A, %-d %b").to_string()
}

fn name(address: &Value) -> String {
    let name = ui::clean_line(text(address, "name"), 200);
    if name.is_empty() { ui::clean_line(text(address, "email"), 300) } else { name }
}

fn names(addresses: &Value) -> String {
    kit::array(addresses).iter().take(50).map(name).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
}

fn or(text: String, otherwise: &str) -> String {
    if text.trim().is_empty() { otherwise.into() } else { text }
}

/// Markdown from a message or invitation. Pictures would tell the sender that it was opened, so
/// they become links; HTML is shown as text.
fn safe(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let bounded = ui::bounded(markdown, 100_000).replace("![", "[");
    let mut rest = bounded.chars().peekable();
    while let Some(c) = rest.next() {
        if c == '<' && rest.peek().is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?')) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn expect<'a>(answer: &'a Value, list: &str) -> Result<&'a [Value], Fault> {
    answer[list].as_array().map(Vec::as_slice).ok_or_else(|| Fault::titled("Unexpected Answer", "Spark answered in a form this extension does not know. Update Spark, then try again."))
}

/// Spark's own address for something it links to on the web, so that the app opens at once.
fn app_link(link: &str) -> Option<String> {
    let token = url::Url::parse(link).ok()?.query_pairs().find(|(name, _)| name == "token")?.1.into_owned();
    let plain = !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || "-_.~%=+/".contains(c));
    plain.then(|| format!("readdle-spark://bl={}", token.replace('+', "%2B").replace('/', "%2F")))
}

async fn open_in_spark(ctx: &ExtensionContext, link: &str) -> Result<After, Fault> {
    let opened = match app_link(link) {
        Some(target) => kit::launch(ctx, &target).await,
        None if link.is_empty() => return Err(Fault::titled("No Link", "Spark gave no link for this.")),
        None => ui::open_url(ctx, link).await,
    };
    opened.map_err(|error| Fault::titled("Not Opened", error))?;
    Ok(After::Stay)
}

// --- the app ------------------------------------------------------------------------------------

struct Spark<'a> {
    command: &'a str,
    preferences: &'a Value,
}

impl Spark<'_> {
    async fn ask(&self, args: &[String]) -> Result<Value, Fault> {
        cli::run(self.preferences, args, 60).await
    }

    fn pastes(&self) -> bool {
        text(self.preferences, "codeAction") != "copy"
    }
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

async fn saved(ctx: &ExtensionContext, name: &str) -> Value {
    sdk::read_store(ctx, STORE).await.unwrap_or_default()[name].take()
}

/// Remembers a choice. Not worth a failure: it only does not come back next time.
async fn keep(ctx: &ExtensionContext, name: &'static str, value: Value) {
    let _ = kit::remember(ctx, STORE, name, value).await;
}

/// The choice in a drop-down, if it is one of the offered.
fn chosen<'a>(payload: &Value, known: &[&'a str]) -> Option<&'a str> {
    known.iter().copied().find(|id| payload["formValues"]["value"] == *id)
}

impl App for Spark<'_> {
    fn home(&self, payload: &Value) -> Value {
        let argument = |name: &str| ui::clean_line(text(&payload["argumentValues"], name), 1000);
        let typed = ui::clean_line(text(payload, "searchText"), 1000);
        match self.command {
            "search-mail" => json!({"page": "search", "server": true, "query": or(argument("query"), &typed)}),
            "pick-verification-code" => json!({"page": "codes"}),
            "show-folders" => json!({"page": "folders"}),
            "show-agenda" => json!({"page": "agenda"}),
            "find-free-time" => json!({"page": "free", "server": true, "query": argument("attendees")}),
            "search-contacts" => json!({"page": "contacts", "server": true, "query": typed}),
            "compose-email" => compose::new("", ""),
            "show-meetings" => json!({"page": "meetings"}),
            _ => json!({"page": "emails", "inbox": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "page") {
            "emails" => self.load_emails(ctx, screen).await,
            "search" => self.load_search(screen).await,
            "thread" => self.load_thread(screen).await,
            "folders" => self.load_folders(ctx, screen).await,
            "codes" => {
                screen["codes"] = json!(codes::recent(self.preferences).await?);
                Ok(())
            }
            "compose" => self.load_compose(ctx, screen).await,
            "contacts" => self.load_contacts(screen).await,
            "contact" => self.load_contact(screen).await,
            "agenda" => self.load_agenda(ctx, screen).await,
            "free" => self.load_free(ctx, screen).await,
            "event" => self.load_event_form(ctx, screen).await,
            "meetings" => self.load_meetings(screen).await,
            "meeting" => {
                screen["meeting"] = self.ask(&words(&["meeting", "--notes", text(screen, "id")])).await?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "page") {
            "search" => mail::draw_search(screen, view),
            "thread" => mail::draw_thread(screen, view),
            "snooze" => mail::draw_snooze(screen, view),
            "folders" => mail::draw_folders(screen, view),
            "codes" => mail::draw_codes(screen, view, self.pastes()),
            "compose" => compose::draw(screen, view),
            "sent" => compose::draw_sent(screen, view),
            "contacts" => people::draw_contacts(screen, view),
            "contact" => people::draw_contact(screen, view),
            "agenda" => calendar::draw_agenda(screen, view),
            "free" => calendar::draw_free(screen, view),
            "event" => calendar::draw_event_form(screen, view),
            "meetings" => calendar::draw_meetings(screen, view),
            "meeting" => calendar::draw_meeting(screen, view),
            _ => mail::draw_emails(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "mail" => self.change_mail(ctx, &data, screen).await,
            "snooze" => self.snooze(payload, screen).await,
            "in-spark" => {
                let link = if text(&data, "link").is_empty() { self.ask(&words(&["thread", text(&data, "id")])).await?["link"].take() } else { data["link"].clone() };
                open_in_spark(ctx, link.as_str().unwrap_or_default()).await
            }
            "attachment" => self.open_attachment(ctx, &data).await,
            "view" => {
                screen["view"] = json!(chosen(payload, &mail::view_ids()).unwrap_or("inbox"));
                keep(ctx, "inbox", screen["view"].clone()).await;
                Ok(After::Reload)
            }
            "scope" => {
                screen["scope"] = json!(ui::clean_line(text(&payload["formValues"], "value"), 300));
                keep(ctx, "folders", screen["scope"].clone()).await;
                Ok(After::Redraw)
            }
            "range" => {
                screen["range"] = json!(chosen(payload, &calendar::RANGES.map(|range| range.0)).unwrap_or("today"));
                keep(ctx, if text(screen, "page") == "free" { "free" } else { "agenda" }, screen["range"].clone()).await;
                Ok(After::Reload)
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                keep(ctx, "details", screen["details"].clone()).await;
                Ok(After::Redraw)
            }
            "invite" => {
                screen["query"] = json!(calendar::with_attendee(text(screen, "query"), data.as_str().unwrap_or_default()));
                Ok(After::Reload)
            }
            "rsvp" => self.rsvp(ctx, &data, screen).await,
            "create-event" => self.create_event(ctx, payload, screen).await,
            "contact" => self.change_contact(ctx, &data, screen).await,
            "template" => self.choose_template(payload, screen).await,
            "draft" => self.save_draft(ctx, payload, screen, data == true).await,
            "paste" => {
                paste(ctx, data.as_str().unwrap_or_default()).await?;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

/// The command without a window: one code is delivered, several are shown in the other command.
async fn find_code(ctx: &ExtensionContext, spark: &Spark<'_>) -> CoreResult {
    let codes = codes::recent(spark.preferences).await?;
    match codes.as_slice() {
        [] => Ok(sdk::no_view("No verification code arrived in the last 10 minutes")),
        [only] if spark.pastes() => {
            paste(ctx, text(only, "code")).await?;
            Ok(sdk::no_view("Pasted the code"))
        }
        [only] => {
            ui::checked(sdk::copy(ctx, text(only, "code")).await?, "Tezbar could not write to the clipboard")?;
            Ok(sdk::no_view("Copied the code"))
        }
        _ => {
            let reply = ctx.host("host.window.launchCommand", json!({"commandName": "pick-verification-code", "launchContext": {}})).await?;
            ui::checked(reply, "There are several codes. Open “Pick Verification Code” to choose one.")?;
            Ok(sdk::no_view("Several codes found"))
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let spark = Spark { command, preferences: &payload["preferences"] };
    if command == "find-verification-code" {
        return if op == "extension:run-command" { find_code(ctx, &spark).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&spark, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_in_every_form() {
        assert_eq!(when("2026-03-05").map(written).as_deref(), Some("2026-03-05T00:00"));
        assert_eq!(when("2026-03-05T14:30:00").map(written).as_deref(), Some("2026-03-05T14:30"));
        assert!(when("2026-03-05T14:30:00Z").is_some() && when("2026-03-05T14:30:00.5+02:00").is_some());
        assert!(when("вчера").is_none() && when("").is_none() && brief("x").is_empty());
        assert_eq!(typed_time(" 2026-03-05 ").map(written).as_deref(), Some("2026-03-05T09:00"));
        assert_eq!(typed_time("2026-03-05T18:05").map(written).as_deref(), Some("2026-03-05T18:05"));
        assert!(typed_time("2026-02-30 10:00").is_none() && typed_time("tomorrow").is_none());
    }

    #[test]
    fn foreign_markdown_loads_no_pictures() {
        assert_eq!(safe("![x](https://t.example/p.gif) <img src=y> a < b <https://z.example>"), "[x](https://t.example/p.gif) \\<img src=y> a < b \\<https://z.example>");
    }

    #[test]
    fn only_tokens_become_app_links() {
        assert_eq!(app_link("https://sparkmailapp.com/dl?token=Ab-1_9&x=1").as_deref(), Some("readdle-spark://bl=Ab-1_9"));
        assert!(app_link("https://sparkmailapp.com/dl").is_none() && app_link("нет").is_none());
        assert!(app_link("https://sparkmailapp.com/dl?token=a%20b").is_none());
    }
}
