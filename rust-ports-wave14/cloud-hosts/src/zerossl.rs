//! ZeroSSL: certificates of an account and the check of a signing request.
use crate::kit::{self, array, copy, icon, note, refresh, show, tag, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.zerossl.com";
/// The most the service sends at once.
const PAGE: usize = 25;

struct Client(String);

/// The service reports some errors with HTTP 200.
fn checked(body: Value) -> Result<Value, Fault> {
    let error = &body["error"];
    if body["success"] != false || !error.is_object() {
        return Ok(body);
    }
    let kind = text(error, "type");
    if kind.contains("access_key") {
        return Err(Fault::setup("Access Key Refused", "ZeroSSL did not accept the access key. Check it in the extension settings.", None));
    }
    let info = show(&error["info"]);
    Err(Fault::titled("ZeroSSL Reported an Error", if info.is_empty() { kit::title_case(kind) } else { info }))
}

impl Client {
    fn request(&self, method: Method, path: &str, query: &str) -> web::Request {
        web::Request::new(method, format!("{API}/{path}?access_key={}{query}", enc(&self.0))).timeout(20)
    }

    fn read(reply: web::Reply) -> Result<Value, Fault> {
        // The words of the service are better than a general message about the status.
        if let Ok(body) = reply.json() {
            checked(body)?;
        }
        Ok(kit::accepted(reply, |body| show(&body["error"]["info"]))?.json()?)
    }

    async fn get(&self, path: &str, query: &str) -> Result<Value, Fault> {
        Self::read(kit::read(|| self.request(Method::GET, path, query)).await?)
    }
}

fn kind(certificate: &Value) -> &'static str {
    match kit::id(&certificate["type"]).as_str() {
        "1" => "Single domain, 90 days",
        "2" => "Wildcard, 90 days",
        "3" => "Several domains, 90 days",
        "4" => "Single domain, 1 year",
        "5" => "Wildcard, 1 year",
        "6" => "Several domains, 1 year",
        "7" => "ACME, 90 days",
        _ => "",
    }
}

/// The findings about a signing request: a list, or fields by name.
fn findings(response: &Value) -> Vec<String> {
    match response {
        Value::Array(list) => list.iter().map(show).filter(|s| !s.is_empty()).collect(),
        Value::Object(fields) => fields.iter().map(|(name, value)| format!("{name}: {}", show(value))).filter(|s| !s.ends_with(": ")).collect(),
        other => Some(show(other)).filter(|s| !s.is_empty()).into_iter().collect(),
    }
}

struct ZeroSsl {
    preferences: Value,
    command: String,
}

impl ZeroSsl {
    fn client(&self) -> Result<Client, Fault> {
        kit::setting(&self.preferences, "access_key", "access key", ("Get an Access Key", "https://app.zerossl.com/developer")).map(Client)
    }

    fn draw_list(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let site = view.action("Open ZeroSSL", "open", "https://app.zerossl.com/certificates");
        let mut children = vec![];
        for certificate in array(&screen["rows"]) {
            let (id, name, status) = (text(certificate, "id"), text(certificate, "common_name"), text(certificate, "status"));
            let to = |screen: &str| json!({"name": screen, "id": id, "domain": name});
            let actions = vec![
                view.action("Show Certificate", "push", to("certificate")),
                view.action("Check Domain Verification", "push", to("status")),
                copy(view, "Copy Certificate ID", id, "Certificate ID copied"),
                site.clone(),
                again.clone(),
            ];
            let color = match status { "issued" => "green", "draft" | "pending_validation" => "yellow", _ => "red" };
            let others: Vec<String> = text(certificate, "additional_domains").split(',').map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()).collect();
            let accessories = vec![note(Some(kit::day(&certificate["expires"])).filter(|d| !d.is_empty()).map(|d| format!("Expires {d}")).unwrap_or_default()), tag(kit::title_case(status), color)];
            children.push(Row { id, title: name, subtitle: kind(certificate), icon: icon("lock", "green"), accessories, keywords: others, actions }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Certificates", "Certificates of your account appear here.", &[site, again]));
        }
        Page::new("Certificates", kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}, "searchBarPlaceholder": "Search certificates"})))
    }

    fn draw_certificate(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = vec![];
        for (name, content) in screen["files"].as_object().into_iter().flatten() {
            let Some(content) = content.as_str() else { continue };
            let title = match name.as_str() { "certificate.crt" => "Certificate", "ca_bundle.crt" => "Issuer Certificates", _ => name };
            let actions = vec![copy(view, "Copy Content", content, "Certificate copied"), again.clone()];
            let mut item = Row { id: name, title, subtitle: name, icon: icon("document", "green"), actions, ..Row::default() }.build();
            kit::aside(&mut item, &kit::code(content, 60_000), &[]);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Certificate Yet", "ZeroSSL has nothing to download for this entry.", &[again]));
        }
        Page::new(text(screen, "domain"), kit::list(children, json!({"isShowingDetail": any})))
    }

    fn draw_status(screen: &Value, view: &mut View) -> Page {
        let result = &screen["result"];
        let done = result["validation_completed"] == 1 || result["validation_completed"] == true;
        let about = if done { "ZeroSSL has verified every domain." } else { "Not every domain is verified yet." };
        let mut rows = vec![("Verified", if done { "Yes".into() } else { "No".to_owned() })];
        for (domain, detail) in result["details"].as_object().into_iter().flatten().take(100) {
            let method = show(&detail["method"]);
            let state = [kit::title_case(text(detail, "status")), method].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
            rows.push((domain, state));
        }
        let markdown = format!("# {}\n\n{about}", ui::escape_markdown(text(screen, "domain")));
        let actions = vec![refresh(view)];
        Page::new("Domain Verification", kit::detail(&markdown, &rows, actions))
    }

    fn draw_result(screen: &Value, view: &mut View) -> Page {
        let result = &screen["result"];
        let valid = result["valid"] == true || result["valid"] == 1;
        let mut lines = findings(&result["csrResponse"]);
        let error = match &result["error"] {
            Value::Object(error) => Some(show(&error["info"])).filter(|i| !i.is_empty()).unwrap_or_else(|| kit::title_case(error["type"].as_str().unwrap_or_default())),
            other => show(other),
        };
        if !error.is_empty() {
            lines.insert(0, error);
        }
        let list: String = lines.iter().map(|l| format!("- {}\n", ui::escape_markdown(l))).collect();
        let title = if valid { "The Request Is Valid" } else { "The Request Is Not Valid" };
        let mut actions = vec![];
        if !lines.is_empty() {
            actions.push(copy(view, "Copy Findings", &lines.join("\n"), "Findings copied"));
        }
        Page::new("CSR Check", kit::detail(&format!("# {title}\n\n{list}"), &[], actions))
    }
}

impl App for ZeroSsl {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": if self.command == "validate-csr" { "csr" } else { "list" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client()?;
        let id = enc(text(screen, "id"));
        match text(screen, "name") {
            "list" => {
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
                let body = client.get("certificates", &format!("&page={page}&limit={PAGE}")).await?;
                let rows = array(&body["results"]).to_vec();
                let seen = (page as usize - 1) * PAGE + rows.len();
                screen["more"] = json!(!rows.is_empty() && body["total_count"].as_u64().is_some_and(|total| total as usize > seen));
                screen["page"] = json!(page);
                kit::collect(screen, rows);
            }
            "certificate" => screen["files"] = client.get(&format!("certificates/{id}/download/return"), "").await?,
            "status" => screen["result"] = client.get(&format!("certificates/{id}/status"), "").await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "certificate" => Self::draw_certificate(screen, view),
            "status" => Self::draw_status(screen, view),
            "result" => Self::draw_result(screen, view),
            "csr" => {
                let fields = vec![kit::field("TextArea", "csr", "CSR", screen, json!(""), json!({"placeholder": "-----BEGIN CERTIFICATE REQUEST-----", "required": true, "info": "Paste only the signing request, never a private key."}))];
                let actions = vec![view.submit("Check CSR", "check", Value::Null)];
                Page::new("Validate CSR", kit::form(fields, actions))
            }
            _ => Self::draw_list(screen, view),
        }
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "check" {
            return Ok(After::Redraw);
        }
        let csr = text(&payload["formValues"], "csr").trim();
        if csr.is_empty() {
            return Err(kit::invalid(screen, payload, &[("csr", "Paste a signing request".into())]));
        }
        if csr.contains("PRIVATE KEY") {
            // Nothing is sent, and the key is not kept in the form either.
            screen["values"] = Value::Null;
            screen["errors"] = json!({"csr": "This is a private key. Paste the signing request."});
            return Err(Fault::titled("Not Sent", "This is a private key. Paste the signing request."));
        }
        kit::typed(screen, payload);
        let request = self.client()?.request(Method::POST, "validation/csr", "").body(web::Body::Json(json!({"csr": csr})));
        let reply = request.send().await?;
        let result = Client::read(reply)?;
        Ok(After::Push(json!({"name": "result", "result": result})))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = ZeroSsl { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_found_in_a_good_answer() {
        let key = checked(json!({"success": false, "error": {"code": 101, "type": "invalid_access_key"}})).unwrap_err();
        assert!(key.settings);
        let other = checked(json!({"success": false, "error": {"type": "certificate_not_found", "info": "Нет такого"}})).unwrap_err();
        assert_eq!((other.settings, other.message.as_str()), (false, "Нет такого"));
        assert_eq!(checked(json!({"success": false, "error": {"type": "certificate_not_found"}})).unwrap_err().message, "Certificate Not Found");
        assert!(checked(json!({"valid": false, "error": "bad"})).is_ok());
    }

    #[test]
    fn findings_come_in_two_forms() {
        assert_eq!(findings(&json!(["a", "", "b"])), ["a", "b"]);
        assert_eq!(findings(&json!({"CommonName": "example.com", "Locality": ""})), ["CommonName: example.com"]);
        assert!(findings(&Value::Null).is_empty());
    }
}
