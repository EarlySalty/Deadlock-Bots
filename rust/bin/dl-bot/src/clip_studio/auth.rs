use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::header::{COOKIE, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use dl_clip_studio::model::{Action, Role, Settings};
use dl_discord::member_chunks::Membership;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

use super::{Fail, Studio};

pub const COOKIE_NAME: &str = "ddc_session";
pub const ISSUER: &str = "ddc-auth";
pub const AUDIENCE: &str = "ddc-web";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JwtError {
    Malformed,
    Algorithm,
    Signature,
    Issuer,
    Audience,
    Expired,
    NotYetValid,
    Kind,
    Subject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub user_id: u64,
    pub display_name: Option<String>,
}

impl Session {
    pub fn name(&self) -> String {
        self.display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Community-Mitglied".to_string())
    }
}

fn decode_json(part: &str) -> Result<Value, JwtError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(part)
        .map_err(|_| JwtError::Malformed)?;
    serde_json::from_slice(&bytes).map_err(|_| JwtError::Malformed)
}

fn audience_matches(aud: Option<&Value>) -> bool {
    match aud {
        Some(Value::String(value)) => value == AUDIENCE,
        Some(Value::Array(values)) => values.iter().any(|value| value == AUDIENCE),
        _ => false,
    }
}

fn check_signature(signed: &str, signature: &str, secret: &[u8]) -> Result<(), JwtError> {
    if signature.is_empty() {
        return Err(JwtError::Malformed);
    }
    let signature = URL_SAFE_NO_PAD
        .decode(signature)
        .map_err(|_| JwtError::Malformed)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| JwtError::Signature)?;
    mac.update(signed.as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| JwtError::Signature)
}

fn check_claims(claims: &Value, now: i64) -> Result<Session, JwtError> {
    if claims.get("kind").is_some_and(|kind| !kind.is_null()) {
        return Err(JwtError::Kind);
    }
    if claims.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err(JwtError::Issuer);
    }
    if !audience_matches(claims.get("aud")) {
        return Err(JwtError::Audience);
    }
    match claims.get("exp").and_then(Value::as_i64) {
        Some(exp) if exp > now => {}
        _ => return Err(JwtError::Expired),
    }
    if claims
        .get("nbf")
        .and_then(Value::as_i64)
        .is_some_and(|nbf| nbf > now)
    {
        return Err(JwtError::NotYetValid);
    }
    let user_id = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|sub| !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|sub| sub.parse::<u64>().ok())
        .filter(|id| *id > 0)
        .ok_or(JwtError::Subject)?;
    let display_name = claims
        .get("display_name")
        .or_else(|| claims.get("username"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(64).collect());
    Ok(Session {
        user_id,
        display_name,
    })
}

pub fn verify(token: &str, secret: &[u8], now: i64) -> Result<Session, JwtError> {
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(JwtError::Malformed);
    };
    let header_json = decode_json(header)?;
    if header_json.get("alg").and_then(Value::as_str) != Some("HS256") {
        return Err(JwtError::Algorithm);
    }
    let signed_len = header.len() + 1 + payload.len();
    check_signature(&token[..signed_len], signature, secret)?;
    check_claims(&decode_json(payload)?, now)
}

pub fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value)
}

#[derive(Debug, Clone)]
pub struct Viewer {
    pub session: Session,
    pub role: Role,
}

impl Viewer {
    pub fn can(&self, action: Action) -> bool {
        self.role.can(action)
    }

    pub fn discord_id(&self) -> i64 {
        i64::try_from(self.session.user_id).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub enum Access {
    Anonymous,
    Outsider(Session),
    Unknown(Session),
    Member(Viewer),
}

impl Access {
    pub fn viewer(&self) -> Option<&Viewer> {
        match self {
            Self::Member(viewer) => Some(viewer),
            _ => None,
        }
    }

    pub fn session(&self) -> Option<&Session> {
        match self {
            Self::Anonymous => None,
            Self::Outsider(session) | Self::Unknown(session) => Some(session),
            Self::Member(viewer) => Some(&viewer.session),
        }
    }

    pub fn require(&self, action: Action) -> Result<&Viewer, Fail> {
        match self {
            Self::Anonymous => Err(Fail::new(
                StatusCode::UNAUTHORIZED,
                "Bitte zuerst mit Discord anmelden.",
            )),
            Self::Outsider(_) => Err(Fail::new(
                StatusCode::FORBIDDEN,
                "Nur Mitglieder der Deutschen Deadlock Community können das nutzen.",
            )),
            Self::Unknown(_) => Err(Fail::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Deine Mitgliedschaft lässt sich gerade nicht prüfen. Bitte gleich erneut versuchen.",
            )),
            Self::Member(viewer) if viewer.can(action) => Ok(viewer),
            Self::Member(_) => Err(Fail::forbidden()),
        }
    }
}

pub fn access_for(session: Session, membership: Membership, settings: &Settings) -> Access {
    match membership {
        Membership::Member { roles, owner_id } => {
            let role = Role::resolve(session.user_id, owner_id, &roles, settings);
            Access::Member(Viewer { session, role })
        }
        Membership::NotMember => Access::Outsider(session),
        Membership::Unknown => Access::Unknown(session),
    }
}

pub async fn resolve(studio: &Studio, headers: &HeaderMap) -> Access {
    let (Some(secret), Some(token)) = (studio.session_secret.as_deref(), session_cookie(headers))
    else {
        return Access::Anonymous;
    };
    let session = match verify(token, secret, chrono::Utc::now().timestamp()) {
        Ok(session) => session,
        Err(error) => {
            tracing::debug!(?error, "Clip Studio: Session abgelehnt");
            return Access::Anonymous;
        }
    };
    let membership = studio
        .adapter
        .membership(studio.cfg.guild_id, session.user_id)
        .await;
    access_for(session, membership, &studio.settings())
}

pub fn check_origin(headers: &HeaderMap, expected: &str) -> Result<(), Fail> {
    match headers.get(ORIGIN).and_then(|value| value.to_str().ok()) {
        Some(origin) if origin == expected => Ok(()),
        _ => Err(Fail::new(
            StatusCode::FORBIDDEN,
            "Anfrage abgelehnt: falscher Ursprung.",
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bucket {
    Write,
    Chunk,
    Submit,
}

impl Bucket {
    fn limit(self) -> (u32, Duration) {
        match self {
            Self::Write => (60, Duration::from_secs(60)),
            Self::Chunk => (1200, Duration::from_secs(60)),
            Self::Submit => (20, Duration::from_secs(3600)),
        }
    }
}

#[derive(Default)]
pub struct Limiter {
    windows: Mutex<HashMap<(u64, Bucket), (Instant, u32)>>,
}

impl Limiter {
    pub fn hit(&self, user_id: u64, bucket: Bucket) -> Result<(), Fail> {
        let (max, window) = bucket.limit();
        let now = Instant::now();
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if windows.len() > 10_000 {
            windows.retain(|(_, kind), (start, _)| now.duration_since(*start) < kind.limit().1);
        }
        let entry = windows.entry((user_id, bucket)).or_insert((now, 0));
        if now.duration_since(entry.0) >= window {
            *entry = (now, 0);
        }
        if entry.1 >= max {
            return Err(Fail::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Zu viele Anfragen. Bitte kurz warten und erneut versuchen.",
            ));
        }
        entry.1 += 1;
        Ok(())
    }
}

pub fn guard_write(
    studio: &Studio,
    headers: &HeaderMap,
    access: &Access,
    action: Action,
    bucket: Bucket,
) -> Result<Viewer, Fail> {
    check_origin(headers, &studio.cfg.public_origin)?;
    let viewer = access.require(action)?.clone();
    studio.limiter.hit(viewer.session.user_id, bucket)?;
    Ok(viewer)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    const SECRET: &[u8] = b"test-secret";
    const NOW: i64 = 1_800_000_000;

    fn encode(header: &Value, claims: &Value, secret: &[u8]) -> String {
        let head = URL_SAFE_NO_PAD.encode(header.to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signed = format!("{head}.{body}");
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac key");
        mac.update(signed.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        format!("{signed}.{signature}")
    }

    #[cfg(feature = "ccs-preview")]
    pub fn cookie_for(user_id: u64, secret: &[u8]) -> String {
        let claims = json!({
            "sub": user_id.to_string(),
            "iss": ISSUER,
            "aud": AUDIENCE,
            "exp": chrono::Utc::now().timestamp() + 600,
        });
        let token = encode(&json!({"alg": "HS256", "typ": "JWT"}), &claims, secret);
        format!("{COOKIE_NAME}={token}")
    }

    fn claims() -> Value {
        json!({
            "sub": "123456789012345678",
            "display_name": "Nani",
            "iss": ISSUER,
            "aud": AUDIENCE,
            "iat": NOW - 10,
            "exp": NOW + 600,
        })
    }

    fn token_with(change: impl FnOnce(&mut Value)) -> String {
        let mut value = claims();
        change(&mut value);
        encode(&json!({"alg": "HS256", "typ": "JWT"}), &value, SECRET)
    }

    #[test]
    fn accepts_valid_session() {
        let session = verify(&token_with(|_| {}), SECRET, NOW).expect("valid token");
        assert_eq!(session.user_id, 123_456_789_012_345_678);
        assert_eq!(session.display_name.as_deref(), Some("Nani"));
    }

    #[test]
    fn accepts_website_session_shape() {
        let token = token_with(|c| {
            c["username"] = json!("nani");
            c["avatar_url"] = Value::Null;
            c["role"] = json!("user");
            c["kind"] = Value::Null;
            c["state_id"] = Value::Null;
            c["next"] = Value::Null;
        });
        let session = verify(&token, SECRET, NOW).expect("website session");
        assert_eq!(session.user_id, 123_456_789_012_345_678);
    }

    #[test]
    fn accepts_audience_array() {
        let token = token_with(|c| c["aud"] = json!(["other", AUDIENCE]));
        assert!(verify(&token, SECRET, NOW).is_ok());
    }

    #[test]
    fn rejects_every_strict_violation() {
        let cases: Vec<(String, JwtError)> = vec![
            (token_with(|c| c["iss"] = json!("other")), JwtError::Issuer),
            (
                token_with(|c| c["aud"] = json!("other")),
                JwtError::Audience,
            ),
            (
                token_with(|c| {
                    if let Some(map) = c.as_object_mut() {
                        map.remove("aud");
                    }
                }),
                JwtError::Audience,
            ),
            (token_with(|c| c["exp"] = json!(NOW)), JwtError::Expired),
            (
                token_with(|c| c["nbf"] = json!(NOW + 60)),
                JwtError::NotYetValid,
            ),
            (
                token_with(|c| c["kind"] = json!("pre_auth")),
                JwtError::Kind,
            ),
            (token_with(|c| c["sub"] = json!("abc")), JwtError::Subject),
            (token_with(|c| c["sub"] = json!(12345)), JwtError::Subject),
            (token_with(|c| c["sub"] = json!("0")), JwtError::Subject),
            (token_with(|c| c["sub"] = json!("-5")), JwtError::Subject),
        ];
        for (token, expected) in cases {
            assert_eq!(verify(&token, SECRET, NOW), Err(expected));
        }
    }

    #[test]
    fn rejects_foreign_signature_and_algorithms() {
        let foreign = encode(&json!({"alg": "HS256"}), &claims(), b"other-secret");
        assert_eq!(verify(&foreign, SECRET, NOW), Err(JwtError::Signature));
        let none = encode(&json!({"alg": "none"}), &claims(), SECRET);
        assert_eq!(verify(&none, SECRET, NOW), Err(JwtError::Algorithm));
        let hs512 = encode(&json!({"alg": "HS512"}), &claims(), SECRET);
        assert_eq!(verify(&hs512, SECRET, NOW), Err(JwtError::Algorithm));
        let unsigned = token_with(|_| {});
        let stripped = unsigned
            .rsplit_once('.')
            .map(|(head, _)| format!("{head}."));
        assert_eq!(
            verify(&stripped.unwrap_or_default(), SECRET, NOW),
            Err(JwtError::Malformed)
        );
        assert_eq!(verify("a.b", SECRET, NOW), Err(JwtError::Malformed));
        assert_eq!(
            verify(&format!("{unsigned}.extra"), SECRET, NOW),
            Err(JwtError::Malformed)
        );
    }

    #[test]
    fn reads_session_cookie_exactly() {
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            "x_ddc_session=bad; ddc_session=good; other=1"
                .parse()
                .expect("header"),
        );
        assert_eq!(session_cookie(&headers), Some("good"));
    }

    fn settings() -> Settings {
        Settings {
            guild_id: 1,
            cutter_role_id: Some(10),
            mod_role_id: Some(20),
            submit_channel_id: None,
            announce_channel_id: None,
            team_channel_id: None,
            community_name: None,
            pitch: None,
            invite_url: None,
            hashtags: Vec::new(),
            license_version: None,
            license_text: None,
            license_checkbox: None,
            enabled: true,
            revision: 1,
        }
    }

    fn session(user_id: u64) -> Session {
        Session {
            user_id,
            display_name: None,
        }
    }

    fn role_of(user_id: u64, roles: Vec<u64>) -> Option<Role> {
        let membership = Membership::Member {
            roles,
            owner_id: 99,
        };
        access_for(session(user_id), membership, &settings())
            .viewer()
            .map(|viewer| viewer.role)
    }

    #[test]
    fn resolves_roles_from_membership() {
        assert_eq!(role_of(99, vec![]), Some(Role::Owner));
        assert_eq!(role_of(5, vec![10, 20]), Some(Role::Cutter));
        assert_eq!(role_of(5, vec![20]), Some(Role::Mod));
        assert_eq!(role_of(5, vec![30]), Some(Role::Member));
    }

    #[test]
    fn non_members_and_unknown_never_act() {
        let all = [
            Action::Submit,
            Action::Vote,
            Action::ViewPool,
            Action::Moderate,
            Action::BuildProject,
            Action::Export,
            Action::Publish,
            Action::Configure,
        ];
        for membership in [Membership::NotMember, Membership::Unknown] {
            let access = access_for(session(5), membership, &settings());
            for action in all {
                assert!(access.require(action).is_err());
            }
        }
        for action in all {
            assert!(Access::Anonymous.require(action).is_err());
        }
    }

    #[test]
    fn role_matrix_matches_decisions() {
        use Action::*;
        let expect = [
            (
                Role::Owner,
                [true, true, true, true, true, true, true, true],
            ),
            (
                Role::Cutter,
                [true, true, true, true, true, true, true, false],
            ),
            (
                Role::Mod,
                [true, true, true, true, false, false, false, false],
            ),
            (
                Role::Member,
                [true, true, false, false, false, false, false, false],
            ),
        ];
        let actions = [
            Submit,
            Vote,
            ViewPool,
            Moderate,
            BuildProject,
            Export,
            Publish,
            Configure,
        ];
        for (role, allowed) in expect {
            for (action, ok) in actions.iter().zip(allowed) {
                assert_eq!(role.can(*action), ok, "{role:?} {action:?}");
            }
        }
    }

    #[test]
    fn origin_must_match_exactly() {
        let mut headers = HeaderMap::new();
        let origin = "https://deutsche-deadlock-community.de";
        assert!(check_origin(&headers, origin).is_err());
        headers.insert(
            ORIGIN,
            "https://deutsche-deadlock-community.de.evil"
                .parse()
                .expect("header"),
        );
        assert!(check_origin(&headers, origin).is_err());
        headers.insert(
            ORIGIN,
            "https://admin.deutsche-deadlock-community.de"
                .parse()
                .expect("header"),
        );
        assert!(check_origin(&headers, origin).is_err());
        headers.insert(ORIGIN, origin.parse().expect("header"));
        assert!(check_origin(&headers, origin).is_ok());
    }
}
