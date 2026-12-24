//! FotMob: teams, players, leagues and matches from the public pages of fotmob.com, and
//! favorites that stay on this computer.
//!
//! FotMob refuses apps that ask for its match calendar, so Match Day says so and searches
//! matches by team instead.
use crate::shared::{self, age, first, id, int, list, show, Phase, Step};
use chrono::{DateTime, Duration as Span, Utc};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "FotMob";
const SITE: &str = "https://www.fotmob.com";
const SUGGEST: &str = "https://apigw.fotmob.com/searchapi/suggest?lang=en";
const IMAGES: &str = "https://images.fotmob.com/image_resources";
const STORE: &str = "favorites";
const LIST_POLL: u64 = 60_000;
const MATCH_POLL: u64 = 30_000;
/// The pages carry everything the website shows, up to 2.2 MB when this was written.
const PAGE_LIMIT: usize = 12 * 1024 * 1024;
/// Every favorite is a page of its own.
const MAX_LOADED: usize = 12;
const AT_ONCE: usize = 3;
const MAX_FAVORITES: usize = 200;

/// Store key, singular, plural, page folder and picture folder of what can be a favorite.
struct Kind {
    store: &'static str,
    name: &'static str,
    plural: &'static str,
    folder: &'static str,
    image: &'static str,
    suggest: &'static str,
}

const TEAM: Kind = Kind {
    store: "favoriteTeams",
    name: "team",
    plural: "Teams",
    folder: "teams",
    image: "logo/teamlogo",
    suggest: "teamSuggest",
};
const PLAYER: Kind = Kind {
    store: "favoritePlayers",
    name: "player",
    plural: "Players",
    folder: "players",
    image: "playerimages",
    suggest: "squadMemberSuggest",
};
const LEAGUE: Kind = Kind {
    store: "favoriteLeagues",
    name: "league",
    plural: "Leagues",
    folder: "leagues",
    image: "logo/leaguelogo",
    suggest: "leagueSuggest",
};

fn kind_of(name: &str) -> &'static Kind {
    match name {
        "player" => &PLAYER,
        "league" => &LEAGUE,
        _ => &TEAM,
    }
}

impl Kind {
    fn image(&self, id: &str) -> String {
        format!("{IMAGES}/{}/{id}.png", self.image)
    }

    fn link(&self, id: &str) -> String {
        format!("{SITE}/{}/{id}", self.folder)
    }
}

// ---- Pages ----

fn pick(from: &Value, keys: &[&str]) -> Value {
    keys.iter().map(|key| ((*key).to_owned(), from[*key].clone())).collect::<serde_json::Map<_, _>>().into()
}

/// The table parts that are shown, without the home, away and form variants.
fn slim_tables(table: &Value) -> Value {
    let rows = |t: &Value| json!({"leagueName": t["leagueName"], "legend": t["legend"], "ongoing": t["ongoing"], "all": t["table"]["all"]});
    list(table)
        .iter()
        .flat_map(|entry| {
            let data = &entry["data"];
            match list(&data["tables"]) {
                [] => vec![rows(data)],
                groups => groups.iter().map(rows).collect(),
            }
        })
        .collect::<Vec<_>>()
        .into()
}

/// Takes the page data out of a page and keeps only what the screens use.
fn extract(folder: &str, id: &str, html: &[u8]) -> Result<Value, String> {
    let changed = || "FotMob's page has changed and cannot be read".to_owned();
    let text = std::str::from_utf8(html).map_err(|_| changed())?;
    let (_, after) = text.split_once("id=\"__NEXT_DATA__\"").ok_or_else(changed)?;
    let (_, after) = after.split_once('>').ok_or_else(changed)?;
    let (raw, _) = after.split_once("</script>").ok_or_else(changed)?;
    let mut page: Value = serde_json::from_str(raw).map_err(|_| changed())?;
    let props = page["props"]["pageProps"].take();
    let kept = match folder {
        "teams" => {
            let team = &props["fallback"][format!("team-{id}")];
            let overview = &team["overview"];
            let mut kept = pick(team, &["details", "squad", "transfers"]);
            kept["fixtures"] = team["fixtures"]["allFixtures"].clone();
            kept["overview"] = pick(overview, &["season", "venue", "topPlayers", "teamForm", "nextMatch", "lastMatch"]);
            kept["tables"] = slim_tables(&overview["table"]);
            kept
        }
        "leagues" => {
            let mut kept = pick(&props, &["details"]);
            let own = slim_tables(&props["table"]);
            kept["tables"] = if list(&own).is_empty() { slim_tables(&props["overview"]["table"]) } else { own };
            kept
        }
        "players" => props["data"].clone(),
        _ => {
            let content = &props["content"];
            let mut kept = pick(&props, &["general", "header"]);
            kept["info"] = content["matchFacts"]["infoBox"].clone();
            kept["events"] = content["matchFacts"]["events"]["events"].clone();
            kept["stats"] = content["stats"]["Periods"]["All"]["stats"].clone();
            kept["weather"] = content["weather"].clone();
            kept["formations"] = json!([content["lineup"]["homeTeam"]["formation"], content["lineup"]["awayTeam"]["formation"]]);
            kept
        }
    };
    let found = match folder {
        "players" => &kept["name"],
        "match" => &kept["general"]["matchId"],
        _ => &kept["details"]["name"],
    };
    if show(found).is_empty() {
        return Err("FotMob has nothing under this ID".into());
    }
    Ok(kept)
}

async fn page(folder: &'static str, id: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    let url = format!("{SITE}/{folder}/{id}");
    shared::cached(&url, max_age, async {
        // A short address leads to the one with the name in it.
        let request = web::Request::get(&url).follow().limit(PAGE_LIMIT).timeout(20);
        let reply = shared::send(SERVICE, request).await?;
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || extract(folder, &id, &reply.body))
            .await
            .map_err(|_| "FotMob's page could not be read")?
    })
    .await
}

/// Several pages, a few at a time, in the given order.
async fn pages(folder: &'static str, ids: &[String], max_age: Duration) -> Vec<Result<Arc<Value>, String>> {
    let mut out = Vec::with_capacity(ids.len());
    for group in ids.chunks(AT_ONCE) {
        let running: Vec<_> = group
            .iter()
            .cloned()
            .map(|id| tokio::spawn(async move { page(folder, &id, max_age).await }))
            .collect();
        for task in running {
            out.push(task.await.unwrap_or_else(|_| Err("FotMob's page could not be read".into())));
        }
    }
    out
}

struct Hit {
    id: String,
    name: String,
    data: Value,
}

/// Suggestions of one sort. Their text is "Name|id".
fn hits(found: &Value, kind: &str) -> Vec<Hit> {
    list(&found[kind])
        .iter()
        .flat_map(|group| list(&group["options"]))
        .filter_map(|option| {
            let text = show(&option["text"]);
            let (name, tail) = text.rsplit_once('|').unwrap_or((&text, ""));
            let id = digits(&first(&[show(&option["payload"]["id"]), tail.to_owned()]))?;
            Some(Hit { id, name: name.to_owned(), data: option["payload"].clone() })
        })
        .take(40)
        .collect()
}

async fn search(query: &str, fresh: bool) -> Result<Arc<Value>, String> {
    // A newer key press cancels this one.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let url = url::Url::parse_with_params(SUGGEST, [("term", query)]).map_err(|_| "That text cannot be searched")?;
    shared::get(SERVICE, url.as_str(), age(fresh)).await
}

fn digits(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (!raw.is_empty() && raw.len() <= 12 && raw.bytes().all(|b| b.is_ascii_digit())).then(|| raw.to_owned())
}

// ---- Favorites ----

async fn favorites(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, STORE).await.map_err(|_| "Your favorites could not be read".into())
}

fn is_favorite(store: &Value, kind: &Kind, key: &str) -> bool {
    list(&store[kind.store]).iter().any(|entry| id(&entry["id"]) == key)
}

/// Adds or removes one. Answers what it did.
async fn toggle(ctx: &ExtensionContext, data: Value) -> Result<String, String> {
    let kind = kind_of(ui::text(&data, "kind"));
    let key = digits(&show(&data["id"])).ok_or("That cannot be a favorite")?;
    let name = show(&data["name"]);
    let added = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let result = added.clone();
    let mut entry = data;
    entry["id"] = json!(key);
    if let Some(entry) = entry.as_object_mut() {
        entry.remove("kind");
    }
    sdk::update_store(ctx, STORE, move |store| {
        if !store[kind.store].is_array() {
            store[kind.store] = json!([]);
        }
        let Some(saved) = store[kind.store].as_array_mut() else { return Ok(()) };
        let before = saved.len();
        saved.retain(|old| id(&old["id"]) != key);
        if saved.len() == before {
            if before >= MAX_FAVORITES {
                return Err(format!("You can keep up to {MAX_FAVORITES} favorites of a kind"));
            }
            saved.push(entry);
            added.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    })
    .await?;
    let verb = if result.load(std::sync::atomic::Ordering::Relaxed) { "is now a favorite" } else { "is no longer a favorite" };
    Ok(format!("{} {verb}", first(&[name, format!("This {}", kind.name)])))
}

fn favorite_action(view: &mut ui::View, store: &Value, kind: &Kind, key: &str, name: &str, extra: Value) -> String {
    let title = if is_favorite(store, kind, key) { "Remove from Favorites" } else { "Add to Favorites" };
    let mut data = json!({"kind": kind.name, "id": key, "name": name});
    if let (Some(data), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
        data.extend(extra.clone());
    }
    view.action(title, "favorite", data)
}

/// A row that opens a team, player or league.
fn entity_row(view: &mut ui::View, store: &Value, kind: &Kind, hit: &Hit, note: &str, common: &[String]) -> Value {
    let (key, name) = (&hit.id, first(&[hit.name.clone(), "Unnamed".into()]));
    let extra = match kind.name {
        "team" => json!({"leagueId": id(&hit.data["leagueId"])}),
        "player" => json!({"isCoach": hit.data["isCoach"] == true}),
        _ => json!({"countryCode": show(&hit.data["countryCode"])}),
    };
    let title = match kind.name {
        "team" => "Show Team",
        "player" => "Show Player",
        _ => "Show Table",
    };
    let mut actions = vec![view.action(title, "push", json!({"v": kind.name, "id": key, "name": name}))];
    if kind.name == "team" {
        actions.push(view.action("Show Fixtures and Results", "push", json!({"v": "fixtures", "id": key, "name": name})));
    }
    actions.push(favorite_action(view, store, kind, key, &name, extra));
    actions.push(view.action("Open on FotMob", "open", kind.link(key)));
    actions.extend_from_slice(common);
    let star = if is_favorite(store, kind, key) { "★".into() } else { String::new() };
    shared::row(&format!("{}-{key}", kind.name), &name, note, &kind.image(key), &[star], &actions)
}

fn note(kind: &Kind, data: &Value) -> String {
    match kind.name {
        "team" => show(&data["leagueName"]),
        "player" if data["isCoach"] == true => {
            [show(&data["teamName"]), "Coach".into()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
        }
        "player" => show(&data["teamName"]),
        _ => first(&[show(&data["countryCode"]), show(&data["ccode"])]),
    }
}

// ---- Matches ----

fn status(status: &Value, now: DateTime<Utc>) -> (Phase, String) {
    let reason = first(&[show(&status["reason"]["long"]), show(&status["reason"]["short"])]);
    let start = shared::utc(ui::text(status, "utcTime"));
    if status["cancelled"] == true {
        return (Phase::Off, first(&[reason, "Cancelled".into()]));
    }
    if status["finished"] == true {
        return (Phase::Finished, first(&[reason, "Full-Time".into()]));
    }
    if status["started"] == true || status["ongoing"] == true {
        // A page that never got its final whistle must not be polled for ever.
        if start.is_some_and(|start| now - start > Span::hours(6)) {
            return (Phase::Finished, "Result not confirmed".into());
        }
        let clock = first(&[show(&status["liveTime"]["short"]), reason]);
        return (
            Phase::Live,
            match clock.as_str() {
                "" => "Live".into(),
                "HT" => "Half-time".into(),
                "Pen" | "PEN" => "Penalties".into(),
                _ => format!("Live {}", clock.replace('’', "'")),
            },
        );
    }
    (Phase::Upcoming, String::new())
}

fn starts(status: &Value) -> String {
    match shared::utc(ui::text(status, "utcTime")) {
        Some(_) if status["matchDateTbd"] == true => "Date to be confirmed".into(),
        Some(time) if status["matchTimeTbd"] == true => {
            format!("{}, time to be confirmed", shared::day(time.with_timezone(&chrono::Local).date_naive(), shared::today()))
        }
        Some(time) => shared::local_moment(time),
        None => "Date to be confirmed".into(),
    }
}

/// "A 2–1 B", or "A – B" before kick-off, when the feed already says 0:0.
fn versus(home: &Value, away: &Value, phase: Phase) -> String {
    let name = |team: &Value| first(&[show(&team["name"]), "To be decided".into()]);
    match (phase, int(&home["score"]), int(&away["score"])) {
        (Phase::Live | Phase::Finished, Some(h), Some(a)) => format!("{} {h}–{a} {}", name(home), name(away)),
        _ => format!("{} – {}", name(home), name(away)),
    }
}

fn fixture_row(view: &mut ui::View, game: &Value, prefix: &str, now: DateTime<Utc>, common: &[String]) -> Option<(Phase, Value)> {
    let key = digits(&show(&game["id"]))?;
    let (phase, label) = status(&game["status"], now);
    let name = versus(&game["home"], &game["away"], phase);
    let mut actions = vec![
        view.action("Show Match", "push", json!({"v": "match", "id": key})),
        view.action("Open on FotMob", "open", format!("{SITE}/match/{key}")),
    ];
    actions.extend_from_slice(common);
    let label = if label.eq_ignore_ascii_case("full-time") { String::new() } else { label };
    let icon = match phase {
        Phase::Live => "🔴".into(),
        _ => TEAM.image(&id(&game["opponent"]["id"])),
    };
    let row = shared::row(
        &format!("{prefix}{key}"),
        &name,
        &show(&game["tournament"]["name"]),
        &icon,
        &[label, starts(&game["status"])],
        &actions,
    );
    Some((phase, row))
}

/// Explains what cannot work, and finds matches by team name.
async fn matchday(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let mut view = ui::View::default();
    let common = [
        view.action("Open Today's Matches on FotMob", "open", SITE),
        view.action("Show Matches of Favorite Teams", "push", json!({"v": "upcoming"})),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if query.is_empty() {
        let text = "FotMob does not let apps load its daily match calendar, so it cannot be shown here. \
            Type a team name to find its matches, open the calendar in the browser, or see the matches of your favorite teams.";
        return Ok(shared::notice(state, view, "The match calendar is not available", text, &common, None));
    }
    let found = search(&query, fresh).await?;
    let now = Utc::now();
    let rows: Vec<Value> = hits(&found, "matchSuggest")
        .iter()
        .map(|hit| {
            let start = shared::utc(ui::text(&hit.data, "matchDate"));
            let begun = start.is_some_and(|time| time < now);
            let side = |side: &str| json!({"name": hit.data[format!("{side}Name")], "score": hit.data[format!("{side}Score")]});
            let phase = if begun { Phase::Finished } else { Phase::Upcoming };
            let mut actions = vec![
                view.action("Show Match", "push", json!({"v": "match", "id": hit.id})),
                view.action("Open on FotMob", "open", format!("{SITE}/match/{}", hit.id)),
            ];
            actions.extend_from_slice(&common);
            shared::row(
                &format!("match-{}", hit.id),
                &versus(&side("home"), &side("away"), phase),
                &show(&hit.data["leagueName"]),
                &TEAM.image(&id(&hit.data["homeTeamId"])),
                &[start.map(shared::local_moment).unwrap_or_default()],
                &actions,
            )
        })
        .collect();
    if rows.is_empty() {
        let text = format!("FotMob suggests no matches for “{query}”.");
        return Ok(shared::notice(state, view, "No matches found", &text, &common, None));
    }
    let root = search_list(screen, "Find matches by team", &common, rows);
    Ok(shared::finish(state, view, "Match Day", root, None))
}

fn search_list(screen: &Value, placeholder: &str, actions: &[String], rows: Vec<Value>) -> Value {
    ui::node(
        "List",
        json!({"filtering": false, "__hasServerSearch": true, "searchText": screen["q"],
            "searchBarPlaceholder": placeholder, "actionIds": actions}),
        rows,
    )
}

async fn find(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let kinds: Vec<&Kind> = match ui::text(screen, "v") {
        "players" => vec![&PLAYER],
        "teams" => vec![&TEAM],
        "leagues" => vec![&LEAGUE],
        _ => vec![&TEAM, &PLAYER, &LEAGUE],
    };
    let own = ui::text(screen, "v") == "favorites";
    let what = if own { "teams, players and leagues".into() } else { kinds.iter().map(|k| k.plural.to_lowercase()).collect::<String>() };
    let query = ui::clean_line(ui::text(screen, "q"), 100);
    let store = favorites(ctx).await?;
    let mut view = ui::View::default();
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let found = if query.is_empty() { Arc::new(Value::Null) } else { search(&query, fresh).await? };
    let mut sections = vec![];
    for kind in &kinds {
        let entries: Vec<Hit> = match query.is_empty() {
            true => list(&store[kind.store])
                .iter()
                .filter_map(|saved| Some(Hit { id: digits(&show(&saved["id"]))?, name: show(&saved["name"]), data: saved.clone() }))
                .collect(),
            false => hits(&found, kind.suggest),
        };
        let rows: Vec<Value> = entries
            .iter()
            .map(|hit| entity_row(&mut view, &store, kind, hit, &note(kind, &hit.data), &common))
            .collect();
        if !rows.is_empty() {
            let title = if query.is_empty() { format!("Favorite {}", kind.plural) } else { kind.plural.to_owned() };
            sections.push(ui::section(&title, rows));
        }
    }
    let title = if own { "Favorites".to_owned() } else { format!("Search {}", kinds[0].plural) };
    if sections.is_empty() {
        let (head, text) = match (query.is_empty(), own) {
            (true, true) => ("No favorites yet".to_owned(), "Type a name to find teams, players and leagues to add.".to_owned()),
            (true, false) => (title.clone(), format!("Type a name to search {what}.")),
            _ => ("Nothing found".to_owned(), format!("FotMob knows no {what} called “{query}”.")),
        };
        return Ok(shared::notice(state, view, &head, &text, &common, None));
    }
    let root = search_list(screen, &format!("Search {what}"), &common, sections);
    Ok(shared::finish(state, view, &title, root, None))
}

// ---- Teams ----

/// What the place in a table means, from the legend under it.
fn prize(legend: &Value, position: i64) -> String {
    list(legend)
        .iter()
        .find(|entry| list(&entry["indices"]).iter().any(|index| int(index) == Some(position - 1)))
        .map(|entry| show(&entry["title"]))
        .unwrap_or_default()
}

fn place(table: &Value, team: &str) -> Option<String> {
    let row = list(&table["all"]).iter().find(|row| id(&row["id"]) == team)?;
    let position = int(&row["idx"])?;
    let league = show(&table["leagueName"]);
    Some(format!("{position}. in {league}, {} points", int(&row["pts"]).unwrap_or(0)))
}

/// Goals, assists and ratings of the best players.
fn leaders(top: &Value) -> String {
    let mut out = String::new();
    for (title, key) in [("Goals", "byGoals"), ("Assists", "byAssists"), ("Rating", "byRating")] {
        let names: Vec<String> = list(&top[key]["players"])
            .iter()
            .take(3)
            .map(|p| format!("{} ({})", ui::escape_markdown(&show(&p["name"])), show(&p["value"])))
            .collect();
        if !names.is_empty() {
            out.push_str(&format!("- {title}: {}\n", names.join(", ")));
        }
    }
    out
}

fn team_link(screen: &Value) -> (String, String) {
    (digits(&show(&screen["id"])).unwrap_or_default(), show(&screen["name"]))
}

async fn team(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, _) = team_link(screen);
    let data = page("teams", &key, age(fresh)).await?;
    let store = favorites(ctx).await?;
    let (details, overview) = (&data["details"], &data["overview"]);
    let name = show(&details["name"]);
    let now = Utc::now();

    let mut markdown = format!("# {}\n", ui::escape_markdown(&name));
    let mut live = false;
    for (title, game) in [("Last match", &overview["lastMatch"]), ("Next match", &overview["nextMatch"])] {
        if id(&game["id"]).is_empty() {
            continue;
        }
        let (phase, label) = status(&game["status"], now);
        live |= phase == Phase::Live;
        let title = if phase == Phase::Live { "Playing now" } else { title };
        let when = first(&[label.clone().replace("Full-Time", ""), starts(&game["status"])]);
        markdown.push_str(&format!(
            "\n## {title}\n\n**{}**\n\n{}, {}\n",
            ui::escape_markdown(&versus(&game["home"], &game["away"], phase)),
            ui::escape_markdown(&show(&game["tournament"]["name"])),
            ui::escape_markdown(&when),
        ));
    }
    let leaders = leaders(&overview["topPlayers"]);
    if !leaders.is_empty() {
        markdown.push_str(&format!("\n## Best players\n\n{leaders}"));
    }

    let mut view = ui::View::default();
    let push = |view: &mut ui::View, title: &str, v: &str| view.action(title, "push", json!({"v": v, "id": key, "name": name}));
    let mut actions = vec![
        push(&mut view, "Show Fixtures and Results", "fixtures"),
        push(&mut view, "Show Squad", "squad"),
        push(&mut view, "Show Transfers", "transfers"),
    ];
    let league = id(&details["primaryLeagueId"]);
    if !league.is_empty() {
        actions.push(view.action("Show League Table", "push", json!({"v": "league", "id": league, "name": show(&details["primaryLeagueName"])})));
    }
    actions.push(favorite_action(&mut view, &store, &TEAM, &key, &name, json!({"leagueId": league})));
    actions.push(view.action("Open on FotMob", "open", TEAM.link(&key)));
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let coach = list(&data["squad"]["squad"])
        .iter()
        .find(|group| group["title"] == "coach")
        .and_then(|group| list(&group["members"]).first())
        .map(|coach| show(&coach["name"]))
        .unwrap_or_default();
    let ground = &overview["venue"];
    let mut rows = shared::labels(
        "Detail",
        &[
            ("Country", show(&details["country"])),
            ("League", show(&details["primaryLeagueName"])),
            ("Position", list(&data["tables"]).iter().find_map(|table| place(table, &key)).unwrap_or_default()),
            ("Coach", coach),
            ("Stadium", show(&ground["widget"]["name"])),
            ("City", show(&ground["widget"]["city"])),
        ],
    );
    let facts: Vec<(String, String)> =
        list(&ground["statPairs"]).iter().map(|pair| (show(&pair[0]), show(&pair[1]))).filter(|(t, _)| !t.is_empty()).take(6).collect();
    let facts: Vec<(&str, String)> = facts.iter().map(|(title, text)| (title.as_str(), text.clone())).collect();
    rows.extend(shared::labels("Detail", &facts));
    let form: Vec<Value> = list(&overview["teamForm"])
        .iter()
        .take(6)
        .filter_map(|game| {
            let letter = show(&game["resultString"]);
            let color = match letter.as_str() {
                "W" => "green",
                "D" => "yellow",
                "L" => "red",
                _ => return None,
            };
            Some(ui::node("Detail.Metadata.TagList.Item", json!({"text": letter, "color": color}), vec![]))
        })
        .collect();
    if !form.is_empty() {
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Form"}), form));
    }
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    Ok(shared::finish(state, view, &name, root, live.then_some(LIST_POLL)))
}

async fn fixtures(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, name) = team_link(screen);
    let data = page("teams", &key, age(fresh)).await?;
    let now = Utc::now();
    let mut view = ui::View::default();
    let common = [
        view.action("Open Team on FotMob", "open", format!("{SITE}/teams/{key}/fixtures")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let (mut live, mut coming, mut past) = (vec![], vec![], vec![]);
    for game in list(&data["fixtures"]["fixtures"]).iter().take(200) {
        match fixture_row(&mut view, game, "match-", now, &common) {
            Some((Phase::Live, row)) => live.push(row),
            Some((Phase::Upcoming, row)) => coming.push(row),
            // What was called off stays with its date.
            Some((Phase::Off, row)) if shared::utc(ui::text(&game["status"], "utcTime")).is_some_and(|t| t > now) => coming.push(row),
            Some((_, row)) => past.push(row),
            None => {}
        }
    }
    past.reverse();
    coming.truncate(60);
    past.truncate(60);
    let title = format!("Matches of {}", first(&[show(&data["details"]["name"]), name]));
    let poll = (!live.is_empty()).then_some(LIST_POLL);
    let sections: Vec<Value> = [("Live", live), ("Upcoming", coming), ("Results", past)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(title, rows)| ui::section(title, rows))
        .collect();
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "FotMob lists no matches for this team.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matches", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root, poll))
}

async fn squad(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, name) = team_link(screen);
    let data = page("teams", &key, age(fresh)).await?;
    let store = favorites(ctx).await?;
    let mut view = ui::View::default();
    let common = [view.action("Refresh", "refresh", Value::Null)];
    let mut sections = vec![];
    for group in list(&data["squad"]["squad"]).iter().take(12) {
        let coach = group["title"] == "coach";
        let rows: Vec<Value> = list(&group["members"])
            .iter()
            .take(80)
            .filter_map(|member| {
                let hit = Hit { id: digits(&show(&member["id"]))?, name: show(&member["name"]), data: json!({"isCoach": coach}) };
                let mut row = entity_row(&mut view, &store, &PLAYER, &hit, &show(&member["cname"]), &common);
                let injured = if member["injury"].is_object() { "Injured".into() } else { String::new() };
                let facts = [
                    injured,
                    int(&member["age"]).map(|age| format!("{age} years")).unwrap_or_default(),
                    show(&member["shirtNumber"]),
                ];
                if let Some(shown) = row["props"]["accessories"].as_array_mut() {
                    shown.extend(facts.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})));
                }
                Some(row)
            })
            .collect();
        if !rows.is_empty() {
            let title = show(&group["title"]);
            let mut letters = title.chars();
            let title = letters.next().map(|c| c.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default();
            sections.push(ui::section(&title, rows));
        }
    }
    let title = format!("Squad of {}", first(&[show(&data["details"]["name"]), name]));
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "FotMob lists no squad for this team.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter players", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root, None))
}

/// The website gives fees in euros. Loans and new contracts are named elsewhere in the row.
fn price(fee: &Value) -> String {
    match fee["value"].as_f64().filter(|value| *value > 0.0) {
        Some(value) if value >= 1e6 => format!("€{}M", (value / 1e5).round() / 10.0),
        Some(value) => format!("€{:.0}", value),
        None => match show(&fee["feeText"]).as_str() {
            "fee" | "on loan" | "contract extension" => String::new(),
            other => other.to_owned(),
        },
    }
}

async fn transfers(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, name) = team_link(screen);
    let data = page("teams", &key, age(fresh)).await?;
    let mut view = ui::View::default();
    let common = [
        view.action("Open Transfers on FotMob", "open", format!("{SITE}/teams/{key}/transfers")),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut sections = vec![];
    for (group, title) in [("Players in", "In"), ("Players out", "Out"), ("Contract extension", "Extended contracts")] {
        let rows: Vec<Value> = list(&data["transfers"]["data"][group])
            .iter()
            .take(60)
            .enumerate()
            .map(|(index, deal)| {
                let mut actions = vec![];
                if let Some(player) = digits(&show(&deal["playerId"])) {
                    actions.push(view.action("Show Player", "push", json!({"v": "player", "id": player, "name": show(&deal["name"])})));
                }
                actions.extend_from_slice(&common);
                let (from, to) = (show(&deal["fromClub"]), show(&deal["toClub"]));
                let route = if from == to { to } else { format!("{from} → {to}") };
                let date = shared::utc(ui::text(deal, "transferDate"))
                    .map(|t| shared::day(t.with_timezone(&chrono::Local).date_naive(), shared::today()))
                    .unwrap_or_default();
                let price = price(&deal["fee"]);
                let loan = if deal["onLoan"] == true { "Loan".into() } else { String::new() };
                let icon = PLAYER.image(&id(&deal["playerId"]));
                shared::row(&format!("{title}-{index}"), &show(&deal["name"]), &route, &icon, &[loan, price, date], &actions)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    let title = format!("Transfers of {}", first(&[show(&data["details"]["name"]), name]));
    if sections.is_empty() {
        return Ok(shared::notice(state, view, &title, "FotMob lists no recent transfers for this team.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter transfers", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &title, root, None))
}

// ---- Leagues ----

/// Rows of one table, at most `limit`.
fn table_rows(view: &mut ui::View, table: &Value, prefix: &str, limit: usize, common: &[String]) -> Vec<Value> {
    list(&table["all"])
        .iter()
        .take(limit)
        .filter_map(|row| {
            let key = digits(&show(&row["id"]))?;
            let name = show(&row["name"]);
            let position = int(&row["idx"]).unwrap_or(0);
            let mut actions = vec![
                view.action("Show Team", "push", json!({"v": "team", "id": key, "name": name})),
                view.action("Show Fixtures and Results", "push", json!({"v": "fixtures", "id": key, "name": name})),
            ];
            actions.extend_from_slice(common);
            let n = |field: &str| int(&row[field]).unwrap_or(0);
            let record = format!("{} won, {} drawn, {} lost", n("wins"), n("draws"), n("losses"));
            Some(shared::row(
                &format!("{prefix}{key}"),
                &format!("{position}. {name}"),
                &record,
                &TEAM.image(&key),
                &[
                    prize(&table["legend"], position),
                    format!("{} played", n("played")),
                    format!("{} ({:+})", show(&row["scoresStr"]).replace('-', ":"), n("goalConDiff")),
                    format!("{} pts", n("pts")),
                ],
                &actions,
            ))
        })
        .collect()
}

fn playing(tables: &Value) -> bool {
    list(tables).iter().any(|table| !list(&table["ongoing"]).is_empty())
}

async fn league(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, _) = team_link(screen);
    let data = page("leagues", &key, age(fresh)).await?;
    let store = favorites(ctx).await?;
    let (name, country) = (show(&data["details"]["name"]), show(&data["details"]["country"]));
    let mut view = ui::View::default();
    let common = [
        favorite_action(&mut view, &store, &LEAGUE, &key, &name, json!({"countryCode": country})),
        view.action("Open League on FotMob", "open", LEAGUE.link(&key)),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let sections: Vec<Value> = list(&data["tables"])
        .iter()
        .take(24)
        .enumerate()
        .filter_map(|(index, table)| {
            let rows = table_rows(&mut view, table, &format!("t{index}-"), 60, &common);
            (!rows.is_empty()).then(|| ui::section(&first(&[show(&table["leagueName"]), name.clone()]), rows))
        })
        .collect();
    if sections.is_empty() {
        let text = "This competition has no table, for example because it is a cup.";
        return Ok(shared::notice(state, view, &name, text, &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter teams", "actionIds": common}), sections);
    Ok(shared::finish(state, view, &name, root, playing(&data["tables"]).then_some(LIST_POLL)))
}

/// A row in place of a page that did not load; the others are still shown.
fn broken(kind: &Kind, key: &str, name: &str, reason: &str, common: &[String]) -> Value {
    ui::section(name, vec![shared::row(&format!("failed-{key}"), "Could not load", reason, &kind.image(key), &[], common)])
}

/// Saved favorites of one kind: ids and names.
async fn saved(ctx: &ExtensionContext, kind: &Kind) -> Result<(Vec<String>, Vec<String>), String> {
    let store = favorites(ctx).await?;
    Ok(list(&store[kind.store])
        .iter()
        .filter_map(|entry| Some((digits(&show(&entry["id"]))?, show(&entry["name"]))))
        .take(MAX_LOADED)
        .unzip())
}

async fn tables(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> Result<Value, String> {
    let (ids, names) = saved(ctx, &LEAGUE).await?;
    let mut view = ui::View::default();
    let common = [
        view.action("Find Leagues", "push", json!({"v": "leagues", "q": ""})),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let title = "Favorite League Tables";
    if ids.is_empty() {
        let text = "Find a league and choose Add to Favorites to see its table here.";
        return Ok(shared::notice(state, view, "No favorite leagues yet", text, &common, None));
    }
    let loaded = pages("leagues", &ids, age(fresh)).await;
    if let Some(Err(reason)) = loaded.iter().find(|page| page.is_err()).filter(|_| loaded.iter().all(Result::is_err)) {
        return Err(reason.clone());
    }
    let (mut sections, mut live) = (vec![], false);
    for ((key, name), page) in ids.iter().zip(&names).zip(&loaded) {
        let page = match page {
            Ok(page) => page,
            Err(reason) => {
                sections.push(broken(&LEAGUE, key, name, reason, &common));
                continue;
            }
        };
        live |= playing(&page["tables"]);
        let mut actions = vec![view.action("Show Full Table", "push", json!({"v": "league", "id": key, "name": name}))];
        actions.extend_from_slice(&common);
        for (index, table) in list(&page["tables"]).iter().take(12).enumerate() {
            let rows = table_rows(&mut view, table, &format!("l{key}-{index}-"), 5, &actions);
            if !rows.is_empty() {
                sections.push(ui::section(&first(&[show(&table["leagueName"]), name.clone()]), rows));
            }
        }
    }
    if sections.is_empty() {
        return Ok(shared::notice(state, view, title, "Your favorite leagues have no tables right now.", &common, None));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter teams", "actionIds": common}), sections);
    Ok(shared::finish(state, view, title, root, live.then_some(LIST_POLL)))
}

async fn upcoming(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> Result<Value, String> {
    let (ids, names) = saved(ctx, &TEAM).await?;
    let mut view = ui::View::default();
    let common = [
        view.action("Find Teams", "push", json!({"v": "teams", "q": ""})),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let title = "Upcoming Matches";
    if ids.is_empty() {
        let text = "Find a team and choose Add to Favorites to see its matches here.";
        return Ok(shared::notice(state, view, "No favorite teams yet", text, &common, None));
    }
    let loaded = pages("teams", &ids, age(fresh)).await;
    if let Some(Err(reason)) = loaded.iter().find(|page| page.is_err()).filter(|_| loaded.iter().all(Result::is_err)) {
        return Err(reason.clone());
    }
    let (mut sections, mut live, now) = (vec![], false, Utc::now());
    for ((key, name), page) in ids.iter().zip(&names).zip(&loaded) {
        let page = match page {
            Ok(page) => page,
            Err(reason) => {
                sections.push(broken(&TEAM, key, name, reason, &common));
                continue;
            }
        };
        let mut actions = vec![view.action("Show All Matches", "push", json!({"v": "fixtures", "id": key, "name": name}))];
        actions.extend_from_slice(&common);
        let games = list(&page["fixtures"]["fixtures"]);
        let open = games.iter().filter(|game| {
            let (phase, _) = status(&game["status"], now);
            let later = shared::utc(ui::text(&game["status"], "utcTime")).is_some_and(|time| time > now);
            phase == Phase::Live || phase == Phase::Upcoming || (phase == Phase::Off && later)
        });
        let rows: Vec<Value> = open
            .take(5)
            // Two favorites can play each other, so the match alone would not be unique.
            .filter_map(|game| fixture_row(&mut view, game, &format!("t{key}-"), now, &actions))
            .map(|(phase, row)| {
                live |= phase == Phase::Live;
                row
            })
            .collect();
        sections.push(match rows.is_empty() {
            true => ui::section(name, vec![shared::row(&format!("none-{key}"), "No matches planned", "", &TEAM.image(key), &[], &actions)]),
            false => ui::section(name, rows),
        });
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter matches", "actionIds": common}), sections);
    Ok(shared::finish(state, view, title, root, live.then_some(LIST_POLL)))
}

// ---- Players ----

fn date(raw: &str) -> String {
    shared::utc(raw).map(|time| time.format("%-d %b %Y").to_string()).unwrap_or_default()
}

async fn player(ctx: &ExtensionContext, state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, _) = team_link(screen);
    let data = page("players", &key, age(fresh)).await?;
    let store = favorites(ctx).await?;
    let name = show(&data["name"]);
    let mut markdown = format!("# {}\n", ui::escape_markdown(&name));
    let injury = show(&data["injuryInformation"]["name"]);
    if !injury.is_empty() {
        let back = show(&data["injuryInformation"]["expectedReturn"]["expectedReturnFallback"]);
        let back = if back.is_empty() { back } else { format!(", expected back: {back}") };
        markdown.push_str(&format!("\n**Injured:** {}\n", ui::escape_markdown(&format!("{injury}{back}"))));
    }
    let league = &data["mainLeague"];
    let stats: Vec<String> = list(&league["stats"])
        .iter()
        .take(20)
        .map(|stat| format!("- {}: **{}**", ui::escape_markdown(&show(&stat["title"])), ui::escape_markdown(&show(&stat["value"]))))
        .collect();
    if !stats.is_empty() {
        let title = format!("{} {}", show(&league["leagueName"]), show(&league["season"]));
        markdown.push_str(&format!("\n## {}\n\n{}\n", ui::escape_markdown(title.trim()), stats.join("\n")));
    }
    let games: Vec<String> = list(&data["recentMatches"])
        .iter()
        .take(10)
        .map(|game| {
            let (h, a) = (show(&game["homeScore"]), show(&game["awayScore"]));
            let (own, other) = if game["isHomeTeam"] == true { (h, a) } else { (a, h) };
            let place = if game["isHomeTeam"] == true { "home" } else { "away" };
            let mut facts = vec![format!("{own}–{other}")];
            for (key, one, many) in [("goals", "goal", "goals"), ("assists", "assist", "assists")] {
                match int(&game[key]).unwrap_or(0) {
                    0 => {}
                    1 => facts.push(format!("1 {one}")),
                    n => facts.push(format!("{n} {many}")),
                }
            }
            let rating = show(&game["ratingProps"]["rating"]);
            if !rating.is_empty() && rating != "0" {
                facts.push(format!("rating {rating}"));
            }
            let line = format!(
                "{}, {} ({place}): {}",
                date(ui::text(&game["matchDate"], "utcTime")),
                show(&game["opponentTeamName"]),
                facts.join(", ")
            );
            format!("- {}", ui::escape_markdown(&line))
        })
        .collect();
    if !games.is_empty() {
        markdown.push_str(&format!("\n## Recent matches\n\n{}\n", games.join("\n")));
    }
    let trophies: Vec<String> = ["playerTrophies", "coachTrophies"]
        .iter()
        .flat_map(|group| list(&data["trophies"][group]))
        .flat_map(|team| {
            let club = show(&team["teamName"]);
            list(&team["tournaments"]).iter().filter_map(move |cup| {
                let won = list(&cup["seasonsWon"]).iter().map(show).collect::<Vec<_>>().join(", ");
                (!won.is_empty()).then(|| format!("- {}", ui::escape_markdown(&format!("{} with {club}: {won}", show(&cup["leagueName"])))))
            })
        })
        .take(40)
        .collect();
    if !trophies.is_empty() {
        markdown.push_str(&format!("\n## Trophies\n\n{}\n", trophies.join("\n")));
    }

    let mut view = ui::View::default();
    let mut actions = vec![];
    let club = &data["primaryTeam"];
    if let Some(team) = digits(&show(&club["teamId"])) {
        actions.push(view.action("Show Team", "push", json!({"v": "team", "id": team, "name": show(&club["teamName"])})));
    }
    let coach = json!({"isCoach": data["isCoach"] == true, "teamName": show(&club["teamName"])});
    actions.push(favorite_action(&mut view, &store, &PLAYER, &key, &name, coach));
    actions.push(view.action("Open on FotMob", "open", PLAYER.link(&key)));
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let facts: Vec<(String, String)> = list(&data["playerInformation"])
        .iter()
        .take(16)
        .map(|fact| {
            let value = &fact["value"]["fallback"];
            (show(&fact["title"]), first(&[show(value), date(ui::text(value, "utcTime"))]))
        })
        .collect();
    let facts: Vec<(&str, String)> = facts.iter().map(|(title, text)| (title.as_str(), text.clone())).collect();
    let team = match show(&club["teamName"]) {
        team if club["onLoan"] == true && !team.is_empty() => format!("{team} (on loan)"),
        team => team,
    };
    let position = first(&[
        show(&data["positionDescription"]["primaryPosition"]["label"]),
        if data["isCoach"] == true { "Coach".into() } else { String::new() },
    ]);
    let mut rows = shared::labels("Detail", &[("Team", team), ("Position", position), ("Born", date(ui::text(&data["birthDate"], "utcTime")))]);
    rows.extend(shared::labels("Detail", &facts));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    Ok(shared::finish(state, view, &name, root, None))
}

// ---- One match ----

/// One line of the timeline, or nothing for entries that only structure the website.
fn event(event: &Value, home: &str, away: &str) -> Option<String> {
    let minute = show(&event["timeStr"]).replace(' ', "");
    let minute = if minute.is_empty() { minute } else { format!("**{minute}'** ") };
    let side = if event["isHome"] == true { home } else { away };
    let who = ui::escape_markdown(&first(&[show(&event["nameStr"]), show(&event["player"]["name"]), "Unknown player".into()]));
    let side = ui::escape_markdown(side);
    let pair = |scores: &Value| match (int(&scores[0]), int(&scores[1])) {
        (Some(h), Some(a)) => format!(" ({h}–{a})"),
        _ => String::new(),
    };
    Some(match ui::text(event, "type") {
        "Goal" if event["isPenaltyShootoutEvent"] == true => {
            format!("- Shoot-out: {who}, {side}{}", pair(&event["penShootoutScore"]))
        }
        "Goal" => {
            let how = match (event["ownGoal"] == true, event["goalDescription"] == "Penalty") {
                (true, _) => ", own goal",
                (_, true) => ", penalty",
                _ => "",
            };
            format!("- {minute}⚽ {who}, {side}{how}{}", pair(&event["newScore"]))
        }
        "MissedPenalty" => format!("- {minute}Penalty missed: {who}, {side}"),
        "Card" => {
            let card = match ui::text(event, "card") {
                "Yellow" => "🟨",
                "Red" => "🟥",
                "YellowRed" => "🟨🟥",
                _ => return None,
            };
            format!("- {minute}{card} {who}, {side}")
        }
        "Substitution" => {
            let (on, off) = (show(&event["swap"][0]["name"]), show(&event["swap"][1]["name"]));
            if on.is_empty() || off.is_empty() {
                return None;
            }
            format!("- {minute}🔁 {} for {}, {side}", ui::escape_markdown(&on), ui::escape_markdown(&off))
        }
        "Half" => {
            let name = match ui::text(event, "halfStrShort") {
                "HT" => "Half-time",
                "FT" => "Full time",
                "AET" => "End of extra time",
                other => other,
            };
            if name.is_empty() {
                return None;
            }
            format!("- **{}**", ui::escape_markdown(&ui::clean_line(name, 60)))
        }
        _ => return None,
    })
}

fn statistics(groups: &Value) -> String {
    let mut out = String::new();
    for group in list(groups).iter().take(10) {
        let lines: Vec<String> = list(&group["stats"])
            .iter()
            .filter_map(|stat| {
                let (h, a) = (show(&stat["stats"][0]), show(&stat["stats"][1]));
                let title = show(&stat["title"]);
                (!h.is_empty() && !a.is_empty()).then(|| ui::escape_markdown(&format!("{title}: {h} – {a}")))
            })
            .map(|line| format!("- {line}"))
            .take(20)
            .collect();
        if !lines.is_empty() {
            out.push_str(&format!("\n### {}\n\n{}\n", ui::escape_markdown(&show(&group["title"])), lines.join("\n")));
        }
    }
    out
}

async fn game(state: &mut Value, screen: &Value, fresh: bool) -> Result<Value, String> {
    let (key, _) = team_link(screen);
    let data = page("match", &key, age(fresh)).await?;
    let (general, header, info) = (&data["general"], &data["header"], &data["info"]);
    let now = Utc::now();
    let mut state_of = if header["status"].is_object() { header["status"].clone() } else { json!({}) };
    if ui::text(&state_of, "utcTime").is_empty() {
        state_of["utcTime"] = general["matchTimeUTCDate"].clone();
    }
    let (phase, label) = status(&state_of, now);
    let (home, away) = (&header["teams"][0], &header["teams"][1]);
    let side = |shown: &Value, fallback: &Value| if show(&shown["name"]).is_empty() { fallback.clone() } else { shown.clone() };
    let (home, away) = (side(home, &general["homeTeam"]), side(away, &general["awayTeam"]));
    let name = versus(&home, &away, phase);
    let mut headline = match phase {
        Phase::Upcoming => {
            let left = shared::utc(ui::text(&state_of, "utcTime")).map(|t| shared::countdown(t - now)).unwrap_or_default();
            format!("Kick-off {}{}", starts(&state_of), if left.is_empty() { left } else { format!(" ({left})") })
        }
        _ => label.clone(),
    };
    let loser = show(&header["status"]["whoLostOnPenalties"]);
    if phase == Phase::Finished && !loser.is_empty() {
        let (h, a) = (show(&home["name"]), show(&away["name"]));
        headline.push_str(&format!(", {} won on penalties", if loser == h { a } else { h }));
    }
    let mut markdown = format!("# {}\n\n{}\n", ui::escape_markdown(&name), ui::escape_markdown(&headline));
    let (h, a) = (show(&home["name"]), show(&away["name"]));
    let lines: Vec<String> = list(&data["events"]).iter().filter_map(|e| event(e, &h, &a)).take(120).collect();
    if !lines.is_empty() {
        markdown.push_str(&format!("\n## Timeline\n\n{}\n", lines.join("\n")));
    }
    let numbers = statistics(&data["stats"]);
    if !numbers.is_empty() {
        markdown.push_str(&format!("\n## Statistics\n{numbers}"));
    }

    let mut view = ui::View::default();
    let mut actions = vec![view.action("Open on FotMob", "open", format!("{SITE}/match/{key}"))];
    for team in [&home, &away] {
        if let Some(id) = digits(&show(&team["id"])) {
            let name = show(&team["name"]);
            actions.push(view.action(&format!("Show {name}"), "push", json!({"v": "team", "id": id, "name": name})));
        }
    }
    if let Some(league) = digits(&first(&[id(&general["parentLeagueId"]), id(&general["leagueId"])])) {
        actions.push(view.action("Show League Table", "push", json!({"v": "league", "id": league, "name": show(&general["leagueName"])})));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));

    let weather = match int(&data["weather"]["temperature"]) {
        Some(degrees) => format!("{degrees} °C, {}", show(&data["weather"]["description"])),
        None => String::new(),
    };
    let shapes = match (show(&data["formations"][0]), show(&data["formations"][1])) {
        (h, a) if h.is_empty() || a.is_empty() => String::new(),
        (h, a) => format!("{h} against {a}"),
    };
    let round = match show(&general["leagueRoundName"]) {
        round if round.bytes().all(|b| b.is_ascii_digit()) && !round.is_empty() => format!("Round {round}"),
        round => round,
    };
    let ground = [show(&info["Stadium"]["name"]), show(&info["Stadium"]["city"])];
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node(
        "Detail.Metadata",
        json!({}),
        shared::labels(
            "Detail",
            &[
                ("Status", first(&[label, "Scheduled".into()])),
                ("Kick-off", starts(&state_of)),
                ("Competition", show(&general["leagueName"])),
                ("Round", round),
                ("Stadium", ground.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")),
                ("Referee", show(&info["Referee"]["text"])),
                ("Attendance", show(&info["Attendance"])),
                ("Formations", shapes),
                ("Weather", weather),
            ],
        ),
    );
    Ok(shared::finish(state, view, &name, root, (phase == Phase::Live).then_some(MATCH_POLL)))
}

// ---- Command ----

/// Opened with an id that cannot be one.
fn bad_id(state: &mut Value, what: &str) -> Value {
    let mut view = ui::View::default();
    let actions = match what {
        "team" => vec![view.action("Search Teams", "push", json!({"v": "teams", "q": ""}))],
        "player" => vec![view.action("Search Players", "push", json!({"v": "players", "q": ""}))],
        "league" => vec![view.action("Search Leagues", "push", json!({"v": "leagues", "q": ""}))],
        _ => vec![view.action("Find Matches", "push", json!({"v": "matchday", "q": ""}))],
    };
    let text = format!("A {what} ID is a number. It is in the address of the {what} on fotmob.com.");
    shared::notice(state, view, "That is not an ID", &text, &actions, None)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let given = |v: &str, key: &str| json!({"v": v, "id": ui::clean_line(ui::text(&payload["argumentValues"], key), 40)});
    let root = match command {
        "matchday" => json!({"v": "matchday", "q": ""}),
        "favorite" => json!({"v": "favorites", "q": ""}),
        "team" => given("team", "teamId"),
        "player" => given("player", "playerId"),
        "league-table" => given("league", "leagueId"),
        "match-detail" => given("match", "matchId"),
        "search-players" => json!({"v": "players", "q": ""}),
        "search-teams" => json!({"v": "teams", "q": ""}),
        "favorite-league-tables" => json!({"v": "tables"}),
        "favorite-upcoming-matches" => json!({"v": "upcoming"}),
        _ => return Err("Unknown command".into()),
    };
    let mut message = None;
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(verb, data) => {
            if verb == "favorite" {
                match toggle(ctx, data).await {
                    Ok(done) => message = Some(done),
                    Err(reason) => return Ok(ui::toast("Favorites were not changed", &reason, false)),
                }
            }
            (false, false)
        }
    };
    let screen = shared::top(state);
    let v = ui::text(&screen, "v");
    if matches!(v, "team" | "player" | "league" | "match") && digits(&show(&screen["id"])).is_none() {
        return Ok(bad_id(state, v));
    }
    let shown = match v {
        "matchday" => matchday(state, &screen, fresh).await,
        "team" => team(ctx, state, &screen, fresh).await,
        "fixtures" => fixtures(state, &screen, fresh).await,
        "squad" => squad(ctx, state, &screen, fresh).await,
        "transfers" => transfers(state, &screen, fresh).await,
        "league" => league(ctx, state, &screen, fresh).await,
        "tables" => tables(ctx, state, fresh).await,
        "upcoming" => upcoming(ctx, state, fresh).await,
        "player" => player(ctx, state, &screen, fresh).await,
        "match" => game(state, &screen, fresh).await,
        _ => find(ctx, state, &screen, fresh).await,
    };
    let mut reply = shown.unwrap_or_else(|reason| shared::failed(state, auto, "Could not load FotMob", &reason, SITE));
    if let Some(message) = message {
        reply["effects"] = json!([{"kind": "toast", "style": "success", "title": message}]);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        shared::utc(text).unwrap()
    }

    #[test]
    fn every_match_state_has_words() {
        let now = at("2026-12-26T14:00:00Z");
        for (status_, phase, label) in [
            (json!({"started": false}), Phase::Upcoming, ""),
            (json!({"started": true, "liveTime": {"short": "67\u{200e}’\u{200e}"}}), Phase::Live, "Live 67'"),
            (json!({"started": true, "liveTime": {"short": "HT"}}), Phase::Live, "Half-time"),
            (json!({"started": true, "liveTime": {"short": "105+1’"}}), Phase::Live, "Live 105+1'"),
            (json!({"started": true, "liveTime": {"short": "Pen"}}), Phase::Live, "Penalties"),
            (json!({"started": true}), Phase::Live, "Live"),
            (json!({"started": true, "finished": true, "reason": {"long": "After extra time"}}), Phase::Finished, "After extra time"),
            (json!({"cancelled": true, "reason": {"long": "Postponed"}}), Phase::Off, "Postponed"),
            (json!({"cancelled": true}), Phase::Off, "Cancelled"),
        ] {
            let mut full = status_.clone();
            full["utcTime"] = json!("2026-12-26T12:30:00.000Z");
            assert_eq!(status(&full, now), (phase, label.to_owned()), "{status_}");
        }
        let stuck = json!({"started": true, "utcTime": "2026-12-20T12:30:00Z"});
        assert_eq!(status(&stuck, now).0, Phase::Finished);
    }

    #[test]
    fn a_score_is_only_shown_once_there_is_one() {
        let (home, away) = (json!({"name": "Кайрат ⚽", "score": 0}), json!({"name": "B", "score": 0}));
        assert_eq!(versus(&home, &away, Phase::Upcoming), "Кайрат ⚽ – B");
        assert_eq!(versus(&home, &away, Phase::Live), "Кайрат ⚽ 0–0 B");
        assert_eq!(versus(&Value::Null, &Value::Null, Phase::Finished), "To be decided – To be decided");
    }

    #[test]
    fn pages_are_read_and_slimmed() {
        let wrap = |props: Value| {
            format!("<html><script id=\"__NEXT_DATA__\" type=\"application/json\">{}</script>", json!({"props": {"pageProps": props}}))
        };
        let group = |name: &str| json!({"leagueName": name, "table": {"all": [{"id": 1}], "home": [1]}});
        let html = wrap(json!({"details": {"name": "Cup"}, "table": [{"data": {"tables": [group("A"), group("B")]}}]}));
        let page = extract("leagues", "77", html.as_bytes()).unwrap();
        assert_eq!(page["tables"][1]["leagueName"], "B");
        assert!(!page.to_string().contains("home"));
        assert!(extract("teams", "1", wrap(json!({})).as_bytes()).is_err());
        for bad in ["", "<html>", "<script id=\"__NEXT_DATA__\">{</script>", "<script id=\"__NEXT_DATA__\""] {
            assert!(extract("teams", "1", bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(extract("teams", "1", &[0xff, 0xfe]).is_err());
    }

    #[test]
    fn transfer_fees_are_short() {
        for (fee, expected) in [
            (json!({"feeText": "fee", "value": 87_500_000}), "€87.5M"),
            (json!({"feeText": "fee", "value": 60_000_000}), "€60M"),
            (json!({"feeText": "fee", "value": 250_000}), "€250000"),
            (json!({"feeText": "free transfer"}), "free transfer"),
            (json!({"feeText": "on loan"}), ""),
            (json!(null), ""),
        ] {
            assert_eq!(price(&fee), expected);
        }
    }

    #[test]
    fn only_numbers_are_ids() {
        assert_eq!(digits(" 9825 ").as_deref(), Some("9825"));
        for bad in ["", "abc", "1/2", "-1", "١٢", "1234567890123"] {
            assert_eq!(digits(bad), None, "{bad}");
        }
    }

    #[test]
    fn events_become_lines() {
        let line = |value: Value| event(&value, "A*", "B");
        assert_eq!(
            line(json!({"type": "Goal", "timeStr": "45 + 4", "isHome": false, "nameStr": "X", "goalDescription": "Penalty", "newScore": [2, 1]})).as_deref(),
            Some("- **45+4'** ⚽ X, B, penalty (2–1)")
        );
        assert_eq!(line(json!({"type": "Card", "timeStr": 9, "isHome": true, "nameStr": "Y", "card": "Red"})).as_deref(), Some("- **9'** 🟥 Y, A\\*"));
        assert_eq!(
            line(json!({"type": "Goal", "isPenaltyShootoutEvent": true, "isHome": true, "nameStr": "Z", "penShootoutScore": [4, 3]})).as_deref(),
            Some("- Shoot-out: Z, A\\* (4–3)")
        );
        assert_eq!(line(json!({"type": "Substitution", "swap": [{}, {}]})), None);
        assert_eq!(line(json!({"type": "Comment"})), None);
        assert_eq!(line(json!(null)), None);
    }

    #[test]
    fn suggestions_split_name_and_id() {
        let found = json!({"teamSuggest": [{"options": [{"text": "A|B|12", "payload": {}}, {"text": "bad|x", "payload": {}}, {"text": "C", "payload": {"id": 7}}]}]});
        let hits = hits(&found, "teamSuggest");
        assert_eq!(hits.iter().map(|h| (h.name.as_str(), h.id.as_str())).collect::<Vec<_>>(), [("A|B", "12"), ("C", "7")]);
    }
}
