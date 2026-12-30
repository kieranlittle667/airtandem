//! Keeps AirPlay passwords and pairings in the settings file encrypted, with the Windows data protection API,
//! so only this Windows account on this computer can read them.
//!
//! A saved password looks like `dpapi:` followed by hex. Plain passwords, from older versions, are
//! still read, and are encrypted the next time the settings are saved.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const PREFIX: &str = "dpapi:";

#[cfg(windows)]
fn transform(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
    };
    let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(data.len()).ok()?, pbData: data.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input outlives the call, and the output the system allocates is copied, then
    // freed once.
    unsafe {
        let done = if encrypt {
            CryptProtectData(
                &input,
                windows::core::w!("AirTandem"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        done.ok()?;
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Some(result)
    }
}

#[cfg(not(windows))]
fn transform(_data: &[u8], _encrypt: bool) -> Option<Vec<u8>> {
    None
}

/// The password as it's saved, or `None` if it can't be encrypted.
pub fn seal(password: &str) -> Option<String> {
    let sealed = transform(password.as_bytes(), true)?;
    Some(PREFIX.to_owned() + &sealed.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// A saved password, or `None` if it can't be decrypted, such as one copied from another account.
pub fn open(saved: &str) -> Option<String> {
    let Some(hex) = saved.strip_prefix(PREFIX) else {
        return Some(saved.to_owned());
    };
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Vec<u8> =
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    String::from_utf8(transform(&bytes, false)?).ok()
}

/// For `#[serde(with)]` on the passwords and pairings by speaker id.
pub mod passwords {
    use super::*;

    pub fn serialize<S: Serializer>(passwords: &BTreeMap<String, String>, serializer: S) -> Result<S::Ok, S::Error> {
        let sealed: BTreeMap<&String, String> = passwords
            .iter()
            .filter_map(|(id, password)| match seal(password) {
                Some(sealed) => Some((id, sealed)),
                None => {
                    // Asked for again next time, rather than written down in plain text.
                    tracing::warn!("couldn't encrypt an AirPlay password or pairing, so it isn't saved");
                    None
                }
            })
            .collect();
        sealed.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error> {
        let saved = BTreeMap::<String, String>::deserialize(deserializer)?;
        Ok(saved
            .into_iter()
            .filter_map(|(id, value)| match open(&value) {
                Some(password) => Some((id, password)),
                None => {
                    tracing::warn!(
                        "a saved AirPlay password or pairing couldn't be decrypted, so it will be asked for again"
                    );
                    None
                }
            })
            .collect())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn passwords_round_trip_and_are_not_plain() {
        let sealed = seal("hunter2 £").unwrap();
        assert!(sealed.starts_with(PREFIX) && !sealed.contains("hunter2"));
        assert_eq!(open(&sealed).as_deref(), Some("hunter2 £"));
        // Older settings files hold them plain.
        assert_eq!(open("plain").as_deref(), Some("plain"));
        assert_eq!(open("dpapi:zz"), None);
        assert_eq!(open("dpapi:0011"), None);
    }
}
