//! The paste format of PrivateBin, version 2: compressed, then encrypted with a key that only the
//! link holds. See https://github.com/PrivateBin/PrivateBin/wiki/Encryption-format.
use crate::input;
use aes_gcm::{
    aead::{consts::U16, generic_array::GenericArray, Aead, Payload},
    aes::Aes256,
    AesGcm, KeyInit,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{write::DeflateEncoder, Compression};
use serde_json::{json, Value};
use std::{io::Write, num::NonZeroU32};

const ROUNDS: u32 = 100_000;
const TAG_BITS: u32 = 128;
const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

type Cipher = AesGcm<Aes256, U16>;

/// Everything about a paste that is drawn by chance.
pub struct Chance {
    pub key: [u8; 32],
    pub salt: [u8; 8],
    pub iv: [u8; 16],
}

impl Chance {
    pub fn draw() -> Result<Self, String> {
        Ok(Self { key: input::random()?, salt: input::random()?, iv: input::random()? })
    }
}

/// How the bytes are written behind the `#` of a link.
pub fn base58(bytes: &[u8]) -> String {
    let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
    // Digits of base 58, the lowest first.
    let mut digits: Vec<u8> = vec![];
    for byte in &bytes[zeros..] {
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
    let ones = std::iter::repeat_n(0, zeros);
    ones.chain(digits.into_iter().rev()).map(|digit| char::from(ALPHABET[usize::from(digit)])).collect()
}

fn cipher(key: &[u8], password: &str, salt: &[u8]) -> Cipher {
    let mut derived = [0; 32];
    let secret = [key, password.as_bytes()].concat();
    let rounds = NonZeroU32::new(ROUNDS).unwrap_or(NonZeroU32::MIN);
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, rounds, salt, &secret, &mut derived);
    Cipher::new(GenericArray::from_slice(&derived))
}

/// What the server and the reader need to know. It is not secret, but any change to it is noticed.
fn about(chance: &Chance, format: &str, burn: bool) -> Value {
    let cipher = json!([STANDARD.encode(chance.iv), STANDARD.encode(chance.salt), ROUNDS, 256, TAG_BITS, "aes", "gcm", "zlib"]);
    json!([cipher, format, 0, u8::from(burn)])
}

fn compress(plain: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = DeflateEncoder::new(vec![], Compression::default());
    encoder.write_all(plain).and_then(|()| encoder.finish()).map_err(|_| "The paste could not be compressed".into())
}

fn encrypt(chance: &Chance, password: &str, about: &Value, compressed: &[u8]) -> Result<Vec<u8>, String> {
    let about = about.to_string();
    let payload = Payload { msg: compressed, aad: about.as_bytes() };
    cipher(&chance.key, password, &chance.salt).encrypt(GenericArray::from_slice(&chance.iv), payload).map_err(|_| "The paste could not be encrypted".into())
}

pub struct Options<'a> {
    pub password: &'a str,
    pub format: &'a str,
    pub burn: bool,
    pub expire: &'a str,
}

/// The body of the request that creates a paste. Neither the key nor the password is in it.
pub fn seal(chance: &Chance, paste: &Value, options: &Options) -> Result<Value, String> {
    let about = about(chance, options.format, options.burn);
    let compressed = compress(paste.to_string().as_bytes())?;
    let sealed = encrypt(chance, options.password, &about, &compressed)?;
    Ok(json!({"v": 2, "adata": about, "ct": STANDARD.encode(sealed), "meta": {"expire": options.expire}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::text;
    use std::io::Read;

    fn bytes(value: &Value, name: &str) -> Vec<u8> {
        STANDARD.decode(text(value, name)).unwrap()
    }

    /// Reads a paste like PrivateBin's own page does.
    fn open(key: &[u8], password: &str, body: &Value) -> Option<String> {
        let decode = |at: usize| STANDARD.decode(body["adata"][0][at].as_str().unwrap()).unwrap();
        let (sealed, about) = (bytes(body, "ct"), body["adata"].to_string());
        let payload = Payload { msg: &sealed, aad: about.as_bytes() };
        let compressed = cipher(key, password, &decode(1)).decrypt(GenericArray::from_slice(&decode(0)), payload).ok()?;
        let mut plain = String::new();
        flate2::read::DeflateDecoder::new(&compressed[..]).read_to_string(&mut plain).ok()?;
        Some(plain)
    }

    #[test]
    fn pastes_are_sealed_like_node_seals_them() {
        let vectors: Value = serde_json::from_str(include_str!("../../tests/privatebin/vectors.json")).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let chance = Chance { key: bytes(case, "key").try_into().unwrap(), salt: bytes(case, "salt").try_into().unwrap(), iv: bytes(case, "iv").try_into().unwrap() };
            let (password, burn) = (text(case, "password"), case["burn"] == true);
            let about = about(&chance, text(case, "format"), burn);
            assert_eq!(about.to_string(), text(case, "aad"));
            assert_eq!(encrypt(&chance, password, &about, &bytes(case, "blob")).unwrap(), bytes(case, "ct"));
            assert_eq!(base58(&chance.key), text(case, "base58"));
            // Compression may give other bytes than Node, but the same text.
            let theirs = json!({"adata": about, "ct": case["ct"]});
            assert_eq!(open(&chance.key, password, &theirs).as_deref(), case["data"].as_str());
            let data: Value = serde_json::from_str(text(case, "data")).unwrap();
            let ours = seal(&chance, &data, &Options { password, format: text(case, "format"), burn, expire: "1day" }).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&open(&chance.key, password, &ours).unwrap()).unwrap(), data);
            assert_eq!(open(&chance.key, "wrong", &ours), None);
            assert_eq!((&ours["v"], &ours["meta"]), (&json!(2), &json!({"expire": "1day"})));
        }
        for pair in vectors["base58"].as_array().unwrap() {
            let hex = pair[0].as_str().unwrap();
            let raw: Vec<u8> = (0..hex.len() / 2).map(|at| u8::from_str_radix(&hex[2 * at..2 * at + 2], 16).unwrap()).collect();
            assert_eq!(base58(&raw), pair[1].as_str().unwrap());
        }
    }

    #[test]
    fn every_paste_has_its_own_key() {
        let (a, b) = (Chance::draw().unwrap(), Chance::draw().unwrap());
        assert!(a.key != b.key && a.salt != b.salt && a.iv != b.iv);
    }
}
