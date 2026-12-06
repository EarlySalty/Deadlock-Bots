//! Shared protected voting-key composition. No client or default keys.
//! Voter erasure uses the same transaction and privacy fence as grant erasure.
use crate::{
    contract::Error,
    store::{db, delta_web_voting::VoterKeys},
};
use sqlx::{Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

static VOTERS: OnceLock<Arc<VoterKeys>> = OnceLock::new();

fn parse(value: &str) -> Result<VoterKeys, Error> {
    let mut parts = value.split(';');
    let active = parts
        .next()
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|v| *v > 0)
        .ok_or(Error::Storage)?;
    let mut keys = BTreeMap::new();
    let mut used = BTreeSet::new();
    for entry in parts {
        let (v, hex) = entry.split_once(':').ok_or(Error::Storage)?;
        let version = v
            .parse::<i32>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or(Error::Storage)?;
        if hex.len() != 64 || !hex.is_ascii() || keys.contains_key(&version) {
            return Err(Error::Storage);
        }
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| Error::Storage)?;
        }
        if !used.insert(key) {
            return Err(Error::Storage);
        }
        keys.insert(version, key);
    }
    VoterKeys::new(active, keys)
}
pub fn initialize_voters(protected_snapshot: &str) -> Result<(), Error> {
    VOTERS
        .set(Arc::new(parse(protected_snapshot)?))
        .map_err(|_| Error::Storage)
}
pub fn voters() -> Option<Arc<VoterKeys>> {
    VOTERS.get().cloned()
}
/// Must run inside the caller's exclusive privacy-fence transaction. An
/// absent pre-expand schema is compatible; an unavailable key with ballots
/// is not success and the caller must retain the pending erasure.
pub async fn erase_voter(tx: &mut Transaction<'_, Postgres>, subject: &str) -> Result<(), Error> {
    if !subject.starts_with("discord:") {
        return Ok(());
    }
    let available: bool =
        sqlx::query_scalar("SELECT to_regclass('community_clips.web_vote_ballots') IS NOT NULL")
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
    if !available {
        return Ok(());
    }
    let guilds: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT guild_id FROM community_clips.web_vote_ballots ORDER BY guild_id",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    if guilds.is_empty() {
        return Ok(());
    }
    let keys = voters().ok_or(Error::Storage)?;
    for guild in guilds {
        keys.erase_ballots(tx, &guild, subject).await?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_or_reused_voter_keys_fail_closed() {
        let a = "11".repeat(32);
        let b = "22".repeat(32);
        assert!(parse(&format!("2;1:{a};2:{b}")).is_ok());
        for v in [
            String::new(),
            format!("3;1:{a}"),
            format!("1;1:{a};2:{a}"),
            format!("1;1:{a};1:{b}"),
            "1;1:bad".into(),
        ] {
            assert!(parse(&v).is_err());
        }
    }
}
