//! Self-only adapter. The central grant/withdraw ledger and the global DM
//! suppression service remain authoritative. No browser-supplied creator ID.
use super::{
    a,
    delta_web_control::{PrivacyCommand, PrivacyControl},
    e, Runtime,
};
use a::{
    central::Central,
    contract::{CreatorId, Error, GrantCommand, Mode},
    rights::{attestation::RightsAttestation, Actor},
};
use e::pg::Members as _;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct PrivacyBinding(pub Runtime);

fn db(_: sqlx::Error) -> Error {
    Error::Storage
}
impl PrivacyBinding {
    fn subject(&self, actor: &Actor) -> Result<i64, Error> {
        if actor.guild_id.as_str() != self.0.guild {
            return Err(Error::NotFound);
        }
        let id = actor
            .discord_user_id
            .as_ref()
            .ok_or(Error::Unauthenticated)?
            .as_str();
        if actor.actor_id.as_str() != format!("discord:{id}") {
            return Err(Error::Forbidden);
        }
        id.parse::<i64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or(Error::Forbidden)
    }
    async fn link_fence(
        &self,
        actor: &Actor,
    ) -> Result<(Transaction<'static, Postgres>, Vec<String>), Error> {
        let id = self.subject(actor)?;
        let mut tx = self.0.pool.begin().await.map_err(db)?;
        // Same lock order as the account erasure path; keep this fence alive
        // through the separate central transaction to prevent reassignment.
        dl_central_db::platform_connections::lock_twitch_identity(&mut tx)
            .await
            .map_err(db)?;
        let linked: Vec<String> = sqlx::query_scalar("SELECT platform_user_id FROM core.discord_platform_connections WHERE discord_id=$1 AND platform='twitch' AND verified ORDER BY platform_user_id")
            .bind(id).fetch_all(&mut *tx).await.map_err(db)?;
        let mut subjects = vec![format!("discord:{id}")];
        for link in linked {
            if !dl_central_db::platform_connections::is_valid_twitch_user_id(&link) {
                return Err(Error::Storage);
            }
            subjects.push(format!("twitch:{link}"));
        }
        Ok((tx, subjects))
    }
    fn scoped(actor: &Actor, creator: &str) -> Result<Actor, Error> {
        let mut actor = actor.clone();
        actor.creator_id =
            Some(CreatorId::try_from(creator.to_owned()).map_err(|_| Error::Forbidden)?);
        actor.roles.clear();
        actor.dashboard_read = false;
        actor.auto_eligible = false;
        Ok(actor)
    }
    async fn scope_locked(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        scope: Option<Uuid>,
    ) -> Result<(), Error> {
        let id = self.subject(actor)?;
        let current:Option<(Option<Uuid>,)>=sqlx::query_as("SELECT community_clips.reimport_current_generation($2,$1) FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash($1)")
            .bind(actor.actor_id.as_str()).bind(&self.0.guild).fetch_optional(&mut **tx).await.map_err(db)?;
        match (scope, current) {
            (None, None) => (),
            (Some(g), Some((Some(c),))) if g == c => (),
            _ => return Err(Error::Forbidden),
        }
        if scope.is_some() {
            let denied:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND (opted_out OR deleted_at IS NOT NULL))").bind(id).fetch_one(&mut **tx).await.map_err(db)?;
            if denied {
                return Err(Error::Forbidden);
            }
        }
        Ok(())
    }
    async fn target(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        subjects: &[String],
        target: Uuid,
        clip: bool,
        scope: Option<Uuid>,
    ) -> Result<String, Error> {
        let q = if clip {
            "SELECT g.creator_id FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND g.creator_id=ANY($3) AND ($4::uuid IS NULL OR EXISTS(SELECT 1 FROM community_clips.submission_intents i WHERE i.guild_id=c.guild_id AND i.consumed_clip=c.clip_id AND i.consumed_grant=c.grant_id AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(g.creator_id))))"
        } else {
            "SELECT a.creator_id FROM community_clips.effective_grants a WHERE a.guild_id=$1 AND a.grant_id=$2 AND a.creator_id=ANY($3) AND ($4::uuid IS NULL OR EXISTS(SELECT 1 FROM community_clips.submission_intents i WHERE i.guild_id=a.guild_id AND i.consumed_grant=a.grant_id AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(a.creator_id))))"
        };
        sqlx::query_scalar(q)
            .bind(&self.0.guild)
            .bind(target)
            .bind(subjects)
            .bind(scope)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db)?
            .ok_or(Error::NotFound)
    }
}
#[async_trait::async_trait]
impl PrivacyControl for PrivacyBinding {
    async fn status(&self, actor: &Actor, scope: Option<Uuid>) -> Result<Value, Error> {
        let id = self.subject(actor)?;
        // Do the external membership lookup before acquiring the DB fences.
        // A failed lookup must never enable a positive recovery offer.
        let fresh_reimport_member = scope.is_some()
            && self.0.active()
            && self
                .0
                .members
                .fresh(&self.0.guild, &id.to_string())
                .await
                .is_ok();
        let (mut tx, subjects) = self.link_fence(actor).await?;
        sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query_scalar::<_, String>(
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
        )
        .bind(&self.0.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        self.scope_locked(&mut tx, actor, scope).await?;
        let restore_ready: bool =
            sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if !restore_ready {
            // A backup can still contain erased grants or old clip IDs. Do not
            // disclose restored domain rows until canonical recovery is proven.
            // Keep self-erasure and ordinary DM opt-out available as safety actions.
            let actions = if scope.is_some() {
                vec!["erase"]
            } else {
                vec!["erase", "dm_opt_out"]
            };
            tx.commit().await.map_err(db)?;
            return Ok(
                json!({"grants":[],"clips":[],"erase_status":"restore_blocked",
                "dm_status":"unknown","reimport_ready":false,"allowed_actions":actions}),
            );
        }
        if let Some(generation) = scope {
            // Never redisclose pre-erasure grants/clips in this restricted
            // session. Only new, generation-bound canonical submissions.
            let grants:Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('grant_id',a.grant_id,'status',a.status,'mode',a.mode) ORDER BY a.grant_id),'[]'::jsonb) FROM community_clips.effective_grants a JOIN community_clips.submission_intents i ON (i.guild_id,i.consumed_grant)=(a.guild_id,a.grant_id) WHERE a.guild_id=$1 AND a.creator_id=$2 AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($2))")
                .bind(&self.0.guild).bind(actor.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
            let clips:Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('clip_id',c.clip_id,'revision',c.revision,'rights',c.rights) ORDER BY c.clip_id),'[]'::jsonb) FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id) JOIN community_clips.submission_intents i ON (i.guild_id,i.consumed_grant,i.consumed_clip)=(c.guild_id,c.grant_id,c.clip_id) WHERE c.guild_id=$1 AND a.creator_id=$2 AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($2))")
                .bind(&self.0.guild).bind(actor.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
            let revocable: bool =
                sqlx::query_scalar("SELECT community_clips.reimport_upload_revocable($1,$2,$3)")
                    .bind(&self.0.guild)
                    .bind(id)
                    .bind(generation)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
            let mut actions = vec!["revoke", "withdraw", "erase"];
            if revocable {
                actions.push("reimport_revoke");
            }
            let mut value = json!({"grants":grants,"clips":clips,"erase_status":"fenced","dm_status":"not_available","reimport_generation":generation,"reimport_ready":false});
            if fresh_reimport_member {
                let mut member = actor.clone();
                member.member = true;
                if let Some((offer, ready)) =
                    a::submission::intent::reimport::state_locked(&mut tx, &member).await?
                {
                    if offer.generation != generation {
                        return Err(Error::Forbidden);
                    }
                    value["reimport_ready"] = json!(ready);
                    if !ready && !revocable {
                        actions.push("reimport_consent");
                        value["reimport_offer"] = json!(offer);
                    }
                }
            }
            value["allowed_actions"] = json!(actions);
            tx.commit().await.map_err(db)?;
            return Ok(value);
        }
        let grants: Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('grant_id',grant_id,'status',status,'mode',mode) ORDER BY grant_id),'[]'::jsonb) FROM community_clips.effective_grants WHERE guild_id=$1 AND creator_id=ANY($2)")
            .bind(&self.0.guild).bind(&subjects).fetch_one(&mut *tx).await.map_err(db)?;
        let clips: Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('clip_id',c.clip_id,'revision',c.revision,'rights',c.rights) ORDER BY c.clip_id),'[]'::jsonb) FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND g.creator_id=ANY($2)")
            .bind(&self.0.guild).bind(&subjects).fetch_one(&mut *tx).await.map_err(db)?;
        let erased: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))")
            .bind(actor.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
        if erased {
            return Err(Error::Forbidden);
        }
        let terms: Option<(String, String, i64, String)> = sqlx::query_as("SELECT s.current_license_version,d.license_url,p.revision,encode(p.wording_hash,'hex') FROM community_clips.guild_settings s JOIN community_clips.discord_config d USING(guild_id) JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(s.guild_id,s.current_license_version) JOIN community_clips.grant_attestation_policies p ON (p.guild_id,p.license_version)=(l.guild_id,l.version) WHERE s.guild_id=$1 AND s.enabled AND l.approved_at IS NOT NULL AND p.active AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL AND p.wording_hash=l.wording_hash AND community_clips.privacy_restore_ready()")
            .bind(&self.0.guild).fetch_optional(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        let dm = dl_central_db::dm_optout::is_dm_opted_out(&self.0.pool, id as u64)
            .await
            .ok();
        let mut actions = vec!["revoke", "withdraw", "dm_opt_out", "erase"];
        let mut value = json!({"grants":grants,"clips":clips,"erase_status":"none","dm_status":match dm {Some(true)=>"disabled",Some(false)=>"enabled",None=>"unknown"}});
        // The opaque generation is valid only for this authenticated subject;
        // a stale browser cannot authorize clearing a later suppression.
        if self.0.active() && dm == Some(true) {
            if let Ok(Some(generation)) =
                dl_central_db::dm_optout::consent_generation(&self.0.pool, id as u64).await
            {
                actions.push("dm_opt_in");
                value["dm_consent_generation"] = json!(generation);
            }
        }
        // Status does not itself grant membership. Mutations recheck it.
        if self.0.active() && subjects.len() == 2 {
            if let Some((version, url, rev, hash)) = terms {
                actions.push("consent");
                value["license_version"] = json!(version);
                value["license_url"] = json!(url);
                value["policy_revision"] = json!(rev);
                value["wording_hash"] = json!(hash);
            }
        }
        value["allowed_actions"] = json!(actions);
        Ok(value)
    }
    async fn command(
        &self,
        actor: &Actor,
        operation: Uuid,
        cmd: PrivacyCommand,
        scope: Option<Uuid>,
    ) -> Result<Value, Error> {
        let id = self.subject(actor)?;
        if operation.is_nil() {
            return Err(Error::Invalid);
        }
        let key = operation.to_string();
        let central = Central::new(self.0.pool.clone());
        if scope.is_some()
            && !matches!(
                &cmd,
                PrivacyCommand::ReimportConsent { .. }
                    | PrivacyCommand::ReimportRevoke { .. }
                    | PrivacyCommand::Erase { .. }
                    | PrivacyCommand::Revoke { .. }
                    | PrivacyCommand::Withdraw { .. }
            )
        {
            return Err(Error::Forbidden);
        }
        match cmd {
            PrivacyCommand::DmOptOut => {
                dl_central_db::dm_optout::set_dm_opted_out(&self.0.pool, id as u64, "ccs_web")
                    .await
                    .map_err(|_| Error::Storage)?;
                Ok(json!({"dm_status":"disabled"}))
            }
            PrivacyCommand::Revoke { grant_id } => {
                let (mut tx, subjects) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, scope).await?;
                let subject_only = vec![actor.actor_id.as_str().to_owned()];
                let creator = self
                    .target(
                        &mut tx,
                        if scope.is_some() {
                            &subject_only
                        } else {
                            &subjects
                        },
                        grant_id,
                        false,
                        scope,
                    )
                    .await?;
                let result = central
                    .revoke(&Self::scoped(actor, &creator)?, grant_id, &key)
                    .await?;
                tx.commit().await.map_err(db)?;
                Ok(result)
            }
            PrivacyCommand::Withdraw { clip_id, revision } => {
                let (mut tx, subjects) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, scope).await?;
                let subject_only = vec![actor.actor_id.as_str().to_owned()];
                let creator = self
                    .target(
                        &mut tx,
                        if scope.is_some() {
                            &subject_only
                        } else {
                            &subjects
                        },
                        clip_id,
                        true,
                        scope,
                    )
                    .await?;
                let result = central
                    .withdraw(&Self::scoped(actor, &creator)?, clip_id, revision, &key)
                    .await?;
                tx.commit().await.map_err(db)?;
                Ok(result)
            }
            PrivacyCommand::Consent {
                license_version,
                policy_revision,
                wording_hash,
                music_cleared,
                scope_confirmed,
                age_18,
                rights_confirmed,
                third_party_rights,
                mode,
            } => {
                if !self.0.active() {
                    return Err(Error::Forbidden);
                }
                let (mut tx, subjects) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, None).await?;
                if subjects.len() != 2 {
                    return Err(Error::Forbidden);
                }
                self.0
                    .members
                    .fresh(&self.0.guild, &id.to_string())
                    .await
                    .map_err(|e| match e {
                        e::Error::Provider => Error::Storage,
                        _ => Error::Forbidden,
                    })?;
                let mut verified = Self::scoped(actor, &subjects[1])?;
                verified.member = true;
                let mode = match mode.as_str() {
                    "manual" => Mode::Manual,
                    "auto" => Mode::Auto,
                    _ => return Err(Error::Invalid),
                };
                let proof = RightsAttestation {
                    license_version: license_version.clone(),
                    policy_revision,
                    wording_hash,
                    adult_confirmed: age_18,
                    rights_confirmed,
                    third_party_cleared: third_party_rights,
                    music_cleared,
                    scope_confirmed,
                };
                let result = central
                    .grant_attested(
                        &verified,
                        GrantCommand {
                            mode,
                            license_version,
                            history_from: None,
                            accept: true,
                        },
                        &key,
                        &proof,
                    )
                    .await?;
                tx.commit().await.map_err(db)?;
                Ok(result)
            }
            PrivacyCommand::Erase { confirmed: true } => {
                let (mut tx, subjects) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, scope).await?;
                // QA re-exports the existing CCS erasure authority, including
                // its voter-erasure hook. Never call global account deletion.
                dl_community::erase_community_clips_subjects(&mut tx, &subjects)
                    .await
                    .map_err(db)?;
                tx.commit().await.map_err(db)?;
                Ok(json!({"erase_status":"pending","local_fence_committed":true}))
            }
            PrivacyCommand::DmOptIn {
                confirmed: true,
                generation,
            } => {
                if !self.0.active() || !actor.member || generation.is_nil() {
                    return Err(Error::Forbidden);
                }
                self.0
                    .members
                    .fresh(&self.0.guild, &id.to_string())
                    .await
                    .map_err(|e| match e {
                        e::Error::Provider => Error::Storage,
                        _ => Error::Forbidden,
                    })?;
                let accepted = dl_central_db::dm_optout::confirm_dm_opt_in(
                    &self.0.pool,
                    id as u64,
                    &generation.to_string(),
                    &key,
                )
                .await
                .map_err(|_| Error::Storage)?;
                if !accepted {
                    return Err(Error::Rights);
                }
                Ok(json!({"dm_status":"enabled"}))
            }
            PrivacyCommand::ReimportRevoke {
                confirmed: true,
                generation,
            } => {
                if scope != Some(generation) {
                    return Err(Error::Forbidden);
                }
                let (mut tx, _) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, scope).await?;
                a::submission::intent::reimport::revoke(&self.0.pool, actor, generation, operation)
                    .await?;
                tx.commit().await.map_err(db)?;
                Ok(json!({"reimport_ready":false,"reauthenticate":true}))
            }
            PrivacyCommand::ReimportConsent {
                confirmed: true,
                offer,
                prospective_only: true,
            } => {
                if !self.0.active() || !actor.member || scope != Some(offer.generation) {
                    return Err(Error::Forbidden);
                }
                let (mut tx, _) = self.link_fence(actor).await?;
                self.scope_locked(&mut tx, actor, scope).await?;
                // The canonical authority verifies current policy, consent,
                // receipt HMAC, erasure generation and pending ACK atomically.
                a::submission::intent::reimport::confirm(
                    &self.0.pool,
                    actor,
                    operation,
                    &offer,
                    true,
                )
                .await?;
                tx.commit().await.map_err(db)?;
                Ok(
                    json!({"reimport_ready":true,"purpose":"web_manual_upload","prospective_only":true}),
                )
            }
            _ => Err(Error::Invalid),
        }
    }
}
