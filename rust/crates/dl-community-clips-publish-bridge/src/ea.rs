//! Concrete bridge to E's A-schema PgAuthority and guarded private store.
//! Called only by bridge spawn_blocking; E executes the current DB gate per read/seek.
use super::*;
use dl_community_clips_media::{
    pg::PgAuthority, store::Store, Error as MediaError, Kind as MediaKind,
};
pub struct PgMediaAuthority {
    pub authority: Arc<PgAuthority>,
    pub store: Store,
}
fn kind(k: Kind) -> MediaKind {
    match k {
        Kind::FinalVideo => MediaKind::FinalVideo,
        Kind::Thumbnail => MediaKind::Thumbnail,
    }
}
fn error(e: MediaError) -> StatusCode {
    match e {
        MediaError::Forbidden | MediaError::NotFound => StatusCode::FORBIDDEN,
        MediaError::Conflict | MediaError::Invalid => StatusCode::CONFLICT,
        MediaError::Limit => StatusCode::PAYLOAD_TOO_LARGE,
        MediaError::Storage | MediaError::Provider | MediaError::Busy => {
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}
impl Authority for PgMediaAuthority {
    fn bind(&self, guild: &str, id: Uuid, p: &Request) -> Result<Binding, StatusCode> {
        let b = self
            .authority
            .bind_publisher(
                guild,
                id,
                p.lease_generation,
                &p.lease_token.to_string(),
                kind(p.kind),
            )
            .map_err(error)?;
        Ok(Binding {
            asset_ref: b.asset,
            size_bytes: b.size,
            sha256: b.checksum,
        })
    }
    fn open(
        &self,
        guild: &str,
        id: Uuid,
        p: &Request,
        b: &Binding,
    ) -> Result<Box<dyn Reader>, StatusCode> {
        let r = self
            .authority
            .open_publisher(
                &self.store,
                guild,
                id,
                p.lease_generation,
                &p.lease_token.to_string(),
                kind(p.kind),
            )
            .map_err(error)?;
        if r.metadata.asset_ref != b.asset_ref
            || r.metadata.size_bytes != b.size_bytes
            || r.metadata.checksum != b.sha256
        {
            return Err(StatusCode::CONFLICT);
        }
        Ok(Box::new(r))
    }
}
/// This router must be passed through A's publisher-only protect_publisher_assets.
/// The guild comes from the same server configuration as that Service, not HTTP.
pub fn scoped_router(guild: String, authority: Arc<PgAuthority>, store: Store) -> Router {
    router(Arc::new(PgMediaAuthority { authority, store }))
        .layer(Extension(PublisherScope { guild_id: guild }))
}
