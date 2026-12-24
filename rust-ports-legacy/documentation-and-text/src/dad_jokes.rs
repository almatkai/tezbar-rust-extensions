use crate::{ui, ACTION, REFRESH, RUN};
use reqwest::{header::ACCEPT, Client, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
struct JokeResponse {
    #[serde(default)]
    #[allow(dead_code)]
    id: String,
    joke: String,
    #[serde(default)]
    #[allow(dead_code)]
    status: u16,
}

fn endpoint_url() -> Result<Url, String> {
    if let Some(origin) = ui::fixture_origin("TEZBAR_DAD_JOKES_FIXTURE_ORIGIN")? {
        return Ok(origin);
    }
    Url::parse("https://icanhazdadjoke.com/").map_err(|_| "Invalid Dad Jokes endpoint URL".into())
}

pub fn format_joke_markdown(joke: &str) -> String {
    let normalized = joke.replace("\r\n", "\n");
    format!("# {}", normalized.replace('\n', "\n# "))
}

async fn fetch_random_joke(client: &Client, url: Url) -> Result<String, String> {
    let response = client
        .get(url)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| "Could not reach icanhazdadjoke.com".to_string())?;
    let bytes = ui::read_bounded(response, MAX_RESPONSE_BYTES, "Dad Jokes API").await?;
    let parsed: JokeResponse = serde_json::from_slice(&bytes)
        .map_err(|_| "Dad Jokes API returned invalid JSON".to_string())?;
    let joke = parsed.joke.trim().to_string();
    if joke.is_empty() {
        return Err("Dad Jokes API returned an empty joke".into());
    }
    Ok(joke)
}

fn render(state: &mut Value, effects: Vec<Value>) -> CoreResult {
    let joke = state["joke"].as_str().map(str::to_owned);
    let error = state["error"].as_str().map(str::to_owned);

    let mut view = ui::View::default();
    let new_id = view.action_full(
        "New Joke",
        "Action",
        Some("Actions"),
        None,
        Some((ui::shortcut_mods(), "r")),
        "new-joke",
        Value::Null,
    );
    let mut action_ids = vec![new_id];
    if let Some(joke_text) = &joke {
        action_ids.push(view.action_full(
            "Copy Joke",
            "Action",
            Some("Actions"),
            None,
            Some((ui::shortcut_mods(), "c")),
            "copy",
            json!(joke_text),
        ));
    }

    let markdown = match (&joke, &error) {
        (Some(j), _) => format_joke_markdown(j),
        (None, Some(err)) => format!("# Could not load dad joke\n\n{err}"),
        (None, None) => "# Loading...".to_string(),
    };

    Ok(view.finish_with_effects(
        state,
        "Random Dad Joke",
        "Detail",
        json!({
            "navigationTitle": "Random Dad Joke",
            "markdown": markdown,
            "actionIds": action_ids
        }),
        vec![],
        effects,
    ))
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "index" {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    let should_fetch = match operation {
        RUN | REFRESH => true,
        ACTION => match ui::text(route, "verb") {
            "new-joke" => true,
            "copy" => {
                let joke = route["value"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("No joke is available to copy")?;
                ui::copy_text(ctx, joke).await?;
                effects.push(ui::toast("success", "Copied Joke", Some(joke)));
                false
            }
            _ => return Err("Unknown action".into()),
        },
        _ => false,
    };

    if should_fetch {
        let url = endpoint_url()?;
        match fetch_random_joke(client, url).await {
            Ok(joke) => {
                state["joke"] = json!(joke);
                state["error"] = Value::Null;
            }
            Err(err) => {
                state["error"] = json!(err);
                effects.push(ui::toast(
                    "failure",
                    "Failed to fetch joke",
                    Some(state["error"].as_str().unwrap_or("Request failed")),
                ));
            }
        }
    }

    render(state, effects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_multiline_jokes_as_headings() {
        assert_eq!(
            format_joke_markdown("Line one\nLine two"),
            "# Line one\n# Line two"
        );
        assert_eq!(
            format_joke_markdown("Line one\r\nLine two"),
            "# Line one\n# Line two"
        );
    }
}
