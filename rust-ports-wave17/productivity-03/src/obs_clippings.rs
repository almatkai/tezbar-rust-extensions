//! Obsidian Clippings: saves a web page as a note, with an optional AI summary.
use crate::{
    html,
    shared::{self, blocking, entered, field, form, preference, remark, safe_stem, step, Step},
};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Longer pages are saved without a summary.
const SUMMARY_LIMIT: usize = 4096;
const PAGE_LIMIT: usize = 400_000;

struct Clipping {
    url: String,
    title: String,
    folders: Vec<String>,
    tags: Vec<String>,
    comment: String,
}

/// "ai, книги/проза" as names of Obsidian tags.
fn tags(raw: &str) -> Result<Vec<String>, String> {
    let mut found: Vec<String> = vec![];
    for tag in raw.split(',').map(|tag| tag.trim().trim_start_matches('#')).filter(|tag| !tag.is_empty()) {
        let allowed = tag.chars().all(|c| c.is_alphanumeric() || "_-/".contains(c));
        if !allowed || tag.chars().all(|c| c.is_numeric()) {
            return Err(format!("\"{}\" cannot be a tag. Use letters, digits, _, - and /, and separate tags with commas.", shared::clip(tag, 40)));
        }
        if !found.iter().any(|known| known == tag) {
            found.push(tag.to_owned());
        }
    }
    if found.is_empty() { Err("Enter at least one tag".into()) } else { Ok(found) }
}

/// The folders below the vault folder. The note can never leave it.
fn folders(raw: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = raw.split(['/', '\\']).map(str::trim).filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| part.chars().all(|c| c == '.')) {
        return Err("The sub-folder must be a folder inside the clipping location".into());
    }
    Ok(parts.into_iter().map(safe_stem).collect())
}

fn read_form(payload: &Value) -> Result<Clipping, String> {
    let url = web::safe_link(&entered(payload, "urlField")).ok_or("Enter the full address of the page, starting with https://")?;
    let title = ui::clean_line(&entered(payload, "titleField"), 300);
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    Ok(Clipping {
        url,
        title,
        folders: folders(&entered(payload, "folderField"))?,
        tags: tags(&entered(payload, "tagField"))?,
        comment: entered(payload, "commentField"),
    })
}

/// Text from a page as harmless Markdown: no links, embeds, code blocks or HTML.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\`*_[]<>#|~=$%".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn callout(kind: &str, title: &str, text: &str) -> String {
    let lines: String = text.lines().map(|line| format!("> {line}\n")).collect();
    format!("> [!{kind}] {title}\n{lines}")
}

/// The note. `page` is the summary and the paragraphs, when the page was wanted.
fn note(clipping: &Clipping, page: Option<(&str, &[String])>) -> String {
    let tags: Vec<String> = clipping.tags.iter().map(|tag| format!("#{tag}")).collect();
    let details = format!("**Title:** {}\n**URL:** {}\n**Tags:** {}", plain(&clipping.title), clipping.url, tags.join(" "));
    let mut parts = vec![callout("info", "Details", &details)];
    if !clipping.comment.is_empty() {
        parts.push(callout("quote", "Comments", &clipping.comment));
    }
    if let Some((summary, paragraphs)) = page {
        parts.push(callout("example", "AI Summary", summary));
        let mut text = String::from("## Page Content\n");
        for paragraph in paragraphs {
            text.push_str(&format!("\n{}\n", plain(paragraph)));
        }
        if paragraphs.is_empty() {
            text.push_str("\nNo text was found on the page.\n");
        }
        parts.push(text);
    }
    parts.join("\n")
}

/// The answer of the AI as it goes into the note. It may not embed pictures, code blocks or HTML.
fn tame(answer: &str) -> String {
    ui::bounded(answer.trim(), 20_000).replace("```", "'''").replace("![", "[").replace('<', "\\<")
}

async fn summary(ctx: &ExtensionContext, prompt: &str, text: &str) -> Result<String, String> {
    let ask = ctx.host("host.ai.ask", json!({"prompt": format!("{prompt}\n\n{text}"), "options": {"stream": false}}));
    let answer = tokio::time::timeout(Duration::from_secs(120), ask).await;
    let answer = answer.map_err(|_| "Tezbar AI took too long to answer")?.map_err(|_| "Tezbar AI did not answer. Check the AI settings of Tezbar.")?;
    let answer = tame(answer.as_str().or_else(|| answer["text"].as_str()).unwrap_or_default());
    if answer.is_empty() { Err("Tezbar AI returned an empty answer".into()) } else { Ok(answer) }
}

/// The summary, the paragraphs, and what went wrong on the way. The clipping is saved either way.
async fn read_page(ctx: &ExtensionContext, prompt: &str, url: &str) -> (String, Vec<String>, Option<String>) {
    let source = match shared::page(url, 20).await {
        Ok(source) => source,
        Err(reason) => return ("The page could not be loaded.".into(), vec![], Some(reason)),
    };
    let mut left = PAGE_LIMIT;
    let mut paragraphs = tokio::task::spawn_blocking(move || html::paragraphs(&source)).await.unwrap_or_default();
    paragraphs.retain(|text| {
        let fits = text.len() <= left;
        left = left.saturating_sub(text.len());
        fits
    });
    let text = paragraphs.join("\n\n");
    if text.is_empty() {
        return ("There was no text to summarize.".into(), paragraphs, Some("the page has no paragraphs of text".into()));
    }
    if text.chars().count() > SUMMARY_LIMIT {
        return ("The page is too long to summarize.".into(), paragraphs, Some("the page is too long for a summary".into()));
    }
    match summary(ctx, prompt, &text).await {
        Ok(answer) => (answer, paragraphs, None),
        Err(reason) => ("There is no summary.".into(), paragraphs, Some(reason)),
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value) -> Result<String, String> {
    let clipping = read_form(payload)?;
    let vault = shared::expand_home(&preference(payload, "vault"));
    check(vault.clone()).await?;
    let page = if payload["formValues"]["extractContent"] == true {
        Some(read_page(ctx, &preference(payload, "aiPrompt"), &clipping.url).await)
    } else {
        None
    };
    let text = note(&clipping, page.as_ref().map(|(summary, paragraphs, _)| (summary.as_str(), paragraphs.as_slice())));
    let folder = clipping.folders.iter().fold(vault, |path, part| path.join(part));
    let stem = safe_stem(&clipping.title);
    let path = blocking(move || shared::create(&folder, &stem, "md", text.as_bytes())).await?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(match page.and_then(|(_, _, problem)| problem) {
        Some(problem) => format!("Saved {name}, but {problem}"),
        None => format!("Saved {name}"),
    })
}

async fn check(vault: PathBuf) -> Result<(), String> {
    let found = blocking(move || Ok(vault.is_absolute() && vault.is_dir())).await?;
    if found { Ok(()) } else { Err("The clipping folder does not exist. Choose it in the extension settings.".into()) }
}

fn show(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.submit("Create Clipping", "save", Value::Null),
        view.action("Change Folder or AI Prompt", "settings", Value::Null),
    ];
    let checkbox = json!({"id": "extractContent", "title": "Page Content", "label": "Save the text and summarize it with AI", "defaultValue": false});
    let fields = vec![
        field("TextField", "urlField", "URL", "", "https://example.com/article"),
        field("TextField", "titleField", "Title", "", "Also the name of the note"),
        field("TextField", "folderField", "Sub-Folder", "", "Optional, for example Articles/2026"),
        field("TextField", "tagField", "Tags", "", "reading, science"),
        field("TextArea", "commentField", "Comments", "", "Your own notes, Markdown works"),
        ui::node("Form.Checkbox", checkbox, vec![]),
        remark("", "The prompt for the summary is in the extension settings."),
    ];
    shared::finish(state, view, "Create Clipping", form(&actions, fields))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match step(ctx, op, payload, state, json!({"screen": "form"})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, _) if verb == "save" => return Ok(ui::hud(&save(ctx, payload).await?)),
        _ => {}
    }
    let vault = shared::expand_home(&preference(payload, "vault"));
    if let Err(reason) = check(vault).await {
        return Ok(shared::failed(state, "Choose a Clipping Folder", &reason));
    }
    if preference(payload, "aiPrompt").is_empty() {
        return Ok(shared::failed(state, "Enter an AI Prompt", "Enter how the AI should summarize a page in the extension settings."));
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_checked() {
        assert_eq!(tags(" ai, #книги/проза ,ai,to-do").unwrap(), ["ai", "книги/проза", "to-do"]);
        for bad in ["", " , ", "two words", "2026", "a]b", "🙂"] {
            assert!(tags(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_folder_stays_inside_the_vault() {
        assert_eq!(folders("Статьи/2026\\a:b/").unwrap(), ["Статьи", "2026", "a_b"]);
        assert!(folders("").unwrap().is_empty());
        for bad in ["..", "a/../../b", "./x", "..."] {
            assert!(folders(bad).is_err(), "{bad}");
        }
        assert_eq!(folders("C:/x").unwrap(), ["C_", "x"]);
    }

    #[test]
    fn notes_keep_foreign_text_harmless() {
        let clipping = Clipping {
            url: "https://a.b/".into(),
            title: "A [[b]]".into(),
            folders: vec![],
            tags: vec!["x".into(), "y".into()],
            comment: "one\ntwo".into(),
        };
        let short = note(&clipping, None);
        assert_eq!(short, "> [!info] Details\n> **Title:** A \\[\\[b\\]\\]\n> **URL:** https://a.b/\n> **Tags:** #x #y\n\n> [!quote] Comments\n> one\n> two\n");
        let text = ["```dataviewjs <script>".to_owned()];
        let long = note(&clipping, Some(("Line 1\nLine 2", &text)));
        assert!(long.contains("> [!example] AI Summary\n> Line 1\n> Line 2\n"));
        assert!(long.ends_with("## Page Content\n\n\\`\\`\\`dataviewjs \\<script\\>\n"), "{long}");
        assert!(note(&clipping, Some(("-", &[]))).contains("No text was found"));
        assert_eq!(tame("```js\n<b>![x](y)"), "'''js\n\\<b>[x](y)");
    }
}
