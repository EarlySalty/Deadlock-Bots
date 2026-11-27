//! Domain-specific privacy handlers: not generic DELETE of tenant configuration
//! or immutable audit. SQL erasure and projected self-export share this contract.
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};

struct Field {
    relation: &'static str,
    column: &'static str,
    projection: &'static str,
    raw_owner: bool,
}
const FIELDS: &[Field] = &[
    Field {
        relation: "community_clips.audit",
        column: "actor_id",
        projection: "SELECT jsonb_build_object('guild_id',guild_id,'audit_id',audit_id,'action',action,'occurred_at',occurred_at) FROM community_clips.audit WHERE actor_id=$1",
        raw_owner: false,
    },
    Field {
        relation: "community_clips.editorial_receipts",
        column: "actor_id",
        projection: "SELECT jsonb_build_object('guild_id',guild_id,'idempotency_key',idempotency_key) FROM community_clips.editorial_receipts WHERE actor_id=$1",
        raw_owner: false,
    },
    Field {
        relation: "community_clips.guild_settings",
        column: "owner_id",
        projection: "SELECT jsonb_build_object('guild_id',guild_id,'enabled',enabled,'revision',revision) FROM community_clips.guild_settings WHERE owner_id=$1",
        raw_owner: true,
    },
    Field {
        relation: "community_clips.projects",
        column: "responsible_id",
        projection: "SELECT jsonb_build_object('guild_id',guild_id,'project_id',project_id,'revision',revision) FROM community_clips.projects WHERE responsible_id=$1",
        raw_owner: true,
    },
];
#[cfg(test)]
pub fn handled_columns() -> impl Iterator<Item = (&'static str, &'static str)> {
    FIELDS.iter().map(|f| (f.relation, f.column))
}
pub async fn erase(
    tx: &mut Transaction<'_, Postgres>,
    subjects: &[String],
) -> Result<i64, sqlx::Error> {
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname='community_clips')",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !available {
        return Ok(0);
    }
    let mut count = 0i64;
    for subject in subjects {
        let n: i64 = sqlx::query_scalar("SELECT community_clips.erase_identity($1)")
            .bind(subject)
            .fetch_one(&mut **tx)
            .await?;
        // Both projections have independent erasure dispositions. No key is
        // needed to preserve the safety fence during an erasure request.
        dl_community_clips::rights::evidence::mark_erased(tx, subject)
            .await
            .map_err(|_| sqlx::Error::Protocol("grant evidence erasure failed".into()))?;
        dl_community_clips::delta_qa_runtime_keys::erase_voter(tx, subject)
            .await
            .map_err(|_| sqlx::Error::Protocol("voter erasure unavailable".into()))?;
        count = count.saturating_add(n);
    }
    Ok(count)
}
pub async fn export(
    pool: &PgPool,
    discord_id: i64,
) -> Result<serde_json::Map<String, Value>, sqlx::Error> {
    let mut out = serde_json::Map::new();
    let mut tx = pool.begin().await?;
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname='community_clips')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !available {
        return Ok(out);
    }
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *tx)
        .await?;
    let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
        .fetch_one(&mut *tx)
        .await?;
    if !ready {
        // Other account domains remain exportable, but this section is
        // explicitly incomplete. Do not disclose stale backup rows.
        out.insert(
            "community_clips.restore_status".into(),
            serde_json::json!({"status":"restore_blocked","complete":false}),
        );
        tx.commit().await?;
        return Ok(out);
    }
    let mut subjects = vec![format!("discord:{discord_id}")];
    let linked: bool =
        sqlx::query_scalar("SELECT to_regclass('core.discord_platform_connections') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
    if linked {
        let ids:Vec<String>=sqlx::query_scalar("SELECT platform_user_id FROM core.discord_platform_connections WHERE discord_id=$1 AND platform='twitch' AND verified").bind(discord_id).fetch_all(&mut *tx).await?;
        subjects.extend(ids.into_iter().map(|id| format!("twitch:{id}")));
    }
    for f in FIELDS {
        let mut rows = Vec::<Value>::new();
        if f.raw_owner {
            rows = sqlx::query_scalar(f.projection)
                .bind(discord_id.to_string())
                .fetch_all(&mut *tx)
                .await?;
        } else {
            for subject in &subjects {
                let mut part: Vec<Value> = sqlx::query_scalar(f.projection)
                    .bind(subject)
                    .fetch_all(&mut *tx)
                    .await?;
                rows.append(&mut part);
            }
        }
        out.insert(format!("{}.{}", f.relation, f.column), Value::Array(rows));
    }
    let mut evidence = Vec::new();
    for subject in &subjects {
        evidence.extend(
            dl_community_clips::rights::evidence::export_subject_in_transaction(&mut tx, subject)
                .await
                .map_err(|_| sqlx::Error::Protocol("grant evidence export unavailable".into()))?,
        );
    }
    out.insert(
        "community_clips.grant_evidence".into(),
        Value::Array(evidence),
    );
    let intents: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('guild_id',guild_id,'operation_id',operation_id,'created_at',created_at,'expires_epoch',expires_epoch,'cancelled_at',cancelled_at,'consumed_at',consumed_at) FROM community_clips.submission_intents WHERE actor_id=ANY($1) OR creator_id=ANY($1)")
        .bind(&subjects).fetch_all(&mut *tx).await?;
    out.insert(
        "community_clips.submission_intents".into(),
        Value::Array(intents),
    );
    tx.commit().await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn studio_privacy_export_erasure_preserves_audit_and_disables_owner() {
        let db = dl_central_db::test_pool().await.unwrap();
        let p = db.pool();
        sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true),('456','99',false)").execute(p).await.unwrap();
        sqlx::query("INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id) VALUES('123',gen_random_uuid(),'discord:42','fixture',gen_random_uuid()),('456',gen_random_uuid(),'discord:99','keep',gen_random_uuid())").execute(p).await.unwrap();
        sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES('123','discord:42','own',decode('01','hex'),'{\"other\":\"private\"}'),('456','discord:99','foreign',decode('02','hex'),'{}')").execute(p).await.unwrap();
        let withheld = super::export(p, 42).await.unwrap();
        assert_eq!(withheld.len(), 1);
        assert_eq!(
            withheld["community_clips.restore_status"]["complete"],
            false
        );
        assert_eq!(
            withheld["community_clips.restore_status"]["status"],
            "restore_blocked"
        );
        // Fresh disposable fixture, not a bound restoration release.
        sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton")
            .execute(p).await.unwrap();
        let x = crate::privacy::export_user_data(p, 42, 1700000000)
            .await
            .unwrap();
        for key in [
            "community_clips.audit.actor_id",
            "community_clips.editorial_receipts.actor_id",
            "community_clips.guild_settings.owner_id",
        ] {
            assert_eq!(x["tables"][key].as_array().unwrap().len(), 1, "{key}");
        }
        assert!(!x["tables"]["community_clips.editorial_receipts.actor_id"]
            .to_string()
            .contains("private"));
        assert!(sqlx::query(
            "UPDATE community_clips.audit SET action='tampered' WHERE actor_id='discord:42'"
        )
        .execute(p)
        .await
        .is_err());
        crate::privacy::delete_user_data(p, 42, "fixture".into(), 1700000000)
            .await
            .unwrap();
        let actor: String =
            sqlx::query_scalar("SELECT actor_id FROM community_clips.audit WHERE guild_id='123'")
                .fetch_one(p)
                .await
                .unwrap();
        assert_eq!(actor, "system:erased");
        let owner: (String, bool) = sqlx::query_as(
            "SELECT owner_id,enabled FROM community_clips.guild_settings WHERE guild_id='123'",
        )
        .fetch_one(p)
        .await
        .unwrap();
        assert_eq!(owner, ("0".into(), false));
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM community_clips.editorial_receipts WHERE actor_id='discord:42'",
        )
        .fetch_one(p)
        .await
        .unwrap();
        assert_eq!(count, 0);
        assert!(sqlx::query("UPDATE community_clips.guild_settings SET owner_id='42',enabled=true WHERE guild_id='123'").execute(p).await.is_err());
        assert!(sqlx::query(
            "UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id='123'"
        )
        .execute(p)
        .await
        .is_err());
        assert!(sqlx::query("INSERT INTO community_clips.editorial_receipts VALUES('123','discord:42','stale',decode('01','hex'),'{}')").execute(p).await.is_err());
        assert!(
            sqlx::query("DELETE FROM community_clips.audit WHERE guild_id='123'")
                .execute(p)
                .await
                .is_err()
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT actor_id FROM community_clips.audit WHERE guild_id='456'"
            )
            .fetch_one(p)
            .await
            .unwrap(),
            "discord:99"
        );
        let x = crate::privacy::export_user_data(p, 42, 1700000001)
            .await
            .unwrap();
        for key in [
            "community_clips.audit.actor_id",
            "community_clips.editorial_receipts.actor_id",
            "community_clips.guild_settings.owner_id",
        ] {
            assert_eq!(x["tables"][key].as_array().unwrap().len(), 0, "{key}");
        }
    }
}
