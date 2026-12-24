use crate::{ui, web};
use chrono::{NaiveDate, NaiveTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const ORIGIN: &str = "https://api.jolpi.ca";
const MAX_ROWS: usize = 100;

fn valid_season(raw: &str) -> bool {
    raw == "current"
        || (raw.len() == 4
            && raw.bytes().all(|b| b.is_ascii_digit())
            && raw.parse::<u16>().is_ok_and(|y| (1950..=2100).contains(&y)))
}

fn valid_round(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 3
        && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u16>().is_ok_and(|r| (1..=100).contains(&r))
}

fn command_title(command: &str) -> &'static str {
    match command {
        "driver" => "Driver Standings",
        "constructor" => "Constructor Standings",
        "schedule" => "Race Schedule",
        _ => "Formula 1",
    }
}

fn search_placeholder(command: &str, drill: Option<&str>) -> &'static str {
    match (command, drill) {
        (_, Some("race-results")) => "Filter race results...",
        (_, Some("qualifying-results")) => "Filter qualifying results...",
        ("driver", _) => "Search drivers or teams...",
        ("constructor", _) => "Search constructors...",
        ("schedule", _) => "Search races or circuits...",
        _ => "Search...",
    }
}

pub fn format_race_datetime(
    date_raw: &str,
    time_raw: &str,
    date_fmt: &str,
    time_fmt: &str,
) -> String {
    let date_part = NaiveDate::parse_from_str(date_raw.trim(), "%Y-%m-%d")
        .map(|d| match date_fmt {
            "MM.dd.yyyy" => d.format("%m.%d.%Y").to_string(),
            "dd/MM/yyyy" => d.format("%d/%m/%Y").to_string(),
            "dd.MM.yyyy" => d.format("%d.%m.%Y").to_string(),
            _ => d.format("%m/%d/%Y").to_string(),
        })
        .unwrap_or_else(|_| ui::clean_line(date_raw, 32));

    let clean_time = time_raw.trim().trim_end_matches('Z');
    if clean_time.is_empty() {
        return date_part;
    }
    let time_part = NaiveTime::parse_from_str(clean_time, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(clean_time, "%H:%M"))
        .map(|t| match time_fmt {
            "h:mm a" => format!("{} UTC", t.format("%-I:%M %p")),
            _ => format!("{} UTC", t.format("%H:%M")),
        })
        .unwrap_or_else(|_| ui::clean_line(time_raw, 24));

    if date_part.is_empty() {
        time_part
    } else {
        format!("{date_part} · {time_part}")
    }
}

async fn ensure_seasons(state: &mut Value) -> Result<(), String> {
    if state["seasons"].is_array() {
        return Ok(());
    }
    let url = web::endpoint(ORIGIN, "/ergast/f1/seasons/?limit=100&format=json")?;
    let payload = web::get_json(url, web::API_BODY_LIMIT).await?;
    let mut seasons = payload["MRData"]["SeasonTable"]["Seasons"]
        .as_array()
        .ok_or("Unexpected F1 seasons response")?
        .iter()
        .filter_map(|item| item["season"].as_str())
        .filter(|s| valid_season(s))
        .map(str::to_owned)
        .take(MAX_ROWS)
        .collect::<Vec<_>>();
    seasons.reverse();
    state["seasons"] = json!(seasons);
    Ok(())
}

async fn load_command_data(command: &str, season: &str, state: &mut Value) -> Result<(), String> {
    if !valid_season(season) {
        return Err("Invalid F1 season selection".into());
    }
    let _ = ensure_seasons(state).await;

    let cached_key = format!("{command}:{season}");
    if state["cacheKey"].as_str() == Some(cached_key.as_str()) && state["rows"].is_array() {
        return Ok(());
    }

    let path = match command {
        "driver" => format!("/ergast/f1/{season}/driverstandings/?limit=100&format=json"),
        "constructor" => format!("/ergast/f1/{season}/constructorstandings/?limit=100&format=json"),
        "schedule" => format!("/ergast/f1/{season}/races/?limit=100&format=json"),
        _ => return Err("Unsupported Formula 1 command".into()),
    };
    let url = web::endpoint(ORIGIN, &path)?;
    let data = web::get_json(url, web::API_BODY_LIMIT).await?;
    let rows = parse_command_rows(command, &data)?;
    state["cacheKey"] = json!(cached_key);
    state["rows"] = json!(rows);
    Ok(())
}

pub fn parse_command_rows(command: &str, data: &Value) -> Result<Vec<Value>, String> {
    match command {
        "driver" => {
            let lists = data["MRData"]["StandingsTable"]["StandingsLists"]
                .as_array()
                .ok_or("Unexpected driver standings response")?;
            let mut out = Vec::new();
            if let Some(first) = lists.first() {
                let season = ui::clean_line(first["season"].as_str().unwrap_or_default(), 16);
                let round = ui::clean_line(first["round"].as_str().unwrap_or_default(), 16);
                for entry in first["DriverStandings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MAX_ROWS)
                {
                    let pos = ui::clean_line(
                        entry["position"]
                            .as_str()
                            .or_else(|| entry["positionText"].as_str())
                            .unwrap_or("-"),
                        16,
                    );
                    let driver = &entry["Driver"];
                    let given =
                        ui::clean_line(driver["givenName"].as_str().unwrap_or_default(), 80);
                    let family =
                        ui::clean_line(driver["familyName"].as_str().unwrap_or_default(), 80);
                    let full_name = format!("{given} {family}").trim().to_owned();
                    let code = ui::clean_line(driver["code"].as_str().unwrap_or_default(), 12);
                    let nationality =
                        ui::clean_line(driver["nationality"].as_str().unwrap_or_default(), 64);
                    let points = ui::clean_line(entry["points"].as_str().unwrap_or("0"), 24);
                    let wins = ui::clean_line(entry["wins"].as_str().unwrap_or("0"), 16);
                    let constructors = entry["Constructors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["name"].as_str())
                        .map(|s| ui::clean_line(s, 80))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let constructor_url = entry["Constructors"]
                        .as_array()
                        .and_then(|arr| arr.first())
                        .and_then(|c| c["url"].as_str())
                        .and_then(web::safe_https_url)
                        .unwrap_or_default();
                    let driver_url = driver["url"]
                        .as_str()
                        .and_then(web::safe_https_url)
                        .unwrap_or_default();
                    out.push(json!({
                        "pos": pos,
                        "name": full_name,
                        "code": code,
                        "nationality": nationality,
                        "constructors": constructors,
                        "points": points,
                        "wins": wins,
                        "season": season,
                        "round": round,
                        "url": driver_url,
                        "constructorUrl": constructor_url,
                    }));
                }
            }
            Ok(out)
        }
        "constructor" => {
            let lists = data["MRData"]["StandingsTable"]["StandingsLists"]
                .as_array()
                .ok_or("Unexpected constructor standings response")?;
            let mut out = Vec::new();
            if let Some(first) = lists.first() {
                let season = ui::clean_line(first["season"].as_str().unwrap_or_default(), 16);
                let round = ui::clean_line(first["round"].as_str().unwrap_or_default(), 16);
                for entry in first["ConstructorStandings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MAX_ROWS)
                {
                    let pos = ui::clean_line(
                        entry["position"]
                            .as_str()
                            .or_else(|| entry["positionText"].as_str())
                            .unwrap_or("-"),
                        16,
                    );
                    let ctor = &entry["Constructor"];
                    let name = ui::clean_line(ctor["name"].as_str().unwrap_or_default(), 100);
                    let nationality =
                        ui::clean_line(ctor["nationality"].as_str().unwrap_or_default(), 64);
                    let points = ui::clean_line(entry["points"].as_str().unwrap_or("0"), 24);
                    let wins = ui::clean_line(entry["wins"].as_str().unwrap_or("0"), 16);
                    let url = ctor["url"]
                        .as_str()
                        .and_then(web::safe_https_url)
                        .unwrap_or_default();
                    out.push(json!({
                        "pos": pos,
                        "name": name,
                        "nationality": nationality,
                        "points": points,
                        "wins": wins,
                        "season": season,
                        "round": round,
                        "url": url,
                    }));
                }
            }
            Ok(out)
        }
        "schedule" => {
            let races = data["MRData"]["RaceTable"]["Races"]
                .as_array()
                .ok_or("Unexpected race schedule response")?;
            let mut out = Vec::new();
            for race in races.iter().take(MAX_ROWS) {
                let season = ui::clean_line(race["season"].as_str().unwrap_or_default(), 16);
                let round = ui::clean_line(race["round"].as_str().unwrap_or_default(), 16);
                let race_name = ui::clean_line(race["raceName"].as_str().unwrap_or_default(), 120);
                let date = ui::clean_line(race["date"].as_str().unwrap_or_default(), 32);
                let time = ui::clean_line(race["time"].as_str().unwrap_or_default(), 32);
                let circuit = &race["Circuit"];
                let circuit_name =
                    ui::clean_line(circuit["circuitName"].as_str().unwrap_or_default(), 120);
                let locality = ui::clean_line(
                    circuit["Location"]["locality"].as_str().unwrap_or_default(),
                    80,
                );
                let country = ui::clean_line(
                    circuit["Location"]["country"].as_str().unwrap_or_default(),
                    80,
                );
                let url = race["url"]
                    .as_str()
                    .and_then(web::safe_https_url)
                    .unwrap_or_default();
                let circuit_url = circuit["url"]
                    .as_str()
                    .and_then(web::safe_https_url)
                    .unwrap_or_default();
                out.push(json!({
                    "season": season,
                    "round": round,
                    "raceName": race_name,
                    "date": date,
                    "time": time,
                    "circuitName": circuit_name,
                    "locality": locality,
                    "country": country,
                    "url": url,
                    "circuitUrl": circuit_url,
                }));
            }
            Ok(out)
        }
        _ => Err("Unsupported Formula 1 command".into()),
    }
}

pub fn parse_drill_rows(kind: &str, data: &Value) -> Result<(String, Vec<Value>), String> {
    let race = data["MRData"]["RaceTable"]["Races"]
        .as_array()
        .and_then(|r| r.first())
        .ok_or("No results published for this Grand Prix yet")?;
    let race_name = ui::clean_line(race["raceName"].as_str().unwrap_or("Grand Prix"), 120);
    let season = ui::clean_line(race["season"].as_str().unwrap_or_default(), 16);
    let title = if season.is_empty() {
        race_name
    } else {
        format!("{season} {race_name}")
    };

    let mut out = Vec::new();
    if kind == "race-results" {
        for entry in race["Results"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_ROWS)
        {
            let pos = ui::clean_line(
                entry["positionText"]
                    .as_str()
                    .or_else(|| entry["position"].as_str())
                    .unwrap_or("-"),
                16,
            );
            let driver = &entry["Driver"];
            let name = format!(
                "{} {}",
                ui::clean_line(driver["givenName"].as_str().unwrap_or_default(), 80),
                ui::clean_line(driver["familyName"].as_str().unwrap_or_default(), 80)
            )
            .trim()
            .to_owned();
            let team = ui::clean_line(
                entry["Constructor"]["name"].as_str().unwrap_or_default(),
                80,
            );
            let time_or_status = entry["Time"]["time"]
                .as_str()
                .or_else(|| entry["status"].as_str())
                .map(|s| ui::clean_line(s, 48))
                .unwrap_or_default();
            let points = ui::clean_line(entry["points"].as_str().unwrap_or("0"), 16);
            let url = driver["url"]
                .as_str()
                .and_then(web::safe_https_url)
                .unwrap_or_default();
            out.push(json!({
                "pos": pos,
                "name": name,
                "team": team,
                "metric": format!("{time_or_status} · {points} pts"),
                "url": url,
            }));
        }
    } else {
        for entry in race["QualifyingResults"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_ROWS)
        {
            let pos = ui::clean_line(entry["position"].as_str().unwrap_or("-"), 16);
            let driver = &entry["Driver"];
            let name = format!(
                "{} {}",
                ui::clean_line(driver["givenName"].as_str().unwrap_or_default(), 80),
                ui::clean_line(driver["familyName"].as_str().unwrap_or_default(), 80)
            )
            .trim()
            .to_owned();
            let team = ui::clean_line(
                entry["Constructor"]["name"].as_str().unwrap_or_default(),
                80,
            );
            let q3 = ui::clean_line(entry["Q3"].as_str().unwrap_or_default(), 24);
            let q2 = ui::clean_line(entry["Q2"].as_str().unwrap_or_default(), 24);
            let q1 = ui::clean_line(entry["Q1"].as_str().unwrap_or_default(), 24);
            let best = [("Q3", q3), ("Q2", q2), ("Q1", q1)]
                .into_iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| format!("{k} {v}"))
                .collect::<Vec<_>>()
                .join(" · ");
            let url = driver["url"]
                .as_str()
                .and_then(web::safe_https_url)
                .unwrap_or_default();
            out.push(json!({
                "pos": pos,
                "name": name,
                "team": team,
                "metric": if best.is_empty() { "No time".into() } else { best },
                "url": url,
            }));
        }
    }
    Ok((title, out))
}

fn render_view(command: &str, state: &mut Value, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").trim().to_lowercase();

    if let Some(drill) = state["drill"].as_object().cloned() {
        let kind = drill
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("race-results");
        let title = drill
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Results");
        let suffix = if kind == "qualifying-results" {
            "Qualifying"
        } else {
            "Race Results"
        };
        let back = view.action("Back to Race Schedule", "back", Value::Null);
        let mut items = Vec::new();
        for (idx, row) in drill
            .get("rows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let pos = ui::text(row, "pos");
            let name = ui::text(row, "name");
            let team = ui::text(row, "team");
            let metric = ui::text(row, "metric");
            if !query.is_empty()
                && !name.to_lowercase().contains(&query)
                && !team.to_lowercase().contains(&query)
            {
                continue;
            }
            let mut ids = Vec::new();
            let copy_line = format!("{pos}. {name} ({team}) — {metric}");
            ids.push(view.action("Copy Result", "copy", copy_line));
            let url = ui::text(row, "url");
            if !url.is_empty() {
                ids.extend(view.link_actions("Open Driver Profile", "Copy Profile URL", url));
            }
            items.push(ui::list_item(
                &format!("f1-drill-{idx}"),
                &format!("{pos}. {name}"),
                team,
                Some(metric),
                ids,
            ));
        }
        let refresh = view.action("Refresh", "refresh", Value::Null);
        if items.is_empty() {
            items.push(ui::empty(
                "List.EmptyView",
                "No results found",
                "Try another search filter or go back to the schedule.",
                &[back.clone(), refresh.clone()],
            ));
        }
        return view.finish(
            state,
            &format!("{title} — {suffix}"),
            ui::node(
                "List",
                json!({
                    "__hasServerSearch": true,
                    "filtering": false,
                    "searchText": state["query"],
                    "searchBarPlaceholder": search_placeholder(command, Some(kind)),
                    "backActionId": back,
                    "actionIds": [back, refresh],
                }),
                items,
            ),
        );
    }

    let season = state["season"].as_str().unwrap_or("current").to_owned();
    let mut season_options: Vec<(String, String)> =
        vec![("current".into(), "Current Season".into())];
    if let Some(list) = state["seasons"].as_array() {
        for s in list {
            if let Some(year) = s.as_str() {
                season_options.push((year.to_owned(), format!("{year} Season")));
            }
        }
    }
    let dropdown = view.dropdown(
        "Select Season",
        &season,
        "season",
        season_options.iter().map(|(v, t)| (v.as_str(), t.as_str())),
    );
    let refresh = view.action("Refresh", "refresh", Value::Null);

    let date_fmt = state["preferences"]["dateFormat"]
        .as_str()
        .unwrap_or("MM/dd/yyyy");
    let time_fmt = state["preferences"]["timeFormat"]
        .as_str()
        .unwrap_or("HH:mm");

    let mut children = Vec::new();
    let rows = state["rows"].as_array().cloned().unwrap_or_default();

    match command {
        "driver" => {
            for (idx, row) in rows.iter().enumerate() {
                let pos = ui::text(row, "pos");
                let name = ui::text(row, "name");
                let code = ui::text(row, "code");
                let constructors = ui::text(row, "constructors");
                let nationality = ui::text(row, "nationality");
                let points = ui::text(row, "points");
                let wins = ui::text(row, "wins");
                if !query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !code.to_lowercase().contains(&query)
                    && !constructors.to_lowercase().contains(&query)
                    && !nationality.to_lowercase().contains(&query)
                {
                    continue;
                }
                let subtitle = if constructors.is_empty() {
                    nationality.to_owned()
                } else if nationality.is_empty() {
                    constructors.to_owned()
                } else {
                    format!("{constructors} · {nationality}")
                };
                let acc = format!("{points} pts · {wins} wins");
                let mut ids = Vec::new();
                let url = ui::text(row, "url");
                if !url.is_empty() {
                    ids.extend(view.link_actions("Open Driver Profile", "Copy Profile URL", url));
                }
                let ctor_url = ui::text(row, "constructorUrl");
                if !ctor_url.is_empty() {
                    ids.push(view.action("Open Constructor Page", "open", ctor_url));
                }
                ids.push(view.action("Copy Driver Name", "copy", name));
                ids.push(view.action(
                    "Copy Standing",
                    "copy",
                    format!("{pos}. {name} ({constructors}) — {acc}"),
                ));
                ids.push(refresh.clone());
                let row_title = if code.is_empty() {
                    format!("{pos}. {name}")
                } else {
                    format!("{pos}. {name} ({code})")
                };
                children.push(ui::list_item(
                    &format!("f1-drv-{idx}"),
                    &row_title,
                    &subtitle,
                    Some(&acc),
                    ids,
                ));
            }
        }
        "constructor" => {
            for (idx, row) in rows.iter().enumerate() {
                let pos = ui::text(row, "pos");
                let name = ui::text(row, "name");
                let nationality = ui::text(row, "nationality");
                let points = ui::text(row, "points");
                let wins = ui::text(row, "wins");
                if !query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !nationality.to_lowercase().contains(&query)
                {
                    continue;
                }
                let acc = format!("{points} pts · {wins} wins");
                let mut ids = Vec::new();
                let url = ui::text(row, "url");
                if !url.is_empty() {
                    ids.extend(view.link_actions(
                        "Open Constructor Page",
                        "Copy Constructor URL",
                        url,
                    ));
                }
                ids.push(view.action("Copy Constructor Name", "copy", name));
                ids.push(view.action("Copy Standing", "copy", format!("{pos}. {name} — {acc}")));
                ids.push(refresh.clone());
                children.push(ui::list_item(
                    &format!("f1-ctor-{idx}"),
                    &format!("{pos}. {name}"),
                    nationality,
                    Some(&acc),
                    ids,
                ));
            }
        }
        "schedule" => {
            let today = Utc::now().date_naive();
            let mut upcoming = Vec::new();
            let mut past = Vec::new();
            for (idx, row) in rows.iter().enumerate() {
                let r_season = ui::text(row, "season");
                let round = ui::text(row, "round");
                let race_name = ui::text(row, "raceName");
                let date_raw = ui::text(row, "date");
                let time_raw = ui::text(row, "time");
                let circuit = ui::text(row, "circuitName");
                let locality = ui::text(row, "locality");
                let country = ui::text(row, "country");
                if !query.is_empty()
                    && !race_name.to_lowercase().contains(&query)
                    && !circuit.to_lowercase().contains(&query)
                    && !locality.to_lowercase().contains(&query)
                    && !country.to_lowercase().contains(&query)
                {
                    continue;
                }
                let when = format_race_datetime(date_raw, time_raw, date_fmt, time_fmt);
                let subtitle = [circuit, locality, country]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut ids = Vec::new();
                let target = json!({"season": r_season, "round": round});
                ids.push(view.action("View Race Results", "race-results", target.clone()));
                ids.push(view.action("View Qualifying Results", "qualifying-results", target));
                let url = ui::text(row, "url");
                if !url.is_empty() {
                    ids.extend(view.link_actions("Open Race Page", "Copy Race URL", url));
                }
                let circuit_url = ui::text(row, "circuitUrl");
                if !circuit_url.is_empty() {
                    ids.push(view.action("Open Circuit Page", "open", circuit_url));
                }
                ids.push(view.action(
                    "Copy Race Info",
                    "copy",
                    format!("Round {round}: {race_name} ({when}) — {subtitle}"),
                ));
                ids.push(refresh.clone());
                let item = ui::list_item(
                    &format!("f1-race-{idx}"),
                    &format!("R{round} · {race_name}"),
                    &subtitle,
                    Some(&when),
                    ids,
                );
                let is_upcoming = NaiveDate::parse_from_str(date_raw, "%Y-%m-%d")
                    .map(|d| d >= today)
                    .unwrap_or(false);
                if is_upcoming {
                    upcoming.push(item);
                } else {
                    past.push(item);
                }
            }
            if !upcoming.is_empty() && !past.is_empty() {
                children.push(ui::section("Upcoming Races", upcoming));
                children.push(ui::section("Past Races", past));
            } else if !upcoming.is_empty() {
                children.push(ui::section("Upcoming Races", upcoming));
            } else if !past.is_empty() {
                children.push(ui::section("Completed / Scheduled Races", past));
            }
        }
        _ => {}
    }

    if children.is_empty() {
        let heading = error.unwrap_or("No Formula 1 entries found");
        let desc = if error.is_some() {
            "Use Refresh to retry loading data from Jolpica F1."
        } else {
            "Try another season or search query."
        };
        children.push(ui::empty(
            "List.EmptyView",
            heading,
            desc,
            &[refresh.clone()],
        ));
    }

    let mut props = json!({
        "__hasServerSearch": true,
        "filtering": false,
        "searchText": state["query"],
        "searchBarPlaceholder": search_placeholder(command, None),
        "searchBarAccessory": dropdown,
        "actionIds": [refresh],
    });
    if let Some(err) = error {
        props["error"] = json!(err);
    }

    view.finish(
        state,
        command_title(command),
        ui::node("List", props, children),
    )
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:dispose-session" => {
            *state = Value::Null;
            return Ok(sdk::unchanged());
        }
        "extension:run-command" => {
            *state = json!({
                "season": "current",
                "query": payload["searchText"].as_str().unwrap_or(""),
                "preferences": payload["preferences"].clone(),
            });
        }
        "extension:search-text-changed" => {
            let query = payload["searchText"].as_str().ok_or("Missing searchText")?;
            if query.len() > 512 {
                return Err("Search text exceeds 512 bytes".into());
            }
            state["query"] = json!(query);
        }
        "extension:refresh-session" => {
            state["cacheKey"] = Value::Null;
        }
        "extension:load-more" => return Ok(sdk::unchanged()),
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().ok_or("Missing actionId")?;
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            match ui::text(&route, "verb") {
                "open" => return ui::open_url(ctx, ui::text(&route, "data")).await,
                "copy" => {
                    return ui::copy_text(ctx, ui::text(&route, "data"), "Copied to clipboard")
                        .await;
                }
                "season" => {
                    let selected = payload["formValues"]["value"]
                        .as_str()
                        .ok_or("Missing season selection")?;
                    if !valid_season(selected) {
                        return Err("Invalid season selection".into());
                    }
                    state["season"] = json!(selected);
                    state["cacheKey"] = Value::Null;
                    state["drill"] = Value::Null;
                }
                "refresh" => {
                    state["cacheKey"] = Value::Null;
                    state["drill"] = Value::Null;
                }
                "back" => {
                    state["drill"] = Value::Null;
                    state["query"] = json!("");
                }
                kind @ ("race-results" | "qualifying-results") => {
                    let season = ui::text(&route["data"], "season");
                    let round = ui::text(&route["data"], "round");
                    if !valid_season(season) || !valid_round(round) {
                        return Err("Invalid race identifier".into());
                    }
                    let path = if kind == "race-results" {
                        format!("/ergast/f1/{season}/{round}/results/?limit=100&format=json")
                    } else {
                        format!("/ergast/f1/{season}/{round}/qualifying/?limit=100&format=json")
                    };
                    let url = web::endpoint(ORIGIN, &path)?;
                    match web::get_json(url, web::API_BODY_LIMIT).await {
                        Ok(json_data) => match parse_drill_rows(kind, &json_data) {
                            Ok((title, rows)) => {
                                state["drill"] =
                                    json!({"kind": kind, "title": title, "rows": rows});
                                state["query"] = json!("");
                            }
                            Err(err) => return Ok(ui::toast("Formula 1", &err, false)),
                        },
                        Err(err) => return Ok(ui::toast("Formula 1", &err, false)),
                    }
                    return Ok(render_view(command, state, None));
                }
                _ => return Err("Unknown Formula 1 action".into()),
            }
        }
        _ => return Err("Unsupported Formula 1 operation".into()),
    }

    if payload["preferences"].is_object() {
        state["preferences"] = payload["preferences"].clone();
    }

    let season = state["season"].as_str().unwrap_or("current").to_owned();
    let error = load_command_data(command, &season, state).await.err();
    Ok(render_view(command, state, error.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_seasons_and_rounds() {
        assert!(valid_season("current"));
        assert!(valid_season("2026"));
        assert!(valid_season("1950"));
        assert!(!valid_season("1949"));
        assert!(!valid_season("2026/../evil"));
        assert!(valid_round("1"));
        assert!(valid_round("24"));
        assert!(!valid_round("0"));
        assert!(!valid_round("abc"));
    }

    #[test]
    fn formats_schedule_dates_and_times() {
        assert_eq!(
            format_race_datetime("2026-03-08", "04:00:00Z", "dd.MM.yyyy", "HH:mm"),
            "08.03.2026 · 04:00 UTC"
        );
        assert_eq!(
            format_race_datetime("2026-03-08", "16:30:00Z", "MM/dd/yyyy", "h:mm a"),
            "03/08/2026 · 4:30 PM UTC"
        );
        assert_eq!(
            format_race_datetime("2026-03-08", "", "dd/MM/yyyy", "HH:mm"),
            "08/03/2026"
        );
    }

    #[test]
    fn parses_driver_constructor_schedule_and_results() {
        let driver_json = json!({
            "MRData": {
                "StandingsTable": {
                    "StandingsLists": [{
                        "season": "2026",
                        "round": "1",
                        "DriverStandings": [{
                            "position": "1",
                            "points": "25",
                            "wins": "1",
                            "Driver": {
                                "givenName": "George",
                                "familyName": "Russell",
                                "code": "RUS",
                                "nationality": "British",
                                "url": "https://en.wikipedia.org/wiki/George_Russell_(racing_driver)"
                            },
                            "Constructors": [{
                                "name": "Mercedes",
                                "url": "https://en.wikipedia.org/wiki/Mercedes-Benz_in_Formula_One"
                            }]
                        }]
                    }]
                }
            }
        });
        let rows = parse_command_rows("driver", &driver_json).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "George Russell");
        assert_eq!(rows[0]["constructors"], "Mercedes");

        let qual_json = json!({
            "MRData": {
                "RaceTable": {
                    "Races": [{
                        "season": "2026",
                        "raceName": "Australian Grand Prix",
                        "QualifyingResults": [{
                            "position": "1",
                            "Driver": { "givenName": "George", "familyName": "Russell" },
                            "Constructor": { "name": "Mercedes" },
                            "Q1": "1:19.507",
                            "Q2": "1:18.934",
                            "Q3": "1:18.518"
                        }]
                    }]
                }
            }
        });
        let (title, q_rows) = parse_drill_rows("qualifying-results", &qual_json).unwrap();
        assert_eq!(title, "2026 Australian Grand Prix");
        assert_eq!(
            q_rows[0]["metric"],
            "Q3 1:18.518 · Q2 1:18.934 · Q1 1:19.507"
        );
    }
}
