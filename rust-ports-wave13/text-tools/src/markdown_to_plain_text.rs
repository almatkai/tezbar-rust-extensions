//! Markdown to Plain Text: pastes the clipboard without its Markdown marks. Paragraphs,
//! list items, table rows and code keep their lines.
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Writer {
    out: String,
    /// Line breaks owed before the next text.
    breaks: usize,
    /// The next number of each open list, or `None` for bullets.
    lists: Vec<Option<u64>>,
    in_code: bool,
}

impl Writer {
    fn lines(&mut self, count: usize) {
        self.breaks = self.breaks.max(count);
    }

    /// Limited, because absurdly deep lists would turn into gigabytes of spaces.
    fn indent(&self) -> usize {
        self.lists.len().saturating_sub(1).min(20) * 2
    }

    fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.breaks > 0 && !self.out.is_empty() {
            self.out.extend(std::iter::repeat_n('\n', self.breaks));
        }
        self.breaks = 0;
        self.out.push_str(text);
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(Tag::List(first)) => {
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
                self.lists.push(first);
            }
            Event::End(TagEnd::List(_)) => {
                self.lists.pop();
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
            }
            Event::Start(Tag::Item) => {
                self.lines(1);
                let mark = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let mark = format!("{number}. ");
                        *number = number.saturating_add(1);
                        mark
                    }
                    _ => "• ".to_owned(),
                };
                let mark = " ".repeat(self.indent()) + &mark;
                self.text(&mark);
            }
            Event::End(TagEnd::Item | TagEnd::TableRow | TagEnd::TableHead) => self.lines(1),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::HtmlBlock) => {
                self.lines(if self.lists.is_empty() { 2 } else { 1 })
            }
            Event::Start(Tag::CodeBlock(_)) => {
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
                self.in_code = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                self.in_code = false;
                let length = self.out.trim_end_matches('\n').len();
                self.out.truncate(length);
                self.lines(if self.lists.is_empty() { 2 } else { 1 });
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Table(_) | Tag::BlockQuote(_) | Tag::HtmlBlock)
                if self.lists.is_empty() =>
            {
                self.lines(2)
            }
            Event::End(TagEnd::Table | TagEnd::BlockQuote(_)) => self.lines(2),
            Event::End(TagEnd::TableCell) => self.out.push('\t'),
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => self.text(&text),
            Event::SoftBreak | Event::HardBreak => self.lines(1),
            Event::Rule => self.lines(2),
            _ => {}
        }
    }
}

fn plain(markdown: &str) -> String {
    let mut writer = Writer::default();
    for event in Parser::new_ext(markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        // A cell ends with a tab; the last one of a row is not wanted.
        if matches!(event, Event::End(TagEnd::TableRow | TagEnd::TableHead)) {
            if let Some(length) = writer.out.strip_suffix('\t').map(str::len) {
                writer.out.truncate(length);
            }
        }
        writer.event(event);
    }
    writer.out.trim_end().to_owned()
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    _payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let markdown = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().replace("\r\n", "\n");
    if markdown.trim().is_empty() {
        return Err("There is no text on the clipboard. Copy some Markdown and try again.".into());
    }
    if markdown.len() > LIMIT {
        return Err("The clipboard text is too large. The limit is 4 MB.".into());
    }
    let source = markdown.clone();
    let text = tokio::task::spawn_blocking(move || plain(&source))
        .await
        .map_err(|_| "This Markdown could not be read")?;
    if text.is_empty() {
        return Err("This Markdown holds no text, so the clipboard was not changed".into());
    }
    let error = "Tezbar could not paste the text";
    if text == markdown.trim_end() {
        // Already plain: paste what is there and leave the clipboard alone.
        ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, error)?;
    } else {
        ui::checked(ctx.host("host.clipboard.pasteText", json!({"text": text})).await?, error)?;
    }
    Ok(sdk::no_view("Pasted as plain text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_go_and_text_stays() {
        let markdown = "# Title *one*\n\nHello **bold _both_** and ~~old~~ [link](http://a.b \"t\") ![alt](i.png)\nsecond `a*b*` &amp; \\*x\\* 2 * 3 snake_case_name\n\n> quote\n> more\n\n---\n\nEnd 👋";
        assert_eq!(
            plain(markdown),
            "Title one\n\nHello bold both and old link alt\nsecond a*b* & *x* 2 * 3 snake_case_name\n\nquote\nmore\n\nEnd 👋"
        );
    }

    #[test]
    fn lists_tables_and_code_keep_their_lines() {
        let markdown = "Intro\n- one\n  - *two*\n    more\n- three\n\n3. a\n4. b\n\n```rust\nfn x() {\n\n    // **not bold**\n}\n```\n\n| A | **B** |\n|---|---|\n| 1 | |\n| 2 | я |\n\nafter";
        assert_eq!(
            plain(markdown),
            "Intro\n\n• one\n  • two\nmore\n• three\n\n3. a\n4. b\n\nfn x() {\n\n    // **not bold**\n}\n\nA\tB\n1\t\n2\tя\n\nafter"
        );
    }

    #[test]
    fn loose_lists_and_html() {
        assert_eq!(plain("* a\n\n  b\n\n* c"), "• a\nb\n• c");
        assert_eq!(plain("a <b>x</b><br>\n\n<div>\nhi\n</div>"), "a <b>x</b><br>\n\n<div>\nhi\n</div>");
    }

    #[test]
    fn plain_text_is_not_changed_and_odd_input_is_safe() {
        for text in ["Just a line", "Two\nlines", "Привет 👋, мир!"] {
            assert_eq!(plain(text), text);
        }
        for text in ["", "---", "[](", "*", "\u{0}", "![]()"] {
            plain(text);
        }
        assert_eq!(plain("---\n\n***"), "");
        plain(&"> - ".repeat(20_000));
        plain(&"[*`".repeat(20_000));
    }
}
