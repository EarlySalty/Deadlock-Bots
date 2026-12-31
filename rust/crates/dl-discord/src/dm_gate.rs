use serde_json::{json, Map, Value};
use serenity::all::{ButtonStyle, ChannelId, CreateActionRow, CreateButton};
use sqlx::PgPool;

use crate::adapter::DiscordAdapter;
use crate::guild_gate::Scope;
use crate::interactions::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};

pub const DM_OPTOUT_CUSTOM_ID: &str = "dm_optout:global";
pub const DM_OPTOUT_LABEL: &str = "Keine Bot-Nachrichten mehr";
pub const DM_OPTOUT_CONFIRMATION: &str = "Alles klar, der Bot schreibt dir ab jetzt keine Nachrichten mehr von sich aus. Antworten auf deine eigenen Befehle und Klicks bekommst du weiterhin.";
pub const DM_OPTIN_CUSTOM_ID: &str = "dm_optout:undo";
pub const DM_OPTIN_LABEL: &str = "Doch wieder Nachrichten erhalten";
pub const DM_OPTIN_CONFIRMATION: &str = "Alles klar, der Bot darf dir wieder schreiben.";
pub const DM_OPTOUT_FAILED: &str =
    "Das hat gerade nicht geklappt. Versuch es bitte gleich noch einmal.";
pub const DM_OPTIN_STALE: &str = "Dieser Knopf ist veraltet. Deine Einstellung hat sich inzwischen geändert. Nutze bitte den Knopf in der neuesten Nachricht des Bots.";

const MAX_CLASSIC_ACTION_ROWS: usize = 5;
const COMPONENTS_V2_FLAG: u64 = 1 << 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmIntent {
    Proactive(&'static str),
    Reply,
    Moderation,
    Security,
    Cleanup,
    Internal,
    CoachingDuty,
}

impl DmIntent {
    pub fn is_gated(self) -> bool {
        matches!(self, DmIntent::Proactive(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmStage {
    OpenChannel,
    SendMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmFailureKind {
    NotSent,
    Unclear,
}

#[derive(Debug, thiserror::Error)]
pub enum DmError {
    #[error("Nutzer hat Bot-DMs abbestellt")]
    OptedOut,
    #[error("DM-Opt-out-Pruefung nicht verfuegbar: {0}")]
    GateUnavailable(String),
    #[error("{source}")]
    Discord {
        stage: DmStage,
        #[source]
        source: Box<serenity::Error>,
    },
}

impl DmError {
    pub fn open_channel(err: serenity::Error) -> Self {
        Self::Discord {
            stage: DmStage::OpenChannel,
            source: Box::new(err),
        }
    }

    pub fn send_message(err: serenity::Error) -> Self {
        Self::Discord {
            stage: DmStage::SendMessage,
            source: Box::new(err),
        }
    }

    pub fn discord(&self) -> Option<&serenity::Error> {
        match self {
            DmError::Discord { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }

    pub fn stage(&self) -> Option<DmStage> {
        match self {
            DmError::Discord { stage, .. } => Some(*stage),
            _ => None,
        }
    }

    pub fn failure_kind(&self) -> DmFailureKind {
        match self.stage() {
            Some(DmStage::SendMessage) => match self.discord() {
                Some(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(
                    resp,
                ))) if (400..500).contains(&resp.status_code.as_u16()) => DmFailureKind::NotSent,
                Some(serenity::Error::Http(serenity::http::HttpError::Request(err)))
                    if err.is_connect() =>
                {
                    DmFailureKind::NotSent
                }
                _ => DmFailureKind::Unclear,
            },
            Some(DmStage::OpenChannel) | None => DmFailureKind::NotSent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmDelivery {
    pub channel_id: u64,
    pub message_id: u64,
}

pub fn dm_channel_body(user_id: u64) -> Value {
    json!({ "recipient_id": user_id.to_string() })
}

pub fn dm_channel_recipient(body: &Value) -> Option<&Value> {
    body.as_object()
        .filter(|body| body.len() == 1)
        .and_then(|body| body.get("recipient_id"))
}

pub fn optout_button_row() -> Value {
    json!({
        "type": 1,
        "components": [{
            "type": 2,
            "style": 2,
            "label": DM_OPTOUT_LABEL,
            "custom_id": DM_OPTOUT_CUSTOM_ID,
        }]
    })
}

pub fn optin_button_row(generation: &str) -> Value {
    json!({
        "type": 1,
        "components": [{
            "type": 2,
            "style": 2,
            "label": DM_OPTIN_LABEL,
            "custom_id": format!("{DM_OPTIN_CUSTOM_ID}:{generation}"),
        }]
    })
}

pub fn optout_action_row() -> CreateActionRow {
    CreateActionRow::Buttons(vec![CreateButton::new(DM_OPTOUT_CUSTOM_ID)
        .label(DM_OPTOUT_LABEL)
        .style(ButtonStyle::Secondary)])
}

fn carries_optout_button(body: &Map<String, Value>) -> bool {
    body.get("components")
        .map(|components| components.to_string().contains(DM_OPTOUT_CUSTOM_ID))
        .unwrap_or(false)
}

fn uses_components_v2(body: &Map<String, Value>) -> bool {
    body.get("flags")
        .and_then(Value::as_u64)
        .is_some_and(|flags| flags & COMPONENTS_V2_FLAG != 0)
}

pub fn attach_optout_button(body: &mut Map<String, Value>) {
    if carries_optout_button(body) {
        return;
    }
    let v2 = uses_components_v2(body);
    match body.get_mut("components") {
        Some(Value::Array(rows)) => {
            if v2 || rows.len() < MAX_CLASSIC_ACTION_ROWS {
                rows.push(optout_button_row());
            } else {
                tracing::warn!("Bot-DM hat keinen Platz mehr fuer den Opt-out-Knopf");
            }
        }
        _ => {
            body.insert("components".into(), json!([optout_button_row()]));
        }
    }
}

pub async fn check_dm_allowed(
    pool: Option<&PgPool>,
    user_id: u64,
    intent: DmIntent,
) -> Result<(), DmError> {
    if !intent.is_gated() {
        return Ok(());
    }
    let Some(pool) = pool else {
        return Err(DmError::GateUnavailable(
            "kein Datenbankzugang verknuepft".to_string(),
        ));
    };
    match dl_central_db::is_dm_opted_out(pool, user_id).await {
        Ok(false) => Ok(()),
        Ok(true) => {
            if let DmIntent::Proactive(feature) = intent {
                tracing::info!(feature, "Bot-DM unterdrueckt: globaler Opt-out");
            }
            Err(DmError::OptedOut)
        }
        Err(_) => Err(DmError::GateUnavailable(
            "DM suppression unavailable".into(),
        )),
    }
}

pub(crate) async fn open_proactive_dm_under_lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    http: &serenity::http::Http,
    user_id: u64,
) -> Result<ChannelId, DmError> {
    let id =
        i64::try_from(user_id).map_err(|_| DmError::GateUnavailable("Invalid user id".into()))?;
    sqlx::query("SELECT core.dm_suppression_lock($1)")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(|_| DmError::GateUnavailable("DM suppression unavailable".into()))?;
    if dl_central_db::dm_optout::lookup_dm_in_transaction(tx, id)
        .await
        .map_err(|_| DmError::GateUnavailable("DM suppression unavailable".into()))?
    {
        return Err(DmError::OptedOut);
    }
    Ok(serenity::all::UserId::new(user_id)
        .create_dm_channel(http)
        .await
        .map_err(DmError::open_channel)?
        .id)
}

pub async fn claim_requested_reply(
    pool: Option<&PgPool>,
    user_id: u64,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, DmError> {
    let pool = pool.ok_or_else(|| DmError::GateUnavailable("DM suppression unavailable".into()))?;
    dl_central_db::dm_optout::claim_requested_dm_send(pool, user_id)
        .await
        .map_err(|_| DmError::GateUnavailable("DM suppression unavailable".into()))?
        .ok_or(DmError::OptedOut)
}

async fn release_claim(claim: sqlx::Transaction<'static, sqlx::Postgres>) {
    if let Err(err) = claim.rollback().await {
        tracing::warn!(%err, "DM-Freigabe konnte nicht sauber beendet werden");
    }
}

impl DiscordAdapter {
    pub fn link_dm_gate(&self, pool: PgPool) {
        let _ = self.dm_gate.set(pool);
    }

    pub async fn open_dm_channel(
        &self,
        user_id: u64,
        intent: DmIntent,
    ) -> Result<ChannelId, DmError> {
        check_dm_allowed(self.dm_gate.get(), user_id, intent).await?;
        let body = dm_channel_body(user_id);
        let channel = self
            .rest(|http| http.create_private_channel(&body))
            .await
            .map_err(DmError::open_channel)?;
        Ok(channel.id)
    }

    #[must_use = "hold the returned transaction until the message write finishes"]
    pub async fn claim_dm_dispatch(
        &self,
        user_id: u64,
        intent: DmIntent,
    ) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, DmError> {
        if !intent.is_gated() {
            return Ok(None);
        }
        let pool = self
            .dm_gate
            .get()
            .ok_or_else(|| DmError::GateUnavailable("DM suppression unavailable".into()))?;
        Ok(Some(
            dl_central_db::dm_optout::claim_dm_send(pool, user_id)
                .await
                .map_err(|_| DmError::GateUnavailable("DM suppression unavailable".into()))?
                .ok_or(DmError::OptedOut)?,
        ))
    }

    pub async fn deliver_requested_reply_dm(
        &self,
        user_id: u64,
        body: &Map<String, Value>,
    ) -> Result<DmDelivery, DmError> {
        let channel_id = self.open_dm_channel(user_id, DmIntent::Reply).await?;
        let claim = claim_requested_reply(self.dm_gate.get(), user_id).await?;
        let sent = self
            .rest(|http| http.send_message(channel_id, Vec::new(), body))
            .await;
        release_claim(claim).await;
        let message = sent.map_err(DmError::send_message)?;
        Ok(DmDelivery {
            channel_id: channel_id.get(),
            message_id: message.id.get(),
        })
    }

    pub async fn deliver_dm(
        &self,
        user_id: u64,
        intent: DmIntent,
        body: &Map<String, Value>,
    ) -> Result<DmDelivery, DmError> {
        let channel_id = self.open_dm_channel(user_id, intent).await?;
        let mut body = body.clone();
        if intent.is_gated() {
            attach_optout_button(&mut body);
        }
        let claim = self.claim_dm_dispatch(user_id, intent).await?;
        let sent = self.http.send_message(channel_id, Vec::new(), &body).await;
        if let Some(claim) = claim {
            release_claim(claim).await;
        }
        let message = sent.map_err(DmError::send_message)?;
        Ok(DmDelivery {
            channel_id: channel_id.get(),
            message_id: message.id.get(),
        })
    }
}

pub struct DmOptoutHandler {
    pool: PgPool,
}

impl DmOptoutHandler {
    pub fn new(pool: PgPool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { pool })
    }
}

fn optout_confirmation(generation: Option<String>) -> BridgeReply {
    BridgeReply {
        components: generation.as_deref().map(|g| json!([optin_button_row(g)])),
        ..BridgeReply::ephemeral_text(DM_OPTOUT_CONFIRMATION)
    }
}

#[async_trait::async_trait]
impl InteractionHandler for DmOptoutHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        match dl_central_db::set_dm_opted_out(&self.pool, interaction.user_id, "dm_optout_button")
            .await
        {
            Ok(()) => {
                tracing::info!("Globaler Bot-DM-Opt-out gesetzt");
                let generation =
                    dl_central_db::dm_optout::consent_generation(&self.pool, interaction.user_id)
                        .await
                        .ok()
                        .flatten();
                optout_confirmation(generation)
            }
            Err(_) => {
                tracing::warn!("Globaler Bot-DM-Opt-out fehlgeschlagen");
                BridgeReply::ephemeral_text(DM_OPTOUT_FAILED)
            }
        }
    }
}

pub struct DmOptinHandler {
    pool: PgPool,
}

impl DmOptinHandler {
    pub fn new(pool: PgPool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { pool })
    }
}

#[async_trait::async_trait]
impl InteractionHandler for DmOptinHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let Some(generation) = interaction.custom_id.strip_prefix("dm_optout:undo:") else {
            return BridgeReply::ephemeral_text(
                "Diese Bestätigung ist nicht mehr gültig. Bitte verwende die aktuelle Datenschutzeinstellung.",
            );
        };
        match dl_central_db::dm_optout::confirm_dm_opt_in(
            &self.pool,
            interaction.user_id,
            generation,
            generation,
        )
        .await
        {
            Ok(true) => BridgeReply::ephemeral_text(DM_OPTIN_CONFIRMATION),
            Ok(false) => BridgeReply::ephemeral_text(DM_OPTIN_STALE),
            Err(_) => BridgeReply::ephemeral_text(DM_OPTOUT_FAILED),
        }
    }
}
pub fn register(router: &mut InteractionRouter, pool: PgPool) {
    router.on_custom_id(
        DM_OPTOUT_CUSTOM_ID,
        Scope::AlwaysOn,
        DmOptoutHandler::new(pool.clone()),
    );
    let optin = DmOptinHandler::new(pool);
    router.on_custom_id(DM_OPTIN_CUSTOM_ID, Scope::AlwaysOn, optin.clone());
    router.on_prefix("dm_optout:undo:", Scope::AlwaysOn, optin);
}
