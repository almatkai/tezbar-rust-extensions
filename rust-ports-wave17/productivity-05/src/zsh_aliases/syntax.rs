//! One line of a zsh file that defines an alias: `alias [-g|-s] name=value [# comment]`.

#[derive(Debug, PartialEq)]
pub struct Definition<'a> {
    /// Everything before the name, with the indentation.
    head: &'a str,
    /// "-g" for a global alias, "-s" for a suffix alias.
    pub flag: &'a str,
    pub name: &'a str,
    /// The value as it is written, with its quotes.
    raw: &'a str,
    /// What follows the value: spaces and a comment, or more.
    tail: &'a str,
    pub command: String,
    /// The whole line is understood, so that it can be changed.
    pub simple: bool,
}

/// The value at the start of `text`: its length and what it means. `None` when a quote stays open.
fn value(text: &str) -> Option<(usize, String, bool)> {
    let (mut out, mut quote, mut plain) = (String::new(), None::<char>, true);
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"'), '\\') if chars.peek().is_some_and(|(_, next)| matches!(next, '"' | '\\' | '$' | '`')) => out.extend(chars.next().map(|(_, c)| c)),
            (Some(_), c) => out.push(c),
            (None, '\'' | '"') => quote = Some(c),
            // The last character of a line that goes on in the next one.
            (None, '\\') => match chars.next() {
                Some((_, c)) => out.push(c),
                None => return None,
            },
            (None, c) if c.is_whitespace() || matches!(c, ';' | '&' | '|') => return Some((at, out, plain)),
            (None, c) => {
                // $'…' has an escape language of its own, and $(…) can hold anything.
                plain &= !(c == '$' && chars.peek().is_some_and(|(_, next)| matches!(next, '\'' | '"' | '('))) && !matches!(c, '`' | '(' | ')');
                out.push(c);
            }
        }
    }
    quote.is_none().then_some((text.len(), out, plain))
}

pub fn read(line: &str) -> Option<Definition<'_>> {
    let mut rest = line.trim_start().strip_prefix("alias")?;
    let mut flag = "";
    loop {
        let word = rest.trim_start();
        if word.len() == rest.len() {
            return None;
        }
        rest = word;
        if !rest.starts_with('-') {
            break;
        }
        let end = rest.find(char::is_whitespace)?;
        // "-=…" and the like would be a name.
        if rest[..end].contains('=') {
            break;
        }
        flag = if &rest[..end] == "--" { flag } else { &rest[..end] };
        rest = &rest[end..];
    }
    let head = &line[..line.len() - rest.len()];
    let equals = rest.find('=')?;
    let (name, after) = (&rest[..equals], &rest[equals + 1..]);
    if name.is_empty() || name.contains(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '#' | '(')) {
        return None;
    }
    let Some((end, command, plain)) = value(after) else {
        let command = format!("{} …", after.trim_start_matches(['\'', '"']).trim_end());
        return Some(Definition { head, flag, name, raw: after, tail: "", command, simple: false });
    };
    let tail = &after[end..];
    let nothing_else = tail.trim().is_empty() || (tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#'));
    let known = matches!(flag, "" | "-g" | "-s") && !name.contains(['\'', '"', '\\', '$', '`']);
    Some(Definition { head, flag, name, raw: &after[..end], tail, command, simple: plain && known && nothing_else })
}

/// A command as one zsh word that means exactly this text.
fn quote(command: &str) -> String {
    format!("'{}'", command.replace('\'', "'\\''"))
}

impl Definition<'_> {
    /// The same line with a new name and command. An unchanged command keeps its own quotes.
    pub fn changed(&self, name: &str, command: &str) -> String {
        let value = if command == self.command.trim() { self.raw.to_owned() } else { quote(command) };
        format!("{}{name}={value}{}", self.head, self.tail)
    }
}

pub fn write(name: &str, command: &str) -> String {
    format!("alias {name}={}", quote(command))
}

pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Enter a name for the alias".into());
    }
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | ':' | '@' | '%' | ',');
    if name.starts_with('-') || !name.chars().all(fits) || name.len() > 200 {
        return Err("The name can have letters, digits and _ - . + : @ % , and cannot start with a hyphen".into());
    }
    Ok(())
}

pub fn check_command(command: &str) -> Result<(), String> {
    if command.is_empty() {
        return Err("Enter a command for the alias".into());
    }
    if command.contains(char::is_control) || command.len() > 20_000 {
        return Err("The command must be a single line".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(line: &str) -> Option<(&str, String, bool)> {
        read(line).map(|d| (d.name, d.command, d.simple))
    }

    #[test]
    fn definitions_are_read() {
        for (line, name, command, simple) in [
            ("alias ll='ls -la'", "ll", "ls -la", true),
            ("  alias\tgs=\"git \\\"status\\\" $X\"  # look", "gs", "git \"status\" $X", true),
            ("alias g=git", "g", "git", true),
            (r"alias say='echo it'\''s'", "say", "echo it's", true),
            (r"alias sp=ls\ -l", "sp", "ls -l", true),
            ("alias -g G='| grep'", "G", "| grep", true),
            ("alias -- ..='cd ..'", "..", "cd ..", true),
            ("alias п='эхо 👋'", "п", "эхо 👋", true),
            ("alias a=''", "a", "", true),
            ("alias a=1 b=2", "a", "1", false),
            ("alias a='x'; echo hi", "a", "x", false),
            ("alias a='x'#y", "a", "x#y", true),
            ("alias a='first", "a", "first …", false),
            ("alias a=$'x\\n'", "a", "$x\\n", false),
            ("alias a=$(which x)", "a", "$(which", false),
        ] {
            assert_eq!(found(line), Some((name, command.to_owned(), simple)), "{line}");
        }
        for line in ["", "alias", "alias ll", "# alias a=b", "aliases a=b", "unalias a", "alias -L", "alias =x", "alias a b=c", "echo alias a=b"] {
            assert_eq!(found(line), None, "{line}");
        }
        assert_eq!(read("alias -g G=x").unwrap().flag, "-g");
    }

    #[test]
    fn a_change_leaves_the_rest_of_the_line() {
        let line = "  alias -g gs=\"git status $X\"  # look";
        let old = read(line).unwrap();
        assert_eq!(old.changed("gs", "git status $X"), line);
        assert_eq!(old.changed("st", "git status $X"), "  alias -g st=\"git status $X\"  # look");
        assert_eq!(old.changed("gs", "echo it's"), r"  alias -g gs='echo it'\''s'  # look");
    }

    #[test]
    fn what_is_written_is_read_back() {
        for command in ["ls -la", "it's", "a \"b\" \\ $HOME `x`", "''", "# no comment", "эхо 👋"] {
            let line = write("n", command);
            assert_eq!(found(&line), Some(("n", command.to_owned(), true)), "{line}");
        }
    }

    #[test]
    fn names_and_commands_are_checked() {
        for good in ["ll", "_x", "..", "g-s", "ё"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", "a b", "a=b", "-a", "a'b", "$x", "a;b", "a\nb"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert!(check_command("x").is_ok() && check_command("").is_err() && check_command("a\nb").is_err());
    }
}
