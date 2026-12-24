use crate::{response, routed};
use num_bigint::BigUint;
use num_traits::ToPrimitive;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};

const ENDPOINTS: &[&str] = &[
    "https://ethereum-rpc.publicnode.com",
    "https://eth.llamarpc.com",
];
const PRICE: &str = "https://api.coingecko.com/api/v3/simple/price?ids=ethereum&vs_currencies=usd";

pub fn valid_address(address: &str) -> bool {
    let Some(hex) = address.strip_prefix("0x") else {
        return false;
    };
    if hex.len() != 40 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    if !hex.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return true;
    }
    let digest = Keccak256::digest(hex.to_ascii_lowercase().as_bytes());
    hex.bytes().enumerate().all(|(index, character)| {
        if character.is_ascii_digit() {
            return true;
        }
        let hash = digest[index / 2];
        let nibble = if index % 2 == 0 { hash >> 4 } else { hash & 15 };
        character.is_ascii_uppercase() == (nibble >= 8)
    })
}

pub fn name(address: &str, input: &str) -> String {
    let abbreviation = format!("{}...{}", &address[..3], &address[address.len() - 3..]);
    let supplied = input.trim();
    let visible = if supplied.is_empty() {
        const ADJECTIVES: &[&str] = &[
            "Diamond",
            "Golden",
            "Platinum",
            "Cosmic",
            "Quantum",
            "Turbo",
            "Mega",
            "Ultra",
            "Legendary",
            "Epic",
        ];
        const NOUNS: &[&str] = &[
            "Hodler",
            "Whale",
            "Moonbag",
            "Vault",
            "Stash",
            "Treasury",
            "Stack",
            "Rocket",
            "Lambo",
            "Portfolio",
        ];
        let random = uuid::Uuid::new_v4().as_u128() as usize;
        format!(
            "{} {}",
            ADJECTIVES[random % ADJECTIVES.len()],
            NOUNS[(random / ADJECTIVES.len()) % NOUNS.len()]
        )
    } else {
        supplied.into()
    };
    format!("{visible} ethereum ({abbreviation})")
}

pub async fn price(client: &Client) -> Result<f64, String> {
    let url = routed(Url::parse(PRICE).unwrap(), "coingecko")?;
    response(client.get(url))
        .await
        .ok()
        .and_then(|value| value["ethereum"]["usd"].as_f64())
        .filter(|value| value.is_finite() && *value > 0.0 && *value < 1e12)
        .ok_or_else(|| "Could not fetch the ETH price.".into())
}

#[derive(Clone)]
pub struct Balance {
    pub eth: f64,
    pub usd: f64,
    pub price: f64,
    pub endpoint: &'static str,
}

fn parse_balance(value: &Value, quote: f64, endpoint: &'static str) -> Option<Balance> {
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return None;
    }
    let wei = value["result"].as_str()?.strip_prefix("0x")?;
    if wei.is_empty() || wei.len() > 64 {
        return None;
    }
    let wei = BigUint::parse_bytes(wei.as_bytes(), 16)?;
    let cents = BigUint::from((quote * 100.0).round() as u64);
    let whole = 1_000_000_000_000_000_000_u64;
    let usd = (&wei * cents / whole).to_f64()? / 100.0;
    Some(Balance {
        eth: wei.to_f64()? / whole as f64,
        usd,
        price: quote,
        endpoint,
    })
}

pub async fn balance(client: &Client, address: &str, quote: f64) -> Result<Balance, String> {
    let payload =
        json!({"jsonrpc":"2.0","method":"eth_getBalance","params":[address,"latest"],"id":1});
    for (endpoint, service) in ENDPOINTS.iter().zip(["publicnode", "llamarpc"]) {
        let url = routed(Url::parse(endpoint).unwrap(), service)?;
        if let Ok(value) = response(client.post(url).json(&payload)).await {
            if value["id"] == 1 && value["jsonrpc"] == "2.0" {
                if let Some(balance) = parse_balance(&value, quote, endpoint) {
                    return Ok(balance);
                }
            }
        }
    }
    Err("Could not fetch this Ethereum balance.".into())
}

fn grouped(value: f64, fraction: usize, trim: bool) -> String {
    let fixed = format!("{value:.fraction$}");
    let (whole, tail) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let mut output = String::new();
    for (index, character) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            output.push(',');
        }
        output.push(character);
    }
    let tail = if trim {
        tail.trim_end_matches('0')
    } else {
        tail
    };
    if !tail.is_empty() {
        output.push('.');
        output.push_str(tail);
    }
    output
}

pub fn usd(value: f64) -> String {
    if value > 0.0 && value < 0.01 {
        "< $0.01".into()
    } else {
        format!("{}{}", '$', grouped(value, 2, false))
    }
}

pub fn eth(value: f64) -> String {
    if value == 0.0 {
        "0 ETH".into()
    } else if value < 0.0001 {
        "< 0.0001 ETH".into()
    } else if value < 1.0 {
        format!("{value:.4} ETH")
    } else if value < 1000.0 {
        format!("{value:.3} ETH")
    } else {
        format!("{} ETH", grouped(value, 2, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_checksum_rules_and_cents_calculation() {
        assert!(valid_address("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"));
        assert!(valid_address("0xde709f2102306220921060314715629080e2fb77"));
        assert!(!valid_address("0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"));
        assert!(!valid_address("0xABC"));
        let balance =
            parse_balance(&json!({"result":"0xde0b6b3a7640001"}), 1000.51, "fixture").unwrap();
        assert_eq!(balance.eth, 1.0);
        assert_eq!(balance.usd, 1000.51);
        assert_eq!(usd(balance.usd), "$1,000.51");
    }
}
