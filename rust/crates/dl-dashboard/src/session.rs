//! Persistenter Store der Dashboard-Sessions (`master_dash_session`).
//!
//! Anders als die HMAC-signierten Stats-/Tierlist-Cookies (siehe
//! `dl-webcore::SessionCodec`) ist eine Dashboard-Session ein **opakes
//! Zufallstoken**. Ein kleiner In-Memory-Cache hält den Hot Path schnell;
//! `kv_store` ist die verbindliche Quelle über Prozessneustarts hinweg.
//! Bei jedem Zugriff verlängert sich die Gültigkeit (gleitende TTL).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::agent_access::TOKEN_PREFIX;
use crate::config::AccessLevel;
use crate::db::DashboardDbResult;
use crate::token;

const SESSION_KV_NAMESPACE: &str = "dl_dashboard_admin_session";
const TOUCH_PERSIST_INTERVAL_SECS: f64 = 60.0;
const SHUTDOWN_FLUSH_TIMEOUT: Duration =
    Duration::from_millis(dl_core::runtime_config::DASHBOARD_SESSION_FLUSH_TIMEOUT_MS);

static PERSISTENT_STORES: Mutex<Vec<Weak<StoreState>>> = Mutex::new(Vec::new());

/// Grund, warum eine Session ausgestellt wurde (Diagnose/Audit, wie im
/// Original z. B. `owner_override`, `guild_admin:<id>`, `moderator_role:<id>`).
pub type SessionReason = String;

#[derive(Clone)]
pub struct Session {
    pub user_id: u64,
    pub username: String,
    pub display_name: String,
    pub reason: SessionReason,
    pub access_level: AccessLevel,
    pub csrf_token: String,
    pub created_at: f64,
    pub last_seen_at: f64,
    pub expires_at: f64,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("user_id", &self.user_id)
            .field("username", &self.username)
            .field("display_name", &self.display_name)
            .field("reason", &self.reason)
            .field("access_level", &self.access_level)
            .field("csrf_token", &"<gesetzt>")
            .field("created_at", &self.created_at)
            .field("last_seen_at", &self.last_seen_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Session {
    pub fn has_full_access(&self) -> bool {
        self.access_level == AccessLevel::Full
    }
}

/// Eingeloggte Identität nach erfolgreichem OAuth-Callback.
pub struct NewSession {
    pub user_id: u64,
    pub username: String,
    pub display_name: String,
    pub reason: SessionReason,
    pub access_level: AccessLevel,
}

struct Entry {
    session: Session,
    persisted_expires_at: f64,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Entry {
    fn persisted(session: Session, write_lock: Arc<tokio::sync::Mutex<()>>) -> Self {
        Self {
            persisted_expires_at: session.expires_at,
            session,
            write_lock,
        }
    }

    fn needs_write(&self, min_drift_secs: f64) -> bool {
        let drift = (self.session.expires_at - self.persisted_expires_at).abs();
        drift > 0.0 && drift >= min_drift_secs
    }
}

struct StoreState {
    entries: Mutex<HashMap<String, Entry>>,
    ttl_secs: f64,
    pool: Option<PgPool>,
}

#[derive(Clone)]
pub struct SessionStore {
    state: Arc<StoreState>,
}

pub async fn flush() {
    let stores: Vec<SessionStore> = PERSISTENT_STORES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(Weak::upgrade)
        .map(|state| SessionStore { state })
        .collect();
    let write_all = async {
        for store in stores {
            if let Err(error) = store.flush_pending(crate::now_unix_f64()).await {
                tracing::warn!(%error, "Admin-Sessions beim Herunterfahren nicht vollständig gesichert");
            }
        }
    };
    if tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, write_all)
        .await
        .is_err()
    {
        tracing::warn!("Sichern der Admin-Sessions beim Herunterfahren abgebrochen: Zeitlimit");
    }
}

impl SessionStore {
    pub fn new(ttl_secs: i64) -> Self {
        Self::with_entries(HashMap::new(), ttl_secs, None)
    }

    pub async fn persistent(pool: PgPool, ttl_secs: i64, now: f64) -> DashboardDbResult<Self> {
        let entries = load_persisted_sessions(&pool, now)
            .await?
            .into_iter()
            .map(|(id, session)| (id, Entry::persisted(session, Arc::default())))
            .collect();
        let store = Self::with_entries(entries, ttl_secs, Some(pool));
        let mut stores = PERSISTENT_STORES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        stores.retain(|state| state.strong_count() > 0);
        stores.push(Arc::downgrade(&store.state));
        drop(stores);
        Ok(store)
    }

    fn with_entries(entries: HashMap<String, Entry>, ttl_secs: i64, pool: Option<PgPool>) -> Self {
        Self {
            state: Arc::new(StoreState {
                entries: Mutex::new(entries),
                ttl_secs: ttl_secs.max(1) as f64,
                pool,
            }),
        }
    }

    fn guard(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        // Ein vergifteter Mutex (Panic in einem Handler) darf den Store nicht
        // dauerhaft sperren — wir übernehmen die Daten weiter.
        self.state
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write_lock(&self, session_id: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        self.guard()
            .get(session_id)
            .map(|entry| Arc::clone(&entry.write_lock))
    }

    /// Legt eine neue Session an und liefert ihre opake ID.
    pub async fn create(&self, new: NewSession, now: f64) -> DashboardDbResult<String> {
        let mut session_id = token::session_token();
        while session_id.starts_with(TOKEN_PREFIX) {
            session_id = token::session_token();
        }
        let session = Session {
            user_id: new.user_id,
            username: new.username,
            display_name: new.display_name,
            reason: new.reason,
            access_level: new.access_level,
            csrf_token: token::token_urlsafe(32),
            created_at: now,
            last_seen_at: now,
            expires_at: now + self.state.ttl_secs,
        };
        {
            let mut map = self.guard();
            prune_expired(&mut map, now);
        }
        self.persist(&session_id, &session).await?;
        self.guard().insert(
            session_id.clone(),
            Entry::persisted(session, Arc::default()),
        );
        Ok(session_id)
    }

    /// Importiert eine extern erzeugte Session (Twitch-Dashboard-SSO). Eine
    /// bereits vergebene ID wird überschrieben (Upsert, wie im Original).
    /// `false` nur bei leerer ID.
    pub async fn import(
        &self,
        session_id: &str,
        new: NewSession,
        expires_at: Option<f64>,
        now: f64,
    ) -> DashboardDbResult<bool> {
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.starts_with(TOKEN_PREFIX) {
            return Ok(false);
        }
        let session = Session {
            user_id: new.user_id,
            username: new.username,
            display_name: new.display_name,
            reason: new.reason,
            access_level: new.access_level,
            csrf_token: token::token_urlsafe(32),
            created_at: now,
            last_seen_at: now,
            expires_at: expires_at.unwrap_or(now + self.state.ttl_secs),
        };
        {
            let mut map = self.guard();
            prune_expired(&mut map, now);
        }
        let write_lock = self.write_lock(session_id).unwrap_or_default();
        let _writing = write_lock.lock().await;
        self.persist(session_id, &session).await?;
        self.guard().insert(
            session_id.to_string(),
            Entry::persisted(session, Arc::clone(&write_lock)),
        );
        Ok(true)
    }

    /// Schlägt eine Session nach, verlängert sie gleitend und liefert eine
    /// Kopie. `None`, wenn unbekannt oder abgelaufen.
    pub async fn touch(&self, session_id: &str, now: f64) -> DashboardDbResult<Option<Session>> {
        let session_id = session_id.trim();
        if session_id.is_empty() || session_id.starts_with(TOKEN_PREFIX) {
            return Ok(None);
        }
        let (result, due) = {
            let mut map = self.guard();
            prune_expired(&mut map, now);
            let Some(entry) = map.get_mut(session_id) else {
                return Ok(None);
            };
            entry.session.expires_at = now + self.state.ttl_secs;
            entry.session.last_seen_at = now;
            (
                entry.session.clone(),
                entry.needs_write(TOUCH_PERSIST_INTERVAL_SECS),
            )
        };
        if due
            && !self
                .persist_latest(session_id, TOUCH_PERSIST_INTERVAL_SECS)
                .await?
        {
            return Ok(None);
        }
        Ok(Some(result))
    }

    /// Entfernt eine Session (Logout).
    pub async fn remove(&self, session_id: &str) -> DashboardDbResult<()> {
        let session_id = session_id.trim();
        if !session_id.is_empty() {
            let write_lock = self.write_lock(session_id).unwrap_or_default();
            let _writing = write_lock.lock().await;
            self.delete_persisted(session_id).await?;
            self.guard().remove(session_id);
        }
        Ok(())
    }

    async fn flush_pending(&self, now: f64) -> DashboardDbResult<()> {
        let pending: Vec<String> = self
            .guard()
            .iter()
            .filter(|(_, entry)| entry.session.expires_at > now && entry.needs_write(0.0))
            .map(|(session_id, _)| session_id.clone())
            .collect();
        let mut result = Ok(());
        for session_id in pending {
            if let Err(error) = self.persist_latest(&session_id, 0.0).await {
                result = Err(error);
            }
        }
        result
    }

    async fn persist_latest(
        &self,
        session_id: &str,
        min_drift_secs: f64,
    ) -> DashboardDbResult<bool> {
        let Some(write_lock) = self.write_lock(session_id) else {
            return Ok(false);
        };
        let _writing = write_lock.lock().await;
        let session = {
            let map = self.guard();
            let Some(entry) = map
                .get(session_id)
                .filter(|entry| Arc::ptr_eq(&entry.write_lock, &write_lock))
            else {
                return Ok(false);
            };
            if !entry.needs_write(min_drift_secs) {
                return Ok(true);
            }
            entry.session.clone()
        };
        if let Some(pool) = self.state.pool.as_ref() {
            update_persisted_session(pool, session_id, &session).await?;
        }
        if let Some(entry) = self.guard().get_mut(session_id) {
            entry.persisted_expires_at = session.expires_at;
        }
        Ok(true)
    }

    async fn persist(&self, session_id: &str, session: &Session) -> DashboardDbResult<()> {
        if let Some(pool) = self.state.pool.as_ref() {
            persist_session(pool, session_id, session).await?;
        };
        Ok(())
    }

    async fn delete_persisted(&self, session_id: &str) -> DashboardDbResult<()> {
        if let Some(pool) = self.state.pool.as_ref() {
            delete_persisted_session(pool, session_id).await?;
        };
        Ok(())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.guard().len()
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedSession {
    user_id: u64,
    username: String,
    display_name: String,
    reason: String,
    access_level: String,
    csrf_token: String,
    created_at: f64,
    last_seen_at: f64,
    expires_at: f64,
}

impl From<&Session> for PersistedSession {
    fn from(session: &Session) -> Self {
        Self {
            user_id: session.user_id,
            username: session.username.clone(),
            display_name: session.display_name.clone(),
            reason: session.reason.clone(),
            access_level: session.access_level.as_str().to_string(),
            csrf_token: session.csrf_token.clone(),
            created_at: session.created_at,
            last_seen_at: session.last_seen_at,
            expires_at: session.expires_at,
        }
    }
}

impl PersistedSession {
    fn into_session(self) -> Option<Session> {
        let access_level = match self.access_level.as_str() {
            "full" => AccessLevel::Full,
            "turnier_only" => AccessLevel::TurnierOnly,
            _ => return None,
        };
        Some(Session {
            user_id: self.user_id,
            username: self.username,
            display_name: self.display_name,
            reason: self.reason,
            access_level,
            csrf_token: self.csrf_token,
            created_at: self.created_at,
            last_seen_at: self.last_seen_at,
            expires_at: self.expires_at,
        })
    }
}

async fn persist_session(
    pool: &PgPool,
    session_id: &str,
    session: &Session,
) -> DashboardDbResult<()> {
    let payload = serde_json::to_string(&PersistedSession::from(session))?;
    dl_central_db::kv::set(pool, SESSION_KV_NAMESPACE, session_id, &payload).await?;
    Ok(())
}

async fn update_persisted_session(
    pool: &PgPool,
    session_id: &str,
    session: &Session,
) -> DashboardDbResult<()> {
    let payload = serde_json::to_string(&PersistedSession::from(session))?;
    sqlx::query("UPDATE bot.kv_store SET v = $3 WHERE ns = $1 AND k = $2")
        .bind(SESSION_KV_NAMESPACE)
        .bind(session_id)
        .bind(payload)
        .execute(pool)
        .await?;
    Ok(())
}

async fn delete_persisted_session(pool: &PgPool, session_id: &str) -> DashboardDbResult<()> {
    dl_central_db::kv::delete(pool, SESSION_KV_NAMESPACE, session_id).await?;
    Ok(())
}

async fn load_persisted_sessions(
    pool: &PgPool,
    now: f64,
) -> DashboardDbResult<HashMap<String, Session>> {
    let rows = sqlx::query!(
        r#"
        SELECT k, v
          FROM bot.kv_store
         WHERE ns = $1
        "#,
        SESSION_KV_NAMESPACE,
    )
    .fetch_all(pool)
    .await?;
    let mut sessions = HashMap::new();
    let mut expired_ids = Vec::new();
    let mut expired_values = Vec::new();
    for row in rows {
        let Ok(persisted) = serde_json::from_str::<PersistedSession>(&row.v) else {
            continue;
        };
        let Some(session) = persisted.into_session() else {
            continue;
        };
        if session.expires_at > now {
            sessions.insert(row.k, session);
        } else {
            expired_ids.push(row.k);
            expired_values.push(row.v);
        }
    }
    if !expired_ids.is_empty() {
        if let Err(error) = delete_expired_sessions(pool, &expired_ids, &expired_values).await {
            tracing::warn!(%error, "Abgelaufene Admin-Sessions nicht aufgeräumt");
        }
    }
    Ok(sessions)
}

async fn delete_expired_sessions(
    pool: &PgPool,
    session_ids: &[String],
    values: &[String],
) -> DashboardDbResult<()> {
    sqlx::query(
        r#"
        DELETE FROM bot.kv_store AS kv
         USING UNNEST($2::TEXT[], $3::TEXT[]) AS expired(k, v)
         WHERE kv.ns = $1
           AND kv.k = expired.k
           AND kv.v = expired.v
        "#,
    )
    .bind(SESSION_KV_NAMESPACE)
    .bind(session_ids)
    .bind(values)
    .execute(pool)
    .await?;
    Ok(())
}

fn prune_expired(map: &mut HashMap<String, Entry>, now: f64) {
    map.retain(|_, entry| entry.session.expires_at > now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(reason: &str, level: AccessLevel) -> NewSession {
        NewSession {
            user_id: 42,
            username: "nani".into(),
            display_name: "Nani".into(),
            reason: reason.into(),
            access_level: level,
        }
    }

    #[tokio::test]
    async fn create_und_touch_mit_gleitender_ttl() {
        let store = SessionStore::new(100);
        let id = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");

        let s = store
            .touch(&id, 1050.0)
            .await
            .expect("touch")
            .expect("gültig");
        assert_eq!(s.user_id, 42);
        assert!(s.has_full_access());
        assert!(!s.csrf_token.is_empty());
        // Gleitende Verlängerung: expires_at = now + ttl.
        assert_eq!(s.expires_at, 1150.0);
        assert_eq!(s.last_seen_at, 1050.0);
    }

    #[tokio::test]
    async fn abgelaufene_session_verschwindet() {
        let store = SessionStore::new(100);
        let id = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");
        // now nach Ablauf.
        assert!(store.touch(&id, 2000.0).await.expect("touch").is_none());
        assert_eq!(store.len(), 0);
    }

    #[tokio::test]
    async fn logout_entfernt() {
        let store = SessionStore::new(100);
        let id = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");
        store.remove(&id).await.expect("remove");
        assert!(store.touch(&id, 1000.0).await.expect("touch").is_none());
    }

    #[tokio::test]
    async fn import_upsert_und_leere_id() {
        let store = SessionStore::new(100);
        let ok = store
            .import(
                "ext-id",
                login("twitch_dashboard_import", AccessLevel::Full),
                Some(9999.0),
                1000.0,
            )
            .await
            .expect("import");
        assert!(ok);
        // Leere ID → abgelehnt.
        assert!(!store
            .import(
                "  ",
                login("twitch_dashboard_import", AccessLevel::Full),
                None,
                1000.0
            )
            .await
            .expect("import"));
        // Gleiche ID erneut → Upsert (überschreibt, wie im Original).
        assert!(store
            .import(
                "ext-id",
                login("twitch_dashboard_import", AccessLevel::Full),
                None,
                1000.0
            )
            .await
            .expect("import"));
        let s = store
            .touch("ext-id", 1000.0)
            .await
            .expect("touch")
            .expect("gültig");
        assert_eq!(s.expires_at, 1100.0); // touch schiebt auf now+ttl
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn persistente_session_ueberlebt_store_neustart() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let first = SessionStore::persistent(db.pool().clone(), 1209600, 1000.0)
            .await
            .expect("store");
        let id = first
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");
        assert!(dl_central_db::kv::get(db.pool(), SESSION_KV_NAMESPACE, &id)
            .await
            .expect("kv get")
            .is_some());
        drop(first);

        let restarted = SessionStore::persistent(db.pool().clone(), 1209600, 1001.0)
            .await
            .expect("restart");
        let session = restarted
            .touch(&id, 1001.0)
            .await
            .expect("touch")
            .expect("persistiert");
        assert_eq!(session.user_id, 42);
        assert!(session.has_full_access());
        restarted.remove(&id).await.expect("remove");
        assert!(dl_central_db::kv::get(db.pool(), SESSION_KV_NAMESPACE, &id)
            .await
            .expect("kv get")
            .is_none());
    }

    #[cfg(feature = "testing")]
    async fn stored(pool: &PgPool, id: &str) -> Option<PersistedSession> {
        dl_central_db::kv::get(pool, SESSION_KV_NAMESPACE, id)
            .await
            .expect("kv get")
            .map(|raw| serde_json::from_str(&raw).expect("gespeicherte Session"))
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn zwei_zugriffe_in_sechzig_sekunden_schreiben_einmal() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let store = SessionStore::persistent(pool.clone(), 1000, 1000.0)
            .await
            .expect("store");
        let id = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");

        for (now, written) in [(1060.0, 1060.0), (1119.0, 1060.0), (1120.0, 1120.0)] {
            let session = store.touch(&id, now).await.expect("touch").expect("gültig");
            assert_eq!(session.expires_at, now + 1000.0);
            assert_eq!(session.last_seen_at, now);
            let row = stored(pool, &id).await.expect("Zeile");
            assert_eq!(row.last_seen_at, written);
            assert_eq!(row.expires_at, written + 1000.0);
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn flush_schreibt_letzten_stand_und_belebt_nichts_wieder() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let store = SessionStore::persistent(pool.clone(), 1000, 1000.0)
            .await
            .expect("store");
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(
                store
                    .create(login("owner_override", AccessLevel::Full), 1000.0)
                    .await
                    .expect("create"),
            );
        }
        for id in &ids {
            store
                .touch(id, 1030.0)
                .await
                .expect("touch")
                .expect("gültig");
        }
        store.remove(&ids[1]).await.expect("logout");
        assert!(stored(pool, &ids[1]).await.is_none());
        dl_central_db::kv::delete(pool, SESSION_KV_NAMESPACE, &ids[2])
            .await
            .expect("Widerruf in der Datenbank");

        store.flush_pending(1031.0).await.expect("flush");

        let row = stored(pool, &ids[0]).await.expect("Zeile");
        assert_eq!(row.last_seen_at, 1030.0);
        assert_eq!(row.expires_at, 2030.0);
        assert!(stored(pool, &ids[1]).await.is_none());
        assert!(stored(pool, &ids[2]).await.is_none());
        assert!(store.touch(&ids[1], 1032.0).await.expect("touch").is_none());
        let restarted = SessionStore::persistent(pool.clone(), 1000, 2010.0)
            .await
            .expect("restart");
        assert!(restarted
            .touch(&ids[0], 2010.0)
            .await
            .expect("touch")
            .is_some());
        assert!(restarted
            .touch(&ids[1], 2010.0)
            .await
            .expect("touch")
            .is_none());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn wartender_schreibvorgang_belebt_abgemeldete_session_nicht() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let store = SessionStore::persistent(pool.clone(), 1000, 1000.0)
            .await
            .expect("store");
        let id = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");
        let write_lock = store.write_lock(&id).expect("Schreibsperre");
        let writing = write_lock.lock().await;
        let (logout, touched, ()) = tokio::join!(
            biased;
            store.remove(&id),
            store.touch(&id, 1100.0),
            async { drop(writing) },
        );
        logout.expect("logout");
        assert!(touched.expect("touch").is_none());
        assert!(stored(pool, &id).await.is_none());
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn flush_und_start_verwerfen_abgelaufene_sessions() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let store = SessionStore::persistent(pool.clone(), 100, 1000.0)
            .await
            .expect("store");
        let expired = store
            .create(login("owner_override", AccessLevel::Full), 1000.0)
            .await
            .expect("create");
        store
            .touch(&expired, 1030.0)
            .await
            .expect("touch")
            .expect("gültig");
        store.flush_pending(1130.0).await.expect("flush");
        assert_eq!(
            stored(pool, &expired).await.expect("Zeile").expires_at,
            1100.0
        );
        let active = store
            .create(login("owner_override", AccessLevel::Full), 1090.0)
            .await
            .expect("create");
        dl_central_db::kv::set(pool, SESSION_KV_NAMESPACE, "unlesbar", "kein json")
            .await
            .expect("fremde Zeile");

        let restarted = SessionStore::persistent(pool.clone(), 100, 1150.0)
            .await
            .expect("restart");

        assert_eq!(restarted.len(), 1);
        assert!(stored(pool, &expired).await.is_none());
        assert!(stored(pool, &active).await.is_some());
        assert!(
            dl_central_db::kv::get(pool, SESSION_KV_NAMESPACE, "unlesbar")
                .await
                .expect("kv get")
                .is_some()
        );
    }
}
