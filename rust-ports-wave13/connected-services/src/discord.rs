//! Discord: send a message, with or without an embed, through saved channel webhooks.
//! A webhook address lets anyone post, so it is stored encrypted and never shown again.
use crate::{
    secrets,
    shared::{choice, confirm, dot, field, finish, form_bool, form_clean, form_text, list, note, notify},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const STORE: &str = "webhooks";
const DRAFT: &str = "draft";
const HOSTS: [&str; 4] = ["discord.com", "discordapp.com", "ptb.discord.com", "canary.discord.com"];
const COLOURS: [(&str, &str, &str); 7] = [
    ("blue", "Blue", "#5865F2"),
    ("green", "Green", "#3BA55D"),
    ("yellow", "Yellow", "#F0B232"),
    ("orange", "Orange", "#E67E22"),
    ("red", "Red", "#ED4245"),
    ("magenta", "Magenta", "#EB459E"),
    ("purple", "Purple", "#9B59B6"),
];
/// Discord counts characters the way JavaScript does.
const MESSAGE_LIMIT: usize = 2000;
const USERNAME_LIMIT: usize = 80;
const EMBED_TITLE_LIMIT: usize = 256;
const EMBED_TEXT_LIMIT: usize = 4096;

fn colour(name: &str) -> &'static str {
    COLOURS.iter().find(|c| c.0 == name).map_or(COLOURS[0].2, |c| c.2)
}

/// Accepts a webhook address on Discord's own hosts and returns it in one fixed spelling.
fn parse_webhook(raw: &str) -> Result<String, &'static str> {
    const WRONG: &str = "That is not a Discord webhook address. Copy it from Server Settings, Integrations, Webhooks.";
    let url = Url::parse(raw.trim()).map_err(|_| WRONG)?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https"
        || !HOSTS.contains(&host)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(WRONG);
    }
    let mut parts: Vec<&str> = url.path().trim_end_matches('/').split('/').skip(1).collect();
    if parts.first() != Some(&"api") {
        return Err(WRONG);
    }
    parts.remove(0);
    let version = |p: &str| p.strip_prefix('v').is_some_and(|n| (1..=3).contains(&n.len()) && digits(n));
    if parts.first().is_some_and(|p| version(p)) {
        parts.remove(0);
    }
    let [kind, id, token] = parts[..] else {
        return Err(WRONG);
    };
    let token_ok = (60..=100).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if kind != "webhooks" || !(15..=20).contains(&id.len()) || !digits(id) || !token_ok {
        return Err(WRONG);
    }
    let thread = url
        .query_pairs()
        .find(|(key, value)| key == "thread_id" && (15..=20).contains(&value.len()) && digits(value))
        .map(|(_, value)| format!("?thread_id={value}"))
        .unwrap_or_default();
    Ok(format!("https://{host}/api/webhooks/{id}/{token}{thread}"))
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// What may be shown of an address: the end of the public id, never the token.
fn masked(url: &str) -> String {
    let id = url.split('/').nth(5).unwrap_or_default();
    format!("Webhook ending in {}", id.get(id.len().saturating_sub(4)..).unwrap_or_default())
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `@everyone`, `@here` or a role mention, which notify many people at once.
fn mentions_many(text: &str) -> bool {
    text.contains("@everyone") || text.contains("@here") || text.contains("<@&")
}

struct Message {
    user: String,
    text: String,
    embed: Option<(String, String)>,
    everyone: bool,
}

impl Message {
    fn read(payload: &Value) -> Result<Self, String> {
        let user = ui::clean_line(form_text(payload, "userName"), 1024);
        let text = form_clean(payload, "message");
        let title = ui::clean_line(form_text(payload, "embeddedTitle"), 4096);
        let body = form_clean(payload, "embeddedMessage");
        let embed = form_bool(payload, "enableEmbed").then_some((title, body));
        if embed.as_ref().is_some_and(|(title, body)| title.is_empty() && body.is_empty()) {
            return Err("Write a title or a text for the embed, or switch the embed off.".into());
        }
        if text.is_empty() && embed.is_none() {
            return Err("Write a message first.".into());
        }
        let (title, body) = embed.as_ref().map_or(("", ""), |(t, b)| (t, b));
        for (label, value, limit) in [
            ("The name", user.as_str(), USERNAME_LIMIT),
            ("The message", &text, MESSAGE_LIMIT),
            ("The embed title", title, EMBED_TITLE_LIMIT),
            ("The embed text", body, EMBED_TEXT_LIMIT),
        ] {
            if units(value) > limit {
                return Err(format!("{label} has {} characters. Discord accepts up to {limit}.", units(value)));
            }
        }
        let lower = user.to_lowercase();
        if lower.contains("discord") || lower.contains("clyde") || ["everyone", "here"].contains(&&*lower) {
            return Err("Discord does not accept that name. Choose another one or leave it empty.".into());
        }
        Ok(Self { user, text, embed, everyone: form_bool(payload, "allowEveryone") })
    }

    fn json(&self, accent: &str) -> Value {
        let allowed: &[&str] = if self.everyone { &["users", "roles", "everyone"] } else { &["users"] };
        let mut body = json!({"allowed_mentions": {"parse": allowed}});
        if !self.text.is_empty() {
            body["content"] = json!(self.text);
        }
        if !self.user.is_empty() {
            body["username"] = json!(self.user);
        }
        if let Some((title, text)) = &self.embed {
            let accent = i64::from_str_radix(accent.trim_start_matches('#'), 16).unwrap_or_default();
            body["embeds"] = json!([{"title": title, "description": text, "color": accent}]);
        }
        body
    }

    fn warning(&self, name: &str) -> String {
        let effect = match (mentions_many(&self.text), self.everyone) {
            (true, true) => " It mentions many people at once and will notify them.",
            (true, false) => " The mass mention in it stays plain text and notifies nobody.",
            _ => "",
        };
        format!("The message goes to the channel behind \"{name}\".{effect}")
    }
}

/// Explains a refused message. Discord's own text is not shown, it can repeat the address.
fn refused(reply: &web::Reply) -> String {
    match reply.status {
        400 => "Discord did not accept the message. Check the texts.".into(),
        401 | 403 | 404 => "This webhook no longer works. It was probably deleted in Discord.".into(),
        429 => {
            let wait = reply.json().ok().and_then(|v| v["retry_after"].as_f64()).unwrap_or(1.0);
            format!("Discord is limiting this webhook. Wait {} s, then send again.", wait.clamp(1.0, 86_400.0).ceil())
        }
        500..=599 => format!("Discord is having problems (HTTP {}). The message was not confirmed.", reply.status),
        status => format!("Discord answered with HTTP {status}"),
    }
}

async fn hooks(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let saved = secrets::load(ctx, STORE).await?;
    Ok(list(&saved["webhooks"]).to_vec())
}

async fn address(ctx: &ExtensionContext, name: &str) -> Result<Option<(String, &'static str)>, String> {
    let all = hooks(ctx).await?;
    let Some(hook) = all.iter().find(|h| h["name"] == name) else {
        return Ok(None);
    };
    let url = parse_webhook(ui::text(hook, "url")).map_err(String::from)?;
    Ok(Some((url, colour(ui::text(hook, "color")))))
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = match hooks(ctx).await {
        Ok(hooks) if hooks.is_empty() => {
            let actions = [view.action("Add Webhook", "add", Value::Null)];
            let text = "Create one in Discord under Server Settings, Integrations, then add it here.";
            vec![ui::empty("List.EmptyView", "No webhooks yet", text, &actions)]
        }
        Ok(hooks) => {
            let add = view.action("Add Webhook", "add", Value::Null);
            hooks
                .iter()
                .enumerate()
                .map(|(index, hook)| {
                    let name = ui::text(hook, "name");
                    let actions = vec![
                        view.action("Compose Message", "compose", name),
                        add.clone(),
                        view.action("Delete Webhook", "delete", name),
                    ];
                    let row = ui::list_item(&index.to_string(), name, &masked(ui::text(hook, "url")), None, actions);
                    dot(row, colour(ui::text(hook, "color")))
                })
                .collect()
        }
        Err(reason) => {
            let actions = [
                view.action("Try Again", "list", Value::Null),
                view.action("Delete Saved Webhooks", "reset", Value::Null),
            ];
            vec![ui::empty("List.EmptyView", "Saved webhooks cannot be read", &reason, &actions)]
        }
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search webhooks"}), rows);
    finish(view, state, "Discord", root)
}

fn show_add(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [view.submit("Save Webhook", "save", Value::Null)];
    let back = view.callback("list", Value::Null);
    let colours: Vec<_> = COLOURS.iter().map(|c| (c.0, c.1)).collect();
    let fields = vec![
        field("TextField", "name", "Name", json!({"placeholder": "Channel or server name", "required": true})),
        field("PasswordField", "url", "Webhook address", json!({
            "placeholder": "https://discord.com/api/webhooks/...", "required": true})),
        choice("color", "Color", COLOURS[0].0, &colours),
        note("The address is stored encrypted on this computer. Anyone who has it can post to the channel."),
    ];
    finish(view, state, "Add Webhook", ui::node("Form", json!({"actionIds": actions, "backActionId": back}), fields))
}

async fn show_compose(ctx: &ExtensionContext, state: &mut Value, name: &str) -> Value {
    let draft = sdk::read_store(ctx, DRAFT).await.unwrap_or_default();
    let mut view = ui::View::default();
    let actions = [view.submit("Send Message", "send", name)];
    let back = view.callback("list", Value::Null);
    let fields = vec![
        field("TextField", "userName", "Name", json!({
            "placeholder": "Shown as the sender. Empty: the webhook's own name", "defaultValue": ui::text(&draft, "userName")})),
        field("TextArea", "message", "Message", json!({"placeholder": "Discord formatting works here"})),
        field("Checkbox", "allowEveryone", "Mentions", json!({
            "label": "Let @everyone, @here and roles notify people", "defaultValue": false})),
        ui::node("Form.Separator", json!({}), vec![]),
        field("Checkbox", "enableEmbed", "Embed", json!({"label": "Add an embed", "defaultValue": false})),
        field("TextField", "embeddedTitle", "Embed title", json!({"defaultValue": ui::text(&draft, "embeddedTitle")})),
        field("TextArea", "embeddedMessage", "Embed text", json!({})),
    ];
    let root = ui::node("Form", json!({"actionIds": actions, "backActionId": back}), fields);
    finish(view, state, &format!("Message to {name}"), root)
}

async fn save(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let name = ui::clean_line(form_text(payload, "name"), 120);
    if name.is_empty() {
        return Ok(ui::toast("Give the webhook a name", "", false));
    }
    let url = match parse_webhook(form_text(payload, "url")) {
        Ok(url) => url,
        Err(reason) => return Ok(ui::toast("Webhook not saved", reason, false)),
    };
    let known = form_text(payload, "color");
    let color = COLOURS.iter().find(|c| c.0 == known).unwrap_or(&COLOURS[0]).0;
    let result = secrets::update(ctx, STORE, move |data| {
        let mut all = list(&data["webhooks"]).to_vec();
        if all.iter().any(|h| h["name"] == name.as_str()) {
            return Err("Another webhook already has this name.".into());
        }
        if all.iter().any(|h| h["url"] == url.as_str()) {
            return Err("This webhook is already saved.".into());
        }
        all.push(json!({"name": name, "url": url, "color": color}));
        data["webhooks"] = json!(all);
        Ok(())
    })
    .await;
    Ok(match result {
        Ok(()) => notify(show_list(ctx, state).await, "Webhook saved", "", true),
        Err(reason) => ui::toast("Webhook not saved", &reason, false),
    })
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, name: &str) -> CoreResult {
    let text = "It is removed from Tezbar only. The webhook in Discord keeps working.";
    if !confirm(ctx, &format!("Delete \"{name}\"?"), text, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let gone = name.to_owned();
    let result = secrets::update(ctx, STORE, move |data| {
        let mut all = list(&data["webhooks"]).to_vec();
        all.retain(|h| h["name"] != gone.as_str());
        data["webhooks"] = json!(all);
        Ok(())
    })
    .await;
    Ok(match result {
        Ok(()) => notify(show_list(ctx, state).await, "Webhook deleted", "", true),
        Err(reason) => ui::toast("Could not delete the webhook", &reason, false),
    })
}

async fn send(ctx: &ExtensionContext, state: &mut Value, payload: &Value, name: &str) -> CoreResult {
    let message = match Message::read(payload) {
        Ok(message) => message,
        Err(reason) => return Ok(ui::toast("Message not sent", &reason, false)),
    };
    let Some((url, accent)) = address(ctx, name).await? else {
        return Ok(notify(show_list(ctx, state).await, "That webhook is no longer saved", "", false));
    };
    if !confirm(ctx, "Send this message?", &message.warning(name), "Send").await? {
        return Ok(sdk::unchanged());
    }
    let join = if url.contains('?') { '&' } else { '?' };
    let request = web::Request::new(Method::POST, format!("{url}{join}wait=true")).body(web::Body::Json(message.json(accent)));
    let reply = match request.send().await {
        Ok(reply) if reply.ok() => reply,
        Ok(reply) => return Ok(ui::toast("Message not sent", &refused(&reply), false)),
        // Without an answer it is unknown whether Discord posted it, so it is never repeated here.
        Err(reason) => {
            let text = format!("{reason} Look in the channel before you send it again.");
            return Ok(ui::toast("No answer from Discord", &text, false));
        }
    };
    drop(reply);
    let (user, title) = (message.user, message.embed.map(|e| e.0));
    // Only a convenience for the next message; the message itself has been sent.
    let _ = sdk::update_store(ctx, DRAFT, move |data| {
        data["userName"] = json!(user);
        if let Some(title) = title {
            data["embeddedTitle"] = json!(title);
        }
        Ok(())
    })
    .await;
    Ok(notify(show_list(ctx, state).await, "Message sent", "", true))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" if command == "addWebhook" => Ok(show_add(state)),
        "extension:run-command" => Ok(show_list(ctx, state).await),
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let name = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "add" => Ok(show_add(state)),
                "compose" => Ok(show_compose(ctx, state, name).await),
                "save" => save(ctx, state, payload).await,
                "send" => send(ctx, state, payload, name).await,
                "delete" => delete(ctx, state, name).await,
                "reset" => {
                    let text = "All webhooks saved in Tezbar are forgotten. Discord is not changed.";
                    if confirm(ctx, "Delete all saved webhooks?", text, "Delete").await? {
                        secrets::remove(ctx, STORE).await?;
                    }
                    Ok(show_list(ctx, state).await)
                }
                _ => Ok(show_list(ctx, state).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> String {
        "aB3-_".repeat(14)
    }

    #[test]
    fn only_discord_webhooks_are_accepted() {
        let token = token();
        let good = format!("https://discord.com/api/webhooks/123456789012345678/{token}");
        assert_eq!(parse_webhook(&format!(" {good}/ ")).unwrap(), good);
        let versioned = format!("https://ptb.discord.com/api/v10/webhooks/123456789012345678/{token}?thread_id=123456789012345679&x=1");
        assert_eq!(
            parse_webhook(&versioned).unwrap(),
            format!("https://ptb.discord.com/api/webhooks/123456789012345678/{token}?thread_id=123456789012345679")
        );
        for bad in [
            good.replace("https", "http"),
            good.replace("discord.com", "discord.com.evil.example"),
            good.replace("discord.com", "evil.example"),
            good.replace("https://", "https://a:b@"),
            good.replace("discord.com", "discord.com:8443"),
            good.replace("webhooks", "channels"),
            good[..good.len() - 30].to_owned(),
            format!("{good}/slack"),
            "".into(),
            "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}".into(),
        ] {
            assert!(parse_webhook(&bad).is_err(), "{bad}");
        }
        assert_eq!(masked(&good), "Webhook ending in 5678");
        assert_eq!(masked("x"), "Webhook ending in ");
    }

    #[test]
    fn mass_mentions_need_the_switch() {
        let mut form = json!({"formValues": {"message": "hi @everyone", "userName": "Bot"}});
        let quiet = Message::read(&form).unwrap();
        assert_eq!(quiet.json("#5865F2")["allowed_mentions"]["parse"], json!(["users"]));
        assert!(quiet.warning("A").contains("notifies nobody"));
        form["formValues"]["allowEveryone"] = json!(true);
        let loud = Message::read(&form).unwrap();
        assert_eq!(loud.json("#5865F2")["allowed_mentions"]["parse"], json!(["users", "roles", "everyone"]));
        assert!(loud.warning("A").contains("will notify"));
    }

    #[test]
    fn limits_count_utf16_and_embeds_need_text() {
        let form = |message: String| json!({"formValues": {"message": message}});
        assert!(Message::read(&form("\u{1f600}".repeat(1000))).is_ok());
        assert!(Message::read(&form("\u{1f600}".repeat(1001))).is_err());
        assert!(Message::read(&form("  \n ".into())).is_err());
        assert!(Message::read(&json!({"formValues": {"message": "x", "enableEmbed": true}})).is_err());
        let embed = json!({"formValues": {"enableEmbed": true, "embeddedTitle": "T", "embeddedMessage": "B"}});
        let body = Message::read(&embed).unwrap().json("#0000ff");
        assert_eq!(body["embeds"][0], json!({"title": "T", "description": "B", "color": 255}));
        assert!(body["content"].is_null());
    }
}