//! The rules. Every line is cut into characters and pieces that must stay as they are (web
//! addresses and code in backticks). Then punctuation is corrected, quotes and brackets are paired,
//! and for each two neighbours one function decides whether a space belongs between them.

/// Chinese, Japanese and Korean writing, without their punctuation.
fn cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{2fdf}' | '\u{3040}'..='\u{30fa}' | '\u{30fc}'..='\u{312f}' | '\u{3131}'..='\u{318e}'
        | '\u{3200}'..='\u{32ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3134f}')
}

/// Korean uses Latin punctuation and its own spaces, so only a missing space before a Latin word is added.
fn hangul(c: char) -> bool {
    matches!(c, '\u{3131}'..='\u{318e}' | '\u{ac00}'..='\u{d7a3}')
}

fn alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// Letters, digits and signs that are read like a word.
fn word(c: char) -> bool {
    alnum(c) || matches!(c, '\u{370}'..='\u{3ff}' | '\u{a1}'..='\u{b6}' | '\u{b8}'..='\u{ff}' | '\u{2150}'..='\u{218f}' | '\u{2700}'..='\u{27bf}')
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    Plain,
    Open,
    Close,
}

#[derive(Clone, PartialEq, Debug)]
enum Piece {
    Char(char, Role),
    /// Kept as it is.
    Fixed(String),
}

impl Piece {
    fn char(&self) -> Option<char> {
        match self {
            Piece::Char(c, _) => Some(*c),
            Piece::Fixed(_) => None,
        }
    }

    fn is(&self, test: impl Fn(char) -> bool) -> bool {
        self.char().is_some_and(test)
    }
}

pub fn improve(text: &str) -> String {
    if !text.chars().any(cjk) {
        return text.to_owned();
    }
    text.split_inclusive('\n').map(line).collect()
}

fn line(text: &str) -> String {
    if !text.chars().any(cjk) {
        return text.to_owned();
    }
    let body = text.trim_end_matches(['\r', '\n']);
    let mut pieces = punctuation(cut(body));
    pair(&mut pieces);
    space(&pieces) + &text[body.len()..]
}

/// The length of a web address at the start of `text`.
fn address(text: &str) -> Option<usize> {
    let scheme = text.find("://").filter(|at| (1..=12).contains(at) && text[..*at].bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let start = scheme + 3;
    let end = text[start..].find(|c: char| !c.is_ascii_graphic() || matches!(c, '"' | '<' | '>' | '`')).map_or(text.len(), |at| start + at);
    // Punctuation at the end belongs to the sentence, and a bracket only when it was opened inside.
    let mut address = &text[..end];
    while let Some(last) = address.chars().last() {
        let sentence = matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'');
        let bracket = last == ')' && !address.contains('(');
        if !(sentence || bracket) {
            break;
        }
        address = &address[..address.len() - 1];
    }
    (address.len() > start).then_some(address.len())
}

fn cut(text: &str) -> Vec<Piece> {
    let (mut pieces, mut rest, mut before) = (vec![], text, None::<char>);
    while let Some(c) = rest.chars().next() {
        let code = || rest[1..].find('`').filter(|at| *at > 0).map(|at| at + 2);
        let fixed = if c == '`' {
            code()
        } else if c.is_ascii_alphabetic() && !before.is_some_and(alnum) {
            address(rest)
        } else {
            None
        };
        let size = fixed.unwrap_or(c.len_utf8());
        pieces.push(if fixed.is_some() { Piece::Fixed(rest[..size].to_owned()) } else { Piece::Char(c, Role::Plain) });
        before = rest[..size].chars().last();
        rest = &rest[size..];
    }
    pieces
}

fn wide(c: char) -> char {
    match c {
        '~' => '～',
        '!' => '！',
        ';' => '；',
        ':' => '：',
        ',' => '，',
        '.' => '。',
        '?' => '？',
        other => other,
    }
}

/// Punctuation after Chinese or Japanese becomes wide, and spaces around it go.
fn punctuation(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    let skip = |mut at: usize| {
        while pieces.get(at).is_some_and(|p| p.is(|c| c == ' ')) {
            at += 1;
        }
        at
    };
    let mut at = 0;
    while at < pieces.len() {
        let after_cjk = out.last().is_some_and(|p| p.is(|c| cjk(c) && !hangul(c)));
        let mark = skip(at);
        if after_cjk {
            let run = |test: fn(char) -> bool| pieces[mark..].iter().take_while(|p| p.is(test)).count();
            let sentence = run(|c| matches!(c, '~' | '!' | ';' | ',' | '?'));
            let (colons, dots) = (run(|c| c == ':'), run(|c| c == '.'));
            let next = |marks: usize| pieces.get(skip(mark + marks)).and_then(Piece::char);
            let then_cjk = |marks: usize| next(marks).is_some_and(cjk);
            // "时间:Monday" but not "时间:monday", which may be a name of something.
            let title = colons == 1 && mark == at && pieces.get(at + 1).is_some_and(|p| p.is(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '('));
            let marks = match () {
                () if sentence > 0 => sentence,
                () if colons > 0 && (then_cjk(colons) || title) => colons,
                () if dots == 1 && then_cjk(1) => 1,
                () => 0,
            };
            if marks > 0 {
                out.extend(pieces[mark..mark + marks].iter().filter_map(Piece::char).map(|c| Piece::Char(wide(c), Role::Plain)));
                at = skip(mark + marks);
                continue;
            }
        }
        // A dot between names: "哈利 · 波特". One at the start of a line is a bullet.
        let dot = pieces.get(mark).is_some_and(|p| p.is(|c| matches!(c, '·' | '•' | '‧')));
        if dot && !out.is_empty() {
            let next = skip(mark + 1);
            if out.last().is_some_and(|p| p.is(cjk)) || pieces.get(next).is_some_and(|p| p.is(cjk)) {
                out.push(Piece::Char('・', Role::Plain));
                at = next;
                continue;
            }
        }
        out.push(pieces[at].clone());
        at += 1;
    }
    out
}

fn set(pieces: &mut [Piece], at: usize, role: Role) {
    if let Some(Piece::Char(_, old)) = pieces.get_mut(at) {
        *old = role;
    }
}

/// Finds the quotes, brackets and hash marks that belong together.
fn pair(pieces: &mut [Piece]) {
    let (mut brackets, mut quotes) = (Vec::<(char, usize)>::new(), Vec::<(char, usize)>::new());
    for at in 0..pieces.len() {
        let Some(c) = pieces[at].char() else { continue };
        let near = |offset: isize, test: fn(char) -> bool| at.checked_add_signed(offset).and_then(|at| pieces.get(at)).is_some_and(|p| p.is(test));
        let closes = match c {
            '(' | '[' | '{' | '<' | '“' => {
                brackets.push((c, at));
                continue;
            }
            ')' => '(',
            ']' => '[',
            '}' => '{',
            '>' => '<',
            '”' => '“',
            '"' | '#' => c,
            // An apostrophe inside or at the end of a word is no quote.
            '\'' if !near(-1, alnum) && !(near(1, |c| c == 's') && !near(2, alnum)) || quotes.iter().any(|(open, _)| *open == '\'') && !near(1, alnum) => c,
            _ => continue,
        };
        let stack = if closes == c { &mut quotes } else { &mut brackets };
        match stack.iter().rposition(|(open, _)| *open == closes) {
            Some(depth) => {
                let (_, open) = stack[depth];
                stack.truncate(depth);
                // "#标签#" is a tag, but in "#a 和 #b" each mark stands for itself.
                let apart = c == '#' && pieces[open + 1..at].iter().any(|p| !p.is(|c| c != ' '));
                if apart || open + 1 == at {
                    if c == '#' {
                        stack.push((c, at));
                    }
                } else {
                    set(pieces, open, Role::Open);
                    set(pieces, at, Role::Close);
                }
            }
            None if closes == c => stack.push((c, at)),
            None => {}
        }
    }
}

fn operator(c: char) -> bool {
    matches!(c, '+' | '-' | '*' | '/' | '=' | '&' | '|' | '<' | '>')
}

/// Whether a space belongs between the pieces at `at` and `at + 1`, which have none.
fn gap(pieces: &[Piece], at: usize) -> bool {
    let (a, b) = (&pieces[at], &pieces[at + 1]);
    let (before, after) = (at.checked_sub(1).and_then(|at| pieces.get(at)), pieces.get(at + 2));
    let (left, right) = match (a, b) {
        (Piece::Fixed(_), other) | (other, Piece::Fixed(_)) => return other.is(cjk),
        (Piece::Char(left, a), Piece::Char(right, b)) => ((*left, *a), (*right, *b)),
    };
    match (left, right) {
        // Nothing right inside of quotes and brackets.
        ((_, Role::Open), _) | (_, (_, Role::Close)) => return false,
        // Korean endings follow a word without a space: "Raycast를", "(서울)에서".
        (_, (c, _)) if hangul(c) => return false,
        ((c, _), (_, Role::Open)) => return cjk(c) || (alnum(c) && matches!(right.0, '(' | '[' | '{')),
        ((mark, Role::Close), (c, _)) => return cjk(c) || (alnum(c) && matches!(mark, ')' | ']' | '}')),
        _ => {}
    }
    let (left, right) = (left.0, right.0);
    let plain_cjk = |piece: Option<&Piece>| piece.is_some_and(|p| p.is(cjk));
    // An operator with Chinese on one side and a word on the other gets a space on both sides.
    if operator(right) && !hangul(left) && ((cjk(left) && after.is_some_and(|p| p.is(alnum))) || (alnum(left) && plain_cjk(after))) {
        return true;
    }
    if operator(left) && ((alnum(right) && plain_cjk(before)) || (cjk(right) && before.is_some_and(|p| p.is(alnum)))) {
        // "/usr" stays a path.
        return !(left == '/' && right.is_ascii_lowercase());
    }
    if cjk(left) {
        // "中's" and a lone quote stay.
        return word(right) || matches!(right, '@' | '$' | '%' | '^' | '&' | '*' | '-' | '+' | '\\' | '=' | '|' | '/')
            || (right == '#' && after.is_some_and(|p| !p.is(|c| c == ' ')));
    }
    if cjk(right) {
        let hash = left == '#' && before.is_some_and(|p| p.is(|c| c != ' ' && !cjk(c)));
        // "……" is Chinese punctuation already.
        let dots = left == '…' && !before.is_some_and(|p| p.is(|c| c == '…'));
        return word(left) || hash || dots
            || matches!(left, '~' | '$' | '%' | '^' | '&' | '*' | '-' | '+' | '\\' | '=' | '|' | '/' | '!' | ';' | ':' | ',' | '.' | '?');
    }
    left == '%' && right.is_ascii_alphabetic()
}

fn space(pieces: &[Piece]) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < pieces.len() {
        match &pieces[at] {
            Piece::Fixed(text) => out.push_str(text),
            Piece::Char(' ', _) => {
                // Spaces right inside of quotes and brackets go.
                let end = pieces[at..].iter().position(|p| !p.is(|c| c == ' ')).map_or(pieces.len(), |n| at + n);
                let opened = at.checked_sub(1).is_some_and(|at| matches!(pieces[at], Piece::Char(_, Role::Open)));
                if !opened && !matches!(pieces.get(end), Some(Piece::Char(_, Role::Close))) {
                    out.extend(std::iter::repeat_n(' ', end - at));
                }
                at = end;
                continue;
            }
            Piece::Char(c, _) => out.push(*c),
        }
        if at + 1 < pieces.len() && !pieces[at + 1].is(char::is_whitespace) && gap(pieces, at) {
            out.push(' ');
        }
        at += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(cases: &[(&str, &str)]) {
        for (given, wanted) in cases {
            let made = improve(given);
            assert_eq!(&made, wanted, "from {given}");
            assert_eq!(improve(&made), made, "a second run changes {given}");
        }
    }

    #[test]
    fn words_get_spaces() {
        check(&[
            ("我用Rust写了3个工具", "我用 Rust 写了 3 个工具"),
            ("毎日Tezbarを使う", "毎日 Tezbar を使う"),
            ("저는 매일Tezbar를 써요", "저는 매일 Tezbar를 써요"),
            ("温度是25℃和α波", "温度是 25℃和 α 波"),
            ("涨了5%的价格", "涨了 5% 的价格"),
            ("联系@小明或者a@b.co谢谢", "联系 @小明或者 a@b.co 谢谢"),
            ("𠮷abc", "𠮷 abc"),
        ]);
    }

    #[test]
    fn punctuation_becomes_wide() {
        check(&[
            ("你好,世界!  再见", "你好，世界！再见"),
            ("真的吗?!Yes", "真的吗？！Yes"),
            ("第一句.第二句", "第一句。第二句"),
            ("标题 : 内容", "标题：内容"),
            ("时间:Monday", "时间：Monday"),
            ("等等...然后", "等等... 然后"),
            ("等等……然后", "等等……然后"),
            ("abc,中文", "abc, 中文"),
            ("版本1.5的", "版本 1.5 的"),
            ("哈利 · 波特", "哈利・波特"),
            ("• 第一", "• 第一"),
            ("안녕, 세계! hi", "안녕, 세계! hi"),
        ]);
    }

    #[test]
    fn quotes_brackets_and_tags_are_paired() {
        check(&[
            ("他说\" 你好 \"然后", "他说 \"你好\" 然后"),
            ("前面( 中文 abc )后面", "前面 (中文 abc) 后面"),
            ("函数foo(中文)后", "函数 foo (中文) 后"),
            ("前“中文”后", "前 “中文” 后"),
            ("前面#标签#后面", "前面 #标签# 后面"),
            ("看#a 和 #b", "看 #a 和 #b"),
            ("用C#写", "用 C# 写"),
            ("#标题", "#标题"),
            ("小明's书", "小明's 书"),
            ("说'中文'吧", "说 '中文' 吧"),
            ("don't说", "don't 说"),
            ("一个(没有关", "一个(没有关"),
        ]);
    }

    #[test]
    fn operators_are_set_apart() {
        check(&[
            ("前+a", "前 + a"),
            ("a=后", "a = 后"),
            ("用C++写", "用 C++ 写"),
            ("目录/usr里", "目录 /usr 里"),
            ("前<b>文", "前 <b> 文"),
            ("前<a", "前 < a"),
        ]);
    }

    #[test]
    fn addresses_code_and_other_text_stay() {
        check(&[
            ("看https://a.example/中?x=1,2吧", "看 https://a.example/ 中？x=1,2 吧"),
            ("看https://a.example/x(1)?q=%E4,然后", "看 https://a.example/x(1)?q=%E4, 然后"),
            ("运行`foo(中,a)`命令", "运行 `foo(中,a)` 命令"),
            ("only (english),text 👋", "only (english),text 👋"),
            ("foo(bar)\r\n中a\r\n\r\n  b", "foo(bar)\r\n中 a\r\n\r\n  b"),
            ("", ""),
            ("中", "中"),
            ("```\n中", "```\n中"),
        ]);
    }

    #[test]
    fn any_text_is_taken() {
        let signs: Vec<char> = "中가a1 .,:;!?'\"#()[]<>“”`·…%/-👋\u{0}\t".chars().collect();
        let mut seed = 7usize;
        for length in 0..400 {
            let text: String = (0..length % 40)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
                    signs[(seed >> 8) % signs.len()]
                })
                .collect();
            let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
            assert_eq!(letters(&improve(&text)), letters(&text), "{text}");
        }
        assert_eq!(improve(&"中a".repeat(50_000)).chars().count(), 199_999);
    }
}
