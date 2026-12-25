//! An idle clicker game with upgrades, prestige and achievements.
mod rules;

use crate::{
    kit::{self, After, App, Fault, Page, Row},
    random,
};
use chrono::{DateTime, Local, Utc};
use rules::{achievement, short, Game, News, Perk, Run, Tree, Upgrade, ACHIEVEMENTS, PERKS, TOP_LEVEL, TREES, UPGRADES};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text, View};

const STORE: &str = "ray-clicker-state";
/// How often the running game is written to the disk, in milliseconds.
const SAVE_EVERY: i64 = 5_000;
const KINDS: [(&str, &str); 4] = [("all", "All Categories"), ("production", "Production"), ("efficiency", "Efficiency"), ("special", "Special")];

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn game(screen: &Value) -> Result<Game, String> {
    serde_json::from_value(screen["game"].clone()).map_err(|_| "The saved game cannot be read".into())
}

fn run(screen: &Value) -> Run {
    serde_json::from_value(screen["run"].clone()).unwrap_or_default()
}

/// Writes the game unless the file holds a newer one.
async fn save(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), String> {
    let game = screen["game"].clone();
    screen["saved"] = json!(now());
    kit::change(ctx, STORE, move |store| {
        if store["lastUpdate"].as_i64() <= game["lastUpdate"].as_i64() {
            *store = game;
        }
        Ok(())
    })
    .await
}

fn put(screen: &mut Value, game: &Game, run: &Run) {
    screen["game"] = json!(game);
    screen["run"] = json!(run);
}

/// The main sentence and what else is new.
fn tell(main: String, game: &Game, news: &News) -> String {
    let mut parts = vec![];
    if let Some(times) = news.lucky.filter(|_| game.settings.lucky_toasts_enabled) {
        parts.push(format!("Golden Command! Lucky x{times:.0} click"));
    }
    if !main.is_empty() {
        parts.push(main);
    }
    let names = news.unlocked.iter().filter_map(|id| achievement(id)).map(|(_, name, ..)| format!("Achievement unlocked: {name}"));
    parts.extend(names);
    parts.join(" · ")
}

struct Clicker;

impl Clicker {
    fn common(view: &mut View) -> Vec<String> {
        let mut ids = vec![];
        for (at, (_, key, ..)) in TREES.iter().enumerate() {
            ids.push(view.action(&format!("Show {} Upgrades", ["Active", "Idle", "Efficiency"][at]), "tree", *key));
            kit::shortcut(view, &(at + 1).to_string());
        }
        ids.push(view.action("Prestige Upgrades", "show", "prestige"));
        kit::shortcut(view, "e");
        ids.push(view.action("Show Stats", "show", "stats"));
        kit::shortcut(view, "s");
        ids.push(view.action("Toggle Lucky Toasts", "toasts", Value::Null));
        kit::shortcut(view, "t");
        ids
    }

    fn effect(game: &Game, upgrade: &Upgrade) -> String {
        let effect = game.effect(upgrade);
        match (upgrade.id, upgrade.tree) {
            ("raycastProMode", _) => format!("Cost -{:.1}%", (effect * 100.0).min(99.0)),
            ("luckyCommands", _) => format!("Lucky {:.2}%", game.lucky_chance().max(0.01) * 100.0),
            ("autoClickDaemon", _) => format!("Auto {}/s", game.level(upgrade.id)),
            ("aiOptimizer", _) => format!("x{} all", short(effect)),
            (_, Tree::Efficiency) => format!("x{:.2} all", 1.0 + effect),
            (_, Tree::Idle) => format!("+{}/s", short(effect)),
            (_, Tree::Active) => format!("+{}", short(effect)),
        }
    }

    fn play(game: &Game, run: &Run, screen: &Value, view: &mut View) -> Page {
        let (tree, key, name, _) = TREES.iter().find(|(_, key, ..)| screen["tree"] == *key).unwrap_or(&TREES[0]);
        let labels = TREES.map(|(_, key, name, icon)| (key, format!("{icon} {name}")));
        let menu = view.dropdown("Upgrade Categories", key, "tree", labels.iter().map(|(key, name)| (*key, name.as_str())));
        let mut click = vec![view.action("Click to Earn", "click", Value::Null)];
        kit::shortcut(view, "c");
        let common = Self::common(view);
        click.extend(common.clone());
        let again = view.action("Prestige Now", "again", Value::Null);
        let reset = kit::danger(view, "Reset Game", "reset", Value::Null);
        let open = view.action("Open Prestige Menu", "show", "prestige");

        let next = game.click_value * run.multiplier();
        let combo = if run.multiplier() > 1.0 { kit::tag(format!("Combo x{}", run.multiplier()), "orange") } else { kit::note("") };
        let main = Row {
            id: "click",
            title: &format!("{} points", short(game.currency)),
            subtitle: &format!("Click to earn {} points", short(next)),
            icon: json!("⭐"),
            accessories: vec![combo],
            actions: click.clone(),
            ..Row::default()
        };
        let income = Row { id: "income", title: "Idle Income", subtitle: &format!("{}/sec", short(game.idle_rate)), icon: json!("🔁"), actions: click, ..Row::default() };
        let waiting = format!("{} points waiting", short(game.points_waiting()));
        let prestige = Row {
            id: "prestige",
            title: "Prestige Menu",
            subtitle: "Permanent upgrades",
            icon: json!("🌟"),
            accessories: vec![kit::note(waiting)],
            actions: vec![open, again, common[4].clone(), reset.clone()],
            ..Row::default()
        };
        let top = ui::section("💰 Clicker", vec![main.build(), income.build(), prestige.build()]);

        let mut rows = vec![];
        for upgrade in UPGRADES.iter().filter(|upgrade| upgrade.tree == *tree) {
            let level = game.level(upgrade.id);
            let price = game.price(upgrade, level);
            let topped = level >= TOP_LEVEL;
            let mut accessories = vec![kit::tag(short(price), if game.currency >= price { "green" } else { "red" }), kit::note(Self::effect(game, upgrade))];
            let mut actions = vec![];
            if !topped {
                actions.push(view.action(&format!("Buy {}", upgrade.name), "buy", upgrade.id));
                kit::shortcut(view, "b");
                if game.buys_in_bulk() {
                    let (count, _) = game.affordable(upgrade, 1000);
                    let label = if count > 0 { format!("Buy Max ({count})") } else { "Buy Max".into() };
                    actions.push(view.action(&label, "max", upgrade.id));
                    kit::shortcut(view, "m");
                    if count > 0 {
                        accessories.push(kit::note(format!("Buy Max → {count}")));
                    }
                }
            }
            actions.extend(common.clone());
            actions.push(reset.clone());
            let title = format!("{} (Lv. {level}{})", upgrade.name, if topped { " MAX" } else { "" });
            rows.push(Row { id: upgrade.id, title: &title, subtitle: upgrade.about, icon: json!(upgrade.icon), accessories, actions, ..Row::default() }.build());
        }
        let root = kit::list(vec![top, ui::section(&format!("{name} Upgrades"), rows)], json!({"searchBarPlaceholder": "Search upgrades...", "searchBarAccessory": menu}));
        Page::new("Raycast Clicker", root)
    }

    fn prestige(game: &Game, screen: &Value, view: &mut View) -> Page {
        let kind = KINDS.iter().map(|(key, _)| *key).find(|key| screen["kind"] == *key).unwrap_or("all");
        let menu = view.dropdown("Filter by Category", kind, "kind", KINDS.into_iter());
        let again = view.action("Prestige Now", "again", Value::Null);
        let level = game.prestige.level;
        let have = Row {
            id: "level",
            title: &format!("Prestige Level: {level}"),
            subtitle: &format!("Prestige Points: {}", short(game.prestige.prestige_points)),
            icon: json!("🌟"),
            ..Row::default()
        };
        let waiting = short(game.points_waiting()) + " PP";
        let next = Row { id: "waiting", title: "Estimated PP if Prestiged Now", subtitle: &waiting, icon: json!("✨"), actions: vec![again], ..Row::default() };
        let mut sections = vec![ui::section("Prestige Information", vec![have.build(), next.build()])];
        for open in [true, false] {
            for (key, name) in KINDS.iter().skip(1).filter(|(key, _)| kind == "all" || kind == *key) {
                let mut perks: Vec<&Perk> = PERKS.iter().filter(|perk| perk.kind == *key && (perk.unlock <= level) == open).collect();
                perks.sort_by(|a, b| (a.unlock, a.cost(game.perk(a.id))).partial_cmp(&(b.unlock, b.cost(game.perk(b.id)))).unwrap_or(std::cmp::Ordering::Equal));
                let rows: Vec<Value> = perks.into_iter().map(|perk| Self::perk(game, perk, open, view)).collect();
                if !rows.is_empty() {
                    sections.push(ui::section(&format!("{name} Upgrades ({})", if open { "Unlocked" } else { "Locked" }), rows));
                }
            }
        }
        Page::new("Prestige Upgrades", kit::list(sections, json!({"searchBarPlaceholder": "Search prestige upgrades...", "searchBarAccessory": menu})))
    }

    fn perk(game: &Game, perk: &Perk, open: bool, view: &mut View) -> Value {
        let level = game.perk(perk.id);
        let cost = perk.cost(level);
        let mut actions = vec![];
        let mut accessories = vec![];
        if !open {
            accessories.extend([kit::note(format!("Unlocks at Prestige {}", perk.unlock)), kit::note(short(cost) + " PP")]);
        } else if level >= perk.top {
            accessories.push(kit::tag(format!("MAX ({level}/{})", perk.top), "green"));
        } else {
            let enough = game.prestige.prestige_points >= cost;
            accessories.push(kit::tag(format!("Lvl {level} → {} | {} PP", level + 1, short(cost)), if enough { "yellow" } else { "red" }));
            accessories.push(kit::note(perk.effect(level + 1).unwrap_or_default()));
            if enough {
                actions.push(view.action("Purchase Upgrade", "perk", perk.id));
            }
        }
        Row { id: perk.id, title: perk.name, subtitle: perk.about, icon: json!(perk.icon), accessories, actions, ..Row::default() }.build()
    }

    fn stats(game: &Game, view: &mut View) -> Page {
        let frugal = 2.0 * f64::from(game.perk("frugalShopper"));
        let mut stats = vec![
            ("Current Points", short(game.currency)),
            ("Total Points Earned", short(game.prestige.total_earned)),
            ("Points Per Second", short(game.idle_rate)),
            ("Click Value", short(game.click_value)),
            ("Prestige Level", game.prestige.level.to_string()),
            ("Prestige Points", short(game.prestige.prestige_points)),
            ("Multiplier", format!("x{:.2}", 1.0 + f64::from(game.prestige.level) * 0.1)),
            ("Lucky Chance", format!("{:.2}%", game.lucky_chance() * 100.0)),
            ("Frugal Discount", format!("{frugal:.2}% off")),
        ];
        for (tree, _, name, _) in TREES {
            let levels = UPGRADES.iter().filter(|upgrade| upgrade.tree == tree).map(|upgrade| u64::from(game.level(upgrade.id)));
            stats.push((name, format!("Lv. {} across {}", levels.clone().sum::<u64>(), levels.count())));
        }
        let rows = stats.iter().map(|(title, value)| Row { id: title, title, subtitle: value, icon: json!("📊"), ..Row::default() }.build()).collect();

        let mut unlocked: Vec<_> = game.achievements.iter().filter(|(_, got)| got.unlocked).filter_map(|(id, got)| Some((achievement(id)?, got.unlocked_at))).collect();
        unlocked.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        let title = format!("Achievements ({}/{})", unlocked.len(), ACHIEVEMENTS.len());
        let mut won: Vec<Value> = unlocked
            .into_iter()
            .map(|((id, name, icon, why), at)| {
                let at = DateTime::from_timestamp_millis(at).map(|at| at.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
                let actions = vec![view.action("Show Why Unlocked", "why", *id), view.action("Copy Why", "copy", *why)];
                Row { id, title: name, subtitle: &at, icon: json!(icon), accessories: vec![kit::note(*why)], actions, ..Row::default() }.build()
            })
            .collect();
        if won.is_empty() {
            won.push(Row { id: "none", title: "No achievements yet", subtitle: "Keep playing to unlock some", ..Row::default() }.build());
        }
        let mut milestones = vec![];
        for upgrade in &UPGRADES {
            let level = game.level(upgrade.id);
            let reached: Vec<String> = upgrade.reached(level).map(|(at, times)| format!("L{at} ×{times}")).collect();
            if !reached.is_empty() {
                let accessories = vec![kit::note(format!("Lv. {level}")), kit::tag(format!("×{}", game.bonus(upgrade.id)), "blue")];
                let id = format!("milestone-{}", upgrade.id);
                milestones.push(Row { id: &id, title: upgrade.name, subtitle: &reached.join(", "), icon: json!("⭐"), accessories, ..Row::default() }.build());
            }
        }
        if milestones.is_empty() {
            milestones.push(Row { id: "no-milestones", title: "No milestones reached yet", subtitle: "The first bonus comes at level 10", ..Row::default() }.build());
        }
        let sections = vec![ui::section("Stats", rows), ui::section(&title, won), ui::section("Milestones", milestones)];
        Page::new("Game Stats", kit::list(sections, json!({"searchBarPlaceholder": "Search stats"})))
    }
}

impl App for Clicker {
    fn home(&self, _payload: &Value) -> Value {
        json!({"view": "game", "tree": "active", "kind": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let mut game: Game = serde_json::from_value(store)
            .map_err(|_| Fault::titled("The Saved Game Cannot Be Read", "Its file is damaged. It was left as it is, so that it can be repaired."))?;
        let mut run = run(screen);
        // The income is worked out again, because the rules of a saved game may be older.
        game.derive();
        let news = game.pass(now(), &mut run);
        put(screen, &game, &run);
        save(ctx, screen).await?;
        screen["news"] = json!(tell(String::new(), &game, &news));
        Ok(())
    }

    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<bool, Fault> {
        let (mut game, mut run) = (game(screen)?, run(screen));
        let combo = run.multiplier();
        let before = game.currency;
        let news = game.pass(now(), &mut run);
        put(screen, &game, &run);
        let line = tell(String::new(), &game, &news);
        let told = !line.is_empty();
        if told {
            screen["news"] = json!(line);
        }
        if game.last_update - screen["saved"].as_i64().unwrap_or(0) >= SAVE_EVERY {
            save(ctx, screen).await?;
        }
        Ok(told || game.currency - before >= 0.01 || combo != run.multiplier())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (game, run) = (game(screen).unwrap_or_default(), run(screen));
        let mut page = match text(screen, "view") {
            "prestige" => Self::prestige(&game, screen, view),
            "stats" => Self::stats(&game, view),
            _ => return Self::play(&game, &run, screen, view),
        };
        let back = view.callback("show", "game");
        if let Some(props) = page.root["props"].as_object_mut() {
            props.insert("backActionId".into(), json!(back));
        }
        page
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let wanted = data.as_str().or_else(|| payload["formValues"]["value"].as_str()).unwrap_or_default().to_owned();
        let question = match verb {
            "show" => {
                screen["view"] = json!(wanted);
                return Ok(After::Redraw);
            }
            "tree" | "kind" => {
                screen[verb] = json!(wanted);
                return Ok(After::Redraw);
            }
            "why" => {
                let line = achievement(&wanted).map(|(_, name, _, why)| format!("{name}: {why}"));
                return Ok(line.map_or(After::Redraw, After::Said));
            }
            "again" => {
                if game(screen)?.points_waiting() < 1.0 {
                    return Err(Fault::titled("Not enough to prestige", "It takes 500,000 points earned in this run."));
                }
                Some(("Prestige Confirmation", "Your points and upgrades start again from zero. In return you get permanent bonuses.", "Prestige"))
            }
            "reset" => Some(("Reset Game", "Everything is deleted, prestige and achievements too. This cannot be undone.", "Reset")),
            _ => None,
        };
        if let Some((title, message, button)) = question {
            if !kit::confirm(ctx, title, message, button).await? {
                return Ok(After::Redraw);
            }
        }
        let (mut game, mut run, time) = (game(screen)?, run(screen), now());
        let mut news = game.pass(time, &mut run);
        let mut refused = None;
        let said = match verb {
            "click" => {
                let luck = random::below(1_000_000)? as f64 / 1e6;
                let (points, more) = game.click(time, &mut run, luck);
                news.lucky = more.lucky;
                news.unlocked.extend(more.unlocked);
                let combo = if run.multiplier() > 1.0 { format!(" (Combo x{}!)", run.multiplier()) } else { String::new() };
                format!("+{} points{combo}", if points < 1000.0 { format!("{points:.1}") } else { short(points) })
            }
            "buy" | "max" => {
                let upgrade = Upgrade::find(&wanted).ok_or("This upgrade does not exist")?;
                let (bought, more) = game.buy(time, &mut run, upgrade, verb == "max");
                news.unlocked.extend(more.unlocked);
                match bought {
                    0 => {
                        refused = Some("Not enough points");
                        String::new()
                    }
                    1 => format!("{} is now level {}", upgrade.name, game.level(upgrade.id)),
                    many => format!("Bought {many} levels of {}", upgrade.name),
                }
            }
            "perk" => {
                let perk = Perk::find(&wanted).ok_or("This upgrade does not exist")?;
                let level = game.buy_perk(perk).map_err(|why| Fault::titled("Not Bought", why))?;
                format!("{} is now level {level} of {}", perk.name, perk.top)
            }
            "again" => {
                let (gained, more) = game.start_again(time);
                news.unlocked.extend(more.unlocked);
                run = Run::default();
                format!("Prestige complete: {} prestige points gained", short(gained))
            }
            "reset" => {
                game = Game::new(time);
                run = Run::default();
                screen["view"] = json!("game");
                "The game starts from the beginning".into()
            }
            "toasts" => {
                game.settings.lucky_toasts_enabled = !game.settings.lucky_toasts_enabled;
                format!("Lucky messages are {}", if game.settings.lucky_toasts_enabled { "on" } else { "off" })
            }
            _ => return Ok(After::Redraw),
        };
        put(screen, &game, &run);
        save(ctx, screen).await?;
        let line = tell(said, &game, &news);
        match refused {
            Some(why) if line.is_empty() => Err(Fault::titled(why, "")),
            _ => Ok(After::Said(line)),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        // The last seconds before the window closed.
        let mut screen = state["stack"][0].clone();
        if screen["game"].is_object() {
            save(ctx, &mut screen).await?;
        }
        return Ok(sdk::unchanged());
    }
    let mut reply = kit::serve(&Clicker, ctx, op, payload, state).await?;
    // What was unlocked while time passed is told once.
    let news = state.pointer_mut("/stack/0/news").map(Value::take).unwrap_or_default();
    if let Some(line) = news.as_str().filter(|line| !line.is_empty() && reply["mode"] == "view") {
        reply["effects"] = ui::toast(line, "", true)["effects"].take();
    }
    Ok(reply)
}
