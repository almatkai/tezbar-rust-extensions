//! The translation services of Easy Variable.
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tezbar_extension_sdk::{encode_component, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};
use tokio::task::JoinSet;

const PROMPT: &str = "Translate the user's text into English for use as a variable name. Common abbreviations such as API or ID are welcome. Answer with the translation only, without punctuation or explanation.";

/// Name on screen and the preference that turns the service on.
const SERVICES: [(&str, &str); 7] = [
    ("Google", "enableGoogleTranslate"),
    ("OpenAI", "enableOpenAITranslate"),
    ("Deepseek", "enableDeepseekTranslate"),
    ("GLM", "enableGLMTranslate"),
    ("Tencent", "enableTencentTranslate"),
    ("Tezbar AI", "enableRaycastTranslate"),
    ("Youdao", "enableYoudaoTranslate"),
];

pub fn any(preferences: &Value) -> bool {
    SERVICES.iter().any(|(_, setting)| preferences[setting] == true)
}

type Answer = Result<Vec<String>, String>;

/// Asks all chosen services at once. The answers keep the order of `SERVICES`.
pub async fn ask_all(ctx: &ExtensionContext, preferences: &Value, text: &str) -> Vec<(&'static str, Answer)> {
    let mut jobs = JoinSet::new();
    for (at, (name, setting)) in SERVICES.iter().enumerate() {
        if preferences[setting] == true {
            let (ctx, preferences, text) = (ctx.clone(), preferences.clone(), text.to_owned());
            jobs.spawn(async move { (at, ask(&ctx, name, &preferences, &text).await) });
        }
    }
    let mut answers = vec![];
    while let Some(done) = jobs.join_next().await {
        answers.extend(done.ok());
    }
    answers.sort_by_key(|(at, _)| *at);
    answers.into_iter().map(|(at, answer)| (SERVICES[at].0, answer)).collect()
}

async fn ask(ctx: &ExtensionContext, service: &str, preferences: &Value, text: &str) -> Answer {
    let setting = |name| ui::text(preferences, name).trim();
    let key = |name, title: &str| match setting(name) {
        "" => Err(format!("Set the {title} in the extension settings")),
        key if key.bytes().all(|b| b.is_ascii_graphic()) => Ok(key.to_owned()),
        _ => Err(format!("The {title} in the extension settings has characters that cannot be right")),
    };
    let answer = match service {
        "Google" => google(setting("httpProxy"), text).await?,
        "OpenAI" => {
            let or = |name, usual: &'static str| if setting(name).is_empty() { usual } else { setting(name) }.to_owned();
            let base = or("openaiBaseUrl", "https://api.openai.com/v1");
            let (model, key) = (or("openaiModel", "gpt-6-luna"), key("openaiApiKey", "OpenAI API key")?);
            Chat { base: &base, model: current(&base, &model), key: &key, proxy: setting("httpProxy"), setting: "OpenAI Model" }.ask(text).await?
        }
        "Deepseek" => {
            let key = key("deepseekApiKey", "Deepseek API key")?;
            Chat { base: "https://api.deepseek.com", model: "deepseek-flash", key: &key, proxy: "", setting: "" }.ask(text).await?
        }
        "GLM" => {
            let key = key("glmApiKey", "GLM API key")?;
            Chat { base: "https://open.bigmodel.cn/api/paas/v4", model: "glm-4.7-flash", key: &key, proxy: "", setting: "" }.ask(text).await?
        }
        "Tencent" => {
            let (id, secret) = (key("tencentSecretId", "Tencent SecretId")?, key("tencentSecretKey", "Tencent SecretKey")?);
            tencent(&id, &secret, chrono::Utc::now().timestamp(), text).await?
        }
        "Tezbar AI" => {
            let prompt = format!("{PROMPT}\n\nThe user's text: {}", Value::from(text));
            let answer = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {}})).await;
            let answer = answer.map_err(|_| "Tezbar's AI did not answer. Check it in the AI settings.")?;
            answer.as_str().or_else(|| answer["text"].as_str()).unwrap_or_default().to_owned()
        }
        _ => return youdao(text).await,
    };
    if answer.trim().is_empty() { Err("No translation found".into()) } else { Ok(vec![answer]) }
}

/// The model to ask OpenAI for: a saved one that it switched off, or does on 14 January 2027, is replaced
/// by one of the same class. Another service may have a model of the same name, so it gets the saved one.
/// Source: https://developers.openai.com/api/docs/deprecations
fn current<'a>(base: &str, model: &'a str) -> &'a str {
    if !base.starts_with("https://api.openai.com") {
        return model;
    }
    match model {
        "gpt-3.5-turbo" | "gpt-4.1-nano" | "gpt-5-nano" | "gpt-4o" | "gpt-4o-mini" | "gpt-4.1" | "gpt-4.1-mini" => "gpt-6-luna",
        "gpt-5-mini" | "o4-mini" => "gpt-6.1-terra",
        "gpt-4" | "gpt-4-turbo" | "gpt-5" | "o1" | "o3" | "o3-mini" => "gpt-6.2-sol",
        other => other,
    }
}

/// A chat service with OpenAI's interface.
struct Chat<'a> {
    base: &'a str,
    model: &'a str,
    key: &'a str,
    proxy: &'a str,
    /// The name of the setting that holds the model, if there is one.
    setting: &'a str,
}

impl Chat<'_> {
    fn body(&self, text: &str) -> Value {
        let messages = json!([{"role": "system", "content": PROMPT}, {"role": "user", "content": text}]);
        let mut body = json!({"model": self.model, "messages": messages, "stream": false});
        if ["gpt-5", "gpt-6", "o1", "o3", "o4"].iter().any(|start| self.model.starts_with(start)) {
            // These models think first and accept no temperature.
            if self.base.starts_with("https://api.openai.com") {
                body["reasoning_effort"] = json!("low");
            }
            return body;
        }
        body["temperature"] = json!(0.7);
        if ["deepseek-flash", "glm-4.7-flash"].contains(&self.model) && self.setting.is_empty() {
            // Both think first unless they are told not to.
            body["thinking"] = json!({"type": "disabled"});
        }
        body
    }

    async fn ask(&self, text: &str) -> Result<String, String> {
        let url = format!("{}/chat/completions", self.base.trim_end_matches('/'));
        let request = Request::post(url, self.body(text)).bearer(self.key).allow_http();
        let reply = send(request, self.proxy).await?;
        if matches!(reply.status, 400 | 404) && reply.text().contains("model_not_found") {
            let model = ui::clean_line(self.model, 100);
            return Err(match self.setting {
                "" => format!("The service has no model \"{model}\" any more. Look for an update of Easy Variable."),
                setting => format!("The service has no model \"{model}\". Change \"{setting}\" in the extension settings."),
            });
        }
        let reply = reply.success()?.json()?;
        let answer = reply["choices"][0]["message"]["content"].as_str().ok_or("The service gave no translation")?;
        Ok(ui::clean_line(answer, 1000))
    }
}

/// Sends the request, through the user's proxy if one is set.
async fn send(request: Request, proxy: &str) -> Result<Reply, String> {
    if proxy.is_empty() {
        return request.send().await;
    }
    let address = url::Url::parse(proxy).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    let address = address.ok_or("The HTTP proxy in the extension settings is not an address such as http://127.0.0.1:7890")?;
    let proxy = reqwest::Proxy::all(address).map_err(|_| "The HTTP proxy in the extension settings cannot be used")?;
    let client = reqwest::Client::builder().proxy(proxy).redirect(reqwest::redirect::Policy::none()).timeout(request.timeout);
    let client = client.build().map_err(|_| "Could not start the HTTP client")?;
    let mut call = client.request(request.method, request.url).header("User-Agent", "Tezbar-Extension/0.1");
    for (name, value) in request.headers {
        call = call.header(name, value);
    }
    if let Body::Json(body) = request.body {
        call = call.json(&body);
    }
    let mut answer = call.send().await.map_err(|_| "Could not reach the service through the HTTP proxy")?;
    let (status, headers, mut body) = (answer.status().as_u16(), answer.headers().clone(), vec![]);
    while let Some(chunk) = answer.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
        if body.len() + chunk.len() > request.limit {
            return Err("The service response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, headers, body })
}

/// Google's mobile page first, then the interface that translation widgets use.
async fn google(proxy: &str, text: &str) -> Result<String, String> {
    let query = encode_component(text);
    let page = Request::get(format!("https://translate.google.com/m?sl=auto&tl=en&hl=en&q={query}"));
    if let Ok(page) = send(page, proxy).await {
        let found = if page.ok() { by_class(&page.text(), "result-container") } else { vec![] };
        if let Some(text) = found.into_iter().next() {
            return Ok(text);
        }
    }
    let request = Request::get(format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=en&dt=t&q={query}"));
    let reply = send(request, proxy).await?;
    if reply.status == 429 {
        return Err("Google is refusing automatic requests from this network. Try again later or use another service.".into());
    }
    let reply = reply.success()?.json()?;
    Ok(reply[0].as_array().into_iter().flatten().filter_map(|part| part[0].as_str()).collect())
}

async fn youdao(text: &str) -> Answer {
    let url = format!("https://www.youdao.com/m/result?word={}&lang=en", encode_component(text));
    let page = Request::get(url).follow().send().await?.success()?.text();
    let mut found: Vec<String> = elements(&page, |tag| has_class(tag, "trans-ce"))
        .into_iter()
        .flat_map(|block| elements(block, |tag| name(tag) == "a"))
        .map(plain)
        .filter(|text| !text.is_empty())
        .collect();
    if found.is_empty() {
        found = by_class(&page, "trans-content");
    }
    if found.is_empty() { Err("No translation found".into()) } else { Ok(found) }
}

fn by_class(html: &str, class: &str) -> Vec<String> {
    elements(html, |tag| has_class(tag, class)).into_iter().map(plain).filter(|text| !text.is_empty()).collect()
}

/// The name of a tag from what stands between `<` and `>`.
fn name(tag: &str) -> &str {
    tag.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default()
}

fn has_class(tag: &str, class: &str) -> bool {
    let value = tag.split_once("class=\"").and_then(|(_, rest)| rest.split_once('"'));
    value.is_some_and(|(names, _)| names.split_ascii_whitespace().any(|name| name == class))
}

/// The next tag at or after `from`: its start, its text and the position behind it.
fn tag(html: &str, from: usize) -> Option<(usize, &str, usize)> {
    let start = from + html.get(from..)?.find('<')?;
    let end = start + html[start..].find('>')?;
    Some((start, &html[start + 1..end], end + 1))
}

/// The inside of every element whose opening tag `wanted` accepts.
fn elements(html: &str, wanted: impl Fn(&str) -> bool) -> Vec<&str> {
    let (mut found, mut at) = (vec![], 0);
    while let Some((_, opening, inside)) = tag(html, at) {
        at = inside;
        if opening.starts_with('/') || !wanted(opening) {
            continue;
        }
        let (kind, mut depth, mut next) = (name(opening), 1, inside);
        while let Some((start, inner, after)) = tag(html, next) {
            next = after;
            if inner.strip_prefix('/').is_some_and(|closing| name(closing) == kind) {
                depth -= 1;
            } else if name(inner) == kind && !inner.ends_with('/') {
                depth += 1;
            }
            if depth == 0 {
                found.push(&html[inside..start]);
                at = after;
                break;
            }
        }
    }
    found
}

/// The text of an HTML fragment.
fn plain(html: &str) -> String {
    let (mut out, mut at) = (String::new(), 0);
    while let Some((start, _, after)) = tag(html, at) {
        out.push_str(&html[at..start]);
        at = after;
    }
    out.push_str(&html[at..]);
    ui::clean_line(&entities(&out), 1000)
}

fn entities(text: &str) -> String {
    let mut parts = text.split('&');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let decoded = part.split_once(';').and_then(|(name, rest)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((c, rest))
        });
        match decoded {
            Some((c, rest)) => {
                out.push(c);
                out.push_str(rest);
            }
            None => {
                out.push('&');
                out.push_str(part);
            }
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

const TENCENT: &str = "tmt.tencentcloudapi.com";
const JSON: &str = "application/json; charset=utf-8";

/// Tencent Cloud's TC3-HMAC-SHA256 signature for a POST request with this body.
fn signature(id: &str, secret: &str, time: i64, body: &str) -> String {
    let day = chrono::DateTime::from_timestamp(time, 0).unwrap_or_default().format("%Y-%m-%d").to_string();
    let call = format!("POST\n/\n\ncontent-type:{JSON}\nhost:{TENCENT}\n\ncontent-type;host\n{}", hex(&Sha256::digest(body)));
    let scope = format!("{day}/tmt/tc3_request");
    let text = format!("TC3-HMAC-SHA256\n{time}\n{scope}\n{}", hex(&Sha256::digest(call)));
    let key = [&*day, "tmt", "tc3_request"].iter().fold(format!("TC3{secret}").into_bytes(), |key, part| mac(&key, part));
    format!("TC3-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders=content-type;host, Signature={}", hex(&mac(&key, &text)))
}

async fn tencent(id: &str, secret: &str, time: i64, text: &str) -> Result<String, String> {
    let body = json!({"SourceText": text, "Source": "auto", "Target": "en", "ProjectId": 0}).to_string();
    let mut request = Request::new(reqwest::Method::POST, format!("https://{TENCENT}/"))
        .header("Authorization", signature(id, secret, time, &body))
        .header("X-TC-Action", "TextTranslate")
        .header("X-TC-Version", "2018-03-21")
        .header("X-TC-Region", "ap-guangzhou")
        .header("X-TC-Timestamp", time.to_string());
    request.body = Body::Bytes(body.into_bytes(), JSON.into());
    let reply = request.send().await?.success()?.json()?;
    let reply = &reply["Response"];
    let code = ui::text(&reply["Error"], "Code");
    if code.starts_with("AuthFailure") {
        return Err("Tencent rejected the SecretId or SecretKey. Check them in the extension settings.".into());
    }
    if !code.is_empty() {
        return Err(format!("Tencent could not translate this ({})", ui::clean_line(code, 100)));
    }
    Ok(ui::text(reply, "TargetText").to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_are_found_by_class_with_nested_tags() {
        let html = r#"<style>.trans-ce{}</style><div class="x trans-ce y"><div>a</div><a class="p">user&nbsp;name</a> <a>you &amp; me &#39;x&#x27; &bad; <b>ю</b></a></div><div class="trans-cell">no</div><p class="trans-ce">open"#;
        let blocks = elements(html, |tag| has_class(tag, "trans-ce"));
        assert_eq!(blocks.len(), 1);
        let links: Vec<String> = elements(blocks[0], |tag| name(tag) == "a").into_iter().map(plain).collect();
        assert_eq!(links, ["user name", "you & me 'x' &bad; ю"]);
        for odd in ["", "<", "<div class=\"trans-ce\"", "<é>", "&#xFFFFFFFF;", "&"] {
            by_class(odd, "trans-ce");
            entities(odd);
        }
    }

    #[test]
    fn requests_name_current_models_and_fit_them() {
        let openai = "https://api.openai.com/v1";
        for (saved, used) in [("gpt-3.5-turbo", "gpt-6-luna"), ("gpt-5-mini", "gpt-6.1-terra"), ("gpt-4", "gpt-6.2-sol"), ("gpt-6-luna", "gpt-6-luna"), ("new", "new")] {
            assert_eq!(current(openai, saved), used);
            assert_eq!(current("http://localhost:1234/v1", saved), saved);
        }
        let body = |base, model, setting| Chat { base, model, key: "k", proxy: "", setting }.body("имя");
        let luna = body(openai, "gpt-6-luna", "OpenAI Model");
        assert_eq!((&luna["reasoning_effort"], &luna["temperature"]), (&json!("low"), &Value::Null));
        let own = body("http://localhost:1234/v1", "m1", "OpenAI Model");
        assert_eq!((&own["reasoning_effort"], &own["temperature"], &own["thinking"]), (&Value::Null, &json!(0.7), &Value::Null));
        assert_eq!(body("https://api.deepseek.com", "deepseek-flash", "")["thinking"]["type"], "disabled");
    }

    #[test]
    fn the_tencent_signature_names_its_day_and_key() {
        let signed = signature("id", "secret", 1_551_113_065, "{}");
        assert!(signed.starts_with("TC3-HMAC-SHA256 Credential=id/2019-02-25/tmt/tc3_request, SignedHeaders=content-type;host, Signature="));
        assert_eq!(signed.rsplit('=').next().map(str::len), Some(64));
        assert!(!signed.contains("secret"));
    }
}
