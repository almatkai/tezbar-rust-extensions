//! What the list and the details show of a notification, by the service it came from.
use super::marks::{self, elapsed};
use crate::kit::{self, array, fact, note, tag, text};
use crate::net::part;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::ui::escape_markdown;

type Facts = Vec<(String, String)>;

#[derive(Default)]
struct Shown {
    label: &'static str,
    icon: &'static str,
    subtitle: String,
    url: String,
    /// When this is not the time of the notification itself.
    updated: String,
    accessories: Vec<Value>,
    markdown: String,
    facts: Facts,
    /// Title and address of further links.
    links: Vec<(&'static str, String)>,
}

struct Source<'a> {
    title: &'a str,
    task: &'a Value,
    content: &'a Value,
    now: DateTime<Utc>,
}

/// `{id, title, label, icon, subtitle, url, accessories, markdown, facts, links, task}`.
/// `task` is the id of the task that the notification stands for.
pub fn read(notification: &Value, room: usize, now: DateTime<Utc>) -> Option<Value> {
    let id = notification["id"].as_str().filter(|id| !id.is_empty())?;
    let title = kit::line(text(notification, "title"));
    let data = &notification["source_item"]["data"];
    let source = Source { title: &title, task: &notification["task"], content: &data["content"], now };
    let mut shown = match text(data, "type") {
        "GithubNotification" => github(&source),
        "LinearNotification" => linear(&source),
        "LinearIssue" => issue(&source, source.content),
        "GoogleMailThread" => mail(&source),
        "SlackStar" | "SlackReaction" => slack_item(&source, text(data, "type") == "SlackStar"),
        "SlackThread" => slack_thread(&source),
        kind @ ("TodoistItem" | "TickTickItem") => task(&source, kind == "TodoistItem"),
        "GoogleCalendarEvent" => event(&source),
        "GoogleDriveComment" => comment(&source),
        "WebPage" => page(&source),
        _ => Shown { label: "Notification", icon: "🔔", subtitle: format!("#{}", kit::id(&notification["source_item"]["source_id"])), markdown: heading(&title), ..Shown::default() },
    };
    let updated = if shown.updated.is_empty() { text(notification, "updated_at") } else { &shown.updated };
    shown.accessories.push(note(elapsed(updated, now)));
    let from_task = matches!(text(notification, "kind"), "Todoist" | "TickTick");
    Some(json!({
        "id": id, "title": title, "label": shown.label, "icon": shown.icon, "subtitle": kit::line(&shown.subtitle),
        "url": tezbar_port_kit::web::safe_link(&shown.url), "accessories": shown.accessories, "markdown": kit::plain(&shown.markdown, room),
        "facts": shown.facts, "links": shown.links, "task": if from_task { text(source.task, "id") } else { "" },
    }))
}

fn heading(title: &str) -> String {
    format!("# {}", escape_markdown(&kit::line(title)))
}

/// Everything that is not empty, with an empty line between.
fn join(parts: Vec<String>) -> String {
    parts.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Values with a comma between.
fn all<'a>(list: &'a Value, name: impl Fn(&'a Value) -> &'a str) -> String {
    array(list).iter().map(name).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
}

fn day(raw: &str) -> String {
    // A day without a time has no zone to move it into.
    if raw.len() == 10 { kit::line(raw) } else { kit::moment(raw).map(|at| at.format("%Y-%m-%d").to_string()).unwrap_or_default() }
}

fn day_and_time(raw: &str) -> String {
    kit::moment(raw).map(|at| at.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

// --- GitHub -----------------------------------------------------------------------------------

/// A person, a bot or a team.
fn actor(actor: &Value) -> &str {
    let content = &actor["content"];
    [text(content, "name"), text(content, "login")].into_iter().find(|name| !name.is_empty()).unwrap_or("Unknown")
}

fn github(source: &Source) -> Shown {
    let content = source.content;
    let item = &content["item"]["content"];
    let shown = Shown { label: "GitHub", icon: "🐙", ..Shown::default() };
    match text(&content["item"], "type") {
        "GithubPullRequest" => pull_request(source, item, shown),
        "GithubDiscussion" => discussion(source, item, shown),
        _ => {
            let (repository, subject) = (&content["repository"], &content["subject"]);
            let name = text(repository, "name_with_owner");
            let actions = || if subject["type"] == "CheckSuite" { format!("{}/actions", text(repository, "url")) } else { text(repository, "url").to_owned() };
            Shown {
                subtitle: name.to_owned(),
                url: page_of(text(subject, "url")).unwrap_or_else(actions),
                updated: text(content, "updated_at").to_owned(),
                markdown: heading(source.title),
                facts: vec![fact("Repository", name), fact("Subject", text(subject, "type")), fact("Reason", text(content, "reason").replace('_', " "))],
                ..shown
            }
        }
    }
}

/// The page for people that belongs to an address of the API.
fn page_of(api: &str) -> Option<String> {
    let path = api.strip_prefix("https://api.github.com/repos/")?;
    Some(format!("https://github.com/{}", path.replacen("/pulls/", "/pull/", 1)))
}

fn check_sign(run: &Value) -> &'static str {
    if !matches!(text(run, "status"), "" | "Completed") {
        return "⏳";
    }
    match text(run, "conclusion") {
        "Success" => "✅",
        "Failure" | "StartupFailure" | "TimedOut" => "❌",
        "ActionRequired" => "⚠️",
        "Cancelled" | "Skipped" | "Stale" => "⚪",
        "Neutral" => "➖",
        _ => "🟡",
    }
}

/// How far the checks of a pull request are. Queued suites do not count.
fn checks(commit: &Value) -> &'static str {
    let runs = || array(&commit["check_suites"]).iter().filter(|suite| suite["status"] != "Queued").flat_map(|suite| array(&suite["check_runs"]));
    let done = || runs().filter(|run| run["status"] == "Completed");
    match (runs().count(), done().count()) {
        (0, _) => "",
        (_, 0) => "⏸ Checks pending",
        (all, some) if some < all => "⏳ Checks running",
        _ if done().any(|run| !matches!(text(run, "conclusion"), "" | "Success")) => "❌ Checks failed",
        _ => "✅ Checks passed",
    }
}

fn comments(item: &Value) -> Value {
    let count = item["comments_count"].as_u64().unwrap_or(0);
    note(if count > 0 { format!("💬 {count}") } else { String::new() })
}

fn pull_request(source: &Source, pr: &Value, shown: Shown) -> Shown {
    let (state, color) = match text(pr, "state") {
        "Merged" => ("Merged", "raycast-purple"),
        "Closed" => ("Closed", "raycast-red"),
        _ if pr["is_draft"] == true => ("Draft", "raycast-secondary-text"),
        _ => ("Open", "raycast-green"),
    };
    let review = match text(pr, "review_decision") {
        "Approved" => tag("Approved", "raycast-green"),
        "ChangesRequested" => tag("Changes requested", "raycast-red"),
        "ReviewRequired" => tag("Review required", "raycast-orange"),
        _ => note(""),
    };
    let commit = &pr["latest_commit"];
    let runs: Vec<String> = array(&commit["check_suites"])
        .iter()
        .flat_map(|suite| array(&suite["check_runs"]))
        .map(|run| format!("{} {}", check_sign(run), escape_markdown(&kit::line(text(run, "name")))))
        .collect();
    let reviews = array(&pr["reviews"]).iter().map(|review| {
        let sign = match text(review, "state") {
            "Approved" => "✅",
            "ChangesRequested" => "🔴",
            "Commented" => "💬",
            "Dismissed" => "🚫",
            _ => "⏳",
        };
        join(vec![format!("{sign} **{}**", escape_markdown(actor(&review["author"]))), marks::html(text(review, "body"))])
    });
    let said = array(&pr["comments"]).iter().map(|comment| spoken(actor(&comment["author"]), &elapsed(text(comment, "created_at"), source.now), &marks::html(text(comment, "body"))));
    let part = |title: &str, body: String| if body.is_empty() { body } else { format!("---\n\n## {title}\n\n{body}") };
    let number = kit::id(&pr["number"]);
    let repository = [&pr["head_repository"], &pr["base_repository"], &source.content["repository"]].into_iter().map(|r| text(r, "name_with_owner")).find(|name| !name.is_empty()).unwrap_or_default();
    let count = |name: &str| pr[name].as_u64().unwrap_or(0);
    let mergeable = if state == "Open" || state == "Draft" { format!("{} · {}", text(pr, "mergeable_state"), text(pr, "merge_state_status")) } else { String::new() };
    Shown {
        label: "GitHub Pull Request",
        subtitle: format!("{repository} #{number}"),
        url: text(pr, "url").to_owned(),
        updated: text(pr, "updated_at").to_owned(),
        accessories: vec![note(checks(commit)), review, comments(pr), tag(state, color), note(actor(&pr["author"]))],
        markdown: join(vec![
            heading(&format!("{} #{number}", text(pr, "title"))),
            marks::html(text(pr, "body")),
            part("Checks", runs.join("  \n")),
            part("Reviews", join(reviews.collect())),
            part("Comments", said.collect::<Vec<_>>().join("\n\n---\n\n")),
        ]),
        facts: vec![
            fact("Status", state),
            fact("Mergeable", mergeable),
            fact("Changes", format!("+{} −{} in {}", count("additions"), count("deletions"), kit::count(count("changed_files") as usize, "file"))),
            fact("Branch", format!("{} → {}", text(pr, "head_ref_name"), text(pr, "base_ref_name"))),
            fact("Review", text(pr, "review_decision")),
            fact("Author", actor(&pr["author"])),
            fact("Assignees", all(&pr["assignees"], actor)),
            fact("Review Requests", all(&pr["review_requests"], actor)),
            fact("Labels", all(&pr["labels"], |label| text(label, "name"))),
        ],
        ..shown
    }
}

fn spoken(who: &str, when: &str, what: &str) -> String {
    format!("**{}** · {when}\n\n{what}", escape_markdown(&kit::line(who)))
}

fn discussion(source: &Source, talk: &Value, shown: Shown) -> Shown {
    let answer = &talk["answer"];
    let answer = if answer.is_object() { format!("---\n\n## ✅ Answer\n\n**{}**\n\n{}", escape_markdown(actor(&answer["author"])), marks::html(text(answer, "body"))) } else { String::new() };
    let opened = format!("*Opened by {} · {}*", escape_markdown(actor(&talk["author"])), elapsed(text(talk, "created_at"), source.now));
    let state = text(talk, "state_reason");
    let color = match state {
        "Resolved" => "raycast-purple",
        "Duplicate" | "Outdated" => "raycast-secondary-text",
        _ => "raycast-green",
    };
    let answered = &talk["answer_chosen_by"];
    Shown {
        label: "GitHub Discussion",
        subtitle: text(&talk["repository"], "name_with_owner").to_owned(),
        url: text(talk, "url").to_owned(),
        updated: text(talk, "updated_at").to_owned(),
        accessories: vec![comments(talk), tag(if state.is_empty() { "Open" } else { state }, color), note(actor(&talk["author"]))],
        markdown: join(vec![heading(&format!("{} #{}", text(talk, "title"), kit::id(&talk["number"]))), opened, marks::html(text(talk, "body")), answer]),
        facts: vec![
            fact("Repository", text(&talk["repository"], "name_with_owner")),
            fact("State", state),
            fact("Comments", kit::id(&talk["comments_count"])),
            fact("Updated", elapsed(text(talk, "updated_at"), source.now)),
            fact("Answered by", if answered.is_object() { actor(answered) } else { "" }),
            fact("Labels", all(&talk["labels"], |label| text(label, "name"))),
        ],
        ..shown
    }
}

// --- Linear -----------------------------------------------------------------------------------

fn reason(kind: &str) -> &str {
    match kind {
        "issueAddedToTriage" => "Added To Triage",
        "issueAddedToView" => "Added To View",
        "issueAssignedToYou" => "Assigned To You",
        "issueBlocking" => "Blocked",
        "issueCommentMention" => "Comment Mention",
        "issueCommentReaction" => "Comment Reaction",
        "issueCreated" => "Created",
        "issueDue" => "Due",
        "issueEmojiReaction" => "Reaction",
        "issueMention" => "Mention",
        "issueNewComment" => "New Comment",
        "issueStatusChanged" => "Status Changed",
        "issueUnassignedFromYou" => "Unassigned From You",
        "projectAddedAsLead" => "Added As Lead",
        "projectAddedAsMember" => "Added As Member",
        "projectUpdateCreated" => "Update Created",
        "projectUpdateMentionPrompt" => "Update Mention",
        other => other,
    }
}

fn linear(source: &Source) -> Shown {
    let content = &source.content["content"];
    let mut shown = if source.content["type"] == "ProjectNotification" { project(&content["project"]) } else { issue(source, &content["issue"]) };
    shown.updated = text(content, "updated_at").to_owned();
    shown.accessories.insert(0, tag(reason(text(content, "type")), "raycast-secondary-text"));
    shown
}

/// A name with its icon, unless that is only the name of a picture.
fn with_icon(thing: &Value) -> String {
    let icon = text(thing, "icon");
    if icon.is_empty() || icon.is_ascii() { text(thing, "name").to_owned() } else { format!("{icon} {}", text(thing, "name")) }
}

fn issue(source: &Source, issue: &Value) -> Shown {
    let (state, project, creator, assignee) = (&issue["state"], &issue["project"], text(&issue["creator"], "name"), text(&issue["assignee"], "name"));
    let priority = match issue["priority"].as_u64() {
        Some(1) => "Urgent",
        Some(2) => "High",
        Some(3) => "Normal",
        Some(4) => "Low",
        _ => "No priority",
    };
    let place = if project.is_object() { format!("{} / {}", with_icon(&issue["team"]), with_icon(project)) } else { with_icon(&issue["team"]) };
    let opened = if creator.is_empty() { String::new() } else { format!("*Opened by {} · {}*", escape_markdown(creator), elapsed(text(issue, "created_at"), source.now)) };
    Shown {
        label: "Linear Issue",
        icon: "📐",
        subtitle: format!("{place} #{}", text(issue, "identifier")),
        url: text(issue, "url").to_owned(),
        accessories: vec![note(text(state, "name")), note(assignee)],
        markdown: join(vec![heading(&format!("{} {}", text(issue, "identifier"), text(issue, "title"))), opened, text(issue, "description").to_owned()]),
        facts: vec![
            fact("Status", text(state, "name")),
            fact("Priority", priority),
            fact("Assignee", assignee),
            fact("Creator", creator),
            fact("Project", text(project, "name")),
            fact("Milestone", text(&issue["project_milestone"], "name")),
            fact("Team", text(&issue["team"], "name")),
            fact("Due", day(text(issue, "due_date"))),
            fact("Labels", all(&issue["labels"], |label| text(label, "name"))),
        ],
        links: vec![("Open Project", text(project, "url").to_owned())],
        ..Shown::default()
    }
}

fn project(project: &Value) -> Shown {
    let progress = project["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0).round();
    let filled = (progress / 10.0).round() as usize;
    let lead = text(&project["lead"], "name");
    Shown {
        label: "Linear Project",
        icon: "📐",
        subtitle: with_icon(project),
        url: text(project, "url").to_owned(),
        accessories: vec![note(text(project, "state")), note(lead)],
        markdown: join(vec![heading(text(project, "name")), format!("{}{} {progress}%", "▰".repeat(filled), "▱".repeat(10usize.saturating_sub(filled))), text(project, "description").to_owned()]),
        facts: vec![
            fact("State", text(project, "state")),
            fact("Progress", format!("{progress}%")),
            fact("Lead", lead),
            fact("Start", day(text(project, "start_date"))),
            fact("Target", day(text(project, "target_date"))),
        ],
        ..Shown::default()
    }
}

// --- Google -----------------------------------------------------------------------------------

fn header<'a>(message: &'a Value, name: &str) -> &'a str {
    array(&message["payload"]["headers"]).iter().find(|header| text(header, "name").eq_ignore_ascii_case(name)).map(|header| text(header, "value")).unwrap_or_default()
}

fn mail(source: &Source) -> Shown {
    let messages = array(&source.content["messages"]);
    let first = messages.first().unwrap_or(&Value::Null);
    let marked = |label: &str| messages.iter().any(|message| array(&message["labelIds"]).iter().any(|known| known == label));
    let (starred, important) = (marked("STARRED"), marked("IMPORTANT"));
    let from = header(first, "From");
    let subject = Some(header(first, "Subject")).filter(|subject| !subject.is_empty()).unwrap_or(source.title);
    let said = messages.iter().map(|message| {
        let from = Some(header(message, "From")).filter(|from| !from.is_empty()).unwrap_or("Unknown sender");
        spoken(from, &day_and_time(text(message, "internalDate")), &kit::prose(&marks::html(text(message, "snippet"))))
    });
    let labels = [("Starred", starred), ("Important", important)];
    Shown {
        label: "Google Mail",
        icon: "✉️",
        subtitle: from.to_owned(),
        url: format!("https://mail.google.com/mail/u/0/#inbox/{}", part(text(source.content, "id"))),
        accessories: vec![note(if important { "❗" } else { "" }), note(if starred { "⭐" } else { "" })],
        markdown: join(vec![heading(subject), said.collect::<Vec<_>>().join("\n\n---\n\n")]),
        facts: vec![
            fact("From", from),
            fact("Subject", subject),
            fact("Messages", messages.len().to_string()),
            fact("Labels", labels.iter().filter(|(_, on)| *on).map(|(name, _)| *name).collect::<Vec<_>>().join(", ")),
        ],
        ..Shown::default()
    }
}

fn event(source: &Source) -> Shown {
    let event = source.content;
    let when = |side: &str| {
        let at = &event[side];
        if at["dateTime"].is_string() { day_and_time(text(at, "dateTime")) } else { text(at, "date").to_owned() }
    };
    let video = array(&event["conferenceData"]["entryPoints"]).iter().find(|entry| entry["entryPointType"] == "video").map(|entry| text(entry, "uri")).unwrap_or_default();
    let meet = if text(event, "hangoutLink").is_empty() { video } else { text(event, "hangoutLink") };
    let people = array(&event["attendees"]);
    let lines: Vec<String> = people
        .iter()
        .map(|person| {
            let name = Some(text(person, "displayName")).filter(|name| !name.is_empty()).unwrap_or(text(person, "email"));
            let sign = match text(person, "responseStatus") {
                "accepted" => "✓",
                "declined" => "✗",
                _ => "?",
            };
            format!("- {sign} {}", escape_markdown(&kit::line(name)))
        })
        .collect();
    let status = text(event, "status");
    Shown {
        label: "Google Calendar Event",
        icon: "📅",
        subtitle: when("start"),
        url: text(event, "htmlLink").to_owned(),
        accessories: vec![
            tag(if status == "cancelled" { "Cancelled" } else { "" }, "raycast-red"),
            note(if meet.is_empty() { "" } else { "📹" }),
            note(if people.is_empty() { String::new() } else { format!("👤 {}", people.len()) }),
        ],
        markdown: join(vec![heading(text(event, "summary")), marks::html(text(event, "description")), if lines.is_empty() { String::new() } else { format!("## Attendees\n\n{}", lines.join("\n")) }]),
        facts: vec![fact("Status", status), fact("Start", when("start")), fact("End", when("end")), fact("Location", text(event, "location")), fact("Attendees", people.len().to_string())],
        links: vec![("Join Meeting", meet.to_owned())],
        ..Shown::default()
    }
}

fn comment(source: &Source) -> Shown {
    let comment = source.content;
    let (file, author, resolved, replies) = (text(comment, "file_name"), text(&comment["author"], "display_name"), comment["resolved"] == true, array(&comment["replies"]));
    let quoted = text(comment, "quoted_file_content");
    let quoted = if quoted.is_empty() { String::new() } else { kit::plain(quoted, 20_000).lines().map(|line| format!("> {}  ", escape_markdown(line))).collect::<Vec<_>>().join("\n") };
    let answers: Vec<String> = replies.iter().map(|reply| format!("**{}:** {}", escape_markdown(&kit::line(text(&reply["author"], "display_name"))), kit::prose(text(reply, "content")))).collect();
    let state = if resolved { "Resolved" } else { "Open" };
    Shown {
        label: "Google Drive Comment",
        icon: "📄",
        subtitle: file.to_owned(),
        url: format!("https://drive.google.com/file/d/{}/view", part(text(comment, "file_id"))),
        accessories: vec![note(if replies.is_empty() { String::new() } else { format!("💬 {}", replies.len()) }), tag(if resolved { state } else { "" }, "raycast-green")],
        markdown: join(vec![
            heading(file),
            format!("**Comment by {}:**", escape_markdown(author)),
            quoted,
            kit::prose(text(comment, "content")),
            if answers.is_empty() { String::new() } else { format!("---\n\n### Replies\n\n{}", answers.join("\n\n")) },
        ]),
        facts: vec![fact("File", file), fact("Author", author), fact("Replies", replies.len().to_string()), fact("Status", state)],
        ..Shown::default()
    }
}

// --- Slack ------------------------------------------------------------------------------------

/// A person or a bot.
fn sender(profile: &Value) -> &str {
    let content = &profile["content"];
    let names = [text(&content["profile"], "display_name"), text(content, "real_name"), text(content, "name"), text(content, "id")];
    names.into_iter().find(|name| !name.is_empty()).unwrap_or("Unknown")
}

fn in_channel(content: &Value) -> String {
    let name = text(&content["channel"], "name");
    if name.is_empty() { String::new() } else { format!("#{name}") }
}

fn slack_item(source: &Source, star: bool) -> Shown {
    let (item, kind) = (&source.content["item"]["content"], text(&source.content["item"], "type"));
    let channel = in_channel(item);
    let body = match kind {
        "Message" => marks::slack(&item["message"], &Value::Null),
        "File" if star => "*Starred file*".into(),
        "File" => "*Reacted file*".into(),
        "FileComment" => "*File comment*".into(),
        "Channel" => format!("*Channel* {}", escape_markdown(if channel.is_empty() { text(&item["channel"], "id") } else { &channel })),
        "Im" => "*Direct message*".into(),
        "Group" => "*Group message*".into(),
        _ => String::new(),
    };
    let app = || format!("https://app.slack.com/client/{}/{}", part(text(&item["team"], "id")), part(text(&item["channel"], "id")));
    let reaction = if star { String::new() } else { format!(":{}:", kit::line(text(source.content, "name"))) };
    let state = match text(source.content, "state") {
        "StarAdded" => "Starred",
        "StarRemoved" => "Unstarred",
        "ReactionAdded" => "Added",
        _ => "Removed",
    };
    Shown {
        label: if star { "Slack Star" } else { "Slack Reaction" },
        icon: "#",
        subtitle: channel.clone(),
        url: if kind == "Message" { text(item, "url").to_owned() } else { app() },
        accessories: vec![note(text(&item["team"], "name")), note(if kind == "Message" { sender(&item["sender"]) } else { "" })],
        markdown: join(vec![heading(source.title), escape_markdown(&reaction), body]),
        facts: vec![fact("State", state), fact("Reaction", reaction), fact("Channel", channel)],
        ..Shown::default()
    }
}

fn slack_thread(source: &Source) -> Shown {
    let thread = source.content;
    let messages = array(&thread["messages"]);
    let who = |message: &Value| {
        let key = [text(message, "user"), text(message, "bot_id")].into_iter().find(|key| !key.is_empty()).unwrap_or_default();
        sender(&thread["sender_profiles"][key]).to_owned()
    };
    let said = messages.iter().map(|message| {
        let at = text(message, "ts").split('.').next().and_then(|seconds| DateTime::from_timestamp(seconds.parse().ok()?, 0));
        let when = at.map(|at| elapsed(&at.to_rfc3339(), source.now)).unwrap_or_default();
        spoken(&who(message), &when, &marks::slack(message, &thread["references"]))
    });
    let channel = in_channel(thread);
    let subtitle = if channel.is_empty() { String::new() } else { format!("in {channel}") };
    let named = if channel.is_empty() { format!("#{}", text(&thread["channel"], "id")) } else { channel };
    Shown {
        label: "Slack Thread",
        icon: "#",
        subtitle,
        url: text(thread, "url").to_owned(),
        accessories: vec![note(text(&thread["team"], "name")), note(messages.first().map(who).unwrap_or_default())],
        markdown: join(vec![heading(source.title), said.collect::<Vec<_>>().join("\n\n---\n\n")]),
        facts: vec![fact("Channel", named), fact("Team", text(&thread["team"], "name")), fact("Messages", messages.len().to_string()), fact("Subscribed", if thread["subscribed"] == true { "Yes" } else { "No" })],
        ..Shown::default()
    }
}

// --- tasks and pages --------------------------------------------------------------------------

fn task(source: &Source, todoist: bool) -> Shown {
    let (task, item) = (source.task, source.content);
    let due = day(text(&task["due_at"], "content"));
    let priority = task["priority"].as_u64().filter(|priority| (1..=4).contains(priority)).map(|priority| format!("P{priority}")).unwrap_or_default();
    let color = match priority.as_str() {
        "P1" => "raycast-red",
        "P2" => "raycast-orange",
        "P3" => "raycast-yellow",
        _ => "raycast-secondary-text",
    };
    let tags = || array(&task["tags"]).iter().filter_map(Value::as_str);
    let title = Some(text(task, "title")).filter(|title| !title.is_empty()).unwrap_or(source.title);
    let steps: Vec<String> = array(&item["items"]).iter().map(|step| format!("- [{}] {}", if step["status"] == 2 { "x" } else { " " }, escape_markdown(&kit::line(text(step, "title"))))).collect();
    let id = part(&kit::id(&item["id"]));
    Shown {
        label: if todoist { "Todoist Task" } else { "TickTick Task" },
        icon: "☑️",
        subtitle: due.clone(),
        url: if todoist { format!("https://todoist.com/showTask?id={id}") } else { format!("https://ticktick.com/webapp/#p/{}/tasks/{id}", part(text(item, "projectId"))) },
        accessories: tags().map(|name| tag(name, "raycast-secondary-text")).chain([tag(priority.clone(), color)]).collect(),
        markdown: join(vec![heading(title), text(task, "body").to_owned(), if steps.is_empty() { String::new() } else { format!("## Checklist\n\n{}", steps.join("\n")) }]),
        facts: vec![fact("Status", text(task, "status")), fact("Priority", priority), fact("Due", due), fact("Project", text(task, "project")), fact("Tags", tags().collect::<Vec<_>>().join(", "))],
        ..Shown::default()
    }
}

fn page(source: &Source) -> Shown {
    let (page, url) = (source.content, text(source.content, "url"));
    let title = Some(text(page, "title")).filter(|title| !title.is_empty()).unwrap_or(source.title);
    let host = url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| url.to_owned());
    let taken = text(page, "timestamp");
    Shown {
        label: "Web Page",
        icon: "🌐",
        subtitle: url.to_owned(),
        url: url.to_owned(),
        markdown: join(vec![heading(title), escape_markdown(&kit::line(url))]),
        facts: vec![
            fact("Host", host),
            fact("Source", if text(page, "source") == "universalinboxextension" { "Universal Inbox extension" } else { text(page, "source") }),
            fact("Captured", if taken.is_empty() { String::new() } else { format!("{} ({})", day_and_time(taken), elapsed(taken, source.now)) }),
        ],
        ..Shown::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(kind: &str, data: Value, more: Value) -> Value {
        let mut notification = json!({"id": "n", "title": "Заголовок", "kind": kind, "updated_at": "2026-12-24T10:00:00Z", "source_item": {"source_id": "s1", "data": data}});
        for (name, value) in more.as_object().into_iter().flatten() {
            notification[name.as_str()] = value.clone();
        }
        let now = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z").unwrap().with_timezone(&Utc);
        read(&notification, 60_000, now).unwrap()
    }

    fn words(row: &Value) -> Vec<&str> {
        array(&row["accessories"]).iter().filter_map(|a| a["text"].as_str().or(a["tag"]["value"].as_str())).filter(|s| !s.is_empty()).collect()
    }

    fn fact_of<'a>(row: &'a Value, name: &str) -> &'a str {
        array(&row["facts"]).iter().find(|fact| fact[0] == name).and_then(|fact| fact[1].as_str()).unwrap_or_default()
    }

    #[test]
    fn a_pull_request() {
        let pr = json!({"number": 7, "url": "https://github.com/a/b/pull/7", "title": "Fix", "body": "<p>Body</p>", "state": "Open", "is_draft": false, "updated_at": "2026-12-23T12:00:00Z", "mergeable_state": "Mergeable", "merge_state_status": "Clean",
            "additions": 1, "deletions": 2, "changed_files": 1, "comments_count": 1, "head_repository": {"name_with_owner": "a/b"}, "head_ref_name": "x", "base_ref_name": "main", "review_decision": "Approved",
            "author": {"type": "GithubUserSummary", "content": {"login": "kim"}}, "assignees": [], "labels": [{"name": "bug", "color": "f00"}], "review_requests": [{"type": "GithubTeamSummary", "content": {"name": "Team"}}],
            "latest_commit": {"check_suites": [{"status": "Completed", "check_runs": [{"name": "lint", "status": "Completed", "conclusion": "Success"}, {"name": "test", "status": "Completed", "conclusion": "Failure"}]}]},
            "reviews": [{"state": "Approved", "body": "ok", "author": {"content": {"login": "lee", "name": "Lee"}}}], "comments": [{"body": "hm", "created_at": "2026-12-24T11:00:00Z"}]});
        let row = shown("Github", json!({"type": "GithubNotification", "content": {"item": {"type": "GithubPullRequest", "content": pr}}}), json!({}));
        assert_eq!((text(&row, "label"), text(&row, "subtitle"), text(&row, "url")), ("GitHub Pull Request", "a/b #7", "https://github.com/a/b/pull/7"));
        assert_eq!(words(&row), ["❌ Checks failed", "Approved", "💬 1", "Open", "kim", "1 day ago"]);
        let markdown = text(&row, "markdown");
        for part in ["# Fix \\#7", "\n\nBody\n\n", "✅ lint  \n❌ test", "✅ **Lee**\n\nok", "**Unknown** · 1 hour ago\n\nhm"] {
            assert!(markdown.contains(part), "{part}: {markdown}");
        }
        assert_eq!((fact_of(&row, "Changes"), fact_of(&row, "Review Requests"), fact_of(&row, "Mergeable")), ("+1 −2 in 1 file", "Team", "Mergeable · Clean"));
    }

    #[test]
    fn other_things_on_github() {
        let content = json!({"repository": {"name_with_owner": "a/b", "url": "https://github.com/a/b"}, "subject": {"type": "Issue", "url": "https://api.github.com/repos/a/b/pulls/5"}, "reason": "review_requested"});
        let row = shown("Github", json!({"type": "GithubNotification", "content": content}), json!({}));
        assert_eq!((text(&row, "url"), text(&row, "subtitle"), fact_of(&row, "Reason")), ("https://github.com/a/b/pull/5", "a/b", "review requested"));
        let content = json!({"repository": {"url": "https://github.com/a/b"}, "subject": {"type": "CheckSuite"}});
        assert_eq!(shown("Github", json!({"type": "GithubNotification", "content": content}), json!({}))["url"], "https://github.com/a/b/actions");
        let talk = json!({"title": "T", "number": 3, "repository": {"name_with_owner": "a/b"}, "state_reason": "Resolved", "comments_count": 0, "answer": {"body": "42", "author": null}, "answer_chosen_by": {"content": {"login": "kim"}}});
        let row = shown("Github", json!({"type": "GithubNotification", "content": {"item": {"type": "GithubDiscussion", "content": talk}}}), json!({}));
        assert!(text(&row, "markdown").ends_with("## ✅ Answer\n\n**Unknown**\n\n42") && fact_of(&row, "Answered by") == "kim");
    }

    #[test]
    fn linear_issues_and_projects() {
        let issue = json!({"identifier": "ENG-1", "title": "Bug", "url": "https://linear.app/x/issue/ENG-1", "priority": 1, "state": {"name": "Doing"}, "team": {"name": "Eng"}, "project": {"name": "P", "icon": "🚀", "url": "https://linear.app/p"}, "due_date": "2026-12-31", "description": "**d**", "labels": []});
        let row = shown("Linear", json!({"type": "LinearNotification", "content": {"type": "IssueNotification", "content": {"type": "issueAssignedToYou", "updated_at": "2026-12-24T11:00:00Z", "issue": issue}}}), json!({}));
        assert_eq!((text(&row, "subtitle"), words(&row)), ("Eng / 🚀 P #ENG-1", vec!["Assigned To You", "Doing", "1 hour ago"]));
        assert_eq!((fact_of(&row, "Priority"), fact_of(&row, "Due"), &row["links"]), ("Urgent", "2026-12-31", &json!([["Open Project", "https://linear.app/p"]])));
        let row = shown("Linear", json!({"type": "LinearNotification", "content": {"type": "ProjectNotification", "content": {"type": "newKind", "project": {"name": "P", "progress": 44.6, "state": "Started", "icon": "Rocket"}}}}), json!({}));
        assert!(text(&row, "markdown").contains("▰▰▰▰▰▱▱▱▱▱ 45%") || text(&row, "markdown").contains("▰▰▰▰▱▱▱▱▱▱ 45%"), "{row}");
        assert_eq!((text(&row, "subtitle"), words(&row)[0], &row["url"]), ("P", "newKind", &Value::Null));
    }

    #[test]
    fn mail_and_calendar_and_drive() {
        let message = json!({"labelIds": ["STARRED"], "snippet": "It&#39;s *here*", "internalDate": "2026-12-24T10:00:00Z", "payload": {"headers": [{"name": "From", "value": "Kim <kim@example.com>"}, {"name": "subject", "value": "Hi"}]}});
        let row = shown("GoogleMail", json!({"type": "GoogleMailThread", "content": {"id": "a/b", "messages": [message]}}), json!({}));
        assert_eq!((text(&row, "subtitle"), text(&row, "url"), words(&row)[0], fact_of(&row, "Labels")), ("Kim <kim@example.com>", "https://mail.google.com/mail/u/0/#inbox/a%2Fb", "⭐", "Starred"));
        assert!(text(&row, "markdown").starts_with("# Hi\n\n**Kim \\<") && text(&row, "markdown").ends_with("It's \\*here\\*"), "{row}");
        let event = json!({"summary": "Standup", "htmlLink": "https://calendar.google.com/e", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-25"}, "status": "cancelled", "attendees": [{"email": "a@example.com", "responseStatus": "declined"}], "conferenceData": {"entryPoints": [{"entryPointType": "video", "uri": "https://meet.example.com/x"}]}});
        let row = shown("GoogleCalendar", json!({"type": "GoogleCalendarEvent", "content": event}), json!({}));
        assert_eq!((text(&row, "subtitle"), words(&row), &row["links"][0][1]), ("2026-12-24", vec!["Cancelled", "📹", "👤 1", "2 hours ago"], &json!("https://meet.example.com/x")));
        let comment = json!({"file_id": "f", "file_name": "Doc", "content": "c", "quoted_file_content": "a\nb", "author": {"display_name": "Kim"}, "resolved": true, "replies": [{"content": "r", "author": {"display_name": "Lee"}}]});
        let row = shown("GoogleDrive", json!({"type": "GoogleDriveComment", "content": comment}), json!({}));
        assert_eq!(text(&row, "markdown"), "# Doc\n\n**Comment by Kim:**\n\n> a  \n> b  \n\nc\n\n---\n\n### Replies\n\n**Lee:** r");
    }

    #[test]
    fn slack_stars_reactions_and_threads() {
        let message = json!({"type": "Message", "content": {"url": "https://x.slack.com/1", "message": {"text": "*hi*"}, "channel": {"name": "dev"}, "team": {"id": "T", "name": "Team"}, "sender": {"type": "User", "content": {"real_name": "Kim"}}}});
        let row = shown("Slack", json!({"type": "SlackReaction", "content": {"name": "eyes", "state": "ReactionAdded", "item": message}}), json!({}));
        assert_eq!((text(&row, "subtitle"), words(&row), fact_of(&row, "State")), ("#dev", vec!["Team", "Kim", "2 hours ago"], "Added"));
        assert!(text(&row, "markdown").ends_with(":eyes:\n\n**hi**"));
        let row = shown("Slack", json!({"type": "SlackStar", "content": {"state": "StarAdded", "item": {"type": "Im", "content": {"channel": {"id": "D1"}, "team": {"id": "T/1"}}}}}), json!({}));
        assert_eq!((text(&row, "url"), fact_of(&row, "State")), ("https://app.slack.com/client/T%2F1/D1", "Starred"));
        let thread = json!({"url": "https://x.slack.com/2", "messages": [{"ts": "1782295200.0001", "user": "U1", "text": "<@U1>"}], "sender_profiles": {"U1": {"type": "User", "content": {"profile": {"display_name": "Kim"}}}}, "references": {"users": {"U1": "kim"}}, "channel": {"id": "C1"}, "team": {}, "subscribed": true});
        let row = shown("Slack", json!({"type": "SlackThread", "content": thread}), json!({}));
        assert!(text(&row, "markdown").contains("**Kim** · ") && text(&row, "markdown").ends_with("@kim"));
        assert_eq!((fact_of(&row, "Channel"), fact_of(&row, "Subscribed")), ("#C1", "Yes"));
    }

    #[test]
    fn tasks_pages_and_strange_things() {
        let task = json!({"task": {"id": "t1", "title": "Buy", "body": "b", "priority": 2, "status": "Active", "tags": ["home"], "project": "Inbox", "due_at": {"type": "Date", "content": "2026-12-24"}}});
        let row = shown("TickTick", json!({"type": "TickTickItem", "content": {"id": "i", "projectId": "p", "items": [{"title": "one", "status": 2}, {"title": "two", "status": 0}]}}), task);
        assert_eq!((text(&row, "task"), text(&row, "subtitle"), words(&row), text(&row, "url")), ("t1", "2026-12-24", vec!["home", "P2", "2 hours ago"], "https://ticktick.com/webapp/#p/p/tasks/i"));
        assert!(text(&row, "markdown").ends_with("## Checklist\n\n- [x] one\n- [ ] two"));
        let row = shown("API", json!({"type": "WebPage", "content": {"url": "javascript:alert(1)", "title": "x"}}), json!({"task": {"id": "t"}}));
        assert_eq!((&row["url"], text(&row, "task")), (&Value::Null, ""));
        assert_eq!(shown("New", json!({"type": "New"}), json!({}))["subtitle"], "#s1");
        assert!(read(&json!([1]), 100, Utc::now()).is_none() && read(&json!({"id": "x", "source_item": 5}), 100, Utc::now()).is_some());
    }
}
