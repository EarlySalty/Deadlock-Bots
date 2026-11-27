//! Separate keyring for pending I2 identity bindings. Keys are injected by
//! trusted startup composition, never generated from a public identity.
use crate::contract::Error;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
pub struct IntentKeys {
    active: u32,
    keys: BTreeMap<u32, [u8; 32]>,
}
impl IntentKeys {
    pub fn new(active: u32, keys: BTreeMap<u32, [u8; 32]>) -> Result<Self, Error> {
        let distinct = keys.values().collect::<BTreeSet<_>>();
        if active == 0
            || active > i32::MAX as u32
            || !keys.contains_key(&active)
            || distinct.len() != keys.len()
            || keys.keys().any(|v| *v == 0 || *v > i32::MAX as u32)
        {
            return Err(Error::Storage);
        }
        Ok(Self { active, keys })
    }
    pub fn active(&self) -> u32 {
        self.active
    }
    pub fn binding(
        &self,
        reviewer: bool,
        version: u32,
        guild: &str,
        subject: &str,
        operation: Uuid,
    ) -> Result<String, Error> {
        let key = self.keys.get(&version).ok_or(Error::Storage)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Storage)?;
        let purpose: &[u8] = if reviewer {
            b"ccs:web-intent:reviewer:v1"
        } else {
            b"ccs:web-intent:actor:v1"
        };
        for value in [
            purpose,
            &version.to_be_bytes(),
            guild.as_bytes(),
            subject.as_bytes(),
            operation.as_bytes(),
        ] {
            mac.update(&(value.len() as u64).to_be_bytes());
            mac.update(value);
        }
        Ok(mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_is_scoped_and_old_key_remains_stable() {
        let k = IntentKeys::new(2, [(1, [1; 32]), (2, [2; 32])].into_iter().collect()).unwrap();
        let op = Uuid::new_v4();
        let old = k.binding(false, 1, "123", "discord:42", op).unwrap();
        assert_eq!(old, k.binding(false, 1, "123", "discord:42", op).unwrap());
        for other in [
            k.binding(true, 1, "123", "discord:42", op),
            k.binding(false, 2, "123", "discord:42", op),
            k.binding(false, 1, "456", "discord:42", op),
            k.binding(false, 1, "123", "discord:43", op),
            k.binding(false, 1, "123", "discord:42", Uuid::new_v4()),
        ] {
            assert_ne!(old, other.unwrap());
        }
        assert!(k.binding(false, 3, "123", "discord:42", op).is_err());
    }
}
