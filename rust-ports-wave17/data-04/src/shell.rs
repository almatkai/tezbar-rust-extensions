//! Values inside a command the user pastes into a terminal: PowerShell on Windows, a POSIX shell elsewhere.

/// The terminal the command is written for.
pub const NAME: &str = if cfg!(windows) { "PowerShell" } else { "the macOS Terminal" };

/// Characters that mean only themselves in both shells.
fn plain(value: &str) -> bool {
    !value.is_empty() && !value.starts_with(['-', '=']) && value.chars().all(|c| c.is_ascii_alphanumeric() || "._/-=:".contains(c))
}

fn posix(value: &str) -> String {
    if plain(value) { value.to_owned() } else { format!("'{}'", value.replace('\'', r"'\''")) }
}

/// PowerShell also ends a text at the typographic quotation marks.
fn powershell(value: &str) -> String {
    if plain(value) {
        return value.to_owned();
    }
    let mut out = String::from("'");
    for c in value.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out + "'"
}

fn posix_after(variable: &str, rest: &str) -> String {
    format!("\"{variable}\"{}", posix(rest))
}

/// PowerShell would take a second quoted part for another argument, so all of it is one text.
fn powershell_after(variable: &str, rest: &str) -> String {
    let mut out = format!("\"{variable}");
    for c in rest.chars() {
        if matches!(c, '`' | '$' | '"' | '\u{201c}'..='\u{201e}') {
            out.push('`');
        }
        out.push(c);
    }
    out + "\""
}

/// Quoted for the terminal of this computer.
pub fn quote(value: &str) -> String {
    if cfg!(windows) { powershell(value) } else { posix(value) }
}

/// A variable the terminal fills in, directly followed by a text it leaves alone.
pub fn after_variable(variable: &str, rest: &str) -> String {
    if cfg!(windows) { powershell_after(variable, rest) } else { posix_after(variable, rest) }
}

/// Control characters could press Enter in the terminal, and Windows PowerShell loses a quotation
/// mark on the way to a program.
pub fn can_quote(value: &str) -> bool {
    !value.chars().any(char::is_control) && !(cfg!(windows) && value.contains('"'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_leaves_the_quotation_marks() {
        assert_eq!((posix("a/b-1.2"), powershell("a/b-1.2")), ("a/b-1.2".into(), "a/b-1.2".into()));
        assert_eq!((posix(""), powershell("")), ("''".into(), "''".into()));
        assert_eq!(posix("it's $(x) `y` \"z\""), r#"'it'\''s $(x) `y` "z"'"#);
        assert_eq!(powershell("it's $(x) ’;y"), "'it''s $(x) ’’;y'");
        assert_eq!((posix("-rm"), posix("Мир 🚀")), ("'-rm'".into(), "'Мир 🚀'".into()));
        assert!(can_quote("a b") && !can_quote("a\nb"));
        assert_eq!(can_quote("a\"b"), !cfg!(windows));
    }

    #[test]
    fn a_variable_keeps_its_meaning() {
        assert_eq!(posix_after("${PWD}", "/a b!:/x"), "\"${PWD}\"'/a b!:/x'");
        assert_eq!(posix_after("${PWD}", ":/x"), "\"${PWD}\":/x");
        assert_eq!(powershell_after("${PWD}", "/$(a) `b”:/x"), "\"${PWD}/`$(a) ``b`”:/x\"");
    }
}
