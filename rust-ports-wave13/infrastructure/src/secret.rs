//! Credentials at rest. On Windows they are encrypted for the current user with DPAPI.
//! Elsewhere there is no such call without a keychain prompt, so `seal` answers `None`.
#[cfg(windows)]
use base64::{engine::general_purpose::STANDARD, Engine};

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

#[cfg(windows)]
pub fn seal(secret: &str) -> Option<String> {
    convert(secret.as_bytes(), true).map(|bytes| STANDARD.encode(bytes))
}

#[cfg(windows)]
pub fn unseal(sealed: &str) -> Option<String> {
    String::from_utf8(convert(&STANDARD.decode(sealed).ok()?, false)?).ok()
}

#[cfg(not(windows))]
pub fn seal(_secret: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn unseal(_sealed: &str) -> Option<String> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_secret_survives_only_sealed() {
        let sealed = seal("пароль-123").unwrap();
        assert!(!sealed.contains("123"));
        assert_eq!(unseal(&sealed).as_deref(), Some("пароль-123"));
        assert_eq!(unseal("bm90IHNlYWxlZA=="), None);
        assert_eq!(unseal("%%%"), None);
    }
}