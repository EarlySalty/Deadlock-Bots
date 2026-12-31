use dl_discord::{FeatureKey, Scope};
use std::sync::Arc;
use std::time::Duration;

use dl_core::runtime_config::TURNIER_LOBBY_API_TIMEOUT_SECONDS_RANGE;
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use serde::Deserialize;
use serde_json::json;

use crate::turnierglue::{internal_api_client_builder, internal_api_target, INTERNAL_API_ERROR};

const PREFIX: &str = "turnier-lobby:create:";
const LOBBY_OUTCOME_UNKNOWN: &str = "Es ist unklar, ob die Lobby erstellt wurde. Bitte schau erst im Match-Channel oder auf der Turnierseite nach, bevor du es noch einmal versuchst.";
const ROUTE: &str = "/internal/turnier/v1/matches/lobby";
const INTERNAL_TOKEN_HEADER: &str = "X-Internal-Token";
const DEFAULT_REQUEST_TIMEOUT_SECONDS: u64 = 300;
const REQUEST_TIMEOUT_KEY: &str = "TURNIER_LOBBY_API_TIMEOUT_SECONDS";

#[derive(Debug, Clone, PartialEq, Eq)]
struct LobbyTarget {
    match_kind: &'static str,
    tournament_id: i64,
    match_id: i64,
}

#[derive(Deserialize)]
struct LobbyAnswer {
    created: bool,
    party_code: Option<String>,
}

#[derive(Deserialize)]
struct Rejection {
    #[serde(default)]
    detail: String,
}

pub struct TurnierLobbyHandler {
    http: reqwest::Client,
    base_url: String,
    token: String,
    request_timeout: Duration,
}

impl TurnierLobbyHandler {
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let request_timeout = request_timeout(lookup(REQUEST_TIMEOUT_KEY));
        let (base_url, token) = internal_api_target(lookup);
        Self {
            http: internal_api_client_builder()
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            request_timeout,
        }
    }

    async fn request(&self, target: &LobbyTarget, interaction: &BridgeInteraction) -> String {
        if self.token.trim().is_empty() {
            tracing::warn!("Interne Turnier-API ohne Zugriffstoken");
            return INTERNAL_API_ERROR.to_string();
        }
        let body = json!({
            "match_kind": target.match_kind,
            "tournament_id": target.tournament_id,
            "match_id": target.match_id,
            "actor_id": interaction.user_id.to_string(),
            "role_ids": interaction.role_ids.iter().map(u64::to_string).collect::<Vec<_>>(),
        });
        let sent = self
            .http
            .post(format!("{}{ROUTE}", self.base_url))
            .header(INTERNAL_TOKEN_HEADER, &self.token)
            .timeout(self.request_timeout)
            .json(&body)
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                let not_sent = error.is_connect();
                tracing::warn!(error = %error.without_url(), not_sent, "Turnier-Lobby-Anfrage ohne Antwort");
                return if not_sent {
                    INTERNAL_API_ERROR.to_string()
                } else {
                    LOBBY_OUTCOME_UNKNOWN.to_string()
                };
            }
        };
        let status = response.status();
        if status.is_success() {
            return match response.json::<LobbyAnswer>().await {
                Ok(answer) => success_text(&answer),
                Err(error) => {
                    tracing::warn!(error = %error.without_url(), "Turnier-Lobby-Antwort unlesbar");
                    LOBBY_OUTCOME_UNKNOWN.to_string()
                }
            };
        }
        tracing::warn!(%status, match_id = target.match_id, "Turnier-Lobby abgelehnt");
        if !status.is_client_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT {
            return LOBBY_OUTCOME_UNKNOWN.to_string();
        }
        if status != reqwest::StatusCode::UNAUTHORIZED {
            if let Ok(rejection) = response.json::<Rejection>().await {
                let detail = rejection.detail.trim();
                if !detail.is_empty() {
                    return detail.to_string();
                }
            }
        }
        "Die Lobby konnte gerade nicht erstellt werden. Versuch es gleich noch einmal oder nutze die Turnierseite.".to_string()
    }
}

#[async_trait::async_trait]
impl InteractionHandler for TurnierLobbyHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let Some(target) = parse_custom_id(&interaction.custom_id) else {
            return BridgeReply::ephemeral_text("Ungültiger Lobby-Knopf.");
        };
        tracing::info!(
            actor_id = interaction.user_id,
            match_kind = target.match_kind,
            tournament_id = target.tournament_id,
            match_id = target.match_id,
            "Turnier-Lobby per Discord angefragt"
        );
        BridgeReply::ephemeral_text(self.request(&target, &interaction).await)
    }
}

pub fn register(router: &mut InteractionRouter, handler: Arc<TurnierLobbyHandler>) {
    router.on_prefix(PREFIX, Scope::Feature(FeatureKey::Tournaments), handler);
}

fn request_timeout(configured: Option<String>) -> Duration {
    let seconds = configured
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| TURNIER_LOBBY_API_TIMEOUT_SECONDS_RANGE.contains(seconds))
        .unwrap_or(DEFAULT_REQUEST_TIMEOUT_SECONDS);
    Duration::from_secs(seconds)
}

fn parse_custom_id(value: &str) -> Option<LobbyTarget> {
    let mut parts = value.strip_prefix(PREFIX)?.split(':');
    let match_kind = match parts.next()? {
        "bracket" => "bracket",
        "group" => "group",
        _ => return None,
    };
    let tournament_id = parts.next()?.parse().ok()?;
    let match_id = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(LobbyTarget {
        match_kind,
        tournament_id,
        match_id,
    })
}

fn success_text(answer: &LobbyAnswer) -> String {
    let code = answer
        .party_code
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty());
    match (answer.created, code) {
        (true, Some(code)) => format!(
            "Lobby erstellt. Code: `{code}`. Die Spieler bekommen die Einladung in Deadlock, der Code steht auch im Match-Channel."
        ),
        (true, None) => "Lobby erstellt. Den Code findest du im Match-Channel.".to_string(),
        (false, Some(code)) => {
            format!("Für dieses Match gibt es schon eine Lobby. Code: `{code}`.")
        }
        (false, None) => "Für dieses Match gibt es schon eine Lobby.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_timeout_uses_only_bounded_configured_seconds() {
        let default = Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECONDS);
        assert_eq!(request_timeout(None), default);
        for bad in ["", " ", "0", "601", "-5", "1.5", "abc"] {
            assert_eq!(request_timeout(Some(bad.to_string())), default, "{bad}");
        }
        assert_eq!(
            request_timeout(Some(" 1 ".to_string())),
            Duration::from_secs(1)
        );
        assert_eq!(
            request_timeout(Some("600".to_string())),
            Duration::from_secs(600)
        );
    }

    #[test]
    fn custom_id_names_kind_tournament_and_match() {
        assert_eq!(
            parse_custom_id("turnier-lobby:create:bracket:17:42"),
            Some(LobbyTarget {
                match_kind: "bracket",
                tournament_id: 17,
                match_id: 42
            })
        );
        assert!(parse_custom_id("turnier-lobby:create:scrim:17:42").is_none());
        assert!(parse_custom_id("turnier-lobby:create:group:17").is_none());
        assert!(parse_custom_id("turnier-lobby:create:group:17:42:9").is_none());
    }

    #[tokio::test]
    async fn only_a_lost_outcome_is_reported_as_unknown() {
        use axum::http::StatusCode;

        async fn answer(base_url: String) -> String {
            let handler = TurnierLobbyHandler {
                http: reqwest::Client::new(),
                base_url,
                token: "test-token".to_string(),
                request_timeout: Duration::from_millis(200),
            };
            let reply = handler
                .handle(BridgeInteraction {
                    custom_id: "turnier-lobby:create:bracket:17:42".to_string(),
                    ..BridgeInteraction::default()
                })
                .await;
            reply.content.unwrap_or_default()
        }

        async fn serve(status: StatusCode, body: &'static str, delay: Duration) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("local test listener");
            let address = listener.local_addr().expect("local test address");
            let app = axum::Router::new().route(
                ROUTE,
                axum::routing::post(move || async move {
                    tokio::time::sleep(delay).await;
                    (status, body)
                }),
            );
            tokio::spawn(async move { axum::serve(listener, app).await });
            format!("http://{address}")
        }

        let now = Duration::ZERO;
        for (status, delay) in [
            (StatusCode::BAD_GATEWAY, now),
            (StatusCode::OK, now),
            (StatusCode::OK, Duration::from_secs(5)),
        ] {
            let base_url = serve(status, "kein json", delay).await;
            assert_eq!(answer(base_url).await, LOBBY_OUTCOME_UNKNOWN, "{status}");
        }
        let rejected = serve(StatusCode::CONFLICT, r#"{"detail":"Match läuft"}"#, now).await;
        assert_eq!(answer(rejected).await, "Match läuft");
        assert_eq!(
            answer("http://127.0.0.1:1".to_string()).await,
            INTERNAL_API_ERROR
        );
    }

    #[test]
    fn second_click_reports_the_existing_code() {
        let answer = LobbyAnswer {
            created: false,
            party_code: Some("ABC123".to_string()),
        };
        assert_eq!(
            success_text(&answer),
            "Für dieses Match gibt es schon eine Lobby. Code: `ABC123`."
        );
    }
}
