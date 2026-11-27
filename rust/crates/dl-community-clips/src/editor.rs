//! Persisted editorial commands under the shared tenant lock.
use crate::{
    contract::*,
    rights::*,
    store::{db, role, valid_key},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

#[derive(Clone)]
pub struct Editor {
    pub(crate) pool: PgPool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishRequest {
    pub revision: u64,
    pub upload_id: Uuid,
    pub thumbnail_upload_id: Option<Uuid>,
    pub title: String,
    pub intro: Option<String>,
    pub confirmed_item_ids: Vec<Uuid>,
    pub target_channel_ref: String,
    pub visibility: String,
    pub scheduled_at: Option<chrono::DateTime<chrono::Utc>>,
    pub checklist: Checklist,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checklist {
    pub credits: bool,
    pub pitch: bool,
    pub content_review: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    Create {
        title: String,
    },
    Patch {
        project: Uuid,
        title: Option<String>,
        state: Option<ProjectState>,
        revision: u64,
    },
    Add {
        project: Uuid,
        clip_id: Uuid,
        note: Option<String>,
        position: Option<u32>,
        revision: u64,
    },
    Item {
        item: Uuid,
        note: Option<String>,
        included: Option<bool>,
        revision: u64,
    },
    Delete {
        item: Uuid,
        revision: u64,
    },
    Reorder {
        project: Uuid,
        item_ids: Vec<Uuid>,
        revision: u64,
    },
    Clip {
        clip: Uuid,
        action: String,
        revision: u64,
    },
    Annotate {
        clip: Uuid,
        revision: u64,
        tags: Vec<String>,
        clip_note: String,
    },
    BulkClip {
        action: String,
        clips: Vec<ClipRevision>,
    },
    Assign {
        project: Uuid,
        revision: u64,
        responsible: Option<Snowflake>,
    },
    Export {
        project: Uuid,
        revision: u64,
    },
    Publish {
        project: Uuid,
        request: PublishRequest,
    },
    Vote {
        publication: Uuid,
        revision: u64,
        places: Vec<VotePlace>,
        note: Option<String>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipRevision {
    pub clip_id: Uuid,
    pub revision: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VotePlace {
    pub position: u32,
    pub clip_id: Uuid,
}
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClipFilter {
    pub creator: Option<String>,
    pub editorial: Option<Editorial>,
    pub rights: Option<Rights>,
    pub provider: Option<String>,
    pub date: Option<chrono::DateTime<chrono::Utc>>,
    pub search: Option<String>,
    pub tag: Option<String>,
    pub cursor: Option<Uuid>,
    pub limit: Option<u32>,
}
fn as_revision(n: u64) -> Result<i64, Error> {
    i64::try_from(n).map_err(|_| Error::Invalid)
}
fn check_revision(n: u64, current: i64) -> Result<(), Error> {
    cas(n, u64::try_from(current).map_err(|_| Error::Storage)?).map(|_| ())
}
fn bounded(v: &str, max: usize) -> Result<(), Error> {
    if v.trim().is_empty() || v.len() > max || v.chars().any(char::is_control) {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}
fn note(v: &str) -> Result<(), Error> {
    if v.len() > 4000 || v.contains('\0') {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}
fn state_name<T: Serialize>(v: T) -> Result<String, Error> {
    serde_json::to_value(v)
        .map_err(|_| Error::Invalid)?
        .as_str()
        .map(str::to_owned)
        .ok_or(Error::Invalid)
}
impl Editor {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    pub(crate) async fn authorized(
        &self,
        actor: &Actor,
        op: Operation,
    ) -> Result<Transaction<'_, Postgres>, Error> {
        let store = crate::store::Store::new(self.pool.clone());
        let mut tx = if matches!(op, Operation::Read) {
            store.read_lock(&actor.guild_id).await?
        } else {
            store.lock(&actor.guild_id).await?
        };
        let erased: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))").bind(actor.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
        if erased {
            return Err(Error::Forbidden);
        }
        let row=sqlx::query("SELECT enabled,owner_id,moderator_role_id,cutter_role_id FROM community_clips.guild_settings WHERE guild_id=$1")
            .bind(actor.guild_id.as_str()).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        let policy = Policy {
            guild_id: actor.guild_id.clone(),
            enabled: row.try_get("enabled").map_err(db)?,
            owner: Snowflake::try_from(row.try_get::<String, _>("owner_id").map_err(db)?)
                .map_err(|_| Error::Storage)?,
            moderator: role(row.try_get("moderator_role_id").map_err(db)?)?,
            cutter: role(row.try_get("cutter_role_id").map_err(db)?)?,
        };
        authorize(&policy, actor, op)?;
        Ok(tx)
    }
    pub async fn settings(&self, actor: &Actor) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let out=sqlx::query_scalar("SELECT jsonb_build_object('guild_id',guild_id,'enabled',enabled,'revision',revision,'current_license_version',current_license_version,'target_channels',target_channels) FROM community_clips.guild_settings WHERE guild_id=$1")
            .bind(actor.guild_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }
    pub async fn clips(&self, actor: &Actor, f: ClipFilter) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let limit = f.limit.unwrap_or(50).clamp(1, 100);
        if let Some(q) = f.search.as_deref() {
            bounded(q, 200)?;
        }
        if let Some(t) = f.tag.as_deref() {
            bounded(t, 40)?;
        }
        let editorial = f.editorial.map(state_name).transpose()?;
        let rights = f.rights.map(state_name).transpose()?;
        let mut rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('clip_id',c.clip_id,'guild_id',c.guild_id,'source_id',CASE WHEN c.rights='active' AND g.status='active' THEN c.source_id ELSE NULL END,'grant_id',CASE WHEN c.rights='active' AND g.status='active' THEN c.grant_id ELSE NULL END,'credit',CASE WHEN c.rights='active' AND g.status='active' THEN c.credit_snapshot ELSE NULL END,'rights',CASE WHEN c.rights='active' AND g.status<>'active' THEN 'revoked' ELSE c.rights END,'editorial',c.editorial,'asset',c.asset,'revision',c.revision,'provider',CASE WHEN c.rights='active' AND g.status='active' THEN c.provider ELSE NULL END,'creator_id',CASE WHEN c.rights='active' AND g.status='active' THEN g.creator_id ELSE NULL END,'tags',CASE WHEN c.rights='active' AND g.status='active' THEN to_jsonb(c.tags) ELSE '[]'::jsonb END,'clip_note',CASE WHEN c.rights='active' AND g.status='active' THEN c.clip_note ELSE NULL END,'project_uses',CASE WHEN c.rights='active' AND g.status='active' THEN (SELECT count(DISTINCT i.project_id) FROM community_clips.project_items i WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND i.included) ELSE 0 END,'public_uses',CASE WHEN c.rights='active' AND g.status='active' THEN (SELECT count(*) FROM community_clips.publication_items i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND p.state='public') ELSE 0 END,'source',CASE WHEN c.rights='active' AND g.status='active' THEN jsonb_build_object('title',s.title,'created_at',s.created_at,'duration_ms',s.duration_ms,'width',s.width,'height',s.height) ELSE NULL END) FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE c.guild_id=$1 AND ($2::text IS NULL OR (c.rights='active' AND g.status='active' AND g.creator_id=$2)) AND ($3::text IS NULL OR c.editorial=$3) AND ($4::text IS NULL OR c.rights=$4) AND ($5::text IS NULL OR (c.rights='active' AND g.status='active' AND c.provider=$5)) AND ($6::timestamptz IS NULL OR (c.rights='active' AND g.status='active' AND s.created_at>=$6)) AND ($7::uuid IS NULL OR c.clip_id>$7) AND ($9::text IS NULL OR (c.rights='active' AND g.status='active' AND strpos(lower(concat_ws(' ',s.title,g.creator_id,c.provider,c.credit_snapshot->>'name',c.clip_note,array_to_string(c.tags,' '))),lower($9))>0)) AND ($10::text IS NULL OR (c.rights='active' AND g.status='active' AND $10=ANY(c.tags))) ORDER BY c.clip_id LIMIT $8")
        .bind(actor.guild_id.as_str()).bind(f.creator).bind(editorial).bind(rights).bind(f.provider).bind(f.date).bind(f.cursor).bind(i64::from(limit)+1).bind(f.search).bind(f.tag).fetch_all(&mut *tx).await.map_err(db)?;
        let next = if rows.len() > limit as usize {
            rows.pop();
            rows.last().and_then(|r| r.get("clip_id")).cloned()
        } else {
            None
        };
        tx.commit().await.map_err(db)?;
        Ok(json!({"items":rows,"next_cursor":next}))
    }
    pub async fn clip(&self, actor: &Actor, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let r = clip_json(&mut tx, actor.guild_id.as_str(), id).await?;
        tx.commit().await.map_err(db)?;
        Ok(r)
    }
    pub async fn projects(
        &self,
        actor: &Actor,
        cursor: Option<Uuid>,
        limit: Option<u32>,
    ) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let limit = limit.unwrap_or(50).clamp(1, 100);
        let mut ids:Vec<Uuid>=sqlx::query_scalar("SELECT project_id FROM community_clips.projects WHERE guild_id=$1 AND ($2::uuid IS NULL OR project_id>$2) ORDER BY project_id LIMIT $3")
        .bind(actor.guild_id.as_str()).bind(cursor).bind(i64::from(limit)+1).fetch_all(&mut *tx).await.map_err(db)?;
        let next = if ids.len() > limit as usize {
            ids.pop();
            ids.last().copied()
        } else {
            None
        };
        let mut rows = Vec::new();
        for id in ids {
            rows.push(project_json(&mut tx, actor.guild_id.as_str(), id).await?);
        }
        tx.commit().await.map_err(db)?;
        Ok(json!({"items":rows,"next_cursor":next}))
    }
    pub async fn project(&self, actor: &Actor, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let r = project_json(&mut tx, actor.guild_id.as_str(), id).await?;
        tx.commit().await.map_err(db)?;
        Ok(r)
    }
    pub async fn publication(&self, actor: &Actor, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.authorized(actor, Operation::Read).await?;
        let r = publication_json(&mut tx, actor.guild_id.as_str(), id).await?;
        tx.commit().await.map_err(db)?;
        Ok(r)
    }
    pub async fn command(
        &self,
        actor: &Actor,
        key: &str,
        command: Command,
    ) -> Result<Value, Error> {
        valid_key(key)?;
        let op = match &command {
            Command::Export { .. } => Operation::Download,
            Command::Publish { .. } => Operation::Publish,
            Command::Vote { .. } => Operation::Vote,
            _ => Operation::Edit,
        };
        let mut tx = self.authorized(actor, op).await?;
        let guild = actor.guild_id.as_str();
        let actor_id = actor.actor_id.as_str();
        let fingerprint =
            Sha256::digest(serde_json::to_vec(&command).map_err(|_| Error::Invalid)?).to_vec();
        if let Some(row)=sqlx::query("SELECT fingerprint,result FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3")
          .bind(guild).bind(actor_id).bind(key).fetch_optional(&mut *tx).await.map_err(db)?{
            if row.try_get::<Vec<u8>,_>("fingerprint").map_err(db)?!=fingerprint{return Err(Error::Rights);}
            let stored: Value = row.try_get("result").map_err(db)?;
            let get_id = |key: &str| stored.get(key).and_then(Value::as_str)
                .and_then(|v| Uuid::parse_str(v).ok()).ok_or(Error::Storage);
            return match &command {
                Command::Clip { clip, .. } | Command::Annotate { clip, .. } => clip_json(&mut tx, guild, *clip).await,
                Command::Create { .. } | Command::Patch { .. } | Command::Reorder { .. } | Command::Assign { .. } =>
                    project_json(&mut tx, guild, get_id("project_id")?).await,
                Command::Add { .. } | Command::Item { .. } =>
                    item_json(&mut tx, guild, get_id("item_id")?).await,
                Command::Publish { .. } => publication_json(&mut tx, guild, get_id("publication_id")?).await,
                Command::Export { .. } => {
                    let valid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.exports WHERE guild_id=$1 AND export_id=$2 AND NOT blocked AND expires_at>clock_timestamp())")
                        .bind(guild).bind(get_id("export_id")?).fetch_one(&mut *tx).await.map_err(db)?;
                    if !valid { Err(Error::Rights) } else { Ok(stored) }
                }
                Command::BulkClip { clips, .. } => {let mut rows=Vec::new();for c in clips{rows.push(clip_json(&mut tx,guild,c.clip_id).await?);}Ok(json!({"items":rows}))},
                _ => Ok(stored),
            };
        }
        let minimize_receipt = matches!(
            &command,
            Command::Create { .. }
                | Command::Patch { .. }
                | Command::Reorder { .. }
                | Command::Assign { .. }
                | Command::Clip { .. }
                | Command::Annotate { .. }
                | Command::BulkClip { .. }
                | Command::Add { .. }
                | Command::Item { .. }
        );
        let result = match command {
            Command::Create { title } => {
                bounded(&title, 200)?;
                let id = Uuid::new_v4();
                sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES($1,$2,$3,'draft')")
                    .bind(guild).bind(id).bind(title).execute(&mut *tx).await.map_err(db)?;
                changed(&mut tx, guild, actor_id, id, key).await?;
                project_json(&mut tx, guild, id).await?
            }
            Command::Patch {
                project,
                title,
                state,
                revision,
            } => {
                let current = editable_project(&mut tx, guild, project, Some(revision)).await?;
                if let Some(t) = title.as_ref() {
                    bounded(t, 200)?;
                }
                let state = state.map(state_name).transpose()?;
                if state.as_deref().is_some_and(|v| {
                    !matches!(v, "draft" | "preparing" | "editing" | "review" | "ready")
                }) {
                    return Err(Error::Rights);
                }
                // Blocked projects may be reopened only after excluded/revoked
                // items are removed or excluded. Export/publish still gates.
                if current == "blocked"
                    && state
                        .as_deref()
                        .is_some_and(|v| v != "draft" && v != "editing")
                {
                    return Err(Error::Rights);
                }
                if current == "blocked" && state.is_some() {
                    let bad:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.project_id=$2 AND i.included AND (c.rights<>'active' OR a.status<>'active'))").bind(guild).bind(project).fetch_one(&mut *tx).await.map_err(db)?;
                    if bad {
                        return Err(Error::Rights);
                    }
                }
                sqlx::query("UPDATE community_clips.projects SET title=coalesce($3,title),state=coalesce($4,state),revision=revision+1 WHERE guild_id=$1 AND project_id=$2").bind(guild).bind(project).bind(title).bind(state).execute(&mut *tx).await.map_err(db)?;
                changed(&mut tx, guild, actor_id, project, key).await?;
                project_json(&mut tx, guild, project).await?
            }
            Command::Add {
                project,
                clip_id,
                note: body,
                position,
                revision,
            } => {
                editable_project(&mut tx, guild, project, Some(revision)).await?;
                let rights:Option<bool>=sqlx::query_scalar("SELECT c.rights='active' AND a.status='active' FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2").bind(guild).bind(clip_id).fetch_optional(&mut *tx).await.map_err(db)?;
                if !rights.ok_or(Error::NotFound)? {
                    return Err(Error::Rights);
                }
                let body = body.unwrap_or_default();
                note(&body)?;
                let n:i32=sqlx::query_scalar("SELECT coalesce(max(position),0)+1 FROM community_clips.project_items WHERE guild_id=$1 AND project_id=$2").bind(guild).bind(project).fetch_one(&mut *tx).await.map_err(db)?;
                if n > 1000 {
                    return Err(Error::Invalid);
                }
                let pos = position
                    .map(i32::try_from)
                    .transpose()
                    .map_err(|_| Error::Invalid)?
                    .unwrap_or(n);
                if pos < 1 || pos > n {
                    return Err(Error::Invalid);
                }
                sqlx::query("SET CONSTRAINTS community_clips.project_items_guild_id_project_id_position_key DEFERRED").execute(&mut *tx).await.map_err(db)?;
                sqlx::query("UPDATE community_clips.project_items SET position=position+1,revision=revision+1 WHERE guild_id=$1 AND project_id=$2 AND position>=$3").bind(guild).bind(project).bind(pos).execute(&mut *tx).await.map_err(db)?;
                let item = Uuid::new_v4();
                sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position,note) VALUES($1,$2,$3,$4,$5,$6)").bind(guild).bind(item).bind(project).bind(clip_id).bind(pos).bind(body).execute(&mut *tx).await.map_err(db)?;
                bump(&mut tx, guild, actor_id, project, key).await?;
                item_json(&mut tx, guild, item).await?
            }
            Command::Item {
                item,
                note: body,
                included,
                revision,
            } => {
                if let Some(n) = body.as_deref() {
                    note(n)?;
                }
                let (project, current) = item_revision(&mut tx, guild, item).await?;
                check_revision(revision, current)?;
                editable_project(&mut tx, guild, project, None).await?;
                if included == Some(true) {
                    let allowed:bool=sqlx::query_scalar("SELECT c.rights='active' AND a.status='active' FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.item_id=$2").bind(guild).bind(item).fetch_one(&mut *tx).await.map_err(db)?;
                    if !allowed {
                        return Err(Error::Rights);
                    }
                }
                sqlx::query("UPDATE community_clips.project_items SET note=coalesce($3,note),included=coalesce($4,included),revision=revision+1 WHERE guild_id=$1 AND item_id=$2").bind(guild).bind(item).bind(body).bind(included).execute(&mut *tx).await.map_err(db)?;
                bump(&mut tx, guild, actor_id, project, key).await?;
                item_json(&mut tx, guild, item).await?
            }
            Command::Delete { item, revision } => {
                let (project, current) = item_revision(&mut tx, guild, item).await?;
                check_revision(revision, current)?;
                editable_project(&mut tx, guild, project, None).await?;
                let pos:i32=sqlx::query_scalar("DELETE FROM community_clips.project_items WHERE guild_id=$1 AND item_id=$2 RETURNING position").bind(guild).bind(item).fetch_one(&mut *tx).await.map_err(db)?;
                sqlx::query("SET CONSTRAINTS community_clips.project_items_guild_id_project_id_position_key DEFERRED").execute(&mut *tx).await.map_err(db)?;
                sqlx::query("UPDATE community_clips.project_items SET position=position-1,revision=revision+1 WHERE guild_id=$1 AND project_id=$2 AND position>$3").bind(guild).bind(project).bind(pos).execute(&mut *tx).await.map_err(db)?;
                bump(&mut tx, guild, actor_id, project, key).await?;
                json!(null)
            }
            Command::Reorder {
                project,
                item_ids,
                revision,
            } => {
                editable_project(&mut tx, guild, project, Some(revision)).await?;
                if item_ids.len() > 1000 {
                    return Err(Error::Invalid);
                }
                let stored:Vec<Uuid>=sqlx::query_scalar("SELECT item_id FROM community_clips.project_items WHERE guild_id=$1 AND project_id=$2 ORDER BY item_id").bind(guild).bind(project).fetch_all(&mut *tx).await.map_err(db)?;
                let mut sorted = item_ids.clone();
                sorted.sort_unstable();
                if sorted != stored {
                    return Err(Error::Invalid);
                }
                sqlx::query("SET CONSTRAINTS community_clips.project_items_guild_id_project_id_position_key DEFERRED").execute(&mut *tx).await.map_err(db)?;
                sqlx::query("UPDATE community_clips.project_items i SET position=a.pos::int,revision=i.revision+1 FROM unnest($3::uuid[]) WITH ORDINALITY a(id,pos) WHERE i.guild_id=$1 AND i.project_id=$2 AND i.item_id=a.id AND i.position<>a.pos").bind(guild).bind(project).bind(item_ids).execute(&mut *tx).await.map_err(db)?;
                bump(&mut tx, guild, actor_id, project, key).await?;
                project_json(&mut tx, guild, project).await?
            }
            Command::Clip {
                clip,
                action,
                revision,
            } => {
                let current:i64=sqlx::query_scalar("SELECT revision FROM community_clips.guild_clips WHERE guild_id=$1 AND clip_id=$2").bind(guild).bind(clip).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
                check_revision(revision, current)?;
                let editorial = match action.as_str() {
                    "save" => "saved",
                    "reject" => "rejected",
                    "restore" => "inbox",
                    _ => return Err(Error::Invalid),
                };
                sqlx::query("UPDATE community_clips.guild_clips SET editorial=$3,revision=revision+1 WHERE guild_id=$1 AND clip_id=$2").bind(guild).bind(clip).bind(editorial).execute(&mut *tx).await.map_err(db)?;
                audit(&mut tx, guild, actor_id, clip, &action).await?;
                clip_json(&mut tx, guild, clip).await?
            }
            Command::Annotate {
                clip,
                revision,
                mut tags,
                clip_note,
            } => {
                note(&clip_note)?;
                if tags.len() > 20 {
                    return Err(Error::Invalid);
                }
                for t in &tags {
                    bounded(t, 40)?;
                }
                tags.sort();
                tags.dedup();
                active_revision(&mut tx, guild, clip, revision).await?;
                sqlx::query("UPDATE community_clips.guild_clips SET tags=$3,clip_note=$4,annotation_actor_hash=community_clips.subject_hash($5),revision=revision+1 WHERE guild_id=$1 AND clip_id=$2").bind(guild).bind(clip).bind(tags).bind(clip_note).bind(actor_id).execute(&mut *tx).await.map_err(db)?;
                audit(&mut tx, guild, actor_id, clip, "annotate").await?;
                clip_json(&mut tx, guild, clip).await?
            }
            Command::BulkClip { action, clips } => {
                let state = match action.as_str() {
                    "save" => "saved",
                    "reject" => "rejected",
                    "restore" => "inbox",
                    _ => return Err(Error::Invalid),
                };
                if clips.is_empty() || clips.len() > 100 {
                    return Err(Error::Invalid);
                }
                let mut seen = std::collections::HashSet::new();
                for c in &clips {
                    if !seen.insert(c.clip_id) {
                        return Err(Error::Invalid);
                    }
                    active_revision(&mut tx, guild, c.clip_id, c.revision).await?;
                }
                let mut rows = Vec::new();
                for c in clips {
                    sqlx::query("UPDATE community_clips.guild_clips SET editorial=$3,revision=revision+1 WHERE guild_id=$1 AND clip_id=$2").bind(guild).bind(c.clip_id).bind(state).execute(&mut *tx).await.map_err(db)?;
                    audit(&mut tx, guild, actor_id, c.clip_id, &action).await?;
                    rows.push(clip_json(&mut tx, guild, c.clip_id).await?);
                }
                json!({"items":rows})
            }
            Command::Assign {
                project,
                revision,
                responsible,
            } => {
                editable_project(&mut tx, guild, project, Some(revision)).await?;
                sqlx::query("UPDATE community_clips.projects SET responsible_id=$3,revision=revision+1 WHERE guild_id=$1 AND project_id=$2").bind(guild).bind(project).bind(responsible.as_ref().map(Snowflake::as_str)).execute(&mut *tx).await.map_err(db)?;
                changed(&mut tx, guild, actor_id, project, key).await?;
                project_json(&mut tx, guild, project).await?
            }
            Command::Export { project, revision } => {
                let manifest = manifest(&mut tx, guild, project, revision).await?;
                let id = Uuid::new_v4();
                let result:Value=sqlx::query_scalar("INSERT INTO community_clips.exports(guild_id,export_id,project_id,manifest_hash,revision,expires_at,manifest) VALUES($1,$2,$3,encode(sha256(convert_to($5::jsonb::text,'UTF8')),'hex'),$4,clock_timestamp()+interval '1 hour',$5) RETURNING jsonb_build_object('export_id',export_id,'project_id',project_id,'manifest_hash',manifest_hash,'revision',revision,'expires_at',expires_at)").bind(guild).bind(id).bind(project).bind(as_revision(revision)?).bind(manifest).fetch_one(&mut *tx).await.map_err(db)?;
                emit(&mut tx, guild, key, "export.ready", result.clone()).await?;
                audit(&mut tx, guild, actor_id, id, "export").await?;
                result
            }
            Command::Publish { project, request } => {
                crate::publishing::queue(&mut tx, guild, actor_id, key, project, request).await?
            }
            Command::Vote {
                publication,
                revision,
                places,
                note: body,
            } => {
                if let Some(n) = body.as_deref() {
                    note(n)?;
                }
                if places.is_empty() || places.len() > 3 {
                    return Err(Error::Invalid);
                }
                let state:Option<String>=sqlx::query_scalar("SELECT state FROM community_clips.publications WHERE guild_id=$1 AND publication_id=$2").bind(guild).bind(publication).fetch_optional(&mut *tx).await.map_err(db)?;
                if state.ok_or(Error::NotFound)? != "public" {
                    return Err(Error::Rights);
                }
                let mut ids = std::collections::HashSet::new();
                let mut positions = std::collections::HashSet::new();
                for p in &places {
                    if !(1..=3).contains(&p.position)
                        || !ids.insert(p.clip_id)
                        || !positions.insert(p.position)
                    {
                        return Err(Error::Invalid);
                    }
                    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publication_items WHERE guild_id=$1 AND publication_id=$2 AND clip_id=$3)").bind(guild).bind(publication).bind(p.clip_id).fetch_one(&mut *tx).await.map_err(db)?;
                    if !allowed {
                        return Err(Error::Invalid);
                    }
                }
                let current:Option<i64>=sqlx::query_scalar("SELECT revision FROM community_clips.vote_results WHERE guild_id=$1 AND publication_id=$2").bind(guild).bind(publication).fetch_optional(&mut *tx).await.map_err(db)?;
                check_revision(revision, current.unwrap_or(0))?;
                let out:Value=sqlx::query_scalar("INSERT INTO community_clips.vote_results(guild_id,publication_id,places,note) VALUES($1,$2,$3,$4) ON CONFLICT(guild_id,publication_id) DO UPDATE SET places=excluded.places,note=excluded.note,revision=community_clips.vote_results.revision+1 RETURNING to_jsonb(community_clips.vote_results)").bind(guild).bind(publication).bind(serde_json::to_value(places).map_err(|_|Error::Invalid)?).bind(body).fetch_one(&mut *tx).await.map_err(db)?;
                audit(&mut tx, guild, actor_id, publication, "vote_results").await?;
                out
            }
        };
        let receipt = if minimize_receipt {
            json!({"project_id":result.get("project_id"),"clip_id":result.get("clip_id"),"item_id":result.get("item_id")})
        } else {
            result.clone()
        };
        sqlx::query("INSERT INTO community_clips.editorial_receipts VALUES($1,$2,$3,$4,$5)")
            .bind(guild)
            .bind(actor_id)
            .bind(key)
            .bind(fingerprint)
            .bind(&receipt)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(result)
    }
}
async fn active_revision(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    id: Uuid,
    revision: u64,
) -> Result<(), Error> {
    let row:Option<(i64,bool)>=sqlx::query_as("SELECT c.revision,c.rights='active' AND a.status='active' FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2").bind(guild).bind(id).fetch_optional(&mut **tx).await.map_err(db)?;
    let (rev, active) = row.ok_or(Error::NotFound)?;
    check_revision(revision, rev)?;
    if !active {
        return Err(Error::Rights);
    }
    Ok(())
}
pub(crate) async fn project_json(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
) -> Result<Value, Error> {
    sqlx::query_scalar("SELECT to_jsonb(p)||jsonb_build_object('items',coalesce((SELECT jsonb_agg((to_jsonb(i)-'guild_id'-'project_id')||jsonb_build_object('note',CASE WHEN c.rights='active' AND a.status='active' THEN i.note ELSE '' END) ORDER BY i.position) FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=p.guild_id AND i.project_id=p.project_id),'[]'::jsonb)) FROM community_clips.projects p WHERE guild_id=$1 AND project_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
async fn clip_json(tx: &mut Transaction<'_, Postgres>, g: &str, id: Uuid) -> Result<Value, Error> {
    sqlx::query_scalar("SELECT jsonb_build_object('clip_id',c.clip_id,'guild_id',c.guild_id,'source_id',CASE WHEN c.rights='active' AND g.status='active' THEN c.source_id ELSE NULL END,'grant_id',CASE WHEN c.rights='active' AND g.status='active' THEN c.grant_id ELSE NULL END,'credit',CASE WHEN c.rights='active' AND g.status='active' THEN c.credit_snapshot ELSE NULL END,'rights',CASE WHEN c.rights='active' AND g.status<>'active' THEN 'revoked' ELSE c.rights END,'editorial',c.editorial,'asset',c.asset,'revision',c.revision,'provider',CASE WHEN c.rights='active' AND g.status='active' THEN c.provider ELSE NULL END,'creator_id',CASE WHEN c.rights='active' AND g.status='active' THEN g.creator_id ELSE NULL END,'tags',CASE WHEN c.rights='active' AND g.status='active' THEN to_jsonb(c.tags) ELSE '[]'::jsonb END,'clip_note',CASE WHEN c.rights='active' AND g.status='active' THEN c.clip_note ELSE NULL END,'project_uses',CASE WHEN c.rights='active' AND g.status='active' THEN (SELECT count(DISTINCT i.project_id) FROM community_clips.project_items i WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND i.included) ELSE 0 END,'public_uses',CASE WHEN c.rights='active' AND g.status='active' THEN (SELECT count(*) FROM community_clips.publication_items i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND p.state='public') ELSE 0 END,'source',CASE WHEN c.rights='active' AND g.status='active' THEN jsonb_build_object('title',s.title,'created_at',s.created_at,'duration_ms',s.duration_ms,'width',s.width,'height',s.height) ELSE NULL END) FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE c.guild_id=$1 AND c.clip_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
async fn item_json(tx: &mut Transaction<'_, Postgres>, g: &str, id: Uuid) -> Result<Value, Error> {
    sqlx::query_scalar("SELECT (to_jsonb(i)-'guild_id'-'project_id')||jsonb_build_object('note',CASE WHEN c.rights='active' AND a.status='active' THEN i.note ELSE '' END) FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.item_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
pub(crate) async fn publication_json(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
) -> Result<Value, Error> {
    sqlx::query_scalar("SELECT to_jsonb(p)-'idempotency_key'-'lease_generation' FROM community_clips.publications p WHERE guild_id=$1 AND publication_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
async fn editable_project(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    revision: Option<u64>,
) -> Result<String, Error> {
    let row = sqlx::query(
        "SELECT state,revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    if let Some(n) = revision {
        check_revision(n, row.try_get("revision").map_err(db)?)?;
    }
    let state: String = row.try_get("state").map_err(db)?;
    if matches!(state.as_str(), "publishing" | "published") {
        return Err(Error::Rights);
    }
    Ok(state)
}
async fn item_revision(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
) -> Result<(Uuid, i64), Error> {
    sqlx::query_as("SELECT project_id,revision FROM community_clips.project_items WHERE guild_id=$1 AND item_id=$2").bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
async fn bump(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    a: &str,
    id: Uuid,
    req: &str,
) -> Result<(), Error> {
    sqlx::query("UPDATE community_clips.projects SET revision=revision+1 WHERE guild_id=$1 AND project_id=$2").bind(g).bind(id).execute(&mut **tx).await.map_err(db)?;
    changed(tx, g, a, id, req).await
}
async fn changed(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    a: &str,
    id: Uuid,
    req: &str,
) -> Result<(), Error> {
    let rev: i64 = sqlx::query_scalar(
        "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g)
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    emit(
        tx,
        g,
        req,
        "project.changed",
        json!({"project_id":id,"revision":rev}),
    )
    .await?;
    audit(tx, g, a, id, "project.changed").await
}
pub(crate) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    a: &str,
    id: Uuid,
    action: &str,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id) VALUES($1,$2,$3,$4,$5)").bind(g).bind(Uuid::new_v4()).bind(a).bind(action).bind(id).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}
pub(crate) async fn emit(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    req: &str,
    kind: &str,
    payload: Value,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES($1,$2,$3,$4,$5)").bind(g).bind(Uuid::new_v4()).bind(req).bind(kind).bind(payload).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}
pub(crate) async fn manifest(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    rev: u64,
) -> Result<Value, Error> {
    let current: i64 = sqlx::query_scalar(
        "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
    )
    .bind(g)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    check_revision(rev, current)?;
    let result: Option<Value> =
        sqlx::query_scalar("SELECT community_clips.project_manifest($1,$2,$3)")
            .bind(g)
            .bind(id)
            .bind(as_revision(rev)?)
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
    result.ok_or(Error::Rights)
}
