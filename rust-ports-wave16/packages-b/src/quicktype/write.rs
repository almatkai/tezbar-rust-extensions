//! What the writers of all languages share: type names, quoted keys and texts with gaps.
use super::model::{snake, words, Field, Model, Type};

/// How a language spells the types. `$` stands for the type inside.
pub struct Names {
    pub any: &'static str,
    pub bool: &'static str,
    pub int: &'static str,
    pub double: &'static str,
    pub text: &'static str,
    pub list: &'static str,
    pub map: &'static str,
    pub opt: &'static str,
    /// Before, between and after the types of a union. Without it a union is `any`.
    pub union: Option<(&'static str, &'static str, &'static str)>,
    /// Unions of classes cannot be told apart when reading, so they are `any`.
    pub plain_unions_only: bool,
    /// `any` also holds null.
    pub loose: bool,
}

/// The names of a language without unions.
pub const BASE: Names = Names {
    any: "",
    bool: "",
    int: "",
    double: "",
    text: "",
    list: "",
    map: "",
    opt: "$",
    union: None,
    plain_unions_only: false,
    loose: true,
};

impl Names {
    pub fn of(&self, kind: &Type, model: &Model) -> String {
        match kind {
            Type::Any => self.any.into(),
            Type::Bool => self.bool.into(),
            Type::Int => self.int.into(),
            Type::Double => self.double.into(),
            Type::Text => self.text.into(),
            Type::Class(index) => model.classes[*index].name.clone(),
            Type::List(inner) => {
                let inner = self.of(inner, model);
                // `string | null[]` would mean something else.
                let open = self.list.starts_with('$') && inner.contains(" | ");
                self.list.replace('$', &if open { format!("({inner})") } else { inner })
            }
            Type::Map(inner) => self.map.replace('$', &self.of(inner, model)),
            Type::Opt(inner) => {
                let inner = self.of(inner, model);
                if self.loose && inner == self.any { inner } else { self.opt.replace('$', &inner) }
            }
            Type::Union(all) => {
                let plain = all.iter().all(|t| matches!(t, Type::Bool | Type::Int | Type::Double | Type::Text));
                match self.union.filter(|_| plain || !self.plain_unions_only) {
                    Some((before, between, after)) => {
                        let names: Vec<String> = all.iter().map(|t| self.of(t, model)).collect();
                        format!("{before}{}{after}", names.join(between))
                    }
                    None => self.any.into(),
                }
            }
        }
    }
}

/// How a language writes control characters in a text.
#[derive(Clone, Copy, PartialEq)]
pub enum Escape {
    /// `\u001f`
    Four,
    /// `\u{1f}`
    Braces,
    /// `\037`
    Octal,
    /// `\31\&`
    Decimal,
}

/// A JSON key as a text in the source code. Characters of `special` start an interpolation.
pub fn quote(key: &str, escape: Escape, special: &str) -> String {
    let mut out = String::from("\"");
    for c in key.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if special.contains(c) => out.extend(['\\', c]),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                let code = u32::from(c);
                match escape {
                    Escape::Four => out.push_str(&format!("\\u{code:04x}")),
                    Escape::Braces => out.push_str(&format!("\\u{{{code:x}}}")),
                    // Only the ASCII ones have a short octal form; the others may stand as they are.
                    Escape::Octal if code < 0x80 => out.push_str(&format!("\\{code:03o}")),
                    Escape::Octal => out.push(c),
                    Escape::Decimal => out.push_str(&format!("\\{code}\\&")),
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `WeatherModel` becomes `weatherModel`.
pub fn lower_first(name: &str) -> String {
    let mut characters = name.chars();
    characters.next().map(|c| c.to_ascii_lowercase()).into_iter().chain(characters).collect()
}

/// Fills in `%Top%`, `%top%`, `%snake%` and `%Root%`, the type of the whole document.
pub fn fit(template: &str, model: &Model, root: &str) -> String {
    template
        .replace("%Top%", &model.top)
        .replace("%top%", &lower_first(&model.top))
        .replace("%snake%", &snake(&words(&model.top, "model")))
        .replace("%Root%", root)
}

/// The fields of a class with their names in the target language.
pub fn named<'a>(names: &'a [String], fields: &'a [Field]) -> impl Iterator<Item = (&'a String, &'a Field)> {
    names.iter().zip(fields)
}

/// One line per entry, each with a line break.
pub fn lines(all: impl IntoIterator<Item = String>) -> String {
    all.into_iter().map(|line| line + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_quoted() {
        let key = "a\"\\\n\u{1}$#\u{44F}\u{1F389}";
        assert_eq!(quote(key, Escape::Four, ""), "\"a\\\"\\\\\\n\\u0001$#\u{44F}\u{1F389}\"");
        assert_eq!(quote(key, Escape::Braces, "$"), "\"a\\\"\\\\\\n\\u{1}\\$#\u{44F}\u{1F389}\"");
        assert_eq!(quote(key, Escape::Octal, "#"), "\"a\\\"\\\\\\n\\001$\\#\u{44F}\u{1F389}\"");
        assert_eq!(quote(key, Escape::Decimal, ""), "\"a\\\"\\\\\\n\\1\\&$#\u{44F}\u{1F389}\"");
    }
}
