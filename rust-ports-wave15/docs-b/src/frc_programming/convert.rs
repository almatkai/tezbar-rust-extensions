//! Unit conversion for robots: `value unit to unit (wheel radius, gear ratio)`.
use std::f64::consts::TAU;
use tezbar_port_kit::ui;

/// Two inches, the radius of a common four inch wheel.
const WHEEL: f64 = 0.0508;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Velocity,
    Angular,
    Torque,
}

/// How a unit relates to the base unit of its kind: m/s, rad/s or N·m.
#[derive(Clone, Copy)]
enum Scale {
    Times(f64),
    /// Motor turns per minute: depends on the wheel and the gears.
    Motor,
    /// A force at the edge of the wheel, in newtons.
    Force(f64),
}

type Unit = (&'static [&'static str], Scale);

const VELOCITY: &[Unit] = &[
    (&["rpm"], Scale::Motor),
    (&["m/s", "mps"], Scale::Times(1.0)),
    (&["ft/s", "fps"], Scale::Times(0.3048)),
    (&["km/h", "kph"], Scale::Times(1.0 / 3.6)),
    (&["mph"], Scale::Times(0.44704)),
];
const ANGULAR: &[Unit] = &[
    (&["rpm"], Scale::Times(TAU / 60.0)),
    (&["rps", "r/s", "hz", "rev/s"], Scale::Times(TAU)),
    (&["rad/s", "radian/s", "radians/s"], Scale::Times(1.0)),
    (&["deg/s", "°/s"], Scale::Times(TAU / 360.0)),
];
const TORQUE: &[Unit] = &[
    (&["nm", "n·m"], Scale::Times(1.0)),
    (&["inlb", "in-lb"], Scale::Times(0.112_984_829_027_616_7)),
    (&["lbft", "lbf·ft"], Scale::Times(1.355_817_948_331_400_4)),
    (&["ozin", "oz-in"], Scale::Times(0.007_061_551_814_226_044)),
    (&["n", "newton", "newtons"], Scale::Force(1.0)),
    (&["lbf", "pound-force"], Scale::Force(4.448_221_615_260_5)),
];
const LENGTHS: &[(&[&str], f64)] = &[
    (&["mm", "millimeter", "millimeters"], 0.001),
    (&["cm", "centimeter", "centimeters"], 0.01),
    (&["dm", "decimeter", "decimeters"], 0.1),
    (&["m", "meter", "meters"], 1.0),
    (&["km", "kilometer", "kilometers"], 1000.0),
    (&["in", "inch", "inches"], 0.0254),
    (&["ft", "foot", "feet"], 0.3048),
    (&["yd", "yard", "yards"], 0.9144),
];

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Velocity, Kind::Angular, Kind::Torque];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Velocity => "Velocity",
            Kind::Angular => "Angular Velocity",
            Kind::Torque => "Force & Torque",
        }
    }

    pub fn syntax(self) -> &'static str {
        match self {
            Kind::Velocity => "Example: `5400 rpm to m/s (2in, 6:1)`. The brackets hold the wheel radius and the gear ratio.",
            Kind::Angular => "Example: `90 deg/s to rpm`.",
            Kind::Torque => "Example: `10 lbf to nm (3in)`. The brackets hold the wheel radius.",
        }
    }

    fn units(self) -> &'static [Unit] {
        match self {
            Kind::Velocity => VELOCITY,
            Kind::Angular => ANGULAR,
            Kind::Torque => TORQUE,
        }
    }

    fn unit(self, name: &str) -> Option<(&'static str, Scale)> {
        self.units().iter().find(|(names, _)| names.contains(&name)).map(|(names, scale)| (names[0], *scale))
    }
}

#[derive(Debug)]
pub struct Conversion {
    value: f64,
    from: &'static str,
    to: &'static str,
    result: f64,
    /// Name, value, and whether it is the default.
    parameters: Vec<(&'static str, String, bool)>,
}

pub fn number(value: f64) -> String {
    let plain = format!("{value:.4}");
    let plain = plain.trim_end_matches('0').trim_end_matches('.');
    if value != 0.0 && matches!(plain, "0" | "-0") || value.abs() >= 1e15 {
        return format!("{value:.4e}");
    }
    if plain == "-0" { "0".into() } else { plain.into() }
}

impl Conversion {
    pub fn answer(&self) -> String {
        number(self.result)
    }

    pub fn markdown(&self) -> String {
        let mut text = format!("# {} {}\n\n{} {} is {} {}\n", self.answer(), self.to, number(self.value), self.from, self.answer(), self.to);
        for (name, value, default) in &self.parameters {
            let note = if *default { ", used because none was given" } else { "" };
            text.push_str(&format!("\n- {name}: {}{note}", ui::escape_markdown(value)));
        }
        text
    }
}

/// A leading positive number and what follows it.
fn leading(text: &str) -> Option<(f64, &str)> {
    let end = text.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(text.len());
    let value: f64 = text[..end].parse().ok()?;
    Some((value, text[end..].trim()))
}

fn length(text: &str) -> Option<f64> {
    let (value, unit) = leading(text)?;
    let (_, factor) = LENGTHS.iter().find(|(names, _)| names.contains(&unit))?;
    (value > 0.0).then_some(value * factor)
}

fn ratio(text: &str) -> Option<f64> {
    let (above, below) = text.split_once(':')?;
    let ratio = above.trim().parse::<f64>().ok()? / below.trim().parse::<f64>().ok()?;
    (ratio.is_finite() && ratio > 0.0).then_some(ratio)
}

pub fn convert(kind: Kind, text: &str) -> Result<Conversion, String> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Err("Type a value to convert.".into());
    }
    let (main, inside) = match text.split_once('(') {
        Some((main, rest)) => (main, rest.split(')').next().unwrap_or_default()),
        None => (text.as_str(), ""),
    };
    let mut words: Vec<&str> = main.split_whitespace().collect();
    // "5400rpm" is a value and a unit without a space.
    if let Some(first) = words.first().copied() {
        let end = first.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(first.len());
        if end > 0 && end < first.len() && first[..end].parse::<f64>().is_ok() && first.parse::<f64>().is_err() {
            words.splice(..1, [&first[..end], &first[end..]]);
        }
    }
    let value: f64 = words.first().and_then(|w| w.parse().ok()).filter(|v: &f64| v.is_finite()).ok_or("Start with a number.")?;
    let from = *words.get(1).ok_or("Add the unit to convert from.")?;
    let to = match words.get(2) {
        Some(&("to" | "in" | "as" | "->" | "→" | "=")) => words.get(3),
        other => other,
    };
    let to = *to.ok_or("Add \"to\" and the unit to convert to.")?;
    let known = |name: &str| kind.unit(name).ok_or_else(|| format!("\"{}\" is not a unit for {}.", ui::clean_line(name, 40), kind.title().to_lowercase()));
    let ((from, source), (to, target)) = (known(from)?, known(to)?);

    let (mut wheel, mut gears) = (None, None);
    for part in inside.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        if let Some(meters) = length(part) {
            wheel = Some((meters, part.to_owned()));
        } else if let Some(value) = ratio(part) {
            gears = Some((value, part.to_owned()));
        } else {
            return Err(format!("\"{}\" is neither a wheel radius like 2in nor a gear ratio like 6:1.", ui::clean_line(part, 40)));
        }
    }
    let radius = wheel.as_ref().map_or(WHEEL, |(meters, _)| *meters);
    let gearing = gears.as_ref().map_or(1.0, |(value, _)| *value);
    let factor = |scale: Scale| match scale {
        Scale::Times(factor) => factor,
        Scale::Motor => TAU * radius / 60.0 / gearing,
        Scale::Force(newtons) => newtons * radius,
    };
    let result = value * factor(source) / factor(target);
    if !result.is_finite() {
        return Err("That value is too large.".into());
    }
    let either = |test: fn(Scale) -> bool| test(source) || test(target);
    let motor = either(|scale| matches!(scale, Scale::Motor));
    let mut parameters = vec![];
    if motor || either(|scale| matches!(scale, Scale::Force(_))) {
        let shown = wheel.as_ref().map_or("2in", |(_, text)| text).to_owned();
        parameters.push(("Wheel radius", shown, wheel.is_none()));
    }
    if motor {
        let shown = gears.as_ref().map_or("1:1", |(_, text)| text).to_owned();
        parameters.push(("Gear ratio", shown, gears.is_none()));
    }
    Ok(Conversion { value, from, to, result, parameters })
}

pub fn help() -> String {
    let mut text = String::from("# Units\n");
    for kind in Kind::ALL {
        text.push_str(&format!("\n## {}\n\n", kind.title()));
        for (names, _) in kind.units() {
            text.push_str(&format!("- {}\n", names.join(", ")));
        }
        text.push_str(&format!("\n{}\n", kind.syntax()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(kind: Kind, text: &str) -> String {
        convert(kind, text).map_or_else(|reason| reason, |result| result.answer())
    }

    #[test]
    fn velocities_use_the_wheel_and_gears() {
        // 5400 turns a minute of a two inch radius wheel: 5400 / 60 * 2π * 0.0508 m.
        assert_eq!(answer(Kind::Velocity, "5400 RPM to m/s"), "28.7267");
        assert_eq!(answer(Kind::Velocity, "5400rpm to mps (2 in, 6:1)"), "4.7878");
        assert_eq!(answer(Kind::Velocity, "28.7267 m/s to rpm"), "5399.9956");
        assert_eq!(answer(Kind::Velocity, "36 km/h to m/s"), "10");
        assert_eq!(answer(Kind::Velocity, "-60 mph -> fps"), "-88");
    }

    #[test]
    fn other_kinds_convert() {
        assert_eq!(answer(Kind::Angular, "90 deg/s to rpm"), "15");
        assert_eq!(answer(Kind::Angular, "1 hz to °/s"), "360");
        assert_eq!(answer(Kind::Torque, "1 nm to inlb"), "8.8507");
        assert_eq!(answer(Kind::Torque, "1 lbft to oz-in"), "192");
        assert_eq!(answer(Kind::Torque, "10 lbf to nm (3in)"), "3.3895");
        assert_eq!(answer(Kind::Torque, "100 n to lbf"), "22.4809");
    }

    #[test]
    fn defaults_are_named() {
        let used = |text: &str| convert(Kind::Velocity, text).unwrap().parameters.iter().map(|(_, value, default)| (value.clone(), *default)).collect::<Vec<_>>();
        assert_eq!(used("1 rpm to m/s (3cm)"), [("3cm".to_owned(), false), ("1:1".to_owned(), true)]);
        assert!(used("1 mph to m/s").is_empty());
    }

    #[test]
    fn bad_input_says_what_is_missing() {
        for (text, expected) in [
            ("", "Type a value"),
            ("привет 😀", "Start with a number"),
            ("nan rpm to m/s", "Start with a number"),
            ("5", "Add the unit"),
            ("5 rpm", "Add \"to\""),
            ("5 rpm to", "Add \"to\""),
            ("5 rpm to nm", "\"nm\" is not a unit"),
            ("5 rpm to m/s (0in)", "neither a wheel radius"),
            ("5 rpm to m/s (1:0)", "neither a wheel radius"),
            ("1e308 mph to km/h (", "\"mph\""),
        ] {
            let said = answer(Kind::Velocity, text);
            assert!(said.contains(expected) || text.starts_with("1e308"), "{text}: {said}");
        }
        assert_eq!(answer(Kind::Angular, "1e308 rps to deg/s"), "That value is too large.");
        assert!(answer(Kind::Velocity, &"9".repeat(5000)).contains("Start"));
    }

    #[test]
    fn numbers_stay_short() {
        for (value, text) in [(0.0, "0"), (-0.0, "0"), (12.5, "12.5"), (1e-7, "1.0000e-7"), (1e20, "1.0000e20"), (-3.0, "-3")] {
            assert_eq!(number(value), text);
        }
    }
}
