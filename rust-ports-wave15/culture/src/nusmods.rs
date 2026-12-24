//! Courses of the National University of Singapore, from the public NUSMods data, and the
//! reviews students left on Disqus.
use crate::html::{self, Tree};
use crate::shared::{self, common, failure, list, plain, with_icon, with_panel, Page, ACT, MORE, PAGE, RUN, SEARCH};
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const API: &str = "https://api.nusmods.com/v2";
const SITE: &str = "https://nusmods.com";
const DISQUS: &str = "https://disqus.com/api/3.0";
const NEW_KEY: &str = "https://disqus.com/api/applications/register/";

struct Course {
    code: String,
    title: String,
    semesters: String,
    /// For searching.
    plain: String,
}

struct Courses {
    year: String,
    all: Vec<Course>,
}

/// This academic year and the one before. The data of a new year appears in July.
fn years(today: NaiveDate) -> [String; 2] {
    let first = today.year() - i32::from(today.month() < 7);
    [first, first - 1].map(|year| format!("{year}-{}", year + 1))
}

fn semester(number: u64) -> String {
    match number {
        3 => "Special Term I".into(),
        4 => "Special Term II".into(),
        n => format!("Semester {n}"),
    }
}

fn read_courses(answer: &Value) -> Vec<Course> {
    let course = |row: &Value| {
        let (code, title) = (ui::clean_line(ui::text(row, "moduleCode"), 40), ui::clean_line(ui::text(row, "title"), 300));
        // The code becomes part of an address.
        if code.is_empty() || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let semesters: Vec<String> = list(&row["semesters"]).iter().filter_map(Value::as_u64).map(semester).collect();
        let plain = plain(&format!("{code} {title}"));
        Some(Course { code, title, semesters: semesters.join(", "), plain })
    };
    list(answer).iter().filter_map(course).collect()
}

async fn courses(force: bool) -> Result<Arc<Courses>, String> {
    static LOADED: Mutex<Option<Arc<Courses>>> = Mutex::const_new(None);
    let [year, before] = years(Local::now().date_naive());
    let mut loaded = LOADED.lock().await;
    if let Some(known) = loaded.as_ref().filter(|known| !force && (known.year == year || known.year == before)) {
        return Ok(known.clone());
    }
    let get = |year: &str| web::Request::get(format!("{API}/{year}/moduleList.json")).timeout(20).send();
    let mut reply = get(&year).await?;
    let mut found = year;
    if matches!(reply.status, 403 | 404) {
        reply = get(&before).await?;
        found = before;
    }
    let all = read_courses(&reply.success()?.json()?);
    if all.is_empty() {
        return Err(format!("NUSMods has no courses for {found} yet"));
    }
    let known = Arc::new(Courses { year: found, all });
    *loaded = Some(known.clone());
    Ok(known)
}

/// "CS1010:D" asks for a grade.
fn requirement(text: &str) -> String {
    match text.split_once(':') {
        Some((code, grade)) if grade.len() <= 2 && !grade.is_empty() => format!("{code} (at least {grade})"),
        _ => text.to_owned(),
    }
}

fn tree(node: &Value, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    if let Some(text) = node.as_str() {
        out.push_str(&format!("{indent}- {}\n", ui::escape_markdown(&requirement(text))));
        return;
    }
    let (heading, children) = if node["and"].is_array() {
        ("All of:".to_owned(), &node["and"])
    } else if node["or"].is_array() {
        ("One of:".to_owned(), &node["or"])
    } else {
        (format!("At least {} of:", node["nOf"][0]), &node["nOf"][1])
    };
    let children = list(children);
    if children.is_empty() || depth > 12 {
        return;
    }
    out.push_str(&format!("{indent}- {heading}\n"));
    children.iter().for_each(|child| tree(child, depth + 1, out));
}

fn workload(value: &Value) -> String {
    let kinds = ["Lecture", "Tutorial", "Lab", "Project", "Preparation"];
    match value {
        Value::String(text) => ui::escape_markdown(text),
        Value::Array(hours) => {
            let line = |(kind, hours): (&&str, &Value)| format!("- {kind}: {hours} h\n");
            kinds.iter().zip(hours).filter(|(_, h)| h.is_number()).map(line).collect()
        }
        _ => String::new(),
    }
}

/// "0900" as "09:00".
fn clock(raw: &str) -> String {
    match (raw.get(..2), raw.get(2..4)) {
        (Some(hours), Some(minutes)) if raw.len() == 4 && raw.bytes().all(|b| b.is_ascii_digit()) => format!("{hours}:{minutes}"),
        _ => raw.to_owned(),
    }
}

/// Exams are held in Singapore, so that is the time shown.
fn exam(raw: &str) -> String {
    let time = DateTime::parse_from_rfc3339(raw).ok().zip(FixedOffset::east_opt(8 * 3600));
    time.map(|(time, zone)| time.with_timezone(&zone).format("%A, %B %-d, %Y, %H:%M (Singapore)").to_string()).unwrap_or_default()
}

fn timetable(slots: &Value) -> String {
    // Group numbers sort as numbers, "2" before "10".
    let mut groups: BTreeMap<(String, u64, String), Vec<String>> = BTreeMap::new();
    for slot in list(slots) {
        let group = ui::text(slot, "classNo").to_owned();
        let key = (ui::text(slot, "lessonType").to_owned(), group.parse().unwrap_or(u64::MAX), group);
        let mut line = format!("{} {}–{}", ui::text(slot, "day"), clock(ui::text(slot, "startTime")), clock(ui::text(slot, "endTime")));
        if !ui::text(slot, "venue").is_empty() {
            line.push_str(&format!(", {}", ui::text(slot, "venue")));
        }
        if let Some(size) = slot["size"].as_u64().filter(|n| *n > 0) {
            line.push_str(&format!(", {size} places"));
        }
        let lines = groups.entry(key).or_default();
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    let mut out = String::new();
    let mut kind = String::new();
    for ((lesson, _, group), lines) in groups {
        if lesson != kind {
            out.push_str(&format!("\n#### {}\n\n", ui::escape_markdown(&lesson)));
            kind = lesson;
        }
        out.push_str(&format!("- **{}:** {}\n", ui::escape_markdown(&group), ui::escape_markdown(&lines.join("; "))));
    }
    out
}

fn describe(course: &Value) -> String {
    let text = |key: &str| ui::escape_markdown(ui::text(course, key).trim()).replace('\n', "\n\n");
    let mut out = format!("# {}: {}\n\n{}\n", text("moduleCode"), text("title"), text("description"));
    let mut part = |title: &str, body: &str| {
        if !body.trim().is_empty() {
            out.push_str(&format!("\n## {title}\n\n{}\n", body.trim()));
        }
    };
    part("Additional Information", &text("additionalInformation"));
    part("Weekly Workload", &workload(&course["workload"]));
    let mut needed = String::new();
    tree(&course["prereqTree"], 0, &mut needed);
    part("Prerequisites", &format!("{}\n\n{needed}", text("prerequisite")));
    part("Corequisites", &text("corequisite"));
    part("Preclusions", &text("preclusion"));
    for data in list(&course["semesterData"]) {
        let mut body = String::new();
        let date = exam(ui::text(data, "examDate"));
        if !date.is_empty() {
            body.push_str(&format!("**Exam:** {}", ui::escape_markdown(&date)));
            if let Some(minutes) = data["examDuration"].as_u64() {
                body.push_str(&format!(", {minutes} minutes"));
            }
            body.push('\n');
        }
        body.push_str(&timetable(&data["timetable"]));
        let body = if body.trim().is_empty() { "No timetable yet.".into() } else { body };
        part(&semester(data["semester"].as_u64().unwrap_or_default()), &body);
    }
    if out.len() > 120_000 {
        out = ui::bounded(&out, 120_000);
        out.push_str("\n\n… The rest of the timetable is on NUSMods.");
    }
    out
}

/// "18 May 2024, 14:05". Disqus gives times in UTC without saying so.
fn posted(raw: &str) -> String {
    let time = DateTime::parse_from_rfc3339(&format!("{}Z", raw.trim_end_matches('Z')));
    time.map(|t| t.with_timezone(&Local).format("%-d %b %Y, %H:%M").to_string()).unwrap_or_default()
}

/// Best first. `Err` with `true` means that the key is the problem.
async fn reviews(key: &str, code: &str) -> Result<Vec<Value>, (String, bool)> {
    let get = |path: &str, query: &[(&str, &str)]| {
        let url = url::Url::parse_with_params(&format!("{DISQUS}{path}"), query);
        async move {
            let url = url.map_err(|_| ("The course code cannot be looked up".to_owned(), false))?;
            let reply = web::Request::get(url.as_str()).timeout(20).send().await.map_err(|e| (e, false))?;
            let body = reply.json().unwrap_or_default();
            match (reply.status, body["code"].as_i64()) {
                (200, Some(0)) => Ok(body["response"].clone()),
                // There is no thread for this course.
                (400, Some(2)) => Ok(Value::Null),
                (401 | 403, _) | (_, Some(5 | 11 | 12)) => Err(("Disqus did not accept the API key. Check it in the settings.".into(), true)),
                (429, _) | (_, Some(13 | 14)) => Err(("Disqus allows no more requests for now. Try again later.".into(), false)),
                (status, _) => Err((format!("Disqus could not answer (HTTP {status}). Try again later."), false)),
            }
        }
    };
    let common = [("api_key", key), ("forum", "nusmods-prod")];
    let thread = get("/threads/details.json", &[common[0], common[1], ("thread:ident", code)]).await?;
    let id = ui::text(&thread, "id");
    if id.is_empty() {
        return Ok(vec![]);
    }
    let posts = get("/posts/list.json", &[common[0], common[1], ("thread", id), ("limit", "100")]).await?;
    let mut posts: Vec<Value> = list(&posts).iter().filter(|p| p["isDeleted"] != true && p["isSpam"] != true).cloned().collect();
    let score = |post: &Value| post["likes"].as_i64().unwrap_or(0) - post["dislikes"].as_i64().unwrap_or(0);
    posts.sort_by_key(|post| std::cmp::Reverse(score(post)));
    Ok(posts)
}

fn review(view: &mut ui::View, index: usize, post: &Value, course_link: &str) -> Value {
    let author = &post["author"];
    let anonymous = author["isAnonymous"] == true;
    let names = [ui::text(author, "name"), ui::text(author, "username"), "Unknown"];
    let name = names.into_iter().find(|n| !n.trim().is_empty()).filter(|_| !anonymous).unwrap_or("Anonymous");
    let message = Tree::parse(ui::text(post, "message"));
    let mut actions = vec![
        view.action("Open Course in NUSMods", "open", course_link),
        view.action("Copy Comment", "copy", message.text(Tree::ROOT, |_| false)),
    ];
    if let Some(profile) = web::safe_link(ui::text(author, "profileUrl")).filter(|_| !anonymous) {
        actions.push(view.action("View Author Profile", "open", profile));
    }
    let count = |key: &str| post[key].as_i64().unwrap_or(0);
    let accessory = format!("👍 {}  👎 {}", count("likes"), count("dislikes"));
    let edited = if post["isEdited"] == true { "edited" } else { "" };
    let row = ui::list_item(&format!("post-{index}"), &ui::clean_line(name, 100), edited, Some(&accessory), actions);
    let facts = [("Author", name.to_owned()), ("Posted", posted(ui::text(post, "createdAt")))];
    let text = html::markdown(&message, Tree::ROOT, |_| false);
    with_panel(with_icon(row, "💬"), &ui::bounded(&text, 40_000), &facts)
}

async fn show_reviews(state: &mut Value, preferences: &Value) -> Value {
    let code = ui::text(state, "course").to_owned();
    let link = format!("{SITE}/courses/{code}");
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let key = ui::text(preferences, "disqus_api_key").trim();
    let mut detail = false;
    let rows = if key.is_empty() {
        let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Get Disqus API Key", "open", NEW_KEY), view.action("Open Course in NUSMods", "open", link)];
        let text = "Reviews are kept by Disqus. Register an application there (free) and paste its public API key into the settings.";
        vec![ui::empty("List.EmptyView", "Reviews need a Disqus API key", text, &actions)]
    } else {
        match reviews(key, &code).await {
            Err((reason, settings)) => vec![failure(&mut view, "The reviews could not be loaded", &reason, &link, settings)],
            Ok(posts) if posts.is_empty() => {
                let actions = [view.action("Open Course in NUSMods", "open", link), view.action("Refresh", "refresh", Value::Null)];
                vec![ui::empty("List.EmptyView", "No reviews yet", &format!("Nobody has written about {code}."), &actions)]
            }
            Ok(posts) => {
                detail = true;
                posts.iter().enumerate().map(|(index, post)| review(&mut view, index, post, &link)).collect()
            }
        }
    };
    let mut root = shared::local_list("Search reviews", rows);
    root["props"]["isShowingDetail"] = json!(detail);
    root["props"]["backActionId"] = json!(back);
    view.finish(state, &format!("{code}: Reviews"), root)
}

async fn show_course(state: &mut Value, year: &str) -> Value {
    let code = ui::text(state, "course").to_owned();
    let link = format!("{SITE}/courses/{code}");
    let mut view = ui::View::default();
    let loaded = web::Request::get(format!("{API}/{year}/modules/{code}.json")).timeout(20).json().await;
    let loaded = loaded.and_then(|course| match ui::text(&course, "moduleCode") {
        "" => Err("NUSMods sent an answer that could not be read".into()),
        _ => Ok(course),
    });
    let page = match loaded {
        Err(reason) => Page {
            title: &code,
            markdown: format!("# {code}\n\nThe course could not be loaded. {}", ui::escape_markdown(&reason)),
            actions: vec![view.action("Refresh", "refresh", Value::Null), view.action("Open in NUSMods", "open", link)],
            facts: vec![],
            back: true,
        },
        Ok(course) => {
            let text = |key: &str| ui::text(&course, key).to_owned();
            let requirements: Vec<&str> = list(&course["fulfillRequirements"]).iter().filter_map(Value::as_str).collect();
            Page {
                title: &code,
                markdown: describe(&course),
                actions: vec![
                    view.action("Open in NUSMods", "open", link),
                    view.action("View Reviews", "reviews", Value::Null),
                    view.action("Copy Module Code", "copy", code.as_str()),
                ],
                facts: vec![
                    ("Module Code", code.clone()),
                    ("Academic Year", text("acadYear")),
                    ("Department", text("department")),
                    ("Faculty", text("faculty")),
                    ("Credits", text("moduleCredit")),
                    ("Grading", text("gradingBasisDescription")),
                    ("Fulfils", requirements.join(", ")),
                ],
                back: true,
            }
        }
    };
    page.show(view, state)
}

fn show_list(state: &mut Value, known: &Courses) -> Value {
    let query = ui::text(state, "query").to_owned();
    let wanted = plain(&query);
    let limit = PAGE * state["pages"].as_u64().unwrap_or(1).clamp(1, 100) as usize;
    let code = wanted.replace(' ', "");
    let mut found: Vec<&Course> =
        known.all.iter().filter(|c| wanted.is_empty() || c.plain.contains(&wanted) || c.plain.starts_with(&code)).collect();
    // Codes that begin with the search come first.
    found.sort_by_key(|c| !c.plain.starts_with(&code));
    let mut view = ui::View::default();
    let mut rows: Vec<Value> = found
        .iter()
        .take(limit)
        .map(|course| {
            let actions = vec![
                view.action("Show Details", "course", course.code.as_str()),
                view.action("Open in NUSMods", "open", format!("{SITE}/courses/{}", course.code)),
                view.action("Copy Module Code", "copy", course.code.as_str()),
            ];
            ui::list_item(&course.code, &course.code, &course.title, Some(&course.semesters), actions)
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No courses found", "Try a course code such as CS2030, or a word of the title.", &[]));
    }
    let placeholder = format!("Search courses of {}", known.year.replace('-', "/"));
    let mut root = shared::search_list(&query, &placeholder, rows);
    root["props"]["pagination"] = json!({"hasMore": found.len() > limit});
    view.finish(state, "NUS Courses", root)
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::term(payload)}),
        SEARCH => {
            state["query"] = shared::term(payload).into();
            state["pages"] = json!(1);
        }
        MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1) + 1),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "course" => state["course"] = data,
                    "reviews" => state["reviews"] = json!(true),
                    "back" if state["reviews"] == true => state["reviews"] = json!(false),
                    "back" => state["course"] = Value::Null,
                    "refresh" => force = !state["course"].is_string(),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if state["reviews"] == true {
        return Ok(show_reviews(state, &payload["preferences"]).await);
    }
    Ok(match courses(force).await {
        Ok(known) if state["course"].is_string() => show_course(state, &known.year).await,
        Ok(known) => show_list(state, &known),
        Err(reason) => {
            let mut view = ui::View::default();
            let row = failure(&mut view, "The courses could not be loaded", &reason, SITE, false);
            view.finish(state, "NUS Courses", shared::search_list("", "Search courses", vec![row]))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_academic_year_begins_in_july() {
        let of = |text: &str| years(text.parse().unwrap());
        assert_eq!(of("2026-06-30"), ["2025-2026", "2024-2025"]);
        assert_eq!(of("2026-07-01"), ["2026-2027", "2025-2026"]);
    }

    #[test]
    fn courses_are_checked() {
        let answer = json!([
            {"moduleCode": "CS2030S", "title": "Programming Methodology II", "semesters": [1, 2, 3]},
            {"moduleCode": "../x", "title": "bad"}, {"title": "no code"}, 5,
        ]);
        let found = read_courses(&answer);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].semesters, "Semester 1, Semester 2, Special Term I");
        assert!(read_courses(&json!({"error": 1})).is_empty());
    }

    #[test]
    fn requirements_become_a_tree() {
        let mut out = String::new();
        tree(&json!({"and": ["CS1010:D", {"or": ["MA1301", {"nOf": [2, ["PC1:C", "X"]]}]}]}), 0, &mut out);
        let expected = "- All of:\n  - CS1010 \\(at least D\\)\n  - One of:\n    - MA1301\n    - At least 2 of:\n      - PC1 \\(at least C\\)\n      - X\n";
        assert_eq!(out, expected);
        for bad in [Value::Null, json!(5), json!({"and": []}), json!({"nOf": [1]})] {
            let mut out = String::new();
            tree(&bad, 0, &mut out);
            assert_eq!(out, "");
        }
    }

    #[test]
    fn details_show_exam_and_timetable() {
        let slot = |group: &str, day: &str| json!({"classNo": group, "lessonType": "Lecture", "day": day, "startTime": "1000", "endTime": "1200", "venue": "LT27", "size": 50});
        let course = json!({
            "moduleCode": "CS1", "title": "A_B", "description": "First.\nSecond.",
            "workload": [2, 1, 0, 3, 3.5],
            "semesterData": [{"semester": 1, "examDate": "2026-11-25T01:00:00.000Z", "examDuration": 120,
                "timetable": [slot("10", "Friday"), slot("2", "Monday"), slot("2", "Monday")]}, {"semester": 3}],
        });
        let text = describe(&course);
        assert!(text.starts_with("# CS1: A\\_B\n\nFirst\\.\n\nSecond\\.\n"), "{text}");
        assert!(text.contains("- Preparation: 3.5 h"), "{text}");
        assert!(text.contains("**Exam:** Wednesday, November 25, 2026, 09:00 \\(Singapore\\), 120 minutes"), "{text}");
        assert!(text.contains("- **2:** Monday 10:00–12:00, LT27, 50 places\n- **10:** Friday"), "{text}");
        assert!(text.contains("## Special Term I\n\nNo timetable yet."), "{text}");
        assert!(!text.contains("Prerequisites"));
        assert_eq!(workload(&json!("See the course page")), "See the course page");
        assert_eq!((clock("0900"), clock("жж"), clock("")), ("09:00".into(), "жж".into(), String::new()));
        assert_eq!(exam("soon"), "");
    }
}
