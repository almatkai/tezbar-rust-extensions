//! Sessions, activities, plans and changes, as Jules describes them. No I/O.
use crate::kit::{self, text};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use tezbar_port_kit::ui;
use url::Url;

pub const NO_REPOSITORY: &str = "No Repository";
pub const GROUPS: [&str; 5] = ["Today", "Yesterday", "This Week", "This Month", "Older"];
pub const WAITING: &str = "AWAITING_PLAN_APPROVAL";

/// Name in the API, words, icon and tint.
const STATES: [(&str, &str, &str, &str); 9] = [
    ("STATE_UNSPECIFIED", "Unspecified", "circle", "primaryText"),
    ("QUEUED", "Queued", "circle", "secondaryText"),
    ("PLANNING", "Planning", "circle", "secondaryText"),
    (WAITING, "Awaiting Plan Approval", "exclamationmark", "yellow"),
    ("AWAITING_USER_FEEDBACK", "Awaiting User Feedback", "exclamationmark", "yellow"),
    ("IN_PROGRESS", "In Progress", "clock", "#3B82F6"),
    ("PAUSED", "Paused", "⏸", "primaryText"),
    ("FAILED", "Failed", "xmark", "red"),
    ("COMPLETED", "Completed", "checkmark", "green"),
];

// ---- Sessions and repositories ----

/// A resource name of the API that is safe as a part of an address.
fn plain_name(value: &Value, kind: &str) -> Option<String> {
    let name = value.as_str()?;
    let id = name.strip_prefix(kind)?.strip_prefix('/')?;
    let plain = !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    plain.then(|| name.to_owned())
}

/// What the screens need of a session.
pub fn session(raw: &Value) -> Option<Value> {
    let name = plain_name(&raw["name"], "sessions")?;
    let id = name.rsplit('/').next().unwrap_or_default().to_owned();
    let page = kit::picture(&raw["url"]).unwrap_or_else(|| format!("https://jules.google.com/session/{id}"));
    let pull = kit::array(&raw["outputs"]).iter().find_map(|output| kit::picture(&output["pullRequest"]["url"]));
    Some(json!({
        "name": name, "id": id, "title": ui::bounded(text(raw, "title"), 2000), "prompt": ui::bounded(text(raw, "prompt"), 100_000),
        "state": text(raw, "state"), "source": text(&raw["sourceContext"], "source"), "url": page, "pull": pull, "created": raw["createTime"],
    }))
}

/// The words, the icon and the tint of a state. A state that is new to this extension shows its
/// own name.
pub fn state(session: &Value) -> (String, Value) {
    let code = text(session, "state");
    match STATES.iter().find(|(name, ..)| *name == code) {
        Some((_, words, icon, tint)) => ((*words).to_owned(), kit::icon(icon, tint)),
        None => (kit::show(&session["state"]), kit::icon("circle", "primaryText")),
    }
}

/// The first line of the title, or the id.
pub fn headline(session: &Value, characters: usize) -> String {
    let title = text(session, "title").trim_start().lines().next().unwrap_or_default().trim();
    kit::cut(if title.is_empty() { text(session, "id") } else { title }, characters)
}

pub fn repository(source: &str) -> String {
    let name = ui::clean_line(source.strip_prefix("sources/github/").unwrap_or(source), 300);
    if name.is_empty() { NO_REPOSITORY.into() } else { name }
}

/// The index in `GROUPS`.
pub fn group(session: &Value, now: DateTime<Local>) -> usize {
    let Some(created) = kit::moment(&session["created"]) else { return 4 };
    match (now.date_naive() - created.date_naive()).num_days() {
        ..=0 => 0,
        1 => 1,
        2..=7 => 2,
        8..=30 => 3,
        _ => 4,
    }
}

/// Repository and number of a pull request on GitHub. Both are plain enough for a command line.
pub fn pull_request(url: &str) -> Option<(String, String)> {
    let url = Url::parse(url).ok().filter(|url| url.scheme() == "https" && url.host_str() == Some("github.com"))?;
    let parts: Vec<&str> = url.path_segments()?.collect();
    let plain = |part: &str| !part.is_empty() && !part.starts_with('-') && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    match parts.as_slice() {
        [owner, name, "pull", number, ..] if plain(owner) && plain(name) && number.bytes().all(|b| b.is_ascii_digit()) && !number.is_empty() => Some((format!("{owner}/{name}"), (*number).to_owned())),
        _ => None,
    }
}

/// A repository that Jules can work on.
pub fn source(raw: &Value) -> Option<Value> {
    let name = kit::setting(raw, "name")?;
    let repository = raw["githubRepo"].as_object().map(|_| &raw["githubRepo"])?;
    let branches: Vec<String> = kit::array(&repository["branches"]).iter().map(|branch| kit::show(&branch["displayName"])).filter(|branch| !branch.is_empty()).collect();
    let page = [text(repository, "owner"), text(repository, "repo")].map(tezbar_extension_sdk::encode_component);
    Some(json!({
        "name": name, "private": repository["isPrivate"] == true, "branches": branches,
        "default": kit::show(&repository["defaultBranch"]["displayName"]),
        "page": format!("https://github.com/{}/{}", page[0], page[1]),
    }))
}

// ---- Activities ----

fn is(activity: &Value, kind: &str) -> bool {
    activity[kind].is_object()
}

/// The activity without the contents of its pictures.
pub fn light(mut activity: Value) -> Value {
    for artifact in activity.get_mut("artifacts").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(media) = artifact.get_mut("media").and_then(Value::as_object_mut) {
            media.remove("data");
        }
    }
    activity
}

/// Whether an activity passes one of the filters of the settings.
pub fn passes(activity: &Value, filter: &str) -> bool {
    match filter {
        "messages" => is(activity, "userMessaged") || is(activity, "agentMessaged"),
        "artifacts" => !kit::array(&activity["artifacts"]).is_empty(),
        "hide-progress" => !is(activity, "progressUpdated"),
        _ => true,
    }
}

fn reason(activity: &Value) -> String {
    let reason = kit::show(&activity["sessionFailed"]["reason"]);
    if reason.is_empty() { "Unknown reason".into() } else { reason }
}

pub fn title(activity: &Value) -> String {
    let or = |words: String, other: &str| if words.is_empty() { other.to_owned() } else { words };
    if is(activity, "userMessaged") {
        "User Message".into()
    } else if is(activity, "agentMessaged") {
        "Agent Message".into()
    } else if is(activity, "planGenerated") {
        "Plan Generated".into()
    } else if is(activity, "planApproved") {
        "Plan Approved".into()
    } else if is(activity, "progressUpdated") {
        or(kit::show(&activity["progressUpdated"]["title"]), "Progress Update")
    } else if is(activity, "sessionCompleted") {
        "Session Completed".into()
    } else if is(activity, "sessionFailed") {
        format!("Session Failed: {}", reason(activity))
    } else {
        or(kit::show(&activity["description"]), "Activity")
    }
}

/// What the user or Jules wrote.
pub fn message(activity: &Value) -> Option<&str> {
    let words = [text(&activity["userMessaged"], "userMessage"), text(&activity["agentMessaged"], "agentMessage")];
    words.into_iter().find(|words| !words.is_empty())
}

/// Markdown from outside. Its pictures become links, so that opening a screen asks no other server.
pub fn guarded(markdown: &str) -> String {
    ui::bounded(markdown, 1_000_000).replace("![", "! [")
}

/// An activity as Markdown. Without `full`, changes and outputs of commands are only named.
pub fn body(activity: &Value, full: bool) -> String {
    let mut out = if let Some(words) = message(activity) {
        guarded(words)
    } else if let Some(plan) = plan(activity) {
        let steps = steps(plan);
        let mut out = format!("**Plan with {} steps:**\n\n", steps.len());
        for (index, step) in steps.iter().take(4).enumerate() {
            out.push_str(&format!("{}. {}\n", index + 1, kit::md(&step["title"])));
        }
        if steps.len() > 4 {
            out.push_str(&format!("\n_...and {} more steps_", steps.len() - 4));
        }
        out
    } else if is(activity, "progressUpdated") {
        guarded(text(&activity["progressUpdated"], "description"))
    } else if is(activity, "sessionFailed") {
        guarded(text(&activity["sessionFailed"], "reason"))
    } else {
        guarded(text(activity, "description"))
    };
    let artifacts = kit::array(&activity["artifacts"]);
    if !artifacts.is_empty() {
        out.push_str("\n\n### Artifacts\n");
    }
    for artifact in artifacts {
        let change = &artifact["changeSet"];
        if change.is_object() {
            out.push_str(&format!("\n**Change Set**: {}\n", kit::md(&change["source"])));
            match text(&change["gitPatch"], "unidiffPatch") {
                "" => {}
                patch if full => out.push_str(&format!("\n{}", kit::code_block("diff", patch))),
                _ => out.push_str("\n_Git patch omitted_\n"),
            }
        }
        if artifact["media"].is_object() {
            out.push_str(&format!("\n_Media ({}), see View Media_\n", kit::md(&artifact["media"]["mimeType"])));
        }
        let bash = &artifact["bashOutput"];
        if bash.is_object() {
            let code = match bash["exitCode"].as_i64() {
                Some(0) => "0 ✅".to_owned(),
                Some(code) => format!("{code} ❌"),
                None => "N/A".into(),
            };
            out.push_str(&format!("\n**Command**:\n\n{}\n**Exit Code**: {code}\n", kit::code_block("bash", text(bash, "command"))));
            if full {
                out.push_str(&format!("\n{}", kit::code_block("", text(bash, "output"))));
            }
        }
    }
    out
}

/// Every activity one after the other.
pub fn log(activities: &[Value], full: bool) -> String {
    activities.iter().map(|activity| body(activity, full)).collect::<Vec<_>>().join("\n\n---\n\n")
}

/// The latest activity that passes the test.
pub fn latest(activities: &[Value], test: impl Fn(&Value) -> bool) -> Option<&Value> {
    activities.iter().filter(|activity| test(activity)).max_by_key(|activity| kit::moment(&activity["createTime"]))
}

/// One line about an activity.
pub fn brief(activity: &Value) -> String {
    let words = |who: &str, message: &str| format!("{who}: {}", kit::cut(&ui::clean_line(message, 4000), 180));
    if is(activity, "userMessaged") {
        words("You", text(&activity["userMessaged"], "userMessage"))
    } else if is(activity, "agentMessaged") {
        words("Jules", text(&activity["agentMessaged"], "agentMessage"))
    } else if is(activity, "progressUpdated") {
        words("Progress Update", &title(activity))
    } else if ["planGenerated", "sessionCompleted", "sessionFailed"].iter().any(|kind| is(activity, kind)) {
        title(activity)
    } else {
        String::new()
    }
}

// ---- Plans ----

pub fn plan(activity: &Value) -> Option<&Value> {
    let plan = &activity["planGenerated"]["plan"];
    plan.is_object().then_some(plan)
}

pub fn steps(plan: &Value) -> &[Value] {
    kit::array(&plan["steps"])
}

/// The number of a step as people count. The API leaves out the index 0.
pub fn number(step: &Value) -> u64 {
    step["index"].as_u64().unwrap_or_default().saturating_add(1)
}

pub fn plan_markdown(plan: &Value) -> String {
    let step = |step: &Value| format!("{}. **{}**\n   {}", number(step), text(step, "title"), text(step, "description"));
    steps(plan).iter().map(step).collect::<Vec<_>>().join("\n\n")
}

// ---- Changes ----

/// Splits a patch at the headers of its files.
fn split(patch: &str) -> Vec<String> {
    let mut parts: Vec<String> = vec![];
    for line in patch.split_inclusive('\n') {
        match parts.last_mut() {
            Some(part) if !line.starts_with("diff --git ") => part.push_str(line),
            _ => parts.push(line.to_owned()),
        }
    }
    parts
}

/// The new name in `diff --git a/old b/new`. Git puts names with unusual characters in quotes.
fn file_name(part: &str) -> Option<String> {
    let names = part.lines().next()?.strip_prefix("diff --git ")?;
    let (_, name) = names.split_once(" b/").or_else(|| names.split_once(" \"b/"))?;
    let name = ui::clean_line(name.trim_end_matches('"'), 1000);
    (!name.is_empty()).then_some(name)
}

/// The lines people read: without the header, and with the place of a hunk on a line of its own.
fn readable(part: &str) -> String {
    let mut lines = vec![];
    let mut header = true;
    for line in part.lines() {
        header &= !line.starts_with("@@ ");
        if header && ["diff --git ", "index ", "--- ", "+++ "].iter().any(|start| line.starts_with(start)) {
            continue;
        }
        match line.strip_prefix("@@ ").and_then(|rest| rest.split_once(" @@ ")) {
            Some((place, context)) => lines.extend([format!("@@ {place} @@"), context.to_owned()]),
            None => lines.push(line.to_owned()),
        }
    }
    lines.join("\n").trim().to_owned()
}

/// A word for a command line of a Unix shell.
fn quoted(word: &str) -> String {
    let plain = word.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./+@=,".contains(&b));
    if plain { word.into() } else { format!("'{}'", word.replace('\'', "'\\''")) }
}

/// The command that shows the same change in a copy of the repository.
fn command(part: &str, name: &str) -> Option<String> {
    let range = part.lines().find_map(|line| line.strip_prefix("index "))?.split_whitespace().next()?;
    let (from, to) = range.split_once("..")?;
    let hash = |raw: &str| !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_hexdigit());
    (hash(from) && hash(to)).then(|| format!("git diff {from}..{to} -- {}", quoted(name)))
}

/// The changed files of all activities sorted by name, and the commit message Jules suggests.
/// The first change of a file counts.
pub fn changes(activities: &[Value]) -> (Vec<Value>, String) {
    let mut files: Vec<Value> = vec![];
    let artifacts = activities.iter().flat_map(|activity| kit::array(&activity["artifacts"]));
    for patch in artifacts.map(|artifact| &artifact["changeSet"]["gitPatch"]) {
        let (whole, commit) = (text(patch, "unidiffPatch"), text(patch, "suggestedCommitMessage"));
        let mut found: Vec<(String, String)> = split(whole).into_iter().filter_map(|part| Some((file_name(&part)?, part))).collect();
        if found.is_empty() && !whole.trim().is_empty() {
            found.push(("Changes".into(), whole.to_owned()));
        }
        for (name, part) in found {
            if !files.iter().any(|file| file["name"] == name.as_str()) {
                files.push(json!({"name": name, "patch": part.trim(), "shown": readable(&part), "command": command(&part, &name), "commit": commit}));
            }
        }
    }
    files.sort_by_cached_key(|file| text(file, "name").to_lowercase());
    let commit = files.iter().map(|file| text(file, "commit")).find(|commit| !commit.trim().is_empty()).unwrap_or_default().to_owned();
    (files, commit)
}

// ---- Media ----

/// The ending of a saved file.
pub fn ending(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or_default().trim() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/webp" => "webp",
        "video/webm" => "webm",
        "video/mp4" => "mp4",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => "bin",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn a_session_has_a_safe_name_and_safe_links() {
        let read = |raw: Value| session(&raw);
        for bad in ["sessions/../sources", "sessions/", "sessions/a/b", "sessions/a?b", "x/1", "sessions/é"] {
            assert_eq!(read(json!({"name": bad})), None, "{bad}");
        }
        let one = read(json!({"name": "sessions/12", "url": "javascript:x", "outputs": [{}, {"pullRequest": {"url": "https://github.com/o/r/pull/7"}}], "title": "Починить\nвторая"})).unwrap();
        assert_eq!((text(&one, "id"), text(&one, "url"), text(&one, "pull")), ("12", "https://jules.google.com/session/12", "https://github.com/o/r/pull/7"));
        assert_eq!((headline(&one, 75), headline(&one, 4), headline(&json!({"id": "9"}), 75)), ("Починить".into(), "Почи…".into(), "9".into()));
        assert_eq!((state(&json!({"state": "IN_PROGRESS"})).0, state(&json!({"state": "NEW_ONE"})).0), ("In Progress".into(), "NEW_ONE".into()));
        assert_eq!((repository("sources/github/o/r"), repository("")), ("o/r".into(), NO_REPOSITORY.into()));
    }

    #[test]
    fn sessions_are_grouped_by_day() {
        let now = Local::now();
        let made = |days: i64| group(&json!({"created": (now - Duration::days(days)).to_rfc3339()}), now);
        assert_eq!([-1, 0, 1, 2, 6, 12, 29, 40].map(made), [0, 0, 1, 2, 2, 3, 3, 4]);
        assert_eq!(group(&json!({"created": "soon"}), now), 4);
    }

    #[test]
    fn only_real_pull_requests_reach_a_command() {
        assert_eq!(pull_request("https://github.com/o/r.x/pull/7/files"), Some(("o/r.x".into(), "7".into())));
        for bad in ["https://github.com/o/r/pull/7;rm", "https://evil.example/o/r/pull/7", "https://github.com/$(x)/r/pull/7", "https://github.com/o/r/issues/7", "https://github.com/o/r/pull/", "nope"] {
            assert_eq!(pull_request(bad), None, "{bad}");
        }
    }

    #[test]
    fn activities_have_titles_and_texts() {
        let plan = json!({"planGenerated": {"plan": {"steps": [{"title": "A*"}, {"title": "B", "index": 1, "description": "d"}, {}, {}, {}]}}});
        assert_eq!(title(&plan), "Plan Generated");
        assert!(body(&plan, true).starts_with("**Plan with 5 steps:**\n\n1. A\\*\n") && body(&plan, true).ends_with("_...and 1 more steps_"));
        assert!(plan_markdown(&plan["planGenerated"]["plan"]).starts_with("1. **A***\n   \n\n2. **B**\n   d"));
        assert_eq!(title(&json!({"sessionFailed": {}})), "Session Failed: Unknown reason");
        assert_eq!(title(&json!({"progressUpdated": {}})), "Progress Update");
        assert_eq!(title(&json!({"sessionCompleted": {}, "artifacts": "x"})), "Session Completed");
        let rich = json!({"agentMessaged": {"agentMessage": "Hi ![x](https://e.org/a.png)"}, "artifacts": [
            {"changeSet": {"source": "s", "gitPatch": {"unidiffPatch": "+```\n+a"}}}, {"media": {"mimeType": "image/png", "data": "AAAA"}},
            {"bashOutput": {"command": "ls `x`", "output": "secret out", "exitCode": 2}}, {"bashOutput": {}}, null,
        ]});
        let (long, short) = (body(&rich, true), body(&rich, false));
        assert!(!long.contains("![") && long.contains("````diff\n") && long.contains("2 ❌") && long.contains("N/A") && long.contains("secret out"));
        assert!(!short.contains("secret out") && short.contains("omitted") && short.contains("image/png"));
        assert_eq!(light(rich.clone())["artifacts"][1]["media"], json!({"mimeType": "image/png"}));
        assert_eq!(brief(&rich), "Jules: Hi ![x](https://e.org/a.png)");
        for odd in [Value::Null, json!([]), json!({"artifacts": {}}), json!({"planGenerated": {}}), json!({"userMessaged": "x"})] {
            let _ = (title(&odd), body(&odd, true), brief(&odd), light(odd.clone()));
        }
    }

    #[test]
    fn filters_and_the_latest() {
        let all = [json!({"id": 1, "createTime": "2026-01-02T00:00:00Z", "userMessaged": {}}), json!({"id": 2, "createTime": "2026-01-01T00:00:00Z", "progressUpdated": {}, "artifacts": [{}]}), json!({"id": 3})];
        let kept = |filter: &str| all.iter().filter(|a| passes(a, filter)).map(|a| a["id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!((kept("all"), kept("messages"), kept("artifacts"), kept("hide-progress")), (vec![1, 2, 3], vec![1], vec![2], vec![1, 3]));
        assert_eq!(latest(&all, |_| true).unwrap()["id"], 1);
        assert!(latest(&all, |a| plan(a).is_some()).is_none());
    }

    #[test]
    fn a_patch_is_split_into_files() {
        let patch = "diff --git a/b.rs b/b.rs\nindex 12ab..34cd 100644\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@ fn x()\n--- old\n+new\ndiff --git a/A b.txt b/A b.txt\nnew file mode 100644\n@@ -0,0 +1 @@\n+x\n";
        let activity = |patch: &str| json!({"artifacts": [{"changeSet": {"gitPatch": {"unidiffPatch": patch, "suggestedCommitMessage": "Fix"}}}]});
        let (files, commit) = changes(&[activity(patch), activity("diff --git a/b.rs b/b.rs\n+later"), activity("")]);
        assert_eq!(files.iter().map(|f| text(f, "name")).collect::<Vec<_>>(), ["A b.txt", "b.rs"]);
        assert_eq!(files[1]["shown"], "@@ -1 +1 @@\nfn x()\n--- old\n+new");
        assert_eq!((&files[1]["command"], &files[0]["command"]), (&json!("git diff 12ab..34cd -- b.rs"), &Value::Null));
        assert_eq!(commit, "Fix");
        assert_eq!(text(&changes(&[activity("+only")]).0[0], "name"), "Changes");
        assert_eq!(command("index 1..2\n", "a'$(x) b").as_deref(), Some("git diff 1..2 -- 'a'\\''$(x) b'"));
        assert_eq!(command("index 1..$(x)\n", "a"), None);
    }

    #[test]
    fn repositories() {
        let one = source(&json!({"name": "sources/github/o/r", "githubRepo": {"owner": "o", "repo": "../x", "isPrivate": true, "branches": [{"displayName": "main"}, {}], "defaultBranch": {"displayName": "main"}}})).unwrap();
        assert_eq!((&one["branches"], text(&one, "page")), (&json!(["main"]), "https://github.com/o/..%2Fx"));
        assert!(source(&json!({"name": "sources/x"})).is_none() && source(&json!({"githubRepo": {}})).is_none());
        assert_eq!((ending("image/svg+xml"), ending("text/plain; charset=utf-8"), ending("../exe")), ("svg", "txt", "bin"));
    }
}
