//! The rules of the game: what things cost, what they do, and when something is unlocked.
//!
//! The names of the fields are those of the original's saved games.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const PRESTIGE_DIVISOR: f64 = 500_000.0;
/// Without news for longer than this the game counts as closed.
const AWAY: i64 = 10_000;
const COMBO_ENDS: i64 = 3_000;
const MILESTONES: [u32; 7] = [10, 25, 50, 75, 100, 150, 200];
/// Upgrades stop being offered at this level.
pub const TOP_LEVEL: u32 = 400;

#[derive(Clone, Copy, PartialEq)]
pub enum Tree {
    Active,
    Idle,
    Efficiency,
}

/// Key, name and icon of the three trees.
pub const TREES: [(Tree, &str, &str, &str); 3] = [
    (Tree::Active, "active", "Active Production", "👆"),
    (Tree::Idle, "idle", "Idle Production", "🤖"),
    (Tree::Efficiency, "efficiency", "Efficiency", "🎯"),
];

pub struct Upgrade {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub icon: &'static str,
    pub tree: Tree,
    cost: f64,
    growth: f64,
    effect: f64,
    /// The effect grows as `scale.0 + scale.1 * level`.
    scale: (f64, f64),
    bonuses: [f64; 7],
}

const USUAL: [f64; 7] = [2.0, 5.0, 10.0, 15.0, 20.0, 30.0, 40.0];
const STRONG: [f64; 7] = [3.0, 6.0, 12.0, 18.0, 24.0, 36.0, 48.0];
const GLOBAL: [f64; 7] = [1.5, 2.0, 3.0, 3.5, 4.0, 5.0, 6.0];

type Row = (&'static str, &'static str, &'static str, &'static str, [f64; 5]);

const fn upgrade(tree: Tree, bonuses: [f64; 7], row: Row) -> Upgrade {
    let (id, name, icon, about, [cost, growth, effect, start, step]) = row;
    Upgrade { id, name, about, icon, tree, cost, growth, effect, scale: (start, step), bonuses }
}

/// The numbers are: first cost, growth of the cost, effect, and the scale of the effect.
pub const UPGRADES: [Upgrade; 15] = [
    upgrade(Tree::Active, USUAL, ("homeRowNovice", "Home Row Novice", "⌨️", "Fingers on the home row, a little faster", [10.0, 1.15, 0.1, 0.0, 1.1])),
    upgrade(Tree::Active, USUAL, ("ergonomicKeyboard", "Ergonomic Keyboard", "💻", "Curved keys for quicker clicks", [100.0, 1.2, 0.5, 0.0, 1.5])),
    upgrade(Tree::Active, USUAL, ("shortcutMaestro", "Shortcut Maestro", "⚡️", "You know every shortcut by heart", [500.0, 1.25, 2.0, 0.0, 2.0])),
    upgrade(Tree::Active, USUAL, ("macroAutomation", "Macro Automation", "🔄", "One key does the work of many", [2000.0, 1.3, 5.0, 0.0, 3.0])),
    upgrade(Tree::Active, STRONG, ("hypertyping", "Hypertyping", "⚡️", "Every tap is worth far more", [10_000.0, 1.35, 10.0, 0.0, 4.0])),
    upgrade(Tree::Idle, USUAL, ("basicScript", "Basic Script", "📜", "A small script clicks for you", [50.0, 1.2, 0.1, 0.0, 1.1])),
    upgrade(Tree::Idle, USUAL, ("backgroundDaemon", "Background Daemon", "👻", "Work goes on unseen", [200.0, 1.25, 1.0, 0.0, 1.2])),
    upgrade(Tree::Idle, USUAL, ("cronJobArmy", "Cron Job Army", "⏰", "Scheduled jobs earn every second", [1000.0, 1.3, 10.0, 0.0, 1.5])),
    upgrade(Tree::Idle, USUAL, ("aiAssistant", "AI Assistant", "🤖", "Learns to earn while you wait", [5000.0, 1.35, 50.0, 0.0, 1.05])),
    upgrade(Tree::Idle, USUAL, ("serverCluster", "Server Cluster", "☁️", "A room full of servers runs your commands", [25_000.0, 1.4, 100.0, 0.0, 2.0])),
    upgrade(Tree::Efficiency, GLOBAL, ("optimizeStartup", "Optimize Startup", "⚡", "A small boost to everything", [500.0, 1.3, 0.1, 1.0, 0.05])),
    upgrade(Tree::Efficiency, GLOBAL, ("raycastProMode", "Raycast Pro Mode", "🚀", "Upgrades cost less", [1000.0, 1.35, 1.0, 0.05, 0.02])),
    upgrade(Tree::Efficiency, GLOBAL, ("autoClickDaemon", "Auto-Click Daemon", "🖱️", "Clicks once a second for each level", [5000.0, 1.45, 0.2, 1.0, 0.2])),
    upgrade(Tree::Efficiency, GLOBAL, ("luckyCommands", "Lucky Commands", "🍀", "Some clicks pay ten times as much", [10_000.0, 1.5, 0.01, 1.0, 0.01])),
    upgrade(Tree::Efficiency, GLOBAL, ("aiOptimizer", "AI Optimizer", "🧠", "Doubles all you earn", [50_000.0, 1.6, 1.0, 1.9, 0.1])),
];

impl Upgrade {
    pub fn find(id: &str) -> Option<&'static Self> {
        UPGRADES.iter().find(|upgrade| upgrade.id == id)
    }

    fn cost(&self, level: u32) -> f64 {
        (self.cost * self.growth.powf(level.into())).ceil()
    }

    pub fn effect(&self, level: u32, bonus: f64) -> f64 {
        // The optimizer starts its growth at the second level.
        let level = if self.id == "aiOptimizer" { level.max(1) } else { level };
        self.effect * (self.scale.0 + self.scale.1 * f64::from(level)) * bonus
    }

    /// The milestones reached at `level`, with their multipliers.
    pub fn reached(&self, level: u32) -> impl Iterator<Item = (u32, f64)> + '_ {
        MILESTONES.into_iter().zip(self.bonuses).filter(move |(milestone, _)| level >= *milestone)
    }

    fn bonus(&self, level: u32) -> f64 {
        self.reached(level).last().map_or(1.0, |(_, bonus)| bonus)
    }
}

pub struct Perk {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub icon: &'static str,
    pub kind: &'static str,
    cost: f64,
    growth: f64,
    pub top: u32,
    pub unlock: u32,
}

const fn perk(kind: &'static str, about: [&'static str; 4], cost: f64, growth: f64, top: u32, unlock: u32) -> Perk {
    let [id, name, icon, about] = about;
    Perk { id, name, about, icon, kind, cost, growth, top, unlock }
}

/// What prestige points buy. These stay when the rest starts again.
pub const PERKS: [Perk; 10] = [
    perk("production", ["empoweredLegacy", "Empowered Legacy", "⚡️", "+100% of all earnings per level"], 1.0, 2.0, 10, 1),
    perk("special", ["quickStart", "Quick Start", "🚀", "Begin a run with 50 points per level"], 1.0, 1.5, 10, 1),
    perk("production", ["clickApprentice", "Click Apprentice", "👆", "+1 to the basic click per level"], 2.0, 1.5, 20, 1),
    perk("production", ["idleApprentice", "Idle Apprentice", "🤖", "+0.1 per second of basic idle income per level"], 2.0, 1.5, 20, 1),
    perk("efficiency", ["frugalShopper", "Frugal Shopper", "💰", "Upgrades cost 2% less per level"], 3.0, 2.0, 25, 2),
    perk("special", ["fasterTick", "Faster Tick", "⏱️", "Idle income runs twice as fast"], 5.0, 1.0, 1, 3),
    perk("special", ["bulkBuyerPro", "Bulk Buyer Pro", "🛒", "Adds Buy Max"], 10.0, 1.0, 1, 5),
    perk("special", ["secondWind", "Second Wind", "🌪️", "Begin a run with one level of every upgrade per level"], 15.0, 2.0, 10, 8),
    perk("production", ["infinityEngine", "Infinity Engine", "♾️", "Ten times the earnings per level"], 50.0, 3.0, 3, 15),
    perk("special", ["ultimateAscension", "Ultimate Ascension", "🌟", "The last upgrade there is"], 100.0, 1.0, 1, 25),
];

impl Perk {
    pub fn find(id: &str) -> Option<&'static Self> {
        PERKS.iter().find(|perk| perk.id == id)
    }

    pub fn cost(&self, level: u32) -> f64 {
        (self.cost * self.growth.powf(level.into())).ceil()
    }

    /// The effect at `level` in words, where there is a number to show.
    pub fn effect(&self, level: u32) -> Option<String> {
        let level = f64::from(level);
        Some(match self.id {
            "empoweredLegacy" => format!("x{}", short(1.0 + level)),
            "quickStart" => format!("+{}", short(50.0 * level)),
            "clickApprentice" => format!("+{}", short(level)),
            "idleApprentice" => format!("+{}", short(0.1 * level)),
            "infinityEngine" => format!("x{}", short(10f64.powf(level))),
            _ => return None,
        })
    }
}

/// Id, name, icon and what it takes.
pub const ACHIEVEMENTS: [(&str, &str, &str, &str); 19] = [
    ("helloRaycast", "Hello, Raycast", "👋", "Earned 1,000 points in all"),
    ("shortcutSavant", "Shortcut Savant", "⌨️", "Shortcut Maestro reached level 10"),
    ("daemonWrangler", "Daemon Wrangler", "👻", "Background Daemon reached level 5, or 10 points per second"),
    ("cronCommandant", "Cron Commandant", "⏰", "Cron Job Army reached level 10, or 100 points per second"),
    ("bulkSend", "Bulk Send", "🛒", "Bought at least 10 levels at once"),
    ("goldenHour", "Golden Hour", "✨", "Five lucky clicks in one run"),
    ("twinPeaks", "Twin Peaks", "🏔️", "Level 25 in two trees"),
    ("synergyOnline", "Synergy Online", "🔗", "At least 25 levels in every tree"),
    ("freshStartPro", "Fresh Start Pro", "🌟", "First prestige with at least 10 points"),
    ("killionaire", "Command+Killionaire", "💰", "Earned 1,000,000 points in all"),
    ("afkIrl", "AFK IRL", "🛌", "Came back after 12 hours or more"),
    ("insufficientFunds", "Insufficient Funds, Sufficient Enthusiasm", "💳", "Tried 20 times to buy without enough points"),
    ("whoNeedsIdle", "Who Needs Idle?", "🙅", "Earned 250,000 points with at most 1 point per second"),
    ("silentMaxxing", "Silent Maxxing", "🤫", "Bought at least 50 levels with Buy Max"),
    ("holdTheClicker", "Its a feature, not a bug.", "🖱️", "180 clicks within 30 seconds"),
    ("milestoneTrifecta", "Milestone Trifecta", "🎯", "Level 25 in all three trees"),
    ("optimizerOnline", "Optimizer Online", "🧠", "AI Optimizer reached level 20"),
    ("timeBender", "Time Bender", "⏱️", "Earned while away with Faster Tick"),
    ("costEngineer", "Cost Engineer", "🏷️", "Upgrades cost at least 25% less"),
];

pub fn achievement(id: &str) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    ACHIEVEMENTS.iter().find(|(known, ..)| *known == id)
}

/// At most two decimals below a thousand, then K, M and B.
pub fn short(number: f64) -> String {
    match number {
        n if n >= 1e15 => format!("{n:.2e}"),
        n if n >= 1e9 => format!("{:.1}B", n / 1e9),
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e3 => format!("{:.1}K", n / 1e3),
        n if n.is_nan() => "0".into(),
        n => {
            let text = format!("{n:.2}");
            text.strip_suffix(".00").map(str::to_owned).unwrap_or(text)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unlocked {
    pub unlocked: bool,
    pub unlocked_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prestige {
    pub level: u32,
    pub total_earned: f64,
    pub prestige_points: f64,
    pub lifetime_earned: f64,
    pub upgrades: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub bulk_buy_enabled: bool,
    pub auto_click_enabled: bool,
    pub offline_progress_enabled: bool,
    pub lucky_toasts_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { bulk_buy_enabled: false, auto_click_enabled: false, offline_progress_enabled: false, lucky_toasts_enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Game {
    pub currency: f64,
    pub click_value: f64,
    /// Points per second.
    pub idle_rate: f64,
    /// Milliseconds since 1970.
    pub last_update: i64,
    pub upgrades: BTreeMap<String, u32>,
    pub milestone_bonuses: BTreeMap<String, f64>,
    pub achievements: BTreeMap<String, Unlocked>,
    pub prestige: Prestige,
    pub settings: Settings,
}

impl Default for Game {
    fn default() -> Self {
        Self {
            currency: 0.0,
            click_value: 1.0,
            idle_rate: 0.0,
            last_update: 0,
            upgrades: BTreeMap::new(),
            milestone_bonuses: BTreeMap::new(),
            achievements: BTreeMap::new(),
            prestige: Prestige::default(),
            settings: Settings::default(),
        }
    }
}

/// What counts only while the game is open.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    clicks: Vec<i64>,
    lucky: u32,
    refused: u32,
    combo: u32,
}

impl Run {
    pub fn multiplier(&self) -> f64 {
        f64::from((1 + self.combo / 10).min(3))
    }
}

/// What happened, for the message to the player.
#[derive(Debug, Default, PartialEq)]
pub struct News {
    pub unlocked: Vec<&'static str>,
    pub lucky: Option<f64>,
}

impl Game {
    pub fn new(now: i64) -> Self {
        Self { last_update: now, ..Self::default() }
    }

    pub fn level(&self, id: &str) -> u32 {
        self.upgrades.get(id).copied().unwrap_or(0)
    }

    pub fn perk(&self, id: &str) -> u32 {
        self.prestige.upgrades.get(id).copied().unwrap_or(0)
    }

    pub fn bonus(&self, id: &str) -> f64 {
        self.milestone_bonuses.get(id).copied().unwrap_or(1.0)
    }

    pub fn effect(&self, upgrade: &Upgrade) -> f64 {
        upgrade.effect(self.level(upgrade.id), self.bonus(upgrade.id))
    }

    /// The part of the price that is left after all discounts.
    pub fn discount(&self) -> f64 {
        let mut factor = (1.0 - 0.02 * f64::from(self.perk("frugalShopper"))).max(0.01);
        if let Some(pro) = Upgrade::find("raycastProMode").filter(|pro| self.level(pro.id) > 0) {
            factor *= (1.0 - self.effect(pro)).max(0.01);
        }
        factor
    }

    pub fn price(&self, upgrade: &Upgrade, level: u32) -> f64 {
        (upgrade.cost(level) * self.discount()).ceil()
    }

    pub fn lucky_chance(&self) -> f64 {
        match self.level("luckyCommands") {
            0 => 0.0,
            level => 0.01 + f64::from(level - 1) * 0.0001,
        }
    }

    pub fn buys_in_bulk(&self) -> bool {
        self.settings.bulk_buy_enabled || self.perk("bulkBuyerPro") > 0
    }

    /// Works out the value of a click and the income from everything owned.
    pub fn derive(&mut self) {
        let (mut click, mut idle, mut all, mut auto) = (1.0, 0.0, 1.0, 0.0);
        for (id, level) in &self.upgrades {
            let Some(upgrade) = Upgrade::find(id) else { continue };
            let effect = self.effect(upgrade);
            match (upgrade.tree, upgrade.id) {
                (Tree::Active, _) => click += effect,
                (Tree::Idle, _) => idle += effect,
                (_, "autoClickDaemon") => auto = f64::from(*level) * self.bonus(id),
                // These two do not change what is earned.
                (_, "raycastProMode" | "luckyCommands") => {}
                (_, "aiOptimizer") => all *= effect.max(1.0),
                _ => all *= 1.0 + effect,
            }
        }
        let perk = |id: &str| f64::from(self.perk(id));
        all *= (1.0 + perk("empoweredLegacy")) * 10f64.powf(perk("infinityEngine")) * (1.0 + f64::from(self.prestige.level) * 0.1);
        let speed = if self.perk("fasterTick") > 0 { 2.0 } else { 1.0 };
        let click = ((click + perk("clickApprentice")) * all).max(1.0);
        self.idle_rate = finite((idle + 0.1 * perk("idleApprentice")) * all * speed + click * auto);
        self.click_value = finite(click);
    }

    fn earn(&mut self, points: f64) {
        for sum in [&mut self.currency, &mut self.prestige.total_earned, &mut self.prestige.lifetime_earned] {
            *sum = finite(*sum + points);
        }
    }

    fn unlock(&mut self, now: i64, news: &mut News, id: &'static str, reached: bool) {
        if reached && !self.achievements.contains_key(id) {
            self.achievements.insert(id.into(), Unlocked { unlocked: true, unlocked_at: now });
            news.unlocked.push(id);
        }
    }

    /// Income since the last call. Time away counts half.
    pub fn pass(&mut self, now: i64, run: &mut Run) -> News {
        let mut news = News::default();
        let gone = now.saturating_sub(self.last_update);
        if self.last_update <= 0 || gone <= 0 {
            // A new game, or the clock was set back.
            self.last_update = now;
            return news;
        }
        let away = gone > AWAY;
        let gain = self.idle_rate * gone as f64 / 1000.0 * if away { 0.5 } else { 1.0 };
        self.earn(gain);
        self.last_update = now;
        if run.clicks.last().is_none_or(|last| now - last > COMBO_ENDS) {
            run.combo = 0;
        }
        if away && gain > 0.0 {
            self.unlock(now, &mut news, "afkIrl", gone >= 43_200_000);
            self.unlock(now, &mut news, "timeBender", self.perk("fasterTick") > 0);
        }
        news
    }

    /// One click. `luck` is a random number from 0 up to 1. Returns the points earned.
    pub fn click(&mut self, now: i64, run: &mut Run, luck: f64) -> (f64, News) {
        let mut news = News::default();
        run.combo = run.combo.saturating_add(1);
        run.clicks.push(now);
        run.clicks.retain(|time| now - time <= 30_000);
        let mut points = self.click_value;
        if luck < self.lucky_chance() {
            let times = 10.0 * self.bonus("luckyCommands");
            points *= times;
            run.lucky += 1;
            news.lucky = Some(times);
        }
        points = finite(points * run.multiplier());
        self.earn(points);
        let lifetime = self.prestige.lifetime_earned;
        self.unlock(now, &mut news, "helloRaycast", lifetime >= 1_000.0);
        self.unlock(now, &mut news, "killionaire", lifetime >= 1_000_000.0);
        self.unlock(now, &mut news, "holdTheClicker", run.clicks.len() >= 180);
        self.unlock(now, &mut news, "goldenHour", run.lucky >= 5);
        self.unlock(now, &mut news, "whoNeedsIdle", lifetime >= 250_000.0 && self.idle_rate <= 1.0);
        (points, news)
    }

    /// How many levels the points are enough for, and what they cost together. The discount is the
    /// one before the purchase, as in the original.
    pub fn affordable(&self, upgrade: &Upgrade, most: u32) -> (u32, f64) {
        let level = self.level(upgrade.id);
        let (mut bought, mut paid) = (0, 0.0);
        while bought < most {
            let price = self.price(upgrade, level + bought);
            if self.currency < paid + price {
                break;
            }
            paid += price;
            bought += 1;
        }
        (bought, paid)
    }

    /// Buys one level, or with `max` as many as the points are enough for. Returns how many.
    pub fn buy(&mut self, now: i64, run: &mut Run, upgrade: &Upgrade, max: bool) -> (u32, News) {
        let mut news = News::default();
        let (bought, paid) = self.affordable(upgrade, if max { 5000 } else { 1 });
        if bought == 0 {
            run.refused += u32::from(!max);
            self.unlock(now, &mut news, "insufficientFunds", run.refused >= 20);
            return (0, news);
        }
        let level = self.level(upgrade.id) + bought;
        self.currency -= paid;
        self.upgrades.insert(upgrade.id.into(), level);
        self.milestone_bonuses.insert(upgrade.id.into(), upgrade.bonus(level));
        self.derive();
        let owned: Vec<(Tree, u32)> = UPGRADES.iter().map(|upgrade| (upgrade.tree, self.level(upgrade.id))).collect();
        let highest = |tree: Tree| owned.iter().filter(|(t, _)| *t == tree).map(|(_, level)| *level).max().unwrap_or(0);
        let peaks = TREES.iter().filter(|(tree, ..)| highest(*tree) >= 25).count();
        let total = |tree: Tree| owned.iter().filter(|(t, _)| *t == tree).map(|(_, level)| u64::from(*level)).sum::<u64>();
        let even = TREES.iter().all(|(tree, ..)| total(*tree) >= 25);
        let reached = [
            ("bulkSend", max && bought >= 10 && self.buys_in_bulk()),
            ("silentMaxxing", max && bought >= 50),
            ("optimizerOnline", self.level("aiOptimizer") >= 20),
            ("costEngineer", 1.0 - self.discount() >= 0.25),
            ("shortcutSavant", self.level("shortcutMaestro") >= 10),
            ("daemonWrangler", self.level("backgroundDaemon") >= 5 || self.idle_rate >= 10.0),
            ("cronCommandant", self.level("cronJobArmy") >= 10 || self.idle_rate >= 100.0),
            ("twinPeaks", peaks >= 2),
            ("synergyOnline", even),
            ("milestoneTrifecta", peaks == 3),
        ];
        for (id, reached) in reached {
            self.unlock(now, &mut news, id, reached);
        }
        (bought, news)
    }

    /// The prestige points for starting again now.
    pub fn points_waiting(&self) -> f64 {
        (self.prestige.total_earned / PRESTIGE_DIVISOR).sqrt().floor()
    }

    /// Starts again with what prestige gives. Returns the points gained, 0 when it is too early.
    pub fn start_again(&mut self, now: i64) -> (f64, News) {
        let mut news = News::default();
        let gained = self.points_waiting();
        if gained < 1.0 {
            return (0.0, news);
        }
        let first = self.prestige.level == 0;
        let gift = self.perk("secondWind");
        let mut next = Self::new(now);
        next.currency = 50.0 * f64::from(self.perk("quickStart"));
        if gift > 0 {
            next.upgrades = UPGRADES.iter().map(|upgrade| (upgrade.id.into(), gift)).collect();
            next.milestone_bonuses = UPGRADES.iter().map(|upgrade| (upgrade.id.into(), upgrade.bonus(gift))).collect();
        }
        next.achievements = std::mem::take(&mut self.achievements);
        next.prestige = std::mem::take(&mut self.prestige);
        next.prestige.level = next.prestige.level.saturating_add(1);
        next.prestige.prestige_points = finite(next.prestige.prestige_points + gained);
        next.prestige.total_earned = 0.0;
        next.derive();
        next.unlock(now, &mut news, "freshStartPro", first && gained >= 10.0);
        *self = next;
        (gained, news)
    }

    /// Buys one level of a perk, or says why not.
    pub fn buy_perk(&mut self, perk: &Perk) -> Result<u32, String> {
        let level = self.perk(perk.id);
        if self.prestige.level < perk.unlock {
            return Err(format!("{} unlocks at prestige {}", perk.name, perk.unlock));
        }
        if level >= perk.top {
            return Err(format!("{} is already at its highest level", perk.name));
        }
        let missing = perk.cost(level) - self.prestige.prestige_points;
        if missing > 0.0 {
            return Err(format!("You need {} more prestige points", short(missing)));
        }
        self.prestige.prestige_points -= perk.cost(level);
        self.prestige.upgrades.insert(perk.id.into(), level + 1);
        match perk.id {
            "bulkBuyerPro" => self.settings.bulk_buy_enabled = true,
            "fasterTick" => self.settings.offline_progress_enabled = true,
            _ => {}
        }
        self.derive();
        Ok(level + 1)
    }
}

/// JSON has no infinity, and a saved game must stay readable.
fn finite(number: f64) -> f64 {
    if number.is_nan() { 0.0 } else { number.clamp(0.0, 1e300) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9 * b.abs().max(1.0)
    }

    fn with(levels: &[(&str, u32)]) -> Game {
        let mut game = Game::new(1);
        for (id, level) in levels {
            game.upgrades.insert((*id).into(), *level);
            game.milestone_bonuses.insert((*id).into(), Upgrade::find(id).unwrap().bonus(*level));
        }
        game.derive();
        game
    }

    #[test]
    fn upgrades_cost_and_give_what_they_should() {
        let novice = Upgrade::find("homeRowNovice").unwrap();
        assert_eq!([0, 1, 2, 10].map(|level| novice.cost(level)), [10.0, 12.0, 14.0, 41.0]);
        assert!(near(with(&[("homeRowNovice", 1)]).click_value, 1.11));
        // Level 10 doubles: 1 + 0.1 * 11 * 2.
        assert!(near(with(&[("homeRowNovice", 10)]).click_value, 3.2));
        assert!(near(with(&[("cronJobArmy", 2)]).idle_rate, 30.0));
        assert!(near(with(&[("hypertyping", 10)]).click_value, 1.0 + 10.0 * 40.0 * 3.0));
        // The clicker adds one click per second and level.
        assert!(near(with(&[("autoClickDaemon", 3)]).idle_rate, 3.0));
        let doubled = with(&[("aiOptimizer", 1), ("cronJobArmy", 2)]);
        assert!(near(doubled.idle_rate, 60.0) && near(doubled.click_value, 2.0));
        assert!(near(with(&[("aiOptimizer", 2)]).click_value, 2.1));
        assert!(near(with(&[("optimizeStartup", 1)]).click_value, 1.105));
        assert!(near(with(&[("raycastProMode", 1)]).discount(), 0.93));
        assert!(near(with(&[("luckyCommands", 11)]).lucky_chance(), 0.011));
    }

    #[test]
    fn clicks_build_a_combo_and_can_be_lucky() {
        let (mut game, mut run) = (Game::new(1), Run::default());
        game.derive();
        for _ in 0..9 {
            assert_eq!(game.click(1000, &mut run, 0.0).0, 1.0);
        }
        // The tenth click in a row counts twice, the twentieth three times, and never more.
        assert_eq!(game.click(1000, &mut run, 0.0).0, 2.0);
        for _ in 0..30 {
            game.click(1000, &mut run, 0.0);
        }
        assert_eq!(game.click(1000, &mut run, 0.0).0, 3.0);
        game.pass(5000, &mut run);
        assert_eq!(run.multiplier(), 1.0);
        let mut game = with(&[("luckyCommands", 1)]);
        assert_eq!(game.click(5001, &mut run, 0.009).1.lucky, Some(10.0));
        assert_eq!(game.click(5001, &mut run, 0.011).1.lucky, None);
        let mut run = Run::default();
        let unlocked = (0..180).map(|n| game.click(10_000 + n * 160, &mut run, 0.5).1.unlocked).collect::<Vec<_>>();
        assert!(unlocked[179].contains(&"holdTheClicker") && unlocked[..179].iter().all(|u| !u.contains(&"holdTheClicker")));
    }

    #[test]
    fn time_away_counts_half() {
        let (mut game, mut run) = (with(&[("cronJobArmy", 2)]), Run::default());
        game.pass(1001, &mut run);
        assert!(near(game.currency, 30.0));
        let news = game.pass(1001 + 43_200_000, &mut run);
        assert!(near(game.currency, 30.0 + 30.0 * 43_200.0 / 2.0));
        assert_eq!(news.unlocked, ["afkIrl"]);
        let before = game.currency;
        // The clock was set back.
        game.pass(500, &mut run);
        assert_eq!((game.currency, game.last_update), (before, 500));
        let mut new = Game::default();
        new.idle_rate = 5.0;
        new.pass(1_700_000_000_000, &mut run);
        assert_eq!(new.currency, 0.0);
    }

    #[test]
    fn buying_takes_the_price_and_unlocks() {
        let (mut game, mut run) = (Game::new(1), Run::default());
        let novice = Upgrade::find("homeRowNovice").unwrap();
        for _ in 0..19 {
            assert_eq!(game.buy(2, &mut run, novice, false), (0, News::default()));
        }
        assert_eq!(game.buy(2, &mut run, novice, false).1.unlocked, ["insufficientFunds"]);
        game.currency = 23.0;
        assert_eq!(game.buy(2, &mut run, novice, false).0, 1);
        assert_eq!((game.currency, game.level("homeRowNovice")), (13.0, 1));
        game.currency = 26.0;
        // 12 + 14.
        assert_eq!((game.buy(2, &mut run, novice, true).0, game.currency), (2, 0.0));
        game.currency = 1e12;
        let (bought, news) = game.buy(2, &mut run, novice, true);
        assert!(bought >= 50 && news.unlocked.contains(&"silentMaxxing") && !news.unlocked.contains(&"bulkSend"));
        assert!(near(game.bonus("homeRowNovice"), 30.0) || near(game.bonus("homeRowNovice"), 40.0));
        let mut game = with(&[("cronJobArmy", 25), ("hypertyping", 25), ("aiOptimizer", 24)]);
        game.currency = 1e12;
        let news = game.buy(2, &mut run, Upgrade::find("aiOptimizer").unwrap(), false).1;
        assert_eq!(news.unlocked, ["optimizerOnline", "daemonWrangler", "cronCommandant", "twinPeaks", "synergyOnline", "milestoneTrifecta"]);
    }

    #[test]
    fn prestige_starts_again_and_keeps_what_it_should() {
        let mut game = with(&[("homeRowNovice", 5)]);
        game.prestige.total_earned = 499_999.0;
        assert_eq!(game.start_again(5).0, 0.0);
        assert_eq!(game.level("homeRowNovice"), 5);
        game.prestige.total_earned = 50_000_000.0;
        game.currency = 7.0;
        let (gained, news) = game.start_again(5);
        assert_eq!((gained, news.unlocked), (10.0, vec!["freshStartPro"]));
        assert_eq!((game.currency, game.level("homeRowNovice"), game.prestige.level), (0.0, 0, 1));
        assert!(near(game.click_value, 1.1));
        assert_eq!(game.buy_perk(Perk::find("empoweredLegacy").unwrap()), Ok(1));
        assert!(near(game.click_value, 2.2) && near(game.prestige.prestige_points, 9.0));
        assert!(game.buy_perk(Perk::find("secondWind").unwrap()).unwrap_err().contains("prestige 8"));
        game.prestige.level = 8;
        assert!(game.buy_perk(Perk::find("secondWind").unwrap()).unwrap_err().contains("6 more"));
        game.prestige.prestige_points = 25.0;
        game.buy_perk(Perk::find("secondWind").unwrap()).unwrap();
        game.buy_perk(Perk::find("bulkBuyerPro").unwrap()).unwrap();
        assert!(game.buy_perk(Perk::find("bulkBuyerPro").unwrap()).unwrap_err().contains("highest"));
        assert!(game.buys_in_bulk());
        game.prestige.total_earned = 2e6;
        assert_eq!(game.start_again(6).0, 2.0);
        assert!(UPGRADES.iter().all(|upgrade| game.level(upgrade.id) == 1));
    }

    #[test]
    fn saved_games_of_the_original_are_read() {
        let saved = json!({"currency": 12.5, "clickValue": 1.11, "idleRate": 0, "lastUpdate": 1_700_000_000_000i64, "upgrades": {"homeRowNovice": 1},
            "milestoneBonuses": {"homeRowNovice": 1}, "achievements": {"helloRaycast": {"unlocked": true, "unlockedAt": 1}},
            "prestige": {"level": 2, "totalEarned": 5, "prestigePoints": 3, "lifetimeEarned": 9, "upgrades": {"quickStart": 1}},
            "settings": {"bulkBuyEnabled": false, "autoClickEnabled": false, "offlineProgressEnabled": false, "luckyToastsEnabled": false}});
        let game: Game = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!((game.currency, game.level("homeRowNovice"), game.perk("quickStart")), (12.5, 1, 1));
        let again: Game = serde_json::from_value(serde_json::to_value(&game).unwrap()).unwrap();
        assert_eq!(again, game);
        assert!(serde_json::from_value::<Game>(json!({"prestige": {"level": 1}})).unwrap().settings.lucky_toasts_enabled);
    }

    #[test]
    fn huge_numbers_stay_numbers() {
        let mut game = with(&[("serverCluster", 4000), ("hypertyping", 4000)]);
        game.earn(f64::INFINITY);
        game.earn(1e300);
        assert!(serde_json::from_value::<Game>(serde_json::to_value(&game).unwrap()).is_ok());
        assert_eq!([0.0, 0.126, 5.0, 1234.0, 2.5e6, 3e9, 1e18].map(short), ["0", "0.13", "5", "1.2K", "2.5M", "3.0B", "1.00e18"]);
    }
}
