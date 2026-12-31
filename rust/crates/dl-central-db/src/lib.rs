pub mod bearer;
pub mod brain_usage;
pub mod community_points;
pub mod core_users;
pub mod dm_optout;
pub mod kv;
mod locks;
pub mod platform_connections;
pub mod pool;
mod proactive_dm;
pub mod removed_heroes;
pub mod scrim_runtime;
mod streamer_link_state;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use core_users::{get_user, upsert_user, CoreUser};
pub use dm_optout::{
    clear_dm_opted_out, is_dm_opted_out, is_global_dm_opted_out, set_dm_opted_out,
};
pub use kv::{
    delete as delete_kv, get as get_kv, guild_delete as guild_delete_kv, guild_get as guild_get_kv,
    guild_set as guild_set_kv, set as set_kv,
};
pub use locks::{
    hidden_privacy_users, lock_raw_event_retention_erasure, lock_user_privacy,
    lock_user_privacy_and_is_opted_out, PRIVACY_HIDDEN_PREDICATE,
};
pub use platform_connections::{
    discord_ids_for_twitch_ids, list_twitch_links, twitch_link_for_discord,
    upsert_twitch_connection, TwitchConnection, TwitchLink, TwitchUpsertOutcome,
};
pub use pool::{
    connect_pool, connect_pool_profile, connect_pool_profile_with, connect_pool_with, dsn_from_env,
    PoolProfile,
};
pub use proactive_dm::{is_proactive_dm_allowed, ProactiveDmDenialReason, ProactiveDmEligibility};
pub use removed_heroes::{clear_hero_removal, mark_hero_removed, REMOVED_HEROES_KV_NS};
pub use streamer_link_state::{
    lock_streamer_link_members, lock_streamer_link_state, parse_legacy_link_state,
    streamer_link_subject_hidden, strip_hidden_link_members, take_over_link_state, LegacyLinkRow,
    LinkStateTakeover, STREAMER_LINK_MANUAL_PENDING, STREAMER_LINK_PENDING,
    STREAMER_LINK_PROCESSED, STREAMER_LINK_TAKEOVER,
};
#[cfg(any(test, feature = "testing"))]
pub use testing::{test_pool, TestDb};

#[derive(Debug, thiserror::Error)]
pub enum CentralDbError {
    #[error("Umgebungsvariable {name} konnte nicht gelesen werden")]
    EnvVar {
        name: &'static str,
        source: std::env::VarError,
    },
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("Ungueltige Eingabe: {0}")]
    InvalidInput(String),
    #[error("Test-Harness-Setup fehlgeschlagen: {0}")]
    TestHarness(String),
}
