//! Publication intent/lease ledger. No platform client or external side effect.
use crate::{
    contract::*,
    editor::{self, PublishRequest},
    store::db,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

fn video_id_ok(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn clean_line(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn https_link(s: &str) -> bool {
    s.starts_with("https://")
        && s.len() <= 512
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}
pub(crate) async fn queue(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    a: &str,
    key: &str,
    project: Uuid,
    req: PublishRequest,
) -> Result<Value, Error> {
    if !req.checklist.credits
        || !req.checklist.pitch
        || !req.checklist.content_review
        || !clean_line(&req.title, 100)
        || req
            .intro
            .as_ref()
            .is_some_and(|s| s.len() > 2000 || s.contains('\0'))
        || !matches!(req.visibility.as_str(), "private" | "unlisted" | "public")
        || req
            .scheduled_at
            .is_some_and(|d| d <= Utc::now() || req.visibility != "public")
        || req.confirmed_item_ids.is_empty()
        || req.confirmed_item_ids.len() > 1000
    {
        return Err(Error::Invalid);
    }
    let row = sqlx::query(
        "SELECT state,revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    let revision: i64 = row.try_get("revision").map_err(db)?;
    cas(
        req.revision,
        u64::try_from(revision).map_err(|_| Error::Storage)?,
    )?;
    if row.try_get::<String, _>("state").map_err(db)? != "ready" {
        return Err(Error::Rights);
    }
    let manifest = editor::manifest(tx, g, project, req.revision).await?;
    let items = manifest["items"].as_array().ok_or(Error::Storage)?;
    let ids: Vec<Uuid> = items
        .iter()
        .map(|i| serde_json::from_value(i["item_id"].clone()).map_err(|_| Error::Storage))
        .collect::<Result<_, _>>()?;
    if ids != req.confirmed_item_ids {
        return Err(Error::Rights);
    }
    let config=sqlx::query("SELECT target_channels,community_pitch,invite_url,standard_hashtags FROM community_clips.guild_settings WHERE guild_id=$1").bind(g).fetch_one(&mut **tx).await.map_err(db)?;
    let targets: Vec<String> = config.try_get("target_channels").map_err(db)?;
    if !targets.contains(&req.target_channel_ref) {
        return Err(Error::Forbidden);
    }
    let pitch: Option<String> = config.try_get("community_pitch").map_err(db)?;
    let invite: Option<String> = config.try_get("invite_url").map_err(db)?;
    let (pitch, invite) = (pitch.ok_or(Error::Rights)?, invite.ok_or(Error::Rights)?);
    if !clean_line(&pitch, 1000) || !https_link(&invite) {
        return Err(Error::Rights);
    }
    let tags: Vec<String> = config.try_get("standard_hashtags").map_err(db)?;
    if tags.len() > 20
        || tags
            .iter()
            .any(|t| !clean_line(t, 50) || !t.starts_with('#') || t.contains(char::is_whitespace))
    {
        return Err(Error::Rights);
    }
    let mut credits = Vec::new();
    for (n, i) in items.iter().enumerate() {
        let credit = &i["credit"];
        let name = credit["name"].as_str().ok_or(Error::Rights)?;
        let platform = credit["platform"].as_str().ok_or(Error::Rights)?;
        let url = credit["profile_url"].as_str();
        if !clean_line(name, 150)
            || !clean_line(platform, 32)
            || url.is_some_and(|u| !https_link(u))
        {
            return Err(Error::Rights);
        }
        let suffix = url.map(|u| format!(" – {u}")).unwrap_or_default();
        credits.push(format!("{}. {} ({}){}", n + 1, name, platform, suffix));
    }
    let description = format!(
        "{}\n\n{}\n{}\n\nCredits:\n{}\n\nStimme für deinen Lieblingsclip in der Community ab.\n{}",
        req.intro.as_deref().unwrap_or(""),
        pitch,
        invite,
        credits.join("\n"),
        tags.join(" ")
    );
    if description.len() > 5000 {
        return Err(Error::Invalid);
    }
    // Identity is frozen from the verified rows; browser revision is still CAS.
    let binding:Option<(Option<Vec<u8>>,)> = sqlx::query_as("SELECT u.content_identity FROM community_clips.verified_uploads u WHERE u.guild_id=$1 AND u.project_id=$2 AND u.upload_id=$4 AND u.kind='final_video' AND community_clips.upload_current($1,$2,$3,$4) AND ($5::uuid IS NULL OR EXISTS(SELECT 1 FROM community_clips.verified_uploads t WHERE t.guild_id=$1 AND t.project_id=$2 AND t.upload_id=$5 AND t.kind='thumbnail' AND t.content_identity IS NOT DISTINCT FROM u.content_identity AND community_clips.upload_current($1,$2,$3,$5)))")
        .bind(g).bind(project).bind(revision).bind(req.upload_id).bind(req.thumbnail_upload_id).fetch_optional(&mut **tx).await.map_err(db)?;
    let (identity,) = binding.ok_or(Error::Media)?;
    let id = Uuid::new_v4();
    let metadata = json!({"title":req.title,"description":description,"tags":tags,"visibility":"private","scheduled_at":req.scheduled_at});
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES($1,$2,$3,encode(sha256(convert_to($4::jsonb::text,'UTF8')),'hex'),$5,'queued',$6)")
        .bind(g).bind(id).bind(project).bind(&manifest).bind(&req.target_channel_ref).bind(format!("{a}:{key}")).execute(&mut **tx).await.map_err(db)?;
    // Publication state is a revisioned project mutation.
    let next:i64=sqlx::query_scalar("UPDATE community_clips.projects SET state='publishing',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 RETURNING revision").bind(g).bind(project).fetch_one(&mut **tx).await.map_err(db)?;
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,thumbnail_upload_id,manifest,metadata,requested_visibility,scheduled_at,content_identity) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(g).bind(id).bind(next).bind(req.upload_id).bind(req.thumbnail_upload_id).bind(manifest).bind(metadata).bind(req.visibility).bind(Option::<DateTime<Utc>>::None).bind(identity).execute(&mut **tx).await.map_err(db)?;
    sqlx::query("INSERT INTO community_clips.publication_items(guild_id,publication_id,clip_id,grant_id,position,credit_snapshot,grant_revision) SELECT i.guild_id,$3,c.clip_id,c.grant_id,row_number() OVER (ORDER BY i.position)::integer,c.credit_snapshot,a.revision FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.project_id=$2 AND i.included")
        .bind(g).bind(project).bind(id).execute(&mut **tx).await.map_err(db)?;
    editor::emit(
        tx,
        g,
        key,
        "project.changed",
        json!({"project_id":project,"revision":next}),
    )
    .await?;
    editor::audit(tx, g, a, id, "publication.queued").await?;
    editor::publication_json(tx, g, id).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCommand {
    pub operation_id: Uuid,
    pub generation: i64,
    pub revision: i64,
    pub action: String,
    pub due_at: Option<DateTime<Utc>>,
    pub timezone: Option<String>,
}

#[derive(Clone)]
pub struct Publisher {
    pool: PgPool,
    visibility_members: Option<std::sync::Arc<dyn crate::publication_operator::OperatorMembers>>,
}
#[derive(Debug, Deserialize)]
pub struct ResultPayload {
    pub publication_id: Uuid,
    pub lease_generation: i64,
    pub lease_token: Uuid,
    pub visibility: String,
    pub processing_status: String,
    pub video_id: Option<String>,
    pub reason_code: Option<String>,
}
impl Publisher {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            visibility_members: None,
        }
    }
    pub fn with_visibility_members(
        mut self,
        members: std::sync::Arc<dyn crate::publication_operator::OperatorMembers>,
    ) -> Self {
        self.visibility_members = Some(members);
        self
    }
    // Only the configured owner can authorize the current schedule. Membership is
    // refreshed from the host authority, never asserted by F or cached in a lease.
    async fn fresh_visibility(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
    ) -> Result<bool, Error> {
        let Some(members) = &self.visibility_members else {
            return Ok(false);
        };
        let owner: Option<String> = sqlx::query_scalar(
            "SELECT owner_id FROM community_clips.guild_settings WHERE guild_id=$1",
        )
        .bind(guild)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
        let Some(owner) = owner else {
            return Ok(false);
        };
        let roles = match members.fresh_roles(guild, &owner).await {
            Ok(roles) => roles,
            Err(Error::Forbidden | Error::NotFound | Error::Unauthenticated) => return Ok(false),
            Err(e) => return Err(e),
        };
        sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,'publish') IS NOT NULL AND community_clips.web_permission_revision($1,$2,$3,'schedule') IS NOT NULL AND community_clips.web_permission_revision($1,$2,$3,'approve') IS NOT NULL").bind(guild).bind(&owner).bind(&roles).fetch_one(&mut **tx).await.map_err(db)
    }
    // Results may carry evidence after revocation or disable. Only the
    // evidence path uses this lock without requiring activation.
    async fn lock_any(&self, g: &Snowflake) -> Result<(Transaction<'_, Postgres>, bool), Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let found: Option<bool> = sqlx::query_scalar(
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
        )
        .bind(g.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        Ok((tx, found.ok_or(Error::NotFound)?))
    }
    async fn lock(&self, g: &Snowflake) -> Result<Transaction<'_, Postgres>, Error> {
        let (tx, enabled) = self.lock_any(g).await?;
        if !enabled {
            return Err(Error::Forbidden);
        }
        Ok(tx)
    }
    /// The verified host must check fresh membership and the explicit action
    /// permission. Until the shared I1 policy is wired, only the configured owner
    /// can approve or change a publication. No legacy moderator/admin fallback.
    pub async fn schedule_command(
        &self,
        guild: &Snowflake,
        actor: &str,
        roles: &[String],
        id: Uuid,
        command: ScheduleCommand,
        host_enabled: bool,
    ) -> Result<Value, Error> {
        if id.is_nil()
            || command.generation < 0
            || command.revision < 0
            || command.operation_id.is_nil()
            || !matches!(
                command.action.as_str(),
                "approve" | "schedule" | "reschedule" | "cancel"
            )
        {
            return Err(Error::Invalid);
        }
        let (mut tx, enabled) = self.lock_any(guild).await?;
        let g = guild.as_str();
        let settings: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM community_clips.guild_settings WHERE guild_id=$1 AND owner_id=$2 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2))"
        ).bind(g).bind(actor).fetch_optional(&mut *tx).await.map_err(db)?;
        let settings = settings.ok_or(Error::Forbidden)?;
        let policy_revision: i64 = if command.action == "cancel" {
            // The owner may always stop a pending effect, even with activation off.
            sqlx::query_scalar("SELECT coalesce((SELECT revision FROM community_clips.web_permission_policy WHERE guild_id=$1),0)")
                .bind(g).fetch_one(&mut *tx).await.map_err(db)?
        } else {
            let revision: Option<i64> = sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,'schedule') WHERE community_clips.web_permission_revision($1,$2,$3,'approve') IS NOT NULL AND community_clips.web_permission_revision($1,$2,$3,'publish') IS NOT NULL")
                .bind(g).bind(actor).bind(roles).fetch_optional(&mut *tx).await.map_err(db)?.flatten();
            revision.ok_or(Error::Forbidden)?
        };
        let fingerprint = Sha256::digest(
            serde_json::to_vec(&json!({
                "publication":id,"generation":command.generation,"revision":command.revision,
                "action":command.action,"due_at":command.due_at,"timezone":command.timezone
            }))
            .map_err(|_| Error::Invalid)?,
        )
        .to_vec();
        let prior: Option<(Vec<u8>,Value)> = sqlx::query_as("SELECT command_hash,result FROM community_clips.publication_schedule_events WHERE guild_id=$1 AND operation_id=$2")
            .bind(g).bind(command.operation_id).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some((stored, result)) = prior {
            if stored != fingerprint {
                return Err(Error::Rights);
            }
            tx.commit().await.map_err(db)?;
            return Ok(result);
        }
        let row = sqlx::query("SELECT p.state,p.project_id,p.video_id,p.lease_generation,i.requested_visibility,community_clips.delta_media_schedule_binding($1,$2) AS binding,EXISTS(SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=$1 AND h.publication_id=$2 AND h.phase='publish' AND h.effect_started) AS possible_visibility,EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=$1 AND q.publication_id=$2 AND q.released_at IS NULL) AS quarantined FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2")
            .bind(g).bind(id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        let generation: i64 = row.try_get("lease_generation").map_err(db)?;
        let state: String = row.try_get("state").map_err(db)?;
        let requested: String = row.try_get("requested_visibility").map_err(db)?;
        let possible: bool = row.try_get("possible_visibility").map_err(db)?;
        let quarantined: bool = row.try_get("quarantined").map_err(db)?;
        let binding: Option<Vec<u8>> = row.try_get("binding").map_err(db)?;
        let binding = binding.ok_or(Error::Rights)?;
        let old = sqlx::query("SELECT revision,due_at,timezone,cancelled_at,binding,approved_generation,settings_revision,permission_revision FROM community_clips.publication_schedules WHERE guild_id=$1 AND publication_id=$2")
            .bind(g).bind(id).fetch_optional(&mut *tx).await.map_err(db)?;
        let revision = old
            .as_ref()
            .map(|r| r.try_get::<i64, _>("revision").map_err(db))
            .transpose()?
            .unwrap_or(0);
        if generation != command.generation || revision != command.revision {
            return Err(Error::Conflict(
                u64::try_from(revision).map_err(|_| Error::Storage)?,
            ));
        }
        if state != "ready_to_publish"
            || quarantined
            || !matches!(requested.as_str(), "public" | "unlisted")
        {
            return Err(Error::Rights);
        }
        let next_generation = generation.checked_add(1).ok_or(Error::Storage)?;
        let next_revision = revision.checked_add(1).ok_or(Error::Storage)?;
        let (due, zone, next_state) = if command.action == "cancel" {
            if command.due_at.is_some() || command.timezone.is_some() {
                return Err(Error::Invalid);
            }
            let (due, zone) = if let Some(ref old) = old {
                (
                    old.try_get::<Option<DateTime<Utc>>, _>("due_at")
                        .map_err(db)?,
                    old.try_get::<Option<String>, _>("timezone").map_err(db)?,
                )
            } else {
                (None, None)
            };
            (due, zone, if possible { "uncertain" } else { "cancelled" })
        } else {
            if !host_enabled || !enabled || possible {
                return Err(Error::Rights);
            }
            let allowed: bool =
                sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                    .bind(g)
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
            if !allowed {
                return Err(Error::Rights);
            }
            crate::rights::attestation::verify_publication_grants(&mut tx, g, id).await?;
            if command.action == "approve" {
                // Explicit approval is independent from a publication time.
                // A reapproval invalidates any previous time and generation.
                if command.due_at.is_some() || command.timezone.is_some() {
                    return Err(Error::Invalid);
                }
                (None, None, "ready_to_publish")
            } else {
                let old = old.as_ref().ok_or(Error::Rights)?;
                let previous_due: Option<DateTime<Utc>> = old.try_get("due_at").map_err(db)?;
                if old
                    .try_get::<Option<DateTime<Utc>>, _>("cancelled_at")
                    .map_err(db)?
                    .is_some()
                    || old.try_get::<Vec<u8>, _>("binding").map_err(db)? != binding
                    || old.try_get::<i64, _>("approved_generation").map_err(db)? != generation
                    || old.try_get::<i64, _>("settings_revision").map_err(db)? != settings
                    || old.try_get::<i64, _>("permission_revision").map_err(db)? != policy_revision
                    || (command.action == "schedule") != previous_due.is_none()
                {
                    return Err(Error::Rights);
                }
                let due = command.due_at.ok_or(Error::Invalid)?;
                let zone = command.timezone.ok_or(Error::Invalid)?;
                if zone.len() > 128 || (zone != "UTC" && !zone.contains('/')) {
                    return Err(Error::Invalid);
                }
                let valid:bool=sqlx::query_scalar("SELECT $1::timestamptz>clock_timestamp() AND EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=$2)")
                    .bind(due).bind(&zone).fetch_one(&mut *tx).await.map_err(db)?;
                if !valid {
                    return Err(Error::Invalid);
                }
                (Some(due), Some(zone), "ready_to_publish")
            }
        };
        // All command and lease updates hold the same tenant/privacy fence.
        // No reschedule/reapproval can cross a previously started effect.
        // The baseline publication_fence_state trigger may conservatively
        // turn a cancellation of a known remote video into uncertain. Return
        // the actual durable state, never a promise of remote removal.
        let persisted_state:String=sqlx::query_scalar("UPDATE community_clips.publications SET state=$3,lease_generation=$4 WHERE guild_id=$1 AND publication_id=$2 RETURNING state")
            .bind(g).bind(id).bind(next_state).bind(next_generation).fetch_one(&mut *tx).await.map_err(db)?;
        let result = json!({"publication_id":id,"state":persisted_state,"generation":next_generation,
            "revision":next_revision,"due_at":due,"scheduled_at":due,"timezone":zone,
            "approved":command.action!="cancel","cancelled":command.action=="cancel"});
        sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2")
            .bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("INSERT INTO community_clips.publication_schedules(guild_id,publication_id,revision,approved_generation,settings_revision,binding,due_at,timezone,permission_revision,cancelled_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$10,CASE WHEN $9 THEN clock_timestamp() ELSE NULL END) ON CONFLICT(guild_id,publication_id) DO UPDATE SET revision=EXCLUDED.revision,approved_generation=EXCLUDED.approved_generation,settings_revision=EXCLUDED.settings_revision,permission_revision=EXCLUDED.permission_revision,binding=EXCLUDED.binding,due_at=EXCLUDED.due_at,timezone=EXCLUDED.timezone,approved_at=CASE WHEN $11='approve' THEN clock_timestamp() ELSE community_clips.publication_schedules.approved_at END,cancelled_at=EXCLUDED.cancelled_at")
            .bind(g).bind(id).bind(next_revision).bind(next_generation).bind(settings).bind(&binding).bind(due).bind(&zone).bind(command.action=="cancel").bind(policy_revision).bind(&command.action).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("INSERT INTO community_clips.publication_schedule_events(guild_id,publication_id,revision,generation,action,binding,due_at,timezone,operation_id,command_hash,result) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
            .bind(g).bind(id).bind(next_revision).bind(next_generation).bind(&command.action).bind(&binding).bind(due).bind(&zone).bind(command.operation_id).bind(fingerprint).bind(&result).execute(&mut *tx).await.map_err(db)?;
        if command.action == "cancel" {
            let project: Uuid = row.try_get("project_id").map_err(db)?;
            sqlx::query("UPDATE community_clips.projects SET state='blocked',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 AND state='publishing'")
                .bind(g).bind(project).execute(&mut *tx).await.map_err(db)?;
            if persisted_state == "uncertain" {
                sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'schedule_cancel_effect_uncertain')")
                    .bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
                editor::emit(&mut tx,g,&id.to_string(),"publication.uncertain",json!({"publication_id":id,"processing_status":"unknown","reason_code":"schedule_cancel_effect_uncertain"})).await?;
            }
        }
        editor::audit(
            &mut tx,
            g,
            &format!("discord:{actor}"),
            id,
            &format!("publication.schedule.{}", command.action),
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(result)
    }

    /// Current redacted schedule projection; permission is checked in the
    /// same privacy/tenant transaction, not inferred from UI preflight.
    pub async fn schedule_view(
        &self,
        guild: &Snowflake,
        actor: &str,
        roles: &[String],
        id: Uuid,
    ) -> Result<Value, Error> {
        let (mut tx, enabled) = self.lock_any(guild).await?;
        let g = guild.as_str();
        let allowed: bool = sqlx::query_scalar(
            "SELECT community_clips.web_permission_revision($1,$2,$3,'read') IS NOT NULL",
        )
        .bind(g)
        .bind(actor)
        .bind(roles)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if !enabled || !allowed {
            return Err(Error::Forbidden);
        }
        let mut data:Value=sqlx::query_scalar("SELECT jsonb_build_object('publication_id',p.publication_id,'state',p.state,'generation',p.lease_generation,'revision',coalesce(s.revision,0),'due_at',s.due_at,'scheduled_at',s.due_at,'timezone',s.timezone,'cancelled_at',s.cancelled_at,'approved',coalesce(s.cancelled_at IS NULL AND s.revision IS NOT NULL AND s.binding=community_clips.delta_media_schedule_binding(p.guild_id,p.publication_id) AND s.settings_revision=g.revision AND s.permission_revision=coalesce((SELECT revision FROM community_clips.web_permission_policy w WHERE w.guild_id=g.guild_id),0) AND s.approved_generation=p.lease_generation AND community_clips.publication_use_gate(p.guild_id,p.publication_id),false),'can_cancel',g.owner_id=$3 AND p.state='ready_to_publish' AND i.requested_visibility IN ('public','unlisted') AND p.video_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL),'can_approve',g.owner_id=$3 AND p.state='ready_to_publish' AND i.requested_visibility IN ('public','unlisted') AND p.video_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=p.guild_id AND h.publication_id=p.publication_id AND h.phase='publish' AND h.effect_started) AND community_clips.publication_use_gate(p.guild_id,p.publication_id) AND community_clips.web_permission_revision($1,$3,$4,'approve') IS NOT NULL AND community_clips.web_permission_revision($1,$3,$4,'schedule') IS NOT NULL AND community_clips.web_permission_revision($1,$3,$4,'publish') IS NOT NULL) FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.guild_settings g USING(guild_id) LEFT JOIN community_clips.publication_schedules s USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2")
            .bind(g).bind(id).bind(actor).bind(roles).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        let mut actions = Vec::new();
        if data["can_approve"] == true {
            actions.push("approve");
            if data["approved"] == true {
                actions.push(if data["scheduled_at"].is_null() {
                    "schedule"
                } else {
                    "reschedule"
                });
            }
        }
        if data["can_cancel"] == true {
            actions.push("cancel");
        }
        let object = data.as_object_mut().ok_or(Error::Storage)?;
        object.remove("can_approve");
        object.remove("can_cancel");
        object.insert("allowed_actions".into(), json!(actions));
        tx.commit().await.map_err(db)?;
        Ok(data)
    }
    /// Renew only the same live, rights-authorized operation; never create or revive a lease.
    pub async fn renew(
        &self,
        guild: &Snowflake,
        id: Uuid,
        generation: i64,
        token: Uuid,
        phase: &str,
    ) -> Result<DateTime<Utc>, Error> {
        if generation < 1 || token.is_nil() || !matches!(phase, "upload" | "poll" | "publish") {
            return Err(Error::Invalid);
        }
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        lease(&mut tx, g, id, generation, token).await?;
        let allowed: bool =
            sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(g)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if !allowed {
            return Err(Error::Rights);
        }
        crate::rights::attestation::verify_publication_grants(&mut tx, g, id).await?;
        if phase == "publish" && !self.fresh_visibility(&mut tx, g).await? {
            return Err(Error::Forbidden);
        }
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let until: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE community_clips.publication_intents i SET lease_until=clock_timestamp()+interval '5 minutes' FROM community_clips.publications p WHERE (p.guild_id,p.publication_id)=(i.guild_id,i.publication_id) AND i.guild_id=$1 AND i.publication_id=$2 AND p.lease_generation=$3 AND i.lease_token_hash=$4 AND i.phase=$5 AND i.lease_until>clock_timestamp() AND ((i.phase='upload' AND p.state='uploading') OR (i.phase='poll' AND p.state='processing') OR (i.phase='publish' AND p.state='ready_to_publish' AND i.requested_visibility IN ('public','unlisted') AND community_clips.delta_media_schedule_gate(p.guild_id,p.publication_id,'effect'))) RETURNING i.lease_until"
        ).bind(g).bind(id).bind(generation).bind(hash).bind(phase)
         .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        tx.commit().await.map_err(db)?;
        Ok(until)
    }
    /// Visible bounded same-session quota wait. This does not renew or revive
    /// the lease. F retains the session and checks the provider offset on resume.
    pub async fn quota_wait(
        &self,
        guild: &Snowflake,
        id: Uuid,
        generation: i64,
        token: Uuid,
        attempt: i32,
    ) -> Result<Value, Error> {
        if !(1..=3).contains(&attempt) {
            return Err(Error::Invalid);
        }
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        let r = lease(&mut tx, g, id, generation, token).await?;
        let phase: Option<String> = r.try_get("phase").map_err(db)?;
        let allowed: bool =
            sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(g)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if phase.as_deref() != Some("upload") || !allowed {
            return Err(Error::Rights);
        }
        crate::rights::attestation::verify_publication_grants(&mut tx, g, id).await?;
        let (previous,until):(i32,Option<DateTime<Utc>>)=sqlx::query_as("SELECT quota_attempt,quota_until FROM community_clips.publication_lease_history WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 AND effect_started").bind(g).bind(id).bind(generation).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        if previous == attempt {
            return Ok(json!({"accepted":true,"duplicate":true,"retry_not_before":until}));
        }
        if previous + 1 != attempt {
            return Err(Error::Rights);
        }
        let until:DateTime<Utc>=sqlx::query_scalar("UPDATE community_clips.publication_lease_history SET quota_attempt=$4,quota_until=clock_timestamp()+($4*30)*interval '1 second' WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 RETURNING quota_until").bind(g).bind(id).bind(generation).bind(attempt).fetch_one(&mut *tx).await.map_err(db)?;
        editor::emit(&mut tx,g,&id.to_string(),"publication.processing",json!({"publication_id":id,"processing_status":"quota_wait","reason_code":"quota_chunk","retry_not_before":until,"lease_generation":generation})).await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"accepted":true,"duplicate":false,"retry_not_before":until}))
    }
    /// Leases exactly one operation. Expired upload/public intents are uncertain,
    /// not automatically re-uploaded or publicly released again.
    pub async fn claim(&self, guild: &Snowflake) -> Result<Value, Error> {
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        // No external mutation is permitted without the durable effect gate.
        // Expired leases without that marker may be reissued; missing history
        // is conservatively treated as a possible effect.
        sqlx::query("WITH expired AS (UPDATE community_clips.publications p SET state=CASE WHEN p.state='uploading' THEN 'queued' ELSE p.state END,lease_generation=lease_generation+1 FROM community_clips.publication_intents i,community_clips.publication_lease_history h WHERE p.guild_id=$1 AND (p.guild_id,p.publication_id)=(i.guild_id,i.publication_id) AND (p.guild_id,p.publication_id,p.lease_generation)=(h.guild_id,h.publication_id,h.generation) AND p.state IN ('uploading','processing','ready_to_publish') AND i.lease_until<=clock_timestamp() AND NOT h.effect_started AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE (q.guild_id,q.publication_id)=(p.guild_id,p.publication_id) AND q.released_at IS NULL) RETURNING p.guild_id,p.publication_id) UPDATE community_clips.publication_intents i SET lease_until=NULL,lease_token_hash=NULL,phase=NULL FROM expired x WHERE (i.guild_id,i.publication_id)=(x.guild_id,x.publication_id)").bind(g).execute(&mut *tx).await.map_err(db)?;
        let expired:Vec<Uuid>=sqlx::query_scalar("UPDATE community_clips.publications p SET state='uncertain',lease_generation=lease_generation+1 FROM community_clips.publication_intents i WHERE p.guild_id=$1 AND (p.guild_id,p.publication_id)=(i.guild_id,i.publication_id) AND p.state IN ('uploading','processing','ready_to_publish') AND i.lease_until<=clock_timestamp() RETURNING p.publication_id").bind(g).fetch_all(&mut *tx).await.map_err(db)?;
        for id in expired {
            sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'lease_expired_uncertain')").bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
            editor::emit(&mut tx,g,&id.to_string(),"publication.uncertain",json!({"publication_id":id,"visibility":"private","processing_status":"unknown","reason_code":"lease_expired_uncertain"})).await?;
        }
        let row=sqlx::query("SELECT p.publication_id,p.state,p.video_id,p.manifest_hash,p.target_channel_ref,i.metadata,i.requested_visibility,(SELECT s.due_at FROM community_clips.publication_schedules s WHERE (s.guild_id,s.publication_id)=(p.guild_id,p.publication_id)) AS approved_due,u.asset_ref,u.bytes AS final_bytes,u.sha256 AS final_sha,th.asset_ref AS thumbnail_ref,th.bytes AS thumbnail_bytes,th.sha256 AS thumbnail_sha FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id) LEFT JOIN community_clips.verified_uploads th ON (th.guild_id,th.upload_id)=(i.guild_id,i.thumbnail_upload_id) WHERE p.guild_id=$1 AND i.retry_not_before<=clock_timestamp() AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE (q.guild_id,q.publication_id)=(p.guild_id,p.publication_id) AND q.released_at IS NULL) AND (i.lease_until IS NULL OR i.lease_until<=clock_timestamp()) AND (p.state='queued' OR p.state='processing' OR ($2 AND p.state='ready_to_publish' AND i.requested_visibility<>'private' AND community_clips.delta_media_schedule_gate(p.guild_id,p.publication_id,'claim'))) ORDER BY p.publication_id LIMIT 1").bind(g).bind(self.visibility_members.is_some()).fetch_optional(&mut *tx).await.map_err(db)?;
        let Some(r) = row else {
            tx.commit().await.map_err(db)?;
            return Ok(json!([]));
        };
        let id: Uuid = r.try_get("publication_id").map_err(db)?;
        let allowed: bool =
            sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(g)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if !allowed {
            sqlx::query("UPDATE community_clips.publications SET state='cancelled',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
            sqlx::query("UPDATE community_clips.projects pr SET state='blocked',revision=revision+1 FROM community_clips.publications p WHERE p.guild_id=$1 AND p.publication_id=$2 AND (pr.guild_id,pr.project_id)=(p.guild_id,p.project_id) AND pr.state='publishing'").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(json!([]));
        }
        crate::rights::attestation::verify_publication_grants(&mut tx, g, id).await?;
        let state: String = r.try_get("state").map_err(db)?;
        let phase = match state.as_str() {
            "queued" => "upload",
            "processing" => "poll",
            "ready_to_publish" => "publish",
            _ => return Err(Error::Storage),
        };
        if phase == "publish" && !self.fresh_visibility(&mut tx, g).await? {
            tx.commit().await.map_err(db)?;
            return Ok(json!([]));
        }
        let token = Uuid::new_v4();
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let gen:i64=sqlx::query_scalar("UPDATE community_clips.publications SET lease_generation=lease_generation+1,state=CASE WHEN state='queued' THEN 'uploading' ELSE state END WHERE guild_id=$1 AND publication_id=$2 RETURNING lease_generation").bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_intents SET phase=$3,lease_token_hash=$4,lease_until=clock_timestamp()+interval '5 minutes' WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(phase).bind(hash).execute(&mut *tx).await.map_err(db)?;
        let mut metadata: Value = r.try_get("metadata").map_err(db)?;
        let requested: String = r.try_get("requested_visibility").map_err(db)?;
        metadata["thumbnail_ref"] = json!(r
            .try_get::<Option<String>, _>("thumbnail_ref")
            .map_err(db)?);
        metadata["scheduled_at"] = if phase == "publish" {
            json!(r
                .try_get::<Option<DateTime<Utc>>, _>("approved_due")
                .map_err(db)?)
        } else {
            Value::Null
        };
        metadata["visibility"] = json!(if phase == "publish" {
            requested.as_str()
        } else {
            "private"
        });
        let final_asset = json!({
            "asset_ref":r.try_get::<String,_>("asset_ref").map_err(db)?,
            "bytes":r.try_get::<i64,_>("final_bytes").map_err(db)?,
            "sha256":r.try_get::<String,_>("final_sha").map_err(db)?
        });
        let thumbnail_asset = match r
            .try_get::<Option<String>, _>("thumbnail_ref")
            .map_err(db)?
        {
            Some(asset_ref) => Some(json!({"asset_ref":asset_ref,
                "bytes":r.try_get::<i64,_>("thumbnail_bytes").map_err(db)?,
                "sha256":r.try_get::<String,_>("thumbnail_sha").map_err(db)?})),
            None => None,
        };
        let job = json!({"publication_id":id,"guild_id":g,"target_channel_ref":r.try_get::<String,_>("target_channel_ref").map_err(db)?,"asset_ref":r.try_get::<String,_>("asset_ref").map_err(db)?,"manifest_hash":r.try_get::<String,_>("manifest_hash").map_err(db)?,"final_asset":final_asset,"thumbnail_asset":thumbnail_asset,"metadata":metadata,"requested_visibility":requested,"lease_token":token,"lease_generation":gen,"phase":phase,"video_id":r.try_get::<Option<String>,_>("video_id").map_err(db)?});
        tx.commit().await.map_err(db)?;
        Ok(json!([job]))
    }
    /// Check immediately before an effect, with a persisted intent already leased.
    pub async fn gate(
        &self,
        guild: &Snowflake,
        id: Uuid,
        gen: i64,
        token: Uuid,
    ) -> Result<bool, Error> {
        let mut tx = self.lock(guild).await?;
        let row = lease(&mut tx, guild.as_str(), id, gen, token).await?;
        let allowed: bool =
            sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(guild.as_str())
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        let phase: Option<String> = row.try_get("phase").map_err(db)?;
        let state: String = row.try_get("state").map_err(db)?;
        let requested: String = row.try_get("requested_visibility").map_err(db)?;
        // Recheck the due time on the database clock at the actual effect gate,
        // not just when issuing or renewing the lease.
        let due: bool = row.try_get("schedule_due").map_err(db)?;
        let fresh = if phase.as_deref() == Some("publish") && allowed && due {
            self.fresh_visibility(&mut tx, guild.as_str()).await?
        } else {
            phase.as_deref() != Some("publish")
        };
        let effect_allowed = allowed
            && fresh
            && match (phase.as_deref(), state.as_str()) {
                (Some("upload"), "uploading") | (Some("poll"), "processing") => true,
                (Some("publish"), "ready_to_publish") => {
                    due && matches!(requested.as_str(), "public" | "unlisted")
                }
                _ => false,
            };
        if effect_allowed {
            crate::rights::attestation::verify_publication_grants(&mut tx, guild.as_str(), id)
                .await?;
            let n = sqlx::query("UPDATE community_clips.publication_lease_history SET effect_started=true WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 AND token_hash=$4 AND (quota_until IS NULL OR quota_until<=clock_timestamp())")
                .bind(guild.as_str()).bind(id).bind(gen).bind(Sha256::digest(token.as_bytes()).to_vec())
                .execute(&mut *tx).await.map_err(db)?.rows_affected();
            if n != 1 {
                return Err(Error::Rights);
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(effect_allowed)
    }
    /// Fresh host membership is checked before this call; recheck the actual
    /// role, tenant, generation and erasure fence inside the transaction.
    pub async fn operator_action(
        &self,
        guild: &Snowflake,
        actor: &str,
        roles: &[String],
        id: Uuid,
        generation: i64,
        action: &str,
    ) -> Result<Value, Error> {
        self.operator_action_with_activation(guild, actor, roles, id, generation, action, true)
            .await
    }
    pub async fn operator_action_with_activation(
        &self,
        guild: &Snowflake,
        actor: &str,
        roles: &[String],
        id: Uuid,
        generation: i64,
        action: &str,
        host_enabled: bool,
    ) -> Result<Value, Error> {
        let (mut tx, enabled) = self.lock_any(guild).await?;
        let enabled = enabled && host_enabled;
        let g = guild.as_str();
        let permission = match action {
            "inspect" => "operator.inspect",
            "retry" => "operator.retry",
            "resolve" | "cancel" | "escalate" | "erase" | "compensate" => "operator.resolve",
            _ => return Err(Error::Invalid),
        };
        let permission_revision: Option<i64> =
            sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,$4)")
                .bind(g)
                .bind(actor)
                .bind(roles)
                .bind(permission)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        let authorized = permission_revision.is_some();
        if !authorized {
            return Err(Error::Forbidden);
        }
        let row=sqlx::query("SELECT p.state,p.video_id,p.project_id,p.lease_generation,EXISTS(SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=p.guild_id AND h.publication_id=p.publication_id AND h.effect_started) AS possible_effect,EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL) AS quarantined FROM community_clips.publications p WHERE p.guild_id=$1 AND p.publication_id=$2")
            .bind(g).bind(id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        let current: i64 = row.try_get("lease_generation").map_err(db)?;
        if current != generation {
            return Err(Error::Rights);
        }
        let state: String = row.try_get("state").map_err(db)?;
        let video: Option<String> = row.try_get("video_id").map_err(db)?;
        let possible: bool = row.try_get("possible_effect").map_err(db)?;
        let quarantined: bool = row.try_get("quarantined").map_err(db)?;
        let project: Uuid = row.try_get("project_id").map_err(db)?;
        let mut result = json!({"action":action,"generation":generation});
        match action {
            "inspect"
                if matches!(
                    state.as_str(),
                    "uncertain" | "failed" | "cancelled" | "private" | "public"
                ) || quarantined =>
            {
                let source: Option<i64> = if video.is_none() {
                    sqlx::query_scalar("SELECT max(generation) FROM community_clips.publication_lease_history WHERE guild_id=$1 AND publication_id=$2 AND effect_started AND generation<=$3")
                        .bind(g).bind(id).bind(generation).fetch_one(&mut *tx).await.map_err(db)?
                } else {
                    None
                };
                if video.is_none() && source.is_none() {
                    return Err(Error::Rights);
                }
                let review:Uuid=sqlx::query_scalar("INSERT INTO community_clips.publication_reviews(guild_id,publication_id,review_id,generation,video_id,source_generation) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(guild_id,publication_id,generation) WHERE observed_at IS NULL DO UPDATE SET generation=EXCLUDED.generation RETURNING review_id")
                    .bind(g).bind(id).bind(Uuid::new_v4()).bind(generation).bind(&video).bind(source).fetch_one(&mut *tx).await.map_err(db)?;
                result["review_id"] = json!(review);
            }
            "escalate" | "erase" | "compensate" => {
                let source:Option<i64>=sqlx::query_scalar("SELECT generation FROM community_clips.publication_quarantines WHERE guild_id=$1 AND publication_id=$2 AND released_at IS NULL").bind(g).bind(id).fetch_optional(&mut *tx).await.map_err(db)?;
                if action == "erase"
                    && (source.is_none()
                        || !matches!(
                            state.as_str(),
                            "uncertain" | "failed" | "cancelled" | "private" | "public"
                        ))
                {
                    return Err(Error::Rights);
                }
                if action == "compensate" {
                    let private:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publication_reviews WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 AND observed_video_id=$4 AND visibility='private' AND processing='succeeded' AND observed_at>=clock_timestamp()-interval '5 minutes') AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence WHERE guild_id=$1 AND publication_id=$2 AND observed_visibility IN ('public','unlisted')) AND EXISTS(SELECT 1 FROM community_clips.publication_takedowns WHERE guild_id=$1 AND publication_id=$2 AND video_id=$4 AND reason_code<>'recovered_remote_review')").bind(g).bind(id).bind(generation).bind(&video).fetch_one(&mut *tx).await.map_err(db)?;
                    if !private
                        || source.is_none()
                        || !matches!(state.as_str(), "uncertain" | "cancelled" | "failed")
                    {
                        return Err(Error::Rights);
                    }
                }
                // Request only: the application cannot approve or execute it.
                let request:Uuid=sqlx::query_scalar("INSERT INTO community_clips.publication_policy_requests(guild_id,publication_id,generation,action,source_generation,video_id) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(guild_id,publication_id,generation,action) DO UPDATE SET action=EXCLUDED.action RETURNING request_id")
                    .bind(g).bind(id).bind(generation).bind(action).bind(source).bind(&video).fetch_one(&mut *tx).await.map_err(db)?;
                result["request_id"] = json!(request);
                result["policy_pending"] = json!(true);
            }
            "resolve"
                if matches!(
                    state.as_str(),
                    "uncertain" | "failed" | "cancelled" | "private" | "public"
                ) || quarantined =>
            {
                let observed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publication_reviews WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 AND observed_video_id=$4 AND observed_at>=clock_timestamp()-interval '5 minutes' AND visibility IS NOT NULL AND processing<>'unknown')").bind(g).bind(id).bind(generation).bind(&video).fetch_one(&mut *tx).await.map_err(db)?;
                let identity_conflict:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.rights_incidents WHERE guild_id=$1 AND publication_id=$2 AND reason_code IN ('remote_identity_conflict','review_observation_conflict','result_event_conflict') AND resolved_at IS NULL)").bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
                if !observed || identity_conflict {
                    return Err(Error::Rights);
                }
                // A fresh explicit operator action may finalize a confirmed
                // terminal effect, but cannot resurrect a mutation lease.
                let review:Option<(Uuid,String,String)>=sqlx::query_as("SELECT r.review_id,r.visibility,r.processing FROM community_clips.publication_reviews r WHERE r.guild_id=$1 AND r.publication_id=$2 AND r.generation=$3 AND r.observed_video_id=$4 AND r.observed_at>=clock_timestamp()-interval '5 minutes' AND r.visibility IS NOT NULL AND r.processing<>'unknown' AND NOT EXISTS(SELECT 1 FROM community_clips.publication_reviews newer WHERE newer.guild_id=r.guild_id AND newer.publication_id=r.publication_id AND newer.generation=r.generation AND newer.requested_at>r.requested_at) AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence e WHERE e.guild_id=r.guild_id AND e.publication_id=r.publication_id AND e.received_at>r.observed_at) ORDER BY r.observed_at DESC LIMIT 1")
                    .bind(g).bind(id).bind(generation).bind(&video).fetch_optional(&mut *tx).await.map_err(db)?;
                let (review_id, visibility, processing) = review.ok_or(Error::Rights)?;
                let recovered:bool=enabled && state=="uncertain" && processing=="succeeded" &&
                    sqlx::query_scalar::<_,bool>("SELECT community_clips.publication_terminal_recovery_gate($1,$2) AND EXISTS(SELECT 1 FROM community_clips.publication_intents i WHERE i.guild_id=$1 AND i.publication_id=$2 AND i.requested_visibility=$3 AND (($3='private' AND i.thumbnail_upload_id IS NULL AND EXISTS(SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=$1 AND h.publication_id=$2 AND h.phase='upload' AND h.effect_started)) OR ($3 IN ('public','unlisted') AND community_clips.delta_media_schedule_gate($1,$2,'recovery'))))").bind(g).bind(id).bind(&visibility).fetch_one(&mut *tx).await.map_err(db)?;
                if recovered {
                    let next = if visibility == "public" {
                        "public"
                    } else {
                        "private"
                    };
                    let url = if next == "public" {
                        Some(format!(
                            "https://www.youtube.com/watch?v={}",
                            video.as_deref().ok_or(Error::Rights)?
                        ))
                    } else {
                        None
                    };
                    sqlx::query("INSERT INTO community_clips.publication_resolutions(guild_id,publication_id,generation,review_id) VALUES($1,$2,$3,$4)").bind(g).bind(id).bind(generation).bind(review_id).execute(&mut *tx).await.map_err(db)?;
                    sqlx::query("UPDATE community_clips.publications SET state=$3,privacy=$4,public_url=$5,lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(next).bind(&visibility).bind(&url).execute(&mut *tx).await.map_err(db)?;
                    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                    let request = review_id.to_string();
                    if let Some(url) = url {
                        finalize_public(&mut tx, g, id, &url, &request, review_id).await?;
                    } else {
                        let revision:i64=sqlx::query_scalar("UPDATE community_clips.projects SET state='published',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 RETURNING revision").bind(g).bind(project).fetch_one(&mut *tx).await.map_err(db)?;
                        editor::emit(
                            &mut tx,
                            g,
                            &request,
                            "project.changed",
                            json!({"project_id":project,"revision":revision}),
                        )
                        .await?;
                        editor::emit(&mut tx,g,&request,"publication.processing",json!({"publication_id":id,"video_id":video,"visibility":visibility,"processing_status":"succeeded","lease_generation":generation+1})).await?;
                    }
                    result["generation"] = json!(generation + 1);
                    result["state"] = json!(next);
                }
                if !recovered
                    && enabled
                    && state == "uncertain"
                    && visibility == "private"
                    && matches!(processing.as_str(), "processing" | "succeeded")
                {
                    // A private staged object can be resumed only when no
                    // earlier publish mutation could still take effect.
                    let next:Option<String>=sqlx::query_scalar("SELECT CASE WHEN $3='succeeded' AND i.requested_visibility<>'private' THEN 'ready_to_publish' ELSE 'processing' END FROM community_clips.publication_intents i WHERE i.guild_id=$1 AND i.publication_id=$2 AND community_clips.publication_terminal_recovery_gate($1,$2) AND NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=$1 AND h.publication_id=$2 AND h.phase='publish' AND h.effect_started) AND (i.thumbnail_upload_id IS NULL OR ($3='succeeded' AND i.requested_visibility<>'private' AND EXISTS(SELECT 1 FROM community_clips.publication_evidence e JOIN community_clips.publication_lease_history h USING(guild_id,publication_id,generation) WHERE e.guild_id=$1 AND e.publication_id=$2 AND e.video_id=$4 AND e.status='succeeded' AND e.observed_visibility='private' AND h.phase IN ('upload','poll'))))").bind(g).bind(id).bind(&processing).bind(&video).fetch_optional(&mut *tx).await.map_err(db)?;
                    if let Some(next) = next {
                        let source:Option<i64>=sqlx::query_scalar("SELECT coalesce((SELECT generation FROM community_clips.publication_quarantines WHERE guild_id=$1 AND publication_id=$2 AND released_at IS NULL),(SELECT max(generation) FROM community_clips.publication_lease_history WHERE guild_id=$1 AND publication_id=$2))").bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
                        let revision:i64=sqlx::query_scalar("SELECT revision+1 FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2").bind(g).bind(project).fetch_one(&mut *tx).await.map_err(db)?;
                        sqlx::query("INSERT INTO community_clips.publication_resume_requests(guild_id,publication_id,review_id,generation,source_generation,video_id,next_state,project_revision) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(guild_id,publication_id,generation) DO UPDATE SET review_id=EXCLUDED.review_id,next_state=EXCLUDED.next_state,requested_at=clock_timestamp() WHERE community_clips.publication_resume_requests.acknowledged_at IS NULL AND community_clips.publication_resume_requests.source_generation=EXCLUDED.source_generation AND community_clips.publication_resume_requests.video_id=EXCLUDED.video_id AND community_clips.publication_resume_requests.project_revision=EXCLUDED.project_revision").bind(g).bind(id).bind(review_id).bind(generation).bind(source.ok_or(Error::Rights)?).bind(&video).bind(&next).bind(revision).execute(&mut *tx).await.map_err(db)?;
                        result["resume_pending"] = json!(true);
                        result["fence_retained"] = json!(true);
                        editor::audit(
                            &mut tx,
                            g,
                            &format!("discord:{actor}"),
                            id,
                            "publication.resume.requested",
                        )
                        .await?;
                        tx.commit().await.map_err(db)?;
                        return Ok(result);
                    }
                }
                if !recovered
                    && enabled
                    && state == "uncertain"
                    && visibility == "private"
                    && processing == "failed"
                {
                    // A rejected remote object is a confirmed failed outcome,
                    // never a proof of absence or permission to upload again.
                    sqlx::query("UPDATE community_clips.publications SET state='failed',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                    result["generation"] = json!(generation + 1);
                    result["state"] = json!("failed");
                }
                sqlx::query("UPDATE community_clips.rights_incidents SET resolved_at=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2 AND resolved_at IS NULL").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                result["fence_retained"] = json!(!recovered);
                result["mutation_fence_retained"] = json!(true);
            }
            "cancel"
                if matches!(
                    state.as_str(),
                    "queued" | "uploading" | "failed" | "cancelled"
                ) && !possible
                    && video.is_none()
                    && !quarantined =>
            {
                let allowed: bool = enabled
                    && sqlx::query_scalar::<_, bool>(
                        "SELECT community_clips.publication_use_gate($1,$2)",
                    )
                    .bind(g)
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                sqlx::query("UPDATE community_clips.publications SET state='cancelled',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2 AND state<>'cancelled'").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                if allowed {
                    sqlx::query("UPDATE community_clips.projects SET state='editing',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 AND state IN ('publishing','blocked')").bind(g).bind(project).execute(&mut *tx).await.map_err(db)?;
                }
            }
            "retry"
                if enabled
                    && matches!(state.as_str(), "queued" | "uploading")
                    && !possible
                    && video.is_none()
                    && !quarantined =>
            {
                let allowed: bool =
                    sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                        .bind(g)
                        .bind(id)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db)?;
                if !allowed {
                    return Err(Error::Rights);
                }
                sqlx::query("UPDATE community_clips.publications SET state='queued',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL,retry_not_before=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
            }
            "edit"
                if enabled
                    && matches!(state.as_str(), "failed" | "cancelled")
                    && !possible
                    && video.is_none()
                    && !quarantined =>
            {
                // New editor revision and fresh upload are required. Do not
                // reactivate this immutable publication intent.
                let revision:Option<i64>=sqlx::query_scalar("UPDATE community_clips.projects pr SET state='editing',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 AND state IN ('blocked','editing','publishing') AND NOT EXISTS(SELECT 1 FROM community_clips.publications p WHERE p.guild_id=pr.guild_id AND p.project_id=pr.project_id AND p.publication_id<>$3 AND p.state NOT IN ('failed','cancelled')) RETURNING revision")
                    .bind(g).bind(project).bind(id).fetch_optional(&mut *tx).await.map_err(db)?;
                let revision = revision.ok_or(Error::Rights)?;
                let allowed: bool =
                    sqlx::query_scalar("SELECT community_clips.project_use_gate($1,$2,$3)")
                        .bind(g)
                        .bind(project)
                        .bind(revision)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db)?;
                if !allowed {
                    return Err(Error::Rights);
                }
                editor::emit(
                    &mut tx,
                    g,
                    &id.to_string(),
                    "project.changed",
                    json!({"project_id":project,"revision":revision}),
                )
                .await?;
            }
            _ => return Err(Error::Rights),
        }
        editor::audit(
            &mut tx,
            g,
            &format!("discord:{actor}"),
            id,
            &format!("publication.{action}"),
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(result)
    }
    /// One bounded read-only visibility check per guild. It never grants a
    /// publication lease, authorizes a remote mutation or exposes an asset.
    pub async fn visibility_jobs(&self, guild: &Snowflake) -> Result<Value, Error> {
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        let jobs: Vec<Value> = sqlx::query_scalar(
            "WITH candidate AS (
              SELECT p.* FROM community_clips.visibility_monitor_subjects p
              LEFT JOIN community_clips.publication_visibility_checks c USING(guild_id,publication_id)
              WHERE p.guild_id=$1 AND p.allowed
                AND (c.publication_id IS NULL OR c.claim_binding IS DISTINCT FROM p.binding OR c.next_check<=clock_timestamp())
                AND NOT EXISTS(SELECT 1 FROM community_clips.publication_visibility_checks x
                    WHERE x.guild_id=$1 AND (x.claimed_until>clock_timestamp()
                     OR x.claimed_at>clock_timestamp()-interval '15 seconds'
                     OR (x.outcome='quota' AND x.observed_at>clock_timestamp()-interval '15 minutes')))
              ORDER BY CASE WHEN c.claim_binding=p.binding THEN c.next_check ELSE '-infinity'::timestamptz END,
                p.publication_id LIMIT 1
             ), claimed AS (
              INSERT INTO community_clips.publication_visibility_checks
                (guild_id,publication_id,task_id,claim_binding,claimed_at,claimed_until,next_check)
              SELECT guild_id,publication_id,gen_random_uuid(),binding,clock_timestamp(),
                clock_timestamp()+interval '90 seconds',clock_timestamp()+interval '2 minutes' FROM candidate
              ON CONFLICT(guild_id,publication_id) DO UPDATE SET task_id=EXCLUDED.task_id,
                claim_binding=EXCLUDED.claim_binding,claimed_at=EXCLUDED.claimed_at,
                claimed_until=EXCLUDED.claimed_until,next_check=EXCLUDED.next_check
              RETURNING guild_id,publication_id,task_id
             )
             SELECT jsonb_build_object('task_id',c.task_id,'guild_id',p.guild_id,
                'publication_id',p.publication_id,'generation',p.lease_generation,
                'video_id',p.video_id,'target_channel_ref',p.target_channel_ref)
             FROM candidate p JOIN claimed c USING(guild_id,publication_id)"
        ).bind(g).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!(jobs))
    }

    /// Accept only the current task and exact current remote binding. An
    /// observation is diagnostic evidence, never a workflow transition.
    pub async fn visibility_result(
        &self,
        guild: &Snowflake,
        task: Uuid,
        id: Uuid,
        generation: i64,
        video: &str,
        outcome: &str,
        visibility: Option<&str>,
        processing: Option<&str>,
    ) -> Result<Value, Error> {
        if task.is_nil()
            || id.is_nil()
            || generation < 0
            || !video_id_ok(video)
            || !matches!(
                outcome,
                "observed" | "unknown" | "unavailable" | "quota" | "denied"
            )
            || (outcome == "observed"
                && (!matches!(visibility, Some("private" | "unlisted" | "public"))
                    || !matches!(processing, Some("processing" | "succeeded" | "failed"))))
            || (outcome != "observed" && (visibility.is_some() || processing.is_some()))
        {
            return Err(Error::Invalid);
        }
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        let row = sqlx::query(
            "SELECT c.claimed_until IS NULL AS completed,
                    coalesce(c.claimed_until>clock_timestamp(),false) AS live,
                    c.observed_binding=p.binding AS same_observation,c.outcome,c.visibility,c.processing
             FROM community_clips.publication_visibility_checks c
             JOIN community_clips.visibility_monitor_subjects p USING(guild_id,publication_id)
             WHERE c.guild_id=$1 AND c.publication_id=$2 AND c.task_id=$3
               AND p.lease_generation=$4 AND p.video_id=$5 AND p.allowed AND c.claim_binding=p.binding"
        ).bind(g).bind(id).bind(task).bind(generation).bind(video)
         .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        if row.try_get::<bool, _>("completed").map_err(db)? {
            let same = row
                .try_get::<Option<bool>, _>("same_observation")
                .map_err(db)?
                == Some(true)
                && row
                    .try_get::<Option<String>, _>("outcome")
                    .map_err(db)?
                    .as_deref()
                    == Some(outcome)
                && row
                    .try_get::<Option<String>, _>("visibility")
                    .map_err(db)?
                    .as_deref()
                    == visibility
                && row
                    .try_get::<Option<String>, _>("processing")
                    .map_err(db)?
                    .as_deref()
                    == processing;
            if !same {
                return Err(Error::Rights);
            }
            tx.commit().await.map_err(db)?;
            return Ok(json!({"accepted":true,"duplicate":true}));
        }
        if !row.try_get::<bool, _>("live").map_err(db)? {
            return Err(Error::Rights);
        }
        sqlx::query(
            "UPDATE community_clips.publication_visibility_checks SET
                observed_binding=claim_binding,observed_at=clock_timestamp(),outcome=$4,
                visibility=$5,processing=$6,claimed_until=NULL,
                next_check=clock_timestamp()+CASE WHEN $4 IN ('observed','quota') THEN interval '15 minutes' ELSE interval '2 minutes' END
             WHERE guild_id=$1 AND publication_id=$2 AND task_id=$3"
        ).bind(g).bind(id).bind(task).bind(outcome).bind(visibility).bind(processing)
         .execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"accepted":true,"duplicate":false}))
    }

    /// Read-only reconciliation tasks; no mutation lease, token or asset URI.
    pub async fn review_jobs(&self, guild: &Snowflake) -> Result<Value, Error> {
        let (mut tx, _) = self.lock_any(guild).await?;
        let jobs:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('review_id',r.review_id,'guild_id',r.guild_id,'publication_id',r.publication_id,'generation',r.generation,'video_id',r.video_id,'source_generation',r.source_generation,'target_channel_ref',p.target_channel_ref) FROM community_clips.publication_reviews r JOIN community_clips.publications p USING(guild_id,publication_id) WHERE r.guild_id=$1 AND r.generation=p.lease_generation AND (r.video_id IS NULL OR r.video_id=p.video_id) AND r.observed_at IS NULL ORDER BY r.requested_at LIMIT 1")
            .bind(guild.as_str()).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!(jobs))
    }
    pub async fn review_result(
        &self,
        guild: &Snowflake,
        review: Uuid,
        id: Uuid,
        generation: i64,
        video: Option<&str>,
        visibility: Option<&str>,
        processing: &str,
    ) -> Result<Value, Error> {
        if video.is_some_and(|v| !video_id_ok(v))
            || !matches!(
                processing,
                "processing" | "succeeded" | "failed" | "unknown"
            )
            || visibility.is_some_and(|v| !matches!(v, "private" | "unlisted" | "public"))
            || (processing != "unknown" && (visibility.is_none() || video.is_none()))
            || (processing == "unknown" && visibility.is_some())
        {
            return Err(Error::Invalid);
        }
        let (mut tx, _) = self.lock_any(guild).await?;
        let g = guild.as_str();
        let row=sqlx::query("SELECT r.observed_at,r.visibility,r.processing,r.video_id AS requested_video_id,r.observed_video_id,p.video_id AS current_video_id,p.platform FROM community_clips.publication_reviews r JOIN community_clips.publications p USING(guild_id,publication_id) WHERE r.guild_id=$1 AND r.review_id=$2 AND r.publication_id=$3 AND r.generation=$4 AND r.generation=p.lease_generation")
            .bind(g).bind(review).bind(id).bind(generation).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        let requested: Option<String> = row.try_get("requested_video_id").map_err(db)?;
        if requested.as_deref().is_some_and(|v| Some(v) != video) {
            mark_conflict(&mut tx, g, id, "remote_identity_conflict").await?;
            tx.commit().await.map_err(db)?;
            return Err(Error::Rights);
        }
        let observed: Option<DateTime<Utc>> = row.try_get("observed_at").map_err(db)?;
        if observed.is_some() {
            let v: Option<String> = row.try_get("visibility").map_err(db)?;
            let p: Option<String> = row.try_get("processing").map_err(db)?;
            let seen: Option<String> = row.try_get("observed_video_id").map_err(db)?;
            if v.as_deref() != visibility
                || p.as_deref() != Some(processing)
                || seen.as_deref() != video
            {
                mark_conflict(&mut tx, g, id, "review_observation_conflict").await?;
                tx.commit().await.map_err(db)?;
                return Err(Error::Rights);
            }
            return Ok(json!({"accepted":true,"duplicate":true}));
        }
        let current: Option<String> = row.try_get("current_video_id").map_err(db)?;
        let platform: String = row.try_get("platform").map_err(db)?;
        if let Some(v) = video {
            let foreign:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publications WHERE platform=$1 AND video_id=$2 AND (guild_id,publication_id)<>($3,$4))").bind(platform).bind(v).bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
            if foreign || current.as_ref().is_some_and(|old| old != v) {
                sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'remote_identity_conflict')").bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
            } else if current.is_none() && visibility.is_some() {
                sqlx::query("UPDATE community_clips.publications SET video_id=$3 WHERE guild_id=$1 AND publication_id=$2 AND video_id IS NULL").bind(g).bind(id).bind(v).execute(&mut *tx).await.map_err(db)?;
                // A discovered external object is evidence, not a release.
                sqlx::query("INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility) VALUES($1,$2,$3,'recovered_remote_review',$4) ON CONFLICT DO NOTHING").bind(g).bind(id).bind(v).bind(visibility).execute(&mut *tx).await.map_err(db)?;
            }
        }
        sqlx::query("UPDATE community_clips.publication_reviews SET observed_at=clock_timestamp(),visibility=$3,processing=$4,observed_video_id=$5 WHERE guild_id=$1 AND review_id=$2")
            .bind(g).bind(review).bind(visibility).bind(processing).bind(video).execute(&mut *tx).await.map_err(db)?;
        editor::audit(&mut tx, g, "system:publisher", id, "publication.inspected").await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"accepted":true,"duplicate":false}))
    }
    pub async fn resume_jobs(&self, guild: &Snowflake) -> Result<Value, Error> {
        let mut tx = self.lock(guild).await?;
        let jobs:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('review_id',r.review_id,'guild_id',r.guild_id,'publication_id',r.publication_id,'generation',r.generation,'source_generation',r.source_generation,'minimum_generation',r.generation+2,'video_id',r.video_id,'target_channel_ref',p.target_channel_ref) FROM community_clips.publication_resume_requests r JOIN community_clips.publications p USING(guild_id,publication_id) JOIN community_clips.publication_reviews v ON (v.guild_id,v.review_id)=(r.guild_id,r.review_id) WHERE r.guild_id=$1 AND r.acknowledged_at IS NULL AND p.lease_generation=r.generation AND p.video_id=r.video_id AND v.observed_at>=clock_timestamp()-interval '5 minutes' AND NOT EXISTS(SELECT 1 FROM community_clips.publication_reviews newer WHERE newer.guild_id=v.guild_id AND newer.publication_id=v.publication_id AND newer.generation=v.generation AND newer.requested_at>v.requested_at) AND community_clips.publication_terminal_recovery_gate(r.guild_id,r.publication_id) AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence e WHERE e.guild_id=r.guild_id AND e.publication_id=r.publication_id AND e.received_at>v.observed_at) ORDER BY r.requested_at LIMIT 1").bind(guild.as_str()).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!(jobs))
    }
    pub async fn resume_ack(
        &self,
        guild: &Snowflake,
        id: Uuid,
        review: Uuid,
        generation: i64,
        source: i64,
    ) -> Result<Value, Error> {
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        let r=sqlx::query("SELECT r.acknowledged_at,r.next_state,r.project_revision,r.video_id,p.project_id,p.lease_generation,p.video_id AS current_video FROM community_clips.publication_resume_requests r JOIN community_clips.publications p USING(guild_id,publication_id) WHERE r.guild_id=$1 AND r.publication_id=$2 AND r.review_id=$3 AND r.generation=$4 AND r.source_generation=$5").bind(g).bind(id).bind(review).bind(generation).bind(source).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        if r.try_get::<Option<DateTime<Utc>>, _>("acknowledged_at")
            .map_err(db)?
            .is_some()
        {
            return Ok(json!({"acknowledged":true,"duplicate":true,"review_id":review}));
        }
        let current: i64 = r.try_get("lease_generation").map_err(db)?;
        let video: String = r.try_get("video_id").map_err(db)?;
        let current_video: Option<String> = r.try_get("current_video").map_err(db)?;
        if current != generation || current_video.as_deref() != Some(video.as_str()) {
            return Err(Error::Rights);
        }
        let allowed:bool=sqlx::query_scalar("SELECT community_clips.publication_terminal_recovery_gate($1,$2) AND EXISTS(SELECT 1 FROM community_clips.publication_reviews v WHERE v.guild_id=$1 AND v.review_id=$3 AND v.generation=$4 AND v.observed_at>=clock_timestamp()-interval '5 minutes' AND v.visibility='private' AND NOT EXISTS(SELECT 1 FROM community_clips.publication_reviews newer WHERE newer.guild_id=v.guild_id AND newer.publication_id=v.publication_id AND newer.generation=v.generation AND newer.requested_at>v.requested_at) AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence e WHERE e.guild_id=v.guild_id AND e.publication_id=v.publication_id AND e.received_at>v.observed_at))").bind(g).bind(id).bind(review).bind(generation).fetch_one(&mut *tx).await.map_err(db)?;
        if !allowed {
            return Err(Error::Rights);
        }
        let next: String = r.try_get("next_state").map_err(db)?;
        let revision: i64 = r.try_get("project_revision").map_err(db)?;
        let project: Uuid = r.try_get("project_id").map_err(db)?;
        let changed=sqlx::query("UPDATE community_clips.projects SET state='publishing',revision=$3 WHERE guild_id=$1 AND project_id=$2 AND state='blocked' AND revision=$3-1").bind(g).bind(project).bind(revision).execute(&mut *tx).await.map_err(db)?.rows_affected();
        if changed != 1 {
            return Err(Error::Rights);
        }
        sqlx::query("UPDATE community_clips.publication_resume_requests SET acknowledged_at=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2 AND generation=$3").bind(g).bind(id).bind(generation).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publications SET state=$3,privacy='private',public_url=NULL,lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(&next).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_intents SET phase=NULL,lease_until=NULL,lease_token_hash=NULL,retry_not_before=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_quarantines SET released_at=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2 AND released_at IS NULL").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
        let gate: bool = sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
            .bind(g)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if !gate {
            return Err(Error::Rights);
        }
        sqlx::query("UPDATE community_clips.rights_incidents SET resolved_at=clock_timestamp() WHERE guild_id=$1 AND publication_id=$2 AND resolved_at IS NULL").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
        editor::audit(
            &mut tx,
            g,
            "system:publisher",
            id,
            "publication.resume.acknowledged",
        )
        .await?;
        editor::emit(
            &mut tx,
            g,
            &review.to_string(),
            "project.changed",
            json!({"project_id":project,"revision":revision}),
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"acknowledged":true,"duplicate":false,"review_id":review}))
    }
    /// Only separately approved tasks are delivered; no route can approve them.
    pub async fn policy_jobs(&self, guild: &Snowflake) -> Result<Value, Error> {
        let (mut tx, _) = self.lock_any(guild).await?;
        let jobs:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('request_id',r.request_id,'guild_id',r.guild_id,'publication_id',r.publication_id,'generation',r.generation,'source_generation',r.source_generation,'action',r.action,'video_id',r.video_id,'target_channel_ref',p.target_channel_ref,'cutoff',a.cutoff) || CASE WHEN r.automatic_failure_event IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('automatic_failure',jsonb_build_object('event_id',r.automatic_failure_event,'manifest_hash',p.manifest_hash,'final_asset',jsonb_build_object('asset_ref',u.asset_ref,'bytes',u.bytes,'sha256',u.sha256),'thumbnail_asset',CASE WHEN th.upload_id IS NULL THEN NULL ELSE jsonb_build_object('asset_ref',th.asset_ref,'bytes',th.bytes,'sha256',th.sha256) END)) END FROM community_clips.publication_policy_requests r JOIN community_clips.publication_policy_approvals a USING(guild_id,request_id) JOIN community_clips.publications p USING(guild_id,publication_id) JOIN community_clips.publication_quarantines q USING(guild_id,publication_id) JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id) LEFT JOIN community_clips.verified_uploads th ON (th.guild_id,th.upload_id)=(i.guild_id,i.thumbnail_upload_id) WHERE r.guild_id=$1 AND r.action IN ('erase','compensate') AND q.released_at IS NULL AND r.source_generation=q.generation AND p.lease_generation=r.generation AND p.state IN ('uncertain','cancelled','failed','private','public') AND (r.action='erase' OR (p.state IN ('uncertain','cancelled','failed') AND r.video_id=p.video_id AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence e WHERE e.guild_id=r.guild_id AND e.publication_id=r.publication_id AND e.observed_visibility IN ('public','unlisted')))) AND (r.automatic_failure_event IS NULL OR community_clips.delta_media_failed_compensation_eligible(r.guild_id,r.publication_id,r.generation,r.automatic_failure_event)) AND NOT EXISTS(SELECT 1 FROM community_clips.publication_policy_receipts d WHERE (d.guild_id,d.request_id)=(r.guild_id,r.request_id)) ORDER BY r.requested_at LIMIT 1")
            .bind(guild.as_str()).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!(jobs))
    }
    pub async fn policy_ack(
        &self,
        guild: &Snowflake,
        request: Uuid,
        id: Uuid,
        generation: i64,
        source: i64,
        result: &str,
    ) -> Result<Value, Error> {
        let (mut tx, _) = self.lock_any(guild).await?;
        let g = guild.as_str();
        let action:Option<String>=sqlx::query_scalar("SELECT r.action FROM community_clips.publication_policy_requests r JOIN community_clips.publication_policy_approvals a USING(guild_id,request_id) WHERE r.guild_id=$1 AND r.request_id=$2 AND r.publication_id=$3 AND r.generation=$4 AND r.source_generation=$5").bind(g).bind(request).bind(id).bind(generation).bind(source).fetch_optional(&mut *tx).await.map_err(db)?;
        let action = action.ok_or(Error::Rights)?;
        if !matches!(
            (action.as_str(), result),
            ("erase", "erased" | "unknown") | ("compensate", "compensated" | "unknown")
        ) {
            return Err(Error::Invalid);
        }
        let old:Option<String>=sqlx::query_scalar("SELECT result FROM community_clips.publication_policy_receipts WHERE guild_id=$1 AND request_id=$2").bind(g).bind(request).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(old) = old {
            if old != result {
                return Err(Error::Rights);
            }
            return Ok(json!({"acknowledged":true,"duplicate":true,"request_id":request}));
        }
        sqlx::query("INSERT INTO community_clips.publication_policy_receipts(guild_id,request_id,result) VALUES($1,$2,$3)").bind(g).bind(request).bind(result).execute(&mut *tx).await.map_err(db)?;
        editor::audit(
            &mut tx,
            g,
            "system:publisher",
            id,
            &format!("publication.policy.{result}"),
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"acknowledged":true,"duplicate":false,"request_id":request}))
    }
    pub async fn result(&self, event: Event) -> Result<Value, Error> {
        self.result_inner(event, false).await
    }
    /// Global runtime off: accept only evidence, even if the DB flag was not
    /// disabled yet. This route cannot advance workflow or announce.
    pub async fn evidence(&self, event: Event) -> Result<Value, Error> {
        self.result_inner(event, true).await
    }
    async fn result_inner(&self, event: Event, force_evidence: bool) -> Result<Value, Error> {
        event.validate(&event.guild_id)?;
        let payload: ResultPayload =
            serde_json::from_value(event.payload.clone()).map_err(|_| Error::Invalid)?;
        if payload.lease_generation < 1
            || payload.lease_token.is_nil()
            || payload.video_id.as_deref().is_some_and(|v| !video_id_ok(v))
            || !matches!(
                payload.visibility.as_str(),
                "private" | "unlisted" | "public"
            )
            || !matches!(
                payload.processing_status.as_str(),
                "failed" | "unknown" | "processing" | "succeeded" | "quota_wait"
            )
            || payload.reason_code.as_deref().is_some_and(|s| {
                s.is_empty()
                    || s.len() > 100
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
        {
            return Err(Error::Invalid);
        }
        let fingerprint =
            Sha256::digest(serde_json::to_vec(&event).map_err(|_| Error::Invalid)?).to_vec();
        let (mut tx, enabled) = self.lock_any(&event.guild_id).await?;
        let g = event.guild_id.as_str();
        let id = payload.publication_id;
        let previous:Option<Vec<u8>>=sqlx::query_scalar("SELECT payload_hash FROM community_clips.publish_result_receipts WHERE guild_id=$1 AND event_id=$2").bind(g).bind(event.event_id).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(old) = previous {
            if old != fingerprint {
                // Only a valid historical proof for the original job can
                // create a durable incident from a contradictory event ID.
                let authentic:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publication_evidence e JOIN community_clips.publication_lease_history h USING(guild_id,publication_id,generation) WHERE e.guild_id=$1 AND e.event_id=$2 AND e.publication_id=$3 AND e.generation=$4 AND h.token_hash=$5)").bind(g).bind(event.event_id).bind(id).bind(payload.lease_generation).bind(Sha256::digest(payload.lease_token.as_bytes()).to_vec()).fetch_one(&mut *tx).await.map_err(db)?;
                if authentic {
                    mark_conflict(&mut tx, g, id, "result_event_conflict").await?;
                    tx.commit().await.map_err(db)?;
                }
                return Err(Error::Rights);
            }
            let flags: Option<(bool,bool)> = sqlx::query_as("SELECT evidence_only,retry_safe FROM community_clips.publication_evidence WHERE guild_id=$1 AND event_id=$2")
                .bind(g).bind(event.event_id).fetch_optional(&mut *tx).await.map_err(db)?;
            let (evidence_only, retry_safe) = flags.unwrap_or((false, false));
            return Ok(
                json!({"accepted":true,"duplicate":true,"evidence_only":evidence_only,"retry_safe":retry_safe}),
            );
        }
        // A previously issued generation and its exact token hash are required
        // even when the feature or rights have since been revoked.
        let history = sqlx::query("SELECT phase,effect_started FROM community_clips.publication_lease_history WHERE guild_id=$1 AND publication_id=$2 AND generation=$3 AND token_hash=$4")
            .bind(g).bind(id).bind(payload.lease_generation).bind(Sha256::digest(payload.lease_token.as_bytes()).to_vec())
            .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        let effect_started: bool = history.try_get("effect_started").map_err(db)?;
        let current = sqlx::query("SELECT p.video_id,p.lease_generation,p.state,i.lease_until,EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE (q.guild_id,q.publication_id)=(p.guild_id,p.publication_id) AND q.released_at IS NULL) AS quarantined FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2")
            .bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
        let prior: Option<String> = current.try_get("video_id").map_err(db)?;
        let generation: i64 = current.try_get("lease_generation").map_err(db)?;
        let until: Option<DateTime<Utc>> = current.try_get("lease_until").map_err(db)?;
        let quarantined: bool = current.try_get("quarantined").map_err(db)?;
        let current_state: String = current.try_get("state").map_err(db)?;
        let video = payload.video_id.clone().or(prior.clone());
        let conflict = prior.is_some() && video != prior
            || if let Some(v) = &payload.video_id {
                sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.publications p JOIN community_clips.publications own ON own.guild_id=$1 AND own.publication_id=$2 AND p.platform=own.platform WHERE p.video_id=$3 AND (p.guild_id,p.publication_id)<>(own.guild_id,own.publication_id))")
                .bind(g).bind(id).bind(v).fetch_one(&mut *tx).await.map_err(db)?
            } else {
                false
            };
        let allowed: bool = !force_evidence
            && enabled
            && sqlx::query_scalar::<_, bool>("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(g)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        let r = match lease(
            &mut tx,
            g,
            id,
            payload.lease_generation,
            payload.lease_token,
        )
        .await
        {
            Ok(row) => Some(row),
            Err(Error::Rights | Error::NotFound) => None,
            Err(e) => return Err(e),
        };
        let quarantine_report = payload.processing_status == "unknown"
            && payload.reason_code.as_deref() == Some("publisher_quarantined");
        let observed_only = payload.processing_status == "unknown"
            && payload.reason_code.as_deref() == Some("remote_visibility_observed");
        let history_phase: String = history.try_get("phase").map_err(db)?;
        let approved_effect = if history_phase == "publish" {
            sqlx::query_scalar::<_, bool>(
                "SELECT community_clips.delta_media_schedule_gate($1,$2,'effect')",
            )
            .bind(g)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?
        } else {
            true
        };
        if r.is_none()
            || !allowed
            || !approved_effect
            || conflict
            || quarantine_report
            || observed_only
        {
            let retry_safe = quarantine_report
                && !effect_started
                && !conflict
                && !quarantined
                && allowed
                && payload
                    .video_id
                    .as_ref()
                    .is_none_or(|v| prior.as_ref() == Some(v))
                && (generation != payload.lease_generation
                    || until.is_none_or(|t| t <= Utc::now()));
            record_evidence(&mut tx, g, &event, &payload, &fingerprint, true, retry_safe).await?;
            if !retry_safe {
                // Evidence never updates visibility, public_url, project state
                // or announcements. Preserve conflicting IDs separately.
                if !conflict && prior.is_none() {
                    if let Some(v) = &payload.video_id {
                        sqlx::query("UPDATE community_clips.publications SET video_id=$3 WHERE guild_id=$1 AND publication_id=$2 AND video_id IS NULL")
                            .bind(g).bind(id).bind(v).execute(&mut *tx).await.map_err(db)?;
                    }
                }
                if quarantine_report
                    || conflict
                    || !matches!(
                        current_state.as_str(),
                        "public" | "private" | "failed" | "cancelled"
                    )
                {
                    sqlx::query("INSERT INTO community_clips.publication_quarantines(guild_id,publication_id,generation) VALUES($1,$2,$3) ON CONFLICT(guild_id,publication_id) DO UPDATE SET generation=greatest(community_clips.publication_quarantines.generation,EXCLUDED.generation),released_at=NULL")
                        .bind(g).bind(id).bind(payload.lease_generation).execute(&mut *tx).await.map_err(db)?;
                }
                if r.is_some()
                    && matches!(
                        current_state.as_str(),
                        "uploading" | "processing" | "ready_to_publish"
                    )
                {
                    // Current lease only; a stale generation never mutates
                    // the current workflow state. Fence the active operation.
                    sqlx::query("UPDATE community_clips.publications SET state='uncertain',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2 AND lease_generation=$3")
                        .bind(g).bind(id).bind(payload.lease_generation).execute(&mut *tx).await.map_err(db)?;
                    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2")
                        .bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
                }
                let reason = if conflict {
                    "remote_identity_conflict"
                } else if quarantine_report {
                    "publisher_quarantined"
                } else {
                    "late_effect_evidence"
                };
                sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,$4)")
                    .bind(g).bind(Uuid::new_v4()).bind(id).bind(reason).execute(&mut *tx).await.map_err(db)?;
                if let Some(v) = &payload.video_id {
                    // A conflicting remote ID must be reviewed, not acted on.
                    if !conflict && !allowed {
                        sqlx::query("INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility) VALUES($1,$2,$3,'late_effect_review',$4) ON CONFLICT DO NOTHING")
                            .bind(g).bind(id).bind(v).bind(observed_visibility(&payload)).execute(&mut *tx).await.map_err(db)?;
                    }
                }
                editor::emit(
                    &mut tx,
                    g,
                    &event.request_id,
                    "publication.uncertain",
                    json!({"publication_id":id,"processing_status":"unknown","reason_code":reason}),
                )
                .await?;
            }
            tx.commit().await.map_err(db)?;
            return Ok(
                json!({"accepted":true,"duplicate":false,"evidence_only":true,"retry_safe":retry_safe}),
            );
        }
        let r = r.ok_or(Error::Rights)?;
        let phase: Option<String> = r.try_get("phase").map_err(db)?;
        let requested: String = r.try_get("requested_visibility").map_err(db)?;
        if matches!(phase.as_deref(), Some("upload" | "publish"))
            && matches!(
                payload.processing_status.as_str(),
                "processing" | "succeeded" | "quota_wait"
            )
            && !effect_started
        {
            return Err(Error::Rights);
        }
        let state = match (
            payload.processing_status.as_str(),
            payload.visibility.as_str(),
            phase.as_deref(),
        ) {
            ("quota_wait", "private", Some("upload"))
                if video.is_none() && payload.reason_code.as_deref() == Some("quota_init") =>
            {
                "queued"
            }
            ("failed", "private", _) => "failed",
            ("unknown", "private", _) => "uncertain",
            ("processing", "private", Some("upload" | "poll")) if video.is_some() => "processing",
            ("succeeded", "private", Some("upload" | "poll")) if video.is_some() => {
                if requested == "private" {
                    "private"
                } else {
                    "ready_to_publish"
                }
            }
            ("succeeded", v, Some("publish"))
                if v == requested && matches!(v, "public" | "unlisted") && video.is_some() =>
            {
                if v == "public" {
                    "public"
                } else {
                    "private"
                }
            }
            _ => return Err(Error::Invalid),
        };
        let public_url = if state == "public" {
            video
                .as_ref()
                .map(|v| format!("https://www.youtube.com/watch?v={v}"))
        } else {
            None
        };
        sqlx::query("UPDATE community_clips.publications SET state=$3,video_id=$4,public_url=$5,privacy=CASE WHEN $7 THEN privacy ELSE $6 END WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(state).bind(&video).bind(&public_url).bind(&payload.visibility).bind(payload.processing_status=="unknown").execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL,retry_not_before=CASE WHEN $3 THEN clock_timestamp()+interval '15 minutes' ELSE '-infinity'::timestamptz END WHERE guild_id=$1 AND publication_id=$2")
            .bind(g).bind(id).bind(matches!(payload.reason_code.as_deref(),Some("quota"|"quota_init"))).execute(&mut *tx).await.map_err(db)?;
        record_evidence(&mut tx, g, &event, &payload, &fingerprint, false, false).await?;
        // Request only; separate policy approval and F's local ownership proof
        // remain mandatory. A result from a stale or uncertain lease never
        // reaches this branch.
        if state == "failed" {
            let eligible: bool = sqlx::query_scalar(
                "SELECT community_clips.delta_media_failed_compensation_eligible($1,$2,$3,$4)",
            )
            .bind(g)
            .bind(id)
            .bind(payload.lease_generation)
            .bind(event.event_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if eligible {
                sqlx::query("INSERT INTO community_clips.publication_quarantines(guild_id,publication_id,generation) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                    .bind(g).bind(id).bind(payload.lease_generation).execute(&mut *tx).await.map_err(db)?;
                sqlx::query("INSERT INTO community_clips.publication_policy_requests(guild_id,publication_id,generation,source_generation,action,video_id,automatic_failure_event) VALUES($1,$2,$3,$3,'compensate',$4,$5) ON CONFLICT DO NOTHING")
                    .bind(g).bind(id).bind(payload.lease_generation).bind(&video).bind(event.event_id).execute(&mut *tx).await.map_err(db)?;
            }
        }
        let event_type = match state {
            "public" => "publication.public",
            "failed" => "publication.failed",
            "uncertain" => "publication.uncertain",
            _ => "publication.processing",
        };
        if state != "public" {
            editor::emit(&mut tx,g,&event.request_id,event_type,json!({"publication_id":id,"video_id":video,"visibility":payload.visibility,"processing_status":payload.processing_status,"reason_code":payload.reason_code,"lease_generation":payload.lease_generation})).await?;
        }
        if state == "uncertain" {
            sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'external_effect_unknown')").bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
        }
        // Non-public successful final visibility completes the project too.
        // Failed work may be edited only when no possible remote effect exists.
        let project_state = match state {
            "private" => Some("published"),
            "failed" if video.is_none() && !effect_started => Some("editing"),
            _ => None,
        };
        if let Some(next) = project_state {
            let project: Option<(Uuid,i64)> = sqlx::query_as("UPDATE community_clips.projects pr SET state=$3,revision=revision+1 FROM community_clips.publications p WHERE p.guild_id=$1 AND p.publication_id=$2 AND (pr.guild_id,pr.project_id)=(p.guild_id,p.project_id) AND pr.state='publishing' RETURNING pr.project_id,pr.revision")
                .bind(g).bind(id).bind(next).fetch_optional(&mut *tx).await.map_err(db)?;
            if let Some((project, revision)) = project {
                editor::emit(
                    &mut tx,
                    g,
                    &event.request_id,
                    "project.changed",
                    json!({"project_id":project,"revision":revision}),
                )
                .await?;
            }
        }
        if let Some(url) = public_url {
            finalize_public(&mut tx, g, id, &url, &event.request_id, event.event_id).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(json!({"accepted":true,"duplicate":false,"state":state}))
    }
}
async fn mark_conflict(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    reason: &str,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,$4)").bind(g).bind(Uuid::new_v4()).bind(id).bind(reason).execute(&mut **tx).await.map_err(db)?;
    let changed=sqlx::query("UPDATE community_clips.publications SET state='uncertain',lease_generation=lease_generation+1 WHERE guild_id=$1 AND publication_id=$2 AND state IN ('queued','uploading','processing','ready_to_publish')").bind(g).bind(id).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if changed > 0 {
        sqlx::query("UPDATE community_clips.publication_intents SET phase=NULL,lease_until=NULL,lease_token_hash=NULL WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut **tx).await.map_err(db)?;
    }
    editor::emit(
        tx,
        g,
        &id.to_string(),
        "publication.uncertain",
        json!({"publication_id":id,"processing_status":"unknown","reason_code":reason}),
    )
    .await?;
    editor::audit(tx, g, "system:publisher", id, "publication.conflict").await
}
async fn finalize_public(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    url: &str,
    request: &str,
    observation_id: Uuid,
) -> Result<(), Error> {
    // Called only from the current accepted public result or confirmed
    // read-only operator recovery. Persist the exact confirmation and its
    // fanout event before changing downstream projections.
    let confirmed=sqlx::query("INSERT INTO community_clips.publication_public_confirmations(guild_id,publication_id,event_id,observation_id,video_id,generation,content_identity,public_at)
      SELECT p.guild_id,p.publication_id,$3,$4,p.video_id,p.lease_generation,i.content_identity,clock_timestamp()
      FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
      WHERE p.guild_id=$1 AND p.publication_id=$2 AND p.state='public' AND p.privacy='public'
      AND p.video_id IS NOT NULL AND i.content_identity IS NOT NULL
      ON CONFLICT(guild_id,publication_id) DO NOTHING
      RETURNING event_id,video_id,generation,encode(content_identity,'hex') AS content_identity,public_at")
      .bind(g).bind(id).bind(Uuid::new_v4()).bind(observation_id).fetch_optional(&mut **tx).await.map_err(db)?;
    let Some(confirmed) = confirmed else {
        let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publication_public_confirmations c JOIN community_clips.publications p USING(guild_id,publication_id) JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE c.guild_id=$1 AND c.publication_id=$2 AND c.video_id=p.video_id AND c.generation=p.lease_generation AND c.content_identity=i.content_identity AND c.observation_id=$3)")
            .bind(g).bind(id).bind(observation_id).fetch_one(&mut **tx).await.map_err(db)?;
        return if same { Ok(()) } else { Err(Error::Rights) };
    };
    let event_id: Uuid = confirmed.try_get("event_id").map_err(db)?;
    let public_at: DateTime<Utc> = confirmed.try_get("public_at").map_err(db)?;
    let generation: i64 = confirmed.try_get("generation").map_err(db)?;
    let video: String = confirmed.try_get("video_id").map_err(db)?;
    let content: String = confirmed.try_get("content_identity").map_err(db)?;
    let payload = json!({"event_id":event_id,"guild_id":g,"publication_id":id,"video_id":video,"remote_id":video,
        "visibility":"public","processing_status":"succeeded","lease_generation":generation,"generation":generation,
        "content_identity":content,"public_at":public_at});
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES($1,$2,$3,'publication.public',$4)")
        .bind(g).bind(event_id).bind(request).bind(payload).execute(&mut **tx).await.map_err(db)?;
    let project:Uuid=sqlx::query_scalar("UPDATE community_clips.projects pr SET state='published',revision=revision+1 FROM community_clips.publications p WHERE p.guild_id=$1 AND p.publication_id=$2 AND (pr.guild_id,pr.project_id)=(p.guild_id,p.project_id) RETURNING pr.project_id").bind(g).bind(id).fetch_one(&mut **tx).await.map_err(db)?;
    sqlx::query("UPDATE community_clips.guild_clips c SET editorial='used',revision=revision+1 FROM community_clips.publication_items i WHERE i.guild_id=$1 AND i.publication_id=$2 AND (c.guild_id,c.clip_id)=(i.guild_id,i.clip_id)").bind(g).bind(id).execute(&mut **tx).await.map_err(db)?;
    let candidates:Vec<Uuid>=sqlx::query_scalar("SELECT clip_id FROM community_clips.publication_items WHERE guild_id=$1 AND publication_id=$2 ORDER BY position").bind(g).bind(id).fetch_all(&mut **tx).await.map_err(db)?;
    editor::emit(
        tx,
        g,
        request,
        "discord.announce",
        json!({"publication_id":id,"public_url":url,"poll_candidates":candidates}),
    )
    .await?;
    let creators=sqlx::query("SELECT a.creator_id,array_agg(i.position ORDER BY i.position) AS numbers FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.publication_id=$2 GROUP BY a.creator_id").bind(g).bind(id).fetch_all(&mut **tx).await.map_err(db)?;
    for r in creators {
        editor::emit(tx,g,request,"creator.notify",json!({"publication_id":id,"creator_id":r.try_get::<String,_>("creator_id").map_err(db)?,"public_url":url,"clip_numbers":r.try_get::<Vec<i32>,_>("numbers").map_err(db)?})).await?;
    }
    let revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g)
    .bind(project)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    editor::emit(
        tx,
        g,
        request,
        "project.changed",
        json!({"project_id":project,"revision":revision}),
    )
    .await?;
    // E validates reference counts, rights and live leases before deletion.
    let assets:Vec<String>=sqlx::query_scalar("SELECT DISTINCT s.blob_ref FROM community_clips.publication_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE i.guild_id=$1 AND i.publication_id=$2 AND s.blob_ref IS NOT NULL").bind(g).bind(id).fetch_all(&mut **tx).await.map_err(db)?;
    for asset in assets {
        let due = public_at + chrono::Duration::days(14);
        sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload,not_before) VALUES($1,$2,$3,'retention.due',$4,$5)").bind(g).bind(Uuid::new_v4()).bind(request).bind(json!({"asset_ref":asset,"not_before":due,"reason":"published_ttl"})).bind(due).execute(&mut **tx).await.map_err(db)?;
    }

    Ok(())
}
fn observed_visibility(payload: &ResultPayload) -> Option<&str> {
    if payload.video_id.is_some()
        && (payload.processing_status != "unknown"
            || payload.reason_code.as_deref() == Some("remote_visibility_observed"))
        && payload.processing_status != "quota_wait"
        && payload.reason_code.as_deref() != Some("quota")
    {
        Some(payload.visibility.as_str())
    } else {
        None
    }
}
async fn record_evidence(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    event: &Event,
    payload: &ResultPayload,
    fingerprint: &[u8],
    evidence_only: bool,
    retry_safe: bool,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO community_clips.publication_evidence(guild_id,publication_id,event_id,generation,video_id,observed_visibility,status,reason_code,evidence_only,retry_safe) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(g).bind(payload.publication_id).bind(event.event_id).bind(payload.lease_generation).bind(&payload.video_id).bind(observed_visibility(payload)).bind(&payload.processing_status).bind(&payload.reason_code).bind(evidence_only).bind(retry_safe).execute(&mut **tx).await.map_err(db)?;
    sqlx::query("INSERT INTO community_clips.publish_result_receipts(guild_id,event_id,payload_hash) VALUES($1,$2,$3)").bind(g).bind(event.event_id).bind(fingerprint).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}
async fn lease(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    gen: i64,
    token: Uuid,
) -> Result<sqlx::postgres::PgRow, Error> {
    let row=sqlx::query("SELECT p.state,p.video_id,p.lease_generation,i.requested_visibility,i.phase,i.lease_token_hash,i.lease_until,community_clips.delta_media_schedule_gate(p.guild_id,p.publication_id,'effect') AS schedule_due FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE (q.guild_id,q.publication_id)=(p.guild_id,p.publication_id) AND q.released_at IS NULL)").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
    let hash = Sha256::digest(token.as_bytes()).to_vec();
    if row.try_get::<i64, _>("lease_generation").map_err(db)? != gen
        || row
            .try_get::<Option<Vec<u8>>, _>("lease_token_hash")
            .map_err(db)?
            .as_ref()
            != Some(&hash)
        || row
            .try_get::<Option<DateTime<Utc>>, _>("lease_until")
            .map_err(db)?
            .is_none_or(|until| until <= Utc::now())
    {
        return Err(Error::Rights);
    }
    Ok(row)
}
