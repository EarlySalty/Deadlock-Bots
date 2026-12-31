use crate::panel_post;
use dl_discord::FeatureKey;
use dl_discord::Scope;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Weak};
use std::time::Duration;

use dl_central_db::kv;
use dl_discord::{
    BridgeInteraction, BridgeReply, CommandSpec, ImmediateDefer, InteractionHandler,
    InteractionRouter,
};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};

use crate::answer_support::{acquire_stateful_support_turn, KnowledgeLookup};
use crate::db::{i64_to_u64, u64_to_i64, CommunityDbError, CommunityDbResult};

pub use crate::answer_support::{KnowledgeAnswer, KnowledgeSource};

pub const PANEL_CHANNEL_ID: u64 = 1491953161747955853;
pub const FAQ_CATEGORY_ID: u64 = 1310153243795390475;
pub const TICKET_AUTO_HELP_CATEGORY_ID: u64 = 1459628097145147645;
pub const LOG_CHANNEL_ID: u64 = 1374364800817303632;
pub const SESSION_TIMEOUT_HOURS: i64 = 24;
pub const PANEL_KV_NS: &str = "faq_chat:panel";
const TICKET_CANDIDATE_UNAVAILABLE: &str = "Kein Kandidat erzeugt (Generator nicht verfügbar).";
const FAQ_HISTORY_TURNS: i64 = 12;
const FAQ_DISCORD_IO_TIMEOUT: Duration = Duration::from_secs(3);
const FAQ_DISCORD_CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);
const FAQ_PRIVACY_BLOCK_TEXT: &str = "Dein globaler Datenschutz-Opt-out ist aktiv, deshalb lege ich keinen neuen FAQ-Chat an, und das Brain beantwortet dir keine Fragen. Willst du das wieder, heb den Opt-out mit `/datenschutz-optin` auf. Lieber ein Mensch? Dann mach ein Ticket in <#1459628609705738539> auf.";
const FAQ_SESSION_ERROR_TEXT: &str = "Beim Speichern gab es einen technischen Fehler, deshalb ist der Chat nicht aktiv, auch wenn der Kanal schon sichtbar sein kann. Versuch es später noch einmal, und wenn es wieder passiert, mach bitte ein Ticket in <#1459628609705738539>.";
const FAQ_SESSION_UNCERTAIN_TEXT: &str = "Die Chat-Anlage wurde technisch nicht sicher abgeschlossen. Möglicherweise ist bereits ein Kanal oder eine aktive Session sichtbar; starte bitte keinen zweiten Chat, sondern öffne ein Ticket in <#1459628609705738539>, damit ein Mensch den Zustand prüft.";
const FAQ_MESSAGE_ERROR_TEXT: &str = "Die sichere Verarbeitung deiner Frage ist technisch fehlgeschlagen. Ich kann gerade nicht zuverlässig sagen, ob davon etwas gespeichert wurde, und sende deshalb keine automatische Sachantwort. Versuch es später nochmal oder öffne ein Ticket in <#1459628609705738539>.";
const FAQ_MESSAGE_UNCERTAIN_TEXT: &str = "Die Antwort wurde technisch nicht sicher abgeschlossen. Möglicherweise ist bereits eine automatische Sachantwort sichtbar; ich kann gerade nicht bestätigen, ob sie vollständig zurückgenommen wurde. Verlass dich bitte nicht darauf und öffne ein Ticket in <#1459628609705738539>.";
const FAQ_CLOSE_ERROR_TEXT: &str = "Der Chat konnte technisch nicht sicher beendet werden, deshalb bestätige ich keinen Abschluss. Versuch es später nochmal oder öffne ein Ticket in <#1459628609705738539>.";
const FAQ_TIMEOUT_PENDING_TEXT: &str = "Hier war 24 Stunden nichts los, deshalb hab ich das Beenden dieses Chats angestoßen. Falls ich hier trotzdem noch antworte, hat es technisch nicht geklappt – dann drück nochmal auf „Chat beenden“ oder mach ein Ticket in <#1459628609705738539> auf.";
const SHADOW_NOT_CONFIGURED: &str = "shadow_not_configured";
const SHADOW_EQUALS_TICKET: &str = "shadow_equals_ticket";
const SHADOW_NOT_ALLOWLISTED: &str = "shadow_not_allowlisted";
const TICKET_CLAIM_FAILED: &str = "ticket_claim_failed";
const TICKET_CLAIM_KV_NS: &str = "faq_ticket_shadow_claims";
const TICKET_CLAIM_VALUE: &str = "claimed";
const TICKET_OPENING_QUIET: Duration = Duration::from_secs(45);
const TICKET_OPENING_MAX: Duration = Duration::from_secs(180);
const TICKET_OPENING_POLL: Duration = Duration::from_secs(2);
const TICKET_OPENING_MAX_CHARS: usize = 3500;
/// KV-Schlüssel der gemerkten Panel-Message-ID — MUSS exakt Pythons
/// `_store_panel_msg_id`/`_get_stored_panel_msg_id` entsprechen (`panel_msg_id`),
/// damit Rust das bestehende Panel übernimmt statt ein Duplikat zu posten.
pub const PANEL_KV_KEY: &str = "panel_msg_id";
pub const PANEL_BUTTON_ID: &str = "faq_chat:start";

enum PanelOutcome {
    Ready(u64),
    NotPosted,
    Withdrawn,
    Unsaved(u64),
    Unknown,
}

fn answer_text(answer: KnowledgeLookup) -> Option<String> {
    let KnowledgeLookup::Answer(answer) = answer else {
        return None;
    };
    answer
        .answer
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TicketAutoOutcome {
    answer: Option<String>,
    decision: &'static str,
}

impl TicketAutoOutcome {
    fn silence(decision: &'static str) -> Self {
        Self {
            answer: None,
            decision,
        }
    }
}

fn ticket_auto_outcome_from_knowledge(answer: KnowledgeLookup) -> TicketAutoOutcome {
    match answer {
        KnowledgeLookup::Unanswerable => TicketAutoOutcome::silence("no"),
        KnowledgeLookup::Transport => TicketAutoOutcome::silence("uncertain"),
        answer => match answer_text(answer) {
            Some(answer) => TicketAutoOutcome {
                answer: Some(answer),
                decision: "yes",
            },
            None => TicketAutoOutcome::silence("uncertain"),
        },
    }
}

fn shadow_ticket_message(ticket_channel_id: u64, verdict: &str, candidate: &str) -> String {
    format!(
        "🧪 **FAQ-Shadow**\nUrteil: {verdict}\nTicket: <#{ticket_channel_id}>\n\nKandidat:\n{candidate}"
    )
}

/// Embed + „Frage stellen"-Button des FAQ-Panels (Port von `_build_panel_embed`
/// + `FAQPanelView`).
fn panel_body() -> serde_json::Map<String, serde_json::Value> {
    let embed = json!({
        "title": "Concierge - Fragen zum Server",
        "description": "Stell eine Frage zum Server, zu Kanälen, Rollen, Bots oder Deadlock.\n\
                        Klicke auf den Button – **der Concierge** versucht deine Frage zu beantworten.\n\
                        Deine Frage geht **nicht** an die Community.\n\n\
                        ⏱️ Chats werden nach 24 Stunden automatisch geschlossen.",
        "color": 0x5865F2, // blurple
        "footer": { "text": "Deadlock Master Bot • Concierge Chat" }
    });
    let components = json!([{ "type": 1, "components": [{
        "type": 2, "style": 1, "label": "Frage stellen",
        "emoji": { "name": "💬" }, "custom_id": PANEL_BUTTON_ID
    }]}]);
    let mut body = serde_json::Map::new();
    body.insert("embeds".into(), json!([embed]));
    body.insert("components".into(), components);
    body
}

// ── Store ──────────────────────────────────────────────────────────────────

pub struct FaqStore {
    pub pool: PgPool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaqMessageWrite {
    Stored,
    PrivacyBlocked,
    Inactive,
    Missing,
    SentUnstored,
}

async fn faq_turn_writable(
    tx: &mut Transaction<'_, Postgres>,
    session_id: &str,
    user_id: i64,
) -> CommunityDbResult<FaqMessageWrite> {
    crate::privacy::lock_user_privacy(tx, user_id).await?;
    if !privacy_write_allowed(tx, user_id).await? {
        return Ok(FaqMessageWrite::PrivacyBlocked);
    }
    let status = sqlx::query_scalar::<_, String>(
        "SELECT status FROM bot.faq_chat_sessions WHERE session_id = $1 AND user_id = $2",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match status.as_deref() {
        Some("active") => FaqMessageWrite::Stored,
        Some(_) => FaqMessageWrite::Inactive,
        None => FaqMessageWrite::Missing,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaqSessionCommitResolution {
    Committed,
    RolledBack,
    Uncertain,
}

#[derive(Debug, thiserror::Error)]
enum FaqAnswerDeliveryError {
    #[error(transparent)]
    Database(#[from] CommunityDbError),
    #[error("Antwort-Cleanup nach DB-Fehler fehlgeschlagen: {0}")]
    CleanupUncertain(String),
}

impl From<sqlx::Error> for FaqAnswerDeliveryError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

async fn privacy_write_allowed(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
) -> CommunityDbResult<bool> {
    let opted_out = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(
             SELECT 1 FROM core.user_privacy WHERE user_id = $1 AND opted_out = TRUE
         )",
    )
    .bind(user_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(!opted_out)
}

async fn active_session_of_user_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
) -> CommunityDbResult<Option<(String, u64)>> {
    let row = sqlx::query(
        "SELECT session_id, channel_id
           FROM bot.faq_chat_sessions
          WHERE user_id = $1 AND status = 'active'",
    )
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    use sqlx::Row;
    let session_id: String = row.try_get("session_id")?;
    let channel_id: i64 = row.try_get("channel_id")?;
    Ok(i64_to_u64(channel_id, "channel_id").map(|channel_id| (session_id, channel_id)))
}

async fn uncertain_session_of_user_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
) -> CommunityDbResult<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(
             SELECT 1 FROM bot.faq_chat_sessions
              WHERE user_id = $1 AND status = 'uncertain'
         )",
    )
    .bind(user_id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn mark_faq_session_uncertain_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    guild_id: i64,
) -> CommunityDbResult<()> {
    sqlx::query(
        "INSERT INTO bot.faq_chat_sessions(
             session_id, user_id, channel_id, guild_id, expires_at, status
         ) VALUES ($1, $2, 0, $3, now(), 'uncertain')
         ON CONFLICT(session_id) DO UPDATE SET
             user_id = excluded.user_id,
             guild_id = excluded.guild_id,
             status = 'uncertain',
             last_activity_at = now()",
    )
    .bind(format!("faq-uncertain-{user_id}"))
    .bind(user_id)
    .bind(guild_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn persist_faq_session_uncertain(pool: &PgPool, user_id: i64, guild_id: i64) -> bool {
    for attempt in 0..2 {
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                tracing::error!(%err, user_id, "FAQ: Transaktion fuer Unsicherheitsmarker fehlgeschlagen");
                return false;
            }
        };
        if let Err(err) = crate::privacy::lock_user_privacy(&mut tx, user_id).await {
            tracing::error!(%err, user_id, "FAQ: Privacy-Lock fuer Unsicherheitsmarker fehlgeschlagen");
            return false;
        }
        match crate::privacy::erasure_completed_under_lock(&mut tx, user_id).await {
            Ok(false) => {}
            Ok(true) => return true,
            Err(err) => {
                tracing::error!(%err, user_id, "FAQ: Erasure-Status fuer Unsicherheitsmarker fehlgeschlagen");
                return false;
            }
        }
        if let Err(err) = mark_faq_session_uncertain_tx(&mut tx, user_id, guild_id).await {
            tracing::error!(%err, user_id, "FAQ: Unsicherheitsmarker konnte nicht gespeichert werden");
            return false;
        }
        match tx.commit().await {
            Ok(()) => return true,
            Err(err) => {
                tracing::error!(%err, user_id, attempt, "FAQ: Unsicherheitsmarker-Commit fehlgeschlagen; Zustand wird verifiziert");
                if faq_session_uncertain_persisted(pool, user_id).await {
                    return true;
                }
            }
        }
    }
    false
}

async fn faq_session_uncertain_persisted(pool: &PgPool, user_id: i64) -> bool {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::error!(%err, user_id, "FAQ: Readback-Transaktion fuer Unsicherheitsmarker fehlgeschlagen");
            return false;
        }
    };
    if let Err(err) = crate::privacy::lock_user_privacy(&mut tx, user_id).await {
        tracing::error!(%err, user_id, "FAQ: Privacy-Lock fuer Unsicherheitsmarker-Readback fehlgeschlagen");
        return false;
    }
    match crate::privacy::erasure_completed_under_lock(&mut tx, user_id).await {
        Ok(false) => {}
        Ok(true) => return true,
        Err(err) => {
            tracing::error!(%err, user_id, "FAQ: Erasure-Status fuer Unsicherheitsmarker-Readback fehlgeschlagen");
            return false;
        }
    }
    match uncertain_session_of_user_tx(&mut tx, user_id).await {
        Ok(persisted) => persisted,
        Err(err) => {
            tracing::error!(%err, user_id, "FAQ: Unsicherheitsmarker-Readback fehlgeschlagen");
            false
        }
    }
}

async fn finish_faq_session_uncertain(
    pool: &PgPool,
    mut tx: Transaction<'static, Postgres>,
    user_id: i64,
    guild_id: i64,
) -> bool {
    if let Err(err) = mark_faq_session_uncertain_tx(&mut tx, user_id, guild_id).await {
        tracing::error!(%err, user_id, "FAQ: Unsicherheitsmarker in laufender Transaktion fehlgeschlagen");
        drop(tx);
        return persist_faq_session_uncertain(pool, user_id, guild_id).await;
    }
    match tx.commit().await {
        Ok(()) => true,
        Err(err) => {
            tracing::error!(%err, user_id, "FAQ: Unsicherheitsmarker-Commit fehlgeschlagen; Marker wird nachgezogen");
            persist_faq_session_uncertain(pool, user_id, guild_id).await
        }
    }
}

async fn create_session_tx(
    tx: &mut Transaction<'_, Postgres>,
    session_id: &str,
    user_id: i64,
    user_name: &str,
    channel_id: i64,
    guild_id: i64,
) -> CommunityDbResult<()> {
    let expires = chrono::Utc::now() + chrono::Duration::hours(SESSION_TIMEOUT_HOURS);
    let inserted = sqlx::query(
        "INSERT INTO bot.faq_chat_sessions(
             session_id, user_id, user_name, channel_id, guild_id, expires_at
         )
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(user_name)
    .bind(channel_id)
    .bind(guild_id)
    .bind(expires)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if inserted != 1 {
        return Err(sqlx::Error::RowNotFound.into());
    }
    Ok(())
}

async fn reconcile_faq_session_commit(
    pool: &PgPool,
    session_id: &str,
    user_id: i64,
    channel_id: i64,
    guild_id: i64,
) -> CommunityDbResult<FaqSessionCommitResolution> {
    let mut tx = pool.begin().await?;
    crate::privacy::lock_user_privacy(&mut tx, user_id).await?;
    let (exact, any_active) = sqlx::query_as::<_, (bool, bool)>(
        "SELECT
            EXISTS(
                SELECT 1 FROM bot.faq_chat_sessions
                 WHERE session_id = $1
                   AND user_id = $2
                   AND channel_id = $3
                   AND guild_id = $4
                   AND status = 'active'
            ),
            EXISTS(
                SELECT 1 FROM bot.faq_chat_sessions
                 WHERE user_id = $2 AND status = 'active'
            )",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(channel_id)
    .bind(guild_id)
    .fetch_one(&mut *tx)
    .await?;
    let resolution = match (exact, any_active) {
        (true, true) => FaqSessionCommitResolution::Committed,
        (false, false) => FaqSessionCommitResolution::RolledBack,
        _ => FaqSessionCommitResolution::Uncertain,
    };
    tx.commit().await?;
    Ok(resolution)
}

impl FaqStore {
    async fn begin_session_action(
        &self,
        user_id: u64,
    ) -> CommunityDbResult<Option<(i64, Transaction<'static, Postgres>)>> {
        let user_id = u64_to_i64(user_id, "user_id")?;
        let mut tx = self.pool.begin().await?;
        crate::privacy::lock_user_privacy(&mut tx, user_id).await?;
        if !privacy_write_allowed(&mut tx, user_id).await? {
            return Ok(None);
        }
        Ok(Some((user_id, tx)))
    }

    pub async fn ensure_schema(&self) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r#"
            SELECT to_regclass('bot.faq_chat_sessions') IS NOT NULL AS "exists!"
            "#
        )
        .fetch_one(&self.pool)
        .await
        .map(|_| ())
    }

    pub async fn active_session_of_user(&self, user_id: u64) -> Option<(String, u64)> {
        let user_id = match u64_to_i64(user_id, "user_id") {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(%err, user_id, "FAQ: Ungültige User-ID bei Session-Abfrage");
                return None;
            }
        };
        let row = match sqlx::query!(
            r#"
            SELECT session_id, channel_id
              FROM bot.faq_chat_sessions
             WHERE user_id = $1 AND status = 'active'
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(err) => {
                tracing::warn!(%err, user_id, "FAQ: Aktive Nutzer-Session konnte nicht geladen werden");
                return None;
            }
        };
        Some((row.session_id, i64_to_u64(row.channel_id, "channel_id")?))
    }

    pub async fn active_session_in_channel(&self, channel_id: u64) -> Option<(String, u64)> {
        match self.active_session_in_channel_checked(channel_id).await {
            Ok(Some((session_id, user_id, status))) if status == "active" => {
                Some((session_id, user_id))
            }
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(%err, channel_id, "FAQ: Aktive Kanal-Session konnte nicht geladen werden");
                None
            }
        }
    }

    async fn active_session_in_channel_checked(
        &self,
        channel_id: u64,
    ) -> CommunityDbResult<Option<(String, u64, String)>> {
        let channel_id = u64_to_i64(channel_id, "channel_id")?;
        let row = sqlx::query(
            r#"
            SELECT session_id, user_id, status
              FROM bot.faq_chat_sessions
             WHERE channel_id = $1
             ORDER BY created_at DESC
             LIMIT 1
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        use sqlx::Row;
        let session_id: String = row.try_get("session_id")?;
        let user_id: i64 = row.try_get("user_id")?;
        let status: String = row.try_get("status")?;
        Ok(i64_to_u64(user_id, "user_id").map(|user_id| (session_id, user_id, status)))
    }

    pub async fn create_session(
        &self,
        session_id: String,
        user_id: u64,
        user_name: String,
        channel_id: u64,
        guild_id: u64,
    ) -> CommunityDbResult<bool> {
        let channel_id = u64_to_i64(channel_id, "channel_id")?;
        let guild_id = u64_to_i64(guild_id, "guild_id")?;
        let Some((user_id, mut tx)) = self.begin_session_action(user_id).await? else {
            return Ok(false);
        };
        create_session_tx(
            &mut tx,
            &session_id,
            user_id,
            &user_name,
            channel_id,
            guild_id,
        )
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn add_message(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
    ) -> CommunityDbResult<FaqMessageWrite> {
        let (session_id, role, content) = (
            session_id.to_string(),
            role.to_string(),
            content.to_string(),
        );
        let mut tx = self.pool.begin().await?;
        let Some(user_id) = sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM bot.faq_chat_sessions WHERE session_id = $1",
        )
        .bind(&session_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(FaqMessageWrite::Missing);
        };
        crate::privacy::lock_user_privacy(&mut tx, user_id).await?;
        if !privacy_write_allowed(&mut tx, user_id).await? {
            return Ok(FaqMessageWrite::PrivacyBlocked);
        }
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM bot.faq_chat_sessions WHERE session_id = $1",
        )
        .bind(&session_id)
        .fetch_optional(&mut *tx)
        .await?;
        match status.as_deref() {
            Some("active") => {}
            Some(_) => return Ok(FaqMessageWrite::Inactive),
            None => return Ok(FaqMessageWrite::Missing),
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO bot.faq_chat_messages(session_id, role, content)
            VALUES ($1, $2, $3)
            "#,
            session_id,
            role,
            content,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let updated = sqlx::query(
            r#"
            UPDATE bot.faq_chat_sessions
               SET last_activity_at = now()
             WHERE session_id = $1 AND status = 'active'
            "#,
        )
        .bind(&session_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted != 1 || updated != 1 {
            return Ok(FaqMessageWrite::Inactive);
        }
        tx.commit().await?;
        Ok(FaqMessageWrite::Stored)
    }

    /// Letzte 10 Nachrichten (chronologisch) für das Gesprächs-Gedächtnis.
    pub async fn recent_messages(&self, session_id: &str) -> Vec<(String, String)> {
        match sqlx::query!(
            r#"
            SELECT role, content
              FROM (
                    SELECT role, content, id
                      FROM bot.faq_chat_messages
                     WHERE session_id = $1
                     ORDER BY id DESC
                     LIMIT 10
                   ) recent
             ORDER BY id ASC
            "#,
            session_id,
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows
                .into_iter()
                .map(|row| (row.role, row.content))
                .collect(),
            Err(err) => {
                tracing::warn!(%err, session_id, "FAQ: Letzte Nachrichten konnten nicht geladen werden");
                Vec::new()
            }
        }
    }

    pub async fn close_session(&self, session_id: &str) -> CommunityDbResult<bool> {
        let mut tx = self.pool.begin().await?;
        let Some((user_id, status)) = sqlx::query_as::<_, (i64, String)>(
            "SELECT user_id, status FROM bot.faq_chat_sessions WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(false);
        };
        crate::privacy::lock_user_privacy(&mut tx, user_id).await?;
        if !privacy_write_allowed(&mut tx, user_id).await? {
            sqlx::query("DELETE FROM bot.faq_chat_sessions WHERE session_id = $1")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(true);
        }
        if status == "active" {
            let updated = sqlx::query(
                "UPDATE bot.faq_chat_sessions SET status = 'closed' WHERE session_id = $1",
            )
            .bind(session_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated != 1 {
                return Ok(false);
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    /// (session_id, channel_id, user_id, guild_id) aller abgelaufenen aktiven Sessions.
    pub async fn expired_sessions(&self) -> CommunityDbResult<Vec<(String, u64, u64, u64)>> {
        let rows = sqlx::query(
            r#"
            SELECT session_id, channel_id, user_id, guild_id
              FROM bot.faq_chat_sessions
             WHERE status = 'active' AND expires_at <= $1
            "#,
        )
        .bind(chrono::Utc::now())
        .fetch_all(&self.pool)
        .await?;
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            use sqlx::Row;
            let session_id: String = row.try_get("session_id")?;
            let channel_id: i64 = row.try_get("channel_id")?;
            let user_id: i64 = row.try_get("user_id")?;
            let guild_id: i64 = row.try_get("guild_id")?;
            if let (Some(channel_id), Some(user_id), Some(guild_id)) = (
                i64_to_u64(channel_id, "channel_id"),
                i64_to_u64(user_id, "user_id"),
                i64_to_u64(guild_id, "guild_id"),
            ) {
                sessions.push((session_id, channel_id, user_id, guild_id));
            }
        }
        Ok(sessions)
    }
}

// ── Discord-Seite ──────────────────────────────────────────────────────────

#[async_trait::async_trait]
pub trait FaqPort: Send + Sync {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String>;
    /// Privaten FAQ-Kanal anlegen (nur User + Bot sichtbar) → channel_id.
    async fn create_faq_channel(
        &self,
        guild_id: u64,
        user_id: u64,
        channel_name: &str,
    ) -> Result<u64, String>;
    async fn send_message(
        &self,
        channel_id: u64,
        content: &str,
        components: Option<serde_json::Value>,
    ) -> Result<u64, String>;
    async fn channel_category(&self, guild_id: u64, channel_id: u64) -> Option<u64>;
    async fn private_faq_channel_owned_by_user(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
    ) -> bool;
    async fn readable_channel_ids(&self, guild_id: u64, user_id: u64) -> BTreeSet<u64>;
    fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool;
    async fn user_name(&self, user_id: u64) -> String;
    async fn delete_channel(&self, channel_id: u64) -> Result<(), String>;
    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String>;
    /// Postet eine Rich-Nachricht (Embed + Components) → message_id (fürs Panel).
    async fn post_rich(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String>;
    /// Editiert eine zuvor gepostete Rich-Nachricht (Panel-Refresh).
    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String>;
    /// Löscht eine Nachricht (Aufräumen eines Duplikat-Panels).
    async fn delete_panel(&self, channel_id: u64, message_id: u64) -> Result<(), String>;
}

#[async_trait::async_trait]
trait TicketClaimStore: Send + Sync {
    async fn claim(&self, ticket_channel_id: u64) -> Result<bool, dl_central_db::CentralDbError>;
}

struct KvTicketClaimStore {
    pool: PgPool,
}

#[async_trait::async_trait]
impl TicketClaimStore for KvTicketClaimStore {
    async fn claim(&self, ticket_channel_id: u64) -> Result<bool, dl_central_db::CentralDbError> {
        kv::set_if_absent(
            &self.pool,
            TICKET_CLAIM_KV_NS,
            &ticket_channel_id.to_string(),
            TICKET_CLAIM_VALUE,
        )
        .await
    }
}

struct TicketOpening {
    author_id: u64,
    messages: Vec<String>,
    started: tokio::time::Instant,
    last_message: tokio::time::Instant,
}

impl TicketOpening {
    fn new(author_id: u64, content: &str, now: tokio::time::Instant) -> Self {
        Self {
            author_id,
            messages: vec![content.to_owned()],
            started: now,
            last_message: now,
        }
    }

    fn push(&mut self, content: &str, now: tokio::time::Instant) {
        let content = content.trim();
        if content.is_empty()
            || self
                .messages
                .iter()
                .map(|message| message.chars().count())
                .sum::<usize>()
                >= TICKET_OPENING_MAX_CHARS
        {
            return;
        }
        self.messages.push(content.to_owned());
        self.last_message = now;
    }

    fn question(self) -> Option<String> {
        let joined = self.messages.join("\n");
        let question: String = joined.chars().take(TICKET_OPENING_MAX_CHARS).collect();
        (!question.trim().is_empty()).then_some(question)
    }
}

#[derive(Clone, Copy)]
struct FaqTurn<'a> {
    guild_id: u64,
    channel_id: u64,
    message_id: Option<u64>,
    images: &'a dl_brain::AttachedImages,
    deadline: tokio::time::Instant,
}

struct FaqAsk<'a> {
    question: &'a str,
    user_id: u64,
    turn: FaqTurn<'a>,
}

pub struct FaqChat {
    pub store: FaqStore,
    pub port: Arc<dyn FaqPort>,
    shadow_channel_id: Option<u64>,
    brain: Arc<dyn dl_brain::AiAnswerer>,
    ticket_claims: Arc<dyn TicketClaimStore>,
    ticket_openings: std::sync::Mutex<HashMap<u64, TicketOpening>>,
    ticket_opening_quiet: Duration,
    ticket_opening_max: Duration,
    ticket_opening_poll: Duration,
    chat_actions: std::sync::Mutex<HashMap<u64, Weak<tokio::sync::Mutex<()>>>>,
    answer_timeout: Duration,
}

impl FaqChat {
    pub fn brain_only(
        pool: PgPool,
        port: Arc<dyn FaqPort>,
        brain: Arc<dyn dl_brain::AiAnswerer>,
        answer_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            ticket_claims: Arc::new(KvTicketClaimStore { pool: pool.clone() }),
            store: FaqStore { pool },
            port,
            shadow_channel_id: Some(LOG_CHANNEL_ID),
            brain,
            ticket_openings: std::sync::Mutex::new(HashMap::new()),
            ticket_opening_quiet: TICKET_OPENING_QUIET,
            ticket_opening_max: TICKET_OPENING_MAX,
            ticket_opening_poll: TICKET_OPENING_POLL,
            chat_actions: std::sync::Mutex::new(HashMap::new()),
            answer_timeout,
        })
    }

    async fn lookup_bound(
        &self,
        ask: FaqAsk<'_>,
        history: Vec<dl_brain::DialogEntry>,
    ) -> (String, Option<serde_json::Value>) {
        let FaqAsk {
            question,
            user_id,
            turn:
                FaqTurn {
                    guild_id,
                    channel_id,
                    message_id,
                    images,
                    deadline,
                },
        } = ask;
        let readable_channel_ids = self.port.readable_channel_ids(guild_id, user_id).await;
        let request = dl_brain::DiscordConversationRequest {
            user_id,
            channel_id,
            guild_id: Some(guild_id),
            task: dl_brain::DiscordConversation::Faq {
                question: question.to_string(),
                history,
                readable_channel_ids,
            },
            images: images.clone(),
            message: message_id.map(|message_id| {
                dl_brain::MessagePlace {
                    guild_id: Some(guild_id),
                    channel_id,
                    message_id,
                }
                .asked_by(
                    self.port.author_is_admin(Some(guild_id), user_id),
                    dl_brain::TextOrigin::AuthorOnly,
                )
            }),
        };
        let reply = dl_brain::answered_by(deadline, self.brain.converse(&request)).await;
        let notice = |kind| self.brain.notice(kind, channel_id).to_owned();
        let mut link_rows = None;
        let (text, decision) = match reply {
            Some(Ok(dl_brain::ConversationReply::Answered { text, actions }))
                if !text.trim().is_empty() =>
            {
                link_rows = crate::concierge_community::link_rows(&actions);
                (
                    dl_brain::links::truncate_utf16(text.trim(), dl_brain::FAQ_ANSWER_UNITS)
                        .to_owned(),
                    "answered",
                )
            }
            Some(Ok(_)) => (notice(dl_brain::BrainNotice::NoAnswer), "no_answer"),
            Some(Err(dl_brain::BrainError::Withheld)) => {
                (dl_brain::BRAIN_OPTED_OUT_TEXT.to_owned(), "opted_out")
            }
            Some(Err(_)) => (notice(dl_brain::BrainNotice::Unavailable), "unavailable"),
            None => (notice(dl_brain::BrainNotice::Timeout), "timeout"),
        };
        tracing::info!(decision, "FAQ: Brain-Antwortentscheidung");
        (text, link_rows)
    }

    async fn lookup_ticket(
        &self,
        question: &str,
        user_id: u64,
        channel_id: u64,
        guild_id: u64,
    ) -> KnowledgeLookup {
        let task = dl_brain::DiscordAnswerTask {
            capability: dl_brain::DiscordAnswerCapability::Ticket,
            channel_id,
        };
        let readable_channel_ids = self.port.readable_channel_ids(guild_id, user_id).await;
        match self
            .brain
            .answer_discord_task_within(question, user_id, &task, &readable_channel_ids)
            .await
        {
            Ok(outcome) => match outcome.split_links().0 {
                dl_brain::BrainOutcome::Answer(text) => KnowledgeLookup::Answer(KnowledgeAnswer {
                    answerable: true,
                    answer: Some(dl_brain::links::truncate_utf16(&text, 1900).to_owned()),
                    sources: Vec::new(),
                }),
                _ => KnowledgeLookup::Unanswerable,
            },
            Err(_) => KnowledgeLookup::Transport,
        }
    }

    fn ticket_openings(&self) -> std::sync::MutexGuard<'_, HashMap<u64, TicketOpening>> {
        self.ticket_openings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn take_ticket_question(&self, channel_id: u64) -> Option<String> {
        self.ticket_openings()
            .remove(&channel_id)
            .and_then(TicketOpening::question)
    }

    async fn wait_ticket_opening(
        self: &Arc<Self>,
        guild_id: u64,
        channel_id: u64,
        author_id: u64,
        shadow_channel_id: u64,
    ) {
        loop {
            tokio::time::sleep(self.ticket_opening_poll).await;
            let question = {
                let mut openings = self.ticket_openings();
                let Some(opening) = openings.get(&channel_id) else {
                    return;
                };
                if opening.last_message.elapsed() < self.ticket_opening_quiet
                    && opening.started.elapsed() < self.ticket_opening_max
                {
                    None
                } else {
                    openings
                        .remove(&channel_id)
                        .and_then(TicketOpening::question)
                }
            };
            if let Some(question) = question {
                self.evaluate_ticket_opening(
                    guild_id,
                    channel_id,
                    author_id,
                    shadow_channel_id,
                    question,
                )
                .await;
                return;
            }
        }
    }

    async fn evaluate_ticket_opening(
        self: &Arc<Self>,
        guild_id: u64,
        channel_id: u64,
        author_id: u64,
        shadow_channel_id: u64,
        question: String,
    ) {
        let question_chars = question.chars().count();
        let outcome = ticket_auto_outcome_from_knowledge(
            self.lookup_ticket(&question, author_id, channel_id, guild_id)
                .await,
        );
        if outcome.answer.is_none() {
            tracing::info!(channel_id, author_id, question_chars, verdict = %outcome.decision, "FAQ-Ticket: Brain hat keine belegte Antwort");
            return;
        }
        let (candidate_status, candidate) = Self::ticket_candidate(&outcome);
        tracing::info!(
            channel_id,
            author_id,
            verdict = outcome.decision,
            candidate_status,
            "FAQ-Ticket-Shadow ausgewertet"
        );
        let content = shadow_ticket_message(channel_id, outcome.decision, &candidate);
        if self
            .port
            .send_message(shadow_channel_id, &content, None)
            .await
            .is_err()
        {
            tracing::warn!(
                channel_id,
                shadow_channel_id,
                verdict = outcome.decision,
                candidate_status,
                shadow_send_status = "failed",
                "FAQ-Ticket-Shadow Versand fehlgeschlagen"
            );
        }
    }

    fn chat_action_lock(&self, channel_id: u64) -> Arc<tokio::sync::Mutex<()>> {
        let mut actions = self.chat_actions.lock().expect("FAQ chat actions");
        actions.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = actions.get(&channel_id).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        actions.insert(channel_id, Arc::downgrade(&lock));
        lock
    }

    /// Postet/editiert das FAQ-Panel im [`PANEL_CHANNEL_ID`] (Port von
    /// `_ensure_panel`). Idempotent über den KV-Store: ist eine Panel-Nachricht
    /// gemerkt, wird sie editiert; nur wenn das fehlschlägt (z. B. gelöscht),
    /// wird eine neue gepostet. Wird beim Start aufgerufen.
    pub async fn ensure_panel(&self) {
        self.publish_panel().await;
    }

    async fn publish_panel(&self) -> PanelOutcome {
        // Selbstheilung: eine frühere (fehlerhafte) Rust-Version merkte die
        // Panel-ID unter dem falschen Key `message_id` und postete dadurch beim
        // Cutover ein Duplikat. Ist dort eine ID gemerkt, die nicht dem
        // kanonischen `panel_msg_id` entspricht, wird das Duplikat gelöscht und
        // der Alt-Key entfernt.
        self.heal_legacy_panel().await;

        let body = panel_body();
        let stored = match self.panel_message_id().await {
            Ok(stored) => stored,
            Err(err) => {
                tracing::warn!(%err, "FAQ: Panel-ID konnte nicht gelesen werden, kein neues Panel gepostet");
                return PanelOutcome::Unknown;
            }
        };
        if let Some(message_id) = stored {
            match self
                .port
                .edit_rich(PANEL_CHANNEL_ID, message_id, body.clone())
                .await
            {
                Ok(true) => {
                    panel_post::clear_pending(&self.store.pool, PANEL_KV_NS).await;
                    return PanelOutcome::Ready(message_id);
                }
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(%err, message_id, "FAQ-Panel-Edit fehlgeschlagen, kein neues Panel gepostet");
                    return PanelOutcome::Ready(message_id);
                }
            }
        }
        match self.unconfirmed_panel().await {
            Ok(Some(message_id)) => {
                if let Err(err) = self
                    .port
                    .edit_rich(PANEL_CHANNEL_ID, message_id, body)
                    .await
                {
                    tracing::warn!(%err, message_id, "Übernommenes FAQ-Panel konnte nicht aktualisiert werden");
                }
                return self.remember_panel(message_id).await;
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, "FAQ: Offener Panel-Post nicht prüfbar, kein neues Panel gepostet");
                return PanelOutcome::Unknown;
            }
        }
        match self.port.post_rich(PANEL_CHANNEL_ID, body).await {
            Ok(message_id) => self.remember_panel(message_id).await,
            Err(err) => {
                tracing::warn!(%err, "FAQ-Panel konnte nicht gepostet werden");
                PanelOutcome::NotPosted
            }
        }
    }

    async fn unconfirmed_panel(&self) -> Result<Option<u64>, String> {
        let pool = &self.store.pool;
        if let Some(since) = panel_post::pending_since(pool, PANEL_KV_NS).await? {
            let found = self
                .port
                .find_own_message(PANEL_CHANNEL_ID, PANEL_BUTTON_ID, since)
                .await?;
            if found.is_some() {
                return Ok(found);
            }
        }
        panel_post::mark_pending(pool, PANEL_KV_NS).await?;
        Ok(None)
    }

    async fn remember_panel(&self, message_id: u64) -> PanelOutcome {
        let Err(err) = kv::set(
            &self.store.pool,
            PANEL_KV_NS,
            PANEL_KV_KEY,
            &message_id.to_string(),
        )
        .await
        else {
            panel_post::clear_pending(&self.store.pool, PANEL_KV_NS).await;
            return PanelOutcome::Ready(message_id);
        };
        tracing::warn!(%err, message_id, "FAQ-Panel-ID konnte nicht gespeichert werden");
        match self.panel_message_id().await {
            Ok(Some(stored)) if stored == message_id => return PanelOutcome::Ready(message_id),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, message_id, "FAQ: Unklar, ob die Panel-ID gespeichert ist, Panel bleibt stehen");
                return PanelOutcome::Unsaved(message_id);
            }
        }
        match self.port.delete_panel(PANEL_CHANNEL_ID, message_id).await {
            Ok(()) => PanelOutcome::Withdrawn,
            Err(err) => {
                tracing::warn!(%err, message_id, "FAQ: Ungespeichertes Panel konnte nicht entfernt werden");
                PanelOutcome::Unsaved(message_id)
            }
        }
    }

    /// `/faqpanel` (Admin): meldet ein bestehendes Panel oder erstellt es neu.
    pub async fn faqpanel_command(&self, guild_id: u64) -> BridgeReply {
        match self.panel_message_id().await {
            Ok(Some(message_id)) => {
                return BridgeReply::ephemeral_text(format!(
                    "✅ FAQ Panel existiert bereits: https://discord.com/channels/{guild_id}/{PANEL_CHANNEL_ID}/{message_id}"
                ));
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, guild_id, "FAQ: Panel-ID konnte bei /faqpanel nicht gelesen werden");
                return BridgeReply::ephemeral_text(
                    "❌ Konnte den Panel-Status gerade nicht aus der Datenbank lesen. Bitte versuch es gleich noch einmal.",
                );
            }
        }
        match self.publish_panel().await {
            PanelOutcome::Ready(message_id) => BridgeReply::ephemeral_text(format!(
                "✅ FAQ Panel wurde erstellt: https://discord.com/channels/{guild_id}/{PANEL_CHANNEL_ID}/{message_id}"
            )),
            PanelOutcome::NotPosted => BridgeReply::ephemeral_text(format!(
                "❌ Ich kann nicht bestätigen, dass das Panel gepostet wurde. Prüf den Channel <#{PANEL_CHANNEL_ID}>. Beim nächsten Aufruf schaue ich dort nach, bevor ich neu poste."
            )),
            PanelOutcome::Withdrawn => BridgeReply::ephemeral_text(
                "❌ Das Panel konnte nicht gespeichert werden und wurde wieder entfernt. Bitte versuch es gleich noch einmal.",
            ),
            PanelOutcome::Unsaved(message_id) => BridgeReply::ephemeral_text(format!(
                "⚠️ Das Panel steht im Channel, konnte aber nicht gespeichert werden: https://discord.com/channels/{guild_id}/{PANEL_CHANNEL_ID}/{message_id}\nBeim nächsten Aufruf übernehme ich es, du musst nichts löschen."
            )),
            PanelOutcome::Unknown => BridgeReply::ephemeral_text(
                "❌ Konnte den Panel-Status gerade nicht prüfen und habe nichts neu gepostet. Bitte prüf den Kanal direkt.",
            ),
        }
    }

    /// Gemerkte Panel-Message-ID aus dem KV-Store.
    async fn panel_message_id(&self) -> Result<Option<u64>, String> {
        let raw = kv::get(&self.store.pool, PANEL_KV_NS, PANEL_KV_KEY)
            .await
            .map_err(|err| err.to_string())?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        match raw.parse::<u64>() {
            Ok(id) => Ok(Some(id)),
            Err(err) => {
                tracing::warn!(%err, raw = %raw, "FAQ: Ungültige Panel-ID im KV-Store, wird als fehlend behandelt");
                Ok(None)
            }
        }
    }

    /// Entfernt ein unter dem alten Key (`message_id`) gemerktes Duplikat-Panel.
    async fn heal_legacy_panel(&self) {
        const LEGACY_KEY: &str = "message_id";
        let legacy_raw = match kv::get(&self.store.pool, PANEL_KV_NS, LEGACY_KEY).await {
            Ok(value) => value,
            Err(err) => {
                tracing::warn!(%err, "FAQ: Legacy-Panel-Schlüssel konnte nicht gelesen werden, Panel bleibt unberührt");
                return;
            }
        };
        let Some(legacy_raw) = legacy_raw else {
            return;
        };
        let Ok(legacy_id) = legacy_raw.parse::<u64>() else {
            tracing::warn!(raw = %legacy_raw, "FAQ: Ungültige Legacy-Panel-ID im KV-Store, Panel bleibt unberührt");
            return;
        };
        let canonical = match self.panel_message_id().await {
            Ok(canonical) => canonical,
            Err(err) => {
                tracing::warn!(%err, legacy_id, "FAQ: Kanonische Panel-ID konnte nicht gelesen werden, Legacy-Panel bleibt unberührt");
                return;
            }
        };
        if canonical != Some(legacy_id) {
            if let Err(err) = self.port.delete_panel(PANEL_CHANNEL_ID, legacy_id).await {
                tracing::warn!(%err, legacy_id, "FAQ: Duplikat-Panel konnte nicht gelöscht werden");
                return;
            }
            tracing::info!(legacy_id, "FAQ: Duplikat-Panel aus Cutover-Bug gelöscht");
        }
        if let Err(err) = kv::delete(&self.store.pool, PANEL_KV_NS, LEGACY_KEY).await {
            tracing::warn!(%err, legacy_id, "FAQ: Legacy-Panel-Schlüssel konnte nicht entfernt werden");
        }
    }

    async fn answer_statefully(
        &self,
        session_id: &str,
        question: &str,
        turn: FaqTurn<'_>,
    ) -> Result<FaqMessageWrite, FaqAnswerDeliveryError> {
        let FaqTurn {
            channel_id,
            deadline,
            ..
        } = turn;
        let _stateful_turn = tokio::time::timeout_at(deadline, acquire_stateful_support_turn())
            .await
            .ok();
        let (user_id, dialog) = match self.faq_dialog(session_id).await? {
            Ok(found) => found,
            Err(write) => return Ok(write),
        };
        let (answer, link_rows) = self
            .lookup_bound(
                FaqAsk {
                    question,
                    user_id: u64::try_from(user_id).map_err(|_| sqlx::Error::RowNotFound)?,
                    turn,
                },
                dialog,
            )
            .await;
        let stored = self
            .stored_turn(session_id, user_id, question, &answer)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%err, channel_id, "FAQ: Antwort wird ohne Speicherung gesendet");
                None
            });
        let Some(tx) = stored else {
            return match tokio::time::timeout(
                FAQ_DISCORD_IO_TIMEOUT,
                self.port.send_message(channel_id, &answer, link_rows),
            )
            .await
            {
                Ok(Ok(_)) => Ok(FaqMessageWrite::SentUnstored),
                Ok(Err(err)) => {
                    tracing::warn!(%err, channel_id, "FAQ: Ungespeicherte Antwort konnte nicht gesendet werden");
                    Err(FaqAnswerDeliveryError::CleanupUncertain(format!(
                        "unstored answer delivery uncertain: {err}"
                    )))
                }
                Err(_) => {
                    tracing::warn!(
                        channel_id,
                        timeout_secs = FAQ_DISCORD_IO_TIMEOUT.as_secs(),
                        "FAQ: Versand der ungespeicherten Antwort hat Zeitlimit überschritten"
                    );
                    Err(FaqAnswerDeliveryError::CleanupUncertain(
                        "unstored answer delivery timeout".to_string(),
                    ))
                }
            };
        };
        let message_id = match tokio::time::timeout(
            FAQ_DISCORD_IO_TIMEOUT,
            self.port.send_message(channel_id, &answer, link_rows),
        )
        .await
        {
            Ok(Ok(message_id)) => message_id,
            Ok(Err(err)) => {
                return Err(FaqAnswerDeliveryError::CleanupUncertain(format!(
                    "answer delivery uncertain: {err}"
                )))
            }
            Err(_) => {
                return Err(FaqAnswerDeliveryError::CleanupUncertain(
                    "answer delivery timeout".to_string(),
                ))
            }
        };
        if let Err(err) = tx.commit().await {
            tracing::error!(channel_id, message_id, %err, "FAQ: Antwort-Commit unsicher; sichtbare Antwort wird nicht destruktiv entfernt");
            return Err(FaqAnswerDeliveryError::CleanupUncertain(err.to_string()));
        }
        Ok(FaqMessageWrite::Stored)
    }

    async fn stored_turn(
        &self,
        session_id: &str,
        user_id: i64,
        question: &str,
        answer: &str,
    ) -> CommunityDbResult<Option<Transaction<'_, Postgres>>> {
        let mut tx = self.store.pool.begin().await?;
        if faq_turn_writable(&mut tx, session_id, user_id).await? != FaqMessageWrite::Stored {
            return Ok(None);
        }
        for (role, content) in [("user", question), ("assistant", answer)] {
            sqlx::query(
                "INSERT INTO bot.faq_chat_messages(session_id, role, content)
                 VALUES($1, $2, $3)",
            )
            .bind(session_id)
            .bind(role)
            .bind(content)
            .execute(&mut *tx)
            .await?;
        }
        let updated = sqlx::query(
            "UPDATE bot.faq_chat_sessions
                SET last_activity_at = now()
              WHERE session_id = $1 AND status = 'active'",
        )
        .bind(session_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        Ok((updated == 1).then_some(tx))
    }

    async fn faq_dialog(
        &self,
        session_id: &str,
    ) -> Result<Result<(i64, Vec<dl_brain::DialogEntry>), FaqMessageWrite>, FaqAnswerDeliveryError>
    {
        let mut tx = self.store.pool.begin().await?;
        let Some(user_id) = sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM bot.faq_chat_sessions WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(Err(FaqMessageWrite::Missing));
        };
        match faq_turn_writable(&mut tx, session_id, user_id).await? {
            FaqMessageWrite::Stored => {}
            write => return Ok(Err(write)),
        }
        let history = sqlx::query_as::<_, (String, String, Option<i64>)>(
            "SELECT role, content, sent_at_unix
               FROM (
                     SELECT role, content, id,
                            EXTRACT(EPOCH FROM created_at)::BIGINT AS sent_at_unix
                       FROM bot.faq_chat_messages
                      WHERE session_id = $1 AND role IN ('user', 'assistant')
                      ORDER BY id DESC
                      LIMIT $2
                    ) recent
              ORDER BY id ASC",
        )
        .bind(session_id)
        .bind(FAQ_HISTORY_TURNS - 1)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let dialog = history
            .into_iter()
            .map(|(role, text, sent_at_unix)| dl_brain::DialogEntry {
                speaker: if role == "assistant" {
                    dl_brain::DialogSpeaker::Assistant
                } else {
                    dl_brain::DialogSpeaker::User
                },
                text,
                sent_at_unix,
            })
            .collect();
        Ok(Ok((user_id, dialog)))
    }

    async fn discard_created_channel(&self, channel_id: u64) -> bool {
        match tokio::time::timeout(
            FAQ_DISCORD_CLEANUP_TIMEOUT,
            self.port.delete_channel(channel_id),
        )
        .await
        {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                tracing::warn!(%err, channel_id, "FAQ: Verwaisten Kanal konnte nicht entfernt werden");
                false
            }
            Err(_) => {
                tracing::warn!(
                    channel_id,
                    timeout_secs = FAQ_DISCORD_CLEANUP_TIMEOUT.as_secs(),
                    "FAQ: Kanal-Cleanup hat Zeitlimit ueberschritten"
                );
                false
            }
        }
    }

    async fn discard_created_channel_or_mark_uncertain(
        &self,
        channel_id: u64,
        tx: Option<Transaction<'static, Postgres>>,
        user_id: i64,
        guild_id: i64,
    ) -> bool {
        if self.discard_created_channel(channel_id).await {
            return true;
        }
        let marked = match tx {
            Some(tx) => finish_faq_session_uncertain(&self.store.pool, tx, user_id, guild_id).await,
            None => persist_faq_session_uncertain(&self.store.pool, user_id, guild_id).await,
        };
        if !marked {
            tracing::error!(user_id, channel_id, "FAQ: Wiederholungsschutz nach fehlgeschlagenem Kanal-Cleanup konnte nicht gespeichert werden");
        }
        false
    }

    fn ticket_candidate(outcome: &TicketAutoOutcome) -> (&'static str, String) {
        match &outcome.answer {
            Some(answer) => ("generated", answer.clone()),
            None => ("unavailable", TICKET_CANDIDATE_UNAVAILABLE.to_string()),
        }
    }

    /// Frage im FAQ-Kanal beantworten (vom Message-Subscriber gerufen).
    pub async fn handle_chat_message(
        self: &Arc<Self>,
        guild_id: u64,
        channel_id: u64,
        author_id: u64,
        _author_name: &str,
        content: &str,
    ) -> bool {
        self.handle_chat_message_with_images(
            guild_id,
            channel_id,
            author_id,
            None,
            content,
            &dl_brain::AttachedImages::default(),
        )
        .await
    }

    pub async fn handle_chat_message_with_images(
        self: &Arc<Self>,
        guild_id: u64,
        channel_id: u64,
        author_id: u64,
        message_id: Option<u64>,
        content: &str,
        images: &dl_brain::AttachedImages,
    ) -> bool {
        let deadline = tokio::time::Instant::now() + self.answer_timeout;
        let action = self.chat_action_lock(channel_id);
        let _guard = action.lock().await;
        let content = if content.trim().is_empty() && !images.is_empty() {
            dl_brain::IMAGE_ONLY_QUESTION
        } else {
            content
        };
        let turn = FaqTurn {
            guild_id,
            channel_id,
            message_id,
            images,
            deadline,
        };
        self.handle_chat_message_inner(turn, author_id, content)
            .await
    }

    pub async fn owns_message(&self, event: &dl_discord::MessageEvent) -> bool {
        let guild_id = event.guild_id.unwrap_or_default();
        match self
            .store
            .active_session_in_channel_checked(event.channel_id)
            .await
        {
            Ok(Some(_)) => return true,
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, channel_id = event.channel_id, "FAQ: Session-Besitzprüfung fehlgeschlagen");
            }
        }
        self.port
            .private_faq_channel_owned_by_user(guild_id, event.channel_id, event.author_id)
            .await
    }

    async fn handle_chat_message_inner(
        self: &Arc<Self>,
        turn: FaqTurn<'_>,
        author_id: u64,
        content: &str,
    ) -> bool {
        let FaqTurn {
            guild_id,
            channel_id,
            images,
            ..
        } = turn;
        let (session_id, owner_id) = match self
            .store
            .active_session_in_channel_checked(channel_id)
            .await
        {
            Ok(Some((session_id, owner_id, status))) if status == "active" => {
                (session_id, owner_id)
            }
            Ok(Some(_)) => return true,
            Ok(None) => {
                if !self
                    .port
                    .private_faq_channel_owned_by_user(guild_id, channel_id, author_id)
                    .await
                {
                    return false;
                }
                if let Some(question) =
                    dl_brain::question_or_image_default(content, !images.is_empty())
                {
                    let (answer, link_rows) = self
                        .lookup_bound(
                            FaqAsk {
                                question: &question,
                                user_id: author_id,
                                turn,
                            },
                            Vec::new(),
                        )
                        .await;
                    if let Err(err) = self.port.send_message(channel_id, &answer, link_rows).await {
                        tracing::warn!(%err, channel_id, "FAQ: Antwort konnte nicht gesendet werden");
                    }
                }
                return true;
            }
            Err(err) => {
                tracing::warn!(%err, channel_id, "FAQ: Session konnte nicht sicher geprueft werden");
                if !self
                    .port
                    .private_faq_channel_owned_by_user(guild_id, channel_id, author_id)
                    .await
                {
                    return false;
                }
                if let Err(send_err) = self
                    .port
                    .send_message(channel_id, FAQ_MESSAGE_ERROR_TEXT, None)
                    .await
                {
                    tracing::warn!(%send_err, channel_id, "FAQ: Fehlerhinweis konnte nicht gesendet werden");
                }
                return true;
            }
        };
        if !self
            .port
            .private_faq_channel_owned_by_user(guild_id, channel_id, owner_id)
            .await
        {
            tracing::warn!(
                guild_id,
                channel_id,
                owner_id,
                "FAQ: Stateful-Antwort wegen unsicherer Kanal-Privatheit verworfen"
            );
            return true;
        }
        if author_id != owner_id {
            return true; // Kanal gehört dem FAQ-System, aber fremde Nachricht
        }
        let Some(question) = dl_brain::question_or_image_default(content, !images.is_empty())
        else {
            return true;
        };
        let question = question.as_str();
        match self.answer_statefully(&session_id, question, turn).await {
            Ok(FaqMessageWrite::Stored) => {}
            Ok(FaqMessageWrite::PrivacyBlocked | FaqMessageWrite::Missing) => {
                let (stateless_answer, link_rows) = self
                    .lookup_bound(
                        FaqAsk {
                            question,
                            user_id: author_id,
                            turn,
                        },
                        Vec::new(),
                    )
                    .await;
                if let Err(err) = self
                    .port
                    .send_message(channel_id, &stateless_answer, link_rows)
                    .await
                {
                    tracing::warn!(%err, channel_id, "FAQ: Stateless-Antwort konnte nicht gesendet werden");
                }
                return true;
            }
            Ok(FaqMessageWrite::Inactive | FaqMessageWrite::SentUnstored) => return true,
            Err(FaqAnswerDeliveryError::CleanupUncertain(err)) => {
                tracing::error!(%err, author_id, "FAQ: Antwort-Cleanup ist unsicher");
                if let Err(send_err) = self
                    .port
                    .send_message(channel_id, FAQ_MESSAGE_UNCERTAIN_TEXT, None)
                    .await
                {
                    tracing::warn!(%send_err, channel_id, "FAQ: Unsicherheitshinweis konnte nicht gesendet werden");
                }
                return true;
            }
            Err(err) => {
                tracing::warn!(%err, author_id, "FAQ: Assistant-Nachricht konnte nicht gespeichert werden");
                if let Err(send_err) = self
                    .port
                    .send_message(channel_id, FAQ_MESSAGE_ERROR_TEXT, None)
                    .await
                {
                    tracing::warn!(%send_err, channel_id, "FAQ: Fehlerhinweis konnte nicht gesendet werden");
                }
                return true;
            }
        }
        true
    }

    async fn handle_event(
        self: &Arc<Self>,
        owners: &crate::brain_reply_owner::BrainReplyOwners,
        event: &dl_discord::MessageEvent,
    ) {
        let handled = owners
            .may_reply(crate::brain_reply_owner::BrainReplier::Faq, event)
            .await
            && self
                .handle_chat_message_with_images(
                    event.guild_id.unwrap_or_default(),
                    event.channel_id,
                    event.author_id,
                    Some(event.message_id),
                    &event.content,
                    &dl_brain::AttachedImages::new(
                        event.channel_id,
                        event.image_attachment_urls.clone(),
                    ),
                )
                .await;
        if !handled {
            self.handle_ticket_message(
                event.guild_id.unwrap_or_default(),
                event.channel_id,
                event.author_id,
                &event.content,
            )
            .await;
        }
    }

    /// Ticket-Auto-Helfer: erste Nachricht eines Ticket-Kanals prüfen.
    pub async fn handle_ticket_message(
        self: &Arc<Self>,
        guild_id: u64,
        channel_id: u64,
        author_id: u64,
        content: &str,
    ) {
        if guild_id == 0 {
            return;
        }
        if self.port.channel_category(guild_id, channel_id).await
            != Some(TICKET_AUTO_HELP_CATEGORY_ID)
        {
            return;
        }
        let problem = content.trim();
        if problem.is_empty() {
            return;
        }
        let question_chars = problem.chars().count();
        let Some(shadow_channel_id) = self.shadow_channel_id else {
            let (verdict, confidence, absent) = ("uncertain", "none", "absent");
            tracing::warn!(
                question_chars,
                verdict = %verdict,
                confidence = %confidence,
                retrieval_score = %absent,
                reason = %SHADOW_NOT_CONFIGURED,
                sources = %absent,
                error_class = %SHADOW_NOT_CONFIGURED,
                channel_id,
                author_id,
                "FAQ-Ticket-Auto-Hilfe fail-closed"
            );
            return;
        };
        // Fehlkonfiguration: Shadow-Kanal == Ticket-Kanal. Ein Post würde die Bot-Antwort
        // sichtbar ins Mitglieder-Ticket schreiben. Fail-closed: kein Knowledge, kein Post.
        if shadow_channel_id == channel_id {
            let (verdict, confidence, absent) = ("uncertain", "none", "absent");
            tracing::warn!(
                question_chars,
                verdict = %verdict,
                confidence = %confidence,
                retrieval_score = %absent,
                reason = %SHADOW_EQUALS_TICKET,
                sources = %absent,
                error_class = %SHADOW_EQUALS_TICKET,
                channel_id,
                author_id,
                "FAQ-Ticket-Auto-Hilfe fail-closed"
            );
            return;
        }
        if shadow_channel_id != LOG_CHANNEL_ID {
            let (verdict, confidence, absent) = ("uncertain", "none", "absent");
            tracing::warn!(
                question_chars,
                verdict = %verdict,
                confidence = %confidence,
                retrieval_score = %absent,
                reason = %SHADOW_NOT_ALLOWLISTED,
                sources = %absent,
                error_class = %SHADOW_NOT_ALLOWLISTED,
                channel_id,
                author_id,
                shadow_channel_id,
                "FAQ-Ticket-Auto-Hilfe fail-closed"
            );
            return;
        }
        {
            let mut openings = self.ticket_openings();
            if let Some(opening) = openings.get_mut(&channel_id) {
                if opening.author_id == author_id {
                    opening.push(problem, tokio::time::Instant::now());
                }
                return;
            }
            openings.insert(
                channel_id,
                TicketOpening::new(author_id, problem, tokio::time::Instant::now()),
            );
        }
        match self.ticket_claims.claim(channel_id).await {
            Ok(true) => {}
            Ok(false) => {
                self.ticket_openings().remove(&channel_id);
                return;
            }
            Err(_) => {
                self.ticket_openings().remove(&channel_id);
                tracing::warn!(
                    guild_id,
                    channel_id,
                    author_id,
                    reason = %TICKET_CLAIM_FAILED,
                    error_class = %TICKET_CLAIM_FAILED,
                    "FAQ-Ticket-Auto-Hilfe fail-closed"
                );
                return;
            }
        }
        if self.ticket_opening_quiet.is_zero() {
            if let Some(question) = self.take_ticket_question(channel_id) {
                self.evaluate_ticket_opening(
                    guild_id,
                    channel_id,
                    author_id,
                    shadow_channel_id,
                    question,
                )
                .await;
            }
            return;
        }
        let faq = self.clone();
        tokio::spawn(async move {
            faq.wait_ticket_opening(guild_id, channel_id, author_id, shadow_channel_id)
                .await;
        });
    }

    /// Abgelaufene Sessions schließen (1-h-Loop).
    pub async fn cleanup_expired(&self) {
        let expired = match self.store.expired_sessions().await {
            Ok(expired) => expired,
            Err(err) => {
                tracing::warn!(%err, "FAQ: Abgelaufene Sessions konnten nicht geladen werden, neuer Versuch in einer Stunde");
                return;
            }
        };
        for (session_id, channel_id, user_id, guild_id) in expired {
            let chat_action = self.chat_action_lock(channel_id);
            let _chat_guard = chat_action.lock().await;
            let _stateful_turn = acquire_stateful_support_turn().await;
            let mut tx = match self.store.pool.begin().await {
                Ok(tx) => tx,
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-Transaktion konnte nicht gestartet werden");
                    continue;
                }
            };
            let db_user_id = match u64_to_i64(user_id, "user_id") {
                Ok(user_id) => user_id,
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-User-ID ungueltig");
                    continue;
                }
            };
            let db_channel_id = match u64_to_i64(channel_id, "channel_id") {
                Ok(channel_id) => channel_id,
                Err(err) => {
                    tracing::warn!(%err, channel_id, "FAQ: Timeout-Channel-ID ungueltig");
                    continue;
                }
            };
            if let Err(err) = crate::privacy::lock_user_privacy(&mut tx, db_user_id).await {
                tracing::warn!(%err, user_id, "FAQ: Timeout-Privacy-Lock fehlgeschlagen");
                continue;
            }
            match privacy_write_allowed(&mut tx, db_user_id).await {
                Ok(false) => {
                    if let Err(err) = sqlx::query(
                        "DELETE FROM bot.faq_chat_sessions WHERE session_id = $1 AND user_id = $2",
                    )
                    .bind(&session_id)
                    .bind(db_user_id)
                    .execute(&mut *tx)
                    .await
                    {
                        tracing::warn!(%err, user_id, "FAQ: Tombstone-Session konnte nicht entfernt werden");
                        continue;
                    }
                    if let Err(err) = tx.commit().await {
                        tracing::warn!(%err, user_id, "FAQ: Tombstone-Session-Loeschung konnte nicht abgeschlossen werden");
                    }
                    continue;
                }
                Ok(true) => {}
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-Privacy-Status konnte nicht geprueft werden");
                    continue;
                }
            }
            let updated = match sqlx::query(
                "UPDATE bot.faq_chat_sessions
                    SET status = 'closed'
                  WHERE session_id = $1 AND user_id = $2 AND status = 'active'",
            )
            .bind(&session_id)
            .bind(db_user_id)
            .execute(&mut *tx)
            .await
            {
                Ok(result) => result.rows_affected(),
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-Session konnte nicht geschlossen werden");
                    continue;
                }
            };
            if updated != 1 {
                continue;
            }
            if let Err(err) = tx.commit().await {
                tracing::warn!(%err, user_id, "FAQ: Timeout-Transaktion konnte nicht abgeschlossen werden");
            }

            // Erst nach einem frischen Read-back unter dem Privacy-Lock senden. So kann
            // weder ein unklarer Commit eine sichtbare Doppel-Nachricht erzeugen noch
            // ein gleichzeitig laufendes Opt-out zwischen Pruefung und Nachricht geraten.
            let mut verify_tx = match self.store.pool.begin().await {
                Ok(tx) => tx,
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-Abschluss konnte nicht verifiziert werden");
                    continue;
                }
            };
            if let Err(err) = crate::privacy::lock_user_privacy(&mut verify_tx, db_user_id).await {
                tracing::warn!(%err, user_id, "FAQ: Timeout-Verifikation konnte Privacy-Lock nicht setzen");
                continue;
            }
            let may_notify = match privacy_write_allowed(&mut verify_tx, db_user_id).await {
                Ok(true) => match sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(
                         SELECT 1 FROM bot.faq_chat_sessions
                          WHERE session_id = $1
                            AND user_id = $2
                            AND channel_id = $3
                            AND status = 'closed'
                     )",
                )
                .bind(&session_id)
                .bind(db_user_id)
                .bind(db_channel_id)
                .fetch_one(&mut *verify_tx)
                .await
                {
                    Ok(closed) => closed,
                    Err(err) => {
                        tracing::warn!(%err, user_id, "FAQ: Timeout-Abschluss konnte nicht gelesen werden");
                        false
                    }
                },
                Ok(false) => false,
                Err(err) => {
                    tracing::warn!(%err, user_id, "FAQ: Timeout-Privacy-Status konnte nicht erneut geprueft werden");
                    false
                }
            };
            if !may_notify {
                continue;
            }
            if !self
                .port
                .private_faq_channel_owned_by_user(guild_id, channel_id, user_id)
                .await
            {
                tracing::warn!(
                    channel_id,
                    user_id,
                    "FAQ: Timeout-Nachricht wegen unsicherer Kanal-Privatheit verworfen"
                );
                continue;
            }
            match tokio::time::timeout(
                FAQ_DISCORD_IO_TIMEOUT,
                self.port
                    .send_message(channel_id, FAQ_TIMEOUT_PENDING_TEXT, None),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(%err, user_id, channel_id, "FAQ: Timeout-Nachricht-Zustellung unsicher; Session ist geschlossen");
                }
                Err(_) => {
                    tracing::warn!(user_id, channel_id, timeout_secs = FAQ_DISCORD_IO_TIMEOUT.as_secs(), "FAQ: Timeout-Nachricht hat Zeitlimit ueberschritten; Session ist geschlossen");
                }
            }
            if let Err(err) = verify_tx.commit().await {
                tracing::warn!(%err, user_id, "FAQ: Read-only Timeout-Verifikation konnte nicht abgeschlossen werden");
            }
        }
    }
}

// ── Interaction-Handler ────────────────────────────────────────────────────

struct FaqHandler {
    faq: Arc<FaqChat>,
}

#[async_trait::async_trait]
impl InteractionHandler for FaqHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        // /faqpanel (Admin): Panel posten/melden.
        if interaction.command == "faqpanel" {
            if interaction.guild_id == 0 {
                return BridgeReply::ephemeral_text("❌ Das funktioniert nur auf dem Server.");
            }
            return self.faq.faqpanel_command(interaction.guild_id).await;
        }

        // Start über den Panel-Button ODER den /faq-Slash-Command.
        if interaction.custom_id == "faq_chat:start" || interaction.command == "faq" {
            if interaction.guild_id == 0 {
                return BridgeReply::ephemeral_text("❌ Das funktioniert nur auf dem Server.");
            }
            let _stateful_turn = acquire_stateful_support_turn().await;
            let (db_user_id, mut tx) = match self
                .faq
                .store
                .begin_session_action(interaction.user_id)
                .await
            {
                Ok(Some(action)) => action,
                Ok(None) => return BridgeReply::ephemeral_text(FAQ_PRIVACY_BLOCK_TEXT),
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Privacy-Status konnte nicht geprüft werden");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
            };
            let uncertain = match uncertain_session_of_user_tx(&mut tx, db_user_id).await {
                Ok(uncertain) => uncertain,
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Unsicherheitsmarker konnte nicht geprueft werden");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
            };
            if uncertain {
                if let Err(err) = tx.commit().await {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Unsicherheitspruefung konnte nicht abgeschlossen werden");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
                return BridgeReply::ephemeral_text(FAQ_SESSION_UNCERTAIN_TEXT);
            }
            let active = match active_session_of_user_tx(&mut tx, db_user_id).await {
                Ok(active) => active,
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Aktive Session konnte nicht geprüft werden");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
            };
            if let Some((_, channel_id)) = active {
                if let Err(err) = tx.commit().await {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Session-Prüfung konnte nicht abgeschlossen werden");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
                if !self
                    .faq
                    .port
                    .private_faq_channel_owned_by_user(
                        interaction.guild_id,
                        channel_id,
                        interaction.user_id,
                    )
                    .await
                {
                    tracing::warn!(
                        guild_id = interaction.guild_id,
                        channel_id,
                        user_id = interaction.user_id,
                        "FAQ: Aktive Session wegen unsicherer Kanal-Privatheit nicht verlinkt"
                    );
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
                return BridgeReply::ephemeral_text(format!(
                    "❌ Du hast bereits einen aktiven Chat: <#{channel_id}>"
                ));
            }
            let db_guild_id = match u64_to_i64(interaction.guild_id, "guild_id") {
                Ok(value) => value,
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, guild_id = interaction.guild_id, "FAQ: Guild-ID ist ungueltig");
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
            };
            let user_name = match tokio::time::timeout(
                FAQ_DISCORD_IO_TIMEOUT,
                self.faq.port.user_name(interaction.user_id),
            )
            .await
            {
                Ok(user_name) => user_name,
                Err(_) => {
                    tracing::warn!(
                        user_id = interaction.user_id,
                        timeout_secs = FAQ_DISCORD_IO_TIMEOUT.as_secs(),
                        "FAQ: Username-Lookup hat Zeitlimit ueberschritten"
                    );
                    return BridgeReply::ephemeral_text(FAQ_SESSION_ERROR_TEXT);
                }
            };
            let channel_name = format!("faq-{}", user_name.to_lowercase().replace(' ', "-"));
            let channel_id = match tokio::time::timeout(
                FAQ_DISCORD_IO_TIMEOUT,
                self.faq.port.create_faq_channel(
                    interaction.guild_id,
                    interaction.user_id,
                    &channel_name,
                ),
            )
            .await
            {
                Ok(Ok(id)) => id,
                Ok(Err(err)) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Kanalanlage fehlgeschlagen oder unsicher");
                    if !finish_faq_session_uncertain(
                        &self.faq.store.pool,
                        tx,
                        db_user_id,
                        db_guild_id,
                    )
                    .await
                    {
                        tracing::error!(user_id = interaction.user_id, "FAQ: Wiederholungsschutz nach unsicherer Kanalanlage konnte nicht gespeichert werden");
                    }
                    return BridgeReply::ephemeral_text(FAQ_SESSION_UNCERTAIN_TEXT);
                }
                Err(_) => {
                    tracing::warn!(
                        user_id = interaction.user_id,
                        timeout_secs = FAQ_DISCORD_IO_TIMEOUT.as_secs(),
                        "FAQ: Kanalanlage hat Zeitlimit ueberschritten; Zustand unsicher"
                    );
                    if !finish_faq_session_uncertain(
                        &self.faq.store.pool,
                        tx,
                        db_user_id,
                        db_guild_id,
                    )
                    .await
                    {
                        tracing::error!(user_id = interaction.user_id, "FAQ: Wiederholungsschutz nach Kanalanlage-Timeout konnte nicht gespeichert werden");
                    }
                    return BridgeReply::ephemeral_text(FAQ_SESSION_UNCERTAIN_TEXT);
                }
            };
            let session_id = format!(
                "faq-{}-{}",
                interaction.user_id,
                chrono::Utc::now().format("%Y%m%d%H%M%S")
            );
            let db_channel_id = match u64_to_i64(channel_id, "channel_id") {
                Ok(value) => value,
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, channel_id, "FAQ: Kanal-ID ist ungueltig");
                    return BridgeReply::ephemeral_text(
                        if self
                            .faq
                            .discard_created_channel_or_mark_uncertain(
                                channel_id,
                                Some(tx),
                                db_user_id,
                                db_guild_id,
                            )
                            .await
                        {
                            FAQ_SESSION_ERROR_TEXT
                        } else {
                            FAQ_SESSION_UNCERTAIN_TEXT
                        },
                    );
                }
            };
            if let Err(err) = create_session_tx(
                &mut tx,
                &session_id,
                db_user_id,
                &user_name,
                db_channel_id,
                db_guild_id,
            )
            .await
            {
                tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Session konnte nicht gespeichert werden");
                return BridgeReply::ephemeral_text(
                    if self
                        .faq
                        .discard_created_channel_or_mark_uncertain(
                            channel_id,
                            Some(tx),
                            db_user_id,
                            db_guild_id,
                        )
                        .await
                    {
                        FAQ_SESSION_ERROR_TEXT
                    } else {
                        FAQ_SESSION_UNCERTAIN_TEXT
                    },
                );
            }
            let welcome = format!(
                "👋 **{user_name}**, willkommen zum Concierge-Chat!\n\n\
Stell mir Fragen zum Server, zu Kanälen, Rollen, Bots oder Deadlock.\n\
Ich kann mich an unsere Unterhaltung erinnern - du kannst auch Rückfragen stellen.\n\n\
⏱️ Dieser Chat wird nach 24 Stunden automatisch geschlossen.\n\
🛑 Du kannst den Chat jederzeit mit dem Button unten beenden."
            );
            let close_button = json!([{ "type": 1, "components": [{
                "type": 2, "style": 4, "label": "Chat beenden",
                "custom_id": format!("faq_chat:close:{session_id}"),
            }]}]);
            match tokio::time::timeout(
                FAQ_DISCORD_IO_TIMEOUT,
                self.faq
                    .port
                    .send_message(channel_id, &welcome, Some(close_button)),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(%err, user_id = interaction.user_id, channel_id, "FAQ: Willkommen-Zustellung fehlgeschlagen oder unsicher");
                    return BridgeReply::ephemeral_text(
                        if self
                            .faq
                            .discard_created_channel_or_mark_uncertain(
                                channel_id,
                                Some(tx),
                                db_user_id,
                                db_guild_id,
                            )
                            .await
                        {
                            FAQ_SESSION_ERROR_TEXT
                        } else {
                            FAQ_SESSION_UNCERTAIN_TEXT
                        },
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        user_id = interaction.user_id,
                        channel_id,
                        timeout_secs = FAQ_DISCORD_IO_TIMEOUT.as_secs(),
                        "FAQ: Willkommen-Zustellung hat Zeitlimit ueberschritten"
                    );
                    return BridgeReply::ephemeral_text(
                        if self
                            .faq
                            .discard_created_channel_or_mark_uncertain(
                                channel_id,
                                Some(tx),
                                db_user_id,
                                db_guild_id,
                            )
                            .await
                        {
                            FAQ_SESSION_ERROR_TEXT
                        } else {
                            FAQ_SESSION_UNCERTAIN_TEXT
                        },
                    );
                }
            }
            if let Err(err) = tx.commit().await {
                tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Session-Transaktion konnte nicht abgeschlossen werden");
                let resolution = match reconcile_faq_session_commit(
                    &self.faq.store.pool,
                    &session_id,
                    db_user_id,
                    db_channel_id,
                    db_guild_id,
                )
                .await
                {
                    Ok(resolution) => resolution,
                    Err(reconcile_err) => {
                        tracing::error!(%reconcile_err, user_id = interaction.user_id, channel_id, "FAQ: Session nach Commit-Fehler nicht sicher verifizierbar");
                        FaqSessionCommitResolution::Uncertain
                    }
                };
                return match resolution {
                    FaqSessionCommitResolution::Committed => BridgeReply::ephemeral_text(format!(
                        "✅ Dein Concierge-Chat wurde erstellt: <#{channel_id}>\n\nStell deine Frage(n) dort."
                    )),
                    FaqSessionCommitResolution::RolledBack => BridgeReply::ephemeral_text(
                        if self
                            .faq
                            .discard_created_channel_or_mark_uncertain(
                                channel_id,
                                None,
                                db_user_id,
                                db_guild_id,
                            )
                            .await
                        {
                            FAQ_SESSION_ERROR_TEXT
                        } else {
                            FAQ_SESSION_UNCERTAIN_TEXT
                        },
                    ),
                    FaqSessionCommitResolution::Uncertain => {
                        if !persist_faq_session_uncertain(
                            &self.faq.store.pool,
                            db_user_id,
                            db_guild_id,
                        )
                        .await
                        {
                            tracing::error!(user_id = interaction.user_id, channel_id, "FAQ: Wiederholungsschutz nach unsicherem Session-Commit konnte nicht gespeichert werden");
                        }
                        BridgeReply::ephemeral_text(FAQ_SESSION_UNCERTAIN_TEXT)
                    }
                };
            }
            return BridgeReply::ephemeral_text(format!(
                "✅ Dein Concierge-Chat wurde erstellt: <#{channel_id}>\n\nStell deine Frage(n) dort."
            ));
        }

        // faq_chat:close:{session_id} (Original-View nutzt faq_chat:close —
        // beide Formen werden über das Präfix gematcht)
        let chat_action = self.faq.chat_action_lock(interaction.channel_id);
        let _chat_guard = chat_action.lock().await;
        let session_id = interaction
            .custom_id
            .strip_prefix("faq_chat:close")
            .map(|rest| rest.trim_start_matches(':').to_string())
            .unwrap_or_default();
        // Session bestimmen: über die ID im Button, sonst über den Kanal
        let session = match self
            .faq
            .store
            .active_session_in_channel_checked(interaction.channel_id)
            .await
        {
            Ok(Some((sid, owner_id, status)))
                if status == "active" && (session_id.is_empty() || sid == session_id) =>
            {
                Some((sid, owner_id))
            }
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Session fuer Close konnte nicht geprueft werden");
                return BridgeReply::ephemeral_text(FAQ_CLOSE_ERROR_TEXT);
            }
        };
        let Some((session_id, owner_id)) = session else {
            return BridgeReply::ephemeral_text("❌ Session nicht gefunden.");
        };
        if interaction.user_id != owner_id {
            return BridgeReply::ephemeral_text("❌ Das ist nicht dein Chat.");
        }
        if !self
            .faq
            .port
            .private_faq_channel_owned_by_user(
                interaction.guild_id,
                interaction.channel_id,
                owner_id,
            )
            .await
        {
            tracing::warn!(
                guild_id = interaction.guild_id,
                channel_id = interaction.channel_id,
                owner_id,
                "FAQ: Close wegen unsicherer Kanal-Privatheit verworfen"
            );
            return BridgeReply::ephemeral_text(FAQ_CLOSE_ERROR_TEXT);
        }
        match self.faq.store.close_session(&session_id).await {
            Ok(true) => {}
            Ok(false) => return BridgeReply::ephemeral_text("❌ Session nicht gefunden."),
            Err(err) => {
                tracing::warn!(%err, user_id = interaction.user_id, "FAQ: Session konnte nicht geschlossen werden");
                return BridgeReply::ephemeral_text(FAQ_CLOSE_ERROR_TEXT);
            }
        }
        if let Err(err) = self
            .faq
            .port
            .send_message(interaction.channel_id, "🛑 Chat beendet.", None)
            .await
        {
            tracing::warn!(
                %err,
                channel_id = interaction.channel_id,
                "FAQ: Abschlussnachricht konnte nicht gesendet werden"
            );
        }
        BridgeReply::ephemeral_text("✅ Chat beendet.")
    }
}

pub fn register(router: &mut InteractionRouter, faq: Arc<FaqChat>) {
    let handler = Arc::new(FaqHandler { faq });
    router.on_command_with_defer(
        "faq",
        Scope::Feature(FeatureKey::Faq),
        CommandSpec {
            definition: json!({
                "name": "faq",
                "description": "Startet einen Concierge-Chat mit dem Server-Assistenten.",
                "type": 1,
                "dm_permission": false,
            }),
        },
        ImmediateDefer::Ephemeral,
        handler.clone(),
    );
    router.on_command_with_defer(
        "faqpanel",
        Scope::Feature(FeatureKey::Faq),
        CommandSpec {
            definition: json!({
                "name": "faqpanel",
                "description": "Erstellt das FAQ Panel (Admin)",
                "type": 1,
                "dm_permission": false,
                "default_member_permissions": "8", // Administrator
            }),
        },
        ImmediateDefer::Ephemeral,
        handler.clone(),
    );
    router.on_custom_id(
        "faq_chat:start",
        Scope::Feature(FeatureKey::Faq),
        handler.clone(),
    );
    router.on_prefix("faq_chat:close", Scope::Feature(FeatureKey::Faq), handler);
}

/// Message-Subscriber (FAQ-Kanäle + Ticket-Auto-Help) + Cleanup-Loop.
pub fn spawn(
    faq: Arc<FaqChat>,
    dispatcher: &dl_discord::Dispatcher,
    owners: Arc<crate::brain_reply_owner::BrainReplyOwners>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut messages = dispatcher.subscribe_messages(Scope::HomeOnly);
    let message_task = {
        let faq = faq.clone();
        tokio::spawn(async move {
            if let Err(err) = faq.store.ensure_schema().await {
                tracing::warn!(%err, "FAQ-Schema-Anlage fehlgeschlagen");
            }
            // Panel beim Start posten/auffrischen (wie `_ensure_panel` in cog_load).
            faq.ensure_panel().await;
            let queue = crate::user_queue::UserQueue::new("faq");
            loop {
                match messages.recv().await {
                    Ok(event) => {
                        let faq = faq.clone();
                        let owners = owners.clone();
                        queue.push(event.author_id, async move {
                            faq.handle_event(&owners, &event).await;
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "FAQ: Message-Events verpasst");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    };
    let cleanup_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            faq.cleanup_expired().await;
        }
    });
    vec![message_task, cleanup_task]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::answer_support::test_brain::{evidence_reply, ScriptedBrain, ScriptedReply};
    use std::collections::HashSet;

    const TEST_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

    #[cfg(feature = "testing")]
    async fn wait_for_db_lock(pool: &PgPool, query_fragment: &str, wait_event: Option<&str>) {
        let query_pattern = format!("%{query_fragment}%");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(
                        SELECT 1
                          FROM pg_stat_activity
                         WHERE datname = current_database()
                           AND pid <> pg_backend_pid()
                           AND state = 'active'
                           AND wait_event_type = 'Lock'
                           AND query LIKE $1
                           AND ($2::TEXT IS NULL OR wait_event = $2)
                    )",
                )
                .bind(&query_pattern)
                .bind(wait_event)
                .fetch_one(pool)
                .await
                .expect("pg_stat_activity");
                if waiting {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("DB-Lock-Wait fuer {query_fragment} nicht sichtbar"));
    }

    #[cfg(feature = "testing")]
    async fn wait_for_db_lock_count(pool: &PgPool, count: i64) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*)
                       FROM pg_stat_activity
                      WHERE datname = current_database()
                        AND pid <> pg_backend_pid()
                        AND state = 'active'
                        AND wait_event_type = 'Lock'
                        AND wait_event = 'advisory'
                        AND query LIKE '%pg_advisory_xact_lock%'",
                )
                .fetch_one(pool)
                .await
                .expect("pg_stat_activity");
                if waiting >= count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{count} wartende Privacy-Locks nicht sichtbar"));
    }
    use crate::answer_support::test_logging::LogCapture;
    use std::sync::atomic::Ordering;

    fn lazy_pool() -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://faq-ticket-test.invalid/deadlock")
            .expect("lazy pg pool")
    }

    impl FaqChat {
        fn new(pool: PgPool, port: Arc<dyn FaqPort>) -> Arc<Self> {
            Self::brain_only(
                pool,
                port,
                ScriptedBrain::replying(Vec::new()),
                TEST_ANSWER_TIMEOUT,
            )
        }
    }

    struct Called(Arc<ScriptedBrain>);

    impl Called {
        fn load(&self, _: Ordering) -> bool {
            self.0.call_count() > 0
        }
    }

    fn scripted_reply(status: u16, body: &str) -> ScriptedReply {
        let parsed: Result<serde_json::Value, _> = serde_json::from_str(body);
        match parsed {
            Ok(value) if status == 200 && value.get("answer").is_some() => Ok(value["answer"]
                .as_str()
                .map_or(dl_brain::ConversationReply::Silent, |text| {
                    dl_brain::ConversationReply::answered(text)
                })),
            Ok(_) if status == 200 => evidence_reply(body),
            _ => Err(dl_brain::BrainError::Backend("scripted".into())),
        }
    }

    #[cfg(feature = "testing")]
    fn shared_faq(
        pool: PgPool,
        port: Arc<dyn FaqPort>,
        brain: Arc<ScriptedBrain>,
        shadow: Option<u64>,
    ) -> Arc<FaqChat> {
        let mut faq = FaqChat::brain_only(pool, port, brain, TEST_ANSWER_TIMEOUT);
        Arc::get_mut(&mut faq)
            .expect("fresh fixture")
            .shadow_channel_id = shadow;
        faq
    }

    #[cfg(feature = "testing")]
    async fn evidence_server(
        status: u16,
        body: &'static str,
        _delay: Duration,
    ) -> (Arc<ScriptedBrain>, tokio::task::JoinHandle<()>, Called) {
        knowledge_server(status, body, _delay).await
    }

    #[derive(Default)]
    struct MemoryTicketClaimStore {
        claimed: tokio::sync::Mutex<HashSet<u64>>,
    }

    #[async_trait::async_trait]
    impl TicketClaimStore for MemoryTicketClaimStore {
        async fn claim(
            &self,
            ticket_channel_id: u64,
        ) -> Result<bool, dl_central_db::CentralDbError> {
            Ok(self.claimed.lock().await.insert(ticket_channel_id))
        }
    }

    fn ticket_faq(port: Arc<MockPanelPort>, brain: Arc<ScriptedBrain>) -> Arc<FaqChat> {
        ticket_faq_with_shadow(port, brain, Some(LOG_CHANNEL_ID))
    }

    fn ticket_faq_with_shadow(
        port: Arc<MockPanelPort>,
        brain: Arc<ScriptedBrain>,
        shadow_channel_id: Option<u64>,
    ) -> Arc<FaqChat> {
        ticket_faq_with_claim_store(
            port,
            brain,
            shadow_channel_id,
            Arc::new(MemoryTicketClaimStore::default()),
        )
    }

    fn ticket_faq_with_claim_store(
        port: Arc<MockPanelPort>,
        brain: Arc<ScriptedBrain>,
        shadow_channel_id: Option<u64>,
        ticket_claims: Arc<dyn TicketClaimStore>,
    ) -> Arc<FaqChat> {
        let mut faq = FaqChat::brain_only(lazy_pool(), port, brain, TEST_ANSWER_TIMEOUT);
        let fixture = Arc::get_mut(&mut faq).expect("fresh fixture");
        fixture.shadow_channel_id = shadow_channel_id;
        fixture.ticket_claims = ticket_claims;
        fixture.ticket_opening_quiet = Duration::ZERO;
        faq
    }

    fn ticket_faq_with_opening_window(
        port: Arc<MockPanelPort>,
        brain: Arc<ScriptedBrain>,
    ) -> Arc<FaqChat> {
        let mut faq = FaqChat::brain_only(lazy_pool(), port, brain, TEST_ANSWER_TIMEOUT);
        let fixture = Arc::get_mut(&mut faq).expect("fresh fixture");
        fixture.shadow_channel_id = Some(LOG_CHANNEL_ID);
        fixture.ticket_claims = Arc::new(MemoryTicketClaimStore::default());
        fixture.ticket_opening_quiet = Duration::from_millis(30);
        fixture.ticket_opening_max = Duration::from_secs(1);
        fixture.ticket_opening_poll = Duration::from_millis(10);
        faq
    }

    async fn knowledge_server(
        status: u16,
        body: &'static str,
        _delay: Duration,
    ) -> (Arc<ScriptedBrain>, tokio::task::JoinHandle<()>, Called) {
        let brain = ScriptedBrain::replying(vec![scripted_reply(status, body)]);
        (brain.clone(), tokio::spawn(async {}), Called(brain))
    }

    #[cfg(feature = "testing")]
    async fn gated_two_response_knowledge_server(
        first_body: &'static str,
        second_body: &'static str,
    ) -> (
        Arc<ScriptedBrain>,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let brain = ScriptedBrain::replying(vec![
            scripted_reply(200, first_body),
            scripted_reply(200, second_body),
        ]);
        let (started, release) = brain.gate_first_call();
        let bodies = brain.bodies.clone();
        (brain, started, release, bodies, tokio::spawn(async {}))
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_answers_every_question_with_a_visible_reply() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("FAQ-Testdatenbank");
        for (index, (brain, expected)) in [
            (
                ScriptedBrain::answering("Antwort mit [Quelle](https://example.invalid/a)"),
                vec!["Antwort mit [Quelle](https://example.invalid/a)"],
            ),
            (
                ScriptedBrain::replying(Vec::new()),
                vec![dl_brain::BRAIN_NO_ANSWER_TEXT],
            ),
            (
                ScriptedBrain::failing(),
                vec![dl_brain::BRAIN_UNAVAILABLE_TEXT],
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let port = ticket_port();
            let faq =
                FaqChat::brain_only(db.pool().clone(), port.clone(), brain, TEST_ANSWER_TIMEOUT);
            let session_id = format!("brain-{index}");
            assert!(faq
                .store
                .create_session(session_id.clone(), 42, "Test".into(), 100, 1)
                .await
                .expect("FAQ-Session"));
            faq.answer_statefully(
                &session_id,
                "Wie funktioniert Parry?",
                FaqTurn {
                    guild_id: 1,
                    channel_id: 100,
                    message_id: Some(77),
                    images: &Default::default(),
                    deadline: tokio::time::Instant::now() + TEST_ANSWER_TIMEOUT,
                },
            )
            .await
            .expect("FAQ-Antwort");
            let sent = port.sent.lock().unwrap();
            let texts: Vec<&str> = sent.iter().map(|(_, text)| text.as_str()).collect();
            assert_eq!(texts, expected);
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn brain_followup_route_reads_only_own_session_dialog() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("FAQ-Testdatenbank");
        let brain = ScriptedBrain::answering("Antwort vom Brain");
        let faq = FaqChat::brain_only(
            db.pool().clone(),
            ticket_port(),
            brain.clone(),
            TEST_ANSWER_TIMEOUT,
        );
        assert!(faq
            .store
            .create_session("own".into(), 42, "Test".into(), 100, 1)
            .await
            .expect("Eigene FAQ-Session"));
        assert!(faq
            .store
            .create_session("foreign".into(), 99, "Andere Person".into(), 101, 1)
            .await
            .expect("Fremde FAQ-Session"));
        for (session, role, text) in [
            (
                "own",
                "user",
                "Wie finde ich einen Paten? PRIVATE_CANARY_äöüß",
            ),
            ("own", "assistant", "ASSISTANT_CANARY Coaching"),
            ("own", "system", "SYSTEM_CANARY Mitspieler"),
            ("foreign", "user", "Fremdnutzer Coaching"),
        ] {
            assert_eq!(
                faq.store
                    .add_message(session, role, text)
                    .await
                    .expect("FAQ-Verlaufseintrag"),
                FaqMessageWrite::Stored
            );
        }
        assert_eq!(
            faq.answer_statefully(
                "own",
                "Wie mache ich das?",
                FaqTurn {
                    guild_id: 1,
                    channel_id: 100,
                    message_id: Some(77),
                    images: &Default::default(),
                    deadline: tokio::time::Instant::now() + TEST_ANSWER_TIMEOUT,
                },
            )
            .await
            .expect("Zustandsbehaftete FAQ-Antwort"),
            FaqMessageWrite::Stored
        );
        let requests = brain.requests.lock().unwrap();
        assert_eq!((requests[0].user_id, requests[0].channel_id), (42, 100));
        let dl_brain::DiscordConversation::Faq {
            question, history, ..
        } = &requests[0].task
        else {
            panic!("FAQ-Aufgabe erwartet");
        };
        assert_eq!(question, "Wie mache ich das?");
        let texts: Vec<&str> = history.iter().map(|entry| entry.text.as_str()).collect();
        assert!(texts.contains(&"Wie finde ich einen Paten? PRIVATE_CANARY_äöüß"));
        assert!(history
            .iter()
            .any(|entry| entry.text == "ASSISTANT_CANARY Coaching"
                && entry.speaker == dl_brain::DialogSpeaker::Assistant));
        assert!(!texts.iter().any(|text| text.contains("SYSTEM_CANARY")));
        assert!(!texts.iter().any(|text| text.contains("Fremdnutzer")));
    }

    #[tokio::test]
    async fn faq_sends_the_askers_readable_set_in_every_channel() {
        let brain = ScriptedBrain::answering("Antwort vom Brain");
        let faq = FaqChat::brain_only(
            lazy_pool(),
            ticket_port(),
            brain.clone(),
            TEST_ANSWER_TIMEOUT,
        );
        for (user_id, channel_id, message_id) in
            [(42, 100, Some(77)), (42, 101, None), (99, 100, Some(78))]
        {
            faq.lookup_bound(
                FaqAsk {
                    question: "Was steht in <#7>?",
                    user_id,
                    turn: FaqTurn {
                        guild_id: 1,
                        channel_id,
                        message_id,
                        images: &Default::default(),
                        deadline: tokio::time::Instant::now() + TEST_ANSWER_TIMEOUT,
                    },
                },
                Vec::new(),
            )
            .await;
        }
        let sets: Vec<BTreeSet<u64>> = brain
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| match &request.task {
                dl_brain::DiscordConversation::Faq {
                    readable_channel_ids,
                    ..
                } => readable_channel_ids.clone(),
                _ => panic!("FAQ-Aufgabe erwartet"),
            })
            .collect();
        assert_eq!(sets, vec![BTreeSet::from([7, 8]); 3]);
        let messages: Vec<_> = brain
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.message)
            .collect();
        let sent = |message_id, author_is_admin| {
            Some(dl_brain::DiscordMessage {
                guild_id: Some(1),
                channel_id: 100,
                message_id,
                author_is_admin,
            })
        };
        assert_eq!(messages, vec![sent(77, true), None, sent(78, false)]);
    }

    #[test]
    fn ticket_auto_help_entscheidet_answerable_no_und_uncertain() {
        let answered =
            ticket_auto_outcome_from_knowledge(KnowledgeLookup::Answer(KnowledgeAnswer {
                answerable: true,
                answer: Some("  Antwort aus Knowledge  ".to_string()),
                sources: Vec::new(),
            }));
        assert_eq!(answered.decision, "yes");
        assert_eq!(answered.answer.as_deref(), Some("Antwort aus Knowledge"));

        let unanswerable = ticket_auto_outcome_from_knowledge(KnowledgeLookup::Unanswerable);
        assert_eq!(unanswerable.decision, "no");
        assert_eq!(unanswerable.answer, None);

        let uncertain = ticket_auto_outcome_from_knowledge(KnowledgeLookup::Transport);
        assert_eq!(uncertain.decision, "uncertain");
        assert_eq!(uncertain.answer, None);
    }

    #[test]
    fn shadow_nachricht_zeigt_sichere_entscheidung() {
        let bounded = "🧠".repeat(900);
        let payload = shadow_ticket_message(u64::MAX, "uncertain", &bounded);
        assert!(payload.encode_utf16().count() <= 2000);
        assert!(payload.ends_with(&bounded));
        let message = shadow_ticket_message(10, "no", "Antwort");
        assert!(message.starts_with("🧪 **FAQ-Shadow**\n"));
        assert!(message.contains("Urteil: no"));
        assert!(message.contains("<#10>"));
        assert!(message.contains("Kandidat:\nAntwort"));
    }

    #[tokio::test]
    async fn faq_commands_request_a_private_immediate_defer() {
        let mut router = InteractionRouter::new();
        register(&mut router, FaqChat::new(lazy_pool(), ticket_port()));
        for command in ["faq", "faqpanel"] {
            assert_eq!(
                router.command_immediate_defer(command),
                ImmediateDefer::Ephemeral
            );
        }
    }

    #[tokio::test]
    async fn produktionskonfiguration_nutzt_fest_den_log_kanal() {
        let faq = FaqChat::new(lazy_pool(), ticket_port());

        assert_eq!(faq.shadow_channel_id, Some(LOG_CHANNEL_ID));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn session_lifecycle() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let store = FaqStore {
            pool: db.pool().clone(),
        };
        store.ensure_schema().await.expect("schema");
        assert!(store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("create session"));
        assert_eq!(
            store.active_session_of_user(42).await,
            Some(("s1".to_string(), 100))
        );
        assert_eq!(
            store.active_session_in_channel(100).await,
            Some(("s1".to_string(), 42))
        );
        // Verlauf: nur die letzten 10, chronologisch
        for i in 0..12 {
            assert_eq!(
                store
                    .add_message("s1", "user", &format!("m{i}"))
                    .await
                    .expect("add message"),
                FaqMessageWrite::Stored
            );
        }
        let recent = store.recent_messages("s1").await;
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0].1, "m2");
        assert_eq!(recent[9].1, "m11");
        assert!(store.close_session("s1").await.expect("close session"));
        assert!(store.active_session_of_user(42).await.is_none());
        assert!(store
            .expired_sessions()
            .await
            .expect("expired_sessions")
            .is_empty());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_timeout_mit_tombstone_loescht_ohne_proaktive_nachricht() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "UPDATE bot.faq_chat_sessions
                SET expires_at = now() - interval '1 minute'
              WHERE session_id = 's1'",
        )
        .execute(db.pool())
        .await
        .expect("expire session");
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("privacy tombstone");

        faq.cleanup_expired().await;

        assert!(port.sent.lock().unwrap().is_empty());
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("sessions");
        assert_eq!(sessions, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_timeout_nachricht_wird_erst_nach_bestaetigtem_commit_gesendet() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "UPDATE bot.faq_chat_sessions
                SET expires_at = now() - interval '1 minute'
              WHERE session_id = 's1'",
        )
        .execute(db.pool())
        .await
        .expect("expire session");
        sqlx::query(
            "CREATE FUNCTION bot.faq_timeout_test_fail_commit() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'faq timeout deferred failure'; END $$",
        )
        .execute(db.pool())
        .await
        .expect("failure function");
        sqlx::query(
            "CREATE CONSTRAINT TRIGGER faq_timeout_test_fail_commit_trigger
             AFTER UPDATE ON bot.faq_chat_sessions
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION bot.faq_timeout_test_fail_commit()",
        )
        .execute(db.pool())
        .await
        .expect("failure trigger");

        faq.cleanup_expired().await;

        assert!(port.sent.lock().unwrap().is_empty());
        assert!(port.deleted_messages.lock().unwrap().is_empty());
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM bot.faq_chat_sessions WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("status");
        assert_eq!(status, "active");
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_timeout_sendet_nach_permission_drift_keine_nachricht() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = panel_port();
        port.faq_private_channels.lock().unwrap().clear();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "UPDATE bot.faq_chat_sessions
                SET expires_at = now() - interval '1 minute'
              WHERE session_id = 's1'",
        )
        .execute(db.pool())
        .await
        .expect("expire session");

        faq.cleanup_expired().await;

        assert!(port.sent.lock().unwrap().is_empty());
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM bot.faq_chat_sessions WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("status");
        assert_eq!(status, "closed");
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_session_write_wartet_hinter_privacy_delete_und_bleibt_geloescht() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let store = FaqStore { pool: pool.clone() };
        assert!(store
            .create_session("vorher".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("seed session"));
        let mut blocker = pool.begin().await.expect("blocker tx");
        sqlx::query_scalar::<_, String>(
            "SELECT session_id FROM bot.faq_chat_sessions WHERE session_id = 'vorher' FOR UPDATE",
        )
        .fetch_one(&mut *blocker)
        .await
        .expect("session row lock");

        let erase_pool = pool.clone();
        let erase_task = tokio::spawn(async move {
            crate::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000).await
        });
        wait_for_db_lock(
            &pool,
            "DELETE FROM bot.faq_chat_sessions",
            Some("transactionid"),
        )
        .await;

        let write_store = FaqStore { pool: pool.clone() };
        let write_task = tokio::spawn(async move {
            write_store
                .create_session("nachher".into(), 42, "Nani".into(), 101, 1)
                .await
        });
        wait_for_db_lock(&pool, "pg_advisory_xact_lock", Some("advisory")).await;
        blocker.commit().await.expect("release session row");

        erase_task
            .await
            .expect("erase task")
            .expect("privacy delete");
        assert!(!write_task.await.expect("write task").expect("write result"));
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(&pool)
        .await
        .expect("sessions");
        assert_eq!(sessions, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn privacy_delete_wartet_hinter_faq_message_und_loescht_es() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let store = FaqStore { pool: pool.clone() };
        assert!(store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("seed session"));
        let mut blocker = pool.begin().await.expect("blocker tx");
        sqlx::query_scalar::<_, String>(
            "SELECT session_id FROM bot.faq_chat_sessions WHERE session_id = 's1' FOR UPDATE",
        )
        .fetch_one(&mut *blocker)
        .await
        .expect("session row lock");

        let write_store = FaqStore { pool: pool.clone() };
        let write_task =
            tokio::spawn(async move { write_store.add_message("s1", "user", "laufend").await });
        wait_for_db_lock(
            &pool,
            "INSERT INTO bot.faq_chat_messages",
            Some("transactionid"),
        )
        .await;

        let erase_pool = pool.clone();
        let erase_task = tokio::spawn(async move {
            crate::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000).await
        });
        wait_for_db_lock(&pool, "pg_advisory_xact_lock", Some("advisory")).await;
        blocker.commit().await.expect("release session row");

        assert_eq!(
            write_task.await.expect("write task").expect("write result"),
            FaqMessageWrite::Stored
        );
        erase_task
            .await
            .expect("erase task")
            .expect("privacy delete");
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(&pool)
        .await
        .expect("sessions");
        let messages = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_messages WHERE session_id = 's1'",
        )
        .fetch_one(&pool)
        .await
        .expect("messages");
        assert_eq!((sessions, messages), (0, 0));
    }

    // Port-Mock, der Panel-Post/-Edit/-Delete zählt.
    struct MockPanelPort {
        posts: std::sync::Mutex<u32>,
        edits: std::sync::Mutex<u32>,
        deleted: std::sync::Mutex<Vec<u64>>,
        delete_panel_fails: std::sync::Mutex<bool>,
        deleted_channels: std::sync::Mutex<Vec<u64>>,
        delete_channel_fails: std::sync::Mutex<bool>,
        deleted_messages: std::sync::Mutex<Vec<(u64, u64)>>,
        delete_message_fails: std::sync::Mutex<bool>,
        faq_channels: std::sync::Mutex<Vec<u64>>,
        faq_channel_attempts: std::sync::Mutex<u32>,
        faq_channel_error: std::sync::Mutex<bool>,
        faq_channel_id: std::sync::Mutex<u64>,
        channel_started: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
        channel_release: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
        sent: std::sync::Mutex<Vec<(u64, String)>>,
        send_message_fails: std::sync::Mutex<bool>,
        send_message_delay: std::sync::Mutex<Option<Duration>>,
        faq_private_channels: std::sync::Mutex<HashSet<(u64, u64, u64)>>,
        category: Option<u64>,
        post_unclear: std::sync::Mutex<bool>,
        found: std::sync::Mutex<Option<u64>>,
    }

    #[async_trait::async_trait]
    impl FaqPort for MockPanelPort {
        async fn find_own_message(
            &self,
            _channel_id: u64,
            _marker: &str,
            _since: chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<u64>, String> {
            Ok(*self.found.lock().unwrap())
        }
        fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool {
            guild_id == Some(1) && user_id == 42
        }

        async fn create_faq_channel(
            &self,
            guild_id: u64,
            user_id: u64,
            _n: &str,
        ) -> Result<u64, String> {
            *self.faq_channel_attempts.lock().unwrap() += 1;
            if let Some(started) = self.channel_started.lock().unwrap().clone() {
                started.notify_one();
            }
            let release = self.channel_release.lock().unwrap().take();
            if let Some(release) = release {
                release.notified().await;
            }
            if *self.faq_channel_error.lock().unwrap() {
                return Err("create failed".to_string());
            }
            self.faq_channels.lock().unwrap().push(user_id);
            let channel_id = *self.faq_channel_id.lock().unwrap();
            self.faq_private_channels
                .lock()
                .unwrap()
                .insert((guild_id, channel_id, user_id));
            Ok(channel_id)
        }
        async fn send_message(
            &self,
            channel_id: u64,
            text: &str,
            _comp: Option<serde_json::Value>,
        ) -> Result<u64, String> {
            let delay = *self.send_message_delay.lock().unwrap();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            let mut sent = self.sent.lock().unwrap();
            sent.push((channel_id, text.to_string()));
            if *self.send_message_fails.lock().unwrap() {
                return Err("SHADOW_SEND_ERROR_MARKER".to_string());
            }
            Ok(sent.len() as u64)
        }
        async fn channel_category(&self, _g: u64, _c: u64) -> Option<u64> {
            self.category
        }
        async fn private_faq_channel_owned_by_user(
            &self,
            guild_id: u64,
            channel_id: u64,
            user_id: u64,
        ) -> bool {
            self.faq_private_channels
                .lock()
                .unwrap()
                .contains(&(guild_id, channel_id, user_id))
        }
        async fn readable_channel_ids(&self, _: u64, _: u64) -> BTreeSet<u64> {
            BTreeSet::from([7, 8])
        }
        async fn user_name(&self, _u: u64) -> String {
            "U".to_string()
        }
        async fn delete_channel(&self, channel_id: u64) -> Result<(), String> {
            self.deleted_channels.lock().unwrap().push(channel_id);
            if *self.delete_channel_fails.lock().unwrap() {
                return Err("delete failed".to_string());
            }
            Ok(())
        }
        async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
            self.deleted_messages
                .lock()
                .unwrap()
                .push((channel_id, message_id));
            if *self.delete_message_fails.lock().unwrap() {
                return Err("delete failed".to_string());
            }
            Ok(())
        }
        async fn post_rich(
            &self,
            _c: u64,
            _b: serde_json::Map<String, serde_json::Value>,
        ) -> Result<u64, String> {
            *self.posts.lock().unwrap() += 1;
            if *self.post_unclear.lock().unwrap() {
                return Err("Zustellung unklar: Zeitlimit".to_string());
            }
            Ok(55501)
        }
        async fn edit_rich(
            &self,
            _c: u64,
            _m: u64,
            _b: serde_json::Map<String, serde_json::Value>,
        ) -> Result<bool, String> {
            *self.edits.lock().unwrap() += 1;
            Ok(true)
        }
        async fn delete_panel(&self, _c: u64, message_id: u64) -> Result<(), String> {
            self.deleted.lock().unwrap().push(message_id);
            if *self.delete_panel_fails.lock().unwrap() {
                return Err("delete panel failed".to_string());
            }
            Ok(())
        }
    }

    #[cfg(feature = "testing")]
    fn panel_port() -> Arc<MockPanelPort> {
        Arc::new(MockPanelPort {
            posts: std::sync::Mutex::new(0),
            edits: std::sync::Mutex::new(0),
            deleted: std::sync::Mutex::new(Vec::new()),
            delete_panel_fails: std::sync::Mutex::new(false),
            deleted_channels: std::sync::Mutex::new(Vec::new()),
            delete_channel_fails: std::sync::Mutex::new(false),
            deleted_messages: std::sync::Mutex::new(Vec::new()),
            delete_message_fails: std::sync::Mutex::new(false),
            faq_channels: std::sync::Mutex::new(Vec::new()),
            faq_channel_attempts: std::sync::Mutex::new(0),
            faq_channel_error: std::sync::Mutex::new(false),
            faq_channel_id: std::sync::Mutex::new(1),
            channel_started: std::sync::Mutex::new(None),
            channel_release: std::sync::Mutex::new(None),
            sent: std::sync::Mutex::new(Vec::new()),
            send_message_fails: std::sync::Mutex::new(false),
            send_message_delay: std::sync::Mutex::new(None),
            faq_private_channels: std::sync::Mutex::new(HashSet::from([(1, 100, 42)])),
            category: None,
            post_unclear: std::sync::Mutex::new(false),
            found: std::sync::Mutex::new(None),
        })
    }

    fn ticket_port() -> Arc<MockPanelPort> {
        Arc::new(MockPanelPort {
            posts: std::sync::Mutex::new(0),
            edits: std::sync::Mutex::new(0),
            deleted: std::sync::Mutex::new(Vec::new()),
            delete_panel_fails: std::sync::Mutex::new(false),
            deleted_channels: std::sync::Mutex::new(Vec::new()),
            delete_channel_fails: std::sync::Mutex::new(false),
            deleted_messages: std::sync::Mutex::new(Vec::new()),
            delete_message_fails: std::sync::Mutex::new(false),
            faq_channels: std::sync::Mutex::new(Vec::new()),
            faq_channel_attempts: std::sync::Mutex::new(0),
            faq_channel_error: std::sync::Mutex::new(false),
            faq_channel_id: std::sync::Mutex::new(1),
            channel_started: std::sync::Mutex::new(None),
            channel_release: std::sync::Mutex::new(None),
            sent: std::sync::Mutex::new(Vec::new()),
            send_message_fails: std::sync::Mutex::new(false),
            send_message_delay: std::sync::Mutex::new(None),
            faq_private_channels: std::sync::Mutex::new(HashSet::from([(1, 100, 42)])),
            category: Some(TICKET_AUTO_HELP_CATEGORY_ID),
            post_unclear: std::sync::Mutex::new(false),
            found: std::sync::Mutex::new(None),
        })
    }

    #[cfg(feature = "testing")]
    fn faq_category_port() -> Arc<MockPanelPort> {
        Arc::new(MockPanelPort {
            posts: std::sync::Mutex::new(0),
            edits: std::sync::Mutex::new(0),
            deleted: std::sync::Mutex::new(Vec::new()),
            delete_panel_fails: std::sync::Mutex::new(false),
            deleted_channels: std::sync::Mutex::new(Vec::new()),
            delete_channel_fails: std::sync::Mutex::new(false),
            deleted_messages: std::sync::Mutex::new(Vec::new()),
            delete_message_fails: std::sync::Mutex::new(false),
            faq_channels: std::sync::Mutex::new(Vec::new()),
            faq_channel_attempts: std::sync::Mutex::new(0),
            faq_channel_error: std::sync::Mutex::new(false),
            faq_channel_id: std::sync::Mutex::new(1),
            channel_started: std::sync::Mutex::new(None),
            channel_release: std::sync::Mutex::new(None),
            sent: std::sync::Mutex::new(Vec::new()),
            send_message_fails: std::sync::Mutex::new(false),
            send_message_delay: std::sync::Mutex::new(None),
            faq_private_channels: std::sync::Mutex::new(HashSet::from([(1, 100, 42)])),
            category: Some(FAQ_CATEGORY_ID),
            post_unclear: std::sync::Mutex::new(false),
            found: std::sync::Mutex::new(None),
        })
    }

    #[cfg(feature = "testing")]
    fn block_faq_channel_creation(
        port: &MockPanelPort,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *port.channel_started.lock().unwrap() = Some(started.clone());
        *port.channel_release.lock().unwrap() = Some(release.clone());
        (started, release)
    }

    #[cfg(feature = "testing")]
    async fn db_with_kv() -> dl_central_db::testing::TestDb {
        dl_central_db::testing::test_pool()
            .await
            .expect("test_pool")
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_mit_privacy_tombstone_erstellt_keinen_discord_kanal() {
        let db = db_with_kv().await;
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("privacy tombstone");
        let port = panel_port();
        let handler = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        };

        let reply = handler
            .handle(BridgeInteraction {
                command: "faq".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.content.unwrap().contains("Datenschutz-Opt-out"));
        assert!(port.faq_channels.lock().unwrap().is_empty());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn unklarer_panel_post_wird_uebernommen_statt_wiederholt() {
        let db = db_with_kv().await;
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        *port.post_unclear.lock().unwrap() = true;
        faq.ensure_panel().await;
        *port.found.lock().unwrap() = Some(777);
        faq.ensure_panel().await;
        assert_eq!(*port.posts.lock().unwrap(), 1);
        assert_eq!(*port.edits.lock().unwrap(), 1);
        assert_eq!(faq.panel_message_id().await.expect("panel id"), Some(777));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_verweist_nach_permission_drift_nicht_auf_aktive_session() {
        let db = db_with_kv().await;
        let port = panel_port();
        assert!(FaqStore {
            pool: db.pool().clone(),
        }
        .create_session("s1".into(), 42, "Nani".into(), 100, 1)
        .await
        .expect("session"));
        port.faq_private_channels.lock().unwrap().clear();
        let handler = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        };

        let reply = handler
            .handle(BridgeInteraction {
                command: "faq".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(reply.content.as_deref(), Some(FAQ_SESSION_ERROR_TEXT));
        assert!(!reply
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("<#100>"));
        assert_eq!(*port.faq_channel_attempts.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn faq_start_bei_privacy_db_fehler_erstellt_keinen_discord_kanal() {
        let port = ticket_port();
        let handler = FaqHandler {
            faq: FaqChat::new(lazy_pool(), port.clone()),
        };

        let reply = handler
            .handle(BridgeInteraction {
                command: "faq".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.content.unwrap().contains("technischen Fehler"));
        assert!(port.faq_channels.lock().unwrap().is_empty());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_haelt_privacy_lock_bis_nach_kanal_und_welcome() {
        let db = db_with_kv().await;
        let pool = db.pool().clone();
        let port = panel_port();
        let (started, release) = block_faq_channel_creation(&port);
        let handler = FaqHandler {
            faq: FaqChat::new(pool.clone(), port.clone()),
        };
        let action = tokio::spawn(async move {
            handler
                .handle(BridgeInteraction {
                    command: "faq".to_string(),
                    guild_id: 1,
                    user_id: 42,
                    ..BridgeInteraction::default()
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("FAQ channel start");
        let erase_pool = pool.clone();
        let erase = tokio::spawn(async move {
            crate::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000).await
        });
        wait_for_db_lock(&pool, "pg_advisory_xact_lock", Some("advisory")).await;
        release.notify_one();

        action.await.expect("FAQ task");
        erase.await.expect("erase task").expect("privacy delete");
        assert_eq!(*port.faq_channels.lock().unwrap(), vec![42]);
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(&pool)
        .await
        .expect("FAQ sessions");
        assert_eq!(sessions, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_discord_hang_ist_begrenzt_und_gibt_privacy_lock_frei() {
        let db = db_with_kv().await;
        let pool = db.pool().clone();
        let port = panel_port();
        let (started, _never_release) = block_faq_channel_creation(&port);
        let handler = FaqHandler {
            faq: FaqChat::new(pool.clone(), port.clone()),
        };
        let mut action = tokio::spawn(async move {
            handler
                .handle(BridgeInteraction {
                    command: "faq".to_string(),
                    guild_id: 1,
                    user_id: 42,
                    ..BridgeInteraction::default()
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("FAQ channel start");

        let completed = tokio::time::timeout(Duration::from_secs(4), &mut action).await;
        if completed.is_err() {
            action.abort();
        }
        let reply = completed
            .expect("FAQ-Discord-I/O muss begrenzt sein")
            .expect("FAQ task");
        assert_eq!(reply.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));

        let mut lock_probe = pool.begin().await.expect("lock probe");
        let privacy_lock = sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
            .bind(42_i64 ^ i64::MIN)
            .fetch_one(&mut *lock_probe)
            .await
            .expect("privacy lock");
        assert!(privacy_lock);
        lock_probe.rollback().await.expect("release lock probe");

        let retry = FaqHandler {
            faq: FaqChat::new(pool.clone(), port.clone()),
        }
        .handle(BridgeInteraction {
            command: "faq".to_string(),
            guild_id: 1,
            user_id: 42,
            ..BridgeInteraction::default()
        })
        .await;
        assert_eq!(retry.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(*port.faq_channel_attempts.lock().unwrap(), 1);
        let uncertain = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions
              WHERE user_id = 42 AND status = 'uncertain'",
        )
        .fetch_one(&pool)
        .await
        .expect("uncertain FAQ session");
        assert_eq!(uncertain, 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_discord_fehler_sperrt_retry_und_marker_ist_privacy_verankert() {
        let db = db_with_kv().await;
        let port = panel_port();
        *port.faq_channel_error.lock().unwrap() = true;
        let interaction = BridgeInteraction {
            command: "faq".to_string(),
            guild_id: 1,
            user_id: 42,
            ..BridgeInteraction::default()
        };

        let first = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        }
        .handle(interaction.clone())
        .await;
        *port.faq_channel_error.lock().unwrap() = false;
        let retry = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        }
        .handle(interaction)
        .await;

        assert_eq!(first.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(retry.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(*port.faq_channel_attempts.lock().unwrap(), 1);
        let export = crate::privacy::export_user_data(db.pool(), 42, 1_000)
            .await
            .expect("privacy export");
        assert!(export["tables"]["faq_chat_sessions.user_id"]
            .as_array()
            .expect("FAQ sessions in export")
            .iter()
            .any(|row| row["status"] == "uncertain"));

        crate::privacy::delete_user_data(db.pool(), 42, "test".to_string(), 1_000)
            .await
            .expect("privacy delete");
        let remaining = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(db.pool())
        .await
        .expect("remaining FAQ sessions");
        assert_eq!(remaining, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_cleanupfehler_sperrt_retry_dauerhaft() {
        let db = db_with_kv().await;
        let port = panel_port();
        *port.faq_channel_id.lock().unwrap() = u64::MAX;
        *port.delete_channel_fails.lock().unwrap() = true;
        let interaction = BridgeInteraction {
            command: "faq".to_string(),
            guild_id: 1,
            user_id: 42,
            ..BridgeInteraction::default()
        };

        let first = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        }
        .handle(interaction.clone())
        .await;
        *port.faq_channel_id.lock().unwrap() = 1;
        *port.delete_channel_fails.lock().unwrap() = false;
        let retry = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        }
        .handle(interaction)
        .await;

        assert_eq!(first.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(retry.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(*port.faq_channel_attempts.lock().unwrap(), 1);
        assert_eq!(*port.deleted_channels.lock().unwrap(), vec![u64::MAX]);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_unsicherer_commit_reconcile_sperrt_retry_dauerhaft() {
        const COMMIT_BLOCKER: i64 = 8_675_309;
        let db = db_with_kv().await;
        let pool = db.pool().clone();
        sqlx::query(
            "CREATE FUNCTION bot.faq_test_uncertain_commit() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN
               IF NEW.channel_id = 1 THEN
                 PERFORM pg_advisory_xact_lock(8675309);
                 RAISE EXCEPTION 'faq deferred failure';
               END IF;
               RETURN NEW;
             END $$",
        )
        .execute(&pool)
        .await
        .expect("failure function");
        sqlx::query(
            "CREATE CONSTRAINT TRIGGER faq_test_uncertain_commit_trigger
             AFTER INSERT ON bot.faq_chat_sessions
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION bot.faq_test_uncertain_commit()",
        )
        .execute(&pool)
        .await
        .expect("failure trigger");
        let mut blocker = pool.acquire().await.expect("commit blocker connection");
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(COMMIT_BLOCKER)
            .execute(&mut *blocker)
            .await
            .expect("commit blocker");
        let port = panel_port();
        let action_port = port.clone();
        let action_pool = pool.clone();
        let action = tokio::spawn(async move {
            FaqHandler {
                faq: FaqChat::new(action_pool, action_port),
            }
            .handle(BridgeInteraction {
                command: "faq".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await
        });
        wait_for_db_lock(&pool, "COMMIT", Some("advisory")).await;
        sqlx::query(
            "INSERT INTO bot.faq_chat_sessions(
                 session_id, user_id, user_name, channel_id, guild_id, expires_at
             ) VALUES ('other-active', 42, 'U', 999, 1, now() + interval '1 hour')",
        )
        .execute(&pool)
        .await
        .expect("mismatching active session");
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(COMMIT_BLOCKER)
            .execute(&mut *blocker)
            .await
            .expect("release commit blocker");
        let first = action.await.expect("FAQ start task");

        let retry = FaqHandler {
            faq: FaqChat::new(pool.clone(), port.clone()),
        }
        .handle(BridgeInteraction {
            command: "faq".to_string(),
            guild_id: 1,
            user_id: 42,
            ..BridgeInteraction::default()
        })
        .await;
        assert_eq!(first.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(retry.content.as_deref(), Some(FAQ_SESSION_UNCERTAIN_TEXT));
        assert_eq!(*port.faq_channel_attempts.lock().unwrap(), 1);
        let uncertain = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions
              WHERE user_id = 42 AND status = 'uncertain'",
        )
        .fetch_one(&pool)
        .await
        .expect("uncertain FAQ session");
        assert_eq!(uncertain, 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_uncertain_marker_wird_nach_commit_rollback_nachgezogen() {
        let db = db_with_kv().await;
        sqlx::query("CREATE SEQUENCE bot.faq_uncertain_marker_commit_seq")
            .execute(db.pool())
            .await
            .expect("failure sequence");
        sqlx::query(
            "CREATE FUNCTION bot.faq_uncertain_marker_fail_once() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN
               IF NEW.status = 'uncertain'
                  AND nextval('bot.faq_uncertain_marker_commit_seq') = 1 THEN
                 RAISE EXCEPTION 'deferred marker failure';
               END IF;
               RETURN NEW;
             END $$",
        )
        .execute(db.pool())
        .await
        .expect("failure function");
        sqlx::query(
            "CREATE CONSTRAINT TRIGGER faq_uncertain_marker_fail_once_trigger
             AFTER INSERT OR UPDATE ON bot.faq_chat_sessions
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION bot.faq_uncertain_marker_fail_once()",
        )
        .execute(db.pool())
        .await
        .expect("failure trigger");

        assert!(persist_faq_session_uncertain(db.pool(), 42, 1).await);
        let uncertain = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions
              WHERE session_id = 'faq-uncertain-42'
                AND user_id = 42
                AND status = 'uncertain'",
        )
        .fetch_one(db.pool())
        .await
        .expect("uncertain marker");
        assert_eq!(uncertain, 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_uncertain_marker_ueberlebt_reversiblen_optout_und_optin() {
        let db = db_with_kv().await;
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("optout");

        assert!(persist_faq_session_uncertain(db.pool(), 42, 1).await);
        crate::privacy::set_opt_in(db.pool(), 42, chrono::Utc::now().timestamp())
            .await
            .expect("optin");

        let uncertain = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions
              WHERE session_id = 'faq-uncertain-42'
                AND status = 'uncertain'",
        )
        .fetch_one(db.pool())
        .await
        .expect("uncertain marker");
        assert_eq!(uncertain, 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_start_raeumt_kanal_nach_deferred_commit_fehler_auf() {
        let db = db_with_kv().await;
        sqlx::query(
            "CREATE FUNCTION bot.faq_test_fail_commit() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'faq deferred failure'; END $$",
        )
        .execute(db.pool())
        .await
        .expect("failure function");
        sqlx::query(
            "CREATE CONSTRAINT TRIGGER faq_test_fail_commit_trigger
             AFTER INSERT ON bot.faq_chat_sessions
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW EXECUTE FUNCTION bot.faq_test_fail_commit()",
        )
        .execute(db.pool())
        .await
        .expect("failure trigger");
        let port = panel_port();
        let handler = FaqHandler {
            faq: FaqChat::new(db.pool().clone(), port.clone()),
        };

        let reply = handler
            .handle(BridgeInteraction {
                command: "faq".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.content.unwrap().contains("technischen Fehler"));
        assert_eq!(*port.deleted_channels.lock().unwrap(), vec![1]);
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(db.pool())
        .await
        .expect("sessions");
        assert_eq!(sessions, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn normaler_faq_chat_spiegelt_keine_rohfrage_in_den_log_kanal() {
        let db = db_with_kv().await;
        let port = panel_port();
        let (url, handle, _) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Antwort","observed_at":null}],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, Some(LOG_CHANNEL_ID));
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));

        assert!(
            faq.handle_chat_message(1, 100, 42, "Nani", "Wo ist der Router?")
                .await
        );
        handle.await.expect("knowledge server");

        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Antwort".to_string())]
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_session_antwortet_nach_permission_drift_nicht() {
        let db = db_with_kv().await;
        let port = panel_port();
        port.faq_private_channels.lock().unwrap().clear();
        let (url, server, called) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert!(!called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
        server.abort();
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn bestehender_faq_chat_bekommt_nach_optout_nur_den_hinweis_ohne_brain() {
        let db = db_with_kv().await;
        let port = panel_port();
        let (brain, _, called) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Stateless Antwort","observed_at":null}],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let gated = crate::brain_privacy::PrivacyGatedAnswerer::wrap(
            brain,
            Arc::new(crate::brain_privacy::PgBrainPrivacyGate::new(
                db.pool().clone(),
            )),
            crate::brain_privacy::privacy_check_budget(
                &dl_core::runtime_config::AiOptions::default(),
            ),
        );
        let faq = FaqChat::brain_only(db.pool().clone(), port.clone(), gated, TEST_ANSWER_TIMEOUT);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("privacy tombstone");

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, dl_brain::BRAIN_OPTED_OUT_TEXT.to_string())]
        );
        let messages = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_messages WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("messages");
        assert_eq!(messages, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn stateful_faq_begrenzt_kontext_und_behandelt_stopp_als_frage() {
        let db = db_with_kv().await;
        let port = panel_port();
        let (url, started, release, request_bodies, server) = gated_two_response_knowledge_server(
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Antwort","observed_at":null}],"truncated":false}"#,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        for question in 1..=14 {
            assert_eq!(
                faq.store
                    .add_message("s1", "user", &format!("Vorher {question}"))
                    .await
                    .expect("history"),
                FaqMessageWrite::Stored
            );
        }
        assert_eq!(
            faq.store
                .add_message("s1", "assistant", "ASSISTANT_DARF_NICHT_IN_KNOWLEDGE")
                .await
                .expect("assistant history"),
            FaqMessageWrite::Stored
        );

        let chat = faq.clone();
        let answer =
            tokio::spawn(
                async move { chat.handle_chat_message(1, 100, 42, "Nani", "stopp").await },
            );
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("knowledge start");
        release.notify_one();

        assert!(answer.await.expect("answer task"));
        server.abort();
        assert_eq!(
            *request_bodies.lock().unwrap(),
            vec![
                r#"{"question":"Vorher 5\nVorher 6\nVorher 7\nVorher 8\nVorher 9\nVorher 10\nVorher 11\nVorher 12\nVorher 13\nVorher 14\nstopp"}"#
            ]
        );
        assert_eq!(*port.sent.lock().unwrap(), vec![(100, "Antwort".into())]);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn optout_waehrend_faq_retrieval_wartet_nicht_und_speichert_den_turn_nicht() {
        let db = db_with_kv().await;
        let port = panel_port();
        let (url, started, release, request_bodies, server) = gated_two_response_knowledge_server(
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Verlaufsantwort","observed_at":null}],"truncated":false}"#,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Stateless Antwort","observed_at":null}],"truncated":false}"#,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        assert_eq!(
            faq.store
                .add_message("s1", "user", "Alte private Frage")
                .await
                .expect("history"),
            FaqMessageWrite::Stored
        );
        let chat = faq.clone();
        let answer = tokio::spawn(async move {
            chat.handle_chat_message(1, 100, 42, "Nani", "Aktuelle Frage")
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("stateful knowledge start");
        let optout_pool = db.pool().clone();
        let lock_acquired = Arc::new(tokio::sync::Notify::new());
        let task_acquired = lock_acquired.clone();
        let optout = tokio::spawn(async move {
            let mut tx = optout_pool.begin().await.expect("optout tx");
            crate::privacy::lock_user_privacy(&mut tx, 42)
                .await
                .expect("optout privacy lock");
            task_acquired.notify_one();
            sqlx::query(
                "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
                 VALUES(42, TRUE, now())
                 ON CONFLICT(user_id) DO UPDATE
                    SET opted_out = TRUE, updated_at = excluded.updated_at",
            )
            .execute(&mut *tx)
            .await
            .expect("privacy tombstone");
            tx.commit().await.expect("optout commit");
        });
        assert!(
            tokio::time::timeout(Duration::from_secs(5), lock_acquired.notified())
                .await
                .is_ok(),
            "Opt-out wartet nicht auf die laufende Brain-Antwort"
        );
        optout.await.expect("optout task");
        release.notify_one();

        assert!(answer.await.expect("answer task"));
        let request_bodies = request_bodies.lock().unwrap().clone();
        server.abort();
        assert_eq!(
            request_bodies,
            vec![r#"{"question":"Alte private Frage\nAktuelle Frage"}"#]
        );
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Verlaufsantwort".to_string())]
        );
        let message_counts = sqlx::query_as::<_, (i64, i64)>(
            "SELECT COUNT(*) FILTER (WHERE role = 'user'),
                    COUNT(*) FILTER (WHERE role = 'assistant')
               FROM bot.faq_chat_messages
              WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("message counts");
        assert_eq!(message_counts, (1, 0));
        assert!(crate::privacy::is_opted_out(db.pool(), 42).await);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn erasure_waehrend_faq_retrieval_wartet_nicht_und_speichert_den_turn_nicht() {
        let db = db_with_kv().await;
        let port = faq_category_port();
        let (url, started, release, request_bodies, server) = gated_two_response_knowledge_server(
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Verlaufsantwort","observed_at":null}],"truncated":false}"#,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Stateless nach Erasure","observed_at":null}],"truncated":false}"#,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        assert_eq!(
            faq.store
                .add_message("s1", "user", "Alte private Frage")
                .await
                .expect("history"),
            FaqMessageWrite::Stored
        );
        let chat = faq.clone();
        let answer = tokio::spawn(async move {
            chat.handle_chat_message(1, 100, 42, "Nani", "Aktuelle Frage")
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("stateful knowledge start");
        let erase_pool = db.pool().clone();
        let erase = tokio::spawn(async move {
            crate::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000).await
        });
        tokio::time::timeout(Duration::from_secs(5), erase)
            .await
            .expect("Erasure wartet nicht auf die laufende Brain-Antwort")
            .expect("erase task")
            .expect("privacy delete");
        release.notify_one();

        assert!(answer.await.expect("answer task"));
        let request_bodies = request_bodies.lock().unwrap().clone();
        server.abort();
        assert_eq!(
            request_bodies,
            vec![r#"{"question":"Alte private Frage\nAktuelle Frage"}"#]
        );
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Verlaufsantwort".to_string())]
        );
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(db.pool())
        .await
        .expect("sessions");
        let messages = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_messages WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("messages");
        assert_eq!((sessions, messages), (0, 0));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_antwort_bleibt_bei_speicherfehler_erhalten() {
        let db = db_with_kv().await;
        let port = panel_port();
        let faq = shared_faq(
            db.pool().clone(),
            port.clone(),
            ScriptedBrain::always("Build „Lane Haze“ für Haze: Build-ID 4711"),
            None,
        );
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "ALTER TABLE bot.faq_chat_messages
             ADD CONSTRAINT faq_chat_messages_test_reject CHECK (FALSE) NOT VALID",
        )
        .execute(db.pool())
        .await
        .expect("reject writes");

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Build „Lane Haze“ für Haze: Build-ID 4711".to_string())]
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_answer_survives_a_chat_closed_while_brain_answers() {
        let db = db_with_kv().await;
        let port = panel_port();
        let brain = ScriptedBrain::always("Build-ID 4711");
        let (started, release) = brain.gate_first_call();
        let faq = shared_faq(db.pool().clone(), port.clone(), brain, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        let chat = faq.clone();
        let answer =
            tokio::spawn(
                async move { chat.handle_chat_message(1, 100, 42, "Nani", "Frage").await },
            );
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("Brain gefragt");
        assert!(faq.store.close_session("s1").await.expect("close"));
        release.notify_one();
        assert!(answer.await.expect("answer task"));
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Build-ID 4711".to_string())]
        );
        let stored = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_messages WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("messages");
        assert_eq!(stored, 0);
    }

    #[tokio::test]
    async fn a_lost_faq_answer_gives_the_general_notice() {
        for (message_id, scripted, expected) in [
            (Some(77), None, dl_brain::BRAIN_TIMEOUT_TEXT),
            (None, None, dl_brain::BRAIN_TIMEOUT_TEXT),
            (
                Some(77),
                Some(dl_brain::BrainError::OutcomeUnknown),
                dl_brain::BRAIN_UNAVAILABLE_TEXT,
            ),
        ] {
            let hanging = scripted.is_none();
            let brain = ScriptedBrain::replying(scripted.map(Err).into_iter().collect());
            let _gate = hanging.then(|| brain.gate_first_call());
            let faq = FaqChat::brain_only(lazy_pool(), ticket_port(), brain, TEST_ANSWER_TIMEOUT);
            let text = faq
                .lookup_bound(
                    FaqAsk {
                        question: "Veröffentliche mein Build",
                        user_id: 42,
                        turn: FaqTurn {
                            guild_id: 1,
                            channel_id: 100,
                            message_id,
                            images: &Default::default(),
                            deadline: tokio::time::Instant::now() + Duration::from_millis(200),
                        },
                    },
                    Vec::new(),
                )
                .await;
            assert_eq!(text.0, expected);
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_antwort_bleibt_bei_commit_unsicherheit_sichtbar_und_warnt() {
        let db = db_with_kv().await;
        let port = panel_port();
        let (url, server, _) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Sachantwort","observed_at":null}],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "CREATE FUNCTION bot.faq_answer_test_fail_commit() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'faq answer deferred failure'; END $$",
        )
        .execute(db.pool())
        .await
        .expect("failure function");
        sqlx::query(
            "CREATE CONSTRAINT TRIGGER faq_answer_test_fail_commit_trigger
             AFTER INSERT ON bot.faq_chat_messages
             DEFERRABLE INITIALLY DEFERRED
             FOR EACH ROW WHEN (NEW.role = 'assistant')
             EXECUTE FUNCTION bot.faq_answer_test_fail_commit()",
        )
        .execute(db.pool())
        .await
        .expect("failure trigger");

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);
        server.await.expect("knowledge server");

        assert!(port.deleted_messages.lock().unwrap().is_empty());
        let sent = port.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].1, "Sachantwort");
        assert_eq!(sent[1].1, FAQ_MESSAGE_UNCERTAIN_TEXT);
        assert!(!sent[1]
            .1
            .contains("sende deshalb keine automatische Sachantwort"));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn geloeschter_faq_chat_kanal_antwortet_stateless_und_bleibt_db_leer() {
        let db = db_with_kv().await;
        let port = faq_category_port();
        let (url, handle, _) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Antwort nach Löschung","observed_at":null}],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        crate::privacy::delete_user_data(db.pool(), 42, "test".to_string(), 1_000)
            .await
            .expect("privacy delete");

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("knowledge request")
            .expect("knowledge server");

        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "Antwort nach Löschung".to_string())]
        );
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE user_id = 42",
        )
        .fetch_one(db.pool())
        .await
        .expect("sessions");
        let messages = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_messages WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("messages");
        assert_eq!((sessions, messages), (0, 0));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn geloeschter_faq_chat_antwortet_nach_permission_drift_nicht() {
        let db = db_with_kv().await;
        let port = faq_category_port();
        port.faq_private_channels.lock().unwrap().clear();
        let (url, server, called) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);

        assert!(!faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert!(!called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
        server.abort();
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_db_fehler_antwortet_nach_permission_drift_nicht() {
        let port = faq_category_port();
        port.faq_private_channels.lock().unwrap().clear();
        let faq = FaqChat::new(lazy_pool(), port.clone());

        assert!(!faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_kategorie_meldet_db_ausfall_sichtbar_statt_zu_schweigen() {
        let port = faq_category_port();
        let faq = FaqChat::new(lazy_pool(), port.clone());

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert_eq!(port.sent.lock().unwrap().len(), 1);
        assert!(port.sent.lock().unwrap()[0]
            .1
            .contains("technisch fehlgeschlagen"));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn geschlossener_faq_chat_startet_keine_stateless_antwort() {
        let db = db_with_kv().await;
        let port = faq_category_port();
        let (url, handle, called) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        assert!(faq.store.close_session("s1").await.expect("close"));

        assert!(faq.handle_chat_message(1, 100, 42, "Nani", "Frage").await);

        assert!(!called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
        handle.abort();
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn close_gewinnende_race_sendet_keine_spaete_faq_antwort() {
        let db = db_with_kv().await;
        let pool = db.pool().clone();
        let port = faq_category_port();
        let (url, knowledge_handle, called) = evidence_server(
            200,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
            Duration::ZERO,
        )
        .await;
        let faq = shared_faq(pool.clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        let mut blocker = pool.begin().await.expect("privacy blocker");
        crate::privacy::lock_user_privacy(&mut blocker, 42)
            .await
            .expect("privacy lock");

        let close_store = FaqStore { pool: pool.clone() };
        let close = tokio::spawn(async move { close_store.close_session("s1").await });
        wait_for_db_lock_count(&pool, 1).await;
        let chat = faq.clone();
        let answer =
            tokio::spawn(
                async move { chat.handle_chat_message(1, 100, 42, "Nani", "Frage").await },
            );
        wait_for_db_lock_count(&pool, 2).await;
        blocker.commit().await.expect("release privacy lock");

        assert!(close.await.expect("close task").expect("close result"));
        assert!(answer.await.expect("answer task"));
        assert!(!called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
        knowledge_handle.abort();
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn close_wartet_bei_tombstone_bis_laufende_stateless_antwort_gesendet_ist() {
        let db = db_with_kv().await;
        let port = faq_category_port();
        let (url, started, release, _request_bodies, server) = gated_two_response_knowledge_server(
            r#"{"status":"ready","evidence":[{"id":"C1","source":{"kind":"community_page","title":"Test","path":"public/test.html"},"text":"Stateless Antwort","observed_at":null}],"truncated":false}"#,
            r#"{"status":"ready","evidence":[],"truncated":false}"#,
        )
        .await;
        let faq = shared_faq(db.pool().clone(), port.clone(), url, None);
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("privacy tombstone");
        let chat = faq.clone();
        let answer =
            tokio::spawn(
                async move { chat.handle_chat_message(1, 100, 42, "Nani", "Frage").await },
            );
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("stateless knowledge start");
        let close_handler = Arc::new(FaqHandler { faq: faq.clone() });
        let mut close = tokio::spawn(async move {
            close_handler
                .handle(BridgeInteraction {
                    custom_id: "faq_chat:close:s1".to_string(),
                    guild_id: 1,
                    channel_id: 100,
                    user_id: 42,
                    ..BridgeInteraction::default()
                })
                .await
        });

        assert!(
            tokio::time::timeout(Duration::from_millis(250), &mut close)
                .await
                .is_err(),
            "Close darf die laufende direkte Antwort nicht ueberholen"
        );
        release.notify_one();
        assert!(answer.await.expect("answer task"));
        let close_reply = close.await.expect("close task");
        assert_eq!(close_reply.content.as_deref(), Some("✅ Chat beendet."));
        server.abort();
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![
                (100, "Stateless Antwort".to_string()),
                (100, "🛑 Chat beendet.".to_string())
            ]
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn nutzer_close_mit_tombstone_loescht_und_bestaetigt_direkte_aktion() {
        let db = db_with_kv().await;
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(42, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("privacy tombstone");
        let handler = FaqHandler { faq };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "faq_chat:close:s1".to_string(),
                guild_id: 1,
                channel_id: 100,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(reply.content.as_deref(), Some("✅ Chat beendet."));
        assert_eq!(
            *port.sent.lock().unwrap(),
            vec![(100, "🛑 Chat beendet.".to_string())]
        );
        let sessions = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM bot.faq_chat_sessions WHERE session_id = 's1'",
        )
        .fetch_one(db.pool())
        .await
        .expect("sessions");
        assert_eq!(sessions, 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faq_close_aendert_nach_permission_drift_keinen_zustand() {
        let db = db_with_kv().await;
        let port = panel_port();
        port.faq_private_channels.lock().unwrap().clear();
        let faq = FaqChat::new(db.pool().clone(), port.clone());
        assert!(faq
            .store
            .create_session("s1".into(), 42, "Nani".into(), 100, 1)
            .await
            .expect("session"));
        let handler = FaqHandler { faq: faq.clone() };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "faq_chat:close:s1".to_string(),
                guild_id: 1,
                channel_id: 100,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(reply.content.as_deref(), Some(FAQ_CLOSE_ERROR_TEXT));
        assert_eq!(
            faq.store
                .active_session_in_channel(100)
                .await
                .expect("session"),
            ("s1".to_string(), 42)
        );
        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn faq_close_meldet_db_fehler_statt_falschem_nicht_gefunden() {
        let port = ticket_port();
        let handler = FaqHandler {
            faq: FaqChat::new(lazy_pool(), port.clone()),
        };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "faq_chat:close:s1".to_string(),
                guild_id: 1,
                channel_id: 100,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(reply.content.as_deref(), Some(FAQ_CLOSE_ERROR_TEXT));
        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn panel_postet_einmal_dann_editiert() {
        let db = db_with_kv().await;
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        // Erster ensure: ein Post, kein Edit; ID wird gemerkt.
        faq.ensure_panel().await;
        assert_eq!(*port.posts.lock().unwrap(), 1);
        assert_eq!(*port.edits.lock().unwrap(), 0);
        assert_eq!(faq.panel_message_id().await, Ok(Some(55501)));

        // Zweiter ensure: nur Edit, kein neuer Post (idempotent).
        faq.ensure_panel().await;
        assert_eq!(*port.posts.lock().unwrap(), 1);
        assert_eq!(*port.edits.lock().unwrap(), 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn faqpanel_command_meldet_bestehend_und_erstellt() {
        let db = db_with_kv().await;
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        // Noch kein Panel → Command erstellt es und meldet „wurde erstellt".
        let reply = faq.faqpanel_command(42).await;
        let text = reply.content.unwrap();
        assert!(text.contains("wurde erstellt"), "text: {text}");
        assert!(
            text.contains("/42/1491953161747955853/55501"),
            "jump: {text}"
        );
        assert_eq!(*port.posts.lock().unwrap(), 1);

        // Erneuter Command → meldet „existiert bereits", postet nicht erneut.
        let reply = faq.faqpanel_command(42).await;
        assert!(reply.content.unwrap().contains("existiert bereits"));
        assert_eq!(*port.posts.lock().unwrap(), 1);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn heilt_duplikat_aus_altem_key() {
        let db = db_with_kv().await;
        // Kanonisches Panel (Python-Key) = 100, Duplikat unter Alt-Key = 200.
        dl_central_db::kv::set(db.pool(), PANEL_KV_NS, PANEL_KV_KEY, "100")
            .await
            .unwrap();
        dl_central_db::kv::set(db.pool(), PANEL_KV_NS, "message_id", "200")
            .await
            .unwrap();
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        faq.ensure_panel().await;

        // Das Duplikat (200) wurde gelöscht, das kanonische (100) nur editiert.
        assert_eq!(*port.deleted.lock().unwrap(), vec![200]);
        assert_eq!(*port.posts.lock().unwrap(), 0);
        assert_eq!(*port.edits.lock().unwrap(), 1);
        // Der Alt-Key ist entfernt.
        assert_eq!(
            dl_central_db::kv::get(db.pool(), PANEL_KV_NS, "message_id")
                .await
                .unwrap(),
            None
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn fehlgeschlagene_duplikat_loeschung_behaelt_alten_key() {
        let db = db_with_kv().await;
        dl_central_db::kv::set(db.pool(), PANEL_KV_NS, PANEL_KV_KEY, "100")
            .await
            .unwrap();
        dl_central_db::kv::set(db.pool(), PANEL_KV_NS, "message_id", "200")
            .await
            .unwrap();
        let port = panel_port();
        *port.delete_panel_fails.lock().unwrap() = true;
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        faq.ensure_panel().await;

        assert_eq!(*port.deleted.lock().unwrap(), vec![200]);
        assert_eq!(
            dl_central_db::kv::get(db.pool(), PANEL_KV_NS, "message_id")
                .await
                .unwrap()
                .as_deref(),
            Some("200")
        );
    }

    #[tokio::test]
    async fn ticket_auto_help_ohne_shadow_bleibt_vor_knowledge_fail_closed() {
        let port = ticket_port();
        let (url, handle, knowledge_called) = knowledge_server(
            200,
            r#"{"answerable":true,"answer":"Ticket-Antwort","sources":[]}"#,
            Duration::ZERO,
        )
        .await;
        let faq = ticket_faq_with_shadow(port.clone(), url, None);

        faq.handle_ticket_message(1, 222, 111111111111111111, "Steam geht nicht")
            .await;
        handle.abort();

        assert!(
            !knowledge_called.load(Ordering::SeqCst),
            "ohne Shadow darf kein Knowledge-Request starten"
        );
        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ticket_auto_help_ohne_shadow_loggt_sicheres_uncertain() {
        let port = ticket_port();
        let faq = ticket_faq_with_shadow(port.clone(), ScriptedBrain::replying(Vec::new()), None);
        let marker = "TICKET_NO_SHADOW_MARKER";
        let question = format!("{marker}{}", '\u{7}');
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        faq.handle_ticket_message(1, 222, 111111111111111111, &question)
            .await;
        drop(guard);

        let logs = capture.text();
        for field in [
            "verdict=uncertain",
            "confidence=none",
            "retrieval_score=absent",
            "reason=shadow_not_configured",
            "sources=absent",
            "error_class=shadow_not_configured",
        ] {
            assert!(logs.contains(field), "missing {field}: {logs}");
        }
        assert!(!logs.contains(marker), "{logs}");
        assert!(!logs.contains('\u{7}'), "{logs}");
        assert!(!logs.contains("question="), "{logs}");
        assert!(
            logs.contains(&format!("question_chars={}", question.chars().count())),
            "{logs}"
        );
        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ticket_shadow_leeres_erstes_event_verbraucht_one_shot_nicht() {
        let port = ticket_port();
        let brain = ScriptedBrain::answering("Zweite Nachricht verarbeitet");
        let faq = ticket_faq(port.clone(), brain.clone());

        faq.handle_ticket_message(1, 222, 111111111111111111, " \n ")
            .await;
        faq.handle_ticket_message(1, 222, 111111111111111111, "Zweite gültige Textnachricht")
            .await;

        assert_eq!(brain.call_count(), 1);
        let body: serde_json::Value =
            serde_json::from_str(&brain.bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(body["question"], "Zweite gültige Textnachricht");
        let sent = port.sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].1.contains("Zweite Nachricht verarbeitet"));
    }

    #[tokio::test]
    async fn ticket_shadow_one_shot_ueberlebt_neue_faq_instanz() {
        let port = ticket_port();
        let first_brain = ScriptedBrain::answering("Erster Kandidat");
        let second_brain = ScriptedBrain::answering("Zweiter Kandidat");
        let ticket_claims: Arc<dyn TicketClaimStore> = Arc::new(MemoryTicketClaimStore::default());
        let first = ticket_faq_with_claim_store(
            port.clone(),
            first_brain.clone(),
            Some(LOG_CHANNEL_ID),
            ticket_claims.clone(),
        );
        let second = ticket_faq_with_claim_store(
            port.clone(),
            second_brain.clone(),
            Some(LOG_CHANNEL_ID),
            ticket_claims,
        );

        first
            .handle_ticket_message(1, 222, 111111111111111111, "Erste Nachricht")
            .await;
        second
            .handle_ticket_message(1, 222, 111111111111111111, "Nach Neustart")
            .await;

        assert_eq!(first_brain.call_count() + second_brain.call_count(), 1);
        assert_eq!(port.sent.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn ticket_shadow_claim_fehler_bleibt_vor_side_effects_fail_closed() {
        let port = ticket_port();
        let (url, handle, knowledge_called) = knowledge_server(
            200,
            r#"{"answerable":false,"answer":null,"sources":[]}"#,
            Duration::ZERO,
        )
        .await;
        let ticket_marker = "PRIVATE_TICKET_CLAIM_FAILURE_MARKER";
        let candidate_marker = "PRIVATE_CANDIDATE_CLAIM_FAILURE_MARKER";
        let faq = FaqChat::brain_only(lazy_pool(), port.clone(), url, TEST_ANSWER_TIMEOUT);
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        faq.handle_ticket_message(1, 222, 111111111111111111, ticket_marker)
            .await;
        drop(guard);
        handle.abort();

        assert!(!knowledge_called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
        let logs = capture.text();
        assert!(logs.contains("reason=ticket_claim_failed"), "{logs}");
        assert!(logs.contains("error_class=ticket_claim_failed"), "{logs}");
        for private in [ticket_marker, candidate_marker] {
            assert!(!logs.contains(private), "Rohtext im Journal: {logs}");
        }
    }

    #[tokio::test]
    async fn ticket_shadow_yes_nutzt_wissen_und_postet_nur_kandidat() {
        let port = ticket_port();
        let candidate = "CANDIDATE_YES_MARKER";
        let question = "TICKET_YES_MARKER";
        let brain = ScriptedBrain::answering(candidate);
        let faq = ticket_faq(port.clone(), brain.clone());
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        faq.handle_ticket_message(1, 222, 111111111111111111, question)
            .await;
        drop(guard);

        assert_eq!(brain.call_count(), 1);
        let sent = port.sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, LOG_CHANNEL_ID);
        assert_ne!(sent[0].0, 222);
        assert_ne!(sent[0].0, 111111111111111111);
        assert!(sent[0].1.contains("Urteil: yes"));
        assert!(sent[0].1.contains("<#222>"));
        assert!(sent[0].1.contains(&format!("Kandidat:\n{candidate}")));
        let logs = capture.text();
        assert!(logs.contains("candidate_status=\"generated\""), "{logs}");
        assert!(!logs.contains(question), "{logs}");
        assert!(!logs.contains(candidate), "{logs}");
    }

    #[tokio::test]
    async fn ticket_shadow_postet_ohne_brain_antwort_nichts() {
        for brain in [
            ScriptedBrain::replying(Vec::new()),
            ScriptedBrain::failing(),
        ] {
            let port = ticket_port();
            let faq = ticket_faq(port.clone(), brain.clone());

            faq.handle_ticket_message(1, 222, 111111111111111111, "Unbekanntes Problem")
                .await;

            assert_eq!(brain.call_count(), 1);
            assert!(port.sent.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn ticket_shadow_sendefehler_loggt_nur_maschinenlesbaren_status() {
        let port = ticket_port();
        *port.send_message_fails.lock().unwrap() = true;
        let ticket_marker = "PRIVATE_TICKET_SEND_FAILURE_MARKER";
        let candidate_marker = "PRIVATE_CANDIDATE_SEND_FAILURE_MARKER";
        let brain = ScriptedBrain::answering(candidate_marker);
        let handle = tokio::spawn(async {});
        let knowledge_called = Called(brain.clone());
        let faq = ticket_faq(port.clone(), brain);
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        faq.handle_ticket_message(1, 222, 111111111111111111, ticket_marker)
            .await;
        drop(guard);
        handle.await.unwrap();

        assert!(knowledge_called.load(Ordering::SeqCst));
        assert_eq!(port.sent.lock().unwrap().len(), 1);
        let logs = capture.text();
        assert!(
            logs.contains("shadow_send_status=\"failed\""),
            "Sendefehlerstatus fehlt: {logs}"
        );
        for private in [ticket_marker, candidate_marker, "SHADOW_SEND_ERROR_MARKER"] {
            assert!(!logs.contains(private), "Rohtext im Journal: {logs}");
        }
    }

    #[tokio::test]
    async fn ticket_auto_help_shadow_gleich_ticket_bleibt_fail_closed() {
        // Fehlkonfiguration: der Shadow-Kanal ist derselbe wie der aktuelle Ticket-Kanal.
        // Dann darf weder Knowledge gefragt noch etwas gepostet werden (sonst landet die
        // Bot-Antwort sichtbar im Mitglieder-Ticket). Die Entscheidung wird sicher geloggt.
        let port = ticket_port();
        let (url, handle, knowledge_called) = knowledge_server(
            200,
            r#"{"answerable":true,"answer":"Ticket-Antwort","sources":[]}"#,
            Duration::ZERO,
        )
        .await;
        let faq = ticket_faq_with_shadow(port.clone(), url, Some(222));

        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        let marker = "TICKET_EQUAL_SHADOW_MARKER";
        let question = format!("{marker}{}", '\u{1f}');
        faq.handle_ticket_message(1, 222, 111111111111111111, &question)
            .await;
        drop(guard);
        handle.abort();

        assert!(
            !knowledge_called.load(Ordering::SeqCst),
            "bei Shadow==Ticket darf kein Knowledge-Request starten"
        );
        assert!(
            port.sent.lock().unwrap().is_empty(),
            "bei Shadow==Ticket darf nichts gepostet werden"
        );
        let logs = capture.text();
        assert!(logs.contains("reason=shadow_equals_ticket"), "{logs}");
        assert!(logs.contains("error_class=shadow_equals_ticket"), "{logs}");
        assert!(!logs.contains(marker), "{logs}");
        assert!(!logs.contains('\u{1f}'), "{logs}");
        assert!(!logs.contains("question="), "{logs}");
        assert!(
            logs.contains(&format!("question_chars={}", question.chars().count())),
            "{logs}"
        );
    }

    #[tokio::test]
    async fn ticket_auto_help_lehnt_nicht_freigegebenen_shadow_vor_knowledge_ab() {
        let port = ticket_port();
        let (url, handle, knowledge_called) = knowledge_server(
            200,
            r#"{"answerable":true,"answer":"Ticket-Antwort","sources":[]}"#,
            Duration::ZERO,
        )
        .await;
        let faq = ticket_faq_with_shadow(port.clone(), url, Some(999));
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        let marker = "TICKET_NOT_ALLOWLISTED_MARKER";
        let question = format!("{marker}{}", '\0');
        faq.handle_ticket_message(1, 222, 111111111111111111, &question)
            .await;
        drop(guard);
        handle.abort();

        assert!(
            !knowledge_called.load(Ordering::SeqCst),
            "nicht freigegebener Shadow darf keinen Knowledge-Request starten"
        );
        assert!(port.sent.lock().unwrap().is_empty());
        let logs = capture.text();
        assert!(logs.contains("reason=shadow_not_allowlisted"), "{logs}");
        assert!(
            logs.contains("error_class=shadow_not_allowlisted"),
            "{logs}"
        );
        assert!(!logs.contains(marker), "{logs}");
        assert!(!logs.contains('\0'), "{logs}");
        assert!(!logs.contains("question="), "{logs}");
        assert!(
            logs.contains(&format!("question_chars={}", question.chars().count())),
            "{logs}"
        );
    }

    #[tokio::test]
    async fn ticket_auto_help_ignoriert_events_ohne_guild() {
        let port = ticket_port();
        let (url, handle, knowledge_called) = knowledge_server(
            200,
            r#"{"answerable":true,"answer":"Ticket-Antwort","sources":[]}"#,
            Duration::ZERO,
        )
        .await;
        let faq = ticket_faq_with_shadow(port.clone(), url, None);

        faq.handle_ticket_message(0, 222, 111111111111111111, "Steam geht nicht")
            .await;
        handle.abort();

        assert!(!knowledge_called.load(Ordering::SeqCst));
        assert!(port.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ticket_shadow_buendelt_nachrichten_desselben_mitglieds() {
        let port = ticket_port();
        let brain = ScriptedBrain::answering("Gebündelter Kandidat");
        let faq = ticket_faq_with_opening_window(port.clone(), brain.clone());

        faq.handle_ticket_message(1, 222, 111111111111111111, "Erste Nachricht")
            .await;
        faq.handle_ticket_message(1, 222, 111111111111111111, "Zweite Nachricht")
            .await;
        faq.handle_ticket_message(1, 222, 999999999999999999, "Fremde Nachricht")
            .await;
        tokio::time::timeout(Duration::from_secs(1), async {
            while brain.call_count() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Brain-Aufruf");

        assert_eq!(brain.call_count(), 1);
        let body: serde_json::Value =
            serde_json::from_str(&brain.bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(body["question"], "Erste Nachricht\nZweite Nachricht");
        assert_eq!(port.sent.lock().unwrap().len(), 1);
    }

    #[cfg(feature = "testing")]
    async fn block_panel_id_writes(pool: &PgPool) {
        sqlx::raw_sql(
            "CREATE FUNCTION bot.refuse_panel_id() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'write refused'; END $$; \
             CREATE TRIGGER refuse_panel_id BEFORE INSERT OR UPDATE ON bot.kv_store \
             FOR EACH ROW WHEN (NEW.k = 'panel_msg_id') EXECUTE FUNCTION bot.refuse_panel_id();",
        )
        .execute(pool)
        .await
        .expect("block panel id writes");
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn an_unsaved_panel_is_removed_again_and_named_in_the_reply() {
        let db = db_with_kv().await;
        block_panel_id_writes(db.pool()).await;
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        let text = faq.faqpanel_command(42).await.content.unwrap_or_default();

        assert!(text.contains("wieder entfernt"), "text: {text}");
        assert_eq!(*port.deleted.lock().unwrap(), vec![55501]);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn an_unsaved_panel_that_stays_is_linked_in_the_reply() {
        let db = db_with_kv().await;
        block_panel_id_writes(db.pool()).await;
        let port = panel_port();
        *port.delete_panel_fails.lock().unwrap() = true;
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        let text = faq.faqpanel_command(42).await.content.unwrap_or_default();

        assert!(text.contains("nicht gespeichert"), "text: {text}");
        assert!(
            text.contains("/42/1491953161747955853/55501"),
            "text: {text}"
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn fehlgeschlagener_panel_id_read_postet_kein_panel_und_loescht_nichts() {
        let port = panel_port();
        let faq = FaqChat::new(lazy_pool(), port.clone());

        faq.ensure_panel().await;

        assert_eq!(*port.posts.lock().unwrap(), 0);
        assert_eq!(*port.edits.lock().unwrap(), 0);
        assert!(port.deleted.lock().unwrap().is_empty());

        let reply = faq.faqpanel_command(42).await;
        let text = reply.content.unwrap_or_default();
        assert!(
            text.contains("nicht aus der Datenbank lesen"),
            "text: {text}"
        );
        assert_eq!(*port.posts.lock().unwrap(), 0);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn unlesbare_panel_id_zaehlt_als_fehlend_und_erstellt_panel_neu() {
        let db = db_with_kv().await;
        kv::set(db.pool(), PANEL_KV_NS, PANEL_KV_KEY, "ungueltig")
            .await
            .expect("seed invalid canonical");
        let port = panel_port();
        let faq = FaqChat::new(db.pool().clone(), port.clone());

        assert_eq!(faq.panel_message_id().await, Ok(None));

        let reply = faq.faqpanel_command(42).await;
        let text = reply.content.unwrap_or_default();
        assert!(text.contains("FAQ Panel wurde erstellt"), "text: {text}");
        assert!(
            !text.contains("nicht aus der Datenbank lesen"),
            "text: {text}"
        );
        assert_eq!(*port.posts.lock().unwrap(), 1);
        assert!(matches!(faq.panel_message_id().await, Ok(Some(_))));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn ungespeicherte_antwort_meldet_fehler_und_timeout_als_unsicher() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("FAQ-Testdatenbank");
        let port = faq_category_port();
        let brain = ScriptedBrain::answering("Kurze Sachantwort");
        let faq = FaqChat::brain_only(db.pool().clone(), port.clone(), brain, TEST_ANSWER_TIMEOUT);
        assert!(faq
            .store
            .create_session("unstored-err".into(), 42, "Test".into(), 100, 1)
            .await
            .expect("session"));
        sqlx::query(
            r#"
            CREATE OR REPLACE FUNCTION reject_faq_message_insert() RETURNS trigger AS $$
            BEGIN
                RAISE EXCEPTION 'simulated faq message insert failure';
            END;
            $$ LANGUAGE plpgsql;
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create reject function");
        sqlx::query(
            r#"
            CREATE TRIGGER trg_reject_faq_message_insert
            BEFORE INSERT ON bot.faq_chat_messages
            FOR EACH ROW EXECUTE FUNCTION reject_faq_message_insert();
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create reject trigger");

        *port.send_message_fails.lock().unwrap() = true;
        let err = faq
            .answer_statefully(
                "unstored-err",
                "Wie funktioniert Parry?",
                FaqTurn {
                    guild_id: 1,
                    channel_id: 100,
                    message_id: Some(77),
                    images: &Default::default(),
                    deadline: tokio::time::Instant::now() + TEST_ANSWER_TIMEOUT,
                },
            )
            .await
            .expect_err("send failure must return CleanupUncertain");
        assert!(matches!(
            err,
            FaqAnswerDeliveryError::CleanupUncertain(ref detail)
                if detail.contains("unstored answer delivery uncertain")
        ));

        *port.send_message_fails.lock().unwrap() = false;
        *port.send_message_delay.lock().unwrap() =
            Some(FAQ_DISCORD_IO_TIMEOUT + Duration::from_millis(200));
        let timeout_err = faq
            .answer_statefully(
                "unstored-err",
                "Wie funktioniert Parry?",
                FaqTurn {
                    guild_id: 1,
                    channel_id: 100,
                    message_id: Some(78),
                    images: &Default::default(),
                    deadline: tokio::time::Instant::now() + Duration::from_secs(10),
                },
            )
            .await
            .expect_err("send timeout must return CleanupUncertain");
        assert!(matches!(
            timeout_err,
            FaqAnswerDeliveryError::CleanupUncertain(ref detail)
                if detail.contains("unstored answer delivery timeout")
        ));
    }
}
