//! Lays out and shrinks XML, CSS and SQL by the rules of vkBeautify (MIT, Vadim Kiryukhin), so that
//! the results are the same. See resources/THIRD_PARTY_NOTICES.md.
use super::{
    words::{blank, squeezed, swap},
    Script,
};

const TAB: &str = "    ";
/// Deeper levels are not moved in any further.
const LEVELS: usize = 100;
/// Marks a place to split at. It cannot stand in a text from the clipboard.
const CUT: &str = "\0";
const GAP: &str = r"[\t-\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";

fn line(out: &mut String, level: usize, text: &str) {
    out.push('\n');
    out.push_str(&TAB.repeat(level.min(LEVELS)));
    out.push_str(text);
}

/// The name right behind the start of a tag.
fn tag<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(start)?;
    let first = rest.chars().next().filter(|c| c.is_alphanumeric() || *c == '_')?;
    let end = rest.find(|c: char| !(c.is_alphanumeric() || "_:-.,".contains(c))).unwrap_or(rest.len());
    Some(&rest[..end.max(first.len_utf8())])
}

/// Whether a tag with a name stands anywhere in the piece.
fn opens(text: &str) -> bool {
    text.split('<').skip(1).any(|rest| rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

fn without_gaps(text: &str) -> String {
    swap(text, &format!(">{GAP}*<"), "><")
}

pub fn xml(text: &str) -> Script {
    let text = without_gaps(&text.replace(CUT, "")).replace('<', "\0<");
    let text = swap(&text, &format!("{GAP}*xmlns([:=])"), "\0xmlns$1");
    let mut out = String::new();
    let (mut level, mut comment, mut before) = (0usize, false, "");
    for piece in text.split(CUT) {
        let ends = piece.contains("-->") || piece.contains("]>");
        let same = tag(before, "<").is_some_and(|name| tag(piece, "</") == Some(name));
        if piece.contains("<!") {
            line(&mut out, level, piece);
            comment = !(ends || piece.contains("!DOCTYPE"));
        } else if ends {
            out.push_str(piece);
            comment = false;
        } else if comment {
            // Inside a comment everything stays where it is, apart from a few loose pieces.
            if !(opens(piece) || piece.contains("</") || piece.contains("/>")) && (piece.contains("<?") || piece.contains("xmlns:") || piece.contains("xmlns=")) {
                line(&mut out, level, piece);
            } else {
                out.push_str(piece);
            }
        } else if same {
            out.push_str(piece);
            level = level.saturating_sub(1);
        } else if opens(piece) && !piece.contains("</") && !piece.contains("/>") {
            line(&mut out, level, piece);
            level += 1;
        } else if opens(piece) {
            line(&mut out, level, piece);
        } else if piece.contains("</") {
            level = level.saturating_sub(1);
            line(&mut out, level, piece);
        } else if piece.contains("/>") || piece.contains("<?") || piece.contains("xmlns:") || piece.contains("xmlns=") {
            line(&mut out, level, piece);
        } else {
            out.push_str(piece);
        }
        before = piece;
    }
    Ok(out.strip_prefix('\n').unwrap_or(&out).into())
}

pub fn xml_min(text: &str) -> Script {
    let text = swap(text, r"<![ \r\n\t]*(--([^\-]|[\r\n]|-[^\-])*--[ \r\n\t]*)>", "");
    let text = swap(&text, r"[ \r\n\t]+xmlns", " xmlns");
    Ok(without_gaps(&text).into())
}

pub fn css(text: &str) -> Script {
    let mut text = squeezed(&text.replace(CUT, ""));
    for (sign, cut) in [("{", "{\0"), ("}", "\0}\0"), (";", ";\0"), ("/*", "\0/*"), ("*/", "*/\0")] {
        text = text.replace(sign, cut);
    }
    let text = swap(&text, "\0 ?\0", CUT);
    let mut out = String::new();
    let mut level = 0usize;
    for piece in text.split(CUT) {
        if piece.contains('{') {
            line(&mut out, level, piece);
            level += 1;
            continue;
        }
        level = level.saturating_sub(usize::from(piece.contains('}')));
        line(&mut out, level, piece);
    }
    Ok(out.trim_start_matches('\n').into())
}

pub fn css_min(text: &str) -> Script {
    let text = swap(text, r"/\*([^*]|(\*+[^*/]))*\*+/", "");
    let mut text = squeezed(&text);
    for sign in ["{", "}", ";", "/*", "*/"] {
        text = text.replace(&format!("{sign} "), sign);
    }
    Ok(text.into())
}

/// Where a statement is split. `|` stands for a cut and `>` for a level of indent. The order counts,
/// because every rule works on what the one before it left.
const SQL: [(&str, &str); 38] = [
    (" AND ", "|>>AND "),
    (" BETWEEN ", "|>BETWEEN "),
    (" CASE ", "|>CASE "),
    (" ELSE ", "|>ELSE "),
    (" END ", "|>END "),
    (" FROM ", "|FROM "),
    (" GROUP +BY", "|GROUP BY "),
    (" HAVING ", "|HAVING "),
    (" IN ", " IN "),
    (" JOIN ", "|JOIN "),
    (" CROSS\0+JOIN ", "|CROSS JOIN "),
    (" INNER\0+JOIN ", "|INNER JOIN "),
    (" LEFT\0+JOIN ", "|LEFT JOIN "),
    (" RIGHT\0+JOIN ", "|RIGHT JOIN "),
    (" ON ", "|>ON "),
    (" OR ", "|>>OR "),
    (" ORDER +BY", "|ORDER BY "),
    (" OVER ", "|>OVER "),
    (r"\( *SELECT ", "|(SELECT "),
    (r"\) *SELECT ", ")|SELECT "),
    (" THEN ", " THEN|>"),
    (" UNION ", "|UNION|"),
    (" USING ", "|USING "),
    (" WHEN ", "|>WHEN "),
    (" WHERE ", "|WHERE "),
    (" WITH ", "|WITH "),
    (" ALL ", " ALL "),
    (" AS ", " AS "),
    (" ASC ", " ASC "),
    (" DESC ", " DESC "),
    (" DISTINCT ", " DISTINCT "),
    (" EXISTS ", " EXISTS "),
    (" NOT ", " NOT "),
    (" NULL ", " NULL "),
    (" LIKE ", " LIKE "),
    (" *SELECT ", "SELECT "),
    (" *UPDATE ", "UPDATE "),
    (" SET ", " SET "),
];

pub fn sql(text: &str) -> Script {
    let text = squeezed(&text.replace(CUT, ""));
    let rules: Vec<(regex::Regex, String)> = SQL
        .iter()
        .map(|(pattern, with)| Ok((regex::Regex::new(&format!("(?i-u:{pattern})"))?, with.replace('|', CUT).replace('>', TAB))))
        .collect::<Result<_, regex::Error>>()
        .map_err(|error| error.to_string())?;
    let cuts = regex::Regex::new("\0+").map_err(|error| error.to_string())?;
    // Every second part starts a text in single quotes. It keeps its quote and is not split.
    let mut pieces: Vec<String> = vec![];
    for (at, part) in text.split('\'').enumerate() {
        let part = if at == 0 { part.to_owned() } else { format!("'{part}") };
        if at % 2 == 1 {
            pieces.push(part);
            continue;
        }
        let split = rules.iter().fold(part, |part, (rule, with)| rule.replace_all(&part, with.as_str()).into_owned());
        pieces.extend(cuts.split(&split).map(str::to_owned));
    }
    let mut out = String::new();
    let (mut level, mut brackets) = (0usize, 0i64);
    for mut piece in pieces {
        for c in piece.chars() {
            brackets += i64::from(c == '(') - i64::from(c == ')');
        }
        for word in ["SELECT", "SET"] {
            if piece.contains(word) {
                piece = piece.replace(',', &format!(",\n{TAB}{TAB}"));
            }
        }
        let left = brackets < 1 && level > 0;
        if piece.split('(').skip(1).any(|rest| rest.trim_start_matches(blank).starts_with("SELECT")) {
            level += 1;
            line(&mut out, level, &piece);
        } else if piece.contains('\'') {
            level -= usize::from(left);
            out.push_str(&piece);
        } else {
            line(&mut out, level, &piece);
            level -= usize::from(left);
        }
    }
    Ok(swap(out.trim_start_matches('\n'), "\n+", "\n").into())
}

pub fn sql_min(text: &str) -> Script {
    // The original only joins the first opening and the first closing bracket.
    Ok(squeezed(text).replacen(" (", "(", 1).replacen(" )", ")", 1).into())
}
