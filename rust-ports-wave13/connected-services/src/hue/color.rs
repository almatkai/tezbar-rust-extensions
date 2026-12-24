//! Colour and white-temperature arithmetic. Temperatures are in mirek, as the bridge uses them.

pub const WARMEST: f64 = 500.0;
pub const COOLEST: f64 = 153.0;
/// A tenth of the range.
pub const STEP: f64 = (WARMEST - COOLEST) / 10.0;

pub const LEVELS: [u8; 11] = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10, 1];

/// Names and values from the CSS colour list.
pub const COLOURS: [(&str, &str); 24] = [
    ("Red", "#ff0000"),
    ("Crimson", "#dc143c"),
    ("Tomato", "#ff6347"),
    ("Coral", "#ff7f50"),
    ("Orange", "#ffa500"),
    ("Gold", "#ffd700"),
    ("Yellow", "#ffff00"),
    ("Khaki", "#f0e68c"),
    ("Lime", "#00ff00"),
    ("Spring Green", "#00ff7f"),
    ("Sea Green", "#2e8b57"),
    ("Aquamarine", "#7fffd4"),
    ("Turquoise", "#40e0d0"),
    ("Cyan", "#00ffff"),
    ("Sky Blue", "#87ceeb"),
    ("Dodger Blue", "#1e90ff"),
    ("Royal Blue", "#4169e1"),
    ("Blue", "#0000ff"),
    ("Indigo", "#4b0082"),
    ("Violet", "#ee82ee"),
    ("Magenta", "#ff00ff"),
    ("Deep Pink", "#ff1493"),
    ("Pink", "#ffc0cb"),
    ("Lavender", "#e6e6fa"),
];

pub fn rgb(hex: &str) -> Option<[u8; 3]> {
    let digits = hex.strip_prefix('#').filter(|d| d.len() == 6 && d.is_ascii())?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
}

/// sRGB to a point in the CIE xy diagram.
pub fn hex_to_xy(hex: &str) -> Option<(f64, f64)> {
    let [r, g, b] = rgb(hex)?.map(|c| {
        let c = f64::from(c) / 255.0;
        if c > 0.04045 { ((c + 0.055) / 1.055).powf(2.4) } else { c / 12.92 }
    });
    let x = 0.4124 * r + 0.3576 * g + 0.1805 * b;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = 0.0193 * r + 0.1192 * g + 0.9505 * b;
    let sum = x + y + z;
    (sum > 0.0).then(|| (x / sum, y / sum))
}

/// The brightest sRGB colour with this hue and saturation.
pub fn xy_to_hex(x: f64, y: f64) -> String {
    if !(x.is_finite() && y.is_finite()) || y <= 0.0 {
        return "#808080".into();
    }
    let (big_x, big_z) = (x / y, (1.0 - x - y) / y);
    let linear = [
        3.2406 * big_x - 1.5372 - 0.4986 * big_z,
        -0.9689 * big_x + 1.8758 + 0.0415 * big_z,
        0.0557 * big_x - 0.2040 + 1.0570 * big_z,
    ]
    .map(|c: f64| c.max(0.0));
    let most = linear.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    let [r, g, b] = linear.map(|c| {
        let c = c / most;
        let c = if c > 0.0031308 { 1.055 * c.powf(1.0 / 2.4) - 0.055 } else { 12.92 * c };
        (c.clamp(0.0, 1.0) * 255.0).round() as u8
    });
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The colour of a white light, from the usual cubic fit of the black-body curve.
fn white(mirek: f64) -> (f64, f64) {
    let t = (1e6 / mirek.clamp(100.0, 590.0)).clamp(1667.0, 25_000.0);
    let x = if t <= 4000.0 {
        -0.2661239e9 / t.powi(3) - 0.2343589e6 / t.powi(2) + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / t.powi(3) + 2.1070379e6 / t.powi(2) + 0.2226347e3 / t + 0.240390
    };
    let [a, b, c, d] = if t <= 2222.0 {
        [-1.1063814, -1.3481102, 2.18555832, -0.20219683]
    } else if t <= 4000.0 {
        [-0.9549476, -1.37418593, 2.09137015, -0.16748867]
    } else {
        [3.081758, -5.8733867, 3.75112997, -0.37001483]
    };
    (x, a * x.powi(3) + b * x.powi(2) + c * x + d)
}

pub fn mirek_to_hex(mirek: f64) -> String {
    let (x, y) = white(mirek);
    xy_to_hex(x, y)
}

/// The nearest white, or none when the colour is clearly not white.
pub fn xy_to_mirek(x: f64, y: f64) -> Option<f64> {
    let n = (x - 0.3320) / (0.1858 - y);
    let kelvin = 449.0 * n.powi(3) + 3525.0 * n.powi(2) + 6823.3 * n + 5520.33;
    let mirek = 1e6 / kelvin;
    let (near_x, near_y) = white(mirek);
    ((100.0..=600.0).contains(&mirek) && (near_x - x).hypot(near_y - y) < 0.03).then_some(mirek)
}

pub fn shift(mirek: f64, warmer: bool, least: f64, most: f64) -> f64 {
    let next = if warmer { mirek + STEP } else { mirek - STEP };
    next.max(least).min(most).round()
}

/// The next level up or down from the level closest to `brightness`.
pub fn next_level(brightness: f64, up: bool) -> u8 {
    let distance = |i: usize| (f64::from(LEVELS[i]) - brightness).abs();
    let near = (0..LEVELS.len()).min_by(|a, b| distance(*a).total_cmp(&distance(*b))).unwrap_or(0);
    let index = if up { near.saturating_sub(1) } else { (near + 1).min(LEVELS.len() - 1) };
    LEVELS[index]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_points_convert() {
        let (x, y) = hex_to_xy("#ffffff").unwrap();
        assert!((x - 0.3127).abs() < 0.001 && (y - 0.3290).abs() < 0.001);
        let (x, y) = hex_to_xy("#ff0000").unwrap();
        assert!((x - 0.64).abs() < 0.002 && (y - 0.33).abs() < 0.002);
        assert_eq!(xy_to_hex(0.64, 0.33), "#ff0000");
        assert_eq!(xy_to_hex(0.3, 0.0), "#808080");
        assert!(hex_to_xy("#000000").is_none());
        for bad in ["", "ff0000", "#ff00", "#gg0000", "#\u{44f}\u{44f}\u{44f}"] {
            assert!(rgb(bad).is_none(), "{bad}");
        }
        assert!(COLOURS.iter().all(|c| hex_to_xy(c.1).is_some()));
    }

    #[test]
    fn whites_round_trip_and_colours_are_not_white() {
        for mirek in [160.0, 250.0, 366.0, 454.0, 500.0] {
            let (x, y) = white(mirek);
            let back = xy_to_mirek(x, y).unwrap();
            assert!((back - mirek).abs() < 12.0, "{mirek} {back}");
        }
        assert!(xy_to_mirek(0.15, 0.06).is_none());
        assert!(xy_to_mirek(0.64, 0.33).is_none());
        assert!(xy_to_mirek(0.3, 0.1858).is_none());
    }

    #[test]
    fn steps_stay_in_range() {
        assert_eq!(shift(490.0, true, COOLEST, WARMEST), 500.0);
        assert_eq!(shift(160.0, false, COOLEST, WARMEST), 153.0);
        assert_eq!(shift(300.0, true, COOLEST, 454.0), 335.0);
        assert_eq!((next_level(48.0, true), next_level(48.0, false)), (60, 40));
        assert_eq!((next_level(100.0, true), next_level(0.4, false)), (100, 1));
    }
}
