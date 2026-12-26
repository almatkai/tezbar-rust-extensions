//! Made-up people, companies, vehicles and technical values.
use super::documents;
use crate::chance::{below, between, digits, fill, hex, pick};
use chrono::{Datelike, Duration, NaiveDate, Utc};

type Text = Result<String, String>;

const WOMEN: [&str; 24] = [
    "Ana", "Beatriz", "Camila", "Débora", "Eduarda", "Fernanda", "Gabriela", "Helena", "Isabela", "Joana", "Karina", "Larissa", "Marina", "Natália", "Olívia",
    "Patrícia", "Raquel", "Sofia", "Tatiana", "Vitória", "Lívia", "Mônica", "Renata", "Simone",
];
const MEN: [&str; 24] = [
    "André", "Bruno", "Caio", "Daniel", "Eduardo", "Felipe", "Gustavo", "Henrique", "Igor", "João", "Leonardo", "Marcelo", "Nelson", "Otávio", "Paulo", "Rafael",
    "Sérgio", "Tiago", "Vinícius", "William", "Antônio", "Diego", "Fábio", "Rodrigo",
];
const SURNAMES: [&str; 32] = [
    "Almeida", "Araújo", "Barbosa", "Cardoso", "Carvalho", "Castro", "Correia", "Costa", "Dias", "Fernandes", "Ferreira", "Freitas", "Gomes", "Gonçalves", "Lima",
    "Lopes", "Machado", "Martins", "Melo", "Mendes", "Moreira", "Nascimento", "Nunes", "Oliveira", "Pereira", "Pinto", "Ribeiro", "Rocha", "Santos", "Silva",
    "Souza", "Teixeira",
];
const MAIL: [&str; 6] = ["gmail.com", "hotmail.com", "outlook.com", "yahoo.com", "uol.com.br", "terra.com.br"];

/// Latin letters without accents, digits and `_`, for addresses.
pub fn plain(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            'á' | 'à' | 'â' | 'ã' => Some('a'),
            'é' | 'ê' => Some('e'),
            'í' => Some('i'),
            'ó' | 'ô' | 'õ' => Some('o'),
            'ú' | 'ü' => Some('u'),
            'ç' => Some('c'),
            ' ' => Some('_'),
            c if c.is_ascii_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

pub struct Person {
    pub name: String,
    pub man: bool,
    pub born: NaiveDate,
    pub email: String,
    pub father: String,
    pub mother: String,
}

pub fn full_name() -> Text {
    Ok(format!("{} {}", pick(if below(2)? == 0 { &MEN } else { &WOMEN })?, pick(&SURNAMES)?))
}

pub fn person() -> Result<Person, String> {
    let (man, family) = (below(2)? == 0, pick(&SURNAMES)?);
    let name = format!("{} {family}", pick(if man { &MEN } else { &WOMEN })?);
    Ok(Person {
        email: format!("{}@{}", plain(&name), pick(&MAIL)?),
        born: date(1950, 2002)?,
        father: format!("{} {family}", pick(&MEN)?),
        mother: format!("{} {}", pick(&WOMEN)?, pick(&SURNAMES)?),
        name,
        man,
    })
}

/// A day from the 1st to the 28th of any month of these years.
fn date(first: i32, last: i32) -> Result<NaiveDate, String> {
    let start = NaiveDate::from_ymd_opt(first, 1, 1).ok_or("Invalid date")?;
    let years = usize::try_from(last - first).unwrap_or_default();
    let months = u32::try_from(below((years + 1) * 12)?).map_err(|error| error.to_string())?;
    let day = i64::try_from(below(28)?).map_err(|error| error.to_string())?;
    start.checked_add_months(chrono::Months::new(months)).and_then(|date| date.checked_add_signed(Duration::days(day))).ok_or_else(|| "Invalid date".into())
}

/// The sign of the zodiac, in Portuguese.
pub fn sign(born: NaiveDate) -> &'static str {
    // The last day of each month that still belongs to the sign the month begins with.
    const SIGNS: [(u32, &str); 12] = [
        (19, "Capricórnio"),
        (18, "Aquário"),
        (20, "Peixes"),
        (19, "Áries"),
        (20, "Touro"),
        (20, "Gêmeos"),
        (22, "Câncer"),
        (22, "Leão"),
        (22, "Virgem"),
        (22, "Libra"),
        (21, "Escorpião"),
        (21, "Sagitário"),
    ];
    let month = usize::try_from(born.month0()).unwrap_or_default() % 12;
    let (last, sign) = SIGNS[month];
    if born.day() <= last { sign } else { SIGNS[(month + 1) % 12].1 }
}

/// A mobile number.
pub fn phone() -> Text {
    let number: String = digits(8)?.iter().map(|d| char::from(b'0' + d)).collect();
    let (left, right) = number.split_at(4);
    Ok(format!("({}{}) 9{left}-{right}", between(1, 9)?, between(1, 9)?))
}

pub struct Company {
    pub name: String,
    pub opened: NaiveDate,
    pub site: String,
    pub email: String,
}

pub fn company() -> Result<Company, String> {
    const KINDS: [&str; 6] = ["Companhia", "Grupo", "Indústria", "Comércio", "Serviços", "Consultoria"];
    const NAMES: [&str; 20] = [
        "Aroeira", "Bandeirante", "Bromélia", "Cajueiro", "Capivara", "Cerrado", "Estrela Azul", "Guará", "Horizonte Sul", "Ipê", "Jatobá", "Lagoa Clara",
        "Litoral", "Mandacaru", "Pantanal", "Pedra Branca", "Serra Verde", "Tucano", "Umbuzeiro", "Vale Novo",
    ];
    const TRADES: [&str; 16] = [
        "Alimentos", "Bebidas", "Calçados", "Construção", "Educação", "Energia", "Eventos", "Farmacêutica", "Informática", "Logística", "Móveis", "Saúde", "Seguros",
        "Têxtil", "Turismo", "Veículos",
    ];
    const BOXES: [&str; 8] = ["contato", "sac", "atendimento", "financeiro", "comercial", "rh", "vendas", "suporte"];
    let (name, trade) = (pick(&NAMES)?, pick(&TRADES)?);
    let short = plain(name).replace('_', "");
    let year = Utc::now().year();
    Ok(Company {
        name: if below(2)? == 0 { format!("{} {name} {trade}", pick(&KINDS)?) } else { format!("{name} {trade}") },
        opened: date(year - 20, year - 1)?,
        site: format!("www.{short}{}{}", plain(trade), pick(&[".com", ".com.br", ".net"])?),
        email: format!("{}@{short}.com.br", pick(&BOXES)?),
    })
}

pub struct Vehicle {
    pub brand: &'static str,
    pub model: &'static str,
    pub kind: &'static str,
    pub year: usize,
    pub color: &'static str,
    pub fuel: &'static str,
}

pub fn vehicle() -> Result<Vehicle, String> {
    const MODELS: [(&str, &str, &str); 24] = [
        ("Volkswagen", "Gol", "Carro"),
        ("Volkswagen", "Polo", "Carro"),
        ("Volkswagen", "Saveiro", "Carro"),
        ("Fiat", "Uno", "Carro"),
        ("Fiat", "Palio", "Carro"),
        ("Fiat", "Strada", "Carro"),
        ("Chevrolet", "Onix", "Carro"),
        ("Chevrolet", "Corsa", "Carro"),
        ("Chevrolet", "S10", "Carro"),
        ("Ford", "Ka", "Carro"),
        ("Ford", "Fiesta", "Carro"),
        ("Hyundai", "HB20", "Carro"),
        ("Toyota", "Corolla", "Carro"),
        ("Toyota", "Hilux", "Carro"),
        ("Honda", "Civic", "Carro"),
        ("Honda", "Fit", "Carro"),
        ("Renault", "Sandero", "Carro"),
        ("Nissan", "Kicks", "Carro"),
        ("Jeep", "Renegade", "Carro"),
        ("Honda", "CG 160", "Moto"),
        ("Honda", "Biz 125", "Moto"),
        ("Yamaha", "Factor 150", "Moto"),
        ("Yamaha", "Fazer 250", "Moto"),
        ("Suzuki", "Yes 125", "Moto"),
    ];
    const COLORS: [&str; 12] = ["Amarelo", "Azul", "Bege", "Branco", "Cinza", "Dourado", "Laranja", "Marrom", "Prata", "Preto", "Verde", "Vermelho"];
    const FUELS: [&str; 7] = ["Gasolina", "Etanol", "Diesel", "Flex", "Gás Natural", "Híbrido", "Elétrico"];
    let (brand, model, kind) = *pick(&MODELS)?;
    let last = usize::try_from(Utc::now().year()).unwrap_or(2024);
    Ok(Vehicle { brand, model, kind, year: between(1990, last)?, color: pick(&COLORS)?, fuel: pick(&FUELS)? })
}

pub struct Card {
    pub number: String,
    pub code: String,
    pub brand: &'static str,
    pub expires: String,
    pub holder: String,
}

pub fn card() -> Result<Card, String> {
    let visa = below(2)? == 0;
    let year = (usize::try_from(Utc::now().year()).unwrap_or(2024) + between(1, 6)?) % 100;
    Ok(Card {
        number: documents::card(visa)?,
        code: between(100, 999)?.to_string(),
        brand: if visa { "Visa" } else { "MasterCard" },
        expires: format!("{:02}-{year:02}", between(1, 12)?),
        holder: full_name()?,
    })
}

// ---- Technical values ----

pub fn ipv4() -> Text {
    let mut bytes = [0; 4];
    fill(&mut bytes)?;
    Ok(std::net::Ipv4Addr::from(bytes).to_string())
}

/// Written out in full, eight groups of four digits.
pub fn ipv6() -> Text {
    (0..8).map(|_| hex(2)).collect::<Result<Vec<_>, _>>().map(|groups| groups.join(":"))
}

/// A locally administered address of a single device.
pub fn mac() -> Text {
    let mut bytes = [0; 6];
    fill(&mut bytes)?;
    bytes[0] = (bytes[0] | 2) & 0xfe;
    Ok(bytes.map(|byte| format!("{byte:02x}")).join(":"))
}

pub fn browser() -> Text {
    pick(&["Chrome", "Firefox", "Safari", "Edge", "Opera", "Brave", "Vivaldi", "Arc"]).map(ToString::to_string)
}

/// A system and a device it runs on.
pub fn system() -> Result<(String, String), String> {
    const PHONES: [&str; 6] = ["Google Pixel 8", "Google Pixel 9", "Samsung Galaxy S23", "Samsung Galaxy S24", "Xiaomi Redmi Note 13", "Motorola Edge"];
    const IPHONES: [&str; 6] = ["iPhone SE", "iPhone 12 Mini", "iPhone 13", "iPhone 14 Pro", "iPhone 15", "iPhone 15 Pro Max"];
    const MACS: [&str; 5] = ["MacBook Air", "MacBook Pro", "Mac Mini", "Mac Studio", "Mac Pro"];
    const COMPUTERS: [&str; 8] =
        ["Dell XPS", "Dell Inspiron", "HP Pavilion", "HP EliteBook", "Lenovo ThinkPad T14", "Lenovo IdeaPad", "Asus Zenbook", "Acer Aspire 5"];
    let system = *pick(&["Windows", "MacOS", "Android", "iOS", "Ubuntu", "Debian", "Fedora", "CentOS", "Arch Linux", "Alpine Linux"])?;
    let devices: &[&str] = match system {
        "iOS" => &IPHONES,
        "Android" => &PHONES,
        "MacOS" => &MACS,
        _ => &COMPUTERS,
    };
    Ok((system.into(), (*pick(devices)?).into()))
}

pub fn timezone() -> Text {
    pick(&chrono_tz::TZ_VARIANTS).map(|zone| zone.name().into())
}

fn grouped(bytes: [u8; 16]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

fn uuid(mut bytes: [u8; 16], version: u8) -> String {
    bytes[6] = (bytes[6] & 0x0f) | (version << 4);
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    grouped(bytes)
}

/// An identifier from a time, given in steps of 100 nanoseconds since 15 October 1582.
fn timed(ticks: u64, mut bytes: [u8; 16]) -> String {
    let time = ticks.to_be_bytes();
    bytes[..4].copy_from_slice(&time[4..]);
    bytes[4..6].copy_from_slice(&time[2..4]);
    bytes[6..8].copy_from_slice(&time[..2]);
    // A random node must not look like the address of a real network card.
    bytes[10] |= 1;
    uuid(bytes, 1)
}

pub fn uuid_v1() -> Text {
    const BEFORE_1970: u64 = 0x01b2_1dd2_1381_4000;
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| "The clock of this computer is wrong")?;
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(timed(BEFORE_1970 + u64::try_from(since.as_nanos() / 100).map_err(|error| error.to_string())?, bytes))
}

pub fn uuid_v4() -> Text {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(uuid(bytes, 4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_change_on_the_right_days() {
        let sign = |month, day| sign(NaiveDate::from_ymd_opt(1990, month, day).unwrap());
        for (month, last, before, after) in [(1, 19, "Capricórnio", "Aquário"), (3, 20, "Peixes", "Áries"), (7, 22, "Câncer", "Leão"), (12, 21, "Sagitário", "Capricórnio")] {
            assert_eq!((sign(month, last), sign(month, last + 1)), (before, after));
        }
    }

    #[test]
    fn people_and_companies_are_complete() {
        for _ in 0..300 {
            let one = person().unwrap();
            assert!((1950..=2002).contains(&one.born.year()) && one.born.day() <= 28);
            let (name, _) = one.email.split_once('@').unwrap();
            assert!(name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'), "{}", one.email);
            assert!(one.father.split(' ').next_back() == one.name.split(' ').next_back());
            assert_eq!(phone().unwrap().len(), 15);
            let firm = company().unwrap();
            assert!(firm.opened < Utc::now().date_naive() && firm.site.is_ascii() && firm.email.is_ascii());
            assert!(card().unwrap().expires.len() == 5 && vehicle().unwrap().year >= 1990);
        }
        assert_eq!(plain("João Gonçalves"), "joao_goncalves");
    }

    #[test]
    fn technical_values_are_well_formed() {
        // The example of RFC 9562: 22 February 2022, 14:22:22 at UTC-5.
        let bytes = [0, 0, 0, 0, 0, 0, 0, 0, 0xb3, 0xc8, 0x9f, 0x6b, 0xde, 0xce, 0xd8, 0x46];
        assert_eq!(timed(0x01ec_9414_c232_ab00, bytes), "c232ab00-9414-11ec-b3c8-9f6bdeced846");
        for _ in 0..100 {
            assert!(ipv4().unwrap().parse::<std::net::Ipv4Addr>().is_ok());
            assert!(ipv6().unwrap().parse::<std::net::Ipv6Addr>().is_ok() && ipv6().unwrap().len() == 39);
            let first = u8::from_str_radix(&mac().unwrap()[..2], 16).unwrap();
            assert_eq!(first & 3, 2);
            assert_eq!((&uuid_v1().unwrap()[14..15], &uuid_v4().unwrap()[14..15]), ("1", "4"));
            assert!(!browser().unwrap().is_empty() && !system().unwrap().1.is_empty() && !timezone().unwrap().is_empty());
        }
    }
}
