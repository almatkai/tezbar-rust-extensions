//! Yield Calculator: how savings grow at an APY or APR, with monthly contributions.
use crate::kit;
use crate::scene::{Anchor, Point, Scene};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MAX_YEARS: f64 = 100.;
/// Above this a balance has no sensible cents and does not fit the chart.
const MAX_BALANCE: f64 = 1e15;
/// The value is the number of compounding periods in a year; 0 is simple interest.
const KINDS: [(&str, &str); 6] = [
    ("1", "APY"),
    ("365", "APR, daily compounding"),
    ("12", "APR, monthly compounding"),
    ("4", "APR, quarterly compounding"),
    ("2", "APR, half-yearly compounding"),
    ("0", "APR, simple interest"),
];

#[derive(Debug, PartialEq)]
struct Plan {
    deposit: f64,
    monthly: f64,
    rate: f64,
    periods: f64,
    years: f64,
}

#[derive(Clone, Copy)]
struct Moment {
    years: f64,
    deposited: f64,
    balance: f64,
}

impl Plan {
    /// What one unit of money becomes.
    fn growth(&self, years: f64) -> f64 {
        if self.periods == 0. {
            1. + self.rate * years
        } else {
            (1. + self.rate / self.periods).powf(self.periods * years)
        }
    }

    /// Contributions arrive at the end of each month and grow from then on.
    fn at(&self, years: f64) -> Moment {
        // The small addition keeps a whole month whole after a division by twelve.
        let months = (years * 12. + 1e-9).floor() as u32;
        let added: f64 = (1..=months).map(|month| self.monthly * self.growth((years - f64::from(month) / 12.).max(0.))).sum();
        Moment { years, deposited: self.deposit + self.monthly * f64::from(months), balance: self.deposit * self.growth(years) + added }
    }

    /// Yearly points, or monthly ones for a short time, always with the end.
    fn course(&self) -> Vec<Moment> {
        let steps = if self.years <= 2. { 12. } else { 1. };
        let count = (self.years * steps - 1e-9).ceil().max(1.) as u32;
        (0..count).map(|step| self.at(f64::from(step) / steps)).chain([self.at(self.years)]).collect()
    }
}

/// The plan, or the message for each wrong field.
fn read(form: &Value) -> Result<Plan, Value> {
    let mut errors = json!({});
    let mut number = |key: &str, group: Option<char>, good: fn(f64) -> bool, message: &str| {
        let value = kit::amount(ui::text(form, key), group).filter(|v| good(*v));
        if value.is_none() {
            errors[key] = json!(message);
        }
        value.unwrap_or_default()
    };
    let deposit = number("deposit", Some(','), |v| v > 0., "Enter an amount");
    let monthly = match ui::text(form, "monthly").trim() {
        "" => 0.,
        _ => number("monthly", Some(','), |_| true, "Enter an amount or leave it empty"),
    };
    let rate = number("rate", None, |_| true, "Enter a percentage") / 100.;
    let years = number("years", None, |v| v > 0. && v <= MAX_YEARS, "Enter a number of years up to 100");
    let periods = ui::text(form, "kind");
    let periods = KINDS.iter().find(|(value, _)| *value == periods).and_then(|(value, _)| value.parse().ok()).unwrap_or(1.);
    let plan = Plan { deposit, monthly, rate, periods, years };
    if errors == json!({}) {
        let balance = plan.at(years).balance;
        if balance.is_finite() && balance < MAX_BALANCE {
            return Ok(plan);
        }
        errors["rate"] = json!("The balance becomes too large to show");
    }
    Err(errors)
}

fn symbol(currency: &str) -> &'static str {
    match currency {
        "EUR" => "€",
        "GBP" => "£",
        "CHF" => "CHF ",
        "CAD" => "CA$",
        "AUD" => "A$",
        "JPY" => "¥",
        "INR" => "₹",
        "BRL" => "R$",
        "SGD" => "SGD ",
        _ => "$",
    }
}

fn money(value: f64, currency: &str) -> String {
    format!("{}{}", symbol(currency), kit::grouped(value, if currency == "JPY" { 0 } else { 2 }, ",", "."))
}

/// At most two decimals, without zeros at the end.
fn short(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn compact(value: f64) -> String {
    let units = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    match units.iter().find(|(size, _)| value >= *size) {
        Some((size, unit)) => format!("{}{unit}", short((value / size * 10.).round() / 10.)),
        None => short(value),
    }
}

/// The top of the scale: a round number that is still round when halved.
fn round_up(value: f64) -> f64 {
    let size = 10f64.powf(value.log10().floor());
    [1., 1.2, 1.6, 2., 2.4, 3., 4., 5., 6., 8.].into_iter().find(|step| step * size >= value).unwrap_or(10.) * size
}

/// Deposits and interest, one above the other.
fn chart(course: &[Moment]) -> String {
    const GREEN: u32 = 0x35c48d;
    const VIOLET: u32 = 0x9b7bff;
    let (left, right, top, bottom) = (70., 624., 22., 214.);
    let Some(end) = course.last() else { return String::new() };
    let peak = round_up(end.balance.max(1e-9));
    let place = |years: f64, amount: f64| -> Point { (left + years / end.years * (right - left), bottom - amount / peak * (bottom - top)) };
    let mut scene = Scene::new(640., 250.);
    scene.panel((0., 0.), (640., 250.), 12., 0x1d2027);
    for share in [0., 0.5, 1.] {
        let y = bottom - share * (bottom - top);
        scene.line(vec![(left, y), (right, y)], 0x3a3f4a, 1.);
        scene.number(&compact(peak * share), (left - 12., y - 5.), 10., Anchor::End, 0xaeb3bf);
    }
    let deposited: Vec<Point> = course.iter().map(|m| place(m.years, m.deposited)).collect();
    let balance: Vec<Point> = course.iter().map(|m| place(m.years, m.balance)).collect();
    scene.area([(left, bottom)].into_iter().chain(deposited.iter().copied()).chain([(right, bottom)]).collect(), GREEN, 0.3);
    scene.area(balance.iter().chain(deposited.iter().rev()).copied().collect(), VIOLET, 0.35);
    scene.line(deposited, GREEN, 2.);
    scene.line(balance, VIOLET, 2.);
    scene.number("0", (left, 228.), 10., Anchor::Start, 0xaeb3bf);
    scene.number(&short(end.years), (right, 228.), 10., Anchor::End, 0xaeb3bf);
    kit::svg_uri(&scene.svg())
}

fn form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let ids = vec![view.submit("Show Growth", "calculate", Value::Null)];
    let (values, errors) = (&state["form"], &state["errors"]);
    let field = |kind: &str, id: &str, title: &str, placeholder: &str| {
        let mut props = json!({"id": id, "title": title, "placeholder": placeholder, "value": ui::text(values, id)});
        if let Some(error) = errors[id].as_str() {
            props["error"] = json!(error);
        }
        ui::node(kind, props, vec![])
    };
    let mut kind = field("Form.Dropdown", "kind", "Type", "");
    kind["children"] = KINDS.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
    let fields = vec![
        field("Form.TextField", "deposit", "Deposit", "10,000"),
        field("Form.TextField", "monthly", "Added Monthly", "Optional"),
        field("Form.TextField", "rate", "Rate (%)", "5"),
        kind,
        field("Form.TextField", "years", "Years", "10"),
    ];
    view.finish(state, "Calculate Yield", ui::node("Form", json!({"actionIds": ids}), fields))
}

fn result(plan: &Plan, currency: &str, state: &mut Value) -> Value {
    let course = plan.course();
    let end = plan.at(plan.years);
    let interest = end.balance - end.deposited;
    let apy = short((plan.growth(1.) - 1.) * 100.);
    let markdown = format!(
        "# {}\n\n**{}** interest at {apy}% APY\n\n![Growth over time]({})\n\n🟩 Deposited {} · 🟪 Interest {} · {} {}",
        money(end.balance, currency),
        money(interest, currency),
        chart(&course),
        money(end.deposited, currency),
        money(interest, currency),
        short(plan.years),
        if plan.years == 1. { "year" } else { "years" },
    );
    let mut view = ui::View::default();
    let ids = vec![
        view.action("Copy Balance", "copy", format!("{:.2}", end.balance)),
        view.action("Copy Interest", "copy", format!("{interest:.2}")),
    ];
    let back = view.callback("form", Value::Null);
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids, "backActionId": back}), vec![]);
    view.finish(state, "Growth", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"form": {"kind": "1"}});
            Ok(form(state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await
            }
            Some((verb, _)) if verb == "calculate" => {
                let field = |id: &str| ui::bounded(ui::text(&payload["formValues"], id), 200);
                state["form"] =
                    json!({"deposit": field("deposit"), "monthly": field("monthly"), "rate": field("rate"), "kind": field("kind"), "years": field("years")});
                match read(&state["form"]) {
                    Ok(plan) => {
                        state["errors"] = Value::Null;
                        Ok(result(&plan, ui::text(&payload["preferences"], "currency"), state))
                    }
                    Err(errors) => {
                        state["errors"] = errors;
                        Ok(form(state))
                    }
                }
            }
            _ => Ok(form(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(deposit: f64, monthly: f64, rate: f64, periods: f64, years: f64) -> Plan {
        Plan { deposit, monthly, rate, periods, years }
    }

    fn cents(value: f64) -> f64 {
        (value * 100.).round() / 100.
    }

    #[test]
    fn money_grows_by_each_kind_of_rate() {
        assert_eq!(cents(plan(10_000., 0., 0.05, 1., 10.).at(10.).balance), 16_288.95);
        assert_eq!(cents(plan(10_000., 0., 0.05, 0., 10.).at(10.).balance), 15_000.);
        assert_eq!(cents(plan(10_000., 0., 0.05, 12., 10.).at(10.).balance), 16_470.09);
        // An ordinary annuity: 100 * ((1 + r)^12 - 1) / r with r = 1% a month.
        let year = plan(1., 100., 0.12, 12., 1.).at(1.);
        assert_eq!((cents(year.balance - 1.01f64.powi(12)), year.deposited), (1268.25, 1201.));
        assert_eq!(plan(5., 1., 0., 1., 0.5).at(7. / 12.).deposited, 12.);
    }

    #[test]
    fn the_course_reaches_the_end() {
        assert_eq!(plan(1., 0., 0.1, 1., 10.).course().len(), 11);
        assert_eq!(plan(1., 0., 0.1, 1., 1.).course().len(), 13);
        assert_eq!(plan(1., 0., 0.1, 1., 2.5).course().last().unwrap().years, 2.5);
        assert_eq!(plan(1., 0., 0.1, 1., 0.01).course().len(), 2);
    }

    #[test]
    fn the_form_explains_its_errors() {
        let form = |deposit: &str, rate: &str, years: &str| json!({"deposit": deposit, "rate": rate, "years": years, "kind": "12"});
        assert_eq!(read(&form("10,000", "4,125", "2.5")), Ok(plan(10_000., 0., 0.04125, 12., 2.5)));
        assert_eq!(read(&form("", "x", "101")).unwrap_err().as_object().unwrap().len(), 3);
        assert!(read(&form("1", "99999", "100")).unwrap_err()["rate"].as_str().unwrap().contains("too large"));
        assert!(read(&json!({"deposit": "1", "rate": "1", "years": "1", "monthly": "abc"})).unwrap_err()["monthly"].is_string());
    }

    #[test]
    fn amounts_are_written() {
        assert_eq!((money(1234.5, "USD"), money(1234.6, "JPY"), money(1., "CHF")), ("$1,234.50".into(), "¥1,235".into(), "CHF 1.00".into()));
        assert_eq!((compact(1_250_000.), compact(500.), compact(24_000.)), ("1.3M".into(), "500".into(), "24K".into()));
        assert_eq!((round_up(16_288.), round_up(1000.), round_up(9_100.)), (20_000., 1000., 10_000.));
    }
}
