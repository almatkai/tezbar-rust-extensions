//! Shelve: secrets shared through the public vault at vault.shelve.cloud.
use crate::{
    api::{segment, Api},
    kit::{self, id, text, After, App, Fault, Page, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const HOST: &str = "vault.shelve.cloud";

struct Shelve {
    api: Api,
    decrypt: bool,
}

fn is_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 200 && raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// The id in a share link, `/secret/<id>` or `?id=<id>`, or the id alone.
fn secret_id(input: &str) -> Option<String> {
    let input = input.trim();
    if is_id(input) {
        return Some(input.to_owned());
    }
    let url = Url::parse(input).ok().filter(|u| u.scheme() == "https" && u.host_str() == Some(HOST))?;
    let query = url.query_pairs().find(|(name, _)| name == "id").map(|(_, value)| value.into_owned());
    let path = || url.path().strip_prefix("/secret/").map(|p| p.trim_end_matches('/').to_owned());
    query.or_else(path).filter(|id| is_id(id))
}

/// The answer to a new secret is its link, bare or as a JSON string.
fn share_link(body: &str) -> Option<String> {
    let link = body.trim().trim_matches('"');
    let url = Url::parse(link).ok()?;
    (url.scheme() == "https" && url.host_str() == Some(HOST)).then(|| link.to_owned())
}

fn reads(raw: &str) -> Option<u8> {
    raw.trim().parse().ok().filter(|n| (1..=100).contains(n))
}

fn time_left(value: &Value) -> String {
    match value.as_str() {
        Some("Infinite") => "No limit".into(),
        _ => kit::show(value),
    }
}

impl Shelve {
    async fn send(&self, path: &str, body: Value, hide: &[&str]) -> Result<web::Reply, Fault> {
        let reply = self.api.request(Method::POST, path).timeout(18).body(web::Body::Json(body)).send().await;
        let reply = reply.map_err(|error| Fault::titled("No Answer from Shelve", format!("{error} Try again in a moment.")))?;
        if reply.ok() {
            return Ok(reply);
        }
        let answer = reply.json().unwrap_or_default();
        let said = Some(text(&answer, "message")).filter(|m| !m.is_empty()).unwrap_or(text(&answer, "statusMessage"));
        let mut said = ui::clean_line(said, 300);
        for secret in hide.iter().filter(|s| !s.is_empty()) {
            said = said.replace(secret, "***");
        }
        let message = match (reply.status, said.is_empty()) {
            (429, _) => "Shelve is limiting requests. Try again in a few minutes.".into(),
            (_, false) => format!("Shelve said: {said}"),
            (404, _) => "This secret does not exist. It may have expired or been read too often.".into(),
            (status, _) => format!("Shelve answered with HTTP {status}. Try again later."),
        };
        Err(Fault::titled(if self.decrypt { "Could Not Decrypt" } else { "Could Not Encrypt" }, message))
    }

    async fn encrypt(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (secret, password) = (text(form, "secret"), text(form, "password"));
        let ttl = Some(text(form, "ttl")).filter(|t| matches!(*t, "7d" | "30d" | "Infinite")).unwrap_or("1d");
        let mut errors = vec![];
        if secret.trim().is_empty() {
            errors.push(("secret", "Enter the text to share".to_owned()));
        }
        let limit = reads(text(form, "reads"));
        if limit.is_none() {
            errors.push(("reads", "Enter a number from 1 to 100".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let about = format!("It is stored at {HOST}. Anyone with the link{} can read it.", if password.trim().is_empty() { "" } else { " and the password" });
        if !kit::confirm(ctx, "Create a share link for this secret?", &about, "Create Link").await? {
            return Ok(After::Stay);
        }
        let mut body = json!({"value": secret, "reads": limit, "ttl": ttl});
        if !password.trim().is_empty() {
            body["password"] = json!(password);
        }
        let reply = self.send("api/vault", body, &[secret, password]).await?;
        let link = share_link(&reply.text())
            .ok_or_else(|| Fault::titled("Unexpected Answer", "Shelve did not send a link. The secret may have been stored anyway."))?;
        let copied = ui::copy_text(ctx, &link, "").await.is_ok();
        screen["values"] = Value::Null;
        Ok(After::Push(json!({"kind": "link", "link": link, "copied": copied, "reads": limit, "ttl": ttl})))
    }

    async fn open(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let password = text(form, "password");
        let Some(key) = secret_id(text(form, "vaultUrl")) else {
            return Err(kit::invalid(screen, payload, &[("vaultUrl", format!("Enter a link of {HOST} or the ID of a secret"))]));
        };
        kit::typed(screen, payload);
        let body = if password.trim().is_empty() { json!({}) } else { json!({"password": password}) };
        let reply = self.send(&format!("api/vault?id={}", segment(&key)), body, &[password]).await?;
        let answer = reply.json().unwrap_or_default();
        let value = answer["decryptedValue"]
            .as_str()
            .ok_or_else(|| Fault::titled("Unexpected Answer", "Shelve did not send the secret in a form that could be read."))?;
        // Reading used one of the allowed reads, so the value is shown even if copying fails.
        let copied = ui::copy_text(ctx, value, "").await.is_ok();
        screen["values"] = Value::Null;
        Ok(After::Push(json!({"kind": "value", "value": value, "copied": copied, "reads": id(&answer["reads"]), "ttl": time_left(&answer["ttl"])})))
    }
}

impl App for Shelve {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let copied = screen["copied"] == true;
        match text(screen, "kind") {
            "link" => {
                let actions = vec![
                    kit::copy(view, "Copy Link", text(screen, "link"), "Link copied"),
                    view.action("Share Another Secret", "back", Value::Null),
                ];
                let markdown = if copied { "# Link Ready\n\nThe link is on your clipboard." } else { "# Link Ready\n\nTezbar could not write to the clipboard. Use **Copy Link**." };
                let rows = [("Reads allowed", id(&screen["reads"])), ("Available for", time_left(&screen["ttl"]))];
                Page::new("Encrypt", kit::detail(markdown, &rows, actions))
            }
            "value" => {
                let value = text(screen, "value");
                let actions = vec![
                    kit::copy(view, "Copy Value", value, "Value copied"),
                    view.action("Decrypt Another Secret", "back", Value::Null),
                ];
                let note = if copied { "It is on your clipboard." } else { "Tezbar could not write to the clipboard. Use **Copy Value**." };
                let markdown = format!("# Decrypted Value\n\n{}\n\n{note}", kit::code(value, 200_000));
                let rows = [("Reads left", text(screen, "reads").to_owned()), ("Time left", text(screen, "ttl").to_owned())];
                Page::new("Decrypt", kit::detail(&markdown, &rows, actions))
            }
            _ if self.decrypt => {
                let fields = vec![
                    kit::field("TextField", "vaultUrl", "Link or Secret ID", screen, json!(""), json!({"required": true, "placeholder": format!("https://{HOST}?id=…")})),
                    kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"placeholder": "Only if the secret has one"})),
                    kit::describe("", "Reading a secret uses up one of its reads."),
                ];
                let submit = view.submit("Decrypt Secret", "decrypt", Value::Null);
                Page::new("Decrypt", kit::form(fields, vec![submit]))
            }
            _ => {
                let ttl = json!([["1d", "1 day"], ["7d", "7 days"], ["30d", "30 days"], ["Infinite", "No limit"]]);
                let fields = vec![
                    kit::field("TextArea", "secret", "Secret", screen, json!(""), json!({"required": true, "placeholder": "Password, key or any other text"})),
                    kit::field("TextField", "reads", "Maximum Reads", screen, json!("1"), json!({"required": true, "placeholder": "1 to 100"})),
                    kit::field("Dropdown", "ttl", "Available For", screen, json!("1d"), json!({"options": ttl})),
                    kit::field("PasswordField", "password", "Password", screen, json!(""), json!({"placeholder": "Optional"})),
                    kit::describe("", &format!("The secret is sent to {HOST}, which encrypts and stores it. You get a link to share.")),
                ];
                let submit = view.submit("Encrypt Secret", "encrypt", Value::Null);
                Page::new("Encrypt", kit::form(fields, vec![submit]))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "encrypt" => self.encrypt(ctx, payload, screen).await,
            "decrypt" => self.open(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let api = Api::new("Shelve", format!("https://{HOST}"), "Authorization", String::new());
    kit::serve(&Shelve { api, decrypt: command == "decrypt" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_found_in_every_form_of_a_link() {
        for input in ["o75-adqf_1", " https://vault.shelve.cloud?id=o75-adqf_1 ", "https://vault.shelve.cloud/?x=1&id=o75-adqf_1#a", "https://vault.shelve.cloud/secret/o75-adqf_1/"] {
            assert_eq!(secret_id(input).as_deref(), Some("o75-adqf_1"), "{input}");
        }
        for bad in ["", "ключ", "a b", "https://vault.shelve.cloud", "https://vault.shelve.cloud.evil.example?id=a", "http://vault.shelve.cloud?id=a", "https://vault.shelve.cloud?id=a%2F.."] {
            assert_eq!(secret_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_link_of_the_vault_is_shared() {
        assert_eq!(share_link("\"https://vault.shelve.cloud?id=a\"\n").as_deref(), Some("https://vault.shelve.cloud?id=a"));
        assert_eq!(share_link("https://evil.example?id=a"), None);
        assert_eq!(share_link("<html>"), None);
    }

    #[test]
    fn reads_have_limits() {
        assert_eq!((reads("1"), reads(" 100 "), reads("0"), reads("101"), reads("2.5"), reads("")), (Some(1), Some(100), None, None, None, None));
        assert_eq!(time_left(&json!("Infinite")), "No limit");
        assert_eq!(time_left(&json!(5)), "5");
    }
}
