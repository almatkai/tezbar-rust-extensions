//! Notes protected with a PIN. PromptNote encrypts them on the user's device; the same PIN opens
//! them here. Only the key made from the PIN is kept, encrypted and for a quarter of an hour.
use crate::kit::text;
use crate::secrets;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{aead, digest, pbkdf2};
use serde_json::{json, Value};
use std::num::NonZeroU32;
use tezbar_extension_sdk::ExtensionContext;

const KEPT: &str = "pin";
const LASTS: i64 = 15 * 60;
const ROUNDS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();

pub type Key = [u8; 32];

/// Whether this is the PIN, by the hash that PromptNote keeps with the account.
fn right(pin: &str, settings: &Value) -> bool {
    let hash = digest::digest(&digest::SHA256, format!("{pin}{}", text(settings, "pin_salt")).as_bytes());
    STANDARD.encode(hash) == text(settings, "pin_hash")
}

fn derive(pin: &str, salt: &str) -> Option<Key> {
    let salt = STANDARD.decode(salt).ok()?;
    let mut key = [0; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, pin.as_bytes(), &mut key);
    Some(key)
}

/// The versions inside `encrypted_content`: `[{id, title, content}]`.
pub fn open(sealed: &Value, key: &Key) -> Option<Vec<Value>> {
    let nonce = aead::Nonce::try_assume_unique_for_key(&STANDARD.decode(text(sealed, "iv")).ok()?).ok()?;
    let mut bytes = STANDARD.decode(text(sealed, "ciphertext")).ok()?;
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    let plain = key.open_in_place(nonce, aead::Aad::empty(), &mut bytes).ok()?;
    serde_json::from_slice(plain).ok()
}

/// Checks the PIN and keeps its key. False for a wrong PIN.
pub async fn unlock(ctx: &ExtensionContext, pin: String, settings: Value, now: i64) -> Result<bool, String> {
    let work = move || right(&pin, &settings).then(|| derive(&pin, text(&settings, "pin_salt")));
    let Some(key) = tokio::task::spawn_blocking(work).await.map_err(|_| "Checking the PIN was interrupted")? else { return Ok(false) };
    let key = key.ok_or("PromptNote sent PIN settings that could not be read")?;
    secrets::save(ctx, KEPT, json!({"key": STANDARD.encode(key), "until": now.saturating_add(LASTS)})).await?;
    Ok(true)
}

/// The key and for how many minutes it still works.
pub async fn unlocked(ctx: &ExtensionContext, now: i64) -> Option<(Key, i64)> {
    let kept = secrets::load(ctx, KEPT).await.ok()?;
    let left = kept["until"].as_i64()?.saturating_sub(now);
    if !(1..=LASTS).contains(&left) {
        // Too late, or the clock was changed.
        let _ = lock(ctx).await;
        return None;
    }
    let key = STANDARD.decode(text(&kept, "key")).ok()?.try_into().ok()?;
    Some((key, left.saturating_add(59) / 60))
}

pub async fn lock(ctx: &ExtensionContext) -> Result<(), String> {
    secrets::remove(ctx, KEPT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SALT: &str = "c2FsdHNhbHRzYWx0c2FsdA==";

    fn seal(plain: &str, key: &Key) -> Value {
        let mut bytes = plain.as_bytes().to_vec();
        let sealer = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).unwrap());
        sealer.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key([7; 12]), aead::Aad::empty(), &mut bytes).unwrap();
        json!({"iv": STANDARD.encode([7; 12]), "ciphertext": STANDARD.encode(bytes), "snippetIds": ["a"]})
    }

    #[test]
    fn the_pin_opens_what_it_closed() {
        let key = derive("1234", SALT).unwrap();
        let sealed = seal(r#"[{"id": "a", "title": "T", "content": "тай 🙂"}]"#, &key);
        assert_eq!(open(&sealed, &key).unwrap()[0]["content"], "тай 🙂");
        assert_eq!(open(&sealed, &derive("1235", SALT).unwrap()), None);
        for bad in [Value::Null, json!([1]), json!({"iv": "AAAA", "ciphertext": sealed["ciphertext"]}), json!({"iv": sealed["iv"], "ciphertext": "AAAA"}), json!({"iv": "?", "ciphertext": "?"}), seal("{}", &key)] {
            assert_eq!(open(&bad, &key), None);
        }
    }

    #[test]
    fn a_wrong_pin_is_not_the_right_one() {
        // SHA-256 of "1234" and the salt as text, as `printf 1234<salt> | openssl dgst` gives it.
        let hash = STANDARD.encode(digest::digest(&digest::SHA256, format!("1234{SALT}").as_bytes()));
        let settings = json!({"pin_salt": SALT, "pin_hash": hash});
        assert!(right("1234", &settings));
        assert!(!right("4321", &settings) && !right("", &Value::Null) && !right("1234", &json!([])));
        assert_eq!(derive("1", "not base64"), None);
    }
}
