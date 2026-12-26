//! Anime on MyAnimeList: search, details, and the list of what the user watches.
use crate::{
    kit::{self, md, show, text, After, App, Fact, Fault, Row, View},
    signin::{Provider, Session},
};
use chrono::{Datelike, Local};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const API: &str = "https://api.myanimelist.net/v2";
const PAGE: usize = 30;
const FIELDS: &str = "id,title,main_picture,alternative_titles,start_date,end_date,synopsis,mean,rank,popularity,num_list_users,num_scoring_users,media_type,status,genres,my_list_status,num_episodes,start_season,broadcast,source,average_episode_duration,studios";

static MYANIMELIST: Provider = Provider {
    service: "MyAnimeList",
    authorize: "https://myanimelist.net/v1/oauth2/authorize",
    token: "https://myanimelist.net/v1/oauth2/token",
    scope: Some("write:users"),
    proof: true,
    secret_needed: false,
    register: ("Register an Application", "https://myanimelist.net/apiconfig"),
};

/// The parts of a title that are kept, checked for their kind.
fn kept(node: &Value) -> Option<Value> {
    let picture = |size: &str| kit::picture(&node["main_picture"][size]);
    let names = |list: &Value| kit::array(list).iter().map(|entry| show(&entry["name"])).filter(|name| !name.is_empty()).take(30).collect::<Vec<_>>();
    Some(json!({
        "id": node["id"].as_u64()?,
        "title": show(&node["title"]),
        "small": picture("medium").or_else(|| picture("large")),
        "large": picture("large").or_else(|| picture("medium")),
        "ja": show(&node["alternative_titles"]["ja"]),
        "en": show(&node["alternative_titles"]["en"]),
        "synopsis": ui::bounded(text(node, "synopsis"), 8000),
        "from": show(&node["start_date"]), "to": show(&node["end_date"]),
        "mean": node["mean"].as_f64(), "rank": node["rank"].as_u64(), "popularity": node["popularity"].as_u64(),
        "members": node["num_list_users"].as_u64(), "scorers": node["num_scoring_users"].as_u64(),
        "type": show(&node["media_type"]), "status": show(&node["status"]), "source": show(&node["source"]),
        "genres": names(&node["genres"]), "studios": names(&node["studios"]),
        "episodes": node["num_episodes"].as_u64().unwrap_or(0),
        "season": show(&node["start_season"]["season"]), "year": node["start_season"]["year"].as_u64(),
        "day": show(&node["broadcast"]["day_of_the_week"]), "time": show(&node["broadcast"]["start_time"]),
        "seconds": node["average_episode_duration"].as_u64(),
        "mine": show(&node["my_list_status"]["status"]),
        "watched": node["my_list_status"]["num_episodes_watched"].as_u64().unwrap_or(0),
    }))
}

fn titles(answer: &Value) -> Result<Vec<Value>, Fault> {
    let rows = kit::rows(answer, "data", "MyAnimeList")?;
    Ok(rows.iter().filter_map(|row| kept(&row["node"])).take(200).collect())
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn or_dash(value: String) -> String {
    if value.is_empty() { "-".into() } else { value }
}

fn kind(raw: &str) -> String {
    match raw {
        "tv" => "TV Series".into(),
        "movie" => "Movie".into(),
        "tv_special" => "TV Special".into(),
        "ova" => "OVA".into(),
        "ona" => "ONA".into(),
        other => or_dash(capital(other)),
    }
}

fn status(raw: &str) -> String {
    match raw {
        "watching" => "Watching".into(),
        "plan_to_watch" => "Plan to Watch".into(),
        "completed" => "Completed".into(),
        "on_hold" => "On Hold".into(),
        "dropped" => "Dropped".into(),
        "finished_airing" => "Finished Airing".into(),
        "currently_airing" => "Currently Airing".into(),
        "not_yet_aired" => "Not Yet Aired".into(),
        other => or_dash(capital(&other.replace('_', " "))),
    }
}

fn number(value: &Value, before: &str) -> String {
    value.as_u64().filter(|n| *n > 0).map_or("-".into(), |n| format!("{before}{}", kit::grouped(n)))
}

fn first_year(anime: &Value) -> String {
    or_dash(text(anime, "from").chars().take(4).collect())
}

fn page_of(anime: &Value) -> String {
    format!("https://myanimelist.net/anime/{}", show(&anime["id"]))
}

fn story(anime: &Value) -> String {
    let picture = anime["large"].as_str().map(|url| format!("![]({})\n\n", kit::bracket(url))).unwrap_or_default();
    format!("## {}\n\n{picture}{}", md(&anime["title"]), ui::escape_markdown(text(anime, "synopsis")))
}

fn names(list: &Value) -> Vec<String> {
    kit::array(list).iter().map(show).collect()
}

/// "12 / 24", or "12 / -" while nobody knows how many there will be.
fn progress(anime: &Value) -> String {
    format!("{} / {}", show(&anime["watched"]), number(&anime["episodes"], ""))
}

/// The panel beside a list.
fn short_facts(anime: &Value) -> Vec<Fact> {
    let english = text(anime, "en");
    vec![
        Fact::Label("English Title", if english.is_empty() { text(anime, "title") } else { english }.to_owned()),
        Fact::Label("Type", kind(text(anime, "type"))),
        Fact::Label("Episodes", number(&anime["episodes"], "")),
        Fact::Label("Score", anime["mean"].as_f64().map_or("-".into(), |mean| mean.to_string())),
        Fact::Label("Ranked", number(&anime["rank"], "#")),
        Fact::Label("Year", first_year(anime)),
        Fact::Label("Status", status(text(anime, "status"))),
        Fact::Label("Aired From", or_dash(text(anime, "from").into())),
        Fact::Label("Aired To", or_dash(text(anime, "to").into())),
        Fact::Label("Studios", or_dash(names(&anime["studios"]).join(", "))),
        Fact::Tags("Genres", names(&anime["genres"])),
    ]
}

/// The panel of the page of one title.
fn all_facts(anime: &Value) -> Vec<Fact> {
    let score = anime["mean"].as_f64().map_or("-".into(), |mean| format!("{mean} (scored by {} users)", number(&anime["scorers"], "")));
    let premiered = anime["year"].as_u64().map_or("-".into(), |year| format!("{} {year}", capital(text(anime, "season"))));
    let (day, time) = (text(anime, "day"), text(anime, "time"));
    let broadcast = match (day, time) {
        ("", _) => "-".into(),
        (day, "") => format!("{}s", capital(day)),
        (day, time) => format!("{}s at {time} (JST)", capital(day)),
    };
    let duration = anime["seconds"].as_u64().filter(|s| *s > 0).map_or("-".into(), |seconds| format!("{} min. per ep.", seconds / 60));
    vec![
        Fact::Label("Score", score),
        Fact::Label("Ranked", number(&anime["rank"], "#")),
        Fact::Label("Popularity", number(&anime["popularity"], "#")),
        Fact::Label("Members", number(&anime["members"], "")),
        Fact::Line,
        Fact::Label("Type", kind(text(anime, "type"))),
        Fact::Label("Episodes", number(&anime["episodes"], "")),
        Fact::Label("Status", status(text(anime, "status"))),
        Fact::Label("Aired From", or_dash(text(anime, "from").into())),
        Fact::Label("Aired To", or_dash(text(anime, "to").into())),
        Fact::Label("Premiered", premiered),
        Fact::Label("Broadcast", broadcast),
        Fact::Label("Duration", duration),
        Fact::Label("Source", or_dash(capital(&text(anime, "source").replace('_', " ")))),
        Fact::Line,
        Fact::Label("Studios", or_dash(names(&anime["studios"]).join(", "))),
        Fact::Tags("Genres", names(&anime["genres"])),
    ]
}

/// What to send after `watched` episodes of a title with `all` episodes, 0 when nobody knows yet.
fn watched_form(watched: u64, all: u64) -> Vec<(String, String)> {
    let status = if all > 0 && watched >= all { "completed" } else { "watching" };
    vec![("num_watched_episodes".into(), watched.to_string()), ("status".into(), status.into())]
}

struct Anime;

async fn session<'a>(ctx: &'a ExtensionContext, preferences: &'a Value) -> Result<Session<'a>, Fault> {
    Session::open(ctx, &MYANIMELIST, preferences).await?.ok_or_else(|| Fault::titled("Signed Out", "Refresh to sign in again."))
}

fn entry(anime: &Value) -> String {
    format!("{API}/anime/{}/my_list_status", show(&anime["id"]))
}

async fn put(ctx: &ExtensionContext, payload: &Value, anime: &Value, form: Vec<(String, String)>) -> Result<(), Fault> {
    let mut session = session(ctx, &payload["preferences"]).await?;
    session.change(|token| Request::new(Method::PUT, entry(anime)).body(Body::Form(form.clone())).bearer(token)).await?;
    Ok(())
}

fn told(anime: &Value, watched: u64) -> String {
    format!("{} now has {watched} episodes watched", kit::cut(text(anime, "title"), 80))
}

impl Anime {
    async fn search(&self, ctx: &ExtensionContext, preferences: &Value, screen: &mut Value) -> Result<(), Fault> {
        let id = MYANIMELIST.id(preferences)?;
        let query = text(screen, "query").to_owned();
        let nsfw = if preferences["hide_nsfw"] == false { "true" } else { "false" };
        let mut session = Session::open(ctx, &MYANIMELIST, preferences).await?;
        let mut wanted = vec![("limit", "30"), ("nsfw", nsfw), ("fields", FIELDS)];
        let now = Local::now();
        let season = ["winter", "spring", "summer", "fall"].get(now.month0() as usize / 3).copied().unwrap_or("fall");
        let base = match (query.is_empty(), session.is_some()) {
            (false, _) => {
                wanted.push(("q", &query));
                format!("{API}/anime")
            }
            (true, true) => format!("{API}/anime/suggestions"),
            (true, false) => format!("{API}/anime/season/{}/{season}", now.year()),
        };
        let url = kit::address(&base, &wanted);
        let answer = match session.as_mut() {
            Some(session) => session.read(|token| Request::get(&url).bearer(token)).await,
            None => kit::judge(&kit::read(|| Request::get(&url).header("X-MAL-CLIENT-ID", id)).await?, "MyAnimeList").map_err(|fault| match fault.status {
                400 | 401 if query.chars().count() >= 3 || query.is_empty() => {
                    let (label, url) = MYANIMELIST.register;
                    Fault::setup("Client ID Not Accepted", "MyAnimeList does not know this client ID. Compare the one in the settings with your application.").link(label, url)
                }
                _ => fault,
            }),
        };
        let answer = match answer {
            Err(fault) if fault.status == 400 && (1..3).contains(&query.chars().count()) => return Err(Fault::titled("Keep Typing", "MyAnimeList needs at least three characters.")),
            answer => answer?,
        };
        screen["rows"] = json!(titles(&answer)?);
        Ok(())
    }

    async fn watchlist(&self, ctx: &ExtensionContext, preferences: &Value, screen: &mut Value) -> Result<(), Fault> {
        MYANIMELIST.id(preferences)?;
        let Some(mut session) = Session::open(ctx, &MYANIMELIST, preferences).await? else {
            return MYANIMELIST.ask_user(ctx, preferences, screen).await;
        };
        let appending = screen["appending"] == true;
        let offset = if appending { screen["offset"].as_u64().unwrap_or(0) } else { 0 };
        let nsfw = if preferences["hide_nsfw"] == false { "true" } else { "false" };
        let (mut rows, mut more) = (if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] }, false);
        let (limit, start) = (PAGE.to_string(), offset.to_string());
        for state in ["watching", "plan_to_watch"] {
            let query = [("status", state), ("limit", limit.as_str()), ("offset", start.as_str()), ("nsfw", nsfw), ("fields", FIELDS)];
            let url = kit::address(&format!("{API}/users/@me/animelist"), &query);
            let answer = session.read(|token| Request::get(&url).bearer(token)).await?;
            more |= answer["paging"]["next"].is_string();
            for mut anime in titles(&answer)? {
                // The list moves when something in it changes between two pages.
                if rows.iter().all(|row| row["id"] != anime["id"]) {
                    anime["mine"] = json!(state);
                    rows.push(anime);
                }
            }
        }
        screen["rows"] = json!(rows);
        screen["offset"] = json!(offset + PAGE as u64);
        screen["more"] = json!(more);
        Ok(())
    }

    fn actions(screen: &Value, anime: &Value, view: &mut View) -> Vec<String> {
        let (grid, own) = (screen["grid"] == true, screen["kind"] == "watchlist");
        let page = page_of(anime);
        let mut ids = vec![view.action("Open in Browser", "open", page.as_str())];
        if !grid {
            ids.push(view.action("Toggle Detailed View", "details", Value::Null));
        }
        ids.push(view.action("View Full Details", "push", json!({"kind": "anime", "anime": anime})));
        ids.push(view.action(if grid { "Switch to List View" } else { "Switch to Grid View" }, "grid", Value::Null));
        kit::shortcut(view, &["cmd", "shift"], "enter");
        if own || !text(anime, "mine").is_empty() {
            ids.push(view.action("Remove from Watchlist", "remove", anime.clone()));
        } else {
            ids.push(view.action("Add to Watchlist", "add", anime.clone()));
        }
        kit::shortcut(view, &["cmd"], "f");
        if own {
            ids.push(view.action("Increment Episodes Watched", "increment", anime.clone()));
            kit::shortcut(view, &["cmd"], "e");
            ids.push(view.action("Set Episodes Watched", "push", json!({"kind": "episodes", "anime": anime})));
            kit::shortcut(view, &["cmd", "shift"], "e");
        }
        ids.push(kit::copy(view, "Copy Link", &page, "Copied link"));
        if !text(anime, "ja").is_empty() {
            ids.push(kit::copy(view, "Copy Original Title", text(anime, "title"), "Copied title"));
        }
        if !text(anime, "en").is_empty() {
            ids.push(kit::copy(view, "Copy English Title", text(anime, "en"), "Copied title"));
        }
        ids
    }

    fn row(screen: &Value, anime: &Value, view: &mut View) -> Value {
        let (own, details) = (screen["kind"] == "watchlist", screen["details"] == true);
        let actions = Self::actions(screen, anime, view);
        let (id, title) = (show(&anime["id"]), text(anime, "title"));
        let score = anime["mean"].as_f64().map_or("-".into(), |mean| mean.to_string());
        if screen["grid"] == true {
            let under = if own { format!("{}, {}", status(text(anime, "mine")), progress(anime)) } else { format!("{score}/10") };
            let picture = anime["large"].as_str().map_or(kit::icon("🎬", ""), |url| json!(url));
            return kit::tile(&id, title, &under, picture, actions);
        }
        let extras = match (own, details) {
            (true, true) => vec![progress(anime)],
            (true, false) => vec![status(text(anime, "mine")), progress(anime)],
            (false, true) => vec![],
            (false, false) => vec![score],
        };
        let subtitle = if details || own { String::new() } else { format!("({}) {}", first_year(anime), kit::cut(&ui::clean_line(text(anime, "synopsis"), 1000), 80)) };
        let icon = anime["small"].as_str().map_or(kit::icon("🎬", ""), |url| json!({"source": url}));
        let mut row = Row { id: &id, title, subtitle: &subtitle, icon, extras, actions }.build();
        if details {
            kit::aside(&mut row, &story(anime), short_facts(anime));
        }
        row
    }
}

impl App for Anime {
    fn home(&self, command: &str, payload: &Value) -> Value {
        let layout = text(&payload["preferences"], "view");
        let own = command == "manage-watchlist";
        json!({
            "kind": if own { "watchlist" } else { "search" }, "search": if own { "here" } else { "remote" },
            "grid": layout == "grid", "details": layout == "list-detailed",
        })
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let preferences = &payload["preferences"];
        match text(screen, "kind") {
            "search" => self.search(ctx, preferences, screen).await,
            "watchlist" => {
                screen["signin"] = Value::Null;
                self.watchlist(ctx, preferences, screen).await
            }
            "signin" => MYANIMELIST.ask_user(ctx, preferences, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["signin"].is_string() {
            return MYANIMELIST.draw(screen, view);
        }
        let anime = &screen["anime"];
        match text(screen, "kind") {
            "anime" => {
                let open = view.action("Open in Browser", "open", page_of(anime));
                return (text(anime, "title").into(), kit::detail(&story(anime), all_facts(anime), vec![open]));
            }
            "episodes" => {
                let save = view.submit("Submit", "episodes", anime.clone());
                let field = kit::field("TextField", "episodes", "Episodes Watched", screen, json!(show(&anime["watched"])), json!({"placeholder": "12", "required": true}));
                return (text(anime, "title").into(), kit::form(vec![field], vec![save]));
            }
            _ => {}
        }
        let own = screen["kind"] == "watchlist";
        let query = text(screen, "query");
        let fitting = |anime: &&Value| !own || kit::matches(query, &format!("{} {} {}", text(anime, "title"), text(anime, "en"), text(anime, "ja")));
        let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().filter(fitting).take(600).map(|anime| Self::row(screen, anime, view)).collect();
        if rows.is_empty() {
            let mut ids = vec![kit::refresh(view)];
            let (title, message) = match (own, query.is_empty()) {
                (true, true) => ("Nothing on Your Watchlist", "Search for an anime and add it to your watchlist."),
                _ => ("No Results Found", "Try a different search term."),
            };
            if own {
                ids.push(view.action("Sign Out of MyAnimeList", "signout", Value::Null));
            }
            rows.push(kit::nothing(screen, title, message, &ids));
        }
        let more = own && screen["more"] == true;
        let mut props = kit::props(screen, if own { "Search your watchlist..." } else { "Search anime..." }, more);
        if screen["grid"] == true {
            props = kit::also(kit::also(kit::also(props, "columns", 5), "aspectRatio", "2/3"), "fit", "fill");
        } else {
            props = kit::also(props, "isShowingDetail", screen["details"] == true);
        }
        if own {
            let ids = [kit::refresh(view), view.action("Sign Out of MyAnimeList", "signout", Value::Null)];
            props = kit::also(props, "actionIds", json!(ids));
        }
        (if own { "Watchlist" } else { "Search Animes" }.into(), kit::collection(screen, rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let preferences = &payload["preferences"];
        match verb {
            "signin-open" => return MYANIMELIST.begin(ctx, preferences, screen).await.map(|()| After::Redraw),
            "signin-finish" => {
                MYANIMELIST.finish(ctx, payload, screen).await?;
                let said = "Signed in to MyAnimeList".to_owned();
                return Ok(if screen["kind"] == "signin" { After::Done(said) } else { After::Changed(said) });
            }
            "signout" => {
                MYANIMELIST.sign_out(ctx).await?;
                return Ok(After::Changed("Signed out".into()));
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                return Ok(After::Redraw);
            }
            "grid" => {
                screen["grid"] = json!(screen["grid"] != true);
                return Ok(After::Redraw);
            }
            _ => {}
        }
        if Session::open(ctx, &MYANIMELIST, preferences).await?.is_none() {
            return Ok(After::Push(json!({"kind": "signin"})));
        }
        let title = kit::cut(text(&data, "title"), 100);
        let all = data["episodes"].as_u64().unwrap_or(0);
        match verb {
            "add" => {
                let form = vec![("status".into(), "plan_to_watch".into()), ("num_watched_episodes".into(), "0".into())];
                put(ctx, payload, &data, form).await?;
                Ok(After::Changed("Added to Watchlist".into()))
            }
            "remove" => {
                if !kit::confirm(ctx, &format!("Remove {title} from your watchlist?"), "Its status and the episodes you watched will be lost.", "Remove").await? {
                    return Ok(After::Stay);
                }
                let mut session = session(ctx, preferences).await?;
                session.change(|token| Request::new(Method::DELETE, entry(&data)).bearer(token)).await?;
                Ok(After::Changed("Removed from Watchlist".into()))
            }
            "increment" => {
                // Another device may have counted meanwhile.
                let mut session = session(ctx, preferences).await?;
                let url = kit::address(&format!("{API}/anime/{}", show(&data["id"])), &[("fields", "my_list_status,num_episodes")]);
                let now = session.read(|token| Request::get(&url).bearer(token)).await?;
                let watched = now["my_list_status"]["num_episodes_watched"].as_u64().unwrap_or(0);
                let all = now["num_episodes"].as_u64().unwrap_or(all);
                if all > 0 && watched >= all {
                    return Err(Fault::titled("Nothing Left", format!("All {all} episodes are already marked as watched.")));
                }
                let next = watched.saturating_add(1);
                put(ctx, payload, &data, watched_form(next, all)).await?;
                Ok(After::Changed(told(&data, next)))
            }
            "episodes" => {
                let typed = text(&payload["formValues"], "episodes").trim();
                let number = Some(typed).filter(|typed| !typed.is_empty() && typed.bytes().all(|b| b.is_ascii_digit())).and_then(|typed| typed.parse::<u64>().ok());
                let error = match number {
                    None => "Type a whole number".to_owned(),
                    Some(number) if number > 100_000 || all > 0 && number > all => format!("This title has only {all} episodes"),
                    Some(number) => {
                        put(ctx, payload, &data, watched_form(number, all)).await?;
                        return Ok(After::Done(told(&data, number)));
                    }
                };
                Err(kit::invalid(screen, payload, &[("episodes", error)]))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Anime, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_survives_missing_and_wrong_parts() {
        assert!(kept(&json!({"title": "x"})).is_none() && kept(&Value::Null).is_none());
        for node in [json!({"id": 1}), json!({"id": 1, "genres": 5, "main_picture": "x", "mean": "9", "start_season": [], "title": 7})] {
            let anime = kept(&node).unwrap();
            assert!(anime["large"].is_null() && anime["mean"].is_null());
            assert_eq!(all_facts(&anime).len(), 17);
            assert_eq!(short_facts(&anime).len(), 11);
            assert_eq!((first_year(&anime), progress(&anime)), ("-".into(), "0 / -".into()));
        }
        let anime = kept(&json!({"id": 1, "main_picture": {"medium": "http://a.example/1.jpg", "large": "https://a.example/2.jpg"}})).unwrap();
        assert_eq!(anime["small"], "https://a.example/2.jpg");
    }

    #[test]
    fn words_for_codes() {
        assert_eq!(["tv", "ova", "music", ""].map(kind), ["TV Series", "OVA", "Music", "-"]);
        assert_eq!(["plan_to_watch", "currently_airing", "odd_one", ""].map(status), ["Plan to Watch", "Currently Airing", "Odd one", "-"]);
        assert_eq!((number(&json!(1234), "#"), number(&json!(0), "#"), number(&Value::Null, "")), ("#1,234".into(), "-".into(), "-".into()));
        assert_eq!(capital("ёж"), "Ёж");
    }

    #[test]
    fn a_title_is_complete_only_when_its_length_is_known() {
        let sent = |watched, all| watched_form(watched, all).into_iter().map(|(_, value)| value).collect::<Vec<_>>();
        assert_eq!(sent(11, 12), ["11", "watching"]);
        assert_eq!(sent(12, 12), ["12", "completed"]);
        assert_eq!(sent(12, 0), ["12", "watching"]);
    }
}
