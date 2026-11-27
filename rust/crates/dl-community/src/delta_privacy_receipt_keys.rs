//! Purpose-specific key ring for Scout ACK receipts. The caller supplies the
//! protected Infisical/KMS snapshot; no environment fallback or default key.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet};

type ReceiptMac = Hmac<Sha256>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyConfig {
    version: i32,
    key_base64: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRingConfig {
    active_version: i32,
    keys: Vec<KeyConfig>,
}

// Deliberately not Debug or Serialize. Do not expose the keyring to exports.
pub struct ReceiptKeys {
    active_version: i32,
    keys: BTreeMap<i32, ReceiptMac>,
}
impl ReceiptKeys {
    pub fn from_protected_snapshot(value: &str) -> Result<Self, &'static str> {
        let config: KeyRingConfig =
            serde_json::from_str(value).map_err(|_| "invalid Scout receipt key configuration")?;
        let mut keys = BTreeMap::new();
        let mut used = BTreeSet::new();
        for entry in config.keys {
            let raw = STANDARD
                .decode(entry.key_base64)
                .map_err(|_| "invalid Scout receipt key configuration")?;
            if entry.version <= 0
                || raw.len() != 32
                || keys.contains_key(&entry.version)
                || !used.insert(raw.clone())
            {
                return Err("invalid Scout receipt key configuration");
            }
            let mac = ReceiptMac::new_from_slice(&raw)
                .map_err(|_| "invalid Scout receipt key configuration")?;
            keys.insert(entry.version, mac);
        }
        if !keys.contains_key(&config.active_version) {
            return Err("Scout receipt active key unavailable");
        }
        Ok(Self {
            active_version: config.active_version,
            keys,
        })
    }

    fn mac(
        &self,
        version: i32,
        discord_id: i64,
        operation_id: &str,
        epoch: i64,
        action: &str,
        activity_since: Option<chrono::DateTime<chrono::Utc>>,
        status: &str,
    ) -> Option<ReceiptMac> {
        if discord_id <= 0
            || epoch <= 0
            || operation_id.len() != 36
            || !matches!(action, "erase" | "consent")
            || (action == "consent") != activity_since.is_some()
            || !matches!(status, "applied" | "replayed")
        {
            return None;
        }
        let mut mac = self.keys.get(&version)?.clone();
        mac.update(b"deadlock:scout:privacy-ack:global:twitch-scout:v3\0");
        mac.update(&version.to_be_bytes());
        mac.update(&discord_id.to_be_bytes());
        mac.update(operation_id.as_bytes());
        mac.update(&epoch.to_be_bytes());
        mac.update(&[
            u8::from(action == "consent"),
            u8::from(status == "replayed"),
        ]);
        if let Some(since) = activity_since {
            mac.update(&since.timestamp_micros().to_be_bytes());
        }
        Some(mac)
    }
    pub(super) fn tag(
        &self,
        discord_id: i64,
        operation_id: &str,
        epoch: i64,
        action: &str,
        activity_since: Option<chrono::DateTime<chrono::Utc>>,
        status: &str,
    ) -> Option<(i32, Vec<u8>)> {
        let mac = self.mac(
            self.active_version,
            discord_id,
            operation_id,
            epoch,
            action,
            activity_since,
            status,
        )?;
        Some((self.active_version, mac.finalize().into_bytes().to_vec()))
    }
    pub(super) fn verifies(
        &self,
        version: i32,
        discord_id: i64,
        operation_id: &str,
        epoch: i64,
        action: &str,
        activity_since: Option<chrono::DateTime<chrono::Utc>>,
        status: &str,
        tag: &[u8],
    ) -> bool {
        self.mac(
            version,
            discord_id,
            operation_id,
            epoch,
            action,
            activity_since,
            status,
        )
        .is_some_and(|mac| mac.verify_slice(tag).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(active: i32, versions: &[i32]) -> ReceiptKeys {
        let keys = versions
            .iter()
            .map(|v| {
                serde_json::json!({
                    "version":v, "key_base64":STANDARD.encode([*v as u8;32])
                })
            })
            .collect::<Vec<_>>();
        ReceiptKeys::from_protected_snapshot(
            &serde_json::json!({
                "active_version":active,"keys":keys
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn receipt_tags_bind_subject_operation_and_key_version() {
        let old = ring(1, &[1]);
        let op = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let (version, tag) = old.tag(42, op, 1, "erase", None, "applied").unwrap();
        let current = ring(2, &[1, 2]);
        assert!(current.verifies(version, 42, op, 1, "erase", None, "applied", &tag));
        assert!(!current.verifies(version, 43, op, 1, "erase", None, "applied", &tag));
        assert!(!current.verifies(version, 42, other, 1, "erase", None, "applied", &tag));
        assert!(!current.verifies(version, 42, op, 2, "erase", None, "applied", &tag));
        assert!(!current.verifies(version, 42, op, 1, "erase", None, "replayed", &tag));
        assert!(!current.verifies(
            version,
            42,
            op,
            1,
            "consent",
            Some(chrono::Utc::now()),
            "applied",
            &tag
        ));
        assert!(!current.verifies(2, 42, op, 1, "erase", None, "applied", &tag));
        assert!(!ring(2, &[2]).verifies(version, 42, op, 1, "erase", None, "applied", &tag));
        assert_eq!(
            current.tag(42, op, 1, "erase", None, "applied").unwrap().0,
            2
        );
    }

    #[test]
    fn invalid_key_configuration_has_no_fallback() {
        assert!(ReceiptKeys::from_protected_snapshot("{}").is_err());
        assert!(
            ReceiptKeys::from_protected_snapshot(
                &serde_json::json!({"active_version":2,"keys":[{"version":1,
                "key_base64":STANDARD.encode([1u8;32])}]})
                .to_string()
            )
            .is_err()
        );
        assert!(
            ReceiptKeys::from_protected_snapshot(
                &serde_json::json!({"active_version":1,"keys":[{"version":1,
                "key_base64":STANDARD.encode([1u8;32])},{"version":1,
                "key_base64":STANDARD.encode([2u8;32])}]})
                .to_string()
            )
            .is_err()
        );
    }
}
