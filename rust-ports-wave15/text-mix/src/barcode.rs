//! Linear barcodes: from text to a row of black and white modules. The pattern tables are the
//! ones of the symbologies' specifications.

/// A longer code is too wide for a scanner.
pub const MAX_LENGTH: usize = 80;
/// White modules left and right of a code; EAN-13 has its own values.
const QUIET: usize = 10;
const WIDE: usize = 3;

pub struct Barcode {
    /// What is printed below the bars.
    pub code: String,
    pub modules: Vec<bool>,
    ean: bool,
    /// What was changed in the input, in a few words.
    pub notice: Option<String>,
    /// Something the user should look at.
    pub warning: Option<String>,
    pub facts: Vec<(&'static str, String)>,
}

/// Why a text cannot be encoded, and what would work.
#[derive(Debug, PartialEq)]
pub struct Refused {
    pub reason: String,
    pub hint: &'static str,
}

type Encoded = Result<Barcode, Refused>;

pub struct Symbology {
    pub id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub encode: fn(&str) -> Encoded,
}

/// From the most to the least particular about its input.
pub const SYMBOLOGIES: [Symbology; 5] = [
    Symbology { id: "ean13", label: "EAN-13", placeholder: "12 digits, or 13 with the check digit", encode: ean13 },
    Symbology { id: "itf", label: "ITF", placeholder: "Digits for ITF", encode: itf },
    Symbology { id: "nw7", label: "NW-7", placeholder: "Digits and - $ : / . + for NW-7 (Codabar)", encode: nw7 },
    Symbology { id: "code39", label: "CODE39", placeholder: "A-Z, digits and - . space $ / + % for CODE39", encode: code39 },
    Symbology { id: "code128", label: "CODE128", placeholder: "Any plain ASCII text for CODE128", encode: code128 },
];

pub struct Bar {
    pub x: usize,
    pub width: usize,
    pub guard: bool,
}

/// Positions in modules, the quiet zones included.
pub struct Layout {
    pub width: usize,
    pub bars: Vec<Bar>,
    /// Texts below the bars with the centre of each.
    pub texts: Vec<(String, usize)>,
}

impl Barcode {
    fn new(code: String, modules: Vec<bool>) -> Self {
        Self { code, modules, ean: false, notice: None, warning: None, facts: vec![] }
    }

    pub fn layout(&self) -> Layout {
        let (left, right) = if self.ean { (11, 7) } else { (QUIET, QUIET) };
        let plain = left + self.modules.len() + right;
        // A short code can be narrower than its text.
        let text = self.code.chars().count() * crate::picture::ADVANCE;
        let extra = if self.ean { 0 } else { text.saturating_sub(plain).div_ceil(2) };
        let (left, width) = (left + extra, plain + 2 * extra);
        let guard = |place: usize| self.ean && matches!(place, 0..=2 | 45..=49 | 92..=94);
        let mut bars: Vec<Bar> = Vec::new();
        for (place, _) in self.modules.iter().enumerate().filter(|(_, black)| **black) {
            match bars.last_mut() {
                Some(bar) if bar.x + bar.width == left + place && bar.guard == guard(place) => bar.width += 1,
                _ => bars.push(Bar { x: left + place, width: 1, guard: guard(place) }),
            }
        }
        let texts = if self.ean {
            // The first digit stands before the bars, the others below their half of the code.
            let part = |from: usize, to: usize| self.code.get(from..to).unwrap_or_default().to_owned();
            vec![(part(0, 1), left - 4), (part(1, 7), left + 24), (part(7, 13), left + 71)]
        } else {
            vec![(self.code.clone(), width / 2)]
        };
        Layout { width, bars, texts }
    }
}

fn refuse<T>(reason: impl Into<String>, hint: &'static str) -> Result<T, Refused> {
    Err(Refused { reason: reason.into(), hint })
}

/// Full-width letters, digits and signs, as Japanese keyboards write them, become plain ones.
fn half_width(text: &str) -> String {
    let plain = |c: char| match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
        '\u{3000}' => ' ',
        _ => c,
    };
    text.chars().map(plain).collect()
}

fn check_length(label: &str, unit: &str, count: usize) -> Result<(), Refused> {
    if count > MAX_LENGTH {
        return refuse(format!("{label} takes up to {MAX_LENGTH} {unit}, this has {count}"), "A shorter value stays readable for a scanner");
    }
    Ok(())
}

/// The digits of a text that may be grouped with spaces, hyphens, dots or underscores.
fn digits(text: &str) -> Option<String> {
    let plain = half_width(text);
    let kept: String = plain.chars().filter(|c| !c.is_whitespace() && !"-_.".contains(*c)).collect();
    kept.bytes().all(|b| b.is_ascii_digit()).then_some(kept)
}

/// Widths alternate between black and white, black first.
fn from_widths(widths: impl IntoIterator<Item = usize>) -> Vec<bool> {
    let runs = widths.into_iter().enumerate();
    runs.flat_map(|(place, width)| std::iter::repeat_n(place % 2 == 0, width)).collect()
}

fn joined(notices: [Option<&str>; 2]) -> Option<String> {
    let kept: Vec<&str> = notices.into_iter().flatten().collect();
    (!kept.is_empty()).then(|| kept.join(", "))
}

/// Left half of EAN-13 with odd parity. The other two sets are this one reversed or inverted.
const EAN: [u8; 10] = [0b0001101, 0b0011001, 0b0010011, 0b0111101, 0b0100011, 0b0110001, 0b0101111, 0b0111011, 0b0110111, 0b0001011];
/// Which of the six left digits have even parity, by the first digit.
const PARITY: [u8; 10] = [0b000000, 0b001011, 0b001101, 0b001110, 0b010011, 0b011001, 0b011100, 0b010101, 0b010110, 0b011010];

/// Weights 3 and 1 in turn, starting with 3 at the last digit.
pub fn check_digit(body: &[u8]) -> u8 {
    let sum: u32 = body.iter().rev().enumerate().map(|(n, d)| u32::from(*d) * if n % 2 == 0 { 3 } else { 1 }).sum();
    ((10 - sum % 10) % 10) as u8
}

fn ean13(input: &str) -> Encoded {
    let hint = "Enter 12 digits, or 13 with the check digit";
    let Some(text) = digits(input) else {
        return refuse("EAN-13 holds digits only", hint);
    };
    if !matches!(text.len(), 12 | 13) {
        return refuse(format!("EAN-13 needs 12 or 13 digits, this has {}", text.len()), hint);
    }
    let mut all: Vec<u8> = text.bytes().map(|b| b - b'0').collect();
    let given = all.get(12).copied();
    all.truncate(12);
    let check = check_digit(&all);
    all.push(check);

    let mut modules = Vec::with_capacity(95);
    let mut push = |bits: u8, count: u32| modules.extend((0..count).rev().map(|n| bits >> n & 1 == 1));
    push(0b101, 3);
    for (place, digit) in all[1..7].iter().enumerate() {
        let odd = EAN[usize::from(*digit)];
        let even = PARITY[usize::from(all[0])] >> (5 - place) & 1 == 1;
        // Even parity is the right-hand pattern read backwards.
        push(if even { (!odd << 1).reverse_bits() & 0x7f } else { odd }, 7);
    }
    push(0b01010, 5);
    for digit in &all[7..] {
        push(!EAN[usize::from(*digit)] & 0x7f, 7);
    }
    push(0b101, 3);

    let mut code = Barcode::new(all.iter().map(|d| char::from(b'0' + d)).collect(), modules);
    code.ean = true;
    code.notice = given.is_none().then(|| "Check digit added".into());
    code.warning = given.filter(|g| *g != check).map(|g| format!("The check digit {g} was wrong and is now {check}"));
    let how = if given == Some(check) { "correct" } else { "calculated" };
    code.facts = vec![("Check digit", format!("{check} ({how})"))];
    Ok(code)
}

/// Wide elements of each digit, two out of five.
const ITF: [&str; 10] = ["00110", "10001", "01001", "11000", "00101", "10100", "01100", "00011", "10010", "01010"];

fn width(wide: u8) -> usize {
    if wide == b'1' { WIDE } else { 1 }
}

fn itf(input: &str) -> Encoded {
    let hint = "Enter digits. An odd number of them gets a 0 in front.";
    let Some(text) = digits(input).filter(|t| !t.is_empty()) else {
        return refuse("ITF holds digits only", hint);
    };
    check_length("ITF", "digits", text.len())?;
    let odd = text.len() % 2 == 1;
    let code = if odd { format!("0{text}") } else { text };
    let mut widths = vec![1; 4];
    for pair in code.as_bytes().as_chunks::<2>().0 {
        let [black, white] = [pair[0], pair[1]].map(|d| ITF[usize::from(d - b'0')].bytes());
        widths.extend(black.zip(white).flat_map(|(b, w)| [width(b), width(w)]));
    }
    widths.extend([WIDE, 1, 1]);
    let count = code.len();
    let mut code = Barcode::new(code, from_widths(widths));
    code.notice = odd.then(|| "Leading zero added".into());
    code.facts = vec![("Digits", count.to_string())];
    Ok(code)
}

const NW7: [(char, &str); 20] = [
    ('0', "0000011"), ('1', "0000110"), ('2', "0001001"), ('3', "1100000"), ('4', "0010010"),
    ('5', "1000010"), ('6', "0100001"), ('7', "0100100"), ('8', "0110000"), ('9', "1001000"),
    ('-', "0001100"), ('$', "0011000"), (':', "1000101"), ('/', "1010001"), ('.', "1010100"),
    ('+', "0010101"), ('A', "0011010"), ('B', "0101001"), ('C', "0001011"), ('D', "0001110"),
];

const CODE39: [(char, &str); 44] = [
    ('0', "000110100"), ('1', "100100001"), ('2', "001100001"), ('3', "101100000"), ('4', "000110001"),
    ('5', "100110000"), ('6', "001110000"), ('7', "000100101"), ('8', "100100100"), ('9', "001100100"),
    ('A', "100001001"), ('B', "001001001"), ('C', "101001000"), ('D', "000011001"), ('E', "100011000"),
    ('F', "001011000"), ('G', "000001101"), ('H', "100001100"), ('I', "001001100"), ('J', "000011100"),
    ('K', "100000011"), ('L', "001000011"), ('M', "101000010"), ('N', "000010011"), ('O', "100010010"),
    ('P', "001010010"), ('Q', "000000111"), ('R', "100000110"), ('S', "001000110"), ('T', "000010110"),
    ('U', "110000001"), ('V', "011000001"), ('W', "111000000"), ('X', "010010001"), ('Y', "110010000"),
    ('Z', "011010000"), ('-', "010000101"), ('.', "110000100"), (' ', "011000100"), ('$', "010101000"),
    ('/', "010100010"), ('+', "010001010"), ('%', "000101010"), ('*', "010010100"),
];

/// Characters separated by one narrow white module.
fn spaced(text: &str, table: &[(char, &str)]) -> Vec<bool> {
    let mut widths = Vec::new();
    for c in text.chars() {
        let Some((_, pattern)) = table.iter().find(|(known, _)| *known == c) else { continue };
        if !widths.is_empty() {
            widths.push(1);
        }
        widths.extend(pattern.bytes().map(width));
    }
    from_widths(widths)
}

fn nw7(input: &str) -> Encoded {
    let hint = "Use digits and - $ : / . + with an optional letter A to D at both ends";
    let text = half_width(input).trim().to_uppercase();
    let letter = |c: char| ('A'..='D').contains(&c);
    let framed = text.chars().count() >= 3 && text.starts_with(letter) && text.ends_with(letter);
    let (start, data, stop) = if framed { (&text[..1], &text[1..text.len() - 1], &text[text.len() - 1..]) } else { ("A", text.as_str(), "A") };
    if data.is_empty() {
        return refuse("NW-7 needs a value", hint);
    }
    check_length("NW-7", "characters", data.chars().count())?;
    if let Some(bad) = data.chars().find(|c| !c.is_ascii_digit() && !"-$:/.+".contains(*c)) {
        return refuse(format!("NW-7 has no sign for \"{bad}\""), hint);
    }
    let code = format!("{start}{data}{stop}");
    let modules = spaced(&code, &NW7);
    let mut result = Barcode::new(code, modules);
    result.notice = (!framed).then(|| "Start and stop letters added".into());
    result.facts = vec![("Data", data.to_owned()), ("Start and stop", format!("{start} and {stop}"))];
    Ok(result)
}

fn code39(input: &str) -> Encoded {
    let hint = "Use A-Z, digits, spaces and - . $ / + %";
    let wide = half_width(input);
    let trimmed = wide.trim();
    let text = trimmed.to_uppercase();
    if text.is_empty() {
        return refuse("CODE39 needs a value", hint);
    }
    check_length("CODE39", "characters", text.chars().count())?;
    // The star only marks the start and the stop.
    if let Some(bad) = text.chars().find(|c| *c == '*' || !CODE39.iter().any(|(known, _)| known == c)) {
        return refuse(format!("CODE39 has no sign for \"{bad}\""), hint);
    }
    let modules = spaced(&format!("*{text}*"), &CODE39);
    let mut code = Barcode::new(text.clone(), modules);
    code.notice = joined([(trimmed.len() != wide.len()).then_some("Outer spaces removed"), (text != trimmed).then_some("Changed to capitals")]);
    code.facts = vec![("Characters", text.len().to_string())];
    Ok(code)
}

/// Element widths of the CODE128 symbols 0 to 105. The stop symbol is `STOP`.
const CODE128: [&str; 106] = [
    "212222", "222122", "222221", "121223", "121322", "131222", "122213", "122312", "132212", "221213", "221312",
    "231212", "112232", "122132", "122231", "113222", "123122", "123221", "223211", "221132", "221231", "213212",
    "223112", "312131", "311222", "321122", "321221", "312212", "322112", "322211", "212123", "212321", "232121",
    "111323", "131123", "131321", "112313", "132113", "132311", "211313", "231113", "231311", "112133", "112331",
    "132131", "113123", "113321", "133121", "313121", "211331", "231131", "213113", "213311", "213131", "311123",
    "311321", "331121", "312113", "312311", "332111", "314111", "221411", "431111", "111224", "111422", "121124",
    "121421", "141122", "141221", "112214", "112412", "122114", "122411", "142112", "142211", "241211", "221114",
    "413111", "241112", "134111", "111242", "121142", "121241", "114212", "124112", "124211", "411212", "421112",
    "421211", "212141", "214121", "412121", "111143", "111341", "131141", "114113", "114311", "411113", "411311",
    "113141", "114131", "311141", "411131", "211412", "211214", "211232",
];
const STOP: &str = "2331112";

/// A: capitals and control characters. B: all printable characters. C: pairs of digits.
#[derive(Clone, Copy, PartialEq)]
enum Set {
    A,
    B,
    C,
}

impl Set {
    fn start(self) -> usize {
        match self {
            Set::A => 103,
            Set::B => 104,
            Set::C => 105,
        }
    }

    /// The symbol that switches to this set.
    fn switch(self) -> usize {
        match self {
            Set::A => 101,
            Set::B => 100,
            Set::C => 99,
        }
    }

    fn letter(self) -> &'static str {
        ["A", "B", "C"][self.start() - 103]
    }
}

/// The symbols of an ASCII text with start, check and stop symbol left out of `values`.
struct Symbols {
    values: Vec<usize>,
    sets: Vec<Set>,
}

fn symbols(text: &[u8]) -> Symbols {
    let run = |from: usize| text[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut values = Vec::new();
    let mut sets: Vec<Set> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let digits = run(at);
        let ends = at + digits == text.len();
        let current = sets.last().copied();
        // Pairs of digits pay for the switch from four at an end and from six in the middle.
        let pays = match current {
            Some(Set::C) => digits >= 2,
            None => digits >= 4 || (digits == 2 && ends),
            Some(_) => digits >= 6 || (ends && digits >= 4),
        };
        // An odd digit goes first in the set that is already on.
        let pairs = pays && !(digits % 2 == 1 && matches!(current, Some(Set::A | Set::B)));
        let next = match text[at] {
            _ if pairs => Set::C,
            0..=31 => Set::A,
            96..=127 => Set::B,
            _ => current.filter(|set| *set != Set::C).unwrap_or(Set::B),
        };
        if current != Some(next) {
            if current.is_some() {
                values.push(next.switch());
            }
            sets.push(next);
        }
        let byte = usize::from(text[at]);
        values.push(match next {
            Set::C => (byte - 48) * 10 + usize::from(text[at + 1]) - 48,
            Set::A if byte < 32 => byte + 64,
            _ => byte - 32,
        });
        at += if next == Set::C { 2 } else { 1 };
    }
    Symbols { values, sets }
}

/// CODE128 for any ASCII text, exactly as it is.
pub fn exact(text: &str) -> Encoded {
    let hint = "Use letters without accents, digits and common signs";
    if let Some(bad) = text.chars().find(|c| !c.is_ascii()) {
        return refuse(format!("A barcode has no sign for \"{bad}\""), hint);
    }
    if text.is_empty() {
        return refuse("CODE128 needs a value", hint);
    }
    check_length("CODE128", "characters", text.len())?;
    let Symbols { values, sets } = symbols(text.as_bytes());
    let start = sets.first().map_or(Set::B, |set| *set).start();
    let check = (start + values.iter().enumerate().map(|(n, v)| v * (n + 1)).sum::<usize>()) % 103;
    let order = std::iter::once(start).chain(values).chain([check]);
    let widths = order.flat_map(|value| CODE128[value].bytes()).chain(STOP.bytes()).map(|b| usize::from(b - b'0'));
    let mut code = Barcode::new(text.to_owned(), from_widths(widths));
    let used = sets.iter().map(|set| set.letter()).collect::<Vec<_>>().join(", ");
    code.facts = vec![
        ("Characters", text.len().to_string()),
        ("Code sets", used),
        ("Check value", check.to_string()),
    ];
    Ok(code)
}

fn code128(input: &str) -> Encoded {
    let wide = half_width(input);
    let text = wide.trim();
    if let Some(bad) = text.chars().find(|c| !matches!(c, ' '..='~')) {
        let hint = "Use letters without accents, digits and common signs";
        let reason = if bad.is_control() { "Line breaks and tabs cannot be encoded here".into() } else { format!("CODE128 has no sign for \"{bad}\"") };
        return refuse(reason, hint);
    }
    let mut code = exact(text)?;
    code.notice = joined([(text.len() != wide.len()).then_some("Outer spaces removed"), None]);
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(code: &Barcode) -> String {
        code.modules.iter().map(|b| if *b { '1' } else { '0' }).collect()
    }

    fn refused(result: Encoded) -> String {
        result.err().map(|r| r.reason).unwrap_or_default()
    }

    #[test]
    fn ean13_matches_a_published_example() {
        // 4006381333931 is the usual textbook example.
        let code = ean13("400638133393").unwrap();
        assert_eq!(code.code, "4006381333931");
        assert_eq!(
            bits(&code),
            "101 0001101 0100111 0101111 0111101 0001001 0110011 01010 1000010 1000010 1000010 1110100 1000010 1100110 101".replace(' ', "")
        );
        assert_eq!(code.notice.as_deref(), Some("Check digit added"));
        assert!(ean13("4006381333931").unwrap().warning.is_none());
        let corrected = ean13("4006381333930").unwrap();
        assert_eq!(corrected.code, "4006381333931");
        assert!(corrected.warning.unwrap().contains("wrong"));
        assert_eq!(ean13("４912-3456 7890").unwrap().code, "4912345678904");
        assert!(refused(ean13("123")).contains("3"));
        assert!(refused(ean13("12345678901a")).contains("digits only"));
    }

    #[test]
    fn ean13_layout_keeps_the_standard_quiet_zones() {
        let layout = ean13("4006381333931").unwrap().layout();
        assert_eq!(layout.width, 11 + 95 + 7);
        assert_eq!((layout.bars[0].x, layout.bars[0].guard), (11, true));
        assert_eq!(layout.bars.iter().filter(|b| b.guard).count(), 6);
        assert_eq!(layout.texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["4", "006381", "333931"]);
    }

    #[test]
    fn itf_interleaves_pairs_and_pads() {
        let code = itf("1").unwrap();
        assert_eq!((code.code.as_str(), code.notice.as_deref()), ("01", Some("Leading zero added")));
        // Start, 0 in black over 1 in white, stop.
        assert_eq!(bits(&code), format!("1010{}{}", "100010111011101000", "11101"));
        assert!(refused(itf(&"1".repeat(81))).contains("81"));
        assert!(itf("").is_err());
    }

    #[test]
    fn nw7_adds_or_keeps_the_frame() {
        assert_eq!(nw7("123").unwrap().code, "A123A");
        assert_eq!(nw7("b123c").unwrap().code, "B123C");
        // Every character is seven elements, two or three of them wide, plus the gaps.
        assert_eq!(bits(&nw7("0").unwrap()), "1011100010001 0 10101000111 0 1011100010001".replace(' ', ""));
        assert!(refused(nw7("12Ж")).contains('Ж'));
        assert!(nw7("AB").is_err() && nw7("").is_err() && nw7("A-B").is_ok());
    }

    #[test]
    fn code39_is_framed_with_stars() {
        let code = code39(" ab ").unwrap();
        assert_eq!(code.code, "AB");
        assert_eq!(code.notice.as_deref(), Some("Outer spaces removed, Changed to capitals"));
        // Four characters of 15 modules and three gaps.
        assert_eq!(code.modules.len(), 4 * 15 + 3);
        let star = "100010111011101";
        assert!(bits(&code).starts_with(star) && bits(&code).ends_with(star));
        assert!(refused(code39("A*B")).contains('*'));
        assert!(refused(code39("ß👋")).contains('👋'));
    }

    #[test]
    fn code128_picks_its_code_sets() {
        let used = |text: &str| symbols(text.as_bytes()).values;
        assert_eq!(used("PJJ123C"), [48, 42, 42, 17, 18, 19, 35]);
        assert_eq!(used("1234"), [12, 34]);
        assert_eq!(used("12345"), [12, 34, 100, 21]);
        assert_eq!(used("AB1234567"), [33, 34, 17, 99, 23, 45, 67]);
        assert_eq!(used("a\nB"), [65, 101, 74, 34]);
        assert_eq!(used("1234\nx"), [12, 34, 101, 74, 100, 88]);
        // Published example: PJJ123C in set A has check value 54; in set B it is one more.
        assert_eq!(exact("PJJ123C").unwrap().facts[2].1, "55");
        let code = code128("Hi").unwrap();
        assert_eq!(code.modules.len(), 11 * 4 + 13);
        assert!(bits(&code).starts_with("11010010000") && bits(&code).ends_with("1100011101011"));
        assert!(refused(code128("цена")).contains('ц'));
        assert!(refused(code128("a\tb")).contains("tabs"));
        assert!(refused(code128(&"x".repeat(81))).contains("81"));
        assert_eq!(exact(" a ").unwrap().code, " a ");
    }

    #[test]
    fn every_symbol_has_its_specified_width() {
        for pattern in CODE128 {
            assert_eq!(pattern.bytes().map(|b| b - b'0').sum::<u8>(), 11, "{pattern}");
        }
        for (_, pattern) in CODE39 {
            assert_eq!(pattern.bytes().filter(|b| *b == b'1').count(), 3, "{pattern}");
        }
        for pattern in ITF {
            assert_eq!(pattern.bytes().filter(|b| *b == b'1').count(), 2, "{pattern}");
        }
    }
}
