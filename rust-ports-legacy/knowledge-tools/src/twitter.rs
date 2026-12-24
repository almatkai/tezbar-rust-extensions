use crate::*;
use url::Url;

pub const COMMANDS: &[&str] = &[
    "timeline",
    "mytweets",
    "send",
    "user_search",
    "search-posts",
    "bookmarks",
    "bookmark-folders",
    "mentions",
    "send-dm",
    "user-profile",
    "post-selected-text",
];

fn x(path: &str, query: &[(&str, &str)]) -> Url {
    let mut url = Url::parse(&format!("https://x.com{path}")).expect("constant X origin");
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query.iter().copied());
    }
    url
}

fn username(value: &str) -> Result<&str, String> {
    let name = value.trim().trim_start_matches('@');
    if name.is_empty()
        || name.len() > 15
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("Enter a valid X username".into());
    }
    Ok(name)
}

fn compose(value: &str) -> Result<Url, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 8000 {
        return Err("Enter a post draft between 1 and 8000 bytes".into());
    }
    Ok(x("/intent/post", &[("text", value)]))
}

fn form_config(cmd: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match cmd {
        "send" => Some(("Send Post", "text", "Post Draft", "Form.TextArea")),
        "search-posts" => Some(("Search Posts", "query", "Search Query", "Form.TextField")),
        "user_search" => Some(("Search User", "query", "Name or Username", "Form.TextField")),
        "user-profile" => Some(("User Profile", "username", "Username", "Form.TextField")),
        _ => None,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    cmd: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
    verb: &str,
) -> CoreResult {
    if op == SEARCH {
        return Ok(sdk::unchanged());
    }
    if cmd == "post-selected-text" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        let selected = selection(ctx).await;
        if selected.trim().is_empty() {
            return Err("Select text in the active application before running this command".into());
        }
        return open(ctx, compose(&selected)?.as_str()).await;
    }
    if let Some((title, key, label, component)) = form_config(cmd) {
        if op == RUN {
            state["initial"] = json!(text(&payload["argumentValues"], key));
        }
        if verb == "browser-submit" {
            let input = text(&payload["formValues"], key).trim();
            if input.is_empty() || input.len() > 8000 {
                return Err("Enter a value between 1 and 8000 bytes".into());
            }
            let url = match cmd {
                "send" => compose(input)?,
                "search-posts" => x("/search", &[("q", input), ("f", "live")]),
                "user_search" => x("/search", &[("q", input), ("f", "user")]),
                "user-profile" => x(&format!("/{}", username(input)?), &[]),
                _ => unreachable!(),
            };
            return open(ctx, url.as_str()).await;
        }
        let fields = vec![
            field(component, key, label, text(state, "initial"), true),
            description(
                "Browser Handoff",
                if cmd == "send" {
                    "Review and publish the draft in your signed-in X browser session."
                } else {
                    "Results open on X in your browser."
                },
            ),
        ];
        return Ok(View::default().form(state, title, "Continue on X", "browser-submit", fields));
    }

    let (title, path, detail) = match cmd {
        "timeline" => ("Recent Posts", "/home", "Open your signed-in home timeline"),
        "mytweets" => (
            "My Posts & Analytics",
            "/i/account_analytics",
            "Account analytics availability depends on your X subscription",
        ),
        "bookmarks" => (
            "Bookmarks",
            "/i/bookmarks",
            "Open saved posts in your signed-in account",
        ),
        "bookmark-folders" => (
            "Bookmark Folders",
            "/i/bookmarks",
            "Open Bookmarks and choose a folder in X Premium",
        ),
        "mentions" => (
            "Mentions",
            "/notifications/mentions",
            "Open the Mentions tab",
        ),
        "send-dm" => (
            "Send Direct Message",
            "/messages/compose",
            "Choose recipients, compose, and send in X",
        ),
        _ => return Err("Unknown X command".into()),
    };
    let mut view = View::default();
    let action = view.button("Open on X", "open", json!(x(path, &[]).as_str()));
    let rows = vec![row(cmd, title, detail, vec![action])];
    Ok(view.finish(state, title, node("List", json!({}), rows)))
}
