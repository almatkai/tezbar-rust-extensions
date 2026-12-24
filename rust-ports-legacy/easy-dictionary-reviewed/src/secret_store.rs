use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMap {
    #[serde(default)]
    pub providers: BTreeMap<String, StoredApiKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredApiKey {
    pub origin: String,
    pub api_key: String,
}

impl SecretMap {
    pub fn get_for_origin(&self, id: &str, origin: &str) -> Option<&str> {
        let entry = self.providers.get(id)?;
        if entry.origin == origin && !entry.api_key.is_empty() {
            Some(entry.api_key.as_str())
        } else {
            None
        }
    }

    pub fn has_for_origin(&self, id: &str, origin: &str) -> bool {
        self.get_for_origin(id, origin).is_some()
    }

    pub fn set(&mut self, id: &str, origin: String, api_key: String) {
        if api_key.trim().is_empty() {
            self.providers.remove(id);
        } else {
            self.providers.insert(
                id.to_string(),
                StoredApiKey {
                    origin,
                    api_key: api_key.trim().to_string(),
                },
            );
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.providers.remove(id).is_some()
    }
}

pub fn lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn load<T: Default + DeserializeOwned>(dir: &Path) -> Result<T, String> {
    let Some(data) = platform::load(dir)? else {
        return Ok(T::default());
    };
    serde_json::from_slice(&data).map_err(|_| "Stored provider credentials are invalid.".into())
}

pub fn save(dir: &Path, data: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(data).map_err(|_| "Could not encode provider credentials.")?;
    platform::save(dir, &bytes)
}

pub fn load_map(dir: &Path) -> Result<SecretMap, String> {
    load(dir)
}

pub fn save_map(dir: &Path, map: &SecretMap) -> Result<(), String> {
    save(dir, map)
}

#[cfg(windows)]
mod platform {
    use std::{fs, io::Write, path::Path, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };

    const FILENAME: &str = "easydict-secrets.dpapi";

    pub fn load(dir: &Path) -> Result<Option<Vec<u8>>, String> {
        let path = dir.join(FILENAME);
        match fs::read(path) {
            Ok(bytes) => crypt(&bytes, false).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the protected provider store.".into()),
        }
    }

    pub fn save(dir: &Path, bytes: &[u8]) -> Result<(), String> {
        let ciphertext = crypt(bytes, true)?;
        fs::create_dir_all(dir).map_err(|_| "Could not create the provider data directory.")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| "Could not write the protected provider store.")?;
        tmp.write_all(&ciphertext)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|_| "Could not write the protected provider store.")?;
        tmp.persist(dir.join(FILENAME))
            .map_err(|_| "Could not replace the protected provider store.")?;
        Ok(())
    }

    fn crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes
                .len()
                .try_into()
                .map_err(|_| "Credential store is too large.")?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        // DPAPI consumes the borrowed input and returns a LocalAlloc-owned buffer.
        unsafe {
            let success = if protect {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if success == 0 {
                return Err("Windows could not unlock provider credentials for this user.".into());
            }
            let payload = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
            let result = payload.to_vec();
            LocalFree(output.pbData.cast());
            Ok(result)
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use crate::crypto::{hex_lower, sha256_bytes};
    #[cfg(not(any(test, feature = "fixture-network")))]
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::path::Path;

    const SERVICE: &str = "com.tezbar.native.easydict.providers";

    fn account(dir: &Path) -> String {
        hex_lower(&sha256_bytes(dir.as_os_str().as_encoded_bytes()))
    }

    #[cfg(any(test, feature = "fixture-network"))]
    fn open_test_keychain() -> Result<security_framework::os::macos::keychain::SecKeychain, String> {
        let Ok(path) = std::env::var("TEZBAR_EASYDICT_TEST_KEYCHAIN") else {
            return Err("Test and fixture-network builds on macOS require TEZBAR_EASYDICT_TEST_KEYCHAIN.".into());
        };
        let mut kc = security_framework::os::macos::keychain::SecKeychain::open(&path)
            .map_err(|_| "Could not open test Keychain.".to_string())?;
        let pw = std::env::var("TEZBAR_EASYDICT_TEST_KEYCHAIN_PW").unwrap_or_default();
        kc.unlock(Some(&pw))
            .map_err(|_| "Could not unlock test Keychain.".to_string())?;
        Ok(kc)
    }

    pub fn load(dir: &Path) -> Result<Option<Vec<u8>>, String> {
        let acct = account(dir);
        #[cfg(any(test, feature = "fixture-network"))]
        {
            let kc = open_test_keychain()?;
            return match kc.find_generic_password(SERVICE, &acct) {
                Ok((bytes, _)) => Ok(Some(bytes.as_ref().to_vec())),
                Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
                Err(_) => Err("Could not read provider credentials from Keychain.".into()),
            };
        }
        #[cfg(not(any(test, feature = "fixture-network")))]
        match get_generic_password(SERVICE, &acct) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(_) => Err("Could not read provider credentials from Keychain.".into()),
        }
    }

    pub fn save(dir: &Path, data: &[u8]) -> Result<(), String> {
        let acct = account(dir);
        #[cfg(any(test, feature = "fixture-network"))]
        {
            let kc = open_test_keychain()?;
            return match kc.find_generic_password(SERVICE, &acct) {
                Ok((_, mut item)) => item
                    .set_password(data)
                    .map_err(|_| "Could not save provider credentials to Keychain.".into()),
                Err(e) if e.code() == -25300 => kc
                    .set_generic_password(SERVICE, &acct, data)
                    .map_err(|_| "Could not save provider credentials to Keychain.".into()),
                Err(_) => Err("Could not save provider credentials to Keychain.".into()),
            };
        }
        #[cfg(not(any(test, feature = "fixture-network")))]
        set_generic_password(SERVICE, &acct, data)
            .map_err(|_| "Could not save provider credentials to Keychain.".into())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::Path;

    pub fn load(_: &Path) -> Result<Option<Vec<u8>>, String> {
        Err("Easy Dictionary requires an operating system credential store.".into())
    }

    pub fn save(_: &Path, _: &[u8]) -> Result<(), String> {
        Err("Easy Dictionary requires an operating system credential store.".into())
    }
}
