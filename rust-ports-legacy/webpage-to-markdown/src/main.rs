use reqwest::{redirect::Policy, Client, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::{Host, Url};

const COMMAND: &str = "webpage-to-markdown";
const MAX_BODY: usize = 1024 * 1024;
const MAX_MARKDOWN: usize = 512 * 1024;
const MAX_PREVIEW: usize = 96 * 1024;

fn public_page(input: &str) -> Result<Url, String> {
    let invalid = "Enter a public HTTP or HTTPS webpage URL";
    if input.len() > 4096 || input.chars().any(char::is_control) {
        return Err(invalid.into());
    }
    let url = Url::parse(input).map_err(|_| invalid)?;
    let public_name = match url.host() {
        Some(Host::Domain(host)) => {
            let name = host.trim_end_matches('.');
            name.contains('.')
                && ![".local", ".localhost", ".internal", ".test", ".home.arpa"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
        }
        Some(Host::Ipv4(ip)) => {
            !ip.is_loopback()
                && !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_unspecified()
                && ip.octets()[0] < 224
                && ip.octets()[0] != 0
                && !(ip.octets()[0] == 100 && matches!(ip.octets()[1], 64..=127))
        }
        Some(Host::Ipv6(ip)) => ip.segments()[0] & 0xe000 == 0x2000,
        None => false,
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !public_name
    {
        return Err(invalid.into());
    }
    Ok(url)
}

fn reader_origin() -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    if let Some(value) = std::env::var_os("TEZBAR_WEBPAGE_MARKDOWN_FIXTURE_ORIGIN") {
        let origin = Url::parse(value.to_str().ok_or("Invalid fixture origin")?)
            .map_err(|_| "Invalid fixture origin")?;
        if origin.scheme() == "http"
            && origin.host_str() == Some("127.0.0.1")
            && origin.port().is_some()
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none()
            && origin.username().is_empty()
            && origin.password().is_none()
        {
            return Ok(origin);
        }
        return Err("Fixture origin must be a numeric loopback HTTP origin".into());
    }
    Ok(Url::parse("https://r.jina.ai/").unwrap())
}

async fn read_page(source: &Url, prefs: &Value) -> Result<Value, String> {
    let key = prefs["jinaApiKey"].as_str().unwrap_or("").trim();
    if !key.is_empty() && source.as_str().contains(key) {
        return Err("Remove the Jina API key from the source URL".into());
    }
    let mut target = source.clone();
    target.set_fragment(None);
    let reader = format!("{}{target}", reader_origin()?);
    let client = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(22))
        .build()
        .map_err(|_| "Could not initialize Jina Reader")?;
    let mut request = client.get(reader).header("Accept", "application/json");
    if prefs["includeLinksSummary"] == true {
        request = request.header("X-With-Links-Summary", "true");
    }
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| "Could not reach Jina Reader")?;
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => return Err("Jina Reader rate limit reached. Try again later or add your own key in extension preferences.".into()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err("Jina Reader rejected the request. Check your key or try another public webpage.".into()),
        code if !code.is_success() => return Err(format!("Jina Reader returned HTTP {}", code.as_u16())),
        _ => {}
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err("Jina Reader returned a page that is too large".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the Jina response")?
    {
        if chunk.len() > MAX_BODY - bytes.len() {
            return Err("Jina Reader returned a page that is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let response: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Jina Reader returned invalid JSON")?;
    format_page(&response["data"], source, prefs, key)
}

fn format_page(article: &Value, source: &Url, prefs: &Value, key: &str) -> Result<Value, String> {
    let content = article["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Jina Reader did not return page content")?;
    let redact = |text: &str| {
        if key.is_empty() {
            text.to_owned()
        } else {
            text.replace(key, "[redacted]")
        }
    };
    let title = redact(article["title"].as_str().unwrap_or("Webpage"))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect::<String>();
    let mut markdown = redact(content);
    if !markdown.starts_with("# ") {
        markdown = format!("# {title}\n\n{markdown}");
    }
    if prefs["includeLinksSummary"] == true {
        if let Some(links) = article["links"].as_object() {
            let mut summary = String::new();
            for (label, target) in links.iter().take(150) {
                let Some(target) = target
                    .as_str()
                    .filter(|text| key.is_empty() || !text.contains(key))
                else {
                    continue;
                };
                if let Ok(url) = public_page(target) {
                    let label: String = redact(label)
                        .chars()
                        .map(|c| {
                            if c.is_control() || matches!(c, '[' | ']' | '\\') {
                                ' '
                            } else {
                                c
                            }
                        })
                        .take(160)
                        .collect();
                    let target = url.as_str().replace('(', "%28").replace(')', "%29");
                    summary.push_str(&format!("- [{label}]({target})\n"));
                }
            }
            if !summary.is_empty() {
                markdown.push_str("\n\n## Links\n\n");
                markdown.push_str(&summary);
            }
        }
    }
    let words = markdown.split_whitespace().count();
    let minutes = words.div_ceil(200);
    if prefs["prependFrontMatter"] == true {
        let converted = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        markdown = format!(
            "---\ntitle: {}\nsource_url: {}\nword_count: {words}\nreading_time: \"{minutes} min read\"\ndate_converted: {}\n---\n\n{markdown}",
            json!(title), json!(source.as_str()), json!(converted)
        );
    }
    if markdown.len() > MAX_MARKDOWN {
        return Err("Jina Reader returned a page that is too large".into());
    }
    Ok(json!({
        "markdown":markdown,"source":source.as_str(),"title":title,"words":words,"minutes":minutes,
        "showMetadata":prefs["includeMetadata"].as_bool().unwrap_or(true)
    }))
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn preview(markdown: &str) -> String {
    let last = markdown.floor_char_boundary(markdown.len().min(MAX_PREVIEW));
    // A document preview must not make additional requests to article image origins.
    let mut preview = markdown[..last]
        .replace("![", "&#33;[")
        .replace('<', "&lt;");
    if last < markdown.len() {
        preview.push_str("\n\nPreview shortened. Use Copy Markdown for the full content.");
    }
    preview
}

fn render(doc: &Value) -> Value {
    let metadata = if doc["showMetadata"] == true {
        let labels = [
            (
                "Source",
                doc["source"].as_str().unwrap_or_default().to_string(),
            ),
            ("Word Count", doc["words"].to_string()),
            ("Reading Time", format!("{} min read", doc["minutes"])),
        ];
        vec![node(
            "Detail.Metadata",
            json!({}),
            labels
                .into_iter()
                .map(|(label, text)| {
                    node(
                        "Detail.Metadata.Label",
                        json!({"title":label,"text":text}),
                        vec![],
                    )
                })
                .collect(),
        )]
    } else {
        vec![]
    };
    let title = doc["title"].as_str().unwrap_or("Webpage to Markdown");
    let root = node(
        "Detail",
        json!({"navigationTitle":title,"markdown":preview(doc["markdown"].as_str().unwrap_or_default())}),
        metadata,
    );
    sdk::view(
        title,
        root,
        vec![
            json!({"id":"copy","title":"Copy Markdown","kind":"Action.CopyToClipboard"}),
            json!({"id":"open","title":"Open Original URL","kind":"Action.OpenInBrowser"}),
        ],
    )
}

struct Reader;

impl Extension for Reader {
    fn id(&self) -> &'static str {
        "com.tezbar.native.webpage-to-markdown"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[COMMAND]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if command != COMMAND {
                return Err("Unknown Webpage to Markdown command".into());
            }
            if operation == "extension:run-command" {
                *state = Value::Null;
                let source = payload["argumentValues"]["url"]
                    .as_str()
                    .unwrap_or("")
                    .trim();
                match public_page(source) {
                    Ok(url) => match read_page(&url, &payload["preferences"]).await {
                        Ok(document) => {
                            *state = document;
                            return Ok(render(state));
                        }
                        Err(err) => return Ok(error_view(&err)),
                    },
                    Err(err) => return Ok(error_view(&err)),
                }
            }
            if operation != "extension:invoke-action" {
                return Ok(sdk::unchanged());
            }
            if !state.is_object() || !state["source"].is_string() {
                return Err("Convert a webpage before running this action".into());
            }
            let reply = match payload["actionId"].as_str() {
                Some("copy") => {
                    sdk::copy(ctx, state["markdown"].as_str().unwrap_or_default()).await?
                }
                Some("open") => {
                    sdk::open(ctx, state["source"].as_str().unwrap_or_default()).await?
                }
                _ => return Err("Unknown action".into()),
            };
            if reply == false || reply["ok"] == false {
                return Err("Tezbar could not complete the action".into());
            }
            Ok(sdk::unchanged())
        })
    }
}

fn error_view(message: &str) -> Value {
    sdk::view(
        "Webpage to Markdown",
        node(
            "Detail",
            json!({"markdown":format!("# Unable to convert webpage\n\n{message}")}),
            vec![],
        ),
        vec![],
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Reader).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_web_urls() {
        for url in [
            "file:///secret",
            "http://[::1]",
            "http://127.0.0.1",
            "http://192.168.1.1",
            "https://user:pw@example.com",
            "https://printer.local",
        ] {
            assert!(public_page(url).is_err(), "{url}");
        }
        assert!(public_page("https://example.com/path?lang=fr#part").is_ok());
    }

    #[test]
    fn generated_metadata_and_preview_exclude_unsafe_markup_and_reflected_key() {
        let page = format_page(&json!({
            "title":"Title\nwith fixture-key", "content":"Body ![picture](https://images.example.com/a.png)",
            "links":{"Source":"https://example.com","Private":"http://127.0.0.1"}
        }), &public_page("https://example.com/page").unwrap(), &json!({
            "prependFrontMatter":true,"includeLinksSummary":true
        }), "fixture-key").unwrap();
        let markdown = page["markdown"].as_str().unwrap();
        assert!(markdown.starts_with("---\ntitle: \"Title with [redacted]\""));
        assert!(markdown.contains("## Links"));
        assert!(!markdown.contains("127.0.0.1"));
        assert!(!markdown.contains("fixture-key"));
        assert!(preview(markdown).contains("&#33;["));
    }
}
