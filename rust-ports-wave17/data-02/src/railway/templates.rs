//! The public templates, which need no token, and those of the user's workspaces.
use super::{api::{self, Rail}, look};
use crate::kit::{self, array, id, text, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui;

const OF_WORKSPACE: &str = "workspace:";
/// With the panels open, more rows would be too much for one view.
const MOST: usize = 500;

/// Another filter starts again. Templates of a workspace are filtered here, the others by Railway.
pub fn choose(screen: &mut Value, filter: &str) {
    screen["local"] = json!(filter.starts_with(OF_WORKSPACE));
    screen["filter"] = json!(filter);
}

pub async fn load(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    if screen["workspaces"].is_null() && !rail.token.is_empty() {
        // The public templates are there without them.
        screen["workspaces"] = json!(rail.workspaces().await.unwrap_or_default());
    }
    let filter = text(screen, "filter").to_owned();
    let workspace = filter.strip_prefix(OF_WORKSPACE);
    let appending = screen["appending"] == true;
    let mut rows = if appending { array(&screen["rows"]).to_vec() } else { vec![] };
    let mut after = if appending { screen["cursor"].clone() } else { Value::Null };
    let (known, query) = (rows.len(), text(screen, "query").to_owned());
    // A page can be without a verified template; then the next ones are asked for.
    for _ in 0..4 {
        let page = match workspace {
            Some(workspace) => rail.ask(api::WORKSPACE_TEMPLATES, json!({"workspaceId": workspace, "first": 50, "after": after})).await?["workspaceTemplates"].take(),
            None => api::public("templateSearch", api::TEMPLATES, json!({"query": query, "first": 50, "after": after})).await?["templateSearch"].take(),
        };
        for template in api::nodes(&page) {
            if (filter != "verified" || template["isVerified"] == true) && !rows.iter().any(|row| row["id"] == template["id"]) {
                rows.push(template);
            }
        }
        after = json!(api::cursor(&page));
        if rows.len() > known || after.is_null() {
            break;
        }
    }
    screen["more"] = json!(!after.is_null() && rows.len() < MOST);
    (screen["cursor"], screen["rows"]) = (after, json!(rows));
    Ok(())
}

pub async fn load_readme(screen: &mut Value) -> Result<(), Fault> {
    if screen["readme"].is_null() {
        let data = api::public("templateDetail", api::TEMPLATE, json!({"code": screen["code"]})).await?;
        screen["readme"] = json!(text(&data["template"], "readme"));
    }
    Ok(())
}

fn page_url(code: &str) -> String {
    format!("{}/template/{}", api::WEB, sdk::encode_component(code))
}

fn deploy_url(code: &str) -> String {
    format!("{}/new/template/{}", api::WEB, sdk::encode_component(code))
}

fn health_color(score: f64) -> &'static str {
    match score {
        _ if score >= 90.0 => "green",
        _ if score >= 70.0 => "yellow",
        _ => "red",
    }
}

fn short_count(count: u32) -> String {
    let value = f64::from(count);
    match count {
        ..1000 => count.to_string(),
        1000..10_000 => format!("{:.1}k", value / 1000.0),
        10_000..1_000_000 => format!("{:.0}k", value / 1000.0),
        _ => format!("{:.1}M", value / 1_000_000.0),
    }
}

fn count(template: &Value) -> u32 {
    template["deploymentCount"].as_u64().and_then(|count| u32::try_from(count).ok()).unwrap_or(0)
}

fn state(template: &Value) -> (&'static str, &'static str) {
    match text(template, "status") {
        "PUBLISHED" => ("Published", "green"),
        "HIDDEN" => ("Hidden", "orange"),
        _ => ("Unpublished", "secondary-text"),
    }
}

fn accessories(template: &Value) -> Vec<Value> {
    let score = kit::number(&template["healthScore"]);
    vec![
        kit::tag(if template["isVerified"] == true { "Verified" } else { "" }, "blue"),
        kit::tag(score.map(|score| format!("{score:.0}")).unwrap_or_default(), score.map_or("", health_color)),
        kit::note(format!("{} deploys", short_count(count(template)))),
    ]
}

fn facts(template: &Value) -> Vec<Fact> {
    let score = kit::number(&template["healthScore"]);
    let health = score.map_or_else(|| kit::fact("Health Score", "No score"), |score| kit::tagged("Health Score", format!("{score:.0}"), health_color(score)));
    vec![
        kit::fact("Creator", text(template, "creatorName")), kit::fact("Verified", if template["isVerified"] == true { "Yes" } else { "No" }), health,
        kit::fact("Deployments", look::grouped(&count(template).to_string())), Fact::Line, kit::linked("Template Page", "Open", &page_url(text(template, "code"))),
    ]
}

fn heading(template: &Value) -> String {
    let mut markdown = format!("# {}", ui::escape_markdown(text(template, "name")));
    let image = text(template, "image");
    if image.starts_with("https://") && !image.contains(|c: char| c.is_whitespace() || "()<>".contains(c)) {
        markdown.push_str(&format!("\n\n![Icon]({image})"));
    }
    format!("{markdown}\n\n{}", ui::escape_markdown(&ui::bounded(text(template, "description"), 2000)))
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (filter, details) = (text(screen, "filter"), screen["details"] == true);
    let mine = filter.starts_with(OF_WORKSPACE);
    let all = array(&screen["rows"]);
    let (found, hidden) = if mine {
        kit::window(screen, all.iter(), |one| format!("{} {} {}", text(one, "name"), text(one, "category"), text(one, "description")))
    } else {
        (all.iter().collect(), false)
    };
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    kit::key(view, &["cmd", "shift"], "d");
    let mut rows = vec![];
    for template in found {
        let code = text(template, "code");
        let mut ids = vec![view.action("Deploy on Railway", "open", deploy_url(code)), view.action("View Template", "open", page_url(code))];
        kit::key(view, &["cmd"], "o");
        ids.extend([toggle.clone(), view.action("Show Readme", "readme", json!({"code": code}))]);
        ids.extend([kit::copy(view, "Copy Template URL", &page_url(code), "Copied Template URL"), kit::copy(view, "Copy Deploy URL", &deploy_url(code), "Copied Deploy URL"), kit::refresh(view)]);
        let subtitle = if details { "" } else { text(template, if mine { "category" } else { "creatorName" }) };
        let (label, color) = state(template);
        let accessories = if mine { vec![kit::tag(label, color)] } else if details { vec![] } else { accessories(template) };
        let mut row = Row { id: &id(&template["id"]), title: text(template, "name"), subtitle, icon: super::picture(text(template, "image")), accessories, actions: ids }.build();
        if details {
            kit::aside(&mut row, &heading(template), if mine { vec![] } else { facts(template) });
        }
        rows.push(row);
    }
    let empty = rows.is_empty();
    let mut children = if empty {
        let ids = [kit::refresh(view)];
        let about = match filter {
            _ if mine => "This workspace has no templates",
            "verified" => "Try switching to All Templates",
            _ => "Try a different search term",
        };
        vec![ui::empty("List.EmptyView", "No Templates Found", about, &ids)]
    } else {
        let title = if mine { "Workspace Templates" } else if text(screen, "query").is_empty() { "Popular Templates" } else { "Results" };
        vec![ui::section(title, rows)]
    };
    let workspaces: Vec<(String, &str)> = array(&screen["workspaces"]).iter().map(|one| (format!("{OF_WORKSPACE}{}", text(one, "id")), text(one, "name"))).collect();
    let options = [("all", "All Templates"), ("verified", "Verified Only")].into_iter().chain(workspaces.iter().map(|(id, name)| (id.as_str(), *name)));
    children.push(view.dropdown("Filter Templates", filter, "template-filter", options));
    let mut root = kit::searchable(screen, if mine { "Filter workspace templates" } else { "Search Railway templates" }, hidden, children);
    root["props"]["isShowingDetail"] = json!(details && !empty);
    Page::new("Templates", root)
}

/// The readme of a workspace template is known already; the others are asked for one at a time.
pub fn readme_screen(screen: &Value, code: &str) -> Value {
    let template = array(&screen["rows"]).iter().find(|row| row["code"] == code).unwrap_or(&Value::Null);
    json!({"kind": "readme", "code": code, "name": template["name"], "heading": heading(template), "readme": template["readme"]})
}

pub fn draw_readme(screen: &Value, view: &mut View) -> Page {
    let (code, readme) = (text(screen, "code"), text(screen, "readme"));
    let actions = vec![
        view.action("Deploy on Railway", "open", deploy_url(code)), view.action("View Template", "open", page_url(code)),
        kit::copy(view, "Copy Template URL", &page_url(code), "Copied Template URL"), kit::copy(view, "Copy Deploy URL", &deploy_url(code), "Copied Deploy URL"),
    ];
    let markdown = if readme.trim().is_empty() { text(screen, "heading") } else { readme };
    Page::new(text(screen, "name"), kit::detail(markdown, vec![], actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_scores() {
        assert_eq!([0, 999, 1500, 25_400, 1_250_000].map(short_count), ["0", "999", "1.5k", "25k", "1.2M"]);
        assert_eq!([95.0, 70.0, 10.0].map(health_color), ["green", "yellow", "red"]);
        assert_eq!((count(&json!({"deploymentCount": -1})), state(&json!({})).0), (0, "Unpublished"));
    }

    #[test]
    fn headings_hold_no_foreign_markup() {
        let shown = heading(&json!({"name": "*Шаблон*", "image": "https://x.example/a b", "description": null}));
        assert!(!shown.contains("# *") && !shown.contains("!["), "{shown}");
        assert!(heading(&json!({"image": "https://x.example/a.png"})).contains("![Icon](https://x.example/a.png)"));
        assert_eq!(deploy_url("a/б"), "https://railway.com/new/template/a%2F%D0%B1");
    }
}
