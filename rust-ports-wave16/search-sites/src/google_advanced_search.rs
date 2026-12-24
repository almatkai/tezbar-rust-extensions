//! Google Advanced Search: Google's own form for a precise search, opened in the browser.
use crate::{kit, regions};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Text fields: the parameter, the title and an example.
const TEXTS: [(&str, &str, &str); 7] = [
    ("as_q", "All of These Words", "tricolor rat terrier"),
    ("as_epq", "This Exact Phrase", "rat terrier"),
    ("as_oq", "Any of These Words", "miniature standard"),
    ("as_eq", "None of These Words", "rodent"),
    ("as_nlo", "Numbers From", "10"),
    ("as_nhi", "Numbers To", "35"),
    ("as_sitesearch", "Site or Domain", "wikipedia.org or .edu"),
];

const LANGUAGES: &str = "\
    af Afrikaans|ar Arabic|hy Armenian|be Belarusian|bg Bulgarian|ca Catalan|zh-CN Chinese (Simplified)|\
    zh-TW Chinese (Traditional)|hr Croatian|cs Czech|da Danish|nl Dutch|en English|eo Esperanto|et Estonian|\
    tl Filipino|fi Finnish|fr French|de German|el Greek|iw Hebrew|hi Hindi|hu Hungarian|is Icelandic|\
    id Indonesian|it Italian|ja Japanese|ko Korean|lv Latvian|lt Lithuanian|no Norwegian|fa Persian|pl Polish|\
    pt Portuguese|ro Romanian|ru Russian|sr Serbian|sk Slovak|sl Slovenian|es Spanish|sw Swahili|sv Swedish|\
    th Thai|tr Turkish|uk Ukrainian|vi Vietnamese";

const UPDATED: [(&str, &str); 5] =
    [("all", "Any time"), ("d", "Past 24 hours"), ("w", "Past week"), ("m", "Past month"), ("y", "Past year")];

const PLACES: [(&str, &str); 5] = [
    ("", "Anywhere on the page"),
    ("title", "In the title"),
    ("body", "In the text"),
    ("url", "In the address"),
    ("links", "In links to the page"),
];

const FILES: [(&str, &str); 11] = [
    ("", "Any format"),
    ("pdf", "PDF"),
    ("ps", "PostScript (.ps)"),
    ("dwf", "Autodesk DWF"),
    ("kml", "Google Earth KML"),
    ("kmz", "Google Earth KMZ"),
    ("xls", "Excel (.xls)"),
    ("ppt", "PowerPoint (.ppt)"),
    ("doc", "Word (.doc)"),
    ("rtf", "Rich Text (.rtf)"),
    ("swf", "Flash (.swf)"),
];

const RIGHTS: [(&str, &str); 5] = [
    ("", "Any license"),
    ("(cc_publicdomain|cc_attribute|cc_sharealike|cc_noncommercial|cc_nonderived)", "Free to use or share"),
    ("(cc_publicdomain|cc_attribute|cc_sharealike|cc_nonderived).-(cc_noncommercial)", "Free to use or share, also commercially"),
    ("(cc_publicdomain|cc_attribute|cc_sharealike|cc_noncommercial).-(cc_nonderived)", "Free to use, share or modify"),
    (
        "(cc_publicdomain|cc_attribute|cc_sharealike).-(cc_noncommercial|cc_nonderived)",
        "Free to use, share or modify, also commercially",
    ),
];

/// The value and the title of each option of a dropdown.
type Options = Vec<(String, &'static str)>;

/// The dropdowns: the parameter, the title and the options.
fn choices() -> Vec<(&'static str, &'static str, Options)> {
    let owned = |options: &[(&str, &'static str)]| options.iter().map(|(v, title)| ((*v).to_owned(), *title)).collect();
    let mut languages = vec![(String::new(), "Any language")];
    languages.extend(LANGUAGES.split('|').filter_map(|l| l.split_once(' ')).map(|(code, name)| (format!("lang_{code}"), name)));
    let mut countries = vec![(String::new(), "Any region")];
    countries.extend(regions::all().map(|(code, name)| (format!("country{code}"), name)));
    vec![
        ("lr", "Language", languages),
        ("cr", "Region", countries),
        ("as_qdr", "Last Updated", owned(&UPDATED)),
        ("as_occt", "Words Appear", owned(&PLACES)),
        ("as_filetype", "File Type", owned(&FILES)),
        ("as_rights", "Usage Rights", owned(&RIGHTS)),
    ]
}

fn address(payload: &Value) -> Result<String, String> {
    let mut fields: Vec<_> = TEXTS.iter().map(|(name, _, _)| (*name, kit::entered(payload, name))).collect();
    let needed = ["as_q", "as_epq", "as_oq", "as_nlo", "as_nhi", "as_sitesearch"];
    if !fields.iter().any(|(name, value)| needed.contains(name) && !value.is_empty()) {
        return Err("Enter a word, a phrase, a number or a site".into());
    }
    for (name, _, options) in &choices() {
        let value = kit::chosen(payload, name, options.iter().map(|(value, _)| value.as_str()));
        if value != "all" {
            fields.push((name, value.to_owned()));
        }
    }
    let fields: Vec<_> = fields.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let link = kit::link("https://www.google.com/search", &fields);
    web::safe_link(&link).ok_or_else(|| "The search is too long. Shorten it.".into())
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = vec![view.submit("Search in Browser", "search", Value::Null), view.submit("Copy Search URL", "link", Value::Null)];
    let text = |(name, title, hint): &(&str, &str, &str)| kit::text_field("TextField", name, title, hint, "");
    let mut fields: Vec<_> = TEXTS.iter().map(text).collect();
    fields.push(kit::separator());
    fields.extend(choices().iter().map(|(name, title, options)| {
        let first = options.first().map(|(value, _)| value.as_str()).unwrap_or_default();
        kit::choice(name, title, first, options.iter().map(|(value, title)| (value.as_str(), *title)))
    }));
    kit::finish(view, state, "Google Advanced Search", kit::form("Google Advanced Search", fields, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN => *state = json!({}),
        kit::ACT => match ui::route(state, payload).as_ref().map(|(verb, _)| verb.as_str()) {
            Some("search") => return ui::open_url(ctx, &address(payload)?).await,
            Some("link") => return ui::copy_text(ctx, &address(payload)?, "Search URL copied").await,
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(values: Value) -> Result<String, String> {
        address(&json!({"formValues": values}))
    }

    #[test]
    fn addresses_hold_only_what_was_entered() {
        let link = with(json!({
            "as_q": " кот  & пёс ", "as_nlo": "", "lr": "lang_ru", "cr": "countryKZ", "as_qdr": "all", "as_filetype": "exe",
        }));
        let expected = "https://www.google.com/search?as_q=%D0%BA%D0%BE%D1%82+%26+%D0%BF%D1%91%D1%81&lr=lang_ru&cr=countryKZ";
        assert_eq!(link.unwrap(), expected);
        assert!(with(json!({"as_sitesearch": ".edu", "as_qdr": "w"})).unwrap().ends_with("?as_sitesearch=.edu&as_qdr=w"));
    }

    #[test]
    fn a_search_needs_something_to_find() {
        assert!(with(json!({"as_eq": "x", "lr": "lang_ru"})).is_err() && with(json!({"as_q": " \n"})).is_err());
        assert!(address(&Value::Null).is_err());
    }

    #[test]
    fn choices_are_complete_and_distinct() {
        for (name, _, options) in choices() {
            let mut values: Vec<_> = options.iter().map(|(value, _)| value).collect();
            values.sort();
            values.dedup();
            assert_eq!(values.len(), options.len(), "{name}");
        }
        assert_eq!(choices()[0].2.len(), 47);
    }
}
