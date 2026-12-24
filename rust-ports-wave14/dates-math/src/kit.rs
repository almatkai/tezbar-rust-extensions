//! Small helpers that several extensions of this lane share.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::NaiveDate;
use serde_json::{json, Value};
use std::path::PathBuf;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The main modifier of this platform's keyboard shortcuts.
pub const MAIN: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

/// Adds an action with a keyboard shortcut.
pub fn keyed(view: &mut View, title: &str, verb: &str, data: impl Into<Value>, keys: &[&str]) -> String {
    let id = view.action(title, verb, data);
    if let (Some(action), Some((key, modifiers))) = (view.actions.last_mut(), keys.split_last()) {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
    id
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": detail,
        "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

/// The user's home folder. Protocol tests replace it with a temporary one.
pub fn home() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    if let Some(home) = std::env::var_os("TEZBAR_W14_HOME") {
        return Some(home.into());
    }
    dirs::home_dir()
}

/// A folder of the user such as `Desktop`, wherever the system keeps it.
pub fn user_folder(name: &str) -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    if std::env::var_os("TEZBAR_W14_HOME").is_some() {
        return home().map(|home| home.join(name));
    }
    let known = match name {
        "Desktop" => dirs::desktop_dir(),
        "Downloads" => dirs::download_dir(),
        _ => None,
    };
    known.or_else(|| home().map(|home| home.join(name)))
}

pub fn svg_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// `value` with separators, for example `1,234.50`.
pub fn grouped(value: f64, decimals: usize, group: &str, decimal: &str) -> String {
    let plain = format!("{:.*}", decimals, value.abs());
    let (whole, fraction) = plain.split_once('.').unwrap_or((&plain, ""));
    let mut out = String::new();
    if value < 0.0 && plain.contains(|c: char| c.is_ascii_digit() && c != '0') {
        out.push('-');
    }
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push_str(group);
        }
        out.push(digit);
    }
    if !fraction.is_empty() {
        out.push_str(decimal);
        out.push_str(fraction);
    }
    out
}

/// Reads a positive number the way people write it: `1,234.50`, `1.234,50`, `$10 000`, `4,5%`.
/// One mark alone is a decimal mark, except `group` before exactly three digits.
pub fn amount(text: &str, group: Option<char>) -> Option<f64> {
    if text.len() > 100 {
        return None;
    }
    let text: String = text.chars().filter(|c| !c.is_whitespace() && !"'’_%$€£¥₹₽₩₪₫₴₸₺₦฿¢₿".contains(*c)).collect();
    let split = |whole: &str, mark: char| {
        let parts: Vec<&str> = whole.split(mark).collect();
        let good = parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
            && (1..=3).contains(&parts[0].len())
            && parts[1..].iter().all(|p| p.len() == 3);
        good.then(|| parts.concat())
    };
    let plain = match (text.rfind(','), text.rfind('.')) {
        (Some(comma), Some(dot)) => {
            let (mark, at) = if comma > dot { ('.', comma) } else { (',', dot) };
            format!("{}.{}", split(&text[..at], mark)?, &text[at + 1..])
        }
        _ => match group.filter(|g| text.contains(*g) && !text.starts_with('0')).and_then(|g| split(&text, g)) {
            Some(whole) => whole,
            None => text.replacen(',', ".", 1),
        },
    };
    let digits = plain.bytes().filter(u8::is_ascii_digit).count();
    let number = plain.bytes().all(|b| b.is_ascii_digit() || b == b'.') && digits > 0;
    number.then(|| plain.parse().ok()).flatten()
}

/// Three numbers separated by one kind of `/`, `-`, `.` or spaces, with their digit counts.
pub fn number_groups(text: &str) -> Option<Vec<(u32, usize)>> {
    let spaced: String = text.chars().map(|c| if matches!(c, '/' | '-' | '.') { ' ' } else { c }).collect();
    let parts: Vec<&str> = spaced.split_whitespace().collect();
    let separators = text.matches(['/', '-', '.']).count();
    if separators >= parts.len() && !parts.is_empty() {
        return None;
    }
    parts
        .into_iter()
        .map(|p| (p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse().ok().map(|n| (n, p.len()))).flatten())
        .collect()
}

/// Reads `24/12/2026` (day first) or `2026-12-24`, also with a time after an ISO date.
pub fn date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    let text = text.split_once('T').map_or(text, |(day, _)| day);
    match number_groups(text)?.as_slice() {
        [(y, 4), (m, _), (d, _)] | [(d, _), (m, _), (y, 4)] => NaiveDate::from_ymd_opt(i32::try_from(*y).ok()?, *m, *d),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_day_first_or_iso() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 24);
        for text in ["24/12/2026", " 24-12-2026 ", "24.12.2026", "2026-12-24", "2026-12-24T10:00:00Z", "24 12 2026"] {
            assert_eq!(date(text), day, "{text}");
        }
        for text in ["", "31/02/2026", "12/24/2026", "24/12/26", "завтра", "//", "1/2/3/2026", "🙂", "24/12/2026/"] {
            assert_eq!(date(text), None, "{text}");
        }
    }

    #[test]
    fn amounts_are_read() {
        for (text, group, expected) in [
            ("10,000", Some(','), 10_000.), ("10,000", None, 10.), ("10.000", Some('.'), 10_000.), ("10.5", Some('.'), 10.5), ("$1,234.50", Some(','), 1234.5),
            ("1.234.567,89 €", Some(','), 1_234_567.89), ("4,5%", None, 4.5), ("0,125", Some(','), 0.125), (".5", None, 0.5), ("7.", None, 7.),
            ("1 234’567", None, 1_234_567.), ("0", None, 0.),
        ] {
            assert_eq!(amount(text, group), Some(expected), "{text}");
        }
        for text in ["", ".", ",", "-5", "1e5", "1,2,3", "12,34.5", "1.2.3", "ten", "десять", "🙂", "1,234.5.6", "1.234,5,6", "inf", "NaN"] {
            assert_eq!(amount(text, Some(',')), None, "{text}");
        }
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(grouped(1234567.891, 2, ",", "."), "1,234,567.89");
        assert_eq!(grouped(-1234.5, 2, ".", ","), "-1.234,50");
        assert_eq!(grouped(-0.001, 2, ",", "."), "0.00");
        assert_eq!(grouped(999.0, 0, ",", "."), "999");
    }

    #[test]
    fn a_shortcut_belongs_to_its_action() {
        let mut view = View::default();
        keyed(&mut view, "Next", "next", Value::Null, &[MAIN, "]"]);
        assert_eq!(view.actions[0]["shortcut"], json!({"modifiers": [MAIN], "key": "]"}));
    }
}
