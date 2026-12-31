use crate::model::{subject_key, SubjectKind};
use crate::retention::evidence_until;
use crate::store::{audit, outbox};
use crate::Result;
use chrono::Utc;
use dl_central_db::dm_optout::scoped_tags;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeMap;

pub const SUBJECT_SCOPE: &str = "clip-studio-subject:v1";
pub const ERASURE_SCOPE: &str = "clip_studio";
pub const IMPORT_BLOCK_KIND: &str = "clip_import";

pub const HANDLED_COLUMNS: &[(&str, &str)] = &[
    ("clip_studio.clips", "creator_discord_id"),
    ("clip_studio.clips", "broadcaster_id"),
    ("clip_studio.consents", "subject_id"),
    ("clip_studio.publication_items", "creator_discord_id"),
    ("clip_studio.publication_items", "broadcaster_id"),
    ("clip_studio.ballots", "voter_id"),
    ("clip_studio.projects", "assignee_id"),
    ("clip_studio.audit", "actor_id"),
];

pub const PERSONAL_COLUMNS: &[(&str, &str)] = &[
    ("clip_studio.clips", "source_url"),
    ("clip_studio.clips", "external_id"),
    ("clip_studio.clips", "title"),
    ("clip_studio.clips", "credit_name"),
    ("clip_studio.clips", "profile_url"),
    ("clip_studio.clips", "consent_id"),
    ("clip_studio.clips", "note"),
    ("clip_studio.clips", "tags"),
    ("clip_studio.clips", "media_path"),
    ("clip_studio.publication_items", "credit_name"),
    ("clip_studio.publication_items", "profile_url"),
    ("clip_studio.audit", "detail"),
    ("clip_studio.erasures", "subject_tag"),
    ("clip_studio.import_blocks", "subject_tag"),
    ("clip_studio.license_versions", "rights_holder"),
    ("clip_studio.license_versions", "rights_contact"),
    ("clip_studio.person_requests", "discord_id"),
    ("clip_studio.person_requests", "twitch_ids"),
];

pub const PERSONAL_COLUMNS_WITHOUT_WRITER: &[(&str, &str)] = &[
    ("clip_studio.license_versions", "rights_holder"),
    ("clip_studio.license_versions", "rights_contact"),
    ("clip_studio.person_requests", "discord_id"),
    ("clip_studio.person_requests", "twitch_ids"),
];

pub const NON_IDENTITY_COLUMNS: &[(&str, &str)] = &[
    ("clip_studio.license_versions", "version"),
    ("clip_studio.license_versions", "text"),
    ("clip_studio.license_versions", "checkbox"),
    ("clip_studio.license_versions", "text_hash"),
    ("clip_studio.license_versions", "created_at"),
    ("clip_studio.settings", "guild_id"),
    ("clip_studio.settings", "cutter_role_id"),
    ("clip_studio.settings", "mod_role_id"),
    ("clip_studio.settings", "submit_channel_id"),
    ("clip_studio.settings", "announce_channel_id"),
    ("clip_studio.settings", "team_channel_id"),
    ("clip_studio.settings", "community_name"),
    ("clip_studio.settings", "pitch"),
    ("clip_studio.settings", "invite_url"),
    ("clip_studio.settings", "hashtags"),
    ("clip_studio.settings", "license_version"),
    ("clip_studio.settings", "enabled"),
    ("clip_studio.settings", "revision"),
    ("clip_studio.settings", "updated_at"),
    ("clip_studio.consents", "id"),
    ("clip_studio.consents", "subject_kind"),
    ("clip_studio.consents", "mode"),
    ("clip_studio.consents", "license_version"),
    ("clip_studio.consents", "range_from"),
    ("clip_studio.consents", "range_to"),
    ("clip_studio.consents", "granted_at"),
    ("clip_studio.consents", "revoked_at"),
    ("clip_studio.consents", "end_reason"),
    ("clip_studio.consents", "keep_until"),
    ("clip_studio.clips", "id"),
    ("clip_studio.clips", "guild_id"),
    ("clip_studio.clips", "source_kind"),
    ("clip_studio.clips", "state"),
    ("clip_studio.clips", "width"),
    ("clip_studio.clips", "height"),
    ("clip_studio.clips", "duration_ms"),
    ("clip_studio.clips", "sha256"),
    ("clip_studio.clips", "submitted_at"),
    ("clip_studio.clips", "source_created_at"),
    ("clip_studio.clips", "media_delete_after"),
    ("clip_studio.clips", "revision"),
    ("clip_studio.clips", "credit_hidden"),
    ("clip_studio.projects", "id"),
    ("clip_studio.projects", "guild_id"),
    ("clip_studio.projects", "title"),
    ("clip_studio.projects", "intro"),
    ("clip_studio.projects", "state"),
    ("clip_studio.projects", "created_at"),
    ("clip_studio.projects", "updated_at"),
    ("clip_studio.projects", "completed_at"),
    ("clip_studio.projects", "revision"),
    ("clip_studio.project_items", "project_id"),
    ("clip_studio.project_items", "clip_id"),
    ("clip_studio.project_items", "position"),
    ("clip_studio.publications", "id"),
    ("clip_studio.publications", "project_id"),
    ("clip_studio.publications", "video_id"),
    ("clip_studio.publications", "state"),
    ("clip_studio.publications", "publish_at"),
    ("clip_studio.publications", "public_at"),
    ("clip_studio.publications", "content_hash"),
    ("clip_studio.publications", "final_path"),
    ("clip_studio.publications", "final_delete_after"),
    ("clip_studio.publications", "vote_closes_at"),
    ("clip_studio.publications", "vote_result_posted_at"),
    ("clip_studio.publications", "ended_at"),
    ("clip_studio.publications", "created_at"),
    ("clip_studio.publications", "revision"),
    ("clip_studio.publications", "failure_reason"),
    ("clip_studio.publication_items", "publication_id"),
    ("clip_studio.publication_items", "position"),
    ("clip_studio.publication_items", "clip_id"),
    ("clip_studio.publication_items", "consent_id"),
    ("clip_studio.publication_items", "license_version"),
    ("clip_studio.publication_items", "clip_sha256"),
    ("clip_studio.publication_items", "credit_hidden"),
    ("clip_studio.ballots", "publication_id"),
    ("clip_studio.ballots", "clip_id"),
    ("clip_studio.ballots", "updated_at"),
    ("clip_studio.outbox", "id"),
    ("clip_studio.outbox", "lane"),
    ("clip_studio.outbox", "kind"),
    ("clip_studio.outbox", "ref_id"),
    ("clip_studio.outbox", "due_at"),
    ("clip_studio.outbox", "attempts"),
    ("clip_studio.outbox", "last_error"),
    ("clip_studio.outbox", "done_at"),
    ("clip_studio.outbox", "created_at"),
    ("clip_studio.outbox", "first_due_at"),
    ("clip_studio.outbox", "failed_at"),
    ("clip_studio.outbox", "scheduled_at"),
    ("clip_studio.erasures", "id"),
    ("clip_studio.erasures", "scope"),
    ("clip_studio.erasures", "requested_at"),
    ("clip_studio.erasures", "completed_at"),
    ("clip_studio.erasures", "keep_until"),
    ("clip_studio.import_blocks", "id"),
    ("clip_studio.import_blocks", "kind"),
    ("clip_studio.import_blocks", "created_at"),
    ("clip_studio.import_blocks", "lifted_at"),
    ("clip_studio.audit", "id"),
    ("clip_studio.audit", "action"),
    ("clip_studio.audit", "target"),
    ("clip_studio.audit", "at"),
    ("clip_studio.license_versions", "guild_id"),
    ("clip_studio.consents", "guild_id"),
    ("clip_studio.publications", "guild_id"),
    ("clip_studio.publication_items", "guild_id"),
    ("clip_studio.project_items", "guild_id"),
    ("clip_studio.ballots", "guild_id"),
    ("clip_studio.outbox", "guild_id"),
    ("clip_studio.erasures", "guild_id"),
    ("clip_studio.import_blocks", "guild_id"),
    ("clip_studio.audit", "guild_id"),
    ("clip_studio.license_versions", "language"),
    ("clip_studio.license_versions", "monetisation_allowed"),
    ("clip_studio.twitch_state", "guild_id"),
    ("clip_studio.twitch_state", "presence"),
    ("clip_studio.twitch_state", "channel_name"),
    ("clip_studio.twitch_state", "youtube_state"),
    ("clip_studio.twitch_state", "checked_at"),
    ("clip_studio.person_requests", "id"),
    ("clip_studio.person_requests", "scope"),
    ("clip_studio.person_requests", "guild_id"),
    ("clip_studio.person_requests", "requested_at"),
    ("clip_studio.person_requests", "last_attempt_at"),
    ("clip_studio.person_requests", "attempts"),
    ("clip_studio.person_requests", "confirmed_at"),
];

struct Subjects {
    discord_id: i64,
    discord: String,
    twitch: Vec<String>,
}

impl Subjects {
    fn keys(&self) -> Vec<String> {
        std::iter::once(subject_key(SubjectKind::Discord, &self.discord))
            .chain(
                self.twitch
                    .iter()
                    .map(|id| subject_key(SubjectKind::Twitch, id)),
            )
            .collect()
    }
}

pub async fn linked_twitch_ids(
    tx: &mut Transaction<'_, Postgres>,
    discord_id: i64,
) -> Result<Vec<String>> {
    let present: bool =
        sqlx::query_scalar("SELECT to_regclass('core.discord_platform_connections') IS NOT NULL")
            .fetch_one(&mut **tx)
            .await?;
    if !present {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar(
        "SELECT platform_user_id FROM core.discord_platform_connections
          WHERE discord_id = $1 AND platform = 'twitch' AND verified
          ORDER BY platform_user_id",
    )
    .bind(discord_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn subjects(tx: &mut Transaction<'_, Postgres>, discord_id: i64) -> Result<Subjects> {
    Ok(Subjects {
        discord_id,
        discord: discord_id.to_string(),
        twitch: linked_twitch_ids(tx, discord_id).await?,
    })
}

fn all_tags(keys: &[String]) -> Result<Vec<Vec<u8>>> {
    let mut tags = Vec::new();
    for key in keys {
        tags.extend(scoped_tags(SUBJECT_SCOPE, key)?.all);
    }
    Ok(tags)
}

async fn any_active_block(tx: &mut Transaction<'_, Postgres>) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM clip_studio.import_blocks WHERE lifted_at IS NULL)",
    )
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn import_blocked(
    tx: &mut Transaction<'_, Postgres>,
    subjects: &[(SubjectKind, String)],
) -> Result<bool> {
    if subjects.is_empty() || !any_active_block(tx).await? {
        return Ok(false);
    }
    let keys: Vec<String> = subjects
        .iter()
        .map(|(kind, id)| subject_key(*kind, id))
        .collect();
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM clip_studio.import_blocks
          WHERE subject_tag = ANY($1) AND kind = $2 AND lifted_at IS NULL)",
    )
    .bind(all_tags(&keys)?)
    .bind(IMPORT_BLOCK_KIND)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn lift_import_block(tx: &mut Transaction<'_, Postgres>, subject: &str) -> Result<u64> {
    if !any_active_block(tx).await? {
        return Ok(0);
    }
    let done = sqlx::query(
        "UPDATE clip_studio.import_blocks SET lifted_at = now()
          WHERE subject_tag = ANY($1) AND kind = $2 AND lifted_at IS NULL",
    )
    .bind(all_tags(&[subject.to_string()])?)
    .bind(IMPORT_BLOCK_KIND)
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected())
}

async fn has_rows(tx: &mut Transaction<'_, Postgres>, subjects: &Subjects) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM clip_studio.clips
                        WHERE creator_discord_id = $1 OR broadcaster_id = ANY($2))
             OR EXISTS(SELECT 1 FROM clip_studio.consents
                        WHERE (subject_kind = 'discord' AND subject_id = $3)
                           OR (subject_kind = 'twitch' AND subject_id = ANY($2)))
             OR EXISTS(SELECT 1 FROM clip_studio.publication_items
                        WHERE creator_discord_id = $1 OR broadcaster_id = ANY($2))
             OR EXISTS(SELECT 1 FROM clip_studio.ballots WHERE voter_id = $1)
             OR EXISTS(SELECT 1 FROM clip_studio.projects WHERE assignee_id = $1)
             OR EXISTS(SELECT 1 FROM clip_studio.audit WHERE actor_id = $1)",
    )
    .bind(subjects.discord_id)
    .bind(&subjects.twitch)
    .bind(&subjects.discord)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn has_data(pool: &PgPool, discord_id: i64) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let subjects = subjects(&mut tx, discord_id).await?;
    has_rows(&mut tx, &subjects).await
}

async fn count(tx: &mut Transaction<'_, Postgres>, sql: &str, subjects: &Subjects) -> Result<i64> {
    let done = sqlx::query(sql)
        .persistent(false)
        .bind(subjects.discord_id)
        .bind(&subjects.twitch)
        .bind(&subjects.discord)
        .execute(&mut **tx)
        .await?;
    Ok(i64::try_from(done.rows_affected()).unwrap_or(i64::MAX))
}

const REMOVE_REASONS: (&str, &str) = (
    "clip_studio.audit.reasons_removed",
    "UPDATE clip_studio.audit SET detail = detail - 'reason'
      WHERE detail ? 'reason'
        AND target IN (SELECT 'clip:' || id FROM clip_studio.clips WHERE state = 'erased')",
);

const ERASE_STEPS: &[(&str, &str)] = &[
    (
        "clip_studio.clips.erased",
        "UPDATE clip_studio.clips SET state = 'erased', creator_discord_id = NULL,
             broadcaster_id = NULL, source_url = NULL, external_id = NULL, title = NULL,
             credit_name = '', profile_url = NULL, consent_id = NULL, note = NULL, tags = '{}',
             media_delete_after = now(), revision = revision + 1
          WHERE (creator_discord_id = $1 OR broadcaster_id = ANY($2))",
    ),
    REMOVE_REASONS,
    (
        "clip_studio.publication_items.redacted",
        "UPDATE clip_studio.publication_items SET creator_discord_id = NULL,
             broadcaster_id = NULL, credit_name = '', profile_url = NULL
          WHERE (creator_discord_id = $1 OR broadcaster_id = ANY($2))",
    ),
    (
        "clip_studio.consents.deleted",
        "DELETE FROM clip_studio.consents
          WHERE ((subject_kind = 'discord' AND subject_id = $3)
              OR (subject_kind = 'twitch' AND subject_id = ANY($2)))",
    ),
    (
        "clip_studio.ballots.deleted",
        "DELETE FROM clip_studio.ballots WHERE voter_id = $1",
    ),
    (
        "clip_studio.projects.unassigned",
        "UPDATE clip_studio.projects SET assignee_id = NULL
          WHERE assignee_id = $1",
    ),
    (
        "clip_studio.audit.pseudonymized",
        "UPDATE clip_studio.audit SET actor_id = NULL
          WHERE actor_id = $1",
    ),
];

async fn record_published_incident(
    tx: &mut Transaction<'_, Postgres>,
    subjects: &Subjects,
) -> Result<()> {
    let evidence: Option<String> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
                  'publication_ids', jsonb_agg(DISTINCT i.publication_id),
                  'consents', jsonb_agg(DISTINCT jsonb_build_object(
                      'consent_id', k.id, 'mode', k.mode,
                      'license_version', k.license_version, 'granted_at', k.granted_at)))::text
           FROM clip_studio.publication_items i
           JOIN clip_studio.publications p ON p.id = i.publication_id
           LEFT JOIN clip_studio.consents k ON k.id = i.consent_id
          WHERE (i.creator_discord_id = $1 OR i.broadcaster_id = ANY($2))
            AND p.state IN ('uploading', 'private', 'scheduled', 'going_public', 'public')
         HAVING count(*) > 0",
    )
    .bind(subjects.discord_id)
    .bind(&subjects.twitch)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(evidence) = evidence {
        let detail: Value = serde_json::from_str(&evidence)?;
        audit::record(&mut **tx, None, "erasure_published", "erasure", &detail).await?;
    }
    Ok(())
}

async fn write_tombstones(tx: &mut Transaction<'_, Postgres>, keys: &[String]) -> Result<()> {
    let keep_until = evidence_until(Utc::now());
    for key in keys {
        let active = scoped_tags(SUBJECT_SCOPE, key)?.active;
        sqlx::query(
            "INSERT INTO clip_studio.erasures (subject_tag, scope, completed_at, keep_until)
             VALUES ($1, $2, now(), $3)",
        )
        .bind(&active)
        .bind(ERASURE_SCOPE)
        .bind(keep_until)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO clip_studio.import_blocks (subject_tag, kind) VALUES ($1, $2)
             ON CONFLICT (subject_tag, kind) WHERE lifted_at IS NULL DO NOTHING",
        )
        .bind(&active)
        .bind(IMPORT_BLOCK_KIND)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn erase(
    tx: &mut Transaction<'_, Postgres>,
    discord_id: i64,
) -> Result<BTreeMap<String, i64>> {
    let subjects = subjects(tx, discord_id).await?;
    let mut counts = BTreeMap::new();
    if !has_rows(tx, &subjects).await? {
        return Ok(counts);
    }
    let keys = subjects.keys();
    record_published_incident(tx, &subjects).await?;
    for (label, sql) in ERASE_STEPS {
        counts.insert((*label).to_string(), count(tx, sql, &subjects).await?);
    }
    write_tombstones(tx, &keys).await?;
    outbox::enqueue_erased_purges(&mut **tx).await?;
    counts.insert(
        "clip_studio.erasures.written".into(),
        i64::try_from(keys.len()).unwrap_or(i64::MAX),
    );
    Ok(counts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Member,
    Streamer,
    Nobody,
}

pub fn owner(creator_discord_id: Option<i64>, broadcaster_id: Option<&str>) -> Owner {
    match (creator_discord_id, broadcaster_id) {
        (Some(_), _) => Owner::Member,
        (None, Some(_)) => Owner::Streamer,
        (None, None) => Owner::Nobody,
    }
}

const OWN_CLIP: &str = "(c.creator_discord_id = $1
    OR (c.creator_discord_id IS NULL AND c.broadcaster_id = ANY($2)))";

const OWN_ITEM: &str = "(i.creator_discord_id = $1
    OR (i.creator_discord_id IS NULL AND i.broadcaster_id = ANY($2)))";

fn export_queries() -> [(&'static str, String); 6] {
    [
        (
            "clip_studio.clips",
            format!(
                "SELECT (jsonb_build_object('id', c.id, 'source_kind', c.source_kind,
                      'broadcaster_id', c.broadcaster_id, 'state', c.state,
                      'submitted_at', c.submitted_at, 'source_created_at', c.source_created_at,
                      'duration_ms', c.duration_ms, 'media_delete_after', c.media_delete_after)
                  || CASE WHEN {OWN_CLIP} THEN jsonb_build_object('relation', 'own',
                          'creator_discord_id', c.creator_discord_id,
                          'source_url', c.source_url, 'external_id', c.external_id,
                          'title', c.title,
                          'credit_name', c.credit_name, 'credit_hidden', c.credit_hidden,
                          'profile_url', c.profile_url, 'consent_id', c.consent_id,
                          'note', c.note, 'tags', c.tags,
                          'rejection_reasons', COALESCE(
                              (SELECT jsonb_agg(jsonb_build_object('at', a.at,
                                          'reason', a.detail->>'reason') ORDER BY a.id)
                                 FROM clip_studio.audit a
                                WHERE a.target = 'clip:' || c.id AND a.detail ? 'reason'),
                              '[]'::jsonb))
                     WHEN c.source_kind = 'twitch' THEN jsonb_build_object(
                          'relation', 'broadcaster', 'source_url', c.source_url,
                          'external_id', c.external_id)
                     ELSE jsonb_build_object('relation', 'broadcaster') END)::text
                   FROM clip_studio.clips c
                  WHERE c.creator_discord_id = $1 OR c.broadcaster_id = ANY($2) ORDER BY c.id"
            ),
        ),
        (
            "clip_studio.consents",
            "SELECT jsonb_build_object('id', k.id, 'subject_kind', k.subject_kind,
                      'subject_id', k.subject_id, 'mode', k.mode,
                      'license_version', k.license_version, 'range_from', k.range_from,
                      'range_to', k.range_to, 'granted_at', k.granted_at,
                      'revoked_at', k.revoked_at, 'end_reason', k.end_reason,
                      'keep_until', k.keep_until)::text
               FROM clip_studio.consents k
              WHERE (k.subject_kind = 'discord' AND k.subject_id = $1::text)
                 OR (k.subject_kind = 'twitch' AND k.subject_id = ANY($2)) ORDER BY k.id"
                .to_string(),
        ),
        (
            "clip_studio.publication_items",
            format!(
                "SELECT (jsonb_build_object('publication_id', i.publication_id,
                      'position', i.position, 'clip_id', i.clip_id,
                      'broadcaster_id', i.broadcaster_id)
                  || CASE WHEN {OWN_ITEM} THEN jsonb_build_object('relation', 'own',
                          'creator_discord_id', i.creator_discord_id,
                          'credit_name', i.credit_name, 'credit_hidden', i.credit_hidden,
                          'profile_url', i.profile_url, 'consent_id', i.consent_id,
                          'license_version', i.license_version)
                     ELSE jsonb_build_object('relation', 'broadcaster') END)::text
                   FROM clip_studio.publication_items i
                  WHERE i.creator_discord_id = $1 OR i.broadcaster_id = ANY($2)
                  ORDER BY i.publication_id, i.position"
            ),
        ),
        (
            "clip_studio.ballots",
            "SELECT jsonb_build_object('publication_id', b.publication_id,
                      'clip_id', b.clip_id, 'updated_at', b.updated_at)::text
               FROM clip_studio.ballots b
              WHERE b.voter_id = $1 ORDER BY b.publication_id"
                .to_string(),
        ),
        (
            "clip_studio.projects",
            "SELECT jsonb_build_object('id', p.id, 'title', p.title, 'state', p.state,
                      'created_at', p.created_at)::text FROM clip_studio.projects p
              WHERE p.assignee_id = $1 ORDER BY p.id"
                .to_string(),
        ),
        (
            "clip_studio.audit",
            "SELECT jsonb_build_object('id', a.id, 'action', a.action, 'target', a.target,
                      'at', a.at)::text FROM clip_studio.audit a
              WHERE a.actor_id = $1 ORDER BY a.id"
                .to_string(),
        ),
    ]
}

pub async fn export(pool: &PgPool, discord_id: i64) -> Result<BTreeMap<String, Value>> {
    let mut tx = pool.begin().await?;
    let subjects = subjects(&mut tx, discord_id).await?;
    let mut out = BTreeMap::new();
    for (label, sql) in export_queries() {
        let rows: Vec<String> = sqlx::query_scalar(&sql)
            .bind(subjects.discord_id)
            .bind(&subjects.twitch)
            .fetch_all(&mut *tx)
            .await?;
        let rows = rows
            .iter()
            .map(|row| serde_json::from_str(row))
            .collect::<std::result::Result<Vec<Value>, _>>()?;
        out.insert(label.to_string(), Value::Array(rows));
    }
    tx.commit().await?;
    Ok(out)
}

const REPLAY_STEPS: &[(&str, &str)] = &[
    (
        "clip_studio.clips.erased",
        "UPDATE clip_studio.clips SET state = 'erased', creator_discord_id = NULL,
             broadcaster_id = NULL, source_url = NULL, external_id = NULL, title = NULL,
             credit_name = '', profile_url = NULL, consent_id = NULL, note = NULL, tags = '{}',
             media_delete_after = now(), revision = revision + 1
          WHERE (creator_discord_id = $1 OR broadcaster_id = $2) AND submitted_at <= $4",
    ),
    REMOVE_REASONS,
    (
        "clip_studio.publication_items.redacted",
        "UPDATE clip_studio.publication_items i SET creator_discord_id = NULL,
             broadcaster_id = NULL, credit_name = '', profile_url = NULL
          FROM clip_studio.publications p
          WHERE p.id = i.publication_id AND p.created_at <= $4
            AND (i.creator_discord_id = $1 OR i.broadcaster_id = $2)",
    ),
    (
        "clip_studio.consents.deleted",
        "DELETE FROM clip_studio.consents
          WHERE granted_at <= $4
            AND ((subject_kind = 'discord' AND subject_id = $3)
              OR (subject_kind = 'twitch' AND subject_id = $2))",
    ),
    (
        "clip_studio.ballots.deleted",
        "DELETE FROM clip_studio.ballots WHERE voter_id = $1 AND updated_at <= $4",
    ),
    (
        "clip_studio.projects.unassigned",
        "UPDATE clip_studio.projects SET assignee_id = NULL
          WHERE assignee_id = $1 AND updated_at <= $4",
    ),
    (
        "clip_studio.audit.pseudonymized",
        "UPDATE clip_studio.audit SET actor_id = NULL WHERE actor_id = $1 AND at <= $4",
    ),
];

const REPLAY_SUBJECTS: &str = "
    SELECT 'discord', creator_discord_id::text FROM clip_studio.clips WHERE creator_discord_id IS NOT NULL
    UNION SELECT 'twitch', broadcaster_id FROM clip_studio.clips WHERE broadcaster_id IS NOT NULL
    UNION SELECT 'discord', creator_discord_id::text FROM clip_studio.publication_items WHERE creator_discord_id IS NOT NULL
    UNION SELECT 'twitch', broadcaster_id FROM clip_studio.publication_items WHERE broadcaster_id IS NOT NULL
    UNION SELECT subject_kind, subject_id FROM clip_studio.consents
    UNION SELECT 'discord', voter_id::text FROM clip_studio.ballots
    UNION SELECT 'discord', assignee_id::text FROM clip_studio.projects WHERE assignee_id IS NOT NULL
    UNION SELECT 'discord', actor_id::text FROM clip_studio.audit WHERE actor_id IS NOT NULL";

struct ReplaySubject {
    discord_id: Option<i64>,
    twitch_id: Option<String>,
    discord: Option<String>,
    cutoff: chrono::DateTime<Utc>,
}

async fn erasure_cutoffs(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<BTreeMap<Vec<u8>, chrono::DateTime<Utc>>> {
    let rows: Vec<(Vec<u8>, chrono::DateTime<Utc>)> = sqlx::query_as(
        "SELECT subject_tag, max(completed_at) FROM clip_studio.erasures
          WHERE scope = $1 AND completed_at IS NOT NULL
            AND (keep_until IS NULL OR keep_until > now())
          GROUP BY subject_tag",
    )
    .bind(ERASURE_SCOPE)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().collect())
}

fn replay_subject(
    kind: &str,
    id: String,
    cutoffs: &BTreeMap<Vec<u8>, chrono::DateTime<Utc>>,
) -> Result<Option<ReplaySubject>> {
    let Some(kind) = SubjectKind::parse(kind) else {
        return Ok(None);
    };
    let tags = scoped_tags(SUBJECT_SCOPE, &subject_key(kind, &id))?.all;
    let Some(cutoff) = tags
        .iter()
        .filter_map(|tag| cutoffs.get(tag))
        .max()
        .copied()
    else {
        return Ok(None);
    };
    Ok(Some(match kind {
        SubjectKind::Discord => ReplaySubject {
            discord_id: id.parse().ok(),
            twitch_id: None,
            discord: Some(id),
            cutoff,
        },
        SubjectKind::Twitch => ReplaySubject {
            discord_id: None,
            twitch_id: Some(id),
            discord: None,
            cutoff,
        },
    }))
}

pub async fn replay_erasures(pool: &PgPool) -> Result<BTreeMap<String, i64>> {
    let mut tx = pool.begin().await?;
    let mut counts = BTreeMap::new();
    let cutoffs = erasure_cutoffs(&mut tx).await?;
    if cutoffs.is_empty() {
        return Ok(counts);
    }
    let candidates: Vec<(String, String)> =
        sqlx::query_as(REPLAY_SUBJECTS).fetch_all(&mut *tx).await?;
    for (kind, id) in candidates {
        let Some(subject) = replay_subject(&kind, id, &cutoffs)? else {
            continue;
        };
        for (label, sql) in REPLAY_STEPS {
            let done = sqlx::query(sql)
                .persistent(false)
                .bind(subject.discord_id)
                .bind(&subject.twitch_id)
                .bind(&subject.discord)
                .bind(subject.cutoff)
                .execute(&mut *tx)
                .await?;
            let affected = i64::try_from(done.rows_affected()).unwrap_or(i64::MAX);
            *counts.entry((*label).to_string()).or_insert(0) += affected;
        }
    }
    outbox::enqueue_erased_purges(&mut *tx).await?;
    tx.commit().await?;
    Ok(counts)
}
