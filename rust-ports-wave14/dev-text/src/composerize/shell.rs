//! Shell words, read and written with Compose's meaning of `$`: `$NAME` is a variable and `$$` a
//! plain dollar sign.
use std::{iter::Peekable, str::Chars};

/// The commands in a pasted script, each as its words, and what could not be carried over.
#[derive(Default)]
pub struct Script {
    pub commands: Vec<Vec<String>>,
    pub notes: Vec<String>,
}

struct Reader<'a> {
    chars: Peekable<Chars<'a>>,
    /// Whether `;`, `|`, `&` and line breaks end a command.
    operators: bool,
    script: Script,
    words: Vec<String>,
    word: Option<String>,
}

pub fn script(text: &str) -> Result<Script, String> {
    read(text, true)
}

/// The words of a single command line in a Compose file.
pub fn words(text: &str) -> Result<Vec<String>, String> {
    read(text, false).map(|script| script.commands.into_iter().flatten().collect())
}

fn read(text: &str, operators: bool) -> Result<Script, String> {
    let mut reader = Reader { chars: text.chars().peekable(), operators, script: Script::default(), words: vec![], word: None };
    reader.run()?;
    Ok(reader.script)
}

impl Reader<'_> {
    fn put(&mut self, text: &str) {
        self.word.get_or_insert_default().push_str(text);
    }

    fn put_char(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    /// A character without a special meaning. A dollar sign must be doubled to be one.
    fn put_plain(&mut self, c: char) {
        if c == '$' {
            self.put("$$");
        } else {
            self.put_char(c);
        }
    }

    fn end_word(&mut self) {
        self.words.extend(self.word.take());
    }

    fn end_command(&mut self) {
        self.end_word();
        if !self.words.is_empty() {
            self.script.commands.push(std::mem::take(&mut self.words));
        }
    }

    /// Whether only spaces stand before the end of the line. They and the line break are taken.
    fn line_ends(&mut self) -> bool {
        let mut ahead = self.chars.clone();
        while ahead.next_if(|c| matches!(c, ' ' | '\t' | '\r')).is_some() {}
        let ends = ahead.next() == Some('\n');
        if ends {
            self.chars = ahead;
        }
        ends
    }

    fn run(&mut self) -> Result<(), String> {
        while let Some(c) = self.chars.next() {
            match c {
                '\\' | '^' | '`' if self.line_ends() => {}
                '\n' | ';' | '|' | '&' if self.operators => self.end_command(),
                c if c.is_whitespace() => self.end_word(),
                '#' if self.word.is_none() && self.operators => while self.chars.next_if(|c| *c != '\n').is_some() {},
                '\'' => self.single()?,
                '"' => self.double()?,
                '$' => self.dollar(),
                '`' => self.backtick(),
                '\\' => match self.chars.peek().copied() {
                    // `C:\data` is a path, not an escape.
                    Some(next) if next.is_alphanumeric() => self.put_char('\\'),
                    Some(next) => {
                        self.chars.next();
                        self.put_plain(next);
                    }
                    None => {}
                },
                c => self.put_char(c),
            }
        }
        self.end_command();
        Ok(())
    }

    fn single(&mut self) -> Result<(), String> {
        self.put("");
        loop {
            match self.chars.next() {
                Some('\'') => return Ok(()),
                // Compose fills in variables before it looks at quotes.
                Some(c) if self.operators => self.put_plain(c),
                Some(c) => self.put_char(c),
                None => return Err("A single quote is not closed".into()),
            }
        }
    }

    fn double(&mut self) -> Result<(), String> {
        self.put("");
        loop {
            match self.chars.next() {
                Some('"') => return Ok(()),
                Some('$') => self.dollar(),
                Some('`') => self.backtick(),
                Some('\\') => match self.chars.peek().copied() {
                    Some('\n') => {
                        self.chars.next();
                    }
                    Some(c @ ('"' | '\\' | '$' | '`')) => {
                        self.chars.next();
                        self.put_plain(c);
                    }
                    _ => self.put_char('\\'),
                },
                Some(c) => self.put_char(c),
                None => return Err("A double quote is not closed".into()),
            }
        }
    }

    /// Reads on after a `$`.
    fn dollar(&mut self) {
        match self.chars.peek().copied() {
            // Two dollar signs already are Compose's spelling when a Compose file is read.
            Some('$') if !self.operators => {
                self.chars.next();
                self.put("$$");
            }
            Some('{') => {
                self.put("$");
                // Quotes and spaces inside the braces belong to the variable.
                while let Some(c) = self.chars.next() {
                    self.put_char(c);
                    if c == '}' {
                        break;
                    }
                }
            }
            Some('(') => {
                self.chars.next();
                let (mut inner, mut depth) = (String::new(), 1);
                for c in self.chars.by_ref() {
                    depth += match c {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    if depth == 0 {
                        break;
                    }
                    inner.push(c);
                }
                self.substitute(&inner);
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(c) = self.chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c);
                }
                // PowerShell writes $env:NAME.
                if name.eq_ignore_ascii_case("env") && self.chars.peek() == Some(&':') {
                    self.chars.next();
                    name.clear();
                    while let Some(c) = self.chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                        name.push(c);
                    }
                }
                // Braces keep the name apart from the text behind it.
                self.put(&format!("${{{name}}}"));
            }
            _ => self.put("$$"),
        }
    }

    /// Reads on after a backtick: `` `pwd` `` runs a command, a lone one is plain text.
    fn backtick(&mut self) {
        let rest: String = self.chars.clone().take_while(|c| *c != '\n').collect();
        match rest.split_once('`') {
            Some((inner, _)) => {
                self.chars.nth(inner.chars().count());
                self.substitute(inner);
            }
            None => self.put_char('`'),
        }
    }

    fn substitute(&mut self, inner: &str) {
        let inner = inner.trim();
        if inner == "pwd" {
            return self.put("${PWD}");
        }
        self.script.notes.push(format!("$({inner}) is a shell command. Put its result in its place."));
        self.put(&format!("$$({})", inner.replace('$', "$$")));
    }
}

/// `text` as one shell word. Variables stay variables and `$$` becomes a plain dollar sign.
pub fn quote(text: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "_@%+=:,./-".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        return text.to_owned();
    }
    if !text.contains(['$', '\'']) && text.contains(['!', '\\', '`', '"']) {
        return format!("'{text}'");
    }
    let mut out = String::from("\"");
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' if chars.next_if_eq(&'$').is_some() => out.push_str("\\$"),
            '"' | '\\' | '`' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str) -> Vec<Vec<String>> {
        script(text).unwrap().commands
    }

    #[test]
    fn words_follow_the_shells_people_paste_from() {
        let text = "# start\ndocker run \\\n -e 'A=$1 b' ^\r\n -e \"B=$X\\\"y\" ` \n -v C:\\data:/d a\\ b '' && ls | wc; docker ps & x#y # end\n\n";
        let expected: [&[&str]; 5] = [
            &["docker", "run", "-e", "A=$$1 b", "-e", "B=${X}\"y", "-v", "C:\\data:/d", "a b", ""],
            &["ls"],
            &["wc"],
            &["docker", "ps"],
            &["x#y"],
        ];
        assert_eq!(all(text), expected);
        assert!(script("a 'b").is_err() && script("a \"b").is_err());
        assert!(all("").is_empty() && all(" \n#x").is_empty());
    }

    #[test]
    fn dollars_become_compose_variables() {
        let read = script("\"$(pwd)/x\" `pwd` $PWD/y ${A:-b c} $env:HOME \\$z $1 $(date +%s) `id -u` привет`👋").unwrap();
        let expected = ["${PWD}/x", "${PWD}", "${PWD}/y", "${A:-b c}", "${HOME}", "$$z", "$$1", "$$(date +%s)", "$$(id -u)", "привет`👋"];
        assert_eq!(read.commands, [expected]);
        assert_eq!(read.notes.len(), 2);
        assert_eq!(words("sh -c 'a && b' $$x; y").unwrap(), ["sh", "-c", "a && b", "$$x;", "y"]);
    }

    #[test]
    fn quoted_words_survive_the_way_back() {
        for text in ["", "a", "a b", "it's", "say \"hi\"!", "C:\\x y", "$$5 ${HOME}/x", "привет 👋", "a`b", "*", "it's $$1 \\ `"] {
            assert_eq!(all(&quote(text)), [[text]], "{}", quote(text));
        }
        assert_eq!(quote("8080:80"), "8080:80");
    }
}
