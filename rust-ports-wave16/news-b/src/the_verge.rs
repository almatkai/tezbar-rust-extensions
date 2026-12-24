//! The Verge, one public feed per section. The last section is remembered.
use crate::shared::{self, Board, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const SECTION: &str = "the-verge-section";
/// Value in the address of the feed, and name.
const SECTIONS: &[(&str, &str)] = &[
    ("", "Top"),
    ("tech", "Tech"),
    ("science", "Science"),
    ("health", "Health"),
    ("environment", "Environment"),
    ("creators", "Creators"),
    ("entertainment", "Entertainment"),
    ("culture", "Culture"),
    ("transportation", "Transportation"),
    ("reviews", "Reviews"),
    ("features", "Features"),
    ("exclusive", "Exclusive"),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"section": shared::recall(ctx, SECTION).await}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "section" => {
                let section = shared::chosen(payload);
                if address(&section).is_none() || section == ui::text(state, "section") {
                    return Ok(draw(state));
                }
                *state = json!({"section": section});
                shared::remember(ctx, SECTION, section).await;
            }
            Some((verb, data)) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let url = match address(ui::text(state, "section")) {
        Some(url) => url,
        None => {
            state["section"] = json!("");
            address("").ok_or("Unknown section")?
        }
    };
    shared::load_feed(state, &url).await?;
    Ok(draw(state))
}

fn address(section: &str) -> Option<String> {
    let (value, _) = SECTIONS.iter().find(|(value, _)| *value == section)?;
    let folder = if value.is_empty() { String::new() } else { format!("{value}/") };
    Some(format!("https://www.theverge.com/rss/{folder}index.xml"))
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let menu = view.dropdown("Section", ui::text(state, "section"), "section", SECTIONS.iter().copied());
    let look = Board {
        title: "The Verge",
        placeholder: "Filter articles",
        icon: "📰",
        failed: "Could not load The Verge",
        empty: ("No articles", "This section has no articles right now. Choose another one in the menu."),
        menu: Some(menu),
        ..Board::default()
    };
    shared::feed_board(state, view, look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("").unwrap(), "https://www.theverge.com/rss/index.xml");
        assert_eq!(address("tech").unwrap(), "https://www.theverge.com/rss/tech/index.xml");
        assert_eq!(address("../x"), None);
    }
}