//! Turning what the server sends into short records, and posts into text, Markdown and facets.
use super::api;
use crate::kit::{self, array, text};
use serde_json::{json, Value};
use tezbar_port_kit::{ui::{self, escape_markdown}, web};
use unicode_segmentation::UnicodeSegmentation;

pub const LONGEST_POST: usize = 300;
const LONGEST_BYTES: usize = 3000;

pub fn account(actor: &Value) -> Value {
    let viewer = &actor["viewer"];
    json!({
        "did": text(actor, "did"),
        "handle": ui::clean_line(text(actor, "handle"), 260),
        "name": ui::clean_line(text(actor, "displayName"), 300),
        "avatar": web::safe_link(text(actor, "avatar")),
        "about": ui::bounded(text(actor, "description"), 3000),
        "following": viewer["following"].as_str(),
        "follows": viewer["followedBy"].is_string(),
        "muted": viewer["muted"] == true,
        "blocking": viewer["blocking"].as_str(),
        "blocked": viewer["blockedBy"] == true,
    })
}

/// The display name, or the handle of an account without one.
pub fn name(account: &Value) -> &str {
    Some(text(account, "name")).filter(|s| !s.is_empty()).unwrap_or(text(account, "handle"))
}

/// A handle that still works, or else the permanent id.
pub fn address(account: &Value) -> &str {
    match text(account, "handle") {
        "" | "handle.invalid" => text(account, "did"),
        handle => handle,
    }
}

fn pictures(embed: &Value) -> Vec<Value> {
    let media = if embed["media"].is_object() { &embed["media"] } else { embed };
    let shown = |link: &str, alt: &str| web::safe_link(link).map(|link| json!([link, ui::clean_line(alt, 500)]));
    let mut found: Vec<Value> = array(&media["images"]).iter().take(4).filter_map(|i| shown(text(i, "thumb"), text(i, "alt"))).collect();
    if media["playlist"].is_string() {
        found.extend(shown(text(media, "thumbnail"), "Video"));
    }
    found
}

fn quoted(embed: &Value) -> Value {
    // A quote with pictures has the record one level deeper.
    let record = &embed["record"];
    let record = if record["record"].is_object() { &record["record"] } else { record };
    if !record["value"].is_object() || api::post_link(text(record, "uri")).is_none() {
        return Value::Null;
    }
    json!({"uri": record["uri"], "author": account(&record["author"]), "text": ui::bounded(text(&record["value"], "text"), 4000)})
}

/// The parts of a post that the screens use. `None` for something that is not a readable post.
pub fn post(view: &Value) -> Option<Value> {
    let (uri, cid, record) = (text(view, "uri"), text(view, "cid"), &view["record"]);
    api::post_link(uri)?;
    if cid.is_empty() || !record.is_object() {
        return None;
    }
    let external = &view["embed"]["external"];
    let external = if external.is_object() { external } else { &view["embed"]["media"]["external"] };
    let root = &record["reply"]["root"];
    let known_root = !text(root, "uri").is_empty() && !text(root, "cid").is_empty();
    Some(json!({
        "uri": uri, "cid": cid,
        "text": ui::bounded(text(record, "text"), 4000),
        "facets": array(&record["facets"]).iter().take(100).filter_map(facet).collect::<Vec<_>>(),
        "at": Some(text(record, "createdAt")).filter(|s| !s.is_empty()).unwrap_or(text(view, "indexedAt")),
        "author": account(&view["author"]),
        "likes": view["likeCount"].as_u64().unwrap_or(0),
        "reposts": view["repostCount"].as_u64().unwrap_or(0),
        "replies": view["replyCount"].as_u64().unwrap_or(0),
        "like": view["viewer"]["like"].as_str(),
        "repost": view["viewer"]["repost"].as_str(),
        "pictures": pictures(&view["embed"]),
        "external": web::safe_link(text(external, "uri")).map(|link| json!([link, ui::clean_line(text(external, "title"), 300)])),
        "quote": quoted(&view["embed"]),
        "root": if known_root { json!({"uri": root["uri"], "cid": root["cid"]}) } else { json!({"uri": uri, "cid": cid}) },
        "reply": known_root,
        "reason": "",
    }))
}

/// Start, end and link of a facet.
fn facet(facet: &Value) -> Option<Value> {
    let feature = array(&facet["features"]).first()?;
    let link = match text(feature, "$type") {
        "app.bsky.richtext.facet#link" => web::safe_link(text(feature, "uri"))?,
        "app.bsky.richtext.facet#mention" => api::profile_link(text(feature, "did")),
        "app.bsky.richtext.facet#tag" => format!("https://bsky.app/hashtag/{}", tezbar_extension_sdk::encode_component(text(feature, "tag"))),
        _ => return None,
    };
    Some(json!([facet["index"]["byteStart"].as_u64()?, facet["index"]["byteEnd"].as_u64()?, link]))
}

/// The posts of a feed: each once, without replies to accounts that are hidden.
pub fn feed(items: &Value) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = vec![];
    for item in array(items) {
        let Some(mut row) = post(&item["post"]) else { continue };
        let hidden = ["root", "parent"].iter().any(|part| item["reply"][part]["$type"] == "app.bsky.feed.defs#blockedPost");
        if hidden || !seen.insert(text(&row, "uri").to_owned()) {
            continue;
        }
        let reason = match text(&item["reason"], "$type") {
            "app.bsky.feed.defs#reasonRepost" => format!("Reposted by {}", name(&account(&item["reason"]["by"]))),
            "app.bsky.feed.defs#reasonPin" => "Pinned".into(),
            _ if row["reply"] == true => match name(&account(&item["reply"]["parent"]["author"])) {
                "" => "Reply".into(),
                parent => format!("Reply to {parent}"),
            },
            _ if row["quote"].is_object() => format!("Quotes {}", name(&row["quote"]["author"])),
            _ => String::new(),
        };
        if let Some(row) = row.as_object_mut() {
            row.insert("reason".into(), json!(reason));
        }
        rows.push(row);
    }
    rows
}

/// The text with its links. Byte positions come from the server and may be wrong.
fn linked(raw: &str, facets: &[Value]) -> String {
    let mut marks: Vec<(usize, usize, &str)> = facets
        .iter()
        .filter_map(|f| Some((usize::try_from(f[0].as_u64()?).ok()?, usize::try_from(f[1].as_u64()?).ok()?, f[2].as_str()?)))
        .collect();
    marks.sort_unstable();
    let (mut out, mut at) = (String::new(), 0);
    for (start, end, link) in marks {
        if start < at || end <= start {
            continue;
        }
        let (Some(before), Some(label)) = (raw.get(at..start), raw.get(start..end)) else { continue };
        out.push_str(&escape_markdown(before));
        out.push_str(&format!("[{}]({})", escape_markdown(&label.replace('\n', " ")), destination(link)));
        at = end;
    }
    out.push_str(&escape_markdown(raw.get(at..).unwrap_or_default()));
    out.replace('\n', "  \n")
}

/// An address that cannot end a Markdown link early.
fn destination(link: &str) -> String {
    link.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
}

pub fn markdown(post: &Value) -> String {
    let author = &post["author"];
    let mut out = format!("**{}** @{}\n\n{}", escape_markdown(name(author)), escape_markdown(address(author)), linked(text(post, "text"), array(&post["facets"])));
    if let (Some(link), Some(title)) = (post["external"][0].as_str(), post["external"][1].as_str()) {
        let title = if title.is_empty() { link } else { title };
        out.push_str(&format!("\n\n[{}]({})", escape_markdown(title), destination(link)));
    }
    for picture in array(&post["pictures"]) {
        if let (Some(link), Some(alt)) = (picture[0].as_str(), picture[1].as_str()) {
            out.push_str(&format!("\n\n![{}]({})", escape_markdown(alt), destination(link)));
        }
    }
    let quote = &post["quote"];
    if quote.is_object() {
        let body = format!("{} @{}\n{}", name(&quote["author"]), address(&quote["author"]), text(quote, "text"));
        let lines: Vec<String> = body.lines().map(|line| format!("> {}", escape_markdown(line))).collect();
        out.push_str(&format!("\n\n{}", lines.join("  \n")));
    }
    out
}

/// How long ago, in the shortest form.
pub fn ago(raw: &str) -> String {
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(raw.trim()) else { return String::new() };
    let minutes = chrono::Utc::now().signed_duration_since(at).num_minutes().max(0);
    match minutes {
        0 => "now".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", minutes / 60),
        1440..=43_199 => format!("{}d", minutes / 1440),
        _ => kit::moment(raw, "%-d %b %Y"),
    }
}

/// What is wrong with a new post, if anything.
pub fn check(raw: &str) -> Result<(), String> {
    let length = raw.graphemes(true).count();
    if raw.trim().is_empty() {
        Err("Write something first".into())
    } else if length > LONGEST_POST || raw.len() > LONGEST_BYTES {
        Err(format!("A post can have {LONGEST_POST} characters; this one has {length}"))
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub enum Mark {
    Link(String),
    Mention(String),
    Tag(String),
}

/// Links, mentions and hashtags with their byte positions.
pub fn marks(raw: &str) -> Vec<(usize, usize, Mark)> {
    let mut found = vec![];
    let mut at = 0;
    for word in raw.split(char::is_whitespace) {
        let start = at;
        at += word.len();
        // Every separator is one character, of one to three bytes.
        at += raw.get(at..).and_then(|rest| rest.chars().next()).map_or(0, char::len_utf8);
        let opened = word.trim_start_matches(['(', '[', '"', '\'', '«', '“']);
        let start = start + (word.len() - opened.len());
        let mut body = opened.trim_end_matches(['.', ',', ';', ':', '!', '?', '"', '\'', '»', '”', ']']);
        // A closing bracket belongs to the link only when the link also opened it.
        while body.ends_with(')') && body.matches(')').count() > body.matches('(').count() {
            body = body[..body.len() - 1].trim_end_matches(['.', ',', '!', '?']);
        }
        let mark = if body.starts_with("https://") || body.starts_with("http://") {
            web::safe_link(body).map(Mark::Link)
        } else if let Some(handle) = body.strip_prefix('@') {
            let labels: Vec<&str> = handle.split('.').collect();
            let valid = |label: &&str| !label.is_empty() && label.len() <= 63 && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            (labels.len() > 1 && handle.len() <= 253 && labels.iter().all(valid)).then(|| Mark::Mention(handle.to_lowercase()))
        } else if let Some(tag) = body.strip_prefix('#') {
            let valid = !tag.is_empty() && tag.graphemes(true).count() <= 64 && !tag.chars().all(|c| c.is_ascii_digit());
            valid.then(|| Mark::Tag(tag.into()))
        } else {
            None
        };
        if let Some(mark) = mark {
            found.push((start, start + body.len(), mark));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(record: Value) -> Value {
        json!({"uri": "at://did:plc:a/app.bsky.feed.post/1", "cid": "c1", "author": {"did": "did:plc:a", "handle": "a.example"}, "record": record})
    }

    #[test]
    fn marks_have_byte_positions() {
        let raw = "Привет @Me.example, (https://a.example/x_(y)) #тег! #1 @no 🎉 https://b.example.";
        let found = marks(raw);
        let texts: Vec<&str> = found.iter().map(|(a, b, _)| &raw[*a..*b]).collect();
        assert_eq!(texts, ["@Me.example", "https://a.example/x_(y)", "#тег", "https://b.example"]);
        assert_eq!(found[0].2, Mark::Mention("me.example".into()));
        assert_eq!(found[2].2, Mark::Tag("тег".into()));
        assert!(marks("").is_empty() && marks("  \u{2003} @ # http://").is_empty());
    }

    #[test]
    fn posts_have_a_length_limit_in_characters() {
        assert!(check(&"é👩‍👩‍👧".repeat(100)).is_ok());
        assert!(check(&"я".repeat(300)).is_ok());
        assert!(check(&"я".repeat(301)).unwrap_err().contains("301"));
        assert!(check(" \n ").is_err());
    }

    #[test]
    fn a_link_is_placed_only_on_whole_characters() {
        let link = "https://a.example/(1)";
        assert_eq!(linked("Да *x*", &[json!([0, 4, link])]), "[Да](https://a.example/%281%29) \\*x\\*");
        for bad in [json!([1, 4, link]), json!([4, 400, link]), json!([4, 2, link]), json!(["a", 2, link])] {
            assert_eq!(linked("Да x", &[bad]), "Да x");
        }
    }

    #[test]
    fn strange_posts_are_left_out() {
        assert!(post(&json!(null)).is_none() && post(&json!({"uri": "x"})).is_none());
        let reply = json!({"text": "b", "reply": {"root": {"uri": "at://did:plc:z/app.bsky.feed.post/0", "cid": "c0"}}});
        assert_eq!(post(&view(reply)).unwrap()["root"]["cid"], "c0");
        let items = json!([
            {"post": view(json!({"text": "a"}))},
            {"post": view(json!({"text": "a"}))},
            {"post": 5},
        ]);
        let rows = feed(&items);
        assert_eq!((rows.len(), &rows[0]["root"]["cid"]), (1, &json!("c1")));
        let hidden = json!([{"post": view(json!({"text": "a"})), "reply": {"root": {"$type": "app.bsky.feed.defs#blockedPost"}}}]);
        assert!(feed(&hidden).is_empty());
    }

    #[test]
    fn markdown_shows_pictures_links_and_the_quote() {
        let mut raw = view(json!({"text": "Hi\nthere"}));
        raw["embed"] = json!({
            "media": {"images": [{"thumb": "https://cdn.example/a", "alt": "A [cat]"}, {"thumb": "javascript:1", "alt": ""}]},
            "record": {"record": {"uri": "at://did:plc:b/app.bsky.feed.post/2", "author": {"handle": "b.example"}, "value": {"text": "Old\nnews"}}},
        });
        let shown = markdown(&post(&raw).unwrap());
        assert!(shown.contains("![A \\[cat\\]](https://cdn.example/a)") && !shown.contains("javascript"));
        assert!(shown.contains("Hi  \nthere") && shown.contains("> Old  \n> news"), "{shown}");
        assert_eq!((ago("x"), ago("2020-01-05T00:00:00Z").ends_with("2020")), (String::new(), true));
    }
}
