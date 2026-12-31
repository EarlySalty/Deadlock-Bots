//! Invite-Snapshot-Cache für die Beitrittsquellen-Erkennung.
//!
//! Die produzierten Metadaten sind ROH (`join_source_bucket` = personal /
//! bot_invite / public / unknown); die Twitch-/Website-Verfeinerung macht der
//! Writer über `dl_activity::join_source::classify`. Vanity-Nutzungszähler
//! werden NICHT getrackt (serenity liefert keinen) — Vanity-Joins fallen in die
//! Discovery-Heuristik (Bucket `public`), was den Bucket-Count nicht verändert.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serenity::all::{GuildId, Http, InviteCreateEvent, Member};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

#[derive(Clone, Debug, Deserialize, Serialize)]
struct InviteSnap {
    uses: u64,
    url: String,
    inviter_id: Option<u64>,
    inviter_name: String,
    inviter_bot: bool,
    channel_id: Option<u64>,
    channel_name: String,
}

#[derive(Default)]
struct InviteHealthState {
    generation: u64,
    all_invalidated_at: u64,
    guild_invalidated_at: HashMap<u64, u64>,
    current_guilds: HashSet<u64>,
}

#[derive(Default)]
pub struct InviteSnapshotHealth {
    state: RwLock<InviteHealthState>,
}

impl InviteSnapshotHealth {
    pub async fn is_current(&self, guild_id: u64) -> bool {
        self.state.read().await.current_guilds.contains(&guild_id)
    }

    async fn generation(&self) -> u64 {
        self.state.read().await.generation
    }

    async fn mark_current(&self, guild_id: u64, generation: u64) {
        let mut state = self.state.write().await;
        let guild_invalidated_at = state.guild_invalidated_at.get(&guild_id).copied();
        if generation
            >= state
                .all_invalidated_at
                .max(guild_invalidated_at.unwrap_or(0))
        {
            state.current_guilds.insert(guild_id);
        }
    }

    pub(crate) async fn invalidate_all(&self) {
        let mut state = self.state.write().await;
        state.generation = state.generation.wrapping_add(1);
        state.all_invalidated_at = state.generation;
        state.current_guilds.clear();
    }

    pub(crate) async fn invalidate(&self, guild_id: u64) {
        let mut state = self.state.write().await;
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.guild_invalidated_at.insert(guild_id, generation);
        state.current_guilds.remove(&guild_id);
    }

    async fn mark_stale(&self, guild_id: u64) {
        self.state.write().await.current_guilds.remove(&guild_id);
    }
}

#[derive(Debug)]
pub struct InviteJoinError {
    pub metadata: Value,
    pub source: sqlx::Error,
}

/// Pro-Gilde-Cache der Invite-Stände (`code → Snapshot`).
pub struct InviteTracker {
    by_guild: Mutex<HashMap<u64, HashMap<String, InviteSnap>>>,
    join_locks: Mutex<HashMap<u64, Arc<Mutex<()>>>>,
    pool: PgPool,
    health: Arc<InviteSnapshotHealth>,
}

fn should_retry_join_source(has_baseline: bool, kind: &str, reason: Option<&str>) -> bool {
    has_baseline
        && matches!(kind, "server_discovery" | "unknown")
        && reason != Some("ambiguous_invite_delta")
}

fn has_trusted_join_baseline(snapshot_current: bool, has_cached_snapshot: bool) -> bool {
    snapshot_current && has_cached_snapshot
}

fn classify_snapshots(
    meta: &mut Map<String, Value>,
    before_map: Option<&HashMap<String, InviteSnap>>,
    after_map: Option<&HashMap<String, InviteSnap>>,
) -> String {
    let Some(after_map) = after_map else {
        meta.insert(
            "join_source_reason".into(),
            Value::from(if before_map.is_none() {
                "baseline_missing"
            } else {
                "invite_snapshot_unavailable"
            }),
        );
        return "unknown".to_string();
    };
    let Some(before_map) = before_map else {
        meta.insert("join_source_reason".into(), Value::from("baseline_missing"));
        return "unknown".to_string();
    };

    let increases: Vec<_> = after_map
        .iter()
        .filter_map(|(code, snap)| {
            let before = before_map.get(code).map_or(0, |value| value.uses);
            (snap.uses > before).then(|| (code.clone(), snap.uses - before))
        })
        .collect();
    if increases.len() > 1 || increases.first().is_some_and(|(_, delta)| *delta != 1) {
        for key in [
            "invite_code",
            "invite_url",
            "inviter_id",
            "inviter_name",
            "inviter_bot",
            "invite_channel_id",
            "invite_channel_name",
        ] {
            meta.remove(key);
        }
        meta.insert("join_source_bucket".into(), Value::from("unknown"));
        meta.insert("join_source_kind".into(), Value::from("unknown"));
        meta.insert("join_source_label".into(), Value::from("Unbekannt"));
        meta.insert("join_source_confidence".into(), Value::from("low"));
        meta.insert(
            "join_source_reason".into(),
            Value::from("ambiguous_invite_delta"),
        );
        return "unknown".to_string();
    }
    let best = increases.into_iter().next();

    if let Some((code, _)) = best {
        let snap = &after_map[&code];
        meta.insert("invite_code".into(), Value::from(code.clone()));
        meta.insert("invite_url".into(), Value::from(snap.url.clone()));
        if let Some(iid) = snap.inviter_id {
            meta.insert("inviter_id".into(), Value::from(iid));
        }
        meta.insert(
            "inviter_name".into(),
            Value::from(snap.inviter_name.clone()),
        );
        meta.insert("inviter_bot".into(), Value::from(snap.inviter_bot));
        if let Some(cid) = snap.channel_id {
            meta.insert("invite_channel_id".into(), Value::from(cid));
        }
        meta.insert(
            "invite_channel_name".into(),
            Value::from(snap.channel_name.clone()),
        );
        meta.insert("join_source_confidence".into(), Value::from("high"));
        if snap.inviter_bot {
            meta.insert("join_source_bucket".into(), Value::from("bot_invite"));
            meta.insert("join_source_kind".into(), Value::from("bot_invite"));
            meta.insert(
                "join_source_label".into(),
                Value::from(format!("Bot Invite: {}", snap.inviter_name)),
            );
            "bot_invite".to_string()
        } else {
            meta.insert("join_source_bucket".into(), Value::from("personal"));
            meta.insert("join_source_kind".into(), Value::from("invite_link"));
            meta.insert(
                "join_source_label".into(),
                Value::from("Persönliche Einladung"),
            );
            "invite_link".to_string()
        }
    } else {
        meta.insert("join_source_bucket".into(), Value::from("public"));
        meta.insert("join_source_kind".into(), Value::from("server_discovery"));
        meta.insert(
            "join_source_label".into(),
            Value::from("Public: Server entdecken"),
        );
        meta.insert("join_source_confidence".into(), Value::from("medium"));
        "server_discovery".to_string()
    }
}

fn set_unknown_source(meta: &mut Map<String, Value>, reason: &str) {
    for key in [
        "invite_code",
        "invite_url",
        "inviter_id",
        "inviter_name",
        "inviter_bot",
        "invite_channel_id",
        "invite_channel_name",
    ] {
        meta.remove(key);
    }
    meta.insert("join_source_bucket".into(), Value::from("unknown"));
    meta.insert("join_source_kind".into(), Value::from("unknown"));
    meta.insert("join_source_label".into(), Value::from("Unbekannt"));
    meta.insert("join_source_confidence".into(), Value::from("low"));
    meta.insert("join_source_reason".into(), Value::from(reason));
}

impl InviteTracker {
    pub fn new(pool: PgPool) -> Self {
        Self::with_health(pool, Arc::new(InviteSnapshotHealth::default()))
    }

    pub fn with_health(pool: PgPool, health: Arc<InviteSnapshotHealth>) -> Self {
        Self {
            by_guild: Mutex::new(HashMap::new()),
            join_locks: Mutex::new(HashMap::new()),
            pool,
            health,
        }
    }

    async fn lock_guild(&self, guild_id: u64) -> OwnedMutexGuard<()> {
        let lock = {
            self.join_locks
                .lock()
                .await
                .entry(guild_id)
                .or_default()
                .clone()
        };
        lock.lock_owned().await
    }

    async fn fetch(http: &Http, guild_id: u64) -> Option<HashMap<String, InviteSnap>> {
        Self::fetch_with_timeout(
            http,
            guild_id,
            std::time::Duration::from_millis(dl_core::runtime_config::DISCORD_CALL_TIMEOUT_MS),
        )
        .await
    }

    async fn fetch_with_timeout(
        http: &Http,
        guild_id: u64,
        limit: std::time::Duration,
    ) -> Option<HashMap<String, InviteSnap>> {
        let invites = tokio::time::timeout(limit, http.get_guild_invites(GuildId::new(guild_id)))
            .await
            .ok()?
            .ok()?;
        let mut map = HashMap::new();
        for inv in invites {
            map.insert(
                inv.code.to_string(),
                InviteSnap {
                    uses: inv.uses,
                    url: format!("https://discord.gg/{}", inv.code),
                    inviter_id: inv.inviter.as_ref().map(|u| u.id.get()),
                    inviter_name: inv
                        .inviter
                        .as_ref()
                        .map(|u| u.name.to_string())
                        .unwrap_or_default(),
                    inviter_bot: inv.inviter.as_ref().map(|u| u.bot).unwrap_or(false),
                    channel_id: Some(inv.channel.id.get()),
                    channel_name: inv.channel.name.to_string(),
                },
            );
        }
        Some(map)
    }

    async fn load_snapshot_from_db(&self, guild_id: u64) -> Option<HashMap<String, InviteSnap>> {
        let guild_id = i64::try_from(guild_id).ok()?;
        let row = sqlx::query!(
            r#"
            SELECT snapshot_json::text AS "snapshot_json!"
            FROM bot.invite_snapshot_cache
            WHERE guild_id = $1
            "#,
            guild_id,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()?;

        let raw = row?.snapshot_json;
        let value: Value = match serde_json::from_str(&raw) {
            Ok(value) => value,
            Err(_) => return None,
        };
        value
            .get("invites")
            .cloned()
            .and_then(|v| serde_json::from_value::<HashMap<String, InviteSnap>>(v).ok())
    }

    async fn write_snapshot_tx(
        tx: &mut Transaction<'_, Postgres>,
        guild_id: u64,
        snapshot: &HashMap<String, InviteSnap>,
    ) -> Result<(), sqlx::Error> {
        let guild_id =
            i64::try_from(guild_id).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let payload = serde_json::json!({
            "invites": snapshot,
            "vanity": {},
        });
        let payload = serde_json::to_string(&payload)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        sqlx::query(
            "INSERT INTO bot.invite_snapshot_cache (guild_id, snapshot_json, updated_at)
             VALUES ($1, $2::text::jsonb, now())
             ON CONFLICT (guild_id) DO UPDATE SET
               snapshot_json = EXCLUDED.snapshot_json,
               updated_at = EXCLUDED.updated_at",
        )
        .bind(guild_id)
        .bind(payload)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn save_snapshot_to_db(
        &self,
        guild_id: u64,
        snapshot: &HashMap<String, InviteSnap>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        Self::write_snapshot_tx(&mut tx, guild_id, snapshot).await?;
        tx.commit().await
    }

    async fn restore_from_db(&self, guild_id: u64) -> bool {
        let Some(snapshot) = self.load_snapshot_from_db(guild_id).await else {
            return false;
        };
        self.by_guild.lock().await.insert(guild_id, snapshot);
        true
    }

    async fn lock_personal_changes(
        tx: &mut Transaction<'_, Postgres>,
        guild_id: i64,
    ) -> Result<(), sqlx::Error> {
        dl_central_db::platform_connections::lock_twitch_identity(tx).await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('twitch-invites:' || $1::text, 0))",
        )
        .bind(guild_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn reconcile_personal_invites(
        tx: &mut Transaction<'_, Postgres>,
        guild_id: u64,
        snapshot: &HashMap<String, InviteSnap>,
        observed_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), sqlx::Error> {
        let guild_db_id =
            i64::try_from(guild_id).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        // Same transaction-scoped guild lock held across personal code creation
        // and mapping INSERT. A revocation must not pass the not-yet-visible row.
        Self::lock_personal_changes(tx, guild_db_id).await?;
        let present_codes: Vec<String> = snapshot.keys().cloned().collect();
        sqlx::query(
            "UPDATE bot.twitch_personal_invites
             SET revoked_at = clock_timestamp()
             WHERE guild_id = $1 AND revoked_at IS NULL AND created_at <= $3
               AND NOT (invite_code = ANY($2))",
        )
        .bind(guild_db_id)
        .bind(present_codes)
        .bind(observed_at)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn begin_snapshot(
        &self,
        guild_id: u64,
    ) -> Result<(Transaction<'_, Postgres>, u64), sqlx::Error> {
        let guild =
            i64::try_from(guild_id).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let mut tx = self.pool.begin().await?;
        Self::lock_personal_changes(&mut tx, guild).await?;
        Ok((tx, self.health.generation().await))
    }

    #[cfg(test)]
    async fn persist_complete_snapshot(
        &self,
        guild_id: u64,
        snapshot: &HashMap<String, InviteSnap>,
        observed_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), sqlx::Error> {
        let (tx, generation) = self.begin_snapshot(guild_id).await?;
        self.persist_complete_snapshot_tx(tx, generation, guild_id, snapshot, observed_at)
            .await
    }

    async fn persist_complete_snapshot_tx(
        &self,
        mut tx: Transaction<'_, Postgres>,
        generation: u64,
        guild_id: u64,
        snapshot: &HashMap<String, InviteSnap>,
        observed_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), sqlx::Error> {
        self.health.mark_stale(guild_id).await;
        Self::reconcile_personal_invites(&mut tx, guild_id, snapshot, observed_at).await?;
        Self::write_snapshot_tx(&mut tx, guild_id, snapshot).await?;
        tx.commit().await?;
        self.by_guild
            .lock()
            .await
            .insert(guild_id, snapshot.clone());
        self.health.mark_current(guild_id, generation).await;
        Ok(())
    }

    /// Primt den Cache einer Gilde (API-Fetch). Beim Start für alle Gilden.
    pub async fn prime(&self, http: &Http, guild_id: u64) -> Result<bool, sqlx::Error> {
        let _guard = self.lock_guild(guild_id).await;
        let has_cache = self.by_guild.lock().await.contains_key(&guild_id);
        if !has_cache {
            self.restore_from_db(guild_id).await;
        }
        // Serialise the observation itself with create+mapping, not only its UPDATE.
        let (tx, generation) = self.begin_snapshot(guild_id).await?;
        let observed_at = chrono::Utc::now();
        let Some(map) = Self::fetch(http, guild_id).await else {
            self.health.mark_stale(guild_id).await;
            return Ok(false);
        };
        if let Err(error) = self
            .persist_complete_snapshot_tx(tx, generation, guild_id, &map, observed_at)
            .await
        {
            self.health.mark_stale(guild_id).await;
            return Err(error);
        }
        Ok(self.health.is_current(guild_id).await)
    }

    /// Übernimmt einen frisch erstellten Invite in den Cache (uses = 0).
    pub async fn on_invite_create(&self, ev: &InviteCreateEvent) -> Result<(), sqlx::Error> {
        let Some(guild_id) = ev.guild_id else {
            return Ok(());
        };
        let guild_id = guild_id.get();
        let _guard = self.lock_guild(guild_id).await;
        let snap = InviteSnap {
            uses: 0,
            url: format!("https://discord.gg/{}", ev.code),
            inviter_id: ev.inviter.as_ref().map(|u| u.id.get()),
            inviter_name: ev
                .inviter
                .as_ref()
                .map(|u| u.name.to_string())
                .unwrap_or_default(),
            inviter_bot: ev.inviter.as_ref().map(|u| u.bot).unwrap_or(false),
            channel_id: Some(ev.channel_id.get()),
            channel_name: String::new(),
        };
        let mut snapshot = self
            .by_guild
            .lock()
            .await
            .get(&guild_id)
            .cloned()
            .unwrap_or_default();
        snapshot.entry(ev.code.to_string()).or_insert(snap);
        if let Err(error) = self.save_snapshot_to_db(guild_id, &snapshot).await {
            self.health.mark_stale(guild_id).await;
            return Err(error);
        }
        self.by_guild.lock().await.insert(guild_id, snapshot);
        Ok(())
    }

    /// Entfernt einen gelöschten Invite aus dem Cache.
    pub async fn on_invite_delete(&self, guild_id: u64, code: &str) -> Result<(), sqlx::Error> {
        let _guard = self.lock_guild(guild_id).await;
        let guild_db_id =
            i64::try_from(guild_id).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let mut snapshot = self.by_guild.lock().await.get(&guild_id).cloned();
        if let Some(map) = snapshot.as_mut() {
            map.remove(code);
        }
        let result = async {
            let mut tx = self.pool.begin().await?;
            Self::lock_personal_changes(&mut tx, guild_db_id).await?;
            sqlx::query(
                "UPDATE bot.twitch_personal_invites SET revoked_at = clock_timestamp()
                 WHERE guild_id = $1 AND invite_code = $2 AND revoked_at IS NULL",
            )
            .bind(guild_db_id)
            .bind(code)
            .execute(&mut *tx)
            .await?;
            if let Some(map) = snapshot.as_ref() {
                Self::write_snapshot_tx(&mut tx, guild_id, map).await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(error) = result {
            self.health.mark_stale(guild_id).await;
            return Err(error);
        }
        if let Some(map) = snapshot {
            self.by_guild.lock().await.insert(guild_id, map);
        } else {
            self.health.mark_stale(guild_id).await;
        }
        Ok(())
    }

    /// Detektiert die Beitrittsquelle: aktuellen Invite-Stand holen, gegen den
    /// Cache differenzieren und nur nach erfolgreichem DB-Commit übernehmen.
    pub async fn on_join(&self, http: &Http, member: &Member) -> Result<Value, InviteJoinError> {
        let guild_id = member.guild_id.get();
        let _guard = self.lock_guild(guild_id).await;
        let mut meta = Map::new();
        meta.insert(
            "avatar_url".into(),
            member
                .user
                .avatar_url()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        meta.insert("is_pending".into(), Value::from(member.pending));
        meta.insert(
            "discord_joined_at".into(),
            serde_json::json!(member.joined_at.as_ref().map(ToString::to_string)),
        );
        meta.insert("join_source_bucket".into(), Value::from("unknown"));
        meta.insert("join_source_kind".into(), Value::from("unknown"));
        meta.insert("join_source_label".into(), Value::from("Unbekannt"));
        meta.insert("join_source_confidence".into(), Value::from("low"));

        let (tx, generation) = match self.begin_snapshot(guild_id).await {
            Ok(tx) => tx,
            Err(source) => {
                self.health.mark_stale(guild_id).await;
                set_unknown_source(&mut meta, "invite_snapshot_store_failed");
                return Err(InviteJoinError {
                    metadata: Value::Object(meta),
                    source,
                });
            }
        };
        let baseline_current = self.health.is_current(guild_id).await;
        let cached_before = self.by_guild.lock().await.get(&guild_id).cloned();
        let has_baseline = has_trusted_join_baseline(baseline_current, cached_before.is_some());
        let before = has_baseline.then_some(cached_before).flatten();
        let attempts = if has_baseline { 2 } else { 1 };
        let mut latest_after: Option<HashMap<String, InviteSnap>> = None;
        let mut latest_observed_at = chrono::Utc::now();

        for attempt in 0..attempts {
            meta.insert("join_source_bucket".into(), Value::from("unknown"));
            meta.insert("join_source_kind".into(), Value::from("unknown"));
            meta.insert("join_source_label".into(), Value::from("Unbekannt"));
            meta.insert("join_source_confidence".into(), Value::from("low"));
            meta.remove("join_source_reason");

            latest_observed_at = chrono::Utc::now();
            latest_after = Self::fetch(http, guild_id).await;
            let kind = classify_snapshots(&mut meta, before.as_ref(), latest_after.as_ref());
            if !should_retry_join_source(
                has_baseline,
                &kind,
                meta.get("join_source_reason").and_then(Value::as_str),
            ) || attempt + 1 >= attempts
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }

        let Some(after_map) = latest_after else {
            self.health.mark_stale(guild_id).await;
            return Ok(Value::Object(meta));
        };
        if let Err(source) = self
            .persist_complete_snapshot_tx(tx, generation, guild_id, &after_map, latest_observed_at)
            .await
        {
            self.health.mark_stale(guild_id).await;
            set_unknown_source(&mut meta, "invite_snapshot_store_failed");
            return Err(InviteJoinError {
                metadata: Value::Object(meta),
                source,
            });
        }

        if self.health.generation().await != generation {
            set_unknown_source(&mut meta, "invite_snapshot_interrupted");
        }
        Ok(Value::Object(meta))
    }
}

#[cfg(test)]
mod tests {
    include!("invite_tracker_attribution_tests.rs");
    include!("invite_tracker_creation_tests.rs");

    #[cfg(feature = "testing")]
    mod test_database {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../test-support/peer_database.rs"
        ));
    }

    use super::*;

    #[cfg(feature = "testing")]
    async fn invite_db() -> dl_central_db::TestDb {
        test_database::database().await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn snapshot_cache_roundtrip_in_db() {
        let db = invite_db().await;
        let tracker = InviteTracker::new(db.pool().clone());
        let mut snapshot = HashMap::new();
        snapshot.insert(
            "abc".to_string(),
            InviteSnap {
                uses: 7,
                url: "https://discord.gg/abc".to_string(),
                inviter_id: Some(42),
                inviter_name: "Inviter".to_string(),
                inviter_bot: false,
                channel_id: Some(99),
                channel_name: "willkommen".to_string(),
            },
        );

        tracker
            .save_snapshot_to_db(1, &snapshot)
            .await
            .expect("save snapshot");
        let restored = tracker.load_snapshot_from_db(1).await.expect("snapshot");
        assert_eq!(restored.get("abc").map(|snap| snap.uses), Some(7));
        tracker.restore_from_db(1).await;
        assert!(tracker.by_guild.lock().await.contains_key(&1));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn snapshot_cache_missing_guild_returns_none_in_db() {
        let db = invite_db().await;
        let tracker = InviteTracker::new(db.pool().clone());
        let missing_guild_id = 9_876_543_210_u64;

        assert!(tracker
            .load_snapshot_from_db(missing_guild_id)
            .await
            .is_none());
        assert!(!tracker.restore_from_db(missing_guild_id).await);
        assert!(!tracker
            .by_guild
            .lock()
            .await
            .contains_key(&missing_guild_id));

        let mut snapshot = HashMap::new();
        snapshot.insert(
            "negative-path-jsonb".to_string(),
            InviteSnap {
                uses: 1,
                url: "https://discord.gg/negative-path-jsonb".to_string(),
                inviter_id: None,
                inviter_name: String::new(),
                inviter_bot: false,
                channel_id: None,
                channel_name: String::new(),
            },
        );

        tracker
            .save_snapshot_to_db(missing_guild_id, &snapshot)
            .await
            .expect("save snapshot");
        let snapshot_json_type: String = sqlx::query_scalar(
            "SELECT jsonb_typeof(snapshot_json) FROM bot.invite_snapshot_cache WHERE guild_id = $1",
        )
        .bind(i64::try_from(missing_guild_id).expect("test guild id fits bigint"))
        .fetch_one(db.pool())
        .await
        .expect("snapshot_json type");
        assert_eq!(snapshot_json_type, "object");
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn complete_snapshot_revokes_only_older_missing_personal_invites() {
        let db = invite_db().await;
        let pool = db.pool();
        let tracker = InviteTracker::new(pool.clone());
        let guild_id = 9_876_543_211_i64;
        let observed_at = chrono::DateTime::parse_from_rfc3339("2026-01-02T00:00:00Z")
            .expect("snapshot time")
            .with_timezone(&chrono::Utc);
        sqlx::query(
            "INSERT INTO bot.twitch_personal_invites
             (streamer_twitch_user_id, inviter_twitch_user_id, streamer_login, guild_id,
              channel_id, invite_code, invite_url, created_at)
             VALUES
             ('918273645101', '918273645102', 'snapshot', $1, 22, 'missing-old', 'https://discord.gg/missing-old', '2026-01-01T00:00:00Z'),
             ('918273645101', '918273645103', 'snapshot', $1, 22, 'present-code', 'https://discord.gg/present-code', '2026-01-01T00:00:00Z'),
             ('918273645101', '918273645104', 'snapshot', $1, 22, 'missing-new', 'https://discord.gg/missing-new', '2026-01-03T00:00:00Z')",
        )
        .bind(guild_id)
        .execute(pool)
        .await
        .expect("personal invite fixture");

        let snapshot = HashMap::from([("present-code".to_string(), attribution_snapshot(0))]);
        tracker
            .persist_complete_snapshot(guild_id as u64, &snapshot, observed_at)
            .await
            .expect("complete snapshot");
        let statuses: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
            "SELECT invite_code, revoked_at FROM bot.twitch_personal_invites
             WHERE guild_id = $1 ORDER BY invite_code",
        )
        .bind(guild_id)
        .fetch_all(pool)
        .await
        .expect("reconciled invite statuses");
        assert_eq!(statuses.len(), 3);
        assert!(statuses
            .iter()
            .find(|(code, _)| code == "missing-old")
            .expect("missing old invite")
            .1
            .is_some());
        assert!(statuses
            .iter()
            .find(|(code, _)| code == "present-code")
            .expect("present invite")
            .1
            .is_none());
        assert!(statuses
            .iter()
            .find(|(code, _)| code == "missing-new")
            .expect("new invite")
            .1
            .is_none());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn failed_snapshot_does_not_consume_join_delta_before_successful_reprime() {
        let db = invite_db().await;
        let pool = db.pool();
        let tracker = InviteTracker::new(pool.clone());
        let guild_id = 9_876_543_212_i64;
        sqlx::query(
            "INSERT INTO bot.twitch_personal_invites
             (streamer_twitch_user_id, inviter_twitch_user_id, streamer_login, guild_id,
              channel_id, invite_code, invite_url, created_at)
             VALUES
               ('918273645111', '918273645112', 'snapshot-failure', $1, 22, 'used-link', 'https://discord.gg/used-link', '2026-01-01T00:00:00Z'),
               ('918273645111', '918273645113', 'snapshot-failure', $1, 22, 'gone-link', 'https://discord.gg/gone-link', '2026-01-01T00:00:00Z')",
        )
        .bind(guild_id)
        .execute(pool)
        .await
        .expect("personal invite fixtures");
        sqlx::query(&format!(
            "ALTER TABLE bot.invite_snapshot_cache ADD CONSTRAINT reject_snapshot_{guild_id} CHECK (guild_id <> {guild_id})"
        ))
        .execute(pool)
        .await
        .expect("snapshot failure constraint");

        let baseline = HashMap::from([("used-link".to_string(), attribution_snapshot(0))]);
        tracker
            .by_guild
            .lock()
            .await
            .insert(guild_id as u64, baseline);
        tracker
            .health
            .mark_current(guild_id as u64, tracker.health.generation().await)
            .await;
        let after_missed_join = HashMap::from([("used-link".to_string(), attribution_snapshot(1))]);
        assert!(tracker
            .persist_complete_snapshot(guild_id as u64, &after_missed_join, chrono::Utc::now(),)
            .await
            .is_err());

        let gone_link_revoked: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
            "SELECT revoked_at FROM bot.twitch_personal_invites WHERE invite_code = 'gone-link'",
        )
        .fetch_one(pool)
        .await
        .expect("rolled back invite status");
        assert!(gone_link_revoked.is_none());
        assert!(!tracker.health.is_current(guild_id as u64).await);
        assert_eq!(
            tracker.by_guild.lock().await[&(guild_id as u64)]["used-link"].uses,
            0
        );

        let cached_before = tracker
            .by_guild
            .lock()
            .await
            .get(&(guild_id as u64))
            .cloned();
        let has_baseline = has_trusted_join_baseline(
            tracker.health.is_current(guild_id as u64).await,
            cached_before.is_some(),
        );
        let before = has_baseline.then_some(cached_before).flatten();
        let mut metadata = Map::new();
        assert_eq!(
            classify_snapshots(&mut metadata, before.as_ref(), Some(&after_missed_join)),
            "unknown"
        );
        assert_eq!(metadata["join_source_reason"], "baseline_missing");
        assert!(!metadata.contains_key("invite_code"));

        sqlx::query(&format!(
            "ALTER TABLE bot.invite_snapshot_cache DROP CONSTRAINT reject_snapshot_{guild_id}"
        ))
        .execute(pool)
        .await
        .expect("restore snapshot writes");
        tracker
            .persist_complete_snapshot(guild_id as u64, &after_missed_join, chrono::Utc::now())
            .await
            .expect("successful full re-prime");
        assert!(tracker.health.is_current(guild_id as u64).await);

        let cached_before = tracker
            .by_guild
            .lock()
            .await
            .get(&(guild_id as u64))
            .cloned();
        let has_baseline = has_trusted_join_baseline(
            tracker.health.is_current(guild_id as u64).await,
            cached_before.is_some(),
        );
        let before = has_baseline.then_some(cached_before).flatten();
        let after_real_join = HashMap::from([("used-link".to_string(), attribution_snapshot(2))]);
        let mut metadata = Map::new();
        assert_eq!(
            classify_snapshots(&mut metadata, before.as_ref(), Some(&after_real_join)),
            "invite_link"
        );
        assert_eq!(metadata["invite_code"], "used-link");
        assert_eq!(metadata["join_source_bucket"], "personal");
        tracker
            .persist_complete_snapshot(guild_id as u64, &after_real_join, chrono::Utc::now())
            .await
            .expect("later join snapshot");
    }

    #[tokio::test]
    async fn a_snapshot_started_before_a_removal_is_refused_for_that_server_only() {
        let health = InviteSnapshotHealth::default();
        let started = health.generation().await;
        health.invalidate(43).await;
        health.mark_current(43, started).await;
        health.mark_current(42, started).await;
        assert!(!health.is_current(43).await);
        assert!(health.is_current(42).await);
        health.mark_current(43, health.generation().await).await;
        assert!(health.is_current(43).await);
        health.invalidate_all().await;
        health.mark_current(42, started).await;
        assert!(!health.is_current(42).await);
    }

    #[test]
    fn stale_cached_snapshot_is_not_used_as_join_baseline() {
        assert!(has_trusted_join_baseline(true, true));
        assert!(!has_trusted_join_baseline(false, true));
        assert!(!has_trusted_join_baseline(true, false));
        assert!(!has_trusted_join_baseline(false, false));
    }

    #[test]
    fn retry_nur_bei_baseline_und_unbarer_erkennung() {
        assert!(should_retry_join_source(true, "server_discovery", None));
        assert!(should_retry_join_source(
            true,
            "unknown",
            Some("invite_snapshot_unavailable")
        ));
        assert!(!should_retry_join_source(false, "server_discovery", None));
        assert!(!should_retry_join_source(true, "invite_link", None));
        assert!(!should_retry_join_source(
            true,
            "unknown",
            Some("ambiguous_invite_delta")
        ));
    }

    #[tokio::test]
    async fn fetch_returns_none_when_discord_stalls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let http = serenity::http::HttpBuilder::new("fixture-only-not-a-token")
            .proxy(format!("http://{addr}"))
            .ratelimiter_disabled(true)
            .build();
        let limit = std::time::Duration::from_millis(120);
        let guard = std::time::Duration::from_secs(5);
        let result =
            tokio::time::timeout(guard, InviteTracker::fetch_with_timeout(&http, 1, limit))
                .await
                .expect("fetch ended within guard");
        server.abort();
        assert!(result.is_none());
    }
}
