//! Package E. Blocking I/O; call from bounded blocking workers, never an async reactor.
//! No production host is mounted here. All authority comes from a trusted central gate.
pub mod api;
pub mod delta_media_provider;
pub mod delta_media_submission;
pub mod export;
pub mod ingress;
pub mod pg;
pub mod probe;
pub mod scan;
pub mod store;
pub mod worker;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("forbidden or stale authority")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("invalid media or input")]
    Invalid,
    #[error("size or quota exceeded")]
    Limit,
    #[error("media workers busy; retry later")]
    Busy,
    #[error("offset or immutable identity conflict")]
    Conflict,
    #[error("storage unavailable")]
    Storage,
    #[error("provider unavailable or unsupported")]
    Provider,
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Storage
    }
}
impl From<zip::result::ZipError> for Error {
    fn from(_: zip::result::ZipError) -> Self {
        Self::Storage
    }
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub guild_id: String,
    // Derived from a verified session or service, never JSON body.
    pub actor_id: String,
}
impl Principal {
    pub fn validate(&self) -> Result<()> {
        if !snowflake(&self.guild_id)
            || self.actor_id.is_empty()
            || self.actor_id.len() > 256
            || self.actor_id.chars().any(char::is_control)
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}
pub fn snowflake(s: &str) -> bool {
    s.parse::<u64>().is_ok_and(|v| v > 0 && v.to_string() == s)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Original,
    FinalVideo,
    Thumbnail,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Import,
    Upload,
    Preview,
    Export,
    PublishRead,
    Retention,
}
#[derive(Clone, Debug)]
pub struct Check<'a> {
    pub principal: &'a Principal,
    pub action: Action,
    // For upload = project ID, import = authenticated operation/clip ID,
    // preview = clip ID, export = export ID, publish = publication ID,
    // retention = ref ID. Gate must prove resource and optional asset relation.
    pub resource: Uuid,
    pub revision: Option<u64>,
    pub asset: Option<Uuid>,
    pub lease: Option<&'a str>,
}
pub trait Gate: Send + Sync {
    fn allowed(&self, check: &Check<'_>) -> Result<()>;
    /// Execute a bounded local unlink/fsync under the same authoritative
    /// retention fence. Production PgAuthority holds the DB transaction;
    /// simple local test gates use the default check.
    fn retention_effect(
        &self,
        check: &Check<'_>,
        effect: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        if check.action != Action::Retention || check.asset != Some(check.resource) {
            return Err(Error::Forbidden);
        }
        self.allowed(check)?;
        effect()
    }
}
pub fn authorize(gate: &dyn Gate, check: &Check<'_>) -> Result<()> {
    check.principal.validate()?;
    if check.resource.is_nil() {
        return Err(Error::Forbidden);
    }
    gate.allowed(check)
}
pub fn valid_sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn digest(mut reader: impl Read) -> Result<(String, u64)> {
    let mut h = Sha256::new();
    let mut n = 0u64;
    let mut buf = [0; 65536];
    loop {
        let got = reader.read(&mut buf)?;
        if got == 0 {
            break;
        }
        n = n.checked_add(got as u64).ok_or(Error::Limit)?;
        h.update(&buf[..got]);
    }
    Ok((hex::encode(h.finalize()), n))
}
pub fn safe_filename(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':'])
        && !s.chars().any(char::is_control)
}
