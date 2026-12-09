use crate::model::{subject_key, Consent, ConsentMode, EndReason, SubjectKind};
use crate::store::audit;
use crate::{privacy, Error, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};

const COLUMNS: &str = "id, subject_kind, subject_id, mode, license_version, range_from, range_to,
    granted_at, revoked_at, end_reason";

#[derive(Debug, Clone, Default, Serialize)]
pub struct Revocation {
    pub consent_ids: Vec<i64>,
    pub withdrawn_clip_ids: Vec<i64>,
    pub affected_publication_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AutoOptIn {
    pub broadcaster_id: String,
    pub granted_at: DateTime<Utc>,
    pub range_from: Option<DateTime<Utc>>,
    pub range_to: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct ActiveAuto {
    id: i64,
    #[sqlx(flatten)]
    opt_in: AutoOptIn,
}

pub fn covers(consent: &AutoOptIn, created_at: DateTime<Utc>) -> bool {
    let ongoing = created_at >= consent.granted_at;
    let historical = match (consent.range_from, consent.range_to) {
        (Some(from), Some(to)) => from <= created_at && created_at <= to,
        (Some(from), None) => from <= created_at,
        _ => false,
    };
    ongoing || historical
}

pub async fn grant_manual(
    pool: &PgPool,
    discord_id: i64,
    license_version: &str,
) -> Result<Consent> {
    grant(
        pool,
        SubjectKind::Discord,
        &discord_id.to_string(),
        ConsentMode::Manual,
        license_version,
        (None, None),
    )
    .await
}

pub async fn grant_auto(
    pool: &PgPool,
    broadcaster_id: &str,
    license_version: &str,
    range_from: Option<DateTime<Utc>>,
    range_to: Option<DateTime<Utc>>,
) -> Result<Consent> {
    if range_from.is_none() && range_to.is_some() {
        return Err(Error::Invalid("historical range needs a start"));
    }
    grant(
        pool,
        SubjectKind::Twitch,
        broadcaster_id,
        ConsentMode::Auto,
        license_version,
        (range_from, range_to),
    )
    .await
}

async fn grant(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: &str,
    mode: ConsentMode,
    license_version: &str,
    range: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
) -> Result<Consent> {
    let mut tx = pool.begin().await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT s.license_version FROM clip_studio.settings s
          WHERE s.license_version IS NOT NULL ORDER BY s.guild_id LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if current.as_deref() != Some(license_version) {
        return Err(Error::Invalid("license version is not current"));
    }
    end_active(&mut tx, kind, subject_id, Some(mode), EndReason::Superseded).await?;
    let sql = format!(
        "INSERT INTO clip_studio.consents (subject_kind, subject_id, mode, license_version,
             range_from, range_to)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}"
    );
    let consent: Consent = sqlx::query_as(&sql)
        .bind(kind.as_str())
        .bind(subject_id)
        .bind(mode.as_str())
        .bind(license_version)
        .bind(range.0)
        .bind(range.1)
        .fetch_one(&mut *tx)
        .await?;
    privacy::lift_import_block(&mut tx, &subject_key(kind, subject_id)).await?;
    tx.commit().await?;
    Ok(consent)
}

async fn end_active(
    tx: &mut Transaction<'_, Postgres>,
    kind: SubjectKind,
    subject_id: &str,
    mode: Option<ConsentMode>,
    reason: EndReason,
) -> Result<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "UPDATE clip_studio.consents SET revoked_at = now(), end_reason = $4
          WHERE subject_kind = $1 AND subject_id = $2 AND revoked_at IS NULL
            AND ($3::text IS NULL OR mode = $3)
          RETURNING id",
    )
    .bind(kind.as_str())
    .bind(subject_id)
    .bind(mode.map(ConsentMode::as_str))
    .bind(reason.as_str())
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn revoke(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: &str,
    actor_id: Option<i64>,
) -> Result<Revocation> {
    let mut tx = pool.begin().await?;
    let consent_ids: Vec<i64> = sqlx::query_scalar(
        "UPDATE clip_studio.consents SET revoked_at = COALESCE(revoked_at, now()),
             end_reason = 'revoked'
          WHERE subject_kind = $1 AND subject_id = $2
            AND end_reason IS DISTINCT FROM 'revoked'
          RETURNING id",
    )
    .bind(kind.as_str())
    .bind(subject_id)
    .fetch_all(&mut *tx)
    .await?;
    let withdrawn_clip_ids: Vec<i64> = sqlx::query_scalar(
        "UPDATE clip_studio.clips SET state = 'withdrawn', revision = revision + 1
          WHERE consent_id = ANY($1)
            AND state IN ('processing', 'quarantine', 'ready', 'blocked')
          RETURNING id",
    )
    .bind(&consent_ids)
    .fetch_all(&mut *tx)
    .await?;
    let affected_publication_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT p.id FROM clip_studio.publications p
           JOIN clip_studio.publication_items i ON i.publication_id = p.id
          WHERE i.consent_id = ANY($1)
            AND p.state IN ('uploading', 'private', 'scheduled', 'going_public', 'public')
          ORDER BY p.id",
    )
    .bind(&consent_ids)
    .fetch_all(&mut *tx)
    .await?;
    let outcome = Revocation {
        consent_ids,
        withdrawn_clip_ids,
        affected_publication_ids,
    };
    if !outcome.affected_publication_ids.is_empty() {
        audit::record(
            &mut *tx,
            actor_id,
            "consent_revoked_published",
            &format!("consents:{}", outcome.consent_ids.len()),
            &serde_json::json!({ "publication_ids": outcome.affected_publication_ids }),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(outcome)
}

pub async fn opt_out_auto(pool: &PgPool, broadcaster_id: &str) -> Result<Vec<i64>> {
    let mut tx = pool.begin().await?;
    let ended = end_active(
        &mut tx,
        SubjectKind::Twitch,
        broadcaster_id,
        Some(ConsentMode::Auto),
        EndReason::OptedOut,
    )
    .await?;
    tx.commit().await?;
    Ok(ended)
}

pub async fn member_left(pool: &PgPool, discord_id: i64) -> Result<Vec<i64>> {
    let mut tx = pool.begin().await?;
    let mut ended = end_active(
        &mut tx,
        SubjectKind::Discord,
        &discord_id.to_string(),
        Some(ConsentMode::Auto),
        EndReason::Left,
    )
    .await?;
    for broadcaster_id in privacy::linked_twitch_ids(&mut tx, discord_id).await? {
        ended.extend(
            end_active(
                &mut tx,
                SubjectKind::Twitch,
                &broadcaster_id,
                Some(ConsentMode::Auto),
                EndReason::Left,
            )
            .await?,
        );
    }
    tx.commit().await?;
    Ok(ended)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutoHolder {
    pub consent_id: i64,
    pub discord_ids: Vec<i64>,
}

pub async fn auto_holders(pool: &PgPool) -> Result<Vec<AutoHolder>> {
    let mut tx = pool.begin().await?;
    let mut holders: Vec<AutoHolder> = sqlx::query_as(
        "SELECT id AS consent_id, ARRAY[subject_id::bigint] AS discord_ids
           FROM clip_studio.consents
          WHERE subject_kind = 'discord' AND mode = 'auto' AND revoked_at IS NULL
          ORDER BY id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let links: bool =
        sqlx::query_scalar("SELECT to_regclass('core.discord_platform_connections') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
    if links {
        holders.extend(
            sqlx::query_as::<_, AutoHolder>(
                "SELECT k.id AS consent_id, array_agg(l.discord_id ORDER BY l.discord_id)
                        AS discord_ids
                   FROM clip_studio.consents k
                   JOIN core.discord_platform_connections l
                     ON l.platform = 'twitch' AND l.verified AND l.platform_user_id = k.subject_id
                  WHERE k.subject_kind = 'twitch' AND k.mode = 'auto' AND k.revoked_at IS NULL
                  GROUP BY k.id ORDER BY k.id",
            )
            .fetch_all(&mut *tx)
            .await?,
        );
    }
    tx.commit().await?;
    Ok(holders)
}

pub async fn end_for_left(pool: &PgPool, consent_ids: &[i64]) -> Result<Vec<i64>> {
    if consent_ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar(
        "UPDATE clip_studio.consents SET revoked_at = now(), end_reason = 'left'
          WHERE id = ANY($1) AND mode = 'auto' AND revoked_at IS NULL
          RETURNING id",
    )
    .bind(consent_ids)
    .fetch_all(pool)
    .await?)
}

pub async fn active_auto(pool: &PgPool) -> Result<Vec<AutoOptIn>> {
    Ok(sqlx::query_as(
        "SELECT subject_id AS broadcaster_id, granted_at, range_from, range_to
           FROM clip_studio.consents
          WHERE subject_kind = 'twitch' AND mode = 'auto' AND revoked_at IS NULL
          ORDER BY subject_id",
    )
    .fetch_all(pool)
    .await?)
}

pub async fn import_consent(
    pool: &PgPool,
    broadcaster_id: &str,
    created_at: DateTime<Utc>,
) -> Result<i64> {
    let row: Option<ActiveAuto> = sqlx::query_as(
        "SELECT id, subject_id AS broadcaster_id, granted_at, range_from, range_to
           FROM clip_studio.consents
          WHERE subject_kind = 'twitch' AND subject_id = $1 AND mode = 'auto'
            AND revoked_at IS NULL",
    )
    .bind(broadcaster_id)
    .fetch_optional(pool)
    .await?;
    let Some(ActiveAuto { id, opt_in }) = row else {
        return Err(Error::NoConsent);
    };
    if covers(&opt_in, created_at) {
        Ok(id)
    } else {
        Err(Error::NoConsent)
    }
}

pub async fn for_subject(
    pool: &PgPool,
    kind: SubjectKind,
    subject_id: &str,
) -> Result<Vec<Consent>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.consents
          WHERE subject_kind = $1 AND subject_id = $2 ORDER BY id DESC"
    );
    Ok(sqlx::query_as(&sql)
        .bind(kind.as_str())
        .bind(subject_id)
        .fetch_all(pool)
        .await?)
}
