//! Truth or Dare: party questions from truthordarebot.xyz.
use crate::{random, shared};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.truthordarebot.xyz/v1";
const TITLE: &str = "Truth or Dare";

const GAMES: [(&str, &str); 6] = [
    ("TOD", "Truth or Dare"),
    ("WYR", "Would You Rather"),
    ("NHIE", "Never Have I Ever"),
    ("PARANOIA", "Most Likely To"),
    ("TRUTH", "Truth"),
    ("DARE", "Dare"),
];
const RATINGS: [(&str, &str); 3] = [("rating_pg", "PG"), ("rating_pg13", "PG13"), ("rating_r", "R")];

fn game(id: &str) -> (&'static str, &'static str) {
    GAMES.iter().find(|(key, _)| *key == id).copied().unwrap_or(GAMES[0])
}

/// The ratings the user allows. The service sends every rating when none is named, adult
/// questions included, so an empty choice must not be sent.
fn ratings(preferences: &Value) -> Vec<&'static str> {
    RATINGS.iter().filter(|(name, _)| preferences[*name] == true).map(|(_, rating)| *rating).collect()
}

async fn fetch(kind: &str, allowed: &[&str]) -> Result<String, String> {
    let query: Vec<(&str, &str)> = allowed.iter().map(|rating| ("rating", *rating)).collect();
    let request = web::Request::get(shared::address(&format!("{API}/{kind}"), &query)).limit(256 * 1024);
    let reply = request.send().await?;
    if reply.status == 429 {
        return Err("Slow down! Too many questions at once. Wait a few seconds.".into());
    }
    let answer = reply.success()?.json()?;
    // The filter is the user's choice, so it is checked here as well.
    if answer["rating"].as_str().is_some_and(|rating| !allowed.contains(&rating)) {
        return Err("The service sent a question with another rating. Try again.".into());
    }
    let question = shared::show(&answer["question"]);
    if question.is_empty() { Err("The service did not send a question. Try again.".into()) } else { Ok(question) }
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.submit("Get Question", "ask", Value::Null)];
    let question = ui::text(state, "question").to_owned();
    if !question.is_empty() {
        actions.push(view.submit("Copy Question", "copy", Value::Null));
    }
    actions.push(view.action("Choose Ratings in Settings", "settings", Value::Null));
    let options = GAMES
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    let (heading, text) = match question.as_str() {
        "" => ("", "Choose a game and press Get Question."),
        question => (game(ui::text(state, "kind")).1, question),
    };
    let fields = vec![
        ui::node("Form.Dropdown", json!({"id": "game", "title": "Type of Game", "value": game(ui::text(state, "game")).0}), options),
        ui::node("Form.Description", json!({"title": heading, "text": text}), vec![]),
    ];
    let root = ui::node("Form", json!({"actionIds": actions}), fields);
    view.finish(state, TITLE, root)
}

async fn ask(payload: &Value, state: &mut Value) -> CoreResult {
    let (chosen, _) = game(ui::text(&payload["formValues"], "game"));
    let allowed = ratings(&payload["preferences"]);
    if allowed.is_empty() {
        return Err("Every rating is off. Turn on at least one in the extension settings.".into());
    }
    let kind = match chosen {
        "TOD" => ["TRUTH", "DARE"][random::below(2)?],
        other => other,
    };
    let question = fetch(kind, &allowed).await?;
    state["game"] = json!(chosen);
    state["kind"] = json!(kind);
    state["question"] = json!(question);
    Ok(draw(state))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({});
            Ok(draw(state))
        }
        "extension:invoke-action" => match ui::route(state, payload).map(|(verb, _)| verb).as_deref() {
            Some("ask") => ask(payload, state).await,
            Some("copy") => ui::copy_text(ctx, ui::text(state, "question"), "Copied the question").await,
            Some("settings") => shared::open_settings(ctx).await,
            _ => Ok(draw(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chosen_ratings_are_asked_for() {
        assert_eq!(ratings(&json!({"rating_pg": true, "rating_pg13": true, "rating_r": false})), ["PG", "PG13"]);
        assert_eq!(ratings(&json!({"rating_r": true, "rating_pg": "true"})), ["R"]);
        assert!(ratings(&Value::Null).is_empty());
    }

    #[test]
    fn an_unknown_game_is_the_first_one() {
        assert_eq!((game("PARANOIA").1, game("../x").0, game("").0), ("Most Likely To", "TOD", "TOD"));
    }
}
