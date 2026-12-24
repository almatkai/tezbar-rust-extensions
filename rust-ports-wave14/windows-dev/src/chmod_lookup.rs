//! Unix permissions in numbers and letters: 755 and rwxr-xr-x.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// The first letter in `ls -l`, its name, and its value in `st_mode`.
const KINDS: [(char, &str, u32); 7] = [
    ('-', "Regular file", 0o100_000),
    ('d', "Directory", 0o040_000),
    ('l', "Symbolic link", 0o120_000),
    ('b', "Block device", 0o060_000),
    ('c', "Character device", 0o020_000),
    ('p', "Named pipe (FIFO)", 0o010_000),
    ('s', "Socket", 0o140_000),
];
const EXAMPLES: [&str; 7] = ["644", "rwxr-x---", "2775", "drwxrwxrwt", "100600", "5", "r-x"];

#[derive(Debug, PartialEq)]
struct Reading {
    from_number: bool,
    kind: Option<usize>,
    /// Nine permission bits and the three special ones, or fewer bits when `parts` is below 3.
    bits: u32,
    /// How many of the owner, group and others triads were given.
    parts: u32,
}

impl Reading {
    fn full(from_number: bool, kind: Option<usize>, bits: u32) -> Self {
        Self { from_number, kind, bits, parts: 3 }
    }

    fn triad(&self, index: u32) -> String {
        let digit = self.digit(index);
        let special = self.parts == 3 && self.bits & (0o4000 >> index) != 0;
        let last = match (special, digit & 1 == 1, index) {
            (false, true, _) => 'x',
            (false, false, _) => '-',
            (true, true, 2) => 't',
            (true, false, 2) => 'T',
            (true, true, _) => 's',
            (true, false, _) => 'S',
        };
        [if digit & 4 == 0 { '-' } else { 'r' }, if digit & 2 == 0 { '-' } else { 'w' }, last].iter().collect()
    }

    fn digit(&self, index: u32) -> u32 {
        (self.bits >> (3 * (self.parts - 1 - index))) & 7
    }

    fn letters(&self) -> String {
        (0..self.parts).map(|i| self.triad(i)).collect()
    }

    fn typed_letters(&self) -> String {
        self.kind.map(|k| KINDS[k].0).into_iter().chain(self.letters().chars()).collect()
    }

    fn number(&self) -> String {
        format!("{:0width$o}", self.bits, width = self.parts as usize)
    }

    fn file_mode(&self) -> Option<String> {
        self.kind.map(|k| format!("{:06o}", KINDS[k].2 | self.bits))
    }

    fn answer(&self) -> String {
        if self.from_number { self.typed_letters() } else { self.number() }
    }
}

fn read(raw: &str) -> Option<Reading> {
    let mut input = raw.trim();
    if let Some((_, rest)) = input.split_at_checked(5).filter(|(word, rest)| word.eq_ignore_ascii_case("chmod") && rest.starts_with(char::is_whitespace)) {
        input = rest.trim();
    }
    if input.is_empty() || input.len() > 32 {
        return None;
    }
    if input.bytes().all(|b| b.is_ascii_digit()) {
        read_number(input)
    } else {
        read_letters(input)
    }
}

fn read_number(input: &str) -> Option<Reading> {
    let bits = u32::from_str_radix(input, 8).ok()?;
    match input.len() {
        1 | 2 => Some(Reading { from_number: true, kind: None, bits, parts: input.len() as u32 }),
        3 | 4 => Some(Reading::full(true, None, bits)),
        // As `stat` and Git print it. The zero in front is often left out: 40755 is a directory.
        5 | 6 => {
            let kind = KINDS.iter().position(|(_, _, value)| *value == bits & 0o170_000)?;
            Some(Reading::full(true, Some(kind), bits & 0o7777))
        }
        _ => None,
    }
}

fn read_letters(input: &str) -> Option<Reading> {
    let mut letters: Vec<char> = input.chars().filter(|c| !c.is_whitespace()).collect();
    // `ls -l` marks extended attributes, access lists and security contexts at the end.
    if letters.len() == 11 && matches!(letters.last(), Some('@' | '+' | '.')) {
        letters.pop();
    }
    let mut kind = None;
    if letters.len() == 10 {
        let first = letters.remove(0);
        kind = Some(KINDS.iter().position(|(letter, _, _)| *letter == first)?);
    }
    match letters.len() {
        9 => {
            let mut bits = 0;
            for (index, triad) in letters.chunks(3).enumerate() {
                bits = (bits << 3) | exact(triad, index)?;
            }
            for (index, triad) in letters.chunks(3).enumerate() {
                if matches!(triad[2], 's' | 'S' | 't' | 'T') {
                    bits |= 0o4000 >> index;
                }
            }
            Some(Reading::full(false, kind, bits))
        }
        1..=3 => Some(Reading { from_number: false, kind: None, bits: loose(&letters)?, parts: 1 }),
        6 => Some(Reading { from_number: false, kind: None, bits: (loose(&letters[..3])? << 3) | loose(&letters[3..])?, parts: 2 }),
        _ => None,
    }
}

/// The digit of a triad whose letters are all in their places.
fn exact(triad: &[char], index: usize) -> Option<u32> {
    let read = match triad[0] { 'r' => 4, '-' => 0, _ => return None };
    let write = match triad[1] { 'w' => 2, '-' => 0, _ => return None };
    let run = match (triad[2], index) {
        ('x', _) | ('s', 0 | 1) | ('t', 2) => 1,
        ('-', _) | ('S', 0 | 1) | ('T', 2) => 0,
        _ => return None,
    };
    Some(read + write + run)
}

/// The digit of letters in any order, such as `x` or `rw`.
fn loose(letters: &[char]) -> Option<u32> {
    letters.iter().try_fold(0, |bits, letter| {
        let bit = match letter { 'r' => 4, 'w' => 2, 'x' => 1, '-' => 0, _ => return None };
        (bits & bit == 0).then_some(bits | bit)
    })
}

fn result(view: &mut View, query: &str) -> Value {
    let label = |title: &str, text: &str| kit::label("List.Item.Detail.Metadata", title, text);
    let Some(mode) = read(query) else {
        let shown = ui::clean_line(query, 200);
        let text = format!(
            "# Not a permission mode\n\n{}\n\nType three or four digits from 0 to 7, or letters as `ls -l` shows them. For example `640`, `rw-r-----` or `drwxr-xr-x`.",
            ui::escape_markdown(&shown)
        );
        let mut row = kit::row("result", &shown, "Not a permission mode", json!("ExclamationMark"), &[], vec![]);
        row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": text}), vec![])]);
        return kit::list("Type a mode", vec![row], &[]);
    };
    let (answer, number) = (mode.answer(), mode.number());
    let command = (mode.parts == 3).then(|| format!("chmod {number}"));
    let mut copies = vec![(format!("Copy {answer}"), answer.clone())];
    if answer != number {
        copies.push(("Copy Number".into(), number.clone()));
    }
    if answer != mode.letters() {
        copies.push(("Copy Letters".into(), mode.letters()));
    }
    copies.extend(command.iter().map(|c| ("Copy Command".into(), c.clone())));
    copies.extend(mode.file_mode().map(|m| ("Copy Full File Mode".into(), m)));
    let actions = copies.into_iter().map(|(title, text)| view.action(&title, "copy", text)).collect();

    let from = if mode.from_number { mode.file_mode().unwrap_or_else(|| number.clone()) } else { mode.typed_letters() };
    let mut facts = vec![];
    facts.extend(mode.kind.map(|k| label("File type", KINDS[k].1)));
    let names: &[&str] = match mode.parts {
        3 => &["Owner", "Group", "Others"],
        2 => &["First digit", "Second digit"],
        _ => &["Permissions"],
    };
    facts.extend(names.iter().zip(0..).map(|(name, i)| label(name, &format!("{}  ({})", mode.triad(i), mode.digit(i)))));
    if mode.parts == 3 {
        let special = [(0o4000, "Set user ID"), (0o2000, "Set group ID"), (0o1000, "Sticky bit")];
        facts.extend(special.iter().filter(|(bit, _)| mode.bits & bit != 0).map(|(bit, name)| label(name, &format!("On ({bit:o})"))));
    }
    facts.extend(mode.file_mode().map(|m| label("Full file mode", &m)));
    facts.extend(command.map(|c| label("Command", &c)));
    let mut text = format!("# {}  →  {}", ui::escape_markdown(&from), ui::escape_markdown(&answer));
    if mode.parts < 3 {
        text.push_str("\n\nThis is only a part of a mode. A whole one covers the owner, the group and others.");
    }
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
    panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts);
    let mut row = kit::row("result", &format!("{from} → {answer}"), "", json!("Document"), &[], actions);
    row["children"] = json!([panel]);
    kit::list("Type a mode", vec![row], &[])
}

fn draw(state: &mut Value) -> Value {
    let query = ui::text(state, "query").trim().to_owned();
    let mut view = View::default();
    let mut root = if query.is_empty() {
        let rows = EXAMPLES.iter().map(|example| {
            let answer = read(example).map(|mode| format!("→ {}", mode.answer())).unwrap_or_default();
            let action = view.action("Use Example", "use", *example);
            kit::row(example, example, &answer, json!("Document"), &[], vec![action])
        });
        let rows = rows.collect();
        kit::list("755, rwxr-xr-x, 4755, 100644…", vec![ui::section("Examples", rows)], &[])
    } else {
        let mut root = result(&mut view, &query);
        root["props"]["isShowingDetail"] = json!(true);
        root
    };
    root["props"]["searchText"] = json!(query);
    view.finish(state, "Chmod Lookup", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let given = ui::text(&payload["argumentValues"], "input").trim();
            let query = if given.is_empty() { ui::text(payload, "searchText") } else { given };
            *state = json!({"query": ui::bounded(query, 4000)});
        }
        "extension:search-text-changed" => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 4000)),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(state)) };
            let text = data.as_str().unwrap_or_default();
            if verb == "copy" {
                return ui::copy_text(ctx, text, "Copied").await;
            }
            state["query"] = json!(text);
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(input: &str) -> Option<String> {
        read(input).map(|mode| mode.answer())
    }

    #[test]
    fn numbers_become_letters() {
        for (input, expected) in [
            ("755", "rwxr-xr-x"),
            ("000", "---------"),
            ("4755", "rwsr-xr-x"),
            ("7000", "--S--S--T"),
            ("1777", "rwxrwxrwt"),
            ("120777", "lrwxrwxrwx"),
            ("040755", "drwxr-xr-x"),
            ("40755", "drwxr-xr-x"),
            ("100644", "-rw-r--r--"),
            ("6", "rw-"),
            ("75", "rwxr-x"),
            (" CHMOD  640 ", "rw-r-----"),
        ] {
            assert_eq!(answer(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn letters_become_numbers() {
        for (input, expected) in [
            ("rwxr-xr-x", "755"),
            ("drwxr-xr-x@", "755"),
            ("rwsr-Sr-T", "7744"),
            ("---------", "000"),
            ("rw- r-- ---", "640"),
            ("rw", "6"),
            ("r-xr--", "54"),
            ("-", "0"),
        ] {
            assert_eq!(answer(input).as_deref(), Some(expected), "{input}");
        }
        assert_eq!(read("srwxr-xr-x").unwrap().file_mode().as_deref(), Some("140755"));
    }

    #[test]
    fn everything_else_is_refused() {
        let long = "7".repeat(5000);
        for input in ["", "  ", "chmod", "8", "7778", "1000000", "170000", "75555", "rwt------", "wrxr-xr-x", "rr", "xrwxr-xr-x", "привет", "🔑🔑🔑", "chmodя", &long] {
            assert_eq!(read(input), None, "{input:.40}");
        }
    }

    #[test]
    fn both_directions_agree_for_every_mode() {
        for bits in 0..=0o7777 {
            let letters = Reading::full(true, None, bits).letters();
            assert_eq!(read(&letters).unwrap().bits, bits, "{letters}");
            let number = format!("{bits:03o}");
            assert_eq!(read(&number).unwrap().letters(), letters);
        }
    }
}
