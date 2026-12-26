//! Cocktail recipes from TheCocktailDB, by name or by ingredient.
//!
//! The service takes the key only as a part of the address, so no message ever holds an address.
use crate::kit::{self, aside, cell, copy, key, markdown_picture, picture, read, refresh, set, show, tag, text, After, App, Fact, Fault, Page, Row, View};
use chrono::NaiveDateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://www.thecocktaildb.com";
const SERVICE: &str = "TheCocktailDB";
const STORE: &str = "view";

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message, Some(("Read About Keys", "https://www.thecocktaildb.com/api.php")))
}

/// Calls one page of the service and hands back its drinks.
async fn drinks(key: &str, page: &str, name: &str, value: &str) -> Result<Vec<Value>, Fault> {
    if key.is_empty() {
        return Err(setup(
            "Set Your API Key",
            "TheCocktailDB needs a key. Its API page names the test key 1 for trying things out and for learning; with it, searches by ingredient show very few drinks. A supporter key shows everything. Enter one of them in the settings of this extension.",
        ));
    }
    if !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(setup("Check Your API Key", "A key of TheCocktailDB has only letters and digits."));
    }
    let url = kit::address(&format!("{SITE}/api/json/v1/{key}/{page}"), &[(name, value)]);
    let reply = read(|| Request::get(&url)).await?;
    if reply.status == 404 || reply.status == 401 || reply.status == 403 {
        return Err(setup("Key Not Accepted", "TheCocktailDB does not know this API key. Check it in the settings of this extension."));
    }
    let answer = kit::judge(reply, SERVICE)?;
    match &answer["drinks"] {
        Value::Array(drinks) => Ok(drinks.iter().filter_map(trim).collect()),
        // What the service sends for a problem looks like a drink.
        Value::Object(problem) => {
            let said = problem.get("strDrink").map(show).unwrap_or_default();
            Err(setup("TheCocktailDB Refused the Search", &format!("{} Check your API key.", if said.is_empty() { "It gave no reason." } else { &said })))
        }
        _ => Ok(vec![]),
    }
}

/// The parts of a drink that are shown.
fn trim(drink: &Value) -> Option<Value> {
    let (id, name) = (kit::id(&drink["idDrink"]), show(&drink["strDrink"]));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let part = |name: &str| show(&drink[name]);
    let mix: Vec<[String; 2]> = (1..=15).map(|n| [part(&format!("strIngredient{n}")), part(&format!("strMeasure{n}"))]).filter(|[ingredient, _]| !ingredient.is_empty()).collect();
    let tags: Vec<String> = part("strTags").split(',').map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).take(30).collect();
    Some(json!({
        "id": id, "name": name, "other": part("strDrinkAlternate"), "tags": tags, "video": part("strVideo"),
        "category": part("strCategory"), "alcoholic": part("strAlcoholic"), "glass": part("strGlass"),
        "how": ui::bounded(text(drink, "strInstructions"), 8000), "picture": part("strDrinkThumb"), "mix": mix, "changed": day(text(drink, "dateModified")),
    }))
}

fn day(raw: &str) -> String {
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").map(|date| date.format("%b %-d, %Y").to_string()).unwrap_or_default()
}

fn tags(drink: &Value) -> Vec<String> {
    kit::array(&drink["tags"]).iter().map(show).collect()
}

fn recipe(drink: &Value) -> String {
    let mut out = format!("## Instructions\n\n{}\n", ui::escape_markdown(text(drink, "how")));
    let mix = kit::array(&drink["mix"]);
    if !mix.is_empty() {
        out.push_str("\n| Ingredient | Measure |\n| --- | --- |\n");
        for line in mix {
            let measure = cell(line[1].as_str().unwrap_or_default());
            out.push_str(&format!("| {} | {} |\n", cell(line[0].as_str().unwrap_or_default()), if measure.is_empty() { "\\-" } else { &measure }));
        }
    }
    out + "\n" + &markdown_picture(text(drink, "name"), text(drink, "picture"))
}

fn facts(drink: &Value) -> Vec<Fact> {
    let or_none = |value: String| if value.is_empty() { "N/A".to_owned() } else { value };
    let part = |name: &str| text(drink, name).to_owned();
    let video = part("video");
    let tags = tags(drink);
    let mut facts = vec![Fact::Label("ID", part("id")), Fact::Label("Name", part("name"))];
    facts.push(if video.is_empty() { Fact::Label("Video", or_none(video)) } else { Fact::Link("Video", video.clone(), video) });
    if !part("category").is_empty() {
        facts.push(Fact::Tags("Category", vec![(part("category"), "blue")]));
    }
    facts.push(Fact::Label("Glass", part("glass")));
    facts.push(if tags.is_empty() { Fact::Label("Tags", or_none(String::new())) } else { Fact::Tags("Tags", tags.into_iter().map(|tag| (tag, "secondarytext")).collect()) });
    facts
}

fn page_url(drink: &Value) -> String {
    let name = text(drink, "name").replace(' ', "-");
    format!("{SITE}/drink/{}-{}-Cocktail", text(drink, "id"), sdk::encode_component(&name))
}

/// Four tags at most, then how many are left out, so that the other notes stay visible.
fn notes(drink: &Value) -> Vec<Value> {
    let all = tags(drink);
    let mut notes: Vec<Value> = all.iter().take(4).map(|name| tag(name, "secondarytext")).collect();
    if all.len() > 4 {
        notes.push(tag(format!("+{}", all.len() - 4), "secondarytext"));
    }
    let kind = text(drink, "alcoholic");
    notes.push(tag(kind, if kind == "Alcoholic" { "red" } else { "green" }));
    notes.push(kit::note(text(drink, "changed")));
    notes
}

fn count(number: usize) -> String {
    format!("{number} drink{}", if number == 1 { "" } else { "s" })
}

fn website(drink: &Value, view: &mut View) -> Vec<String> {
    let url = page_url(drink);
    vec![view.action("View on TheCocktailDB", "open", url.clone()), copy(view, "Copy Link", &url, "Link Copied")]
}

struct Cocktails {
    by_name: bool,
    /// Stays out of the session state.
    key: String,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = text(&payload["preferences"], "api_key").trim().to_owned();
    kit::serve(&Cocktails { by_name: command == "search-cocktail-by-name", key }, ctx, op, payload, state).await
}

impl App for Cocktails {
    fn home(&self, payload: &Value) -> Value {
        let given = text(&payload["argumentValues"], if self.by_name { "name" } else { "ingredient" });
        json!({"server": true, "query": ui::clean_line(given, 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let key = self.key.as_str();
        let (query, id) = (text(screen, "query").to_owned(), text(screen, "id").to_owned());
        kit::settle(screen).await;
        let found = if !id.is_empty() {
            let found = drinks(key, "lookup.php", "i", &id).await?;
            if found.is_empty() {
                return Err(Fault::titled("Drink Not Found", "TheCocktailDB has no recipe for this drink any more."));
            }
            found
        } else if self.by_name {
            if !screen["details"].is_boolean() {
                let details = sdk::read_store(ctx, STORE).await?["details"] == true;
                set(screen, "details", details);
            }
            drinks(key, "search.php", "s", &query).await?
        } else if query.is_empty() && !key.is_empty() {
            vec![]
        } else {
            drinks(key, "filter.php", "i", &query).await?
        };
        set(screen, "drinks", found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let drinks = kit::array(&screen["drinks"]);
        if !text(screen, "id").is_empty() {
            let drink = drinks.first().unwrap_or(&Value::Null);
            let mut actions = website(drink, view);
            actions.push(refresh(view));
            return Page::new(text(drink, "name"), kit::detail(&recipe(drink), facts(drink), actions));
        }
        let title = if self.by_name { "Cocktails by Name" } else { "Cocktails by Ingredient" };
        let kind = if self.by_name { "List" } else { "Grid" };
        let placeholder = if self.by_name { "Search by name, e.g. Margarita" } else { "Search by ingredient, e.g. Gin" };
        let more = drinks.len() > kit::shown(screen);
        let mut props = kit::searched(screen, placeholder, more);
        let again = refresh(view);
        if drinks.is_empty() {
            let empty = ui::empty(&format!("{kind}.EmptyView"), "No Matching Drinks", "Try something else, such as Gin or Vodka.", std::slice::from_ref(&again));
            return Page::new(title, ui::node(kind, props, vec![empty]));
        }
        let details = screen["details"] == true;
        let mut rows = vec![];
        for drink in drinks.iter().take(kit::shown(screen)) {
            let (id, name) = (text(drink, "id"), text(drink, "name"));
            // The service keeps a small picture next to each large one.
            let small = format!("{}/preview", text(drink, "picture"));
            let mut actions = if self.by_name {
                let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", !details);
                key(view, "d");
                vec![toggle]
            } else {
                vec![view.action("View Drink", "push", json!({"id": id, "query": name}))]
            };
            actions.extend(website(drink, view));
            actions.push(again.clone());
            if self.by_name {
                let accessories = if details { vec![] } else { notes(drink) };
                let mut row = Row { id, title: name, subtitle: text(drink, "other"), icon: picture(&small, "●"), accessories, actions, ..Row::default() }.build();
                if details {
                    aside(&mut row, &recipe(drink), facts(drink));
                }
                rows.push(row);
            } else {
                let content = picture(&small, "●");
                rows.push(ui::node("Grid.Item", json!({"id": id, "title": name, "content": content, "actionIds": actions}), vec![]));
            }
        }
        set(&mut props, "isShowingDetail", details && self.by_name);
        let section = ui::node(&format!("{kind}.Section"), json!({"title": count(drinks.len())}), rows);
        Page::new(title, ui::node(kind, props, vec![section]))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "details" {
            let details = data == true;
            set(screen, "details", details);
            kit::change(ctx, STORE, move |store| {
                set(store, "details", details);
                Ok(())
            })
            .await?;
        }
        Ok(After::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drink_is_read_with_care() {
        let drink = trim(&json!({
            "idDrink": "7", "strDrink": "Test | Fizz", "strTags": "A, B,,C,D,E,F", "strAlcoholic": "Non alcoholic",
            "strIngredient1": "Wa|ter", "strMeasure1": null, "strIngredient2": "", "strIngredient3": "Лёд", "strMeasure3": "2 ",
            "dateModified": "2016-10-04 13:06:30", "strInstructions": "Mix *it*.\u{7}",
        }))
        .unwrap();
        assert_eq!(drink["mix"], json!([["Wa|ter", ""], ["Лёд", "2"]]));
        let text = recipe(&drink);
        assert!(text.contains("| Wa\\|ter | \\- |\n| Лёд | 2 |") && text.contains("Mix \\*it\\*\\.") && !text.contains('\u{7}') && !text.contains("!["), "{text}");
        let notes: Vec<String> = notes(&drink).iter().map(|note| note["text"].as_str().or(note["tag"]["value"].as_str()).unwrap().to_owned()).collect();
        assert_eq!(notes, ["A", "B", "C", "D", "+2", "Non alcoholic", "Oct 4, 2016"]);
        assert_eq!(page_url(&drink), "https://www.thecocktaildb.com/drink/7-Test-%7C-Fizz-Cocktail");
        assert_eq!([trim(&json!({"idDrink": "../a", "strDrink": "x"})), trim(&json!(5)), trim(&json!({"idDrink": 1}))], [None, None, None]);
        assert_eq!([day(""), day("0000-00-00 00:00:00"), count(1), count(0)], ["", "", "1 drink", "0 drinks"]);
    }
}
