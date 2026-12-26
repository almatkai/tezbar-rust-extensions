//! Shapes of maps: Well-Known Text and the hexadecimal Well-Known Binary, in two dimensions.
use super::Script;
use crate::kit::js_number;
use regex::{Captures, Regex};

type Points = Vec<[f64; 2]>;

const NAMES: [&str; 6] = ["POINT", "LINESTRING", "POLYGON", "MULTIPOINT", "MULTILINESTRING", "MULTIPOLYGON"];

/// Every shape as a list of polygons, a polygon being a list of rings. The simpler kinds have one of each.
struct Shape {
    kind: u32,
    parts: Vec<Vec<Points>>,
}

/// Changes every match, or gives the first complaint.
fn each(text: &str, pattern: &str, change: impl Fn(&str) -> Result<String, String>) -> Script {
    let regex = Regex::new(pattern).map_err(|error| error.to_string())?;
    let mut complaint = None;
    let out = regex.replace_all(text, |found: &Captures| {
        change(&found[0]).unwrap_or_else(|error| {
            complaint.get_or_insert(error);
            String::new()
        })
    });
    let out = out.into_owned();
    complaint.map_or(Ok(out.into()), Err)
}

struct Bytes<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl Bytes<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let (taken, rest) = self.bytes.split_first_chunk::<N>().ok_or("The binary data ends too early")?;
        self.bytes = rest;
        let mut taken = *taken;
        if !self.little {
            taken.reverse();
        }
        Ok(taken)
    }

    fn number(&mut self) -> Result<u32, String> {
        self.take().map(u32::from_le_bytes)
    }

    /// The byte order and the kind of a shape.
    fn head(&mut self) -> Result<u32, String> {
        self.little = match self.take::<1>()? {
            [0] => false,
            [1] => true,
            _ => return Err("The byte order of a shape is unknown".into()),
        };
        self.number()
    }

    fn point(&mut self) -> Result<[f64; 2], String> {
        Ok([f64::from_le_bytes(self.take()?), f64::from_le_bytes(self.take()?)])
    }

    /// As many things as the number in front says. Each takes bytes, so a wrong number ends soon.
    fn many<T>(&mut self, one: impl Fn(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        (0..self.number()?).map(|_| one(self)).collect()
    }

    fn rings(&mut self) -> Result<Vec<Points>, String> {
        self.many(|bytes| bytes.many(Self::point))
    }

    fn shape(&mut self) -> Result<Shape, String> {
        let kind = self.head()?;
        let inner = |bytes: &mut Self, wanted: u32| {
            let found = bytes.head()?;
            if found == wanted { Ok(()) } else { Err(format!("A part of a shape has the wrong kind {found}")) }
        };
        let parts = match kind {
            1 => vec![vec![vec![self.point()?]]],
            2 => vec![vec![self.many(Self::point)?]],
            3 => vec![self.rings()?],
            4 => vec![vec![self.many(|bytes| inner(bytes, 1).and_then(|()| bytes.point()))?]],
            5 => vec![self.many(|bytes| inner(bytes, 2).and_then(|()| bytes.many(Self::point)))?],
            6 => self.many(|bytes| inner(bytes, 3).and_then(|()| bytes.rings()))?,
            kind => return Err(format!("Shapes of the kind {kind} cannot be converted")),
        };
        Ok(Shape { kind, parts })
    }
}

impl Shape {
    fn text(&self) -> String {
        let points = |points: &Points| points.iter().map(|[x, y]| format!("{} {}", js_number(*x), js_number(*y))).collect::<Vec<_>>().join(", ");
        let rings = |rings: &Vec<Points>| rings.iter().map(|ring| format!("({})", points(ring))).collect::<Vec<_>>().join(", ");
        let inner = match self.kind {
            3 | 5 => self.parts.iter().map(rings).collect(),
            6 => self.parts.iter().map(|part| format!("({})", rings(part))).collect::<Vec<_>>().join(", "),
            _ => self.parts.iter().flatten().map(points).collect::<String>(),
        };
        let name = usize::try_from(self.kind).ok().and_then(|kind| NAMES.get(kind.checked_sub(1)?)).copied().unwrap_or_default();
        format!("{name} ({inner})")
    }

    /// Little endian, like the original.
    fn binary(&self) -> String {
        let mut out: Vec<u8> = vec![];
        let head = |out: &mut Vec<u8>, kind: u32| {
            out.push(1);
            out.extend(kind.to_le_bytes());
        };
        let count = |out: &mut Vec<u8>, count: usize| out.extend(u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes());
        let point = |out: &mut Vec<u8>, point: &[f64; 2]| out.extend(point.iter().flat_map(|value| value.to_le_bytes()));
        let line = |out: &mut Vec<u8>, points: &Points| {
            count(out, points.len());
            points.iter().for_each(|one| point(out, one));
        };
        head(&mut out, self.kind);
        if self.kind == 6 {
            count(&mut out, self.parts.len());
        }
        for rings in &self.parts {
            match self.kind {
                1 => rings.iter().flatten().for_each(|one| point(&mut out, one)),
                2 => rings.iter().for_each(|points| line(&mut out, points)),
                4 => {
                    count(&mut out, rings.iter().map(Vec::len).sum());
                    for one in rings.iter().flatten() {
                        head(&mut out, 1);
                        point(&mut out, one);
                    }
                }
                kind => {
                    if kind == 6 {
                        head(&mut out, 3);
                    }
                    count(&mut out, rings.len());
                    for ring in rings {
                        if kind == 5 {
                            head(&mut out, 2);
                        }
                        line(&mut out, ring);
                    }
                }
            }
        }
        out.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

fn from_hex(text: &str) -> Result<String, String> {
    let digits: Vec<u8> = text.chars().filter_map(|c| c.to_digit(16)).filter_map(|digit| u8::try_from(digit).ok()).collect();
    let bytes: Vec<u8> = digits.chunks(2).map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0)).collect();
    let mut bytes = Bytes { bytes: &bytes, little: true };
    let mut out = String::new();
    while !bytes.bytes.is_empty() {
        out.push_str(&bytes.shape()?.text());
    }
    Ok(out)
}

pub fn binary_to_text(text: &str) -> Script {
    // The byte order, then the kind with its lowest byte first or last.
    each(text, "(?i-u:(?:010[1-6]000000|000000000[1-6])[0-9a-f]+)", from_hex)
}

fn points(text: &str) -> Result<Points, String> {
    let point = |text: &str| {
        let values: Vec<f64> = text.split_whitespace().map(|value| value.parse::<f64>().ok().filter(|value| value.is_finite())).collect::<Option<_>>()?;
        <[f64; 2]>::try_from(values).ok()
    };
    text.split(',').map(|text| point(text).ok_or_else(|| format!("\"{}\" is no point with two numbers", text.trim()))).collect()
}

/// The parts between brackets on the highest level. Outside of them only commas may stand.
fn groups(text: &str) -> Result<Vec<&str>, String> {
    let (mut found, mut depth, mut start) = (vec![], 0usize, 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' => {
                depth += 1;
                if depth == 1 {
                    start = at + 1;
                }
            }
            ')' => {
                depth = depth.checked_sub(1).ok_or("There is a closing bracket too many in a shape")?;
                if depth == 0 {
                    found.push(&text[start..at]);
                }
            }
            c if depth == 0 && c != ',' && !c.is_whitespace() => return Err("Brackets are missing in a shape".into()),
            _ => {}
        }
    }
    if depth > 0 || found.is_empty() { Err("Brackets are missing in a shape".into()) } else { Ok(found) }
}

fn from_text(text: &str) -> Result<String, String> {
    let (name, rest) = text.split_once('(').ok_or("Brackets are missing in a shape")?;
    let kind = NAMES.iter().zip(1u32..).find(|(known, _)| **known == name.trim()).map(|(_, kind)| kind).ok_or("This shape is not known")?;
    // The pattern below ends with the last closing bracket.
    let inner = rest.trim_end().strip_suffix(')').ok_or("Brackets are missing in a shape")?;
    let rings = |text: &str| groups(text)?.into_iter().map(points).collect::<Result<Vec<_>, String>>();
    let parts = match kind {
        1 => {
            let points = points(inner)?;
            if points.len() != 1 {
                return Err("A point has more than one place".into());
            }
            vec![vec![points]]
        }
        // Its points may stand in brackets of their own.
        4 => vec![vec![points(&inner.replace(['(', ')'], " "))?]],
        2 => vec![vec![points(inner)?]],
        3 | 5 => vec![rings(inner)?],
        _ => groups(inner)?.into_iter().map(rings).collect::<Result<_, String>>()?,
    };
    Ok(Shape { kind, parts }.binary())
}

pub fn text_to_binary(text: &str) -> Script {
    each(text, r"(?:(?:MULTI)?(?:POINT|LINESTRING|POLYGON))[ \t\r\n]*\([()0-9\s,.eE+-]+\)", from_text)
}
