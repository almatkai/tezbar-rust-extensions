//! Text Decorator: letters and digits from other Unicode blocks that look like fonts, and back.
//! Every font is a run of characters in the order of the alphabet, so only its start is kept.
use crate::shared::{self, Draw, Step};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::OnceLock, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Decorate Text with Font";
const NO_TEXT: &str = "Select some text in any app, or copy it, and try again";
/// More than this is not something to paste into a post.
const LONGEST: usize = 200_000;

struct Font {
    id: &'static str,
    title: &'static str,
    /// Code points of `A`, `a` and `0`. Zero where the font has no such characters.
    starts: [u32; 3],
}

const fn font(id: &'static str, title: &'static str, starts: [u32; 3]) -> Font {
    Font { id, title, starts }
}

const FONTS: [Font; 19] = [
    font("bold_serif", "Bold serif", [0x1D400, 0x1D41A, 0x1D7CE]),
    font("italic_serif", "Italic serif", [0x1D434, 0x1D44E, 0]),
    font("bold_italic_serif", "Bold italic serif", [0x1D468, 0x1D482, 0]),
    font("script", "Script", [0x1D49C, 0x1D4B6, 0]),
    font("bold_script", "Bold script", [0x1D4D0, 0x1D4EA, 0]),
    font("fraktur", "Fraktur", [0x1D504, 0x1D51E, 0]),
    font("bold_fraktur", "Bold fraktur", [0x1D56C, 0x1D586, 0]),
    font("double_struck", "Double struck", [0x1D538, 0x1D552, 0x1D7D8]),
    font("sans_serif", "Sans serif", [0x1D5A0, 0x1D5BA, 0x1D7E2]),
    font("bold_sans_serif", "Bold sans serif", [0x1D5D4, 0x1D5EE, 0x1D7EC]),
    font("italic_sans_serif", "Italic sans serif", [0x1D608, 0x1D622, 0]),
    font("bold_italic_sans_serif", "Bold italic sans serif", [0x1D63C, 0x1D656, 0]),
    font("monospace", "Monospace", [0x1D670, 0x1D68A, 0x1D7F6]),
    font("regional_indicator", "Regional indicator", [0x1F1E6, 0, 0]),
    font("circle", "Circle", [0x24B6, 0x24D0, 0x245F]),
    font("black_circle", "Black circle", [0x1F150, 0, 0]),
    font("square", "Square", [0x1F130, 0, 0]),
    font("parenthesized", "Parenthesized", [0x1F110, 0x249C, 0]),
    font("fullwidth", "Fullwidth", [0xFF21, 0xFF41, 0xFF10]),
];

/// Characters that Unicode had before the rest of their font, at their older place.
const MOVED: [(u32, u32); 24] = [
    (0x1D455, 0x210E),
    (0x1D49D, 0x212C),
    (0x1D4A0, 0x2130),
    (0x1D4A1, 0x2131),
    (0x1D4A3, 0x210B),
    (0x1D4A4, 0x2110),
    (0x1D4A7, 0x2112),
    (0x1D4A8, 0x2133),
    (0x1D4AD, 0x211B),
    (0x1D4BA, 0x212F),
    (0x1D4BC, 0x210A),
    (0x1D4C4, 0x2134),
    (0x1D506, 0x212D),
    (0x1D50B, 0x210C),
    (0x1D50C, 0x2111),
    (0x1D515, 0x211C),
    (0x1D51D, 0x2128),
    (0x1D53A, 0x2102),
    (0x1D53F, 0x210D),
    (0x1D545, 0x2115),
    (0x1D547, 0x2119),
    (0x1D548, 0x211A),
    (0x1D549, 0x211D),
    (0x1D551, 0x2124),
];

fn find(id: &str) -> Option<&'static Font> {
    FONTS.iter().find(|font| font.id == id)
}

impl Font {
    fn letter(&self, c: char) -> Option<char> {
        let (start, first) = match c {
            'A'..='Z' => (self.starts[0], 'A'),
            'a'..='z' => (self.starts[1], 'a'),
            '0'..='9' => (self.starts[2], '0'),
            _ => return None,
        };
        if start == 0 {
            return None;
        }
        let code = start + (u32::from(c) - u32::from(first));
        // The circled zero is apart from the other circled digits.
        let code = if code == 0x245F { 0x24EA } else { code };
        let moved = MOVED.iter().find(|(from, _)| *from == code).map_or(code, |(_, to)| *to);
        char::from_u32(moved)
    }

    /// With `fallback`, a small letter that the font lacks becomes a capital one.
    fn decorate(&self, text: &str, fallback: bool) -> String {
        let one = |c: char| {
            let capital = || self.letter(c.to_ascii_uppercase()).filter(|_| fallback);
            self.letter(c).or_else(capital).unwrap_or(c)
        };
        text.chars().map(one).collect()
    }
}

fn undecorate(text: &str) -> String {
    static PLAIN: OnceLock<HashMap<char, char>> = OnceLock::new();
    let plain = PLAIN.get_or_init(|| {
        let all = ('A'..='Z').chain('a'..='z').chain('0'..='9');
        all.flat_map(|c| FONTS.iter().filter_map(move |font| Some((font.letter(c)?, c)))).collect()
    });
    text.chars().map(|c| *plain.get(&c).unwrap_or(&c)).collect()
}

fn fallback(payload: &Value) -> bool {
    payload["preferences"]["fontFallback"] != false
}

/// Selected text, or else the clipboard.
async fn input(ctx: &ExtensionContext) -> Result<String, String> {
    let mut text = shared::selection(ctx).await;
    if text.trim().is_empty() {
        text = shared::clipboard(ctx).await;
    }
    if text.len() > LONGEST {
        return Err("This text is too long to decorate".into());
    }
    Ok(text)
}

fn excerpt(text: &str) -> String {
    let line = ui::clean_line(text, 2000);
    let short: String = line.chars().take(40).collect();
    if short.len() < line.len() { format!("{short}…") } else { short }
}

/// Pastes or copies the result, as the setting says.
async fn deliver(ctx: &ExtensionContext, payload: &Value, text: &str) -> Result<String, String> {
    if ui::text(&payload["preferences"], "actionAfterDecoration") == "Copy" {
        ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard")?;
        return Ok(format!("Copied {}", excerpt(text)));
    }
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the active app")?;
    Ok(format!("Pasted {}", excerpt(text)))
}

/// Changes the selected text of the app behind this window.
async fn in_place(ctx: &ExtensionContext, payload: &Value, change: impl Fn(&str) -> String) -> CoreResult {
    // That app needs the focus to give its selection.
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let work = async {
        let text = input(ctx).await?;
        if text.trim().is_empty() {
            return Err(NO_TEXT.to_owned());
        }
        deliver(ctx, payload, &change(&text)).await
    };
    match work.await {
        Ok(done) => Ok(sdk::no_view(&done)),
        Err(reason) => {
            let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
            Err(reason)
        }
    }
}

async fn decorate_command(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let chosen = ui::text(&payload["argumentValues"], "font").to_owned();
    let id = if chosen.is_empty() { shared::recall(ctx, "font").await } else { chosen };
    match find(&id) {
        Some(font) => {
            shared::remember(ctx, "font", font.id).await;
            in_place(ctx, payload, |text| font.decorate(text, fallback(payload))).await
        }
        None => {
            // No font was ever chosen, so the list of fonts opens.
            ctx.host("host.window.launchCommand", json!({"commandName": "decorate-text-with-font"})).await?;
            Ok(sdk::no_view("Choose a font"))
        }
    }
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, draw: Draw) -> Value {
    let preferences = &payload["preferences"];
    let as_list = ui::text(preferences, "itemLayout") == "List";
    let detail = shared::recall(ctx, "detail").await != "hidden";
    let text = ui::text(shared::top(state), "text");
    let query = ui::text(shared::top(state), "q");
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    for font in FONTS.iter().filter(|font| shared::has_words(&font.title.to_lowercase(), query)) {
        let mut actions = vec![view.action("Decorate Text", "decorate", font.id)];
        if as_list {
            actions.push(view.action("Toggle Details", "detail", !detail));
        }
        actions.push(view.action("Open Settings", "settings", Value::Null));
        let sample = font.decorate(font.title, fallback(payload));
        let result = font.decorate(text, fallback(payload));
        rows.push(if as_list {
            let mut row = ui::list_item(font.id, font.title, "", Some(&sample), actions);
            if detail {
                let cut = ui::bounded(&result, 8000);
                let markdown = if cut.trim().is_empty() { NO_TEXT.to_owned() } else { ui::escape_markdown(&cut) };
                row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
            }
            row
        } else {
            let under = if text.trim().is_empty() { sample } else { excerpt(&result) };
            // Written as text, because the app draws no text inside a picture.
            shared::tile(font.id, font.title, &under, json!(font.decorate("Aa", true)), actions)
        });
    }
    let mut props = shared::searchable(state, "Search fonts");
    let kind = if as_list {
        props["isShowingDetail"] = json!(detail && !rows.is_empty());
        "List"
    } else {
        props["columns"] = json!(ui::text(preferences, "columns").parse::<u64>().unwrap_or(7).clamp(1, 8));
        "Grid"
    };
    let children = if rows.is_empty() {
        vec![ui::empty(&format!("{kind}.EmptyView"), "No fonts found", "Try another word", &[])]
    } else {
        let heading = if text.trim().is_empty() { NO_TEXT.to_owned() } else { excerpt(text) };
        vec![ui::node(&format!("{kind}.Section"), json!({"title": heading}), rows)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node(kind, props, children)), None)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if command != "decorate-text-with-font" {
        return match (op, command) {
            ("extension:run-command", "undecorate-text") => in_place(ctx, payload, undecorate).await,
            ("extension:run-command", _) => decorate_command(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    let first = match op {
        "extension:run-command" => json!({"text": input(ctx).await?}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) if verb == "detail" => {
            shared::remember(ctx, "detail", if data == true { "shown" } else { "hidden" }).await;
            Draw::default()
        }
        Step::Act(verb, data) if verb == "decorate" => {
            let font = data.as_str().and_then(find).ok_or("This font does not exist")?;
            let text = ui::text(shared::top(state), "text");
            if text.trim().is_empty() {
                return Err(NO_TEXT.into());
            }
            let done = deliver(ctx, payload, &font.decorate(text, fallback(payload))).await?;
            // "Decorate Text" uses this font from now on.
            shared::remember(ctx, "font", font.id).await;
            return Ok(ui::hud(&done));
        }
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, payload, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(id: &str, text: &str) -> String {
        find(id).unwrap().decorate(text, true)
    }

    #[test]
    fn letters_move_to_the_font() {
        assert_eq!(with("bold_serif", "Az 09!"), "𝐀𝐳 𝟎𝟗!");
        assert_eq!(with("script", "BeRg"), "ℬℯℛℊ");
        assert_eq!(with("fraktur", "CHIRZ"), "ℭℌℑℜℨ");
        assert_eq!(with("double_struck", "CHNPQRZ1"), "ℂℍℕℙℚℝℤ𝟙");
        assert_eq!(with("italic_serif", "h1"), "ℎ1");
        assert_eq!(with("circle", "Aa019"), "Ⓐⓐ⓪①⑨");
        assert_eq!(with("fullwidth", "Ok7"), "Ｏｋ７");
        assert_eq!(with("parenthesized", "a"), "⒜");
        assert_eq!(with("bold_sans_serif", "Привет, ñ 🎨"), "Привет, ñ 🎨");
    }

    #[test]
    fn capitals_replace_missing_small_letters_only_with_fallback() {
        let square = find("square").unwrap();
        assert_eq!((square.decorate("aB", true), square.decorate("aB", false)), ("🄰🄱".into(), "a🄱".into()));
    }

    #[test]
    fn every_font_can_be_undone() {
        let text = "The Quick Brown Fox 0123456789";
        for font in &FONTS {
            let decorated = font.decorate(text, false);
            assert_ne!(decorated, text, "{}", font.id);
            assert_eq!(undecorate(&decorated), text, "{}", font.id);
        }
        assert_eq!(undecorate("Привет 🎨"), "Привет 🎨");
    }

    #[test]
    fn long_text_is_shortened_for_notices() {
        assert_eq!(excerpt("one\ntwo"), "one two");
        assert_eq!(excerpt(&"𝐀".repeat(100)).chars().count(), 41);
    }
}
