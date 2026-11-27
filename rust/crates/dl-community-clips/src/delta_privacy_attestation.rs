//! Explicit, versioned assent to legally approved terms. No date of birth or
//! identity-document collection. Trust the authenticated session, not a user ID.
use crate::{contract::Error, store::db};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RightsAttestation {
    pub license_version: String,
    pub policy_revision: i64,
    pub wording_hash: String,
    pub adult_confirmed: bool,
    pub rights_confirmed: bool,
    pub third_party_cleared: bool,
    pub music_cleared: bool,
    /// Editing, compilation, publication, monetization and attribution under
    /// the exact approved license wording, not unlimited rights transfer.
    pub scope_confirmed: bool,
}
impl RightsAttestation {
    pub fn validate(&self, version: &str) -> Result<(), Error> {
        if self.license_version != version
            || self.policy_revision <= 0
            || self.wording_hash.len() != 64
            || !self
                .wording_hash
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || !self.adult_confirmed
            || !self.rights_confirmed
            || !self.third_party_cleared
            || !self.music_cleared
            || !self.scope_confirmed
        {
            return Err(Error::Rights);
        }
        Ok(())
    }
    pub async fn require_current(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
        version: &str,
    ) -> Result<(), Error> {
        self.validate(version)?;
        let allowed:bool=sqlx::query_scalar("SELECT community_clips.privacy_restore_ready() AND EXISTS(
          SELECT 1 FROM community_clips.grant_attestation_policies p
          JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(p.guild_id,p.license_version)
          JOIN community_clips.guild_settings s ON s.guild_id=p.guild_id
          WHERE p.guild_id=$1 AND p.license_version=$2 AND p.revision=$3 AND encode(p.wording_hash,'hex')=$4
           AND p.wording_hash=l.wording_hash AND p.active AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL
           AND l.approved_at IS NOT NULL AND s.enabled AND s.current_license_version=p.license_version)")
          .bind(guild).bind(version).bind(self.policy_revision).bind(&self.wording_hash)
          .fetch_one(&mut **tx).await.map_err(db)?;
        if !allowed {
            return Err(Error::Rights);
        }
        Ok(())
    }
    /// Insert in the immutable event transaction. Never infer an attestation
    /// from an old grant, a membership observation, or a DM opt-in.
    pub async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
        event: Uuid,
        fingerprint: &[u8],
    ) -> Result<(), Error> {
        self.require_current(tx, guild, &self.license_version)
            .await?;
        sqlx::query("INSERT INTO community_clips.grant_attestations
          (guild_id,event_id,license_version,policy_revision,wording_hash,adult_confirmed,rights_confirmed,
           third_party_cleared,music_cleared,scope_confirmed,fingerprint)
          VALUES($1,$2,$3,$4,decode($5,'hex'),$6,$7,$8,$9,$10,$11)")
          .bind(guild).bind(event).bind(&self.license_version).bind(self.policy_revision).bind(&self.wording_hash)
          .bind(self.adult_confirmed).bind(self.rights_confirmed).bind(self.third_party_cleared).bind(self.music_cleared)
          .bind(self.scope_confirmed).bind(fingerprint).execute(&mut **tx).await.map_err(db)?;
        super::evidence::project_event(tx, guild, event).await?;
        Ok(())
    }
}
pub async fn require_grant(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    grant: Uuid,
) -> Result<(), Error> {
    let allowed: bool = sqlx::query_scalar("SELECT community_clips.grant_attestation_ok($1,$2)")
        .bind(guild)
        .bind(grant)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    if !allowed {
        return Err(Error::Rights);
    }
    super::evidence::verify_grant(tx, guild, grant).await
}
/// Additional cryptographic evidence check for callers that already hold the
/// privacy read/write fence and have passed the SQL project gate.
pub async fn verify_project_grants(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    project: Uuid,
) -> Result<(), Error> {
    let grants: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT c.grant_id FROM community_clips.project_items i
         JOIN community_clips.guild_clips c USING(guild_id,clip_id)
         WHERE i.guild_id=$1 AND i.project_id=$2 AND i.included ORDER BY c.grant_id",
    )
    .bind(guild)
    .bind(project)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    for grant in grants {
        require_grant(tx, guild, grant).await?;
    }
    Ok(())
}
/// Publication snapshot, not the mutable project selection. Revoked/missing or
/// unauthenticated evidence cannot authorize a provider-side visibility effect.
pub async fn verify_publication_grants(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    publication: Uuid,
) -> Result<(), Error> {
    let grants: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT grant_id FROM community_clips.publication_items
         WHERE guild_id=$1 AND publication_id=$2 ORDER BY grant_id",
    )
    .bind(guild)
    .bind(publication)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    if grants.is_empty() {
        return Err(Error::Rights);
    }
    for grant in grants {
        require_grant(tx, guild, grant).await?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_each_missing_declaration_and_stale_terms() {
        let valid = RightsAttestation {
            license_version: "v2".into(),
            policy_revision: 1,
            wording_hash: "aa".repeat(32),
            adult_confirmed: true,
            rights_confirmed: true,
            third_party_cleared: true,
            music_cleared: true,
            scope_confirmed: true,
        };
        assert!(valid.validate("v2").is_ok());
        assert!(valid.validate("v1").is_err());
        for field in [
            "adult_confirmed",
            "rights_confirmed",
            "third_party_cleared",
            "music_cleared",
            "scope_confirmed",
        ] {
            let mut json = serde_json::to_value(&valid).unwrap();
            json[field] = serde_json::json!(false);
            assert!(serde_json::from_value::<RightsAttestation>(json)
                .unwrap()
                .validate("v2")
                .is_err());
        }
    }
}
