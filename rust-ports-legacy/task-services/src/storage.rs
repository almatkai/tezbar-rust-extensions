use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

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

pub fn clear(dir: &Path) -> Result<(), String> {
    platform::clear(dir)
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

    const FILENAME: &str = "task-services-account.dpapi";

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

    pub fn clear(dir: &Path) -> Result<(), String> {
        match fs::remove_file(dir.join(FILENAME)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Could not remove the protected provider store.".into()),
        }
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

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    pub fn load(_: &Path) -> Result<Option<Vec<u8>>, String> {
        Err("This package requires Windows DPAPI.".into())
    }

    pub fn save(_: &Path, _: &[u8]) -> Result<(), String> {
        Err("This package requires Windows DPAPI.".into())
    }

    pub fn clear(_: &Path) -> Result<(), String> {
        Err("This package requires Windows DPAPI.".into())
    }
}
