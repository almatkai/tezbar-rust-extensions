//! AntiSocials: opens the copied X or Instagram link in a frontend without tracking.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const XCANCEL: &str = "xcancel.com";
const IMGINN: &str = "imginn.com";
/// Parameters that only say who shared a post and where.
const TRACKING: [&str; 5] = ["s", "t", "ref_src", "ref_url", "cxt"];

/// The frontend and the address there, for a link this extension knows.
fn convert(link: &Url) -> Option<(&'static str, String)> {
    let host = link.host_str()?;
    match host.strip_prefix("www.").unwrap_or(host) {
        "x.com" | "twitter.com" | "mobile.twitter.com" => {
            let mut target = Url::parse("https://xcancel.com/").ok()?;
            target.set_path(link.path());
            let kept: Vec<_> = link
                .query_pairs()
                .filter(|(name, _)| !TRACKING.contains(&name.as_ref()) && !name.starts_with("utm_"))
                .collect();
            if !kept.is_empty() {
                target.query_pairs_mut().extend_pairs(kept);
            }
            target.set_fragment(link.fragment());
            Some((XCANCEL, target.into()))
        }
        "instagram.com" => {
            // Either /p/<id> or /<name>/p/<id>.
            let parts: Vec<_> = link.path_segments()?.collect();
            let post = parts.windows(2).take(2).find(|pair| matches!(pair[0], "p" | "reel"))?;
            let end = post[1].find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_')).unwrap_or(post[1].len());
            let id = &post[1][..end];
            (!id.is_empty()).then(|| (IMGINN, format!("https://imginn.com/p/{id}/")))
        }
        _ => None,
    }
}

/// xcancel.com answers every address with "451 Unavailable For Legal Reasons" while it is
/// suspended. Only its start page is asked, so the post is not part of the question.
async fn suspended() -> bool {
    let reply = web::Request::get("https://xcancel.com/").timeout(6).send().await;
    reply.is_ok_and(|reply| matches!(reply.status, 410 | 451))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let copied = kit::read_text(ctx, false).await?;
    if copied.trim().is_empty() {
        return Err("The clipboard has no text. Copy a link to X or Instagram first.".into());
    }
    let link = kit::web_url(&copied).and_then(|link| Url::parse(&link).ok());
    let (frontend, target) = link
        .and_then(|link| convert(&link))
        .ok_or("The clipboard has no link to X or to an Instagram post. Copy one first.")?;
    if frontend == XCANCEL && suspended().await {
        return Err("xcancel.com is suspended at the moment, so X links cannot be opened there. Nothing was opened.".into());
    }
    ui::open_url(ctx, &target).await?;
    Ok(sdk::no_view(&format!("Opened in {frontend}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(raw: &str) -> Option<String> {
        convert(&Url::parse(raw).unwrap()).map(|(_, target)| target)
    }

    #[test]
    fn x_links_keep_their_place_and_lose_the_tracking() {
        for (link, expected) in [
            ("https://x.com/name/status/12?s=20&t=abc", "https://xcancel.com/name/status/12"),
            ("http://www.twitter.com/name", "https://xcancel.com/name"),
            ("https://mobile.twitter.com/a/status/1#m", "https://xcancel.com/a/status/1#m"),
            ("https://X.com/search?q=%D0%BC%D0%B8%D1%80&f=live&utm_source=x", "https://xcancel.com/search?q=%D0%BC%D0%B8%D1%80&f=live"),
        ] {
            assert_eq!(target(link).as_deref(), Some(expected), "{link}");
        }
    }

    #[test]
    fn instagram_posts_and_reels_open_by_id() {
        for (link, expected) in [
            ("https://www.instagram.com/p/AbC-1_x/?igsh=zzz", Some("https://imginn.com/p/AbC-1_x/")),
            ("https://instagram.com/reel/XYZ", Some("https://imginn.com/p/XYZ/")),
            ("https://www.instagram.com/some.name/p/XYZ/", Some("https://imginn.com/p/XYZ/")),
            ("https://www.instagram.com/some.name/", None),
            ("https://www.instagram.com/p/", None),
            ("https://www.instagram.com/p/%F0%9F%99%82", None),
            ("https://notx.com/a/status/1", None),
            ("https://x.com.evil.example/a", None),
        ] {
            assert_eq!(target(link).as_deref(), expected, "{link}");
        }
    }
}
