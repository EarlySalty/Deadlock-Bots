use super::{a, e, Runtime};
use a::{
    contract::{CreatorId, Snowflake},
    dashboard::VerifiedSession,
    rights::Actor,
};
use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::pg::Members as _;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) struct ReimportSession(pub Uuid);
#[derive(Clone)]
struct Host {
    runtime: Runtime,
    relay: dl_webcore::dashboard::DashboardClient,
    origin: String,
    editorial: bool,
    oauth_key: Arc<[u8; 32]>,
}
const PRUNE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);
const OAUTH_TTL_SECS: u64 = 600;
fn oauth_key() -> Arc<[u8; 32]> {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    Arc::new(key)
}
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
struct OauthSeal<'a> {
    secret: &'a [u8],
    origin: &'a str,
    audience: &'a str,
}
impl OauthSeal<'_> {
    fn mac(&self, nonce: &str, expires: u64, key: &str, state_id: &str) -> Option<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret).ok()?;
        mac.update(
            format!(
                "ccs-oauth-v1\0{}\0{}\0{nonce}\0{expires}\0{key}\0{}",
                self.origin,
                self.audience,
                hex::encode(hash(state_id))
            )
            .as_bytes(),
        );
        Some(mac)
    }
    fn seal(&self, key: &str, state_id: &str, now: u64) -> Option<String> {
        let nonce = token();
        let expires = now.checked_add(OAUTH_TTL_SECS)?;
        let tag = self
            .mac(&nonce, expires, key, state_id)?
            .finalize()
            .into_bytes();
        Some(format!("{nonce}.{expires}.{key}.{}", hex::encode(tag)))
    }
    fn open(&self, sealed: &str, state_id: &str, now: u64) -> Option<String> {
        let mut parts = sealed.split('.');
        let (Some(nonce), Some(expires), Some(key), Some(tag), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return None;
        };
        let expires: u64 = expires.parse().ok()?;
        if expires <= now || expires > now.saturating_add(OAUTH_TTL_SECS) {
            return None;
        }
        let tag = hex::decode(tag).ok()?;
        self.mac(nonce, expires, key, state_id)?
            .verify_slice(&tag)
            .ok()?;
        Some(key.to_owned())
    }
}
async fn prune_expired(pool: &sqlx::PgPool, guild: &str) {
    for table in ["admin_oauth", "admin_sessions", "youtube_oauth_states"] {
        let sql = format!(
            "DELETE FROM community_clips.{table} WHERE guild_id=$1 AND expires_at<=clock_timestamp()"
        );
        if sqlx::query(&sql).bind(guild).execute(pool).await.is_err() {
            tracing::warn!(table, "CCS expired login rows could not be pruned");
        }
    }
}
fn spawn_prune(runtime: &Runtime) {
    let pool = runtime.pool.clone();
    let guild = runtime.guild.clone();
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(PRUNE_INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            prune_expired(&pool, &guild).await;
        }
    });
}
impl Host {
    fn oauth_seal(&self) -> OauthSeal<'_> {
        OauthSeal {
            secret: self.oauth_key.as_slice(),
            origin: &self.origin,
            audience: SESSION_AUDIENCE,
        }
    }
    fn relay_service(&self) -> &'static str {
        "community-clips:self"
    }
    fn same_origin_editorial(&self) -> bool {
        self.editorial && self.origin == USER_ORIGIN
    }
    fn oauth_cookie(&self) -> &'static str {
        "__Host-ccs_oauth"
    }
    fn session_cookie(&self) -> &'static str {
        SESSION_COOKIE
    }
    fn login_path(&self) -> &'static str {
        navigation::LOGIN_PATH
    }
    fn callback_path(&self) -> &'static str {
        "/community-clips/oauth-complete"
    }
    fn site(&self) -> navigation::Site {
        navigation::Site {
            guild: self.runtime.guild.clone(),
            studio_active: self.runtime.active(),
            editorial: self.editorial,
        }
    }
    fn session_path(&self) -> &'static str {
        if self.same_origin_editorial() {
            "/community-clips/studio/session"
        } else {
            "/community-clips/session"
        }
    }
    fn logout_path(&self) -> &'static str {
        if self.same_origin_editorial() {
            "/community-clips/studio/logout"
        } else {
            "/community-clips/logout"
        }
    }
}
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn hash(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}
const USER_ORIGIN: &str = "https://deutsche-deadlock-community.de";
fn canonical_origin(origin: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(origin) else {
        return false;
    };
    u.scheme() == "https"
        && u.host_str().is_some_and(|h| {
            h.contains('.')
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
        && origin == u.origin().ascii_serialization()
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
}
fn permitted_origin(origin: &str, allow: &str, editorial: bool) -> bool {
    canonical_origin(origin)
        && (editorial || origin == USER_ORIGIN)
        && allow.split(',').any(|v| v.trim() == origin)
}
const SESSION_COOKIE: &str = "__Host-ccs_session";
const SESSION_AUDIENCE: &str = "self";
const LEGACY_STUDIO_COOKIE: &str = "__Host-ccs_studio_session";
fn bound_hash(origin: &str, purpose: &str, value: &str) -> Vec<u8> {
    hash(&format!(
        "ccs-v3:{purpose}\0{origin}\0{SESSION_AUDIENCE}\0{value}"
    ))
}
fn csrf_token(origin: &str, secret: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("ccs-csrf-v3\0{origin}\0{SESSION_AUDIENCE}\0{secret}").as_bytes())
    )
}
fn csrf_hash(token: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(token.as_bytes()))
}
async fn host_guard(State(h): State<Host>, req: Request, next: Next) -> Response {
    let host = h.origin.strip_prefix("https://").unwrap_or("");
    let all = req.headers().get_all(header::HOST);
    let mut values = all.iter();
    if values.next().and_then(|v| v.to_str().ok()) != Some(host) || values.next().is_some() {
        return no_store(fail());
    }
    no_store(next.run(req).await)
}
fn no_store(mut r: Response) -> Response {
    if r.extensions()
        .get::<a::dashboard::CacheableAsset>()
        .is_none()
    {
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    r
}
fn exact_header(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    let all = headers.get_all(name);
    let mut values = all.iter();
    values.next().and_then(|v| v.to_str().ok()) == Some(expected) && values.next().is_none()
}
fn cookie(h: &HeaderMap, name: &str) -> Option<String> {
    cookie_value(h, name, |v| {
        v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
    })
}
fn oauth_cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    cookie_value(h, name, |v| {
        v.len() <= 256 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
    })
}
fn cookie_value(h: &HeaderMap, name: &str, valid: impl Fn(&str) -> bool) -> Option<String> {
    let mut found = None;
    for line in h.get_all(header::COOKIE) {
        for part in line.to_str().ok()?.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            if k == name {
                if found.is_some() || !valid(v) {
                    return None;
                }
                found = Some(v.to_owned());
            }
        }
    }
    found
}
fn issue(mut r: Response, name: &str, value: &str, age: u64) -> Response {
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={age}"
    )) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}
fn fail() -> Response {
    (StatusCode::FORBIDDEN, "Zugriff nicht möglich").into_response()
}
fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::RETRY_AFTER, "15"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        "Vorübergehend nicht verfügbar",
    )
        .into_response()
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    next: Option<String>,
}
fn return_key(next: Option<&str>) -> Option<&'static str> {
    match next {
        None | Some("self") => Some("self"),
        Some("submit") => Some("submit"),
        Some("vote") => Some("vote"),
        Some("privacy") => Some("privacy"),
        Some("studio") => Some("studio"),
        Some("ops") => Some("ops"),
        Some("owner") => Some("owner"),
        Some("team") => Some("team"),
        _ => None,
    }
}
fn editorial_key(key: &str) -> bool {
    matches!(key, "studio" | "ops" | "owner" | "team")
}
async fn login(State(h): State<Host>, Query(q): Query<Login>) -> Response {
    let Some(destination) = return_key(q.next.as_deref()) else {
        return fail();
    };
    let Some(flow) = h
        .relay
        .discord_initiate(
            &format!("{}{}", h.origin, h.callback_path()),
            h.relay_service(),
        )
        .await
    else {
        return fail();
    };
    if !flow.authorize_url.starts_with("https://discord.com/")
        || flow.state_id.is_empty()
        || flow.state_id.len() > 512
    {
        return fail();
    }
    let Some(sealed) = h.oauth_seal().seal(destination, &flow.state_id, unix_now()) else {
        return fail();
    };
    issue(
        Redirect::to(&flow.authorize_url).into_response(),
        h.oauth_cookie(),
        &sealed,
        OAUTH_TTL_SECS,
    )
}
#[derive(Deserialize)]
struct Complete {
    state_id: String,
}
async fn historical(h: &Host, id: &str) -> Result<bool, sqlx::Error> {
    historical_grant(&h.runtime.pool, &h.runtime.guild, id).await
}
async fn historical_grant(pool: &sqlx::PgPool, guild: &str, id: &str) -> Result<bool, sqlx::Error> {
    if Snowflake::try_from(id.to_owned()).is_err() {
        return Ok(false);
    }
    let Ok(numeric) = id.parse::<i64>() else {
        return Ok(false);
    };
    sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE g.guild_id=$1 AND (g.creator_id=$2 OR g.creator_id IN (SELECT 'twitch:'||c.platform_user_id FROM core.discord_platform_connections c WHERE c.discord_id=$3 AND c.platform='twitch' AND c.verified)))")
        .bind(guild).bind(format!("discord:{id}")).bind(numeric).fetch_one(pool).await
}
async fn complete(
    State(h): State<Host>,
    Query(q): Query<Complete>,
    headers: HeaderMap,
) -> Response {
    let Some(sealed) = oauth_cookie_value(&headers, h.oauth_cookie()) else {
        return fail();
    };
    if q.state_id.is_empty() || q.state_id.len() > 512 {
        return fail();
    }
    let Some(key) = h.oauth_seal().open(&sealed, &q.state_id, unix_now()) else {
        return fail();
    };
    let Some(destination_key) = return_key(Some(&key)) else {
        return fail();
    };
    let Some(identity) = h
        .relay
        .discord_consume_ccs(
            &q.state_id,
            h.relay_service(),
            &format!("{}{}", h.origin, h.callback_path()),
        )
        .await
    else {
        return fail();
    };
    let roles = match h
        .runtime
        .members
        .fresh(&h.runtime.guild, &identity.discord_id)
        .await
    {
        Ok(m) => m.roles,
        Err(err) => {
            let past = if editorial_key(destination_key) {
                Ok(false)
            } else {
                historical(&h, &identity.discord_id).await
            };
            match (past, err) {
                (Ok(true), _) => Vec::new(),
                (Err(_), _) => return unavailable(),
                (Ok(false), e::Error::Provider | e::Error::Storage | e::Error::Busy) => {
                    return unavailable()
                }
                (Ok(false), _) => return fail(),
            }
        }
    };
    let Ok(uid) = identity.discord_id.parse::<i64>() else {
        return fail();
    };
    if uid <= 0 || uid.to_string() != identity.discord_id {
        return fail();
    }
    let t = token();
    let csrf = csrf_hash(&csrf_token(&h.origin, &t));
    let Ok(mut tx) = h.runtime.pool.begin().await else {
        return unavailable();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return unavailable();
    }
    let scope_row=match sqlx::query_as::<_,(Option<Uuid>,)>("SELECT community_clips.reimport_current_generation($2,'discord:'||$1::bigint::text) FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash('discord:'||$1::bigint::text)")
        .bind(uid).bind(&h.runtime.guild).fetch_optional(&mut *tx).await {
        Ok(v)=>v,Err(_)=>return unavailable(),
    };
    let generation = match scope_row {
        Some((Some(g),)) => Some(g),
        Some((None,)) => return fail(),
        None => None,
    };
    if generation.is_some() {
        if destination_key != "privacy" {
            return fail();
        }
        let allowed=sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND (opted_out OR deleted_at IS NOT NULL))")
            .bind(uid).fetch_one(&mut *tx).await;
        match allowed {
            Ok(true) => {}
            Ok(false) => return fail(),
            Err(_) => return unavailable(),
        }
    }
    let age = if generation.is_some() { 900 } else { 28800 };
    let profile = if generation.is_some() {
        session_profile::Profile::default()
    } else {
        session_profile::Profile::from_sign_in(
            &identity.discord_id,
            &identity.discord_name,
            identity.discord_avatar.as_deref(),
            roles,
        )
    };
    let inserted = sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,reimport_generation,expires_at,display_name,avatar_hash,member_roles) VALUES($1,$2,$3,$4,$5,clock_timestamp()+make_interval(secs=>$6::double precision),$7,$8,$9)")
        .bind(&h.runtime.guild).bind(bound_hash(&h.origin,"session",&t)).bind(identity.discord_id).bind(csrf)
        .bind(generation).bind(age as f64).bind(profile.name).bind(profile.avatar_hash).bind(profile.roles)
        .execute(&mut *tx).await;
    match inserted {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return fail(),
        Err(_) => return unavailable(),
    }
    if tx.commit().await.is_err() {
        return unavailable();
    }
    let Some(destination) = h.site().destination(destination_key) else {
        return fail();
    };
    let r = issue(
        Redirect::to(&destination).into_response(),
        h.session_cookie(),
        &t,
        age,
    );
    let r = issue(r, LEGACY_STUDIO_COOKIE, "", 0);
    issue(r, h.oauth_cookie(), "", 0)
}
fn reimport_path(path: &str, session: &str, logout: &str) -> bool {
    path == session
        || path == logout
        || matches!(
            path,
            "/community-clips/self/privacy/api/status"
                | "/community-clips/self/privacy/api/commands"
                | "/community-clips/submit/api/config"
                | "/community-clips/submit/api/operations"
        )
        || path
            .strip_prefix("/community-clips/submit/api/operations/")
            .is_some_and(|suffix| {
                let op = suffix.strip_suffix("/complete").unwrap_or(suffix);
                Uuid::parse_str(op).is_ok_and(|id| !id.is_nil() && id.to_string() == op)
            })
}
#[cfg(test)]
mod oauth_seal_tests {
    use super::{OauthSeal, OAUTH_TTL_SECS};
    #[test]
    fn sealed_login_state_is_bound_to_state_key_host_and_lifetime() {
        let secret = [7u8; 32];
        let seal = OauthSeal {
            secret: &secret,
            origin: "https://deutsche-deadlock-community.de",
            audience: "self",
        };
        let now = 1_000_000;
        let Some(sealed) = seal.seal("privacy", "state-a", now) else {
            panic!("seal failed");
        };
        assert_eq!(
            seal.open(&sealed, "state-a", now + 1).as_deref(),
            Some("privacy")
        );
        assert_eq!(seal.open(&sealed, "state-b", now + 1), None);
        assert_eq!(seal.open(&sealed, "state-a", now + OAUTH_TTL_SECS), None);
        assert_eq!(
            seal.open(&sealed.replace(".privacy.", ".submit."), "state-a", now + 1),
            None
        );
        let other = OauthSeal {
            secret: &secret,
            origin: "https://deutsche-deadlock-community.de",
            audience: "editorial",
        };
        assert_eq!(other.open(&sealed, "state-a", now + 1), None);
        let rotated = [8u8; 32];
        let restarted = OauthSeal {
            secret: &rotated,
            origin: "https://deutsche-deadlock-community.de",
            audience: "self",
        };
        assert_eq!(restarted.open(&sealed, "state-a", now + 1), None);
    }
}
#[cfg(test)]
mod one_session_tests {
    use super::{bound_hash, csrf_token, editorial_key, return_key, SESSION_COOKIE};
    use sha2::Digest as _;

    #[test]
    fn member_and_team_pages_share_one_session() {
        let origin = "https://deutsche-deadlock-community.de";
        let token = "a".repeat(64);
        let member_format = format!("ccs-v3:session\0{origin}\0self\0{token}");
        assert_eq!(
            bound_hash(origin, "session", &token),
            super::hash(&member_format)
        );
        assert_ne!(
            bound_hash(origin, "session", &token),
            bound_hash("https://other.example", "session", &token)
        );
        let csrf = format!("ccs-csrf-v3\0{origin}\0self\0{token}");
        assert_eq!(
            csrf_token(origin, &token),
            format!("{:x}", sha2::Sha256::digest(csrf.as_bytes()))
        );
        assert_eq!(SESSION_COOKIE, "__Host-ccs_session");
    }

    #[test]
    fn team_destinations_never_use_the_historical_grant_fallback() {
        for key in ["studio", "ops", "owner", "team"] {
            assert_eq!(return_key(Some(key)), Some(key));
            assert!(editorial_key(key));
        }
        for key in ["self", "submit", "vote", "privacy"] {
            assert!(!editorial_key(key));
        }
        assert_eq!(return_key(Some("https://evil.example")), None);
    }
}
#[cfg(test)]
mod reimport_path_tests {
    use super::reimport_path;
    #[test]
    fn restricted_session_routes_do_not_cross_audiences() {
        let ok = |p| reimport_path(p, "/community-clips/session", "/community-clips/logout");
        assert!(ok("/community-clips/session"));
        assert!(ok("/community-clips/logout"));
        assert!(ok("/community-clips/self/privacy/api/status"));
        assert!(ok("/community-clips/self/privacy/api/commands"));
        assert!(ok("/community-clips/submit/api/config"));
        assert!(ok("/community-clips/submit/api/operations"));
        assert!(ok(
            "/community-clips/submit/api/operations/aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa/complete"
        ));
        for p in [
            "/community-clips/vote/api/ballots",
            "/community-clips/123/api/projects",
            "/community-clips/team/api/inbox",
            "/community-clips/self/api/grants",
            "/community-clips/submit/api/operations/00000000-0000-0000-0000-000000000000",
            "/community-clips/submit/api/operations/aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa/other",
        ] {
            assert!(!ok(p), "{p}");
        }
    }
}
async fn session(State(h): State<Host>, mut req: Request, next: Next) -> Response {
    req.extensions_mut().remove::<VerifiedSession>();
    req.extensions_mut().remove::<Actor>();
    req.extensions_mut().remove::<ReimportSession>();
    let Some(t) = cookie(req.headers(), h.session_cookie()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let row=sqlx::query_as::<_,(String,String,Option<Uuid>)>("SELECT discord_id,csrf_token,s.reimport_generation FROM community_clips.admin_sessions s WHERE guild_id=$1 AND session_hash=$2 AND expires_at>clock_timestamp() AND ((s.reimport_generation IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||s.discord_id))) OR (s.reimport_generation IS NOT NULL AND community_clips.reimport_current_generation(s.guild_id,'discord:'||s.discord_id)=s.reimport_generation AND NOT EXISTS(SELECT 1 FROM core.user_privacy u WHERE u.user_id::text=s.discord_id AND (u.opted_out OR u.deleted_at IS NOT NULL))))").bind(&h.runtime.guild).bind(bound_hash(&h.origin,"session",&t)).fetch_optional(&h.runtime.pool).await;
    let (id, stored_csrf, generation) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return unavailable(),
    };
    if let Some(generation) = generation {
        if h.editorial || !reimport_path(req.uri().path(), h.session_path(), h.logout_path()) {
            return fail();
        }
        req.extensions_mut().insert(ReimportSession(generation));
    }
    let csrf = csrf_token(&h.origin, &t);
    if stored_csrf != csrf_hash(&csrf) {
        return fail();
    }
    if !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) && (!exact_header(req.headers(), "origin", &h.origin)
        || !exact_header(req.headers(), "x-csrf-token", &csrf))
    {
        return fail();
    }
    let member = if h.editorial {
        match h
            .runtime
            .members
            .verified(&h.runtime.guild, &id, needs_live_member(&req))
            .await
        {
            Ok(m) => Some(m),
            Err(e::Error::Provider | e::Error::Storage | e::Error::Busy) => {
                tracing::warn!(
                    path = req.uri().path(),
                    method = %req.method(),
                    "CCS editorial request refused: membership check unavailable"
                );
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({ "error": "discord_unavailable" })),
                )
                    .into_response();
            }
            Err(_) => return fail(),
        }
    } else {
        None
    };
    let (Ok(guild_id), Ok(discord_id), Ok(actor_id)) = (
        Snowflake::try_from(h.runtime.guild.clone()),
        Snowflake::try_from(id.clone()),
        CreatorId::try_from(format!("discord:{id}")),
    ) else {
        return fail();
    };
    let roles = member
        .as_ref()
        .map(|m| m.roles.clone())
        .unwrap_or_default()
        .into_iter()
        .map(Snowflake::try_from)
        .collect::<Result<Vec<_>, _>>();
    let Ok(roles) = roles else { return fail() };
    let actor = Actor {
        guild_id,
        actor_id: actor_id.clone(),
        discord_user_id: Some(discord_id),
        creator_id: Some(actor_id),
        roles,
        member: member.is_some(),
        dashboard_read: member.as_ref().is_some_and(|m| m.dashboard_read),
        auto_eligible: false,
    };
    req.extensions_mut().insert(VerifiedSession {
        actor,
        csrf_token: csrf,
        expected_origin: h.origin,
    });
    match member {
        Some(m) => super::member_scope(h.runtime.guild.clone(), id, m, next.run(req)).await,
        None => next.run(req).await,
    }
}
#[derive(Clone, Copy)]
struct WritesOnGet;
async fn writes_on_get(mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(WritesOnGet);
    next.run(req).await
}
fn needs_live_member(req: &Request) -> bool {
    !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) || req.extensions().get::<WritesOnGet>().is_some()
}
async fn self_guard(mut req: Request, next: Next) -> Response {
    let Some(mut s) = req.extensions().get::<VerifiedSession>().cloned() else {
        return fail();
    };
    if s.actor.discord_user_id.is_none() {
        return fail();
    }
    if !matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        let csrf = req
            .headers()
            .get("X-CSRF-Token")
            .and_then(|v| v.to_str().ok());
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if s.csrf_token.is_empty()
            || csrf != Some(s.csrf_token.as_str())
            || origin != Some(s.expected_origin.as_str())
        {
            return fail();
        }
    }
    s.actor.member = false;
    s.actor.roles.clear();
    s.actor.dashboard_read = false;
    req.extensions_mut().insert(s);
    let mut r = next.run(req).await;
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}
fn self_static(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE,mime),(header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' https://cdn.discordapp.com; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),(header::X_CONTENT_TYPE_OPTIONS,"nosniff")],body).into_response()
}
async fn self_page() -> Response {
    self_static(
        "text/html; charset=utf-8",
        include_str!("../../../../../service/static/community-clips/self.html"),
    )
}
async fn self_css() -> Response {
    self_static(
        "text/css; charset=utf-8",
        include_str!("../../../../../service/static/community-clips/self.css"),
    )
}
async fn self_js() -> Response {
    self_static(
        "text/javascript; charset=utf-8",
        include_str!("../../../../../service/static/community-clips/self.mjs"),
    )
}
async fn self_status(State(h): State<Host>, Extension(s): Extension<VerifiedSession>) -> Response {
    let subjects = match delta_web_privacy_binding::PrivacyBinding(h.runtime.clone())
        .self_subjects(&s.actor)
        .await
    {
        Ok(subjects) => subjects,
        Err(a::contract::Error::Storage) => return unavailable(),
        Err(_) => return fail(),
    };
    match a::central::Central::new(h.runtime.pool.clone())
        .self_community_for(&s.actor, &subjects)
        .await
    {
        Ok(mut v) => {
            v["enabled"] = serde_json::json!(false);
            v["auto_eligible"] = serde_json::json!(false);
            Json(serde_json::json!({"data":v})).into_response()
        }
        Err(a::contract::Error::NotFound) => Json(serde_json::json!({"data":{
            "guild_id":h.runtime.guild,"name":h.runtime.guild,"enabled":false,"eligible":false,"auto_eligible":false,
            "terms":null,"grants":[],"usages":[]
        }}))
        .into_response(),
        Err(a::contract::Error::Storage) => unavailable(),
        Err(_) => fail(),
    }
}
async fn self_command(
    h: &Host,
    s: &VerifiedSession,
    key: &str,
    command: delta_web_control::PrivacyCommand,
) -> Result<serde_json::Value, a::contract::Error> {
    use delta_web_control::PrivacyControl as _;
    let operation = Uuid::parse_str(key).map_err(|_| a::contract::Error::Invalid)?;
    delta_web_privacy_binding::PrivacyBinding(h.runtime.clone())
        .command(&s.actor, operation, command, None)
        .await
}
#[derive(Deserialize)]
struct Withdraw {
    revision: u64,
    key: String,
}
async fn withdraw(
    State(h): State<Host>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<Withdraw>,
) -> Response {
    let command = delta_web_control::PrivacyCommand::Withdraw {
        clip_id: id,
        revision: v.revision,
    };
    match self_command(&h, &s, &v.key, command).await {
        Ok(result) => {
            Json(serde_json::json!({"data":{"revision":result["revision"]}})).into_response()
        }
        Err(a::contract::Error::Storage) => unavailable(),
        Err(_) => fail(),
    }
}
#[derive(Deserialize)]
struct Revoke {
    key: String,
}
async fn revoke(
    State(h): State<Host>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<Revoke>,
) -> Response {
    let command = delta_web_control::PrivacyCommand::Revoke { grant_id: id };
    match self_command(&h, &s, &v.key, command).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(a::contract::Error::Storage) => unavailable(),
        Err(_) => fail(),
    }
}
async fn csrf(
    State(h): State<Host>,
    Extension(s): Extension<VerifiedSession>,
    headers: HeaderMap,
) -> Response {
    let Some(t) = cookie(&headers, h.session_cookie()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let session_hash = bound_hash(&h.origin, "session", &t);
    match session_profile::session_body(
        &h.runtime.pool,
        &h.runtime.guild,
        &session_hash,
        &s.csrf_token,
    )
    .await
    {
        session_profile::Lookup::Found(body) => Json(body).into_response(),
        session_profile::Lookup::Missing => StatusCode::UNAUTHORIZED.into_response(),
        session_profile::Lookup::Unavailable => unavailable(),
    }
}
async fn logout(State(h): State<Host>, headers: HeaderMap) -> Response {
    if let Some(t) = cookie(&headers, h.session_cookie()) {
        if sqlx::query(
            "DELETE FROM community_clips.admin_sessions WHERE guild_id=$1 AND session_hash=$2",
        )
        .bind(&h.runtime.guild)
        .bind(bound_hash(&h.origin, "session", &t))
        .execute(&h.runtime.pool)
        .await
        .is_err()
        {
            return unavailable();
        }
    }
    issue(
        StatusCode::NO_CONTENT.into_response(),
        h.session_cookie(),
        "",
        0,
    )
}
type EditorialHost = (tokio::net::TcpListener, Router);
fn editorial_config(
    allow: &str,
    user_origin: &str,
    user_addr: SocketAddr,
) -> Result<Option<(String, SocketAddr)>, &'static str> {
    match (
        super::super::operating_value("COMMUNITY_CLIPS_ADMIN_ORIGIN"),
        super::super::operating_value("COMMUNITY_CLIPS_ADMIN_BIND"),
    ) {
        (None, None) => Ok(None),
        (Some(origin), Some(bind)) => {
            let addr: SocketAddr = bind
                .parse()
                .map_err(|_| "COMMUNITY_CLIPS_ADMIN_BIND is not a socket address")?;
            if !super::super::env_bool_default("COMMUNITY_CLIPS_EDITORIAL_HOST_APPROVED", false) {
                return Err("COMMUNITY_CLIPS_EDITORIAL_HOST_APPROVED is not set");
            }
            if !permitted_origin(&origin, allow, true) || origin != user_origin {
                return Err("COMMUNITY_CLIPS_ADMIN_ORIGIN is not the permitted user origin");
            }
            if !addr.ip().is_loopback() || addr == user_addr {
                return Err("COMMUNITY_CLIPS_ADMIN_BIND must be a separate loopback address");
            }
            Ok(Some((origin, addr)))
        }
        _ => {
            Err("COMMUNITY_CLIPS_ADMIN_ORIGIN and COMMUNITY_CLIPS_ADMIN_BIND must be set together")
        }
    }
}
async fn editorial_host(
    host: Host,
    addr: SocketAddr,
    submit: Option<Arc<dyn delta_web_submit::SubmissionPort>>,
    voter: Option<Arc<dyn a::store::delta_web_voting::VoterIdentity>>,
    publication: Option<Arc<dyn delta_web_control::PublicationControl>>,
) -> Result<EditorialHost, &'static str> {
    let media = if host.runtime.active() {
        let secret = super::super::operating_value("COMMUNITY_CLIPS_MEDIA_SIGNING_KEY")
            .ok_or("COMMUNITY_CLIPS_MEDIA_SIGNING_KEY missing")?;
        let max_zip = super::number("COMMUNITY_CLIPS_MAX_ZIP_BYTES")
            .ok_or("COMMUNITY_CLIPS_MAX_ZIP_BYTES missing")?;
        Some((
            Arc::new(
                e::export::Signer::new(secret.into_bytes())
                    .map_err(|_| "COMMUNITY_CLIPS_MEDIA_SIGNING_KEY invalid")?,
            ),
            max_zip,
        ))
    } else {
        None
    };
    let app = build_with_web(host, media, submit, voter, publication, None)
        .map_err(|_| "editorial router could not be built")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|_| "COMMUNITY_CLIPS_ADMIN_BIND could not be bound")?;
    Ok((listener, app))
}
pub async fn start(runtime: Runtime) -> Result<(), ()> {
    let allow = super::super::operating_value("COMMUNITY_CLIPS_ALLOWED_ORIGINS").ok_or(())?;
    if allow.split(',').any(|v| !canonical_origin(v.trim())) {
        return Err(());
    }
    let user_origin = super::super::operating_value("COMMUNITY_CLIPS_USER_ORIGIN").ok_or(())?;
    let user_addr: SocketAddr = super::super::operating_value("COMMUNITY_CLIPS_USER_BIND")
        .ok_or(())?
        .parse()
        .map_err(|_| ())?;
    if !permitted_origin(&user_origin, &allow, false) || !user_addr.ip().is_loopback() {
        return Err(());
    }
    let editorial = editorial_config(&allow, &user_origin, user_addr);
    let relay_base = super::super::operating_value("COMMUNITY_CLIPS_OAUTH_RELAY").ok_or(())?;
    let relay_addr: SocketAddr = relay_base
        .strip_prefix("http://")
        .ok_or(())?
        .parse()
        .map_err(|_| ())?;
    if !relay_addr.ip().is_loopback() {
        return Err(());
    }
    let relay_token = super::super::broker_token_chain().ok_or(())?;
    if relay_token.len() < 32 {
        return Err(());
    }
    let relay = dl_webcore::dashboard::DashboardClient::new(relay_base, Some(relay_token), None);
    let voter: Option<Arc<dyn a::store::delta_web_voting::VoterIdentity>> =
        a::delta_qa_runtime_keys::voters()
            .map(|keys| keys as Arc<dyn a::store::delta_web_voting::VoterIdentity>);
    let finalizer: Option<delta_web_submission_binding::Binding> =
        match delta_web_submission_binding::Binding::from_config(runtime.clone()) {
            Ok(binding) => binding,
            Err(_) => {
                tracing::warn!("CCS web submission unavailable; safety retained");
                None
            }
        };
    let submit: Option<Arc<dyn delta_web_submit::SubmissionPort>> = finalizer
        .clone()
        .map(|b| Arc::new(b) as Arc<dyn delta_web_submit::SubmissionPort>);
    let publication: Option<Arc<dyn delta_web_control::PublicationControl>> = Some(Arc::new(
        delta_web_publication_binding::PublicationBinding(runtime.clone()),
    ));
    let privacy: Option<Arc<dyn delta_web_control::PrivacyControl>> = Some(Arc::new(
        delta_web_privacy_binding::PrivacyBinding(runtime.clone()),
    ));
    let voting_host_ready = runtime.web_vote_ready.clone();
    let voter_available = voter.is_some();
    let oauth_key = oauth_key();
    let app = build_with_web(
        Host {
            runtime: runtime.clone(),
            relay: relay.clone(),
            origin: user_origin,
            editorial: false,
            oauth_key: oauth_key.clone(),
        },
        None,
        submit.clone(),
        voter.clone(),
        None,
        privacy,
    )?;
    let user_listener = tokio::net::TcpListener::bind(user_addr)
        .await
        .map_err(|_| ())?;
    let editorial_listener = match editorial {
        Ok(Some((origin, addr))) => {
            let host = Host {
                runtime: runtime.clone(),
                relay,
                origin,
                editorial: true,
                oauth_key: oauth_key.clone(),
            };
            match editorial_host(host, addr, submit, voter, publication).await {
                Ok(bound) => Some(bound),
                Err(reason) => {
                    tracing::error!(
                        reason,
                        "CCS editorial host not started; user host continues"
                    );
                    None
                }
            }
        }
        Ok(None) => None,
        Err(reason) => {
            tracing::error!(
                reason,
                "CCS editorial host misconfigured; user host continues"
            );
            None
        }
    };
    spawn_prune(&runtime);
    if let Some(b) = finalizer {
        b.spawn_finalizer();
    }
    voting_host_ready.store(voter_available, std::sync::atomic::Ordering::Release);
    tokio::spawn(async move {
        let result = axum::serve(user_listener, app).await;
        voting_host_ready.store(false, std::sync::atomic::Ordering::Release);
        if result.is_err() {
            tracing::warn!("CCS user host stopped");
        }
    });
    if let Some((listener, app)) = editorial_listener {
        tokio::spawn(async move {
            if axum::serve(listener, app).await.is_err() {
                tracing::warn!("CCS editorial host stopped");
            }
        });
    }
    Ok(())
}

pub(super) fn link_import_router(runtime: super::Runtime) -> axum::Router {
    match delta_web_submission_binding::Binding::from_config(runtime) {
        Ok(Some(binding)) => delta_web_submission_binding::link_import::router(binding),
        Ok(None) => axum::Router::new(),
        Err(_) => {
            tracing::warn!("CCS link import unavailable; safety retained");
            axum::Router::new()
        }
    }
}
#[path = "delta_web_control.rs"]
mod delta_web_control;
#[path = "delta_web_privacy_binding.rs"]
mod delta_web_privacy_binding;
#[path = "delta_web_publication_binding.rs"]
mod delta_web_publication_binding;
#[path = "delta_web_submission_binding.rs"]
mod delta_web_submission_binding;
#[path = "delta_web_submit.rs"]
pub(super) mod delta_web_submit;
#[path = "delta_web_vote_routes.rs"]
mod delta_web_vote_routes;
#[path = "navigation.rs"]
mod navigation;
#[path = "self_poster.rs"]
mod self_poster;
#[path = "session_profile.rs"]
mod session_profile;

fn build_with_web(
    h: Host,
    media: Option<(Arc<e::export::Signer>, u64)>,
    submit: Option<Arc<dyn delta_web_submit::SubmissionPort>>,
    voter: Option<Arc<dyn a::store::delta_web_voting::VoterIdentity>>,
    publication: Option<Arc<dyn delta_web_control::PublicationControl>>,
    privacy: Option<Arc<dyn delta_web_control::PrivacyControl>>,
) -> Result<Router, ()> {
    let runtime = h.runtime.clone();
    let mut common = Router::new()
        .route(h.session_path(), get(csrf))
        .route(h.logout_path(), post(logout));
    if !h.editorial {
        common = common
            .route("/community-clips/self/", get(self_page))
            .route("/community-clips/self/self.mjs", get(self_js))
            .route("/community-clips/self/self.css", get(self_css))
            .route("/community-clips/self/status", get(self_status))
            .route("/community-clips/self/withdraw/{id}", post(withdraw))
            .route("/community-clips/self/revoke/{id}", post(revoke))
            .route(
                "/community-clips/self/poster/{id}",
                get(self_poster::poster),
            );
    }
    let mut protected = common
        .with_state(h.clone())
        .layer(middleware::from_fn(self_guard));
    if h.editorial && runtime.active() {
        if let Some(binding) = submit.as_ref() {
            protected = protected.merge(binding.reviewer_router());
        }
    }
    if !h.editorial {
        protected = protected
            .merge(delta_web_control::self_router(runtime.clone(), privacy))
            .merge(delta_web_submit::router(runtime.clone(), submit))
            .merge(delta_web_vote_routes::self_router(
                runtime.clone(),
                voter.clone(),
            ));
    }
    if h.editorial {
        protected = protected
            .merge(delta_web_control::editorial_router(
                runtime.clone(),
                publication,
            ))
            .merge(delta_web_vote_routes::editorial_router(
                runtime.clone(),
                voter,
            ))
            .merge(super::owner::publication_operator_router(runtime.clone()))
            .merge(super::team::router(runtime.clone()))
            .merge(super::owner::safety_router(runtime.clone()));
    }
    if h.editorial && runtime.active() {
        let (signer, max_zip) = media.ok_or(())?;
        let api = e::api::MediaApi {
            worker: runtime.worker.clone(),
            gate: runtime.authority.clone(),
            authority: runtime.authority.clone(),
            central: runtime.central.clone(),
            signer,
            max_zip_bytes: max_zip,
        };
        protected = protected
            .merge(super::d_media_wiring::routes(
                runtime.pool.clone(),
                true,
                api,
            ))
            .merge(super::review::router(runtime.clone()))
            .merge(super::owner::router(runtime.clone()))
            .merge(super::youtube_connect::router(runtime.clone()));
    }
    let entry = if h.editorial {
        Router::new()
    } else {
        Router::new()
            .route(h.login_path(), get(login))
            .route(h.callback_path(), get(complete))
    };
    let mut open = entry.with_state(h.clone());
    if h.editorial && runtime.active() {
        open = open.merge(super::youtube_connect::redirect_refusals(
            &runtime,
            super::youtube_connect::callback_router(runtime.clone())
                .layer(middleware::from_fn_with_state(h.clone(), session))
                .layer(middleware::from_fn(writes_on_get)),
        ));
    }
    Ok(open
        .merge(protected.layer(middleware::from_fn_with_state(h.clone(), session)))
        .layer(middleware::from_fn_with_state(
            h.site(),
            navigation::navigate,
        ))
        .layer(middleware::from_fn_with_state(h, host_guard)))
}
#[cfg(test)]
mod youtube_callback_router_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tower::ServiceExt;

    const ORIGIN: &str = "https://deutsche-deadlock-community.de";
    const CALLBACK: &str = "/community-clips/owner/youtube/callback?state=x&code=y";

    async fn app(pool: sqlx::PgPool, root: &std::path::Path) -> (Router, Host) {
        let runtime = Runtime::for_router_test(pool, "123", root).unwrap();
        let host = Host {
            runtime,
            relay: dl_webcore::dashboard::DashboardClient::new(ORIGIN.to_owned(), None, None),
            origin: ORIGIN.to_owned(),
            editorial: true,
            oauth_key: oauth_key(),
        };
        let signer = Arc::new(e::export::Signer::new(vec![7u8; 32]).unwrap());
        let router =
            build_with_web(host.clone(), Some((signer, 1024)), None, None, None, None).unwrap();
        (router, host)
    }
    async fn get(router: Router, cookie: Option<String>) -> Response {
        let mut req = axum::http::Request::get(CALLBACK)
            .header(header::HOST, "deutsche-deadlock-community.de")
            .header(header::ACCEPT, "text/html");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        router
            .oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap()
    }
    fn assert_login_redirect(r: &Response) {
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let h = r.headers();
        assert_eq!(h[header::LOCATION], "/community-clips/login?next=ops");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert!(h[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn callback_without_or_with_expired_session_redirects_to_login() {
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool().clone();
        let root = std::env::temp_dir().join(format!("ccs-yt-{}", Uuid::new_v4()));
        let (router, host) = app(pool.clone(), &root).await;
        assert_login_redirect(&get(router.clone(), None).await);
        sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42') ON CONFLICT DO NOTHING")
            .execute(&pool)
            .await
            .unwrap();
        let token = "ab".repeat(32);
        sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,expires_at) VALUES('123',$1,'42',$2,clock_timestamp()-interval '1 minute')")
            .bind(bound_hash(&host.origin, "session", &token))
            .bind(csrf_hash(&csrf_token(&host.origin, &token)))
            .execute(&pool)
            .await
            .unwrap();
        let cookie = format!("{}={token}", host.session_cookie());
        assert_login_redirect(&get(router, Some(cookie)).await);
        let _ = std::fs::remove_dir_all(root);
    }
}
#[cfg(test)]
mod live_member_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tower::ServiceExt;

    async fn probe(router: Router, method: axum::http::Method) -> String {
        let r = router
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri("/x")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        r.headers()["x-live"].to_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn get_routes_that_write_and_all_mutations_need_a_live_member() {
        let plain = Router::new().route(
            "/x",
            axum::routing::any(|req: Request| async move {
                [("x-live", needs_live_member(&req).to_string())]
            }),
        );
        let marked = plain.clone().layer(middleware::from_fn(writes_on_get));
        assert_eq!(probe(plain.clone(), axum::http::Method::GET).await, "false");
        assert_eq!(
            probe(plain.clone(), axum::http::Method::HEAD).await,
            "false"
        );
        assert_eq!(probe(plain, axum::http::Method::POST).await, "true");
        assert_eq!(probe(marked.clone(), axum::http::Method::GET).await, "true");
        assert_eq!(probe(marked, axum::http::Method::POST).await, "true");
    }
}
#[cfg(test)]
mod historical_grant_tests {
    #![allow(clippy::unwrap_used)]
    use super::{a, e, historical_grant};
    use a::{
        central::Central,
        contract::{CreatorId, GrantCommand, Mode, Snowflake},
        rights::{attestation::RightsAttestation, Actor},
    };
    use sqlx::PgPool;

    async fn setup(pool: &PgPool) {
        let _ = a::rights::evidence::initialize(
            &format!("1;1:{}", "31".repeat(32)),
            &format!("1;1:{}", "42".repeat(32)),
        );
        sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42')",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO community_clips.license_versions VALUES('123','fixture-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),now())").execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id='123' AND version='fixture-v1'").execute(pool).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture-v1' WHERE guild_id='123'").execute(pool).await.unwrap();
        sqlx::query("SELECT community_clips.observe_eligibility('123','twitch:9876',true,clock_timestamp())").execute(pool).await.unwrap();
    }

    async fn twitch_grant(pool: &PgPool) {
        let actor = Actor {
            guild_id: Snowflake::try_from("123".to_owned()).unwrap(),
            actor_id: CreatorId::try_from("twitch:9876".to_owned()).unwrap(),
            discord_user_id: None,
            creator_id: Some(CreatorId::try_from("twitch:9876".to_owned()).unwrap()),
            roles: vec![],
            member: true,
            dashboard_read: true,
            auto_eligible: true,
        };
        let wording_hash: String = sqlx::query_scalar("SELECT encode(wording_hash,'hex') FROM community_clips.license_versions WHERE guild_id='123' AND version='fixture-v1'").fetch_one(pool).await.unwrap();
        let attestation = RightsAttestation {
            license_version: "fixture-v1".into(),
            policy_revision: 1,
            wording_hash,
            adult_confirmed: true,
            rights_confirmed: true,
            third_party_cleared: true,
            music_cleared: true,
            scope_confirmed: true,
        };
        let cmd = GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        };
        Central::new(pool.clone())
            .grant_attested(&actor, cmd, "historical-twitch-grant", &attestation)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn twitch_keyed_grant_admits_only_its_verified_discord_link() {
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        setup(pool).await;
        twitch_grant(pool).await;
        sqlx::query("INSERT INTO core.discord_platform_connections(discord_id,platform,platform_user_id,platform_login,verified) VALUES(501,'twitch','9876','linked',false)").execute(pool).await.unwrap();
        assert!(!historical_grant(pool, "123", "501").await.unwrap());
        sqlx::query(
            "UPDATE core.discord_platform_connections SET verified=true WHERE discord_id=501",
        )
        .execute(pool)
        .await
        .unwrap();
        assert!(historical_grant(pool, "123", "501").await.unwrap());
        assert!(!historical_grant(pool, "123", "503").await.unwrap());
        assert!(!historical_grant(pool, "456", "501").await.unwrap());
    }

    fn session(guild: &str, discord: &str) -> Actor {
        let id = CreatorId::try_from(format!("discord:{discord}")).unwrap();
        Actor {
            guild_id: Snowflake::try_from(guild.to_owned()).unwrap(),
            actor_id: id.clone(),
            discord_user_id: Some(Snowflake::try_from(discord.to_owned()).unwrap()),
            creator_id: Some(id),
            roles: vec![],
            member: false,
            dashboard_read: false,
            auto_eligible: false,
        }
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn self_page_and_revoke_reach_twitch_grants_of_the_verified_link_only() {
        use super::delta_web_control::{PrivacyCommand, PrivacyControl as _};
        use super::delta_web_privacy_binding::PrivacyBinding;
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        setup(pool).await;
        twitch_grant(pool).await;
        let grant: uuid::Uuid = sqlx::query_scalar("SELECT grant_id FROM community_clips.effective_grants WHERE guild_id='123' AND creator_id='twitch:9876'").fetch_one(pool).await.unwrap();
        sqlx::query("INSERT INTO core.discord_platform_connections(discord_id,platform,platform_user_id,platform_login,verified) VALUES(501,'twitch','9876','linked',false)").execute(pool).await.unwrap();
        let root = std::env::temp_dir().join(format!("ccs-self-{}", uuid::Uuid::new_v4()));
        let binding =
            PrivacyBinding(super::Runtime::for_router_test(pool.clone(), "123", &root).unwrap());
        let central = Central::new(pool.clone());
        let member = session("123", "501");
        let revoke = || PrivacyCommand::Revoke { grant_id: grant };
        let unverified = binding.self_subjects(&member).await.unwrap();
        assert_eq!(unverified, vec!["discord:501".to_owned()]);
        assert!(matches!(
            central.self_community_for(&member, &unverified).await,
            Err(a::contract::Error::NotFound)
        ));
        let key = uuid::Uuid::new_v4();
        assert!(binding.command(&member, key, revoke(), None).await.is_err());
        sqlx::query(
            "UPDATE core.discord_platform_connections SET verified=true WHERE discord_id=501",
        )
        .execute(pool)
        .await
        .unwrap();
        let subjects = binding.self_subjects(&member).await.unwrap();
        assert_eq!(
            subjects,
            vec!["discord:501".to_owned(), "twitch:9876".to_owned()]
        );
        assert!(matches!(
            central.self_community(&member).await,
            Err(a::contract::Error::NotFound)
        ));
        let page = central
            .self_community_for(&member, &subjects)
            .await
            .unwrap();
        assert_eq!(page["eligible"], serde_json::json!(true));
        assert_eq!(page["grants"].as_array().unwrap().len(), 1);
        assert_eq!(page["grants"][0]["creator_id"], "twitch:9876");
        assert!(matches!(
            central.self_community_for(&member, &subjects[1..]).await,
            Err(a::contract::Error::Forbidden)
        ));
        let stranger = session("123", "503");
        let alone = binding.self_subjects(&stranger).await.unwrap();
        assert!(matches!(
            central.self_community_for(&stranger, &alone).await,
            Err(a::contract::Error::NotFound)
        ));
        assert!(binding
            .command(&stranger, key, revoke(), None)
            .await
            .is_err());
        assert!(binding.self_subjects(&session("456", "501")).await.is_err());
        binding.command(&member, key, revoke(), None).await.unwrap();
        binding.command(&member, key, revoke(), None).await.unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
        assert_eq!(status, "revoked");
        let _ = std::fs::remove_dir_all(root);
    }

    struct CleanScan;
    impl e::scan::Scanner for CleanScan {
        fn scan(&self, _: &std::path::Path, _: u64) -> e::scan::Verdict {
            e::scan::Verdict::Clean
        }
        fn available(&self) -> bool {
            true
        }
    }
    struct Permit;
    impl e::Gate for Permit {
        fn allowed(&self, _: &e::Check<'_>) -> e::Result<()> {
            Ok(())
        }
        fn recheck(&self, _: &e::Check<'_>) -> e::Result<()> {
            Ok(())
        }
    }
    fn stored_original(root: &std::path::Path) -> (e::store::Store, uuid::Uuid) {
        use std::io::Write as _;
        let video = root.join("fixture.mp4");
        assert!(std::process::Command::new("/usr/bin/ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=1280x720:rate=10:color=blue",
                "-t",
                "0.3",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-y"
            ])
            .arg(&video)
            .status()
            .unwrap()
            .success());
        let bytes = std::fs::read(&video).unwrap();
        let store = e::store::Store::new(root.join("media"), 10_000_000, 50_000_000)
            .unwrap()
            .with_scanner(std::sync::Arc::new(CleanScan));
        let mut q = store.quarantine().unwrap();
        q.write_all(&bytes).unwrap();
        let principal = e::Principal {
            guild_id: "123".into(),
            actor_id: "discord:501".into(),
        };
        let asset = store
            .finish_import(
                &principal,
                uuid::Uuid::new_v4(),
                &e::sha256(&bytes),
                q.path(),
                &e::probe::Sandbox {
                    timeout_seconds: 20,
                },
                None,
                &Permit,
                None,
            )
            .unwrap();
        (store, asset.asset_ref)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn poster_is_offered_and_gated_for_the_linked_owner_only() {
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        setup(pool).await;
        twitch_grant(pool).await;
        let grant: uuid::Uuid = sqlx::query_scalar("SELECT grant_id FROM community_clips.effective_grants WHERE guild_id='123' AND creator_id='twitch:9876'").fetch_one(pool).await.unwrap();
        sqlx::query("INSERT INTO core.discord_platform_connections(discord_id,platform,platform_user_id,platform_login,verified) VALUES(501,'twitch','9876','linked',true)").execute(pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (store, asset) = stored_original(dir.path());
        let clip = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,created_at,title,game_id,width,height,blob_ref) VALUES('123','twitch','poster-src','123',now(),'fixture','2132205352',1920,1080,$1)").bind(asset.to_string()).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','poster-src',$2,'{}','active','inbox','ready')").bind(clip).bind(grant).execute(pool).await.unwrap();
        let owner = vec!["discord:501".to_owned(), "twitch:9876".to_owned()];
        let page = Central::new(pool.clone())
            .self_community_for(&session("123", "501"), &owner)
            .await
            .unwrap();
        assert_eq!(page["usages"][0]["poster"], serde_json::json!(true));
        assert_eq!(
            super::self_poster::clip_asset(pool, "123", clip)
                .await
                .unwrap(),
            Some(asset)
        );
        use super::self_poster::owned_clip;
        let owned = |guild: &'static str, actor: &'static str, asset: uuid::Uuid| async move {
            let fenced = owned_clip(pool, guild, actor, clip, asset, true).await?;
            let snapshot = owned_clip(pool, guild, actor, clip, asset, false).await?;
            assert_eq!(fenced, snapshot);
            Ok::<bool, sqlx::Error>(fenced)
        };
        assert!(owned("123", "discord:501", asset).await.unwrap());
        assert!(!owned("123", "discord:502", asset).await.unwrap());
        assert!(!owned("123", "twitch:9876", asset).await.unwrap());
        assert!(!owned("123", "discord:501", uuid::Uuid::new_v4())
            .await
            .unwrap());
        assert!(!owned("456", "discord:501", asset).await.unwrap());
        let cut = |actor: &str| {
            super::self_poster::cut(
                super::self_poster::Cut {
                    pool: pool.clone(),
                    store: store.clone(),
                    sandbox: e::probe::Sandbox {
                        timeout_seconds: 20,
                    },
                    guild: "123".to_owned(),
                    actor: actor.to_owned(),
                },
                clip,
            )
        };
        use super::self_poster::Poster;
        assert!(matches!(cut("discord:502").await, Poster::Missing));
        assert!(
            matches!(cut("discord:501").await, Poster::Jpeg(j) if j.starts_with(&[0xFF, 0xD8, 0xFF]))
        );
        assert!(matches!(cut("discord:501").await, Poster::Jpeg(_)));
        assert!(matches!(cut("discord:503").await, Poster::Missing));
        let fence = |blocked: bool| {
            sqlx::query(
                "UPDATE community_clips.privacy_restore_fence SET blocked=$1 WHERE singleton",
            )
            .bind(blocked)
            .execute(pool)
        };
        fence(true).await.unwrap();
        assert!(!owned("123", "discord:501", asset).await.unwrap());
        assert!(matches!(cut("discord:501").await, Poster::Missing));
        fence(false).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
            .execute(pool)
            .await
            .unwrap();
        assert!(matches!(cut("discord:501").await, Poster::Missing));
        sqlx::query("UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id='123'")
            .execute(pool)
            .await
            .unwrap();
        assert!(matches!(cut("discord:501").await, Poster::Jpeg(_)));
        sqlx::query(
            "UPDATE core.discord_platform_connections SET verified=false WHERE discord_id=501",
        )
        .execute(pool)
        .await
        .unwrap();
        assert!(matches!(cut("discord:501").await, Poster::Missing));
        sqlx::query(
            "UPDATE core.discord_platform_connections SET verified=true WHERE discord_id=501",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO community_clips.media_retired(guild_id,asset_ref) VALUES('123',$1)",
        )
        .bind(asset.to_string())
        .execute(pool)
        .await
        .unwrap();
        assert!(!owned("123", "discord:501", asset).await.unwrap());
        assert!(matches!(cut("discord:501").await, Poster::Missing));
        let page = Central::new(pool.clone())
            .self_community_for(&session("123", "501"), &owner)
            .await
            .unwrap();
        assert_eq!(page["usages"][0]["poster"], serde_json::json!(false));
    }
}
#[cfg(test)]
mod cache_header_tests {
    use super::{a, no_store};
    use axum::{
        http::{header, HeaderValue},
        response::{IntoResponse, Response},
    };

    fn cache_control(r: &Response) -> Option<&HeaderValue> {
        r.headers().get(header::CACHE_CONTROL)
    }

    #[test]
    fn host_guard_keeps_versioned_asset_caching_and_forces_no_store_elsewhere() {
        let mut marked = (
            [(
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable",
            )],
            "x",
        )
            .into_response();
        marked.extensions_mut().insert(a::dashboard::CacheableAsset);
        let marked = no_store(marked);
        assert_eq!(
            cache_control(&marked).and_then(|v| v.to_str().ok()),
            Some("private, max-age=31536000, immutable")
        );
        assert!(marked.headers().get(header::SET_COOKIE).is_none());
        let plain = no_store(
            (
                [(
                    header::CACHE_CONTROL,
                    "private, max-age=31536000, immutable",
                )],
                "x",
            )
                .into_response(),
        );
        assert_eq!(
            cache_control(&plain).and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }
}
