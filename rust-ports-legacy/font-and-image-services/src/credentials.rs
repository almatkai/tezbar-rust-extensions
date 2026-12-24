use serde_json::Value;

/// A provider key: the extension's setting, or else an entry of an older version in the system store.
pub struct Key {
    /// Name of the password setting in extension.json.
    pub setting: &'static str,
    /// What the messages call it, such as "TinyPNG API key".
    pub label: &'static str,
    /// Name of the entry in Windows Credential Manager or the macOS login keychain.
    pub entry: &'static str,
    /// Where a person gets one.
    pub hint: &'static str,
}

impl Key {
    pub fn read(&self, prefs: &Value) -> Result<String, String> {
        self.choose(crate::text(prefs, self.setting), || {
            platform::read(self.entry)
        })
    }

    fn choose(
        &self,
        setting: &str,
        stored: impl FnOnce() -> Result<Option<String>, String>,
    ) -> Result<String, String> {
        let setting = setting.trim();
        if !setting.is_empty() {
            return usable(setting).ok_or_else(|| {
                format!(
                    "The {} in this extension's settings is not valid. Copy it again.",
                    self.label
                )
            });
        }
        let missing = format!(
            "Add your {} in this extension's settings. {}",
            self.label, self.hint
        );
        match stored() {
            Ok(value) => value.and_then(|value| usable(&value)).ok_or(missing),
            Err(reason) => Err(format!("{missing} {reason}")),
        }
    }
}

fn usable(value: &str) -> Option<String> {
    (!value.is_empty() && value.len() <= 1024 && value.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| value.to_owned())
}

/// Test builds never reach the store of the computer they run on.
#[cfg(feature = "fixture-network")]
mod platform {
    pub fn read(target: &str) -> Result<Option<String>, String> {
        let name = target.to_uppercase().replace(' ', "_");
        Ok(std::env::var(format!("{name}_FIXTURE")).ok())
    }
}

#[cfg(all(windows, not(feature = "fixture-network")))]
mod platform {
    use std::{ptr, slice};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    pub fn read(target: &str) -> Result<Option<String>, String> {
        let name: Vec<_> = target.encode_utf16().chain(Some(0)).collect();
        let mut cred: *mut CREDENTIALW = ptr::null_mut();
        // CredReadW returns an OS-owned record; CredFree releases the entire allocation.
        unsafe {
            if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err(
                        "Windows Credential Manager could not unlock the provider credential."
                            .into(),
                    )
                };
            }
            let size = (*cred).CredentialBlobSize as usize;
            let result =
                if (2..=2048).contains(&size) && size % 2 == 0 && !(*cred).CredentialBlob.is_null()
                {
                    let bytes = slice::from_raw_parts((*cred).CredentialBlob, size);
                    let mut wide: Vec<u16> = bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect();
                    if wide.last() == Some(&0) {
                        wide.pop();
                    }
                    String::from_utf16(&wide)
                        .map(Some)
                        .map_err(|_| "The stored provider credential is invalid.".into())
                } else {
                    Err("The stored provider credential is invalid.".into())
                };
            CredFree(cred.cast());
            result
        }
    }
}

#[cfg(all(target_os = "macos", not(feature = "fixture-network")))]
mod platform {
    use security_framework::passwords::get_generic_password;

    pub fn read(target: &str) -> Result<Option<String>, String> {
        match get_generic_password(target, "tezbar") {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| "The stored provider credential is invalid.".into()),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(_) => Err("Keychain could not unlock the provider credential.".into()),
        }
    }
}

#[cfg(all(
    not(any(windows, target_os = "macos")),
    not(feature = "fixture-network")
))]
mod platform {
    pub fn read(_: &str) -> Result<Option<String>, String> {
        Err("This provider requires Windows Credential Manager or macOS Keychain.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Key = Key {
        setting: "apiKey",
        label: "sample key",
        entry: "Tezbar Unit Test Entry That Is Never Read",
        hint: "Get one at example.test.",
    };

    #[test]
    fn the_setting_comes_first_and_the_store_is_not_opened() {
        let key = KEY.choose("  from-settings\n", || panic!("opened the store"));
        assert_eq!(key.unwrap(), "from-settings");
    }

    #[test]
    fn an_existing_entry_still_works_without_a_setting() {
        let key = KEY.choose(" ", || Ok(Some("from-store".into())));
        assert_eq!(key.unwrap(), "from-store");
    }

    #[test]
    fn a_missing_or_unreadable_key_points_to_the_setting() {
        for stored in [
            Ok(None),
            Ok(Some("two words".into())),
            Err("Locked.".into()),
        ] {
            let message = KEY.choose("", || stored).unwrap_err();
            assert!(message.starts_with(
                "Add your sample key in this extension's settings. Get one at example.test."
            ));
        }
    }

    #[test]
    fn a_damaged_setting_is_reported_without_repeating_it() {
        let message = KEY
            .choose("two words", || panic!("opened the store"))
            .unwrap_err();
        assert!(message.contains("sample key") && !message.contains("two words"));
    }
}
