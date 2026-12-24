//! Opens the door through a Ring Intercom.
//!
//! An unlock always asks first and is sent exactly once. When Ring does not answer, the message
//! says that the door may be open, and nothing is repeated.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    secrets,
    tokens::{self, Account, Session},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};
use tokio::sync::Mutex;

const SERVICE: &str = "Ring";
const TOKEN: &str = "https://oauth.ring.com/oauth/token";
const CLIENT: &str = "ring_official_android";
const AGENT: &str = "android:com.ringapp";
const STORE: &str = "intercom";
const LOW_BATTERY: f64 = 20.0;
const ACCOUNT: Account = Account { vault: "ring", service: SERVICE, renew };

fn renew(saved: &Value) -> Request {
    let form = [("grant_type", "refresh_token"), ("refresh_token", text(saved, "refresh")), ("client_id", CLIENT), ("scope", "client")];
    Request::new(Method::POST, TOKEN)
        .header("User-Agent", AGENT)
        .header("2fa-Support", "true")
        .body(Body::Form(form.map(|(name, value)| (name.into(), value.into())).into()))
}

// ---------------------------------------------------------------- intercoms

#[derive(Clone, Debug, PartialEq)]
struct Intercom {
    id: String,
    name: String,
    online: Option<bool>,
    battery: Option<f64>,
}

fn battery(device: &Value) -> Option<f64> {
    // Some devices report volts here; only a percentage is shown.
    let percent = |value: &Value| kit::number(value).filter(|n| (0.0..=100.0).contains(n));
    [&device["battery_life"], &device["battery_life_2"]]
        .into_iter()
        .filter_map(percent)
        .min_by(f64::total_cmp)
        .or_else(|| percent(&device["health"]["battery_percentage"]))
}

fn intercoms(devices: &Value) -> Vec<Intercom> {
    kit::array(&devices["other"])
        .iter()
        .filter(|device| ["intercom_handset_audio", "intercom_handset_video"].contains(&text(device, "kind")))
        .filter_map(|device| {
            let id = kit::id(&device["id"]);
            let name = kit::show(&device["description"]);
            // The ID becomes part of the address of the unlock request.
            let valid = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
            valid.then(|| Intercom {
                name: if name.is_empty() { format!("Intercom {id}") } else { name },
                online: match text(&device["alerts"], "connection") { "online" => Some(true), "offline" => Some(false), _ => None },
                battery: battery(device),
                id,
            })
        })
        .take(kit::ROWS)
        .collect()
}

#[derive(Debug, PartialEq)]
enum Choice {
    Open(Intercom),
    /// The user has to choose; never guess a door.
    Ask(&'static str),
    Nothing,
}

fn choose(all: Vec<Intercom>, default: &str) -> Choice {
    if all.is_empty() {
        return Choice::Nothing;
    }
    if !default.is_empty() {
        return all.into_iter().find(|intercom| intercom.id == default).map_or(Choice::Ask("default-missing"), Choice::Open);
    }
    match <[Intercom; 1]>::try_from(all) {
        Ok([only]) => Choice::Open(only),
        Err(_) => Choice::Ask("no-default"),
    }
}

async fn find(session: &mut Session<'_>) -> Result<Vec<Intercom>, Fault> {
    let devices = session
        .read(|token| Request::get("https://api.ring.com/clients_api/ring_devices").header("User-Agent", AGENT).bearer(token))
        .await?;
    Ok(intercoms(&devices))
}

async fn default_id(ctx: &ExtensionContext) -> Result<String, String> {
    Ok(text(&sdk::read_store(ctx, STORE).await?, "default").to_owned())
}

/// Asks, then sends the unlock once. `Ok(false)` means the user said no.
async fn unlock(ctx: &ExtensionContext, token: &str, id: &str, name: &str) -> Result<bool, Fault> {
    static BUSY: Mutex<()> = Mutex::const_new(());
    let Ok(_one) = BUSY.try_lock() else {
        return Err(Fault::titled("Already Unlocking", "Wait for the first unlock to finish."));
    };
    if !kit::confirm(ctx, &format!("Unlock “{name}”?"), "The door opens for anyone standing in front of it.", "Unlock Door").await? {
        return Ok(false);
    }
    let body = json!({"command_name": "device_rpc", "request": {"jsonrpc": "2.0", "method": "unlock_door", "params": {
        "door_id": 0, "issue_time": chrono::Utc::now().timestamp_millis(), "origin": "user", "user_id": "0"}}});
    let reply = Request::new(Method::PUT, format!("https://api.ring.com/commands/v1/devices/{id}/device_rpc"))
        .header("User-Agent", AGENT)
        .bearer(token)
        .body(Body::Json(body))
        .timeout(60)
        .send()
        .await;
    let unsure = || Fault::titled("No Clear Answer From Ring", "The door may have opened. Check it before you try again.");
    let reply = reply.map_err(|_| unsure())?;
    if reply.status >= 500 || reply.status == 408 {
        return Err(unsure());
    }
    if !reply.ok() {
        return Err(Fault::titled("Door Not Unlocked", format!("Ring refused the unlock (HTTP {}).", reply.status)));
    }
    match reply.json() {
        Ok(answer) if !answer["error"].is_null() => {
            let reason = ui::clean_line(text(&answer["error"], "message"), 200);
            Err(Fault::titled("Door Not Unlocked", if reason.is_empty() { "Ring gave no reason.".into() } else { format!("Ring says: {reason}") }))
        }
        _ => Ok(true),
    }
}

/// The command without a view: the default intercom, or the only one.
async fn unlock_default(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let Some(mut session) = Session::open(ctx, ACCOUNT).await? else {
        return Err("You are not signed in to Ring. Run the command Authenticate first.".into());
    };
    let all = find(&mut session).await?;
    match choose(all, &default_id(ctx).await?) {
        Choice::Open(intercom) => {
            let opened = unlock(ctx, &session.token, &intercom.id, &intercom.name).await?;
            Ok(sdk::no_view(&if opened { format!("{} Unlocked", intercom.name) } else { "The door was not unlocked".into() }))
        }
        Choice::Nothing => Err("There is no Ring Intercom on this Ring account.".into()),
        Choice::Ask(reason) => {
            launch(ctx, "select-intercom", json!({"reason": reason})).await?;
            Ok(sdk::no_view(reason_text(reason)))
        }
    }
}

fn reason_text(reason: &str) -> &'static str {
    match reason {
        "default-missing" => "The default intercom is gone. Choose another one.",
        "no-default" => "There are several intercoms. Choose the default one.",
        _ => "",
    }
}

async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> Result<(), String> {
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": context})).await?;
    ui::checked(reply, "Tezbar could not open the command").map(|_| ())
}

// ---------------------------------------------------------------- the list

struct Chooser;

impl App for Chooser {
    fn home(&self, payload: &Value) -> Value {
        json!({"reason": reason_text(text(&payload["launchContext"], "reason"))})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let session = Session::open(ctx, ACCOUNT).await?;
        screen["signedOut"] = json!(session.is_none());
        let Some(mut session) = session else { return Ok(()) };
        screen["rows"] = find(&mut session)
            .await?
            .into_iter()
            .map(|i| json!({"id": i.id, "name": i.name, "online": i.online, "battery": i.battery}))
            .collect();
        screen["default"] = json!(default_id(ctx).await?);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        const TITLE: &str = "Ring Intercoms";
        let refresh = kit::refresh(view);
        let single = |title: &str, message: &str, ids: Vec<String>| Page::new(TITLE, kit::list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({})));
        if screen["signedOut"] == true {
            let sign_in = view.action("Sign In", "authenticate", Value::Null);
            return single("Not Signed In to Ring", "Sign in with your Ring account to see your intercoms.", vec![sign_in, refresh]);
        }
        let rows = kit::array(&screen["rows"]);
        if rows.is_empty() {
            return single("No Ring Intercom Found", "Set up your intercom in the Ring app first.", vec![refresh]);
        }
        let items = rows
            .iter()
            .map(|row| {
                let (id, name) = (text(row, "id"), text(row, "name"));
                let default = screen["default"] == *id;
                let twin = rows.iter().filter(|other| other["name"] == row["name"]).count() > 1;
                let (state, tint) = match row["online"].as_bool() { Some(true) => ("Online", "green"), Some(false) => ("Offline", "red"), None => ("Unknown", "gray") };
                let charge = row["battery"].as_f64().map_or(Value::Null, |percent| {
                    let shown = format!("Battery {percent:.0}%");
                    if percent <= LOW_BATTERY { kit::tag(shown, "red") } else { kit::note(shown) }
                });
                let data = json!({"id": id, "name": name});
                let actions = vec![
                    view.action("Set as Default", "default", data.clone()),
                    refresh.clone(),
                    kit::danger(view, "Unlock Door", "unlock", data),
                ];
                Row {
                    id, title: name, subtitle: &if twin { format!("ID {id}") } else { String::new() }, icon: kit::icon("lock", tint),
                    accessories: vec![if default { kit::tag("Default", "green") } else { Value::Null }, charge, kit::tag(state, tint)],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let reason = text(screen, "reason");
        Page::new(TITLE, kit::list(vec![ui::section(reason, items)], json!({"searchBarPlaceholder": "Filter intercoms"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (text(&data, "id").to_owned(), text(&data, "name").to_owned());
        match verb {
            "authenticate" => {
                launch(ctx, "authenticate", json!({})).await?;
                Ok(After::Stay)
            }
            "default" => {
                let kept = id.clone();
                sdk::update_store(ctx, STORE, move |store| {
                    *store = json!({"default": kept});
                    Ok(())
                })
                .await?;
                screen["default"] = json!(id);
                screen["reason"] = json!("");
                Ok(After::Said("Default Intercom Set".into(), name))
            }
            "unlock" => {
                let Some(session) = Session::open(ctx, ACCOUNT).await? else {
                    return Err(Fault::titled("Signed Out", "Ring no longer accepts the saved sign-in. Refresh to sign in again."));
                };
                Ok(if unlock(ctx, &session.token, &id, &name).await? { After::Said(format!("{name} Unlocked"), String::new()) } else { After::Stay })
            }
            _ => Ok(After::Redraw),
        }
    }
}

// ---------------------------------------------------------------- signing in

/// Between the password and the code. It lives in memory only, and for ten minutes at most.
struct Pending {
    email: String,
    password: String,
    at: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::const_new(None);
const PATIENCE: Duration = Duration::from_secs(600);

#[derive(Debug, PartialEq)]
enum Answer {
    SignedIn,
    /// Ring sent a code; the text says where to look for it.
    Code(String),
    Refused(&'static str, String),
}

fn understand(status: u16, answer: &Value, with_code: bool) -> Answer {
    if !text(answer, "refresh_token").is_empty() {
        return Answer::SignedIn;
    }
    let said = format!("{} {}", text(answer, "error"), text(answer, "error_description")).to_lowercase();
    if status == 429 || said.contains("too many requests") {
        return Answer::Refused("Too Many Attempts", "Ring blocks more attempts for a while. Try again later.".into());
    }
    let state = text(answer, "tsv_state");
    if with_code && (!state.is_empty() || said.contains("code")) {
        return Answer::Refused("Wrong Code", "Ring did not accept this code. Enter the newest one.".into());
    }
    if !state.is_empty() {
        let phone = ui::clean_line(text(answer, "phone"), 40);
        return Answer::Code(match state {
            "totp" => "Enter the code from your authenticator app.".into(),
            "email" => "Ring sent a code to your email address.".into(),
            _ if phone.is_empty() => "Ring sent a code to your phone.".into(),
            _ => format!("Ring sent a code to {phone}."),
        });
    }
    match status {
        500..=599 => Answer::Refused("Service Trouble", format!("Ring has problems at the moment (HTTP {status}). Try again later.")),
        400..=403 => Answer::Refused("Not Signed In", "Check your email address and password.".into()),
        _ => Answer::Refused("Not Signed In", format!("Ring sent no sign-in (HTTP {status}).")),
    }
}

fn is_email(raw: &str) -> bool {
    raw.len() <= 254 && !raw.contains(char::is_whitespace)
        && raw.split_once('@').is_some_and(|(name, site)| !name.is_empty() && !site.contains('@') && site.split('.').count() > 1 && site.split('.').all(|part| !part.is_empty()))
}

async fn log_in(ctx: &ExtensionContext, email: &str, password: &str, code: &str) -> Result<Answer, Fault> {
    let fresh = kit::random_hex(16)?;
    let hardware = secrets::update(ctx, ACCOUNT.vault, move |saved| {
        // Ring knows this computer by the number, so it stays the same.
        if text(saved, "hardware").is_empty() {
            saved["hardware"] = json!(fresh);
        }
        Ok(text(saved, "hardware").to_owned())
    })
    .await?;
    let body = json!({"client_id": CLIENT, "grant_type": "password", "username": email, "password": password, "scope": "client"});
    let mut request = Request::post(TOKEN, body)
        .header("User-Agent", AGENT)
        .header("Hardware_ID", hardware)
        .header("totp-version", "1")
        .header("2fa-Support", "true");
    if !code.is_empty() {
        request = request.header("2fa-Code", code);
    }
    let reply = request.send().await?;
    let parsed = reply.json().unwrap_or_default();
    let answer = understand(reply.status, &parsed, !code.is_empty());
    if answer == Answer::SignedIn {
        tokens::keep(ctx, ACCOUNT, &parsed).await?;
        let email = email.to_owned();
        secrets::update(ctx, ACCOUNT.vault, move |saved| {
            saved["email"] = json!(email);
            Ok(())
        })
        .await?;
    }
    Ok(answer)
}

struct SignIn;

impl App for SignIn {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "account"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "account" {
            let saved = secrets::load(ctx, ACCOUNT.vault).await?;
            screen["email"] = json!(text(&saved, "email"));
            screen["signedIn"] = json!(!text(&saved, "refresh").is_empty());
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "code" {
            let send = view.submit("Sign In", "code", Value::Null);
            let fields = vec![
                kit::describe("Verification", text(screen, "hint")),
                kit::field("TextField", "code", "Code", screen, json!(""), json!({"required": true, "placeholder": "6 digits"})),
            ];
            return Page::new("Enter the Code", kit::form(fields, vec![send]));
        }
        if screen["signedIn"] == true {
            let actions = vec![
                view.action("Choose Intercom", "choose", Value::Null),
                kit::danger(view, "Sign Out", "sign-out", Value::Null),
            ];
            return Page::new("Ring Account", kit::detail("# Signed In to Ring\n\nThe command Unlock Door is ready to use.", &[("Account", text(screen, "email").into())], actions));
        }
        let send = view.submit("Sign In", "login", Value::Null);
        let fields = vec![
            kit::describe("Ring Account", "The password goes only to Ring and is not saved. The sign-in that Ring returns is kept encrypted."),
            kit::field("TextField", "email", "Email", screen, screen["email"].clone(), json!({"required": true})),
            kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"required": true})),
        ];
        Page::new("Sign In to Ring", kit::form(fields, vec![send]))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        match verb {
            "login" => {
                let (email, password) = (text(form, "email").trim().to_owned(), text(form, "password").to_owned());
                let mut errors = vec![];
                if !is_email(&email) {
                    errors.push(("email", "Enter your email address".to_owned()));
                }
                if password.is_empty() {
                    errors.push(("password", "Enter your password".to_owned()));
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                match log_in(ctx, &email, &password, "").await? {
                    Answer::SignedIn => Ok(After::Changed("Signed In to Ring".into(), String::new())),
                    Answer::Refused(title, message) => Err(Fault::titled(title, message)),
                    Answer::Code(hint) => {
                        *PENDING.lock().await = Some(Pending { email, password, at: Instant::now() });
                        Ok(After::Push(json!({"kind": "code", "hint": hint})))
                    }
                }
            }
            "code" => {
                let code: String = text(form, "code").chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
                if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(kit::invalid(screen, payload, &[("code", "The code has 6 digits".into())]));
                }
                let mut pending = PENDING.lock().await;
                let Some(waiting) = pending.as_ref().filter(|p| p.at.elapsed() < PATIENCE) else {
                    *pending = None;
                    return Err(Fault::titled("Start Again", "This sign-in took too long. Go back and enter your password again."));
                };
                match log_in(ctx, &waiting.email, &waiting.password, &code).await? {
                    Answer::SignedIn => {
                        *pending = None;
                        Ok(After::Done("Signed In to Ring".into(), String::new()))
                    }
                    Answer::Refused(title, message) => Err(Fault::titled(title, message)),
                    Answer::Code(_) => Err(Fault::titled("Wrong Code", "Ring asks for a new code.")),
                }
            }
            "choose" => {
                launch(ctx, "select-intercom", json!({})).await?;
                Ok(After::Stay)
            }
            "sign-out" => {
                if !kit::confirm(ctx, "Sign Out of Ring?", "The saved sign-in is removed from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                tokens::forget(ctx, ACCOUNT).await?;
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "unlock" if op == "extension:run-command" => unlock_default(ctx).await.map_err(|fault| match fault.title.as_str() {
            "Something Went Wrong" => fault.message,
            title => format!("{title}. {}", fault.message),
        }),
        "unlock" => Ok(sdk::unchanged()),
        "select-intercom" => kit::serve(&Chooser, ctx, op, payload, state).await,
        _ => {
            if op == "extension:dispose-session" {
                *PENDING.lock().await = None;
            }
            kit::serve(&SignIn, ctx, op, payload, state).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intercom(id: &str) -> Intercom {
        Intercom { id: id.into(), name: "Дверь".into(), online: None, battery: None }
    }

    #[test]
    fn only_intercoms_are_listed() {
        let found = intercoms(&json!({"other": [
            {"id": 7, "kind": "intercom_handset_audio", "description": "Дом 🚪", "alerts": {"connection": "online"}, "battery_life": "81", "battery_life_2": 43},
            {"id": 8, "kind": "intercom_handset_video", "battery_life": 4003, "health": {"battery_percentage": 12}},
            {"id": "../x", "kind": "intercom_handset_video"}, {"id": 9, "kind": "doorbell"}]}));
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].name.as_str(), found[0].online, found[0].battery), ("Дом 🚪", Some(true), Some(43.0)));
        assert_eq!((found[1].name.as_str(), found[1].online, found[1].battery), ("Intercom 8", None, Some(12.0)));
        assert!(intercoms(&json!([1])).is_empty());
    }

    #[test]
    fn a_door_is_never_guessed() {
        assert_eq!(choose(vec![], "1"), Choice::Nothing);
        assert_eq!(choose(vec![intercom("1")], ""), Choice::Open(intercom("1")));
        assert_eq!(choose(vec![intercom("1")], "2"), Choice::Ask("default-missing"));
        assert_eq!(choose(vec![intercom("1"), intercom("2")], ""), Choice::Ask("no-default"));
        assert_eq!(choose(vec![intercom("1"), intercom("2")], "2"), Choice::Open(intercom("2")));
    }

    #[test]
    fn answers_to_a_password() {
        assert_eq!(understand(200, &json!({"refresh_token": "r"}), false), Answer::SignedIn);
        assert_eq!(understand(412, &json!({"tsv_state": "sms", "phone": "+1xx55"}), false), Answer::Code("Ring sent a code to +1xx55.".into()));
        for (status, answer, code, title) in [
            (401, json!({"error": "access_denied"}), false, "Not Signed In"),
            (400, json!({"error": "Verification Code is invalid or expired"}), true, "Wrong Code"),
            (412, json!({"tsv_state": "sms"}), true, "Wrong Code"),
            (429, json!(null), false, "Too Many Attempts"),
            (503, json!("x"), true, "Service Trouble"),
        ] {
            assert!(matches!(understand(status, &answer, code), Answer::Refused(said, _) if said == title), "{status}");
        }
    }

    #[test]
    fn email_addresses() {
        assert!(is_email("a.b@example.co") && is_email("почта@пример.рф"));
        for bad in ["", "a", "a@b", "@b.c", "a@b.", "a b@c.d", "a@b@c.d"] {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
