//! The user's Canva designs, read through an integration the user registers with Canva.
//!
//! The browser opens Canva's consent page and ends at the redirect address of that integration.
//! The user pastes that address here, so nothing has to listen on this computer.
use crate::{
    kit::{self, array, show, text, After, App, Fault, View},
    secrets,
};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{safe_link, Body, Reply, Request}};
use tokio::sync::Mutex;

const AUTHORIZE: &str = "https://www.canva.com/api/oauth/authorize";
const TOKEN: &str = "https://api.canva.com/rest/v1/oauth/token";
const DESIGNS: &str = "https://api.canva.com/rest/v1/designs";
const INTEGRATIONS: &str = "https://www.canva.com/developers/integrations";
/// Nothing answers there; the page only carries the code back to the user.
const REDIRECT: &str = "http://127.0.0.1:3917/canva";
const SCOPE: &str = "design:meta:read";
const VAULT: &str = "canva-account";
const MOST: usize = 500;

struct Canva {
    payload: Value,
}

struct Client {
    id: String,
    secret: String,
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The code from what was pasted: the address of the last page, or the code alone.
fn code(raw: &str, state: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 8000 {
        return Err("Paste the address of the page you ended up on".into());
    }
    let Ok(page) = url::Url::parse(raw) else {
        let plain = raw.chars().all(|c| !c.is_whitespace() && !c.is_control());
        return if plain { Ok(raw.to_owned()) } else { Err("Paste the address of the page you ended up on".into()) };
    };
    let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if let Some(error) = value("error") {
        let reason = value("error_description").unwrap_or(error);
        return Err(format!("Canva refused the sign-in: {}", ui::clean_line(&reason, 200)));
    }
    if value("state").as_deref() != Some(state) {
        return Err("This address belongs to another sign-in. Start again.".into());
    }
    value("code").filter(|code| !code.is_empty()).ok_or_else(|| "This address contains no code".into())
}

impl Client {
    fn new(payload: &Value) -> Result<Self, Fault> {
        match (kit::key_from(payload, "oauthClientId"), kit::key_from(payload, "oauthClientSecret")) {
            (Some(id), Some(secret)) => Ok(Self { id, secret }),
            _ => Err(Fault::setup(
                "Set Up Your Canva Integration",
                format!("Create an integration on Canva's developer page. Give it the scope {SCOPE} and the redirect address {REDIRECT}. Then enter its client ID and client secret in the extension settings."),
            )
            .page("Open Canva Integrations", INTEGRATIONS)),
        }
    }

    async fn token(&self, fields: &[(&str, &str)]) -> Result<Reply, String> {
        let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        let basic = STANDARD.encode(format!("{}:{}", self.id, self.secret));
        Request::new(Method::POST, TOKEN).header("Authorization", format!("Basic {basic}")).body(Body::Form(form)).timeout(20).send().await
    }

    /// Saves the answer of a token request. Canva replaces the refresh token on each use, so this
    /// happens before the new access token is used.
    async fn keep(&self, ctx: &ExtensionContext, answer: &Value) -> Result<String, Fault> {
        let access = text(answer, "access_token").to_owned();
        if access.is_empty() {
            return Err(Fault::titled("Sign-In Failed", "Canva sent no access token. Try again."));
        }
        let lifetime = kit::int(&answer["expires_in"]).unwrap_or(3600).clamp(90, 86_400);
        let saved = json!({"client": self.id, "access": access, "refresh": text(answer, "refresh_token"), "until": Utc::now().timestamp() + lifetime - 60});
        secrets::save(ctx, VAULT, saved).await?;
        Ok(access)
    }

    /// A usable token, or `None` when the user has to sign in. `rejected` is one Canva refused.
    async fn access(&self, ctx: &ExtensionContext, rejected: &str) -> Result<Option<String>, Fault> {
        // A refresh token works once, so only one renewal may run.
        static BUSY: Mutex<()> = Mutex::const_new(());
        let _one = BUSY.lock().await;
        let saved = secrets::load(ctx, VAULT).await?;
        let (token, refresh) = (text(&saved, "access"), text(&saved, "refresh"));
        if saved["client"] != self.id {
            return Ok(None);
        }
        if !token.is_empty() && token != rejected && saved["until"].as_i64().is_some_and(|until| until > Utc::now().timestamp()) {
            return Ok(Some(token.to_owned()));
        }
        if refresh.is_empty() {
            return Ok(None);
        }
        let reply = self.token(&[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await?;
        if matches!(reply.status, 400 | 401) {
            secrets::remove(ctx, VAULT).await?;
            return Ok(None);
        }
        self.keep(ctx, &kit::judge(reply, "Canva")?).await.map(Some)
    }
}

fn slim(design: &Value) -> Option<Value> {
    let link = |name: &str| safe_link(text(&design["urls"], name));
    let title = show(&design["title"]);
    let id = text(design, "id");
    (!id.is_empty()).then(|| {
        json!({
            "id": id, "title": if title.is_empty() { "Untitled design" } else { &title },
            "image": kit::picture(&design["thumbnail"]["url"]), "view": link("view_url"), "edit": link("edit_url"),
        })
    })
}

impl Canva {
    /// One page of designs, added to those already there.
    async fn page(&self, ctx: &ExtensionContext, screen: &mut Value, next: &str) -> Result<bool, Fault> {
        let client = Client::new(&self.payload)?;
        let Some(mut token) = client.access(ctx, "").await? else { return Ok(false) };
        let query = [("limit", "50"), ("continuation", next)];
        let url = kit::address(DESIGNS, if next.is_empty() { &query[..1] } else { &query });
        let mut reply = kit::read(|| Request::get(&url).bearer(&token)).await?;
        if reply.status == 401 {
            let Some(renewed) = client.access(ctx, &token).await? else { return Ok(false) };
            token = renewed;
            reply = kit::read(|| Request::get(&url).bearer(&token)).await?;
        }
        if reply.status == 403 {
            return Err(Fault::titled("No Access", format!("Canva refused to list designs. Check that your integration has the scope {SCOPE}, then sign out and in again.")).page("Open Canva Integrations", INTEGRATIONS));
        }
        let answer = kit::judge(reply, "Canva")?;
        if !answer["items"].is_array() {
            return Err(Fault::titled("Unexpected Answer", "Canva sent an answer that could not be read."));
        }
        let mut rows = if next.is_empty() { vec![] } else { array(&screen["rows"]).to_vec() };
        rows.extend(array(&answer["items"]).iter().filter_map(slim));
        let further = text(&answer, "continuation");
        screen["next"] = json!(if rows.len() < MOST && further != next { further } else { "" });
        screen["rows"] = json!(rows);
        Ok(true)
    }

    async fn begin(&self, ctx: &ExtensionContext) -> Result<After, Fault> {
        let client = Client::new(&self.payload)?;
        let (state, verifier) = (kit::random_hex(16)?, kit::random_hex(32)?);
        let proof = challenge(&verifier);
        let url = kit::address(AUTHORIZE, &[
            ("response_type", "code"), ("client_id", &client.id), ("redirect_uri", REDIRECT), ("scope", SCOPE),
            ("state", &state), ("code_challenge", &proof), ("code_challenge_method", "s256"),
        ]);
        // Kept, because the window may close while the browser is in front.
        secrets::save(ctx, VAULT, json!({"client": client.id, "state": state, "verifier": verifier})).await?;
        ui::open_url(ctx, &url).await?;
        Ok(After::Push(json!({"kind": "code"})))
    }

    async fn finish(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let client = Client::new(&self.payload)?;
        let saved = secrets::load(ctx, VAULT).await?;
        if text(&saved, "verifier").is_empty() || saved["client"] != client.id {
            return Err(Fault::titled("Start Again", "This sign-in is no longer open. Go back and sign in again."));
        }
        let code = code(text(&payload["formValues"], "codeSecret"), text(&saved, "state")).map_err(|error| kit::invalid(screen, payload, &[("codeSecret", error)]))?;
        let fields = [("grant_type", "authorization_code"), ("code", code.as_str()), ("code_verifier", text(&saved, "verifier")), ("redirect_uri", REDIRECT)];
        let reply = client.token(&fields).await?;
        if matches!(reply.status, 400 | 401 | 403) {
            return Err(Fault::titled("Canva Refused the Sign-In", format!("The address may be too old or already used: go back and sign in again. If that does not help, check the client ID, the client secret and the redirect address {REDIRECT}.")));
        }
        client.keep(ctx, &kit::judge(reply, "Canva")?).await?;
        Ok(After::Return("Connected to Canva".into(), String::new()))
    }
}

impl App for Canva {
    fn home(&self) -> Value {
        json!({"kind": "designs"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] != "designs" {
            return Ok(());
        }
        let signed = self.page(ctx, screen, "").await?;
        screen["signed"] = json!(signed);
        if !signed {
            screen["waiting"] = json!(!text(&secrets::load(ctx, VAULT).await?, "verifier").is_empty());
        }
        Ok(())
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let next = text(screen, "next").to_owned();
        if !next.is_empty() && !self.page(ctx, screen, &next).await? {
            return Err(Fault::titled("Signed Out", "Canva no longer accepts the saved sign-in. Refresh to sign in again."));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "code" {
            let connect = view.submit("Connect", "connect", Value::Null);
            let fields = vec![
                kit::describe("Finish the Sign-In", "Allow access on the Canva page. The browser then goes to an address on this computer that does not load. That is expected. Copy the whole address from the address bar and paste it here."),
                kit::field("TextField", "codeSecret", "Address", screen, json!(""), json!({"required": true, "autoFocus": true})),
            ];
            return ("Finish the Sign-In".into(), kit::form(fields, vec![connect]));
        }
        if screen["signed"] != true {
            let mut actions = vec![view.action("Sign In with Canva", "sign-in", Value::Null)];
            if screen["waiting"] == true {
                actions.insert(0, view.action("Enter the Address from the Browser", "push", json!({"kind": "code"})));
            }
            actions.push(view.action("Open Settings", "settings", Value::Null));
            actions.push(kit::refresh(view));
            let markdown = format!("# Sign In to See Your Designs\n\nThe browser opens Canva's page for your own integration. It has to list this redirect address:\n\n`{REDIRECT}`\n\nThe extension can read the names and previews of your designs, and nothing else.");
            return ("Canva".into(), kit::detail(&markdown, vec![], actions));
        }
        let again = kit::refresh(view);
        let out = view.action("Sign Out", "sign-out", Value::Null);
        let mut tiles: Vec<Value> = array(&screen["rows"])
            .iter()
            .map(|design| {
                let mut actions = vec![];
                for (title, name) in [("Open View URL", "view"), ("Open Edit URL", "edit")] {
                    if let Some(url) = design[name].as_str() {
                        actions.push(view.action(title, "open", url));
                    }
                }
                actions.extend([again.clone(), out.clone()]);
                kit::tile(text(design, "id"), text(design, "title"), "", text(design, "image"), "raycast-image", actions)
            })
            .collect();
        if tiles.is_empty() {
            tiles.push(ui::empty("Grid.EmptyView", "No Designs", "Your Canva account has no designs yet.", &[again, out]));
        }
        let props = json!({"columns": 4, "searchBarPlaceholder": "Search designs", "pagination": {"hasMore": !text(screen, "next").is_empty()}});
        ("Canva Designs".into(), ui::node("Grid", props, tiles))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => self.begin(ctx).await,
            "connect" => self.finish(ctx, payload, screen).await,
            "sign-out" => {
                secrets::remove(ctx, VAULT).await?;
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Canva { payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proof_follows_the_standard() {
        // The example of RFC 7636.
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn a_code_is_found_in_the_pasted_address() {
        assert_eq!(code(" http://127.0.0.1:3917/canva?code=a%2Fb&state=s ", "s").unwrap(), "a/b");
        assert_eq!(code("abc", "s").unwrap(), "abc");
        for (raw, words) in [("", "Paste"), ("a b", "Paste"), ("http://127.0.0.1/?code=a&state=x", "another"), ("http://127.0.0.1/?code=a", "another"), ("http://127.0.0.1/?state=s", "no code"), ("http://127.0.0.1/?error=access_denied", "access_denied")] {
            assert!(code(raw, "s").unwrap_err().contains(words), "{raw}");
        }
    }

    #[test]
    fn designs_with_missing_parts_are_shown() {
        let design = slim(&json!({"id": "D1", "urls": {"view_url": "javascript:x"}})).unwrap();
        assert_eq!((text(&design, "title"), &design["view"]), ("Untitled design", &Value::Null));
        assert!(slim(&json!({"title": "x"})).is_none() && slim(&Value::Null).is_none());
    }
}
