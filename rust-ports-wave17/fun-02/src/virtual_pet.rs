//! Virtual Pet: an animal that wants food, play, a bath and sleep. It lives in the menu bar.
mod portrait;

use crate::{
    random, shared,
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TITLE: &str = "My Pet";
const STORE: &str = "pet";
const HOUR: i64 = 60 * 60 * 1000;
/// The pet can be healed up to this health.
const UNWELL: f64 = 70.0;

const KINDS: [(&str, &str); 6] = [("fox", "Fox"), ("panda", "Red Panda"), ("ferret", "Ferret"), ("octopus", "Octopus"), ("pig", "Pig"), ("cat", "Cat")];

// ---- The pet ----

/// Values go from 0 to 100, times are in milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pet {
    key: String,
    hunger: f64,
    happiness: f64,
    energy: f64,
    health: f64,
    cleanliness: f64,
    last_updated: i64,
    adopted: i64,
    #[serde(default)]
    sleep_until: Option<i64>,
    #[serde(default)]
    last_healed: Option<i64>,
}

fn within(value: f64) -> f64 {
    if value.is_finite() { value.clamp(0.0, 100.0) } else { 0.0 }
}

impl Pet {
    fn adopt(key: &str, now: i64) -> Option<Self> {
        let (key, _) = KINDS.iter().find(|(known, _)| *known == key)?;
        let full = 100.0;
        Some(Self {
            key: (*key).into(),
            hunger: full,
            happiness: full,
            energy: full,
            health: full,
            cleanliness: full,
            last_updated: now,
            adopted: now,
            sleep_until: None,
            last_healed: None,
        })
    }

    fn read(store: &Value) -> Option<Self> {
        let mut pet: Self = serde_json::from_value(store["pet"].clone()).ok()?;
        for value in [&mut pet.hunger, &mut pet.happiness, &mut pet.energy, &mut pet.health, &mut pet.cleanliness] {
            *value = within(*value);
        }
        KINDS.iter().any(|(key, _)| *key == pet.key).then_some(pet)
    }

    fn kind(&self) -> &'static str {
        KINDS.iter().find(|(key, _)| *key == self.key).map_or("Pet", |(_, kind)| kind)
    }

    fn asleep(&self) -> bool {
        self.sleep_until.is_some()
    }

    fn minutes_left(&self, now: i64) -> i64 {
        self.sleep_until.map_or(0, |until| until.saturating_sub(now).max(0) / 60_000)
    }

    fn sleep(&mut self, now: i64) {
        self.sleep_until = Some(now.saturating_add(HOUR));
    }

    fn feed(&mut self) {
        self.hunger = within(self.hunger + 30.0);
        self.cleanliness = within(self.cleanliness - 5.0);
        self.energy = within(self.energy + 5.0);
    }

    /// `false` if the pet is too tired; asking is annoying then.
    fn play(&mut self) -> bool {
        if self.energy <= 20.0 {
            self.happiness = within(self.happiness - 5.0);
            return false;
        }
        self.happiness = within(self.happiness + 30.0);
        self.energy = within(self.energy - 20.0);
        self.hunger = within(self.hunger - 10.0);
        self.cleanliness = within(self.cleanliness - 5.0);
        true
    }

    fn clean(&mut self) {
        self.cleanliness = within(self.cleanliness + 35.0);
        self.happiness = within(self.happiness + 5.0);
    }

    /// The hunger value really follows the cleanliness here, as in the original.
    fn heal(&mut self, now: i64) {
        self.health = within(self.health + 50.0);
        self.happiness = within(self.happiness + 20.0);
        self.energy = within(self.energy + 20.0);
        self.hunger = within(self.cleanliness + 20.0);
        self.last_healed = Some(now);
    }

    /// The longer the sleep, the more energy and the better the mood.
    fn wake(&mut self, now: i64) {
        let Some(until) = self.sleep_until.take() else { return };
        let slept = now.saturating_sub(until.saturating_sub(HOUR)) as f64 / HOUR as f64;
        self.energy = within(self.energy + (slept * 50.0).floor().clamp(5.0, 50.0));
        self.happiness = within(self.happiness - ((1.0 - slept.min(1.0)) * 20.0).floor());
    }

    /// Healing works once a day.
    fn healed_today(&self, now: i64) -> bool {
        let day = |time: i64| DateTime::from_timestamp_millis(time).map(|time| time.with_timezone(&Local).date_naive());
        self.last_healed.is_some_and(|healed| day(healed) == day(now))
    }

    /// What has happened since the last look. `drowsy` decides whether a very tired pet falls asleep.
    fn update(&mut self, now: i64, drowsy: bool) {
        let hours = now.saturating_sub(self.last_updated).max(0) as f64 / HOUR as f64;
        self.last_updated = now;
        if let Some(until) = self.sleep_until {
            if now >= until {
                self.sleep_until = None;
                self.energy = within(self.energy + 40.0);
            }
            return;
        }
        if self.energy <= 20.0 && drowsy {
            self.sleep(now);
            return;
        }
        let (hungry, dirty, tired) = (self.hunger < 30.0, self.cleanliness < 30.0, self.energy < 30.0);
        let worse = |bad: bool, factor: f64| if bad { factor } else { 1.0 };
        self.hunger = within(self.hunger - 10.0 * hours);
        self.cleanliness = within(self.cleanliness - 6.0 * hours * worse(hungry, 1.5));
        self.energy = within(self.energy - 5.0 * hours);
        self.happiness = within(self.happiness - 7.0 * hours * worse(hungry, 1.2) * worse(dirty, 1.2) * worse(tired, 1.2));
        let needs = [self.hunger, self.happiness, self.cleanliness].into_iter().filter(|value| *value <= 0.0).count();
        if needs > 0 {
            self.health = within(self.health - 5.0 * hours * needs as f64);
        } else if [self.hunger, self.happiness, self.energy, self.cleanliness].into_iter().all(|value| value > 60.0) {
            self.health = within(self.health + 5.0 * hours);
        }
    }

    fn values(&self) -> [(&'static str, f64); 5] {
        [("Hunger", self.hunger), ("Happiness", self.happiness), ("Energy", self.energy), ("Cleanliness", self.cleanliness), ("Health", self.health)]
    }

    /// Words for the state, each with `true` if it is a warning.
    fn tags(&self, now: i64) -> Vec<(String, bool)> {
        let mut tags = vec![];
        if self.asleep() {
            tags.push((format!("Sleeping ({} min left)", self.minutes_left(now)), false));
        }
        for (value, words) in [
            (self.health, ["Critical Health", "Unwell", "Recovering"]),
            (self.hunger, ["Starving", "Hungry", "Peckish"]),
            (self.happiness, ["Miserable", "Sad", "Bored"]),
            (self.cleanliness, ["Filthy", "Dirty", "Untidy"]),
            (if self.asleep() { 100.0 } else { self.energy }, ["Exhausted", "Very Tired", "Drowsy"]),
        ] {
            if let Some(word) = words.get(step(value)) {
                tags.push(((*word).to_owned(), step(value) < 2));
            }
        }
        let lowest = self.values().into_iter().map(|(_, value)| value).fold(100.0, f64::min);
        if !self.asleep() && lowest > 60.0 {
            let words: &[&str] = if lowest > 80.0 {
                &["Thriving", "Delighted", "Blissful", "Flourishing", "Jubilant", "On Cloud Nine"]
            } else {
                &["Good Mood", "Content", "Happy", "Cheerful", "Pleased", "Satisfied", "Joyful", "Upbeat"]
            };
            let word = random::below(words.len()).ok().and_then(|at| words.get(at)).unwrap_or(&"Happy");
            tags.push(((*word).to_owned(), false));
        }
        tags
    }
}

/// 0 up to 20, 1 up to 40 and so on; 4 is the best.
fn step(value: f64) -> usize {
    [20.0, 40.0, 60.0, 80.0].iter().position(|limit| value <= *limit).unwrap_or(4)
}

fn level(value: f64) -> &'static str {
    ["Critical", "Low", "Medium", "High", "Perfect"].get(step(value)).copied().unwrap_or("Perfect")
}

fn mood(pet: &Pet) -> &'static str {
    if pet.asleep() { "😴" } else { ["😵", "🙁", "😕", "🙂", "😄"].get(step(pet.health)).copied().unwrap_or("😄") }
}

fn ago(time: i64, now: i64) -> String {
    let seconds = now.saturating_sub(time).max(0) / 1000;
    let (number, unit) = match seconds {
        0..60 => (seconds, "second"),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{number} {unit}{} ago", if number == 1 { "" } else { "s" })
}

// ---- What the user does ----

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

async fn load(ctx: &ExtensionContext) -> Result<Option<Pet>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved pet could not be read")?;
    Ok(Pet::read(&store))
}

/// Changes the saved pet, whatever the menu or the window did with it meanwhile. Returns what to say
/// and whether that is good news.
fn act(pet: &mut Pet, verb: &str, now: i64, drowsy: bool) -> (&'static str, bool) {
    if pet.asleep() && !matches!(verb, "wake" | "update") {
        return ("Your pet is sleeping! Let it rest or wake it up.", false);
    }
    match verb {
        "feed" => pet.feed(),
        "play" if !pet.play() => return ("Your pet is too tired to play! Let it rest a bit.", false),
        "play" => return ("Playing successful!", true),
        "clean" => pet.clean(),
        "heal" if pet.health > UNWELL || pet.healed_today(now) => return ("Your pet cannot be healed now.", false),
        "heal" => pet.heal(now),
        "rest" => pet.sleep(now),
        "wake" if pet.asleep() => pet.wake(now),
        "wake" => return ("Your pet is awake already.", true),
        _ => pet.update(now, drowsy),
    }
    match verb {
        "feed" => ("Feeding successful!", true),
        "clean" => ("Cleaning successful!", true),
        "heal" => ("Healing successful!", true),
        "rest" => ("Resting successful!", true),
        "wake" => ("Pet woken up! It is a bit groggy.", true),
        _ => ("", true),
    }
}

async fn change(ctx: &ExtensionContext, verb: String) -> Result<(&'static str, bool), String> {
    let drowsy = random::below(10)? < 3;
    let (tell, told) = std::sync::mpsc::channel();
    let work = move |store: &mut Value| {
        if let Some(mut pet) = Pet::read(store) {
            let _ = tell.send(act(&mut pet, &verb, now(), drowsy));
            *store = json!({"pet": pet});
        }
        Ok(())
    };
    sdk::update_store(ctx, STORE, work).await.map_err(|_| "Your pet could not be saved")?;
    Ok(told.try_recv().unwrap_or(("You have no pet yet.", false)))
}

async fn replace(ctx: &ExtensionContext, pet: Option<Pet>) -> Result<(), String> {
    let work = move |store: &mut Value| {
        *store = pet.map_or_else(|| json!({}), |pet| json!({"pet": pet}));
        Ok(())
    };
    sdk::update_store(ctx, STORE, work).await.map(|_| ()).map_err(|_| "Your pet could not be saved".into())
}

// ---- Window ----

fn adoption(state: &mut Value) -> Value {
    let mut view = View::default();
    let tiles = KINDS.iter().map(|(key, kind)| {
        let actions = [view.action(&format!("Adopt '{kind}'"), "adopt", *key)];
        ui::node("Grid.Item", json!({"id": key, "title": kind, "content": portrait::uri(key, false), "actionIds": actions}), vec![])
    });
    let tiles = tiles.collect();
    view.finish(state, "Adopt a Pet", ui::node("Grid", json!({"columns": 5, "fit": "contain", "searchBarPlaceholder": "Search pets..."}), tiles))
}

fn home(state: &mut Value, pet: &Pet) -> Value {
    let (mut view, now) = (View::default(), now());
    let mut actions = vec![];
    let mut offer = |title: &str, verb: &str, key: &str| actions.push(shared::shortcut(&mut view, title, "act", json!(verb), &["cmd"], key));
    if pet.asleep() {
        offer("Wake Up", "wake", "r");
    } else {
        offer("Feed", "feed", "f");
        offer("Play", "play", "l");
        offer("Clean", "clean", "c");
        if pet.health <= UNWELL && !pet.healed_today(now) {
            offer("Heal", "heal", "h");
        }
        offer("Rest", "rest", "r");
    }
    offer("Refresh Status", "update", "u");
    actions.push(view.action("Adopt New Pet", "leave", Value::Null));
    let tags: Vec<String> = pet.tags(now).into_iter().map(|(tag, _)| tag).collect();
    let line = || ui::node("Detail.Metadata.Separator", json!({}), vec![]);
    let mut facts: Vec<Value> = shared::tags("Detail", "Status", &tags).into_iter().collect();
    facts.push(line());
    facts.extend(shared::labels("Detail", &pet.values().map(|(name, value)| (name, format!("{value:.0}% ({})", level(value))))));
    facts.push(line());
    facts.extend(shared::labels("Detail", &[
        ("Adopted", ago(pet.adopted, now)),
        ("Last updated", ago(pet.last_updated, now)),
        ("Last healed", pet.last_healed.map(|time| ago(time, now)).unwrap_or_default()),
    ]));
    let text = if pet.asleep() {
        "Shh, your pet is asleep. Give it some time.\n\n*Waking it early is possible, but it will not like that.*"
    } else {
        "Look after your pet and it will stay happy and healthy."
    };
    let markdown = format!("# This is your pet, {}!\n\n![{}]({})\n\n{text}\n", pet.kind(), pet.kind(), portrait::uri(&pet.key, pet.asleep()));
    let root = shared::detail(&markdown, &actions, facts);
    view.finish(state, TITLE, root)
}

async fn draw(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    Ok(match load(ctx).await? {
        Some(pet) => home(state, &pet),
        None => adoption(state),
    })
}

async fn window(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({}),
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let mut said = ("", true);
    match ui::route(state, payload).filter(|_| op == "extension:invoke-action") {
        Some((verb, data)) if verb == "act" => {
            said = change(ctx, data.as_str().unwrap_or_default().to_owned()).await?;
            tray::changed();
        }
        Some((verb, data)) if verb == "adopt" => {
            let pet = Pet::adopt(data.as_str().unwrap_or_default(), now()).ok_or("This pet does not exist")?;
            // The menu may have been used to adopt another one meanwhile; that one stays.
            if load(ctx).await?.is_none() {
                replace(ctx, Some(pet)).await?;
            }
            tray::changed();
        }
        Some((verb, _)) if verb == "leave" => {
            if !shared::confirm(ctx, "Adopt a new pet?", "Your current pet and everything about it will be removed.", "Adopt New Pet").await? {
                return Ok(sdk::unchanged());
            }
            replace(ctx, None).await?;
            tray::changed();
        }
        _ => {}
    }
    let view = draw(ctx, state).await?;
    Ok(if said.0.is_empty() { view } else { shared::with_notice(view, said.0, said.1) })
}

// ---- Menu bar ----

pub struct MenuBar;

fn menu(pet: Option<&Pet>, now: i64) -> Menu {
    let mut menu = Menu::default();
    let Some(pet) = pet else {
        menu.title = "❔".into();
        menu.tooltip = "No Pet".into();
        menu.action("Adopt a Pet", json!({"open": true}));
        return menu;
    };
    menu.title = mood(pet).into();
    menu.tooltip = format!("{} {}", pet.kind(), mood(pet));
    for (name, value) in pet.values() {
        menu.label(&format!("{name}: {value:.0}%"));
    }
    let warnings: Vec<String> = pet.tags(now).into_iter().filter(|(_, warning)| *warning).map(|(tag, _)| tag).collect();
    if !warnings.is_empty() {
        menu.separator();
        menu.label("Warnings");
        for warning in warnings {
            menu.label(&format!("❗ {warning}"));
        }
    }
    menu.separator();
    if pet.asleep() {
        menu.label(&format!("Sleeping ({} min remaining)", pet.minutes_left(now)));
        menu.action("Wake Up Early", json!({"act": "wake"}));
    } else {
        for (title, verb) in [("Feed", "feed"), ("Play", "play"), ("Clean", "clean"), ("Put to Sleep", "rest")] {
            menu.action(title, json!({"act": verb}));
        }
        if pet.health <= UNWELL && pet.healed_today(now) {
            menu.label("Already Healed Today");
        } else if pet.health <= UNWELL {
            menu.action("Heal", json!({"act": "heal"}));
        }
    }
    menu.separator();
    menu.action("Open Full View", json!({"open": true}));
    menu
}

impl Source for MenuBar {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Your pet";
    const EVERY: Duration = Duration::from_secs(60);

    async fn build(ctx: &ExtensionContext) -> Menu {
        let updated = change(ctx, "update".into()).await;
        match updated.and(load(ctx).await) {
            Ok(pet) => menu(pet.as_ref(), now()),
            Err(error) => {
                let mut menu = Menu::default();
                menu.label(&error);
                menu.tooltip = "Virtual Pet".into();
                menu
            }
        }
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        if data["open"] == true {
            let request = json!({"commandName": "index", "launchContext": {}});
            return ui::checked(ctx.host("host.window.launchCommand", request).await?, "Tezbar could not open your pet").map(|_| ());
        }
        change(ctx, ui::text(data, "act").to_owned()).await.map(|_| ())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        MenuBar::KEY if op == "extension:run-command" => tray::enable::<MenuBar>(ctx).await,
        MenuBar::KEY => Ok(sdk::unchanged()),
        _ => window(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_790_000_000_000;

    fn pet(values: [f64; 5]) -> Pet {
        let [hunger, happiness, energy, health, cleanliness] = values;
        Pet { hunger, happiness, energy, health, cleanliness, ..Pet::adopt("fox", NOW).unwrap() }
    }

    fn values(pet: &Pet) -> [f64; 5] {
        [pet.hunger, pet.happiness, pet.energy, pet.health, pet.cleanliness].map(|value| (value * 100.0).round() / 100.0)
    }

    #[test]
    fn care_changes_the_values_of_the_original() {
        let after = |verb: &str, before: [f64; 5]| {
            let mut pet = pet(before);
            let said = act(&mut pet, verb, NOW, false);
            (values(&pet), said.1)
        };
        assert_eq!(after("feed", [50.0, 50.0, 50.0, 50.0, 50.0]), ([80.0, 50.0, 55.0, 50.0, 45.0], true));
        assert_eq!(after("play", [50.0, 50.0, 50.0, 50.0, 50.0]), ([40.0, 80.0, 30.0, 50.0, 45.0], true));
        assert_eq!(after("play", [50.0, 50.0, 20.0, 50.0, 50.0]), ([50.0, 45.0, 20.0, 50.0, 50.0], false));
        assert_eq!(after("clean", [50.0, 98.0, 50.0, 50.0, 50.0]), ([50.0, 100.0, 50.0, 50.0, 85.0], true));
        assert_eq!(after("heal", [5.0, 50.0, 50.0, 40.0, 50.0]), ([70.0, 70.0, 70.0, 90.0, 50.0], true));
        assert_eq!(after("heal", [5.0, 50.0, 50.0, 71.0, 50.0]), ([5.0, 50.0, 50.0, 71.0, 50.0], false));
    }

    #[test]
    fn healing_works_once_a_day() {
        let mut pet = pet([50.0; 5]);
        assert!(act(&mut pet, "heal", NOW, false).1 && pet.healed_today(NOW));
        pet.health = 10.0;
        assert!(!act(&mut pet, "heal", NOW + 1, false).1);
        assert!(!pet.healed_today(NOW + 24 * HOUR) && act(&mut pet, "heal", NOW + 24 * HOUR, false).1);
    }

    #[test]
    fn sleep_and_an_early_end() {
        let mut one = pet([50.0; 5]);
        act(&mut one, "rest", NOW, false);
        assert_eq!((one.asleep(), one.minutes_left(NOW + 90_000)), (true, 58));
        assert_eq!(act(&mut one, "feed", NOW, false).1, false);
        let mut early = one.clone();
        act(&mut early, "wake", NOW + HOUR / 2, false);
        assert_eq!(values(&early), [50.0, 40.0, 75.0, 50.0, 50.0]);
        let mut at_once = one.clone();
        act(&mut at_once, "wake", NOW, false);
        assert_eq!(values(&at_once), [50.0, 30.0, 55.0, 50.0, 50.0]);
        // Asleep nothing gets worse; a complete sleep gives 40.
        one.update(NOW + HOUR / 2, true);
        assert_eq!(values(&one), [50.0; 5]);
        one.update(NOW + HOUR, true);
        assert_eq!((one.asleep(), values(&one)), (false, [50.0, 50.0, 90.0, 50.0, 50.0]));
    }

    #[test]
    fn time_makes_everything_worse() {
        let mut fine = pet([100.0; 5]);
        fine.update(NOW + 2 * HOUR, true);
        assert_eq!(values(&fine), [80.0, 86.0, 90.0, 100.0, 88.0]);
        let mut poor = pet([20.0, 50.0, 25.0, 50.0, 25.0]);
        poor.update(NOW + HOUR, true);
        // 7 * 1.2 * 1.2 * 1.2 and 6 * 1.5
        assert_eq!(values(&poor), [10.0, 37.9, 20.0, 50.0, 16.0]);
        let mut starving = pet([5.0, 90.0, 90.0, 50.0, 90.0]);
        starving.update(NOW + HOUR, true);
        assert_eq!((starving.hunger, starving.health), (0.0, 45.0));
        let mut well = pet([90.0, 90.0, 90.0, 50.0, 90.0]);
        well.update(NOW + HOUR, true);
        assert_eq!(well.health, 55.0);
        let mut tired = pet([90.0, 90.0, 20.0, 50.0, 90.0]);
        tired.update(NOW + HOUR, true);
        assert_eq!((tired.asleep(), tired.hunger, tired.last_updated), (true, 90.0, NOW + HOUR));
        // A clock that was set back does not heal or harm.
        let mut back = pet([50.0; 5]);
        back.update(NOW - 9 * HOUR, false);
        assert_eq!(values(&back), [50.0; 5]);
    }

    #[test]
    fn words_for_the_state() {
        let words = |pet: Pet| pet.tags(NOW).into_iter().map(|(tag, warning)| format!("{tag}{}", if warning { "!" } else { "" })).collect::<Vec<_>>();
        assert_eq!(words(pet([20.0, 40.0, 60.0, 61.0, 10.0])), ["Starving!", "Sad!", "Filthy!", "Drowsy"]);
        assert_eq!(words(pet([90.0, 90.0, 90.0, 90.0, 70.0])).len(), 1);
        let mut one = pet([100.0, 100.0, 5.0, 100.0, 100.0]);
        one.sleep(NOW);
        assert_eq!((words(one.clone()), mood(&one)), (vec!["Sleeping (60 min left)".to_owned()], "😴"));
        assert_eq!((ago(NOW - 1000, NOW), ago(NOW - 2 * HOUR, NOW), ago(NOW + 5, NOW)), ("1 second ago".into(), "2 hours ago".into(), "0 seconds ago".into()));
    }

    #[test]
    fn a_damaged_file_is_no_pet() {
        for bad in [json!({}), json!({"pet": 5}), json!({"pet": {"key": "fox"}}), json!([])] {
            assert!(Pet::read(&bad).is_none());
        }
        let mut odd = json!({"pet": pet([500.0, -3.0, 1.0, 1.0, 1.0])});
        assert_eq!(Pet::read(&odd).unwrap().hunger, 100.0);
        odd["pet"]["key"] = json!("dragon");
        assert!(Pet::read(&odd).is_none() && Pet::adopt("dragon", NOW).is_none());
    }
}
