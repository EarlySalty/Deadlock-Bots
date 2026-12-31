use dl_discord::{FeatureKey, Scope};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dl_community::coaching_requests::{
    CoachingDmIntent, CoachingRequests, DmOutcome, RequestAttachment, COACH_ROLE_ID,
};
use dl_discord::dm_gate::{DmDelivery, DmError, DmFailureKind, DmIntent};
use serde_json::{json, Map, Value};

use crate::serversync::{discord_send_within_wait_budget, DiscordRestResponse, ServerSyncError};

const DISCORD_API: &str = "https://discord.com/api/v10";
const CARD_RATE_LIMIT_BUDGET: Duration = Duration::from_secs(30);
const CLOSED_DM_CODES: [isize; 3] = [50007, 10013, 50033];
pub const UNKNOWN_CHANNEL: isize = 10003;
pub const UNKNOWN_MESSAGE: isize = 10008;
pub const UNKNOWN_MEMBER: isize = 10007;
pub const UNKNOWN_USER: isize = 10013;
pub const POSTS_BLOCKED: &str = "Coaching-Posts gesperrt: keine Empfänger-Allowlist";

#[derive(Debug, Clone, Default)]
pub struct RecipientPolicy {
    allowlist: BTreeSet<u64>,
    future_only: bool,
}

impl RecipientPolicy {
    pub fn new(allowlist: Option<Vec<u64>>) -> Self {
        Self {
            allowlist: allowlist.unwrap_or_default().into_iter().collect(),
            future_only: false,
        }
    }

    pub fn for_launch(
        allowlist: Option<dl_core::runtime_config::CoachingRecipientAllowlist>,
        future_only: bool,
    ) -> Self {
        use dl_core::runtime_config::{CoachingRecipientAllowlist, CoachingRecipientMode};
        match allowlist {
            Some(CoachingRecipientAllowlist::Ids(ids)) => Self::new(Some(ids)),
            Some(CoachingRecipientAllowlist::Mode(CoachingRecipientMode::FutureOnly))
                if future_only =>
            {
                Self {
                    allowlist: BTreeSet::new(),
                    future_only: true,
                }
            }
            _ => Self::new(None),
        }
    }

    pub fn describe(&self) -> String {
        if self.future_only {
            return "nur Coaching-Vorgänge ab dem freigegebenen Launch-Anker".to_string();
        }
        if self.allowlist.is_empty() {
            "blockiert, keine Coaching-DM, kein Coaching-Post und kein Ping an irgendwen"
                .to_string()
        } else {
            format!("Allowlist mit {} IDs", self.allowlist.len())
        }
    }

    pub fn dm_allowed(&self, user_id: u64) -> bool {
        self.future_only || self.allowlist.contains(&user_id)
    }

    pub fn posts_allowed(&self) -> Result<(), String> {
        if !self.future_only && self.allowlist.is_empty() {
            Err(POSTS_BLOCKED.to_string())
        } else {
            Ok(())
        }
    }

    pub fn mentionable(&self, requested: &[u64]) -> Vec<u64> {
        let mut users: Vec<u64> = requested
            .iter()
            .copied()
            .filter(|user_id| self.dm_allowed(*user_id))
            .collect();
        users.sort_unstable();
        users.dedup();
        users
    }

    pub fn apply_mentions(&self, body: &mut Map<String, Value>, requested: &[u64]) {
        let users: Vec<String> = self
            .mentionable(requested)
            .into_iter()
            .map(|user_id| user_id.to_string())
            .collect();
        body.insert(
            "allowed_mentions".into(),
            json!({ "parse": [], "users": users, "roles": [], "replied_user": false }),
        );
    }

    pub fn restrict_legacy(&self, body: &mut Map<String, Value>) {
        self.apply_mentions(body, &[]);
    }
}

const DISCORD_EPOCH_MILLIS: i64 = 1_420_070_400_000;
const CLOCK_TOLERANCE_MILLIS: i64 = 5 * 60 * 1000;

pub fn snowflake_floor(not_before: Option<DateTime<Utc>>) -> u64 {
    let Some(not_before) = not_before else {
        return 0;
    };
    let millis = not_before.timestamp_millis() - CLOCK_TOLERANCE_MILLIS - DISCORD_EPOCH_MILLIS;
    u64::try_from(millis).map_or(0, |millis| millis << 22)
}

pub fn snowflake(value: &Value) -> Result<u64, String> {
    value
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| "Discord-ID nicht lesbar".to_string())
}

fn has_marker(node: &Value, marker: &str) -> bool {
    match node {
        Value::Array(items) => items.iter().any(|item| has_marker(item, marker)),
        Value::Object(map) => {
            ["custom_id", "url"]
                .iter()
                .any(|key| map.get(*key).and_then(Value::as_str) == Some(marker))
                || map
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.lines().next() == Some(marker))
                || map.values().any(|value| has_marker(value, marker))
        }
        _ => false,
    }
}

pub fn own_message_with_marker(
    messages: &[Value],
    bot_id: u64,
    marker: &str,
    floor: u64,
) -> Result<Option<u64>, String> {
    let bot_id = bot_id.to_string();
    for message in messages {
        if message["author"]["id"].as_str() != Some(bot_id.as_str())
            || !has_marker(&message["components"], marker)
        {
            continue;
        }
        let message_id = snowflake(&message["id"])?;
        if message_id >= floor {
            return Ok(Some(message_id));
        }
    }
    Ok(None)
}

pub fn own_threads_named(
    active: &Value,
    bot_id: u64,
    parent_id: u64,
    name: &str,
    floor: u64,
) -> Result<Vec<u64>, String> {
    let threads = active["threads"]
        .as_array()
        .ok_or_else(|| "Aktive Threads nicht lesbar".to_string())?;
    let bot_id = bot_id.to_string();
    let parent_id = parent_id.to_string();
    let mut found = Vec::new();
    for thread in threads {
        if thread["owner_id"].as_str() != Some(bot_id.as_str())
            || thread["parent_id"].as_str() != Some(parent_id.as_str())
            || thread["name"].as_str().map(str::trim) != Some(name.trim())
        {
            continue;
        }
        let thread_id = snowflake(&thread["id"])?;
        if thread_id >= floor {
            found.push(thread_id);
        }
    }
    Ok(found)
}

pub fn card_nonce(request_id: i32, cycle: i32) -> String {
    format!("cc{request_id}:{cycle}")
}

pub fn with_card_nonce(mut body: Map<String, Value>, nonce: String) -> Map<String, Value> {
    body.insert("nonce".into(), json!(nonce));
    body.insert("enforce_nonce".into(), json!(true));
    body
}

pub fn upload_client(timeout: Duration) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(
            dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
        ))
        .timeout(timeout)
        .build()
}

pub fn coaching_glue(
    adapter: Arc<dl_discord::DiscordAdapter>,
    options: &dl_core::runtime_config::CommunityOptions,
    website: Option<Arc<dl_community::coaching::WebsiteClient>>,
    future_only: bool,
) -> Result<crate::wiring::modules::CoachingReqGlue, reqwest::Error> {
    let upload = upload_client(Duration::from_millis(
        options
            .coaching_upload_timeout_ms
            .unwrap_or(dl_core::runtime_config::COACHING_DEFAULT_UPLOAD_TIMEOUT_MS),
    ))?;
    let recipients =
        RecipientPolicy::for_launch(options.coaching_recipient_allowlist.clone(), future_only);
    let takeaway_reminder_enabled =
        !future_only && options.coaching_takeaway_reminder_enabled.unwrap_or(false);
    tracing::warn!(
        "Coaching-Empfängerpolitik: {}; Takeaway-Erinnerung {}",
        recipients.describe(),
        if takeaway_reminder_enabled {
            "an"
        } else {
            "aus"
        }
    );
    Ok(crate::wiring::modules::CoachingReqGlue {
        uploader: CardUploader {
            client: upload,
            token: adapter.http.token().to_string(),
        },
        adapter,
        recipients,
        website,
        precheck_timeout: Duration::from_millis(
            options
                .coaching_precheck_timeout_ms
                .unwrap_or(dl_core::runtime_config::COACHING_DEFAULT_PRECHECK_TIMEOUT_MS),
        ),
        takeaway_reminder_enabled,
        future_only_delivery_required: future_only,
    })
}

pub fn discord_code(err: &serenity::Error) -> Option<isize> {
    match err {
        serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)) => {
            Some(resp.error.code)
        }
        _ => None,
    }
}

pub fn dm_outcome(result: Result<DmDelivery, DmError>) -> Result<DmOutcome, String> {
    match result {
        Ok(_) => Ok(DmOutcome::Sent),
        Err(DmError::OptedOut) => Ok(DmOutcome::OptedOut),
        Err(err) => match err.discord().and_then(discord_code) {
            Some(code) if CLOSED_DM_CODES.contains(&code) => Ok(DmOutcome::Closed),
            _ => match err.failure_kind() {
                DmFailureKind::Unclear => {
                    tracing::warn!(%err, "Coaching-DM: Zustellung unklar, wird nicht wiederholt");
                    Ok(DmOutcome::Uncertain)
                }
                DmFailureKind::NotSent => Err(err.to_string()),
            },
        },
    }
}

pub fn gate_intent(intent: CoachingDmIntent) -> DmIntent {
    match intent {
        CoachingDmIntent::CoachDuty => DmIntent::CoachingDuty,
        CoachingDmIntent::Regular => DmIntent::Proactive("coaching_request"),
    }
}

fn multipart_form(
    body: &Map<String, Value>,
    files: &[RequestAttachment],
) -> Result<reqwest::multipart::Form, String> {
    let payload_text =
        serde_json::to_string(body).map_err(|err| format!("Coaching-Body: {err}"))?;
    let mut form = reqwest::multipart::Form::new().text("payload_json", payload_text);
    for (id, file) in files.iter().enumerate() {
        let part = reqwest::multipart::Part::bytes(file.bytes.clone())
            .file_name(file.filename.clone())
            .mime_str("image/png")
            .map_err(|err| err.to_string())?;
        form = form.part(format!("files[{id}]"), part);
    }
    Ok(form)
}

pub struct CardUploader {
    pub client: reqwest::Client,
    pub token: String,
}

impl CardUploader {
    async fn send(
        &self,
        method: reqwest::Method,
        url: String,
        body: &Map<String, Value>,
        files: Vec<RequestAttachment>,
    ) -> Result<String, String> {
        let response = discord_send_within_wait_budget(
            || {
                let request = multipart_form(body, &files).map(|form| {
                    self.client
                        .request(method.clone(), &url)
                        .header(reqwest::header::AUTHORIZATION, &self.token)
                        .multipart(form)
                });
                async move {
                    let request = request.map_err(ServerSyncError::internal)?;
                    DiscordRestResponse::from_response(request.send().await?).await
                }
            },
            method.as_str(),
            CARD_RATE_LIMIT_BUDGET,
        )
        .await
        .map_err(|err| err.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "Coaching-Karte HTTP {}: {}",
                status.as_u16(),
                response.body_preview()
            ));
        }
        Ok(response.text())
    }

    pub async fn post(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
        files: Vec<RequestAttachment>,
    ) -> Result<u64, String> {
        let text = self
            .send(
                reqwest::Method::POST,
                format!("{DISCORD_API}/channels/{channel_id}/messages"),
                body,
                files,
            )
            .await?;
        let parsed: Value =
            serde_json::from_str(&text).map_err(|err| format!("Antwort kein JSON: {err}"))?;
        parsed["id"]
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .ok_or_else(|| "Antwort ohne Message-ID".to_string())
    }

    pub async fn edit(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
        files: Vec<RequestAttachment>,
    ) -> Result<(), String> {
        self.send(
            reqwest::Method::PATCH,
            format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}"),
            body,
            files,
        )
        .await
        .map(|_| ())
    }
}

pub fn coach_role_gained(event: &dl_discord::RoleEvent, guild_id: u64) -> Option<u64> {
    match event {
        dl_discord::RoleEvent::Gained {
            guild_id: event_guild,
            user_id,
            role_ids,
        } if *event_guild == guild_id && role_ids.contains(&COACH_ROLE_ID) => Some(*user_id),
        _ => None,
    }
}

pub fn spawn_coach_role_hook(
    coaching: Arc<CoachingRequests>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let mut roles = dispatcher.subscribe_roles(Scope::Feature(FeatureKey::Coaching));
    tokio::spawn(async move {
        loop {
            match roles.recv().await {
                Ok(event) => {
                    if let Some(user_id) = coach_role_gained(&event, coaching.guild_id) {
                        coaching.on_coach_role_gained(user_id).await;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "Coaching: Rollen-Ereignisse verpasst");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn answer_once(listener: &tokio::net::TcpListener, status: &str, body: &str) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = stream.read(&mut chunk).await.expect("read");
            request.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let complete = text.split_once("\r\n\r\n").is_some_and(|(head, sent)| {
                head.lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|length| length.parse::<usize>().ok())
                    .is_some_and(|length| sent.len() >= length)
            });
            if read == 0 || complete {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.expect("write");
    }

    #[tokio::test]
    async fn card_edit_waits_out_discords_old_message_limit() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}/card", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            answer_once(
                &listener,
                "429 Too Many Requests",
                r#"{"retry_after":0.01,"code":30046}"#,
            )
            .await;
            answer_once(&listener, "200 OK", "edited").await;
        });
        let uploader = CardUploader {
            client: reqwest::Client::new(),
            token: "Bot test".to_string(),
        };
        let reply = uploader
            .send(reqwest::Method::PATCH, url, &Map::new(), Vec::new())
            .await;
        assert_eq!(reply, Ok("edited".to_string()));
        server.await.expect("server");
    }

    #[test]
    fn nonce_fits_discord_limit_over_whole_domain() {
        for (request_id, cycle) in [
            (i32::MIN, i32::MIN),
            (i32::MAX, i32::MAX),
            (i32::MIN, i32::MAX),
            (0, 0),
        ] {
            assert!(card_nonce(request_id, cycle).len() <= 25);
        }
        assert_eq!(card_nonce(42, 3), card_nonce(42, 3));
        assert_ne!(card_nonce(1, 23), card_nonce(12, 3));
        assert_ne!(card_nonce(42, 0), card_nonce(42, 1));
    }

    #[test]
    fn card_payload_enforces_nonce() {
        let body = with_card_nonce(Map::new(), card_nonce(7, 1));
        assert_eq!(body["nonce"], json!("cc7:1"));
        assert_eq!(body["enforce_nonce"], json!(true));
    }

    #[test]
    fn missing_allowlist_blocks_everyone_and_never_pings() {
        let policy = RecipientPolicy::new(None);
        assert!(!policy.dm_allowed(5));
        assert!(policy.describe().starts_with("blockiert"));
        let mut body = Map::new();
        body.insert(
            "allowed_mentions".into(),
            json!({ "parse": ["everyone", "roles"] }),
        );
        policy.apply_mentions(&mut body, &[9, 5, 9]);
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "users": [], "roles": [], "replied_user": false })
        );
    }

    #[test]
    fn allowlist_intersects_mentions_and_suppresses_dms() {
        let policy = RecipientPolicy::new(Some(vec![5, 5]));
        assert!(policy.dm_allowed(5));
        assert!(!policy.dm_allowed(9));
        assert_eq!(policy.describe(), "Allowlist mit 1 IDs");
        let mut body = Map::new();
        policy.apply_mentions(&mut body, &[9, 5]);
        assert_eq!(body["allowed_mentions"]["users"], json!(["5"]));
    }

    #[test]
    fn empty_allowlist_blocks_everyone() {
        let policy = RecipientPolicy::new(Some(Vec::new()));
        assert!(!policy.dm_allowed(5));
        assert!(policy.describe().starts_with("blockiert"));
        let mut body = Map::new();
        policy.apply_mentions(&mut body, &[5]);
        assert_eq!(body["allowed_mentions"]["users"], json!([]));
    }

    #[test]
    fn future_only_requires_an_explicit_launch_and_respects_test_allowlists() {
        let closed = RecipientPolicy::for_launch(None, false);
        assert!(!closed.dm_allowed(5));
        assert!(closed.posts_allowed().is_err());
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist as Recipients, CoachingRecipientMode,
        };
        let missing = RecipientPolicy::for_launch(None, true);
        assert!(!missing.dm_allowed(5));
        assert!(missing.posts_allowed().is_err());
        let mode = Some(Recipients::Mode(CoachingRecipientMode::FutureOnly));
        let before = RecipientPolicy::for_launch(mode.clone(), false);
        assert!(!before.dm_allowed(5));
        assert!(before.posts_allowed().is_err());
        let launched = RecipientPolicy::for_launch(mode, true);
        assert!(launched.dm_allowed(5));
        assert!(launched.posts_allowed().is_ok());
        let limited = RecipientPolicy::for_launch(Some(Recipients::Ids(vec![5])), true);
        assert!(limited.dm_allowed(5));
        assert!(!limited.dm_allowed(6));
        let blocked = RecipientPolicy::for_launch(Some(Recipients::Ids(vec![])), true);
        assert!(!blocked.dm_allowed(5));
        assert!(blocked.posts_allowed().is_err());
    }

    #[test]
    fn posts_need_a_non_empty_allowlist() {
        assert_eq!(
            RecipientPolicy::new(None).posts_allowed(),
            Err(POSTS_BLOCKED.to_string())
        );
        assert_eq!(
            RecipientPolicy::new(Some(Vec::new())).posts_allowed(),
            Err(POSTS_BLOCKED.to_string())
        );
        assert_eq!(RecipientPolicy::new(Some(vec![5])).posts_allowed(), Ok(()));
    }

    #[test]
    fn legacy_sends_always_lose_parsed_mentions() {
        for allowlist in [None, Some(Vec::new()), Some(vec![5])] {
            let mut body = Map::new();
            body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
            RecipientPolicy::new(allowlist).restrict_legacy(&mut body);
            assert_eq!(
                body["allowed_mentions"],
                json!({ "parse": [], "users": [], "roles": [], "replied_user": false })
            );
        }
    }

    #[test]
    fn opted_out_dm_is_typed() {
        assert_eq!(dm_outcome(Err(DmError::OptedOut)), Ok(DmOutcome::OptedOut));
        assert!(dm_outcome(Err(DmError::GateUnavailable("x".into()))).is_err());
        assert_eq!(
            dm_outcome(Err(DmError::send_message(serenity::Error::Other(
                dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE
            )))),
            Ok(DmOutcome::Uncertain)
        );
        assert!(dm_outcome(Err(DmError::open_channel(serenity::Error::Other(
            dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE
        ))))
        .is_err());
    }

    #[test]
    fn coach_duty_bypasses_optout_and_regular_stays_gated() {
        assert!(!gate_intent(CoachingDmIntent::CoachDuty).is_gated());
        assert!(gate_intent(CoachingDmIntent::Regular).is_gated());
    }

    #[test]
    fn only_coach_role_in_own_guild_triggers_hook() {
        let gained = |guild_id, role_ids| dl_discord::RoleEvent::Gained {
            guild_id,
            user_id: 77,
            role_ids,
        };
        assert_eq!(
            coach_role_gained(&gained(1, vec![COACH_ROLE_ID]), 1),
            Some(77)
        );
        assert_eq!(coach_role_gained(&gained(2, vec![COACH_ROLE_ID]), 1), None);
        assert_eq!(coach_role_gained(&gained(1, vec![3]), 1), None);
        let removed = dl_discord::RoleEvent::Removed {
            guild_id: 1,
            user_id: 77,
            role_ids: vec![COACH_ROLE_ID],
        };
        assert_eq!(coach_role_gained(&removed, 1), None);
    }

    async fn fake_discord(sent: Arc<std::sync::Mutex<Vec<String>>>) -> std::net::SocketAddr {
        use axum::http::{Method, StatusCode, Uri};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app =
            axum::Router::new().fallback(move |method: Method, uri: Uri, body: String| { let sent = sent.clone(); async move {
                let path = uri.path().trim_start_matches("/api/v10").to_string();
                let body: Value = serde_json::from_str(&body).unwrap_or_default();
                if method == Method::POST && path == "/users/@me/channels" {
                    return (
                        StatusCode::OK,
                        axum::Json(json!({
                            "id": "101", "type": 1, "last_message_id": null,
                            "recipients": [{ "id": "102", "username": "coach", "discriminator": "0", "avatar": null }],
                        })),
                    );
                }
                if method == Method::POST && path.ends_with("/messages") {
                    sent.lock().expect("sent lock").push(body["content"].as_str().unwrap_or_default().to_string());
                    return (
                        StatusCode::OK,
                        axum::Json(json!({
                            "id": "9000", "channel_id": "101", "content": body["content"],
                            "author": { "id": "1", "username": "bot", "discriminator": "0", "avatar": null },
                            "timestamp": "2026-12-22T12:00:00Z", "edited_timestamp": null,
                            "tts": false, "mention_everyone": false, "mentions": [],
                            "mention_roles": [], "attachments": [], "embeds": [],
                            "pinned": false, "type": 0,
                        })),
                    );
                }
                if let Some(id) = path.strip_prefix("/guilds/1/members/") {
                    return (
                        StatusCode::OK,
                        axum::Json(json!({
                            "user": { "id": id, "username": "coach", "discriminator": "0", "avatar": null },
                            "nick": format!("Coach{id}"), "roles": [COACH_ROLE_ID.to_string()],
                            "joined_at": "2026-12-01T12:00:00Z", "deaf": false, "mute": false, "flags": 0,
                        })),
                    );
                }
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Not Found", "code": 0 })),
                )
            }});
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    #[tokio::test]
    async fn published_coach_role_gain_sends_one_welcome_in_future_only_mode() {
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist, CoachingRecipientMode, CommunityOptions,
        };
        const NEW_COACH: u64 = 888;
        const LAST_COACH: u64 = 889;
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test pool");
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)))
            .ok();
        dl_central_db::dm_optout::register_suppression_policy(db.pool())
            .await
            .expect("suppression policy");
        assert!(
            dl_community::coaching_requests::activate_future_only(db.pool())
                .await
                .expect("activate")
        );
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let adapter = dl_discord::DiscordAdapter::local_simulator(fake_discord(sent.clone()).await);
        adapter.link_dm_gate(db.pool().clone());
        let options = CommunityOptions {
            coaching_recipient_allowlist: Some(CoachingRecipientAllowlist::Mode(
                CoachingRecipientMode::FutureOnly,
            )),
            ..CommunityOptions::default()
        };
        let glue = coaching_glue(adapter, &options, None, true).expect("glue");
        let coaching = CoachingRequests::new(db.pool().clone(), Arc::new(glue), None, 1, None);
        let gate = dl_discord::GuildGate::testing(1, &[(2, &[dl_discord::FeatureKey::Coaching])]);
        let dispatcher = dl_discord::Dispatcher::gated(gate);
        let hook = spawn_coach_role_hook(coaching, &dispatcher);
        let gained = |guild_id, user_id, role_ids| dl_discord::RoleEvent::Gained {
            guild_id,
            user_id,
            role_ids,
        };
        dispatcher.publish_role(gained(2, 700, vec![COACH_ROLE_ID]));
        dispatcher.publish_role(gained(1, 701, vec![3]));
        dispatcher.publish_role(dl_discord::RoleEvent::Removed {
            guild_id: 1,
            user_id: 702,
            role_ids: vec![COACH_ROLE_ID],
        });
        dispatcher.publish_role(gained(1, NEW_COACH, vec![3, COACH_ROLE_ID]));
        dispatcher.publish_role(gained(1, NEW_COACH, vec![COACH_ROLE_ID]));
        dispatcher.publish_role(gained(1, LAST_COACH, vec![COACH_ROLE_ID]));
        tokio::time::timeout(Duration::from_secs(20), async {
            while !sent
                .lock()
                .expect("sent lock")
                .iter()
                .any(|content| content.contains(&LAST_COACH.to_string()))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("welcome for the last gain");
        hook.abort();

        let sent = sent.lock().expect("sent lock");
        assert_eq!(sent.len(), 2, "{sent:?}");
        for (content, user_id) in sent.iter().zip([NEW_COACH, LAST_COACH]) {
            assert!(content.contains(&format!("Coach{user_id}")), "{content}");
            assert!(content.contains("/coaching/coach/profil"), "{content}");
        }
    }

    struct FakeChannel {
        messages: Vec<(u64, bool)>,
        refuse_before: Option<u64>,
        pages: std::sync::atomic::AtomicUsize,
        identity_reads: std::sync::atomic::AtomicUsize,
    }

    fn lookup_since() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-01T12:00:00Z")
            .expect("timestamp")
            .with_timezone(&Utc)
    }

    fn channel_messages(newer: u64, hit_behind_newer: bool, older: u64) -> Vec<(u64, bool)> {
        let floor = snowflake_floor(Some(lookup_since()));
        let mut messages: Vec<(u64, bool)> = (0..newer)
            .map(|offset| (floor + 10_000 - offset, false))
            .collect();
        if hit_behind_newer {
            messages.push((floor + 1, true));
        }
        messages.extend((1..=older).map(|offset| (floor - offset, false)));
        messages
    }

    fn fake_page(channel: &FakeChannel, query: &str) -> Option<Value> {
        let param = |name: &str| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value.parse::<u64>().ok())
        };
        let before = param("before");
        if before.is_some() && before == channel.refuse_before {
            return None;
        }
        let page: Vec<Value> = channel
            .messages
            .iter()
            .filter(|(id, _)| before.is_none_or(|before| *id < before))
            .take(param("limit").unwrap_or(50) as usize)
            .map(|(id, hit)| {
                let components = if *hit {
                    json!([{ "type": 1, "components": [{ "type": 2, "custom_id": "coach_claim_7" }] }])
                } else {
                    json!([])
                };
                json!({ "id": id.to_string(), "author": { "id": "1" }, "components": components })
            })
            .collect();
        Some(Value::Array(page))
    }

    async fn fake_history(channel: Arc<FakeChannel>) -> std::net::SocketAddr {
        use axum::http::{StatusCode, Uri};
        use std::sync::atomic::Ordering::SeqCst;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let channel = channel.clone();
            async move {
                let path = uri.path().trim_start_matches("/api/v10").to_string();
                let body = if path == "/users/@me" {
                    channel.identity_reads.fetch_add(1, SeqCst);
                    Some(json!({ "id": "1", "username": "bot", "discriminator": "0", "avatar": null }))
                } else if path == "/channels/5/messages" {
                    channel.pages.fetch_add(1, SeqCst);
                    fake_page(&channel, uri.query().unwrap_or_default())
                } else {
                    None
                };
                match body {
                    Some(body) => (StatusCode::OK, axum::Json(body)),
                    None => (
                        StatusCode::FORBIDDEN,
                        axum::Json(json!({ "message": "Missing Access", "code": 50001 })),
                    ),
                }
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    async fn look_up(channel: &Arc<FakeChannel>) -> Result<Option<u64>, String> {
        use dl_community::coaching_requests::CoachingPort;
        let adapter =
            dl_discord::DiscordAdapter::local_simulator(fake_history(channel.clone()).await);
        let glue = coaching_glue(
            adapter,
            &dl_core::runtime_config::CommunityOptions::default(),
            None,
            false,
        )
        .expect("glue");
        glue.find_own_message(5, "coach_claim_7", Some(lookup_since()))
            .await
    }

    fn history(messages: Vec<(u64, bool)>, refuse_before: Option<u64>) -> Arc<FakeChannel> {
        Arc::new(FakeChannel {
            messages,
            refuse_before,
            pages: Default::default(),
            identity_reads: Default::default(),
        })
    }

    fn pages_read(channel: &FakeChannel) -> usize {
        channel.pages.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[tokio::test]
    async fn read_back_learns_the_bot_id_over_rest_without_a_gateway() {
        let channel = history(channel_messages(3, true, 0), None);
        let floor = snowflake_floor(Some(lookup_since()));
        assert_eq!(look_up(&channel).await, Ok(Some(floor + 1)));
        assert_eq!(
            channel
                .identity_reads
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn read_back_stops_at_the_lower_time_bound() {
        let channel = history(channel_messages(150, false, 1_900), None);
        assert_eq!(look_up(&channel).await, Ok(None));
        assert_eq!(pages_read(&channel), 2);
    }

    #[tokio::test]
    async fn read_back_passes_a_thousand_newer_messages() {
        let channel = history(channel_messages(1_250, true, 300), None);
        let floor = snowflake_floor(Some(lookup_since()));
        assert_eq!(look_up(&channel).await, Ok(Some(floor + 1)));
        assert_eq!(pages_read(&channel), 13);
    }

    #[tokio::test]
    async fn read_back_with_an_unreadable_page_is_an_error() {
        let messages = channel_messages(450, true, 0);
        let refused = messages.get(199).map(|(id, _)| *id);
        let channel = history(messages, refused);
        assert!(look_up(&channel).await.is_err());
        assert_eq!(pages_read(&channel), 3);
    }

    #[test]
    fn own_button_is_found_by_custom_id_or_link_and_only_after_the_bound() {
        let link = "https://deutsche-deadlock-community.de/coaching";
        let message = |id: u64, author: &str| {
            json!({
                "id": id.to_string(),
                "author": { "id": author },
                "components": [{ "type": 17, "components": [
                    { "type": 1, "components": [{ "type": 2, "style": 5, "url": link }] },
                ] }],
            })
        };
        let messages = [message(500, "2"), message(400, "1"), message(100, "1")];
        assert_eq!(
            own_message_with_marker(&messages, 1, link, 0),
            Ok(Some(400))
        );
        assert_eq!(own_message_with_marker(&messages, 1, link, 401), Ok(None));
        assert_eq!(
            own_message_with_marker(&messages, 1, "coach_claim_7", 0),
            Ok(None)
        );
    }

    #[test]
    fn own_text_is_found_only_by_its_exact_first_line() {
        let message = |id: u64, content: &str| {
            json!({
                "id": id.to_string(),
                "author": { "id": "1" },
                "components": [{ "type": 17, "components": [
                    { "type": 10, "content": content },
                ] }],
            })
        };
        let messages = [
            message(500, "Hallo\n## Leitfaden"),
            message(450, "## Leitfaden 2"),
            message(400, "## Leitfaden\nText"),
        ];
        assert_eq!(
            own_message_with_marker(&messages, 1, "## Leitfaden", 0),
            Ok(Some(400))
        );
    }

    #[test]
    fn thread_candidates_need_owner_parent_name_and_age() {
        let thread = |id: u64, owner: &str, parent: &str, name: &str| json!({ "id": id.to_string(), "owner_id": owner, "parent_id": parent, "name": name });
        let active = json!({ "threads": [
            thread(900, "1", "5", "Coaching Ada"),
            thread(901, "2", "5", "Coaching Ada"),
            thread(902, "1", "6", "Coaching Ada"),
            thread(903, "1", "5", "Coaching Bo"),
            thread(100, "1", "5", "Coaching Ada"),
        ] });
        assert_eq!(
            own_threads_named(&active, 1, 5, "Coaching Ada ", 500),
            Ok(vec![900])
        );
        assert!(own_threads_named(&json!({}), 1, 5, "Coaching Ada", 0).is_err());
    }
}
