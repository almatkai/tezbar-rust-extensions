//! Turns raw console bytes into readable text.
//!
//! Windows programs do not agree on an encoding: modern ones write UTF-8, `cmd` and the classic
//! tools write the OEM code page, some write the ANSI code page, and a few write UTF-16.

/// Whether the stream is UTF-16LE. Decided once, from its first bytes.
pub fn is_wide(start: &[u8]) -> bool {
    if start.starts_with(&[0xFF, 0xFE]) {
        return true;
    }
    let pairs = start.len().min(256) / 2;
    let ascii_pairs = start
        .as_chunks::<2>().0.iter()
        .take(pairs)
        .filter(|p| p[0] != 0 && p[0] < 0x80 && p[1] == 0)
        .count();
    pairs >= 2 && ascii_pairs * 2 > pairs
}

/// `complete` is false while the program still runs: a character cut in half at the end is then
/// left out instead of shown as garbage.
pub fn decode(bytes: &[u8], wide: bool, complete: bool) -> String {
    decode_with(bytes, wide, complete, code_page_oem, code_page_ansi)
}

fn decode_with(
    bytes: &[u8],
    wide: bool,
    complete: bool,
    oem: impl Fn(&[u8]) -> String,
    ansi: impl Fn(&[u8]) -> String,
) -> String {
    if wide {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        return String::from_utf16_lossy(&units).trim_start_matches('\u{FEFF}').to_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        match std::str::from_utf8(line) {
            Ok(text) => out.push_str(text),
            // Only the very last line can end inside a character.
            Err(error) if error.error_len().is_none() && !complete && error.valid_up_to() > 0 => {
                out.push_str(&String::from_utf8_lossy(&line[..error.valid_up_to()]));
            }
            Err(_) => {
                let first = oem(line);
                let second = ansi(line);
                out.push_str(if garbled(&first) && !garbled(&second) { &second } else { &first });
            }
        }
    }
    out.trim_start_matches('\u{FEFF}').to_owned()
}

/// ANSI text read as OEM turns letters into box-drawing pieces that sit inside words.
fn garbled(text: &str) -> bool {
    let boxed = |c: char| ('\u{2500}'..='\u{259F}').contains(&c);
    let chars: Vec<char> = text.chars().collect();
    let inside_word = chars
        .windows(2)
        .any(|p| (boxed(p[0]) && p[1].is_alphabetic()) || (p[0].is_alphabetic() && boxed(p[1])));
    // Real frames repeat a piece ("═══"); a word made of pieces does not.
    let word_of_pieces = chars
        .split(|c| !boxed(*c))
        .any(|run| run.len() >= 3 && run.windows(2).all(|p| p[0] != p[1]));
    inside_word || word_of_pieces
}

#[cfg(windows)]
fn code_page(page: u32, bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    let Ok(length) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    // SAFETY: both calls get the exact length of `bytes`; the second writes at most `size` units.
    unsafe {
        let size = MultiByteToWideChar(page, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0);
        if size <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut wide = vec![0u16; size as usize];
        let written = MultiByteToWideChar(page, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), size);
        wide.truncate(written.max(0) as usize);
        String::from_utf16_lossy(&wide)
    }
}

#[cfg(not(windows))]
fn code_page(_page: u32, bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn code_page_ansi(bytes: &[u8]) -> String {
    code_page(0, bytes)
}

fn code_page_oem(bytes: &[u8]) -> String {
    code_page(1, bytes)
}

/// Drops colour codes and applies carriage returns and backspaces, so that a progress bar is
/// one line and not hundreds.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut line = String::new();
    let mut returned = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1B}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1B}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => returned = true,
            '\n' => {
                out.push_str(&line);
                out.push('\n');
                line.clear();
                returned = false;
            }
            '\u{8}' => {
                line.pop();
            }
            c if c.is_control() && c != '\t' => {}
            c => {
                if std::mem::take(&mut returned) {
                    line.clear();
                }
                line.push(c);
            }
        }
    }
    out + &line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_and_utf16_are_recognised() {
        assert_eq!(decode("Привет 🙂\n".as_bytes(), false, true), "Привет 🙂\n");
        let wide: Vec<u8> = "WSL: да\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(is_wide(&wide));
        assert_eq!(decode(&wide, true, true), "WSL: да\r\n");
        assert!(!is_wide(b"plain text"));
        assert!(!is_wide(b""));
    }

    #[test]
    fn a_character_cut_at_the_end_waits_for_the_rest() {
        let bytes = "готово".as_bytes();
        assert_eq!(decode(&bytes[..bytes.len() - 1], false, false), "готов");
        assert_eq!(decode(bytes, false, false), "готово");
    }

    #[cfg(windows)]
    #[test]
    fn russian_console_code_pages_are_told_apart() {
        let read = |bytes: &[u8]| decode_with(bytes, false, true, |b| code_page(866, b), |b| code_page(1251, b));
        // "Привет, мир" and "ПРИВЕТ" in code page 866, then in 1251.
        assert_eq!(read(b"\x8F\xE0\xA8\xA2\xA5\xE2, \xAC\xA8\xE0\n"), "Привет, мир\n");
        assert_eq!(read(b"\x8F\x90\x88\x82\x85\x92"), "ПРИВЕТ");
        assert_eq!(read(b"\xCF\xF0\xE8\xE2\xE5\xF2, \xEC\xE8\xF0\n"), "Привет, мир\n");
        assert_eq!(read(b"\xCF\xD0\xC8\xC2\xC5\xD2"), "ПРИВЕТ");
        // A drawn frame stays a frame, and a UTF-8 line beside a legacy line keeps its text.
        assert_eq!(read(b"\xC9\xCD\xCD\xCD\xBB"), "╔═══╗");
        assert_eq!(read(b"\xD0\x94\xD0\xB0\n\x84\xA0\n"), "Да\nДа\n");
    }

    #[test]
    fn colours_and_progress_lines_are_cleaned() {
        assert_eq!(plain("\u{1B}[31mred\u{1B}[0m\r\nnext"), "red\nnext");
        assert_eq!(plain("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(plain("\u{1B}]0;title\u{7}ab\u{8}c"), "ac");
        assert_eq!(plain("\u{1B}"), "");
        assert_eq!(plain("\u{1B}[31"), "");
    }
}
