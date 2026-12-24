//! Live cricket scores and news from the public feeds of ESPNcricinfo.
use crate::{feed::{self, Entry}, shared::{self, Board, Row, ACTION, PAGE, REFRESH, RUN}, tray::{self, Menu, Source}};
use serde_json::{json, Value};
use std::{sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const SCORES: &str = "https://static.cricinfo.com/rss/livescores.xml";
const NEWS: &str = "https://www.espncricinfo.com/rss/content/story/feeds/0.xml";
const PANE: &str = "cricket-news-details";
/// Entries of the menu. The app takes at most 128, including the ones below the matches.
const MENU_ROWS: usize = 60;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "scores-menu-bar" {
        return if op == RUN { tray::enable::<Scores>(ctx, &json!({})).await } else { Ok(sdk::unchanged()) };
    }
    let news = command == "news";
    let draw = if news { draw_news } else { draw_scores };
    match op {
        RUN => *state = json!({"pane": news && shared::recall(ctx, PANE).await == true}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb == "pane" => {
                state["pane"] = data.clone();
                shared::remember(ctx, PANE, data).await;
                return Ok(draw(state));
            }
            Some((verb, data)) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    if news {
        shared::load_feed(state, NEWS).await?;
    } else {
        shared::keep(state, scores().await.map(Value::from))?;
    }
    Ok(draw(state))
}

/// The matches of the feed, with the state of play where the site gives it.
async fn scores() -> Result<Vec<Value>, String> {
    let entries = feed::load(SCORES, 2 * 1024 * 1024).await?;
    let started = Instant::now();
    let mut matches = vec![];
    for entry in entries.iter().take(PAGE) {
        let detail = if started.elapsed() < Duration::from_secs(6) { details(&entry.guid).await } else { None };
        matches.push(game(entry, detail.as_ref()));
    }
    Ok(matches)
}

/// More about one match. The site refuses this address to many programs. After one refusal it is
/// not asked again until the extension restarts, and the title of the match has to do.
async fn details(guid: &str) -> Option<Value> {
    static REFUSED: AtomicBool = AtomicBool::new(false);
    let digits: String = guid.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() || REFUSED.load(Ordering::Relaxed) {
        return None;
    }
    let url = format!("https://www.espncricinfo.com/matches/engine/match/{digits}.json");
    let reply = Request::get(url).timeout(4).send().await.ok()?;
    if matches!(reply.status, 401 | 403) {
        REFUSED.store(true, Ordering::Relaxed);
    }
    reply.success().ok()?.json().ok()
}

fn game(entry: &Entry, detail: Option<&Value>) -> Value {
    let title = entry.title.replace(" *", "*");
    let known = detail.and_then(state_of_play);
    let (summary, icon) = known.unwrap_or_else(|| (from_title(&title), String::new()));
    json!({"title": title, "link": entry.link, "summary": summary, "icon": icon})
}

/// The score of the current innings, or what the match waits for, and the badge of the batting side.
fn state_of_play(detail: &Value) -> Option<(String, String)> {
    let summary = ui::text(&detail["match"], "current_summary");
    if summary.is_empty() {
        let status = ui::clean_line(ui::text(&detail["live"], "status"), 300);
        return (!status.is_empty()).then(|| (status, String::new()));
    }
    let text = summary.split_once('(').map_or(summary, |(_, rest)| rest.trim_end().trim_end_matches(')'));
    let batting = shared::id(&detail["live"]["innings"]["batting_team_id"]);
    let team = shared::list(&detail["team"]).iter().find(|team| shared::id(&team["team_id"]) == batting);
    let logo = team.map(|team| ui::text(team, "logo_image_path")).filter(|path| path.starts_with('/')).unwrap_or_default();
    let icon = if logo.is_empty() { String::new() } else { format!("https://p.imgci.com{}", ui::bounded(logo, 500)) };
    Some((ui::clean_line(text, 300), icon))
}

/// The feed marks the side that is batting with an asterisk: `Bengal 424/8* v Keralam`.
fn from_title(title: &str) -> String {
    let batting = title.split(" v ").find(|side| side.trim_end().ends_with('*'));
    let named = batting.map(|side| {
        let words = side.split_whitespace().take_while(|word| !word.starts_with(|c: char| c.is_ascii_digit()));
        words.collect::<Vec<_>>().join(" ").trim_end_matches('*').to_owned()
    });
    match named.filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} batting"),
        None if title.contains(|c: char| c.is_ascii_digit()) => String::new(),
        None => "No score yet".into(),
    }
}

fn draw_scores(state: &mut Value) -> Value {
    let mut view = View::default();
    let matches = state["data"].take();
    let children = if let Some(reason) = state["error"].as_str() {
        vec![shared::failed(&mut view, "Could not load the scores", reason)]
    } else if shared::list(&matches).is_empty() {
        let ids = [shared::refresh(&mut view)];
        vec![ui::empty("List.EmptyView", "No matches", "Nobody is playing right now.", &ids)]
    } else {
        let again = shared::refresh(&mut view);
        let mut rows = vec![];
        for (index, game) in shared::list(&matches).iter().enumerate() {
            let mut ids = shared::link_ids(&mut view, ui::text(game, "link"));
            ids.push(again.clone());
            let icon = if ui::text(game, "icon").is_empty() { "🏏" } else { ui::text(game, "icon") };
            rows.push(Row::new(format!("m{index}"), icon, ui::text(game, "title")).subtitle(ui::text(game, "summary")).actions(ids));
        }
        rows
    };
    state["data"] = matches;
    view.finish(state, "Cricket Scores", ui::node("List", json!({"searchBarPlaceholder": "Filter by team"}), children))
}

fn draw_news(state: &mut Value) -> Value {
    let look = Board {
        title: "Cricket News",
        placeholder: "Filter news",
        icon: "🏏",
        failed: "Could not load the cricket news",
        empty: ("No news", "The news feed is empty right now."),
        pane: Some(state["pane"] == true),
        ..Board::default()
    };
    shared::feed_board(state, View::default(), look)
}

pub struct Scores;

impl Source for Scores {
    const KEY: &'static str = "scores-menu-bar";
    const NAME: &'static str = "Cricket Scores";
    const EVERY: Duration = Duration::from_secs(60);
    const PRIVATE: bool = false;
    const SETTINGS: bool = false;

    async fn build(_: &Value) -> Result<Menu, String> {
        let matches = scores().await?;
        let mut menu = Menu::named(&match matches.first() {
            Some(first) => format!("{} ({} in all)", ui::text(first, "title"), matches.len()),
            None => "No cricket matches right now".into(),
        });
        if matches.is_empty() {
            menu.label("No matches right now");
        }
        for game in matches.iter().take(MENU_ROWS) {
            let (title, summary) = (ui::text(game, "title"), ui::text(game, "summary"));
            let line = if summary.is_empty() { title.to_owned() } else { format!("{title} – {summary}") };
            match ui::text(game, "link") {
                "" => menu.label(&line),
                link => menu.action(&line, json!({"open": link})),
            }
        }
        menu.separator();
        menu.command("Show All Scores", "index");
        menu.command("Show News", "news");
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, _: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, ui::text(data, "open")).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_tell_who_bats() {
        assert_eq!(from_title("Bengal 424/8* v Keralam"), "Bengal batting");
        assert_eq!(from_title("Team A 100 & 3/1  v New Zealand 200/3*"), "New Zealand batting");
        assert_eq!(from_title("A 100 v B 90"), "");
        assert_eq!(from_title("Индия v Пакистан 🎉"), "No score yet");
        assert_eq!(from_title("*"), "No score yet");
    }

    #[test]
    fn details_win_over_the_title() {
        let detail = json!({"match": {"current_summary": "IND 120/3 (20.1 ov, Kohli 50*)"},
            "live": {"status": "x", "innings": {"batting_team_id": 6}},
            "team": [{"team_id": "2", "logo_image_path": "/no"}, {"team_id": "6", "logo_image_path": "/db/6.png"}]});
        assert_eq!(state_of_play(&detail), Some(("20.1 ov, Kohli 50*".into(), "https://p.imgci.com/db/6.png".into())));
        let waiting = json!({"match": {"current_summary": ""}, "live": {"status": "Starts at 9"}});
        assert_eq!(state_of_play(&waiting), Some(("Starts at 9".into(), String::new())));
        assert_eq!(state_of_play(&json!("🎉")), None);
        let odd = json!({"match": {"current_summary": "Без скобок"}, "team": 3});
        assert_eq!(state_of_play(&odd), Some(("Без скобок".into(), String::new())));
    }
}
