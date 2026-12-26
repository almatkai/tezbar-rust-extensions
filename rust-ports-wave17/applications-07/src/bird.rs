//! Bird: bookmarks, likes and the account on X, through the installed `bird` program, which finds the
//! sign-in of the browser by itself. No cookie or token is given to it here, and what it prints about
//! them is hidden before anything is shown.
use crate::{
    kit::{self, array, text, After, App, Call, Fact, Fault, Page, Row, View},
    program::{self, Output},
};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://bird.fast";
const INSTALL: &str = "npm install -g @steipete/bird";
const BATCH: u64 = 20;
const MOST: u64 = 500;

struct Program {
    file: PathBuf,
    folders: Vec<PathBuf>,
}

/// The program from the settings, or the first one in the usual places.
fn installed(preferences: &Value) -> Option<Program> {
    let chosen = text(preferences, "birdPath").trim();
    if chosen.is_empty() {
        let mut first: Vec<PathBuf> = if cfg!(unix) { ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from).into() } else { vec![] };
        // Where npm puts programs on Windows.
        first.extend(dirs::config_dir().filter(|_| cfg!(windows)).map(|folder| folder.join("npm")));
        let folders = program::folders(first);
        return program::find("bird", &folders).map(|file| Program { file, folders });
    }
    let path = program::expanded(chosen);
    let folder = path.is_absolute().then(|| path.parent()).flatten()?.to_owned();
    let folders = program::folders(vec![folder.clone()]);
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[] };
    let name = path.file_name()?.to_string_lossy().into_owned();
    // On Windows "…\bird" is a script for other shells, and "bird.cmd" beside it is the program.
    let whole = endings.is_empty() || endings.iter().any(|ending| name.to_lowercase().ends_with(ending));
    let file = if whole { Some(path).filter(|path| path.is_file()) } else { program::find(&name, &[folder]) };
    file.map(|file| Program { file, folders })
}

/// Hides the values of cookies. `bird check` prints the beginning of each.
fn hidden(raw: &str) -> String {
    let secret = |c: char| c.is_ascii_alphanumeric() || "%_-.+/=…".contains(c);
    let line = |line: &str| {
        let mut out = String::new();
        let mut rest = line;
        while !rest.is_empty() {
            let lower = rest.to_ascii_lowercase();
            let named = ["auth_token", "ct0"].iter().find(|name| lower.starts_with(**name)).map(|name| name.len());
            if let Some(length) = named {
                let after = &rest[length..];
                let value = after.trim_start_matches(['"', '\'', ' ', '\t', ':', '=']);
                let between = &after[..after.len() - value.len()];
                out.push_str(&rest[..length]);
                out.push_str(between);
                rest = value;
                if between.contains([':', '=']) {
                    let left = value.trim_start_matches(secret);
                    if left.len() < value.len() {
                        out.push_str("[hidden]");
                    }
                    rest = left;
                }
                continue;
            }
            let word = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric()).len();
            let word = if word == 0 { rest.chars().next().map_or(1, char::len_utf8) } else { word };
            let long = word >= 32 && rest[..word].bytes().all(|b| b.is_ascii_hexdigit());
            out.push_str(if long { "[hidden]" } else { &rest[..word] });
            rest = &rest[word..];
        }
        out
    };
    program::uncoloured(raw).lines().map(line).collect::<Vec<_>>().join("\n")
}

impl Program {
    async fn run(&self, args: &[&str]) -> Result<Output, Fault> {
        let output = program::run(&self.file, args, &self.folders, &[], Duration::from_secs(75)).await?;
        if output.ok {
            return Ok(output);
        }
        Ok(Output { ok: false, stdout: hidden(&output.stdout), stderr: hidden(&output.stderr) })
    }

    /// The JSON the program prints.
    async fn read(&self, title: &str, args: &[&str]) -> Result<Value, Fault> {
        let output = self.run(args).await?;
        if !output.ok {
            return Err(Fault::titled(title, output.reason("The bird program reported a failure. Run Check Credentials to see why.")));
        }
        serde_json::from_str(&mended(output.stdout.trim())).map_err(|_| Fault::titled(title, "The bird program printed something Tezbar cannot read. Update it, then try again."))
    }
}

/// Leaves out halves of characters, which programs in JavaScript can print and nothing else can read.
fn mended(json: &str) -> String {
    let half = |at: usize| json.get(at..at + 6).and_then(|escape| u16::from_str_radix(escape.strip_prefix("\\u")?, 16).ok());
    let mut out = String::with_capacity(json.len());
    let (mut at, mut from) = (0, 0);
    let bytes = json.as_bytes();
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        let step = match half(at) {
            Some(0xd800..=0xdbff) if half(at + 6).is_some_and(|next| (0xdc00..=0xdfff).contains(&next)) => 12,
            Some(0xd800..=0xdfff) => {
                out.push_str(&json[from..at]);
                from = at + 6;
                6
            }
            _ => 2,
        };
        at += step;
    }
    out.push_str(json.get(from..).unwrap_or_default());
    out
}

fn account(name: &str) -> bool {
    (1..=50).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Milliseconds of "Wed Oct 10 20:19:24 +0000 2018" or of an ISO date.
fn moment(date: &str) -> Option<i64> {
    let time = chrono::DateTime::parse_from_str(date, "%a %b %d %H:%M:%S %z %Y").or_else(|_| chrono::DateTime::parse_from_rfc3339(date));
    time.ok().map(|time| time.timestamp_millis())
}

fn tweet(raw: &Value) -> Option<Value> {
    // The id becomes an argument of the program, so only digits are accepted.
    let id = raw["id"].as_str().filter(|id| (1..=30).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()))?;
    let user = Some(text(&raw["author"], "username")).filter(|name| account(name)).unwrap_or("i");
    let media = &raw["media"][0];
    let picture = media["previewUrl"].as_str().or(media["url"].as_str()).and_then(web::safe_link).filter(|url| url.starts_with("https://"));
    Some(json!({
        "id": id, "user": user, "name": ui::clean_line(text(&raw["author"], "name"), 200), "text": ui::bounded(raw["text"].as_str()?, 20_000),
        "posted": moment(text(raw, "createdAt")), "picture": picture,
        "likes": raw["likeCount"].as_u64(), "retweets": raw["retweetCount"].as_u64(), "replies": raw["replyCount"].as_u64(),
    }))
}

struct Bird<'a>(&'a str);

impl Bird<'_> {
    fn title(&self) -> &'static str {
        match self.0 {
            "bookmarks" => "Bookmarks",
            "likes" => "Likes",
            "whoami" => "Who Am I",
            _ => "Check Credentials",
        }
    }

    fn row(&self, tweet: &Value, more: bool, view: &mut View) -> Value {
        let (id, user, name, words) = (text(tweet, "id"), text(tweet, "user"), text(tweet, "name"), text(tweet, "text"));
        let (author, link) = (format!("https://x.com/{user}"), format!("https://x.com/{user}/status/{id}"));
        let mut actions = vec![view.action("Open Tweet", "open", link.as_str()), view.action("Open Author Profile", "open", author.as_str())];
        for (title, copied, keys) in [("Copy Tweet Text", words, "cmd+c"), ("Copy Tweet URL", &link, "cmd+shift+c")] {
            actions.push(view.action(title, "copy", copied));
            kit::shortcut(view, keys);
        }
        if self.0 == "bookmarks" {
            actions.push(view.action("Remove Bookmark", "remove", id));
            kit::danger(view);
            kit::shortcut(view, "ctrl+x");
        }
        if more {
            actions.push(view.action("Load More", "further", Value::Null));
            kit::shortcut(view, "cmd+l");
        }
        let line = ui::clean_line(words, 2000);
        let short: String = line.chars().take(100).collect();
        let short = if short.len() < line.len() { format!("{short}…") } else { short };
        let mut row = Row {
            id,
            title: if name.is_empty() { user } else { name },
            subtitle: &short,
            icon: json!({"source": format!("https://unavatar.io/twitter/{user}"), "mask": "circle"}),
            keywords: std::iter::once(user).chain(name.split_whitespace()).chain(line.split_whitespace().take(200)).map(str::to_owned).collect(),
            actions,
            ..Default::default()
        }
        .build();
        let mut markdown = kit::plain(words);
        if let Some(picture) = tweet["picture"].as_str() {
            markdown.push_str(&format!("\n\n![]({})", picture.replace('(', "%28").replace(')', "%29")));
        }
        let count = |name: &str| tweet[name].as_u64().map(|count| count.to_string()).unwrap_or_default();
        let facts = vec![
            Fact::link("Tweet", id, link.as_str()),
            Fact::link("Author", &format!("@{user}"), author),
            Fact::label("Posted", tweet["posted"].as_i64().map(kit::ago).unwrap_or_default()),
            Fact::Line,
            Fact::label("Likes", count("likes")),
            Fact::label("Retweets", count("retweets")),
            Fact::label("Replies", count("replies")),
        ];
        kit::aside(&mut row, &markdown, facts);
        row
    }
}

impl App for Bird<'_> {
    fn home(&self, _call: Call) -> Value {
        json!({"count": BATCH})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let bird = installed(call.preferences());
        screen["missing"] = json!(bird.is_none());
        let Some(bird) = bird else { return Ok(()) };
        match self.0 {
            "whoami" => {
                let user = bird.read("Error", &["whoami", "--json"]).await?;
                let name = Some(text(&user, "username")).filter(|name| account(name));
                let name = name.ok_or_else(|| Fault::titled("Error", "The bird program did not say which account it uses."))?;
                let id = user["id"].as_str().map(str::to_owned).or_else(|| user["id"].as_u64().map(|id| id.to_string())).unwrap_or_default();
                screen["user"] = json!({"username": name, "name": ui::clean_line(text(&user, "name"), 200), "id": ui::clean_line(&id, 50)});
            }
            "check" => {
                let output = bird.run(&["check", "--plain"]).await?;
                let said = format!("{}\n{}", hidden(&output.stdout), if output.ok { String::new() } else { output.stderr });
                screen["ok"] = json!(output.ok);
                screen["said"] = json!(ui::bounded(said.trim(), 20_000));
            }
            kind => {
                let count = screen["count"].as_u64().unwrap_or(BATCH).clamp(BATCH, MOST);
                let answer = bird.read(&format!("Failed to Load {}", self.title()), &[kind, "--json", "-n", &count.to_string()]).await?;
                let raw = if answer["tweets"].is_array() { &answer["tweets"] } else { &answer };
                let tweets: Vec<_> = array(raw).iter().take(MOST as usize).filter_map(tweet).collect();
                screen["further"] = json!(count < MOST && tweets.len() as u64 >= count);
                screen["tweets"] = json!(tweets);
            }
        }
        Ok(())
    }

    fn draw(&self, _call: Call, screen: &Value, view: &mut View) -> Page {
        if screen["missing"] == true {
            let markdown = format!("# Bird CLI Not Found\n\nThe [Bird CLI]({SITE}) is required for this extension.\n\n## Install\n\n```\n{INSTALL}\n```\n\nVisit [bird.fast]({SITE}) for more installation options.\n\nOnce installed, you may need to set the **Bird CLI Path** in the extension settings if it is not in a standard location.");
            let actions = vec![view.action("Open Bird Website", "open", SITE), view.action("Copy Install Command", "copy", INSTALL), view.action("Open Extension Settings", "settings", Value::Null), kit::refresh(view, "Try Again")];
            return Page::new("Bird CLI Not Found", kit::detail(&markdown, vec![], actions));
        }
        match self.0 {
            "whoami" => {
                let user = &screen["user"];
                let (name, id) = (text(user, "username"), text(user, "id"));
                let link = format!("https://x.com/{name}");
                let markdown = format!("# @{}\n\n**Name:** {}\n\n**ID:** {}\n\n[Open Profile]({link})", ui::escape_markdown(name), ui::escape_markdown(text(user, "name")), ui::escape_markdown(id));
                let actions = vec![view.action("Open Profile", "open", link), view.action("Copy Username", "copy", format!("@{name}")), view.action("Copy User Id", "copy", id)];
                Page::new(self.title(), kit::detail(&markdown, vec![], actions))
            }
            "check" => {
                let said = kit::fence(text(screen, "said"), "text");
                let error = if screen["ok"] == true { "" } else { "❌ **Error:**\n\n" };
                let actions = vec![view.action("Open X", "open", "https://x.com"), kit::refresh(view, "Check Again")];
                Page::new(self.title(), kit::detail(&format!("## Credential Check\n\n---\n\n{error}{said}"), vec![], actions))
            }
            _ => {
                let (tweets, more) = (array(&screen["tweets"]), screen["further"] == true);
                let mut rows: Vec<_> = tweets.iter().map(|tweet| self.row(tweet, more, view)).collect();
                if more {
                    let actions = vec![view.action("Load More", "further", Value::Null)];
                    rows.push(Row { id: "more", title: "Load More...", subtitle: &format!("Showing {} of {MOST}", tweets.len()), icon: kit::icon("⇩", "secondary-text"), actions, ..Default::default() }.build());
                }
                let thing = self.title().to_lowercase();
                if rows.is_empty() {
                    let again = kit::refresh(view, "Refresh");
                    rows.push(ui::empty("List.EmptyView", &format!("No {}", self.title()), &format!("Your account has no {thing}."), &[again]));
                }
                let title = format!("{} ({}{})", self.title(), tweets.len(), if more { format!("/{MOST}") } else { String::new() });
                let detail = !tweets.is_empty();
                Page::new(title, kit::list(rows, json!({"filtering": true, "searchBarPlaceholder": format!("Search {thing}..."), "isShowingDetail": detail})))
            }
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "further" => {
                screen["count"] = json!((screen["count"].as_u64().unwrap_or(BATCH) + BATCH).min(MOST));
                Ok(After::Reload)
            }
            "remove" => {
                let Some(tweet) = array(&screen["tweets"]).iter().find(|tweet| tweet["id"] == data) else { return Ok(After::Reload) };
                let question = format!("Remove bookmark for tweet by @{}?", text(tweet, "user"));
                if !kit::confirm(call.ctx, "Remove Bookmark", &question, "Remove").await? {
                    return Ok(After::Stay);
                }
                let bird = installed(call.preferences()).ok_or("The bird program was not found any more")?;
                let output = bird.run(&["unbookmark", text(tweet, "id")]).await?;
                if output.ok { Ok(After::Changed("Bookmark removed".into())) } else { Err(Fault::titled("Failed to Remove Bookmark", output.reason("The bird program reported a failure."))) }
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Bird(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_hidden() {
        let hex = "0123456789abcdef0123456789abcdef01234567";
        for (raw, wanted) in [
            ("[ok] auth_token: 0123456789...", "[ok] auth_token: [hidden]"),
            ("ct0=abc%20def; x", "ct0=[hidden]; x"),
            ("{\"auth_token\": \"abc\", \"n\": 1}", "{\"auth_token\": \"[hidden]\", \"n\": 1}"),
            ("AUTH_TOKEN: abc", "AUTH_TOKEN: [hidden]"),
            ("Missing auth_token - sign in to x.com", "Missing auth_token - sign in to x.com"),
            ("\u{1b}[32mauth_token:\u{1b}[0m abcdef...", "auth_token: [hidden]"),
            ("привет 👋 ct0", "привет 👋 ct0"),
        ] {
            assert_eq!(hidden(raw), wanted);
        }
        assert_eq!(hidden(&format!("cookie {hex}!\nline")), "cookie [hidden]!\nline");
        assert_eq!(hidden("auth_token: "), "auth_token: ");
    }

    #[test]
    fn half_characters_do_not_stop_the_list() {
        for (raw, wanted) in [
            (r#""a\ud83d b""#, "a b"),
            (r#""\ude00a""#, "a"),
            (r#""\ud83d\ude00""#, "😀"),
            (r#""\\ud83d\n""#, "\\ud83d\n"),
            (r#""\ud83d\ud83d\ude00\u0041""#, "😀A"),
            (r#""я\ud83d""#, "я"),
        ] {
            assert_eq!(serde_json::from_str::<String>(&mended(raw)).unwrap(), wanted, "{raw}");
        }
        assert_eq!(mended("\\"), "\\");
        assert_eq!(mended("\\ud8"), "\\ud8");
    }

    #[test]
    fn tweets_are_read_carefully() {
        let raw = json!({"id": "12", "text": "Hi\u{0}", "createdAt": "Wed Oct 10 20:19:24 +0000 2018", "likeCount": 3, "author": {"username": "a_b", "name": "A"}, "media": [{"url": "https://pbs.twimg.com/a.jpg"}]});
        let made = tweet(&raw).unwrap();
        assert_eq!((text(&made, "text"), made["posted"].as_i64(), made["likes"].as_u64()), ("Hi", Some(1_539_202_764_000), Some(3)));
        assert_eq!(made["replies"], Value::Null);
        for bad in [json!({"id": "--help", "text": "a"}), json!({"id": "1"}), json!({"id": 1, "text": "a"}), json!(null)] {
            assert!(tweet(&bad).is_none());
        }
        assert_eq!(tweet(&json!({"id": "1", "text": "a", "author": {"username": "a/b"}})).unwrap()["user"], "i");
    }
}
