//! Search RubyGems: find gems, then their links, Gemfile line and full details.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://rubygems.org/api/v1";
/// The service answers with this many gems per page.
const ROWS: usize = 30;
const SPEC: Spec = Spec {
    title: "Search RubyGems",
    placeholder: "Search rubygems.org",
    hint: "Type a gem name, such as rails",
};
/// Every address a gem can publish, in the order of the options screen.
const LINKS: [(&str, &str); 11] = [
    ("project_uri", "RubyGems Page"),
    ("homepage_uri", "Homepage"),
    ("source_code_uri", "Source Code"),
    ("documentation_uri", "Documentation"),
    ("changelog_uri", "Changelog"),
    ("bug_tracker_uri", "Bug Tracker"),
    ("wiki_uri", "Wiki"),
    ("mailing_list_uri", "Mailing List"),
    ("funding_uri", "Funding"),
    ("gem_uri", "Gem File"),
    ("license_uri", "License"),
];

fn read(reply: &Value) -> Result<Found, String> {
    let gems = reply.as_array().ok_or("RubyGems returned an unexpected answer")?;
    let rows: Vec<Value> = gems
        .iter()
        .filter(|gem| !ui::text(gem, "name").is_empty())
        .map(|gem| {
            let links: serde_json::Map<String, Value> = LINKS
                .iter()
                .filter_map(|(key, _)| Some(((*key).to_owned(), json!(web::safe_link(gem[*key].as_str()?)?))))
                .collect();
            json!({
                "name": kit::line(gem, "name", 200), "version": kit::line(gem, "version", 60),
                "info": kit::line(gem, "info", 600), "downloads": gem["downloads"].as_u64().unwrap_or_default(),
                "links": links,
            })
        })
        .collect();
    Ok(Found { more: gems.len() >= ROWS, rows })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    if query.is_empty() {
        return Ok(Found { rows: vec![], more: false });
    }
    let url = kit::address(&format!("{API}/search.json"), &[("query", query), ("page", &page.to_string())]);
    web::Request::get(url).timeout(20).json().await.and_then(|reply| read(&reply))
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

fn gemfile_line(gem: &Value) -> String {
    format!("gem '{}', '~> {}'", ui::text(gem, "name"), ui::text(gem, "version"))
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|gem| {
            let mut actions = vec![view.action("Show Options", "options", gem.clone())];
            kit::open(&mut view, &mut actions, "Open Source Code", ui::text(&gem["links"], "source_code_uri"));
            kit::open(&mut view, &mut actions, "Open Homepage", ui::text(&gem["links"], "homepage_uri"));
            actions.push(view.action("Copy Gemfile Line", "copy", gemfile_line(gem)));
            let downloads = format!("{} downloads", kit::compact(gem["downloads"].as_u64().unwrap_or_default()));
            let name = ui::text(gem, "name");
            kit::row(name, "raycast-Box", name, ui::text(gem, "info"), &[&downloads, ui::text(gem, "version")], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, json!({}))
}

fn options(state: &mut Value) -> Value {
    let gem = state["gem"].clone();
    let filter = ui::text(state, "filter").to_owned();
    let mut view = ui::View::default();
    let line = gemfile_line(&gem);
    let mut first = vec![];
    if kit::matches(&filter, &["show details dependencies"]) {
        let show = view.action("Show Details", "details", Value::Null);
        first.push(kit::row("details", "raycast-Document", "Show Details", "Licence, dependencies and more", &[], vec![show]));
    }
    if kit::matches(&filter, &["copy gemfile line", &line]) {
        let copy = view.action("Copy Gemfile Line", "copy", line.as_str());
        first.push(kit::row("gemfile", "raycast-Clipboard", "Copy Gemfile Line", &line, &[], vec![copy]));
    }
    let mut links = vec![];
    for (key, title) in LINKS {
        let target = ui::text(&gem["links"], key);
        if !target.is_empty() && kit::matches(&filter, &[title, target]) {
            let actions = vec![view.action("Open in Browser", "open", target), view.action("Copy Link", "copy", target)];
            links.push(kit::row(key, "raycast-Globe", &format!("Open {title}"), target, &[], actions));
        }
    }
    let mut sections = vec![];
    for (title, rows) in [("Actions", first), ("Links", links)] {
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    kit::sublist(view, state, ui::text(&gem, "name"), false, sections, json!({}))
}

fn describe(gem: &Value) -> String {
    let mut out = format!(
        "# {}\n\n{}\n",
        ui::escape_markdown(&kit::line(gem, "name", 200)),
        ui::escape_markdown(&kit::line(gem, "info", 4000))
    );
    out.push_str("\n## Dependencies\n");
    let mut any = false;
    for (key, title) in [("runtime", "Runtime"), ("development", "Development")] {
        let found = kit::list(&gem["dependencies"][key]);
        if found.is_empty() {
            continue;
        }
        any = true;
        out.push_str(&format!("\n### {title}\n\n"));
        for dependency in found.iter().take(200) {
            out.push_str(&format!(
                "- **{}** {}\n",
                ui::escape_markdown(&kit::line(dependency, "name", 200)),
                ui::escape_markdown(&kit::line(dependency, "requirements", 200))
            ));
        }
    }
    if !any {
        out.push_str("\nThis gem needs no other gems.\n");
    }
    out
}

fn metadata(gem: &Value) -> Vec<Value> {
    let kind = "Detail";
    let licences: Vec<&str> = kit::list(&gem["licenses"]).iter().filter_map(Value::as_str).take(10).collect();
    let licences = if licences.is_empty() { "Not stated".into() } else { ui::clean_line(&licences.join(", "), 300) };
    let number = |key: &str| kit::thousands(gem[key].as_u64().unwrap_or_default());
    let mut rows = vec![
        kit::label(kind, "Version", &kit::line(gem, "version", 60)),
        kit::label(kind, "Licence", &licences),
        kit::label(kind, "Authors", &kit::line(gem, "authors", 300)),
        kit::label(kind, "Platform", &kit::line(gem, "platform", 60)),
        kit::label(kind, "Downloads", &number("downloads")),
        kit::label(kind, "Downloads of this version", &number("version_downloads")),
    ];
    if let Some(day) = kit::day(ui::text(gem, "version_created_at")) {
        rows.push(kit::label(kind, "Released", &day.format("%b %-d, %Y").to_string()));
    }
    if gem["yanked"] == true {
        rows.push(kit::label(kind, "Yanked", "Yes, this version was withdrawn"));
    }
    let sha = kit::line(gem, "sha", 100);
    if !sha.is_empty() {
        rows.push(kit::label(kind, "SHA-256", &sha));
    }
    rows
}

async fn details(state: &mut Value) -> Value {
    state["screen"] = json!("details");
    let gem = state["gem"].clone();
    let name = ui::text(&gem, "name").to_owned();
    let mut view = ui::View::default();
    let mut actions = vec![];
    kit::open(&mut view, &mut actions, "Open RubyGems Page", &format!("https://rubygems.org/gems/{}", kit::path(&name)));
    for (key, title) in LINKS.iter().skip(1) {
        kit::open(&mut view, &mut actions, &format!("Open {title}"), ui::text(&gem["links"], key));
    }
    actions.push(view.action("Copy Gemfile Line", "copy", gemfile_line(&gem)));
    let reply = web::Request::get(format!("{API}/gems/{}.json", kit::path(&name))).json().await;
    let reply = reply.and_then(|r| if r["name"].is_string() { Ok(r) } else { Err("RubyGems returned an unexpected answer".into()) });
    match reply {
        Ok(gem) => kit::detail(view, state, &name, &describe(&gem), metadata(&gem), actions),
        Err(reason) => {
            let text = format!("# Could not load this gem\n\n{}\n\nPress Refresh to try again.", ui::escape_markdown(&reason));
            kit::detail(view, state, &name, &text, vec![], actions)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::above(op, state) && op != kit::ACT {
        let listed = state["screen"] == "options" && kit::narrow(op, payload, state);
        return Ok(if listed { options(state) } else { sdk::unchanged() });
    }
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "name");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match (verb.as_str(), ui::text(state, "screen")) {
                ("options", _) => {
                    state["gem"] = data;
                    kit::enter(state, "options");
                    return Ok(options(state));
                }
                ("details", _) | ("refresh", "details") => return Ok(details(state).await),
                ("refresh", "options") => return Ok(options(state)),
                ("back", "details") => {
                    kit::enter(state, "options");
                    return Ok(options(state));
                }
                ("refresh", _) => search(state).await,
                _ => state["screen"] = json!("list"),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusable_links_are_dropped() {
        let found = read(&json!([{"name": "x", "version": "1", "homepage_uri": "javascript:1", "wiki_uri": null,
            "funding_uri": false, "source_code_uri": "https://github.com/x/x"}, {"version": "2"}])).unwrap();
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[0]["links"], json!({"source_code_uri": "https://github.com/x/x"}));
        assert!(!found.more && read(&json!({"error": "x"})).is_err());
    }

    #[test]
    fn details_survive_missing_fields() {
        assert!(describe(&json!({})).contains("no other gems"));
        assert_eq!(metadata(&json!({}))[1]["props"]["text"], "Not stated");
        let gem = json!({"name": "a_b", "dependencies": {"runtime": [{"name": "rack", "requirements": ">= 2"}], "development": null}});
        let text = describe(&gem);
        assert!(text.contains("# a\\_b") && text.contains("- **rack** \\>= 2") && !text.contains("### Development"), "{text}");
    }
}
