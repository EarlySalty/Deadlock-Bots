use std::collections::{BTreeSet, HashMap};

use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::db::{
    column, last_wins, load_desired_model, load_documented_exceptions, load_dynamic_namespaces,
    load_snapshot_model, persist_diff_preview, DiffPreview, BULK_ROWS,
};
use crate::diff::{diff_json, diff_models, DiffChange, FieldDiff, FilterReason, FilteredDiff};
use crate::model::{DiscordId, ObjectKind, TargetKind};
use crate::{i64_to_bitmask, i64_to_id, id_to_i64, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoRevertRule {
    pub whitelist_id: i64,
    pub guild_id: DiscordId,
    pub object_kind: ObjectKind,
    pub object_id: Option<DiscordId>,
    pub target_kind: Option<TargetKind>,
    pub target_id: Option<DiscordId>,
    pub permission_bits: u64,
    pub action: String,
}

#[derive(Debug, Clone)]
pub struct DriftRecord {
    pub preview: DiffPreview,
    pub drift_event_ids: Vec<i64>,
}

pub async fn detect_and_record_drift(
    pool: &PgPool,
    snapshot_id: i64,
    detected_by_user_id: Option<DiscordId>,
) -> Result<DriftRecord> {
    let actual = load_snapshot_model(pool, snapshot_id).await?;
    let desired = load_desired_model(pool, actual.guild_id).await?;
    let (dynamic_namespaces, documented_exceptions) = tokio::join!(
        load_dynamic_namespaces(pool, actual.guild_id),
        load_documented_exceptions(pool, actual.guild_id),
    );
    let dynamic_namespaces = dynamic_namespaces?;
    let documented_exceptions = documented_exceptions?;
    let diff = diff_models(
        &desired,
        &actual,
        &dynamic_namespaces,
        &documented_exceptions,
    )?;
    let preview = persist_diff_preview(pool, Some(snapshot_id), &diff, detected_by_user_id).await?;
    let whitelist = load_auto_revert_whitelist(pool, actual.guild_id).await?;
    let mut events = Vec::new();
    for change in &diff.changes {
        push_change_events(&mut events, change, &whitelist)?;
    }
    for filtered in &diff.filtered {
        push_filtered_events(&mut events, filtered)?;
    }
    let current_fingerprints = events
        .iter()
        .map(|event| event.fingerprint.clone())
        .collect();
    let drift_event_ids = upsert_events(pool, snapshot_id, preview.preview_id, events).await?;
    resolve_missing_events(pool, actual.guild_id, &current_fingerprints).await?;

    Ok(DriftRecord {
        preview,
        drift_event_ids,
    })
}

pub async fn load_auto_revert_whitelist(
    pool: &PgPool,
    guild_id: DiscordId,
) -> Result<Vec<AutoRevertRule>> {
    let rows = sqlx::query(
        "SELECT whitelist_id, guild_id, object_kind, object_id, target_type, target_id,
                permission_bits, action
           FROM server_config.auto_revert_whitelist
          WHERE guild_id = $1 AND active
          ORDER BY whitelist_id",
    )
    .bind(id_to_i64(guild_id)?)
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| {
            let target_type: Option<String> = row.try_get("target_type")?;
            Ok(AutoRevertRule {
                whitelist_id: row.try_get("whitelist_id")?,
                guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
                object_kind: ObjectKind::from_db(
                    row.try_get::<String, _>("object_kind")?.as_str(),
                )?,
                object_id: row.try_get::<Option<i64>, _>("object_id")?.map(i64_to_id),
                target_kind: target_type
                    .as_deref()
                    .map(TargetKind::from_db)
                    .transpose()?,
                target_id: row.try_get::<Option<i64>, _>("target_id")?.map(i64_to_id),
                permission_bits: i64_to_bitmask(row.try_get("permission_bits")?),
                action: row.try_get("action")?,
            })
        })
        .collect()
}

struct DriftEvent {
    guild_id: i64,
    fingerprint: String,
    event_kind: &'static str,
    severity: &'static str,
    object_kind: &'static str,
    object_id: i64,
    action: String,
    diff_json: String,
    filtered_dynamic: bool,
    documented_exception_id: Option<i64>,
    auto_revert_eligible: bool,
}

impl DriftEvent {
    fn new(change: &DiffChange, fingerprint: String) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(change.object.guild_id)?,
            fingerprint,
            event_kind: "drift",
            severity: "warning",
            object_kind: change.object.kind.as_db(),
            object_id: id_to_i64(change.object.object_id)?,
            action: format!("{:?}", change.action).to_lowercase(),
            diff_json: serde_json::to_string(&diff_json(change))?,
            filtered_dynamic: false,
            documented_exception_id: None,
            auto_revert_eligible: false,
        })
    }
}

fn push_change_events(
    events: &mut Vec<DriftEvent>,
    change: &DiffChange,
    whitelist: &[AutoRevertRule],
) -> Result<()> {
    let auto_revert_eligible = whitelist
        .iter()
        .any(|rule| rule_matches_change(rule, change));
    let severity = if auto_revert_eligible {
        "critical"
    } else {
        "warning"
    };
    for fingerprint in change_fingerprints(change) {
        events.push(DriftEvent {
            severity,
            auto_revert_eligible,
            ..DriftEvent::new(change, fingerprint)?
        });
    }
    Ok(())
}

fn push_filtered_events(events: &mut Vec<DriftEvent>, filtered: &FilteredDiff) -> Result<()> {
    let (event_kind, documented_exception_id, filtered_dynamic) = match &filtered.reason {
        FilterReason::DynamicNamespace { .. } => ("filtered_dynamic", None, true),
        FilterReason::DocumentedException { exception_id, .. } => {
            ("documented_exception", *exception_id, false)
        }
    };
    for fingerprint in change_fingerprints(&filtered.change) {
        events.push(DriftEvent {
            event_kind,
            severity: "info",
            filtered_dynamic,
            documented_exception_id,
            ..DriftEvent::new(&filtered.change, fingerprint)?
        });
    }
    Ok(())
}

type EventKey = (i64, String);

async fn upsert_events(
    pool: &PgPool,
    snapshot_id: i64,
    preview_id: i64,
    events: Vec<DriftEvent>,
) -> Result<Vec<i64>> {
    let keys: Vec<EventKey> = events
        .iter()
        .map(|event| (event.guild_id, event.fingerprint.clone()))
        .collect();
    let events = last_wins(events, |event| (event.guild_id, event.fingerprint.clone()));
    let mut ids: HashMap<EventKey, i64> = HashMap::with_capacity(events.len());
    for events in events.chunks(BULK_ROWS) {
        ids.extend(update_open_events(pool, snapshot_id, preview_id, events).await?);
        let missing: Vec<&DriftEvent> = events
            .iter()
            .filter(|event| !ids.contains_key(&(event.guild_id, event.fingerprint.clone())))
            .collect();
        if !missing.is_empty() {
            ids.extend(insert_events(pool, snapshot_id, preview_id, &missing).await?);
        }
    }
    keys.iter()
        .map(|key| {
            ids.get(key)
                .copied()
                .ok_or_else(|| sqlx::Error::RowNotFound.into())
        })
        .collect()
}

async fn update_open_events(
    pool: &PgPool,
    snapshot_id: i64,
    preview_id: i64,
    events: &[DriftEvent],
) -> Result<Vec<(EventKey, i64)>> {
    let rows = sqlx::query(
        "UPDATE server_config.drift_events drift
            SET snapshot_id = $1,
                preview_id = $2,
                event_kind = input.event_kind,
                severity = input.severity,
                object_kind = input.object_kind,
                object_id = input.object_id,
                action = input.action,
                diff_json = input.diff_json::jsonb,
                filtered_dynamic = input.filtered_dynamic,
                documented_exception_id = input.documented_exception_id,
                auto_revert_eligible = input.auto_revert_eligible,
                status = 'open',
                last_seen_at = now()
           FROM UNNEST($3::bigint[], $4::text[], $5::text[], $6::text[], $7::text[], $8::bigint[],
                       $9::text[], $10::text[], $11::boolean[], $12::bigint[], $13::boolean[])
             AS input(guild_id, fingerprint, event_kind, severity, object_kind, object_id,
                      action, diff_json, filtered_dynamic, documented_exception_id,
                      auto_revert_eligible)
          WHERE drift.guild_id = input.guild_id
            AND drift.fingerprint = input.fingerprint
            AND drift.resolved_at IS NULL
          RETURNING drift.guild_id, drift.fingerprint, drift.drift_event_id",
    )
    .bind(snapshot_id)
    .bind(preview_id)
    .bind(column(events, |event| event.guild_id))
    .bind(column(events, |event| event.fingerprint.as_str()))
    .bind(column(events, |event| event.event_kind))
    .bind(column(events, |event| event.severity))
    .bind(column(events, |event| event.object_kind))
    .bind(column(events, |event| event.object_id))
    .bind(column(events, |event| event.action.as_str()))
    .bind(column(events, |event| event.diff_json.as_str()))
    .bind(column(events, |event| event.filtered_dynamic))
    .bind(column(events, |event| event.documented_exception_id))
    .bind(column(events, |event| event.auto_revert_eligible))
    .fetch_all(pool)
    .await?;
    rows.iter().map(event_id_from_row).collect()
}

async fn insert_events(
    pool: &PgPool,
    snapshot_id: i64,
    preview_id: i64,
    events: &[&DriftEvent],
) -> Result<Vec<(EventKey, i64)>> {
    let rows = sqlx::query(
        "INSERT INTO server_config.drift_events
         (guild_id, snapshot_id, preview_id, fingerprint, event_kind, severity, object_kind, object_id,
          action, diff_json, filtered_dynamic, documented_exception_id, auto_revert_eligible)
         SELECT guild_id, $1::bigint, $2::bigint, fingerprint, event_kind, severity, object_kind,
                object_id, action, diff_json::jsonb, filtered_dynamic, documented_exception_id,
                auto_revert_eligible
           FROM UNNEST($3::bigint[], $4::text[], $5::text[], $6::text[], $7::text[], $8::bigint[],
                       $9::text[], $10::text[], $11::boolean[], $12::bigint[], $13::boolean[])
             WITH ORDINALITY
             AS input(guild_id, fingerprint, event_kind, severity, object_kind, object_id,
                      action, diff_json, filtered_dynamic, documented_exception_id,
                      auto_revert_eligible, row_order)
          ORDER BY row_order
         RETURNING guild_id, fingerprint, drift_event_id",
    )
    .bind(snapshot_id)
    .bind(preview_id)
    .bind(column(events, |event| event.guild_id))
    .bind(column(events, |event| event.fingerprint.as_str()))
    .bind(column(events, |event| event.event_kind))
    .bind(column(events, |event| event.severity))
    .bind(column(events, |event| event.object_kind))
    .bind(column(events, |event| event.object_id))
    .bind(column(events, |event| event.action.as_str()))
    .bind(column(events, |event| event.diff_json.as_str()))
    .bind(column(events, |event| event.filtered_dynamic))
    .bind(column(events, |event| event.documented_exception_id))
    .bind(column(events, |event| event.auto_revert_eligible))
    .fetch_all(pool)
    .await?;
    rows.iter().map(event_id_from_row).collect()
}

fn event_id_from_row(row: &sqlx::postgres::PgRow) -> Result<(EventKey, i64)> {
    Ok((
        (row.try_get("guild_id")?, row.try_get("fingerprint")?),
        row.try_get("drift_event_id")?,
    ))
}

async fn resolve_missing_events(
    pool: &PgPool,
    guild_id: DiscordId,
    current_fingerprints: &BTreeSet<String>,
) -> Result<()> {
    if current_fingerprints.is_empty() {
        sqlx::query(
            "UPDATE server_config.drift_events
                SET status = 'resolved',
                    resolved_at = now(),
                    last_seen_at = COALESCE(last_seen_at, detected_at)
              WHERE guild_id = $1
                AND resolved_at IS NULL",
        )
        .bind(id_to_i64(guild_id)?)
        .execute(pool)
        .await?;
        return Ok(());
    }

    let fingerprints = current_fingerprints.iter().cloned().collect::<Vec<_>>();
    sqlx::query(
        "UPDATE server_config.drift_events
            SET status = 'resolved',
                resolved_at = now(),
                last_seen_at = COALESCE(last_seen_at, detected_at)
          WHERE guild_id = $1
            AND resolved_at IS NULL
            AND NOT (fingerprint = ANY($2::text[]))",
    )
    .bind(id_to_i64(guild_id)?)
    .bind(fingerprints)
    .execute(pool)
    .await?;
    Ok(())
}

fn change_fingerprints(change: &DiffChange) -> Vec<String> {
    if change.fields.is_empty() {
        return vec![change_fingerprint(
            change,
            format!("{:?}", change.action).to_lowercase().as_str(),
        )];
    }

    change
        .fields
        .iter()
        .map(|field| change_fingerprint(change, field.field.as_str()))
        .collect()
}

fn change_fingerprint(change: &DiffChange, field_name: &str) -> String {
    let target_kind = change
        .object
        .target_kind
        .map(TargetKind::as_db)
        .unwrap_or("-");
    let target_id = change
        .object
        .target_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "-".to_string());
    let message_key = change.object.message_key.as_deref().unwrap_or("-");
    format!(
        "{}:{}:{}:{}:{}:{}",
        change.object.kind.as_db(),
        change.object.object_id,
        target_kind,
        target_id,
        message_key,
        field_name
    )
}

fn rule_matches_change(rule: &AutoRevertRule, change: &DiffChange) -> bool {
    if rule.object_kind != change.object.kind {
        return false;
    }
    if rule
        .object_id
        .is_some_and(|id| id != change.object.object_id)
    {
        return false;
    }
    if rule
        .target_kind
        .is_some_and(|target_kind| Some(target_kind) != change.object.target_kind)
    {
        return false;
    }
    if rule
        .target_id
        .is_some_and(|target_id| Some(target_id) != change.object.target_id)
    {
        return false;
    }

    match change.object.kind {
        ObjectKind::Role => role_permission_added(change, rule.permission_bits),
        ObjectKind::PermissionOverwrite => overwrite_permission_drift(change, rule),
        _ => false,
    }
}

fn role_permission_added(change: &DiffChange, permission_bits: u64) -> bool {
    let Some(field) = field(change, "permissions_bitmask") else {
        return false;
    };
    let desired = value_u64(&field.desired);
    let actual = value_u64(&field.actual);
    (actual & !desired & permission_bits) != 0
}

fn overwrite_permission_drift(change: &DiffChange, rule: &AutoRevertRule) -> bool {
    match rule.action.as_str() {
        "allow_added" => permission_delta(change, "allow_bits", rule.permission_bits, true),
        "deny_removed" => permission_delta(change, "deny_bits", rule.permission_bits, false),
        "permission_added" => {
            permission_delta(change, "allow_bits", rule.permission_bits, true)
                || permission_delta(change, "deny_bits", rule.permission_bits, false)
        }
        _ => false,
    }
}

fn permission_delta(
    change: &DiffChange,
    field_name: &str,
    permission_bits: u64,
    added: bool,
) -> bool {
    let Some(field) = field(change, field_name) else {
        return false;
    };
    let desired = value_u64(&field.desired);
    let actual = value_u64(&field.actual);
    let delta = if added {
        actual & !desired
    } else {
        desired & !actual
    };
    (delta & permission_bits) != 0
}

fn field<'a>(change: &'a DiffChange, name: &str) -> Option<&'a FieldDiff> {
    change.fields.iter().find(|field| field.field == name)
}

fn value_u64(value: &Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
        .unwrap_or(0)
}
