//! End-to-end actual notifier state and HTTP client -> actual Broker router
//! -> durable PostgreSQL journal -> counting local Discord port. Only fixtures.
use super::*;
use dl_broker::{port::*, BrokerState};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
struct CountingDiscord {
    calls: AtomicUsize,
    uncertain: AtomicBool,
}
#[async_trait::async_trait]
impl DiscordPort for CountingDiscord {
    async fn is_ready(&self) -> bool {
        true
    }
    async fn send_channel_message(&self, channel_id: u64, content: &str) -> Result<u64, PortError> {
        assert_eq!(channel_id, 42);
        assert_eq!(content, "fixture notification");
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.uncertain.load(Ordering::SeqCst) {
            Err(PortError::ChannelNotFound)
        } else {
            Ok(123)
        }
    }
    async fn send_channel_reply(
        &self,
        _channel_id: u64,
        _reply: &ChannelReply,
        _content: &str,
    ) -> Result<u64, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn send_dm(
        &self,
        _user_id: u64,
        _content: &str,
        _purpose: DmPurpose,
    ) -> Result<(Option<u64>, u64), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn create_text_channel(
        &self,
        _category_id: u64,
        _name: &str,
        _topic: Option<&str>,
    ) -> Result<u64, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn delete_channel(&self, _channel_id: u64) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn delete_message(
        &self,
        _channel_id: u64,
        _message_id: u64,
        _reason: &str,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn fetch_message_reactions(
        &self,
        _channel_id: u64,
        _message_id: u64,
    ) -> Result<Vec<MessageReaction>, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn add_reaction(
        &self,
        _channel_id: u64,
        _message_id: u64,
        _emoji: &str,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn send_rich_message(&self, _message: &RichMessage) -> Result<u64, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn edit_rich_message(
        &self,
        _message_id: u64,
        _message: &RichMessage,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn add_role(
        &self,
        _guild_id: u64,
        _user_id: u64,
        _role_id: u64,
        _reason: &str,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn create_role(
        &self,
        _guild_id: u64,
        _name: &str,
        _mentionable: bool,
        _reason: &str,
    ) -> Result<u64, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn remove_role(
        &self,
        _guild_id: u64,
        _user_id: u64,
        _role_id: u64,
        _reason: &str,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn move_voice(
        &self,
        _guild_id: u64,
        _user_id: u64,
        _channel_id: Option<u64>,
    ) -> Result<(), PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn voice_members(&self, _channel_id: u64) -> Result<Vec<MemberInfo>, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn create_invite(
        &self,
        _channel_id: u64,
        _reason: &str,
    ) -> Result<InviteInfo, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn list_roles(&self, _guild_id: Option<u64>) -> Result<GuildRoles, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn role_members(
        &self,
        _guild_id: Option<u64>,
        _role_id: u64,
    ) -> Result<RoleMembers, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn member_access(
        &self,
        _guild_id: Option<u64>,
        _user_id: u64,
    ) -> Result<MemberAccess, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn member_present(
        &self,
        _guild_id: u64,
        _user_id: u64,
    ) -> Result<MemberPresence, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn resolve_names(&self, _user_ids: &[u64]) -> Result<Vec<MemberInfo>, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn resolve_user(&self, _user_id: u64) -> Result<Option<ResolvedUser>, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn list_members(&self) -> Result<Vec<GuildMemberInfo>, PortError> {
        panic!("unexpected fixture Discord call")
    }
    async fn guild_stats(&self, _guild_id: Option<u64>) -> Result<GuildStats, PortError> {
        panic!("unexpected fixture Discord call")
    }
}
struct NoChannelInfo;
#[async_trait::async_trait]
impl ChannelInfoPort for NoChannelInfo {
    async fn channel_info(&self, _: Option<u64>, _: u64) -> Result<ChannelInfo, PortError> {
        panic!("unexpected channel info")
    }
}
async fn start(
    pool: sqlx::PgPool,
    port: Arc<CountingDiscord>,
) -> (String, tokio::task::JoinHandle<()>) {
    let state = BrokerState::new_durable_with_channel_info(
        port,
        Arc::new(NoChannelInfo),
        "synthetic-token".into(),
        |key| (key == "MASTER_BROKER_ALLOWED_CHANNEL_IDS").then(|| "42".into()),
        pool,
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            dl_broker::router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (format!("http://{address}"), task)
}
fn config(origin: String, dir: &std::path::Path) -> Config {
    Config {
        broker_origin: origin,
        channel_id: 42,
        state_directory: dir.into(),
        legacy_state_directory: None,
        infisical_socket: "/unused".into(),
        project_id: "synthetic-project".into(),
        environment: "test".into(),
        secret_path: "/".into(),
        host_label: "test".into(),
    }
}
fn pending(key: &str, started: bool) -> state::State {
    let mut s = state::State::default();
    s.unreported = 1;
    s.pending = Some(state::Pending {
        key: key.into(),
        content: "fixture notification".into(),
        included: 1,
        channel_id: Some(42),
        attempt_started: started,
    });
    if started {
        s.reserve_attempt(now().unwrap());
    }
    s
}
#[tokio::test]
async fn a21_f16_actual_notifier_restarts_reconcile_without_resending() {
    assert_eq!(
        std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
        Ok("throwaway-only")
    );
    let db = dl_central_db::testing::test_pool().await.unwrap();
    let pool = db.pool().clone();
    let port = Arc::new(CountingDiscord {
        calls: AtomicUsize::new(0),
        uncertain: AtomicBool::new(false),
    });
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let (origin, task) = start(pool.clone(), port.clone()).await;
    let mut config = config(origin, root.path());
    let store = state::Store::open(root.path(), "fixture-unit").unwrap();
    let state = pending("fixture-confirmed", true);
    store.save(&state).unwrap();
    // Simulate lost application acknowledgement: exact persisted attempt,
    // actual mutation succeeds at the broker, notifier's confirm is not saved.
    secrets::send(&config, state.pending.as_ref().unwrap(), "synthetic-token")
        .await
        .unwrap();
    assert_eq!(port.calls.load(Ordering::SeqCst), 1);
    task.abort();
    let _ = task.await;
    drop(store);
    let (origin, task) = start(pool.clone(), port.clone()).await;
    config.broker_origin = origin;
    let store = state::Store::open(root.path(), "fixture-unit").unwrap();
    let mut state = store.load().unwrap();
    assert!(deliver_pending(
        &config,
        &store,
        &mut state,
        "synthetic-token",
        now().unwrap()
    )
    .await
    .unwrap());
    assert!(state.pending.is_none());
    assert_eq!(state.confirmed.len(), 1);
    assert_eq!(state.unreported, 0);
    assert_eq!(port.calls.load(Ordering::SeqCst), 1);
    // First attempt gets an actual uncertain broker outcome. On restart only
    // receipt is requested; even a later healthy port must not receive a retry.
    let store = state::Store::open(root.path(), "fixture-unknown").unwrap();
    let mut state = pending("fixture-unknown", false);
    store.save(&state).unwrap();
    port.uncertain.store(true, Ordering::SeqCst);
    assert!(deliver_pending(
        &config,
        &store,
        &mut state,
        "synthetic-token",
        now().unwrap()
    )
    .await
    .is_err());
    assert_eq!(port.calls.load(Ordering::SeqCst), 2);
    drop(store);
    task.abort();
    let _ = task.await;
    port.uncertain.store(false, Ordering::SeqCst);
    let (origin, task) = start(pool.clone(), port.clone()).await;
    config.broker_origin = origin;
    let store = state::Store::open(root.path(), "fixture-unknown").unwrap();
    let mut state = store.load().unwrap();
    assert!(state.pending.as_ref().unwrap().attempt_started);
    assert!(!deliver_pending(
        &config,
        &store,
        &mut state,
        "synthetic-token",
        now().unwrap()
    )
    .await
    .unwrap());
    assert!(state.pending.is_some());
    assert_eq!(port.calls.load(Ordering::SeqCst), 2);
    config.channel_id = 43;
    assert!(deliver_pending(
        &config,
        &store,
        &mut state,
        "synthetic-token",
        now().unwrap()
    )
    .await
    .is_err());
    assert_eq!(port.calls.load(Ordering::SeqCst), 2);
    task.abort();
    let _ = task.await;
}
