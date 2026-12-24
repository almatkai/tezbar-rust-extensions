//! Share My Code: public pages with code on sharemycode.fr.
//!
//! The service creates a page as soon as somebody asks for an unknown name, so every request here
//! says whether it only looks (`peek=1`, `create=0`) or really creates (`create=1`).
use crate::kit::{self, array, confirm, copy, danger, note, refresh, tag, text, typed, After, App, Fault, View};
use reqwest::Method;
use serde::de::IgnoredAny;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://sharemycode.fr";
const STORE: &str = "recents";
const MAX_RECENTS: usize = 30;
/// A view shows this much; copying gives everything.
const SHOWN: usize = 400_000;
const WRONG_SLUG: &str = "A slug has 3 to 32 letters and digits";

struct Share {
    slug: String,
    open_after: bool,
}

/// A slug, also from the address of a page. The service ignores the case.
fn slug_of(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let bare = raw.split_once("sharemycode.fr/").map_or(raw, |(_, rest)| rest).trim_end_matches('/');
    let fine = (3..=32).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_alphanumeric());
    fine.then(|| bare.to_ascii_lowercase())
}

fn random_slug() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "A random slug could not be made")?;
    Ok(bytes.iter().map(|byte| char::from(b"abcdefghijkmnpqrstuvwxyz23456789"[usize::from(byte % 32)])).collect())
}

/// Text that is typical for a language. The language with the most hits wins.
const MARKS: &[(&str, &[&str])] = &[
    ("HTML", &["<!doctype html", "<html", "<div", "<body", "</p>", "<head", "</a>"]),
    ("PHP", &["<?php", "<?=", "$this->", "echo $"]),
    ("Rust", &["fn main()", "let mut ", "pub fn ", "impl ", "println!(", "-> result<", "use std::", "&str"]),
    ("Go", &["package main", "func main()", ":= ", "fmt.", "import (", "func ("]),
    ("Python", &["def ", "import ", "elif ", "print(", "self.", "__name__", "lambda ", "none:"]),
    ("Java", &["public class ", "public static void main", "system.out.", "import java.", "private final ", "@override"]),
    ("C#", &["using system", "namespace ", "console.write", "public async task"]),
    ("C++", &["#include <iostream>", "std::", "cout <<", "template<", "template <", "using namespace std"]),
    ("C", &["#include <", "int main(", "printf(", "malloc(", "#define ", "sizeof("]),
    ("TypeScript", &["interface ", ": string", ": number", ": boolean", "export type ", " as const", "readonly "]),
    ("JavaScript", &["const ", "=> ", "function ", "console.log(", "let ", "===", "require(", "document.", "export default"]),
    ("Ruby", &["puts ", "require '", "attr_accessor", ".each do", "\nend", "def initialize"]),
    ("SQL", &["select ", " from ", "insert into ", "create table ", " where ", "group by ", " join "]),
    ("CSS", &["px;", "color:", "margin:", "display:", "@media", "font-size:", "padding:"]),
    ("Shell", &["#!/bin/", "echo \"", "fi\n", "\ndone", "if [ ", "sudo ", "$1", "export path"]),
    ("Docker", &["from ", "\nrun ", "\ncmd ", "\ncopy ", "\nworkdir ", "entrypoint ["]),
];

/// A guess, or an empty text when nothing is typical.
fn language(code: &str) -> &'static str {
    let code = code.trim();
    if code.starts_with(['{', '[']) && serde_json::from_str::<IgnoredAny>(code).is_ok() {
        return "JSON";
    }
    let sample = ui::bounded(code, 20_000).to_ascii_lowercase();
    let mut best = ("", 1);
    for (name, marks) in MARKS {
        let hits = marks.iter().filter(|mark| sample.contains(*mark)).count();
        if hits > best.1 {
            best = (name, hits);
        }
    }
    best.0
}

fn page(slug: &str) -> String {
    format!("{SITE}/{slug}")
}

fn check(slug: &str, mode: (&str, &str)) -> Result<web::Request, Fault> {
    let mut url = Url::parse(&format!("{SITE}/ajax/code_check.php")).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().extend_pairs([("slug", slug), mode]);
    Ok(web::Request::get(url).timeout(20))
}

/// There is no key here, so a refusal has nothing to do with the settings.
fn answered(reply: web::Reply) -> Result<Value, Fault> {
    match reply.status {
        401 | 403 => Err("ShareMyCode refused the request. Try again later.".into()),
        _ => kit::answer(reply, ""),
    }
}

/// The code of a page, or `None` if there is no such page.
async fn fetch(slug: &str) -> Result<Option<String>, Fault> {
    let reply = check(slug, ("create", "0"))?.send().await?;
    if reply.status == 404 {
        return Ok(None);
    }
    let answer = answered(reply)?;
    let code = answer["code"].as_str().ok_or("The service answered in a format this extension does not know")?;
    Ok(Some(code.to_owned()).filter(|code| !code.is_empty()))
}

/// Creates an empty page and gives the token that allows to write to it, or `None` if the slug is
/// taken by somebody.
async fn reserve(slug: &str) -> Result<Option<String>, Fault> {
    let answer = answered(check(slug, ("create", "1"))?.send().await?)?;
    Ok(answer["token"].as_str().filter(|token| !token.is_empty()).map(str::to_owned))
}

async fn write(slug: &str, code: &str, token: &str) -> Result<(), Fault> {
    let body = web::Body::Form(vec![("slug".into(), slug.into()), ("code".into(), code.into())]);
    let request = web::Request::new(Method::POST, format!("{SITE}/ajax/code_update.php")).header("X-Admin-Token", token).body(body).timeout(30);
    let reply = request.send().await?;
    match reply.status {
        413 => Err("ShareMyCode does not accept that much text".into()),
        403 | 404 => Err("ShareMyCode no longer lets this extension write to the page. Choose another slug.".into()),
        _ => reply.success().map(|_| ()).map_err(Fault::from),
    }
}

/// Puts a page at the top of the list of recent pages.
async fn remember(ctx: &ExtensionContext, slug: &str, code: &str) -> Result<(), Fault> {
    let entry = json!({"slug": slug, "preview": ui::clean_line(code, 200), "language": language(code), "date": chrono::Local::now().to_rfc3339()});
    sdk::update_store(ctx, STORE, move |store| {
        let mut rows = array(&store["items"]).to_vec();
        rows.retain(|row| row["slug"] != entry["slug"]);
        rows.insert(0, entry);
        rows.truncate(MAX_RECENTS);
        store["items"] = json!(rows);
        Ok(())
    })
    .await?;
    Ok(())
}

async fn forget(ctx: &ExtensionContext, gone: Vec<String>) -> Result<(), Fault> {
    sdk::update_store(ctx, STORE, move |store| {
        if let Some(rows) = store["items"].as_array_mut() {
            rows.retain(|row| !gone.iter().any(|slug| slug == text(row, "slug")));
        }
        Ok(())
    })
    .await?;
    Ok(())
}

async fn recents(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The list of recent pages could not be read")?;
    Ok(array(&store["items"]).to_vec())
}

/// Pages live for a week. The ones that are certainly gone leave the list.
async fn load_recents(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let mut rows = recents(ctx).await?;
    let mut checks = tokio::task::JoinSet::new();
    for slug in rows.iter().map(|row| text(row, "slug").to_owned()) {
        let request = check(&slug, ("peek", "1"))?;
        checks.spawn(async move { request.send().await.is_ok_and(|reply| reply.status == 404).then_some(slug) });
    }
    let mut gone = vec![];
    while let Some(found) = checks.join_next().await {
        gone.extend(found.ok().flatten());
    }
    if !gone.is_empty() {
        rows.retain(|row| !gone.iter().any(|slug| slug == text(row, "slug")));
        forget(ctx, gone).await?;
    }
    screen["rows"] = json!(rows);
    Ok(())
}

impl Share {
    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let code = text(form, "content");
        if code.trim().is_empty() {
            return Err("Enter the text you want to share".into());
        }
        let wished = if form["auto-slug"] == true { None } else { Some(slug_of(typed(payload, "slug")).ok_or(WRONG_SLUG)?) };
        let place = wished.as_deref().map_or("a random address".into(), |slug| format!("sharemycode.fr/{slug}"));
        let size = kit::plural(code.chars().count(), "character");
        let question = format!("{size} go to {place}. Anyone who knows or guesses the address can read them. The page disappears a week after its last change.");
        if !confirm(ctx, "Share this text?", &question, "Share").await? {
            return Ok(After::Reply(sdk::unchanged()));
        }
        // A page that was reserved before writing failed is still ours.
        let held = screen["held"].clone();
        let ours = held.is_object() && held["wished"] == json!(wished);
        let (slug, token) = if ours {
            (text(&held, "slug").to_owned(), text(&held, "token").to_owned())
        } else {
            let slug = wished.clone().map_or_else(random_slug, Ok)?;
            let token = match reserve(&slug).await? {
                Some(token) => token,
                None if wished.is_some() => return Err(format!("The slug \"{slug}\" is already taken. Choose another one.").into()),
                None => return Err("The random slug was already taken. Try again.".into()),
            };
            (slug, token)
        };
        if let Err(fault) = write(&slug, code, &token).await {
            screen["held"] = json!({"slug": slug, "token": token, "wished": wished});
            return Ok(After::Reply(ui::toast(&format!("The text was not saved. {}", fault.message), "", false)));
        }
        remember(ctx, &slug, code).await?;
        let said = match ui::copy_text(ctx, &page(&slug), "").await {
            Ok(_) => "Link copied",
            Err(_) => "The page is ready, but its link could not be copied",
        };
        let next = if self.open_after { json!({"kind": "code", "slug": slug}) } else { json!({"kind": "done", "slug": slug}) };
        Ok(After::Swap(next, said.into()))
    }

    fn draw_create(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let title = "Create ShareMyCode";
        let slug = text(screen, "slug");
        let actions = vec![view.submit("Share", "create", Value::Null), view.action("Open ShareMyCode Help", "open", format!("{SITE}/help"))];
        let fields = vec![
            kit::field("Checkbox", "auto-slug", "Auto-Slug", json!({"label": "Use a random slug", "defaultValue": slug.is_empty()})),
            kit::field("TextField", "slug", "Slug", json!({"placeholder": "Letters and digits; without Auto-Slug only", "defaultValue": slug})),
            kit::field("TextArea", "content", "Content", json!({"placeholder": "Text or code to share", "required": true})),
        ];
        (title.into(), kit::form(title, fields, actions))
    }

    fn draw_code(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let slug = text(screen, "slug");
        let title = format!("sharemycode.fr/{slug}");
        let create = view.action("Create a New ShareMyCode", "push", json!({"kind": "create", "slug": if screen["code"].is_string() { "" } else { slug }}));
        let Some(code) = screen["code"].as_str() else {
            let actions = vec![create, view.action("Try Another Slug", "push", json!({"kind": "find"})), refresh(view)];
            return (title, kit::page(&format!("# No code found\n\nThere is no page called **{slug}**, or it is empty. Pages disappear after a week."), actions));
        };
        let link = page(slug);
        let known = screen["known"] == true;
        let actions = vec![
            view.action("Copy Content", "copy-code", slug),
            view.action("Open in Browser", "open", link.as_str()),
            copy(view, "Copy Link", &link, "Link copied"),
            copy(view, "Copy Slug", slug, "Slug copied"),
            view.action(if known { "Remove from Recents" } else { "Add to Recents" }, "recent", json!(!known)),
            view.action("View Recent ShareMyCodes", "push", json!({"kind": "recent"})),
            create,
            refresh(view),
        ];
        let mut markdown = kit::fenced(&ui::bounded(code, SHOWN));
        if code.len() > SHOWN {
            markdown.push_str("\n\n*The rest is too long to show. Copy Content copies everything.*");
        }
        let mut root = kit::page(&markdown, actions);
        let label = |title: &str, value: &str| ui::node("Detail.Metadata.Label", json!({"title": title, "text": value}), vec![]);
        let mut facts = vec![label("Slug", slug)];
        if !language(code).is_empty() {
            facts.push(label("Language", language(code)));
        }
        facts.push(label("Lines", &code.lines().count().to_string()));
        facts.push(ui::node("Detail.Metadata.Link", json!({"title": "Link", "text": title, "target": link}), vec![]));
        root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
        (title, root)
    }

    fn draw_recents(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let again = refresh(view);
        let all = array(&screen["rows"]);
        let mut languages: Vec<&str> = all.iter().map(|row| text(row, "language")).filter(|name| !name.is_empty()).collect();
        languages.sort_unstable();
        languages.dedup();
        // The chosen language may have left the list.
        let chosen = languages.iter().copied().find(|name| *name == text(screen, "language")).unwrap_or("all");
        let mut rows = vec![];
        for (index, entry) in all.iter().filter(|row| chosen == "all" || text(row, "language") == chosen).enumerate() {
            let slug = text(entry, "slug");
            let actions = vec![
                view.action("View This ShareMyCode", "push", json!({"kind": "code", "slug": slug})),
                view.action("Open in Browser", "open", page(slug)),
                copy(view, "Copy URL", &page(slug), "Link copied"),
                view.action("Copy Content", "copy-code", slug),
                danger(view, "Remove from Recents", "remove", slug),
                danger(view, "Clear All Recents", "clear", Value::Null),
                again.clone(),
            ];
            let accessories = vec![tag(text(entry, "language"), "yellow"), note(kit::stamp(text(entry, "date")))];
            rows.push(kit::row(&format!("r{index}"), slug, text(entry, "preview"), accessories, actions));
        }
        if rows.is_empty() {
            let create = view.action("Create a New ShareMyCode", "push", json!({"kind": "create"}));
            rows.push(ui::empty("List.EmptyView", "Nothing Shared Recently", "Pages you share appear here until they disappear after a week.", &[create, again]));
        }
        let mut props = json!({"searchBarPlaceholder": "Search recent pages"});
        if !languages.is_empty() {
            let options = std::iter::once(("all", "All")).chain(languages.iter().map(|name| (*name, *name)));
            props["searchBarAccessory"] = view.dropdown("Language", chosen, "language", options);
        }
        ("Recent ShareMyCode".into(), kit::list(rows, props))
    }
}

impl App for Share {
    fn home(&self, command: &str) -> Value {
        match command {
            "recent" => json!({"kind": "recent"}),
            "get" => match slug_of(&self.slug) {
                Some(slug) => json!({"kind": "code", "slug": slug}),
                None => json!({"kind": "find", "wrong": self.slug}),
            },
            _ => json!({"kind": "create", "slug": self.slug}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "recent" => load_recents(ctx, screen).await,
            "code" => {
                let slug = text(screen, "slug").to_owned();
                screen["known"] = json!(recents(ctx).await?.iter().any(|row| text(row, "slug") == slug));
                screen["code"] = json!(fetch(&slug).await?);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "recent" => self.draw_recents(screen, view),
            "code" => self.draw_code(screen, view),
            "find" => {
                let title = "Get ShareMyCode";
                let actions = vec![view.submit("Get Code", "find", Value::Null)];
                let hint = if text(screen, "wrong").is_empty() { "" } else { WRONG_SLUG };
                let field = kit::field("TextField", "slug", "Slug", json!({"placeholder": "The part after sharemycode.fr/", "required": true, "defaultValue": text(screen, "wrong")}));
                (title.into(), kit::form(title, vec![kit::describe("", hint), field], actions))
            }
            "done" => {
                let link = page(text(screen, "slug"));
                let actions = vec![
                    view.action("View the Shared Code", "push", json!({"kind": "code", "slug": text(screen, "slug")})),
                    view.action("Open in Browser", "open", link.as_str()),
                    copy(view, "Copy Link", &link, "Link copied"),
                    view.action("Share Something Else", "another", Value::Null),
                ];
                let markdown = format!("# Shared\n\n{}\n\nThe page disappears a week after its last change.", ui::escape_markdown(&link));
                ("Create ShareMyCode".into(), kit::page(&markdown, actions))
            }
            _ => self.draw_create(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let slug = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "create" => self.create(ctx, payload, screen).await,
            "another" => Ok(After::Swap(json!({"kind": "create"}), String::new())),
            "find" => Ok(After::Swap(json!({"kind": "code", "slug": slug_of(typed(payload, "slug")).ok_or(WRONG_SLUG)?}), String::new())),
            "language" => {
                screen["language"] = json!(typed(payload, "value"));
                Ok(After::Redraw)
            }
            "copy-code" => {
                let code = match screen["code"].as_str() {
                    Some(code) => code.to_owned(),
                    None => fetch(&slug).await?.ok_or("This page is gone or empty")?,
                };
                Ok(After::Reply(ui::copy_text(ctx, &code, "Content copied").await?))
            }
            "recent" => {
                let slug = text(screen, "slug").to_owned();
                let add = data == true;
                if add {
                    remember(ctx, &slug, text(screen, "code")).await?;
                } else {
                    forget(ctx, vec![slug]).await?;
                }
                screen["known"] = data;
                Ok(After::Said(if add { "Added to recents" } else { "Removed from recents" }.into()))
            }
            "remove" => {
                forget(ctx, vec![slug]).await?;
                Ok(After::Changed("Removed from recents".into()))
            }
            "clear" => {
                if !confirm(ctx, "Clear all recents?", "This empties the list on this computer. The pages stay online until they expire.", "Clear All").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                sdk::update_store(ctx, STORE, |store| {
                    *store = json!({});
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Recents cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let slug = ui::clean_line(text(&payload["argumentValues"], "slug"), 200);
    let share = Share { slug, open_after: payload["preferences"]["openAfterCreation"] == true };
    kit::serve(&share, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_checked() {
        for good in ["AbC12", " abc12 ", "https://sharemycode.fr/abc12", "sharemycode.fr/abc12/"] {
            assert_eq!(slug_of(good).as_deref(), Some("abc12"), "{good}");
        }
        for bad in ["", "ab", "a b c", "a-b-c", "код", "abc/def", "abc?create=1", &"a".repeat(33)] {
            assert_eq!(slug_of(bad), None, "{bad}");
        }
        let (one, two) = (random_slug().unwrap(), random_slug().unwrap());
        assert!(slug_of(&one).as_ref() == Some(&one) && one.len() == 8 && one != two);
    }

    #[test]
    fn languages_are_guessed_only_when_typical() {
        for (code, name) in [
            ("{\"a\": [1]}", "JSON"),
            ("fn main() {\n    let mut x = 1;\n    println!(\"{x}\");\n}", "Rust"),
            ("import os\n\ndef run(self):\n    print(self.x)", "Python"),
            ("const a = () => {\n  console.log(1)\n}", "JavaScript"),
            ("SELECT id FROM users WHERE id = 1", "SQL"),
            ("<html><body><div></div></body></html>", "HTML"),
            ("Просто текст 🙂", ""),
            ("", ""),
            ("{ not json", ""),
        ] {
            assert_eq!(language(code), name, "{code}");
        }
    }
}
