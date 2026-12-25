//! What Context7 answers, in the shape the screens use.
use crate::kit::{self, array, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk::encode_component;
use tezbar_port_kit::{
    ui,
    web::{Reply, Request},
};

pub const SITE: &str = "https://context7.com";
pub const LIMIT: &str = "Request Limit Reached";
/// How much documentation of a library is asked for, in tokens.
const TOKENS: u32 = 25_000;

/// The address behind a redirect, if it stays at Context7: the key must not go anywhere else.
fn redirect(body: &Value) -> Option<String> {
    let target = text(body, "redirectUrl");
    if target.is_empty() {
        return None;
    }
    let base = url::Url::parse(SITE).ok()?;
    let next = base.join(target).ok()?;
    (next.origin() == base.origin()).then(|| next.into())
}

async fn get(payload: &Value, path: &str) -> Result<Value, Fault> {
    let key = kit::pref(payload, "apiKey");
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::setup("Check the API Key", "The Context7 API key in the settings has spaces or characters that cannot be part of a key."));
    }
    let send = |url: String| {
        let mut request = Request::get(url).header("Accept", "application/json").timeout(25).limit(16 * 1024 * 1024);
        if !key.is_empty() {
            request = request.bearer(&key);
        }
        request.send()
    };
    let mut reply = send(format!("{SITE}{path}")).await?;
    if reply.status == 301 {
        if let Some(next) = reply.json().ok().and_then(|body| redirect(&body)) {
            reply = send(next).await?;
        }
    }
    if reply.status == 200 { Ok(reply.json()?) } else { Err(refusal(&reply, &key)) }
}

fn refusal(reply: &Reply, key: &str) -> Fault {
    let body = reply.json().unwrap_or_default();
    let mut said = ui::clean_line(body["message"].as_str().or(body["error"].as_str()).unwrap_or_default(), 300);
    if !key.is_empty() {
        said = said.replace(key, "[hidden]");
    }
    let or = |general: &str| if said.is_empty() { general.to_owned() } else { said.clone() };
    match reply.status {
        202 => Fault::titled("Not Ready Yet", "Context7 is still preparing this library. Try again in a few minutes."),
        301 => Fault::titled("Library Moved", "Context7 moved this library and did not say where to. Search for it again."),
        401 => Fault::setup("API Key Refused", "Context7 does not accept the API key. Change it in the extension settings, or remove it to go on without one."),
        402 => Fault::titled("Spending Limit Reached", or("Look at your plan on context7.com.")),
        403 => Fault::titled("Access Refused", or("This library is not open to you.")),
        404 => Fault::titled("Not Found", or("Context7 does not have this library.")),
        422 => Fault::titled("Not Available", or("Context7 cannot offer documentation for this library.")),
        429 if reply.header("context7-quota-tier") == Some("anonymous") => {
            Fault::setup(LIMIT, "The free requests without an API key are used up. A key from context7.com/dashboard in the extension settings raises the limit.")
        }
        429 => match reply.header("retry-after").and_then(|wait| wait.trim().parse::<u64>().ok()) {
            Some(seconds) => Fault::titled(LIMIT, format!("Context7 allows no more requests now. Try again in {}.", kit::count(seconds, "second"))),
            None => Fault::titled(LIMIT, "Context7 allows no more requests now. Try again later."),
        },
        status @ 500..=599 => Fault::titled("Context7 Has a Problem", format!("It answered with an error (HTTP {status}). Try again in a moment.")),
        status => Fault::titled("Request Failed", or(&format!("Context7 answered with HTTP {status}."))),
    }
}

/// What a list row needs to know about a library.
fn library(raw: &Value) -> Option<Value> {
    let id = library_id(text(raw, "id"))?;
    let name = [text(raw, "name"), text(raw, "title")].into_iter().find(|name| !name.trim().is_empty()).map_or_else(|| id.clone(), |name| ui::clean_line(name, 300));
    let mut found = json!({"id": id, "name": name});
    for field in ["trustScore", "totalSnippets", "stars"] {
        if raw[field].is_number() {
            found[field] = raw[field].clone();
        }
    }
    if let Some(updated) = raw["lastUpdateDate"].as_str() {
        found["updated"] = json!(chrono::DateTime::parse_from_rfc3339(updated).ok().map(|date| date.timestamp_millis()));
    }
    Some(found)
}

/// An id such as `/vercel/next.js`, from what the user typed.
pub fn library_id(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.trim().split('/').filter(|part| !matches!(*part, "" | "." | "..")).collect();
    let fits = !parts.is_empty() && raw.len() <= 500 && !raw.trim().chars().any(|c| c.is_control() || c.is_whitespace());
    fits.then(|| format!("/{}", parts.join("/")))
}

/// Libraries, and whether a rule of the user's team left some out.
fn libraries(body: &Value) -> Option<(Vec<Value>, bool)> {
    let rows = body.as_array().or(body["results"].as_array())?;
    Some((rows.iter().filter_map(library).collect(), body["searchFilterApplied"] == true))
}

fn odd() -> Fault {
    Fault::titled("Could Not Read the Answer", "Context7 sent an answer this extension does not understand.")
}

/// The older address returns 30 libraries instead of 5, but only the newer one is documented and
/// therefore the second try.
pub async fn search(payload: &Value, query: &str) -> Result<(Vec<Value>, bool), Fault> {
    let word = encode_component(query);
    let first = get(payload, &format!("/api/v1/search?query={word}")).await.ok().and_then(|body| libraries(&body));
    if let Some((rows, filtered)) = first.filter(|(rows, filtered)| !rows.is_empty() || !filtered) {
        return Ok((rows, filtered));
    }
    libraries(&get(payload, &format!("/api/v2/libs/search?libraryName={word}&query={word}")).await?).ok_or_else(odd)
}

/// The start of a library's documentation, to browse and to search on this computer.
pub async fn browse(payload: &Value, id: &str) -> Result<Vec<Value>, Fault> {
    let path = id.split('/').map(encode_component).collect::<Vec<_>>().join("/");
    let body = get(payload, &format!("/api/v1{path}?type=json&tokens={TOKENS}")).await?;
    Ok(body["snippets"].as_array().ok_or_else(odd)?.iter().map(code).collect())
}

/// What the search of Context7 finds in one library.
pub async fn context(payload: &Value, id: &str, query: &str) -> Result<Vec<Value>, Fault> {
    let body = get(payload, &format!("/api/v2/context?libraryId={}&query={}&type=json", encode_component(id), encode_component(query))).await?;
    if !body.is_object() {
        return Err(odd());
    }
    Ok(array(&body["codeSnippets"]).iter().map(code).chain(array(&body["infoSnippets"]).iter().map(prose)).collect())
}

fn code(raw: &Value) -> Value {
    let mut parts = vec![text(raw, "codeDescription").trim().to_owned()];
    for block in array(&raw["codeList"]) {
        let language = [text(block, "language"), text(raw, "codeLanguage")].into_iter().map(str::trim).find(|name| !name.is_empty()).unwrap_or_default();
        parts.push(kit::fenced(text(block, "code").trim(), language));
    }
    parts.retain(|part| !part.is_empty());
    let title = [text(raw, "codeTitle"), text(raw, "pageTitle")].into_iter().find(|title| !title.trim().is_empty()).unwrap_or("Code Snippet");
    json!({
        "title": ui::clean_line(title, 300),
        "subtitle": subtitle(text(raw, "codeDescription"), text(raw, "pageTitle"), text(raw, "codeId")),
        "content": ui::bounded(&parts.join("\n\n"), 200_000), "source": text(raw, "codeId"), "kind": "code",
    })
}

fn prose(raw: &Value) -> Value {
    let path = ui::clean_line(text(raw, "breadcrumb"), 300);
    let body = text(raw, "content").trim();
    json!({
        "title": if path.is_empty() { "Documentation Snippet" } else { &path },
        "subtitle": subtitle("", "", text(raw, "pageId")),
        "content": ui::bounded(&if path.is_empty() { body.to_owned() } else { format!("Section: {path}\n\n{body}") }, 200_000),
        "source": text(raw, "pageId"), "kind": "docs",
    })
}

/// Titles repeat a lot, so this line tells snippets apart: the description, else the page, else
/// the file.
fn subtitle(description: &str, page: &str, source: &str) -> String {
    let (description, page) = (ui::clean_line(description, 2000), ui::clean_line(page, 300));
    if !description.is_empty() {
        let start: String = description.chars().take(89).collect();
        return if description.chars().count() > 90 { format!("{}…", start.trim_end()) } else { description };
    }
    if !page.is_empty() && page != "Unknown" {
        return page;
    }
    let (path, anchor) = source.split_once('#').unwrap_or((source, ""));
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(anchor).to_owned()
}

/// The web page of a snippet.
pub fn source_url(source: &str) -> Option<String> {
    match source {
        "" => None,
        full if full.starts_with("https://") || full.starts_with("http://") => Some(full.to_owned()),
        path if path.starts_with('/') => Some(format!("{SITE}{path}")),
        bare => Some(format!("https://{bare}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries_come_in_two_shapes() {
        let raw = json!({"id": "/vercel/next.js", "title": "Next.js", "stars": -1, "trustScore": 10, "totalSnippets": "x", "lastUpdateDate": "2026-01-02T03:04:05.678Z"});
        let (rows, filtered) = libraries(&json!({"results": [raw, {"title": "no id"}, 5], "searchFilterApplied": true})).unwrap();
        assert!(filtered && rows == [json!({"id": "/vercel/next.js", "name": "Next.js", "stars": -1, "trustScore": 10, "updated": 1_767_323_045_678_i64})]);
        assert_eq!(libraries(&json!([{"id": "/a/b"}])).unwrap(), (vec![json!({"id": "/a/b", "name": "/a/b"})], false));
        assert_eq!(libraries(&json!("Rate limited")), None);
    }

    #[test]
    fn ids_are_checked() {
        assert_eq!(library_id(" vercel/next.js ").as_deref(), Some("/vercel/next.js"));
        assert_eq!(library_id("/a/../b/").as_deref(), Some("/a/b"));
        for bad in ["", "/", "../..", "a b", "a\nb", &"ж".repeat(400)] {
            assert_eq!(library_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn redirects_stay_at_context7() {
        assert_eq!(redirect(&json!({"redirectUrl": "/api/v2/context?libraryId=/a/b"})).as_deref(), Some("https://context7.com/api/v2/context?libraryId=/a/b"));
        for bad in ["https://evil.example/a", "//evil.example/a", "http://context7.com/a", "https://context7.com.evil.example", ""] {
            assert_eq!(redirect(&json!({"redirectUrl": bad})), None, "{bad}");
        }
    }

    #[test]
    fn snippets_become_markdown() {
        let made = code(&json!({"codeTitle": "Basic", "codeDescription": " Does it 🚀\nwell ", "codeLanguage": "tsx", "codeId": "https://x.dev/a.md#s1",
            "codeList": [{"language": "", "code": "a```b\n"}, {"language": "bash", "code": "ls"}]}));
        assert_eq!(made["content"], "Does it 🚀\nwell\n\n````tsx\na```b\n````\n\n```bash\nls\n```");
        assert_eq!((text(&made, "title"), text(&made, "subtitle")), ("Basic", "Does it 🚀 well"));
        let made = prose(&json!({"breadcrumb": "A > B", "content": "Текст", "pageId": "x.dev/docs/page.mdx#_s_3"}));
        assert_eq!((text(&made, "content"), text(&made, "subtitle")), ("Section: A > B\n\nТекст", "page.mdx"));
        assert_eq!(text(&code(&json!(null)), "title"), "Code Snippet");
    }

    #[test]
    fn subtitles_tell_snippets_apart() {
        let long = subtitle(&"ж🚀".repeat(60), "", "");
        assert!(long.chars().count() == 90 && long.ends_with('…'));
        assert_eq!(subtitle(&"я".repeat(90), "", ""), "я".repeat(90));
        assert_eq!([subtitle("", "Unknown", "a/b/"), subtitle("", "Page", "a/b"), subtitle("", "", "#_s_3"), subtitle("", "", "")], ["b", "Page", "_s_3", ""]);
    }

    #[test]
    fn sources_become_links() {
        assert_eq!([source_url("https://a.b/c"), source_url("/a/b"), source_url("a.b/c"), source_url("")],
            [Some("https://a.b/c".into()), Some("https://context7.com/a/b".into()), Some("https://a.b/c".into()), None]);
    }
}
