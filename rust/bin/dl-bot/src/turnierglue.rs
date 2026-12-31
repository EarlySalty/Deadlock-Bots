use dl_discord::{FeatureKey, Scope};
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use dl_ai::{GenerateRequest, TextGenerator};
use dl_bridges::card_action::{ActionClaim, ActionGuardState};
use dl_core::runtime_config::{
    HTTP_POOL_IDLE_TIMEOUT_MS, INTERNAL_API_CONNECT_TIMEOUT_MS, TURNIER_PROPOSAL_TIMEOUT_MS,
};
use dl_discord::{
    BridgeInteraction, BridgeReply, DiscordAdapter, InteractionHandler, InteractionRouter,
    ModalField, ModalSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use serenity::all::{ChannelId, MessageId};

const PROPOSAL_CHANNEL_ID: u64 = 1_474_543_558_793_887_937;
const MOD_ROLE_ID: u64 = 1_337_518_124_647_579_661;
const COMMUNITY_MOD_ROLE_ID: u64 = 1_401_891_955_931_222_110;
const GOLD: u64 = 0xC8A86B;
const COMPONENTS_V2: u64 = 32_768;
const INTERNAL_TOKEN_HEADER: &str = "X-Internal-Token";
const INTERNAL_API_CONNECT_TIMEOUT: Duration =
    Duration::from_millis(INTERNAL_API_CONNECT_TIMEOUT_MS);
const INTERNAL_API_POOL_IDLE_TIMEOUT: Duration = Duration::from_millis(HTTP_POOL_IDLE_TIMEOUT_MS);
const PROPOSAL_REQUEST_TIMEOUT: Duration = Duration::from_millis(TURNIER_PROPOSAL_TIMEOUT_MS);
pub(crate) const INTERNAL_API_ERROR: &str =
    "Die Turnierverwaltung antwortet gerade nicht. Bitte versuch es gleich noch einmal.";
const WRITE_OUTCOME_UNKNOWN: &str = "Es ist unklar, ob das gespeichert wurde. Bitte prüf die Karte, bevor du es noch einmal versuchst. Sie kann noch den alten Stand zeigen.";
const PREFIX: &str = "turnier-proposal:";

#[derive(Debug, PartialEq)]
enum RequestFailure {
    Rejected(String),
    NotSent,
    Unknown,
}

impl RequestFailure {
    fn write_text(self) -> String {
        match self {
            Self::Rejected(detail) => detail,
            Self::NotSent => INTERNAL_API_ERROR.to_string(),
            Self::Unknown => WRITE_OUTCOME_UNKNOWN.to_string(),
        }
    }
}

#[derive(Deserialize)]
struct ProposalRejection {
    detail: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ProposalEnvelope {
    proposal: Proposal,
    #[serde(default)]
    votes: Vec<ProposalVote>,
    #[serde(default)]
    feedback: Vec<ProposalFeedback>,
    #[serde(default)]
    learning_feedback: Vec<ProposalFeedback>,
    approvals: i64,
    required_approvals: i64,
    #[serde(default)]
    went_live: bool,
    #[serde(default)]
    announcement_posted: bool,
    tournament_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct Proposal {
    id: i64,
    config_json: String,
    proposal_message_id: Option<String>,
    channel_id: Option<String>,
    tournament_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProposalVote {
    caster_discord_id: String,
    decision: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ProposalFeedback {
    caster_discord_id: String,
    raw_text: String,
}

#[derive(Debug, Serialize)]
struct VoteRequest {
    actor_id: String,
    role_ids: Vec<String>,
    decision: &'static str,
    reason: Option<String>,
}

#[derive(Debug, Serialize)]
struct RevisionRequest {
    role_ids: Vec<String>,
    config_json: String,
}

#[derive(Debug, Serialize)]
struct ActivateRevisionRequest {
    actor_id: String,
    role_ids: Vec<String>,
    feedback: String,
    channel_id: String,
    message_id: String,
}

#[derive(Debug, Serialize)]
struct RenderedRequest {
    config_json: String,
    channel_id: String,
    message_id: String,
}

#[derive(Debug, Serialize)]
struct PlannedRequest {
    config_json: String,
}

#[derive(Debug, Serialize)]
struct AnnouncementRenderedRequest {
    actor_id: String,
    role_ids: Vec<String>,
    message_id: String,
}

#[derive(Debug, Serialize)]
struct AnnouncementPlannedRequest {
    role_ids: Vec<String>,
    draft: String,
}

#[derive(Debug, Deserialize)]
struct PublishRequest {
    proposal_id: i64,
    channel_id: u64,
}

#[derive(Clone)]
struct TurnierClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
}

impl TurnierClient {
    fn new(base_url: String, token: String) -> Self {
        Self {
            http: internal_api_client_builder()
                .timeout(PROPOSAL_REQUEST_TIMEOUT)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
        }
    }

    async fn get(&self, proposal_id: i64) -> Result<ProposalEnvelope, String> {
        self.send(self.http.get(format!(
            "{}/internal/turnier/v1/proposals/{proposal_id}",
            self.base_url
        )))
        .await
        .map_err(|failure| match failure {
            RequestFailure::Rejected(detail) => detail,
            _ => INTERNAL_API_ERROR.to_string(),
        })
    }

    async fn vote(
        &self,
        proposal_id: i64,
        request: &VoteRequest,
    ) -> Result<ProposalEnvelope, String> {
        self.request(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/vote",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn revise(
        &self,
        proposal_id: i64,
        request: &RevisionRequest,
    ) -> Result<ProposalEnvelope, String> {
        self.request(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/revision",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn activate_revision(
        &self,
        proposal_id: i64,
        revised_id: i64,
        request: &ActivateRevisionRequest,
    ) -> Result<ProposalEnvelope, RequestFailure> {
        self.send(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/revision/{revised_id}/activate",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn rendered(
        &self,
        proposal_id: i64,
        request: &RenderedRequest,
    ) -> Result<ProposalEnvelope, RequestFailure> {
        self.send(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/rendered",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn planned(
        &self,
        proposal_id: i64,
        request: &PlannedRequest,
    ) -> Result<ProposalEnvelope, String> {
        self.request(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/planned",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn announcement_rendered(
        &self,
        proposal_id: i64,
        request: &AnnouncementRenderedRequest,
    ) -> Result<ProposalEnvelope, String> {
        self.request(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/announcement-rendered",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn announcement_planned(
        &self,
        proposal_id: i64,
        request: &AnnouncementPlannedRequest,
    ) -> Result<ProposalEnvelope, String> {
        self.request(
            self.http
                .post(format!(
                    "{}/internal/turnier/v1/proposals/{proposal_id}/announcement-planned",
                    self.base_url
                ))
                .json(request),
        )
        .await
    }

    async fn request(&self, request: reqwest::RequestBuilder) -> Result<ProposalEnvelope, String> {
        let result = self.send(request).await;
        result.map_err(RequestFailure::write_text)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<ProposalEnvelope, RequestFailure> {
        if self.token.trim().is_empty() {
            tracing::warn!("Interne Turnier-API ohne Zugriffstoken");
            return Err(RequestFailure::NotSent);
        }
        let response = request
            .header(INTERNAL_TOKEN_HEADER, &self.token)
            .send()
            .await
            .map_err(|error| {
                let not_sent = error.is_connect();
                tracing::warn!(error = %error.without_url(), not_sent, "Interne Turnier-API nicht erreichbar");
                if not_sent {
                    RequestFailure::NotSent
                } else {
                    RequestFailure::Unknown
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            tracing::warn!(%status, "Interne Turnier-API hat die Anfrage abgelehnt");
            if !status.is_client_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT {
                return Err(RequestFailure::Unknown);
            }
            if status != reqwest::StatusCode::UNAUTHORIZED {
                if let Ok(rejection) = response.json::<ProposalRejection>().await {
                    let detail = rejection.detail.trim();
                    if !detail.is_empty() {
                        return Err(RequestFailure::Rejected(short(detail, 300)));
                    }
                }
            }
            return Err(RequestFailure::Rejected(INTERNAL_API_ERROR.to_string()));
        }
        response.json().await.map_err(|error| {
            tracing::warn!(error = %error.without_url(), "Antwort der internen Turnier-API unlesbar");
            RequestFailure::Unknown
        })
    }
}

pub fn internal_api_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(INTERNAL_API_CONNECT_TIMEOUT)
        .pool_idle_timeout(INTERNAL_API_POOL_IDLE_TIMEOUT)
}

pub fn internal_api_target(lookup: impl Fn(&str) -> Option<String>) -> (String, String) {
    let base_url = lookup("TURNIER_INTERNAL_API_BASE_URL")
        .unwrap_or_else(|| "http://127.0.0.1:8900".to_string());
    let token = lookup("TURNIER_INTERNAL_API_TOKEN")
        .or_else(|| lookup("MASTER_BROKER_TOKEN"))
        .or_else(|| lookup("MAIN_BOT_INTERNAL_TOKEN"))
        .or_else(|| lookup("TWITCH_INTERNAL_API_TOKEN"))
        .unwrap_or_default();
    (base_url, token)
}

pub struct TurnierProposalService {
    client: TurnierClient,
    adapter: Arc<DiscordAdapter>,
    generator: Option<Arc<dyn TextGenerator>>,
    model: String,
    revision_lock: tokio::sync::Mutex<()>,
    drafts: Arc<ActionGuardState<i64, ()>>,
    publishes: Arc<ActionGuardState<i64, ()>>,
    unlinked_cards: tokio::sync::Mutex<HashMap<i64, PostedCard>>,
}

struct PostedCard {
    message_id: u64,
    config_json: String,
}

impl TurnierProposalService {
    pub fn from_env(
        adapter: Arc<DiscordAdapter>,
        generator: Option<Arc<dyn TextGenerator>>,
        model: String,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let (base_url, token) = internal_api_target(lookup);
        Self {
            client: TurnierClient::new(base_url, token),
            adapter,
            generator,
            model,
            revision_lock: tokio::sync::Mutex::new(()),
            drafts: ActionGuardState::new(),
            publishes: ActionGuardState::new(),
            unlinked_cards: tokio::sync::Mutex::default(),
        }
    }

    async fn publish(&self, proposal_id: i64, channel_id: u64) -> Result<u64, String> {
        if channel_id != PROPOSAL_CHANNEL_ID {
            return Err("Turniervorschläge dürfen nur in den Mod-Kanal".to_string());
        }
        let ActionClaim::Acquired(_guard) = self.publishes.try_claim(proposal_id) else {
            return Err("Die Vorschlagskarte wird gerade schon veröffentlicht.".to_string());
        };
        let proposal = self.client.get(proposal_id).await?;
        if let Some(message_id) = proposal
            .proposal
            .proposal_message_id
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
        {
            self.unlinked_cards.lock().await.remove(&proposal_id);
            return Ok(message_id);
        }
        let unlinked = self.unlinked_cards.lock().await.remove(&proposal_id);
        if let Some(card) = unlinked {
            return self.link_card(proposal_id, channel_id, card).await;
        }

        let current: Value = parse_saved_plan(&proposal.proposal.config_json)?;
        let (proposal, config) = if current
            .get("_ai_planned")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            (proposal, current)
        } else {
            match self.plan_config(&proposal, None).await {
                Ok(mut config) => {
                    config["_ai_planned"] = json!(true);
                    let stored = self
                        .client
                        .planned(
                            proposal_id,
                            &PlannedRequest {
                                config_json: config.to_string(),
                            },
                        )
                        .await?;
                    (stored, config)
                }
                Err(error) => {
                    validate_plan(&current)?;
                    tracing::warn!(
                        proposal_id,
                        %error,
                        "Turniervorschlag ohne KI-Planung mit gespeichertem Plan veröffentlicht"
                    );
                    (proposal, current)
                }
            }
        };
        let body = proposal_send_body(&proposal, &config)?;
        let message_id = self
            .adapter
            .send_raw_public(channel_id, &body)
            .await
            .map_err(|error| {
                tracing::warn!(%error, channel_id, "Vorschlagskarte konnte nicht gesendet werden");
                "Die Vorschlagskarte konnte nicht gesendet werden.".to_string()
            })?;
        let card = PostedCard {
            message_id,
            config_json: config.to_string(),
        };
        self.link_card(proposal_id, channel_id, card).await
    }

    async fn link_card(
        &self,
        proposal_id: i64,
        channel_id: u64,
        card: PostedCard,
    ) -> Result<u64, String> {
        let message_id = card.message_id;
        let request = RenderedRequest {
            config_json: card.config_json.clone(),
            channel_id: channel_id.to_string(),
            message_id: message_id.to_string(),
        };
        let Err(error) = self.client.rendered(proposal_id, &request).await else {
            return Ok(message_id);
        };
        if error == RequestFailure::Unknown {
            let current = self.client.get(proposal_id).await;
            if current.is_ok_and(|current| links_message(&current, message_id)) {
                return Ok(message_id);
            }
            tracing::error!(
                proposal_id,
                message_id,
                "Verknüpfung der Vorschlagskarte ist ungeklärt, Karte bleibt für den nächsten Versuch stehen"
            );
            self.unlinked_cards.lock().await.insert(proposal_id, card);
            return Err(error.write_text());
        }
        let cleanup = self
            .adapter
            .http
            .delete_message(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                Some("Turniervorschlag konnte nicht persistiert werden"),
            )
            .await;
        if let Err(cleanup_error) = cleanup {
            tracing::error!(
                proposal_id,
                channel_id,
                message_id,
                ?error,
                %cleanup_error,
                "Nicht persistierte Vorschlagskarte konnte nicht entfernt werden"
            );
        } else {
            tracing::warn!(
                ?error,
                proposal_id,
                "Vorschlagskarte konnte nicht verknüpft werden"
            );
        }
        Err("Die Vorschlagskarte konnte nicht mit dem Turnierplan verknüpft werden.".to_string())
    }

    async fn plan_config(
        &self,
        envelope: &ProposalEnvelope,
        requested_change: Option<&str>,
    ) -> Result<Value, String> {
        let current: Value = parse_saved_plan(&envelope.proposal.config_json)?;
        validate_plan(&current)?;
        let Some(generator) = &self.generator else {
            tracing::warn!(
                proposal_id = envelope.proposal.id,
                input = %short(&current.to_string(), 200),
                verdict = "fallback",
                confidence = 0.0,
                reason = "kein TextGenerator konfiguriert",
                "Turnier-KI-Entscheidung"
            );
            return Err("Die KI ist gerade nicht verfügbar; es wurde nichts geändert.".to_string());
        };

        let learned = envelope
            .learning_feedback
            .iter()
            .map(|item| format!("- {}: {}", item.caster_discord_id, item.raw_text))
            .collect::<Vec<_>>()
            .join("\n");
        let change =
            requested_change.unwrap_or("Plane daraus einen guten, realistischen Vorschlag.");
        let prompt = format!(
            "Aktueller Turnierplan als JSON:\n{}\n\nBisheriges Mod-Feedback:\n{}\n\nGewünschte Änderung:\n{}\n\nAntworte ausschließlich mit dem vollständigen geänderten JSON-Objekt. Behalte alle vorhandenen Schlüssel. Zeitpunkte sind RFC3339 in UTC und müssen chronologisch bleiben.",
            current,
            if learned.is_empty() { "Noch keines." } else { &learned },
            change
        );
        let output = generator
            .generate_text(GenerateRequest {
                prompt,
                system_prompt: Some("Du unterstützt vertrauenswürdige Discord-Moderatoren bei der Turnierplanung. Du schlägst nur einen Plan vor und führst keine Aktion aus.".to_string()),
                model: Some(self.model.clone()),
                max_output_tokens: Some(1_500),
                reasoning_effort: None,
                temperature: 0.2,
            })
            .await;
        let result = output
            .as_deref()
            .ok_or_else(|| "Die KI hat keinen Turnierplan geliefert.".to_string())
            .and_then(parse_plan)
            .and_then(|mut plan| {
                let plan_object = plan
                    .as_object()
                    .ok_or_else(|| "Turnierplan muss ein JSON-Objekt sein".to_string())?;
                let current_object = current
                    .as_object()
                    .ok_or_else(|| "Gespeicherter Turnierplan ist kein Objekt".to_string())?;
                if let Some(missing) = current_object
                    .keys()
                    .find(|key| !plan_object.contains_key(key.as_str()))
                {
                    return Err(format!("KI-Plan hat den Schlüssel {missing} entfernt"));
                }
                if requested_change.is_some() {
                    let revision = current.get("revision").and_then(Value::as_i64).unwrap_or(1) + 1;
                    plan["revision"] = json!(revision);
                }
                Ok(plan)
            });
        match result {
            Ok(plan) => {
                tracing::info!(
                    proposal_id = envelope.proposal.id,
                    input = %short(&current.to_string(), 200),
                    verdict = "accepted",
                    confidence = 1.0,
                    reason = "Schema und Zeitfolge gültig",
                    "Turnier-KI-Entscheidung"
                );
                Ok(plan)
            }
            Err(error) => {
                tracing::warn!(
                    proposal_id = envelope.proposal.id,
                    input = %short(output.as_deref().unwrap_or("keine Ausgabe"), 200),
                    verdict = "rejected",
                    confidence = 0.0,
                    reason = %error,
                    "Turnier-KI-Entscheidung"
                );
                Err(error)
            }
        }
    }

    async fn announcement_draft(&self, envelope: &ProposalEnvelope) -> String {
        let Some(generator) = &self.generator else {
            return "KI-Entwurf nicht verfügbar. Bitte die Ankündigung selbst schreiben."
                .to_string();
        };
        let prompt = format!(
            "Erstelle aus diesem freigegebenen Turnierplan eine kurze deutsche Discord-Ankündigung als bearbeitbare Vorlage für Mods. Keine Rollen pingen, keine Veröffentlichung behaupten, nur den fertigen Text liefern:\n{}",
            envelope.proposal.config_json
        );
        match generator
            .generate_text(GenerateRequest {
                prompt,
                system_prompt: Some("Du schreibst eine sachliche Vorlage. Die Moderatoren veröffentlichen sie später manuell.".to_string()),
                model: Some(self.model.clone()),
                max_output_tokens: Some(700),
                reasoning_effort: None,
                temperature: 0.4,
            })
            .await
        {
            Some(text) if !text.trim().is_empty() => {
                tracing::info!(
                    proposal_id = envelope.proposal.id,
                    input = %short(&envelope.proposal.config_json, 200),
                    verdict = "draft_created",
                    confidence = 1.0,
                    reason = "TextGenerator lieferte Inhalt",
                    "Turnier-KI-Entscheidung"
                );
                text.trim().to_string()
            }
            _ => {
                tracing::warn!(
                    proposal_id = envelope.proposal.id,
                    input = %short(&envelope.proposal.config_json, 200),
                    verdict = "draft_failed",
                    confidence = 0.0,
                    reason = "leere KI-Antwort",
                    "Turnier-KI-Entscheidung"
                );
                "KI-Entwurf nicht verfügbar. Bitte die Ankündigung selbst schreiben.".to_string()
            }
        }
    }

    async fn edit_proposal_message(&self, envelope: &ProposalEnvelope) -> Result<(), String> {
        let channel_id = envelope
            .proposal
            .channel_id
            .as_deref()
            .ok_or_else(|| "Vorschlagskanal fehlt".to_string())?;
        let message_id = envelope
            .proposal
            .proposal_message_id
            .as_deref()
            .ok_or_else(|| "Vorschlagsnachricht fehlt".to_string())?;
        self.edit_message_at(channel_id, message_id, envelope).await
    }

    async fn edit_message_at(
        &self,
        channel_id: &str,
        message_id: &str,
        envelope: &ProposalEnvelope,
    ) -> Result<(), String> {
        let channel_id = channel_id
            .parse::<u64>()
            .map_err(|_| "Vorschlagskanal ist ungültig".to_string())?;
        let message_id = message_id
            .parse::<u64>()
            .map_err(|_| "Vorschlagsnachricht ist ungültig".to_string())?;
        let config: Value = parse_saved_plan(&envelope.proposal.config_json)?;
        self.adapter
            .edit_raw_public(channel_id, message_id, &proposal_body(envelope, &config)?)
            .await
            .map_err(|error| {
                tracing::warn!(%error, message_id, "Vorschlagskarte konnte nicht aktualisiert werden");
                "Die Vorschlagskarte konnte nicht aktualisiert werden.".to_string()
            })
    }
}

struct ProposalHandler {
    service: Arc<TurnierProposalService>,
}

#[async_trait::async_trait]
impl InteractionHandler for ProposalHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if !is_approver(&interaction.role_ids) {
            tracing::warn!(
                actor_id = interaction.user_id,
                action = %interaction.custom_id,
                verdict = "forbidden",
                "Turniervorschlag-Aktion"
            );
            return BridgeReply::ephemeral_text(
                "Nur Mods und Community-Mods dürfen Turniervorschläge bearbeiten.",
            );
        }
        let Some((action, proposal_id)) = parse_custom_id(&interaction.custom_id) else {
            return BridgeReply::ephemeral_text("Ungültige Turnieraktion.");
        };
        match action {
            "n" => modal(
                format!("{PREFIX}n-modal:{proposal_id}"),
                "Einwand / keine Zeit",
                "reason",
                "Warum passt der Vorschlag für dich nicht?",
            ),
            "change" => modal(
                format!("{PREFIX}change-modal:{proposal_id}"),
                "Änderung vorschlagen",
                "feedback",
                "Was soll die KI ändern?",
            ),
            "y" => {
                let request = VoteRequest {
                    actor_id: interaction.user_id.to_string(),
                    role_ids: interaction
                        .role_ids
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                    decision: "approve",
                    reason: None,
                };
                match self.service.client.vote(proposal_id, &request).await {
                    Ok(envelope) => {
                        tracing::info!(
                            actor_id = interaction.user_id,
                            proposal_id,
                            decision = "approve",
                            approvals = envelope.approvals,
                            went_live = envelope.went_live,
                            "Turniervorschlag-Aktion"
                        );
                        let stored = approval_text(&envelope);
                        if let Err(error) = self.service.edit_proposal_message(&envelope).await {
                            return BridgeReply::ephemeral_text(format!(
                                "{stored} Die Karte zeigt noch den alten Stand, ein weiterer Klick auf den grünen Knopf versucht es erneut: {error}"
                            ));
                        }
                        if needs_announcement(&envelope) {
                            let existing_draft =
                                serde_json::from_str::<Value>(&envelope.proposal.config_json)
                                    .ok()
                                    .and_then(|config| {
                                        config
                                            .get("_announcement_draft")
                                            .and_then(Value::as_str)
                                            .map(str::to_string)
                                    });
                            let planned = if existing_draft.is_some() {
                                envelope.clone()
                            } else {
                                let ActionClaim::Acquired(_guard) =
                                    self.service.drafts.try_claim(envelope.proposal.id)
                                else {
                                    return BridgeReply::ephemeral_text(format!(
                                        "{stored} Die Ankündigungsvorlage wird gerade schon erstellt."
                                    ));
                                };
                                let draft = self.service.announcement_draft(&envelope).await;
                                match self
                                    .service
                                    .client
                                    .announcement_planned(
                                        envelope.proposal.id,
                                        &AnnouncementPlannedRequest {
                                            role_ids: interaction
                                                .role_ids
                                                .iter()
                                                .map(ToString::to_string)
                                                .collect(),
                                            draft,
                                        },
                                    )
                                    .await
                                {
                                    Ok(value) => value,
                                    Err(error) => {
                                        return BridgeReply::ephemeral_text(format!(
                                            "{stored} Die Ankündigungsvorlage ist nicht bestätigt: {error}"
                                        ));
                                    }
                                }
                            };
                            if let Err(error) = self.service.edit_proposal_message(&planned).await {
                                return BridgeReply::ephemeral_text(format!(
                                    "{stored} Vorlage gespeichert, die Karte ist nicht aktuell: {error}"
                                ));
                            }
                            let Some(message_id) = planned.proposal.proposal_message_id.clone()
                            else {
                                return BridgeReply::ephemeral_text(
                                    "Vorschlagsnachricht fehlt für die Vorlagen-Markierung.",
                                );
                            };
                            let marked = match self
                                .service
                                .client
                                .announcement_rendered(
                                    planned.proposal.id,
                                    &AnnouncementRenderedRequest {
                                        actor_id: interaction.user_id.to_string(),
                                        role_ids: interaction
                                            .role_ids
                                            .iter()
                                            .map(ToString::to_string)
                                            .collect(),
                                        message_id,
                                    },
                                )
                                .await
                            {
                                Ok(marked) => marked,
                                Err(error) => {
                                    return BridgeReply::ephemeral_text(format!(
                                        "{stored} Vorlage steht in der Karte, ihr Status ist nicht bestätigt: {error}"
                                    ));
                                }
                            };
                            if let Err(error) = self.service.edit_proposal_message(&marked).await {
                                return BridgeReply::ephemeral_text(format!(
                                    "{stored} Vorlage gespeichert, die Karte ist nicht aktuell: {error}"
                                ));
                            }
                        }
                        BridgeReply::ephemeral_text(if is_live(&envelope) {
                            format!("{stored} Die Ankündigungsvorlage steht in der Karte.")
                        } else {
                            stored.to_string()
                        })
                    }
                    Err(error) => BridgeReply::ephemeral_text(error),
                }
            }
            "n-modal" => {
                let reason = option_text(&interaction, "reason");
                if reason.is_empty() {
                    return BridgeReply::ephemeral_text("Ein N braucht einen Grund.");
                }
                let request = VoteRequest {
                    actor_id: interaction.user_id.to_string(),
                    role_ids: interaction
                        .role_ids
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                    decision: "reject",
                    reason: Some(reason),
                };
                match self.service.client.vote(proposal_id, &request).await {
                    Ok(envelope) => {
                        tracing::info!(
                            actor_id = interaction.user_id,
                            proposal_id,
                            decision = "reject",
                            reason = %short(request.reason.as_deref().unwrap_or_default(), 200),
                            approvals = envelope.approvals,
                            "Turniervorschlag-Aktion"
                        );
                        let stored = if is_live(&envelope) {
                            "Das Turnier ist schon angelegt, dein Einwand wurde nicht gespeichert."
                        } else {
                            "N und Grund wurden gespeichert."
                        };
                        match self.service.edit_proposal_message(&envelope).await {
                            Ok(()) => BridgeReply::ephemeral_text(stored),
                            Err(error) => BridgeReply::ephemeral_text(format!(
                                "{stored} Nur die Karte zeigt noch den alten Stand: {error}"
                            )),
                        }
                    }
                    Err(error) => BridgeReply::ephemeral_text(error),
                }
            }
            "change-modal" => {
                let feedback = option_text(&interaction, "feedback");
                if feedback.is_empty() {
                    return BridgeReply::ephemeral_text("Die gewünschte Änderung fehlt.");
                }
                // Der Bot läuft per PID-Lock als Einzelinstanz. Damit kann nur
                // eine Revision zugleich dieselbe persistente Karte ersetzen.
                let _revision_guard = self.service.revision_lock.lock().await;
                let current = match self.service.client.get(proposal_id).await {
                    Ok(value) => value,
                    Err(error) => return BridgeReply::ephemeral_text(error),
                };
                let active_proposal_id = current.proposal.id;
                let channel_id = current.proposal.channel_id.clone();
                let message_id = current.proposal.proposal_message_id.clone();
                let Some((channel_id, message_id)) = channel_id.zip(message_id) else {
                    return BridgeReply::ephemeral_text(
                        "Die Vorschlagskarte ist nicht gespeichert, deshalb wurde nichts geändert.",
                    );
                };
                let config = match self.service.plan_config(&current, Some(&feedback)).await {
                    Ok(value) => value,
                    Err(error) => return BridgeReply::ephemeral_text(error),
                };
                let request = RevisionRequest {
                    role_ids: interaction
                        .role_ids
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                    config_json: config.to_string(),
                };
                match self
                    .service
                    .client
                    .revise(active_proposal_id, &request)
                    .await
                {
                    Ok(envelope) => {
                        tracing::info!(
                            actor_id = interaction.user_id,
                            proposal_id,
                            revised_proposal_id = envelope.proposal.id,
                            change = %short(&feedback, 200),
                            verdict = "revised",
                            "Turniervorschlag-Aktion"
                        );
                        let activated = self
                            .service
                            .client
                            .activate_revision(
                                active_proposal_id,
                                envelope.proposal.id,
                                &ActivateRevisionRequest {
                                    actor_id: interaction.user_id.to_string(),
                                    role_ids: interaction
                                        .role_ids
                                        .iter()
                                        .map(ToString::to_string)
                                        .collect(),
                                    feedback,
                                    channel_id: channel_id.clone(),
                                    message_id: message_id.clone(),
                                },
                            )
                            .await;
                        let activated = match activated {
                            Ok(value) => value,
                            Err(error) => match self.service.client.get(active_proposal_id).await {
                                Ok(value) if value.proposal.id == envelope.proposal.id => value,
                                _ if error == RequestFailure::Unknown => {
                                    return BridgeReply::ephemeral_text(error.write_text());
                                }
                                _ => {
                                    return BridgeReply::ephemeral_text(format!(
                                        "Die neue Version ist nicht aktiv: {}",
                                        error.write_text()
                                    ));
                                }
                            },
                        };
                        if let Err(error) = self.service.edit_proposal_message(&activated).await {
                            tracing::error!(
                                proposal_id,
                                revised_proposal_id = activated.proposal.id,
                                %error,
                                "Aktive Revision wird beim nächsten Mod-Klick über die alte Button-ID geheilt"
                            );
                            return BridgeReply::ephemeral_text(format!(
                                "Neue Version ist aktiv; die Karte aktualisiert sich beim nächsten Klick: {error}"
                            ));
                        }
                        BridgeReply::ephemeral_text(
                            "Neue KI-Version erstellt; die Freigaben starten wieder bei 0.",
                        )
                    }
                    Err(error) => BridgeReply::ephemeral_text(error),
                }
            }
            _ => BridgeReply::ephemeral_text("Unbekannte Turnieraktion."),
        }
    }
}

pub fn register(router: &mut InteractionRouter, service: Arc<TurnierProposalService>) {
    router.on_prefix(
        PREFIX,
        Scope::Feature(FeatureKey::Tournaments),
        Arc::new(ProposalHandler { service }),
    );
}

#[derive(Clone)]
struct PublisherState {
    service: Arc<TurnierProposalService>,
    token: String,
}

pub fn publisher_router(service: Arc<TurnierProposalService>, token: String) -> Router {
    Router::new()
        .route(
            "/internal/master/v1/turnier/proposals/publish",
            post(publish_proposal),
        )
        .with_state(PublisherState { service, token })
}

async fn publish_proposal(
    State(state): State<PublisherState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PublishRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !peer.ip().is_loopback() {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"error": "Interne Route nur über Loopback erreichbar"})),
        ));
    }
    let supplied = headers
        .get(INTERNAL_TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if state.token.is_empty() || supplied != state.token {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Interne Authentifizierung fehlt"})),
        ));
    }
    let publishing = tokio::spawn(async move {
        state
            .service
            .publish(request.proposal_id, request.channel_id)
            .await
    });
    let published = publishing.await.unwrap_or_else(|error| {
        tracing::error!(%error, "Veröffentlichung der Vorschlagskarte abgebrochen");
        Err(WRITE_OUTCOME_UNKNOWN.to_string())
    });
    match published {
        Ok(message_id) => Ok(Json(json!({
            "ok": true,
            "proposal_id": request.proposal_id,
            "message_id": message_id.to_string(),
        }))),
        Err(error) => Err((StatusCode::BAD_GATEWAY, Json(json!({"error": error})))),
    }
}

fn parse_custom_id(value: &str) -> Option<(&str, i64)> {
    let rest = value.strip_prefix(PREFIX)?;
    let (action, id) = rest.rsplit_once(':')?;
    Some((action, id.parse().ok()?))
}

fn is_approver(role_ids: &[u64]) -> bool {
    role_ids
        .iter()
        .any(|role| matches!(*role, MOD_ROLE_ID | COMMUNITY_MOD_ROLE_ID))
}

fn option_text(interaction: &BridgeInteraction, key: &str) -> String {
    interaction
        .options
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn links_message(envelope: &ProposalEnvelope, message_id: u64) -> bool {
    envelope.proposal.proposal_message_id.as_deref() == Some(message_id.to_string().as_str())
}

fn is_live(envelope: &ProposalEnvelope) -> bool {
    envelope.proposal.tournament_id.is_some() || envelope.tournament_id.is_some()
}

fn needs_announcement(envelope: &ProposalEnvelope) -> bool {
    is_live(envelope) && !envelope.announcement_posted
}

fn approval_text(envelope: &ProposalEnvelope) -> &'static str {
    match (envelope.went_live, is_live(envelope)) {
        (true, _) => "Zweite Freigabe gespeichert und Turnier angelegt.",
        (false, true) => "Das Turnier ist schon angelegt.",
        (false, false) => "Freigabe gespeichert.",
    }
}

fn modal(custom_id: String, title: &str, field_id: &str, label: &str) -> BridgeReply {
    BridgeReply {
        modal: Some(ModalSpec {
            custom_id,
            title: title.to_string(),
            fields: vec![ModalField {
                custom_id: field_id.to_string(),
                label: label.to_string(),
                placeholder: "Kurz und konkret".to_string(),
                value: None,
                required: true,
                min_length: 2,
                max_length: 1_000,
                paragraph: true,
            }],
        }),
        ..BridgeReply::default()
    }
}

fn proposal_body(
    envelope: &ProposalEnvelope,
    config: &Value,
) -> Result<Map<String, Value>, String> {
    let mut body = Map::new();
    body.insert("flags".to_string(), json!(COMPONENTS_V2));
    body.insert("allowed_mentions".to_string(), json!({"parse": []}));
    body.insert(
        "components".to_string(),
        Value::Array(proposal_components(envelope, config)?),
    );
    Ok(body)
}

fn proposal_send_body(
    envelope: &ProposalEnvelope,
    config: &Value,
) -> Result<Map<String, Value>, String> {
    let mut body = proposal_body(envelope, config)?;
    body.insert(
        "nonce".to_string(),
        json!(format!("tp-{}", envelope.proposal.id)),
    );
    body.insert("enforce_nonce".to_string(), json!(true));
    Ok(body)
}

fn proposal_components(envelope: &ProposalEnvelope, config: &Value) -> Result<Vec<Value>, String> {
    validate_plan(config)?;
    let name = config
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Turnier");
    let event = config
        .get("event_start")
        .and_then(Value::as_str)
        .unwrap_or("—");
    let registration = config
        .get("registration_end")
        .and_then(Value::as_str)
        .unwrap_or("—");
    let revision = config.get("revision").and_then(Value::as_i64).unwrap_or(1);
    let yes = envelope
        .votes
        .iter()
        .filter(|vote| vote.decision == "approve")
        .map(|vote| format!("<@{}>", vote.caster_discord_id))
        .collect::<Vec<_>>()
        .join(", ");
    let no = envelope
        .votes
        .iter()
        .filter(|vote| vote.decision == "reject")
        .map(|vote| format!("<@{}>", vote.caster_discord_id))
        .collect::<Vec<_>>()
        .join(", ");
    let objections = envelope
        .feedback
        .iter()
        .map(|item| format!("- <@{}>: {}", item.caster_discord_id, item.raw_text))
        .collect::<Vec<_>>()
        .join("\n");
    let announcement = config
        .get("_announcement_draft")
        .and_then(Value::as_str)
        .map(|draft| {
            format!(
                "\n\n## 📝 Ankündigungsvorlage\nDiese Vorlage wird **nicht automatisch veröffentlicht**.\n\n{draft}"
            )
        })
        .unwrap_or_default();
    let live = envelope.proposal.tournament_id.is_some() || envelope.tournament_id.is_some();
    let announcement_pending = live && !envelope.announcement_posted;
    let state = if live {
        "✅ Freigegeben und angelegt"
    } else {
        "🗳️ Wartet auf Freigabe"
    };
    Ok(vec![json!({
        "type": 17,
        "accent_color": GOLD,
        "components": [
            {"type": 10, "content": format!("## 🏆 Turniervorschlag #{} · Version {}\n**{}**", envelope.proposal.id, revision, name)},
            {"type": 14, "divider": true, "spacing": 1},
            {"type": 10, "content": format!("**Status:** {}\n**Turnierstart:** `{}`\n**Anmeldung bis:** `{}`\n**Freigaben:** {}/{}\n**J:** {}\n**N:** {}\n**Einwände / Änderungen:**\n{}{}", state, event, registration, envelope.approvals, envelope.required_approvals, if yes.is_empty() { "—" } else { &yes }, if no.is_empty() { "—" } else { &no }, if objections.is_empty() { "—" } else { &objections }, announcement)},
            {"type": 14, "divider": true, "spacing": 1},
            {"type": 1, "components": [
                {"type": 2, "style": 3, "label": if announcement_pending { "Vorlage erneut versuchen" } else { "J – Zeit & Freigabe" }, "custom_id": format!("{PREFIX}y:{}", envelope.proposal.id), "disabled": live && !announcement_pending},
                {"type": 2, "style": 4, "label": "N – Einwand / keine Zeit", "custom_id": format!("{PREFIX}n:{}", envelope.proposal.id), "disabled": live},
                {"type": 2, "style": 2, "label": "Änderung vorschlagen", "custom_id": format!("{PREFIX}change:{}", envelope.proposal.id), "disabled": live}
            ]}
        ]
    })])
}

fn parse_saved_plan(raw: &str) -> Result<Value, String> {
    serde_json::from_str(raw).map_err(|error| {
        tracing::warn!(%error, "Gespeicherter Turnierplan unlesbar");
        "Der gespeicherte Turnierplan ist ungültig.".to_string()
    })
}

fn parse_plan(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    let json_text = if trimmed.starts_with("```") {
        trimmed
            .strip_prefix("```json")
            .or_else(|| trimmed.strip_prefix("```"))
            .and_then(|value| value.strip_suffix("```"))
            .unwrap_or(trimmed)
            .trim()
    } else {
        trimmed
    };
    let value: Value = serde_json::from_str(json_text).map_err(|error| {
        tracing::warn!(%error, "Antwort der Turnierplanung unlesbar");
        "Die KI hat keinen gültigen Turnierplan geliefert.".to_string()
    })?;
    validate_plan(&value)?;
    Ok(value)
}

fn validate_plan(value: &Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Turnierplan muss ein JSON-Objekt sein".to_string())?;
    for key in [
        "name",
        "registration_start",
        "registration_end",
        "checkin_start",
        "event_start",
        "bracket_start",
    ] {
        if object.get(key).and_then(Value::as_str).is_none() {
            return Err(format!("Turnierplan ohne {key}"));
        }
    }
    let times = [
        "registration_start",
        "registration_end",
        "checkin_start",
        "event_start",
        "bracket_start",
    ]
    .map(|key| {
        DateTime::parse_from_rfc3339(object[key].as_str().unwrap_or_default())
            .map(|value| value.with_timezone(&Utc))
            .map_err(|_| format!("Ungültiger Zeitpunkt: {key}"))
    });
    let [registration_start, registration_end, checkin_start, event_start, bracket_start] = times;
    let (registration_start, registration_end, checkin_start, event_start, bracket_start) = (
        registration_start?,
        registration_end?,
        checkin_start?,
        event_start?,
        bracket_start?,
    );
    if !(registration_start < registration_end
        && registration_end <= checkin_start
        && checkin_start <= event_start
        && event_start <= bracket_start)
    {
        return Err("Turnierzeiten sind nicht chronologisch".to_string());
    }
    Ok(())
}

fn short(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn proposal_api_failure_preserves_business_details_without_raw_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("local test listener");
        let address = listener.local_addr().expect("local test address");
        let app = axum::Router::new()
            .route(
                "/internal/turnier/v1/proposals/42",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"detail": "internal fixture detail"})),
                    )
                }),
            )
            .route(
                "/internal/turnier/v1/proposals/43",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::CONFLICT,
                        axum::Json(json!({"detail": "Vorschlag ist nicht mehr abstimmbar"})),
                    )
                }),
            )
            .route(
                "/internal/turnier/v1/proposals/44",
                axum::routing::get(|| async {
                    (axum::http::StatusCode::FORBIDDEN, "internal fixture detail")
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("test server");
        });
        let base = format!("http://{address}");
        for token in ["", "invalid"] {
            let client = TurnierClient::new(base.clone(), token.to_string());
            assert_eq!(
                client.get(42).await.err().as_deref(),
                Some(INTERNAL_API_ERROR)
            );
        }
        let client = TurnierClient::new(base, "test-token".to_string());
        assert_eq!(
            client.get(43).await.err().as_deref(),
            Some("Vorschlag ist nicht mehr abstimmbar")
        );
        assert_eq!(
            client.get(44).await.err().as_deref(),
            Some(INTERNAL_API_ERROR)
        );
        server.abort();
    }

    async fn answer_all(status: StatusCode, body: String) -> ProposalHandler {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("local test listener");
        let address = listener.local_addr().expect("local test address");
        let app = axum::Router::new().fallback(move || {
            let body = body.clone();
            async move { (status, body) }
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        handler_for(format!("http://{address}"))
    }

    fn handler_for(base_url: String) -> ProposalHandler {
        let service = TurnierProposalService::from_env(
            DiscordAdapter::new("unused"),
            None,
            dl_ai::DEFAULT_OPENAI_MODEL.to_string(),
            |key| match key {
                "TURNIER_INTERNAL_API_BASE_URL" => Some(base_url.clone()),
                "TURNIER_INTERNAL_API_TOKEN" => Some("test-token".to_string()),
                _ => None,
            },
        );
        ProposalHandler {
            service: Arc::new(service),
        }
    }

    #[tokio::test]
    async fn publishing_survives_a_caller_that_hangs_up() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("local test listener");
        let address = listener.local_addr().expect("local test address");
        let service = handler_for(format!("http://{address}")).service;
        let mut headers = HeaderMap::new();
        headers.insert(INTERNAL_TOKEN_HEADER, "secret".parse().expect("header"));
        let call = publish_proposal(
            State(PublisherState {
                service: service.clone(),
                token: "secret".to_string(),
            }),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))),
            headers,
            Json(PublishRequest {
                proposal_id: 42,
                channel_id: PROPOSAL_CHANNEL_ID,
            }),
        );
        let hung_up = tokio::time::timeout(Duration::from_millis(200), call).await;
        assert!(hung_up.is_err());
        assert!(matches!(
            service.publishes.try_claim(42),
            ActionClaim::AlreadyInFlight
        ));
        assert!(service.publish(42, PROPOSAL_CHANNEL_ID).await.is_err());
        drop(listener);
    }

    fn proposal_answer(tournament_id: Option<i64>) -> String {
        json!({
            "proposal": {"id": 42, "config_json": config().to_string(), "tournament_id": tournament_id},
            "approvals": 1,
            "required_approvals": 2,
            "tournament_id": tournament_id,
        })
        .to_string()
    }

    async fn click(handler: &ProposalHandler, action: &str) -> String {
        let text = json!("Passt zeitlich nicht");
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: format!("{PREFIX}{action}:42"),
                user_id: 7,
                role_ids: vec![MOD_ROLE_ID],
                options: [("reason", text.clone()), ("feedback", text)]
                    .map(|(key, value)| (key.to_string(), value))
                    .into(),
                ..BridgeInteraction::default()
            })
            .await;
        reply.content.unwrap_or_default()
    }

    #[tokio::test]
    async fn write_failures_separate_unknown_from_not_stored() {
        let broken = answer_all(StatusCode::BAD_GATEWAY, String::new()).await;
        let unreadable = answer_all(StatusCode::OK, "kein json".to_string()).await;
        for handler in [&broken, &unreadable] {
            assert_eq!(click(handler, "y").await, WRITE_OUTCOME_UNKNOWN);
            assert_eq!(click(handler, "n-modal").await, WRITE_OUTCOME_UNKNOWN);
            assert_eq!(
                handler.service.client.get(42).await.err().as_deref(),
                Some(INTERNAL_API_ERROR)
            );
        }
        let refused = handler_for("http://127.0.0.1:1".to_string());
        assert_eq!(click(&refused, "y").await, INTERNAL_API_ERROR);
        let detail = json!({"detail": "Vorschlag ist nicht mehr abstimmbar"}).to_string();
        let rejected = answer_all(StatusCode::CONFLICT, detail).await;
        assert_eq!(
            click(&rejected, "y").await,
            "Vorschlag ist nicht mehr abstimmbar"
        );
    }

    #[tokio::test]
    async fn vote_replies_name_what_was_stored_when_the_card_edit_fails() {
        let open = answer_all(StatusCode::OK, proposal_answer(None)).await;
        assert!(click(&open, "y").await.starts_with("Freigabe gespeichert."));
        assert!(click(&open, "n-modal")
            .await
            .starts_with("N und Grund wurden gespeichert."));
        let live = answer_all(StatusCode::OK, proposal_answer(Some(7))).await;
        assert!(click(&live, "y")
            .await
            .starts_with("Das Turnier ist schon angelegt."));
        assert!(click(&live, "n-modal")
            .await
            .contains("dein Einwand wurde nicht gespeichert"));
    }

    #[tokio::test]
    async fn change_without_a_stored_card_stops_before_the_ai_plan() {
        let handler = answer_all(StatusCode::OK, proposal_answer(None)).await;
        assert_eq!(
            click(&handler, "change-modal").await,
            "Die Vorschlagskarte ist nicht gespeichert, deshalb wurde nichts geändert."
        );
    }

    #[test]
    fn malformed_saved_plan_keeps_parser_diagnostics_out_of_the_reply() {
        assert_eq!(
            parse_saved_plan("{invalid").err().as_deref(),
            Some("Der gespeicherte Turnierplan ist ungültig.")
        );
    }

    fn config() -> Value {
        json!({
            "name": "Testcup",
            "registration_start": "2026-07-12T18:00:00Z",
            "registration_end": "2026-07-13T18:00:00Z",
            "checkin_start": "2026-07-13T18:30:00Z",
            "event_start": "2026-07-13T19:00:00Z",
            "bracket_start": "2026-07-13T19:10:00Z"
        })
    }

    fn envelope() -> ProposalEnvelope {
        ProposalEnvelope {
            proposal: Proposal {
                id: 42,
                config_json: config().to_string(),
                proposal_message_id: None,
                channel_id: None,
                tournament_id: None,
            },
            votes: Vec::new(),
            feedback: Vec::new(),
            learning_feedback: Vec::new(),
            approvals: 0,
            required_approvals: 2,
            went_live: false,
            announcement_posted: false,
            tournament_id: None,
        }
    }

    #[test]
    fn proposal_card_is_gold_components_v2_with_three_actions() {
        let body = proposal_send_body(&envelope(), &config()).expect("valid card");
        assert_eq!(body.get("flags"), Some(&json!(COMPONENTS_V2)));
        assert_eq!(body.get("enforce_nonce"), Some(&json!(true)));
        let container = &body["components"][0];
        assert_eq!(container["accent_color"], json!(GOLD));
        assert_eq!(
            container["components"][4]["components"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
    }

    #[test]
    fn only_two_mod_roles_are_approvers() {
        assert!(is_approver(&[MOD_ROLE_ID]));
        assert!(is_approver(&[COMMUNITY_MOD_ROLE_ID]));
        assert!(!is_approver(&[1, 2, 3]));
    }

    #[test]
    fn n_and_change_open_required_comment_modals() {
        for (action, field) in [("n", "reason"), ("change", "feedback")] {
            let reply = modal(format!("{PREFIX}{action}:42"), "Titel", field, "Label");
            let modal = reply.modal.expect("modal");
            assert!(modal.fields[0].required);
            assert_eq!(modal.fields[0].custom_id, field);
        }
    }

    #[test]
    fn ai_plan_must_be_an_object_with_chronological_times() {
        assert!(parse_plan(&config().to_string()).is_ok());
        let mut invalid = config();
        invalid["event_start"] = json!("2026-07-12T17:00:00Z");
        assert_eq!(
            parse_plan(&invalid.to_string()).expect_err("invalid chronology"),
            "Turnierzeiten sind nicht chronologisch"
        );
        assert!(parse_plan("[]").is_err());
    }

    #[test]
    fn custom_ids_keep_revision_proposal_id() {
        assert_eq!(parse_custom_id("turnier-proposal:y:42"), Some(("y", 42)));
        assert_eq!(
            parse_custom_id("turnier-proposal:change-modal:99"),
            Some(("change-modal", 99))
        );
    }

    #[test]
    fn approved_proposal_retries_missing_announcement_until_marker_exists() {
        let mut value = envelope();
        value.proposal.tournament_id = Some(7);
        value.went_live = false;
        assert!(needs_announcement(&value));
        let pending = proposal_components(&value, &config()).expect("retry card");
        let retry_button = &pending[0]["components"][4]["components"][0];
        assert_eq!(retry_button["disabled"], false);
        assert_eq!(retry_button["label"], "Vorlage erneut versuchen");
        value.announcement_posted = true;
        assert!(!needs_announcement(&value));
        let completed = proposal_components(&value, &config()).expect("completed card");
        assert_eq!(
            completed[0]["components"][4]["components"][0]["disabled"],
            true
        );

        let mut top_level_only = envelope();
        top_level_only.tournament_id = Some(8);
        assert!(needs_announcement(&top_level_only));

        let mut with_draft = config();
        with_draft["_announcement_draft"] = json!("Nur intern kopieren");
        let card = proposal_components(&top_level_only, &with_draft).expect("draft card");
        assert!(card[0]["components"][2]["content"]
            .as_str()
            .expect("card text")
            .contains("Nur intern kopieren"));
    }

    #[tokio::test]
    async fn publisher_route_requires_internal_token_before_side_effects() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let service = Arc::new(TurnierProposalService::from_env(
            DiscordAdapter::new("unused"),
            None,
            dl_ai::DEFAULT_OPENAI_MODEL.to_string(),
            |_| None,
        ));
        let response = publisher_router(service, "expected".to_string())
            .oneshot(
                Request::post("/internal/master/v1/turnier/proposals/publish")
                    .header("content-type", "application/json")
                    .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12_345))))
                    .body(Body::from(
                        json!({"proposal_id": 1, "channel_id": PROPOSAL_CHANNEL_ID}).to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn publisher_route_rejects_non_loopback_before_side_effects() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let service = Arc::new(TurnierProposalService::from_env(
            DiscordAdapter::new("unused"),
            None,
            dl_ai::DEFAULT_OPENAI_MODEL.to_string(),
            |_| None,
        ));
        let response = publisher_router(service, "expected".to_string())
            .oneshot(
                Request::post("/internal/master/v1/turnier/proposals/publish")
                    .header("content-type", "application/json")
                    .header(INTERNAL_TOKEN_HEADER, "expected")
                    .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 12_345))))
                    .body(Body::from(
                        json!({"proposal_id": 1, "channel_id": PROPOSAL_CHANNEL_ID}).to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
