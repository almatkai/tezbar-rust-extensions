//! Rize.io: starts, extends and ends the timed session of the account behind the key.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.rize.io/api/v1/graphql";
const KINDS: [(&str, &str); 3] = [("focus", "Focus"), ("meeting", "Meeting"), ("break", "Break")];
const START: [u32; 13] = [5, 10, 15, 20, 25, 30, 45, 50, 60, 90, 120, 150, 180];
const EXTEND: [u32; 6] = [15, 30, 45, 60, 90, 120];
const USUAL: u32 = 30;

struct Rize {
    key: String,
    extend: bool,
}

fn length(minutes: u32) -> String {
    match minutes {
        ..60 => format!("{minutes} minutes"),
        60 => "1 hour".into(),
        _ if minutes.is_multiple_of(60) => format!("{} hours", minutes / 60),
        _ => format!("{:.1} hours", f64::from(minutes) / 60.0),
    }
}

/// The chosen length in minutes, when it is one that was offered.
fn chosen(payload: &Value, offered: &[u32]) -> Option<u32> {
    kit::given(payload, "duration").parse().ok().filter(|minutes| offered.contains(minutes))
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message, Some(("Open Rize API Settings", "https://app.rize.io/settings/api")))
}

/// Reads an answer. Rize reports a wrong key and refused changes with HTTP 200 and `errors`.
fn answer(reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
    if reply.status == 401 {
        return Err(setup("Key Not Accepted", "Rize did not accept this API key. Check it in the extension settings."));
    }
    let body = kit::judge(reply, "Rize")?;
    let errors = kit::array(&body["errors"]);
    if errors.iter().any(|error| error["extensions"]["code"] == "AUTHENTICATION_ERROR") {
        return Err(setup("Key Not Accepted", "Rize did not accept this API key. Check it in the extension settings."));
    }
    if !errors.is_empty() {
        let said: Vec<String> = errors.iter().map(|error| ui::clean_line(text(error, "message"), 300)).filter(|s| !s.is_empty()).take(3).collect();
        return Err(Fault::titled("Rize Refused", if said.is_empty() { "Rize gave no reason.".into() } else { said.join(" ") }));
    }
    Ok(body["data"].clone())
}

/// Changes the session timer, once. `name` is the mutation, whose input type is named after it.
async fn mutate(key: &str, name: &str, mut input: Value) -> Result<Value, Fault> {
    let kind = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().chain(name.chars().skip(1)).collect::<String>();
    input["clientMutationId"] = json!("tezbar");
    let query = format!("mutation Change($input: {kind}Input!) {{ {name}(input: $input) {{ session {{ id type title }} }} }}");
    let request = Request::post(API, json!({"query": query, "variables": {"input": input}})).bearer(key);
    let data = answer(kit::write(request).await?)?;
    let session = &data[name]["session"];
    if !session.is_object() {
        return Err(Fault::titled("Nothing Changed", "Rize accepted the request, but reported no session. Look in Rize before trying again."));
    }
    Ok(session.clone())
}

async fn stop(key: &str) -> Result<String, Fault> {
    let current = kit::read(|| Request::post(API, json!({"query": "query { currentSession { id type title } }"})).bearer(key)).await?;
    if answer(current)?["currentSession"].is_null() {
        return Err(Fault::titled("No Active Session", "Rize has no session to stop right now."));
    }
    let session = mutate(key, "stopSessionTimer", json!({})).await?;
    let title = ui::clean_line(text(&session, "title"), 200);
    Ok(if title.is_empty() { "Session stopped".into() } else { format!("Stopped session: {title}") })
}

impl App for Rize {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.extend { "extend" } else { "start" }})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(setup("API Key Needed", "Make an API key in the settings of your Rize account and enter it in the extension settings."));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let lengths = |offered: &[u32]| -> Vec<Value> { offered.iter().map(|m| json!([m.to_string(), length(*m)])).collect() };
        let usual = json!(USUAL.to_string());
        if self.extend {
            let submit = view.submit("Extend Session", "extend", Value::Null);
            let field = kit::field("Dropdown", "duration", "Extend By", screen, usual, json!({"options": lengths(&EXTEND)}));
            return Page::new("Extend Session", kit::form(vec![field], vec![submit]));
        }
        let submit = view.submit("Start Session", "start", Value::Null);
        let kinds: Vec<Value> = KINDS.iter().map(|(id, name)| json!([id, name])).collect();
        let fields = vec![
            kit::field("Dropdown", "type", "Session Type", screen, json!("focus"), json!({"options": kinds})),
            kit::field("Dropdown", "duration", "Length", screen, usual, json!({"options": lengths(&START)})),
            kit::field("TextField", "description", "Description", screen, json!(""), json!({"placeholder": "What is it about? (optional)"})),
        ];
        Page::new("Start Session", kit::form(fields, vec![submit]))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let offered: &[u32] = if self.extend { &EXTEND } else { &START };
        let minutes = chosen(payload, offered).ok_or_else(|| kit::invalid(screen, payload, &[("duration", "Choose one of the lengths".into())]))?;
        if verb == "extend" {
            mutate(&self.key, "extendCurrentSession", json!({"length": minutes * 60})).await?;
            return kit::said("Session Extended", format!("{} more", length(minutes)));
        }
        let kind = kit::given(payload, "type");
        let (id, name) = KINDS.iter().find(|(id, _)| *id == kind).ok_or_else(|| kit::invalid(screen, payload, &[("type", "Choose a type".into())]))?;
        let about = ui::clean_line(kit::given(payload, "description"), 500);
        let title = if about.is_empty() { format!("{name} Session") } else { about.clone() };
        let input = json!({
            "type": id, "title": title, "length": minutes * 60, "intention": about,
            "projectIds": [], "clientIds": [], "taskIds": [],
        });
        mutate(&self.key, "startSessionTimer", input).await?;
        kit::said("Session Started", format!("{title}, {}", length(minutes)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = text(&payload["preferences"], "apiKey").trim();
    if command == "stop-session" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        if key.is_empty() {
            return Err("API Key Needed: enter your Rize API key in the extension settings.".into());
        }
        return Ok(sdk::no_view(&stop(key).await?));
    }
    kit::serve(&Rize { key: key.into(), extend: command == "extend-session" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tezbar_port_kit::web::Reply;

    #[test]
    fn lengths_read_naturally() {
        assert_eq!([5, 60, 90, 120, 150].map(length), ["5 minutes", "1 hour", "1.5 hours", "2 hours", "2.5 hours"]);
        let typed = |raw: &str| chosen(&json!({"formValues": {"duration": raw}}), &EXTEND);
        assert_eq!((typed("30"), typed("5"), typed("тридцать"), typed("99999999999")), (Some(30), None, None, None));
    }

    #[test]
    fn errors_inside_a_good_answer_are_found() {
        let read = |body: Value| answer(Reply { status: 200, headers: Default::default(), body: body.to_string().into_bytes() });
        assert!(read(json!({"errors": [{"extensions": {"code": "AUTHENTICATION_ERROR"}}]})).unwrap_err().settings);
        assert_eq!(read(json!({"errors": [{"message": "Нет\nсессии"}]})).unwrap_err().message, "Нет сессии");
        assert_eq!(read(json!({"errors": [{}]})).unwrap_err().message, "Rize gave no reason.");
        assert_eq!(read(json!({"data": {"a": 1}})).unwrap()["a"], 1);
        assert_eq!(read(json!([1])).unwrap(), Value::Null);
    }
}
