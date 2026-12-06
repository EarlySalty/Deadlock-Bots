//! Additive publisher-only media bridge. Host must install authenticated scope,
//! current A lease/binding authority and E guarded reader. No filesystem paths.
pub mod ea;
use axum::{
    body::Body,
    extract::{Path, State},
    http::{Response, StatusCode},
    response::IntoResponse,
    routing::post,
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct PublisherScope {
    pub guild_id: String,
}
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    FinalVideo,
    Thumbnail,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub lease_generation: i64,
    pub lease_token: Uuid,
    pub kind: Kind,
    pub offset: Option<String>,
    pub length: Option<String>,
}
#[derive(Clone)]
pub struct Binding {
    pub asset_ref: Uuid,
    pub size_bytes: u64,
    pub sha256: String,
}
pub trait Reader: Read + Seek + Send {}
impl<T: Read + Seek + Send> Reader for T {}
pub trait Authority: Send + Sync {
    /// Atomically verify tenant, current lease, grants, phase and exact frozen
    /// publication asset kind in A. Never trust a caller-provided asset ref.
    fn bind(&self, guild: &str, publication: Uuid, proof: &Request) -> Result<Binding, StatusCode>;
    /// E Store::open with PublishRead, publication ID, generation and token;
    /// compare its actual metadata with binding and recheck A on every read.
    fn open(
        &self,
        guild: &str,
        publication: Uuid,
        proof: &Request,
        binding: &Binding,
    ) -> Result<Box<dyn Reader>, StatusCode>;
}
pub fn router(authority: Arc<dyn Authority>) -> Router {
    Router::new()
        .route(
            "/internal/master/v1/community-clips/publish-assets/{publication_id}",
            post(handler),
        )
        .with_state(authority)
}
async fn handler(
    State(a): State<Arc<dyn Authority>>,
    Extension(scope): Extension<PublisherScope>,
    Path(id): Path<Uuid>,
    Json(proof): Json<Request>,
) -> Result<Response<Body>, StatusCode> {
    tokio::task::spawn_blocking(move || serve(a.as_ref(), &scope.guild_id, id, &proof))
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn number(s: &str) -> Option<u64> {
    s.parse::<u64>().ok().filter(|n| n.to_string() == s)
}
fn serve(
    a: &dyn Authority,
    guild: &str,
    id: Uuid,
    p: &Request,
) -> Result<Response<Body>, StatusCode> {
    if number(guild).is_none_or(|n| n == 0)
        || id.is_nil()
        || p.lease_generation < 1
        || p.lease_token.is_nil()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let b = a.bind(guild, id, p)?;
    if b.asset_ref.is_nil()
        || b.size_bytes == 0
        || !hash(&b.sha256)
        || (p.kind == Kind::Thumbnail && b.size_bytes > 2 * 1024 * 1024)
    {
        return Err(StatusCode::CONFLICT);
    }
    match (&p.offset,&p.length){
        (None,None)=>Ok(Json(json!({"data":{"asset_ref":b.asset_ref,"size_bytes":b.size_bytes.to_string(),"sha256":b.sha256},"request_id":Uuid::nil()})).into_response()),
        (Some(o),Some(l))=>{
            let offset=number(o).ok_or(StatusCode::BAD_REQUEST)?;
            let len=number(l).ok_or(StatusCode::BAD_REQUEST)?;
            if len==0||len>32*1024*1024||offset.checked_add(len).is_none_or(|end|end>b.size_bytes){return Err(StatusCode::RANGE_NOT_SATISFIABLE)}
            let mut r=a.open(guild,id,p,&b)?;
            r.seek(SeekFrom::Start(offset)).map_err(|_|StatusCode::CONFLICT)?;
            let mut bytes=vec![0;len as usize];
            r.read_exact(&mut bytes).map_err(|_|StatusCode::CONFLICT)?;
            let latest=a.bind(guild,id,p)?;
            if latest.asset_ref!=b.asset_ref||latest.size_bytes!=b.size_bytes||latest.sha256!=b.sha256{return Err(StatusCode::CONFLICT)}
            let chunk_hash=format!("{:x}",Sha256::digest(&bytes));
            Response::builder().header("content-type","application/octet-stream").header("cache-control","no-store").header("content-length",len.to_string())
                .header("x-community-asset-ref",b.asset_ref.to_string()).header("x-community-size",b.size_bytes.to_string()).header("x-community-offset",offset.to_string())
                .header("x-community-sha256",b.sha256).header("x-community-chunk-sha256",chunk_hash).body(Body::from(bytes)).map_err(|_|StatusCode::INTERNAL_SERVER_ERROR)
        }
        _=>Err(StatusCode::BAD_REQUEST)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Cursor,
        sync::atomic::{AtomicUsize, Ordering},
    };
    struct A {
        calls: AtomicUsize,
        revoke: bool,
    }
    impl Authority for A {
        fn bind(&self, g: &str, _: Uuid, _: &Request) -> Result<Binding, StatusCode> {
            if g != "123" || (self.calls.fetch_add(1, Ordering::SeqCst) > 0 && self.revoke) {
                return Err(StatusCode::FORBIDDEN);
            }
            Ok(Binding {
                asset_ref: Uuid::from_u128(3),
                size_bytes: 5,
                sha256: "a".repeat(64),
            })
        }
        fn open(
            &self,
            _: &str,
            _: Uuid,
            _: &Request,
            _: &Binding,
        ) -> Result<Box<dyn Reader>, StatusCode> {
            Ok(Box::new(Cursor::new(b"hello".to_vec())))
        }
    }
    fn proof() -> Request {
        Request {
            lease_generation: 1,
            lease_token: Uuid::from_u128(2),
            kind: Kind::FinalVideo,
            offset: Some("1".into()),
            length: Some("3".into()),
        }
    }
    #[test]
    fn correct_range_headers() {
        let a = A {
            calls: AtomicUsize::new(0),
            revoke: false,
        };
        let r = serve(&a, "123", Uuid::from_u128(1), &proof()).unwrap();
        assert_eq!(r.headers()["content-length"], "3");
        assert_eq!(
            r.headers()["x-community-chunk-sha256"],
            format!("{:x}", Sha256::digest(b"ell"))
        );
        assert_eq!(a.calls.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn wrong_guild_and_revoked() {
        for (g, rev) in [("456", false), ("123", true)] {
            let a = A {
                calls: AtomicUsize::new(0),
                revoke: rev,
            };
            assert_eq!(
                serve(&a, g, Uuid::from_u128(1), &proof()).unwrap_err(),
                StatusCode::FORBIDDEN
            );
        }
    }
    #[test]
    fn invalid_ranges() {
        for (o, l) in [
            ("0", "0"),
            ("4", "2"),
            ("18446744073709551615", "2"),
            ("01", "1"),
            ("0", "33554433"),
        ] {
            let a = A {
                calls: AtomicUsize::new(0),
                revoke: false,
            };
            let mut p = proof();
            p.offset = Some(o.into());
            p.length = Some(l.into());
            assert!(serve(&a, "123", Uuid::from_u128(1), &p).is_err());
        }
    }
}
