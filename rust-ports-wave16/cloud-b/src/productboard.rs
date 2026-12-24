//! Productboard: customer notes and objectives, and a form for a new note.
use crate::kit::{self, array, aside, icon, note, refresh, show, stamp, tag, text, After, Api, App, Fault, Page, Row, View};
use pulldown_cmark::{html, Options, Parser};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Body};

const HELP: (&str, &str) = ("How to Get a Token", "https://developer.productboard.com/docs/authentication");

struct Productboard {
    command: String,
    preferences: Value,
}

/// `&amp;` and its like. Unknown ones stay as they are.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').filter(|end| *end <= 10).map(|end| &rest[1..end]);
        let known = entity.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (known, entity) {
            (Some(c), Some(name)) => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// The text of a piece of HTML as Markdown: paragraphs, lists, headings and emphasis.
fn readable(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    let break_line = |out: &mut String, lines: usize| {
        let there = out.len() - out.trim_end_matches('\n').len();
        if !out.is_empty() && there < lines {
            out.push_str(&"\n".repeat(lines - there));
        }
    };
    loop {
        let (words, tail) = rest.split_once('<').map_or((rest, None), |(words, tail)| (words, Some(tail)));
        let words = unescape(words).split_whitespace().collect::<Vec<_>>().join(" ");
        if !words.is_empty() {
            // Words on both sides of a tag stay apart if they were.
            let apart = rest.starts_with(char::is_whitespace) && !out.is_empty() && !out.ends_with(['\n', ' ']);
            if apart {
                out.push(' ');
            }
            out.push_str(&ui::escape_markdown(&words));
            let spaced = rest.split('<').next().is_some_and(|w| w.ends_with(char::is_whitespace));
            if spaced && tail.is_some() {
                out.push(' ');
            }
        }
        let Some(tail) = tail else { break };
        let Some((tag, after)) = tail.split_once('>') else {
            // A lone sign and no tag.
            out.push_str(&ui::escape_markdown(&unescape(&format!("<{tail}"))));
            break;
        };
        let name = tag.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default().to_ascii_lowercase();
        let closing = tag.starts_with('/');
        match name.as_str() {
            "br" => out.push_str("  \n"),
            "p" | "div" | "ul" | "ol" | "table" | "blockquote" | "pre" => break_line(&mut out, 2),
            "tr" => break_line(&mut out, 1),
            "li" if !closing => {
                break_line(&mut out, 1);
                out.push_str("- ");
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                break_line(&mut out, 2);
                if !closing {
                    out.push_str("### ");
                }
            }
            _ => {}
        }
        rest = after;
    }
    out.trim().to_owned()
}

/// A note is one text, or a conversation of several.
fn content(value: &Value) -> String {
    match value {
        Value::String(html) => readable(html),
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                let (author, said) = (show(&part["authorName"]), readable(text(part, "content")));
                if author.is_empty() { said } else { format!("**{}**\n\n{said}", ui::escape_markdown(&author)) }
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

fn to_html(markdown: &str) -> String {
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(markdown, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES));
    out
}

fn is_email(value: &str) -> bool {
    let Some((name, host)) = value.split_once('@') else { return false };
    !name.is_empty() && host.split('.').count() > 1 && host.split('.').all(|p| !p.is_empty()) && !host.contains('@') && !value.contains(char::is_whitespace)
}

fn tags(raw: &str) -> Vec<&str> {
    let mut found: Vec<&str> = vec![];
    for tag in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !found.contains(&tag) {
            found.push(tag);
        }
    }
    found
}

fn new_note(form: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let (title, body, email) = (text(form, "title").trim(), text(form, "content").trim(), text(form, "saidBy").trim());
    let mut errors = vec![];
    if title.is_empty() {
        errors.push(("title", "Enter a title".to_owned()));
    }
    if body.is_empty() {
        errors.push(("content", "Enter the note".into()));
    }
    if !email.is_empty() && !is_email(email) {
        errors.push(("saidBy", "Enter an email address, or nothing".into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let names: Vec<Value> = tags(text(form, "tags")).into_iter().map(|name| json!({"name": name})).collect();
    let mut data = json!({"type": "textNote", "fields": {"name": title, "content": to_html(body), "tags": names}});
    if !email.is_empty() {
        data["relationships"] = json!([{"type": "customer", "target": {"type": "user", "email": email}}]);
    }
    Ok(json!({"data": data}))
}

/// The place where the next page starts. Only this part of the address is used.
fn cursor(next: &Value) -> Option<String> {
    let raw = next.as_str()?;
    let url = url::Url::parse("https://api.productboard.com").ok()?.join(raw).ok()?;
    let found = url.query_pairs().find(|(name, _)| name == "pageCursor").map(|(_, value)| value.into_owned());
    found.filter(|c| !c.is_empty())
}

impl Productboard {
    fn api(&self) -> Result<Api, Fault> {
        let token = kit::setting(&self.preferences, "PUBLIC_API_TOKEN", "Productboard token", Some(HELP))?;
        Ok(Api::new("https://api.productboard.com/v2").signed("Authorization", "Bearer ", &token))
    }

    fn row(entry: &Value, screen: &Value, view: &mut View, common: &[String]) -> Value {
        let (id, fields, detailed) = (text(entry, "id"), &entry["fields"], screen["detailed"] == true);
        let note_state = if fields["archived"] == true {
            ("Archived", "secondarytext")
        } else if fields["processed"] == true {
            ("Processed", "green")
        } else {
            ("Unprocessed", "red")
        };
        let status = show(&fields["status"]["name"]);
        let objective = text(screen, "name") == "objectives";
        let (state, color) = if objective {
            let color = match status.as_str() {
                "In Progress" => "yellow",
                "Upcoming" => "blue",
                "Completed" => "green",
                _ => "secondarytext",
            };
            (status, color)
        } else {
            (note_state.0.to_owned(), note_state.1)
        };
        let mut actions = vec![view.action(if detailed { "Hide Details" } else { "Show Details" }, "details", !detailed)];
        let link = text(&entry["links"], "html");
        if !link.is_empty() {
            actions.push(view.action("Open in Productboard", "open", link));
            actions.push(kit::copy(view, "Copy Link", link, "Link copied"));
        }
        actions.extend(common.iter().cloned());
        let accessories = if detailed { vec![] } else { vec![tag(state.clone(), color), note(stamp(text(entry, "updatedAt")))] };
        let image = if objective { "bullseye" } else { "message" };
        let mut item = Row { id, title: text(fields, "name"), icon: icon(image, color), accessories, actions, ..Row::default() }.build();
        if detailed {
            let body = content(if objective { &fields["description"] } else { &fields["content"] });
            let names = array(&fields["tags"]).iter().map(|t| show(&t["name"])).collect::<Vec<_>>().join(", ");
            let body = if body.is_empty() { "Nothing is written here.".to_owned() } else { ui::bounded(&body, 15_000) };
            aside(
                &mut item,
                &body,
                &[("State", state), ("Tags", names), ("Updated", stamp(text(entry, "updatedAt"))), ("Created", stamp(text(entry, "createdAt"))), ("ID", id.into())],
            );
        }
        item
    }

    fn draw_list(screen: &Value, view: &mut View) -> Page {
        let (objectives, again) = (text(screen, "name") == "objectives", refresh(view));
        let mut common = vec![];
        if !objectives {
            common.push(view.action("Add Note", "push", json!({"name": "form"})));
            kit::key(view, "n");
        }
        common.push(again);
        let window = kit::window(screen, array(&screen["rows"]), |entry| {
            let fields = &entry["fields"];
            let tags = array(&fields["tags"]).iter().map(|t| text(t, "name")).collect::<Vec<_>>().join(" ");
            format!("{} {tags} {}", text(fields, "name"), text(&fields["status"], "name"))
        });
        let mut rows: Vec<Value> = window.rows.iter().map(|entry| Self::row(entry, screen, view, &common)).collect();
        let detailed = !rows.is_empty() && screen["detailed"] == true;
        let (title, about) = if objectives { ("Objectives", "Objectives of your workspace appear here.") } else { ("Notes", "Notes of your workspace appear here.") };
        if rows.is_empty() {
            rows.push(window.nothing(&format!("No {title}"), about, &common));
        }
        Page::new(title, window.list(&format!("Search {}", title.to_lowercase()), rows, json!({"isShowingDetail": detailed})))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let own = |name: &str| json!(text(&self.preferences, name).trim());
        let fields = vec![
            kit::field("TextField", "title", "Title", screen, json!(""), json!({"required": true})),
            kit::field("TextArea", "content", "Note", screen, json!(""), json!({"required": true, "placeholder": "Markdown works here"})),
            kit::field("TextField", "tags", "Tags", screen, own("TAGS_DEFAULT"), json!({"placeholder": "Separated by commas"})),
            kit::field("TextField", "saidBy", "Said By", screen, own("USER_EMAIL"), json!({"placeholder": "customer@example.com"})),
        ];
        let actions = vec![view.submit("Add Note", "add", Value::Null)];
        Page::new("Add Note", kit::form(fields, actions))
    }
}

impl App for Productboard {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let path = match text(screen, "name") {
            "notes" => "/notes?",
            "objectives" => "/entities?type%5B%5D=objective&",
            _ => return Ok(()),
        };
        let appending = screen["appending"] == true;
        let from = if appending { format!("pageCursor={}", enc(text(screen, "cursor"))) } else { String::new() };
        let mut body = self.api()?.get(format!("{path}{from}").trim_end_matches(['?', '&'])).await?;
        let new = kit::rows(&mut body, "/data", "Productboard answered without a list")?;
        kit::keep(screen, new);
        let next = cursor(&body["links"]["next"]);
        (screen["more"], screen["cursor"]) = (json!(next.is_some()), json!(next));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "form" { self.draw_form(screen, view) } else { Self::draw_list(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => {
                screen["detailed"] = data;
                Ok(After::Redraw)
            }
            "add" => {
                let form = &payload["formValues"];
                let body = new_note(form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let title = show(&form["title"]);
                if !kit::confirm(ctx, &format!("Add \"{title}\"?"), "Everyone in your Productboard workspace can see the note.", "Add Note").await? {
                    return Ok(After::Stay);
                }
                let api = self.api()?;
                let made = api.json(&api.write(Method::POST, "/notes", Body::Json(body)).await?).unwrap_or_default();
                let link = text(&made["data"]["links"], "html");
                // The note exists, so a clipboard that refuses is no failure of the note.
                let copied = !link.is_empty() && ui::copy_text(ctx, link, "").await.is_ok();
                Ok(After::Done("Note Added".into(), if copied { "Its link is in the clipboard".into() } else { title }))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Productboard { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_readable() {
        assert_eq!(readable("<p>Привет, <b>мир</b> &amp; все</p><ul><li>one</li><li>two</li></ul>"), "Привет, мир \\& все\n\n- one\n- two");
        assert_eq!(readable("a<br/>b"), "a  \nb");
        assert_eq!(readable("<h1>Title</h1>text"), "### Title\n\ntext");
        assert_eq!(readable("1 < 2"), "1 \\< 2");
        assert_eq!(readable("![x](http://a.example/p.png)"), "\\!\\[x\\]\\(http://a\\.example/p\\.png\\)");
        assert_eq!((readable(""), readable("<p></p>"), readable("<script")), (String::new(), String::new(), "\\<script".into()));
        assert_eq!(unescape("&#1055;&#x1F600;&bogus; &;&"), "П😀&bogus; &;&");
    }

    #[test]
    fn a_conversation_names_who_spoke() {
        let parts = json!([{"authorName": "Анна", "content": "<p>Hi</p>"}, {"content": "Bye"}]);
        assert_eq!(content(&parts), "**Анна**\n\nHi\n\nBye");
        assert_eq!(content(&Value::Null), "");
    }

    #[test]
    fn a_new_note_is_checked() {
        let form = json!({"title": " T ", "content": "**b**", "tags": "a, b,,a", "saidBy": "me@example.com"});
        let body = new_note(&form).unwrap();
        assert_eq!(body["data"]["fields"], json!({"name": "T", "content": "<p><strong>b</strong></p>\n", "tags": [{"name": "a"}, {"name": "b"}]}));
        assert_eq!(body["data"]["relationships"][0]["target"]["email"], "me@example.com");
        assert!(new_note(&json!({"title": "T", "content": "x"})).unwrap()["data"].get("relationships").is_none());
        let errors = new_note(&json!({"saidBy": "me@"})).unwrap_err();
        assert_eq!(errors.iter().map(|e| e.0).collect::<Vec<_>>(), ["title", "content", "saidBy"]);
    }

    #[test]
    fn only_the_cursor_is_taken_from_the_next_address() {
        assert_eq!(cursor(&json!("https://evil.example/v2/notes?pageCursor=a%3Db")).as_deref(), Some("a=b"));
        assert_eq!(cursor(&json!("/v2/notes?pageCursor=x")).as_deref(), Some("x"));
        assert_eq!((cursor(&Value::Null), cursor(&json!("/v2/notes?pageCursor="))), (None, None));
    }
}
