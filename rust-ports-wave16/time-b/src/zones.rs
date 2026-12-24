//! Finds the time zone behind what people call a place: a city, a country, an airport or an
//! abbreviation such as PST.
use chrono_tz::Tz;

/// Abbreviations mean the zone with its summer time, as people use them all year.
const SHORT: [(Tz, &str); 41] = [
    (Tz::UTC, "utc gmt z zulu"),
    (Tz::America__New_York, "est edt et eastern"),
    (Tz::America__Chicago, "cst cdt ct central"),
    (Tz::America__Denver, "mst mdt mt mountain"),
    (Tz::America__Los_Angeles, "pst pdt pt pacific"),
    (Tz::America__Anchorage, "akst akdt"),
    (Tz::Pacific__Honolulu, "hst"),
    (Tz::America__Halifax, "ast adt atlantic"),
    (Tz::America__St_Johns, "nst ndt"),
    (Tz::America__Sao_Paulo, "brt"),
    (Tz::America__Argentina__Buenos_Aires, "art"),
    (Tz::America__Bogota, "cot"),
    (Tz::America__Lima, "pet"),
    (Tz::America__Santiago, "clt clst"),
    (Tz::Europe__London, "bst"),
    (Tz::Europe__Lisbon, "wet west"),
    (Tz::Europe__Paris, "cet cest"),
    (Tz::Europe__Athens, "eet eest"),
    (Tz::Europe__Moscow, "msk"),
    (Tz::Europe__Istanbul, "trt"),
    (Tz::Africa__Johannesburg, "sast"),
    (Tz::Africa__Lagos, "wat"),
    (Tz::Africa__Nairobi, "eat"),
    (Tz::Asia__Dubai, "gst"),
    (Tz::Asia__Tehran, "irst"),
    (Tz::Asia__Karachi, "pkt"),
    (Tz::Asia__Kolkata, "ist"),
    (Tz::Asia__Kathmandu, "npt"),
    (Tz::Asia__Almaty, "almt"),
    (Tz::Asia__Bangkok, "ict"),
    (Tz::Asia__Jakarta, "wib"),
    (Tz::Asia__Singapore, "sgt"),
    (Tz::Asia__Hong_Kong, "hkt"),
    (Tz::Asia__Manila, "pht"),
    (Tz::Asia__Tokyo, "jst"),
    (Tz::Asia__Seoul, "kst"),
    (Tz::Australia__Perth, "awst"),
    (Tz::Australia__Adelaide, "acst acdt"),
    (Tz::Australia__Sydney, "aest aedt"),
    (Tz::Australia__Brisbane, "qld"),
    (Tz::Pacific__Auckland, "nzst nzdt"),
];

/// Names that are not the last part of a zone's own name.
const PLACES: [(Tz, &str); 68] = [
    (
        Tz::America__New_York,
        "nyc|ny|new york city|jfk|lga|ewr|newark|boston|bos|washington|washington dc|dc|iad|miami|mia|atlanta|atl|philadelphia|phl|orlando|mco|charlotte|clt|pittsburgh|baltimore|bwi|cleveland|columbus|raleigh|tampa|florida|georgia usa|massachusetts",
    ),
    (
        Tz::America__Chicago,
        "austin|aus|dallas|dfw|houston|iah|san antonio|texas|ord|minneapolis|msp|nashville|bna|new orleans|msy|st louis|saint louis|stl|kansas city|milwaukee|memphis|oklahoma city|illinois",
    ),
    (Tz::America__Denver, "den|salt lake city|slc|utah|colorado|albuquerque|santa fe"),
    (Tz::America__Phoenix, "phx|arizona|tucson|scottsdale"),
    (
        Tz::America__Los_Angeles,
        "la|lax|sf|sfo|san francisco|san jose|sjc|oakland|bay area|silicon valley|seattle|sea|portland|pdx|san diego|san|las vegas|las|vegas|sacramento|california|palo alto|mountain view|cupertino",
    ),
    (Tz::Pacific__Honolulu, "hawaii|hnl|maui"),
    (Tz::America__Anchorage, "alaska|anc"),
    (Tz::America__Toronto, "yyz|ottawa|montreal|yul|quebec"),
    (Tz::America__Vancouver, "yvr|victoria bc|british columbia"),
    (Tz::America__Edmonton, "calgary|yyc|alberta"),
    (Tz::America__Mexico_City, "mexico|mex|cdmx|guadalajara"),
    (Tz::America__Sao_Paulo, "sp|gru|rio|rio de janeiro|gig|brasilia|brazil"),
    (Tz::America__Argentina__Buenos_Aires, "argentina|eze"),
    (Tz::America__Bogota, "colombia|medellin|bog"),
    (Tz::America__Lima, "peru"),
    (Tz::America__Santiago, "chile"),
    (Tz::Europe__London, "uk|gb|england|scotland|wales|britain|great britain|united kingdom|lhr|lgw|manchester|edinburgh|glasgow|cambridge|oxford|bristol"),
    (Tz::Europe__Dublin, "ireland|dub"),
    (Tz::Europe__Lisbon, "portugal|porto|lis"),
    (Tz::Europe__Madrid, "spain|barcelona|bcn|mad|valencia|seville"),
    (Tz::Europe__Paris, "france|cdg|lyon|marseille|nice|toulouse"),
    (Tz::Europe__Berlin, "germany|munich|muc|frankfurt|fra|hamburg|cologne|dusseldorf|stuttgart|ber"),
    (Tz::Europe__Amsterdam, "netherlands|holland|ams|rotterdam|the hague|eindhoven"),
    (Tz::Europe__Brussels, "belgium|bru|antwerp"),
    (Tz::Europe__Zurich, "switzerland|zrh|geneva|gva|basel|bern|lausanne"),
    (Tz::Europe__Vienna, "austria|vie|salzburg"),
    (Tz::Europe__Rome, "italy|milan|fco|mxp|florence|venice|naples|turin"),
    (Tz::Europe__Copenhagen, "denmark|cph"),
    (Tz::Europe__Stockholm, "sweden|arn|gothenburg|malmo"),
    (Tz::Europe__Oslo, "norway|osl|bergen"),
    (Tz::Europe__Helsinki, "finland|hel"),
    (Tz::Europe__Warsaw, "poland|krakow|waw|gdansk|wroclaw"),
    (Tz::Europe__Prague, "czechia|czech republic|prg|brno"),
    (Tz::Europe__Budapest, "hungary|bud"),
    (Tz::Europe__Bucharest, "romania|cluj"),
    (Tz::Europe__Athens, "greece|ath|thessaloniki"),
    (Tz::Europe__Kyiv, "ukraine|kiev|lviv|odesa"),
    (Tz::Europe__Istanbul, "turkey|turkiye|ankara|izmir"),
    (Tz::Europe__Moscow, "saint petersburg|st petersburg|svo"),
    (Tz::Asia__Jerusalem, "israel|tel aviv|tlv|haifa"),
    (Tz::Africa__Cairo, "egypt|cai"),
    (Tz::Africa__Lagos, "nigeria|abuja"),
    (Tz::Africa__Nairobi, "kenya|nbo"),
    (Tz::Africa__Johannesburg, "south africa|cape town|cpt|jnb|durban|pretoria"),
    (Tz::Africa__Casablanca, "morocco|marrakesh|rabat"),
    (Tz::Asia__Dubai, "uae|dxb|abu dhabi|auh|united arab emirates"),
    (Tz::Asia__Riyadh, "saudi arabia|jeddah|mecca"),
    (Tz::Asia__Qatar, "doha|doh"),
    (Tz::Asia__Karachi, "pakistan|lahore|islamabad"),
    (
        Tz::Asia__Kolkata,
        "india|mumbai|bom|bombay|delhi|new delhi|del|bangalore|bengaluru|blr|chennai|maa|madras|hyderabad|hyd|pune|calcutta|ahmedabad",
    ),
    (Tz::Asia__Dhaka, "bangladesh"),
    (Tz::Asia__Kathmandu, "nepal"),
    (Tz::Asia__Almaty, "kazakhstan|astana|nur-sultan|ala|nqz|shymkent"),
    (Tz::Asia__Tashkent, "uzbekistan"),
    (Tz::Asia__Tbilisi, "georgia"),
    (Tz::Asia__Bangkok, "thailand|bkk|phuket|chiang mai"),
    (Tz::Asia__Ho_Chi_Minh, "vietnam|saigon|hanoi|sgn|han|da nang"),
    (Tz::Asia__Jakarta, "indonesia|cgk"),
    (Tz::Asia__Makassar, "bali|denpasar|dps"),
    (Tz::Asia__Kuala_Lumpur, "malaysia|kl|kul|penang"),
    (Tz::Asia__Singapore, "sg|sin"),
    (Tz::Asia__Shanghai, "china|beijing|pek|pvg|shenzhen|guangzhou|hangzhou|chengdu"),
    (Tz::Asia__Hong_Kong, "hk|hkg"),
    (Tz::Asia__Manila, "philippines|mnl|cebu"),
    (Tz::Asia__Tokyo, "japan|osaka|kyoto|nrt|hnd|kix|nagoya|fukuoka|sapporo"),
    (Tz::Asia__Seoul, "korea|south korea|icn|busan"),
    (Tz::Australia__Sydney, "syd|canberra|nsw"),
    (Tz::Pacific__Auckland, "new zealand|akl|wellington|christchurch|nz"),
];

/// "EST", "cet": only abbreviations of time zones.
pub fn abbreviation(word: &str) -> Option<Tz> {
    SHORT.iter().find(|(_, names)| names.split(' ').any(|name| name == word)).map(|(zone, _)| *zone)
}

/// "Asia/Ho_Chi_Minh" as "ho chi minh".
fn city(zone: Tz) -> String {
    zone.name().rsplit('/').next().unwrap_or_default().replace('_', " ").to_lowercase()
}

/// The zone of a place, or an error that says what was meant perhaps.
pub fn find(text: &str) -> Result<Tz, String> {
    let name = text.trim().to_lowercase().replace('.', "").split_whitespace().collect::<Vec<_>>().join(" ");
    let listed = PLACES.iter().find(|(_, names)| names.split('|').any(|known| known == name));
    if let Some(zone) = listed.map(|(zone, _)| *zone).or_else(|| abbreviation(&name)) {
        return Ok(zone);
    }
    // Names under Etc/ and old ones such as "Cuba" have no city.
    let zones = || chrono_tz::TZ_VARIANTS.iter().copied().filter(|zone| zone.name().contains('/'));
    let full = |zone: &Tz| zone.name().to_lowercase() == name.replace(' ', "_");
    if let Some(zone) = zones().find(full).or_else(|| zones().find(|zone| city(*zone) == name)) {
        return Ok(zone);
    }
    let shown: String = text.trim().chars().take(40).collect();
    let mut close: Vec<String> = vec![];
    if name.chars().count() >= 3 {
        let known = PLACES.iter().flat_map(|(_, names)| names.split('|').map(str::to_owned));
        for candidate in known.chain(zones().map(city)) {
            if candidate.contains(&name) && candidate.len() > 3 && !close.contains(&candidate) {
                close.push(candidate);
            }
        }
        close.sort_by_key(|candidate| (!candidate.starts_with(&name), candidate.len()));
    }
    let close: Vec<String> = close.iter().take(3).map(|name| title(name)).collect();
    Err(if close.is_empty() {
        format!("“{shown}” is not a known place. Try a larger city in the same time zone.")
    } else {
        format!("“{shown}” is not a known place. Did you mean {}?", close.join(", "))
    })
}

fn title(name: &str) -> String {
    let capital = |word: &str| {
        let mut letters = word.chars();
        letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters.flat_map(char::to_lowercase)).collect())
    };
    name.split_whitespace().map(capital).collect::<Vec<_>>().join(" ")
}

/// How a typed place is written in a result: "NYC" and "UK" stay, "new york" becomes "New York".
pub fn display(text: &str) -> String {
    let text = text.trim();
    let short = text.chars().count() <= 4 && !text.contains(' ') && text.chars().all(|c| !c.is_lowercase());
    match text.rsplit_once('/') {
        Some((_, city)) => title(&city.replace('_', " ")),
        None if short => text.to_owned(),
        None if abbreviation(&text.to_lowercase()).is_some() && text.len() <= 4 => text.to_uppercase(),
        None => title(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_zones() {
        for (text, zone) in [
            ("Austin", "America/Chicago"), ("NYC", "America/New_York"), ("london", "Europe/London"), ("Tokyo", "Asia/Tokyo"),
            ("Asia/Almaty", "Asia/Almaty"), ("new  york", "America/New_York"), ("St. Louis", "America/Chicago"),
            ("PST", "America/Los_Angeles"), ("Kathmandu", "Asia/Kathmandu"), ("UTC", "UTC"), ("UAE", "Asia/Dubai"),
            ("ho chi minh", "Asia/Ho_Chi_Minh"), ("Bishkek", "Asia/Bishkek"),
        ] {
            assert_eq!(find(text).map(|zone| zone.name()), Ok(zone), "{text}");
        }
        assert_eq!(find("frank").unwrap_err(), "“frank” is not a known place. Did you mean Frankfurt?");
        for bad in ["", "x", "Алматы", "😀", "Atlantis"] {
            assert!(find(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn no_name_is_listed_twice() {
        let mut seen: Vec<&str> = PLACES.iter().flat_map(|(_, names)| names.split('|')).collect();
        seen.extend(SHORT.iter().flat_map(|(_, names)| names.split(' ')));
        let count = seen.len();
        seen.sort_unstable();
        let doubled: Vec<&str> = seen.windows(2).filter(|pair| pair[0] == pair[1]).map(|pair| pair[0]).collect();
        // "CLT" is Chile's time and Charlotte's airport; the place wins.
        assert_eq!((doubled, count > 300), (vec!["clt"], true));
    }

    #[test]
    fn places_are_written_neatly() {
        for (text, expected) in [
            ("nyc", "Nyc"), ("NYC", "NYC"), ("new york", "New York"), ("asia/ho_chi_minh", "Ho Chi Minh"), ("pst", "PST"),
            ("LONDON", "London"), ("", ""),
        ] {
            assert_eq!(display(text), expected);
        }
    }
}
