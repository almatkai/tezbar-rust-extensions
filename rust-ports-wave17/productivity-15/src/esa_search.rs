//! esa Search: posts of an esa.io team, found with the search of esa itself.
use crate::kit::{self, array, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::{self, Service};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const FOUND: &str = "50";
const OPTIONS: &[(&str, &str)] = &[
    ("title:word", "in the title"),
    ("body:word", "in the text"),
    ("category:word", "in the category"),
    ("tag:word", "with this tag"),
    ("comment:word", "in a comment"),
    ("user:name", "written by this person"),
    ("wip:true", "unfinished, or false for finished posts"),
    ("sharing:true", "shared outside the team, or false"),
    ("starred:true", "with your star, or false"),
    ("watched:true", "that you watch, or false"),
];

struct Team {
    name: String,
    token: String,
}

/// A team is a part of a host name, so it has to look like one.
fn team_name(raw: &str) -> Option<String> {
    let name = raw.trim().to_lowercase();
    let name = name.strip_prefix("https://").unwrap_or(&name);
    let name = name.strip_suffix('/').unwrap_or(name);
    let name = name.strip_suffix(".esa.io").unwrap_or(name);
    let good = (1..=63).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !name.starts_with('-') && !name.ends_with('-');
    good.then(|| name.to_owned())
}

/// The teams that have both a name and a token.
fn teams(payload: &Value) -> Result<Vec<Team>, Fault> {
    let mut teams = vec![];
    for (name, token) in [("primaryTeamName", "primaryToken"), ("secondaryTeamName", "secondaryToken")] {
        let raw = kit::pref(payload, name);
        if raw.is_empty() || kit::pref(payload, token).is_empty() {
            continue;
        }
        let name = team_name(&raw).ok_or_else(|| Fault::setup("Check the Team Name", format!("{raw} cannot be the name of a team. It is the part before .esa.io in the address.")))?;
        teams.push(Team { name, token: kit::token(payload, token, "Token", "")? });
    }
    if teams.is_empty() {
        return Err(Fault::setup("Team and Token Needed", "Enter the name of your team and an access token in the extension settings. You can make a token in esa under Settings > Applications."));
    }
    Ok(teams)
}

/// The category of a post: its full name without the name itself.
fn category(post: &Value) -> String {
    let (full, name) = (text(post, "full_name"), text(post, "name"));
    kit::line(full.strip_suffix(name).unwrap_or(full).trim_end_matches('/'))
}

fn row(post: &Value) -> Value {
    json!({
        "id": kit::id(&post["number"]), "name": kit::line(text(post, "name")), "category": category(post), "url": text(post, "url"),
        "body": kit::plain(text(post, "body_md"), 20_000), "updated": text(post, "updated_at"), "by": kit::line(text(&post["updated_by"], "name")),
        "tags": array(&post["tags"]).iter().filter_map(Value::as_str).map(kit::line).collect::<Vec<_>>().join(", "),
    })
}

async fn search(team: &Team, query: &str) -> Result<Vec<Value>, Fault> {
    let service = Service { name: "esa", reason: |answer| answer["message"].as_str().map(str::to_owned), secret: team.token.clone() };
    let url = net::address(&format!("https://api.esa.io/v1/teams/{}/posts", team.name), &[("q", query), ("sort", "best_match"), ("per_page", FOUND)]);
    // Posts come with their whole text, so an answer can be large.
    let reply = service.ask(|| Request::get(url.as_str()).bearer(&team.token).limit(24 * 1024 * 1024).timeout(25)).await?;
    match reply.status {
        401 | 404 => return Err(Fault::setup("Team or Token Not Accepted", format!("esa did not accept the token for the team {}. Check both in the extension settings.", team.name))),
        429 => return Err(Fault::titled("Too Many Requests", "esa allows 75 requests in 15 minutes. Try again in a quarter of an hour.")),
        _ => {}
    }
    let answer = service.judge(&reply)?;
    let posts = answer["posts"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "esa sent an answer without a list of posts."))?;
    Ok(posts.iter().map(row).collect())
}

struct Posts;

impl App for Posts {
    fn home(&self, payload: &Value) -> Value {
        let keyword = text(&payload["argumentValues"], "keyword").trim();
        json!({"server": true, "query": ui::bounded(keyword, 1000), "aside": kit::pref(payload, "isShowDetail") == "true", "team": "0"})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        // The pause below ends here when the user goes on typing.
        screen["rows"] = json!([]);
        let teams = teams(payload)?;
        screen["teams"] = teams.iter().map(|team| team.name.clone()).collect();
        let query = text(screen, "query").trim().to_owned();
        if query.is_empty() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let chosen = text(screen, "team").parse::<usize>().unwrap_or(0);
        let team = teams.get(chosen).or(teams.first()).ok_or_else(Fault::unknown)?;
        screen["rows"] = json!(search(team, &query).await?);
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let teams: Vec<(String, String)> = array(&screen["teams"]).iter().enumerate().map(|(index, name)| (index.to_string(), kit::id(name))).collect();
        (!teams.is_empty()).then(|| Choice { tooltip: "Select Team", key: "team", selected: text(screen, "team"), reload: true, keep: None }.build(view, &teams))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (posts, aside) = (array(&screen["rows"]), screen["aside"] == true);
        let mut rows = vec![];
        for post in posts {
            let url = text(post, "url");
            let mut actions = vec![view.action("Open in Browser", "open", url), view.action("Toggle Detail", "aside", Value::Null), kit::copy(view, "Copy URL", url, "Copied the address")];
            kit::keys(view, &["ctrl"], "c");
            actions.push(kit::refresh(view));
            let accessories = if aside { vec![] } else { vec![kit::note(text(post, "category"))] };
            let mut row = Row { id: text(post, "id"), title: text(post, "name"), icon: kit::glyph("📄"), accessories, actions, ..Row::default() }.build();
            if aside {
                let facts = [("Category", "category"), ("URL", "url"), ("Updated", "updated"), ("Updated By", "by"), ("Tags", "tags")];
                let facts = facts.map(|(title, key)| kit::fact(title, if key == "updated" { kit::day_and_time(text(post, key)) } else { text(post, key).to_owned() }));
                kit::aside(&mut row, text(post, "body"), &facts);
            }
            rows.push(row);
        }
        let mut props = kit::searched("Search posts", screen, false);
        props["isShowingDetail"] = json!(aside && !rows.is_empty());
        let children = if !rows.is_empty() {
            vec![ui::section(&kit::count(posts.len(), "post"), rows)]
        } else if text(screen, "query").trim().is_empty() {
            let mut hints: Vec<Value> = OPTIONS.iter().map(|(word, about)| Row { id: word, title: word, subtitle: about, ..Row::default() }.build()).collect();
            hints.insert(0, Row { id: "start", title: "Type to search the posts of your team", icon: kit::glyph("🔍"), ..Row::default() }.build());
            vec![ui::section("Search Options", hints)]
        } else {
            let refresh = kit::refresh(view);
            kit::rows_or(rows, "No Posts", "esa found nothing for these words.", &[refresh])
        };
        Page::new("Search Post", kit::list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "aside" {
            return Err(Fault::unknown());
        }
        screen["aside"] = json!(screen["aside"] != true);
        Ok(After::Redraw)
    }
}

/// Opens the page for a new post of the first team. No token is needed for that.
async fn create(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let name = team_name(&kit::pref(payload, "primaryTeamName")).ok_or("Enter the name of your esa team in the extension settings. It is the part before .esa.io in the address.")?;
    ui::open_url(ctx, &format!("https://{name}.esa.io/posts/new")).await?;
    Ok(sdk::no_view("Opened a new post"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("createPost", "extension:run-command") => create(ctx, payload).await,
        ("createPost", _) => Ok(sdk::unchanged()),
        _ => kit::serve(&Posts, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_is_one_part_of_a_host_name() {
        for good in ["docs", " Docs ", "docs.esa.io", "https://docs.esa.io/"] {
            assert_eq!(team_name(good).as_deref(), Some("docs"), "{good}");
        }
        for bad in ["", "a.b", "a/b", "evil.example#", "команда", "-a", "a@b", "a?b"] {
            assert_eq!(team_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_category_is_the_name_before_the_name() {
        assert_eq!(category(&json!({"full_name": "дом/дом", "name": "дом"})), "дом");
        assert_eq!(category(&json!({"full_name": "a", "name": "a"})), "");
        assert_eq!(category(&json!(null)), "");
    }
}
