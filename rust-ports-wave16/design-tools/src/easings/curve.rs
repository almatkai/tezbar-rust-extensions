//! Easing curves: reading them, the position at a moment, and drawings of both.
use crate::shared;

/// Steps of time in the motion drawing.
const STEPS: usize = 12;
const COLOR: &str = "#5b8def";

/// A position and the share of the time at which it is reached, from 0 to 1.
pub type Stop = (f64, f64);

pub enum Curve {
    Bezier([f64; 4]),
    Linear(Vec<Stop>),
    Spring(Spring),
}

pub struct Spring {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit() || b".-+".contains(&b));
    text.parse().ok().filter(|n: &f64| plain && n.abs() <= 1000.0)
}

/// What is between the brackets of `name(…)`, or the text itself.
fn inside<'a>(text: &'a str, names: &[&str]) -> &'a str {
    let text = text.trim().trim_end_matches(';').trim_end();
    let bare = names.iter().find_map(|name| text.strip_prefix(name)?.trim_start().strip_prefix('('));
    bare.map_or(text, |bare| bare.strip_suffix(')').unwrap_or(bare))
}

/// Four numbers, or a whole `cubic-bezier(…)`.
pub fn parse_points(text: &str) -> Option<[f64; 4]> {
    let numbers: Vec<f64> = inside(text, &["cubic-bezier", "cubicBezier"]).split(',').map(number).collect::<Option<_>>()?;
    let points: [f64; 4] = numbers.try_into().ok()?;
    [points[0], points[2]].iter().all(|x| (0.0..=1.0).contains(x)).then_some(points)
}

/// The stops of a CSS `linear(…)`. Times that are left out are spread evenly.
pub fn parse_stops(text: &str) -> Option<Vec<Stop>> {
    let mut stops: Vec<(f64, Option<f64>)> = Vec::new();
    for part in inside(text, &["linear"]).split(',') {
        let words: Vec<&str> = part.split_whitespace().collect();
        let (times, values): (Vec<&str>, Vec<&str>) = words.into_iter().partition(|word| word.ends_with('%'));
        let [value] = values[..] else { return None };
        let value = number(value)?;
        let times: Vec<f64> = times.into_iter().map(|time| number(time.trim_end_matches('%'))).collect::<Option<_>>()?;
        match times[..] {
            [] => stops.push((value, None)),
            [one] => stops.push((value, Some(one / 100.0))),
            // Two times mean that the position stays the same between them.
            [from, to] => stops.extend([(value, Some(from / 100.0)), (value, Some(to / 100.0))]),
            _ => return None,
        }
    }
    let last = stops.len().checked_sub(1).filter(|last| (1..500).contains(last))?;
    stops[0].1 = stops[0].1.or(Some(0.0));
    stops[last].1 = stops[last].1.or(Some(1.0));
    let mut done: Vec<Stop> = Vec::new();
    for at in 0..=last {
        // The next known time, and how many stops share the way to it.
        let (ahead, next) = stops[at..].iter().enumerate().find_map(|(ahead, (_, time))| Some((ahead, (*time)?)))?;
        let before = done.last().map_or(0.0, |stop| stop.1);
        // Time never runs back.
        done.push((stops[at].0, (before + (next.max(before) - before) / (ahead + 1) as f64).max(before)));
        if ahead == 0 {
            done[at].1 = next.max(before);
        }
    }
    Some(done)
}

pub fn points(points: &[f64; 4]) -> String {
    points.map(|n| shared::short(n, 4)).join(", ")
}

pub fn stops(stops: &[Stop]) -> String {
    let stop = |(value, time): &Stop| format!("{} {}%", shared::short(*value, 4), shared::short(time * 100.0, 2));
    stops.iter().map(stop).collect::<Vec<_>>().join(", ")
}

impl Spring {
    /// `field` gives the text of `stiffness`, `damping` and `mass`.
    pub fn parse(field: impl Fn(&str) -> String) -> Result<Self, String> {
        let read = |key: &str, title: &str| {
            let number = shared::decimal(&field(key)).filter(|n| (0.001..=100_000.0).contains(n));
            number.ok_or_else(|| format!("{title} must be a number greater than 0"))
        };
        let spring = Self { stiffness: read("stiffness", "Stiffness")?, damping: read("damping", "Damping")?, mass: read("mass", "Mass")? };
        if spring.seconds() > 60.0 {
            return Err("This spring takes more than a minute to settle. Use more damping, or more stiffness.".into());
        }
        Ok(spring)
    }

    pub fn text(&self) -> String {
        format!("mass: {}, stiffness: {}, damping: {}", self.mass, self.stiffness, self.damping)
    }

    /// Speed of the free spring, and how strongly it is damped; 1 is the least without bouncing.
    fn nature(&self) -> (f64, f64) {
        ((self.stiffness / self.mass).sqrt(), self.damping / (2.0 * (self.stiffness * self.mass).sqrt()))
    }

    /// Until less than a hundredth of the way is left.
    fn seconds(&self) -> f64 {
        let (speed, ratio) = self.nature();
        let slowest = if ratio < 1.0 { speed * ratio } else { speed * (ratio - (ratio * ratio - 1.0).sqrt()) };
        7.0 / slowest
    }

    /// Milliseconds the easing needs to look like this spring.
    pub fn duration(&self) -> u64 {
        (self.seconds() * 1000.0).round() as u64
    }

    /// The way done after some seconds, from rest at 0 to 1.
    fn at(&self, seconds: f64) -> f64 {
        let (speed, ratio) = self.nature();
        let decay = (-ratio * speed * seconds).exp();
        if (ratio - 1.0).abs() < 1e-6 {
            return 1.0 - decay * (1.0 + speed * seconds);
        }
        if ratio < 1.0 {
            let turn = speed * (1.0 - ratio * ratio).sqrt();
            return 1.0 - decay * ((turn * seconds).cos() + ratio * speed / turn * (turn * seconds).sin());
        }
        let root = (ratio * ratio - 1.0).sqrt();
        let (slow, fast) = (-speed * (ratio - root), -speed * (ratio + root));
        1.0 - (fast * (slow * seconds).exp() - slow * (fast * seconds).exp()) / (fast - slow)
    }

    /// Enough stops to follow each swing.
    pub fn stops(&self) -> Vec<Stop> {
        let (speed, ratio) = self.nature();
        let swings = self.seconds() * speed * (1.0 - ratio * ratio).max(0.0).sqrt() / std::f64::consts::TAU;
        let count = ((swings * 10.0).ceil() as usize).clamp(24, 120);
        let stop = |n: usize| {
            let time = n as f64 / count as f64;
            (if n == count { 1.0 } else { self.at(time * self.seconds()) }, time)
        };
        (0..=count).map(stop).collect()
    }
}

fn between(stops: &[Stop], time: f64) -> f64 {
    let after = stops.iter().position(|stop| stop.1 >= time);
    match after {
        Some(0) => stops[0].0,
        Some(at) => {
            let (from, to) = (stops[at - 1], stops[at]);
            let part = if to.1 > from.1 { (time - from.1) / (to.1 - from.1) } else { 1.0 };
            from.0 + (to.0 - from.0) * part
        }
        None => stops.last().map_or(1.0, |stop| stop.0),
    }
}

impl Curve {
    /// The position after a share of the time.
    pub fn at(&self, time: f64) -> f64 {
        match self {
            Self::Bezier([x1, y1, x2, y2]) => {
                let along = |a: f64, b: f64, t: f64| 3.0 * (1.0 - t).powi(2) * t * a + 3.0 * (1.0 - t) * t * t * b + t.powi(3);
                let (mut low, mut high) = (0.0, 1.0);
                for _ in 0..40 {
                    let middle = (low + high) / 2.0;
                    if along(*x1, *x2, middle) < time { low = middle } else { high = middle }
                }
                along(*y1, *y2, (low + high) / 2.0)
            }
            Self::Linear(stops) => between(stops, time),
            Self::Spring(spring) => spring.at(time * spring.seconds()),
        }
    }

    /// The curve in a square with room above and below for curves that go past their ends.
    pub fn drawing(&self) -> String {
        let place = |x: f64, y: f64| format!("{:.2} {:.2}", 26.0 + 92.0 * x, 118.0 - 92.0 * y.clamp(-0.25, 1.25));
        let line = match self {
            Self::Bezier([x1, y1, x2, y2]) if [y1, y2].iter().all(|y| (-0.25..=1.25).contains(*y)) => {
                format!("M{} C{} {} {}", place(0.0, 0.0), place(*x1, *y1), place(*x2, *y2), place(1.0, 1.0))
            }
            _ => {
                let points = (0..=96).map(|n| f64::from(n) / 96.0).map(|time| place(time, self.at(time)));
                format!("M{}", points.collect::<Vec<_>>().join(" L"))
            }
        };
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"144\" height=\"144\" viewBox=\"0 0 144 144\" fill=\"none\">\
             <path d=\"M26 26H118M26 118H118\" stroke=\"#8e8e93\" stroke-width=\"1.5\" stroke-opacity=\"0.6\"/>\
             <path d=\"{line}\" stroke=\"currentColor\" stroke-width=\"5\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>"
        )
    }

    /// A dot after equal steps of time, darker the later it is.
    pub fn motion(&self) -> String {
        let dots = (0..=STEPS).map(|step| {
            let time = step as f64 / STEPS as f64;
            let x = 130.0 + 380.0 * self.at(time).clamp(-0.28, 1.28);
            format!("<circle cx=\"{x:.1}\" cy=\"30\" r=\"14\" fill=\"{COLOR}\" fill-opacity=\"{:.2}\"/>", 0.15 + 0.85 * time)
        });
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\" height=\"60\" viewBox=\"0 0 640 60\">\
             <path d=\"M130 30H510\" stroke=\"#8e8e93\" stroke-width=\"2\" stroke-opacity=\"0.6\"/>{}</svg>",
            dots.collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.001
    }

    #[test]
    fn points_are_read_from_any_notation() {
        for good in ["1,0.25,0.25,0.5", "cubic-bezier(1, .25, .25, .5);", " cubicBezier(1,0.25,0.25,0.5) ", "cubic-bezier (1,0.25,0.25,0.5"] {
            assert_eq!(parse_points(good), Some([1.0, 0.25, 0.25, 0.5]), "{good}");
        }
        for bad in ["", "1,2,3", "0,0,1,1,1", "-0.1,0,1,1", "0,0,1.1,1", "a,b,c,d", "0,NaN,1,1", "0,1e9,1,1", "линия", "ease-in"] {
            assert_eq!(parse_points(bad), None, "{bad}");
        }
    }

    #[test]
    fn missing_times_are_spread_evenly() {
        let read = |text: &str| parse_stops(text).map(|found| stops(&found));
        assert_eq!(read("linear(0, 0.25, 1);").as_deref(), Some("0 0%, 0.25 50%, 1 100%"));
        assert_eq!(read("0, 0.5 20%, 0.7, 0.8, 1").as_deref(), Some("0 0%, 0.5 20%, 0.7 46.67%, 0.8 73.33%, 1 100%"));
        assert_eq!(read("0, 1.2 20% 40%, 1").as_deref(), Some("0 0%, 1.2 20%, 1.2 40%, 1 100%"));
        assert_eq!(read("0, 1 60%, 0.5 30%, 1").as_deref(), Some("0 0%, 1 60%, 0.5 60%, 1 100%"));
        for bad in ["", "0.5", "0, x, 1", "0, 20%, 1", "0 1% 2% 3%, 1", "0,,1", "🎨, 1"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn positions_follow_the_curve() {
        let ease = Curve::Bezier([0.25, 0.1, 0.25, 1.0]);
        assert!(near(ease.at(0.0), 0.0) && near(ease.at(1.0), 1.0) && near(ease.at(0.5), 0.8024), "{}", ease.at(0.5));
        let line = Curve::Linear(vec![(0.0, 0.0), (2.0, 0.5), (1.0, 1.0)]);
        assert!(near(line.at(0.25), 1.0) && near(line.at(0.75), 1.5) && near(line.at(1.0), 1.0));
    }

    #[test]
    fn springs_bounce_only_with_little_damping() {
        let spring = |stiffness: f64, damping: f64| Spring { stiffness, damping, mass: 1.0 };
        let top = |spring: &Spring| spring.stops().iter().map(|stop| stop.0).fold(0.0, f64::max);
        // The first swing of this spring goes 16.3 % too far.
        assert!((top(&spring(100.0, 10.0)) - 1.163).abs() < 0.02);
        for damped in [spring(100.0, 20.0), spring(280.0, 60.0)] {
            assert!(top(&damped) <= 1.0 && near(damped.at(0.0), 0.0) && damped.at(damped.seconds()) > 0.99);
        }
        let stops = spring(100.0, 10.0).stops();
        assert_eq!((stops[0].0.abs() < 1e-9, stops[stops.len() - 1]), (true, (1.0, 1.0)));
        // Just beside the critical damping both formulas agree.
        assert!(near(spring(100.0, 20.0).at(0.1), spring(100.0, 20.001).at(0.1)));
    }

    #[test]
    fn springs_need_usable_numbers() {
        let read = |stiffness: &'static str, damping: &'static str| {
            Spring::parse(|key| match key { "stiffness" => stiffness, "damping" => damping, _ => "1" }.to_owned()).map(drop)
        };
        assert_eq!(read("550", "30"), Ok(()));
        assert!(read("0", "30").unwrap_err().starts_with("Stiffness") && read("5", "мало").unwrap_err().starts_with("Damping"));
        assert!(read("100", "0.01").unwrap_err().contains("minute"));
    }

    #[test]
    fn drawings_stay_in_their_frame() {
        let back = Curve::Bezier([0.68, -900.0, 0.265, 900.0]).drawing();
        let numbers = back.split(['L', 'M', ' ', '"', 'H']).filter_map(|part| part.parse::<f64>().ok());
        assert!(numbers.into_iter().all(|n| (0.0..=144.0).contains(&n)), "{back}");
        assert_eq!(Curve::Bezier([0.0, 0.0, 1.0, 1.0]).motion().matches("<circle").count(), STEPS + 1);
    }
}
