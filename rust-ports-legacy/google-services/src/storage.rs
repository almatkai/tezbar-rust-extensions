use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

pub fn load<T: Default + DeserializeOwned>(dir: &Path) -> Result<T, String> {
    let Some(data) = platform::load(dir)? else {
        return Ok(T::default());
    };
    serde_json::from_slice(&data).map_err(|_| "Stored Google Meet credentials are invalid.".into())
}

pub fn save(dir: &Path, data: &impl Serialize) -> Result<(), String> {
    let bytes =
        serde_json::to_vec(data).map_err(|_| "Could not encode Google Meet credentials.")?;
    platform::save(dir, &bytes)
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

    const FILENAME: &str = "google-meet.dpapi";

    pub fn load(dir: &Path) -> Result<Option<Vec<u8>>, String> {
        let path = dir.join(FILENAME);
        match fs::read(path) {
            Ok(bytes) => crypt(&bytes, false).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not read the protected Google Meet store.".into()),
        }
    }

    pub fn save(dir: &Path, bytes: &[u8]) -> Result<(), String> {
        let ciphertext = crypt(bytes, true)?;
        fs::create_dir_all(dir).map_err(|_| "Could not create the Google Meet data directory.")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| "Could not write the protected Google Meet store.")?;
        tmp.write_all(&ciphertext)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|_| "Could not write the protected Google Meet store.")?;
        tmp.persist(dir.join(FILENAME))
            .map_err(|_| "Could not replace the protected Google Meet store.")?;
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
                return Err(
                    "Windows could not unlock Google Meet credentials for this user.".into(),
                );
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
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use sha2::{Digest, Sha256};
    use std::path::Path;

    const SERVICE: &str = "com.tezbar.native.google-meet.oauth";

    fn account(dir: &Path) -> String {
        format!("{:x}", Sha256::digest(dir.as_os_str().as_encoded_bytes()))
    }

    pub fn load(dir: &Path) -> Result<Option<Vec<u8>>, String> {
        match get_generic_password(SERVICE, &account(dir)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(_) => Err("Could not read Google Meet credentials from Keychain.".into()),
        }
    }

    pub fn save(dir: &Path, data: &[u8]) -> Result<(), String> {
        set_generic_password(SERVICE, &account(dir), data)
            .map_err(|_| "Could not save Google Meet credentials to Keychain.".into())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::Path;

    pub fn load(_: &Path) -> Result<Option<Vec<u8>>, String> {
        Err("Google Meet requires an operating system credential store.".into())
    }

    pub fn save(_: &Path, _: &[u8]) -> Result<(), String> {
        Err("Google Meet requires an operating system credential store.".into())
    }
}
