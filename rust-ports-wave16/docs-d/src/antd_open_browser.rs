//! Ant Design components: groups, names and pictures come from the overview page of ant.design,
//! descriptions from the Ant Design repository.
use crate::{
    docs::{self, Listing, Step},
    html::{self, Token},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const REPOSITORY: &str = "https://raw.githubusercontent.com/ant-design/ant-design/master/components";
const SITE: &str = "https://ant.design";
const PAGE_LIMIT: usize = 4 * 1024 * 1024;
const MAX_COMPONENTS: usize = 200;

struct Language {
    id: &'static str,
    /// Ends the address of each page in this language.
    suffix: &'static str,
}

/// English also stands in while the setting has no value.
fn language(setting: &str) -> Language {
    match setting {
        "zh-CN" => Language { id: "zh-CN", suffix: "-cn" },
        _ => Language { id: "en-US", suffix: "" },
    }
}

/// The cards of the overview page: a link with a heading and a picture named like the component.
fn components(page: &str, suffix: &str) -> Vec<Value> {
    struct Card {
        name: String,
        heading: String,
        picture: Option<(String, String)>,
    }
    let mut found = vec![];
    let (mut section, mut in_heading) = (String::new(), false);
    let mut card: Option<Card> = None;
    for token in html::tokens(page) {
        match token {
            Token::Open(tag) if tag.name == "h2" => (section, in_heading) = (String::new(), true),
            Token::Close(name) if name == "h2" => in_heading = false,
            Token::Open(tag) if tag.name == "a" => {
                let name = tag.attr("href").and_then(|href| {
                    let name = href.strip_prefix("/components/")?.trim_end_matches('/').strip_suffix(suffix)?.to_owned();
                    let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
                    plain.then_some(name)
                });
                card = name.map(|name| Card { name, heading: String::new(), picture: None });
            }
            Token::Open(tag) if tag.name == "img" => {
                if let Some(card) = &mut card {
                    card.picture = tag.attr("alt").zip(tag.attr("src").and_then(|src| web::safe_link(&src)));
                }
            }
            Token::Text(raw) => match &mut card {
                Some(card) => card.heading.push_str(&html::decode(raw)),
                // The number of components follows the name of the group.
                None if in_heading && section.is_empty() => section = ui::clean_line(&html::decode(raw), 200),
                None => {}
            },
            Token::Close(name) if name == "a" => {
                // Links in the menus have no picture.
                let Some(Card { name, heading, picture: Some((title, cover)) }) = card.take() else { continue };
                let heading = ui::clean_line(&heading, 200);
                let title = ui::clean_line(&title, 200);
                found.push(json!({
                    "subtitle": heading.strip_prefix(&title).unwrap_or_default().trim(),
                    "title": title,
                    "section": section,
                    "name": name,
                    "cover": cover,
                    "url": format!("{SITE}/components/{name}{suffix}"),
                }));
            }
            _ => {}
        }
    }
    found.truncate(MAX_COMPONENTS);
    docs::unique(found)
}

async fn load(language: &Language) -> Result<Vec<Value>, String> {
    let overview = docs::get(&format!("{SITE}/components/overview{}", language.suffix), PAGE_LIMIT).await?;
    let mut found = components(&overview, language.suffix);
    if found.is_empty() {
        return Err("The component list of ant.design was not found. The website may have changed.".into());
    }
    let files = found.iter().map(|c| format!("{REPOSITORY}/{}/index.{}.md", ui::text(c, "name"), language.id)).collect();
    // A component without a readable description still opens.
    for (component, file) in found.iter_mut().zip(docs::many(files, PAGE_LIMIT).await) {
        component["text"] = file.map(|file| docs::front_matter(&file, "description")).unwrap_or_default().into();
    }
    Ok(found)
}

fn describe(component: &Value) -> String {
    let title = ui::escape_markdown(ui::text(component, "title"));
    let picture = html::link_target(ui::text(component, "cover"));
    let subtitle = ui::escape_markdown(ui::text(component, "subtitle"));
    let text = ui::escape_markdown(ui::text(component, "text"));
    let heading = format!("## {title} {subtitle}");
    format!("{}\n\n{text}\n\n![{title}]({picture})", heading.trim_end())
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let language = language(ui::text(&payload["preferences"], "language"));
    let view = ui::View::default();
    let mut listing = Listing {
        title: "Ant Design Components",
        placeholder: "Search components",
        nothing: "No components",
        detail: true,
        ..Listing::default()
    };
    Ok(match docs::cached(ctx, language.id, 1, force, load(&language)).await {
        Ok(loaded) => {
            listing.warning = loaded.warning;
            docs::show_list(view, state, listing, docs::list(&loaded.data), |view, component| {
                let mut row = docs::link_row(view, component);
                let detail = ui::node("List.Item.Detail", json!({"markdown": describe(component)}), vec![]);
                row["children"] = json!([detail]);
                row
            })
        }
        Err(reason) => {
            docs::show_failure(view, state, listing, &reason, &format!("{SITE}/components/overview{}", language.suffix))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<ul><li><a href=\"/components/affix-cn\"><span>Affix</span></a></ul>\
        <h2>Resources</h2><h2 class=\"x\"><div><span>\u{901a}\u{7528}</span><span>4</span></div></h2>\
        <a href=\"/components/float-button-cn\"><div>FloatButton<!-- --> <!-- -->\u{60ac}\u{6d6e}</div>\
        <img src=\"https://img.example/A*b(1)/original\" alt=\"FloatButton\"/></a>\
        <a href=\"https://pro.example/components/table\"><div>ProTable</div><img src=\"https://img.example/p\" alt=\"ProTable\"/></a>\
        <a href=\"/components/../x-cn\">Odd<img src=\"https://img.example/o\" alt=\"Odd\"/></a>";

    #[test]
    fn cards_become_components() {
        let found = components(PAGE, "-cn");
        assert_eq!(
            found,
            [json!({
                "title": "FloatButton", "subtitle": "\u{60ac}\u{6d6e}", "section": "\u{901a}\u{7528}", "name": "float-button",
                "cover": "https://img.example/A*b(1)/original", "url": "https://ant.design/components/float-button-cn",
            })]
        );
        assert!(components("", "").is_empty());
    }

    #[test]
    fn details_are_safe_markdown() {
        let component = json!({"title": "A", "subtitle": "", "text": "Use <b>", "cover": "https://img.example/a(1)"});
        assert_eq!(describe(&component), "## A\n\nUse \\<b\\>\n\n![A](https://img.example/a%281%29)");
    }

    #[test]
    fn an_unset_language_is_english() {
        assert_eq!((language("").id, language("en-US").id, language("zh-CN").id), ("en-US", "en-US", "zh-CN"));
    }
}
