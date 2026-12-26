//! Hashnode: recent posts, the user's own posts, and a new draft.
//!
//! In May 2026 Hashnode replaced its public API. The new one has a single feed, the newest posts
//! first, and no longer knows the featured and the relevant one. Those two commands say so and
//! lead to Hashnode's own feed and to the recent posts, rather than sorting posts by a rule of
//! our own under the old name.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://gql-beta.hashnode.com/";
const NEWS: &str = "https://hashnode.com/changelog/2026-05-13-graphql-api-paid-access";
const STORE: &str = "view";
/// Rows in one session; the app cannot show an endless list.
const MOST: usize = 1000;

const POST: &str = "cuid title brief reactionCount publishedAt url author{profilePicture username} publication{title url}";

fn question(mine: bool) -> String {
    if mine {
        format!("query($username:String!,$after:String){{user(username:$username){{posts(first:20,after:$after){{edges{{node{{{POST}}}}} pageInfo{{hasNextPage endCursor}}}}}}}}")
    } else {
        format!("query($after:String){{feed(first:20,after:$after){{edges{{node{{{POST}}}}} pageInfo{{hasNextPage endCursor}}}}}}")
    }
}

fn paid(status: u16) -> Fault {
    let message = "Hashnode refused the token. Create a new one in Hashnode's developer settings and enter it in the extension settings. Since May 2026 Hashnode may also ask for a Pro plan before it answers programs.";
    Fault { status, ..Fault::setup("Hashnode Refused the Request", message).link("Read Hashnode's Announcement", NEWS) }
}

/// Only what the rows show.
fn story(edge: &Value) -> Option<Value> {
    let post = &edge["node"];
    let url = web::safe_link(kit::text(post, "url"))?;
    let author = &post["author"];
    Some(json!({
        "id": kit::show(&post["cuid"]), "title": kit::show(&post["title"]), "brief": ui::bounded(kit::text(post, "brief"), 3000), "url": url,
        "likes": post["reactionCount"].as_u64(), "at": kit::moment(kit::text(post, "publishedAt")), "picture": kit::text(author, "profilePicture"),
        "name": kit::show(&author["username"]), "blog": kit::show(&post["publication"]["title"]), "blogUrl": kit::text(&post["publication"], "url"),
    }))
}

async fn page(payload: &Value, mine: bool, after: &Value) -> Result<(Vec<Value>, Value), Fault> {
    let username = kit::setting(payload, "username").unwrap_or_default();
    if mine && username.is_empty() {
        return Err(Fault::setup("Username Missing", "Enter your Hashnode username in the extension settings."));
    }
    let mut variables = json!({"after": after});
    if mine {
        variables["username"] = json!(username);
    }
    let mut request = web::Request::post(API, json!({"query": question(mine), "variables": variables}));
    if let Some(token) = kit::key(payload, "token") {
        request = request.header("Authorization", token);
    }
    let reply = request.send().await?;
    if matches!(reply.status, 401..=403) {
        return Err(paid(reply.status));
    }
    let answer = kit::judge(&reply, "Hashnode")?;
    if let Some(error) = answer["errors"].get(0) {
        return Err(match kit::text(&error["extensions"], "code") {
            "UNAUTHENTICATED" | "FORBIDDEN" | "PAYMENT_REQUIRED" => paid(0),
            _ => Fault::titled("Hashnode Could Not Answer", kit::show(&error["message"])),
        });
    }
    let data = &answer["data"];
    if mine && data["user"].is_null() && data.is_object() {
        return Err(Fault::setup("User Not Found", format!("Hashnode knows no user “{username}”. Check the username in the extension settings.")));
    }
    let list = if mine { &data["user"]["posts"] } else { &data["feed"] };
    let edges = list["edges"].as_array().ok_or_else(|| kit::unreadable("Hashnode"))?;
    let next = if list["pageInfo"]["hasNextPage"] == true { list["pageInfo"]["endCursor"].clone() } else { Value::Null };
    Ok((edges.iter().filter_map(story).collect(), next))
}

struct Hashnode;

impl App for Hashnode {
    fn home(&self, command: &str, _: &Value) -> Value {
        match command {
            "my_stories" | "new" => json!({"kind": command}),
            _ => json!({"kind": "gone", "feed": command}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "gone" {
            return Ok(());
        }
        let appending = screen["appending"] == true;
        let after = if appending { screen["next"].clone() } else { Value::Null };
        let (mut found, next) = page(payload, screen["kind"] == "my_stories", &after).await?;
        let mut stories = if appending { kit::array(&screen["stories"]).to_vec() } else { vec![] };
        // The feed moves on while somebody reads, so a page can repeat posts of the one before.
        found.retain(|story| !stories.iter().any(|old| old["url"] == story["url"]));
        stories.append(&mut found);
        stories.truncate(MOST);
        screen["more"] = json!(next.is_string() && next != after && stories.len() < MOST);
        screen["next"] = next;
        screen["stories"] = json!(stories);
        if !appending {
            // A damaged file only loses the last choice.
            screen["details"] = json!(sdk::read_store(ctx, STORE).await.is_ok_and(|store| store["details"] == true));
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "gone" {
            let (title, name) = if screen["feed"] == "featured" { ("Featured Stories", "featured") } else { ("Relevant Stories", "relevant") };
            let text = format!("# {title}\n\nHashnode replaced its API in May 2026, and the new one no longer offers the {name} posts. You can see what is popular in Hashnode's own feed, or read the most recent posts here.");
            let actions = vec![kit::open(view, "Open Feed on Hashnode", "https://hashnode.com/feed"), view.action("Show Recent Stories", "push", json!({"kind": "new"})), kit::open(view, "Read Hashnode's Announcement", NEWS)];
            return (title.into(), kit::detail(&text, vec![], actions));
        }
        let mine = screen["kind"] == "my_stories";
        let details = screen["details"] == true;
        let mut rows = vec![];
        for (index, story) in kit::array(&screen["stories"]).iter().enumerate() {
            let (url, name) = (kit::text(story, "url"), kit::text(story, "name"));
            let mut actions = vec![kit::open(view, "Open in Browser", url)];
            if let Some(blog) = web::safe_link(kit::text(story, "blogUrl")) {
                actions.push(kit::open(view, &format!("Open {}'s Blog", if name.is_empty() { "the Author" } else { name }), &blog));
            }
            actions.extend([view.action("Toggle Details", "details", Value::Null), kit::copy(view, "Copy URL", url, "URL copied"), kit::refresh(view)]);
            let at = story["at"].as_i64().map(|at| kit::local(at, "%b %-d, %Y")).unwrap_or_default();
            let extras = if details { vec![] } else { vec![at, format!("👍 {}", story["likes"].as_u64().unwrap_or(0))] };
            let icon = kit::picture_or(kit::text(story, "picture"), kit::icon("person", "blue"));
            let mut row = Row { id: &format!("{index}-{}", kit::text(story, "id")), title: kit::text(story, "title"), icon, extras, actions, ..Row::default() }.build();
            if details {
                let facts = vec![Fact::Link("Publication", kit::text(story, "blog").into(), kit::text(story, "blogUrl").into())];
                kit::aside(&mut row, &ui::escape_markdown(kit::text(story, "brief")), facts);
            }
            rows.push(row);
        }
        if rows.is_empty() {
            let again = kit::refresh(view);
            let (title, message) = if mine { ("No Stories Yet", "Articles you publish on Hashnode show up here.") } else { ("No Stories", "Hashnode sent an empty feed.") };
            rows.push(kit::nothing(title, message, &[again]));
        }
        let props = json!({"searchBarPlaceholder": "Search through stories", "isShowingDetail": details, "pagination": {"hasMore": screen["more"] == true}});
        (if mine { "My Stories" } else { "Recent Stories" }.into(), kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "details" {
            let shown = screen["details"] != true;
            screen["details"] = json!(shown);
            kit::change(ctx, STORE, "details", move |_| json!(shown)).await?;
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "new_story" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        let title = sdk::encode_component("Created from Tezbar ⚡️");
        ui::open_url(ctx, &format!("https://hashnode.com/create/story?title={title}")).await?;
        return Ok(sdk::no_view("Opened a new story in Hashnode"));
    }
    kit::serve(&Hashnode, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_becomes_a_row() {
        let edge = json!({"node": {"cuid": "c1", "title": "Привет 🚀", "brief": "b", "url": "https://a.hashnode.dev/x", "reactionCount": 3, "publishedAt": "2026-12-25T09:12:08.815Z", "author": {"username": "ann"}, "publication": {"title": "Blog", "url": "https://a.hashnode.dev"}}});
        let row = story(&edge).unwrap();
        assert_eq!((&row["title"], &row["likes"], &row["at"], &row["name"]), (&json!("Привет 🚀"), &json!(3), &json!(1798189928815_i64), &json!("ann")));
        assert_eq!(story(&json!({"node": {"url": "javascript:x"}})), None);
        assert_eq!(story(&Value::Null), None);
    }

    #[test]
    fn questions_are_balanced() {
        for question in [question(true), question(false)] {
            assert_eq!(question.matches('{').count(), question.matches('}').count(), "{question}");
            assert!(question.contains("pageInfo{hasNextPage endCursor}"));
        }
    }
}
