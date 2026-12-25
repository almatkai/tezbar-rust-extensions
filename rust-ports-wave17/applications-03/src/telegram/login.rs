//! Signing in: a QR code that the Telegram app on the phone scans, then the second password if the
//! account has one. The phone may confirm at any time, so a task waits for it.
use super::client::{person, Client, Settings, Trouble, PENDING};
use crate::kit::Fault;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use grammers_crypto::two_factor_auth::{calculate_2fa, check_p_and_g};
use grammers_tl_types as tl;
use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::{json, Value};
use std::{sync::{Arc, Mutex, MutexGuard}, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::sync::mpsc;

/// How long the code is renewed while nobody scans it.
const PATIENCE: Duration = Duration::from_secs(600);

struct Attempt {
    number: u64,
    /// What the screen shows: `{"step": "wait" | "code" | "password" | "done" | "failed", ...}`.
    stage: Value,
    client: Option<Arc<Client>>,
}

static ATTEMPT: Mutex<Attempt> = Mutex::new(Attempt { number: 0, stage: Value::Null, client: None });

fn attempt() -> MutexGuard<'static, Attempt> {
    ATTEMPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn stage() -> Value {
    attempt().stage.clone()
}

/// Shows a new stage, unless a later attempt has replaced this one.
fn show(ctx: &ExtensionContext, number: u64, stage: Value) -> bool {
    {
        let mut attempt = attempt();
        if attempt.number != number {
            return false;
        }
        attempt.stage = stage;
    }
    // Without this the window would change only when the user refreshes it.
    let _ = ctx.invalidate();
    true
}

fn failed(fault: &Fault) -> Value {
    json!({"step": "failed", "title": fault.title, "message": fault.message, "settings": fault.settings})
}

pub fn begin(ctx: &ExtensionContext, settings: Settings) -> Result<(), String> {
    let number = {
        let mut attempt = attempt();
        attempt.number += 1;
        attempt.stage = json!({"step": "wait"});
        attempt.client = None;
        attempt.number
    };
    let own = ctx.clone();
    ctx.spawn(async move {
        if let Err(fault) = follow(&own, settings, number).await {
            show(&own, number, failed(&fault));
        }
    })
}

/// Starts over with the next `begin`, for example after signing out.
pub fn reset() {
    let mut attempt = attempt();
    attempt.number += 1;
    attempt.stage = Value::Null;
    attempt.client = None;
}

async fn follow(ctx: &ExtensionContext, settings: Settings, number: u64) -> Result<(), Fault> {
    let (client, mut news) = Client::fresh(ctx, settings).await?;
    let began = Instant::now();
    let export = tl::functions::auth::ExportLoginToken {
        api_id: client.settings.api_id,
        api_hash: client.settings.api_hash.clone(),
        except_ids: vec![],
    };
    loop {
        let mut answer = client.ask(&export).await;
        // The account may live on another server, which then continues.
        for _ in 0..3 {
            let Ok(tl::enums::auth::LoginToken::MigrateTo(target)) = &answer else { break };
            let import = tl::functions::auth::ImportLoginToken { token: target.token.clone() };
            client.move_home(target.dc_id).await?;
            answer = client.ask(&import).await;
        }
        match answer {
            Ok(tl::enums::auth::LoginToken::Token(token)) => {
                let link = format!("tg://login?token={}", URL_SAFE_NO_PAD.encode(&token.token));
                if !show(ctx, number, json!({"step": "code", "link": link})) {
                    return Ok(());
                }
                if began.elapsed() > PATIENCE {
                    return Err(Fault::titled("Nobody Scanned the Code", "Start again when your phone is at hand."));
                }
                rest(token.expires, &mut news).await;
            }
            Ok(tl::enums::auth::LoginToken::Success(done)) => return finish(ctx, &client, number, done.authorization).await,
            Ok(tl::enums::auth::LoginToken::MigrateTo(_)) => return Err(Trouble::Strange.into()),
            Err(trouble) if trouble.is("SESSION_PASSWORD_NEEDED") => {
                // Kept, so that closing the window now does not mean scanning again.
                client.save(ctx, PENDING).await?;
                let hint = question(&client).await?.hint.unwrap_or_default();
                attempt().client = Some(client);
                show(ctx, number, json!({"step": "password", "hint": ui::clean_line(&hint, 200)}));
                return Ok(());
            }
            // The code was used up or ran out just now; the next round asks for another one.
            Err(trouble) if trouble.is("AUTH_TOKEN_EXPIRED") => {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(trouble) => return Err(trouble.into()),
        }
    }
}

/// Waits until the code runs out or Telegram reports that it was scanned.
async fn rest(expires: i32, news: &mut mpsc::Receiver<()>) {
    // The clock of this computer may be wrong, so the time is kept within what Telegram uses.
    let shortest = if cfg!(feature = "fixture-network") { 1 } else { 10 };
    let left = i64::from(expires).saturating_sub(chrono::Utc::now().timestamp()).clamp(shortest, 30);
    let pause = tokio::time::sleep(Duration::from_secs(left.unsigned_abs()));
    tokio::pin!(pause);
    let mut listening = true;
    loop {
        tokio::select! {
            _ = &mut pause => return,
            change = news.recv(), if listening => match change {
                // Several reports can come at once. One question a second is enough.
                Some(()) => return tokio::time::sleep(Duration::from_secs(1)).await,
                None => listening = false,
            },
        }
    }
}

async fn question(client: &Client) -> Result<tl::types::account::Password, Trouble> {
    let tl::enums::account::Password::Password(question) = client.ask(&tl::functions::account::GetPassword {}).await?;
    Ok(question)
}

fn own_name(user: &tl::enums::User) -> String {
    match user {
        tl::enums::User::User(user) => {
            let name = person(user.first_name.as_deref(), user.last_name.as_deref());
            if name.is_empty() { user.username.clone().unwrap_or_default() } else { name }
        }
        tl::enums::User::Empty(_) => String::new(),
    }
}

async fn finish(ctx: &ExtensionContext, client: &Arc<Client>, number: u64, answer: tl::enums::auth::Authorization) -> Result<(), Fault> {
    let tl::enums::auth::Authorization::Authorization(done) = answer else {
        return Err(Fault::titled("No Account", "Create a Telegram account in the Telegram app first."));
    };
    let name = own_name(&done.user);
    if let Ok(mut known) = client.name.lock() {
        known.clone_from(&name);
    }
    client.adopt(ctx).await?;
    attempt().client = None;
    show(ctx, number, json!({"step": "done", "name": name}));
    Ok(())
}

/// The proof that the password is known, without sending it.
fn prove(question: tl::types::account::Password, password: &str) -> Result<tl::types::InputCheckPasswordSrp, Fault> {
    let odd = || Fault::from("Telegram asked for the password in a way this extension does not know. Update the extension.");
    let Some(tl::enums::PasswordKdfAlgo::Sha256Sha256Pbkdf2Hmacsha512iter100000Sha256ModPow(rule)) = question.current_algo else {
        return Err(odd());
    };
    let (Some(srp_id), Some(srp_b)) = (question.srp_id, question.srp_b) else { return Err(odd()) };
    // Weak numbers would give the password away, so they are refused.
    if !(2..=7).contains(&rule.g) || srp_b.len() > 256 || question.secure_random.len() > 256 || !check_p_and_g(&rule.p, &rule.g) {
        return Err(odd());
    }
    let (m1, a) = calculate_2fa(&rule.salt1, &rule.salt2, &rule.p, &rule.g, srp_b, question.secure_random, password);
    Ok(tl::types::InputCheckPasswordSrp { srp_id, a: a.to_vec(), m1: m1.to_vec() })
}

/// The second password. `Ok(false)` when it is wrong.
pub async fn password(ctx: &ExtensionContext, password: String) -> Result<bool, Fault> {
    let (number, client) = {
        let attempt = attempt();
        (attempt.number, attempt.client.clone())
    };
    let client = client.ok_or_else(|| Fault::titled("Start Again", "This sign-in is no longer active."))?;
    let question = question(&client).await?;
    let proof = tokio::task::spawn_blocking(move || prove(question, &password)).await.map_err(|_| "The password could not be checked")??;
    let answer = client.ask(&tl::functions::auth::CheckPassword { password: tl::enums::InputCheckPasswordSrp::Srp(proof) }).await;
    match answer {
        Ok(answer) => finish(ctx, &client, number, answer).await.map(|()| true),
        Err(trouble) if trouble.is("PASSWORD_HASH_INVALID") => Ok(false),
        Err(trouble) => Err(trouble.into()),
    }
}

/// Who is signed in, asked from Telegram.
pub async fn whoami(client: &Client) -> Result<String, Trouble> {
    let users = client.ask(&tl::functions::users::GetUsers { id: vec![tl::enums::InputUser::UserSelf] }).await?;
    Ok(users.first().map(own_name).unwrap_or_default())
}

/// The QR code as a drawing. White around it, so that it also works on a dark window.
pub fn drawing(link: &str) -> Option<String> {
    let code = QrCode::encode_text(link, QrCodeEcc::Medium).ok()?;
    let size = code.size();
    let mut path = String::new();
    for y in 0..size {
        for x in (0..size).filter(|x| code.get_module(*x, y)) {
            path.push_str(&format!("M{} {}h1v1h-1z", x + 4, y + 4));
        }
    }
    let side = size + 8;
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" width=\"280\" height=\"280\" shape-rendering=\"crispEdges\">\
         <rect width=\"{side}\" height=\"{side}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_drawn() {
        let drawn = drawing("tg://login?token=abc").unwrap();
        assert!(drawn.starts_with("<svg") && drawn.contains("M4 4h1v1h-1z") && !drawn.contains("abc"));
    }

    #[test]
    fn strange_password_rules_are_refused() {
        let rule = |g, p: Vec<u8>| tl::types::PasswordKdfAlgoSha256Sha256Pbkdf2Hmacsha512iter100000Sha256ModPow { salt1: vec![1], salt2: vec![2], g, p };
        let ask = |algo| tl::types::account::Password {
            has_recovery: false,
            has_secure_values: false,
            has_password: true,
            current_algo: algo,
            srp_b: Some(vec![5]),
            srp_id: Some(1),
            hint: None,
            email_unconfirmed_pattern: None,
            new_algo: tl::enums::PasswordKdfAlgo::Unknown,
            new_secure_algo: tl::enums::SecurePasswordKdfAlgo::Unknown,
            secure_random: vec![6],
            pending_reset_date: None,
            login_email_pattern: None,
        };
        assert!(prove(ask(None), "x").is_err());
        for bad in [rule(3, vec![23]), rule(9, vec![255; 256]), rule(3, vec![0; 256])] {
            assert!(prove(ask(Some(bad.into())), "пароль").is_err());
        }
    }
}
