//! Brazilian laws, article by article, from the government's own site. Wording that the site shows
//! struck through is no longer in force and is left out.
mod laws;

use crate::html::{Node, Tree};
use crate::shared::{self, common, failure, has_words, list, paste, plain, with_icon, with_panel, ACT, MORE, PAGE, RUN, SEARCH};
use laws::LAWS;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Mutex;

const SITE: &str = "https://www.planalto.gov.br/ccivil_03/";
/// The site does not answer programs that do not call themselves compatible with a browser.
const AGENT: &str = "Mozilla/5.0 (compatible; Tezbar-Extension/0.1)";

struct Article {
    title: String,
    text: String,
    /// For searching.
    plain: String,
}

struct Patterns {
    ordinal: Regex,
    article: Regex,
    part: Regex,
}

fn patterns() -> Option<&'static Patterns> {
    static ALL: OnceLock<Option<Patterns>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        Some(Patterns {
            // The site often writes "1o" with a raised letter instead of "1º".
            ordinal: Regex::new(r"((?:\bArt\.|§)\s*[1-9])\s?o\b").ok()?,
            article: Regex::new(r"^Art\b[\s.]*(\d+(?:\.\d+)*)\s?([º°]?)(-[A-Z]{1,2}\b)?").ok()?,
            part: Regex::new(r"^(?:§|Parágrafo único|Penas?\b|[IVXLCDM]+(?:-[A-Z])?\s*[-–—.]|[a-z]\)|\d+\))").ok()?,
        })
    });
    all.as_ref()
}

fn struck(node: &Node) -> bool {
    let line = || node.attribute("style").to_ascii_lowercase().contains("line-through");
    matches!(node.tag.as_str(), "strike" | "s" | "del" | "script" | "style") || line()
}

fn decode(body: &[u8]) -> String {
    match std::str::from_utf8(body) {
        Ok(text) => text.to_owned(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(body).0.into_owned(),
    }
}

fn articles(page: &str) -> Vec<Article> {
    let Some(patterns) = patterns() else { return vec![] };
    let tree = Tree::parse(page);
    let mut found: Vec<Article> = vec![];
    for paragraph in tree.all(Tree::ROOT, |node| node.is("p", "")) {
        let text = tree.text(paragraph, struck).replace('\n', " ");
        let text = patterns.ordinal.replace_all(&text, "${1}º");
        if let Some(name) = patterns.article.captures(&text) {
            let part = |index: usize| name.get(index).map_or("", |m| m.as_str());
            let title = format!("Art. {}{}{}", part(1), part(2), part(3));
            found.push(Article { title, text: text.into_owned(), plain: String::new() });
        } else if patterns.part.is_match(&text) {
            if let Some(article) = found.last_mut() {
                article.text.push_str("\n\n");
                article.text.push_str(&text);
            }
        }
    }
    found.iter_mut().for_each(|article| article.plain = plain(&article.text));
    found
}

fn address(law: usize) -> String {
    LAWS.get(law).map(|[.., page]| format!("{SITE}{page}")).unwrap_or_default()
}

async fn load(law: usize, force: bool) -> Result<Arc<Vec<Article>>, String> {
    // The law read last. Turning its page into articles takes a moment.
    type Known = Option<(usize, Arc<Vec<Article>>)>;
    static LOADED: Mutex<Known> = Mutex::const_new(None);
    let mut loaded = LOADED.lock().await;
    if let Some((_, known)) = loaded.as_ref().filter(|(known, _)| *known == law && !force) {
        return Ok(known.clone());
    }
    let request = web::Request::get(address(law)).header("User-Agent", AGENT).limit(12 * 1024 * 1024);
    let reply = request.timeout(45).follow().send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("The government site refused the request. Try again later or open the law in the browser.".into());
    }
    let body = reply.success()?.body;
    let found = tokio::task::spawn_blocking(move || articles(&decode(&body)));
    let found = Arc::new(found.await.map_err(|_| "The law could not be read")?);
    if found.is_empty() {
        return Err("The page of this law has no articles that could be read. Open it in the browser.".into());
    }
    *loaded = Some((law, found.clone()));
    Ok(found)
}

/// Markdown of an article with the searched words in bold.
fn highlighted(text: &str, query: &str) -> String {
    let hit = |word: &str| {
        let known = plain(word);
        !query.is_empty() && query.split(' ').any(|wanted| has_words(&known, wanted))
    };
    let paragraph = |text: &str| {
        let word = |word: &str| match hit(word) {
            true => format!("**{}**", ui::escape_markdown(word)),
            false => ui::escape_markdown(word),
        };
        text.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
    };
    text.split("\n\n").map(paragraph).collect::<Vec<_>>().join("\n\n")
}

async fn show_articles(state: &mut Value, law: usize, force: bool) -> Value {
    let query = ui::text(state, "query").to_owned();
    let wanted = plain(&query);
    let limit = PAGE * state["pages"].as_u64().unwrap_or(1).clamp(1, 100) as usize;
    let link = address(law);
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let (mut detail, mut more) = (false, false);
    let rows = match load(law, force).await {
        Err(reason) => vec![failure(&mut view, "The law could not be loaded", &reason, &link, false)],
        Ok(all) => {
            let matching = || all.iter().enumerate().filter(|(_, article)| wanted.is_empty() || has_words(&article.plain, &wanted));
            more = matching().count() > limit;
            let open = view.action("Open in Browser", "open", link);
            let rows: Vec<Value> = matching()
                .take(limit)
                .map(|(index, article)| {
                    let actions = vec![
                        view.action("Paste Article", "paste", index),
                        view.action("Copy Article", "take", index),
                        open.clone(),
                    ];
                    let start: String = article.text.chars().skip(article.title.chars().count()).take(120).collect();
                    let start = ui::clean_line(start.trim_start_matches([' ', '.', '-', '–', '_']), 400);
                    let row = ui::list_item(&format!("a{index}"), &article.title, &start, None, actions);
                    with_panel(row, &ui::bounded(&highlighted(&article.text, &wanted), 60_000), &[])
                })
                .collect();
            detail = !rows.is_empty();
            match detail {
                true => vec![ui::section("Articles", rows)],
                false => vec![ui::empty("List.EmptyView", "No articles found", "Every word has to begin a word of the article.", &[open])],
            }
        }
    };
    let mut root = shared::search_list(&query, "Search articles", rows);
    root["props"]["isShowingDetail"] = json!(detail);
    root["props"]["pagination"] = json!({"hasMore": more});
    root["props"]["backActionId"] = json!(back);
    view.finish(state, LAWS.get(law).map_or("Law", |law| law[0]), root)
}

async fn pinned(ctx: &ExtensionContext) -> Vec<usize> {
    let store = sdk::read_store(ctx, "laws").await.unwrap_or_default();
    let numbers = list(&store["pinned"]).iter().filter_map(Value::as_str);
    numbers.filter_map(|number| LAWS.iter().position(|law| law[2] == number)).collect()
}

/// Pins, unpins or moves a law among the pinned ones.
fn arrange(pins: &mut Vec<usize>, change: &str, law: usize) {
    let at = pins.iter().position(|pin| *pin == law);
    match (change, at) {
        ("pin", None) => pins.push(law),
        ("unpin", Some(at)) => _ = pins.remove(at),
        ("up", Some(at)) if at > 0 => pins.swap(at - 1, at),
        ("down", Some(at)) if at + 1 < pins.len() => pins.swap(at, at + 1),
        _ => {}
    }
}

async fn show_laws(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let wanted = plain(&query);
    let pins = pinned(ctx).await;
    let mut view = ui::View::default();
    let mut row = |law: usize| {
        let [name, short, full, _] = LAWS[law];
        let place = pins.iter().position(|pin| *pin == law);
        let mut actions = vec![view.action("View Articles", "law", law), view.action("Open in Browser", "open", address(law))];
        match place {
            None => actions.push(view.action("Pin Law", "pin", law)),
            Some(place) => {
                actions.push(view.action("Unpin Law", "unpin", law));
                if place > 0 {
                    actions.push(view.action("Move Up in Pinned", "up", law));
                }
                if place + 1 < pins.len() {
                    actions.push(view.action("Move Down in Pinned", "down", law));
                }
            }
        }
        actions.push(view.action("Copy Law Number", "copy", full));
        actions.push(view.action("Copy Law Name", "copy", name));
        with_icon(ui::list_item(&format!("law{law}"), name, "", Some(short), actions), "Book")
    };
    let matches = |law: &usize| has_words(&plain(&LAWS[*law][..3].join(" ")), &wanted);
    let top: Vec<Value> = pins.iter().copied().filter(matches).map(&mut row).collect();
    let mut rest: Vec<usize> = (0..LAWS.len()).filter(|law| !pins.contains(law)).filter(matches).collect();
    // "código civil" also finds the code of civil procedure; the name as typed comes first.
    rest.sort_by_key(|law| !plain(LAWS[*law][0]).starts_with(&wanted));
    let rest: Vec<Value> = rest.into_iter().map(&mut row).collect();
    let mut rows = vec![];
    for (title, laws) in [("Pinned", top), ("Laws", rest)] {
        if !laws.is_empty() {
            rows.push(ui::section(title, laws));
        }
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No laws found", "Search by name or number, for example 8.078.", &[]));
    }
    view.finish(state, "Vade Mecum", shared::search_list(&query, "Search law", rows))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::term(payload)}),
        SEARCH => {
            state["query"] = shared::term(payload).into();
            state["pages"] = json!(1);
        }
        MORE => state["pages"] = json!(state["pages"].as_u64().unwrap_or(1) + 1),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                let number = data.as_u64().unwrap_or(u64::MAX) as usize;
                match verb.as_str() {
                    "law" if number < LAWS.len() => {
                        *state = json!({"query": "", "law": number, "laws": state["query"]});
                    }
                    "back" => *state = json!({"query": state["laws"]}),
                    "refresh" => force = true,
                    "pin" | "unpin" | "up" | "down" if number < LAWS.len() => {
                        let mut pins = pinned(ctx).await;
                        arrange(&mut pins, &verb, number);
                        let numbers: Vec<&str> = pins.iter().map(|pin| LAWS[*pin][2]).collect();
                        let numbers = json!(numbers);
                        sdk::update_store(ctx, "laws", move |store| {
                            store["pinned"] = numbers;
                            Ok(())
                        })
                        .await?;
                    }
                    "paste" | "take" => {
                        let law = state["law"].as_u64().unwrap_or(u64::MAX) as usize;
                        let all = load(law, false).await?;
                        let article = all.get(number).ok_or("That article is no longer available")?;
                        return match verb.as_str() {
                            "paste" => paste(ctx, &article.text).await,
                            _ => ui::copy_text(ctx, &article.text, "Copied").await,
                        };
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(match state["law"].as_u64() {
        Some(law) => show_articles(state, law as usize, force).await,
        None => show_laws(ctx, state).await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE_SAMPLE: &str = "<p>LEI</p><p><font>Art. 1<sup>o</sup> Toda pessoa &eacute; capaz.<p>§ 1<u><sup>o</sup></u>  Primeiro.</p>\
        <p>I - inciso;</p><p>a) al&iacute;nea;</p></font><p align=x>CAP&Iacute;TULO II</p>\
        <p><strike>Art. 2º Texto velho.</strike></p><p>Art 2&ordm;-A. <span style='text-decoration: line-through'>velho</span> Novo.</p>\
        <p>Pena - reclusão.</p><p>Parágrafo único. Fim.</p><p>Art. 1.368-B.&nbsp; Último (Incluído).</p><p>Artesanato</p>";

    #[test]
    fn pages_become_articles() {
        let all = articles(PAGE_SAMPLE);
        let titles: Vec<_> = all.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Art. 1º", "Art. 2º-A", "Art. 1.368-B"]);
        assert_eq!(all[0].text, "Art. 1º Toda pessoa é capaz.\n\n§ 1º Primeiro.\n\nI - inciso;\n\na) alínea;");
        assert_eq!(all[1].text, "Art 2º-A. Novo.\n\nPena - reclusão.\n\nParágrafo único. Fim.");
        assert!(articles("").is_empty() && articles("<p>Artigo").is_empty());
    }

    #[test]
    fn both_encodings_are_read() {
        assert_eq!(decode(b"\xa7 1\xba \x96 n\xe3o"), "§ 1º – não");
        assert_eq!(decode("§ não".as_bytes()), "§ não");
    }

    #[test]
    fn found_words_are_bold() {
        assert_eq!(highlighted("A Constituição, (não) é\n\nconstituir", "const nao"), "A **Constituição,** **\\(não\\)** é\n\n**constituir**");
        assert_eq!(highlighted("a*b", ""), "a\\*b");
    }

    #[test]
    fn pins_keep_their_order() {
        let mut pins = vec![];
        for (change, law, expected) in [
            ("pin", 3, vec![3]),
            ("pin", 5, vec![3, 5]),
            ("pin", 3, vec![3, 5]),
            ("up", 3, vec![3, 5]),
            ("up", 5, vec![5, 3]),
            ("down", 5, vec![3, 5]),
            ("unpin", 3, vec![5]),
            ("unpin", 3, vec![5]),
        ] {
            arrange(&mut pins, change, law);
            assert_eq!(pins, expected, "{change} {law}");
        }
    }

    #[test]
    fn laws_have_safe_addresses() {
        for law in 0..LAWS.len() {
            assert!(web::safe_link(&address(law)).is_some());
        }
        assert_eq!(address(LAWS.len()), "");
    }
}
