//! Ollama Mind Map Generator: a local model turns the copied text into an outline, and the outline
//! becomes a page with an interactive mind map (drawn by the markmap library in the browser).
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Fault, Phase},
};
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Request};

const OUTLINE: &str = "Turn the text at the end into an outline for a mind map, written in Markdown.\n\
- Begin with one top heading (#) that names the subject and has a fitting emoji.\n\
- Use ## headings with an emoji for the main parts, ### and #### headings for smaller parts, and never go deeper than that.\n\
- Put details into bullet lists, and steps into numbered lists.\n\
- Keep every entry to a few words, and put related ideas under the same heading.\n\
- Cover everything that matters in the text and add nothing that is not in it.\n\
- Mark key ideas **bold**, definitions *italic* and technical names as `code`; keep links as [name](address).\n\
Answer with the outline only.\n\nText:\n";

const KEYWORD: &str = "Which single word names the subject of the text at the end? It becomes part of a file name, so use only \
lowercase letters a to z and digits, at most 40 characters, no spaces. Prefer a specific word such as \"kubernetes\" \
to a general one such as \"article\". Answer with that word only.\n\nText:\n";

// ---- Ollama ----

async fn models(server: &str) -> Result<Vec<String>, String> {
    let reply = Request::get(format!("{server}/api/tags")).allow_http().send().await.map_err(absent)?.success()?.json()?;
    Ok(kit::list(&reply["models"]).iter().map(|model| ui::text(model, "name").to_owned()).filter(|name| !name.is_empty()).collect())
}

fn absent(error: String) -> String {
    if error.starts_with("Could not reach") { "Ollama does not answer. Start it, or correct its address in the extension settings.".into() } else { error }
}

async fn generate(server: &str, model: &str, prompt: String) -> Result<String, Fault> {
    let ask = json!({"model": model, "prompt": prompt, "stream": false, "options": {"num_ctx": 8192, "num_predict": 8192}});
    let reply = Request::post(format!("{server}/api/generate"), ask).allow_http().timeout(1800).send().await.map_err(absent)?;
    if reply.ok() {
        return Ok(answer(ui::text(&reply.json()?, "response")));
    }
    let reason = reply.json().map(|body| kit::clip(&kit::line(ui::text(&body, "error")), 200)).unwrap_or_default();
    Err(match (reply.status, reason.is_empty()) {
        (404, _) => format!("Ollama does not have the model \"{model}\" any more. Go back and choose another one.").into(),
        (_, false) => format!("Ollama reports: {reason}").into(),
        (status, true) => format!("Ollama returned HTTP {status}").into(),
    })
}

/// The answer without the thoughts of the model and without a code block around everything.
fn answer(raw: &str) -> String {
    let mut text = raw.trim();
    if let Some((_, rest)) = text.strip_prefix("<think>").and_then(|rest| rest.split_once("</think>")) {
        text = rest.trim();
    }
    if let Some(inner) = text.strip_prefix("```").and_then(|rest| rest.strip_suffix("```")) {
        if let Some((_, body)) = inner.split_once('\n').filter(|(kind, _)| matches!(kind.trim(), "" | "markdown" | "md")) {
            text = body.trim();
        }
    }
    text.to_owned()
}

fn keyword(raw: &str) -> String {
    let word: String = raw.to_lowercase().chars().filter(char::is_ascii_alphanumeric).take(41).collect();
    if word.is_empty() || word.len() > 40 { "mindmap".into() } else { word }
}

// ---- The outline ----

/// Formatted text as HTML. Links lead only to web pages.
fn inline(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(first) = rest.chars().next() {
        let paired = |mark: &str| kit::paired(rest, mark);
        let link = || {
            let (label, after) = rest.strip_prefix('[')?.split_once("](")?;
            let (address, after) = after.split_once(')')?;
            Some((label, web::safe_link(address)?, after))
        };
        if let Some((code, after)) = paired("`") {
            out.push_str(&format!("<code>{}</code>", kit::html(code)));
            rest = after;
        } else if let Some((label, address, after)) = link() {
            out.push_str(&format!("<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>", kit::html(&address), inline(label)));
            rest = after;
        } else if let Some((inner, after)) = paired("**") {
            out.push_str(&format!("<strong>{}</strong>", inline(inner)));
            rest = after;
        } else if let Some((inner, after)) = paired("~~") {
            out.push_str(&format!("<del>{}</del>", inline(inner)));
            rest = after;
        } else if let Some((inner, after)) = paired("*").filter(|_| !rest.starts_with("**")) {
            out.push_str(&format!("<em>{}</em>", inline(inner)));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('\\').filter(|after| after.starts_with(|c: char| c.is_ascii_punctuation())) {
            out.push_str(&kit::html(&after[..1]));
            rest = &after[1..];
        } else {
            out.push_str(&kit::html(&rest[..first.len_utf8()]));
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

struct Entry {
    level: usize,
    kind: &'static str,
    content: String,
}

/// The text of a list item, with its number if it has one.
fn item(line: &str) -> Option<String> {
    if let Some(text) = line.strip_prefix(['-', '*', '+']).and_then(|rest| rest.strip_prefix([' ', '\t'])) {
        return Some(inline(text.trim()));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let text = line[digits..].strip_prefix(['.', ')']).and_then(|rest| rest.strip_prefix([' ', '\t']))?;
    (1..10).contains(&digits).then(|| format!("{}. {}", &line[..digits], inline(text.trim())))
}

fn entries(markdown: &str) -> Vec<Entry> {
    let (mut found, mut heading, mut lists): (Vec<Entry>, usize, Vec<usize>) = (vec![], 0, vec![]);
    let mut code: Option<Vec<&str>> = None;
    for line in markdown.lines() {
        let body = line.trim();
        if body.starts_with("```") {
            match code.take() {
                Some(lines) => {
                    let text = kit::html(&lines.join("\n"));
                    found.push(Entry { level: heading + lists.len() + 1, kind: "fence", content: format!("<pre><code>{text}</code></pre>") });
                }
                None => code = Some(vec![]),
            }
            continue;
        }
        if let Some(lines) = &mut code {
            lines.push(line);
            continue;
        }
        let marks = body.bytes().take_while(|b| *b == b'#').count();
        let text = body[marks..].trim().trim_end_matches('#').trim();
        if (1..=6).contains(&marks) && body[marks..].starts_with([' ', '\t']) && !text.is_empty() {
            (heading, lists) = (marks, vec![]);
            found.push(Entry { level: marks, kind: "heading", content: inline(text) });
        } else if let Some(content) = item(&kit::clip(body, 2000)) {
            let indent: usize = line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum();
            while lists.last().is_some_and(|last| *last >= indent) {
                lists.pop();
            }
            if lists.len() < 20 {
                lists.push(indent);
            }
            found.push(Entry { level: heading + lists.len(), kind: "list_item", content });
        }
        // Loose text between the headings has no place in a mind map.
    }
    found.truncate(5000);
    found
}

/// The entries from `at` on that lie below `level`, as the nodes markmap draws.
fn nodes(entries: &[Entry], at: &mut usize, level: usize, depth: usize) -> Vec<Value> {
    let mut found = vec![];
    while let Some(entry) = entries.get(*at).filter(|entry| entry.level > level) {
        *at += 1;
        let children = nodes(entries, at, entry.level, depth + 1);
        found.push(json!({"type": entry.kind, "depth": depth, "payload": {}, "content": entry.content, "children": children}));
    }
    found
}

fn tree(markdown: &str) -> Option<Value> {
    let entries = entries(markdown);
    // With one entry at the top that entry is the root; otherwise an empty one holds them together.
    let mut single = nodes(&entries, &mut 0, 0, 0);
    match single.len() {
        0 => None,
        1 => single.pop(),
        _ => Some(json!({"type": "heading", "depth": 0, "payload": {}, "content": "", "children": nodes(&entries, &mut 0, 0, 1)})),
    }
}

fn page(tree: &Value) -> String {
    // Inside a script, "<" could end the script and two line separators would break the text.
    let data = tree.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    let cdn = "https://cdn.jsdelivr.net/npm";
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Mind Map</title>
<link rel="stylesheet" href="{cdn}/markmap-toolbar@0.15.3/dist/style.css">
<style>
body {{ margin: 0; background: #fff; }}
#map {{ display: block; width: 100vw; height: 100vh; }}
.mm-toolbar {{ position: absolute; right: 20px; bottom: 20px; }}
</style>
</head>
<body>
<svg id="map"></svg>
<script src="{cdn}/d3@7.8.5/dist/d3.min.js"></script>
<script src="{cdn}/markmap-view@0.15.3/dist/browser/index.js"></script>
<script src="{cdn}/markmap-toolbar@0.15.3/dist/index.js"></script>
<script>
const map = markmap.Markmap.create('#map', null, {data});
document.body.append(markmap.Toolbar.create(map).el);
</script>
</body>
</html>
"#
    )
}

/// Asks the model twice, writes the page and copies the outline.
async fn work(ctx: ExtensionContext, run: std::sync::Arc<task::Run>, job: Job) -> Result<(), Fault> {
    let word = keyword(&generate(&job.server, &job.model, format!("{KEYWORD}{}", job.text)).await?);
    run.add("stage", "Generating the mind map…");
    let _ = ctx.invalidate();
    let markdown = generate(&job.server, &job.model, format!("{OUTLINE}{}", job.text)).await?;
    let tree = tree(&markdown).ok_or("The model did not answer with an outline. Try again, or choose a larger model.")?;
    let stem = format!("markmap-{word}-{}", chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ"));
    let path = kit::blocking(move || kit::create_file(&job.folder, &stem, "html", page(&tree).as_bytes())).await?;
    run.add("path", path.display().to_string());
    // The page is there even if the clipboard is not available.
    run.add("copied", ui::copy_text(&ctx, &markdown, "Copied").await.is_ok());
    Ok(())
}

struct Job {
    server: String,
    model: String,
    text: String,
    folder: PathBuf,
}

// ---- Screens ----

async fn models_view(state: &mut Value, server: &str) -> Value {
    let mut view = View::default();
    let models = match models(server).await {
        Ok(models) if models.is_empty() => {
            return kit::needs_settings(state, "No Models Installed", "Install one with \"ollama pull\" and the name of a model, then try again.");
        }
        Ok(models) => models,
        Err(reason) => return kit::needs_settings(state, "The Models Could Not Be Loaded", &reason),
    };
    let mut rows = vec![];
    for model in models.iter().take(kit::MAX_ROWS) {
        let action = view.act("Generate Mind Map", "generate", model.as_str());
        let icon = if model.contains("gemma") { "🤖" } else { "🧠" };
        rows.push(kit::row(model, &kit::line(model), "", icon, &["Generate Mind Map"], &[action]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Select a model for the mind map"}), rows);
    kit::finish(state, view, "Generate Mind Map", root)
}

fn work_view(state: &mut Value, payload: &Value) -> Value {
    let mut view = View::default();
    let Some(now) = task::run(payload).map(|run| run.snapshot()) else {
        let back = view.act("Back to Model Selection", "back", Value::Null);
        return kit::message(state, view, "Nothing Is Being Generated", "", &[back]);
    };
    let again = |view: &mut View, state: &Value| view.act("Try Again", "generate", kit::top(state)["model"].clone());
    let (title, text, actions) = match now.phase {
        Phase::Working => {
            let stage = if now.extra["stage"].is_string() { ui::text(&now.extra, "stage") } else { "Choosing a name for the file…" };
            ("Generating the Mind Map", stage.to_owned(), vec![view.act("Stop", "stop", Value::Null)])
        }
        Phase::Stopped => ("Stopped", "No mind map was saved.".into(), vec![again(&mut view, state), view.act("Back to Model Selection", "back", Value::Null)]),
        Phase::Failed(fault) => ("The Mind Map Could Not Be Generated", fault.text, vec![again(&mut view, state), view.act("Back to Model Selection", "back", Value::Null)]),
        Phase::Done => return done_view(state, view, &now.extra),
    };
    kit::message(state, view, title, &text, &actions)
}

fn done_view(state: &mut Value, mut view: View, result: &Value) -> Value {
    let path = ui::text(result, "path");
    let actions = [
        view.act("Open in Browser", "launch", path),
        view.act("Show in Folder", "reveal", path),
        view.act("Copy Path", "copy", path),
        view.act("Back to Model Selection", "back", Value::Null),
    ];
    let copied = if result["copied"] == true { "The outline was also copied. You can paste it into any Markdown editor." } else { "The outline could not be copied to the clipboard." };
    let markdown = format!("# Mind Map Generated\n\n{}\n\n{copied}", kit::code_block(path));
    let facts = kit::labels("Detail", &[("Status", "Generated".into()), ("Location", kit::line(path))]);
    kit::finish(state, view, "Mind Map", kit::detail(&markdown, facts, &actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let step = kit::step(ctx, op, payload, state, json!({"screen": "models"})).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let Some(server) = kit::server(&kit::preference(payload, "ollamaApi")) else {
        return Ok(kit::needs_settings(state, "Check the Address of Ollama", "Enter the full address in the extension settings, for example http://localhost:11434."));
    };
    if let Step::Verb(verb, data) = step {
        match verb.as_str() {
            "launch" => return kit::launch(ctx, data.as_str().unwrap_or_default(), "The browser could not open the mind map").await,
            "reveal" => return kit::reveal(ctx, data.as_str().unwrap_or_default()).await,
            "stop" => {
                if let Some(run) = task::run(payload) {
                    run.stop().await;
                }
            }
            "generate" => {
                let text = kit::clipboard_text(ctx).await?;
                if text.trim().is_empty() {
                    return Err("The clipboard has no text. Copy the text for the mind map first.".into());
                }
                let folder = kit::expand_home(match kit::preference(payload, "outputDirectory").as_str() {
                    "" => "~/Desktop",
                    folder => folder,
                });
                if !folder.is_absolute() {
                    return Err("Enter a full path as Output Directory in the extension settings".into());
                }
                let model = data.as_str().unwrap_or_default().to_owned();
                let job = Job { server: server.clone(), model: model.clone(), text, folder };
                task::start(ctx, payload, |ctx, run| work(ctx, run, job))?;
                kit::home(state);
                kit::push(state, json!({"screen": "work", "live": true, "model": model}));
            }
            _ => {}
        }
    }
    Ok(if kit::top(state)["screen"] == "work" { work_view(state, payload) } else { models_view(state, &server).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_unwrapped() {
        assert_eq!(answer("<think>\nhm\n</think>\n\n```markdown\n# A\n```"), "# A");
        assert_eq!(answer("# A\n```js\nx\n```"), "# A\n```js\nx\n```");
        assert_eq!(answer("```js\nx\n```"), "```js\nx\n```");
        assert_eq!((keyword(" \"Mind Map!\"\n"), keyword("Карта"), keyword(&"a".repeat(41))), ("mindmap".into(), "mindmap".into(), "mindmap".into()));
        assert_eq!(keyword("Kubernetes"), "kubernetes");
    }

    #[test]
    fn formatting_becomes_safe_html() {
        assert_eq!(inline("**Ключ** *a* `x<y` ~~z~~ 2 * 3 * 4 \\*"), "<strong>Ключ</strong> <em>a</em> <code>x&lt;y</code> <del>z</del> 2 * 3 * 4 *");
        assert_eq!(inline("[a **b**](https://e.org/?a=1&b=2)"), "<a href=\"https://e.org/?a=1&amp;b=2\" target=\"_blank\" rel=\"noopener noreferrer\">a <strong>b</strong></a>");
        assert_eq!(inline("[x](javascript:alert(1)) <img>"), "[x](javascript:alert(1)) &lt;img&gt;");
        assert_eq!(inline("**** ` [ 👋"), "**** ` [ 👋");
    }

    /// The content of the nodes with their depth.
    fn flat(node: &Value) -> Vec<(u64, String)> {
        let mut all = vec![(node["depth"].as_u64().unwrap(), ui::text(node, "content").to_owned())];
        all.extend(kit::list(&node["children"]).iter().flat_map(flat));
        all
    }

    #[test]
    fn headings_and_lists_become_a_tree() {
        let map = tree("intro\n# 🎯 Main\n## One\ntext\n- a\n  - b\n- c\n### Deep\n1. first\n2) second\n## Two\n```rust\nfn a<T>() {}\n```\n").unwrap();
        let expected = [(0, "🎯 Main"), (1, "One"), (2, "a"), (3, "b"), (2, "c"), (2, "Deep"), (3, "1. first"), (3, "2. second"), (1, "Two"), (2, "<pre><code>fn a&lt;T&gt;() {}</code></pre>")];
        assert_eq!(flat(&map), expected.map(|(depth, text)| (depth, text.to_owned())));
        let several = tree("## A\n## B\n- c").unwrap();
        assert_eq!(flat(&several), [(0, String::new()), (1, "A".into()), (1, "B".into()), (2, "c".into())]);
        assert!(tree("Sorry, I cannot do that.").is_none() && tree("").is_none());
    }

    #[test]
    fn the_page_cannot_be_broken_by_its_text() {
        let page = page(&json!({"content": "</script>\u{2028}"}));
        assert_eq!(page.matches("</script>").count(), 4);
        assert!(page.contains("\\u003c/script>\\u2028"));
    }
}
