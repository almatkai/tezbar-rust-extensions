//! Console: a weekly newsletter about developer tools, its beta list, and its interviews.
use crate::{feed::{self, Entry}, markup, shared::{self, Board, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

struct Feed {
    url: &'static str,
    look: Board<'static>,
}

fn feed_of(command: &str) -> Option<Feed> {
    Some(match command {
        "tools_list" => Feed {
            url: "https://console.dev/tools/rss.xml",
            look: Board {
                title: "Developer Tools",
                placeholder: "Filter tools",
                icon: "🛠️",
                failed: "Could not load the tools",
                empty: ("No tools", "Console has no tools in its feed right now."),
            },
        },
        "betas_list" => Feed {
            url: "https://console.dev/betas/rss.xml",
            look: Board {
                title: "Beta Releases",
                placeholder: "Filter betas",
                icon: "🧪",
                failed: "Could not load the betas",
                empty: ("No betas", "Console has no beta releases in its feed right now."),
            },
        },
        "interviews_list" => Feed {
            url: "https://feeds.simplecast.com/T80CJwln",
            look: Board {
                title: "Interviews",
                placeholder: "Filter interviews",
                icon: "🎙️",
                failed: "Could not load the interviews",
                empty: ("No interviews", "The podcast feed has no episodes right now."),
            },
        },
        _ => return None,
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let feed = feed_of(command).ok_or("Unknown command")?;
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb != "refresh" => {
                return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            Some(_) => {}
            None => return Ok(draw(state, &feed.look)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = feed::load(feed.url, 8 * 1024 * 1024).await;
    shared::keep(state, loaded.map(|entries| entries.iter().map(item).collect()))?;
    Ok(draw(state, &feed.look))
}

fn item(entry: &Entry) -> Value {
    json!({
        "title": entry.title,
        "link": entry.link,
        "published": entry.published,
        "summary": shared::shorten(&markup::markdown(entry.html()), 12_000),
    })
}

fn draw(state: &mut Value, look: &Board) -> Value {
    let items = state["data"].take();
    let reply = shared::board(state, View::default(), look, None, &shared::list(&items).iter().collect::<Vec<_>>());
    state["data"] = items;
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_become_markdown() {
        let xml = "<rss><channel><item><title>Kit</title><link>https://console.dev/out/kit</link>\
            <pubDate>Thu, 17 Dec 2026 08:00:00 GMT</pubDate><description>&lt;p&gt;Fast.&lt;/p&gt;&lt;p&gt;\
            &lt;strong&gt;What we like:&lt;/strong&gt; Speed &amp;amp; size&lt;/p&gt;</description></item></channel></rss>";
        let tool = item(&feed::parse(xml.as_bytes()).unwrap()[0]);
        assert_eq!(tool["summary"], "Fast\\.\n\n**What we like:** Speed \\& size");
        assert_eq!(tool["published"], 1_797_494_400_000i64);
    }

    #[test]
    fn each_command_has_a_feed() {
        assert!(["tools_list", "betas_list", "interviews_list"].iter().all(|command| feed_of(command).is_some()));
        assert!(feed_of("other").is_none());
    }
}
