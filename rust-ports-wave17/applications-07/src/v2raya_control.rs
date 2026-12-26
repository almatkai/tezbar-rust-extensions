//! v2rayA: whether its proxy runs, and turning it on or off. The work is done by the v2rayA service,
//! which runs anyway; this only asks it. The password goes to the address in the settings alone.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::{Reply, Request};

const SERVICE: &str = "v2rayA";

struct Server {
    base: String,
    token: String,
}

fn request(base: &str, method: reqwest::Method, path: &str) -> Request {
    let request = Request::new(method, format!("{base}{path}")).header("Accept", "application/json");
    if base.starts_with("http:") { request.allow_http() } else { request }
}

fn absent(error: String) -> Fault {
    Fault::setup("V2rayA Not Reached", format!("{error} Check that v2rayA runs, and its address in the extension settings."))
}

fn refused() -> Fault {
    Fault::setup("Authentication Failed", "Check the username and the password in the extension settings.")
}

impl Server {
    async fn sign_in(preferences: &Value) -> Result<Self, Fault> {
        let base = kit::server(preferences, "v2rayaHost", "V2RayA host", "http://127.0.0.1:2017", true)?;
        let (name, password) = (text(preferences, "username"), text(preferences, "password"));
        if name.is_empty() || password.is_empty() {
            return Err(Fault::setup("Not Signed In", "Add your v2rayA username and password in the extension settings."));
        }
        let mut login = request(&base, reqwest::Method::POST, "/api/login");
        login.body = tezbar_port_kit::web::Body::Json(json!({"username": name, "password": password}));
        let reply = login.send().await.map_err(absent)?;
        if matches!(reply.status, 400 | 401 | 403) {
            return Err(refused());
        }
        let answer = kit::judge(reply, SERVICE)?;
        let token = text(&answer["data"], "token");
        // The token goes into a header, so only visible ASCII is possible.
        if answer["code"] != "SUCCESS" || token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(refused());
        }
        Ok(Self { base, token: token.to_owned() })
    }

    async fn running(&self) -> Result<bool, Fault> {
        let ask = || request(&self.base, reqwest::Method::GET, "/api/touch").header("Authorization", self.token.as_str());
        let answer = kit::judge(kit::read(ask).await.map_err(absent)?, SERVICE)?;
        if !answer["data"].is_object() {
            return Err(kit::unreadable(SERVICE));
        }
        Ok(answer["data"]["running"] == true)
    }

    /// Asked once. Whether it happened is read from the service afterwards.
    async fn turn(&self, on: bool) -> Result<(), Fault> {
        let method = if on { reqwest::Method::POST } else { reqwest::Method::DELETE };
        let title = if on { "Failed to Start the Connection" } else { "Failed to Stop the Connection" };
        // The service waits for its core before it answers.
        let sent = request(&self.base, method, "/api/v2ray").header("Authorization", self.token.as_str()).timeout(30).send().await;
        let reply: Reply = sent.map_err(|_| Fault::titled(title, "v2rayA did not answer. It may have done it anyway: check the status."))?;
        let answer = reply.json().unwrap_or_default();
        if reply.ok() && answer["code"] == "SUCCESS" {
            return Ok(());
        }
        let said = tezbar_port_kit::ui::clean_line(&text(&answer, "message").replace(&self.token, "[hidden]"), 300);
        Err(Fault::titled(title, if said.is_empty() { format!("v2rayA answered with HTTP {}.", reply.status) } else { said }))
    }
}

async fn run(command: &str, preferences: &Value) -> Result<&'static str, Fault> {
    let server = Server::sign_in(preferences).await?;
    let mut running = server.running().await?;
    if command == "toggle" {
        server.turn(!running).await?;
        running = server.running().await?;
    }
    Ok(if running { "V2rayA Connected" } else { "V2rayA Disconnected" })
}

pub async fn handle(_ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(run(command, &payload["preferences"]).await?))
}
