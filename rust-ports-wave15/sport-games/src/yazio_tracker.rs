//! Yazio: goals and meals of a day, and new entries for the food diary.
use crate::shared::{self, age, count, first, id, list, show, Step};
use chrono::{Days, NaiveDate};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://yzapi.yazio.com/v15";
/// How apps introduce themselves to Yazio. The npm package `yazio` publishes these values, and
/// the Raycast extension uses that package. They belong to no user.
const CLIENT_ID: &str = "1_4hiybetvfksgw40o0sog4s884kwc840wwso8go4k8c04goo4c";
const CLIENT_SECRET: &str = "6rok2m65xuskgkgogw40wkkk8sw0osg84s8cggsc4woos4s8o";
const BAD_LOGIN: &str = "Yazio did not accept the user name and password";
const LOGIN_HELP: &str =
    "Enter the email address and password of your Yazio account in the extension settings. Accounts that sign in with Apple, Google or Facebook need a password set in Yazio first.";
const DAY: Duration = Duration::from_secs(24 * 3600);
const AT_ONCE: usize = 4;
const MEALS: [(&str, &str); 4] = [("breakfast", "Breakfast"), ("lunch", "Lunch"), ("dinner", "Dinner"), ("snack", "Snacks")];
const ENERGY: &str = "energy.energy";
/// Name, key at Yazio and kilocalories per gram.
const MACROS: [(&str, &str, f64); 3] =
    [("Protein", "nutrient.protein", 4.1), ("Carbs", "nutrient.carb", 4.1), ("Fat", "nutrient.fat", 9.3)];

// ---- Account ----

#[derive(Clone)]
struct Login {
    name: String,
    password: String,
}

struct Token {
    account: u64,
    text: String,
    until: Instant,
}

/// Held only in memory and gone with the process.
static TOKEN: Mutex<Option<Token>> = Mutex::const_new(None);

impl Login {
    fn from(preferences: &Value) -> Option<Self> {
        let (name, password) = (ui::text(preferences, "username").trim(), ui::text(preferences, "password"));
        (!name.is_empty() && !password.is_empty()).then(|| Self { name: name.into(), password: password.into() })
    }

    /// Tells accounts apart without holding the password.
    fn account(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.name, &self.password).hash(&mut hasher);
        hasher.finish()
    }

    /// The token of this account. `refused` is one that Yazio no longer takes.
    async fn token(&self, refused: Option<&str>) -> Result<String, String> {
        let mut kept = TOKEN.lock().await;
        let account = self.account();
        let usable = |token: &&Token| token.account == account && token.until > Instant::now() && Some(token.text.as_str()) != refused;
        if let Some(token) = kept.as_ref().filter(usable) {
            return Ok(token.text.clone());
        }
        let body = json!({
            "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET, "username": self.name, "password": self.password, "grant_type": "password",
        });
        let reply = web::Request::post(format!("{API}/oauth/token"), body).send().await?;
        if matches!(reply.status, 400 | 401 | 403) {
            return Err(BAD_LOGIN.into());
        }
        let data = reply.success()?.json()?;
        let text = ui::text(&data, "access_token");
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Yazio sent an answer without an access token".into());
        }
        let seconds = shared::int(&data["expires_in"]).unwrap_or(0).clamp(120, 7 * 24 * 3600) as u64;
        *kept = Some(Token { account, text: text.into(), until: Instant::now() + Duration::from_secs(seconds - 60) });
        Ok(text.into())
    }

    async fn send(&self, path: &str, body: Option<&Value>) -> Result<web::Reply, String> {
        let url = format!("{API}{path}");
        let request = |token: &str| match body {
            Some(body) => web::Request::post(&url, body.clone()).bearer(token).send(),
            None => web::Request::get(&url).bearer(token).send(),
        };
        let token = self.token(None).await?;
        let reply = request(&token).await?;
        if reply.status != 401 {
            return reply.success();
        }
        // Refused before anything was stored, so the same request may go out again.
        let token = self.token(Some(&token)).await?;
        let reply = request(&token).await?;
        if reply.status == 401 { Err(BAD_LOGIN.into()) } else { reply.success() }
    }

    async fn get(&self, path: &str, max_age: Duration) -> Result<Arc<Value>, String> {
        let key = format!("yazio:{:x}:{path}", self.account());
        shared::cached(&key, max_age, async { self.send(path, None).await?.json() }).await
    }
}

// ---- Numbers ----

fn number(value: &Value) -> f64 {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite()).unwrap_or(0.0)
}

fn whole(number: f64, unit: &str) -> String {
    format!("{} {unit}", number.round() as i64)
}

#[derive(Debug, PartialEq)]
struct Totals {
    goal: f64,
    eaten: f64,
    burned: f64,
    /// Eaten and goal in grams, in the order of `MACROS`.
    macros: [(f64, f64); 3],
}

/// The goals in grams belong to the planned calories. When Yazio moves the calories of a day,
/// the grams follow with the same shares.
fn calculate(summary: &Value, goals: &Value) -> Totals {
    let eaten = |key: &str| MEALS.iter().map(|(meal, _)| number(&summary["meals"][meal]["nutrients"][key])).sum::<f64>();
    let goal = number(&summary["goals"][ENERGY]).round();
    let planned: f64 = MACROS.iter().map(|(_, key, energy)| number(&goals[key]) * energy).sum();
    let factor = if planned > 0.0 { goal / planned } else { 0.0 };
    Totals {
        goal,
        eaten: eaten(ENERGY),
        burned: number(&summary["activity_energy"]),
        macros: MACROS.map(|(_, key, _)| (eaten(key), (number(&goals[key]) * factor).round())),
    }
}

fn bar(part: f64, all: f64) -> String {
    let filled = if all > 0.0 { (part / all * 10.0).clamp(0.0, 10.0).round() as usize } else { 0 };
    format!("{}{}", "●".repeat(filled), "○".repeat(10 - filled))
}

/// "150" or "82,5" grams.
fn grams(text: &str) -> Result<f64, &'static str> {
    let amount: f64 = text.trim().trim_end_matches(['g', ' ']).replace(',', ".").parse().map_err(|_| "Enter a number of grams")?;
    if amount.is_finite() && amount > 0.0 && amount <= 10_000.0 { Ok(amount) } else { Err("Enter more than 0 and at most 10000 grams") }
}

/// A random id of the usual form. The app chooses the id of an entry, not Yazio.
fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "No random numbers are available")?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok([&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-"))
}

// ---- Screens ----

fn chosen_day(screen: &Value, today: NaiveDate) -> NaiveDate {
    let day = ui::text(screen, "date").parse().unwrap_or(today);
    if day <= today { day } else { today }
}

fn day_choice(view: &mut ui::View, chosen: NaiveDate, today: NaiveDate) -> Value {
    let options: Vec<(String, String)> = (0..7)
        .filter_map(|back| today.checked_sub_days(Days::new(back)))
        .map(|day| (day.to_string(), shared::day(day, today)))
        .collect();
    shared::choice(view, "Day", &chosen.to_string(), "date", None, &options)
}

async fn goals(state: &mut Value, screen: &Value, login: &Login, fresh: bool) -> Result<Value, String> {
    let today = shared::today();
    let day = chosen_day(screen, today);
    let (summary, plan) = (format!("/user/widgets/daily-summary?date={day}"), format!("/user/goals/unmodified?date={day}"));
    let summary = login.get(&summary, age(fresh)).await?;
    let plan = login.get(&plan, age(fresh)).await?;
    if !summary["meals"].is_object() {
        return Err("Yazio sent an answer without meals".into());
    }
    let sum = calculate(&summary, &plan);
    let mut view = ui::View::default();
    let dropdown = day_choice(&mut view, day, today);
    let actions = [view.action("Refresh", "refresh", Value::Null)];
    let row = |key: &str, title: &str, texts: &[String]| shared::row(key, title, "", "", texts, &actions);
    let left = sum.goal - sum.eaten;
    let title = if left >= 0.0 { format!("{} left", whole(left, "kcal")) } else { format!("{} over the goal", whole(-left, "kcal")) };
    let energy = vec![
        row("left", &title, &[bar(sum.eaten, sum.goal)]),
        row("eaten", "Eaten", &[whole(sum.eaten, "kcal")]),
        row("goal", "Goal", &[whole(sum.goal, "kcal")]),
        row("burned", "Burned by activity", &[whole(sum.burned, "kcal")]),
    ];
    let macros = MACROS
        .iter()
        .zip(sum.macros)
        .map(|((name, key, _), (eaten, goal))| row(key, name, &[bar(eaten, goal), format!("{} of {}", whole(eaten, "g"), whole(goal, "g"))]))
        .collect();
    let meals = MEALS
        .iter()
        .map(|(meal, name)| row(meal, name, &[whole(number(&summary["meals"][meal]["nutrients"][ENERGY]), "kcal")]))
        .collect();
    let mut sections = vec![ui::section("Calories", energy), ui::section("Nutrients", macros), ui::section("Meals", meals)];
    let steps = number(&summary["steps"]);
    if steps > 0.0 {
        sections.push(ui::section("Activity", vec![row("steps", "Steps", &[(steps.round() as i64).to_string()])]));
    }
    Ok(shared::finish(state, view, "Daily Goals", ui::node("List", json!({"searchBarAccessory": dropdown}), sections)))
}

/// One entry of the diary, ready for display.
struct Entry {
    key: String,
    name: String,
    producer: String,
    amount: String,
    energy: Option<f64>,
}

async fn product(login: Login, key: String) -> Result<Arc<Value>, String> {
    login.get(&format!("/products/{key}"), DAY).await
}

async fn entries(login: &Login, day: NaiveDate, fresh: bool) -> Result<BTreeMap<String, Vec<Entry>>, String> {
    let diary = login.get(&format!("/user/consumed-items?date={day}"), age(fresh)).await?;
    if !diary["products"].is_array() {
        return Err("Yazio sent an answer without a food diary".into());
    }
    let mut wanted: Vec<String> = list(&diary["products"]).iter().map(|item| id(&item["product_id"])).filter(|key| !key.is_empty()).collect();
    wanted.sort();
    wanted.dedup();
    let mut products = BTreeMap::new();
    for some in wanted.chunks(AT_ONCE) {
        let running: Vec<_> = some.iter().map(|key| tokio::spawn(product(login.clone(), key.clone()))).collect();
        for (key, task) in some.iter().zip(running) {
            // An entry whose food cannot be read is still shown, without its name.
            if let Ok(Ok(found)) = task.await {
                products.insert(key.clone(), found);
            }
        }
    }
    let mut meals: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    let mut add = |item: &Value, entry: Entry| meals.entry(show(&item["daytime"])).or_default().push(entry);
    for item in list(&diary["products"]) {
        let (about, amount) = (products.get(&id(&item["product_id"])), number(&item["amount"]));
        let text = |key: &str| about.map(|about| show(&about[key])).unwrap_or_default();
        add(item, Entry {
            key: show(&item["id"]),
            name: first(&[text("name"), "Unknown food".into()]),
            producer: text("producer"),
            amount: whole(amount, &first(&[text("base_unit"), "g".into()])),
            energy: about.map(|about| number(&about["nutrients"][ENERGY]) * amount),
        });
    }
    for item in list(&diary["simple_products"]) {
        add(item, Entry {
            key: show(&item["id"]),
            name: first(&[show(&item["name"]), "Quick entry".into()]),
            producer: String::new(),
            amount: String::new(),
            energy: item["nutrients"][ENERGY].as_f64(),
        });
    }
    for item in list(&diary["recipe_portions"]) {
        let portions = number(&item["portion_count"]);
        add(item, Entry {
            key: show(&item["id"]),
            name: first(&[show(&item["name"]), "Recipe".into()]),
            producer: "From a recipe".into(),
            amount: format!("{portions} {}", if portions == 1.0 { "portion" } else { "portions" }),
            energy: item["calories"].as_f64(),
        });
    }
    Ok(meals)
}

fn total(entries: &[Entry]) -> f64 {
    entries.iter().filter_map(|entry| entry.energy).sum()
}

async fn foods(state: &mut Value, screen: &Value, login: &Login, fresh: bool) -> Result<Value, String> {
    let today = shared::today();
    let day = chosen_day(screen, today);
    let meals = entries(login, day, fresh).await?;
    let mut view = ui::View::default();
    let dropdown = day_choice(&mut view, day, today);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows = MEALS
        .iter()
        .map(|(meal, name)| {
            let entries = meals.get(*meal).map(Vec::as_slice).unwrap_or_default();
            let names: Vec<String> = entries.iter().take(20).map(|entry| entry.name.clone()).collect();
            let open = view.action("Show Meal", "push", json!({"v": "meal", "meal": meal, "date": day.to_string()}));
            let number = if entries.len() == 1 { "1 entry".to_owned() } else { format!("{} entries", entries.len()) };
            let energy = if entries.is_empty() { String::new() } else { whole(total(entries), "kcal") };
            shared::row(meal, name, &ui::clean_line(&names.join(", "), 200), "", &[energy, number], &[open, refresh.clone()])
        })
        .collect();
    Ok(shared::finish(state, view, "Daily Foods", ui::node("List", json!({"searchBarAccessory": dropdown}), rows)))
}

async fn meal(state: &mut Value, screen: &Value, login: &Login, fresh: bool) -> Result<Value, String> {
    let today = shared::today();
    let day = chosen_day(screen, today);
    let (meal, name) = MEALS.iter().find(|(meal, _)| *meal == ui::text(screen, "meal")).unwrap_or(&MEALS[0]);
    let meals = entries(login, day, fresh).await?;
    let entries = meals.get(*meal).map(Vec::as_slice).unwrap_or_default();
    let title = format!("{name}, {}", shared::day(day, today));
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    if entries.is_empty() {
        return Ok(shared::notice(state, view, &title, "Nothing is logged for this meal.", &[refresh], None));
    }
    let rows = entries
        .iter()
        .take(200)
        .enumerate()
        .map(|(index, entry)| {
            let copy = view.action("Copy Name", "copy", entry.name.clone());
            let energy = entry.energy.map_or("calories unknown".into(), |energy| whole(energy, "kcal"));
            let key = format!("{index}-{}", entry.key);
            shared::row(&key, &entry.name, &entry.producer, "", &[entry.amount.clone(), energy], &[copy, refresh.clone()])
        })
        .collect();
    let section = ui::section(&format!("{} in total", whole(total(entries), "kcal")), rows);
    Ok(shared::finish(state, view, &title, ui::node("List", json!({}), vec![section])))
}

fn search_path(query: &str) -> String {
    let query = [("query", query), ("sex", "male"), ("countries", "DE,US"), ("locales", "en_US,de_US")];
    let address = shared::address(&format!("{API}/products/search"), &query);
    address.strip_prefix(API).unwrap_or_default().to_owned()
}

async fn search(state: &mut Value, screen: &Value, login: &Login, fresh: bool, typing: bool) -> Result<Value, String> {
    const TITLE: &str = "Log Food";
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let mut view = ui::View::default();
    if query.is_empty() {
        return Ok(shared::notice(state, view, TITLE, "Type the name of a food or a brand.", &[], None));
    }
    if typing {
        shared::settle_typing().await;
    }
    let data = login.get(&search_path(&query), age(fresh)).await?;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let rows: Vec<Value> = list(&data)
        .iter()
        .filter(|item| !id(&item["product_id"]).is_empty())
        .take(100)
        .enumerate()
        .map(|(index, item)| {
            let (key, name) = (id(&item["product_id"]), first(&[show(&item["name"]), "Unnamed food".into()]));
            let unit = first(&[show(&item["base_unit"]), "g".into()]);
            let (energy, amount) = (number(&item["nutrients"][ENERGY]), number(&item["amount"]));
            let form = json!({"v": "log", "id": key, "name": name, "unit": unit, "energy": energy});
            let actions = [view.action("Log This Food", "log", form), refresh.clone()];
            let known = if item["is_verified"] == true { "✓ checked" } else { "" };
            let texts = [known.into(), whole(energy * amount, "kcal"), whole(amount, &unit)];
            shared::row(&format!("{index}-{key}"), &name, &show(&item["producer"]), "", &texts, &actions)
        })
        .collect();
    if rows.is_empty() {
        return Ok(shared::notice(state, view, TITLE, "Yazio knows no food with this name.", &[refresh], None));
    }
    let props = json!({"searchBarPlaceholder": "Search for a food"});
    Ok(shared::finish(state, view, TITLE, ui::node("List", props, vec![ui::section(&count(rows.len(), "result"), rows)])))
}

fn log_form(state: &mut Value, screen: &Value) -> Value {
    let mut view = ui::View::default();
    let actions = [view.submit("Log Food", "save", Value::Null)];
    let unit = show(&screen["unit"]);
    let mut amount = json!({"id": "amount", "title": format!("Amount ({unit})"), "placeholder": "100", "value": ui::text(screen, "amount")});
    if let Some(error) = screen["error"].as_str() {
        amount["error"] = json!(error);
    }
    let meals = MEALS.iter().map(|(meal, name)| ui::node("Form.Dropdown.Item", json!({"value": meal, "title": name}), vec![])).collect();
    let meal = first(&[show(&screen["meal"]), "breakfast".into()]);
    let energy = number(&screen["energy"]) * 100.0;
    let about = format!("{}: {} in 100 {unit}. The entry is for today.", show(&screen["name"]), whole(energy, "kcal"));
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Food", "text": about}), vec![]),
        ui::node("Form.TextField", amount, vec![]),
        ui::node("Form.Dropdown", json!({"id": "daytime", "title": "Meal", "value": meal}), meals),
    ];
    shared::finish(state, view, "Log Food", ui::node("Form", json!({"actionIds": actions}), fields))
}

/// Checks the form, asks, and sends the entry once. False when it was not sent.
async fn save(ctx: &ExtensionContext, state: &mut Value, form: &Value, login: &Login) -> Result<bool, String> {
    let screen = shared::top(state);
    let text = ui::bounded(ui::text(form, "amount"), 20);
    let (meal, name) = MEALS.iter().find(|(meal, _)| *meal == ui::text(form, "daytime")).unwrap_or(&MEALS[0]);
    shared::change_top(state, &json!({"amount": text, "meal": meal, "error": null}));
    let amount = match grams(&text) {
        Ok(amount) => amount,
        Err(error) => {
            shared::change_top(state, &json!({"error": error}));
            return Ok(false);
        }
    };
    let food = format!("{amount} {} of {}", show(&screen["unit"]), show(&screen["name"]));
    let detail = format!("{food} will be added to {name} in your Yazio diary.");
    if !shared::confirm(ctx, "Log this food?", &detail, "Log Food").await? {
        return Ok(false);
    }
    let entry = json!({
        "id": screen["entry"], "product_id": screen["id"], "date": shared::today().to_string(), "daytime": meal,
        "amount": amount, "serving": null, "serving_quantity": null,
    });
    login.send("/user/consumed-items", Some(&json!({"recipe_portions": [], "simple_products": [], "products": [entry]}))).await?;
    Ok(true)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "view-daily-goals" => json!({"v": "goals", "date": ""}),
        "view-daily-foods" => json!({"v": "foods", "date": ""}),
        "log-food" => json!({"v": "search", "q": ""}),
        _ => return Err("Unknown command".into()),
    };
    let (mut fresh, mut verb) = (false, String::new());
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        // A food logged a moment ago has to be in the diary, so a command starts with new data.
        Step::Show { fresh: now, .. } => fresh = now || op == "extension:run-command",
        Step::Verb(name, data) => {
            if name == "log" {
                // The id is made with the form: sending the form again cannot add a second entry.
                let mut form = data;
                form["entry"] = json!(new_id()?);
                if let Some(nav) = state["nav"].as_array_mut() {
                    nav.push(form);
                }
            }
            verb = name;
        }
    }
    let preferences = &payload["preferences"];
    if preferences["useMockData"] == true {
        let text = "Tezbar shows only your real data. Turn off Use Mock Data in the extension settings.";
        return Ok(shared::setup(state, "No made-up data", text));
    }
    let Some(login) = Login::from(preferences) else {
        return Ok(shared::setup(state, "Yazio account needed", LOGIN_HELP));
    };
    let mut notice = None;
    if verb == "save" && shared::top(state)["v"] == "log" {
        let name = show(&shared::top(state)["name"]);
        if save(ctx, state, &payload["formValues"], &login).await? {
            shared::pop(state);
            notice = Some(format!("Logged {name}"));
        }
    }
    let screen = shared::top(state);
    let typing = op == "extension:search-text-changed";
    let shown = match ui::text(&screen, "v") {
        "goals" => goals(state, &screen, &login, fresh).await,
        "foods" => foods(state, &screen, &login, fresh).await,
        "meal" => meal(state, &screen, &login, fresh).await,
        "log" => Ok(log_form(state, &screen)),
        _ => search(state, &screen, &login, fresh, typing).await,
    };
    let mut reply = shown.unwrap_or_else(|reason| {
        if reason == BAD_LOGIN {
            return shared::setup(state, BAD_LOGIN, LOGIN_HELP);
        }
        shared::failed(state, false, "Could not load Yazio", &reason, "")
    });
    if let Some(text) = notice {
        reply["effects"] = ui::hud(&text)["effects"].take();
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_follow_the_calories_of_the_day() {
        let summary = json!({
            "activity_energy": 210.4, "goals": {"energy.energy": 2000.2},
            "meals": {
                "breakfast": {"nutrients": {"energy.energy": 400, "nutrient.protein": 20.5, "nutrient.carb": 50, "nutrient.fat": 10}},
                "lunch": {"nutrients": {"energy.energy": 600.5, "nutrient.protein": 30}}, "dinner": null
            }
        });
        let plan = json!({"nutrient.protein": 100, "nutrient.carb": 200, "nutrient.fat": 50});
        // Planned: 410 + 820 + 465 = 1695 kcal, so every goal grows by 2000 / 1695.
        let sum = calculate(&summary, &plan);
        assert_eq!((sum.goal, sum.eaten, sum.burned), (2000.0, 1000.5, 210.4));
        assert_eq!(sum.macros, [(50.5, 118.0), (50.0, 236.0), (10.0, 59.0)]);
        assert_eq!(calculate(&Value::Null, &Value::Null).macros, [(0.0, 0.0); 3]);
    }

    #[test]
    fn amounts_are_checked() {
        assert_eq!((grams("150"), grams(" 82,5 g ")), (Ok(150.0), Ok(82.5)));
        for bad in ["", "0", "-5", "NaN", "inf", "1e9", "сто", "🍎"] {
            assert!(grams(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_have_the_usual_form() {
        let (one, two) = (new_id().unwrap(), new_id().unwrap());
        assert_ne!(one, two);
        assert_eq!(one.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert_eq!(&one[14..15], "4");
        assert!("89ab".contains(&one[19..20]));
    }

    #[test]
    fn days_and_searches_stay_valid() {
        let today: NaiveDate = "2026-12-24".parse().unwrap();
        for (date, expected) in [("2026-12-20", "2026-12-20"), ("2027-01-01", "2026-12-24"), ("x&y", "2026-12-24"), ("", "2026-12-24")] {
            assert_eq!(chosen_day(&json!({"date": date}), today).to_string(), expected);
        }
        assert_eq!(search_path("ж & ?"), "/products/search?query=%D0%B6+%26+%3F&sex=male&countries=DE%2CUS&locales=en_US%2Cde_US");
        assert_eq!((bar(5.0, 10.0), bar(99.0, 10.0), bar(1.0, 0.0)), ("●●●●●○○○○○".into(), "●".repeat(10), "○".repeat(10)));
    }

    #[test]
    fn a_login_needs_both_parts() {
        assert!(Login::from(&json!({"username": " ", "password": "x"})).is_none());
        assert!(Login::from(&json!({"username": "a", "password": ""})).is_none());
        let account = |password: &str| Login::from(&json!({"username": "a", "password": password})).unwrap().account();
        assert_ne!(account("1"), account("2"));
    }
}
