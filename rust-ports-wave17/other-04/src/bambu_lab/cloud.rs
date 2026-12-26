//! Signing in to a Bambu Lab account and asking for its printers.
//! The password is sent once and never kept; the token goes into the protected storage.
use crate::kit::{self, Fault};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub region: String,
    /// The name for the message server, `u_` and a number.
    pub username: String,
    pub token: String,
    pub email: String,
}

impl Session {
    pub fn read(username: &str, saved: &Value) -> Option<Self> {
        let word = |name: &str| kit::text(saved, name).to_owned();
        (!word("token").is_empty()).then(|| Self { region: region(&word("region")).into(), username: username.into(), token: word("token"), email: word("email") })
    }

    pub fn json(&self) -> Value {
        json!({"region": self.region, "token": self.token, "email": self.email})
    }

    pub fn server(&self) -> &'static str {
        if self.region == "china" { "cn.mqtt.bambulab.com" } else { "us.mqtt.bambulab.com" }
    }
}

pub fn region(raw: &str) -> &'static str {
    if raw == "china" { "china" } else { "global" }
}

async fn ask(region: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Result<(u16, Value), Fault> {
    let url = format!("https://api.bambulab.{}{path}", if region == "china" { "cn" } else { "com" });
    let mut request = match body {
        Some(body) => web::Request::post(url, body),
        None => web::Request::get(url),
    };
    if let Some(token) = token {
        request = request.bearer(token);
    }
    let reply = request.send().await?;
    // Errors of the servers in front of the service are web pages.
    Ok((reply.status, reply.json().unwrap_or_default()))
}

fn refused(status: u16, data: &Value, otherwise: &str) -> Fault {
    let said = kit::show(&data["error"]);
    let message = match status {
        400 if !said.is_empty() => format!("Bambu Cloud says: {said}"),
        403 | 429 => format!("Bambu Cloud refused the request (HTTP {status}). It blocks many tries in a row; wait a while."),
        500..=599 => format!("Bambu Cloud has problems at the moment (HTTP {status}). Try again later."),
        _ => format!("{otherwise} (HTTP {status})."),
    };
    Fault { status, ..Fault::titled("Could Not Sign In", message) }
}

/// The user name inside a token, when the token has one.
fn username(token: &str) -> Option<String> {
    let parts: Vec<&str> = token.split('.').collect();
    let [_, payload, _] = parts[..] else { return None };
    let payload = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let payload: Value = serde_json::from_slice(&payload).ok()?;
    payload["username"].as_str().filter(|name| fits(name)).map(str::to_owned)
}

fn fits(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

async fn finish(region: &str, data: &Value, email: &str) -> Result<Session, Fault> {
    let token = kit::text(data, "accessToken");
    if token.is_empty() || token.len() > 16_000 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(kit::unreadable("Bambu Cloud"));
    }
    let name = match username(token) {
        Some(name) => name,
        None => {
            let (_, about) = ask(region, "/v1/design-user-service/my/preference", None, Some(token)).await?;
            Some(format!("u_{}", kit::show(&about["uid"]))).filter(|name| name != "u_" && fits(name)).ok_or_else(|| Fault::titled("Could Not Sign In", "Bambu Cloud did not say which account this is."))?
        }
    };
    Ok(Session { region: region.into(), username: name, token: token.into(), email: ui::clean_line(email, 200) })
}

async fn send_code(region: &str, email: &str) -> Result<(), Fault> {
    let (status, data) = ask(region, "/v1/user-service/user/sendemail/code", Some(json!({"email": email, "type": "codeLogin"})), None).await?;
    if status == 200 { Ok(()) } else { Err(refused(status, &data, "Bambu Cloud could not send a code")) }
}

/// Signs in with a password. `None` when a code is now on its way to the mail address, which is
/// also how accounts without a password sign in.
pub async fn sign_in(region: &str, email: &str, password: &str) -> Result<Option<Session>, Fault> {
    if password.is_empty() {
        return send_code(region, email).await.map(|()| None);
    }
    let (status, data) = ask(region, "/v1/user-service/user/login", Some(json!({"account": email, "password": password, "apiError": ""})), None).await?;
    if status != 200 {
        return Err(refused(status, &data, "Bambu Cloud refused the email address or the password"));
    }
    if !kit::text(&data, "accessToken").is_empty() {
        return finish(region, &data, email).await.map(Some);
    }
    match kit::text(&data, "loginType") {
        "verifyCode" | "tfa" => send_code(region, email).await.map(|()| None),
        _ => Err(Fault::titled("Could Not Sign In", "Bambu Cloud wants a way of signing in that this extension does not know.")),
    }
}

pub async fn sign_in_with_code(region: &str, email: &str, code: &str) -> Result<Session, Fault> {
    let (status, data) = ask(region, "/v1/user-service/user/login", Some(json!({"account": email, "code": code})), None).await?;
    match (status, data["code"].as_i64()) {
        (200, _) => finish(region, &data, email).await,
        (400, Some(1)) => {
            send_code(region, email).await?;
            Err(Fault::titled("The Code Is Too Old", "A new one is on its way to your mail address."))
        }
        (400, Some(2)) => Err(Fault::titled("Wrong Code", "Check the code in the message from Bambu Lab.")),
        _ => Err(refused(status, &data, "Bambu Cloud refused the code")),
    }
}

/// The printers of an account: serial number, title.
pub async fn printers(session: &Session) -> Result<Vec<(String, String, String)>, Fault> {
    let (status, data) = ask(&session.region, "/v1/iot-service/api/user/bind", None, Some(&session.token)).await?;
    if matches!(status, 401 | 403) {
        return Err(Fault::titled("Signed Out", "Bambu Cloud no longer accepts this sign-in. Sign out, then sign in again."));
    }
    if status != 200 {
        return Err(kit::refused(status, "Bambu Cloud"));
    }
    let devices = data["devices"].as_array().ok_or_else(|| kit::unreadable("Bambu Cloud"))?;
    let read = |one: &Value| {
        let (serial, name) = (super::serial(kit::text(one, "dev_id"))?, kit::show(&one["name"]));
        let mut title = if name.is_empty() { serial.clone() } else { name.clone() };
        let model = kit::show(&one["dev_product_name"]);
        if !model.is_empty() {
            title.push_str(&format!(" ({model})"));
        }
        if one["online"] == false {
            title.push_str(", offline");
        }
        Some((serial, name, title))
    };
    Ok(devices.iter().filter_map(read).take(100).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_may_name_its_account() {
        let token = |payload: &str| format!("h.{}.s", URL_SAFE_NO_PAD.encode(payload));
        assert_eq!(username(&token("{\"username\":\"u_123\"}")).as_deref(), Some("u_123"));
        for other in [token("{\"username\":\"a b\"}"), token("{}"), token("junk"), "a.b".into(), "..".into(), String::new()] {
            assert_eq!(username(&other), None, "{other}");
        }
    }

    #[test]
    fn sessions_come_back_from_the_storage() {
        let session = Session { region: "china".into(), username: "u_1".into(), token: "t".into(), email: "a@example.com".into() };
        assert_eq!(Session::read("u_1", &session.json()), Some(session.clone()));
        assert_eq!((session.server(), Session::read("u_1", &json!({}))), ("cn.mqtt.bambulab.com", None));
        assert!(!refused(502, &json!({"error": "x"}), "No").message.contains('x'));
    }
}
