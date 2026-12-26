//! SnapAsk: one question, one answer, from OpenAI or a compatible service the user configured.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Reply, Request}};
use url::Url;

const OPENAI: &str = "https://api.openai.com/v1";
const USUAL: &str = "gpt-6-luna";
const LONGEST: usize = 100_000;

struct Ask {
    key: String,
    base: String,
    model: String,
}

/// The address requests go to. Nothing entered means OpenAI. `http` is accepted for a model on
/// the user's own network.
fn base(entered: &str) -> Result<String, Fault> {
    let entered = entered.trim().trim_end_matches('/');
    if entered.is_empty() {
        return Ok(OPENAI.into());
    }
    let wrong = || Fault::setup("Base URL Not Usable", "Enter an address like https://api.example.com/v1, without a user name, a question mark or a # sign.", None);
    let url = Url::parse(entered).map_err(|_| wrong())?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    let Some(host) = url.host_str().filter(|_| plain && matches!(url.scheme(), "https" | "http")) else { return Err(wrong()) };
    if host == "openai.com" || host == "www.openai.com" || host == "api.openai.com" {
        return Ok(OPENAI.into());
    }
    Ok(url.as_str().trim_end_matches('/').into())
}

/// What the service says about a failure, without the key.
fn reason(body: &Value, key: &str) -> String {
    let error = &body["error"];
    let said = error["message"].as_str().or(error.as_str()).or(body["message"].as_str()).unwrap_or_default();
    ui::clean_line(&said.replace(key, "…"), 300)
}

fn answer(reply: Reply, ask: &Ask) -> Result<Value, Fault> {
    let service = if ask.base == OPENAI { "OpenAI" } else { "The AI service" };
    let failed = !reply.ok();
    let body = reply.json().unwrap_or_default();
    if failed {
        let said = reason(&body, &ask.key);
        let model = body["error"]["code"] == "model_not_found" || said.to_lowercase().contains("model");
        return Err(match reply.status {
            401 => Fault::setup("Key Not Accepted", format!("{service} did not accept the API key. Check it in the extension settings."), None),
            429 if body["error"]["code"] == "insufficient_quota" => Fault::titled("No Credit Left", format!("{service} says this account has no credit left. Check its billing page.")),
            404 if model => Fault::setup("Model Not Available", format!("{service} does not offer “{}”. Choose another model in the extension settings.", ui::clean_line(&ask.model, 100)), None),
            404 => Fault::setup("Nothing at This Address", format!("{service} has no chat at this base URL. Check it in the extension settings."), None),
            400..=499 if reply.status != 429 && reply.status != 403 && !said.is_empty() => Fault::titled("Question Refused", said),
            _ => return kit::judge(reply, service),
        });
    }
    let choice = &body["choices"][0];
    let words = text(&choice["message"], "content").trim();
    if words.is_empty() {
        let refusal = ui::clean_line(text(&choice["message"], "refusal"), 300);
        return Err(match (refusal.is_empty(), choice.is_object()) {
            (false, _) => Fault::titled("The Model Declined", refusal),
            (true, true) => Fault::titled("Empty Answer", "The model returned no text. Refresh to ask again."),
            (true, false) => Fault::titled("Unreadable Answer", format!("{service} sent something Tezbar could not read. Check the base URL.")),
        });
    }
    let used = ui::clean_line(text(&body, "model"), 100);
    let count = |name: &str| body["usage"][name].as_u64().map_or("–".into(), |n| n.to_string());
    Ok(json!({
        "text": ui::bounded(words, 300_000), "cut": choice["finish_reason"] == "length",
        "model": if used.is_empty() { ui::clean_line(&ask.model, 100) } else { used },
        "completion": count("completion_tokens"), "prompt": count("prompt_tokens"), "total": count("total_tokens"),
    }))
}

impl App for Ask {
    fn home(&self, payload: &Value) -> Value {
        let question = text(&payload["argumentValues"], "query").trim();
        if question.is_empty() { json!({"kind": "form"}) } else { json!({"kind": "answer", "question": question}) }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("API Key Needed", "Enter the API key of your AI service in the extension settings.", Some(("Open OpenAI API Keys", "https://platform.openai.com/api-keys"))));
        }
        let base = base(&self.base)?;
        if screen["kind"] != "answer" {
            return Ok(());
        }
        let question = text(screen, "question");
        if question.len() > LONGEST {
            return Err(Fault::titled("Question Too Long", "Ask something shorter than 100,000 characters."));
        }
        let ask = Ask { key: self.key.clone(), model: self.model.clone(), base };
        // A question costs money, so it is sent once.
        let body = json!({"model": ask.model, "messages": [{"role": "user", "content": question}]});
        let mut request = Request::post(format!("{}/chat/completions", ask.base), body).bearer(&ask.key).timeout(150);
        if ask.base.starts_with("http://") {
            request = request.allow_http();
        }
        screen["answer"] = answer(request.send().await?, &ask)?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] != "answer" {
            let submit = view.submit("Ask", "ask", Value::Null);
            let field = kit::field("TextArea", "query", "Question", screen, json!(""), json!({"required": true, "placeholder": "Ask anything…"}));
            return Page::new("SnapAsk", kit::form(vec![field], vec![submit]));
        }
        let (question, answer) = (text(screen, "question"), &screen["answer"]);
        let words = text(answer, "text");
        let ids = vec![kit::copy(view, "Copy Answer", words, "Answer copied"), view.action("Ask Again", "refresh", Value::Null)];
        let facts = vec![
            kit::fact("Question", question),
            kit::fact("Model", text(answer, "model")),
            kit::Fact::Line,
            kit::fact("Completion Tokens", text(answer, "completion")),
            kit::fact("Prompt Tokens", text(answer, "prompt")),
            kit::fact("Total Tokens", text(answer, "total")),
        ];
        let cut = if answer["cut"] == true { "\n\n*The model stopped here because the answer reached its length limit.*" } else { "" };
        Page::new(ui::clean_line(question, 100), kit::detail(&format!("{words}{cut}"), facts, ids))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let question = kit::given(payload, "query");
        if question.is_empty() {
            return Err(kit::invalid(screen, payload, &[("query", "Type a question".into())]));
        }
        kit::typed(screen, payload);
        Ok(After::Push(json!({"kind": "answer", "question": question})))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let wish = |name: &str| text(&payload["preferences"], name).trim().to_owned();
    let model = Some(wish("model")).filter(|m| !m.is_empty()).unwrap_or_else(|| USUAL.into());
    kit::serve(&Ask { key: wish("apiKey"), base: wish("baseURL"), model }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_goes_only_to_a_plain_address() {
        for own in ["", " ", "https://api.openai.com/v1/", "openai.com"] {
            assert_eq!(base(own).ok(), (own != "openai.com").then(|| OPENAI.to_owned()), "{own}");
        }
        assert_eq!(base("http://localhost:11434/v1/").unwrap(), "http://localhost:11434/v1");
        // The original took any address that mentions openai.com for OpenAI itself.
        assert_eq!(base("https://proxy.example/api.openai.com/v1").unwrap(), "https://proxy.example/api.openai.com/v1");
        for bad in ["file:///etc", "https://me:pw@a.example/v1", "https://a.example/v1?x=1", "https://a.example/#x", "мост"] {
            assert!(base(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn failures_name_the_way_out_and_hide_the_key() {
        let ask = Ask { key: "sk-1".into(), base: OPENAI.into(), model: "m".into() };
        let read = |status, body: Value| answer(Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }, &ask);
        assert_eq!(read(401, json!({})).unwrap_err().title, "Key Not Accepted");
        assert_eq!(read(429, json!({"error": {"code": "insufficient_quota"}})).unwrap_err().title, "No Credit Left");
        assert_eq!(read(429, json!({})).unwrap_err().title, "Too Many Requests");
        assert_eq!(read(404, json!({"error": {"code": "model_not_found"}})).unwrap_err().title, "Model Not Available");
        assert_eq!(read(404, json!([])).unwrap_err().title, "Nothing at This Address");
        assert_eq!(read(400, json!({"error": "Bad sk-1"})).unwrap_err().message, "Bad …");
        assert_eq!(read(503, json!({"error": {"message": "x"}})).unwrap_err().title, "Service Trouble");
        assert_eq!(read(200, json!({"choices": [{"message": {"refusal": "Нет"}}]})).unwrap_err().message, "Нет");
        assert_eq!(read(200, json!({"choices": [{"message": {}}]})).unwrap_err().title, "Empty Answer");
        assert_eq!(read(200, json!([1])).unwrap_err().title, "Unreadable Answer");
        let good = read(200, json!({"choices": [{"message": {"content": " Да "}}], "usage": {"total_tokens": 5}})).unwrap();
        assert_eq!((&good["text"], &good["model"], &good["total"], &good["prompt"]), (&json!("Да"), &json!("m"), &json!("5"), &json!("–")));
    }
}
