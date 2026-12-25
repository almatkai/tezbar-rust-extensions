//! Addresses of the coins a profile can list, written the way wallets write them.
use super::ens::{hex, keccak};
use sha2::{Digest, Sha256};

pub const BITCOIN: u64 = 0;
pub const ETHEREUM: u64 = 60;
pub const SOLANA: u64 = 501;

/// The number ENS gives to an Ethereum-like chain (ENSIP-11).
pub const fn chain(id: u64) -> u64 {
    0x8000_0000 | id
}

/// Key and title in the order shown, with the number of the coin.
pub const COINS: [(&str, u64); 6] = [
    ("Ethereum", ETHEREUM),
    ("Bitcoin", BITCOIN),
    ("Solana", SOLANA),
    ("Base", chain(8453)),
    ("Optimism", chain(10)),
    ("Arbitrum", chain(42161)),
];

/// The bytes of a record as an address, or `None` when they cannot be one.
pub fn written(coin: u64, raw: &[u8]) -> Option<String> {
    match coin {
        BITCOIN => bitcoin(raw),
        SOLANA => (raw.len() == 32).then(|| base58(raw)),
        _ => (raw.len() == 20).then(|| checksum(raw)),
    }
}

/// Twenty bytes, written with capitals that work as a checksum (EIP-55).
fn checksum(address: &[u8]) -> String {
    let plain = hex(address).split_off(2);
    let hash = keccak(plain.as_bytes());
    let capital = |(at, c): (usize, char)| {
        let nibble = hash.get(at / 2).map_or(0, |byte| if at % 2 == 0 { byte >> 4 } else { byte & 15 });
        if nibble > 7 { c.to_ascii_uppercase() } else { c }
    };
    "0x".chars().chain(plain.chars().enumerate().map(capital)).collect()
}

fn base58(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut digits: Vec<u8> = vec![];
    for byte in bytes {
        let mut carry = u32::from(*byte);
        for digit in &mut digits {
            carry += u32::from(*digit) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let zeros = bytes.iter().take_while(|byte| **byte == 0).map(|_| 0);
    zeros.chain(digits.iter().rev().copied()).map(|digit| char::from(LETTERS[usize::from(digit)])).collect()
}

/// Base 58 with a checksum, for the two older kinds of Bitcoin address.
fn checked(version: u8, hash: &[u8]) -> String {
    let mut bytes = [&[version], hash].concat();
    let sum = Sha256::digest(Sha256::digest(&bytes));
    bytes.extend_from_slice(&sum[..4]);
    base58(&bytes)
}

/// ENS keeps the script that a payment is locked with.
fn bitcoin(script: &[u8]) -> Option<String> {
    match script {
        [0x76, 0xa9, 0x14, hash @ .., 0x88, 0xac] if hash.len() == 20 => Some(checked(0, hash)),
        [0xa9, 0x14, hash @ .., 0x87] if hash.len() == 20 => Some(checked(5, hash)),
        [0x00, size, program @ ..] if program.len() == usize::from(*size) && matches!(size, 20 | 32) => Some(segwit(0, program)),
        [version @ 0x51..=0x60, size, program @ ..] if program.len() == usize::from(*size) && (2..=40).contains(size) => Some(segwit(version - 0x50, program)),
        _ => None,
    }
}

/// Bech32 for version 0 (BIP-173) and Bech32m for the later ones (BIP-350).
fn segwit(version: u8, program: &[u8]) -> String {
    const LETTERS: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let mut data = vec![version];
    let (mut held, mut bits) = (0u32, 0);
    for byte in program {
        held = (held << 8 | u32::from(*byte)) & 0xfff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            data.push((held >> bits & 31) as u8);
        }
    }
    if bits > 0 {
        data.push((held << (5 - bits) & 31) as u8);
    }
    // The human-readable part "bc", spread as the standard says.
    let spread = [3, 3, 0, 2, 3];
    let sum = polymod(spread.iter().chain(&data).copied().chain([0; 6])) ^ if version == 0 { 1 } else { 0x2bc8_30a3 };
    data.extend((0..6).map(|at| (sum >> (5 * (5 - at)) & 31) as u8));
    "bc1".chars().chain(data.iter().map(|value| char::from(LETTERS[usize::from(*value)]))).collect()
}

fn polymod(values: impl Iterator<Item = u8>) -> u32 {
    const STEPS: [u32; 5] = [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33dd, 0x2a14_62b3];
    values.fold(1, |sum, value| {
        let top = sum >> 25;
        let next = (sum & 0x1ff_ffff) << 5 ^ u32::from(value);
        STEPS.iter().enumerate().filter(|(bit, _)| top >> bit & 1 == 1).fold(next, |sum, (_, step)| sum ^ step)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect()
    }

    #[test]
    fn addresses_match_published_examples() {
        // EIP-55.
        let eth = bytes("5aaeb6053f3e94c9b9a09f33669435e7ef1beaed");
        assert_eq!(written(ETHEREUM, &eth).unwrap(), "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
        assert_eq!(written(chain(8453), &eth), written(ETHEREUM, &eth));
        // EIP-2304.
        let old = bytes("76a91462e907b15cbf27d5425399ebf6f0fb50ebb88f1888ac");
        assert_eq!(written(BITCOIN, &old).unwrap(), "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa");
        assert_eq!(written(BITCOIN, &bytes("a91462e907b15cbf27d5425399ebf6f0fb50ebb88f1887")).unwrap(), "3Ai1JZ8pdJb2ksieUV8FsxSNVJCpoPi8W6");
        // BIP-173 and BIP-350.
        let hash = "751e76e8199196d454941c45d1b3a323f1433bd6";
        assert_eq!(written(BITCOIN, &bytes(&format!("0014{hash}"))).unwrap(), "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4");
        let taproot = bytes("512079be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
        assert_eq!(written(BITCOIN, &taproot).unwrap(), "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0");
        assert_eq!(written(SOLANA, &[0; 32]).unwrap(), "1".repeat(32));
        assert_eq!(base58(b"hello world"), "StV1DL6CwTryKyV");
    }

    #[test]
    fn wrong_lengths_are_no_address() {
        for coin in [BITCOIN, ETHEREUM, SOLANA, chain(10)] {
            for raw in [&[][..], &[1], &[0; 19], &[0x51, 0x28, 1], &[0xff; 70]] {
                assert_eq!(written(coin, raw), None, "{coin} {raw:?}");
            }
        }
        assert_eq!(chain(8453), 2_147_492_101);
    }
}
