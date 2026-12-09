use axum::{http::StatusCode, Extension, Router};
use dl_community_clips_media as e;
use dl_community_clips_publish_bridge as f;
use std::sync::Arc;
use uuid::Uuid;
pub struct PublisherAssets {
    pub authority: Arc<e::pg::PgAuthority>,
    pub store: e::store::Store,
}
fn status(e: e::Error) -> StatusCode {
    match e {
        e::Error::Forbidden => StatusCode::FORBIDDEN,
        e::Error::NotFound => StatusCode::NOT_FOUND,
        e::Error::Conflict | e::Error::Invalid => StatusCode::CONFLICT,
        e::Error::Limit => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}
fn kind(k: f::Kind) -> e::Kind {
    match k {
        f::Kind::FinalVideo => e::Kind::FinalVideo,
        f::Kind::Thumbnail => e::Kind::Thumbnail,
    }
}
impl f::Authority for PublisherAssets {
    fn bind(&self, guild: &str, id: Uuid, p: &f::Request) -> Result<f::Binding, StatusCode> {
        let b = self
            .authority
            .bind_publisher(
                guild,
                id,
                p.lease_generation,
                &p.lease_token.to_string(),
                kind(p.kind),
            )
            .map_err(status)?;
        Ok(f::Binding {
            asset_ref: b.asset,
            size_bytes: b.size,
            sha256: b.checksum,
        })
    }
    fn open(
        &self,
        guild: &str,
        id: Uuid,
        p: &f::Request,
        b: &f::Binding,
    ) -> Result<Box<dyn f::Reader>, StatusCode> {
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
            .map_err(status)?;
        if r.metadata.asset_ref != b.asset_ref
            || r.metadata.size_bytes != b.size_bytes
            || r.metadata.checksum != b.sha256
        {
            return Err(StatusCode::CONFLICT);
        }
        Ok(Box::new(r))
    }
}
pub fn routes(guild: String, assets: Arc<PublisherAssets>) -> Router {
    f::router(assets).layer(Extension(f::PublisherScope { guild_id: guild }))
}
