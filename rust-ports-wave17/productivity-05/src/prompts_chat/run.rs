//! Filling in a prompt and handing it to the website or program that answers it.
use super::library::Prompt;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use tezbar_extension_sdk as sdk;

/// How a service takes a prompt.
pub enum Entry {
    /// The address up to the prompt, which is added to its end.
    Link(&'static str),
    /// Goose takes a description in JSON.
    Goose,
    /// The prompt is copied, and the user pastes it.
    Paste(&'static str),
}

pub struct Service {
    pub name: &'static str,
    pub group: &'static str,
    pub entry: Entry,
}

const CHAT: &str = "Chat Platforms";
const CODE: &str = "Code Platforms";
pub const IMAGE: &str = "Image Generation";
pub const VIDEO: &str = "Video Generation";

const fn link(group: &'static str, name: &'static str, address: &'static str) -> Service {
    Service { name, group, entry: Entry::Link(address) }
}

const fn paste(group: &'static str, name: &'static str, address: &'static str) -> Service {
    Service { name, group, entry: Entry::Paste(address) }
}

pub const SERVICES: [Service; 27] = [
    link(CHAT, "ChatGPT", "https://chatgpt.com/?q="),
    link(CHAT, "Claude", "https://claude.ai/new?q="),
    paste(CHAT, "Microsoft Copilot", "https://copilot.microsoft.com"),
    paste(CHAT, "DeepSeek", "https://chat.deepseek.com"),
    link(CHAT, "fal.ai Sandbox", "https://fal.ai/sandbox?prompt="),
    paste(CHAT, "Gemini", "https://gemini.google.com/app"),
    Service { name: "Goose", group: CHAT, entry: Entry::Goose },
    link(CHAT, "Grok", "https://grok.com/chat?reasoningMode=none&q="),
    link(CHAT, "HuggingChat", "https://huggingface.co/chat/?prompt="),
    paste(CHAT, "Meta AI", "https://www.meta.ai"),
    paste(CHAT, "Manus", "https://manus.im/app"),
    link(CHAT, "Le Chat", "https://chat.mistral.ai/chat?q="),
    link(CHAT, "Perplexity", "https://www.perplexity.ai/search?q="),
    paste(CHAT, "Pi", "https://pi.ai"),
    paste(CHAT, "Poe", "https://poe.com"),
    link(CHAT, "You.com", "https://you.com/search?q="),
    paste(CODE, "Windsurf", "windsurf://"),
    link(CODE, "Cursor", "cursor://anysphere.cursor-deeplink/prompt?text="),
    paste(CODE, "VS Code", "vscode://"),
    paste(CODE, "VS Code Insiders", "vscode-insiders://"),
    link(CODE, "GitHub Copilot", "https://github.com/copilot?prompt="),
    link(CODE, "Bolt", "https://bolt.new?prompt="),
    link(CODE, "Lovable", "https://lovable.dev/?autosubmit=true#prompt="),
    link(CODE, "v0", "https://v0.dev/chat?q="),
    link(CODE, "AI2SQL", "https://builder.ai2sql.io/dashboard/builder-all-lp?tab=generate&prompt="),
    link(IMAGE, "Mitte.ai", "https://mitte.ai?prompt="),
    link(VIDEO, "Mitte.ai", "https://mitte.ai?prompt="),
];

/// Longer addresses are cut by Windows or refused by websites.
const LONGEST: usize = if cfg!(windows) { 2000 } else { 4000 };

/// What to open, and whether the prompt must be copied because it is not in the address.
pub fn target(service: &Service, prompt: &Prompt, text: &str) -> (String, bool) {
    let (full, page) = match service.entry {
        Entry::Paste(page) => return (page.to_owned(), true),
        Entry::Link(start) => {
            let page = start.split(['?', '#']).next().unwrap_or(start);
            (format!("{start}{}", sdk::encode_component(text)), page)
        }
        Entry::Goose => {
            let recipe = json!({
                "version": "1.0.0", "title": prompt.title, "description": prompt.description, "prompt": text,
                "instructions": "Carry out the task in the prompt, which comes from prompts.chat.",
            });
            let recipe = STANDARD.encode(recipe.to_string());
            (format!("goose://recipe?config={}", sdk::encode_component(&recipe)), "goose://")
        }
    };
    if full.len() <= LONGEST { (full, false) } else { (page.to_owned(), true) }
}

/// The places to fill in, `${name}` or `${name:usual value}`, as (start, end, name, usual value).
fn places(text: &str) -> Vec<(usize, usize, &str, &str)> {
    let (mut found, mut from) = (vec![], 0);
    while let Some(start) = text[from..].find("${").map(|at| from + at) {
        let Some(end) = text[start..].find('}').map(|at| start + at) else { break };
        let inner = &text[start + 2..end];
        let (name, usual) = inner.split_once(':').unwrap_or((inner, ""));
        if !name.trim().is_empty() {
            found.push((start, end + 1, name.trim(), usual.trim()));
        }
        from = end + 1;
    }
    found
}

/// Every name once, with its usual value.
pub fn variables(text: &str) -> Vec<(&str, &str)> {
    let mut found: Vec<(&str, &str)> = vec![];
    for (_, _, name, usual) in places(text) {
        if !found.iter().any(|(known, _)| *known == name) {
            found.push((name, usual));
        }
    }
    found
}

/// Puts the values in. A place whose value is empty gets its usual value.
pub fn fill(text: &str, values: &[(&str, String)]) -> String {
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for (start, end, name, usual) in places(text) {
        let value = values.iter().find(|(known, _)| *known == name).map_or("", |(_, value)| value);
        out.push_str(&text[from..start]);
        out.push_str(if value.trim().is_empty() { usual } else { value });
        from = end;
    }
    out + &text[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_found_and_filled() {
        let text = "${имя} на ${ language : Русский } и ${имя:x}, ${}, ${: y}, $5 {a} ${open";
        assert_eq!(variables(text), [("имя", ""), ("language", "Русский")]);
        let values = [("имя", "Код ${language}".to_owned()), ("language", " ".into())];
        assert_eq!(fill(text, &values), "Код ${language} на Русский и Код ${language}, ${}, ${: y}, $5 {a} ${open");
        assert_eq!((fill("", &[]), fill("нет", &[]), variables("").len()), (String::new(), "нет".into(), 0));
    }

    #[test]
    fn prompts_go_into_the_address() {
        let service = |name: &str| SERVICES.iter().find(|service| service.name == name).unwrap();
        let prompt = Prompt { title: "Т".into(), ..Prompt::default() };
        assert_eq!(target(service("Claude"), &prompt, "a&b я#"), ("https://claude.ai/new?q=a%26b%20%D1%8F%23".into(), false));
        assert_eq!(target(service("Poe"), &prompt, "x"), ("https://poe.com".into(), true));
        assert_eq!(target(service("Grok"), &prompt, &"я".repeat(900)), ("https://grok.com/chat".into(), true));
        let (goose, copied) = target(service("Goose"), &prompt, "x");
        assert!(goose.starts_with("goose://recipe?config=") && !copied);
        assert_eq!(target(service("Goose"), &prompt, &"x".repeat(5000)), ("goose://".into(), true));
    }

    #[test]
    fn every_address_is_a_known_kind() {
        for service in &SERVICES {
            let (address, _) = target(service, &Prompt::default(), "x");
            let scheme = address.split("://").next().unwrap();
            assert!(["https", "goose", "cursor", "windsurf", "vscode", "vscode-insiders"].contains(&scheme), "{address}");
        }
    }
}
