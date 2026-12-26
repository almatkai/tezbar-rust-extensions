//! Pinch SVG: spacing blocks on a grid of 8 or 5 pixels, and rectangles of any size, as SVG.
use crate::{
    kit::{self, text, After, App, Fault, View},
    number::{parse_int, write},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "grid";
const SCALE: [f64; 20] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 32.0, 64.0];
/// Fill and outline of the blocks, in turn.
const COLOURS: [(&str, &str); 5] =
    [("#FF000040", "#FF0000"), ("#00D6FF40", "#00D6FF"), ("#FF00D240", "#FF00D2"), ("#FFC70040", "#FFC700"), ("#3cff0040", "#3BFF00")];
/// The step of the scale that separates the blocks of "Copy All SVGs".
const SPACING: usize = 5;

/// One block. The text is what the original extension makes, to the last blank.
fn block(size: f64, padding: f64, (fill, outline): (&str, &str)) -> String {
    let whole = size + padding * 2.0;
    let font = if size <= 32.0 { size / 2.0 } else { (size / 4.0).max(16.0) };
    let line = if size <= 24.0 { 1 } else { 4 };
    let place = format!(r#"x="{0}" y="{0}" width="{1}" height="{1}""#, write(padding), write(size));
    format!(
        r#"
<svg xmlns="http://www.w3.org/2000/svg" width="{whole}" height="{whole}">
  <rect id="whiteBg" {place} fill="white"/>
  <rect {place} fill="{fill}" stroke="{outline}" stroke-width="{line}" />
  <text x="{x}" y="{y}" dominant-baseline="center" text-anchor="middle" font-family="arial" font-size="{font}" fill="black">{size}</text>
</svg>"#,
        whole = write(whole),
        x = write(whole * 0.5),
        y = write(whole * 0.5 + font * 0.5),
        font = write(font),
        size = write(size),
    )
}

/// The size of a block in pixels, and its colours.
fn step(base: f64, colourful: bool, index: usize) -> Option<(f64, (&'static str, &'static str))> {
    let colours = COLOURS.get(if colourful { index % COLOURS.len() } else { 0 })?;
    Some((base * SCALE.get(index)?, *colours))
}

/// The first whole number in quotes that follows `name`.
fn first_number(svg: &str, name: &str) -> Option<u32> {
    svg.split(name).skip(1).find_map(|rest| {
        let (value, _) = rest.split_once('"')?;
        value.bytes().all(|b| b.is_ascii_digit()).then(|| value.parse().ok())?
    })
}

/// All blocks beside each other. A block of 2.5 or 7.5 pixels counts as one pixel wide, because the
/// original finds no whole number before the width of its outline.
fn row_of_blocks(base: f64, colourful: bool) -> String {
    let gap = base * SCALE.get(SPACING).copied().unwrap_or_default();
    let (mut at, mut height, mut body) = (0.0, 0, String::new());
    for (size, colours) in (0..SCALE.len()).filter_map(|index| step(base, colourful, index)) {
        let svg = block(size, 0.0, colours);
        let inner = svg.split_once("<svg ").and_then(|(before, rest)| Some(format!("{before}{}", rest.split_once('>')?.1))).unwrap_or_default();
        body.push_str(&format!(r#"<g transform="translate({}, 0)">{}</g>"#, write(at), inner.replacen("</svg>", "", 1)));
        at += f64::from(first_number(&svg, "width=\"").unwrap_or_default()) + gap;
        height = height.max(first_number(&svg, "height=\"").unwrap_or_default());
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{height}">{body}</svg>"#, write(at))
}

fn rectangle(width: f64, height: f64) -> String {
    let (inner_width, inner_height) = (write(width - 4.0), write(height - 4.0));
    let (width, height) = (write(width), write(height));
    format!(
        r##"
        <svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" style="background-color: #ffffff">
          <rect x="2" y="2" width="{inner_width}" height="{inner_height}" fill="#FF000040" stroke="#FF0000" stroke-width="4" />
          <text x="50%" y="54%" dominant-baseline="middle" text-anchor="middle" font-family="Arial" font-size="14">{width} x {height}</text>
        </svg>
      "##
    )
}

fn base(screen: &Value) -> f64 {
    if screen["base"] == "5" { 5.0 } else { 8.0 }
}

struct Blocks;

impl App for Blocks {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"grid": true, "colourful": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["base"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()["base"].clone();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let sizes = ["8", "5"].map(|size| (size.to_owned(), format!("{size} Point Grid"))).to_vec();
        Some(kit::menu(view, "Base size of the grid", if base(screen) == 5.0 { "5" } else { "8" }, "base", &[("Grid Sizes", sizes)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (base, colourful) = (base(screen), screen["colourful"] == true);
        let all = view.action("Copy All SVGs", "all", Value::Null);
        kit::shortcut(view, &["cmd", "shift"], "c");
        let colours = view.action(if colourful { "Switch to Monocolored" } else { "Switch to Multicolored" }, "colours", Value::Null);
        kit::shortcut(view, &["cmd"], "t");
        let tiles = (0..SCALE.len()).filter_map(|index| {
            let (size, paint) = step(base, colourful, index)?;
            let name = format!("{}px", write(size));
            let content = json!({"value": kit::svg_uri(&block(size, size * 0.3, paint)), "tooltip": format!("Copy {name} Rectangle")});
            let ids = vec![view.action("Copy SVG", "one", json!(index)), all.clone(), colours.clone()];
            Some(kit::tile(&index.to_string(), &name, "", content, ids))
        });
        let tiles = tiles.collect();
        ("Copy SVG Spacing Increment".into(), ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Search sizes"}), tiles))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (base, colourful) = (base(screen), screen["colourful"] == true);
        match verb {
            "one" => {
                let (size, colours) = step(base, colourful, kit::count(&data)).ok_or("This block does not exist")?;
                kit::copy_text(ctx, &block(size, 0.0, colours)).await?;
                Ok(After::Said("SVG copied to clipboard!".into()))
            }
            "all" => {
                kit::copy_text(ctx, &row_of_blocks(base, colourful)).await?;
                Ok(After::Said("Combined SVG copied to clipboard!".into()))
            }
            "colours" => {
                screen["colourful"] = json!(!colourful);
                Ok(After::Redraw)
            }
            _ => {
                let chosen = if kit::chosen(payload) == "5" { "5" } else { "8" };
                sdk::update_store(ctx, STORE, move |store| {
                    *store = json!({"base": chosen});
                    Ok(())
                })
                .await?;
                screen["base"] = json!(chosen);
                Ok(After::Redraw)
            }
        }
    }
}

/// Copies the rectangle and leaves, like a command without a window.
async fn custom(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let typed = |name: &str| parse_int(text(&payload["argumentValues"], name));
    let (width, height) = (typed("width"), typed("height"));
    if width.is_nan() || height.is_nan() {
        return Err("Invalid Input: Width and Height must be numbers".into());
    }
    let svg = rectangle(width, height);
    kit::copy_text(ctx, &svg).await?;
    let said = "SVG copied to clipboard!";
    if ctx.pop_to_root(true).await.is_ok() {
        return Ok(sdk::no_view(said));
    }
    // An app without a way back to its start shows what was copied instead.
    let markdown = format!("# {said}\n\n![]({})\n\n```svg\n{}\n```", kit::svg_uri(&svg), svg.trim());
    Ok(View::default().finish(&mut json!({}), "SVG Rectangle", kit::detail(&markdown, vec![], vec![])))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("custom-rectangle", "extension:run-command") => custom(ctx, payload).await,
        ("custom-rectangle", _) => Ok(sdk::unchanged()),
        _ => kit::serve(&Blocks, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both texts were printed by the original's own function.
    #[test]
    fn blocks_equal_the_original() {
        let (size, colours) = step(5.0, true, 0).unwrap();
        assert_eq!(block(size, 0.0, colours), "\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2.5\" height=\"2.5\">\n  <rect id=\"whiteBg\" x=\"0\" y=\"0\" width=\"2.5\" height=\"2.5\" fill=\"white\"/>\n  <rect x=\"0\" y=\"0\" width=\"2.5\" height=\"2.5\" fill=\"#FF000040\" stroke=\"#FF0000\" stroke-width=\"1\" />\n  <text x=\"1.25\" y=\"1.875\" dominant-baseline=\"center\" text-anchor=\"middle\" font-family=\"arial\" font-size=\"1.25\" fill=\"black\">2.5</text>\n</svg>");
        let (size, colours) = step(5.0, true, 2).unwrap();
        assert_eq!(block(size, size * 0.3, colours), "\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"12\" height=\"12\">\n  <rect id=\"whiteBg\" x=\"2.25\" y=\"2.25\" width=\"7.5\" height=\"7.5\" fill=\"white\"/>\n  <rect x=\"2.25\" y=\"2.25\" width=\"7.5\" height=\"7.5\" fill=\"#FF00D240\" stroke=\"#FF00D2\" stroke-width=\"1\" />\n  <text x=\"6\" y=\"7.875\" dominant-baseline=\"center\" text-anchor=\"middle\" font-family=\"arial\" font-size=\"3.75\" fill=\"black\">7.5</text>\n</svg>");
    }

    #[test]
    fn the_row_counts_fractions_like_the_original() {
        let svg = |index| step(5.0, false, index).map(|(size, colours)| block(size, 0.0, colours)).unwrap();
        assert_eq!((first_number(&svg(0), "width=\""), first_number(&svg(0), "height=\"")), (Some(1), None));
        assert_eq!((first_number(&svg(1), "width=\""), first_number(&svg(1), "height=\"")), (Some(5), Some(5)));
        assert!(row_of_blocks(8.0, true).starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2512\" height=\"512\"><g transform=\"translate(0, 0)\">\n\n  <rect "));
        assert!(row_of_blocks(5.0, false).starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1562\" height=\"320\">"));
    }

    #[test]
    fn rectangles_may_be_smaller_than_their_outline() {
        let svg = rectangle(24.0, 2.0);
        assert!(svg.contains("width=\"24\" height=\"2\"") && svg.contains("width=\"20\" height=\"-2\"") && svg.ends_with("</svg>\n      "), "{svg}");
        assert!(rectangle(parse_int("1000000000000000000000000"), 5.0).contains(">1e+24 x 5<"));
    }

    #[test]
    fn unknown_steps_do_not_exist() {
        assert!(step(8.0, true, SCALE.len()).is_none() && step(8.0, true, usize::MAX).is_none());
    }
}
