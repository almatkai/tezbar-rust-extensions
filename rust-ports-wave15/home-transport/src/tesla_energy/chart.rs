//! A small chart as SVG: an area for a day, bars for longer periods. Values below zero hang under
//! the zero line in a second colour.
const WIDTH: f64 = 520.0;
const HEIGHT: f64 = 150.0;
const TOP: f64 = 20.0;
const BOTTOM: f64 = 128.0;
const INK: &str = "#8a8f98";

pub struct Chart<'a> {
    pub values: &'a [f64],
    /// One per value. Empty ones are not drawn.
    pub labels: &'a [String],
    pub above: &'a str,
    pub below: &'a str,
    pub bars: bool,
    pub peak: String,
}

impl Chart<'_> {
    pub fn svg(&self) -> String {
        let most = self.values.iter().copied().fold(0.0, f64::max);
        let least = self.values.iter().copied().fold(0.0, f64::min);
        let scale = if most - least > 0.0 { (BOTTOM - TOP) / (most - least) } else { 0.0 };
        let zero = if scale > 0.0 { TOP + most * scale } else { BOTTOM };
        let slot = WIDTH / self.values.len().max(1) as f64;
        let mut out = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" viewBox="0 0 {WIDTH} {HEIGHT}">"##
        );
        if self.bars {
            for (index, value) in self.values.iter().enumerate().filter(|(_, value)| **value != 0.0) {
                let tall = value.abs() * scale;
                let (y, color) = if *value > 0.0 { (zero - tall, self.above) } else { (zero, self.below) };
                let x = (index as f64 + 0.15) * slot;
                out.push_str(&format!(r##"<rect x="{x:.1}" y="{y:.1}" width="{:.1}" height="{tall:.1}" rx="1.5" fill="{color}"/>"##, slot * 0.7));
            }
        } else {
            self.area(&mut out, |value| value.max(0.0), self.above, (scale, zero, slot));
            if least < 0.0 {
                self.area(&mut out, |value| value.min(0.0), self.below, (scale, zero, slot));
            }
        }
        out.push_str(&format!(r##"<path d="M0 {zero:.1}H{WIDTH}" stroke="{INK}" stroke-width="1"/>"##));
        for (index, label) in self.labels.iter().enumerate().filter(|(_, label)| !label.is_empty()) {
            let x = ((index as f64 + 0.5) * slot).clamp(16.0, WIDTH - 16.0);
            out.push_str(&format!(r##"<text x="{x:.1}" y="145" font-family="sans-serif" font-size="11" text-anchor="middle" fill="{INK}">{label}</text>"##));
        }
        if scale > 0.0 {
            out.push_str(&format!(r##"<text x="{:.1}" y="12" font-family="sans-serif" font-size="11" text-anchor="end" fill="{INK}">Peak {}</text>"##, WIDTH - 2.0, self.peak));
        }
        out + "</svg>"
    }

    fn area(&self, out: &mut String, part: fn(f64) -> f64, color: &str, (scale, zero, slot): (f64, f64, f64)) {
        let mut line = String::new();
        for (index, value) in self.values.iter().enumerate() {
            line.push_str(&format!("L{:.1} {:.1}", (index as f64 + 0.5) * slot, zero - part(*value) * scale));
        }
        let last = (self.values.len() as f64 - 0.5).max(0.5) * slot;
        out.push_str(&format!(
            r##"<path d="M{:.1} {zero:.1}{line}L{last:.1} {zero:.1}Z" fill="{color}" fill-opacity="0.35" stroke="{color}" stroke-width="1.5"/>"##,
            slot / 2.0
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(values: &[f64], bars: bool) -> String {
        let labels = vec!["M".to_owned(); values.len()];
        Chart { values, labels: &labels, above: "#111111", below: "#222222", bars, peak: "1 kWh".into() }.svg()
    }

    #[test]
    fn bars_hang_below_zero_in_the_second_colour() {
        let svg = draw(&[10.0, 0.0, -10.0], true);
        assert_eq!(svg.matches("<rect").count(), 2);
        assert!(svg.contains(r##"y="20.0" width="121.3" height="54.0" rx="1.5" fill="#111111""##), "{svg}");
        assert!(svg.contains(r##"y="74.0" width="121.3" height="54.0" rx="1.5" fill="#222222""##), "{svg}");
    }

    #[test]
    fn a_day_needs_the_second_area_only_below_zero() {
        assert_eq!(draw(&[1.0, 2.0], false).matches("<path").count(), 2);
        assert_eq!(draw(&[1.0, -2.0], false).matches("<path").count(), 3);
    }

    #[test]
    fn nothing_to_draw_is_still_a_picture() {
        for values in [&[][..], &[0.0, 0.0][..]] {
            let svg = draw(values, false);
            assert!(svg.ends_with("</svg>") && !svg.contains("NaN") && !svg.contains("inf") && !svg.contains("Peak"), "{svg}");
        }
    }
}
