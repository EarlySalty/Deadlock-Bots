//! Streamer-Partner-Verknüpfung (vereinfacht) — Scheibe 1: Absicht erfassen.
//!
//! Ersetzt den alten 2-Schritt-Twitch-Autorisierungs-Flow (`step_streamer.py`)
//! durch einen schlanken Weg: `/streamer` verweist auf die Website (dort
//! verbindet der User seinen Twitch-Account) und merkt sich die Discord-ID mit
//! einem 1-Stunden-Fenster. Ein Watcher (Scheibe 2) verknüpft die gemerkte
//! Discord-ID dann mit einem Streamer, der in genau diesem Fenster neu auf der
//! Twitch-Bot-Seite auftaucht — die zeitliche Nähe ist das Korrelationssignal.

use dl_discord::Scope;
use std::collections::{HashMap, HashSet};
use std::num::TryFromIntError;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dl_central_db::lock_user_privacy_and_is_opted_out;
use dl_discord::{
    BridgeInteraction, BridgeReply, CommandSpec, ImmediateDefer, InteractionHandler,
    InteractionRouter,
};
use serde_json::{json, Value};
use sqlx::{PgExecutor, PgPool, Row};

use crate::matcher::{norm_key, similarity};
use crate::twitch::{DiscordProfileLinkOutcome, LinkResolution, LinkResolver, TwitchApiClient};

/// Website, auf der der Streamer seinen Twitch-Account verbindet.
pub const STREAMER_ONBOARDING_URL: &str =
    "https://deutsche-deadlock-community.de/streamer/onboarding/";

/// Korrelationsfenster: so lange nach `/streamer` gilt ein neu auftauchender
/// Streamer als „derselbe" und wird verknüpft (Wunsch: max 1 Stunde).
pub const INTENT_TTL_SECS: i64 = 3600;

/// Poll-Takt des Watchers — deutlich häufiger als der 6-h-Matcher, damit das
/// 1-h-Fenster zuverlässig getroffen wird.
const POLL_INTERVAL: Duration = Duration::from_secs(180);

/// Namens-Ähnlichkeits-Schwelle für die Disambiguierung bei mehreren offenen
/// Absichten (gleicher Boden wie der Matcher).
const FUZZY_FLOOR: f64 = 0.62;

#[derive(Debug, thiserror::Error)]
pub enum StreamerIntentError {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("Discord-ID {value} passt nicht in PostgreSQL BIGINT")]
    DiscordIdOutOfRange { value: u64, source: TryFromIntError },
    #[error("Unix-Zeitstempel ist ausserhalb des chrono-Bereichs: {0}")]
    TimestampOutOfRange(i64),
}

/// Eine offene Verknüpfungs-Absicht.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamerIntent {
    pub discord_id: u64,
    pub discord_name: String,
    pub created_at: i64,
}

/// Store über `streamer_link_intents`.
#[derive(Clone)]
pub struct StreamerIntents {
    pool: PgPool,
    unpersisted_block_until: Arc<AtomicI64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub intents: Vec<StreamerIntent>,
    pub alive: Vec<AliveIntent>,
    pub blocked_until: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AliveIntent {
    pub discord_id: u64,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    after: i64,
    by: i64,
}

impl Window {
    fn allows_time_only(self, blocked_until: i64, alive: &[AliveIntent]) -> bool {
        let mut in_window = alive.iter().filter(|i| i.expires_at >= self.after);
        let first = in_window.next();
        blocked_until < self.after
            && first.is_some_and(|intent| intent.created_at <= self.by)
            && in_window.next().is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentRecord {
    Recorded,
    OptedOut,
}

impl StreamerIntents {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            unpersisted_block_until: Arc::default(),
        }
    }

    /// Prüft, dass die zentrale Migration die Tabelle bereitgestellt hat.
    pub async fn ensure_schema(&self) -> Result<(), StreamerIntentError> {
        sqlx::query!(
            r#"
            SELECT 1 AS "ok!"
            FROM bot.streamer_link_intents
            LIMIT 0
            "#
        )
        .fetch_optional(&self.pool)
        .await?;

        Ok(())
    }

    /// Merkt sich (oder erneuert) die Absicht eines Users, Streamer zu werden.
    /// Ein erneuter `/streamer`-Aufruf frischt das 1-h-Fenster wieder auf.
    pub async fn record_intent(
        &self,
        discord_id: u64,
        discord_name: String,
        now: i64,
    ) -> Result<IntentRecord, StreamerIntentError> {
        let outcome = self.store_intent(discord_id, discord_name, now).await;
        if outcome.is_err() {
            self.block_time_only(now.saturating_add(INTENT_TTL_SECS))
                .await;
        }
        outcome
    }

    async fn block_time_only(&self, until: i64) {
        if let Err(err) = raise_block_marker(&self.pool, until).await {
            tracing::warn!(%err, "Sperre für die Zeit-Zuordnung nur im Speicher gehalten");
            self.unpersisted_block_until
                .fetch_max(until, Ordering::SeqCst);
        }
    }

    async fn has_pending_intent(
        &self,
        discord_id: u64,
        now: i64,
    ) -> Result<bool, StreamerIntentError> {
        let pending = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bot.streamer_link_intents
              WHERE discord_id = $1 AND status = 'pending' AND expires_at >= $2)",
        )
        .bind(discord_id_to_i64(discord_id)?)
        .bind(utc_from_unix_seconds(now)?)
        .fetch_one(&self.pool)
        .await?;
        Ok(pending)
    }

    async fn store_intent(
        &self,
        discord_id: u64,
        discord_name: String,
        now: i64,
    ) -> Result<IntentRecord, StreamerIntentError> {
        let discord_id = discord_id_to_i64(discord_id)?;
        let created_at = utc_from_unix_seconds(now)?;
        let expires_at = expires_at_from(now)?;

        let mut tx = self.pool.begin().await?;
        if lock_user_privacy_and_is_opted_out(&mut tx, discord_id).await? {
            raise_block_marker(&mut *tx, now.saturating_add(INTENT_TTL_SECS)).await?;
            tx.commit().await?;
            return Ok(IntentRecord::OptedOut);
        }

        sqlx::query!(
            r#"
            INSERT INTO bot.streamer_link_intents
                (discord_id, discord_name, created_at, expires_at, status, linked_login)
            VALUES ($1, $2, $3, $4, 'pending', NULL)
            ON CONFLICT (discord_id) DO UPDATE
            SET discord_name = EXCLUDED.discord_name,
                created_at = EXCLUDED.created_at,
                expires_at = EXCLUDED.expires_at,
                status = 'pending',
                linked_login = NULL
            "#,
            discord_id,
            discord_name,
            created_at,
            expires_at,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(IntentRecord::Recorded)
    }

    async fn persist_pending_block(&self) {
        let until = self.unpersisted_block_until.load(Ordering::SeqCst);
        if until == 0 {
            return;
        }
        match raise_block_marker(&self.pool, until).await {
            Ok(()) => {
                let _ = self.unpersisted_block_until.compare_exchange(
                    until,
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
            Err(err) => {
                tracing::warn!(%err, "Sperre für die Zeit-Zuordnung noch nicht gespeichert")
            }
        }
    }

    /// Noch offene Absichten im Fenster (jüngste zuerst — wer gerade `/streamer`
    /// gemacht hat, ist am wahrscheinlichsten der, der gerade autorisiert).
    #[cfg(all(test, feature = "testing"))]
    async fn waiting(&self, now: i64) -> Result<Waiting, StreamerIntentError> {
        self.waiting_since(now, now).await
    }

    async fn waiting_since(&self, now: i64, since: i64) -> Result<Waiting, StreamerIntentError> {
        let rows = sqlx::query(
            "SELECT marker.v, intent.discord_id, intent.discord_name, intent.created_at,
                    intent.expires_at, intent.status
               FROM (SELECT (SELECT v FROM bot.kv_store
                              WHERE ns = 'streamer_intent' AND k = 'unattributable_until') AS v
                    ) AS marker
               LEFT JOIN bot.streamer_link_intents AS intent
                 ON intent.status IN ('pending', 'expired') AND intent.expires_at >= $1
              ORDER BY intent.created_at DESC",
        )
        .bind(utc_from_unix_seconds(since)?)
        .fetch_all(&self.pool)
        .await?;

        let mut blocked_until = self.unpersisted_block_until.load(Ordering::SeqCst);
        let mut intents = Vec::new();
        let mut alive = Vec::new();
        for row in rows {
            if let Some(marker) = row.try_get::<Option<String>, _>("v")? {
                blocked_until = blocked_until.max(marker.parse().unwrap_or(i64::MAX));
            }
            let Some(discord_id) = row.try_get::<Option<i64>, _>("discord_id")? else {
                continue;
            };
            let discord_id =
                u64::try_from(discord_id).map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
            let created_at = row.try_get::<DateTime<Utc>, _>("created_at")?.timestamp();
            let expires_at = row.try_get::<DateTime<Utc>, _>("expires_at")?.timestamp();
            alive.push(AliveIntent {
                discord_id,
                created_at,
                expires_at,
            });
            if row.try_get::<String, _>("status")? == "pending" && expires_at >= now {
                intents.push(StreamerIntent {
                    discord_id,
                    discord_name: row.try_get("discord_name")?,
                    created_at,
                });
            }
        }
        Ok(Waiting {
            intents,
            alive,
            blocked_until,
        })
    }

    async fn mark_linked(&self, discord_id: u64, login: &str) -> Result<(), StreamerIntentError> {
        let discord_id = discord_id_to_i64(discord_id)?;
        let login = login.to_string();
        sqlx::query!(
            r#"
            UPDATE bot.streamer_link_intents
            SET status = 'linked',
                linked_login = $2
            WHERE discord_id = $1
            "#,
            discord_id,
            login,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Schließt abgelaufene Absichten (`pending` → `expired`).
    pub async fn expire_old(&self, now: i64) {
        let Ok(now) = utc_from_unix_seconds(now) else {
            return;
        };

        let _ = sqlx::query!(
            r#"
            UPDATE bot.streamer_link_intents
            SET status = 'expired'
            WHERE status = 'pending'
              AND expires_at < $1
            "#,
            now,
        )
        .execute(&self.pool)
        .await;
    }
}

#[async_trait::async_trait]
impl LinkResolver for StreamerIntents {
    async fn resolve_link(
        &self,
        outcome: &DiscordProfileLinkOutcome,
        discord_user_id: u64,
        login: &str,
        now: i64,
    ) -> LinkResolution {
        match outcome {
            DiscordProfileLinkOutcome::PrivacyUnavailable { .. } => return LinkResolution::NotSent,
            DiscordProfileLinkOutcome::Done => {
                match self.mark_linked(discord_user_id, login).await {
                    Ok(()) => return LinkResolution::Linked,
                    Err(err) => {
                        tracing::warn!(%err, "Verknüpfte Streamer-Absicht nicht abgeschlossen");
                    }
                }
            }
            DiscordProfileLinkOutcome::NotFound
            | DiscordProfileLinkOutcome::Unauthorized
            | DiscordProfileLinkOutcome::Rejected { .. }
            | DiscordProfileLinkOutcome::Unknown { .. }
            | DiscordProfileLinkOutcome::OptedOut => {}
        }
        match self.has_pending_intent(discord_user_id, now).await {
            Ok(false) => return LinkResolution::Untouched,
            Ok(true) => {}
            Err(err) => {
                tracing::warn!(%err, "Streamer-Absicht nicht lesbar, Zeit-Zuordnung gesperrt");
            }
        }
        let until = now.saturating_add(INTENT_TTL_SECS);
        self.block_time_only(until).await;
        LinkResolution::Blocked { until }
    }
}

async fn raise_block_marker<'e>(
    executor: impl PgExecutor<'e>,
    until: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT bot.raise_streamer_intent_marker($1)")
        .bind(until)
        .execute(executor)
        .await?;
    Ok(())
}

fn discord_id_to_i64(discord_id: u64) -> Result<i64, StreamerIntentError> {
    i64::try_from(discord_id).map_err(|source| StreamerIntentError::DiscordIdOutOfRange {
        value: discord_id,
        source,
    })
}

fn utc_from_unix_seconds(value: i64) -> Result<DateTime<Utc>, StreamerIntentError> {
    DateTime::from_timestamp(value, 0).ok_or(StreamerIntentError::TimestampOutOfRange(value))
}

fn expires_at_from(now: i64) -> Result<DateTime<Utc>, StreamerIntentError> {
    let expires = now
        .checked_add(INTENT_TTL_SECS)
        .ok_or(StreamerIntentError::TimestampOutOfRange(now))?;
    utc_from_unix_seconds(expires)
}

struct StreamerHandler {
    intents: StreamerIntents,
}

#[async_trait::async_trait]
impl InteractionHandler for StreamerHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if interaction.command == "streamer" {
            let now = chrono::Utc::now().timestamp();
            let recorded = self
                .intents
                .record_intent(interaction.user_id, interaction.author_name.clone(), now)
                .await
                .inspect_err(
                    |err| tracing::warn!(%err, "Streamer-Intent konnte nicht gespeichert werden"),
                );
            return BridgeReply::ephemeral_text(streamer_reply(recorded.ok()));
        }
        BridgeReply::ephemeral_text("Unbekannte Aktion.")
    }
}

fn streamer_reply(recorded: Option<IntentRecord>) -> String {
    let follow_up = match recorded {
        Some(IntentRecord::Recorded) => {
            "Verbinde dich in der nächsten **Stunde** dort, dann versuchen wir, deinen \
             Discord- und Twitch-Account **automatisch** zu verknüpfen. Ist er danach noch \
             nicht verknüpft, melde dich beim Team."
        }
        Some(IntentRecord::OptedOut) => {
            "Bei dir ist der Datenschutz-Opt-out aktiv, deshalb verknüpfen wir deinen \
             Discord- und Twitch-Account **nicht** automatisch."
        }
        None => {
            "Wir konnten deine Anfrage gerade nicht speichern, deshalb verknüpfen wir nicht \
             automatisch. Versuch `/streamer` später noch einmal."
        }
    };
    format!(
        "🎥 **Streamer-Partner werden**\n\n\
         Verbinde deinen Twitch-Account hier:\n{STREAMER_ONBOARDING_URL}\n\n{follow_up}"
    )
}

/// Registriert die `/streamer`-Slash-Command.
pub fn register(router: &mut InteractionRouter, intents: StreamerIntents) {
    let handler = Arc::new(StreamerHandler { intents });
    router.on_command_with_defer(
        "streamer",
        Scope::HomeOnly,
        CommandSpec {
            definition: json!({
                "name": "streamer",
                "description": "Streamer-Partner werden – verbinde deinen Twitch-Account.",
                "type": 1,
            }),
        },
        ImmediateDefer::Ephemeral,
        handler,
    );
}

/// Ordnet einem neu aufgetauchten Twitch-Login die passende offene Absicht zu.
///
/// Primär über Namens-Ähnlichkeit (entscheidet, wenn mehrere Leute warten); gibt
/// es keinen Namens-Treffer über der Schwelle, greift die reine Zeit-Korrelation
/// nur, wenn GENAU eine Absicht offen ist — bei mehreren wäre eine Zuordnung zu
/// unsicher (→ `None`, der 6-h-Matcher übernimmt später per Namensabgleich).
pub fn correlate(
    login: &str,
    pending: &[StreamerIntent],
    fuzzy_floor: f64,
    time_only_allowed: bool,
) -> Option<u64> {
    let login_key = norm_key(login);
    let best = pending
        .iter()
        .map(|intent| {
            (
                intent.discord_id,
                similarity(&login_key, &norm_key(&intent.discord_name)),
            )
        })
        .filter(|(_, score)| *score >= fuzzy_floor)
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((discord_id, _)) = best {
        return Some(discord_id);
    }
    if time_only_allowed && pending.len() == 1 {
        return Some(pending[0].discord_id);
    }
    None
}

/// Extrahiert die Twitch-Logins aus den `link_candidates`-Einträgen
/// (Feld `twitch_login`, normalisiert wie der Matcher).
fn candidate_logins(candidates: &[Value]) -> Vec<String> {
    candidates
        .iter()
        .filter_map(|entry| entry.get("twitch_login").and_then(Value::as_str))
        .map(|login| login.trim().to_lowercase())
        .filter(|login| !login.is_empty())
        .collect()
}

#[derive(Default)]
struct Watch {
    seen: HashSet<String>,
    deferred: HashMap<String, Window>,
    last_poll: Option<i64>,
}

/// Watcher (Scheibe 2): pollt die Link-Candidates der Twitch-Bot-Seite, erkennt
/// neu auftauchende Streamer und verknüpft sie mit einer offenen `/streamer`-
/// Absicht im 1-h-Fenster. `link-candidates` liefert nur UNverknüpfte Streamer
/// — sobald verknüpft, verschwindet ein Login aus der Liste, also kein Konflikt
/// mit dem 6-h-Matcher.
pub fn spawn_watcher(
    intents: StreamerIntents,
    client: Arc<TwitchApiClient>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Beim ersten Lauf alle bestehenden Candidates als „gesehen" markieren,
        // damit ein Bot-Start keine Alt-Streamer fälschlich als „neu" verknüpft.
        let mut watch = Watch::default();
        loop {
            let now = chrono::Utc::now().timestamp();
            intents.expire_old(now).await;

            match client.link_candidates().await {
                Ok(candidates) => {
                    let logins = candidate_logins(&candidates);
                    link_new_streamers(&intents, &client, logins, &mut watch, now).await;
                }
                Err(err) => {
                    tracing::warn!(%err, "link-candidates-Abruf fehlgeschlagen");
                    intents.persist_pending_block().await;
                }
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
}

async fn link_new_streamers(
    intents: &StreamerIntents,
    client: &TwitchApiClient,
    logins: Vec<String>,
    watch: &mut Watch,
    now: i64,
) {
    let Some(after) = watch.last_poll.replace(now) else {
        watch.seen.extend(logins);
        return;
    };
    intents.persist_pending_block().await;
    let unseen: Vec<(String, Window)> = logins
        .into_iter()
        .filter(|login| !watch.seen.contains(login))
        .map(|login| {
            let first_sight = Window { after, by: now };
            let window = watch.deferred.get(&login).copied().unwrap_or(first_sight);
            (login, window)
        })
        .collect();
    let since = unseen
        .iter()
        .map(|(_, window)| window.after)
        .fold(now, i64::min);
    let waiting = match intents.waiting_since(now, since).await {
        Ok(waiting) => waiting,
        Err(err) => {
            tracing::warn!(%err, "Offene Streamer-Absichten nicht lesbar, keine Verknüpfung");
            watch.deferred.extend(unseen);
            return;
        }
    };
    let mut pending = waiting.intents;
    let mut alive = waiting.alive;
    let mut blocked_until = waiting.blocked_until;
    for (login, window) in unseen {
        if !watch.seen.insert(login.clone()) {
            continue;
        }
        watch.deferred.remove(&login);
        if pending.is_empty() {
            continue;
        }
        let time_only_allowed = window.allows_time_only(blocked_until, &alive);
        let Some(discord_id) = correlate(&login, &pending, FUZZY_FLOOR, time_only_allowed) else {
            continue;
        };
        let name = pending
            .iter()
            .find(|i| i.discord_id == discord_id)
            .map(|i| i.discord_name.clone())
            .unwrap_or_default();
        let (outcome, resolution) = client
            .link_discord_profile_checked(&intents.pool, intents, &login, discord_id, &name, now)
            .await;
        match resolution {
            LinkResolution::Linked => {
                pending.retain(|i| i.discord_id != discord_id);
                alive.retain(|i| i.discord_id != discord_id);
                tracing::info!(
                    login = %login,
                    discord_id,
                    "Streamer-Absicht automatisch verknüpft"
                );
            }
            LinkResolution::Blocked { until } => {
                blocked_until = blocked_until.max(until);
                tracing::warn!(
                    ?outcome, login = %login,
                    "Streamer-Verknüpfung nicht bestätigt, Zeit-Zuordnung gesperrt"
                );
            }
            LinkResolution::Untouched => {
                tracing::warn!(
                    ?outcome, login = %login,
                    "Streamer-Verknüpfung nicht bestätigt, keine offene Absicht mehr"
                );
            }
            LinkResolution::NotSent => {
                tracing::warn!(
                    ?outcome, login = %login,
                    "Streamer-Verknüpfung verschoben"
                );
                watch.seen.remove(&login);
                watch.deferred.insert(login, window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn streamer_command_defers_and_makes_no_promise_after_failed_write() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/none")
            .expect("lazy pool");
        let mut router = InteractionRouter::new();
        register(&mut router, StreamerIntents::new(pool));
        assert_eq!(
            router.command_immediate_defer("streamer"),
            ImmediateDefer::Ephemeral
        );
        let reply = router
            .resolve_command("streamer")
            .expect("handler")
            .handle(BridgeInteraction {
                command: "streamer".into(),
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(reply.ephemeral);
        assert_eq!(reply.content, Some(streamer_reply(None)));
    }
    #[cfg(feature = "testing")]
    use crate::matcher::tests::{matcher_with_intents, member, put_pending, submit_of};

    #[cfg(feature = "testing")]
    async fn mk() -> Result<(dl_central_db::TestDb, StreamerIntents), Box<dyn std::error::Error>> {
        let db = dl_central_db::testing::test_pool().await?;
        let intents = StreamerIntents::new(db.pool().clone());
        intents.ensure_schema().await.expect("schema");
        Ok((db, intents))
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn record_und_pending() -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "Alice".into(), now).await?;
        let pending = store.waiting(now).await?.intents;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].discord_id, 42);
        assert_eq!(pending[0].discord_name, "Alice");
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn abgelaufene_fallen_aus_dem_fenster() -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let now = 1_000_000_000;
        store.record_intent(7, "Bob".into(), now).await?;
        // 1 Sekunde nach Ablauf des 1-h-Fensters.
        let later = now + INTENT_TTL_SECS + 1;
        assert!(store.waiting(later).await?.intents.is_empty());
        store.expire_old(later).await;
        // Auch nach expire_old bleibt sie draußen (jetzt status='expired').
        assert!(store.waiting(now).await?.intents.is_empty());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn mark_linked_entfernt_aus_pending() -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let now = 1_000_000_000;
        store.record_intent(5, "Cara".into(), now).await?;
        store.mark_linked(5, "cara_ttv").await?;
        assert!(store.waiting(now).await?.intents.is_empty());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn erneuter_aufruf_frischt_fenster_auf() -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let first = 1_000_000_000;
        store.record_intent(9, "Dee".into(), first).await?;
        // Kurz vor Ablauf erneut /streamer → Fenster startet neu.
        let again = first + INTENT_TTL_SECS - 10;
        store.record_intent(9, "Dee".into(), again).await?;
        // Zu einem Zeitpunkt, der nur dank Auffrischung noch im Fenster liegt.
        let check = first + INTENT_TTL_SECS + 100;
        let pending = store.waiting(check).await?.intents;
        assert_eq!(
            pending.len(),
            1,
            "Fenster wurde durch den 2. Aufruf erneuert"
        );
        assert_eq!(pending[0].created_at, again);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn zu_grosse_discord_id_schreibt_keine_absicht() -> Result<(), Box<dyn std::error::Error>>
    {
        let (db, store) = mk().await?;
        let too_large = i64::MAX as u64 + 1;

        let err = store
            .record_intent(too_large, "Overflow".into(), 1_000_000_000)
            .await
            .expect_err("discord id above PG BIGINT must fail");

        assert!(matches!(
            err,
            StreamerIntentError::DiscordIdOutOfRange { value, .. } if value == too_large
        ));
        let row = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "count!"
            FROM bot.streamer_link_intents
            "#
        )
        .fetch_one(db.pool())
        .await?;
        assert_eq!(row.count, 0);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn pg_constraint_rejects_missing_discord_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let (db, _store) = mk().await?;
        let now = utc_from_unix_seconds(1_000_000_000)?;
        let expires_at = expires_at_from(1_000_000_000)?;

        let err = sqlx::query!(
            r#"
            INSERT INTO bot.streamer_link_intents
                (discord_id, discord_name, created_at, expires_at)
            VALUES ($1, $2, $3, $4)
            "#,
            1_i64,
            Option::<&str>::None,
            now,
            expires_at,
        )
        .execute(db.pool())
        .await
        .expect_err("discord_name NOT NULL constraint must reject NULL");

        let code = err.as_database_error().and_then(|db_err| db_err.code());
        assert_eq!(code.as_deref(), Some("23502"));
        Ok(())
    }

    #[cfg(feature = "testing")]
    type Posted = Arc<std::sync::Mutex<Vec<String>>>;

    #[cfg(feature = "testing")]
    async fn twitch_mock() -> Result<(Arc<TwitchApiClient>, Posted), Box<dyn std::error::Error>> {
        twitch_mock_answering(Some((200, r#"{"ok":true}"#))).await
    }

    #[cfg(feature = "testing")]
    async fn twitch_mock_answering(
        answer: Option<(u16, &'static str)>,
    ) -> Result<(Arc<TwitchApiClient>, Posted), Box<dyn std::error::Error>> {
        let posted = Posted::default();
        let sink = posted.clone();
        let app = axum::Router::new().route(
            "/internal/twitch/v1/streamers/{login}/discord-profile",
            axum::routing::post(move |body: axum::Json<Value>| {
                let sink = sink.clone();
                async move {
                    if let Ok(mut sent) = sink.lock() {
                        let id = body.0["discord_user_id"].as_str().unwrap_or_default();
                        sent.push(id.to_string());
                    }
                    let Some((status, text)) = answer else {
                        return std::future::pending().await;
                    };
                    let status = axum::http::StatusCode::from_u16(status)
                        .unwrap_or(axum::http::StatusCode::IM_A_TEAPOT);
                    (status, text)
                }
            }),
        );
        let app = app.route(
            "/internal/twitch/v1/streamers/link-candidates",
            axum::routing::get(|| async {
                axum::Json(json!({ "entries": [{ "twitch_login": "cara" }] }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client =
            TwitchApiClient::new(format!("http://{address}"), "tok", Duration::from_secs(5));
        Ok((client, posted))
    }

    #[cfg(feature = "testing")]
    fn sent(posted: &Posted) -> Vec<String> {
        posted.lock().map(|sent| sent.clone()).unwrap_or_default()
    }

    #[cfg(feature = "testing")]
    async fn run_watch(
        store: &StreamerIntents,
        client: &TwitchApiClient,
        login: &str,
        watch: &mut Watch,
        now: i64,
    ) {
        link_new_streamers(store, client, vec![login.to_string()], watch, now).await;
    }

    #[cfg(feature = "testing")]
    async fn run_step(store: &StreamerIntents, client: &TwitchApiClient, login: &str, now: i64) {
        run_watch(store, client, login, &mut polled_at(now - 180), now).await;
    }

    #[cfg(feature = "testing")]
    fn polled_at(last_poll: i64) -> Watch {
        Watch {
            last_poll: Some(last_poll),
            ..Watch::default()
        }
    }

    #[cfg(feature = "testing")]
    async fn sql(pool: &PgPool, statement: &str) -> Result<(), sqlx::Error> {
        sqlx::query(statement).execute(pool).await?;
        Ok(())
    }

    #[cfg(feature = "testing")]
    async fn marker(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT v FROM bot.kv_store
              WHERE ns = 'streamer_intent' AND k = 'unattributable_until'",
        )
        .fetch_optional(pool)
        .await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn watcher_links_nothing_for_an_opted_out_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "beispiel".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, false).await?;
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn opted_out_member_stores_no_intent_and_nobody_else_gets_the_login_by_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, false).await?;
        assert_eq!(
            store.record_intent(42, "vvvvvvvv".into(), now).await?,
            IntentRecord::OptedOut
        );
        assert_eq!(store.waiting(now).await?.intents.len(), 1);
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn chosen_opted_out_intent_does_not_fall_through_to_another(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        store.record_intent(42, "beispiel".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, true).await?;
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        assert_eq!(store.waiting(now).await?.intents.len(), 2);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn failed_privacy_read_stores_and_links_nothing() -> Result<(), Box<dyn std::error::Error>>
    {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "beispiel".into(), now).await?;
        sqlx::query("ALTER TABLE core.user_privacy RENAME TO user_privacy_away")
            .execute(db.pool())
            .await?;
        assert!(store.record_intent(7, "zweite".into(), now).await.is_err());
        assert_eq!(store.waiting(now).await?.intents.len(), 1);
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn watcher_links_a_visible_intent() -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "beispiel".into(), now).await?;
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        assert!(store.waiting(now).await?.intents.is_empty());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn single_intent_between_two_polls_is_linked_by_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store
            .record_intent(1, "vvvvvvvv".into(), now - 2 * INTENT_TTL_SECS)
            .await?;
        store.expire_old(now).await;
        let mut watch = Watch::default();
        link_new_streamers(&store, &client, Vec::new(), &mut watch, now).await;
        store.record_intent(42, "wwwwwwww".into(), now + 60).await?;
        run_watch(&store, &client, "beispiel", &mut watch, now + 180).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[derive(Clone, Copy, PartialEq)]
    enum Deferred {
        No,
        IntentRead,
        PrivacyRead,
    }

    #[cfg(feature = "testing")]
    async fn late_read(
        refused_first: bool,
        deferred: Deferred,
        erase_first: bool,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        if refused_first {
            dl_central_db::testing::block_member(db.pool(), 1, false).await?;
        }
        let first_name = if deferred == Deferred::PrivacyRead {
            "beispiel"
        } else {
            "vvvvvvvv"
        };
        store.record_intent(1, first_name.into(), now).await?;
        store
            .record_intent(42, "wwwwwwww".into(), now + 1800)
            .await?;
        let mut watch = polled_at(now + 3500);
        let broken = match deferred {
            Deferred::No => None,
            Deferred::IntentRead => Some(("bot", "streamer_link_intents")),
            Deferred::PrivacyRead => Some(("core", "user_privacy")),
        };
        if let Some((schema, table)) = broken {
            sql(
                db.pool(),
                &format!("ALTER TABLE {schema}.{table} RENAME TO away"),
            )
            .await?;
            run_watch(&store, &client, "beispiel", &mut watch, now + 3580).await;
            sql(
                db.pool(),
                &format!("ALTER TABLE {schema}.away RENAME TO {table}"),
            )
            .await?;
            link_new_streamers(&store, &client, Vec::new(), &mut watch, now + 3650).await;
        }
        store.expire_old(now + 3700).await;
        if erase_first {
            sql(
                db.pool(),
                "DELETE FROM bot.streamer_link_intents WHERE discord_id = 1",
            )
            .await?;
        }
        run_watch(&store, &client, "beispiel", &mut watch, now + 3700).await;
        Ok(sent(&posted))
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn block_that_ended_before_the_retry_still_counts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(true, Deferred::IntentRead, false).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn intent_that_expired_before_the_retry_still_counts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(false, Deferred::IntentRead, false).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn block_that_ended_between_connect_and_poll_still_counts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(true, Deferred::No, false).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn intent_that_expired_between_connect_and_poll_still_counts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(false, Deferred::No, false).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn login_deferred_by_the_privacy_check_keeps_its_window(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(false, Deferred::PrivacyRead, false).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn erased_expired_intent_still_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            late_read(false, Deferred::IntentRead, true).await?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn restart_keeps_the_block_of_a_refused_intent() -> Result<(), Box<dyn std::error::Error>>
    {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, false).await?;
        store.record_intent(42, "vvvvvvvv".into(), now).await?;
        let restarted = StreamerIntents::new(db.pool().clone());
        run_step(&restarted, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn restart_keeps_the_block_of_a_failed_store() -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        sql(
            db.pool(),
            "ALTER TABLE core.user_privacy RENAME TO user_privacy_away",
        )
        .await?;
        assert!(store
            .record_intent(42, "vvvvvvvv".into(), now)
            .await
            .is_err());
        sql(
            db.pool(),
            "ALTER TABLE core.user_privacy_away RENAME TO user_privacy",
        )
        .await?;
        let restarted = StreamerIntents::new(db.pool().clone());
        run_step(&restarted, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn a_link_that_cannot_be_recorded_blocks_the_next_time_only_link(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        sql(
            db.pool(),
            "ALTER TABLE bot.streamer_link_intents
             ADD CONSTRAINT refuse_linked CHECK (status <> 'linked')",
        )
        .await?;
        let logins = vec!["beispiel".to_string(), "zweiter".to_string()];
        link_new_streamers(&store, &client, logins, &mut polled_at(now - 180), now).await;
        assert_eq!(sent(&posted).len(), 1);
        run_step(&store, &client, "dritter", now + 60).await;
        assert_eq!(sent(&posted).len(), 1);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn an_unwritable_block_holds_in_memory_after_an_unconfirmed_link(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock_answering(Some((500, ""))).await?;
        let now = 1_000_000_000;
        store.record_intent(42, "wwwwwwww".into(), now).await?;
        sql(
            db.pool(),
            "ALTER FUNCTION bot.raise_streamer_intent_marker(BIGINT) RENAME TO marker_away",
        )
        .await?;
        let mut watch = polled_at(now - 180);
        let mut logins = vec!["beispiel".to_string(), "zweiter".to_string()];
        link_new_streamers(&store, &client, logins.clone(), &mut watch, now).await;
        assert_eq!(sent(&posted).len(), 1);
        assert_eq!(marker(db.pool()).await?, None);
        sql(
            db.pool(),
            "ALTER FUNCTION bot.marker_away(BIGINT) RENAME TO raise_streamer_intent_marker",
        )
        .await?;
        logins.push("dritter".to_string());
        link_new_streamers(&store, &client, logins, &mut watch, now + 180).await;
        assert_eq!(sent(&posted).len(), 1);
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + INTENT_TTL_SECS).to_string())
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn block_stays_in_memory_when_it_cannot_be_persisted(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, false).await?;
        sql(
            db.pool(),
            "ALTER TABLE bot.kv_store RENAME TO kv_store_away",
        )
        .await?;
        assert!(store
            .record_intent(42, "vvvvvvvv".into(), now)
            .await
            .is_err());
        sql(
            db.pool(),
            "ALTER TABLE bot.kv_store_away RENAME TO kv_store",
        )
        .await?;
        assert_eq!(marker(db.pool()).await?, None);
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + INTENT_TTL_SECS).to_string())
        );
        let restarted = StreamerIntents::new(db.pool().clone());
        run_step(&restarted, &client, "zweiter", now + 60).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn deleted_pending_intent_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        store.record_intent(42, "vvvvvvvv".into(), now).await?;
        sql(
            db.pool(),
            "DELETE FROM bot.streamer_link_intents WHERE discord_id = 42",
        )
        .await?;
        let restarted = StreamerIntents::new(db.pool().clone());
        run_step(&restarted, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + INTENT_TTL_SECS).to_string())
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn marker_is_only_raised_by_deleted_unlinked_intents(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let now = 1_000_000_000;
        let delete = "DELETE FROM bot.streamer_link_intents";
        store.record_intent(5, "Cara".into(), now).await?;
        store.mark_linked(5, "cara_ttv").await?;
        sql(db.pool(), delete).await?;
        assert_eq!(marker(db.pool()).await?, None);

        store.record_intent(6, "Dee".into(), now + 100).await?;
        sql(db.pool(), delete).await?;
        store.record_intent(7, "Eli".into(), now).await?;
        sql(db.pool(), delete).await?;
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + 100 + INTENT_TTL_SECS).to_string())
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unreadable_marker_blocks_time_only_and_never_fails_a_delete(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(1, "wwwwwwww".into(), now).await?;
        sql(
            db.pool(),
            "INSERT INTO bot.kv_store (ns, k, v)
             VALUES ('streamer_intent', 'unattributable_until', 'kaputt')",
        )
        .await?;
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        sql(db.pool(), "DELETE FROM bot.streamer_link_intents").await?;
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + INTENT_TTL_SECS).to_string())
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn failed_read_links_nothing_and_keeps_the_login_for_the_next_pass(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for table in [
            "bot.streamer_link_intents",
            "bot.kv_store",
            "core.user_privacy",
        ] {
            let (db, store) = mk().await?;
            let (client, posted) = twitch_mock().await?;
            let now = 1_000_000_000;
            store.record_intent(42, "beispiel".into(), now).await?;
            let mut watch = polled_at(now - 180);
            let name = table.split('.').nth(1).unwrap_or_default();
            sql(db.pool(), &format!("ALTER TABLE {table} RENAME TO away")).await?;
            run_watch(&store, &client, "beispiel", &mut watch, now).await;
            assert_eq!(sent(&posted), Vec::<String>::new(), "{table}");
            let schema = table.split('.').next().unwrap_or_default();
            sql(
                db.pool(),
                &format!("ALTER TABLE {schema}.away RENAME TO {name}"),
            )
            .await?;
            run_watch(&store, &client, "beispiel", &mut watch, now).await;
            assert_eq!(sent(&posted), vec!["42".to_string()], "{table}");
        }
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn retried_login_is_not_given_by_time_to_a_later_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        let mut watch = polled_at(now - 180);
        sql(
            db.pool(),
            "ALTER TABLE bot.streamer_link_intents RENAME TO away",
        )
        .await?;
        run_watch(&store, &client, "beispiel", &mut watch, now).await;
        sql(
            db.pool(),
            "ALTER TABLE bot.away RENAME TO streamer_link_intents",
        )
        .await?;
        store.record_intent(1, "wwwwwwww".into(), now + 60).await?;
        run_watch(&store, &client, "beispiel", &mut watch, now + 120).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn an_unconfirmed_link_blocks_every_later_time_only_link(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for answer in [
            None,
            Some((200, r#"{"ok":false}"#)),
            Some((200, "kaputt")),
            Some((401, "")),
            Some((404, "")),
            Some((409, "")),
            Some((500, "")),
            Some((503, "")),
        ] {
            let (db, store) = mk().await?;
            let (client, posted) = twitch_mock_answering(answer).await?;
            let now = 1_000_000_000;
            store.record_intent(42, "wwwwwwww".into(), now).await?;
            let mut watch = polled_at(now - 180);
            let mut logins = vec!["beispiel".to_string(), "zweiter".to_string()];
            link_new_streamers(&store, &client, logins.clone(), &mut watch, now).await;
            assert_eq!(sent(&posted).len(), 1, "same pass {answer:?}");
            assert_eq!(store.waiting(now).await?.intents.len(), 1, "{answer:?}");
            assert_eq!(
                marker(db.pool()).await?,
                Some((now + INTENT_TTL_SECS).to_string()),
                "{answer:?}"
            );
            logins.push("dritter".to_string());
            link_new_streamers(&store, &client, logins, &mut watch, now + 180).await;
            assert_eq!(sent(&posted).len(), 1, "next poll {answer:?}");
            let restarted = StreamerIntents::new(db.pool().clone());
            run_step(&restarted, &client, "vierter", now + 360).await;
            assert_eq!(sent(&posted).len(), 1, "after restart {answer:?}");
        }
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn an_opted_out_link_attempt_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "wwwwwwww".into(), now).await?;
        dl_central_db::testing::block_member(db.pool(), 42, false).await?;
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        assert_eq!(
            marker(db.pool()).await?,
            Some((now + INTENT_TTL_SECS).to_string())
        );
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn an_unreadable_privacy_state_leaves_the_login_linkable_by_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock().await?;
        let now = 1_000_000_000;
        store.record_intent(42, "wwwwwwww".into(), now).await?;
        let mut watch = polled_at(now - 180);
        sql(
            db.pool(),
            "ALTER TABLE core.user_privacy RENAME TO user_privacy_away",
        )
        .await?;
        run_watch(&store, &client, "beispiel", &mut watch, now).await;
        assert_eq!(sent(&posted), Vec::<String>::new());
        sql(
            db.pool(),
            "ALTER TABLE core.user_privacy_away RENAME TO user_privacy",
        )
        .await?;
        run_watch(&store, &client, "beispiel", &mut watch, now + 180).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        assert_eq!(marker(db.pool()).await?, None);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[derive(Debug, Clone, Copy)]
    enum MatcherPath {
        Auto,
        Confirm,
        Manual,
    }

    #[cfg(feature = "testing")]
    const CONFIRMED: (u16, &str) = (200, r#"{"ok":true}"#);

    #[cfg(feature = "testing")]
    const UNCONFIRMED: (u16, &str) = (500, "");

    #[cfg(feature = "testing")]
    async fn link_through_matcher(
        intents: &StreamerIntents,
        client: Arc<TwitchApiClient>,
        path: MatcherPath,
    ) {
        let (store, matcher) =
            matcher_with_intents(client, vec![member(42, "cara")], Arc::new(intents.clone()));
        match path {
            MatcherPath::Auto => {
                matcher.run_scan("Test").await;
            }
            MatcherPath::Confirm => {
                let proposal = json!({ "login": "cara", "discord_user_id": "42" });
                put_pending(&store, "tok", proposal).await;
                matcher.confirm_pending("tok", true, "<@99>").await;
            }
            MatcherPath::Manual => {
                matcher.handle_manual_submit("cara", &submit_of("42")).await;
            }
        }
    }

    #[cfg(feature = "testing")]
    async fn unrelated_login_after_a_matcher_link(
        path: MatcherPath,
        answer: (u16, &'static str),
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock_answering(Some(answer)).await?;
        let now = chrono::Utc::now().timestamp();
        store.record_intent(42, "wwwwwwww".into(), now).await?;
        link_through_matcher(&store, client.clone(), path).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        let confirmed = answer == CONFIRMED;
        assert_eq!(store.waiting(now).await?.intents.is_empty(), confirmed);
        assert_eq!(marker(db.pool()).await?.is_none(), confirmed);
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn confirmed_auto_link_resolves_the_members_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Auto, CONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unconfirmed_auto_link_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Auto, UNCONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn confirmed_proposal_resolves_the_members_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Confirm, CONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unconfirmed_proposal_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Confirm, UNCONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn confirmed_manual_link_resolves_the_members_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Manual, CONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unconfirmed_manual_link_blocks_time_only_linking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        unrelated_login_after_a_matcher_link(MatcherPath::Manual, UNCONFIRMED).await
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn matcher_link_without_an_intent_leaves_time_only_linking_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for path in [MatcherPath::Auto, MatcherPath::Confirm, MatcherPath::Manual] {
            for answer in [CONFIRMED, UNCONFIRMED] {
                let (db, store) = mk().await?;
                let (client, posted) = twitch_mock_answering(Some(answer)).await?;
                let now = chrono::Utc::now().timestamp();
                store.record_intent(1, "wwwwwwww".into(), now).await?;
                link_through_matcher(&store, client.clone(), path).await;
                assert_eq!(marker(db.pool()).await?, None, "{path:?} {answer:?}");
                run_step(&store, &client, "beispiel", now).await;
                assert_eq!(
                    sent(&posted),
                    vec!["42".to_string(), "1".to_string()],
                    "{path:?} {answer:?}"
                );
            }
        }
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn matcher_link_blocks_time_only_when_the_intent_cannot_be_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for answer in [CONFIRMED, UNCONFIRMED] {
            let (db, store) = mk().await?;
            let (client, _posted) = twitch_mock_answering(Some(answer)).await?;
            sql(
                db.pool(),
                "ALTER TABLE bot.streamer_link_intents RENAME TO away",
            )
            .await?;
            link_through_matcher(&store, client, MatcherPath::Confirm).await;
            assert!(marker(db.pool()).await?.is_some(), "{answer:?}");
        }
        Ok(())
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn matcher_block_held_in_memory_reaches_the_watcher(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = mk().await?;
        let (client, posted) = twitch_mock_answering(Some(UNCONFIRMED)).await?;
        let now = chrono::Utc::now().timestamp();
        store.record_intent(42, "wwwwwwww".into(), now).await?;
        sql(
            db.pool(),
            "ALTER FUNCTION bot.raise_streamer_intent_marker(BIGINT) RENAME TO marker_away",
        )
        .await?;
        link_through_matcher(&store, client.clone(), MatcherPath::Manual).await;
        assert_eq!(marker(db.pool()).await?, None);
        run_step(&store, &client, "beispiel", now).await;
        assert_eq!(sent(&posted), vec!["42".to_string()]);
        Ok(())
    }

    #[test]
    fn a_recorded_intent_names_the_way_out_when_the_link_does_not_happen() {
        let reply = streamer_reply(Some(IntentRecord::Recorded));
        assert!(reply.contains("versuchen wir"), "{reply}");
        assert!(reply.contains("melde dich beim Team"), "{reply}");
        assert!(!reply.contains("nichts weiter tun"), "{reply}");
    }

    fn intent(id: u64, name: &str) -> StreamerIntent {
        StreamerIntent {
            discord_id: id,
            discord_name: name.into(),
            created_at: 0,
        }
    }

    #[test]
    fn correlate_einzelne_absicht_greift_per_zeit() {
        // Kein Namens-Bezug, aber genau eine offene Absicht → Zeit-Korrelation.
        let pending = vec![intent(1, "wwwwwwww")];
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR, true), Some(1));
    }

    #[test]
    fn correlate_mehrere_disambiguiert_per_name() {
        let pending = vec![intent(1, "wwwwwwww"), intent(2, "dragskope")];
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR, true), Some(2));
    }

    #[test]
    fn correlate_mehrere_ohne_namenstreffer_ist_none() {
        let pending = vec![intent(1, "wwwwwwww"), intent(2, "vvvvvvvv")];
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR, true), None);
    }

    #[test]
    fn correlate_ohne_absicht_ist_none() {
        assert_eq!(correlate("dragskope", &[], FUZZY_FLOOR, true), None);
    }

    #[test]
    fn candidate_logins_extrahiert_und_normalisiert() {
        let candidates = vec![
            json!({ "twitch_login": " DragSkope " }),
            json!({ "twitch_login": "" }),
            json!({ "foo": "bar" }),
            json!({ "twitch_login": "Live_TTV" }),
        ];
        assert_eq!(
            candidate_logins(&candidates),
            vec!["dragskope".to_string(), "live_ttv".to_string()]
        );
    }
}
