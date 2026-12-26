//! What becomes of a drawing: its colour, component code and PNG. The texts equal the original's.
use crate::files;
use std::{path::Path, process::Stdio, time::Duration};
use tempfile::TempPath;
use tezbar_port_kit::tool;

/// Images can only be made with a tool that comes with macOS, as in the original.
pub const PNG: bool = cfg!(target_os = "macos");

/// The text after a colour that may be replaced, from its closing quote on.
fn after_colour(value: &str) -> Option<&str> {
    let rest = match value.strip_prefix('#') {
        Some(hex) => {
            let (digits, rest) = hex.split_at_checked(6)?;
            digits.bytes().all(|b| b.is_ascii_hexdigit()).then_some(rest)?
        }
        None => value.strip_prefix("currentColor")?,
    };
    rest.starts_with('"').then_some(rest)
}

/// Gives every line and area that has a full colour the same one. "none" stays.
pub fn recolor(svg: &str, color: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(svg.len()), svg);
    while let Some((before, after)) = rest.split_once('"') {
        out.push_str(before);
        out.push('"');
        rest = after;
        if before.ends_with("stroke=") || before.ends_with("fill=") {
            if let Some(tail) = after_colour(after) {
                out.push_str(color);
                rest = tail;
            }
        }
    }
    out + rest
}

/// "a-cat-2b" as "ACat2b".
fn pascal(name: &str) -> String {
    let words = name.split(|c: char| matches!(c, '-' | '_') || c.is_whitespace());
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().collect::<String>() + &letters.as_str().to_lowercase()).unwrap_or_default()
    };
    words.map(word).collect()
}

pub fn jsx(svg: &str, name: &str, color: &str) -> String {
    let mut code = recolor(svg, color).replace("class=", "className=");
    for attribute in [
        "stroke-width", "stroke-linecap", "stroke-linejoin", "fill-rule", "clip-rule", "clip-path", "stroke-miterlimit",
        "stroke-dasharray", "stroke-dashoffset", "fill-opacity", "stroke-opacity",
    ] {
        let (first, second) = attribute.split_once('-').unwrap_or_default();
        let name = pascal(second);
        code = code.replace(&format!("{attribute}="), &format!("{first}{name}="));
    }
    let (code, name) = (code.replacen("<svg", "<svg {...props}", 1), pascal(name));
    format!("const {name}Icon = (props) => (\n  {code}\n);\n\nexport default {name}Icon;")
}

pub fn vue(svg: &str, name: &str, color: &str) -> String {
    let (code, name) = (recolor(svg, color).replacen("<svg", "<svg v-bind=\"$attrs\"", 1), pascal(name));
    format!("<template>\n  {code}\n</template>\n\n<script>\nexport default {{\n  name: '{name}Icon',\n  inheritAttrs: false\n}}\n</script>")
}

pub fn svelte(svg: &str, color: &str) -> String {
    let code = recolor(svg, color).replacen("<svg", "<svg {...$restProps} width={size} height={size}", 1);
    format!("<script>\n  export let size = 24;\n  export let color = \"currentColor\";\n</script>\n\n{code}")
}

/// Equal for two drawings that look the same in one colour.
pub fn fingerprint(svg: &str) -> String {
    recolor(svg, "#000000").split_whitespace().collect::<Vec<_>>().join(" ").replace("> <", "><")
}

/// The drawing with a width and height of 256.
fn enlarged(svg: &str) -> String {
    let Some((before, rest)) = svg.split_once("<svg") else { return svg.into() };
    let Some((tag, inside)) = rest.split_once('>') else { return svg.into() };
    let mut tag = tag.to_owned();
    for name in [" width=\"", " height=\""] {
        let old = tag.split_once(name).and_then(|(start, rest)| Some((start.to_owned(), rest.split_once('"')?.1.to_owned())));
        tag = match old {
            Some((start, end)) => format!("{start}{name}256\"{end}"),
            None => format!("{name}256\"{tag}"),
        };
    }
    format!("{before}<svg{tag}>{inside}")
}

/// The drawing as a PNG, 256 pixels wide. The file disappears with the answer.
pub async fn png(folder: &Path, svg: &str) -> Result<TempPath, String> {
    let (folder, svg) = (folder.to_owned(), enlarged(svg));
    let made = files::blocking(move || {
        std::fs::create_dir_all(&folder).map_err(|error| format!("The folder cannot be used: {error}"))?;
        let (drawing, image) = (files::temporary(&folder, ".svg")?, files::temporary(&folder, ".png")?);
        std::fs::write(&drawing, svg).map_err(|error| format!("Could not save the drawing: {error}"))?;
        Ok((drawing, image))
    });
    let (drawing, image) = made.await?;
    let mut command = tokio::process::Command::new(tool::system("/usr/bin/sips"));
    command.args(["-s", "format", "png"]).arg(&drawing).arg("--out").arg(&image);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(15), command.status()).await;
    let status = status.map_err(|_| "macOS took too long to make the image")?;
    let good = status.map_err(|error| format!("The image tool of macOS could not be started: {error}"))?.success();
    if !good || !std::fs::metadata(&image).is_ok_and(|file| file.len() > 0) {
        return Err("macOS could not make an image of this icon".into());
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_colours_are_replaced() {
        let svg = r##"<svg fill="none" stroke="currentColor"><path stroke="#141B34" fill="#141b34"/><path stroke="#fff" fill="red" stroke-width="1.5"/></svg>"##;
        let expected = r##"<svg fill="none" stroke="#FF3B30"><path stroke="#FF3B30" fill="#FF3B30"/><path stroke="#fff" fill="red" stroke-width="1.5"/></svg>"##;
        assert_eq!(recolor(svg, "#FF3B30"), expected);
        for odd in ["", "<svg stroke=\"", "stroke=\"#12345ж\"", "fill=\"#123456", "\"\"\""] {
            assert_eq!(recolor(odd, "#000000"), odd);
        }
    }

    #[test]
    fn names_of_components() {
        for (name, expected) in [("a-cat-2b", "ACat2b"), ("abacus-stroke-rounded", "AbacusStrokeRounded"), ("ai_BOOK  x", "AiBookX"), ("", "")] {
            assert_eq!(pascal(name), expected);
        }
    }

    /// Printed by the original's own functions.
    #[test]
    fn components_equal_the_original() {
        let svg = r#"<svg class="a" stroke-width="2" stroke-linecap="round"><path clip-path="url(#a)" stroke="currentColor"/></svg>"#;
        assert_eq!(
            jsx(svg, "a-cat-2b", "#FFFFFF"),
            "const ACat2bIcon = (props) => (\n  <svg {...props} className=\"a\" strokeWidth=\"2\" strokeLinecap=\"round\"><path clipPath=\"url(#a)\" stroke=\"#FFFFFF\"/></svg>\n);\n\nexport default ACat2bIcon;"
        );
        assert!(vue(svg, "a-cat-2b", "#FFFFFF").starts_with("<template>\n  <svg v-bind=\"$attrs\" class=\"a\""));
        assert!(svelte(svg, "#FFFFFF").contains("</script>\n\n<svg {...$restProps} width={size} height={size} class=\"a\""));
    }

    #[test]
    fn images_have_a_size() {
        assert_eq!(enlarged("<svg stroke-width=\"2\" width=\"24\" height=\"24\"><path/></svg>"), "<svg stroke-width=\"2\" width=\"256\" height=\"256\"><path/></svg>");
        assert_eq!(enlarged("<svg viewBox=\"0 0 1 1\"></svg>"), "<svg height=\"256\" width=\"256\" viewBox=\"0 0 1 1\"></svg>");
        assert_eq!(fingerprint("<svg fill=\"#123456\">\n  <a/>  </svg>\n"), "<svg fill=\"#000000\"><a/></svg>");
    }
}
