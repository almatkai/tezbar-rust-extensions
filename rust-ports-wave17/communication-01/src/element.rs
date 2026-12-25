//! Element: the periodic table and molar masses.
//!
//! Symbols, names and standard atomic weights are built in, so masses work without a network. The
//! longer facts come from the public Periodic-Table-JSON project and are kept for a month.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SOURCE: &str = "https://raw.githubusercontent.com/Bowserinator/Periodic-Table-JSON/master/PeriodicTableJSON.json";
const STORE: &str = "facts";
const MONTH: i64 = 30 * 24 * 3600;
const DEPTH: usize = 20;
const MOST: u64 = 1_000_000_000;
/// What is kept of each entry of the source.
const KEPT: [&str; 14] = [
    "number", "summary", "source", "electron_configuration_semantic", "electron_affinity", "density", "molar_heat", "melt", "boil", "phase", "period", "category",
    "appearance", "discovered_by",
];

/// By atomic number, from 1. For elements without a standard weight: the mass number of the
/// longest-lived isotope.
const ELEMENTS: [(&str, &str, f64); 118] = [
    ("H", "Hydrogen", 1.008), ("He", "Helium", 4.002_602), ("Li", "Lithium", 6.94), ("Be", "Beryllium", 9.012_183_1), ("B", "Boron", 10.81),
    ("C", "Carbon", 12.011), ("N", "Nitrogen", 14.007), ("O", "Oxygen", 15.999), ("F", "Fluorine", 18.998_403_162), ("Ne", "Neon", 20.1797),
    ("Na", "Sodium", 22.989_769_28), ("Mg", "Magnesium", 24.305), ("Al", "Aluminium", 26.981_538_4), ("Si", "Silicon", 28.085), ("P", "Phosphorus", 30.973_761_998),
    ("S", "Sulfur", 32.06), ("Cl", "Chlorine", 35.45), ("Ar", "Argon", 39.95), ("K", "Potassium", 39.0983), ("Ca", "Calcium", 40.078),
    ("Sc", "Scandium", 44.955_907), ("Ti", "Titanium", 47.867), ("V", "Vanadium", 50.9415), ("Cr", "Chromium", 51.9961), ("Mn", "Manganese", 54.938_043),
    ("Fe", "Iron", 55.845), ("Co", "Cobalt", 58.933_194), ("Ni", "Nickel", 58.6934), ("Cu", "Copper", 63.546), ("Zn", "Zinc", 65.38),
    ("Ga", "Gallium", 69.723), ("Ge", "Germanium", 72.63), ("As", "Arsenic", 74.921_595), ("Se", "Selenium", 78.971), ("Br", "Bromine", 79.904),
    ("Kr", "Krypton", 83.798), ("Rb", "Rubidium", 85.4678), ("Sr", "Strontium", 87.62), ("Y", "Yttrium", 88.905_838), ("Zr", "Zirconium", 91.224),
    ("Nb", "Niobium", 92.906_37), ("Mo", "Molybdenum", 95.95), ("Tc", "Technetium", 98.0), ("Ru", "Ruthenium", 101.07), ("Rh", "Rhodium", 102.905_49),
    ("Pd", "Palladium", 106.42), ("Ag", "Silver", 107.8682), ("Cd", "Cadmium", 112.414), ("In", "Indium", 114.818), ("Sn", "Tin", 118.71),
    ("Sb", "Antimony", 121.76), ("Te", "Tellurium", 127.6), ("I", "Iodine", 126.904_47), ("Xe", "Xenon", 131.293), ("Cs", "Caesium", 132.905_451_96),
    ("Ba", "Barium", 137.327), ("La", "Lanthanum", 138.905_47), ("Ce", "Cerium", 140.116), ("Pr", "Praseodymium", 140.907_66), ("Nd", "Neodymium", 144.242),
    ("Pm", "Promethium", 145.0), ("Sm", "Samarium", 150.36), ("Eu", "Europium", 151.964), ("Gd", "Gadolinium", 157.25), ("Tb", "Terbium", 158.925_354),
    ("Dy", "Dysprosium", 162.5), ("Ho", "Holmium", 164.930_329), ("Er", "Erbium", 167.259), ("Tm", "Thulium", 168.934_219), ("Yb", "Ytterbium", 173.045),
    ("Lu", "Lutetium", 174.9668), ("Hf", "Hafnium", 178.486), ("Ta", "Tantalum", 180.947_88), ("W", "Tungsten", 183.84), ("Re", "Rhenium", 186.207),
    ("Os", "Osmium", 190.23), ("Ir", "Iridium", 192.217), ("Pt", "Platinum", 195.084), ("Au", "Gold", 196.966_57), ("Hg", "Mercury", 200.592),
    ("Tl", "Thallium", 204.38), ("Pb", "Lead", 207.2), ("Bi", "Bismuth", 208.9804), ("Po", "Polonium", 209.0), ("At", "Astatine", 210.0),
    ("Rn", "Radon", 222.0), ("Fr", "Francium", 223.0), ("Ra", "Radium", 226.0), ("Ac", "Actinium", 227.0), ("Th", "Thorium", 232.0377),
    ("Pa", "Protactinium", 231.035_88), ("U", "Uranium", 238.028_91), ("Np", "Neptunium", 237.0), ("Pu", "Plutonium", 244.0), ("Am", "Americium", 243.0),
    ("Cm", "Curium", 247.0), ("Bk", "Berkelium", 247.0), ("Cf", "Californium", 251.0), ("Es", "Einsteinium", 252.0), ("Fm", "Fermium", 257.0),
    ("Md", "Mendelevium", 258.0), ("No", "Nobelium", 259.0), ("Lr", "Lawrencium", 266.0), ("Rf", "Rutherfordium", 267.0), ("Db", "Dubnium", 268.0),
    ("Sg", "Seaborgium", 269.0), ("Bh", "Bohrium", 270.0), ("Hs", "Hassium", 269.0), ("Mt", "Meitnerium", 278.0), ("Ds", "Darmstadtium", 281.0),
    ("Rg", "Roentgenium", 282.0), ("Cn", "Copernicium", 285.0), ("Nh", "Nihonium", 286.0), ("Fl", "Flerovium", 289.0), ("Mc", "Moscovium", 290.0),
    ("Lv", "Livermorium", 293.0), ("Ts", "Tennessine", 294.0), ("Og", "Oganesson", 294.0),
];

fn places(preferences: &Value) -> usize {
    if text(preferences, "decimalPlaces") == "3" { 3 } else { 2 }
}

// --- formulas ---------------------------------------------------------------------------------

/// Atoms by index in `ELEMENTS`, in the order they first appear.
type Atoms = Vec<(usize, u64)>;

fn add(atoms: &mut Atoms, element: usize, count: u64) -> Result<(), String> {
    if !atoms.iter().any(|(known, _)| *known == element) {
        atoms.push((element, 0));
    }
    for entry in atoms.iter_mut().filter(|(known, _)| *known == element) {
        entry.1 = entry.1.checked_add(count).filter(|total| *total <= MOST).ok_or("The numbers in this formula are too large")?;
    }
    Ok(())
}

struct Reader(std::iter::Peekable<std::vec::IntoIter<char>>);

impl Reader {
    /// The number at this place, 1 when there is none.
    fn count(&mut self) -> Result<u64, String> {
        let mut number: Option<u64> = None;
        while let Some(digit) = self.0.peek().and_then(|c| digit(*c)) {
            self.0.next();
            let next = number.unwrap_or(0).checked_mul(10).and_then(|n| n.checked_add(digit)).filter(|n| *n <= MOST);
            number = Some(next.ok_or("The numbers in this formula are too large")?);
        }
        match number {
            Some(0) => Err("A count cannot be 0".into()),
            number => Ok(number.unwrap_or(1)),
        }
    }

    /// Everything up to the bracket that closes this group, or up to the end.
    fn group(&mut self, close: Option<char>, depth: usize) -> Result<Atoms, String> {
        if depth > DEPTH {
            return Err("This formula has too many brackets inside each other".into());
        }
        // Parts such as those of CuSO4·5H2O, each with a number in front.
        let (mut all, mut part): (Atoms, Atoms) = (vec![], vec![]);
        let mut times = self.count()?;
        loop {
            match self.0.next() {
                None if close.is_none() => break,
                None => return Err(format!("The bracket “{}” is missing", close.unwrap_or(')'))),
                Some(c) if Some(c) == close => break,
                Some('·' | '•' | '*' | '.' | '⋅') => {
                    for (element, count) in part.drain(..) {
                        add(&mut all, element, count.saturating_mul(times))?;
                    }
                    times = self.count()?;
                }
                Some(open @ ('(' | '[' | '{')) => {
                    let end = match open {
                        '(' => ')',
                        '[' => ']',
                        _ => '}',
                    };
                    let inner = self.group(Some(end), depth + 1)?;
                    let count = self.count()?;
                    for (element, amount) in inner {
                        add(&mut part, element, amount.saturating_mul(count))?;
                    }
                }
                Some(first) if first.is_ascii_uppercase() => {
                    let mut symbol = first.to_string();
                    while let Some(next) = self.0.peek().copied().filter(char::is_ascii_lowercase) {
                        symbol.push(next);
                        self.0.next();
                    }
                    let element = ELEMENTS.iter().position(|(known, ..)| *known == symbol).ok_or_else(|| format!("There is no element “{symbol}”"))?;
                    let count = self.count()?;
                    add(&mut part, element, count)?;
                }
                Some(c) if c.is_ascii_lowercase() => return Err("Element symbols start with a capital letter, as in NaCl".into()),
                Some(c) => return Err(format!("“{c}” does not belong in a formula")),
            }
        }
        for (element, count) in part {
            add(&mut all, element, count.saturating_mul(times))?;
        }
        Ok(all)
    }
}

/// Ordinary digits and the small ones of H₂O.
fn digit(c: char) -> Option<u64> {
    c.to_digit(10).map(u64::from).or_else(|| ('₀'..='₉').contains(&c).then(|| u64::from(u32::from(c) - u32::from('₀'))))
}

fn atoms(formula: &str) -> Result<Atoms, String> {
    let letters: Vec<char> = formula.chars().filter(|c| !c.is_whitespace()).collect();
    if letters.len() > 300 {
        return Err("This formula is too long".into());
    }
    let atoms = Reader(letters.into_iter().peekable()).group(None, 0)?;
    if atoms.is_empty() { Err("Type a formula such as H2O or Ca(OH)2".into()) } else { Ok(atoms) }
}

#[allow(clippy::cast_precision_loss)] // Counts are at most 10^9.
fn mass(element: usize, count: u64) -> f64 {
    ELEMENTS[element].2 * count as f64
}

struct Molar {
    places: usize,
}

impl App for Molar {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["name"] = Value::Null;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let page = |rows| Page::new("Molar Mass", kit::list(rows, json!({"searchBarPlaceholder": "Formula, for example Ca(OH)2"})));
        if query.is_empty() {
            return page(vec![ui::empty("List.EmptyView", "Type a Formula", "For example H2O, Ca(OH)2 or CuSO4·5H2O.", &[])]);
        }
        let atoms = match atoms(query) {
            Ok(atoms) => atoms,
            Err(reason) => return page(vec![ui::empty("List.EmptyView", "Not a Formula", &reason, &[])]),
        };
        let shown = |mass: f64| format!("{mass:.*} g/mol", self.places);
        let total: f64 = atoms.iter().map(|(element, count)| mass(*element, *count)).sum();
        let name = text(screen, "name");
        let mut actions = vec![kit::copy(view, "Copy Molar Mass", &shown(total), "Copied the molar mass")];
        if name.is_empty() {
            actions.push(view.action("Ask AI for the Name", "name", query));
        } else {
            actions.push(kit::copy(view, "Copy Name", name, "Copied the name"));
        }
        let sum = Row { id: "total", title: &shown(total), subtitle: if name.is_empty() { query } else { name }, icon: kit::icon("calculator", "blue"), actions, ..Row::default() };
        let mut parts = vec![];
        for (element, count) in atoms {
            let (symbol, title, single) = ELEMENTS[element];
            let part = mass(element, count);
            let line = format!("{title} ({symbol}): {count} × {single} = {}", shown(part));
            parts.push(
                Row {
                    id: symbol,
                    title,
                    subtitle: symbol,
                    accessories: vec![kit::note(format!("{count} ×")), kit::note(shown(part)), kit::note(format!("{:.1} %", part / total * 100.0))],
                    actions: vec![kit::copy(view, "Copy Line", &line, "Copied the line")],
                    ..Row::default()
                }
                .build(),
            );
        }
        page(vec![ui::section("Molar Mass", vec![sum.build()]), ui::section("Elements", parts)])
    }

    async fn act(&self, ctx: &ExtensionContext, _verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let formula = data.as_str().unwrap_or_default();
        let prompt = format!("What is the usual English name of the chemical compound with the formula {formula}? Answer with the name alone. If it has none, answer with the word unknown.");
        let reply = ctx
            .host("host.ai.ask", json!({"prompt": prompt, "options": {"creativity": "low"}}))
            .await
            .map_err(|_| Fault::titled("No Answer", "The AI of Tezbar did not answer. Check that it is set up in the settings of Tezbar."))?;
        let answer = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
        let name = ui::clean_line(answer, 200).trim_end_matches('.').to_owned();
        if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
            return Err(Fault::titled("No Name", "The AI knows no name for this formula."));
        }
        screen["name"] = json!(name);
        Ok(After::Redraw)
    }
}

// --- the table --------------------------------------------------------------------------------

struct Table {
    places: usize,
}

/// The parts of the source this port shows, or `None` if it is not that file.
fn facts(source: &Value) -> Option<Value> {
    let entries = source["elements"].as_array()?;
    let kept = |entry: &Value| -> Value { KEPT.iter().map(|name| ((*name).to_owned(), entry[*name].clone())).collect::<serde_json::Map<_, _>>().into() };
    let known: Vec<Value> = entries.iter().filter(|entry| entry["number"].as_u64().is_some_and(|n| (1..=118).contains(&n))).map(kept).collect();
    (known.len() == ELEMENTS.len()).then(|| json!(known))
}

async fn fetched(ctx: &ExtensionContext, force: bool) -> Result<Value, String> {
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let fresh = saved["at"].as_i64().is_some_and(|at| at <= now && now - at < MONTH);
    if saved["elements"].is_array() && fresh && !force {
        return Ok(saved["elements"].clone());
    }
    let answer = async { kit::judge(kit::read(|| Request::get(SOURCE)).await?, "GitHub").map_err(String::from) }.await;
    match answer.and_then(|answer| facts(&answer).ok_or_else(|| "GitHub sent an unexpected list of elements.".into())) {
        Ok(elements) => {
            let copy = elements.clone();
            sdk::update_store(ctx, STORE, move |store| {
                *store = json!({"at": now, "elements": copy});
                Ok(())
            })
            .await?;
            Ok(elements)
        }
        Err(_) if saved["elements"].is_array() => Ok(saved["elements"].clone()),
        Err(error) => Err(error),
    }
}

impl App for Table {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let result = fetched(ctx, screen["forced"] == true).await;
        screen["offline"] = json!(result.as_ref().err());
        screen["facts"] = result.unwrap_or_default();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let known = kit::array(&screen["facts"]);
        let mut rows = vec![];
        for (index, (symbol, name, weight)) in ELEMENTS.iter().enumerate() {
            let number = index + 1;
            let facts = known.iter().find(|entry| entry["number"] == number).unwrap_or(&Value::Null);
            let weight = format!("{weight:.*}", self.places);
            let measure = |key: &str, unit: &str| kit::number(&facts[key]).map(|n| format!("{n} {unit}")).unwrap_or_default();
            let (configuration, affinity, density) = (kit::show(&facts["electron_configuration_semantic"]), measure("electron_affinity", "kJ/mol"), density(facts));
            let mut actions = vec![];
            if !text(facts, "source").is_empty() {
                actions.push(view.action("Open Article", "open", text(facts, "source")));
            }
            actions.push(kit::copy(view, "Copy Atomic Mass", &weight, "Copied the atomic mass"));
            for (title, value, said) in [
                ("Copy Electron Configuration", &configuration, "Copied the electron configuration"),
                ("Copy Electron Affinity", &affinity, "Copied the electron affinity"),
                ("Copy Density", &density, "Copied the density"),
            ] {
                if !value.is_empty() {
                    actions.push(kit::copy(view, title, value, said));
                }
            }
            actions.push(kit::refresh(view));
            let mut row = Row {
                id: symbol,
                title: name,
                subtitle: symbol,
                accessories: vec![kit::note(number.to_string())],
                keywords: vec![(*symbol).to_owned(), number.to_string(), text(facts, "category").to_owned()],
                actions,
                ..Row::default()
            }
            .build();
            let about = if screen["offline"].is_null() {
                ui::escape_markdown(&ui::bounded(text(facts, "summary"), 3000))
            } else {
                format!("*{}*", ui::escape_markdown(&format!("More facts need a connection: {}", kit::show(&screen["offline"]))))
            };
            let heat = |key: &str| kit::number(&facts[key]).map(|kelvin| format!("{kelvin} K ({:.1} °C)", kelvin - 273.15)).unwrap_or_default();
            let rows_aside = [
                ("Symbol", (*symbol).to_owned()),
                ("Atomic Number", number.to_string()),
                ("Atomic Mass", weight),
                ("Category", kit::title_case(text(facts, "category"))),
                ("Period", kit::show(&facts["period"])),
                ("Phase", kit::show(&facts["phase"])),
                ("Electron Configuration", configuration),
                ("Electron Affinity", affinity),
                ("Density", density),
                ("Molar Heat", measure("molar_heat", "J/(mol·K)")),
                ("Melting Point", heat("melt")),
                ("Boiling Point", heat("boil")),
                ("Appearance", kit::show(&facts["appearance"])),
                ("Discovered By", kit::show(&facts["discovered_by"])),
            ];
            kit::aside(&mut row, &format!("## {name}\n\n{about}"), &rows_aside);
            rows.push(row);
        }
        Page::new("Periodic Table", kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Name, symbol or atomic number"})))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

/// The source gives gases in grams per litre and everything else in grams per cubic centimetre.
fn density(facts: &Value) -> String {
    let unit = if text(facts, "phase").eq_ignore_ascii_case("gas") { "g/L" } else { "g/cm³" };
    kit::number(&facts["density"]).map(|n| format!("{n} {unit}")).unwrap_or_default()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let places = places(&payload["preferences"]);
    match command {
        "calculateMolarMass" => kit::serve(&Molar { places }, ctx, op, payload, state).await,
        _ => kit::serve(&Table { places }, ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(formula: &str) -> String {
        format!("{:.3}", atoms(formula).unwrap().into_iter().map(|(element, count)| mass(element, count)).sum::<f64>())
    }

    #[test]
    fn masses_of_known_compounds() {
        for (formula, expected) in [
            ("H2O", "18.015"), ("H₂O", "18.015"), ("NaCl", "58.440"), ("Ca(OH)2", "74.092"), ("Al2(SO4)3", "342.131"), ("K4[Fe(CN)6]", "368.346"),
            ("CuSO4·5H2O", "249.677"), ("CuSO4 * 5 H2O", "249.677"), ("C6H12O6", "180.156"), ("2H2O", "36.030"),
        ] {
            assert_eq!(total(formula), expected, "{formula}");
        }
        assert_eq!(atoms("CH3COOH").unwrap(), [(5, 2), (0, 4), (7, 2)]);
    }

    #[test]
    fn bad_formulas_say_why() {
        for (formula, reason) in [
            ("", "Type a formula"), ("Xx2", "“Xx”"), ("h2o", "capital"), ("(H2", "missing"), ("H2)", "“)”"), ("H0", "cannot be 0"), ("Вода", "“В”"), ("H2🙂", "“🙂”"),
            ("H99999999999999999999", "too large"), ("((((((((((((((((((((((H", "too many"), ("(H999999999)999999999", "too large"),
        ] {
            let said = atoms(formula).unwrap_err();
            assert!(said.contains(reason), "{formula}: {said}");
        }
        assert!(atoms(&"C".repeat(301)).is_err());
    }

    #[test]
    fn the_table_is_complete_and_only_the_whole_source_is_taken() {
        let mut symbols: Vec<_> = ELEMENTS.iter().map(|(symbol, ..)| symbol).collect();
        symbols.sort_unstable();
        symbols.dedup();
        assert_eq!(symbols.len(), 118);
        assert!(facts(&json!({"elements": [{"number": 1}]})).is_none() && facts(&json!([])).is_none());
        let source: Vec<Value> = (1..=119).map(|number| json!({"number": number, "summary": "s", "extra": 1})).collect();
        let kept = facts(&json!({"elements": source})).unwrap();
        assert_eq!((kept.as_array().unwrap().len(), &kept[0]["extra"], &kept[0]["summary"]), (118, &Value::Null, &json!("s")));
        assert_eq!(density(&json!({"density": 1.5, "phase": "Gas"})), "1.5 g/L");
    }
}
