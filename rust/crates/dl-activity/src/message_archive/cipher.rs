use std::collections::BTreeMap;

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const KEY_NAME_PREFIX: &str = "MESSAGE_ARCHIVE_KEY_V";
const MAX_KEY_VERSION: u32 = 32;
const NONCE_LEN: usize = 24;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveCipherError {
    #[error("Archivschlüssel {0} ist kein 64-stelliger Hexwert")]
    InvalidKey(String),
    #[error("Archivschlüssel {0} ist unbekannt")]
    UnknownKey(String),
    #[error("Nonce hat nicht 24 Byte")]
    InvalidNonce,
    #[error("Archivinhalt konnte nicht verschlüsselt werden")]
    Seal,
    #[error("Archivinhalt konnte nicht entschlüsselt werden")]
    Open,
    #[error("Archivinhalt ist kein gültiges JSON")]
    Payload(#[source] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedAttachment {
    pub filename: String,
    pub content_type: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedContent {
    pub content: String,
    pub attachments: Vec<ArchivedAttachment>,
}

impl ArchivedContent {
    pub fn from_discord(content: &str, attachments: &[dl_discord::MessageAttachment]) -> Self {
        Self {
            content: content.to_owned(),
            attachments: attachments
                .iter()
                .map(|attachment| ArchivedAttachment {
                    filename: attachment.filename.clone(),
                    content_type: attachment.content_type.clone(),
                    url: attachment.url.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedContent {
    pub key_id: String,
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

pub struct ArchiveKeyring {
    current: String,
    ciphers: BTreeMap<String, XChaCha20Poly1305>,
}

impl std::fmt::Debug for ArchiveKeyring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiveKeyring")
            .field("current", &self.current)
            .field("key_ids", &self.ciphers.keys().collect::<Vec<_>>())
            .finish()
    }
}

pub fn content_aad(guild_id: i64, message_id: i64, version: i32) -> Vec<u8> {
    format!("dl-message-archive|{guild_id}|{message_id}|{version}").into_bytes()
}

fn parse_key(name: &str, value: &str) -> Result<XChaCha20Poly1305, ArchiveCipherError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(value.trim(), bytes.as_mut())
        .map_err(|_| ArchiveCipherError::InvalidKey(name.to_owned()))?;
    XChaCha20Poly1305::new_from_slice(bytes.as_ref())
        .map_err(|_| ArchiveCipherError::InvalidKey(name.to_owned()))
}

impl ArchiveKeyring {
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, ArchiveCipherError> {
        let mut ciphers = BTreeMap::new();
        let mut current = None;
        for version in 1..=MAX_KEY_VERSION {
            let name = format!("{KEY_NAME_PREFIX}{version}");
            let Some(value) = lookup(&name).map(Zeroizing::new) else {
                continue;
            };
            if value.trim().is_empty() {
                continue;
            }
            let key_id = format!("v{version}");
            ciphers.insert(key_id.clone(), parse_key(&name, &value)?);
            current = Some(key_id);
        }
        Ok(current.map(|current| Self { current, ciphers }))
    }

    pub fn current_key_id(&self) -> &str {
        &self.current
    }

    pub fn seal(
        &self,
        content: &ArchivedContent,
        aad: &[u8],
    ) -> Result<SealedContent, ArchiveCipherError> {
        let cipher = self
            .ciphers
            .get(&self.current)
            .ok_or_else(|| ArchiveCipherError::UnknownKey(self.current.clone()))?;
        let plaintext =
            Zeroizing::new(serde_json::to_vec(content).map_err(ArchiveCipherError::Payload)?);
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext.as_slice(),
                    aad,
                },
            )
            .map_err(|_| ArchiveCipherError::Seal)?;
        Ok(SealedContent {
            key_id: self.current.clone(),
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    pub fn open(
        &self,
        sealed: &SealedContent,
        aad: &[u8],
    ) -> Result<ArchivedContent, ArchiveCipherError> {
        let cipher = self
            .ciphers
            .get(&sealed.key_id)
            .ok_or_else(|| ArchiveCipherError::UnknownKey(sealed.key_id.clone()))?;
        if sealed.nonce.len() != NONCE_LEN {
            return Err(ArchiveCipherError::InvalidNonce);
        }
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(&sealed.nonce),
                    Payload {
                        msg: sealed.ciphertext.as_slice(),
                        aad,
                    },
                )
                .map_err(|_| ArchiveCipherError::Open)?,
        );
        serde_json::from_slice(&plaintext).map_err(ArchiveCipherError::Payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_ONE: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    const KEY_TWO: &str = "1f1e1d1c1b1a191817161514131211100f0e0d0c0b0a09080706050403020100";

    fn keyring(values: &[(&str, &str)]) -> ArchiveKeyring {
        let values: BTreeMap<String, String> = values
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        ArchiveKeyring::from_lookup(|name| values.get(name).cloned())
            .expect("valid keys")
            .expect("key present")
    }

    fn sample() -> ArchivedContent {
        ArchivedContent {
            content: "Grüße aus dem Archiv".to_owned(),
            attachments: vec![ArchivedAttachment {
                filename: "clip.mp4".to_owned(),
                content_type: "video/mp4".to_owned(),
                url: "https://cdn.discordapp.com/attachments/1/2/clip.mp4".to_owned(),
            }],
        }
    }

    #[test]
    fn round_trip_restores_content_and_hides_plaintext() {
        let keys = keyring(&[("MESSAGE_ARCHIVE_KEY_V1", KEY_ONE)]);
        let aad = content_aad(1, 2, 0);
        let sealed = keys.seal(&sample(), &aad).expect("seal");
        assert_eq!(sealed.key_id, "v1");
        assert_eq!(sealed.nonce.len(), NONCE_LEN);
        let needle = "Archiv".as_bytes();
        assert!(!sealed
            .ciphertext
            .windows(needle.len())
            .any(|window| window == needle));
        assert_eq!(keys.open(&sealed, &aad).expect("open"), sample());
    }

    #[test]
    fn every_seal_uses_a_fresh_nonce() {
        let keys = keyring(&[("MESSAGE_ARCHIVE_KEY_V1", KEY_ONE)]);
        let aad = content_aad(1, 2, 0);
        let first = keys.seal(&sample(), &aad).expect("seal");
        let second = keys.seal(&sample(), &aad).expect("seal");
        assert_ne!(first.nonce, second.nonce);
        assert_ne!(first.ciphertext, second.ciphertext);
    }

    #[test]
    fn ciphertext_is_bound_to_its_row() {
        let keys = keyring(&[("MESSAGE_ARCHIVE_KEY_V1", KEY_ONE)]);
        let sealed = keys.seal(&sample(), &content_aad(1, 2, 0)).expect("seal");
        assert!(matches!(
            keys.open(&sealed, &content_aad(1, 3, 0)),
            Err(ArchiveCipherError::Open)
        ));
        assert!(matches!(
            keys.open(&sealed, &content_aad(1, 2, 1)),
            Err(ArchiveCipherError::Open)
        ));
    }

    #[test]
    fn rotation_seals_with_newest_key_and_opens_older_rows() {
        let old = keyring(&[("MESSAGE_ARCHIVE_KEY_V1", KEY_ONE)]);
        let aad = content_aad(1, 2, 0);
        let old_row = old.seal(&sample(), &aad).expect("seal");
        let rotated = keyring(&[
            ("MESSAGE_ARCHIVE_KEY_V1", KEY_ONE),
            ("MESSAGE_ARCHIVE_KEY_V2", KEY_TWO),
        ]);
        assert_eq!(rotated.current_key_id(), "v2");
        assert_eq!(rotated.open(&old_row, &aad).expect("open old"), sample());
        let new_row = rotated.seal(&sample(), &aad).expect("seal");
        assert_eq!(new_row.key_id, "v2");
        assert!(matches!(
            old.open(&new_row, &aad),
            Err(ArchiveCipherError::UnknownKey(_))
        ));
    }

    #[test]
    fn missing_or_malformed_keys_are_reported_without_value() {
        assert!(ArchiveKeyring::from_lookup(|_| None)
            .expect("no key is fine")
            .is_none());
        let err = ArchiveKeyring::from_lookup(|name| {
            (name == "MESSAGE_ARCHIVE_KEY_V1").then(|| "geheim-aber-kaputt".to_owned())
        })
        .expect_err("malformed key");
        let text = err.to_string();
        assert!(text.contains("MESSAGE_ARCHIVE_KEY_V1"));
        assert!(!text.contains("geheim"));
    }
}
