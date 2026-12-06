//! Install in A's existing worker mux, not a second outbox claim loop.
use dl_community_clips as a;
use dl_community_clips_media as e;
use std::sync::Arc;
#[derive(Clone)]
pub struct Lifecycle {
    pub authority: Arc<e::pg::PgAuthority>,
    pub store: e::store::Store,
    pub orphan_ttl: u64,
    pub upload_ttl: u64,
}
impl Lifecycle {
    pub async fn tick(&self) -> Result<(), a::contract::Error> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            me.authority.retention_tick(&me.store, me.orphan_ttl)?;
            me.authority
                .reconcile_local(&me.store, e::store::now(), me.upload_ttl)?;
            Ok::<_, e::Error>(())
        })
        .await
        .map_err(|_| a::contract::Error::Storage)?
        .map_err(|_| a::contract::Error::Storage)
    }
}
