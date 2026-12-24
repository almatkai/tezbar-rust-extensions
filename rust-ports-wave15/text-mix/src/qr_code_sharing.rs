//! QR Code Sharing: the clipboard, or typed text, as large characters, a QR code or a barcode.
use crate::{barcode, picture::{self, Kind}, shared::{self, ACT, RUN, SEARCH}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// More than any QR code can hold.
const MAX_BYTES: usize = 8000;
/// Characters listed one below the other when the drawn view cannot show them.
const MAX_LISTED: usize = 100;

/// Width and height for a picture beside the list.
fn room(payload: &Value) -> (usize, usize) {
    match shared::preference(payload, "qrSize") {
        "small" => (340, 220),
        "large" => (430, 320),
        _ => (400, 290),
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Letter => "letter",
        Kind::Capital => "capital letter",
        Kind::Digit => "digit",
        Kind::Symbol => "symbol",
    }
}

/// Every character on its own line with what it is, for alphabets the drawn view lacks.
fn listed(text: &str) -> String {
    let count = text.chars().count();
    let lines: Vec<String> = text
        .chars()
        .take(MAX_LISTED)
        .enumerate()
        .map(|(place, c)| {
            let number = place + 1;
            match c {
                ' ' => format!("{number:>3}  space"),
                '\n' => format!("{number:>3}  line break"),
                '\t' => format!("{number:>3}  tab"),
                // A backtick could close the block this text stands in.
                '`' => format!("{number:>3}  backtick"),
                _ => format!("{number:>3}  {c}  {}", kind_name(Kind::of(c))),
            }
        })
        .collect();
    let mut out = format!("```\n{}\n```", lines.join("\n"));
    if count > MAX_LISTED {
        out.push_str(&format!("\n\nThe first {MAX_LISTED} of {count} characters."));
    }
    out
}

fn typing(text: &str, room: (usize, usize)) -> String {
    let Some((png, shown)) = picture::cells(text, room.0, room.1) else {
        return listed(text);
    };
    let mut out = picture::markdown("Text", &png);
    out.push_str("\n\nBlack: small letters. Brown: capitals. Orange: digits. Blue: signs and spaces.");
    let count = text.chars().count();
    if shown < count {
        out.push_str(&format!("\n\nThe first {shown} of {count} characters."));
    }
    out
}

fn bars(text: &str, room: (usize, usize)) -> Result<Vec<u8>, String> {
    let code = barcode::exact(text).map_err(|refused| refused.reason)?;
    let scale = (room.0 / code.layout().width).clamp(1, 4);
    picture::barcode(&code, scale, (room.1 / 2).max(110) / scale)
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    let text = ui::text(state, "text").to_owned();
    let room = room(payload);
    let mut view = View::default();
    let filled = !text.trim().is_empty();
    let rows = if filled {
        let copy = view.action("Copy Text", "copy", Value::Null);
        let picture = |made: Result<Vec<u8>, String>, alt: &str| match made {
            Ok(png) => (picture::markdown(alt, &png), true),
            Err(reason) => (format!("## Cannot be shown\n\n{}", ui::escape_markdown(&reason)), false),
        };
        let views = [
            ("text", "Text", (typing(&text, room), false)),
            ("qr", "QR Code", picture(picture::qr(&text, room.1), "QR code")),
            ("code128", "Barcode", picture(bars(&text, room), "Barcode")),
        ];
        views
            .into_iter()
            .map(|(id, title, (markdown, copies))| {
                let mut actions = vec![copy.clone()];
                if copies {
                    actions.insert(0, view.action("Copy Image", "image", id));
                }
                let mut row = ui::list_item(id, title, "", None, actions);
                row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
                row
            })
            .collect()
    } else if state["long"] == true {
        vec![ui::empty("List.EmptyView", "This text is too long to show", "No code can hold it. Type or paste a shorter one above.", &[])]
    } else {
        vec![ui::empty("List.EmptyView", "Nothing to show", "The clipboard has no text. Type or paste some above.", &[])]
    };
    let root = ui::node(
        "List",
        json!({
            "searchText": text,
            "searchBarPlaceholder": "Type something to show as a code",
            "filtering": false,
            "__hasServerSearch": true,
            "isShowingDetail": filled,
        }),
        rows,
    );
    view.finish(state, "Show Data", root)
}

/// A text that is too long is left out: a cut one would be shown and copied as if it were whole.
fn opened(text: &str) -> Value {
    let long = text.len() > MAX_BYTES;
    json!({"text": if long { String::new() } else { ui::bounded(text, MAX_BYTES) }, "long": long})
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            // Without a readable clipboard the user can still type.
            let text = shared::clipboard(ctx).await.unwrap_or_default().replace("\r\n", "\n");
            *state = opened(&text);
            Ok(draw(payload, state))
        }
        SEARCH => {
            *state = opened(ui::text(payload, "searchText"));
            Ok(draw(payload, state))
        }
        ACT => match ui::route(state, payload) {
            Some((verb, _)) if verb == "copy" => ui::copy_text(ctx, ui::text(state, "text"), "Text copied").await,
            Some((_, data)) => {
                let text = ui::text(state, "text");
                let png = if data == "qr" { picture::qr(text, 1024)? } else { bars(text, (1600, 900))? };
                shared::copy_picture(ctx, png).await?;
                Ok(ui::hud("Image copied"))
            }
            None => Ok(draw(payload, state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_alphabets_are_listed_by_character() {
        let text = typing("Пa7 `", (400, 290));
        for line in ["1  П  capital letter", "2  a  letter", "3  7  digit", "4  space", "5  backtick"] {
            assert!(text.contains(line), "{text}");
        }
        assert!(typing(&"я".repeat(300), (400, 290)).contains("first 100 of 300"));
    }

    #[test]
    fn a_long_text_says_how_much_is_shown() {
        assert!(typing(&"a".repeat(2000), (400, 290)).contains("of 2000 characters"));
        assert!(!typing("short", (400, 290)).contains("characters"));
    }

    #[test]
    fn a_barcode_keeps_outer_spaces_and_refuses_other_alphabets() {
        assert!(bars(" key ", (400, 290)).is_ok());
        assert!(bars("ключ", (400, 290)).unwrap_err().contains('к'));
        assert!(bars(&"k".repeat(81), (400, 290)).unwrap_err().contains("81"));
    }
}
