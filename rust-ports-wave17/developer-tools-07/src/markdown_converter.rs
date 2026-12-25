//! Turns what is on the clipboard into Markdown, Org, Slack's markup or rich text.
mod org;
mod page;
mod rich;
mod text;
mod tree;

use crate::{html_clipboard, kit};
use page::Target;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use text::Syntax;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tree::Node;

const LONGEST: usize = 2_000_000;
const NOTHING_MADE: &str = "Conversion produced empty result";

/// How a kind of text gives itself away: a pattern and how much it says.
type Signs = LazyLock<Vec<(Regex, u32)>>;

fn signs(list: &[(&str, u32)]) -> Vec<(Regex, u32)> {
    list.iter().map(|(pattern, worth)| (Regex::new(pattern).expect("a valid pattern"), *worth)).collect()
}

static MARKDOWN: Signs = LazyLock::new(|| {
    signs(&[
        (r"(?m)^#{1,6} ", 10),
        (r"\[[^\]]+\]\([^)]+\)", 10),
        (r"(?m)^(?:```|~~~)", 10),
        (r"(?m)^[-*+] +\[[ xX]\]", 10),
        (r"\*\*[^*]+\*\*", 3),
        (r"~~[^~]+~~", 3),
        (r"_[^_]+_", 3),
        (r"(?m)^> ", 3),
        (r"`[^`]+`", 3),
        (r"(?m)^\d+\. ", 3),
        (r"(?m)^[-*+] [^\[]", 2),
        (r"(?:^|[^*])\*[^*\s](?:[^*]*[^*\s])?\*(?:[^*]|$)", 1),
        (r"(?m)^\|.+\|\r?$", 1),
    ])
});
static ORG: Signs = LazyLock::new(|| {
    signs(&[
        (r"\[\[.+?\]\]", 10),
        (r"(?i)#\+(?:BEGIN|END)_", 10),
        (r"(?m)^\|-[-+]*\+[-+]*\|\r?$", 10),
        (r"(?m)^\*{2,} \S", 10),
        (r"(?:^|[^=])=[^\s=](?:[^=]*[^\s=])=(?:[^=]|$)", 5),
        (r"(?:^|[^~])~[^\s~](?:[^~]*[^\s~])~(?:[^~]|$)", 5),
        (r"(?m)(?:^|\s):[\w@#%]+(?::[\w@#%]+)*:[ \t\r]*$", 5),
        (r"(?m)^\*+ (?:TODO|DONE|NEXT|WAITING|CANCELLED) ", 3),
        (r"(?i):PROPERTIES:", 3),
        (r"[\[<]\d{4}-\d{2}-\d{2}(?: \p{L}{2,3})?(?: \d{1,2}:\d{2})?[\]>]", 3),
    ])
});

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Markdown,
    Org,
    Plain,
}

impl Kind {
    fn of(text: &str) -> Self {
        let score = |signs: &Signs| signs.iter().filter(|(pattern, _)| pattern.is_match(text)).map(|(_, worth)| worth).sum::<u32>();
        match (score(&MARKDOWN), score(&ORG)) {
            (0, 0) => Self::Plain,
            (markdown, org) if org > markdown => Self::Org,
            _ => Self::Markdown,
        }
    }

    fn read(self, text: &str) -> Vec<Node> {
        if self == Self::Org { org::read(text) } else { tree::markdown(body(text)) }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Org => "Org-mode",
            Self::Plain => "Plain text",
        }
    }
}

/// Markdown without the settings that some programs keep above it.
fn body(text: &str) -> &str {
    static SETTINGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\u{feff}?---[ \t]*\r?\n(?:[\w-]+:.*\r?\n|[ \t#-].*\r?\n|\r?\n)*?(?:---|\.\.\.)[ \t]*(?:\r?\n|\z)").expect("a valid pattern"));
    // A line, a text and a line again are no settings.
    SETTINGS.find(text).filter(|found| found.as_str().contains(':')).map_or(text, |found| &text[found.end()..])
}

/// What a command puts on the clipboard, and what it says then.
#[derive(Debug, PartialEq)]
struct Made {
    text: String,
    html: Option<String>,
    said: String,
}

/// `html` is rich text, `text` is the plain text beside it.
fn convert(command: &str, html: Option<&str>, text: &str) -> Result<Made, String> {
    let rich = html.map(rich::read).filter(|nodes| !Syntax::Markdown.write(nodes).is_empty());
    if let "convert-clipboard" | "convert-clipboard-org" = command {
        let (syntax, name) = if command == "convert-clipboard" { (Syntax::Markdown, "Markdown") } else { (Syntax::Org, "Org") };
        let made = match rich {
            Some(nodes) => syntax.write(&nodes),
            // There is nothing to convert, but the text is what was asked for.
            None if syntax == Syntax::Markdown => text.trim().to_owned(),
            None => syntax.write(&Kind::Markdown.read(text)),
        };
        if made.is_empty() {
            return Err("No rich text found on the clipboard".into());
        }
        return Ok(Made { text: made, html: None, said: format!("Converted to {name}") });
    }
    let (nodes, original, from) = match rich {
        Some(nodes) => {
            let markdown = Syntax::Markdown.write(&nodes);
            (nodes, markdown, "Rich text → Markdown")
        }
        None if text.trim().is_empty() => return Err("No text found on the clipboard".into()),
        None => {
            let kind = Kind::of(text);
            (kind.read(text), text.to_owned(), kind.label())
        }
    };
    let (target, name) = match command {
        "convert-to-html" => (Some(Target::Html), "HTML"),
        "convert-to-google-docs" => (Some(Target::Docs), "Google Docs"),
        "convert-to-word" => (Some(Target::Word), "Word"),
        "convert-to-slack" => (None, "Slack"),
        _ => return Err("Unknown command".into()),
    };
    let (text, html) = match target {
        Some(target) => (original, Some(page::write(&nodes, target))),
        None => (Syntax::Slack.write(&nodes), None),
    };
    if html.as_ref().unwrap_or(&text).trim().is_empty() {
        return Err(NOTHING_MADE.into());
    }
    Ok(Made { text, html, said: format!("{from} → {name}") })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    // Some programs offer HTML without any markup in it. That is plain text.
    let html = html_clipboard::html().await?.filter(|html| html.contains('<') && html.contains('>'));
    let text = kit::clipboard(ctx).await?;
    if text.len().max(html.as_ref().map_or(0, String::len)) > LONGEST {
        return Err("There is too much on the clipboard to convert it".into());
    }
    let command = command.to_owned();
    let made = tokio::task::spawn_blocking(move || convert(&command, html.as_deref(), &text)).await.map_err(|_| "The clipboard could not be converted")??;
    let mut content = json!({"text": made.text});
    if let Some(html) = made.html {
        content["html"] = html.into();
    }
    ui::checked(ctx.host("host.clipboard.write", content).await?, "Tezbar could not write to the clipboard")?;
    Ok(sdk::no_view(&made.said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_of_text_are_told_apart() {
        for text in ["# A", "- a\n- b", "a [b](c)", "1. a", "**a** and [1](c) in `[[d]]`","- [x] a", "| a |\n|---|", "*a*", "~~a~~", "__a__", "> a"] {
            assert_eq!(Kind::of(text), Kind::Markdown, "{text}");
        }
        for text in ["** Head", "[[https://a.example][b]]", "#+begin_src\nx\n#+end_src", "|---+---|", "a =code= b", "~ab~", "* TODO x :work:home:", "* A\n<2024-01-02 Вт 10:00>"] {
            assert_eq!(Kind::of(text), Kind::Org, "{text}");
        }
        for text in ["", "Просто текст", "a == b", "a = b", "2 * 3 * 4", "at 10:30: go"] {
            assert_eq!(Kind::of(text), Kind::Plain, "{text}");
        }
    }

    #[test]
    fn settings_above_markdown_are_left_out() {
        assert_eq!(body("---\ntitle: A\ntags:\n  - x\n---\n# B"), "# B");
        assert_eq!(body("---\r\na: b\r\n...\r\nc"), "c");
        for text in ["---\n\nText\n\n---\nx", "---\nText: with: more", "---\n\n---\n", "a\n---\nb: c\n---"] {
            assert_eq!(body(text), text);
        }
    }

    #[test]
    fn every_command_converts() {
        let made = |command, html, text| convert(command, html, text).unwrap();
        let rich = Some("<h1>A</h1><p><b>b</b></p>");
        assert_eq!(made("convert-clipboard", rich, "A b"), Made { text: "# A\n\n**b**".into(), html: None, said: "Converted to Markdown".into() });
        assert_eq!(made("convert-clipboard", None, " *x* \n").text, "*x*");
        assert_eq!(made("convert-clipboard-org", rich, "").text, "* A\n*b*");
        assert_eq!(made("convert-clipboard-org", None, "## A").text, "** A");
        let html = made("convert-to-html", rich, "A b");
        assert_eq!((html.text.as_str(), html.said.as_str()), ("# A\n\n**b**", "Rich text → Markdown → HTML"));
        assert!(html.html.unwrap().contains("<strong>b</strong>"));
        let word = made("convert-to-word", None, "** A\n/b/ =cd=");
        assert_eq!((word.text.as_str(), word.said.as_str()), ("** A\n/b/ =cd=", "Org-mode → Word"));
        assert!(word.html.unwrap().contains("Heading 2"));
        assert_eq!(made("convert-to-google-docs", Some("<p> </p>"), "x").said, "Plain text → Google Docs");
        assert_eq!(made("convert-to-slack", None, "**a** [b](https://c.example)"), Made { text: "*a* b (https://c.example)".into(), html: None, said: "Markdown → Slack".into() });
    }

    #[test]
    fn nothing_is_an_error() {
        for command in ["convert-clipboard", "convert-clipboard-org", "convert-to-html", "convert-to-slack"] {
            assert!(convert(command, Some("<p></p>"), " \n").unwrap_err().starts_with("No "));
        }
        assert_eq!(convert("convert-to-html", None, "[a]: https://b.example").unwrap_err(), NOTHING_MADE);
    }
}
