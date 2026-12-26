//! What needs a private key: its address and its signatures. `cast` takes a key only as an argument,
//! where other programs can read it, or from a terminal, so this happens here instead.
use k256::ecdsa::SigningKey;
use sha3::{Digest, Keccak256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(raw: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = raw.chars().map(|c| c.to_digit(16).map(|digit| digit as u8)).collect::<Option<_>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    rest.is_empty().then(|| pairs.iter().map(|[high, low]| high << 4 | low).collect())
}

/// A private key of 64 hex digits, with or without `0x`.
pub fn key(raw: &str) -> Result<SigningKey, String> {
    let raw = raw.trim();
    let bytes = unhex(raw.strip_prefix("0x").unwrap_or(raw)).filter(|bytes| bytes.len() == 32);
    bytes.and_then(|bytes| SigningKey::from_slice(&bytes).ok()).ok_or_else(|| "A private key has 64 hex digits".into())
}

/// The address of a key, with the capital letters that serve as a checksum (EIP-55).
pub fn address(key: &SigningKey) -> String {
    let point = key.verifying_key().to_encoded_point(false);
    let plain = hex(&Keccak256::digest(&point.as_bytes()[1..])[12..]);
    let sum = hex(&Keccak256::digest(plain.as_bytes()));
    let checked = plain.chars().zip(sum.chars()).map(|(c, sum)| if sum >= '8' { c.to_ascii_uppercase() } else { c });
    format!("0x{}", checked.collect::<String>())
}

/// Signs a message the way wallets do (EIP-191). One that starts with `0x` stands for its bytes.
pub fn sign(key: &SigningKey, message: &str) -> Result<String, String> {
    let bytes = match message.strip_prefix("0x") {
        Some(digits) => unhex(digits).ok_or("A message that starts with 0x must be hex")?,
        None => message.as_bytes().to_vec(),
    };
    let digest = Keccak256::new().chain_update(format!("\u{19}Ethereum Signed Message:\n{}", bytes.len())).chain_update(&bytes).finalize();
    let (signature, recovery) = key.sign_prehash_recoverable(&digest).map_err(|_| "The message could not be signed")?;
    Ok(format!("0x{}{:02x}", hex(&signature.to_bytes()), 27 + recovery.to_byte()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of the web3.js manual.
    const EXAMPLE: &str = "0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318";

    #[test]
    fn addresses_carry_their_checksum() {
        assert_eq!(address(&key(EXAMPLE).unwrap()), "0x2c7536E3605D9C16a7a3D7b1898e529396a65c23");
        assert_eq!(address(&key(&format!(" {:064x}\n", 1)).unwrap()), "0x7E5F4552091A69125d5DfCb7b8C2659029395Bdf");
        for bad in ["", "0x", "0x1234", &"0".repeat(64), &"f".repeat(64), &"g".repeat(64), &"1".repeat(66)] {
            assert!(key(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn signatures_are_those_of_a_wallet() {
        let key = key(EXAMPLE).unwrap();
        let wanted = "0xb91467e570a6466aa9e9876cbcd013baba02900b8979d43fe208a4a4f339f5fd6007e74cd82e037b800186422fc2da167c747ef045e5d18a5f5d4300f8e1a0291c";
        assert_eq!(sign(&key, "Some data").unwrap(), wanted);
        // The same bytes, written as hex.
        assert_eq!(sign(&key, "0x536f6d652064617461").unwrap(), wanted);
        assert!(sign(&key, "0xno").is_err());
        assert_ne!(sign(&key, "Привет").unwrap(), sign(&key, "").unwrap());
    }
}
