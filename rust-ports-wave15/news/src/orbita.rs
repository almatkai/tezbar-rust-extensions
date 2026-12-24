//! Órbita, the Brazilian link and discussion community of Manual do Usuário.
use crate::{feed::{self, Entry}, markup, shared::{self, Board, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const FEED: &str = "https://orbita.social.br/feed?post_type=orbita_post";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb != "refresh" => {
                return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = feed::load(FEED, 4 * 1024 * 1024).await;
    shared::keep(state, loaded.map(|posts| posts.iter().map(post).collect()))?;
    Ok(draw(state))
}

fn post(entry: &Entry) -> Value {
    json!({
        "title": entry.title,
        "link": entry.link,
        "author": entry.author,
        "published": entry.published,
        "summary": shared::shorten(&markup::markdown(entry.html()), 4000),
    })
}

fn draw(state: &mut Value) -> Value {
    let look = Board {
        title: "Órbita",
        placeholder: "Filter posts by title or author",
        icon: "🪐",
        failed: "Could not load Órbita",
        empty: ("No posts", "Órbita has no posts in its feed right now."),
    };
    let posts = state["data"].take();
    let reply = shared::board(state, View::default(), &look, None, &shared::list(&posts).iter().collect::<Vec<_>>());
    state["data"] = posts;
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_keep_author_and_text() {
        let xml = "<rss><channel><item><title>Olá *mundo*</title><link>https://orbita.social.br/p/1</link>\
            <author>Zé</author><description><![CDATA[Um <b>texto</b> [x](y)]]></description></item></channel></rss>";
        let entries = feed::parse(xml.as_bytes()).unwrap();
        let post = post(&entries[0]);
        assert_eq!((&post["title"], &post["author"]), (&json!("Olá *mundo*"), &json!("Zé")));
        assert_eq!(post["summary"], "Um **texto** \\[x\\]\\(y\\)");
        assert_eq!(post["published"], 0);
    }
}