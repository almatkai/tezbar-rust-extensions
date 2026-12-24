//! The public directory of Y Combinator companies, and a countdown to Demo Day.
use crate::{markup, shared::{self, Row, ACTION, MORE, REFRESH, RUN, SEARCH}, tray::{self, Menu, Source}};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Request}};

const API: &str = "https://api.ycombinator.com/v0.1/companies";
const DEMO_DAY: &str = "https://www.ycombinator.com/demoday";
const BOOKFACE: &str = "https://bookface.ycombinator.com";
const BATCH: &str = "yc-batch";
const MAX_ROWS: usize = 300;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "demo-day-countdown" {
        let wanted = json!({"demoDay": shared::pref(payload, "demoDay")});
        return if op == RUN { tray::enable::<Countdown>(ctx, &wanted).await } else { Ok(sdk::unchanged()) };
    }
    let typed = || ui::clean_line(ui::text(payload, "searchText"), 300);
    match op {
        RUN => {
            let batch = shared::recall(ctx, BATCH).await;
            let known = batches(Local::now().date_naive()).iter().any(|(value, _)| batch == value.as_str());
            *state = json!({"query": typed(), "batch": if known { batch } else { json!("all") }});
        }
        REFRESH => {}
        SEARCH => {
            let query = typed();
            if query == ui::text(state, "query") {
                return Ok(sdk::unchanged());
            }
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            *state = json!({"query": query, "batch": state["batch"]});
        }
        MORE if state["more"] == true => return more(state).await,
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "batch" => {
                let batch = shared::chosen(payload);
                let known = batches(Local::now().date_naive()).iter().any(|(value, _)| *value == batch);
                if !known || batch == ui::text(state, "batch") {
                    return Ok(draw(state));
                }
                *state = json!({"query": state["query"], "batch": batch});
                shared::remember(ctx, BATCH, batch).await;
            }
            Some((verb, data)) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = page(state, 1).await.map(|(companies, more)| {
        state["page"] = json!(1);
        state["more"] = json!(more);
        json!(companies)
    });
    shared::keep(state, loaded)?;
    Ok(draw(state))
}

async fn more(state: &mut Value) -> CoreResult {
    let next = state["page"].as_u64().unwrap_or(1) + 1;
    let (companies, more) = page(state, next).await?;
    let mut all = shared::list(&state["data"]).to_vec();
    let before = all.len();
    for company in companies {
        if !all.iter().any(|known| known["id"] == company["id"]) {
            all.push(company);
        }
    }
    state["page"] = json!(next);
    state["more"] = json!(more && all.len() > before && all.len() < MAX_ROWS);
    state["data"] = json!(all);
    Ok(draw(state))
}

async fn page(state: &Value, page: u64) -> Result<(Vec<Value>, bool), String> {
    let mut url = format!("{API}?page={page}");
    if !ui::text(state, "query").is_empty() {
        url += &format!("&q={}", sdk::encode_component(ui::text(state, "query")));
    }
    if ui::text(state, "batch") != "all" {
        url += &format!("&batch={}", sdk::encode_component(ui::text(state, "batch")));
    }
    let data = shared::json(&url).await?;
    let companies = data["companies"].as_array().ok_or("Y Combinator did not return a list of companies")?;
    Ok((companies.iter().filter_map(company).collect(), data["nextPage"].is_string()))
}

fn company(item: &Value) -> Option<Value> {
    let line = |name: &str| ui::clean_line(ui::text(item, name), 600);
    let link = |name: &str| web::safe_link(ui::text(item, name)).unwrap_or_default();
    let names = |name: &str| {
        let all = shared::list(&item[name]).iter().filter_map(Value::as_str);
        all.map(|name| ui::clean_line(name, 100)).take(10).collect::<Vec<_>>()
    };
    let id = Some(shared::id(&item["id"])).filter(|id| !id.is_empty())?;
    Some(json!({
        "id": id,
        "name": line("name"),
        "about": line("oneLiner"),
        "text": ui::escape_markdown(&ui::bounded(ui::text(item, "longDescription"), 16_000)),
        "url": link("url"),
        "website": link("website"),
        "icon": Some(link("smallLogoUrl")).filter(|link| link.starts_with("https://")),
        "batch": line("batch"),
        "status": line("status"),
        "industries": names("industries"),
        "locations": names("locations").join("; "),
        "team": item["teamSize"].as_u64().filter(|size| *size > 0).map(|size| size.to_string()),
    }))
}

/// Value for the service and name, the newest batch first.
fn batches(today: NaiveDate) -> Vec<(String, String)> {
    let mut all = vec![("all".to_owned(), "All Batches".to_owned())];
    for year in (2005..=today.year() + 1).rev() {
        // First year and first month of each kind. Companies are listed months before a batch starts.
        for (letter, name, since, month) in [("f", "Fall", 2024, 7), ("s", "Summer", 2005, 3), ("p", "Spring", 2025, 1), ("w", "Winter", 2006, -2)] {
            let listed = (year - today.year()) * 12 + month <= today.month() as i32;
            if year >= since && listed {
                all.push((format!("{letter}{:02}", year % 100), format!("{name} {year}")));
            }
        }
    }
    all
}

fn host(link: &str) -> String {
    let host = url::Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let batches = batches(Local::now().date_naive());
    let options = batches.iter().map(|(value, title)| (value.as_str(), title.as_str()));
    let menu = view.dropdown("Batch", ui::text(state, "batch"), "batch", options);
    let companies = state["data"].take();
    let rows = shared::list(&companies);
    let failure = state["error"].as_str().map(str::to_owned);
    let filled = failure.is_none() && !rows.is_empty();
    let children = if let Some(reason) = failure {
        vec![shared::failed(&mut view, "Could not load the companies", &reason)]
    } else if rows.is_empty() {
        let ids = [shared::refresh(&mut view)];
        vec![ui::empty("List.EmptyView", "No companies", "Try other words or another batch.", &ids)]
    } else {
        let again = shared::refresh(&mut view);
        rows.iter().map(|company| row(&mut view, company, rows.len(), &again)).collect()
    };
    let props = json!({
        "searchBarPlaceholder": "Search companies",
        "searchBarAccessory": menu,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": filled && state["more"] == true,
        "isShowingDetail": filled,
    });
    state["data"] = companies;
    view.finish(state, "Y Combinator Companies", ui::node("List", props, children))
}

fn row(view: &mut View, company: &Value, rows: usize, again: &str) -> Value {
    let field = |name| ui::text(company, name);
    let (page, website) = (field("url"), field("website"));
    let mut ids: Vec<_> = shared::open_action(view, "Open in Browser", page).into_iter().collect();
    ids.extend(shared::open_action(view, "Open Company Website", website));
    if !page.is_empty() {
        let copy = view.action("Copy Link", "copy", page);
        shared::key(view, &copy, "c", &["cmd", "shift"]);
        ids.push(copy);
    }
    if !website.is_empty() {
        let copy = view.action("Copy Company Website", "copy", website);
        shared::key(view, &copy, "c", &["cmd", "opt"]);
        ids.push(copy);
    }
    ids.push(again.to_owned());
    let facts = [
        shared::web_link("Website", &host(website), website),
        shared::fact("In One Line", field("about")),
        shared::tags("Industries", shared::list(&company["industries"])),
        shared::fact("Location", field("locations")),
        shared::fact("Team Size", field("team")),
        shared::fact("Batch", field("batch")),
        shared::fact("Status", field("status")),
    ];
    let text = if field("text").is_empty() { "*No description.*" } else { field("text") };
    Row::new(field("id"), if field("icon").is_empty() { "🏢" } else { field("icon") }, field("name"))
        .note(field("batch"))
        .note(field("status"))
        .pane(&shared::pane_text(text, rows), facts.into_iter().flatten().collect())
        .actions(ids)
}

pub struct Countdown;

impl Source for Countdown {
    const KEY: &'static str = "demo-day-countdown";
    const NAME: &'static str = "Demo Day Countdown";
    const EVERY: Duration = Duration::from_secs(60 * 60);
    const PRIVATE: bool = false;
    const SETTINGS: bool = true;

    async fn build(preferences: &Value) -> Result<Menu, String> {
        let today = Local::now().date_naive();
        let chosen = NaiveDate::parse_from_str(ui::text(preferences, "demoDay"), "%Y-%m-%d").ok();
        // The dates the settings offer are over, so the date Y Combinator announces counts then.
        let day = match chosen.filter(|day| *day >= today) {
            Some(day) => Some(day),
            None => {
                let page = shared::public(Request::get(DEMO_DAY).follow().timeout(15).send().await?)?;
                announced(&markup::plain(&page.text())).filter(|day| *day >= today)
            }
        };
        let mut menu = match day {
            Some(day) => {
                let (left, date) = (countdown(day, today), day.format("%B %-d, %Y"));
                let mut menu = Menu::named(&format!("Demo Day: {left} ({date})"));
                menu.title = left;
                menu.action(&format!("Demo Day: {date}"), json!({"open": DEMO_DAY}));
                menu
            }
            None => {
                let mut menu = Menu::named("The next Demo Day has not been announced");
                menu.label("The next Demo Day has not been announced");
                menu.action("Open the Demo Day Page", json!({"open": DEMO_DAY}));
                menu
            }
        };
        menu.action("Open Bookface", json!({"open": BOOKFACE}));
        menu.command("Search Companies", "search-companies");
        Ok(menu)
    }

    async fn clicked(ctx: &ExtensionContext, _: &Value, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, ui::text(data, "open")).await.map(|_| ())
    }
}

fn countdown(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "today".into(),
        1 => "1 day".into(),
        days => format!("{days} days"),
    }
}

/// The date in a sentence like `The W27 Demo Day will be held on Wednesday, March 24th.` It names
/// no year, but the batch does.
fn announced(text: &str) -> Option<NaiveDate> {
    let (before, after) = text.split_once(" Demo Day will be held on ")?;
    let batch = before.split_whitespace().next_back()?;
    let year: i32 = batch.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()?;
    let words: Vec<_> = after.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).take(4).collect();
    words.windows(2).find_map(|pair| {
        let day = pair[1].trim_end_matches(|c: char| c.is_ascii_alphabetic());
        NaiveDate::parse_from_str(&format!("{} {day} {}", pair[0], 2000 + year % 100), "%B %d %Y").ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn the_announced_day() {
        assert_eq!(announced("🎉 The W27 Demo Day will be held on Wednesday, March 24th . Apply"), Some(day(2027, 3, 24)));
        assert_eq!(announced("The S2028 Demo Day will be held on September 1"), Some(day(2028, 9, 1)));
        for bad in ["", "The Demo Day will be held on March 3", "The W27 Demo Day will be held on Среда", "W27 Demo Day will be held on "] {
            assert_eq!(announced(bad), None, "{bad}");
        }
    }

    #[test]
    fn days_left() {
        assert_eq!(countdown(day(2027, 1, 1), day(2026, 12, 24)), "8 days");
        assert_eq!(countdown(day(2027, 1, 1), day(2026, 12, 31)), "1 day");
        assert_eq!(countdown(day(2027, 1, 1), day(2027, 1, 1)), "today");
    }

    #[test]
    fn batches_by_date() {
        let values = |today| batches(today).into_iter().map(|(value, _)| value).collect::<Vec<_>>();
        let winter = values(day(2026, 12, 24));
        assert_eq!(winter[..6], ["all", "w27", "f26", "s26", "p26", "w26"]);
        assert_eq!(winter[winter.len() - 2..], ["w06", "s05"]);
        assert_eq!(values(day(2026, 1, 5))[1..4], ["p26", "w26", "f25"]);
    }

    #[test]
    fn odd_companies() {
        assert_eq!(company(&json!({"name": "x"})), None);
        let bare = company(&json!({"id": 1, "website": "ftp://x", "teamSize": null, "longDescription": "Да *"})).unwrap();
        assert_eq!((&bare["website"], &bare["team"], &bare["text"]), (&json!(""), &json!(null), &json!("Да \\*")));
        assert_eq!(host("https://www.пример.рф/x"), "xn--e1afmkfd.xn--p1ai");
    }
}
