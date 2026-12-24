//! E2B: runs a piece of Python in a sandbox that exists only for that.
//!
//! The original sends the code to a server of Raycast that pays for the sandbox. Tezbar asks E2B
//! directly, with a key of the user.
use crate::kit::{self, show, text, Api, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Body};

const KEYS: (&str, &str) = ("Get an API Key", "https://e2b.dev/dashboard?tab=keys");
/// The public template with a Python interpreter, and the port where that listens.
const TEMPLATE: &str = "code-interpreter-v1";
const PORT: u16 = 49999;
/// Seconds after which E2B removes the sandbox by itself, should we be unable to.
const LIFE: u32 = 120;
const RUN: u64 = 60;
const OUTPUT: usize = 1_000_000;

/// What a run has written and answered.
#[derive(Debug, Default, PartialEq)]
struct Outcome {
    written: String,
    results: Vec<String>,
    pictures: usize,
    error: Option<String>,
}

impl Outcome {
    /// Reads one JSON object per line. Lines of an unknown kind are left out.
    fn read(answer: &str) -> Self {
        let mut out = Self::default();
        for event in answer.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
            match text(&event, "type") {
                "stdout" | "stderr" => out.written.push_str(text(&event, "text")),
                "result" => {
                    let said = text(&event, "text");
                    if !said.is_empty() {
                        out.results.push(said.to_owned());
                    }
                    if ["png", "jpeg", "svg"].iter().any(|kind| event[*kind].is_string()) {
                        out.pictures += 1;
                    }
                }
                "error" => {
                    let parts = [show(&event["name"]), show(&event["value"])];
                    out.error = Some(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(": "));
                }
                _ => {}
            }
        }
        out
    }

    fn output(&self) -> String {
        let mut parts = vec![self.written.trim_end()];
        parts.extend(self.results.iter().map(String::as_str));
        parts.retain(|p| !p.is_empty());
        ui::bounded(&parts.join("\n"), OUTPUT)
    }
}

fn short(text: &str) -> String {
    let line = ui::clean_line(text, 400);
    if line.chars().count() > 120 { line.chars().take(119).chain(['…']).collect() } else { line }
}

/// A part of a host name that came from the service.
fn label(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 253 && raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) && !raw.starts_with('.')
}

async fn execute(sandbox: &Value, code: &str) -> Result<Outcome, Fault> {
    let id = text(sandbox, "sandboxID");
    let domain = Some(text(sandbox, "domain")).filter(|d| !d.is_empty()).unwrap_or("e2b.app");
    if !label(id) || !label(domain) {
        return Err("E2B sent no usable address for the sandbox.".into());
    }
    let mut api = Api::new(format!("https://{PORT}-{id}.{domain}"));
    for (header, field) in [("X-Access-Token", "envdAccessToken"), ("E2B-Traffic-Access-Token", "trafficAccessToken")] {
        let token = text(sandbox, field);
        if !token.is_empty() && kit::sendable(token) {
            api = api.signed(header, "", token);
        }
    }
    let request = api.request(Method::POST, "/execute").body(Body::Json(json!({"code": code}))).timeout(RUN).limit(web::JSON_LIMIT);
    Ok(Outcome::read(&api.accepted(request.send().await?)?.text()))
}

async fn run(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let code = text(&payload["argumentValues"], "code");
    if code.trim().is_empty() {
        return Err("Enter the Python code to run.".into());
    }
    let key = kit::setting(&payload["preferences"], "apiKey", "E2B API key", Some(KEYS))?;
    let api = Api::new("https://api.e2b.app").signed("X-API-Key", "", &key);
    let sandbox = api.write(Method::POST, "/sandboxes", Body::Json(json!({"templateID": TEMPLATE, "timeout": LIFE}))).await?;
    let sandbox = api.json(&sandbox)?;
    let id = text(&sandbox, "sandboxID");
    if id.is_empty() {
        return Err("E2B did not say which sandbox it created. Look in the E2B dashboard.".into());
    }
    let outcome = execute(&sandbox, code).await;
    // It costs money while it exists, so it goes in every case.
    let left = match api.write(Method::DELETE, &format!("/sandboxes/{}", kit::part(id)?), Body::Empty).await {
        Ok(_) => String::new(),
        Err(_) => format!(" The sandbox {} could not be removed; it ends by itself within {LIFE} seconds.", show(&sandbox["sandboxID"])),
    };
    let outcome = outcome.map_err(|fault| format!("The code did not run. {}{left}", fault.message))?;
    let output = outcome.output();
    if !output.is_empty() {
        ui::copy_text(ctx, &output, "").await?;
    }
    if let Some(error) = &outcome.error {
        let more = if output.is_empty() { "" } else { " What it wrote before is in the clipboard." };
        return Err(format!("The code stopped with {}.{more}{left}", short(error).trim_end_matches('.')).into());
    }
    let pictures = if outcome.pictures > 0 { " Pictures it drew are not shown." } else { "" };
    Ok(match output.as_str() {
        "" => format!("The code ran and wrote nothing.{pictures}{left}"),
        said => format!("Copied: {}{pictures}{left}", short(said)),
    })
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    run(ctx, payload).await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_read_line_by_line() {
        let answer = concat!(
            "{\"type\":\"number_of_executions\",\"execution_count\":1}\n",
            "{\"type\":\"stdout\",\"text\":\"привет\\n\"}\n",
            "not json\n\n",
            "{\"type\":\"result\",\"text\":\"4\",\"is_main_result\":true}\n",
            "{\"type\":\"result\",\"png\":\"iVBO\"}\n",
        );
        let outcome = Outcome::read(answer);
        assert_eq!((outcome.output().as_str(), outcome.pictures, &outcome.error), ("привет\n4", 1, &None));
        let outcome = Outcome::read("{\"type\":\"error\",\"name\":\"ZeroDivisionError\",\"value\":\"division by zero\",\"traceback\":\"…\"}");
        assert_eq!(outcome.error.as_deref(), Some("ZeroDivisionError: division by zero"));
        assert_eq!(Outcome::read(""), Outcome::default());
    }

    #[test]
    fn long_output_is_shortened_between_characters() {
        assert_eq!(short("a\n b"), "a b");
        let cut = short(&"😀".repeat(300));
        assert!(cut.chars().count() <= 120, "{cut}");
    }

    #[test]
    fn an_address_cannot_lead_elsewhere() {
        assert!(label("i1a2b3") && label("e2b.app"));
        for bad in ["", "a/b", "a@b", ".e2b.app", "a:1", "имя"] {
            assert!(!label(bad), "{bad}");
        }
    }
}
