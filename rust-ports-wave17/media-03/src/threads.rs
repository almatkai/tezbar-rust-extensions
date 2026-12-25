//! Threads: opening its pages, preparing a post, saving media, and with the user's own access
//! token the numbers of the account and giveaways.
use crate::{
    kit::{self, array, text, After, App, Fault, View, ASIDE},
    threads_api::{self as api, plain, Client, Trouble, SITE},
    threads_giveaway as giveaway, threads_media as media, threads_menu::Numbers, tray,
};
use chrono::{DateTime, Days, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::safe_link};

const STORE: &str = "analytics";
/// Each post costs a request for its numbers.
const NEWEST: usize = 25;
const PERIODS: [(&str, &str); 4] = [("7", "Last 7 days"), ("14", "Last 14 days"), ("30", "Last 30 days"), ("90", "Last 90 days")];

struct Threads {
    command: &'static str,
    client: Option<Client>,
    token: Option<String>,
}

// ---- Preparing a post ----

/// A link as typed; people leave out "https://".
fn attachment(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    safe_link(&full).filter(|_| raw.contains('.') && !raw.contains(char::is_whitespace)).ok_or_else(|| "Enter a full web address, for example https://example.com".into())
}

/// The page on Threads where a post with this text can be published.
fn composer(post: &str, link: &str) -> Result<String, String> {
    let pairs: Vec<(&str, &str)> = [("url", link), ("text", post)].into_iter().filter(|(_, value)| !value.is_empty()).collect();
    safe_link(&kit::address(&format!("{SITE}/intent/post"), &pairs)).ok_or_else(|| "The text is too long to hand over to the browser. Shorten it.".into())
}

/// Shows the text and, when the user agrees, opens the page for posting it. Threads publishes
/// nothing before the user presses its own button there.
async fn compose(ctx: &ExtensionContext, post: &str, link: &str) -> Result<bool, String> {
    let page = composer(post, link)?;
    let with = if link.is_empty() { String::new() } else { format!("\n\nLink: {link}") };
    let question = format!("Your browser opens Threads with this text. It is published when you press Post there.\n\n{}{with}", kit::clip(post, 1000));
    if !kit::confirm(ctx, "Post this on Threads?", &question, "Open Threads").await? {
        return Ok(false);
    }
    ui::open_url(ctx, &page).await?;
    Ok(true)
}

// ---- Commands without a view ----

fn page(command: &str, arguments: &Value) -> Result<String, String> {
    let value = |name: &str| ui::clean_line(text(arguments, name), 500);
    let known = |given: String, all: &[&str]| all.iter().find(|known| **known == given).map(|known| (*known).to_owned()).unwrap_or_default();
    let user = || {
        let user = value("username").trim_start_matches('@').to_owned();
        if user.is_empty() || user.contains(char::is_whitespace) { Err("Enter the username of one account".to_owned()) } else { Ok(user) }
    };
    Ok(match command {
        "feed" => format!("{SITE}/{}", known(value("feed"), &["for_you", "following", "liked", "saved"])),
        "activity" => format!("{SITE}/activity/{}", known(value("page"), &["follows", "replies", "mentions", "quotes", "reposts", "verified"])),
        "search" => {
            let (query, sort) = (value("query"), known(value("sort"), &["top", "recent"]));
            if query.is_empty() {
                return Err("Enter what to search for".into());
            }
            let pairs: Vec<(&str, &str)> = [("q", query.as_str()), ("filter", sort.as_str())].into_iter().filter(|(_, value)| !value.is_empty()).collect();
            kit::address(&format!("{SITE}/search"), &pairs)
        }
        "view-insights" => format!("{SITE}/insights?days={}", api::period(&value("period"))),
        "view-profile" => format!("{SITE}/@{}", sdk::encode_component(&user()?)),
        "quick-follow" => kit::address(&format!("{SITE}/intent/follow"), &[("username", &user()?)]),
        _ => return Err("Unknown command".into()),
    })
}

/// Runs a command that has no view, once.
async fn quick(ctx: &ExtensionContext, command: &str, payload: &Value) -> CoreResult {
    let arguments = &payload["argumentValues"];
    match command {
        "quick-thread" => {
            let post = text(arguments, "text").trim();
            if post.is_empty() {
                return Err("Enter the text of the post".into());
            }
            let opened = compose(ctx, post, &attachment(text(arguments, "attachment"))?).await?;
            Ok(sdk::no_view(if opened { "Opened Threads with your text" } else { "Nothing was opened" }))
        }
        "download-thread-media" => Ok(sdk::no_view(&media::run(payload).await?)),
        "analytics-menu-bar" => {
            let token = kit::key_from(payload, "accessToken").ok_or_else(api::token_needed)?;
            let wish = json!({"titleMetric": kit::preference(payload, "titleMetric"), "period": match kit::preference(payload, "period").as_str() { "" => "7".to_owned(), days => days.to_owned() }});
            tray::enable::<Numbers>(ctx, json!({"token": token}), wish).await
        }
        _ => {
            ui::open_url(ctx, &page(command, arguments)?).await?;
            Ok(sdk::no_view("Opened Threads"))
        }
    }
}

// ---- Analytics ----

/// The posts since `since`, and whether some of that time are missing because only the newest
/// posts were loaded.
fn since(posts: &Value, since: DateTime<Utc>) -> (Vec<&Value>, bool) {
    let all = array(&posts["list"]);
    let recent = |post: &&Value| api::moment(text(post, "at")).is_some_and(|at| at >= since);
    let shown: Vec<&Value> = all.iter().filter(recent).collect();
    let cut = posts["cut"] == true && shown.len() == all.len();
    (shown, cut)
}

fn back(days: i64) -> DateTime<Utc> {
    let now = Utc::now();
    now.checked_sub_days(Days::new(days.unsigned_abs())).unwrap_or(now)
}

fn stamp(value: &Value) -> DateTime<Utc> {
    value.as_i64().and_then(|at| DateTime::from_timestamp(at, 0)).unwrap_or_default()
}

impl Threads {
    fn client(&self) -> Result<&Client, Fault> {
        self.client.as_ref().ok_or_else(api::token_needed)
    }

    async fn load_numbers(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let client = self.client()?;
        if !screen["period"].is_string() {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            screen["period"] = json!(api::period(text(&saved, "period")).to_string());
        }
        let account_only = screen["only"] == "account" && screen["posts"].is_object();
        screen["only"] = Value::Null;
        let (from, until) = (back(api::period(text(screen, "period"))), Utc::now());
        let account = async {
            let (me, numbers) = tokio::try_join!(client.profile(), client.account_numbers(from, until))?;
            Ok::<_, Trouble>(json!({"me": me, "numbers": numbers, "since": from.timestamp(), "until": until.timestamp()}))
        };
        let posts = async {
            if account_only {
                return Ok::<_, Trouble>(None);
            }
            let (posts, cut) = client.posts(NEWEST).await?;
            Ok(Some(json!({"list": client.with_numbers(posts).await?, "cut": cut})))
        };
        let (account, posts) = tokio::join!(account, posts);
        let mut trouble = None;
        match account {
            Ok(account) => screen["account"] = account,
            Err(error) => trouble = Some(error),
        }
        match posts {
            Ok(Some(posts)) => screen["posts"] = posts,
            Ok(None) => {}
            Err(error) => {
                trouble.get_or_insert(error);
            }
        }
        screen["stale"] = Value::Null;
        if let Some(trouble) = trouble {
            let fault = Fault::from(trouble);
            if screen["account"].is_null() && screen["posts"].is_null() {
                return Err(fault);
            }
            // What was loaded before is still worth seeing, with a note.
            screen["stale"] = fault.json();
        }
        Ok(())
    }
}

/// Followers and the sums of the period, as titles and texts.
fn account_facts(account: &Value, posts: &Value) -> Vec<(&'static str, String)> {
    let numbers = &account["numbers"];
    let count = if posts.is_object() {
        let (shown, cut) = since(posts, stamp(&account["since"]));
        format!("{}{}", shown.len(), if cut { "+" } else { "" })
    } else {
        "–".into()
    };
    let mut facts: Vec<(&str, String)> = [("Followers", "followers"), ("Views", "views"), ("Likes", "likes"), ("Replies", "replies"), ("Reposts", "reposts"), ("Quotes", "quotes")].map(|(title, name)| (title, plain(&numbers[name]))).to_vec();
    facts.push(("Posts in Period", count));
    facts
}

fn account_row(view: &mut View, account: &Value, posts: &Value, shared: &[String]) -> Value {
    let (me, numbers) = (&account["me"], &account["numbers"]);
    let user = format!("@{}", text(me, "user"));
    let period = format!("{} – {}", api::day(stamp(&account["since"])), api::day(stamp(&account["until"])));
    let facts = account_facts(account, posts);
    let all: Vec<String> = facts.iter().map(|(title, value)| format!("{title}: {value}")).collect();
    let mut actions = vec![
        view.action("Open Insights on Threads", "open", format!("{SITE}/insights")),
        view.action("Open Profile", "open", format!("{SITE}/{user}")),
        kit::copy(view, "Copy Account Metrics", &format!("{user} ({period})\n{}", all.join("\n")), "Copied the metrics"),
    ];
    kit::key(view, &["cmd", "shift"], "c");
    actions.extend_from_slice(shared);
    let picture = text(me, "picture");
    let icon = if picture.is_empty() { "raycast-person" } else { picture };
    let mut row = kit::row("account", &user, text(me, "name"), icon, &[&format!("{} followers", plain(&numbers["followers"]))], actions);
    let days: String = array(&numbers["days"]).iter().map(|day| format!("| {} | {} |\n", api::day(stamp(&day[0])), plain(&day[1]))).collect();
    let views = if numbers.is_null() {
        "*Threads gave no numbers for this account.*".to_owned()
    } else if days.is_empty() {
        "*Threads gave no views by day for this period.*".to_owned()
    } else {
        format!("## Views by Day\n\n| Day | Views |\n| --- | ---: |\n{days}")
    };
    let about = ui::escape_markdown(text(me, "about")).replace('\n', "  \n");
    let mut rows: Vec<Option<Value>> = facts.iter().map(|(title, value)| kit::label(ASIDE, title, value)).collect();
    rows.push(kit::label(ASIDE, "Period", &period));
    rows.push(kit::label(ASIDE, "Fetched", &api::when(stamp(&account["until"]))));
    kit::aside(&mut row, &format!("# {}\n\n{about}\n\n**Period:** {period}\n\n{views}", ui::escape_markdown(&user)), rows);
    row
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "IMAGE" => "Image",
        "VIDEO" => "Video",
        "CAROUSEL_ALBUM" => "Carousel",
        "AUDIO" => "Audio",
        _ => "Text",
    }
}

fn post_row(view: &mut View, post: &Value, shared: &[String]) -> Value {
    let (title, link, numbers) = (api::headline(text(post, "text"), 80), text(post, "link"), &post["numbers"]);
    let at = api::moment(text(post, "at")).map(api::when).unwrap_or_default();
    let facts: Vec<(String, String)> = api::METRICS
        .iter()
        .filter(|_| numbers.is_object())
        .map(|name| {
            let mut title = (*name).to_owned();
            title[..1].make_ascii_uppercase();
            (title, plain(&numbers[*name]))
        })
        .collect();
    let all: Vec<String> = facts.iter().map(|(title, value)| format!("{title}: {value}")).collect();
    let all = if all.is_empty() { "No metrics available".into() } else { all.join("\n") };
    let mut actions = vec![];
    if !link.is_empty() {
        actions.push(view.action("Open on Threads", "open", link));
    }
    actions.push(kit::copy(view, "Copy Post Metrics", &format!("{title}\n{link}\n{all}"), "Copied the metrics"));
    kit::key(view, &["cmd", "shift"], "c");
    if !link.is_empty() {
        actions.push(kit::copy(view, "Copy Permalink", link, "Copied the link"));
    }
    actions.push(kit::copy(view, "Copy Post ID", text(post, "id"), "Copied the ID"));
    actions.extend_from_slice(shared);
    let views = if numbers.is_object() { format!("{} views", plain(&numbers["views"])) } else { "no metrics".into() };
    let mut row = kit::row(text(post, "id"), &title, "", "raycast-document", &[&views, &at], actions);
    // The list is filtered by title only, so the other words are added.
    row["props"]["keywords"] = text(post, "text").split_whitespace().take(50).collect();
    let body = text(post, "text");
    let body = if body.trim().is_empty() { "*No text*".into() } else { ui::escape_markdown(body).replace('\n', "  \n") };
    let mut rows: Vec<Option<Value>> = facts.iter().map(|(title, value)| kit::label(ASIDE, title, value)).collect();
    if facts.is_empty() {
        rows.push(kit::label(ASIDE, "Metrics", "Not available for this post"));
    }
    rows.extend([kit::label(ASIDE, "Media Type", kind_name(text(post, "kind"))), kit::label(ASIDE, "Posted", &at), kit::label(ASIDE, "Post ID", text(post, "id")), kit::link(ASIDE, "Permalink", link, link)]);
    kit::aside(&mut row, &body, rows);
    row
}

fn count_posts(number: usize) -> String {
    kit::count(number, "post")
}

fn draw_numbers(screen: &Value, view: &mut View) -> Value {
    let menu = view.dropdown("Period", text(screen, "period"), "period", PERIODS.into_iter());
    let shared = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null)];
    let mut sections = vec![];
    let stale = &screen["stale"];
    if stale.is_object() {
        let mut order = shared.to_vec();
        if stale["setup"] == true {
            order.reverse();
        }
        let row = kit::row("stale", text(stale, "title"), text(stale, "message"), "raycast-warning", &["Shows what was loaded last"], order);
        sections.push(ui::section("Could Not Refresh", vec![row]));
    }
    let (account, posts) = (&screen["account"], &screen["posts"]);
    if account.is_object() {
        sections.push(ui::section("Account", vec![account_row(view, account, posts, &shared)]));
    }
    if posts.is_object() {
        let (shown, cut) = since(posts, back(api::period(text(screen, "period"))));
        let title = format!("Posts: {}{}", count_posts(shown.len()), if cut { format!(", newest {NEWEST} only") } else { String::new() });
        let rows = shown.into_iter().map(|post| post_row(view, post, &shared)).collect();
        sections.push(ui::section(&title, rows));
    }
    let mut root = ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search posts"}), sections);
    root["props"]["searchBarAccessory"] = menu;
    root
}

fn draw_posts(screen: &Value, view: &mut View) -> Value {
    let shared = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null)];
    let posts = array(&screen["posts"]);
    let mut rows = vec![];
    for (index, post) in posts.iter().enumerate() {
        let mut actions = vec![view.action("Set Up Giveaway", "setup", json!(index))];
        if !text(post, "link").is_empty() {
            actions.push(view.action("Open on Threads", "open", text(post, "link")));
        }
        actions.extend_from_slice(&shared);
        let at = api::moment(text(post, "at")).map(api::when).unwrap_or_default();
        let mut row = kit::row(text(post, "id"), &api::headline(text(post, "text"), 80), kind_name(text(post, "kind")), "raycast-star", &[&at], actions);
        row["props"]["keywords"] = text(post, "text").split_whitespace().take(50).collect();
        rows.push(row);
    }
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No Posts", "A giveaway is drawn from the replies to one of your posts.", &shared)]
    } else {
        vec![ui::section(&format!("Your Posts: {}", count_posts(rows.len())), rows)]
    };
    ui::node("List", json!({"searchBarPlaceholder": "Pick the post of the giveaway"}), children)
}

fn draw_writer(screen: &Value, view: &mut View) -> Value {
    let fields = vec![
        kit::field("TextArea", "content", "Content", screen, json!(""), json!({"placeholder": "Start a new thread", "autoFocus": true})),
        kit::field("TextField", "attachment", "Link", screen, json!(""), json!({"placeholder": "Add a link"})),
    ];
    let submit = view.submit("Post in Browser", "write", Value::Null);
    kit::form(fields, vec![submit])
}

impl App for Threads {
    fn home(&self) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if let ("analytics" | "giveaway", Some(token)) = (kind.as_str(), &self.token) {
            // The view works without it.
            let _ = tray::follow(ctx, json!({"token": token})).await;
        }
        match kind.as_str() {
            "analytics" => self.load_numbers(ctx, screen).await,
            "giveaway" => {
                screen["posts"] = json!(self.client()?.posts(50).await?.0);
                Ok(())
            }
            "conditions" => giveaway::load_form(self.client()?, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "analytics" => ("Threads Analytics".into(), draw_numbers(screen, view)),
            "giveaway" => ("Giveaway".into(), draw_posts(screen, view)),
            "conditions" => giveaway::draw_form(screen, view),
            "results" => giveaway::draw_results(screen, view),
            _ => ("New Thread".into(), draw_writer(screen, view)),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "write" => {
                kit::typed(screen, payload);
                let values = &payload["formValues"];
                let post = text(values, "content").trim();
                if post.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("content", "Write something first".into())]));
                }
                let link = attachment(text(values, "attachment")).map_err(|error| kit::invalid(screen, payload, &[("attachment", error)]))?;
                if !compose(ctx, post, &link).await? {
                    return Ok(After::Redraw);
                }
                // An empty form, so the same text is not handed over twice by accident.
                screen["values"] = Value::Null;
                Ok(After::Said("Opened Threads".into(), "Press Post there to publish it".into()))
            }
            "period" => {
                let days = api::period(text(&payload["formValues"], "value")).to_string();
                screen["period"] = json!(days);
                screen["only"] = json!("account");
                kit::remember(ctx, STORE, "period", json!(days)).await?;
                Ok(After::Reload)
            }
            "setup" => {
                let index = data.as_u64().and_then(|index| usize::try_from(index).ok());
                let post = index.and_then(|index| array(&screen["posts"]).get(index)).ok_or("That post is no longer in the list")?;
                Ok(After::Push(json!({"kind": "conditions", "post": post, "prizes": 1})))
            }
            _ => giveaway::act(verb, payload, screen),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some(command) = ["new-thread", "analytics", "giveaway"].into_iter().find(|known| *known == command) else {
        return if op == "extension:run-command" { quick(ctx, command, payload).await } else { Ok(sdk::unchanged()) };
    };
    let token = kit::key_from(payload, "accessToken");
    kit::serve(&Threads { command, client: token.clone().map(Client::new), token }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_lead_to_their_pages() {
        let of = |command: &str, arguments: Value| page(command, &arguments).unwrap_or_else(|error| format!("! {error}"));
        assert_eq!(of("feed", json!({})), "https://www.threads.com/");
        assert_eq!(of("feed", json!({"feed": "saved"})), "https://www.threads.com/saved");
        assert_eq!([of("activity", json!({"page": "all"})), of("activity", json!({"page": "quotes"}))], ["https://www.threads.com/activity/", "https://www.threads.com/activity/quotes"]);
        assert_eq!(of("search", json!({"query": "Дом & #x", "sort": "recent"})), "https://www.threads.com/search?q=%D0%94%D0%BE%D0%BC%20%26%20%23x&filter=recent");
        assert_eq!([of("view-insights", json!({})), of("view-insights", json!({"period": "7"}))], ["https://www.threads.com/insights?days=30", "https://www.threads.com/insights?days=7"]);
        assert_eq!(of("view-profile", json!({"username": " @a.b_c "})), "https://www.threads.com/@a.b_c");
        assert_eq!(of("view-profile", json!({"username": "a/../b?c"})), "https://www.threads.com/@a%2F..%2Fb%3Fc");
        assert_eq!(of("quick-follow", json!({"username": "@ann"})), "https://www.threads.com/intent/follow?username=ann");
        assert!(of("quick-follow", json!({"username": "@"})).starts_with('!') && of("search", json!({})).starts_with('!'));
    }

    #[test]
    fn a_post_is_handed_over_whole_or_not_at_all() {
        assert_eq!(composer("Привет\n👋 & co", "https://a.example/?b=c").unwrap(), "https://www.threads.com/intent/post?url=https%3A%2F%2Fa.example%2F%3Fb%3Dc&text=%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82%0A%F0%9F%91%8B%20%26%20co");
        assert!(composer(&"я".repeat(500), "").is_ok() && composer(&"я".repeat(5000), "").is_err());
        assert_eq!(attachment(" example.com/a ").unwrap(), "https://example.com/a");
        assert_eq!(attachment("").unwrap(), "");
        for bad in ["nothing", "javascript:alert(1)", "https://u:p@a.example", "a. b"] {
            assert!(attachment(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_full_page_of_posts_may_hide_older_ones() {
        let now = Utc::now().format("%Y-%m-%dT%H:%M:%S+0000").to_string();
        let posts = json!({"cut": true, "list": [{"at": now}, {"at": "2025-01-01T00:00:00+0000"}]});
        assert_eq!((since(&posts, back(7)).0.len(), since(&posts, back(7)).1), (1, false));
        let posts = json!({"cut": true, "list": [{"at": now}]});
        assert!(since(&posts, back(7)).1);
    }
}
