//! Shares a secret as an encrypted link of a Whisper server, and opens such links.
//!
//! The text is encrypted here with AES-256-GCM. The server gets the nonce, the encrypted text and
//! the tag in one piece; the key stays behind the `#` of the link, which no request contains. The
//! key must not get into errors either, so nothing here repeats a link that was typed.
use crate::kit::{self, text, After, App, Fact, Fault, Pairs, Row, View};
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{
    alphabet,
    engine::{general_purpose::GeneralPurposeConfig, DecodePaddingMode, GeneralPurpose},
    Engine,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Reply, Request},
};
use url::Url;

const SERVICE: &str = "The Whisper server";
const HOSTED: &str = "https://whisper.quentinvedrenne.com";
const KEY: usize = 32;
const NONCE: usize = 12;
const TAG: usize = 16;
/// The server takes no larger payload. The nonce and the tag count as well.
const LARGEST: usize = 64 * 1024;
/// Value, title, seconds, words.
const TIMES: [(&str, &str, i64, &str); 4] = [("30m", "30 Minutes", 1800, "30 minutes"), ("1h", "1 Hour", 3600, "1 hour"), ("24h", "24 Hours", 86_400, "24 hours"), ("7d", "7 Days", 604_800, "7 days")];
const GONE: &str = "This secret has expired, was already viewed, or never existed.";
const KEYLESS: &str = "The secret is end-to-end encrypted, but the key at the end of the link (#k=…) is missing. Ask the sender for the whole link. Nothing was fetched, so the link still works.";
const MOST_ENTRIES: u64 = 50;
const MOST_SECTIONS: usize = 20;

struct Whisper;

/// Base64 for addresses. Padding and loose last bits are accepted, as in the original.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_encode_padding(false).with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true),
);

// ---------------------------------------------------------------- the format

/// The payload for the server. `raw` is a new key followed by a new nonce.
fn seal(secret: &str, raw: &[u8]) -> Result<String, String> {
    let failed = || "The secret could not be encrypted".to_owned();
    let (key, nonce) = raw.split_at_checked(KEY).filter(|(_, nonce)| nonce.len() == NONCE).ok_or_else(failed)?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| failed())?;
    let mut payload = nonce.to_vec();
    payload.extend(cipher.encrypt(Nonce::from_slice(nonce), secret.as_bytes()).map_err(|_| failed())?);
    Ok(BASE64.encode(payload))
}

fn unseal(key: &str, payload: &str) -> Result<String, String> {
    let key = BASE64.decode(key.trim()).ok().filter(|key| key.len() == KEY).ok_or("The key in this link is damaged.")?;
    let payload = BASE64.decode(payload.trim()).ok().filter(|payload| payload.len() > NONCE).ok_or("The server sent a damaged secret.")?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "The key in this link is damaged.")?;
    let (nonce, sealed) = payload.split_at(NONCE);
    let open = cipher.decrypt(Nonce::from_slice(nonce), sealed).map_err(|_| "The key in the link does not belong to this secret.")?;
    Ok(String::from_utf8_lossy(&open).into_owned())
}

// ---------------------------------------------------------------- servers and links

/// The configured server, without slashes at the end.
fn server(preferences: &Value) -> Result<String, Fault> {
    let base = kit::setting(preferences, "serverUrl").unwrap_or(HOSTED).trim_end_matches('/');
    if web::safe_link(base).is_none() || base.contains(['?', '#']) {
        return Err(Fault::setup("Server Address Not Usable", "The address of the Whisper server in the extension settings must look like https://whisper.example.com."));
    }
    Ok(base.to_owned())
}

fn request(method_url: Request, base: &str) -> Request {
    if base.starts_with("http://") { method_url.allow_http() } else { method_url }
}

/// An old secret arrives readable, so it is fetched only over https or from this computer.
fn private(url: &Url) -> Result<(), String> {
    let near = url.host_str().is_some_and(|host| host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1" || host == "[::1]");
    if url.scheme() == "https" || url.scheme() == "http" && near {
        return Ok(());
    }
    Err("This link does not use https, so others could read the secret on its way.".into())
}

struct Link {
    base: String,
    id: String,
    /// Missing on links of old servers, which encrypted the secret themselves.
    key: Option<String>,
}

fn is_id(raw: &str) -> bool {
    raw.len() == 36 && raw.char_indices().all(|(at, c)| if matches!(at, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// Reads a whole link, or only an id on the configured server.
fn parse_link(raw: &str, configured: &str) -> Result<Link, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Paste a Whisper link first.".into());
    }
    if is_id(raw) {
        private(&Url::parse(configured).map_err(|_| "The server address in the settings is not usable.")?)?;
        return Ok(Link { base: configured.to_owned(), id: raw.to_owned(), key: None });
    }
    if raw.len() > 4096 || web::safe_link(raw).is_none() {
        return Err("This does not look like a Whisper link.".into());
    }
    let url = Url::parse(raw).map_err(|_| "This does not look like a Whisper link.")?;
    private(&url)?;
    let id = url.query_pairs().find(|(name, _)| name == "shared_secret_id").map(|(_, id)| id.into_owned()).filter(|id| is_id(id));
    let id = id.ok_or("This link does not name a secret.")?;
    let key = url.fragment().and_then(|part| part.strip_prefix("k=")).filter(|key| !key.is_empty()).map(str::to_owned);
    // A server can live below a path of its host.
    let prefix = url.path().rfind("/get_secret").and_then(|end| url.path().get(..end)).unwrap_or_default();
    Ok(Link { base: format!("{}{prefix}", url.origin().ascii_serialization()), id, key })
}

/// What the server says about a failure, when it says it in plain words.
fn trouble(reply: &Reply) -> Fault {
    let said = ui::clean_line(&reply.text(), 100);
    if matches!(reply.status, 400 | 413 | 422) && !said.is_empty() && !said.starts_with(['<', '{', '[']) {
        return Fault::titled("Refused by the Server", format!("{SERVICE} answered: {said} (HTTP {})", reply.status));
    }
    kit::refused(reply.status, SERVICE)
}

// ---------------------------------------------------------------- making a link

struct Lifetime {
    seconds: i64,
    words: &'static str,
    once: bool,
}

fn lifetime(duration: &str, once: bool) -> Lifetime {
    let (_, _, seconds, words) = TIMES.into_iter().find(|time| time.0 == duration).unwrap_or(TIMES[1]);
    Lifetime { seconds, words, once }
}

impl Lifetime {
    fn configured(preferences: &Value) -> Self {
        lifetime(text(preferences, "defaultDuration"), preferences["defaultSelfDestruct"] != false)
    }

    fn say(&self) -> String {
        format!("It expires in {}{}", self.words, if self.once { " and works only once" } else { " and can be opened more than once" })
    }
}

async fn create(preferences: &Value, secret: &str, life: &Lifetime) -> Result<String, Fault> {
    if secret.trim().is_empty() {
        return Err(Fault::titled("Nothing to Share", "The secret is empty."));
    }
    let size = secret.len() + NONCE + TAG;
    if size > LARGEST {
        return Err(Fault::titled("Secret Too Large", format!("It has {} KB once encrypted. A Whisper server takes at most 64 KB.", size.div_ceil(1024))));
    }
    let base = server(preferences)?;
    let raw = kit::random_bytes(KEY + NONCE)?;
    let body = json!({"payload": seal(secret, &raw)?, "expiration": Utc::now().timestamp() + life.seconds, "self_destruct": life.once});
    let reply = request(Request::post(format!("{base}/v1/ephemeral?source=raycast"), body), &base).limit(64 * 1024).send().await?;
    match reply.status {
        201 => {}
        404 | 405 => return Err(Fault::setup("Server Too Old", "This server cannot keep end-to-end encrypted secrets; it needs Whisper 1.3 or newer. Update it, or choose another server in the extension settings.")),
        _ => return Err(trouble(&reply)),
    }
    let answer = reply.json().unwrap_or_default();
    let id = text(&answer, "id");
    if id.is_empty() || id.len() > 200 {
        return Err(kit::unreadable(SERVICE));
    }
    Ok(format!("{base}/get_secret?shared_secret_id={}#k={}", sdk::encode_component(id), BASE64.encode(raw.get(..KEY).unwrap_or_default())))
}

/// The commands without a window: make the link and put it on the clipboard.
async fn quick(ctx: &ExtensionContext, preferences: &Value, secret: &str) -> CoreResult {
    let life = Lifetime::configured(preferences);
    let link = create(preferences, secret, &life).await?;
    kit::copy_text(ctx, &link).await.map_err(|_| "The link was made, but the clipboard could not be written. Nobody has the link, so run the command again.")?;
    Ok(sdk::no_view(&format!("Link copied. {}.", life.say())))
}

fn given(reply: &Value) -> &str {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default()
}

/// The selected text, or else the text on the clipboard.
async fn selected(ctx: &ExtensionContext) -> Result<String, String> {
    // Without a selection some systems answer with an error.
    let selection = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    if !given(&selection).trim().is_empty() {
        return Ok(given(&selection).to_owned());
    }
    let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
    if given(&copied).trim().is_empty() {
        return Err("Nothing to share. Select some text or copy it first.".into());
    }
    Ok(given(&copied).to_owned())
}

// ---------------------------------------------------------------- several values in one secret

#[derive(Deserialize)]
#[serde(untagged)]
enum Part {
    Text(String),
    Section(Pairs<String>),
}

/// The names and values of a secret with several values, or `None` for any other text.
fn values(secret: &str) -> Option<Vec<(String, String)>> {
    let Pairs(parts) = serde_json::from_str::<Pairs<Part>>(secret).ok()?;
    let mut rows = vec![];
    for (name, part) in parts {
        match part {
            Part::Text(value) => rows.push((name, value)),
            Part::Section(Pairs(inner)) => rows.extend(inner.into_iter().map(|(key, value)| (format!("{name} › {key}"), value))),
        }
    }
    (!rows.is_empty()).then_some(rows)
}

type Filled = Vec<(String, String)>;

/// The entries in which both fields are filled, and the first name that comes twice.
fn filled(rows: &[(String, String)]) -> (Filled, Option<String>) {
    let (mut kept, mut twice): (Filled, _) = (vec![], None);
    for (name, value) in rows {
        let name = name.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        if kept.iter().any(|(known, _)| known == name) {
            twice = twice.or_else(|| Some(name.to_owned()));
        } else {
            kept.push((name.to_owned(), value.clone()));
        }
    }
    (kept, twice)
}

/// JSON in the order of the form. The web page and the other clients read the same shape.
fn combine(rows: &[(String, String)], sections: &[(String, Filled)]) -> Result<String, String> {
    let quoted = |text: &str| json!(text).to_string();
    let object = |pairs: &[(String, String)]| pairs.iter().map(|(name, value)| format!("{}:{}", quoted(name), quoted(value))).collect::<Vec<_>>();
    let (top, twice) = filled(rows);
    if let Some(name) = twice {
        return Err(format!("The key \"{name}\" is there twice."));
    }
    let mut parts = object(&top);
    let mut names: Vec<&str> = top.iter().map(|(name, _)| name.as_str()).collect();
    for (name, rows) in sections {
        let (name, (inner, twice)) = (name.trim(), filled(rows));
        if name.is_empty() && inner.is_empty() {
            continue;
        }
        if name.is_empty() {
            return Err("Give every section a name, or remove the empty one.".into());
        }
        if names.contains(&name) {
            return Err(format!("The name \"{name}\" is used twice. A section cannot be called like a key or another section."));
        }
        if let Some(key) = twice {
            return Err(format!("The key \"{key}\" is there twice in the section \"{name}\"."));
        }
        if !inner.is_empty() {
            names.push(name);
            parts.push(format!("{}:{{{}}}", quoted(name), object(&inner).join(",")));
        }
    }
    if parts.is_empty() {
        return Err("Fill in at least one key with its value.".into());
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

/// Reads the fields as they were typed, without tidying them: spaces can belong to a password.
fn typed_values(payload: &Value, screen: &Value) -> Result<String, String> {
    let given = &payload["formValues"];
    let rows = |prefix: String, count: u64| -> Filled { (0..count).map(|n| (text(given, &format!("{prefix}{n}-key")).to_owned(), text(given, &format!("{prefix}{n}-value")).to_owned())).collect() };
    let sections: Vec<(String, Filled)> = kit::array(&screen["sections"]).iter().enumerate().map(|(at, count)| (text(given, &format!("section-{at}-name")).to_owned(), rows(format!("s{at}-r"), number(count)))).collect();
    combine(&rows("row-".into(), number(&screen["entries"])), &sections)
}

// ---------------------------------------------------------------- the screens

fn dots(text: &str, most: usize) -> String {
    "•".repeat(text.chars().count().min(most))
}

fn create_form(screen: &Value, view: &mut View) -> (String, Value) {
    let several = screen["mode"] == "multivalue";
    let sections = kit::array(&screen["sections"]);
    let mut actions = vec![view.submit("Create Secret", "create", Value::Null)];
    let modes = json!([["freeform", "Free Form"], ["multivalue", "Multiple Values"]]);
    let callback = kit::live(view, "mode", "mode", Value::Null);
    let mut fields = vec![kit::field("Dropdown", "mode", "Input Mode", screen, Value::Null, json!({"options": modes, "value": screen["mode"], "actionId": callback}))];
    let plain = |id: String, title: String, hint: &str| kit::field("TextField", &id, &title, screen, json!(""), json!({"placeholder": hint}));
    let hidden = |id: String, title: String| kit::field("PasswordField", &id, &title, screen, json!(""), json!({"placeholder": "Value"}));
    if several {
        let mut add = |title: &str, verb: &str, modifiers: &[&str], key: &str| {
            actions.push(view.action(title, verb, Value::Null));
            kit::shortcut(view, modifiers, key);
        };
        add("Add Entry", "add-entry", &["cmd"], "n");
        add("Add Section", "add-section", &["cmd", "shift"], "n");
        if number(&screen["entries"]) > 1 {
            add("Remove Last Entry", "remove-entry", &["cmd"], "backspace");
        }
        if !sections.is_empty() {
            add("Add Entry to Last Section", "add-inner", &["cmd", "alt"], "n");
            add("Remove Last Section", "remove-section", &["cmd", "shift"], "backspace");
        }
        fields.push(kit::describe("Entries", "The action menu adds and removes entries and sections. Empty entries are left out."));
        for n in 0..number(&screen["entries"]) {
            fields.push(plain(format!("row-{n}-key"), format!("Key {}", n + 1), "Key"));
            fields.push(hidden(format!("row-{n}-value"), format!("Value {}", n + 1)));
        }
        for (at, count) in sections.iter().enumerate() {
            fields.push(ui::node("Form.Separator", json!({}), vec![]));
            fields.push(plain(format!("section-{at}-name"), format!("Section {}", at + 1), "Name, for example database"));
            for n in 0..number(count) {
                fields.push(plain(format!("s{at}-r{n}-key"), format!("↳ Key {}", n + 1), "Key"));
                fields.push(hidden(format!("s{at}-r{n}-value"), format!("↳ Value {}", n + 1)));
            }
        }
    } else {
        fields.push(kit::field("TextArea", "secret", "Secret", screen, json!(""), json!({"placeholder": "Password, API key, note…"})));
    }
    let times: Vec<Value> = TIMES.iter().map(|time| json!([time.0, time.1])).collect();
    fields.push(kit::field("Dropdown", "duration", "Expires In", screen, screen["duration"].clone(), json!({"options": times})));
    fields.push(kit::field("Checkbox", "selfDestruct", "Self-Destruct", screen, screen["once"].clone(), json!({"label": "Delete after the first view"})));
    ("Create Secret".into(), kit::form(fields, actions))
}

fn revealed_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (secret, open) = (text(screen, "secret"), screen["open"] == true);
    let note = if screen["once"] == true { "The link no longer works. Copy what you need before you close this." } else { "The link still works until it expires." };
    let mut toggle = |many: bool| {
        let id = view.action(if many { if open { "Hide Values" } else { "Show Values" } } else if open { "Hide Secret" } else { "Show Secret" }, "toggle", Value::Null);
        kit::shortcut(view, &["cmd"], "h");
        id
    };
    let Some(rows) = values(secret) else {
        let toggle = toggle(false);
        let shown = if open { secret.to_owned() } else { dots(secret, 32) };
        let body = format!("## Your Secret\n\n{}\n{}", kit::code_block("", &shown), ui::escape_markdown(note));
        let sealed = if screen["sealed"] == true { ("End-to-end, decrypted here", "green") } else { ("By the server (old kind)", "orange") };
        let facts = vec![
            Fact::Tags("Encryption", vec![(sealed.0.into(), sealed.1)]),
            Fact::Label("Self-Destruct", if screen["once"] == true { "Yes, the link is gone now".into() } else { "No".into() }),
            Fact::Label("Size", format!("{} characters", secret.chars().count())),
        ];
        let actions = vec![kit::copy(view, "Copy Secret", secret, "Secret copied"), toggle, view.action("Paste Secret", "paste", secret)];
        return ("Retrieved Secret".into(), kit::detail(&body, facts, actions));
    };
    let toggle = toggle(true);
    let all = kit::copy(view, "Copy All as JSON", secret, "All values copied");
    let rows: Vec<Value> = rows.into_iter().map(|(name, value)| json!([name, value])).collect();
    let (found, more) = kit::visible(screen, &rows, |row| kit::show(&row[0]));
    let mut items = vec![];
    for (at, row) in found.into_iter().enumerate() {
        let value = row[1].as_str().unwrap_or_default();
        let hidden = dots(value, 24);
        let actions = vec![kit::copy(view, "Copy Value", value, "Value copied"), view.action("Paste Value", "paste", value), toggle.clone(), all.clone()];
        items.push(Row { id: &format!("v{at}"), title: &kit::show(&row[0]), subtitle: if open { value } else { &hidden }, icon: kit::icon("🔑", "primaryText"), actions, ..Row::default() }.build());
    }
    let children = if items.is_empty() { vec![kit::nothing("No Such Key", "No key has these words.", &[toggle, all])] } else { vec![ui::section(note, items)] };
    ("Retrieved Secret".into(), kit::list(children, kit::props(screen, "Filter keys", more)))
}

/// Fetches the secret once. On the server this can destroy it, so the request is never repeated.
async fn retrieve(ctx: &ExtensionContext, link: &Link) -> Result<After, Fault> {
    let place = format!("{}/secret/{}", link.base, link.id);
    let reply = kit::read(|| request(Request::get(format!("{place}/meta")), &link.base).limit(64 * 1024)).await?;
    let about = reply.json().unwrap_or_default();
    // A secret that is gone answers 404 with this body; a server without this page has no body.
    if about["exists"].is_boolean() {
        if about["exists"] == false {
            return Err(Fault::titled("Link Not Available", GONE));
        }
        if about["client_encrypted"] == true && link.key.is_none() {
            return Err(Fault::titled("Key Missing", KEYLESS));
        }
        let question = "It can be viewed only once. After you reveal it here, the link stops working for everyone.";
        if about["self_destruct"] == true && !kit::confirm(ctx, "Reveal this secret?", question, "Reveal").await? {
            return Ok(After::Stay);
        }
    } else if !reply.ok() && !matches!(reply.status, 404 | 405) {
        return Err(trouble(&reply));
    } else if link.key.is_none() {
        return Err(Fault::titled("Key Missing", format!("This server cannot say what kind of secret this is. {KEYLESS}")));
    } else {
        let question = "This server cannot say whether the link works only once. If it does, revealing the secret here destroys it for everyone else.";
        if !kit::confirm(ctx, "Reveal this secret?", question, "Reveal").await? {
            return Ok(After::Stay);
        }
    }
    let reply = request(Request::get(format!("{place}?source=raycast")), &link.base).header("Accept", "application/json").limit(512 * 1024).send().await?;
    if reply.status == 404 {
        return Err(Fault::titled("Link Not Available", GONE));
    }
    if !reply.ok() {
        return Err(trouble(&reply));
    }
    let answer = reply.json().unwrap_or_default();
    let Some(secret) = answer["secret"].as_str() else { return Err(kit::unreadable(SERVICE)) };
    let once = answer["self_destruct"] == true;
    if answer["client_encrypted"] != true {
        return Ok(After::Push(json!({"view": "secret", "search": "here", "secret": secret, "once": once, "sealed": false})));
    }
    Ok(After::Push(match unseal(link.key.as_deref().unwrap_or_default(), secret) {
        Ok(open) => json!({"view": "secret", "search": "here", "secret": open, "once": once, "sealed": true}),
        // The server may have deleted it already, so the encrypted text has to stay.
        Err(why) => json!({"view": "sealed", "payload": secret, "once": once, "why": why}),
    }))
}

impl App for Whisper {
    fn home(&self, command: &str, payload: &Value) -> Value {
        if command == "whisper-form" {
            let life = Lifetime::configured(&payload["preferences"]);
            let duration = TIMES.iter().find(|time| time.2 == life.seconds).map_or("1h", |time| time.0);
            return json!({"view": "create", "mode": "freeform", "entries": 1, "sections": [], "duration": duration, "once": life.once});
        }
        json!({"view": "ask"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"] == "ask" && !screen["link"].is_string() {
            // Only a Whisper link is taken from the clipboard; anything else is none of our business.
            let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
            let configured = server(&payload["preferences"]).unwrap_or_else(|_| HOSTED.into());
            let found = given(&copied).trim();
            screen["link"] = json!(if parse_link(found, &configured).is_ok() { found } else { "" });
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "view") {
            "create" => create_form(screen, view),
            "secret" => revealed_page(screen, view),
            "link" => {
                let link = text(screen, "link");
                let body = format!("# The secret link\n\nThe clipboard could not be written, so here is the link. Whoever has it can read the secret.\n\n{}\n{}", kit::code_block("", link), ui::escape_markdown(text(screen, "about")));
                let copy = kit::copy(view, "Copy Link", link, "Link copied");
                ("Secret Link".into(), kit::detail(&body, vec![], vec![copy]))
            }
            "sealed" => {
                let lost = if screen["once"] == true { " The link no longer works, so do not close this before the secret is open." } else { "" };
                let submit = view.submit("Decrypt", "decrypt", Value::Null);
                let copy = kit::copy(view, "Copy Encrypted Text", text(screen, "payload"), "Encrypted text copied");
                let fields = vec![
                    kit::describe("The secret is here, but still encrypted", &format!("{} Ask the sender for the whole link and paste it below.{lost}", text(screen, "why"))),
                    kit::field("TextField", "key", "Link or Key", screen, json!(""), json!({"placeholder": "https://…#k=…"})),
                ];
                ("Could Not Decrypt".into(), kit::form(fields, vec![submit, copy]))
            }
            _ => {
                let submit = view.submit("Retrieve Secret", "retrieve", Value::Null);
                let fields = vec![
                    kit::describe("", "Paste a Whisper link. The secret is decrypted on this computer, and the key in the link is not sent anywhere."),
                    kit::field("TextField", "link", "Whisper Link", screen, screen["link"].clone(), json!({"placeholder": format!("{HOSTED}/get_secret?shared_secret_id=…#k=…")})),
                ];
                ("Retrieve Secret".into(), kit::form(fields, vec![submit]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let given = &payload["formValues"];
        let entries = number(&screen["entries"]);
        let mut sections = kit::array(&screen["sections"]).to_vec();
        match verb {
            "mode" => screen["mode"] = json!(if kit::chosen(payload) == "multivalue" { "multivalue" } else { "freeform" }),
            "add-entry" if entries < MOST_ENTRIES => screen["entries"] = json!(entries + 1),
            "remove-entry" if entries > 1 => screen["entries"] = json!(entries - 1),
            "add-section" if sections.len() < MOST_SECTIONS => sections.push(json!(1)),
            "remove-section" => drop(sections.pop()),
            "add-inner" => {
                if let Some(last) = sections.last_mut().filter(|last| number(last) < MOST_ENTRIES) {
                    *last = json!(number(last) + 1);
                }
            }
            "create" => {
                let secret = if screen["mode"] == "multivalue" { typed_values(payload, screen).map_err(|error| Fault::titled("Check the Form", error))? } else { text(given, "secret").to_owned() };
                let life = lifetime(text(given, "duration"), given["selfDestruct"] == true);
                let link = create(&payload["preferences"], &secret, &life).await?;
                if kit::copy_text(ctx, &link).await.is_err() {
                    return Ok(After::Push(json!({"view": "link", "link": link, "about": format!("{}.", life.say())})));
                }
                return Ok(After::Left(format!("Link copied. {}.", life.say())));
            }
            "retrieve" => {
                let link = server(&payload["preferences"]).map_err(|fault| fault.message).and_then(|configured| parse_link(text(given, "link"), &configured));
                let link = link.map_err(|error| Fault::titled("Check the Link", error))?;
                return retrieve(ctx, &link).await;
            }
            "decrypt" => {
                let typed = text(given, "key").trim();
                let key = typed.rsplit_once("#k=").map_or(typed, |(_, key)| key);
                let open = unseal(key, text(screen, "payload")).map_err(|error| Fault::titled("Still Encrypted", error))?;
                *screen = json!({"view": "secret", "search": "here", "secret": open, "once": screen["once"], "sealed": true});
            }
            "toggle" => screen["open"] = json!(screen["open"] != true),
            "paste" => {
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": data.as_str().unwrap_or_default()})).await;
                reply.and_then(|reply| ui::checked(reply, "")).map_err(|_| Fault::titled("Not Pasted", "Tezbar could not paste. The secret is still here; copy it instead."))?;
                return Ok(After::Stay);
            }
            _ => {}
        }
        if screen["view"] == "create" {
            screen["sections"] = sections.into();
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if !matches!(command, "whisper" | "whisper-selection") {
        return kit::serve(&Whisper, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    if command == "whisper" {
        return quick(ctx, preferences, text(&payload["argumentValues"], "secret")).await;
    }
    quick(ctx, preferences, &selected(ctx).await?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with WebCrypto of Node.js: text, key, nonce and payload.
    const PLAIN: [&str; 4] = [
        "Пароль: 🔐 s3cret\nline two",
        "AQgPFh0kKzI5QEdOVVxjanF4f4aNlJuiqbC3vsXM09o",
        "ZXJ_jJmms8DN2uf0",
        "ZXJ_jJmms8DN2uf0S2axMKZfpy551Ho_-ksTOwvliF8qba6rgE2QXv_7b7ugk1PXIFUYIuxpQj7_0VGfa8M",
    ];
    const SEVERAL: [&str; 4] = [
        r#"{"zulu":"1","alpha":"два","db":{"user":"admin","pass":"p\"w"}}"#,
        "Bw4VHCMqMTg_Rk1UW2JpcHd-hYyTmqGor7a9xMvS2eA",
        "N0RRXmt4hZKfrLnG",
        "N0RRXmt4hZKfrLnGf_nO8Y5PWSYRWyH0aPEescbMfkY0Y4qYvzS1FvWBghc98K9NfS8VD_O-y4QXWbXjEgqRrM0j8sWqU0xUVs47GKwbv8_sdlmnmxGB-RYkNZm_",
    ];
    const ID: &str = "0b9d7e5c-1111-4222-8333-0123456789ab";

    fn pairs(rows: &[(&str, &str)]) -> Filled {
        rows.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
    }

    #[test]
    fn the_format_is_that_of_the_web_page() {
        for [text, key, nonce, payload] in [PLAIN, SEVERAL] {
            assert_eq!(unseal(key, payload).unwrap(), text);
            let raw = [BASE64.decode(key).unwrap(), BASE64.decode(nonce).unwrap()].concat();
            assert_eq!(seal(text, &raw).unwrap(), payload);
        }
    }

    #[test]
    fn damaged_secrets_are_refused_without_repeating_them() {
        let [_, key, _, payload] = PLAIN;
        assert!(unseal(SEVERAL[1], payload).unwrap_err().contains("does not belong"));
        assert!(unseal("AAAA", payload).unwrap_err().contains("damaged"));
        for (key, payload) in [(key, "AAAA"), (key, "ключ"), ("", ""), (key, &payload[..40])] {
            let error = unseal(key, payload).unwrap_err();
            assert!(key.is_empty() || !error.contains(key), "{error}");
        }
        assert!(seal("x", &[0; 20]).is_err());
    }

    #[test]
    fn links_name_a_server_an_id_and_a_key() {
        let read = |raw: &str| parse_link(raw, HOSTED).map(|link| (link.base, link.id, link.key));
        assert_eq!(read(&format!(" https://w.example/get_secret?shared_secret_id={ID}#k=abc ")), Ok(("https://w.example".into(), ID.into(), Some("abc".into()))));
        assert_eq!(read(&format!("https://w.example:8443/a/b/get_secret?shared_secret_id={ID}")), Ok(("https://w.example:8443/a/b".into(), ID.into(), None)));
        assert_eq!(read(ID), Ok((HOSTED.into(), ID.into(), None)));
        assert_eq!(read(&format!("http://localhost:3000/get_secret?shared_secret_id={ID}#k=")), Ok(("http://localhost:3000".into(), ID.into(), None)));
        assert!(read(&format!("http://w.example/get_secret?shared_secret_id={ID}#k=abc")).unwrap_err().contains("https"));
        assert!(parse_link(ID, "http://w.example").is_err());
        for bad in ["", "привет", "https://w.example/get_secret?shared_secret_id=../x#k=abc", "https://w.example/", "javascript:alert(1)", "file:///etc/passwd"] {
            let error = read(bad).unwrap_err();
            assert!(!error.contains("abc"), "{error}");
        }
    }

    #[test]
    fn several_values_keep_their_order() {
        let sections = [("db".to_owned(), pairs(&[("user", "admin"), ("pass", "p\"w")])), ("empty".to_owned(), vec![]), (String::new(), pairs(&[("", "")]))];
        let made = combine(&pairs(&[(" zulu ", "1"), ("skipped", ""), ("alpha", "два")]), &sections).unwrap();
        assert_eq!(made, SEVERAL[0]);
        assert_eq!(values(&made).unwrap(), pairs(&[("zulu", "1"), ("alpha", "два"), ("db › user", "admin"), ("db › pass", "p\"w")]));
        for other in ["", "text", "[1]", "{}", "{\"a\":1}", "{\"a\":{\"b\":{}}}", "{\"a\":{}}", "\"a\""] {
            assert!(values(other).is_none(), "{other}");
        }
        assert!(values(&"{\"a\":".repeat(100_000)).is_none());
    }

    #[test]
    fn wrong_forms_are_explained() {
        let bad = |rows: &[(&str, &str)], sections: &[(String, Filled)]| combine(&pairs(rows), sections).unwrap_err();
        assert!(bad(&[("a", "1"), (" a", "2")], &[]).contains("\"a\" is there twice"));
        assert!(bad(&[("a", "")], &[]).contains("at least one"));
        assert!(bad(&[], &[(" ".into(), pairs(&[("a", "1")]))]).contains("every section"));
        assert!(bad(&[("a", "1")], &[("a".into(), pairs(&[("b", "1")]))]).contains("used twice"));
        assert!(bad(&[], &[("s".into(), pairs(&[("b", "1")])), ("s".into(), pairs(&[("b", "1")]))]).contains("used twice"));
        assert!(bad(&[], &[("s".into(), pairs(&[("b", "1"), ("b", "2")]))]).contains("section \"s\""));
    }

    #[test]
    fn unknown_times_fall_back_to_one_hour() {
        assert_eq!([lifetime("7d", true).seconds, lifetime("", true).seconds, lifetime("30m", false).seconds], [604_800, 3600, 1800]);
        assert_eq!(lifetime("24h", true).say(), "It expires in 24 hours and works only once");
    }
}
