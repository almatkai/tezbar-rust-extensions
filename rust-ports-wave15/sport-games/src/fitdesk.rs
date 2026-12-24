//! FitDesk: one short exercise at a time, a history of them, and a reminder in the tray.
use crate::shared::{self, int, list, Step};
use chrono::{Datelike, Days, Local, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

/// Milliseconds in a second and in a minute. The protocol tests cannot wait for real ones.
const SECOND: i64 = if cfg!(feature = "fixture-network") { 20 } else { 1000 };
const MINUTE: i64 = if cfg!(feature = "fixture-network") { 10 } else { 60_000 };
const PREPARE: i64 = 10;
const KEEP: usize = 2000;
/// Store with the finished exercises.
const HISTORY: &str = "history";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Amount {
    Reps(i64),
    Seconds(i64),
}
use Amount::{Reps, Seconds};

impl Amount {
    fn text(self) -> String {
        match self {
            Reps(n) => shared::count(n.max(0) as usize, "rep"),
            Seconds(n) => shared::count(n.max(0) as usize, "second"),
        }
    }
}

struct Exercise {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    amount: Amount,
    how: &'static str,
    tip: &'static str,
}

const GROUPS: [(&str, &str); 5] =
    [("upper", "Upper Body"), ("core", "Core"), ("lower", "Lower Body"), ("cardio", "Cardio"), ("full-body", "Full Body")];

const fn exercise(
    group: &'static str,
    id: &'static str,
    name: &'static str,
    amount: Amount,
    how: &'static str,
    tip: &'static str,
) -> Exercise {
    Exercise { id, name, group, amount, how, tip }
}

const EXERCISES: [Exercise; 24] = [
    exercise("upper", "pushups", "Push-ups", Reps(15), "Place your hands under your shoulders and lower your chest towards the floor, then press up.", "Hold head, hips and heels in one line."),
    exercise("upper", "incline-pushups", "Incline Push-ups", Reps(15), "Lean with straight arms on a steady desk or bench. Bend your elbows until your chest is near the edge, then press away.", "Check first that the furniture cannot slide."),
    exercise("upper", "tricep-dips", "Tricep Dips", Reps(12), "Sit on the edge of a steady chair, put your hands next to your hips and slide forward. Lower yourself and press up again.", "Point the elbows backwards. Do not use a chair with wheels."),
    exercise("upper", "diamond-pushups", "Diamond Push-ups", Reps(10), "Put your hands together below your chest so that thumbs and index fingers touch. Lower yourself and press up.", "Go down on your knees if your form slips."),
    exercise("upper", "wide-pushups", "Wide Push-ups", Reps(12), "Set your hands clearly wider than your shoulders. Lower your chest and press up.", "Stop before your shoulders feel pinched."),
    exercise("core", "plank", "Plank", Seconds(45), "Rest on your forearms and toes with a straight body, and hold.", "Breathe evenly and do not let your hips sink."),
    exercise("core", "crunches", "Crunches", Reps(20), "Lie on your back with bent knees. Curl your shoulders off the floor, then lower them slowly.", "Do not pull on your neck with your hands."),
    exercise("core", "mountain-climbers", "Mountain Climbers", Seconds(30), "Start with straight arms as for a push-up. Bring one knee forward after the other in a quick rhythm.", "Shoulders stay above the hands."),
    exercise("core", "side-plank", "Side Plank", Seconds(30), "Lie on one side, prop yourself on the forearm and lift your hips. Change sides halfway.", "Press the hips up, not back."),
    exercise("core", "leg-raises", "Leg Raises", Reps(15), "Lie on your back and lift both legs until they point up. Lower them without touching the floor.", "Press your lower back down. Bend the knees to make it easier."),
    exercise("core", "russian-twists", "Russian Twists", Reps(20), "Sit with bent knees, lean back a little and turn your upper body from side to side.", "Turn from the ribs, not only with the arms."),
    exercise("lower", "squats", "Squats", Reps(20), "Stand with feet as wide as your shoulders. Sit back and down, then stand up.", "Keep your heels on the floor."),
    exercise("lower", "lunges", "Lunges", Reps(12), "Take a big step forward and lower the back knee towards the floor. Push back and change legs.", "The front knee stays above the foot."),
    exercise("lower", "wall-sit", "Wall Sit", Seconds(45), "Lean with your back against a wall and slide down until your thighs are level. Hold.", "Do not rest your hands on your legs."),
    exercise("lower", "calf-raises", "Calf Raises", Reps(20), "Stand tall, rise onto your toes, pause and come down slowly.", "Hold on to the desk if you lose balance."),
    exercise("lower", "glute-bridges", "Glute Bridges", Reps(15), "Lie on your back with bent knees and feet on the floor. Lift your hips, pause and lower them.", "Push through the heels."),
    exercise("lower", "jump-squats", "Jump Squats", Reps(12), "Go down into a squat, jump up and land softly in the next squat.", "Leave out the jump when your knees hurt."),
    exercise("cardio", "jumping-jacks", "Jumping Jacks", Seconds(45), "Jump your feet apart while your arms go up, then jump back together.", "Land on the front of your feet."),
    exercise("cardio", "high-knees", "High Knees", Seconds(30), "Run on the spot and lift your knees to the height of your hips.", "Swing your arms along."),
    exercise("cardio", "butt-kicks", "Butt Kicks", Seconds(30), "Run on the spot and bring your heels up behind you.", "Your knees point to the floor."),
    exercise("full-body", "burpees", "Burpees", Reps(8), "Squat, put your hands down, jump your feet back, do a push-up, jump forward again and leap up.", "Choose an even pace instead of a fast start."),
    exercise("full-body", "burpees-no-pushup", "Burpees Without Push-up", Reps(10), "Squat, put your hands down, jump your feet back and forward again, then leap up.", "Step instead of jumping for a quiet version."),
    exercise("full-body", "squat-to-press", "Squat to Press", Reps(15), "Squat with your hands at your shoulders. Stand up and stretch your arms overhead.", "Two full water bottles make it harder."),
    exercise("full-body", "inchworms", "Inchworms", Reps(8), "Bend forward, walk your hands out until your body is straight, then walk them back and stand up.", "Bend your knees as much as you need."),
];

fn find(id: &str) -> Option<&'static Exercise> {
    EXERCISES.iter().find(|exercise| exercise.id == id)
}

fn group_name(id: &str) -> &'static str {
    GROUPS.iter().find(|(group, _)| *group == id).map_or("Other", |(_, name)| name)
}

/// Any exercise except the one just seen.
fn pick(not: &str) -> &'static Exercise {
    let mut bytes = [0u8; 4];
    // Without random numbers the clock is good enough to choose an exercise.
    let number = match getrandom::fill(&mut bytes) {
        Ok(()) => u32::from_le_bytes(bytes) as usize,
        Err(_) => Utc::now().timestamp_subsec_micros() as usize,
    };
    let others: Vec<&Exercise> = EXERCISES.iter().filter(|exercise| exercise.id != not).collect();
    others[number % others.len()]
}

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

// ---- History ----

/// The finished exercises, oldest first: day and exercise.
fn finished(store: &Value) -> Vec<(NaiveDate, &'static Exercise)> {
    let entry = |entry: &Value| {
        let time = Local.timestamp_millis_opt(int(&entry["at"])?).single()?;
        Some((time.date_naive(), find(ui::text(entry, "id"))?))
    };
    list(&store["done"]).iter().filter_map(entry).collect()
}

async fn record(ctx: &ExtensionContext, exercise: &'static Exercise) -> Result<(), String> {
    let entry = json!({"id": exercise.id, "at": now()});
    sdk::update_store(ctx, HISTORY, move |store| {
        let mut done = list(&store["done"]).to_vec();
        done.push(entry);
        let extra = done.len().saturating_sub(KEEP);
        done.drain(..extra);
        store["done"] = json!(done);
        Ok(())
    })
    .await?;
    Ok(())
}

#[derive(Debug, PartialEq)]
struct Totals {
    today: usize,
    week: usize,
    month: usize,
    all: usize,
    streak: usize,
}

/// Days in a row with an exercise. A day that has only begun does not break the row.
fn streak(days: &BTreeSet<NaiveDate>, today: NaiveDate) -> usize {
    let start = if days.contains(&today) { Some(today) } else { today.pred_opt() };
    std::iter::successors(start, |day| day.pred_opt()).take_while(|day| days.contains(day)).count()
}

fn totals(done: &[(NaiveDate, &'static Exercise)], today: NaiveDate) -> Totals {
    let sunday = today.checked_sub_days(Days::new(today.weekday().num_days_from_sunday().into())).unwrap_or(today);
    let since = |start: NaiveDate| done.iter().filter(|(day, _)| (start..=today).contains(day)).count();
    Totals {
        today: since(today),
        week: since(sunday),
        month: since(today.with_day(1).unwrap_or(today)),
        all: done.len(),
        streak: streak(&done.iter().map(|(day, _)| *day).collect(), today),
    }
}

async fn statistics(ctx: &ExtensionContext, state: &mut Value) -> Result<Value, String> {
    let store = sdk::read_store(ctx, HISTORY).await?;
    let done = finished(&store);
    let today = shared::today();
    let mut view = ui::View::default();
    if done.is_empty() {
        let actions = [view.action("Refresh", "refresh", Value::Null)];
        return Ok(shared::notice(state, view, "Statistics", "No exercise finished yet. Open Start Workout to do the first one.", &actions, None));
    }
    let sum = totals(&done, today);
    let clear = view.action("Clear History", "clear", Value::Null);
    let actions = [view.action("Refresh", "refresh", Value::Null), clear];
    let row = |id: &str, title: &str, value: String| shared::row(id, title, "", "", &[value], &actions);
    let times = |number: usize| shared::count(number, "exercise");
    let overview = vec![
        row("today", "Today", times(sum.today)),
        row("week", "This Week", times(sum.week)),
        row("month", "This Month", times(sum.month)),
        row("all", "In Total", times(sum.all)),
        row("streak", "Days in a Row", shared::count(sum.streak, "day")),
    ];
    let sunday = today.checked_sub_days(Days::new(today.weekday().num_days_from_sunday().into())).unwrap_or(today);
    let (mut reps, mut seconds) = (0, 0);
    for (_, exercise) in done.iter().filter(|(day, _)| (sunday..=today).contains(day)) {
        match exercise.amount {
            Reps(n) => reps += n,
            Seconds(n) => seconds += n,
        }
    }
    let effort = vec![
        row("reps", "Repetitions", Reps(reps).text()),
        row("time", "Timed Exercises", format!("{} min {} s", seconds / 60, seconds % 60)),
    ];
    let by_group = GROUPS
        .iter()
        .map(|(id, name)| row(&format!("group-{id}"), name, times(done.iter().filter(|(_, e)| e.group == *id).count())))
        .collect();
    let latest = done
        .iter()
        .rev()
        .take(5)
        .enumerate()
        .map(|(index, (date, exercise))| {
            let texts = [exercise.amount.text(), shared::day(*date, today)];
            shared::row(&format!("last-{index}"), exercise.name, group_name(exercise.group), "", &texts, &actions)
        })
        .collect();
    let sections = vec![
        ui::section("Overview", overview),
        ui::section("Effort This Week", effort),
        ui::section("By Body Part", by_group),
        ui::section("Latest", latest),
    ];
    Ok(shared::finish(state, view, "Statistics", ui::node("List", json!({"actionIds": actions}), sections)))
}

// ---- Exercises ----

fn instructions(exercise: &Exercise) -> String {
    format!("{}\n\n**Tip:** {}", exercise.how, exercise.tip)
}

fn facts(kind: &str, exercise: &Exercise) -> Vec<Value> {
    shared::labels(kind, &[("Body Part", group_name(exercise.group).to_owned()), ("Amount", exercise.amount.text())])
}

fn browse(state: &mut Value, screen: &Value) -> Value {
    let group = GROUPS.iter().map(|(id, _)| *id).find(|id| *id == ui::text(screen, "group")).unwrap_or("all");
    let mut view = ui::View::default();
    let mut options = shared::pairs(&[("all", "All Exercises")]);
    options.extend(shared::pairs(&GROUPS));
    let dropdown = shared::choice(&mut view, "Body Part", group, "group", None, &options);
    let mut sections = vec![];
    for (id, name) in GROUPS.iter().filter(|(id, _)| group == "all" || group == *id) {
        let rows = EXERCISES
            .iter()
            .filter(|exercise| exercise.group == *id)
            .map(|exercise| {
                let start = view.action("Start Exercise", "push", workout_screen(exercise.id));
                let row = shared::row(exercise.id, exercise.name, "", "", &[exercise.amount.text()], &[start]);
                shared::with_detail(row, &instructions(exercise), facts("List.Item.Detail", exercise))
            })
            .collect();
        sections.push(ui::section(name, rows));
    }
    let props = json!({"isShowingDetail": true, "searchBarAccessory": dropdown, "searchBarPlaceholder": "Search exercises"});
    shared::finish(state, view, "Exercises", ui::node("List", props, sections))
}

// ---- A workout ----
//
// The phases of a workout screen: ready, preparing (a short countdown), exercising, completed
// and summary. `until` is the end of a countdown; `done` lists the exercises of this session.

fn workout_screen(exercise: &str) -> Value {
    json!({"v": "workout", "exercise": exercise, "phase": "ready", "until": 0, "done": []})
}

fn seconds_left(screen: &Value, now: i64) -> i64 {
    let left = int(&screen["until"]).unwrap_or(0).saturating_sub(now).max(0);
    left / SECOND + i64::from(left % SECOND > 0)
}

fn bar(left: i64, all: i64) -> String {
    let filled = ((all - left).clamp(0, all) * 20 / all.max(1)) as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(20 - filled))
}

fn workout(state: &mut Value, screen: &Value) -> Value {
    let exercise = find(ui::text(screen, "exercise")).unwrap_or(&EXERCISES[0]);
    let done = list(&screen["done"]);
    let left = seconds_left(screen, now());
    let mut view = ui::View::default();
    let mut actions = vec![];
    let mut add = |title: &str, verb: &str| actions.push(view.action(title, verb, Value::Null));
    let end = if done.is_empty() { None } else { Some("End Session") };
    let (head, live) = match ui::text(screen, "phase") {
        "preparing" => {
            add("Start Now", "begin");
            add("Cancel", "ready");
            (format!("## Get ready: {left}\n\nNext: {}", exercise.amount.text()), true)
        }
        "exercising" => match exercise.amount {
            Seconds(all) => {
                add("Stop", "ready");
                (format!("## {left} s left\n\n`{}`", bar(left, all)), true)
            }
            Reps(_) => {
                add("Done", "done");
                add("Stop", "ready");
                (format!("## Do {}\n\nChoose Done when you have finished.", exercise.amount.text()), false)
            }
        },
        "completed" => {
            add("Continue with Another Exercise", "another");
            add("End Session", "end");
            (format!("## Finished: {}\n\n{} in this session.", exercise.amount.text(), shared::count(done.len(), "exercise")), false)
        }
        "summary" => {
            add("Start a New Session", "again");
            let lines: String = done
                .iter()
                .filter_map(|id| find(id.as_str()?))
                .map(|exercise| format!("- {}: {}\n", exercise.name, exercise.amount.text()))
                .collect();
            let markdown = format!("# Session finished\n\nYou did {}.\n\n{lines}", shared::count(done.len(), "exercise"));
            return shared::finish(state, view, "Workout", shared::detail(&markdown, &actions, vec![]));
        }
        _ => {
            add("Start", "prepare");
            add("Choose Another Exercise", "another");
            if let Some(title) = end {
                add(title, "end");
            }
            (format!("## {}", exercise.amount.text()), false)
        }
    };
    let markdown = format!("# {}\n\n{head}\n\n{}", exercise.name, instructions(exercise));
    let root = shared::detail(&markdown, &actions, facts("Detail", exercise));
    shared::finish_live(state, view, "Workout", root, live)
}

/// Moves a workout on. `verb` is an action, or "tick" for the automatic refresh.
/// True when the exercise has just been finished.
fn advance(state: &mut Value, verb: &str, now: i64) -> bool {
    let screen = shared::top(state);
    let Some(exercise) = find(ui::text(&screen, "exercise")) else { return false };
    let phase = ui::text(&screen, "phase");
    let over = seconds_left(&screen, now) == 0;
    let change = match (verb, phase) {
        ("prepare", "ready") => json!({"phase": "preparing", "until": now + PREPARE * SECOND}),
        ("begin", "preparing") | ("tick", "preparing") if verb == "begin" || over => match exercise.amount {
            Seconds(all) => json!({"phase": "exercising", "until": now + all * SECOND}),
            Reps(_) => json!({"phase": "exercising", "until": 0}),
        },
        ("done", "exercising") | ("tick", "exercising") if verb == "done" || over && matches!(exercise.amount, Seconds(_)) => {
            let mut done = list(&screen["done"]).to_vec();
            done.push(json!(exercise.id));
            shared::change_top(state, &json!({"phase": "completed", "done": done}));
            return true;
        }
        ("ready", "preparing" | "exercising") => json!({"phase": "ready"}),
        ("another", "ready" | "completed") => json!({"phase": "ready", "exercise": pick(exercise.id).id}),
        ("end", "ready" | "completed") => json!({"phase": "summary"}),
        ("again", "summary") => json!({"phase": "ready", "exercise": pick(exercise.id).id, "done": []}),
        _ => return false,
    };
    shared::change_top(state, &change);
    false
}

// ---- Reminder ----

/// Command name, tray resource and background lease key.
const REMINDER: &str = "exercise-reminder";
const CHECK_EVERY: Duration = Duration::from_millis(if cfg!(feature = "fixture-network") { 40 } else { 20_000 });

struct Reminder {
    active: bool,
    minutes: i64,
    /// What the tray shows now, to touch it only when something changes.
    shown: Value,
}

static TRAY: Mutex<Reminder> = Mutex::const_new(Reminder { active: false, minutes: 45, shown: Value::Null });

fn interval(value: &Value) -> i64 {
    int(value).filter(|minutes| [30, 45, 60, 90, 120].contains(minutes)).unwrap_or(45)
}

/// Minutes until the next reminder. An exercise counts as a break too. After a clock that was
/// set back the wait is never longer than one interval.
fn minutes_left(last: i64, minutes: i64, now: i64) -> i64 {
    let left = (last.saturating_add(minutes * MINUTE)).saturating_sub(now).clamp(0, minutes * MINUTE);
    left / MINUTE + i64::from(left % MINUTE > 0)
}

async fn save_reminder(ctx: &ExtensionContext, enabled: Option<bool>) -> Result<(), String> {
    let at = now();
    sdk::update_store(ctx, "reminder", move |store| {
        store["last"] = json!(at);
        if let Some(enabled) = enabled {
            store["enabled"] = json!(enabled);
        }
        Ok(())
    })
    .await?;
    Ok(())
}

impl Reminder {
    /// Brings the tray up to date, and says so when a break is due.
    async fn check(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let store = sdk::read_store(ctx, "reminder").await?;
        let history = sdk::read_store(ctx, HISTORY).await?;
        let enabled = store["enabled"] != false;
        let exercise = list(&history["done"]).last().and_then(|entry| int(&entry["at"])).unwrap_or(0);
        let last = int(&store["last"]).unwrap_or(0).max(exercise);
        let mut left = minutes_left(last, self.minutes, now());
        let sum = totals(&finished(&history), shared::today());
        if enabled && left == 0 {
            // Saved first: a notification that fails must not come back every few seconds.
            save_reminder(ctx, None).await?;
            left = self.minutes;
            let body = if sum.today == 0 {
                "Stand up for a short exercise.".to_owned()
            } else {
                format!("{} done today. Time for the next one.", shared::count(sum.today, "exercise"))
            };
            let _ = ctx.host("host.notifications.show", json!({"id": REMINDER, "title": "Exercise break", "body": body})).await;
        }
        let next = if enabled { format!("Next break in {left} min") } else { "Reminders are off".to_owned() };
        let item = json!({
            "resourceId": REMINDER,
            "title": "",
            "tooltip": format!("FitDesk: {next}"),
            "icon": "resources/icon.png",
            "items": [
                {"id": "next", "title": next, "enabled": false},
                {"id": "today", "title": format!("Today: {}", shared::count(sum.today, "exercise")), "enabled": false},
                {"id": "streak", "title": format!("In a row: {}", shared::count(sum.streak, "day")), "enabled": false},
                {"id": "line", "title": "", "kind": "separator"},
                {"id": "start", "title": "Start Exercise", "commandName": "start-workout"},
                {"id": "statistics", "title": "View Statistics", "commandName": "view-statistics"},
                {"id": "toggle", "title": "Remind Me", "checked": enabled},
                {"id": "remove", "title": "Remove from Tray"},
            ],
        });
        if self.shown != item {
            ui::checked(ctx.host("host.tray.set", item.clone()).await?, "Tezbar could not show the reminder")?;
            self.shown = item;
        }
        Ok(())
    }

    async fn activate(&mut self, ctx: &ExtensionContext, minutes: i64) -> Result<(), String> {
        self.minutes = minutes;
        self.shown = Value::Null;
        self.check(ctx).await?;
        let lease = json!({"key": REMINDER, "durable": true, "data": {"minutes": minutes}});
        if ctx.host("host.background.retain", lease).await.is_ok_and(|reply| reply["retained"] == true) {
            self.active = true;
            return Ok(());
        }
        // Without the lease no reminder would come: show nothing instead.
        let _ = ctx.host("host.tray.remove", json!({"resourceId": REMINDER})).await;
        self.active = false;
        Err("Tezbar could not keep the reminder running. Try again.".into())
    }

    async fn remove(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        let reply = ctx.host("host.background.release", json!({"key": REMINDER})).await?;
        if reply["retained"] != false {
            return Err("Tezbar could not stop the reminder. Try again.".into());
        }
        self.active = false;
        let reply = ctx.host("host.tray.remove", json!({"resourceId": REMINDER})).await?;
        ui::checked(reply, "Tezbar could not remove the reminder. Try again.")?;
        Ok(())
    }
}

/// Starts the check behind the reminder. It does nothing until `activate`.
pub fn start(ctx: &ExtensionContext) -> Result<(), String> {
    let background = ctx.clone();
    ctx.spawn(async move {
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            let mut tray = TRAY.lock().await;
            if tray.active {
                // After a failure the next check tries again.
                let _ = tray.check(&background).await;
            }
        }
    })
}

/// Tezbar restarted and hands back the lease.
pub async fn background_activate(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["key"] != REMINDER {
        return Err("Unknown background key".into());
    }
    TRAY.lock().await.activate(ctx, interval(&params["data"]["minutes"])).await?;
    Ok(json!(true))
}

pub async fn background_event(ctx: &ExtensionContext, params: &Value) -> CoreResult {
    if params["resourceId"] != REMINDER {
        return Err("Unknown tray resource".into());
    }
    let mut tray = TRAY.lock().await;
    match params["actionId"].as_str() {
        Some("toggle") => {
            let on = sdk::read_store(ctx, "reminder").await?["enabled"] != false;
            save_reminder(ctx, Some(!on)).await?;
            tray.check(ctx).await?;
        }
        Some("remove") => tray.remove(ctx).await?,
        _ => {}
    }
    Ok(json!(true))
}

async fn remind(ctx: &ExtensionContext, op: &str, payload: &Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    // The first break is one full interval away.
    save_reminder(ctx, Some(true)).await?;
    TRAY.lock().await.activate(ctx, interval(&payload["preferences"]["reminderInterval"])).await?;
    Ok(sdk::no_view(if cfg!(target_os = "macos") {
        "The exercise reminder is in the menu bar"
    } else {
        "The exercise reminder is in the system tray"
    }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "start-workout" => workout_screen(pick("").id),
        "browse-exercises" => json!({"v": "browse", "group": "all"}),
        "view-statistics" => json!({"v": "statistics"}),
        REMINDER => return remind(ctx, op, payload).await,
        _ => return Err("Unknown command".into()),
    };
    let verb = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { auto: true, .. } => "tick".to_owned(),
        Step::Show { .. } => String::new(),
        Step::Verb(verb, _) => verb,
    };
    let screen = shared::top(state);
    match screen["v"].as_str() {
        Some("workout") => {
            if advance(state, &verb, now()) {
                if let Some(exercise) = find(ui::text(&screen, "exercise")) {
                    record(ctx, exercise).await?;
                }
            }
            let screen = shared::top(state);
            Ok(workout(state, &screen))
        }
        Some("browse") => Ok(browse(state, &screen)),
        _ => {
            if verb == "clear" {
                let text = "All finished exercises and the row of days are deleted. This cannot be undone.";
                if !shared::confirm(ctx, "Clear the exercise history?", text, "Clear History").await? {
                    return Ok(sdk::unchanged());
                }
                sdk::update_store(ctx, HISTORY, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
            }
            statistics(ctx, state).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn every_exercise_is_complete() {
        let ids: BTreeSet<&str> = EXERCISES.iter().map(|exercise| exercise.id).collect();
        assert_eq!(ids.len(), EXERCISES.len());
        for exercise in &EXERCISES {
            assert_ne!(group_name(exercise.group), "Other", "{}", exercise.id);
            assert!(!exercise.how.is_empty() && !exercise.tip.is_empty());
        }
        for _ in 0..200 {
            assert_ne!(pick("plank").id, "plank");
        }
    }

    #[test]
    fn totals_follow_the_calendar() {
        let plank = find("plank").unwrap();
        // 24 December 2026 is a Thursday; its week began on Sunday the 20th.
        let today = date("2026-12-24");
        let days = ["2026-11-30", "2026-12-01", "2026-12-19", "2026-12-20", "2026-12-22", "2026-12-23", "2026-12-23"];
        let done: Vec<_> = days.iter().map(|day| (date(day), plank)).collect();
        assert_eq!(totals(&done, today), Totals { today: 0, week: 4, month: 6, all: 7, streak: 2 });
        assert_eq!(totals(&done, date("2026-12-25")).streak, 0);
        assert_eq!(totals(&[], today), Totals { today: 0, week: 0, month: 0, all: 0, streak: 0 });
        assert_eq!(streak(&BTreeSet::from([NaiveDate::MIN]), NaiveDate::MIN), 1);
    }

    #[test]
    fn damaged_history_is_skipped() {
        let store = json!({"done": [{"id": "plank", "at": 0}, {"id": "gone", "at": 0}, {"id": "plank"}, {"id": "plank", "at": i64::MAX}, "ж"]});
        assert_eq!(finished(&store).len(), 1);
        assert!(finished(&json!("broken")).is_empty());
    }

    #[test]
    fn a_timed_exercise_runs_by_itself() {
        let mut state = json!({"nav": [workout_screen("plank")]});
        assert!(!advance(&mut state, "tick", 0));
        assert_eq!(shared::top(&state)["phase"], "ready");
        advance(&mut state, "prepare", 0);
        advance(&mut state, "tick", 9 * SECOND);
        assert_eq!(shared::top(&state)["phase"], "preparing");
        advance(&mut state, "tick", 10 * SECOND);
        assert_eq!(seconds_left(&shared::top(&state), 10 * SECOND), 45);
        assert!(!advance(&mut state, "done-by-stale-action", 11 * SECOND));
        assert!(advance(&mut state, "tick", 55 * SECOND));
        assert!(!advance(&mut state, "tick", 56 * SECOND), "it must count once");
        assert_eq!((&shared::top(&state)["phase"], &shared::top(&state)["done"]), (&json!("completed"), &json!(["plank"])));
        advance(&mut state, "another", 0);
        assert_ne!(shared::top(&state)["exercise"], "plank");
        advance(&mut state, "end", 0);
        assert_eq!(shared::top(&state)["phase"], "summary");
    }

    #[test]
    fn repetitions_wait_for_the_person() {
        let mut state = json!({"nav": [workout_screen("squats")]});
        advance(&mut state, "prepare", 0);
        advance(&mut state, "begin", 1);
        assert!(!advance(&mut state, "tick", i64::MAX));
        assert!(advance(&mut state, "done", 2));
        assert!(!advance(&mut state, "done", 3));
    }

    #[test]
    fn countdowns_stay_in_range() {
        assert_eq!((bar(45, 45), bar(0, 45)), ("░".repeat(20), "█".repeat(20)));
        assert_eq!(bar(99, 0).chars().count(), 20);
        assert_eq!(minutes_left(0, 45, 0), 45);
        assert_eq!(minutes_left(0, 45, 44 * MINUTE + 1), 1);
        assert_eq!(minutes_left(0, 45, 90 * MINUTE), 0);
        assert_eq!(minutes_left(i64::MAX, 45, 0), 45);
        assert_eq!((interval(&json!("90")), interval(&json!("1")), interval(&Value::Null)), (90, 45, 45));
    }
}
