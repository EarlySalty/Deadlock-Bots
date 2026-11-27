//! O4 deadline computation. A policy decision never deletes media by itself;
//! E must recheck the decision revision, shared refs, leases, and safety fence.
use crate::{contract::Error, store::db};
use chrono::{DateTime, Duration, Months, Utc};
use sqlx::{Postgres, Transaction};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataKind {
    UsedOriginal,
    UnpublishedOriginal,
    Zip,
    FinalVideo,
    Project,
    Backup,
    PublishedEvidence,
    UnpublishedEvidence,
    DeletionReceipt,
    DmSuppression,
    ReimportFence,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightsState {
    Valid,
    Revoked,
    Erased,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectState {
    Preparing,
    Editing,
    Review,
    Ready,
    Publishing,
    Draft,
    Published,
    Blocked,
}
#[derive(Debug, Clone)]
pub struct ProjectNeed {
    pub state: ProjectState,
    pub needed: bool,
    pub reviewed_at: DateTime<Utc>,
    pub review_until: DateTime<Utc>,
}
#[derive(Debug, Clone)]
pub struct Hold {
    pub approved_at: DateTime<Utc>,
    pub review_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}
#[derive(Debug, Clone)]
pub struct Facts {
    pub kind: DataKind,
    pub subject_revision: i64,
    pub rights: RightsState,
    /// Actual authoritative event for this datakind, not a last-access time.
    pub anchor: Option<DateTime<Utc>>,
    /// For published evidence, all relevant publications must have ended.
    pub publication_still_public: bool,
    pub active_need: Option<ProjectNeed>,
    pub hold: Option<Hold>,
    pub pending_ack: bool,
    /// Only a verified purpose-specific explicit new consent may clear a
    /// suppression or reimport fence. Membership and generic opt-in are not it.
    pub explicit_purpose_consent: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    RetainUntil,
    RetainPendingAck,
    RetainActiveProject,
    RetainLegalHold,
    RetainFence,
    RetainPublicEvidence,
    Due,
    ReviewRequired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub policy_revision: i64,
    pub subject_revision: i64,
    pub kind: DataKind,
    pub deadline: Option<DateTime<Utc>>,
    pub disposition: Disposition,
}
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    revision: i64,
    project_review_days: i64,
}
impl Policy {
    /// No defaults for the proposed start points or unapproved policy.
    pub async fn load(tx: &mut Transaction<'_, Postgres>) -> Result<Self, Error> {
        let row:Option<(i64,i32)>=sqlx::query_as("SELECT revision,project_review_days FROM community_clips.retention_policies
        WHERE active AND approved_at IS NOT NULL AND unpublished_from_submission AND export_from_creation
          AND final_from_public AND project_from_completion AND backup_from_creation AND receipt_from_full_ack")
          .fetch_optional(&mut **tx).await.map_err(db)?;
        let (revision, review) = row.ok_or(Error::Forbidden)?;
        if revision <= 0 || !(1..=90).contains(&review) {
            return Err(Error::Forbidden);
        }
        Ok(Self {
            revision,
            project_review_days: i64::from(review),
        })
    }
    pub fn decide(&self, f: &Facts, now: DateTime<Utc>) -> Decision {
        let decision = |disposition, deadline| Decision {
            policy_revision: self.revision,
            subject_revision: f.subject_revision,
            kind: f.kind,
            deadline,
            disposition,
        };
        use DataKind::*;
        use Disposition::*;
        if f.subject_revision <= 0 || self.revision <= 0 {
            return decision(ReviewRequired, None);
        }
        if f.pending_ack {
            return decision(RetainPendingAck, None);
        }
        if let Some(h) = &f.hold {
            if h.approved_at > now || h.approved_at >= h.review_at || h.review_at > h.expires_at {
                return decision(ReviewRequired, None);
            }
            if now < h.expires_at {
                return if now >= h.review_at {
                    decision(ReviewRequired, Some(h.review_at))
                } else {
                    decision(RetainLegalHold, Some(h.review_at))
                };
            }
        }
        if matches!(f.kind, DmSuppression | ReimportFence) {
            return decision(
                if f.explicit_purpose_consent {
                    Due
                } else {
                    RetainFence
                },
                None,
            );
        }
        if f.kind == PublishedEvidence && f.publication_still_public {
            return decision(RetainPublicEvidence, None);
        }
        // Rights uncertainty blocks exposure and destructive execution; a
        // known revoke/erase overrides an active-project exception.
        if matches!(
            f.kind,
            UsedOriginal | UnpublishedOriginal | Zip | FinalVideo | Project
        ) {
            match f.rights {
                RightsState::Unknown => return decision(ReviewRequired, None),
                RightsState::Revoked | RightsState::Erased => return decision(Due, Some(now)),
                RightsState::Valid => {}
            }
        }
        let Some(anchor) = f.anchor.filter(|d| *d <= now) else {
            return decision(ReviewRequired, None);
        };
        let deadline = match f.kind {
            UsedOriginal => anchor.checked_add_signed(Duration::days(14)),
            UnpublishedOriginal => anchor.checked_add_signed(Duration::days(90)),
            Zip => anchor.checked_add_signed(Duration::days(7)),
            FinalVideo | Backup => anchor.checked_add_signed(Duration::days(30)),
            Project => anchor.checked_add_signed(Duration::days(180)),
            PublishedEvidence | UnpublishedEvidence | DeletionReceipt => {
                anchor.checked_add_months(Months::new(36))
            }
            DmSuppression | ReimportFence => None,
        };
        let Some(due) = deadline else {
            return decision(ReviewRequired, None);
        };
        if f.kind == UnpublishedOriginal && now >= due {
            if let Some(p) = &f.active_need {
                let active = matches!(
                    p.state,
                    ProjectState::Preparing
                        | ProjectState::Editing
                        | ProjectState::Review
                        | ProjectState::Ready
                        | ProjectState::Publishing
                );
                if active && p.needed {
                    let review_limit = p
                        .reviewed_at
                        .checked_add_signed(Duration::days(self.project_review_days));
                    if p.reviewed_at <= now
                        && p.review_until > now
                        && review_limit.is_some_and(|x| p.review_until <= x)
                    {
                        return decision(RetainActiveProject, Some(p.review_until));
                    }
                    // An overdue review is not another automatic extension.
                    return decision(ReviewRequired, Some(due));
                }
            }
        }
        decision(if now >= due { Due } else { RetainUntil }, Some(due))
    }
}
/// Authoritative original-media facts, evaluated in the caller's current
/// privacy/guild transaction. Return one decision per reference: the physical
/// executor may retire the asset only if ALL references authorize deletion.
pub async fn original_decisions(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    asset: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Decision>, Error> {
    let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    if !ready {
        return Err(Error::Forbidden);
    }
    let policy = Policy::load(tx).await?;
    #[derive(sqlx::FromRow)]
    struct Ref {
        clip_id: uuid::Uuid,
        revision: i64,
        rights: String,
        grant_status: String,
        submitted_at: Option<DateTime<Utc>>,
        public_at: Option<DateTime<Utc>>,
        pending_ack: bool,
    }
    let refs:Vec<Ref>=sqlx::query_as("SELECT c.clip_id,c.revision,c.rights,a.status AS grant_status,c.submitted_at,
      (SELECT max(r.confirmed_at) FROM community_clips.media_public_refs r
       JOIN community_clips.publication_items i USING(guild_id,publication_id)
       WHERE r.guild_id=c.guild_id AND r.asset_ref=$2 AND i.clip_id=c.clip_id) AS public_at,
      EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=c.guild_id AND d.acked_at IS NULL
       AND (d.subject_hash=community_clips.subject_hash(a.creator_id)
       OR ('erased:'||encode(d.subject_hash,'hex'))=a.creator_id
       OR EXISTS(SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=d.guild_id
         AND i.publication_id=d.publication_id AND i.clip_id=c.clip_id))) AS pending_ack
      FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id)
      JOIN community_clips.effective_grants a USING(guild_id,grant_id)
      WHERE c.guild_id=$1 AND (s.blob_ref=$2 OR (s.provider='upload' AND s.source_id=$2) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.consumed_grant=c.grant_id AND w.provider=c.provider AND w.source_id=c.source_id AND w.asset_ref::text=$2 AND w.consumed_at IS NOT NULL)) ORDER BY c.clip_id")
      .bind(guild).bind(asset).fetch_all(&mut **tx).await.map_err(db)?;
    if refs.is_empty() {
        return Err(Error::NotFound);
    }
    let hold:Option<(DateTime<Utc>,DateTime<Utc>,DateTime<Utc>)>=sqlx::query_as("SELECT approved_at,review_at,expires_at
      FROM community_clips.retention_holds WHERE guild_id=$1 AND object_kind='original' AND object_ref=$2")
      .bind(guild).bind(asset).fetch_optional(&mut **tx).await.map_err(db)?;
    let mut decisions = Vec::with_capacity(refs.len());
    for r in refs {
        let need:Option<(String,DateTime<Utc>,DateTime<Utc>)>=sqlx::query_as("SELECT p.state,n.reviewed_at,n.review_until
          FROM community_clips.retention_project_need n JOIN community_clips.projects p USING(guild_id,project_id)
          JOIN community_clips.project_items i USING(guild_id,project_id,clip_id)
          WHERE n.guild_id=$1 AND n.clip_id=$2 AND i.included AND p.revision=n.project_revision
          AND p.state IN ('preparing','editing','review','ready','publishing')
          ORDER BY n.review_until DESC LIMIT 1")
          .bind(guild).bind(r.clip_id).fetch_optional(&mut **tx).await.map_err(db)?;
        let active_need = need.map(|(state, reviewed_at, review_until)| ProjectNeed {
            state: match state.as_str() {
                "preparing" => ProjectState::Preparing,
                "editing" => ProjectState::Editing,
                "review" => ProjectState::Review,
                "ready" => ProjectState::Ready,
                "publishing" => ProjectState::Publishing,
                _ => ProjectState::Blocked,
            },
            needed: true,
            reviewed_at,
            review_until,
        });
        let rights = match (r.rights.as_str(), r.grant_status.as_str()) {
            ("active", "active") => RightsState::Valid,
            ("revoked", _) | (_, "revoked") => RightsState::Revoked,
            _ => RightsState::Unknown,
        };
        let facts = Facts {
            kind: if r.public_at.is_some() {
                DataKind::UsedOriginal
            } else {
                DataKind::UnpublishedOriginal
            },
            subject_revision: r.revision,
            rights,
            anchor: r.public_at.or(r.submitted_at),
            publication_still_public: false,
            active_need,
            hold: hold.map(|(approved_at, review_at, expires_at)| Hold {
                approved_at,
                review_at,
                expires_at,
            }),
            pending_ack: r.pending_ack,
            explicit_purpose_consent: false,
        };
        decisions.push(policy.decide(&facts, now));
    }
    Ok(decisions)
}
/// The exact stored export snapshot, not the mutable current project, is
/// authoritative for ZIP rights. Unknown/missing snapshot facts never delete.
pub async fn export_decision(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    export: uuid::Uuid,
    now: DateTime<Utc>,
) -> Result<Decision, Error> {
    let policy = ready_policy(tx).await?;
    let row: Option<(i64, Option<DateTime<Utc>>, bool, bool)> = sqlx::query_as(
        "SELECT e.revision,e.retention_created_at,e.blocked,
         CASE WHEN jsonb_typeof(e.manifest->'items')='array' THEN
           jsonb_array_length(e.manifest->'items')>0 AND NOT EXISTS(
             SELECT 1 FROM jsonb_array_elements(e.manifest->'items') item
             WHERE NOT EXISTS(SELECT 1 FROM community_clips.guild_clips c
              JOIN community_clips.effective_grants g USING(guild_id,grant_id)
              WHERE c.guild_id=e.guild_id AND c.clip_id::text=item->>'clip_id'
              AND c.grant_id::text=item->>'grant_id' AND c.rights='active'
              AND g.status='active' AND g.revision::text=item->>'grant_revision'))
         ELSE false END
         FROM community_clips.exports e WHERE e.guild_id=$1 AND e.export_id=$2",
    )
    .bind(guild)
    .bind(export)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    let (revision, anchor, blocked, valid) = row.ok_or(Error::NotFound)?;
    let rights = if valid && !blocked {
        RightsState::Valid
    } else {
        RightsState::Unknown
    };
    let hold = hold_for(tx, guild, "zip", &export.to_string()).await?;
    Ok(policy.decide(
        &Facts {
            kind: DataKind::Zip,
            subject_revision: revision,
            rights,
            anchor,
            publication_still_public: false,
            active_need: None,
            hold,
            pending_ack: pending_for_guild(tx, guild).await?,
            explicit_purpose_consent: false,
        },
        now,
    ))
}

/// Conservative per-asset final/thumbnail retention: all uses need a confirmed
/// publication anchor. Missing or unconfirmed use retains, not a guessed date.
pub async fn final_decisions(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    asset: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Decision>, Error> {
    let policy = ready_policy(tx).await?;
    let rows:Vec<(i64,Option<DateTime<Utc>>,bool)>=sqlx::query_as(
       "SELECT u.project_revision,
        (SELECT max(r.confirmed_at) FROM community_clips.media_public_refs r
         JOIN community_clips.publication_intents i USING(guild_id,publication_id)
         WHERE r.guild_id=u.guild_id AND r.asset_ref=u.asset_ref
         AND (i.upload_id=u.upload_id OR i.thumbnail_upload_id=u.upload_id)),
        EXISTS(SELECT 1 FROM community_clips.publication_intents i
          JOIN community_clips.publications p USING(guild_id,publication_id)
          WHERE i.guild_id=u.guild_id AND (i.upload_id=u.upload_id OR i.thumbnail_upload_id=u.upload_id)
          AND p.state IN ('queued','uploading','processing','private','ready_to_publish','uncertain'))
        FROM community_clips.verified_uploads u WHERE u.guild_id=$1 AND u.asset_ref=$2 ORDER BY u.upload_id"
    ).bind(guild).bind(asset).fetch_all(&mut **tx).await.map_err(db)?;
    if rows.is_empty() {
        return Err(Error::NotFound);
    }
    let hold = hold_for(tx, guild, "final", asset).await?;
    let pending = pending_for_guild(tx, guild).await?;
    Ok(rows
        .into_iter()
        .map(|(revision, anchor, inflight)| {
            policy.decide(
                &Facts {
                    kind: DataKind::FinalVideo,
                    subject_revision: revision,
                    rights: if inflight {
                        RightsState::Unknown
                    } else {
                        RightsState::Valid
                    },
                    anchor,
                    publication_still_public: false,
                    active_need: None,
                    hold: hold.clone(),
                    pending_ack: pending,
                    explicit_purpose_consent: false,
                },
                now,
            )
        })
        .collect())
}
async fn ready_policy(tx: &mut Transaction<'_, Postgres>) -> Result<Policy, Error> {
    let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    if !ready {
        return Err(Error::Forbidden);
    }
    Policy::load(tx).await
}
async fn hold_for(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    kind: &str,
    object: &str,
) -> Result<Option<Hold>, Error> {
    let row: Option<(DateTime<Utc>, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT approved_at,review_at,expires_at FROM community_clips.retention_holds
         WHERE guild_id=$1 AND object_kind=$2 AND object_ref=$3",
    )
    .bind(guild)
    .bind(kind)
    .bind(object)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    Ok(row.map(|(approved_at, review_at, expires_at)| Hold {
        approved_at,
        review_at,
        expires_at,
    }))
}
/// When exact subject attribution cannot be proven, hold the whole tenant
/// rather than dropping an object needed by a pending erasure delivery.
async fn pending_for_guild(tx: &mut Transaction<'_, Postgres>, guild: &str) -> Result<bool, Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=$1 AND acked_at IS NULL)")
      .bind(guild).fetch_one(&mut **tx).await.map_err(db)
}

/// Derive the legal-evidence deadline from all actual grant uses. No caller
/// may choose an earlier category, assume a provider takedown, or use an
/// asset retirement timestamp as evidence of clip deletion.
pub async fn evidence_decision(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    kind: DataKind,
    event: uuid::Uuid,
    now: DateTime<Utc>,
) -> Result<Decision, Error> {
    if !matches!(
        kind,
        DataKind::PublishedEvidence | DataKind::UnpublishedEvidence
    ) {
        return Err(Error::Invalid);
    }
    let policy = ready_policy(tx).await?;
    super::evidence::verify_event(tx, guild, event).await?;
    let (grant, revision, status): (uuid::Uuid, i64, String) = sqlx::query_as(
        "SELECT g.grant_id,g.revision,g.status FROM community_clips.grant_events e
         JOIN community_clips.effective_grants g USING(guild_id,grant_id)
         WHERE e.guild_id=$1 AND e.event_id=$2",
    )
    .bind(guild)
    .bind(event)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    let pubs:Vec<(bool,bool,Option<DateTime<Utc>>)>=sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM community_clips.media_public_refs r
                       WHERE (r.guild_id,r.publication_id)=(p.guild_id,p.publication_id)),
                (p.state IN ('queued','uploading','processing','ready_to_publish','uncertain','public') OR p.privacy='public'),
                (SELECT max(o.observed_at) FROM community_clips.retention_observations o
                 WHERE o.guild_id=p.guild_id AND o.object_kind='publication_ended'
                 AND o.object_ref=p.publication_id::text AND o.revision=p.lease_generation
                 AND o.observed_at >= COALESCE((SELECT max(r.confirmed_at) FROM community_clips.media_public_refs r
                 WHERE (r.guild_id,r.publication_id)=(p.guild_id,p.publication_id)),'infinity'::timestamptz))
         FROM community_clips.publications p
         WHERE p.guild_id=$1 AND EXISTS(SELECT 1 FROM community_clips.publication_items i
             WHERE (i.guild_id,i.publication_id)=(p.guild_id,p.publication_id) AND i.grant_id=$2)")
        .bind(guild).bind(grant).fetch_all(&mut **tx).await.map_err(db)?;
    let was_public = pubs.iter().any(|(published, _, _)| *published);
    let uncertain = pubs.iter().any(|(_, inflight, _)| *inflight);
    let actual = if was_public {
        DataKind::PublishedEvidence
    } else {
        DataKind::UnpublishedEvidence
    };
    if actual != kind {
        return Err(Error::Rights);
    }
    let pending = pending_for_guild(tx, guild).await?;
    // Conservative guild-wide hold when exact attribution is unavailable.
    let hold: Option<(DateTime<Utc>, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT approved_at,review_at,expires_at FROM community_clips.retention_holds
         WHERE guild_id=$1 AND object_kind IN ('actor_evidence','creator_evidence')
           AND expires_at>$2 ORDER BY review_at LIMIT 1",
    )
    .bind(guild)
    .bind(now)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    let anchor = if status != "revoked" || uncertain {
        None
    } else if was_public {
        if pubs
            .iter()
            .any(|(published, _, ended)| *published && ended.is_none())
        {
            None
        } else {
            pubs.iter()
                .filter_map(|(published, _, ended)| if *published { *ended } else { None })
                .max()
        }
    } else {
        let clips:Vec<(String,Option<DateTime<Utc>>)>=sqlx::query_as(
            "SELECT c.asset,(SELECT max(o.observed_at) FROM community_clips.retention_observations o
             WHERE o.guild_id=c.guild_id AND o.object_kind='clip_deleted'
             AND o.object_ref=c.clip_id::text AND o.revision=c.revision)
             FROM community_clips.guild_clips c WHERE c.guild_id=$1 AND c.grant_id=$2")
            .bind(guild).bind(grant).fetch_all(&mut **tx).await.map_err(db)?;
        if clips.is_empty()
            || clips
                .iter()
                .any(|(asset, at)| asset != "deleted" || at.is_none())
        {
            None
        } else {
            clips.iter().filter_map(|(_, at)| *at).max()
        }
    };
    Ok(policy.decide(
        &Facts {
            kind,
            subject_revision: revision,
            rights: RightsState::Valid,
            anchor,
            publication_still_public: was_public
                && (uncertain || pubs.iter().any(|(p, _, end)| *p && end.is_none())),
            active_need: None,
            hold: hold.map(|(approved_at, review_at, expires_at)| Hold {
                approved_at,
                review_at,
                expires_at,
            }),
            pending_ack: pending,
            explicit_purpose_consent: false,
        },
        now,
    ))
}

/// Evaluate a persisted object, not caller-supplied rights or timestamps.
/// Callers hold the existing privacy/guild fence throughout evaluation.
/// A decision is not physical deletion authorization: MEDIA rechecks all
/// references and leases; evidence/backup disposition uses its own executor.
pub async fn object_decision(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    kind: DataKind,
    object: uuid::Uuid,
    now: DateTime<Utc>,
) -> Result<Decision, Error> {
    if !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?
    {
        return Err(Error::Forbidden);
    }
    let policy = Policy::load(tx).await?;
    let (name, revision, anchor, rights, pending, still_public) = match kind {
        DataKind::Zip => return export_decision(tx, guild, object, now).await,
        DataKind::FinalVideo => {
            let asset:String=sqlx::query_scalar("SELECT asset_ref FROM community_clips.verified_uploads WHERE guild_id=$1 AND upload_id=$2").bind(guild).bind(object).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
            let all = final_decisions(tx, guild, &asset, now).await?;
            // A single reference cannot authorize shared asset retirement.
            return all
                .iter()
                .find(|d| d.disposition != Disposition::Due)
                .cloned()
                .or_else(|| all.into_iter().max_by_key(|d| d.deadline))
                .ok_or(Error::Rights);
        }
        DataKind::PublishedEvidence | DataKind::UnpublishedEvidence => {
            return evidence_decision(tx, guild, kind, object, now).await;
        }
        DataKind::Project => {
            let (r,state,a): (i64,String,Option<DateTime<Utc>>)=sqlx::query_as("SELECT p.revision,p.state,(SELECT max(o.observed_at) FROM community_clips.retention_observations o WHERE o.guild_id=p.guild_id AND o.object_kind='project_completed' AND o.object_ref=p.project_id::text AND o.revision=p.revision) FROM community_clips.projects p WHERE p.guild_id=$1 AND p.project_id=$2")
                .bind(guild).bind(object).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
            (
                "project",
                r,
                a,
                if state == "published" || state == "blocked" {
                    RightsState::Valid
                } else {
                    RightsState::Unknown
                },
                pending_for_guild(tx, guild).await?,
                false,
            )
        }
        DataKind::Backup | DataKind::DeletionReceipt => {
            let observation = if kind == DataKind::Backup {
                "backup_created"
            } else {
                "deletion_complete"
            };
            let (r,a): (i64,DateTime<Utc>)=sqlx::query_as("SELECT revision,observed_at FROM community_clips.retention_observations WHERE guild_id=$1 AND object_kind=$2 AND object_ref=$3 ORDER BY revision DESC LIMIT 1")
                .bind(guild).bind(observation).bind(object.to_string()).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
            // Backup/receipt deletion also retains while delivery is pending.
            let pending = pending_for_guild(tx, guild).await?;
            (
                if kind == DataKind::Backup {
                    "backup"
                } else {
                    "deletion_receipt"
                },
                r,
                Some(a),
                RightsState::Valid,
                pending,
                false,
            )
        }
        _ => return Err(Error::Invalid),
    };
    let hold:Option<(DateTime<Utc>,DateTime<Utc>,DateTime<Utc>)>=sqlx::query_as("SELECT approved_at,review_at,expires_at FROM community_clips.retention_holds WHERE guild_id=$1 AND object_kind=$2 AND object_ref=$3")
        .bind(guild).bind(name).bind(object.to_string()).fetch_optional(&mut **tx).await.map_err(db)?;
    Ok(policy.decide(
        &Facts {
            kind,
            subject_revision: revision,
            rights,
            anchor,
            publication_still_public: still_public,
            active_need: None,
            hold: hold.map(|(approved_at, review_at, expires_at)| Hold {
                approved_at,
                review_at,
                expires_at,
            }),
            pending_ack: pending,
            explicit_purpose_consent: false,
        },
        now,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2024-02-29T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }
    fn facts(kind: DataKind) -> Facts {
        Facts {
            kind,
            subject_revision: 1,
            rights: RightsState::Valid,
            anchor: Some(at()),
            publication_still_public: false,
            active_need: None,
            hold: None,
            pending_ack: false,
            explicit_purpose_consent: false,
        }
    }
    fn policy() -> Policy {
        Policy {
            revision: 2,
            project_review_days: 7,
        }
    }
    #[test]
    fn exact_deadline_boundaries_and_calendar_years() {
        for (k, days) in [
            (DataKind::UsedOriginal, 14),
            (DataKind::UnpublishedOriginal, 90),
            (DataKind::Zip, 7),
            (DataKind::FinalVideo, 30),
            (DataKind::Backup, 30),
            (DataKind::Project, 180),
        ] {
            let due = at() + Duration::days(days);
            assert_eq!(
                policy()
                    .decide(&facts(k), due - Duration::microseconds(1))
                    .disposition,
                Disposition::RetainUntil
            );
            assert_eq!(
                policy().decide(&facts(k), due).disposition,
                Disposition::Due
            );
        }
        let due = at().checked_add_months(Months::new(36)).unwrap();
        for k in [
            DataKind::PublishedEvidence,
            DataKind::UnpublishedEvidence,
            DataKind::DeletionReceipt,
        ] {
            assert_eq!(policy().decide(&facts(k), due).deadline, Some(due));
        }
        let mut public = facts(DataKind::PublishedEvidence);
        public.publication_still_public = true;
        assert_eq!(
            policy().decide(&public, due).disposition,
            Disposition::RetainPublicEvidence
        );
    }
    #[test]
    fn active_need_hold_revocation_and_pending_ack_precedence() {
        let now = at() + Duration::days(91);
        let mut f = facts(DataKind::UnpublishedOriginal);
        f.active_need = Some(ProjectNeed {
            state: ProjectState::Editing,
            needed: true,
            reviewed_at: now - Duration::days(1),
            review_until: now + Duration::days(1),
        });
        assert_eq!(
            policy().decide(&f, now).disposition,
            Disposition::RetainActiveProject
        );
        f.rights = RightsState::Revoked;
        assert_eq!(policy().decide(&f, now).disposition, Disposition::Due);
        f.pending_ack = true;
        assert_eq!(
            policy().decide(&f, now).disposition,
            Disposition::RetainPendingAck
        );
        f.pending_ack = false;
        f.hold = Some(Hold {
            approved_at: now - Duration::days(1),
            review_at: now + Duration::days(1),
            expires_at: now + Duration::days(2),
        });
        assert_eq!(
            policy().decide(&f, now).disposition,
            Disposition::RetainLegalHold
        );
        f.hold = None;
        f.rights = RightsState::Valid;
        f.active_need.as_mut().unwrap().state = ProjectState::Draft;
        assert_eq!(policy().decide(&f, now).disposition, Disposition::Due);
    }
    #[test]
    fn purpose_fences_do_not_expire_or_inherit_consent() {
        for k in [DataKind::DmSuppression, DataKind::ReimportFence] {
            let mut f = facts(k);
            let now = at() + Duration::days(10000);
            assert_eq!(
                policy().decide(&f, now).disposition,
                Disposition::RetainFence
            );
            f.explicit_purpose_consent = true;
            assert_eq!(policy().decide(&f, now).disposition, Disposition::Due);
        }
    }
}
