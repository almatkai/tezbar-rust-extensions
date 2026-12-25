//! Links of Instagram, and the media inside its answers and pages. No requests happen here.
use crate::kit::{array, text};
use serde_json::Value;
use tezbar_port_kit::web;

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Post(String),
    /// The user name, and the number of one story.
    Story(String, Option<String>),
    Highlight(String),
}

impl Link {
    /// The plain address, without tracking parameters.
    pub fn address(&self) -> String {
        match self {
            Self::Post(code) => format!("https://www.instagram.com/p/{code}/"),
            Self::Story(user, Some(id)) => format!("https://www.instagram.com/stories/{user}/{id}/"),
            Self::Story(user, None) => format!("https://www.instagram.com/stories/{user}/"),
            Self::Highlight(id) => format!("https://www.instagram.com/stories/highlights/{id}/"),
        }
    }
}

fn digits(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 30 && raw.bytes().all(|b| b.is_ascii_digit())
}

pub fn parse(raw: &str) -> Option<Link> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let link = url::Url::parse(&web::safe_link(&full)?).ok()?;
    if !matches!(link.host_str()?, "instagram.com" | "www.instagram.com" | "m.instagram.com") {
        return None;
    }
    let parts: Vec<&str> = link.path_segments()?.filter(|part| !part.is_empty()).collect();
    let user = |name: &str| name.len() <= 60 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'));
    let code = |code: &str| code.len() <= 100 && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    match parts[..] {
        ["stories", "highlights", id] if digits(id) => Some(Link::Highlight(id.into())),
        ["stories", name] if user(name) && name != "highlights" => Some(Link::Story(name.into(), None)),
        ["stories", name, id] if user(name) && digits(id) => Some(Link::Story(name.into(), Some(id.into()))),
        ["p" | "reel" | "reels", id] if code(id) => Some(Link::Post(id.into())),
        [name, "p" | "reel" | "reels", id] if user(name) && code(id) => Some(Link::Post(id.into())),
        _ => None,
    }
}

/// One photo or video.
#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    pub url: String,
    pub video: bool,
    /// A still picture of it, for the grid.
    pub picture: String,
    pub id: String,
}

/// Only addresses of Instagram's own file servers.
fn file(raw: &str) -> Option<String> {
    let link = web::safe_link(raw)?;
    let host = url::Url::parse(&link).ok()?.host_str()?.to_owned();
    let own = ["cdninstagram.com", "fbcdn.net"].iter().any(|known| host == *known || host.strip_suffix(known).is_some_and(|rest| rest.ends_with('.')));
    (link.starts_with("https://") && own).then_some(link)
}

/// When a file address stops working, in seconds since 1970.
pub fn expires(link: &str) -> Option<i64> {
    let link = url::Url::parse(link).ok()?;
    let (_, value) = link.query_pairs().find(|(name, _)| name == "oe")?;
    i64::from_str_radix(&value, 16).ok()
}

/// The media of a direct answer: `data.xdt_shortcode_media`.
pub fn from_query(post: &Value) -> Option<Vec<Media>> {
    let one = |node: &Value| {
        let picture = file(text(node, "display_url"));
        let video = text(node, "__typename").contains("Video") || node["is_video"] == true;
        let url = if video { file(text(node, "video_url"))? } else { picture.clone()? };
        Some(Media { url, video, picture: picture.unwrap_or_default(), id: text(node, "id").into() })
    };
    if !text(post, "__typename").contains("Sidecar") {
        return Some(vec![one(post)?]);
    }
    let children = array(&post["edge_sidecar_to_children"]["edges"]);
    let all: Option<Vec<Media>> = children.iter().map(|edge| one(&edge["node"])).collect();
    all.filter(|all| !all.is_empty())
}

fn largest(versions: &Value) -> Option<String> {
    let size = |v: &Value| v["width"].as_u64().unwrap_or(0).saturating_mul(v["height"].as_u64().unwrap_or(0));
    // The first of equally large ones: Instagram lists the best first.
    array(versions).iter().rev().filter_map(|v| Some((size(v), file(text(v, "url"))?))).max_by_key(|(size, _)| *size).map(|(_, url)| url)
}

/// One item of a page: a photo, or a video with its cover.
fn item(node: &Value) -> Option<Media> {
    let picture = largest(&node["image_versions2"]["candidates"]);
    let video = largest(&node["video_versions"]);
    let wants_video = node["media_type"] == 2 || !array(&node["video_versions"]).is_empty();
    let id = match &node["pk"] {
        Value::Number(n) => n.to_string(),
        other => other.as_str().unwrap_or_default().into(),
    };
    let url = if wants_video { video? } else { picture.clone()? };
    Some(Media { url, video: wants_video, picture: picture.unwrap_or_default(), id })
}

/// Everything of a post, or nothing when the page does not hold all of it.
fn post(node: &Value) -> Option<Vec<Media>> {
    if node["__typename"].is_string() && node["display_url"].is_string() {
        return from_query(node);
    }
    let parts = array(&node["carousel_media"]);
    if node["media_type"] == 8 || !parts.is_empty() {
        let all: Vec<Media> = parts.iter().map(item).collect::<Option<_>>()?;
        let complete = node["carousel_media_count"].as_u64().is_none_or(|count| count == all.len() as u64);
        return (complete && !all.is_empty()).then_some(all);
    }
    Some(vec![item(node)?])
}

/// The first answer of `look` for any object inside `value`.
fn search<T>(value: &Value, look: &impl Fn(&Value) -> Option<T>) -> Option<T> {
    match value {
        Value::Object(fields) => look(value).or_else(|| fields.values().find_map(|inner| search(inner, look))),
        Value::Array(list) => list.iter().find_map(|inner| search(inner, look)),
        _ => None,
    }
}

/// The JSON blocks of a page source.
fn blocks(page: &str) -> impl Iterator<Item = Value> + '_ {
    page.split("<script").skip(1).filter_map(|part| {
        let (_, body) = part.split_once('>')?;
        let body = body.split("</script").next()?.trim();
        body.starts_with(['{', '[']).then(|| serde_json::from_str(body).ok())?
    })
}

/// Whether a text is the source of an Instagram page at all.
pub fn is_page(text: &str) -> bool {
    text.len() > 200 && text.contains("<script") && text.contains("instagram")
}

/// What `link` shows, if this page source holds it completely.
pub fn from_page(page: &str, link: &Link) -> Option<Vec<Media>> {
    let look = |node: &Value| match link {
        Link::Post(code) => (node["code"] == code.as_str() || node["shortcode"] == code.as_str()).then(|| post(node))?,
        Link::Story(user, id) => {
            let items = array(&node["items"]);
            let own = node["user"]["username"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(user));
            if items.is_empty() || !own || text(node, "id").starts_with("highlight:") {
                return None;
            }
            let all: Vec<Media> = items.iter().filter_map(item).collect();
            match id {
                Some(id) => all.into_iter().find(|media| media.id == *id).map(|media| vec![media]),
                // Without a number the link means whichever story is open, which is clear only for one.
                None => (all.len() == 1 && items.len() == 1).then_some(all),
            }
        }
        Link::Highlight(id) => {
            let items = array(&node["items"]);
            if items.is_empty() || node["id"].as_str().and_then(|own| own.strip_prefix("highlight:")) != Some(id) {
                return None;
            }
            items.iter().map(item).collect()
        }
    };
    blocks(page).find_map(|block| search(&block, &look))
}

/// The picture of the public page for embedding a post. Only single photos are complete there.
pub fn from_embed(page: &str) -> Option<Vec<Media>> {
    if !page.contains("data-media-type=\"GraphImage\"") {
        return None;
    }
    let (_, tag) = page.split_once("class=\"EmbeddedMediaImage\"")?;
    let tag = tag.split('>').next()?.replace("&amp;", "&");
    let part = |name: &str| Some(tag.split_once(&format!(" {name}=\""))?.1.split('"').next()?.to_owned());
    let sizes = part("srcset").unwrap_or_default();
    let sized = sizes.split(',').filter_map(|entry| {
        let (link, width) = entry.trim().rsplit_once(' ')?;
        Some((width.strip_suffix('w')?.parse::<u32>().ok()?, file(link)?))
    });
    let best = sized.max_by_key(|(width, _)| *width).map(|(_, link)| link);
    let url = best.or_else(|| file(&part("src")?))?;
    Some(vec![Media { picture: url.clone(), url, video: false, id: String::new() }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CDN: &str = "https://scontent.cdninstagram.com/";

    fn photo(name: &str) -> Value {
        json!({"pk": name, "media_type": 1, "image_versions2": {"candidates": [
            {"url": format!("{CDN}{name}-s.jpg"), "width": 10, "height": 10}, {"url": format!("{CDN}{name}.jpg"), "width": 100, "height": 100}]}})
    }

    fn page(data: &Value) -> String {
        format!("<html>instagram{}<script>let a = 1;</script><script type=\"application/json\">{{broken</script><script type=\"application/json\">{data}</script>", " ".repeat(200))
    }

    #[test]
    fn links_are_recognised() {
        let post = Some(Link::Post("Ab-1_".into()));
        for raw in ["https://www.instagram.com/p/Ab-1_/?igsh=x", "instagram.com/reel/Ab-1_", "http://m.instagram.com/some.user/reels/Ab-1_/"] {
            assert_eq!(parse(raw), post, "{raw}");
        }
        assert_eq!(parse("https://instagram.com/stories/a.b/123/"), Some(Link::Story("a.b".into(), Some("123".into()))));
        assert_eq!(parse("https://instagram.com/stories/a.b"), Some(Link::Story("a.b".into(), None)));
        assert_eq!(parse("https://instagram.com/stories/highlights/99/").unwrap().address(), "https://www.instagram.com/stories/highlights/99/");
        for bad in ["", "привет", "https://evil.example/p/x", "https://instagram.com.evil.example/p/x", "https://a:b@instagram.com/p/x", "https://instagram.com/p/", "https://instagram.com/stories/highlights/", "https://instagram.com/stories/highlights/x", "https://instagram.com/user", "javascript:alert(1)", "https://instagram.com/p/%D0%B0"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_direct_answer_gives_every_file() {
        let image = json!({"__typename": "XDTGraphImage", "display_url": format!("{CDN}a.jpg")});
        let video = json!({"__typename": "XDTGraphVideo", "is_video": true, "display_url": format!("{CDN}c.jpg"), "video_url": format!("{CDN}v.mp4")});
        assert_eq!(from_query(&image).unwrap()[0].url, format!("{CDN}a.jpg"));
        let both = from_query(&json!({"__typename": "XDTGraphSidecar", "edge_sidecar_to_children": {"edges": [{"node": image}, {"node": video}]}})).unwrap();
        assert_eq!((both.len(), both[1].video, both[1].url.as_str()), (2, true, "https://scontent.cdninstagram.com/v.mp4"));
        // One missing file makes the whole answer useless, and files elsewhere do not count.
        for bad in [json!({"__typename": "XDTGraphVideo", "display_url": format!("{CDN}c.jpg")}), json!({"__typename": "XDTGraphImage", "display_url": "https://evil.example/a.jpg"}),
            json!({"__typename": "XDTGraphSidecar"}), json!(null), json!([])] {
            assert_eq!(from_query(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_page_gives_only_what_was_asked_for() {
        let carousel = json!({"code": "AAA", "media_type": 8, "carousel_media_count": 2, "carousel_media": [photo("1"), photo("2")]});
        let mut partial = carousel.clone();
        partial["carousel_media_count"] = json!(3);
        let data = json!({"x": [{"code": "BBB", "media_type": 1}, partial, {"y": carousel}]});
        let post = Link::Post("AAA".into());
        let found = from_page(&page(&data), &post).unwrap();
        assert_eq!(found.iter().map(|m| m.url.as_str()).collect::<Vec<_>>(), ["https://scontent.cdninstagram.com/1.jpg", "https://scontent.cdninstagram.com/2.jpg"]);
        assert_eq!(from_page(&page(&data), &Link::Post("BBB".into())), None);
        let mut clip = photo("7");
        clip["media_type"] = json!(2);
        assert_eq!(from_page(&page(&json!({"code": "C", "media_type": 2, "image_versions2": clip["image_versions2"]})), &Link::Post("C".into())), None);
        clip["video_versions"] = json!([{"url": format!("{CDN}7.mp4"), "width": 1, "height": 1}]);
        let reel = json!({"reels": [{"id": "5", "reel_type": "user_reel", "user": {"username": "Me"}, "items": [clip, photo("8")]}, {"id": "highlight:99", "user": {"username": "me"}, "items": [photo("9"), photo("10")]}]});
        let story = |id: Option<&str>| from_page(&page(&reel), &Link::Story("me".into(), id.map(str::to_owned)));
        assert_eq!((story(Some("7")).unwrap()[0].url.ends_with("7.mp4"), story(Some("9")), story(None)), (true, None, None));
        assert_eq!(from_page(&page(&reel), &Link::Highlight("99".into())).unwrap().len(), 2);
        assert_eq!(from_page(&page(&reel), &Link::Highlight("9".into())), None);
        assert_eq!(from_page("<script", &post), None);
        assert!(!is_page("привет instagram"));
    }

    #[test]
    fn an_embedded_photo_is_found_but_no_video() {
        let page = format!("<div data-media-type=\"GraphImage\"><img class=\"EmbeddedMediaImage\" alt=\"x\" src=\"{CDN}s.jpg?a=1&amp;b=2\" srcset=\"{CDN}s.jpg?a=1&amp;b=2 640w,{CDN}l.jpg?a=1&amp;b=2 1080w\">");
        assert_eq!(from_embed(&page).unwrap()[0].url, format!("{CDN}l.jpg?a=1&b=2"));
        assert_eq!(from_embed(&page.replace("GraphImage", "GraphVideo")), None);
        assert_eq!(from_embed(&page.replace(CDN, "https://evil.example/")), None);
    }

    #[test]
    fn the_end_of_an_address_is_read() {
        assert_eq!(expires("https://x.fbcdn.net/a?oe=6B337500"), Some(0x6B33_7500));
        assert_eq!((expires("https://x.fbcdn.net/a?oe=zz"), expires("https://x.fbcdn.net/a"), expires("")), (None, None, None));
    }
}
