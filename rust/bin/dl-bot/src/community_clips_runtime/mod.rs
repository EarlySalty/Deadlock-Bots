mod a_media_consumer;
mod admin;
mod c;
mod c_media_wiring;
mod d_media_wiring;
mod delta_media_retention_port;
mod fanout;
mod member_cache;
mod owner;
mod review;
mod team;
mod youtube_connect;
use dl_community::community_clips_discord as discord_clips;
use dl_community_clips as a;
use dl_community_clips_media as e;
use dl_discord::DiscordAdapter;
use sqlx::PgPool;
use std::sync::Arc;

const IMPORT_BACKOFF_SECS: u64 = 600;
#[derive(Clone)]
pub struct Members {
    discord: Arc<DiscordAdapter>,
    guild: String,
    read_roles: Vec<String>,
    membership_slots: Arc<tokio::sync::Semaphore>,
    cache: Arc<member_cache::MemberCache>,
}
pub(super) async fn member_scope<F: std::future::Future>(
    guild: String,
    discord_id: String,
    member: e::pg::Member,
    f: F,
) -> F::Output {
    e::pg::with_request_member(guild, discord_id, member, f).await
}
impl Members {
    pub(super) async fn verified(
        &self,
        guild: &str,
        discord_id: &str,
        live: bool,
    ) -> e::Result<e::pg::Member> {
        if live {
            return e::pg::Members::fresh(self, guild, discord_id).await;
        }
        if guild != self.guild || !e::snowflake(discord_id) {
            return Err(e::Error::Forbidden);
        }
        self.cache
            .get_or_fetch(discord_id, || self.live(guild, discord_id))
            .await
    }
    pub(super) fn forget(&self, discord_id: &str) {
        self.cache.invalidate(discord_id);
    }
    pub(super) fn forget_all(&self) {
        self.cache.invalidate_all();
    }
    async fn live(&self, guild: &str, discord_id: &str) -> e::Result<e::pg::Member> {
        if guild != self.guild || !e::snowflake(guild) || !e::snowflake(discord_id) {
            return Err(e::Error::Forbidden);
        }
        let g = guild.parse::<u64>().map_err(|_| e::Error::Forbidden)?;
        let u = discord_id.parse::<u64>().map_err(|_| e::Error::Forbidden)?;
        let _slot = self
            .membership_slots
            .try_acquire()
            .map_err(|_| e::Error::Provider)?;
        let started = std::time::Instant::now();
        let limit = MEMBERSHIP_LOOKUP_MS
            .get()
            .copied()
            .unwrap_or(MEMBERSHIP_LOOKUP_DEFAULT_MS);
        let reply = tokio::time::timeout(
            std::time::Duration::from_millis(limit),
            self.discord.http.get_member(
                serenity::all::GuildId::new(g),
                serenity::all::UserId::new(u),
            ),
        )
        .await;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Ok(reply) = reply else {
            tracing::warn!(elapsed_ms, limit, "CCS membership lookup timed out");
            return Err(e::Error::Provider);
        };
        let member = match reply {
            Ok(m) => m,
            Err(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(r)))
                if r.status_code.as_u16() == 404 && r.error.code == 10007 =>
            {
                return Err(e::Error::Forbidden)
            }
            Err(err) => {
                tracing::warn!(elapsed_ms, error = %err, "CCS membership lookup failed");
                return Err(e::Error::Provider);
            }
        };
        if elapsed_ms > 1_000 {
            tracing::warn!(elapsed_ms, "CCS membership lookup slow");
        }
        if member.guild_id.get() != g || member.user.id.get() != u {
            return Err(e::Error::Forbidden);
        }
        let roles: Vec<String> = member.roles.iter().map(|r| r.get().to_string()).collect();
        let dashboard_read = roles.iter().any(|r| self.read_roles.contains(r));
        Ok(e::pg::Member {
            roles,
            dashboard_read,
        })
    }
}
#[async_trait::async_trait]
impl e::pg::Members for Members {
    async fn fresh(&self, guild: &str, discord_id: &str) -> e::Result<e::pg::Member> {
        if guild == self.guild {
            if let Some(m) = e::pg::request_member(guild, discord_id) {
                return Ok(m);
            }
        }
        if e::pg::in_stream() {
            return self.verified(guild, discord_id, false).await;
        }
        self.cache
            .observe_live(discord_id, || self.live(guild, discord_id))
            .await
    }
}
#[derive(Clone)]
pub struct Runtime {
    pub guild: String,
    pool: PgPool,
    discord: Arc<DiscordAdapter>,
    members: Arc<Members>,
    authority: Arc<e::pg::PgAuthority>,
    worker: Arc<e::worker::MediaWorker>,
    providers: Arc<e::worker::AuthorizedOriginals>,
    resolver: Arc<dyn a::submission::Resolver>,
    central: Arc<LocalCentral>,
    lifecycle: a_media_consumer::Lifecycle,
    enabled: bool,
    web_vote_ready: Arc<std::sync::atomic::AtomicBool>,
    import_backoff:
        Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, std::time::Instant>>>,
}
fn number<T: std::str::FromStr>(name: &str) -> Option<T> {
    super::operating_value(name)?.parse().ok()
}
static MEMBERSHIP_LOOKUP_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
const MEMBERSHIP_LOOKUP_DEFAULT_MS: u64 = 8_000;
static MEMBERSHIP_CACHE_SECS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
fn configure_limits() {
    let d = e::limits::Limits::default();
    let ms = |name: &str, fallback: u64| {
        number::<u64>(name)
            .filter(|v| (100..=600_000).contains(v))
            .unwrap_or(fallback)
    };
    e::limits::configure(e::limits::Limits {
        provider_connect_ms: ms(
            "COMMUNITY_CLIPS_PROVIDER_CONNECT_TIMEOUT_MS",
            d.provider_connect_ms,
        ),
        provider_request_ms: ms(
            "COMMUNITY_CLIPS_PROVIDER_REQUEST_TIMEOUT_MS",
            d.provider_request_ms,
        ),
        ingress_connect_ms: ms(
            "COMMUNITY_CLIPS_INGRESS_CONNECT_TIMEOUT_MS",
            d.ingress_connect_ms,
        ),
        ingress_request_ms: ms(
            "COMMUNITY_CLIPS_INGRESS_REQUEST_TIMEOUT_MS",
            d.ingress_request_ms,
        ),
        scan_connect_ms: ms("COMMUNITY_CLIPS_SCAN_CONNECT_TIMEOUT_MS", d.scan_connect_ms),
        scan_request_ms: ms("COMMUNITY_CLIPS_SCAN_REQUEST_TIMEOUT_MS", d.scan_request_ms),
        slot_wait_ms: ms("COMMUNITY_CLIPS_SLOT_WAIT_MS", d.slot_wait_ms),
        export_request_ms: ms(
            "COMMUNITY_CLIPS_EXPORT_REQUEST_TIMEOUT_MS",
            d.export_request_ms,
        ),
    });
    a::limits::configure_outbox_delivery_ms(ms(
        "COMMUNITY_CLIPS_OUTBOX_DELIVERY_TIMEOUT_MS",
        45_000,
    ));
    let _ = MEMBERSHIP_LOOKUP_MS.set(ms(
        "COMMUNITY_CLIPS_MEMBERSHIP_LOOKUP_TIMEOUT_MS",
        MEMBERSHIP_LOOKUP_DEFAULT_MS,
    ));
    let _ = MEMBERSHIP_CACHE_SECS.set(
        number::<u64>("COMMUNITY_CLIPS_MEMBERSHIP_CACHE_SECONDS")
            .filter(|v| (1..=300).contains(v))
            .unwrap_or(e::pg::REQUEST_MEMBER_DEFAULT_SECS),
    );
    e::pg::configure_request_member_max_age(membership_cache_ttl());
}
fn membership_cache_ttl() -> std::time::Duration {
    std::time::Duration::from_secs(
        MEMBERSHIP_CACHE_SECS
            .get()
            .copied()
            .unwrap_or(e::pg::REQUEST_MEMBER_DEFAULT_SECS),
    )
}
impl Runtime {
    pub async fn from_config(pool: PgPool, discord: Arc<DiscordAdapter>) -> Option<Self> {
        let guild = super::operating_value("COMMUNITY_CLIPS_GUILD_ID")?;
        if !e::snowflake(&guild) {
            return None;
        }
        configure_limits();
        let root = super::operating_value("COMMUNITY_CLIPS_STORAGE_ROOT")?;
        if !std::path::Path::new(&root).is_absolute() {
            return None;
        }
        let max = number("COMMUNITY_CLIPS_MAX_UPLOAD_BYTES")?;
        let quota = number("COMMUNITY_CLIPS_GUILD_QUOTA_BYTES")?;
        let global = number("COMMUNITY_CLIPS_GLOBAL_QUOTA_BYTES")?;
        let slots = number("COMMUNITY_CLIPS_WORKER_SLOTS")?;
        let orphan_ttl = number::<u64>("COMMUNITY_CLIPS_ORPHAN_TTL_SECONDS")?;
        let upload_ttl = number::<u64>("COMMUNITY_CLIPS_UPLOAD_TTL_SECONDS")?;
        let probe_timeout = number::<u32>("COMMUNITY_CLIPS_PROBE_TIMEOUT_SECONDS")?;
        if orphan_ttl == 0 || upload_ttl == 0 || !(1..=600).contains(&probe_timeout) {
            return None;
        }
        let read_roles = super::operating_value("COMMUNITY_CLIPS_READ_ROLE_IDS")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if read_roles.iter().any(|s| !e::snowflake(s)) {
            return None;
        }
        let members = Arc::new(Members {
            discord: discord.clone(),
            guild: guild.clone(),
            read_roles,
            membership_slots: Arc::new(tokio::sync::Semaphore::new(16)),
            cache: Arc::new(member_cache::MemberCache::new(membership_cache_ttl())),
        });
        let authority = Arc::new(
            e::pg::PgAuthority::new(
                pool.clone(),
                tokio::runtime::Handle::current(),
                members.clone(),
                guild.clone(),
            )
            .ok()?
            .with_retention_policy(Arc::new(
                delta_media_retention_port::RetentionPort { orphan_ttl },
            )),
        );
        let reserve = number::<u64>("COMMUNITY_CLIPS_DISK_RESERVE_BYTES");
        if super::env_bool_default("COMMUNITY_CLIPS_TWITCH_IMPORT_APPROVED", false) {
            tracing::error!(
                "CCS Twitch import stays off: account tokens must come from the encrypted token store"
            );
        }
        let vt = if super::env_bool_default("COMMUNITY_CLIPS_HASH_LOOKUP_APPROVED", false) {
            super::operating_value("VIRUSTOTAL_API_KEY")
                .zip(number::<u64>("COMMUNITY_CLIPS_HASH_REPORT_MAX_AGE_SECONDS"))
        } else {
            None
        };
        let (store, providers) = tokio::task::spawn_blocking(move || -> e::Result<_> {
            let base = e::store::Store::new(root, max, quota)?.with_limits(global, slots)?;
            let store = match reserve.and_then(|n| base.clone().with_disk_reserve(n).ok()) {
                Some(s) => s,
                None => {
                    tracing::warn!("CCS storage reserve unavailable; new admission blocked");
                    base.without_new_admission()
                }
            };
            let reputation: Arc<dyn e::scan::HashReputation> =
                match vt.and_then(|(key, age)| e::scan::VirusTotalHash::new(key, age).ok()) {
                    Some(v) => Arc::new(v),
                    None => {
                        tracing::error!("CCS hash reputation not configured; original uploads fail closed and scanner health reports unavailable");
                        Arc::new(e::scan::UnavailableHash)
                    }
                };
            let scanner = Arc::new(e::scan::HashCheckedScanner::new(
                Arc::new(e::scan::ClamScan::default()),
                reputation,
            ));
            let providers = e::worker::AuthorizedOriginals::default();
            Ok((store.with_scanner(scanner), Arc::new(providers)))
        })
        .await
        .ok()?
        .ok()?;
        let worker = Arc::new(e::worker::MediaWorker {
            store: store.clone(),
            probe: e::probe::Sandbox {
                timeout_seconds: probe_timeout,
            },
        });
        let resolver = Arc::new(c_media_wiring::Resolver {
            worker: worker.clone(),
            authority: authority.clone(),
            links: None,
        });
        let lifecycle = a_media_consumer::Lifecycle {
            authority: authority.clone(),
            store,
            orphan_ttl,
            upload_ttl,
        };
        let central = Arc::new(LocalCentral {
            pool: pool.clone(),
            guild: a::contract::Snowflake::try_from(guild.clone()).ok()?,
            handle: tokio::runtime::Handle::current(),
        });
        Some(Self {
            guild,
            pool,
            discord,
            members,
            authority,
            worker,
            providers,
            resolver,
            central,
            lifecycle,
            enabled: super::env_bool_default("COMMUNITY_CLIPS_ENABLED", false),
            web_vote_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            import_backoff: Arc::default(),
        })
    }
    #[cfg(test)]
    fn for_router_test(pool: PgPool, guild: &str, root: &std::path::Path) -> Option<Self> {
        let discord = DiscordAdapter::new("router-test");
        let members = Arc::new(Members {
            discord: discord.clone(),
            guild: guild.to_owned(),
            read_roles: Vec::new(),
            membership_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            cache: Arc::new(member_cache::MemberCache::new(
                std::time::Duration::from_secs(60),
            )),
        });
        let authority = Arc::new(
            e::pg::PgAuthority::new(
                pool.clone(),
                tokio::runtime::Handle::current(),
                members.clone(),
                guild.to_owned(),
            )
            .ok()?,
        );
        let store = e::store::Store::new(root, 1024, 4096).ok()?;
        let worker = Arc::new(e::worker::MediaWorker {
            store: store.clone(),
            probe: e::probe::Sandbox { timeout_seconds: 1 },
        });
        let resolver = Arc::new(c_media_wiring::Resolver {
            worker: worker.clone(),
            authority: authority.clone(),
            links: None,
        });
        let lifecycle = a_media_consumer::Lifecycle {
            authority: authority.clone(),
            store,
            orphan_ttl: 60,
            upload_ttl: 60,
        };
        let central = Arc::new(LocalCentral {
            pool: pool.clone(),
            guild: a::contract::Snowflake::try_from(guild.to_owned()).ok()?,
            handle: tokio::runtime::Handle::current(),
        });
        Some(Self {
            guild: guild.to_owned(),
            pool,
            discord,
            members,
            authority,
            worker,
            providers: Arc::new(e::worker::AuthorizedOriginals::default()),
            resolver,
            central,
            lifecycle,
            enabled: true,
            web_vote_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            import_backoff: Arc::default(),
        })
    }
    pub fn active(&self) -> bool {
        self.enabled
    }
    pub fn check_youtube_client(&self) {
        if self.active() {
            tokio::spawn(youtube_connect::probe_client());
        }
    }
    pub fn watch_members(&self, dispatcher: &dl_discord::Dispatcher) {
        let Ok(guild) = self.guild.parse::<u64>() else {
            return;
        };
        let mut roles = dispatcher.subscribe_roles();
        let mut members = dispatcher.subscribe_members();
        let cache = self.members.clone();
        tokio::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let user = tokio::select! {
                    r = roles.recv() => match r {
                        Ok(dl_discord::RoleEvent::Gained { guild_id, user_id, .. })
                        | Ok(dl_discord::RoleEvent::Removed { guild_id, user_id, .. }) => {
                            (guild_id == guild).then_some(user_id)
                        }
                        Err(RecvError::Lagged(_)) => { cache.forget_all(); None }
                        Err(RecvError::Closed) => break,
                    },
                    m = members.recv() => match m {
                        Ok(dl_discord::MemberEvent::Remove { guild_id, user_id, .. })
                        | Ok(dl_discord::MemberEvent::Ban { guild_id, user_id, .. }) => {
                            (guild_id == guild).then_some(user_id)
                        }
                        Ok(_) => None,
                        Err(RecvError::Lagged(_)) => { cache.forget_all(); None }
                        Err(RecvError::Closed) => break,
                    },
                };
                if let Some(user) = user {
                    cache.forget(&user.to_string());
                }
            }
            tracing::warn!("CCS membership cache invalidation stopped; entries expire by TTL only");
        });
    }
    pub fn publisher_members(&self) -> Arc<dyn a::publication_operator::OperatorMembers> {
        self.members.clone()
    }
    pub fn link_import_router(&self) -> axum::Router {
        admin::link_import_router(self.clone())
    }
    pub fn publisher_assets(&self) -> axum::Router {
        dl_community_clips_publish_bridge::ea::scoped_router(
            self.guild.clone(),
            self.authority.clone(),
            self.worker.store.clone(),
        )
        .merge(youtube_connect::broker_router(self.clone()))
    }
    pub fn register_discord(&self, router: &mut dl_discord::InteractionRouter) {
        if !self.active() {
            return;
        }
        c::register_c(router, self.pool.clone());
    }
    pub fn start_background(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut clock = tokio::time::interval(std::time::Duration::from_secs(5));
            let mut next_retention = tokio::time::Instant::now();
            let mux = fanout::Mux::new(me.pool.clone(), me.discord.clone(), me.lifecycle.clone())
                .with_voting_readiness(me.web_vote_ready.clone());
            let worker = a::worker::Worker::new(me.pool.clone());
            let Ok(guild) = a::contract::Snowflake::try_from(me.guild.clone()) else {
                return;
            };
            loop {
                clock.tick().await;
                let Ok(mut lock) = me.pool.begin().await else {
                    continue;
                };
                let acquired=sqlx::query_scalar::<_,bool>("SELECT pg_try_advisory_xact_lock(hashtextextended('community-clips:host-worker:'||$1,0))").bind(&me.guild).fetch_one(&mut *lock).await.unwrap_or(false);
                if !acquired {
                    continue;
                }
                if tokio::time::Instant::now() >= next_retention {
                    if a::submission::intent::expire_pending(&me.pool, &guild, 100)
                        .await
                        .is_err()
                    {
                        tracing::warn!("CCS web intent expiry unavailable");
                    }
                    if me.lifecycle.tick().await.is_err() {
                        tracing::warn!("CCS retention tick unavailable");
                    }
                    if team::monitor(&me).await.is_err() {
                        tracing::warn!("CCS private health monitor unavailable");
                    }
                    next_retention =
                        tokio::time::Instant::now() + std::time::Duration::from_secs(60);
                }
                if sqlx::query("SELECT community_clips.cancel_off_discord($1,$2)")
                    .bind(&me.guild)
                    .bind(me.active())
                    .execute(&me.pool)
                    .await
                    .is_ok()
                {
                    if worker
                        .run_once_mode(&guild, &mux, me.active())
                        .await
                        .is_err()
                    {
                        tracing::warn!("CCS outbox tick unavailable");
                    }
                } else {
                    tracing::warn!("CCS off-policy gate unavailable");
                }
                if me.active() && me.import_original_once().await.is_err() {
                    tracing::warn!("CCS original import pending");
                }
                let _ = lock.rollback().await;
            }
        });
    }
    fn import_backoff_ids(&self) -> Vec<uuid::Uuid> {
        let now = std::time::Instant::now();
        let Ok(mut map) = self.import_backoff.lock() else {
            return Vec::new();
        };
        map.retain(|_, until| *until > now);
        map.keys().copied().collect()
    }
    fn back_off_import(&self, clip: uuid::Uuid) {
        if let Ok(mut map) = self.import_backoff.lock() {
            map.insert(
                clip,
                std::time::Instant::now() + std::time::Duration::from_secs(IMPORT_BACKOFF_SECS),
            );
        }
    }
    async fn import_original_once(&self) -> e::Result<()> {
        let creators = self.providers.twitch_creators();
        let skipped = self.import_backoff_ids();
        let row:Option<(uuid::Uuid,i64)>=sqlx::query_as("SELECT c.clip_id,c.revision FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) JOIN community_clips.guild_settings s USING(guild_id) JOIN community_clips.sources src USING(guild_id,provider,source_id) WHERE c.guild_id=$1 AND (c.provider='upload' OR (c.provider='twitch' AND src.broadcaster_id=ANY($2::text[])) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.consumed_at IS NOT NULL)) AND c.rights='active' AND c.asset IN ('metadata','fetching') AND g.status='active' AND s.enabled AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) AND src.game_id='2132205352' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref IN(src.blob_ref,src.source_id)) AND NOT (c.clip_id=ANY($3::uuid[])) AND NOT EXISTS(SELECT 1 FROM community_clips.media_import_leases l WHERE l.guild_id=c.guild_id AND l.clip_id=c.clip_id AND l.expires_at>clock_timestamp()) ORDER BY c.clip_id LIMIT 1").bind(&self.guild).bind(creators).bind(skipped).fetch_optional(&self.pool).await.map_err(|_|e::Error::Storage)?;
        let Some((clip, rev)) = row else {
            return Ok(());
        };
        let me = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let revision = u64::try_from(rev).map_err(|_| e::Error::Invalid)?;
            let token = me.authority.claim_import(clip, revision)?;
            me.worker.import_claimed(
                &me.authority,
                clip,
                revision,
                &token.to_string(),
                me.providers.as_ref(),
                &me.providers.allowed_hosts(),
                &e::ingress::PinnedHttps,
                me.central.as_ref(),
            )?;
            Ok(())
        })
        .await
        .map_err(|_| e::Error::Storage)
        .and_then(|inner| inner);
        if result.is_err() {
            self.back_off_import(clip);
        }
        result
    }
    pub async fn start_admin(&self) {
        if let Err(()) = admin::start(self.clone()).await {
            tracing::warn!("CCS dedicated admin host unavailable; no operator fallback");
        }
    }
}
struct LocalCentral {
    pool: PgPool,
    guild: a::contract::Snowflake,
    handle: tokio::runtime::Handle,
}
fn ae(err: a::contract::Error) -> e::Error {
    use a::contract::Error::*;
    match err {
        Unauthenticated | Forbidden | Rights => e::Error::Forbidden,
        NotFound => e::Error::NotFound,
        Conflict(_) | DuplicateSource => e::Error::Conflict,
        Invalid | Media => e::Error::Invalid,
        RateLimited => e::Error::Limit,
        Storage => e::Error::Storage,
    }
}
impl e::worker::Central for LocalCentral {
    fn sources(&self, _: &str) -> e::Result<Vec<e::worker::Source>> {
        Err(e::Error::Forbidden)
    }
    fn native(&self, _: &str, _: &e::worker::NativeAttestation) -> e::Result<()> {
        Err(e::Error::Forbidden)
    }
    fn native_leased(
        &self,
        guild: &str,
        n: &e::worker::NativeAttestation,
        lease: &str,
    ) -> e::Result<()> {
        if guild != self.guild.as_str() {
            return Err(e::Error::Forbidden);
        }
        let token = uuid::Uuid::parse_str(lease).map_err(|_| e::Error::Forbidden)?;
        let v = serde_json::to_value(n).map_err(|_| e::Error::Invalid)?;
        let a = serde_json::from_value(v).map_err(|_| e::Error::Invalid)?;
        self.handle
            .block_on(a::media::native_leased(&self.pool, &self.guild, a, token))
            .map(|_| ())
            .map_err(ae)
    }
    fn upload(&self, guild: &str, n: &e::worker::UploadAttestation) -> e::Result<()> {
        if guild != self.guild.as_str() {
            return Err(e::Error::Forbidden);
        }
        let v = serde_json::to_value(n).map_err(|_| e::Error::Invalid)?;
        let a = serde_json::from_value(v).map_err(|_| e::Error::Invalid)?;
        self.handle
            .block_on(a::media::upload(&self.pool, &self.guild, a))
            .map(|_| ())
            .map_err(ae)
    }
}
