//! Dedicated Twitch service boundary. Single configured guild per token,
//! loopback only, separate from the generic Master-Broker token.
use crate::{
    central::{Central, ProvenSource},
    contract::*,
    rights::Actor,
};
use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Path, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response as HttpResponse},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use std::net::SocketAddr;
use uuid::Uuid;
type TokenMac = Hmac<Sha256>;
#[derive(Clone)]
pub struct Service {
    central: Central,
    guild: Snowflake,
    token_hash: [u8; 32],
    rights_only: bool,
    visibility_members: Option<std::sync::Arc<dyn crate::publication_operator::OperatorMembers>>,
}
fn token_mac(token: &str) -> TokenMac {
    // Fixed domain separation key: constant-time verification of credential
    // equality; no stored raw credential and never returned/logged.
    let mut mac =
        TokenMac::new_from_slice(b"community-clips-service-v1").expect("HMAC accepts any key");
    mac.update(token.as_bytes());
    mac
}
impl Service {
    pub fn new(central: Central, guild: Snowflake, token: &str) -> Result<Self, Error> {
        if token.len() < 32 || token.len() > 512 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            central,
            guild,
            token_hash: token_mac(token).finalize().into_bytes().into(),
            rights_only: false,
            visibility_members: None,
        })
    }
    pub fn with_visibility_members(
        mut self,
        members: std::sync::Arc<dyn crate::publication_operator::OperatorMembers>,
    ) -> Self {
        self.visibility_members = Some(members);
        self
    }
    fn publisher(&self) -> crate::publishing::Publisher {
        let publisher = crate::publishing::Publisher::new(self.central.pool.clone());
        match &self.visibility_members {
            Some(m) => publisher.with_visibility_members(m.clone()),
            None => publisher,
        }
    }
    fn actor(&self, headers: &HeaderMap) -> Result<Actor, Error> {
        let id = headers
            .get("X-Community-Clip-Actor")
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Unauthenticated)?;
        let id = Snowflake::try_from(id.to_owned()).map_err(|_| Error::Unauthenticated)?;
        let creator = CreatorId::try_from(format!("twitch:{}", id.as_str()))
            .map_err(|_| Error::Unauthenticated)?;
        Ok(Actor {
            guild_id: self.guild.clone(),
            actor_id: creator.clone(),
            discord_user_id: None,
            creator_id: Some(creator),
            roles: vec![],
            member: false,
            dashboard_read: false,
            auto_eligible: false,
        })
    }
    /// Separate token instance for F. Never use a source token here.
    pub fn publisher_privacy_router(self) -> Router {
        Router::new()
            .route(
                "/internal/master/v1/community-clips/privacy/publisher-events",
                get(publisher_erasure_events),
            )
            .route(
                "/internal/master/v1/community-clips/privacy/publisher-ack",
                post(publisher_erasure_ack),
            )
            // Evidence-only result handling remains available with activation off.
            .route(
                "/internal/master/v1/community-clips/publish-results",
                post(publish_evidence),
            )
            .route(
                "/internal/master/v1/community-clips/publish-evidence",
                post(publish_evidence),
            )
            .route(
                "/internal/master/v1/community-clips/publish-policy",
                get(publish_policy).post(publish_policy_ack),
            )
            .with_state(self.clone())
            .layer(middleware::from_fn_with_state(self, authenticate))
    }
    pub fn publisher_router(self) -> Router {
        self.publisher_router_with_assets(Router::new())
    }
    /// Caller supplies only F's private publisher asset routes, with trusted scope.
    pub fn publisher_router_with_assets(self, assets: Router) -> Router {
        Router::new()
            .route(
                "/internal/master/v1/community-clips/publish-jobs",
                get(publish_jobs),
            )
            .route(
                "/internal/master/v1/community-clips/publish-results",
                post(publish_result),
            )
            .route(
                "/internal/master/v1/community-clips/publish-evidence",
                post(publish_evidence),
            )
            .route(
                "/internal/master/v1/community-clips/publish-policy",
                get(publish_policy).post(publish_policy_ack),
            )
            .route(
                "/internal/master/v1/community-clips/publish-reviews",
                get(publish_reviews).post(publish_review_result),
            )
            .route(
                "/internal/master/v1/community-clips/publish-visibility",
                get(publish_visibility).post(publish_visibility_result),
            )
            .route(
                "/internal/master/v1/community-clips/publish-resume",
                get(publish_resume).post(publish_resume_ack),
            )
            .route(
                "/internal/master/v1/community-clips/publish-jobs/{id}/quota-wait",
                post(publish_quota_wait),
            )
            .route(
                "/internal/master/v1/community-clips/publish-jobs/{id}/gate",
                post(publish_gate),
            )
            .route(
                "/internal/master/v1/community-clips/publish-jobs/{id}/renew",
                post(publish_renew),
            )
            .route(
                "/internal/master/v1/community-clips/privacy/publisher-events",
                get(publisher_erasure_events),
            )
            .route(
                "/internal/master/v1/community-clips/privacy/publisher-ack",
                post(publisher_erasure_ack),
            )
            .with_state(self.clone())
            .merge(assets)
            .layer(middleware::from_fn_with_state(self, authenticate))
    }
    /// Separate token instance for E; metadata only, no blob access.
    pub fn media_router(self) -> Router {
        Router::new()
            .route(
                "/internal/master/v1/community-clips/sources",
                get(media_sources),
            )
            .route(
                "/internal/master/v1/community-clips/media/native",
                post(native_attestation),
            )
            .route(
                "/internal/master/v1/community-clips/media/uploads",
                post(upload_attestation),
            )
            .with_state(self.clone())
            .layer(middleware::from_fn_with_state(self, authenticate))
    }
    /// Configuration and activation are separate. Keep authenticated historical
    /// rights and loss observation reachable, but never accept new grants/sources.
    pub fn rights_only_router(mut self) -> Router {
        self.rights_only = true;
        self.router()
    }
    pub fn router(self) -> Router {
        Router::new()
            .route(
                "/internal/master/v1/community-clips/source-events",
                post(source_event),
            )
            .route(
                "/internal/master/v1/community-clips/eligibility",
                post(observe),
            )
            .route(
                "/internal/master/v1/community-clips/self/communities",
                get(communities),
            )
            .route(
                "/internal/master/v1/community-clips/self/grants",
                post(grant),
            )
            .route(
                "/internal/master/v1/community-clips/self/grants/{id}/revoke",
                post(revoke),
            )
            .route(
                "/internal/master/v1/community-clips/self/clips/{id}/withdraw",
                post(withdraw),
            )
            .route(
                "/internal/master/v1/community-clips/self/submissions",
                post(submit),
            )
            .route(
                "/internal/master/v1/community-clips/privacy/erasure-events",
                get(twitch_erasure_events),
            )
            .route(
                "/internal/master/v1/community-clips/privacy/erasure-ack",
                post(twitch_erasure_ack),
            )
            .with_state(self.clone())
            .layer(middleware::from_fn_with_state(self, authenticate))
    }
}
fn respond(result: Result<Value, Error>) -> HttpResponse {
    let request_id = Uuid::new_v4().to_string();
    let mut response = match result {
        Ok(data) => Json(Response { data, request_id }).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(request_id)),
        )
            .into_response(),
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
async fn authenticate(State(s): State<Service>, req: Request, next: Next) -> HttpResponse {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|i| i.0);
    let token = req
        .headers()
        .get("X-Internal-Token")
        .and_then(|v| v.to_str().ok());
    if !peer.is_some_and(|p| p.ip().is_loopback())
        || !token
            .is_some_and(|v| v.len() <= 512 && token_mac(v).verify_slice(&s.token_hash).is_ok())
    {
        return respond(Err(Error::Forbidden));
    }
    if s.rights_only {
        let path = req.uri().path();
        let permitted = path.ends_with("/self/communities")
            || path.ends_with("/eligibility")
            || path.ends_with("/revoke")
            || path.ends_with("/withdraw")
            || path.ends_with("/privacy/erasure-events")
            || path.ends_with("/privacy/erasure-ack");
        if !permitted {
            return respond(Err(Error::Forbidden));
        }
    }
    next.run(req).await
}
fn body<T>(value: Result<Json<T>, JsonRejection>) -> Result<T, Error> {
    value.map(|Json(v)| v).map_err(|_| Error::Invalid)
}
fn key(headers: &HeaderMap) -> Result<Uuid, Error> {
    let k = headers
        .get("X-Idempotency-Key")
        .or_else(|| headers.get("Idempotency-Key"))
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Invalid)?;
    let u = Uuid::parse_str(k).map_err(|_| Error::Invalid)?;
    if u.is_nil() {
        return Err(Error::Invalid);
    }
    Ok(u)
}
async fn source_event(
    State(s): State<Service>,
    value: Result<Json<Event>, JsonRejection>,
) -> HttpResponse {
    let result = async {
        let e = body(value)?;
        e.validate(&s.guild)?;
        s.central.ingest(e, false).await
    }
    .await;
    respond(result)
}
#[derive(Deserialize)]
struct Observation {
    broadcaster_id: Snowflake,
    eligible: bool,
    observed_at: DateTime<Utc>,
}
async fn observe(
    State(s): State<Service>,
    value: Result<Json<Observation>, JsonRejection>,
) -> HttpResponse {
    let result = async {
        let v = body(value)?;
        let c = CreatorId::try_from(format!("twitch:{}", v.broadcaster_id.as_str()))
            .map_err(|_| Error::Invalid)?;
        let accepted = s
            .central
            .observe(&s.guild, &c, v.eligible, v.observed_at)
            .await?;
        Ok(json!({"accepted":accepted}))
    }
    .await;
    respond(result)
}
async fn communities(State(s): State<Service>, headers: HeaderMap) -> HttpResponse {
    let result = async {
        let a = s.actor(&headers)?;
        match s.central.self_community(&a).await {
            Ok(mut c) => {
                if s.rights_only {
                    c["enabled"] = json!(false);
                    c["auto_eligible"] = json!(false);
                    c["manual_eligible"] = json!(false);
                }
                Ok(json!([c]))
            }
            Err(Error::NotFound) => Ok(json!([])),
            Err(e) => Err(e),
        }
    }
    .await;
    respond(result)
}
async fn grant(
    State(s): State<Service>,
    headers: HeaderMap,
    value: Result<Json<GrantCommand>, JsonRejection>,
) -> HttpResponse {
    let result = async {
        let a = s.actor(&headers)?;
        let k = key(&headers)?.to_string();
        s.central.grant(&a, body(value)?, &k).await
    }
    .await;
    respond(result)
}
async fn revoke(
    State(s): State<Service>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> HttpResponse {
    let result = async {
        let a = s.actor(&headers)?;
        let k = key(&headers)?.to_string();
        let id = Uuid::parse_str(&id).map_err(|_| Error::Invalid)?;
        s.central.revoke(&a, id, &k).await
    }
    .await;
    respond(result)
}
#[derive(Deserialize)]
struct Revision {
    revision: u64,
}
async fn withdraw(
    State(s): State<Service>,
    headers: HeaderMap,
    Path(id): Path<String>,
    value: Result<Json<Revision>, JsonRejection>,
) -> HttpResponse {
    let result = async {
        let a = s.actor(&headers)?;
        let k = key(&headers)?.to_string();
        let id = Uuid::parse_str(&id).map_err(|_| Error::Invalid)?;
        s.central.withdraw(&a, id, body(value)?.revision, &k).await
    }
    .await;
    respond(result)
}
async fn submit(
    State(s): State<Service>,
    headers: HeaderMap,
    value: Result<Json<ProvenSource>, JsonRejection>,
) -> HttpResponse {
    let result = async {
        let a = s.actor(&headers)?;
        let proof = body(value)?;
        let creator = format!("twitch:{}", proof.source.broadcaster_id.as_str());
        if a.creator_id.as_ref().map(CreatorId::as_str) != Some(creator.as_str()) {
            return Err(Error::NotFound);
        }
        let event_id = key(&headers)?;
        // Stable logical time and fingerprint across retries.
        let occurred_at = proof.source.created_at;
        let e = Event {
            version: 1,
            event_id,
            request_id: event_id.to_string(),
            guild_id: s.guild.clone(),
            occurred_at,
            payload: serde_json::to_value(proof).map_err(|_| Error::Invalid)?,
        };
        s.central.ingest(e, true).await
    }
    .await;
    respond(result)
}

async fn publish_jobs(State(s): State<Service>) -> HttpResponse {
    respond(s.publisher().claim(&s.guild).await)
}
async fn publish_result(
    State(s): State<Service>,
    value: Result<Json<Event>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let e = body(value)?;
            e.validate(&s.guild)?;
            s.publisher().result(e).await
        }
        .await,
    )
}
async fn publish_evidence(
    State(s): State<Service>,
    value: Result<Json<Event>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let e = body(value)?;
            e.validate(&s.guild)?;
            s.publisher().evidence(e).await
        }
        .await,
    )
}
async fn publish_resume(State(s): State<Service>) -> HttpResponse {
    respond(s.publisher().resume_jobs(&s.guild).await)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeAck {
    publication_id: Uuid,
    review_id: Uuid,
    generation: i64,
    source_generation: i64,
}
async fn publish_resume_ack(
    State(s): State<Service>,
    value: Result<Json<ResumeAck>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            s.publisher()
                .resume_ack(
                    &s.guild,
                    v.publication_id,
                    v.review_id,
                    v.generation,
                    v.source_generation,
                )
                .await
        }
        .await,
    )
}
async fn publish_policy(State(s): State<Service>) -> HttpResponse {
    respond(s.publisher().policy_jobs(&s.guild).await)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyAck {
    request_id: Uuid,
    publication_id: Uuid,
    generation: i64,
    source_generation: i64,
    result: String,
}
async fn publish_policy_ack(
    State(s): State<Service>,
    value: Result<Json<PolicyAck>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            s.publisher()
                .policy_ack(
                    &s.guild,
                    v.request_id,
                    v.publication_id,
                    v.generation,
                    v.source_generation,
                    &v.result,
                )
                .await
        }
        .await,
    )
}
async fn publish_visibility(State(s): State<Service>) -> HttpResponse {
    respond(s.publisher().visibility_jobs(&s.guild).await)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VisibilityResult {
    task_id: Uuid,
    publication_id: Uuid,
    generation: i64,
    video_id: String,
    outcome: String,
    visibility: Option<String>,
    processing: Option<String>,
}
async fn publish_visibility_result(
    State(s): State<Service>,
    value: Result<Json<VisibilityResult>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            s.publisher()
                .visibility_result(
                    &s.guild,
                    v.task_id,
                    v.publication_id,
                    v.generation,
                    &v.video_id,
                    &v.outcome,
                    v.visibility.as_deref(),
                    v.processing.as_deref(),
                )
                .await
        }
        .await,
    )
}
async fn publish_reviews(State(s): State<Service>) -> HttpResponse {
    respond(s.publisher().review_jobs(&s.guild).await)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewResult {
    review_id: Uuid,
    publication_id: Uuid,
    generation: i64,
    video_id: Option<String>,
    visibility: Option<String>,
    processing: String,
}
async fn publish_review_result(
    State(s): State<Service>,
    value: Result<Json<ReviewResult>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            s.publisher()
                .review_result(
                    &s.guild,
                    v.review_id,
                    v.publication_id,
                    v.generation,
                    v.video_id.as_deref(),
                    v.visibility.as_deref(),
                    &v.processing,
                )
                .await
        }
        .await,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuotaWait {
    lease_token: Uuid,
    lease_generation: i64,
    attempt: i32,
}
async fn publish_quota_wait(
    State(s): State<Service>,
    Path(id): Path<Uuid>,
    value: Result<Json<QuotaWait>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            s.publisher()
                .quota_wait(&s.guild, id, v.lease_generation, v.lease_token, v.attempt)
                .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct LeaseProof {
    lease_token: Uuid,
    lease_generation: i64,
}
async fn publish_gate(
    State(s): State<Service>,
    Path(id): Path<String>,
    value: Result<Json<LeaseProof>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let p = body(value)?;
            let id = Uuid::parse_str(&id).map_err(|_| Error::Invalid)?;
            if !s
                .publisher()
                .gate(&s.guild, id, p.lease_generation, p.lease_token)
                .await?
            {
                return Err(Error::Rights);
            }
            Ok(json!({"allowed":true}))
        }
        .await,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renewal {
    lease_generation: i64,
    lease_token: Uuid,
    phase: String,
}
async fn publish_renew(
    State(s): State<Service>,
    Path(id): Path<String>,
    value: Result<Json<Renewal>, JsonRejection>,
) -> HttpResponse {
    respond(async {
        let p = body(value)?;
        let id = Uuid::parse_str(&id).map_err(|_| Error::Invalid)?;
        let expires = s.publisher()
            .renew(&s.guild, id, p.lease_generation, p.lease_token, &p.phase).await?;
        Ok(json!({"renewed":true,"lease_generation":p.lease_generation,"phase":p.phase,"lease_until":expires}))
    }.await)
}
#[derive(Deserialize)]
struct LeasedNative {
    #[serde(flatten)]
    attestation: crate::media::NativeAttestation,
    lease_token: Uuid,
}
async fn native_attestation(
    State(s): State<Service>,
    value: Result<Json<LeasedNative>, JsonRejection>,
) -> HttpResponse {
    respond(
        async {
            let v = body(value)?;
            crate::media::native_leased(&s.central.pool, &s.guild, v.attestation, v.lease_token)
                .await
        }
        .await,
    )
}
async fn upload_attestation(
    State(s): State<Service>,
    value: Result<Json<crate::media::UploadAttestation>, JsonRejection>,
) -> HttpResponse {
    respond(async { crate::media::upload(&s.central.pool, &s.guild, body(value)?).await }.await)
}
async fn media_sources(State(s): State<Service>) -> HttpResponse {
    respond(async{
        // This separately authenticated legacy MEDIA route still exposes
        // source and grant identities. Hold the same read fence as other
        // projections until the response data has been materialized.
        let store = crate::store::Store::new(s.central.pool.clone());
        let mut tx = store.read_lock(&s.guild).await?;
        let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&mut *tx).await.map_err(crate::store::db)?;
        if !ready {
            return Err(Error::Forbidden);
        }
        let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('clip_id',c.clip_id,'revision',c.revision,'guild_id',c.guild_id,'provider',s.provider,'source_id',s.source_id,'broadcaster_id',s.broadcaster_id,'game_id',s.game_id,'created_at',s.created_at,'title',s.title,'duration_ms',s.duration_ms,'width',s.width,'height',s.height,'source_uri',s.source_uri,'media_ref',NULL,'grant_id',a.grant_id,'grant_revision',a.revision) FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) JOIN community_clips.guild_settings gs USING(guild_id) WHERE c.guild_id=$1 AND gs.enabled AND c.rights='active' AND a.status='active' AND c.asset='metadata' ORDER BY c.clip_id LIMIT 100")
          .bind(s.guild.as_str()).fetch_all(&mut *tx).await.map_err(crate::store::db)?;
        tx.commit().await.map_err(crate::store::db)?;
        Ok(json!(rows))
    }.await)
}

async fn privacy_events(s: Service, consumer: &str) -> HttpResponse {
    respond(async {
        let items:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('event_id',event_id,'guild_id',guild_id,'subject_hash',encode(subject_hash,'hex'),'subject_id',subject_id,'publication_id',publication_id,'fence_generation',fence_generation) FROM community_clips.privacy_deliveries WHERE guild_id=$1 AND consumer=$2 AND acked_at IS NULL ORDER BY created_at,event_id LIMIT 100")
        .bind(s.guild.as_str()).bind(consumer).fetch_all(&s.central.pool).await.map_err(crate::store::db)?;
        Ok(json!({"events":items}))
    }.await)
}
#[derive(Deserialize)]
struct ErasureAck {
    event_id: Uuid,
    subject_hash: String,
}
async fn privacy_ack(s: Service, consumer: &str, v: ErasureAck) -> HttpResponse {
    respond(async {
        if v.event_id.is_nil()||v.subject_hash.len()!=64||!v.subject_hash.bytes().all(|b|b.is_ascii_hexdigit()){return Err(Error::Invalid);}
        let n=sqlx::query("UPDATE community_clips.privacy_deliveries SET acked_at=coalesce(acked_at,clock_timestamp()),subject_id=NULL WHERE guild_id=$1 AND consumer=$2 AND event_id=$3 AND encode(subject_hash,'hex')=$4")
        .bind(s.guild.as_str()).bind(consumer).bind(v.event_id).bind(v.subject_hash).execute(&s.central.pool).await.map_err(crate::store::db)?;
        if n.rows_affected()!=1{return Err(Error::NotFound);}
        Ok(json!({"acknowledged":true,"event_id":v.event_id}))
    }.await)
}
async fn twitch_erasure_events(State(s): State<Service>) -> HttpResponse {
    privacy_events(s, "twitch").await
}
async fn publisher_erasure_events(State(s): State<Service>) -> HttpResponse {
    privacy_events(s, "publisher").await
}
async fn twitch_erasure_ack(
    State(s): State<Service>,
    v: Result<Json<ErasureAck>, JsonRejection>,
) -> HttpResponse {
    match body(v) {
        Ok(v) => privacy_ack(s, "twitch", v).await,
        Err(e) => respond(Err(e)),
    }
}
async fn publisher_erasure_ack(
    State(s): State<Service>,
    v: Result<Json<ErasureAck>, JsonRejection>,
) -> HttpResponse {
    match body(v) {
        Ok(v) => privacy_ack(s, "publisher", v).await,
        Err(e) => respond(Err(e)),
    }
}
