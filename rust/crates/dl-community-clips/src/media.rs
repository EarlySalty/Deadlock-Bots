//! Trusted E attestation boundary; no client can certify files itself.
use crate::{
    contract::*,
    rights::valid_native_media,
    store::{db, Store},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;
fn checksum(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn reference(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 512
        && v.bytes().all(|b| b.is_ascii_graphic())
        && !v.contains("://")
        && !v.contains("..")
}
#[derive(Debug, Deserialize)]
pub struct NativeAttestation {
    pub clip_id: Uuid,
    pub revision: u64,
    pub width: u32,
    pub height: u32,
    pub checksum: String,
    pub asset_ref: String,
}
#[derive(Debug, Deserialize)]
pub struct UploadAttestation {
    pub upload_id: Uuid,
    pub project_id: Uuid,
    pub project_revision: u64,
    pub kind: String,
    pub sha256: String,
    pub asset_ref: String,
    pub size_bytes: String,
}
pub async fn native(pool: &PgPool, g: &Snowflake, a: NativeAttestation) -> Result<Value, Error> {
    native_inner(pool, g, a, None).await
}
pub async fn native_leased(
    pool: &PgPool,
    g: &Snowflake,
    a: NativeAttestation,
    token: Uuid,
) -> Result<Value, Error> {
    native_inner(pool, g, a, Some(token)).await
}
async fn native_inner(
    pool: &PgPool,
    g: &Snowflake,
    a: NativeAttestation,
    token: Option<Uuid>,
) -> Result<Value, Error> {
    if !checksum(&a.checksum)
        || !reference(&a.asset_ref)
        || !valid_native_media(Some(a.width), Some(a.height))
    {
        return Err(Error::Media);
    }
    let store = Store::new(pool.clone());
    let mut tx = store.lock(g).await?;
    // Existing in-process test helper remains compatible; production media router requires a lease.
    if let Some(token) = token {
        use sha2::{Digest, Sha256};
        let proof = Sha256::digest(token.as_bytes()).to_vec();
        let valid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_import_leases l JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE l.guild_id=$1 AND l.clip_id=$2 AND l.revision=$3 AND l.token_hash=$4 AND l.expires_at>clock_timestamp() AND (c.revision=l.revision OR (c.asset='ready' AND c.revision=l.revision+1)) AND c.asset IN ('metadata','fetching','ready') AND s.game_id='2132205352' AND community_clips.privacy_restore_ready() AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) AND (s.provider<>'upload' OR s.source_id=$5) AND (NOT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.consumed_grant=c.grant_id AND w.provider=c.provider AND w.source_id=c.source_id AND w.asset_ref::text=$5 AND w.consumed_at IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired z WHERE z.guild_id=w.guild_id AND z.asset_ref=w.asset_ref::text))))")
            .bind(g.as_str()).bind(a.clip_id).bind(i64::try_from(a.revision).map_err(|_|Error::Invalid)?).bind(proof).bind(&a.asset_ref).fetch_one(&mut *tx).await.map_err(db)?;
        if !valid {
            return Err(Error::Rights);
        }
    }
    let row=sqlx::query("SELECT c.revision,c.provider,c.source_id,c.asset,c.rights,gr.status,gs.enabled,s.width,s.height,s.checksum,s.blob_ref FROM community_clips.guild_clips c JOIN community_clips.effective_grants gr USING(guild_id,grant_id) JOIN community_clips.guild_settings gs USING(guild_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE c.guild_id=$1 AND c.clip_id=$2").bind(g.as_str()).bind(a.clip_id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
    let rev: i64 = row.try_get("revision").map_err(db)?;
    if !row.try_get::<bool, _>("enabled").map_err(db)?
        || row.try_get::<String, _>("rights").map_err(db)? != "active"
        || row.try_get::<String, _>("status").map_err(db)? != "active"
    {
        return Err(Error::Rights);
    }
    let w = i32::try_from(a.width).map_err(|_| Error::Invalid)?;
    let h = i32::try_from(a.height).map_err(|_| Error::Invalid)?;
    if row.try_get::<String, _>("asset").map_err(db)? == "ready" {
        if row
            .try_get::<Option<String>, _>("checksum")
            .map_err(db)?
            .as_deref()
            == Some(a.checksum.as_str())
            && row
                .try_get::<Option<String>, _>("blob_ref")
                .map_err(db)?
                .as_deref()
                == Some(a.asset_ref.as_str())
            && row.try_get::<Option<i32>, _>("width").map_err(db)? == Some(w)
            && row.try_get::<Option<i32>, _>("height").map_err(db)? == Some(h)
        {
            return Ok(json!({"revision":rev}));
        }
        return Err(Error::Rights);
    }
    if !matches!(
        row.try_get::<String, _>("asset").map_err(db)?.as_str(),
        "metadata" | "fetching"
    ) {
        return Err(Error::Rights);
    }
    cas(a.revision, u64::try_from(rev).map_err(|_| Error::Storage)?)?;
    sqlx::query("UPDATE community_clips.sources SET width=$4,height=$5,checksum=$6,blob_ref=$7 WHERE guild_id=$1 AND provider=$2 AND source_id=$3").bind(g.as_str()).bind(row.try_get::<String,_>("provider").map_err(db)?).bind(row.try_get::<String,_>("source_id").map_err(db)?).bind(w).bind(h).bind(&a.checksum).bind(&a.asset_ref).execute(&mut *tx).await.map_err(db)?;
    let next:i64=sqlx::query_scalar("UPDATE community_clips.guild_clips SET asset='ready',revision=revision+1 WHERE guild_id=$1 AND clip_id=$2 RETURNING revision").bind(g.as_str()).bind(a.clip_id).fetch_one(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(json!({"revision":next}))
}
pub async fn upload(pool: &PgPool, g: &Snowflake, a: UploadAttestation) -> Result<Value, Error> {
    if a.upload_id.is_nil()
        || !checksum(&a.sha256)
        || !reference(&a.asset_ref)
        || !matches!(a.kind.as_str(), "final_video" | "thumbnail")
    {
        return Err(Error::Media);
    }
    let bytes = a.size_bytes.parse::<i64>().map_err(|_| Error::Invalid)?;
    if bytes <= 0 || bytes.to_string() != a.size_bytes {
        return Err(Error::Invalid);
    }
    let rev = i64::try_from(a.project_revision).map_err(|_| Error::Invalid)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(g).await?;
    let enabled: bool =
        sqlx::query_scalar("SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1")
            .bind(g.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if !enabled {
        return Err(Error::Forbidden);
    }
    let row = sqlx::query(
        "SELECT revision,state FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g.as_str())
    .bind(a.project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    let current: i64 = row.try_get("revision").map_err(db)?;
    let identity: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT community_clips.project_content_identity($1,$2)")
            .bind(g.as_str())
            .bind(a.project_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    let identity = identity.ok_or(Error::Rights)?;
    // Exact-revision trusted attestations remain compatible; stale uploads need
    // the immutable creation proof recorded by E, never a client-supplied hash.
    let proof:Option<Vec<u8>>=sqlx::query_scalar("SELECT content_identity FROM community_clips.upload_revision_proofs WHERE guild_id=$1 AND project_id=$2 AND revision=$3")
        .bind(g.as_str()).bind(a.project_id).bind(rev).fetch_optional(&mut *tx).await.map_err(db)?;
    if proof.as_ref().is_some_and(|b| b != &identity) || (rev != current && proof.is_none()) {
        return Err(Error::Rights);
    }
    if matches!(
        row.try_get::<String, _>("state").map_err(db)?.as_str(),
        "blocked" | "published" | "publishing"
    ) {
        return Err(Error::Rights);
    }
    let allowed: bool = sqlx::query_scalar("SELECT community_clips.project_use_gate($1,$2,$3)")
        .bind(g.as_str())
        .bind(a.project_id)
        .bind(current)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if !allowed {
        return Err(Error::Rights);
    }
    crate::rights::attestation::verify_project_grants(&mut tx, g.as_str(), a.project_id).await?;
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes,content_identity) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING").bind(g.as_str()).bind(a.upload_id).bind(a.project_id).bind(rev).bind(&a.kind).bind(&a.asset_ref).bind(&a.sha256).bind(bytes).bind(&identity).execute(&mut *tx).await.map_err(db)?;
    let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.verified_uploads WHERE guild_id=$1 AND upload_id=$2 AND project_id=$3 AND project_revision=$4 AND kind=$5 AND asset_ref=$6 AND sha256=$7 AND bytes=$8 AND content_identity=$9)").bind(g.as_str()).bind(a.upload_id).bind(a.project_id).bind(rev).bind(&a.kind).bind(&a.asset_ref).bind(&a.sha256).bind(bytes).bind(&identity).fetch_one(&mut *tx).await.map_err(db)?;
    if !same {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(db)?;
    Ok(json!({"upload_id":a.upload_id,"verified":true}))
}
