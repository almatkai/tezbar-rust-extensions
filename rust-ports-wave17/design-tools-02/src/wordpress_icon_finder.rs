//! WordPress Icon Finder: the icons of the WordPress editor, copied as SVG.
//!
//! The drawings are GPL, so they are not part of this package: they are fetched from the file the
//! original extension uses, which is a TypeScript module with one large literal.
use crate::{
    files::{self, Public},
    kit::{self, text, After, App, Fault, View, INK, UPSTREAM},
};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// Reads the plain literals of JavaScript: lists, objects, texts and numbers. Nothing is run.
struct Literal<'a>(&'a str);

impl Literal<'_> {
    fn take(&mut self, sign: char) -> bool {
        let rest = self.0.trim_start();
        let found = rest.strip_prefix(sign);
        self.0 = found.unwrap_or(rest);
        found.is_some()
    }

    fn quoted(&mut self, quote: char) -> Option<String> {
        let (mut out, mut letters) = (String::new(), self.0.char_indices());
        while let Some((at, letter)) = letters.next() {
            match letter {
                '\\' => out.push(letters.next()?.1),
                _ if letter == quote => {
                    self.0 = self.0.get(at + letter.len_utf8()..)?;
                    return Some(out);
                }
                _ => out.push(letter),
            }
        }
        None
    }

    /// The letters up to the first one that `inside` refuses.
    fn word(&mut self, inside: impl Fn(char) -> bool) -> Option<String> {
        let rest = self.0.trim_start();
        let (word, rest) = rest.split_at_checked(rest.find(|c| !inside(c)).unwrap_or(rest.len()))?;
        self.0 = rest;
        (!word.is_empty()).then(|| word.to_owned())
    }

    fn any_quoted(&mut self) -> Option<Option<String>> {
        ['"', '\''].into_iter().find(|quote| self.take(*quote)).map(|quote| self.quoted(quote))
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth == 0 {
            return None;
        }
        if self.take('[') {
            let mut items = vec![];
            while !self.take(']') {
                items.push(self.value(depth - 1)?);
                if !self.take(',') {
                    return self.take(']').then_some(Value::Array(items));
                }
            }
            return Some(Value::Array(items));
        }
        if self.take('{') {
            let mut fields = Map::new();
            while !self.take('}') {
                let name = match self.any_quoted() {
                    Some(name) => name?,
                    None => self.word(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))?,
                };
                if !self.take(':') {
                    return None;
                }
                fields.insert(name, self.value(depth - 1)?);
                if !self.take(',') {
                    return self.take('}').then_some(Value::Object(fields));
                }
            }
            return Some(Value::Object(fields));
        }
        if let Some(text) = self.any_quoted() {
            return text.map(Value::String);
        }
        let number = self.word(|c| c.is_ascii_digit() || matches!(c, '-' | '.'))?;
        serde_json::from_str(&number).ok().filter(Value::is_number)
    }
}

fn parse(module: &str) -> Vec<Value> {
    let whole = |icon: &Value| {
        let sizes = ["minWidth", "minHeight", "width", "height"];
        !text(icon, "name").is_empty() && text(icon, "path").starts_with('<') && sizes.iter().all(|size| icon[*size].is_number())
    };
    let list = module.split_once("iconsData").and_then(|(_, rest)| rest.split_once('=')).and_then(|(_, rest)| Literal(rest).value(5));
    match list {
        Some(Value::Array(icons)) => icons.into_iter().filter(whole).collect(),
        _ => vec![],
    }
}

/// The drawing, exactly as the original copies it. `ink` is the colour of the shapes; copies leave it
/// empty.
fn drawing(icon: &Value, ink: &str) -> String {
    let [min_width, min_height, width, height] = ["minWidth", "minHeight", "width", "height"].map(|name| kit::show(&icon[name]));
    let (id, path) = (text(icon, "name").replace('-', " "), text(icon, "path"));
    format!(
        r#"<svg id="{id}" xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" fill="{ink}" viewBox="{min_width} {min_height} {width} {height}" stroke-width="0.8">{path}</svg>"#
    )
}

struct Finder;

impl App for Finder {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"grid": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let source = Public {
            name: "icons.ts".into(),
            url: format!("{UPSTREAM}/wordpress-icon-finder/src/icons.ts"),
            limit: 1 << 20,
            good: |module| !parse(module).is_empty(),
        };
        screen["icons"] = Value::Array(parse(&files::public(&ctx.paths.data_dir, &source).await?));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let tiles = kit::array(&screen["icons"]).iter().enumerate().map(|(index, icon)| {
            let name = text(icon, "name").replace('-', " ");
            let words: Vec<String> = kit::array(&icon["keywords"]).iter().map(kit::show).collect();
            let picture = kit::themed(&drawing(icon, INK[0]), &drawing(icon, INK[1]), &name);
            let ids = vec![view.action("Copy Icon", "copy-icon", json!(index))];
            let mut tile = kit::tile(&index.to_string(), &name, &words.join(", "), picture, ids);
            tile["props"]["keywords"] = json!(words);
            tile
        });
        let tiles = tiles.collect();
        ("WordPress Icons".into(), ui::node("Grid", json!({"columns": 5, "inset": "large", "searchBarPlaceholder": "Filter icons by name..."}), tiles))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let icon = kit::array(&screen["icons"]).get(kit::count(&data)).ok_or("This icon is not in the list any more")?;
        kit::copy_text(ctx, &drawing(icon, "")).await?;
        Ok(After::Said(format!("{} was copied to your clipboard", text(icon, "name"))))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Finder, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULE: &str = r#"import x from "y";
export const iconsData = [
  { name: "add-card", path: '<path d="M1 1" />', keywords: ["card", "add",], minWidth: 0, minHeight: -2, width: 24, height: 24, },
  { name: "it's", path: '<path d="M2 \'2" />', keywords: [], minWidth: 0, minHeight: 0, width: 16, height: 16 },
];"#;

    #[test]
    fn the_module_is_read_without_running_it() {
        let icons = parse(MODULE);
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0]["keywords"], json!(["card", "add"]));
        assert_eq!(text(&icons[1], "path"), "<path d=\"M2 '2\" />");
        assert_eq!(
            drawing(&icons[0], ""),
            r#"<svg id="add card" xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="" viewBox="0 -2 24 24" stroke-width="0.8"><path d="M1 1" /></svg>"#
        );
    }

    #[test]
    fn anything_else_is_refused() {
        for broken in ["", "iconsData = ", "iconsData = [{name: run()}]", "iconsData = [{name: 'a'", "iconsData = 'x", "iconsData = [{name: \"a\"}]", "<h1>404</h1>", "iconsData = [\"\\"] {
            assert!(parse(broken).is_empty(), "{broken}");
        }
        assert!(parse(&format!("iconsData = {}", "[".repeat(100_000))).is_empty());
        for end in 0..MODULE.len() {
            parse(MODULE.get(..end).unwrap_or_default());
        }
    }
}
