//! Slack Summarizer: what was said in a channel or a thread, in short, by an OpenAI model.
mod messages;
mod openai;
mod run;

use crate::{kit::{self, entered, text, After, App, Fault, Page, View}, slack::{self, Needs, Slack}};
use run::{Phase, Run};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

static NEEDS: Needs = Needs {
    app: "Tezbar Summaries",
    scopes: &["channels:read", "channels:history", "groups:read", "groups:history", "im:read", "im:history", "mpim:read", "mpim:history", "users:read"],
};
const HOUR: i64 = 60 * 60 * 1000;
const DAYS: &str = "7";
const LONGEST_LOOK: f64 = 3650.0;

struct Summarizer<'a> {
    command: &'a str,
    preferences: &'a Value,
}

/// What the job in the background needs to know.
struct Order {
    slack: Slack,
    ai: openai::Access,
    what: Value,
}

fn fresh(saved: &Value, account: &str, hours: i64) -> bool {
    let age = saved["at"].as_i64().map(|at| chrono::Utc::now().timestamp_millis().saturating_sub(at));
    saved["account"] == account && age.is_some_and(|age| (0..hours.saturating_mul(HOUR)).contains(&age))
}

/// Puts `value` with its date and account into a store of its own.
async fn save(ctx: &ExtensionContext, store: &str, account: String, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, store, move |saved| {
        *saved = json!({"at": chrono::Utc::now().timestamp_millis(), "account": account, "value": value});
        Ok(())
    })
    .await
    .map(|_| ())
}

/// The names of all members. They change seldom, so they are kept for two weeks.
async fn names(ctx: &ExtensionContext, slack: &Slack) -> Result<Value, Fault> {
    let saved = sdk::read_store(ctx, "users").await.unwrap_or_default();
    if fresh(&saved, &slack.account(), 14 * 24) {
        return Ok(saved["value"].clone());
    }
    let (members, _) = slack.all("users.list", &[("limit", "1000")], "members", 50_000).await?;
    let names = messages::names(&members);
    save(ctx, "users", slack.account(), names.clone()).await?;
    Ok(names)
}

/// Collects the messages and hands them to the model. `run` shows how far it is.
async fn work(ctx: ExtensionContext, order: Order, run: Arc<Run>) -> Result<(), Fault> {
    let Order { slack, ai, what } = order;
    run.step(&ctx, "Fetching the names from Slack…".into());
    let names = names(&ctx, &slack).await?;
    run.step(&ctx, "Fetching messages from Slack…".into());
    let channel = text(&what, "channel").to_owned();
    let mut threads = vec![];
    if what["days"].is_null() {
        let (found, _) = slack.all("conversations.replies", &[("channel", &channel), ("ts", text(&what, "ts")), ("limit", "200")], "messages", 1000).await?;
        threads.push(found);
    } else {
        let days = kit::number(&what["days"]).unwrap_or(7.0).clamp(0.0, LONGEST_LOOK);
        let since = format!("{:.0}", chrono::Utc::now().timestamp() as f64 - days * 86_400.0);
        let (found, cut) = slack.all("conversations.history", &[("channel", &channel), ("oldest", &since), ("limit", "999")], "messages", 10_000).await?;
        if cut {
            run.note("The channel has more messages in this time than this extension reads. Choose fewer days for a complete summary.");
        }
        let mut heads = messages::heads(found);
        let parents = heads.iter().filter(|head| messages::is_parent(head)).count();
        let mut read = 0;
        for head in &mut heads {
            if messages::is_parent(head) {
                read += 1;
                run.step(&ctx, format!("Fetching thread {read} of {parents} from Slack…"));
                let pairs = [("channel", channel.as_str()), ("ts", text(head, "ts")), ("limit", "200")];
                threads.push(slack.all("conversations.replies", &pairs, "messages", 1000).await?.0);
            } else {
                threads.push(vec![head.take()]);
            }
        }
    }
    threads.retain(|thread| !thread.is_empty());
    if threads.is_empty() {
        return Err(Fault::titled("Nothing to Summarize", "Slack has no messages for this. Try more days or another link."));
    }
    let (body, left_out) = messages::prompt(&threads, &names);
    if left_out > 0 {
        run.note(&format!("The oldest {} did not fit and are not part of the summary.", kit::count(left_out, "conversation")));
    }
    run.step(&ctx, "Waiting for the summary…".into());
    openai::stream(&ctx, &ai, &messages::instructions(&ai.prompt, &what), &body, &run).await
}

/// Channel and message id in a link to a Slack message.
fn thread(link: &str) -> Option<(String, String)> {
    let url = url::Url::parse(link.trim()).ok()?;
    let mut parts = url.path_segments()?;
    let slack = matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| host.ends_with(".slack.com"));
    let (archives, channel, message) = (parts.next()?, parts.next()?, parts.next()?);
    let known = slack && archives == "archives" && !channel.is_empty() && channel.len() < 40 && channel.bytes().all(|b| b.is_ascii_alphanumeric());
    let at = slack::timestamp(message.strip_prefix('p').filter(|digits| digits.len() == 16)?)?;
    known.then(|| (channel.to_owned(), at))
}

fn days(raw: &str) -> Option<f64> {
    let raw = if raw.is_empty() { DAYS } else { raw };
    raw.replace(',', ".").parse::<f64>().ok().filter(|days| days.is_finite() && (0.0..=LONGEST_LOOK).contains(days))
}

fn summary(what: Value) -> Value {
    json!({"kind": "summary", "live": true, "what": what})
}

impl Summarizer<'_> {
    fn slack(&self, patience: u64) -> Result<Slack, Fault> {
        Slack::new(self.preferences, &NEEDS, patience)
    }

    fn order(&self, what: &Value) -> Result<Order, Fault> {
        Ok(Order { slack: self.slack(120)?, ai: openai::Access::new(self.preferences)?, what: what.clone() })
    }

    fn draw_summary(&self, screen: &Value, view: &mut View) -> Page {
        let title = if screen["what"]["days"].is_null() { "Thread Summary" } else { "Channel Summary" };
        let now = &screen["now"];
        let (phase, words, note) = (text(now, "phase"), text(now, "text"), text(now, "note"));
        let working = phase == Phase::Working.name();
        let mut actions = vec![];
        if working {
            actions.push(view.action("Stop", "stop", Value::Null));
        }
        if now["fault"]["settings"] == true {
            actions.push(view.action("Open Settings", "settings", Value::Null));
        }
        if !words.is_empty() {
            actions.push(kit::copy(view, "Copy Summary", words, "Summary copied"));
        }
        for link in kit::array(&now["fault"]["links"]) {
            actions.push(view.action(link[0].as_str().unwrap_or("Open"), "open", link[1].clone()));
        }
        if !working {
            actions.push(view.action("Regenerate", "refresh", Value::Null));
        }
        let mut parts = vec![];
        if !words.is_empty() {
            parts.push(kit::tame(words));
        }
        let fault = &now["fault"];
        let below = if fault.is_object() {
            if words.is_empty() {
                parts.push(format!("# {}", ui::escape_markdown(text(fault, "title"))));
            }
            text(fault, "message")
        } else if working && words.is_empty() {
            text(now, "step")
        } else if phase == Phase::Stopped.name() {
            "You stopped this summary."
        } else {
            ""
        };
        parts.extend([below, note].into_iter().filter(|line| !line.is_empty()).map(ui::escape_markdown));
        let mut root = kit::detail(&parts.join("\n\n"), &[], actions);
        root["props"]["isLoading"] = json!(working);
        Page::new(title, root)
    }
}

impl App for Summarizer<'_> {
    fn home(&self, payload: &Value) -> Value {
        let session = text(payload, "sessionId");
        let mut home = if self.command == "summarize-channel" {
            json!({"kind": "channel"})
        } else {
            let given = text(&payload["argumentValues"], "thread").trim();
            match thread(given) {
                Some((channel, ts)) => summary(json!({"channel": channel, "ts": ts})),
                None => json!({"kind": "thread", "given": given}),
            }
        };
        home["session"] = json!(session);
        home
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "channel" => {
                let slack = self.slack(3)?;
                let saved = sdk::read_store(ctx, "channels").await.unwrap_or_default();
                if fresh(&saved, &slack.account(), 24) && screen["forced"] != true {
                    screen["found"] = saved["value"].clone();
                    return Ok(());
                }
                let (channels, cut) = slack.channels().await?;
                if channels.is_empty() {
                    return Err(Fault::titled("No Channels", "Slack shows no channel to this account. Join one first."));
                }
                screen["found"] = json!({"channels": channels, "cut": cut});
                save(ctx, "channels", slack.account(), screen["found"].clone()).await?;
            }
            "thread" => {
                self.slack(3)?;
                if screen["link"].is_null() {
                    let given = text(screen, "given");
                    let link = if given.is_empty() { kit::clipboard(ctx).await.unwrap_or_default() } else { given.to_owned() };
                    let wanted = !given.is_empty() || thread(&link).is_some();
                    screen["link"] = json!(if wanted { ui::clean_line(&link, 500) } else { String::new() });
                }
            }
            _ => {
                let session = text(screen, "session").to_owned();
                if run::of(&session).is_none() || screen["forced"] == true {
                    let order = self.order(&screen["what"])?;
                    let job = ctx.clone();
                    run::start(ctx, &session, move |run| work(job, order, run))?;
                }
                screen["now"] = run::of(&session).map(|run| run.json()).unwrap_or_default();
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        if kind == "summary" {
            return self.draw_summary(screen, view);
        }
        let mut actions = vec![view.submit("Summarize", "start", Value::Null)];
        if kind == "thread" {
            let field = kit::field("TextField", "thread", "Thread (or Message) URL", screen, screen["link"].clone(), json!({"placeholder": "https://team.slack.com/archives/…", "required": true}));
            return Page::new("Summarize Slack Thread", kit::form(vec![field], actions));
        }
        actions.push(kit::refresh(view));
        let found = &screen["found"];
        let mut fields = vec![
            kit::field("Dropdown", "channel", "Channel", screen, json!(""), json!({"options": slack::options(&found["channels"]), "required": true})),
            kit::field("TextField", "days", "Days to Look Back", screen, json!(DAYS), json!({"placeholder": DAYS})),
        ];
        if found["cut"] == true {
            fields.push(kit::describe("", &format!("Your workspace has more than {} channels. Only the first ones are in the menu.", slack::MOST_CHANNELS)));
        }
        Page::new("Summarize Slack Channel", kit::form(fields, actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let session = text(payload, "sessionId").to_owned();
        match verb {
            "start" if text(screen, "kind") == "thread" => {
                let Some((channel, ts)) = thread(entered(payload, "thread")) else {
                    return Err(kit::invalid(screen, payload, &[("thread", "Enter the link of a Slack message".into())]));
                };
                kit::typed(screen, payload);
                self.push(&session, json!({"channel": channel, "ts": ts}))
            }
            "start" => {
                let id = entered(payload, "channel");
                let channel = kit::array(&screen["found"]["channels"]).iter().find(|channel| text(channel, "id") == id).cloned();
                let days = days(entered(payload, "days"));
                let (Some(channel), Some(days)) = (channel.as_ref(), days) else {
                    let error = if channel.is_none() { ("channel", "Choose a channel".to_owned()) } else { ("days", "Enter a number of days".to_owned()) };
                    return Err(kit::invalid(screen, payload, &[error]));
                };
                kit::typed(screen, payload);
                self.push(&session, json!({"channel": channel["id"], "name": channel["name"], "days": days}))
            }
            "stop" => {
                if let Some(run) = run::of(&session) {
                    run.stop().await;
                    screen["now"] = run.json();
                }
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Summarizer<'_> {
    /// Opens the summary, if everything for it is there.
    fn push(&self, session: &str, what: Value) -> Result<After, Fault> {
        self.order(&what)?;
        run::forget(session);
        let mut screen = summary(what);
        screen["session"] = json!(session);
        Ok(After::Push(screen))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let left = op == "extension:invoke-action" && ui::route(state, payload).is_some_and(|(verb, _)| verb == "back");
    if left || matches!(op, "extension:run-command" | "extension:dispose-session") {
        run::forget(text(payload, "sessionId"));
    }
    kit::serve(&Summarizer { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_to_a_message() {
        let good = Some(("C0123ABC".to_owned(), "1714445821.123456".to_owned()));
        assert_eq!(thread(" https://team.slack.com/archives/C0123ABC/p1714445821123456?thread_ts=1.2&cid=C0123ABC "), good);
        for bad in ["", "https://team.slack.com/archives/C1", "https://team.slack.com/archives/C1/p12", "https://slack.com.evil.example/archives/C1/p1714445821123456", "ftp://a.slack.com/archives/C1/p1714445821123456", "https://a.slack.com/archives/C%2F1/p1714445821123456"] {
            assert_eq!(thread(bad), None, "{bad}");
        }
    }

    #[test]
    fn days_and_ages() {
        assert_eq!((days(""), days("1,5"), days("0")), (Some(7.0), Some(1.5), Some(0.0)));
        for bad in ["-1", "x", "inf", "NaN", "1e9"] {
            assert_eq!(days(bad), None, "{bad}");
        }
        let now = chrono::Utc::now().timestamp_millis();
        assert!(fresh(&json!({"at": now - HOUR, "account": "a"}), "a", 2));
        for old in [json!({"at": now - 3 * HOUR, "account": "a"}), json!({"at": now, "account": "b"}), json!({"at": now + HOUR, "account": "a"}), json!(null), json!({"at": i64::MIN, "account": "a"})] {
            assert!(!fresh(&old, "a", 2), "{old}");
        }
    }
}
