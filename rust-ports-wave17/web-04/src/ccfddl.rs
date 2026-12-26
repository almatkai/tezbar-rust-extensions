//! CCF Conference: computer science conferences with their ranks and deadlines, from the files of
//! the open project ccf-deadlines.
use crate::{
    kit::{self, fact, text, After, App, Fact, Fault, Page, Row, View},
    net::Service,
    yaml,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LIST: &str = "https://data.jsdelivr.com/v1/package/gh/ccfddl/ccf-deadlines@main/flat";
const FILES: &str = "https://cdn.jsdelivr.net/gh/ccfddl/ccf-deadlines@main";
const STORE: &str = "conferences";
/// After a day the files are asked for again.
const FRESH: i64 = 24 * 60 * 60;
/// There were 260 files in December 2026.
const MOST: usize = 1500;

struct Ccf;

fn service() -> Service {
    Service { name: "jsDelivr, which serves the list of conferences,", reason: |_| None, secret: String::new() }
}

/// The files of the conferences: `/conference/AI/aaai.yml`.
fn files(answer: &Value) -> Vec<String> {
    let names = kit::array(&answer["files"]).iter().map(|file| text(file, "name"));
    let good = |name: &&str| {
        let parts: Vec<&str> = name.split('/').collect();
        let plain = |part: &&str| !part.is_empty() && !part.starts_with('.') && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'));
        parts.len() > 3 && parts[0].is_empty() && parts[1] == "conference" && name.ends_with(".yml") && parts[1..].iter().all(plain)
    };
    names.filter(good).take(MOST).map(str::to_owned).collect()
}

fn word(value: &Value, most: usize) -> String {
    ui::clean_line(&kit::id(value), most)
}

/// What the list shows of one conference, with the latest of its years.
fn conference(raw: &Value) -> Option<Value> {
    let title = word(&raw["title"], 200);
    let year = |conf: &&Value| conf["year"].as_i64().unwrap_or(0);
    // Of two entries for one year the first counts.
    let latest = kit::array(&raw["confs"]).iter().rev().max_by_key(year);
    let latest = latest.map(|conf| {
        json!({
            "year": word(&conf["year"], 20), "date": word(&conf["date"], 200), "place": word(&conf["place"], 300), "timezone": word(&conf["timezone"], 60),
            "deadline": word(&conf["timeline"][0]["deadline"], 100), "link": web::safe_link(text(conf, "link")),
        })
    });
    let rank = &raw["rank"];
    (!title.is_empty()).then(|| {
        json!({
            "title": title, "description": word(&raw["description"], 600), "sub": word(&raw["sub"], 100),
            "ccf": word(&rank["ccf"], 20), "core": word(&rank["core"], 20), "thcpl": word(&rank["thcpl"], 20), "latest": latest,
        })
    })
}

/// The conferences of a file, or `None` when it is not one.
fn read(file: &str) -> Option<Vec<Value>> {
    Some(yaml::read(file)?.as_array()?.iter().filter_map(conference).collect())
}

/// Every file of the project, and how many could not be read.
async fn fetch() -> Result<(Vec<Value>, usize), Fault> {
    let names = files(&service().read(|| web::Request::get(LIST).timeout(20)).await?);
    if names.is_empty() {
        return Err(Fault::titled("No Conferences", "The project ccf-deadlines keeps its files in another place now, so they could not be found."));
    }
    let total = names.len();
    let jobs = names.into_iter().map(|name| async move {
        let service = service();
        let page = service.page(|| web::Request::get(format!("{FILES}{name}")).timeout(10).limit(512 * 1024)).await.ok()?;
        kit::blocking(move || read(&page)).await.ok()?
    });
    let read: Vec<Vec<Value>> = kit::together(jobs.collect(), 16).await.into_iter().flatten().collect();
    let missing = total - read.len();
    if missing > total / 2 {
        return Err(Fault::titled("No Conferences", format!("{missing} of the {total} files with the deadlines could not be loaded. Check your connection, then try again.")));
    }
    let mut rows: Vec<Value> = read.into_iter().flatten().collect();
    rows.sort_by_cached_key(|row| text(row, "title").to_lowercase());
    Ok((rows, missing))
}

/// Loads everything and keeps it for the next time.
async fn renew(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let (rows, missing) = fetch().await?;
    let kept = json!({"at": chrono::Utc::now().timestamp(), "rows": rows, "missing": missing});
    let copy = kept.clone();
    let save = move |store: &mut Value| {
        *store = copy;
        Ok(())
    };
    sdk::update_store(ctx, STORE, save).await?;
    show(screen, kept, "");
    Ok(())
}

fn show(screen: &mut Value, mut kept: Value, note: &str) {
    let missing = kept["missing"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    screen["note"] = json!(if note.is_empty() && missing > 0 { format!("{} could not be loaded", kit::count(missing, "file")) } else { note.to_owned() });
    screen["rows"] = kept.get_mut("rows").map(Value::take).unwrap_or(json!([]));
}

fn or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

fn overview(row: &Value) -> String {
    let latest = &row["latest"];
    let cell = |key: &str| ui::escape_markdown(or(text(latest, key), "Not announced")).replace('\n', " ");
    let website = text(latest, "link");
    // Brackets would end the address early.
    let website = if website.is_empty() { "Not announced".into() } else { format!("[{}]({})", ui::escape_markdown(website), website.replace('(', "%28").replace(')', "%29").replace('|', "%7C")) };
    format!("**Next Conference**\n\n| Information | Value |\n| --- | --- |\n| Date | {} |\n| Location | {} |\n| Deadline | {} |\n| Website | {website} |", cell("date"), cell("place"), cell("deadline"))
}

fn facts(row: &Value) -> Vec<Fact> {
    let mut facts = vec![
        fact("Conference", text(row, "title")),
        fact("Description", text(row, "description")),
        Fact::Line,
        fact("Category", text(row, "sub")),
        fact("CCF Rank", or(text(row, "ccf"), "N/A")),
        fact("CORE Rank", or(text(row, "core"), "N/A")),
        fact("THCPL Rank", or(text(row, "thcpl"), "N/A")),
    ];
    let latest = &row["latest"];
    if latest.is_object() {
        facts.extend([
            Fact::Line,
            fact("Next Conference", text(latest, "year")),
            fact("Next Deadline", or(text(latest, "deadline"), "N/A")),
            fact("Timezone", or(text(latest, "timezone"), "N/A")),
        ]);
    }
    facts
}

impl App for Ccf {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true, "details": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        // A copy that cannot be read is replaced below.
        let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let usable = !kit::array(&kept["rows"]).is_empty();
        let age = kept["at"].as_i64().map_or(i64::MAX, |at| chrono::Utc::now().timestamp().saturating_sub(at));
        if usable && (0..FRESH).contains(&age) {
            show(screen, kept, "");
            return Ok(());
        }
        match renew(ctx, screen).await {
            Err(_) if usable => {
                let day = kept["at"].as_i64().and_then(|at| chrono::DateTime::from_timestamp(at, 0)).map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
                show(screen, kept, &format!("Could not be refreshed, saved on {}", day.unwrap_or("an earlier day".into())));
                Ok(())
            }
            result => result,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let details = screen["details"] == true;
        let (found, more) = kit::matching(screen, |row| [text(row, "title"), text(row, "sub"), text(row, "description")].join(" "));
        let mut rows = vec![];
        for (place, row) in found.into_iter().enumerate() {
            let latest = &row["latest"];
            let mut actions = vec![];
            if let Some(link) = latest["link"].as_str() {
                actions.push(view.action("Open Conference Website", "open", link));
            }
            actions.push(view.action("Refresh Data", "renew", Value::Null));
            kit::key(view, "r");
            actions.push(view.action("Toggle Detail View", "details", Value::Null));
            kit::key(view, "d");
            actions.push(kit::copy(view, "Copy Conference Info", &format!("{}: {}", text(row, "title"), text(row, "description")), "Conference info copied"));
            kit::key(view, "c");
            let accessories = vec![kit::note(format!("CCF: {}", or(text(row, "ccf"), "N/A"))), kit::note(or(text(latest, "place"), "Location unknown"))];
            let id = format!("{place}-{}", text(row, "title"));
            let mut item = Row { id: &id, title: text(row, "title"), subtitle: text(row, "sub"), icon: kit::glyph("📅"), accessories, actions }.build();
            if details {
                kit::aside(&mut item, &overview(row), &facts(row));
            }
            rows.push(item);
        }
        let rows = if rows.is_empty() {
            let again = view.action("Refresh Data", "renew", Value::Null);
            vec![ui::empty("List.EmptyView", "No Conferences Found", "Search for the short name, the full name or the category of a conference.", &[again])]
        } else {
            let note = text(screen, "note");
            vec![ui::section(&if note.is_empty() { "Conferences".into() } else { format!("Conferences ({note})") }, rows)]
        };
        let mut props = kit::searched("Search conferences...", screen, more);
        props["isShowingDetail"] = json!(details);
        Page::new("CCF Conferences", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "renew" => {
                renew(ctx, screen).await?;
                Ok(After::Said("Data refreshed".into(), kit::count(kit::array(&screen["rows"]).len(), "conference")))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ccf, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_conferences_are_asked_for() {
        let answer = json!({"files": [{"name": "/conference/AI/a+b.yml"}, {"name": "/conference/types.yml"}, {"name": "/conference/AI/../x.yml"}, {"name": "/conference/AI/x.yml?y"},
            {"name": "/accept/AI/x.yml"}, {"name": "/conference/AI/x.json"}, {"name": 4}]});
        assert_eq!(files(&answer), ["/conference/AI/a+b.yml"]);
        assert!(files(&json!([])).is_empty());
    }

    #[test]
    fn the_latest_year_counts() {
        let file = "- title: TEST\n  description: A Test\n  sub: AI\n  rank: {ccf: A, core: A*}\n  confs:\n  - year: 2027\n    link: https://a.example/(x)|y\n    date: 1\n    place: 'Алматы'\n    timeline:\n    - deadline: '2026-08-01 23:59:59'\n    - deadline: later\n    timezone: UTC-12\n  - year: 2026\n    place: Old\n- sub: no title\n- title: BARE\n";
        let rows = read(file).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["latest"], json!({"year": "2027", "date": "1", "place": "Алматы", "timezone": "UTC-12", "deadline": "2026-08-01 23:59:59", "link": "https://a.example/(x)|y"}));
        assert!(overview(&rows[0]).ends_with("| Website | [https://a\\.example/\\(x\\)\\|y](https://a.example/%28x%29%7Cy) |"), "{}", overview(&rows[0]));
        assert_eq!((facts(&rows[0]).len(), facts(&rows[1]).len()), (11, 7));
        assert!(rows[1]["latest"].is_null() && overview(&rows[1]).contains("| Deadline | Not announced |"));
        for bad in ["", "title: x", "- [", "\u{0}"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
