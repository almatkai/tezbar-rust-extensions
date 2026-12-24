//! Turns the Markdown on the clipboard into rich text and pastes it into the app in front.
use crate::kit;
use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag, TagEnd};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    // Closing the command must not paste a second time.
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "Tezbar could not read the clipboard")?;
    let markdown = kit::said_by_host(&reply);
    if markdown.trim().is_empty() {
        return Err("There is no text on the clipboard. Copy some Markdown first.".into());
    }
    if markdown.len() > kit::MAX_TEXT {
        return Err("The text on the clipboard is too long to convert. Copy a shorter part.".into());
    }
    let events = events(&markdown);
    let rich = json!({"html": to_html(&events), "text": to_text(&events)});
    ui::checked(ctx.host("host.clipboard.write", rich).await?, "Tezbar could not write to the clipboard")?;
    let pasted = ctx.host("host.clipboard.paste", json!({})).await.and_then(|reply| ui::checked(reply, ""));
    pasted.map_err(|_| "The rich text is on the clipboard, but Tezbar could not paste it. Paste it yourself.")?;
    Ok(sdk::no_view("Pasted as rich text"))
}

/// The parts of the text. Raw HTML becomes visible text, and links that are not web or mail
/// addresses lose their target, so that a copied text cannot bring in anything active.
fn events(markdown: &str) -> Vec<Event<'_>> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (mut out, mut targets) = (vec![], vec![]);
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Link { ref dest_url, .. }) | Event::Start(Tag::Image { ref dest_url, .. }) => {
                let picture = matches!(event, Event::Start(Tag::Image { .. }));
                let fits = tezbar_port_kit::web::safe_link(dest_url).is_some() || (!picture && is_mail_link(dest_url));
                targets.push(fits);
                if fits {
                    out.push(event);
                }
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if targets.pop() == Some(true) {
                    out.push(event);
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                let tag: String = raw.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
                out.push(if matches!(tag.as_str(), "<br>" | "<br/>") { Event::HardBreak } else { Event::Text(raw) });
            }
            Event::TaskListMarker(done) => out.push(Event::Text(CowStr::Borrowed(if done { "☑ " } else { "☐ " }))),
            other => out.push(other),
        }
    }
    out
}

fn is_mail_link(target: &str) -> bool {
    target.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("mailto:")) && !target.contains(char::is_control)
}

fn to_html(events: &[Event<'_>]) -> String {
    let mut out = String::new();
    html::push_html(&mut out, events.iter().cloned());
    out
}

/// The same content for apps that take only plain text.
fn to_text(events: &[Event<'_>]) -> String {
    let mut out = String::new();
    // The number of the next item for each open list; `None` for a list with bullets.
    let mut lists: Vec<Option<u64>> = vec![];
    for event in events {
        match event {
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => out.push_str(text),
            Event::SoftBreak => out.push(' '),
            Event::HardBreak => out.push('\n'),
            Event::Rule => out.push_str("----------\n\n"),
            Event::Start(Tag::List(first)) => {
                line(&mut out);
                lists.push(*first);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                line(&mut out);
                if lists.is_empty() {
                    out.push('\n');
                }
            }
            Event::Start(Tag::Item) => {
                line(&mut out);
                out.push_str(&"  ".repeat(lists.len().saturating_sub(1)));
                match lists.last_mut() {
                    Some(Some(number)) => {
                        out.push_str(&format!("{number}. "));
                        *number = number.saturating_add(1);
                    }
                    _ => out.push_str("• "),
                }
            }
            Event::End(TagEnd::Item | TagEnd::TableHead | TagEnd::TableRow) => {
                let end = out.trim_end().len();
                out.truncate(end);
                out.push('\n');
            }
            Event::End(TagEnd::TableCell) => out.push('\t'),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::Table) => {
                line(&mut out);
                if lists.is_empty() {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// Makes sure that the next text begins on a new line.
fn line(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html_of(markdown: &str) -> String {
        to_html(&events(markdown))
    }

    fn text_of(markdown: &str) -> String {
        to_text(&events(markdown))
    }

    #[test]
    fn common_markdown_becomes_html() {
        let html = html_of("# Привет 👋\n\nOne **two** *three* ~~four~~ `a<b`\n\n- a\n- b\n\n[x](https://a.example/?a=1&b=2)");
        for part in ["<h1>Привет 👋</h1>", "<strong>two</strong>", "<em>three</em>", "<del>four</del>", "<code>a&lt;b</code>", "<li>a</li>", "href=\"https://a.example/?a=1&amp;b=2\""] {
            assert!(html.contains(part), "{part} in {html}");
        }
        assert!(html_of("| A | B |\n|---|---|\n| 1 | 2 |").contains("<td>1</td>"));
        assert!(html_of("- [x] done\n- [ ] open").contains("☑ done"));
        assert!(html_of("a<br>b").contains("<br />"));
    }

    #[test]
    fn nothing_active_gets_through() {
        let html = html_of("<script>alert(1)</script>\n\na <img src=x onerror=y> [go](javascript:alert(1)) ![p](file:///etc/x) [m](mailto:a@b.co)");
        assert!(!html.contains("<script") && !html.contains("<img") && !html.contains("javascript:") && !html.contains("file:"), "{html}");
        assert!(html.contains("&lt;script&gt;") && html.contains(" go p ") && html.contains("href=\"mailto:a@b.co\""), "{html}");
    }

    #[test]
    fn plain_text_stays_readable() {
        assert_eq!(text_of("# Title\n\nOne\ntwo  \nthree\n\n- a\n  - b\n- c\n\nEnd"), "Title\n\nOne two\nthree\n\n• a\n  • b\n• c\n\nEnd");
        assert_eq!(text_of("3. x\n4. y"), "3. x\n4. y");
        assert_eq!(text_of("| A | B |\n|---|---|\n| 1 | 2 |"), "A\tB\n1\t2");
        assert_eq!(text_of("```rust\nlet a = 1;\n```"), "let a = 1;");
        assert_eq!(text_of("plain"), "plain");
    }
}
