//! Oblique Strategies. The texts of the cards belong to their authors, so this package holds none of
//! them: they are read from the file of the original extension and kept on this computer.
use crate::kit::{self, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const CARDS: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/oblique-strategies/src/oblique-strategies.json";
const STORE: &str = "cards";
const EDITIONS: [(&str, &str); 5] = [("all", "All Editions"), ("1", "Edition 1"), ("2", "Edition 2"), ("3", "Edition 3"), ("4", "Edition 4")];
/// Ideas that a new one should not repeat.
const MEMORY: usize = 30;

/// The cards that hold a text: `{strategy, edition}`.
fn cards(answer: &Value) -> Vec<Value> {
    let card = |card: &Value| {
        let strategy = kit::plain(text(card, "strategy"), 2000).trim().to_owned();
        (!strategy.is_empty()).then(|| json!({"strategy": strategy, "edition": card["edition"].as_u64()}))
    };
    kit::array(answer).iter().take(2000).filter_map(card).collect()
}

async fn all(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    // A damaged file is simply loaded again.
    let kept = cards(&sdk::read_store(ctx, STORE).await.unwrap_or_default()["cards"]);
    if !kept.is_empty() {
        return Ok(kept);
    }
    let service = Service { name: "GitHub", reason: |_| None, secret: String::new() };
    let found = cards(&service.read(|| Request::get(CARDS).limit(512 * 1024)).await?);
    if found.is_empty() {
        return Err(Fault::titled("Unexpected Answer", "The file with the cards could not be read."));
    }
    let keep = json!(found);
    let edit = move |store: &mut Value| {
        *store = json!({"cards": keep});
        Ok(())
    };
    // Without a kept copy the cards are loaded again next time.
    let _ = sdk::update_store(ctx, STORE, edit).await;
    Ok(found)
}

/// Any card but the one on show.
fn random(cards: &[Value], shown: &str) -> Option<Value> {
    let others: Vec<&Value> = cards.iter().filter(|card| text(card, "strategy") != shown).collect();
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    let place = u64::from_le_bytes(bytes).checked_rem(others.len() as u64).and_then(|n| usize::try_from(n).ok());
    place.and_then(|place| others.get(place).copied()).or(cards.first()).cloned()
}

/// The card in the way the settings ask for.
fn markdown(strategy: &str, mode: &str, italics: bool) -> String {
    let lines: Vec<String> = strategy.lines().map(|line| tezbar_port_kit::ui::escape_markdown(line.trim())).collect();
    let many = lines.len() > 1;
    if mode == "code" {
        return format!("```\n{}\n```", strategy.replace("```", "'''"));
    }
    let body = if italics && !many && !strategy.is_empty() { format!("*{}*", lines.concat()) } else { lines.join("  \n") };
    match mode {
        "box" if many => {
            let (first, rest) = lines.split_first().map(|(first, rest)| (first.as_str(), rest)).unwrap_or_default();
            let rest: Vec<String> = rest.iter().map(|line| format!("| {line} |")).collect();
            format!("| **{first}** |\n| - |\n{}", rest.join("\n"))
        }
        "box" => format!("| {body} |\n| - |"),
        "h1" | "h2" | "h3" => format!("{} {}", "#".repeat(if mode == "h1" { 1 } else if mode == "h2" { 2 } else { 3 }), if many { lines.join(" ") } else { body }),
        _ => body,
    }
}

fn prompt(previous: &[Value]) -> String {
    let mut prompt = String::from(
        "Write one new card in the spirit of the Oblique Strategies by Brian Eno and Peter Schmidt. \
         Answer with the short suggestion only: no quotation marks and no explanation. Do not begin with the word \"Embrace\".",
    );
    let known: Vec<&str> = previous.iter().filter_map(Value::as_str).collect();
    if !known.is_empty() {
        prompt.push_str(&format!(" Stay away from these and from anything close to them: {}", known.join("; ")));
    }
    prompt
}

struct Oblique;

impl App for Oblique {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "search-oblique-strategies" => json!({"kind": "search", "local": true}),
            "generate-new-oblique-strategy" => json!({"kind": "new", "previous": []}),
            _ => json!({"kind": "card"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["mode"] = json!(kit::pref(payload, "displayMode"));
        screen["italics"] = json!(payload["preferences"]["italicise"] == true);
        match text(screen, "kind") {
            "search" => {
                if screen["edition"].is_null() {
                    screen["edition"] = json!(kit::remembered(ctx, "edition").await.unwrap_or_else(|| "all".into()));
                }
                let mut cards = all(ctx).await?;
                cards.sort_by_key(|card| text(card, "strategy").to_lowercase());
                screen["rows"] = json!(cards);
            }
            "new" => {
                let ask = json!({"prompt": prompt(kit::array(&screen["previous"])), "options": {"stream": false}});
                let reply = ctx.host("host.ai.ask", ask).await.unwrap_or_default();
                let answer = kit::plain(reply.as_str().unwrap_or_default(), 2000).trim().trim_matches('"').to_owned();
                if answer.is_empty() {
                    return Err(Fault::titled("Tezbar AI Did Not Answer", "Check in the AI settings of Tezbar that a provider is set up, then try again."));
                }
                screen["strategy"] = json!(answer);
            }
            _ if screen["strategy"].is_string() => {}
            _ => screen["strategy"] = random(&all(ctx).await?, "").ok_or("No card could be drawn")?["strategy"].clone(),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] != "search" {
            let strategy = text(screen, "strategy");
            let mut actions = vec![view.action("New Strategy", "new", Value::Null)];
            actions.extend(handing(view, strategy));
            return Page::new("Oblique Strategies", kit::detail(&markdown(strategy, text(screen, "mode"), screen["italics"] == true), &[], actions));
        }
        let query = text(screen, "query").trim().to_lowercase();
        let edition = text(screen, "edition").parse::<u64>().ok();
        let fits = |card: &Value| text(card, "strategy").to_lowercase().contains(&query) && (edition.is_none() || card["edition"].as_u64() == edition);
        let (cards, more) = kit::chosen(screen, fits);
        let rows = cards.into_iter().enumerate().map(|(place, card)| {
            let strategy = text(card, "strategy");
            let mut lines = strategy.lines().map(str::trim);
            let title = lines.next().unwrap_or_default();
            let rest = lines.collect::<Vec<_>>().join(" ");
            let mut actions = vec![view.action("View Strategy", "push", json!({"kind": "card", "strategy": strategy}))];
            actions.extend(handing(view, strategy));
            actions.push(view.action("Random Strategy", "push", json!({"kind": "card"})));
            let accessories = vec![card["edition"].as_u64().map_or(Value::Null, |edition| kit::tag(format!("Edition {edition}"), "raycast-secondary-text"))];
            Row { id: &format!("card-{place}"), title, subtitle: &rest, accessories, actions, ..Row::default() }.build()
        });
        let rows = kit::rows_or(rows.collect(), "No Strategy Found", "Try another word or another edition.", &[]);
        Page::new("Oblique Strategies", kit::list(rows, kit::searched("Search strategies", screen, more)))
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        (screen["kind"] == "search").then(|| {
            Choice { tooltip: "Select Edition", key: "edition", selected: text(screen, "edition"), reload: false, keep: Some("edition") }.build(view, &kit::options(&EDITIONS))
        })
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "new" {
            return Err(Fault::unknown());
        }
        if screen["kind"] == "new" {
            let mut previous = kit::array(&screen["previous"]).to_vec();
            previous.push(screen["strategy"].clone());
            let start = previous.len().saturating_sub(MEMORY);
            screen["previous"] = json!(previous.split_off(start));
            return Ok(After::Reload);
        }
        screen["strategy"] = random(&all(ctx).await?, text(screen, "strategy")).ok_or("No card could be drawn")?["strategy"].clone();
        Ok(After::Redraw)
    }
}

fn handing(view: &mut View, strategy: &str) -> [String; 2] {
    let copy = kit::copy(view, "Copy to Clipboard", strategy, "Copied");
    kit::key(view, "c");
    let paste = view.action("Paste", "paste", strategy);
    kit::key(view, "v");
    [copy, paste]
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Oblique, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_to_show_a_card() {
        assert_eq!(markdown("Try a|b", "box", false), "| Try a\\|b |\n| - |");
        assert_eq!(markdown("One\ntwo\nthree", "box", true), "| **One** |\n| - |\n| two |\n| three |");
        assert_eq!(markdown("One", "basic", true), "*One*");
        assert_eq!(markdown("One\ntwo", "basic", true), "One  \ntwo");
        assert_eq!(markdown("One * two", "code", true), "```\nOne * two\n```");
        assert_eq!([markdown("One", "h1", false), markdown("One", "h3", true)], ["# One", "### *One*"]);
        assert_eq!(markdown("", "box", true), "|  |\n| - |");
    }

    #[test]
    fn a_new_card_differs_from_the_last() {
        let two = cards(&json!([{"strategy": "A", "edition": 1}, {"strategy": "B\u{1b}", "edition": "x"}, {"strategy": " "}, 5]));
        assert_eq!(two.len(), 2);
        for _ in 0..20 {
            assert_eq!(random(&two, "A").unwrap()["strategy"], "B");
        }
        assert_eq!(random(&two[..1], "A").unwrap()["strategy"], "A");
        assert_eq!(random(&[], ""), None);
    }

    #[test]
    fn known_ideas_are_named_in_the_question() {
        assert!(!prompt(&[]).contains("Stay away"));
        assert!(prompt(&[json!("Paint it"), json!("Wait")]).ends_with("Paint it; Wait"));
    }
}
