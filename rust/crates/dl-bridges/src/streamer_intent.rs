//! Streamer-Partner-Verknüpfung (vereinfacht) — Scheibe 1: Absicht erfassen.
//!
//! Ersetzt den alten 2-Schritt-Twitch-Autorisierungs-Flow (`step_streamer.py`)
//! durch einen schlanken Weg: `/streamer` verweist auf die Website (dort
//! verbindet der User seinen Twitch-Account) und merkt sich die Discord-ID mit
//! einem 1-Stunden-Fenster. Ein Watcher (Scheibe 2) verknüpft die gemerkte
//! Discord-ID dann mit einem Streamer, der in genau diesem Fenster neu auf der
//! Twitch-Bot-Seite auftaucht — die zeitliche Nähe ist das Korrelationssignal.

use std::collections::{HashMap, HashSet};
use std::num::TryFromIntError;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dl_discord::{
    BridgeInteraction, BridgeReply, CommandSpec, ImmediateDefer, InteractionHandler,
    InteractionRouter,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::matcher::{norm_key, similarity};
use crate::twitch::{DiscordProfileLinkOutcome, TwitchApiClient};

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
}

impl StreamerIntents {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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
    ) -> Result<(), StreamerIntentError> {
        let discord_id = discord_id_to_i64(discord_id)?;
        let created_at = utc_from_unix_seconds(now)?;
        let expires_at = expires_at_from(now)?;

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
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Noch offene Absichten im Fenster (jüngste zuerst — wer gerade `/streamer`
    /// gemacht hat, ist am wahrscheinlichsten der, der gerade autorisiert).
    pub async fn pending_intents(
        &self,
        now: i64,
    ) -> Result<Vec<StreamerIntent>, StreamerIntentError> {
        let now = utc_from_unix_seconds(now)?;

        let rows = sqlx::query!(
            r#"
            SELECT discord_id, discord_name, created_at
            FROM bot.streamer_link_intents
            WHERE status = 'pending'
              AND expires_at >= $1
            ORDER BY created_at DESC
            "#,
            now,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let discord_id = u64::try_from(row.discord_id).ok()?;
                Some(StreamerIntent {
                    discord_id,
                    discord_name: row.discord_name,
                    created_at: row.created_at.timestamp(),
                })
            })
            .collect())
    }

    /// Markiert eine Absicht als verknüpft (vom Watcher aufgerufen).
    pub async fn mark_linked(
        &self,
        discord_id: u64,
        login: &str,
    ) -> Result<(), StreamerIntentError> {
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
    pub async fn expire_old(&self, now: i64) -> Result<(), StreamerIntentError> {
        let now = utc_from_unix_seconds(now)?;

        sqlx::query!(
            r#"
            UPDATE bot.streamer_link_intents
            SET status = 'expired'
            WHERE status = 'pending'
              AND expires_at < $1
            "#,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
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

const INTENT_NOT_CONFIRMED_TEXT: &str =
    "Gerade ist unklar, ob deine Anmeldung gespeichert wurde. Bitte ruf `/streamer` gleich noch einmal auf, bevor du deinen Twitch-Account verbindest. Sonst können wir deine Accounts nicht automatisch verknüpfen.";

struct StreamerHandler {
    intents: StreamerIntents,
}

#[async_trait::async_trait]
impl InteractionHandler for StreamerHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if interaction.command == "streamer" {
            let now = chrono::Utc::now().timestamp();
            if let Err(err) = self
                .intents
                .record_intent(interaction.user_id, interaction.author_name.clone(), now)
                .await
            {
                tracing::warn!(%err, "Streamer-Intent konnte nicht gespeichert werden");
                return BridgeReply::ephemeral_text(INTENT_NOT_CONFIRMED_TEXT);
            }
            return BridgeReply::ephemeral_text(format!(
                "🎥 **Streamer-Partner werden**\n\n\
                 Verbinde deinen Twitch-Account hier:\n{STREAMER_ONBOARDING_URL}\n\n\
                 Sobald du dich in der nächsten **Stunde** dort verbindest, verknüpfen wir \
                 deinen Discord- und Twitch-Account **automatisch**. Du musst nichts weiter tun."
            ));
        }
        BridgeReply::ephemeral_text("Unbekannte Aktion.")
    }
}

/// Registriert die `/streamer`-Slash-Command.
pub fn register(router: &mut InteractionRouter, intents: StreamerIntents) {
    let handler = Arc::new(StreamerHandler { intents });
    router.on_command_with_defer(
        "streamer",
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
pub fn correlate(login: &str, pending: &[StreamerIntent], fuzzy_floor: f64) -> Option<u64> {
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
    if pending.len() == 1 {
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
        let mut state = WatcherState::default();
        loop {
            state
                .tick(&intents, &client, chrono::Utc::now().timestamp())
                .await;
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
}

#[derive(Default)]
struct WatcherState {
    baselined: bool,
    seen: HashSet<String>,
    unsettled: HashMap<u64, OpenLink>,
}

#[derive(Default)]
struct OpenLink {
    login: String,
    maybe_linked: bool,
}

impl WatcherState {
    async fn tick(&mut self, intents: &StreamerIntents, client: &TwitchApiClient, now: i64) {
        if let Err(err) = intents.expire_old(now).await {
            tracing::warn!(%err, "Abgelaufene Streamer-Absichten nicht geschlossen");
        }
        let logins = match client.link_candidates().await {
            Ok(candidates) => candidate_logins(&candidates),
            Err(err) => {
                tracing::warn!(%err, "link-candidates-Abruf fehlgeschlagen");
                return;
            }
        };
        if !self.baselined {
            self.seen.extend(logins);
            self.baselined = true;
            return;
        }
        self.settle_links(intents, &logins).await;
        let mut pending = match intents.pending_intents(now).await {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Offene Streamer-Absichten nicht lesbar");
                return;
            }
        };
        self.drop_expired(&pending);
        for login in logins {
            if self.seen.contains(&login) {
                continue;
            }
            let Some(discord_id) = self.pick_intent(&login, &pending) else {
                self.seen.insert(login);
                continue;
            };
            let name = pending
                .iter()
                .find(|intent| intent.discord_id == discord_id)
                .map(|intent| intent.discord_name.clone())
                .unwrap_or_default();
            let outcome = client
                .link_discord_profile_checked(&login, discord_id, &name)
                .await;
            if self
                .apply_outcome(intents, &login, discord_id, outcome)
                .await
            {
                pending.retain(|intent| intent.discord_id != discord_id);
            }
        }
    }

    fn pick_intent(&self, login: &str, pending: &[StreamerIntent]) -> Option<u64> {
        let reserved = self
            .unsettled
            .iter()
            .find(|(_, open)| open.login == login)
            .map(|(discord_id, _)| *discord_id);
        if reserved.is_some() {
            return reserved;
        }
        let free: Vec<StreamerIntent> = pending
            .iter()
            .filter(|intent| !self.unsettled.contains_key(&intent.discord_id))
            .cloned()
            .collect();
        correlate(login, &free, FUZZY_FLOOR)
    }

    fn drop_expired(&mut self, pending: &[StreamerIntent]) {
        let seen = &mut self.seen;
        self.unsettled.retain(|discord_id, open| {
            let active = pending
                .iter()
                .any(|intent| intent.discord_id == *discord_id);
            if !active {
                seen.insert(open.login.clone());
            }
            active
        });
    }

    async fn settle_links(&mut self, intents: &StreamerIntents, logins: &[String]) {
        let gone: Vec<u64> = self
            .unsettled
            .iter()
            .filter(|(_, open)| !logins.contains(&open.login))
            .map(|(discord_id, _)| *discord_id)
            .collect();
        for discord_id in gone {
            if let Some(open) = self.unsettled.remove(&discord_id) {
                if open.maybe_linked {
                    self.record_link(intents, &open.login, discord_id).await;
                }
            }
        }
    }

    fn reserve(&mut self, login: &str, discord_id: u64, maybe_linked: bool) {
        let open = self.unsettled.entry(discord_id).or_default();
        open.login = login.to_string();
        open.maybe_linked |= maybe_linked;
    }

    async fn record_link(&mut self, intents: &StreamerIntents, login: &str, discord_id: u64) {
        if let Err(err) = intents.mark_linked(discord_id, login).await {
            tracing::warn!(%err, %login, discord_id, "Verknüpfte Streamer-Absicht nicht gespeichert");
            self.reserve(login, discord_id, true);
        }
    }

    async fn apply_outcome(
        &mut self,
        intents: &StreamerIntents,
        login: &str,
        discord_id: u64,
        outcome: DiscordProfileLinkOutcome,
    ) -> bool {
        match outcome {
            DiscordProfileLinkOutcome::Done => {
                self.seen.insert(login.to_string());
                self.unsettled.remove(&discord_id);
                self.record_link(intents, login, discord_id).await;
                tracing::info!(%login, discord_id, "Streamer-Absicht automatisch verknüpft");
                true
            }
            DiscordProfileLinkOutcome::Unknown { detail } => {
                tracing::warn!(%detail, %login, discord_id, "Ausgang der Streamer-Verknüpfung unbekannt");
                self.reserve(login, discord_id, true);
                true
            }
            DiscordProfileLinkOutcome::Unauthorized => {
                tracing::warn!(%login, "Streamer-Verknüpfung nicht autorisiert");
                self.reserve(login, discord_id, false);
                true
            }
            DiscordProfileLinkOutcome::NotFound => {
                tracing::warn!(%login, "Streamer für die Verknüpfung nicht gefunden");
                self.unsettled.remove(&discord_id);
                self.seen.insert(login.to_string());
                false
            }
            DiscordProfileLinkOutcome::Rejected { status, detail } => {
                tracing::warn!(status, %detail, %login, "Streamer-Verknüpfung abgelehnt");
                self.unsettled.remove(&discord_id);
                self.seen.insert(login.to_string());
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let pending = store.pending_intents(now).await?;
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
        assert!(store.pending_intents(later).await?.is_empty());
        store.expire_old(later).await?;
        // Auch nach expire_old bleibt sie draußen (jetzt status='expired').
        assert!(store.pending_intents(now).await?.is_empty());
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
        assert!(store.pending_intents(now).await?.is_empty());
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
        let pending = store.pending_intents(check).await?;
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

    fn closed_pool() -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/none")
            .expect("lazy pool")
    }

    #[tokio::test]
    async fn streamer_command_defers_and_makes_no_promise_after_failed_write() {
        let mut router = InteractionRouter::new();
        register(&mut router, StreamerIntents::new(closed_pool()));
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
        assert_eq!(reply.content.as_deref(), Some(INTENT_NOT_CONFIRMED_TEXT));
    }

    #[tokio::test]
    async fn unknown_link_outcome_is_retried_and_rejection_is_final() {
        let intents = StreamerIntents::new(closed_pool());
        let mut state = WatcherState::default();
        let unknown = DiscordProfileLinkOutcome::Unknown {
            detail: "timeout".into(),
        };
        assert!(state.apply_outcome(&intents, "neu", 1, unknown).await);
        assert!(!state.seen.contains("neu"));
        state.settle_links(&intents, &["neu".to_string()]).await;
        let pending = [intent(1, "wwwwwwww"), intent(5, "vvvvvvvv")];
        assert_eq!(state.pick_intent("neu", &pending), Some(1));
        assert_eq!(state.pick_intent("neu", &pending[1..]), Some(1));
        assert_eq!(state.pick_intent("anderer", &pending), Some(5));

        state.drop_expired(&pending[1..]);
        assert!(state.unsettled.is_empty());
        assert!(state.seen.contains("neu"));

        let unauthorized = DiscordProfileLinkOutcome::Unauthorized;
        assert!(
            state
                .apply_outcome(&intents, "offen", 4, unauthorized)
                .await
        );
        assert_eq!(state.pick_intent("offen", &pending[1..]), Some(4));
        state.settle_links(&intents, &[]).await;
        assert!(state.unsettled.is_empty());

        assert!(
            state
                .apply_outcome(&intents, "fertig", 2, DiscordProfileLinkOutcome::Done)
                .await
        );
        assert!(state.unsettled.contains_key(&2));
        state.settle_links(&intents, &[]).await;
        assert!(state.unsettled.contains_key(&2));

        let missing = DiscordProfileLinkOutcome::NotFound;
        assert!(!state.apply_outcome(&intents, "weg", 3, missing).await);
        assert!(state.seen.contains("weg"));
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
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR), Some(1));
    }

    #[test]
    fn correlate_mehrere_disambiguiert_per_name() {
        let pending = vec![intent(1, "wwwwwwww"), intent(2, "dragskope")];
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR), Some(2));
    }

    #[test]
    fn correlate_mehrere_ohne_namenstreffer_ist_none() {
        let pending = vec![intent(1, "wwwwwwww"), intent(2, "vvvvvvvv")];
        assert_eq!(correlate("dragskope", &pending, FUZZY_FLOOR), None);
    }

    #[test]
    fn correlate_ohne_absicht_ist_none() {
        assert_eq!(correlate("dragskope", &[], FUZZY_FLOOR), None);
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
