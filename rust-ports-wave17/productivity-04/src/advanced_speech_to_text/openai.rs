//! The two requests to OpenAI: speech to text, and text into a form such as an e-mail.
use crate::{kit, task::Fault};
use reqwest::{multipart, Method};
use serde_json::{json, Value};
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

const SPEECH: &str = "https://api.openai.com/v1/audio/transcriptions";
const CHAT: &str = "https://api.openai.com/v1/chat/completions";
/// OpenAI's successor of gpt-4o-mini, which the original used.
const WRITER: &str = "gpt-6-luna";
/// The newest model for speech. OpenAI switches the two others off on 2027-02-26.
pub const DEFAULT: &str = "gpt-transcribe";
const OLDER: [&str; 2] = ["gpt-4o-transcribe", "whisper-1"];

/// What the settings say about both requests.
#[derive(Clone)]
pub struct Options {
    key: String,
    pub model: &'static str,
    language: String,
    prompt: String,
    temperature: String,
    /// The user's own instructions for e-mail, Slack and reports.
    own: [String; 3],
}

impl Options {
    pub fn new(payload: &Value) -> Result<Self, String> {
        let of = |name: &str| kit::preference(payload, name);
        let (language, temperature) = (of("language"), of("temperature"));
        let number = temperature.parse::<f64>().unwrap_or(0.0).clamp(0.0, 1.0);
        Ok(Self {
            key: kit::key(payload, "openaiApiKey", "OpenAI API key")?,
            model: OLDER.into_iter().find(|model| *model == of("model")).unwrap_or(DEFAULT),
            language: if language == "auto" { String::new() } else { language },
            prompt: of("prompt"),
            temperature: number.to_string(),
            own: [of("customPromptEmail"), of("customPromptSlack"), of("customPromptReport")],
        })
    }

    /// The fields that go with the sound. The newest model has other ones than its predecessors.
    fn fields(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![("model", self.model.to_owned())];
        let newest = self.model == DEFAULT;
        if !newest {
            out.push(("response_format", "json".into()));
            out.push(("temperature", self.temperature.clone()));
        }
        if !self.language.is_empty() {
            out.push((if newest { "languages[]" } else { "language" }, self.language.clone()));
        }
        if !self.prompt.is_empty() {
            out.push(("prompt", self.prompt.clone()));
        }
        out
    }

    fn instructions(&self, mode: &str) -> &str {
        let (own, preset) = match mode {
            "email" => (&self.own[0], "Turn the dictated text below into the body of an e-mail. Write in the language of the text and keep its tone. Begin with a greeting and end with a closing that suit this tone, without placeholders for names. Use clear paragraphs. Answer with the e-mail only, without a subject."),
            "slack" => (&self.own[1], "Tidy the dictated text below for a chat message. Keep its language, words and tone. Correct only slips and punctuation, and divide it into paragraphs. Do not add emojis, a greeting or a closing. Answer with the message only."),
            _ => (&self.own[2], "Turn the dictated text below into a short report for a task tracker. Write in the language of the text. Use the parts Objective, Details and Requirements, each with a bold title, and leave out a part the text says nothing about. Be clear and factual. Answer with the report only."),
        };
        if own.is_empty() { preset } else { own }
    }
}

fn refusal(reply: &Reply, options: &Options) -> Fault {
    let body = reply.json().unwrap_or_default();
    let told = ui::clean_line(&ui::text(&body["error"], "message").replace(&options.key, "[hidden]"), 300);
    match reply.status {
        // OpenAI repeats a part of the key in this message.
        401 => Fault::key("OpenAI did not accept the API key. Check it in the extension settings."),
        429 if body["error"]["code"] == "insufficient_quota" => "Your OpenAI account has no credit left.".into(),
        429 => "OpenAI is receiving too many requests. Wait a moment and try again.".into(),
        413 => "The recording is too large for OpenAI.".into(),
        500.. => format!("OpenAI has a problem of its own (error {}). Try again later.", reply.status).into(),
        status if told.is_empty() => format!("OpenAI refused the request (error {status}).").into(),
        _ => format!("OpenAI said: {told}").into(),
    }
}

async fn send(options: &Options, address: &str, body: Body, seconds: u64) -> Result<Value, Fault> {
    let request = Request::new(Method::POST, address).bearer(&options.key).body(body).timeout(seconds);
    let reply = request.send().await.map_err(|text| Fault::from(text.replace("The service", "OpenAI").replace("the service", "OpenAI")))?;
    if !reply.ok() {
        return Err(refusal(&reply, options));
    }
    reply.json().map_err(|_| "OpenAI sent an answer that Tezbar cannot read.".into())
}

pub async fn transcribe(options: &Options, name: &str, sound: Vec<u8>) -> Result<String, Fault> {
    let part = multipart::Part::bytes(sound).file_name(name.to_owned()).mime_str("audio/wav").map_err(|_| "The recording could not be sent.")?;
    let mut form = multipart::Form::new().part("file", part);
    for (name, value) in options.fields() {
        form = form.text(name, value);
    }
    let reply = send(options, SPEECH, Body::Multipart(form), 280).await?;
    let text = ui::bounded(ui::text(&reply, "text"), kit::MAX_TEXT).trim().to_owned();
    if text.is_empty() { Err("OpenAI heard no speech in the recording.".into()) } else { Ok(text) }
}

/// Rewrites the text as an e-mail, a chat message or a report.
pub async fn format(options: &Options, mode: &str, text: &str) -> Result<String, Fault> {
    let messages = json!([{"role": "system", "content": options.instructions(mode)}, {"role": "user", "content": text}]);
    let reply = send(options, CHAT, Body::Json(json!({"model": WRITER, "messages": messages})), 120).await?;
    let text = ui::text(&reply["choices"][0]["message"], "content").trim().to_owned();
    if text.is_empty() { Err("OpenAI sent an empty answer.".into()) } else { Ok(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(preferences: Value) -> Options {
        let mut payload = json!({"preferences": {"openaiApiKey": "sk-1"}});
        payload["preferences"].as_object_mut().unwrap().extend(preferences.as_object().unwrap().clone());
        Options::new(&payload).unwrap()
    }

    #[test]
    fn each_model_gets_its_own_fields() {
        let all = json!({"model": "gpt-transcribe", "language": "ru", "prompt": " Тезбар ", "temperature": "0.5"});
        let newest = options(all.clone()).fields();
        assert_eq!(newest, [("model", "gpt-transcribe".to_owned()), ("languages[]", "ru".into()), ("prompt", "Тезбар".into())]);
        let mut old = all;
        old["model"] = json!("whisper-1");
        let old = options(old).fields();
        assert!(old.contains(&("temperature", "0.5".into())) && old.contains(&("language", "ru".into())));
        let plain = options(json!({"model": "?", "language": "auto", "temperature": "NaN"}));
        assert_eq!(plain.fields(), [("model", DEFAULT.to_owned())]);
        assert!(Options::new(&json!({})).is_err());
    }

    #[test]
    fn own_instructions_replace_the_preset() {
        let options = options(json!({"customPromptSlack": "Пиши коротко"}));
        assert_eq!(options.instructions("slack"), "Пиши коротко");
        assert!(options.instructions("email").contains("e-mail") && options.instructions("report").contains("Objective"));
    }

    #[test]
    fn refusals_never_show_the_key() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        let said = |status, body| refusal(&reply(status, body), &options(json!({})));
        let told = json!({"error": {"message": "Bad sk-1 key", "code": "insufficient_quota"}});
        assert!(said(401, told.clone()).key && !said(401, told.clone()).text.contains("sk-1"));
        assert_eq!(said(400, told.clone()).text, "OpenAI said: Bad [hidden] key");
        assert!(said(429, told).text.contains("credit") && said(429, Value::Null).text.contains("too many"));
        assert!(said(502, Value::Null).text.contains("502") && said(404, json!([])).text.contains("404"));
    }
}
