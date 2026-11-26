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
    // The attested upload belongs to this exact project revision; no caller-provided asset refs.
    let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.verified_uploads WHERE guild_id=$1 AND project_id=$2 AND project_revision=$3 AND upload_id=$4 AND kind='final_video' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=$1 AND r.asset_ref=verified_uploads.asset_ref)) AND ($5::uuid IS NULL OR EXISTS(SELECT 1 FROM community_clips.verified_uploads WHERE guild_id=$1 AND project_id=$2 AND project_revision=$3 AND upload_id=$5 AND kind='thumbnail' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=$1 AND r.asset_ref=verified_uploads.asset_ref)))")
        .bind(g).bind(project).bind(revision).bind(req.upload_id).bind(req.thumbnail_upload_id).fetch_one(&mut **tx).await.map_err(db)?;
    if !valid {
        return Err(Error::Media);
    }
    let id = Uuid::new_v4();
    let metadata = json!({"title":req.title,"description":description,"tags":tags,"visibility":"private","scheduled_at":req.scheduled_at});
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES($1,$2,$3,encode(sha256(convert_to($4::jsonb::text,'UTF8')),'hex'),$5,'queued',$6)")
        .bind(g).bind(id).bind(project).bind(&manifest).bind(&req.target_channel_ref).bind(format!("{a}:{key}")).execute(&mut **tx).await.map_err(db)?;
    // Publication state is a revisioned project mutation.
    let next:i64=sqlx::query_scalar("UPDATE community_clips.projects SET state='publishing',revision=revision+1 WHERE guild_id=$1 AND project_id=$2 RETURNING revision").bind(g).bind(project).fetch_one(&mut **tx).await.map_err(db)?;
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,thumbnail_upload_id,manifest,metadata,requested_visibility,scheduled_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(g).bind(id).bind(next).bind(req.upload_id).bind(req.thumbnail_upload_id).bind(manifest).bind(metadata).bind(req.visibility).bind(req.scheduled_at).execute(&mut **tx).await.map_err(db)?;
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

#[derive(Clone)]
pub struct Publisher {
    pool: PgPool,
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
        Self { pool }
    }
    async fn lock(&self, g: &Snowflake) -> Result<Transaction<'_, Postgres>, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_fence()").execute(&mut *tx).await.map_err(db)?;
        let found: Option<bool> = sqlx::query_scalar(
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
        )
        .bind(g.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if found != Some(true) {
            return Err(Error::Forbidden);
        }
        Ok(tx)
    }
    /// Renew only the same live, rights-authorized operation; never create or revive a lease.
    pub async fn renew(
        &self, guild: &Snowflake, id: Uuid, generation: i64, token: Uuid, phase: &str,
    ) -> Result<DateTime<Utc>, Error> {
        if generation < 1 || token.is_nil() || !matches!(phase, "upload" | "poll" | "publish") {
            return Err(Error::Invalid);
        }
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        lease(&mut tx, g, id, generation, token).await?;
        let allowed: bool = sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
            .bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
        if !allowed { return Err(Error::Rights); }
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let until: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE community_clips.publication_intents i SET lease_until=clock_timestamp()+interval '5 minutes' FROM community_clips.publications p WHERE (p.guild_id,p.publication_id)=(i.guild_id,i.publication_id) AND i.guild_id=$1 AND i.publication_id=$2 AND p.lease_generation=$3 AND i.lease_token_hash=$4 AND i.phase=$5 AND i.lease_until>clock_timestamp() AND ((i.phase='upload' AND p.state='uploading') OR (i.phase='poll' AND p.state='processing') OR (i.phase='publish' AND p.state='ready_to_publish' AND i.requested_visibility IN ('public','unlisted') AND (i.scheduled_at IS NULL OR i.scheduled_at<=clock_timestamp()))) RETURNING i.lease_until"
        ).bind(g).bind(id).bind(generation).bind(hash).bind(phase)
         .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        tx.commit().await.map_err(db)?;
        Ok(until)
    }
    /// Leases exactly one operation. Expired upload/public intents are uncertain,
    /// not automatically re-uploaded or publicly released again.
    pub async fn claim(&self, guild: &Snowflake) -> Result<Value, Error> {
        let mut tx = self.lock(guild).await?;
        let g = guild.as_str();
        let expired:Vec<Uuid>=sqlx::query_scalar("UPDATE community_clips.publications p SET state='uncertain',lease_generation=lease_generation+1 FROM community_clips.publication_intents i WHERE p.guild_id=$1 AND (p.guild_id,p.publication_id)=(i.guild_id,i.publication_id) AND p.state IN ('uploading','ready_to_publish') AND i.phase IN ('upload','publish') AND i.lease_until<=clock_timestamp() RETURNING p.publication_id").bind(g).fetch_all(&mut *tx).await.map_err(db)?;
        for id in expired {
            sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'lease_expired_uncertain')").bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
            editor::emit(&mut tx,g,&id.to_string(),"publication.uncertain",json!({"publication_id":id,"visibility":"private","processing_status":"unknown","reason_code":"lease_expired_uncertain"})).await?;
        }
        let row=sqlx::query("SELECT p.publication_id,p.state,p.video_id,p.manifest_hash,p.target_channel_ref,i.metadata,i.requested_visibility,u.asset_ref,u.bytes AS final_bytes,u.sha256 AS final_sha,th.asset_ref AS thumbnail_ref,th.bytes AS thumbnail_bytes,th.sha256 AS thumbnail_sha FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id) LEFT JOIN community_clips.verified_uploads th ON (th.guild_id,th.upload_id)=(i.guild_id,i.thumbnail_upload_id) WHERE p.guild_id=$1 AND (i.lease_until IS NULL OR i.lease_until<=clock_timestamp()) AND (p.state='queued' OR p.state='processing' OR (p.state='ready_to_publish' AND i.requested_visibility<>'private' AND (i.scheduled_at IS NULL OR i.scheduled_at<=clock_timestamp()))) ORDER BY p.publication_id LIMIT 1").bind(g).fetch_optional(&mut *tx).await.map_err(db)?;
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
            tx.commit().await.map_err(db)?;
            return Ok(json!([]));
        }
        let state: String = r.try_get("state").map_err(db)?;
        let phase = match state.as_str() {
            "queued" => "upload",
            "processing" => "poll",
            "ready_to_publish" => "publish",
            _ => return Err(Error::Storage),
        };
        let token = Uuid::new_v4();
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let gen:i64=sqlx::query_scalar("UPDATE community_clips.publications SET lease_generation=lease_generation+1,state=CASE WHEN state='queued' THEN 'uploading' ELSE state END WHERE guild_id=$1 AND publication_id=$2 RETURNING lease_generation").bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_intents SET phase=$3,lease_token_hash=$4,lease_until=clock_timestamp()+interval '5 minutes' WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(phase).bind(hash).execute(&mut *tx).await.map_err(db)?;
        let mut metadata: Value = r.try_get("metadata").map_err(db)?;
        let requested: String = r.try_get("requested_visibility").map_err(db)?;
        metadata["thumbnail_ref"] = json!(r
            .try_get::<Option<String>, _>("thumbnail_ref")
            .map_err(db)?);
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
        let thumbnail_asset = match r.try_get::<Option<String>,_>("thumbnail_ref").map_err(db)? {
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
        tx.commit().await.map_err(db)?;
        Ok(allowed && phase.is_some())
    }
    pub async fn result(&self, event: Event) -> Result<Value, Error> {
        event.validate(&event.guild_id)?;
        let payload: ResultPayload =
            serde_json::from_value(event.payload.clone()).map_err(|_| Error::Invalid)?;
        if payload.lease_generation < 1
            || payload.lease_token.is_nil()
            || payload.video_id.as_deref().is_some_and(|v| !video_id_ok(v))
            || payload.reason_code.as_deref().is_some_and(|s| {
                s.len() > 100
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
        {
            return Err(Error::Invalid);
        }
        let fingerprint =
            Sha256::digest(serde_json::to_vec(&event).map_err(|_| Error::Invalid)?).to_vec();
        let mut tx = self.lock(&event.guild_id).await?;
        let g = event.guild_id.as_str();
        let id = payload.publication_id;
        let previous:Option<Vec<u8>>=sqlx::query_scalar("SELECT payload_hash FROM community_clips.publish_result_receipts WHERE guild_id=$1 AND event_id=$2").bind(g).bind(event.event_id).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(old) = previous {
            if old != fingerprint {
                return Err(Error::Rights);
            }
            return Ok(json!({"accepted":true,"duplicate":true}));
        }
        let r = lease(
            &mut tx,
            g,
            id,
            payload.lease_generation,
            payload.lease_token,
        )
        .await?;
        let phase: Option<String> = r.try_get("phase").map_err(db)?;
        let requested: String = r.try_get("requested_visibility").map_err(db)?;
        let prior: Option<String> = r.try_get("video_id").map_err(db)?;
        let video = payload.video_id.clone().or(prior.clone());
        if prior.is_some() && video != prior {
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
        let state = match (
            payload.processing_status.as_str(),
            payload.visibility.as_str(),
            phase.as_deref(),
        ) {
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
        sqlx::query("UPDATE community_clips.publications SET state=$3,video_id=$4,public_url=$5,privacy=$6 WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).bind(state).bind(&video).bind(&public_url).bind(&payload.visibility).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL,phase=NULL WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("INSERT INTO community_clips.publish_result_receipts(guild_id,event_id,payload_hash) VALUES($1,$2,$3)").bind(g).bind(event.event_id).bind(fingerprint).execute(&mut *tx).await.map_err(db)?;
        let event_type = match state {
            "public" => "publication.public",
            "failed" => "publication.failed",
            "uncertain" => "publication.uncertain",
            _ => "publication.processing",
        };
        editor::emit(&mut tx,g,&event.request_id,event_type,json!({"publication_id":id,"video_id":video,"visibility":payload.visibility,"processing_status":payload.processing_status,"reason_code":payload.reason_code,"lease_generation":payload.lease_generation})).await?;
        if state == "uncertain" {
            sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES($1,$2,$3,'external_effect_unknown')").bind(g).bind(Uuid::new_v4()).bind(id).execute(&mut *tx).await.map_err(db)?;
        }
        if let Some(url) = public_url {
            let project:Uuid=sqlx::query_scalar("UPDATE community_clips.projects pr SET state='published',revision=revision+1 FROM community_clips.publications p WHERE p.guild_id=$1 AND p.publication_id=$2 AND (pr.guild_id,pr.project_id)=(p.guild_id,p.project_id) RETURNING pr.project_id").bind(g).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
            sqlx::query("UPDATE community_clips.guild_clips c SET editorial='used',revision=revision+1 FROM community_clips.publication_items i WHERE i.guild_id=$1 AND i.publication_id=$2 AND (c.guild_id,c.clip_id)=(i.guild_id,i.clip_id)").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
            let candidates:Vec<Uuid>=sqlx::query_scalar("SELECT clip_id FROM community_clips.publication_items WHERE guild_id=$1 AND publication_id=$2 ORDER BY position").bind(g).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
            editor::emit(
                &mut tx,
                g,
                &event.request_id,
                "discord.announce",
                json!({"publication_id":id,"public_url":url,"poll_candidates":candidates}),
            )
            .await?;
            let creators=sqlx::query("SELECT a.creator_id,array_agg(i.position ORDER BY i.position) AS numbers FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.publication_id=$2 GROUP BY a.creator_id").bind(g).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
            for r in creators {
                editor::emit(&mut tx,g,&event.request_id,"creator.notify",json!({"publication_id":id,"creator_id":r.try_get::<String,_>("creator_id").map_err(db)?,"public_url":url,"clip_numbers":r.try_get::<Vec<i32>,_>("numbers").map_err(db)?})).await?;
            }
            let revision: i64 = sqlx::query_scalar(
                "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
            )
            .bind(g)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            editor::emit(
                &mut tx,
                g,
                &event.request_id,
                "project.changed",
                json!({"project_id":project,"revision":revision}),
            )
            .await?;
            // E validates reference counts, rights and live leases before deletion.
            let assets:Vec<String>=sqlx::query_scalar("SELECT DISTINCT s.blob_ref FROM community_clips.publication_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE i.guild_id=$1 AND i.publication_id=$2 AND s.blob_ref IS NOT NULL").bind(g).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
            for asset in assets {
                let due = Utc::now() + chrono::Duration::days(14);
                sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload,not_before) VALUES($1,$2,$3,'retention.due',$4,$5)").bind(g).bind(Uuid::new_v4()).bind(&event.request_id).bind(json!({"asset_ref":asset,"not_before":due,"reason":"published_ttl"})).bind(due).execute(&mut *tx).await.map_err(db)?;
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(json!({"accepted":true,"duplicate":false,"state":state}))
    }
}
async fn lease(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    gen: i64,
    token: Uuid,
) -> Result<sqlx::postgres::PgRow, Error> {
    let row=sqlx::query("SELECT p.state,p.video_id,p.lease_generation,i.requested_visibility,i.phase,i.lease_token_hash,i.lease_until FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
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
