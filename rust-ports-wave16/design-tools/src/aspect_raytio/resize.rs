//! Resize From Dimensions: the ratio of a size, and the same shape with another width or height.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Resize From Dimensions";
type Size = (f64, f64);

fn positive(text: &str, what: &str) -> Result<f64, String> {
    match shared::decimal(text) {
        Some(number) if number > 0.0 => Ok(number),
        Some(_) => Err(format!("{what} must be greater than zero")),
        None => Err(format!("{what} must be a number, such as 1000 or 600.25")),
    }
}

/// Splits `1000x800`, `1000 × 800` or `1000 800`, and what follows it.
fn split(text: &str) -> Option<(&str, &str, &str)> {
    let digits = |text: &str| text.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(text.len());
    let (width, rest) = text.split_at(digits(text));
    let between = rest.trim_start();
    // The Cyrillic letter looks the same and is typed by mistake.
    let after = between.strip_prefix(['x', 'X', '×', 'х', 'Х']).map(str::trim_start);
    let after = after.or_else(|| (between.len() < rest.len()).then_some(between))?;
    let (height, tail) = after.split_at(digits(after));
    let separate = tail.is_empty() || tail.starts_with(char::is_whitespace);
    (!width.is_empty() && !height.is_empty() && separate).then_some((width, height, tail.trim()))
}

fn dimensions(text: &str) -> Result<(Size, &str), String> {
    let (width, height, tail) = split(text.trim()).ok_or("Use a width and a height, such as 1000x800")?;
    Ok(((positive(width, "Width")?, positive(height, "Height")?), tail))
}

struct Query {
    original: Result<Size, String>,
    new_size: Option<Result<f64, String>>,
}

/// The search field holds the new size. It can also replace the original, or hold both.
fn read(argument: &str, typed: &str) -> Query {
    let typed = typed.trim();
    let new_size = |text: &str| (!text.is_empty()).then(|| positive(text, "New size"));
    if split(typed).is_some() {
        return match dimensions(typed) {
            Ok((size, tail)) => Query { original: Ok(size), new_size: new_size(tail) },
            Err(reason) => Query { original: Err(reason), new_size: None },
        };
    }
    let original = dimensions(argument).and_then(|(size, tail)| match tail {
        "" => Ok(size),
        _ => Err("Use only a width and a height, such as 1000x800".into()),
    });
    Query { original, new_size: new_size(typed) }
}

fn whole((width, height): Size) -> bool {
    width.fract() == 0.0 && height.fract() == 0.0
}

/// The simplest whole numbers with the same proportion.
fn ratio((width, height): Size) -> String {
    let scale = if whole((width, height)) { 1.0 } else { 10_000.0 };
    let (wide, high) = ((width * scale).round() as u64, (height * scale).round() as u64);
    if wide == 0 || high == 0 {
        return format!("{width}:{height}");
    }
    let (mut a, mut b) = (wide, high);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    format!("{}:{}", wide / a, high / a)
}

fn text((width, height): Size) -> String {
    format!("{}×{}", shared::short(width, 4), shared::short(height, 4))
}

/// Whole pixels stay whole; otherwise two decimals. A side never becomes zero.
fn resized(original: Size, size: f64) -> [(&'static str, Size, bool); 2] {
    let places = if whole(original) && size.fract() == 0.0 { 0 } else { 2 };
    let unit = 10f64.powi(places);
    let round = |value: f64| ((value * unit).round() / unit).max(1.0 / unit);
    let side = round(size);
    let (width, height) = (side * original.0 / original.1, side * original.1 / original.0);
    let changed = |exact: f64| side != size || (round(exact) - exact).abs() > 1e-9;
    [
        ("New Width", (side, round(height)), changed(height)),
        ("New Height", (round(width), side), changed(width)),
    ]
}

fn show(state: &mut Value) -> Value {
    let top = shared::top(state);
    let query = read(ui::text(top, "original"), ui::text(top, "q"));
    let mut view = ui::View::default();
    let props = shared::searchable(state, "New size, such as 1000, or 1200x900 600");
    let children = match (query.original, query.new_size) {
        (Err(reason), _) => {
            let hint = format!("{reason}. Type it in the search field, for example 1000x800 500");
            vec![ui::empty("List.EmptyView", "The original size is not valid", &hint, &[])]
        }
        (Ok(original), Some(Ok(size))) => {
            let ratio = ratio(original);
            let rows = resized(original, size).into_iter().map(|(label, result, rounded)| {
                let (full, width, height) = (text(result), shared::short(result.0, 2), shared::short(result.1, 2));
                let actions = vec![
                    view.action(&format!("Copy Full: {full}"), "copy", full.as_str()),
                    view.action(&format!("Paste Full: {full}"), "paste", full.as_str()),
                    view.action(&format!("Copy Width: {width}"), "copy", width.as_str()),
                    view.action(&format!("Copy Height: {height}"), "copy", height.as_str()),
                    view.action(&format!("Copy Ratio: {ratio}"), "copy", ratio.as_str()),
                ];
                ui::list_item(label, &full, label, rounded.then_some("Rounded"), actions)
            });
            let rows = rows.collect();
            vec![ui::section(&format!("Ratio {ratio}, original {}", text(original)), rows)]
        }
        (Ok(original), other) => {
            let hint = other.and_then(Result::err).unwrap_or_else(|| "Type a new size to resize".into());
            let ratio = ratio(original);
            let actions = vec![
                view.action(&format!("Copy Ratio: {ratio}"), "copy", ratio.as_str()),
                view.action(&format!("Paste Ratio: {ratio}"), "paste", ratio.as_str()),
            ];
            vec![ui::list_item("ratio", &ratio, &text(original), Some(&hint), actions)]
        }
    };
    shared::finish(view, state, TITLE, ui::node("List", props, children))
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let argument = |name: &str| ui::clean_line(ui::text(&payload["argumentValues"], name), 200);
    let first = json!({"original": argument("original"), "q": argument("newSize")});
    if let Step::Done(reply) = shared::step(ctx, op, payload, state, first).await? {
        return Ok(reply);
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_with_any_separator() {
        for good in ["1000x800", "1000 X 800", "1000×800", "1000 800", " 1000х800 "] {
            assert_eq!(dimensions(good), Ok(((1000.0, 800.0), "")), "{good}");
        }
        assert_eq!(dimensions("16,5x9 40"), Ok(((16.5, 9.0), "40")));
        for bad in ["", "1000", "1000x", "x800", "1000x800px", "1000-800", "🎨x🎨", "0x5"] {
            assert!(dimensions(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_search_field_can_replace_the_original() {
        let query = read("1000x800", "500");
        assert_eq!((query.original, query.new_size), (Ok((1000.0, 800.0)), Some(Ok(500.0))));
        let query = read("1000x800", "1200x900 600");
        assert_eq!((query.original, query.new_size), (Ok((1200.0, 900.0)), Some(Ok(600.0))));
        let query = read("wrong", "1200x900");
        assert_eq!((query.original, query.new_size), (Ok((1200.0, 900.0)), None));
        assert!(read("1000x800", "ой").new_size.unwrap().is_err() && read("", "").original.is_err());
        assert!(read("1000x800 5", "").original.is_err());
    }

    #[test]
    fn ratios_are_reduced() {
        assert_eq!([ratio((1920.0, 1080.0)), ratio((16.5, 9.0)), ratio((7.0, 7.0))], ["16:9", "11:6", "1:1"]);
        assert_eq!(ratio((1e12, 1e12)), "1:1");
    }

    #[test]
    fn whole_pixels_stay_whole() {
        assert_eq!(resized((1000.0, 800.0), 500.0), [("New Width", (500.0, 400.0), false), ("New Height", (625.0, 500.0), false)]);
        let [wide, high] = resized((1920.0, 1080.0), 1000.0);
        assert_eq!((wide.1, wide.2, high.1), ((1000.0, 563.0), true, (1778.0, 1000.0)));
        assert_eq!(resized((1000.0, 1.0), 1.0)[0].1, (1.0, 1.0));
        assert_eq!(resized((16.5, 9.0), 10.0)[0].1, (10.0, 5.45));
    }
}
