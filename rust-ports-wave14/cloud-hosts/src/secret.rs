//! Credentials at rest: encrypted for the current user with DPAPI on Windows, and with a key
//! from the login keychain on macOS. `seal` answers `None` where neither works.
#[cfg(any(windows, target_os = "macos"))]
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

#[cfg(windows)]
fn convert(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let source = CRYPT_INTEGER_BLOB { cbData: input.len().try_into().ok()?, pbData: input.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `source` points at `input`, which outlives the call and is only read. On success
    // the system fills `output` with a buffer that is copied and then freed exactly once.
    unsafe {
        let null = std::ptr::null();
        let done = if protect {
            CryptProtectData(&source, null, null.cast(), null.cast(), null.cast(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&source, std::ptr::null_mut(), null.cast(), null.cast(), null.cast(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        if done == 0 || output.pbData.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Some(bytes)
    }
}

/// macOS: a random key in the login keychain encrypts the secrets of this extension.
#[cfg(target_os = "macos")]
fn convert(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    use ring::{
        aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
        rand::{SecureRandom, SystemRandom},
    };
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &mac_key(protect)?).ok()?);
    if protect {
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let mut text = input.to_vec();
        key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut text).ok()?;
        return Some([&nonce[..], &text].concat());
    }
    let (nonce, text) = input.split_at_checked(NONCE_LEN)?;
    let mut text = text.to_vec();
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    key.open_in_place(nonce, Aad::empty(), &mut text).ok().map(|plain| plain.to_vec())
}

/// Test builds never touch the login keychain.
#[cfg(all(target_os = "macos", any(test, feature = "fixture-network")))]
fn mac_key(_create: bool) -> Option<[u8; 32]> {
    Some([7; 32])
}

#[cfg(all(target_os = "macos", not(any(test, feature = "fixture-network"))))]
fn mac_key(create: bool) -> Option<[u8; 32]> {
    use ring::rand::{SecureRandom, SystemRandom};
    use security_framework::passwords::{get_generic_password, set_generic_password};
    const SERVICE: &str = "com.tezbar.native.cloud-hosts";
    const NOT_FOUND: i32 = -25300;
    static KEY: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

    let mut key = KEY.lock().ok()?;
    if key.is_none() {
        // Every extension has a key of its own.
        let account = std::env::current_exe().ok()?.file_stem()?.to_string_lossy().into_owned();
        *key = match get_generic_password(SERVICE, &account) {
            Ok(saved) => saved.try_into().ok(),
            Err(error) if create && error.code() == NOT_FOUND => {
                let mut fresh = [0; 32];
                SystemRandom::new().fill(&mut fresh).ok()?;
                set_generic_password(SERVICE, &account, &fresh).ok()?;
                Some(fresh)
            }
            Err(_) => None,
        };
    }
    *key
}

#[cfg(any(windows, target_os = "macos"))]
pub fn seal(secret: &str) -> Option<String> {
    convert(secret.as_bytes(), true).map(|bytes| STANDARD.encode(bytes))
}

#[cfg(any(windows, target_os = "macos"))]
pub fn unseal(sealed: &str) -> Option<String> {
    String::from_utf8(convert(&STANDARD.decode(sealed).ok()?, false)?).ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn seal(_secret: &str) -> Option<String> {
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn unseal(_sealed: &str) -> Option<String> {
    None
}

/// Puts `secret` into a saved entry, always encrypted.
pub fn keep(entry: &mut Value, secret: &str) -> Result<(), &'static str> {
    entry["sealed"] = json!(seal(secret).ok_or("This computer could not encrypt the secret, so nothing was saved")?);
    Ok(())
}

/// The secret of a saved entry, or `None` if it cannot be read any more.
pub fn recall(entry: &Value) -> Option<String> {
    match entry["sealed"].as_str() {
        Some(sealed) => unseal(sealed),
        None => entry["secret"].as_str().map(str::to_owned),
    }
}

/// The entry without its secret, for a screen.
pub fn without(entry: &Value) -> Value {
    let mut entry = entry.clone();
    if let Some(fields) = entry.as_object_mut() {
        fields.retain(|name, _| name != "sealed" && name != "secret");
    }
    entry
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn a_secret_survives_only_sealed() {
        let sealed = seal("пароль-123").unwrap();
        assert!(!sealed.contains("123"));
        assert_eq!(unseal(&sealed).as_deref(), Some("пароль-123"));
        assert_eq!(unseal("bm90IHNlYWxlZA=="), None);
        assert_eq!(unseal("%%%"), None);
        let mut entry = json!({"name": "n"});
        keep(&mut entry, "s3cret").unwrap();
        assert!(!entry.to_string().contains("s3cret"));
        assert_eq!(recall(&entry).as_deref(), Some("s3cret"));
        assert_eq!(without(&entry), json!({"name": "n"}));
    }
}