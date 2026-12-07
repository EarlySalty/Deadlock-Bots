use crate::{
    api::VerifiedMedia,
    ingress::{authorized_original, provider_reference, Fetch, Provider},
    scan::ScanPolicy,
    store::{now, Asset, CreateUpload},
    worker::{AuthorizedOriginals, MediaWorker},
    Action, Check, Error, Gate, Kind, Principal, Result,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use std::{io::Write, sync::Arc};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Upload {
        bytes: u64,
        sha256: String,
    },
    Provider {
        canonical_uri: String,
        creator: String,
    },
    Link {
        canonical_uri: String,
    },
}
fn link_provider(canonical_uri: &str) -> Result<(&'static str, String)> {
    let reference = provider_reference(canonical_uri)?;
    let provider = match reference.provider {
        Provider::Twitch => "twitch",
        Provider::YouTube => "youtube",
        Provider::Medal => "medal",
        Provider::Discord => return Err(Error::Forbidden),
    };
    Ok((provider, reference.source_id))
}
#[derive(Debug)]
pub enum LinkImport {
    Imported(Asset),
    TooLong,
    Capacity,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    pub operation: Uuid,
    pub revision: u64,
    pub expires_at: u64,
    pub actor_binding: String,
    pub actor_key_version: u32,
    pub rights_binding: String,
    pub upload_id: Option<Uuid>,
    pub source: Source,
}
impl Intent {
    fn validate(&self, op: Uuid) -> Result<()> {
        if self.operation != op
            || op.is_nil()
            || self.revision == 0
            || self.expires_at <= now()
            || self.actor_key_version == 0
            || !crate::valid_sha(&self.actor_binding)
            || !crate::valid_sha(&self.rights_binding)
            || self.upload_id.is_some_and(|id| id.is_nil())
        {
            return Err(Error::Forbidden);
        }
        match &self.source {
            Source::Upload { bytes, sha256 } if *bytes > 0 && crate::valid_sha(sha256) => Ok(()),
            Source::Provider {
                canonical_uri,
                creator,
            } if self.upload_id.is_none() && !creator.is_empty() && creator.len() <= 256 => {
                let reference = provider_reference(canonical_uri)?;
                if reference.provider == Provider::Discord {
                    return Err(Error::Forbidden);
                }
                Ok(())
            }
            Source::Link { canonical_uri } if self.upload_id.is_none() => {
                link_provider(canonical_uri).map(|_| ())
            }
            _ => Err(Error::Invalid),
        }
    }
    fn provenance(&self) -> Result<String> {
        let data = match &self.source {
            Source::Upload { bytes, sha256 } => json!([
                "upload",
                bytes,
                sha256,
                self.upload_id.ok_or(Error::Forbidden)?
            ]),
            Source::Provider {
                canonical_uri,
                creator,
            } => {
                let reference = provider_reference(canonical_uri)?;
                let provider = match reference.provider {
                    Provider::Twitch => "twitch",
                    Provider::YouTube => "youtube",
                    Provider::Medal => "medal",
                    Provider::Discord => return Err(Error::Forbidden),
                };
                json!([provider, reference.source_id, creator])
            }
            Source::Link { canonical_uri } => {
                let (provider, source_id) = link_provider(canonical_uri)?;
                json!(["link", provider, source_id])
            }
        };
        Ok(crate::sha256(&serde_json::to_vec(&data)?))
    }
}
pub trait SubmissionAuthority: Send + Sync {
    fn intent(&self, principal: &Principal, operation: Uuid) -> Result<Intent>;
    fn recheck_intent(&self, principal: &Principal, operation: Uuid) -> Result<Intent>;
    fn bind_upload(&self, principal: &Principal, operation: Uuid, upload: Uuid) -> Result<()>;
    fn record_verified(
        &self,
        principal: &Principal,
        intent: &Intent,
        asset: &Asset,
        provenance: &str,
        scan_policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<()>;
    fn reviewed(
        &self,
        principal: &Principal,
        intent: &Intent,
        asset: &Asset,
        provenance: &str,
        scan_policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<bool>;
}
struct IntentGate<'a> {
    authority: &'a dyn SubmissionAuthority,
    principal: &'a Principal,
    intent: &'a Intent,
}
impl IntentGate<'_> {
    fn verify(&self, check: &Check<'_>, current: impl FnOnce() -> Result<Intent>) -> Result<()> {
        if check.action != Action::Import
            || check.principal != self.principal
            || check.resource != self.intent.operation
            || check
                .revision
                .is_some_and(|rev| rev != self.intent.revision)
            || check.lease.is_some()
        {
            return Err(Error::Forbidden);
        }
        let current = current()?;
        current.validate(self.intent.operation)?;
        if current != *self.intent {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}
impl Gate for IntentGate<'_> {
    fn allowed(&self, check: &Check<'_>) -> Result<()> {
        self.verify(check, || {
            self.authority.intent(self.principal, self.intent.operation)
        })
    }
    fn recheck(&self, check: &Check<'_>) -> Result<()> {
        self.verify(check, || {
            self.authority
                .recheck_intent(self.principal, self.intent.operation)
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub version: u8,
    pub key_version: u32,
    pub tenant: String,
    pub actor_binding: String,
    pub actor_key_version: u32,
    pub operation: Uuid,
    pub revision: u64,
    pub rights_binding: String,
    pub provenance: String,
    pub scan_policy: ScanPolicy,
    pub asset: Uuid,
    pub digest: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub source_created_at: Option<String>,
    pub expires_at: u64,
}
pub struct VerifiedReceipt(Receipt);
impl VerifiedReceipt {
    pub fn receipt(&self) -> &Receipt {
        &self.0
    }
}
pub struct ReceiptSigner {
    version: u32,
    key: Vec<u8>,
}
impl ReceiptSigner {
    pub fn new(version: u32, key: Vec<u8>) -> Result<Self> {
        if version == 0 || key.len() != 32 {
            return Err(Error::Invalid);
        }
        Ok(Self { version, key })
    }
    fn claim(
        &self,
        p: &Principal,
        i: &Intent,
        a: &Asset,
        scan_policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<Receipt> {
        p.validate()?;
        i.validate(i.operation)?;
        validate_scan_policy(i, scan_policy)?;
        validate_created_at(i, source_created_at)?;
        if !crate::valid_sha(&a.checksum) || a.asset_ref.is_nil() || a.size_bytes == 0 {
            return Err(Error::Invalid);
        }
        let duration_ms = a
            .native
            .duration_ms
            .filter(|v| *v > 0)
            .ok_or(Error::Invalid)?;
        if a.native.width.min(a.native.height) < 720 || a.native.width.max(a.native.height) < 1280 {
            return Err(Error::Invalid);
        }
        Ok(Receipt {
            version: 2,
            key_version: self.version,
            tenant: p.guild_id.clone(),
            actor_binding: i.actor_binding.clone(),
            actor_key_version: i.actor_key_version,
            operation: i.operation,
            revision: i.revision,
            rights_binding: i.rights_binding.clone(),
            provenance: i.provenance()?,
            scan_policy,
            asset: a.asset_ref,
            digest: a.checksum.clone(),
            bytes: a.size_bytes,
            width: a.native.width,
            height: a.native.height,
            duration_ms,
            source_created_at: source_created_at.map(str::to_owned),
            expires_at: i.expires_at,
        })
    }
    fn mac(&self, data: &[u8]) -> Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).map_err(|_| Error::Invalid)?;
        mac.update(b"ccs-media-reviewed-receipt-v2\0");
        mac.update(data);
        Ok(mac)
    }
    fn sign(
        &self,
        p: &Principal,
        i: &Intent,
        a: &Asset,
        policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<String> {
        let data = serde_json::to_vec(&self.claim(p, i, a, policy, source_created_at)?)?;
        let signature = self.mac(&data)?.finalize().into_bytes();
        Ok(format!("{}.{}", hex::encode(data), hex::encode(signature)))
    }
    pub fn verify(
        &self,
        token: &str,
        p: &Principal,
        i: &Intent,
        a: &Asset,
        policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<Receipt> {
        if token.len() > 8192 {
            return Err(Error::Invalid);
        }
        let (payload, signature) = token.split_once('.').ok_or(Error::Invalid)?;
        let data = hex::decode(payload).map_err(|_| Error::Invalid)?;
        let sig = hex::decode(signature).map_err(|_| Error::Invalid)?;
        self.mac(&data)?
            .verify_slice(&sig)
            .map_err(|_| Error::Forbidden)?;
        let decoded: Receipt = serde_json::from_slice(&data).map_err(|_| Error::Invalid)?;
        if decoded != self.claim(p, i, a, policy, source_created_at)? {
            return Err(Error::Forbidden);
        }
        Ok(decoded)
    }
}
#[derive(Clone)]
pub struct SubmissionApi {
    pub worker: Arc<MediaWorker>,
    pub authority: Arc<dyn SubmissionAuthority>,
    pub providers: Arc<AuthorizedOriginals>,
    pub fetch: Arc<dyn Fetch>,
    pub signer: Arc<ReceiptSigner>,
}
impl SubmissionApi {
    pub fn router(self) -> Router {
        let prefix = "/api/community-clips/v1/guilds/{guild}/submission-media/{operation}";
        Router::new()
            .route(&format!("{prefix}/uploads"), post(create))
            .route(
                &format!("{prefix}/uploads/{{upload}}"),
                get(offset).patch(chunk),
            )
            .route(
                &format!("{prefix}/uploads/{{upload}}/complete"),
                post(complete),
            )
            .route(&format!("{prefix}/provider"), post(import_provider))
            .route(&format!("{prefix}/receipts/{{asset}}"), get(reviewed))
            .layer(DefaultBodyLimit::max(crate::store::CHUNK_BYTES as usize))
            .with_state(self)
    }
    fn intent(&self, p: &Principal, op: Uuid) -> Result<Intent> {
        p.validate()?;
        let i = self.authority.intent(p, op)?;
        i.validate(op)?;
        Ok(i)
    }
    fn gate<'a>(&'a self, p: &'a Principal, i: &'a Intent) -> IntentGate<'a> {
        IntentGate {
            authority: self.authority.as_ref(),
            principal: p,
            intent: i,
        }
    }
    fn record(&self, p: &Principal, i: &Intent, a: &Asset) -> Result<()> {
        self.gate(p, i).allowed(&Check {
            principal: p,
            action: Action::Import,
            resource: i.operation,
            revision: Some(i.revision),
            asset: Some(a.asset_ref),
            lease: None,
        })?;
        if matches!(i.source, Source::Upload { .. }) {
            let status = self.bound_file_status(p, i)?;
            let saved = status.completed.as_ref().ok_or(Error::Conflict)?;
            if saved.asset_ref != a.asset_ref
                || saved.checksum != a.checksum
                || saved.size_bytes != a.size_bytes
            {
                return Err(Error::Conflict);
            }
        }
        let policy = self
            .worker
            .store
            .web_scan_proof(p, i.operation, a.asset_ref)?;
        if matches!(i.source, Source::Upload { .. } | Source::Link { .. })
            && policy != crate::scan::ScanPolicy::ReputationRequired
        {
            return Err(Error::Forbidden);
        }
        let created_at = self
            .worker
            .store
            .web_source_created_at(p, i.operation, a.asset_ref)?;
        validate_created_at(i, created_at.as_deref())?;
        self.authority
            .record_verified(p, i, a, &i.provenance()?, policy, created_at.as_deref())
    }
    pub fn current_intent(&self, p: &Principal, op: Uuid) -> Result<Intent> {
        self.intent(p, op)
    }
    pub fn begin_file(&self, p: &Principal, op: Uuid) -> Result<crate::store::UploadStatus> {
        let i = self.intent(p, op)?;
        let (bytes, sha) = manual(&i)?;
        if i.upload_id.is_some() {
            return self.bound_file_status(p, &i);
        }
        let created = self.worker.store.create_original(
            p,
            CreateUpload {
                project_id: op,
                project_revision: i.revision,
                kind: Kind::Original,
                filename: "original-media".into(),
                size_bytes: bytes,
                sha256: Some(sha),
                operation_key: op,
            },
            &self.gate(p, &i),
        )?;
        self.authority.bind_upload(p, op, created.upload_id)?;
        let bound = self.intent(p, op)?;
        if bound.upload_id != Some(created.upload_id) {
            return Err(Error::Conflict);
        }
        self.bound_file_status(p, &bound)
    }
    fn bound_file_status(&self, p: &Principal, i: &Intent) -> Result<crate::store::UploadStatus> {
        manual(i)?;
        let expected = i.upload_id.ok_or(Error::Forbidden)?;
        let status =
            self.worker
                .store
                .original_status(p, i.operation, i.revision, &self.gate(p, i))?;
        if status.upload_id != expected {
            return Err(Error::Conflict);
        }
        Ok(status)
    }
    pub fn file_status(&self, p: &Principal, op: Uuid) -> Result<crate::store::UploadStatus> {
        let i = self.intent(p, op)?;
        self.bound_file_status(p, &i)
    }
    pub fn append_file(
        &self,
        p: &Principal,
        op: Uuid,
        offset: u64,
        bytes: &[u8],
    ) -> Result<crate::store::UploadStatus> {
        let i = self.intent(p, op)?;
        manual(&i)?;
        let gate = self.gate(p, &i);
        let status = self.bound_file_status(p, &i)?;
        self.worker
            .store
            .append(p, op, status.upload_id, offset, bytes, &gate)
    }
    pub fn complete_file(&self, p: &Principal, op: Uuid) -> Result<Asset> {
        let i = self.intent(p, op)?;
        manual(&i)?;
        let gate = self.gate(p, &i);
        let status = self.bound_file_status(p, &i)?;
        let asset =
            self.worker
                .store
                .complete(p, op, status.upload_id, &self.worker.probe, &gate)?;
        self.record(p, &i, &asset)?;
        Ok(asset)
    }
    fn provider_identity(i: &Intent) -> Result<String> {
        Ok(crate::sha256(
            format!(
                "ccs-web-provider:{}:{}:{}:{}",
                i.operation,
                i.revision,
                i.rights_binding,
                i.provenance()?
            )
            .as_bytes(),
        ))
    }
    pub fn provider_status(&self, p: &Principal, op: Uuid) -> Result<Option<Asset>> {
        let i = self.intent(p, op)?;
        if !matches!(i.source, Source::Provider { .. }) {
            return Err(Error::Invalid);
        }
        self.worker.store.web_import_receipt(
            p,
            op,
            &Self::provider_identity(&i)?,
            i.revision,
            &self.gate(p, &i),
        )
    }
    pub fn import_provider(&self, p: &Principal, op: Uuid) -> Result<Asset> {
        let i = self.intent(p, op)?;
        let Source::Provider {
            canonical_uri,
            creator,
        } = &i.source
        else {
            return Err(Error::Invalid);
        };
        let gate = self.gate(p, &i);
        let check = Check {
            principal: p,
            action: Action::Import,
            resource: op,
            revision: Some(i.revision),
            asset: None,
            lease: None,
        };
        let _slot = self.worker.store.slot()?;
        let identity = Self::provider_identity(&i)?;
        if let Some(asset) = self
            .worker
            .store
            .web_import_receipt(p, op, &identity, i.revision, &gate)?
        {
            self.record(p, &i, &asset)?;
            return Ok(asset);
        }
        gate.allowed(&check)?;
        let reference = provider_reference(canonical_uri)?;
        let (original, policy) =
            self.providers
                .resolve_reference_with_scan(&reference, creator, "2132205352")?;
        let url = url::Url::parse(&original.url).map_err(|_| Error::Invalid)?;
        let host = url.host_str().ok_or(Error::Invalid)?.to_owned();
        let url = authorized_original(url.as_str(), &[host])?;
        let mut spool =
            self.worker
                .store
                .reserve_import(p, op, original.expected_bytes, &check, &gate)?;
        self.fetch.fetch(
            &url,
            original.expected_bytes,
            self.worker.store.max_upload(),
            spool.as_file_mut(),
            &gate,
            &check,
        )?;
        spool.as_file_mut().flush()?;
        if spool.as_file().metadata()?.len() != original.expected_bytes {
            return Err(Error::Invalid);
        }
        let created_at = original.source_created_at.ok_or(Error::Provider)?;
        validate_created_at(&i, Some(&created_at))?;
        let asset = self.worker.store.finish_reserved_web_import(
            p,
            op,
            &identity,
            &spool,
            &self.worker.probe,
            i.revision,
            &gate,
            policy,
            created_at,
        )?;
        self.record(p, &i, &asset)?;
        Ok(asset)
    }
    fn link_identity(i: &Intent) -> Result<String> {
        if !matches!(i.source, Source::Link { .. }) {
            return Err(Error::Invalid);
        }
        Ok(crate::sha256(
            format!(
                "ccs-web-link:{}:{}:{}:{}",
                i.operation,
                i.revision,
                i.rights_binding,
                i.provenance()?
            )
            .as_bytes(),
        ))
    }
    pub fn link_status(&self, p: &Principal, op: Uuid) -> Result<Option<Asset>> {
        let i = self.intent(p, op)?;
        let identity = Self::link_identity(&i)?;
        let gate = self.gate(p, &i);
        match self
            .worker
            .store
            .web_import_receipt(p, op, &identity, i.revision, &gate)?
        {
            Some(asset) => {
                self.record(p, &i, &asset)?;
                Ok(Some(asset))
            }
            None => Ok(None),
        }
    }
    pub fn import_link(
        &self,
        p: &Principal,
        op: Uuid,
        bytes: u64,
        max_duration_ms: u64,
        body: &mut dyn std::io::Read,
    ) -> Result<LinkImport> {
        let i = self.intent(p, op)?;
        let identity = Self::link_identity(&i)?;
        let gate = self.gate(p, &i);
        let check = Check {
            principal: p,
            action: Action::Import,
            resource: op,
            revision: Some(i.revision),
            asset: None,
            lease: None,
        };
        let _slot = match self.worker.store.slot() {
            Err(Error::Busy) => return Ok(LinkImport::Capacity),
            slot => slot?,
        };
        if let Some(asset) = self
            .worker
            .store
            .web_import_receipt(p, op, &identity, i.revision, &gate)?
        {
            self.record(p, &i, &asset)?;
            return Ok(LinkImport::Imported(asset));
        }
        gate.allowed(&check)?;
        if bytes == 0 || bytes > self.worker.store.max_upload() {
            return Err(Error::Limit);
        }
        let mut spool = match self
            .worker
            .store
            .reserve_import(p, op, bytes, &check, &gate)
        {
            Err(Error::Limit | Error::Busy) => return Ok(LinkImport::Capacity),
            spool => spool?,
        };
        spool.bound_duration(max_duration_ms);
        let copied = std::io::copy(
            &mut std::io::Read::take(body, bytes.saturating_add(1)),
            spool.as_file_mut(),
        )?;
        spool.as_file_mut().flush()?;
        if copied != bytes || spool.as_file().metadata()?.len() != bytes {
            return Err(Error::Invalid);
        }
        let Some(asset) = self.worker.store.finish_reserved_discord_import(
            p,
            op,
            &identity,
            &spool,
            &self.worker.probe,
            Some(i.revision),
            &gate,
            None,
        )?
        else {
            return Ok(LinkImport::TooLong);
        };
        self.record(p, &i, &asset)?;
        Ok(LinkImport::Imported(asset))
    }
    pub fn reviewed_receipt(&self, p: &Principal, op: Uuid, asset: Uuid) -> Result<String> {
        let i = self.intent(p, op)?;
        let a = self
            .worker
            .store
            .submission_receipt(p, Some(op), asset, &self.gate(p, &i))?;
        let policy = self.worker.store.web_scan_proof(p, op, asset)?;
        let created_at = self.worker.store.web_source_created_at(p, op, asset)?;
        validate_created_at(&i, created_at.as_deref())?;
        if matches!(i.source, Source::Upload { .. } | Source::Link { .. })
            && policy != crate::scan::ScanPolicy::ReputationRequired
        {
            return Err(Error::Forbidden);
        }
        if !self
            .authority
            .reviewed(p, &i, &a, &i.provenance()?, policy, created_at.as_deref())?
        {
            return Err(Error::Forbidden);
        }
        self.signer.sign(p, &i, &a, policy, created_at.as_deref())
    }
    pub fn verify_reviewed_receipt(
        &self,
        p: &Principal,
        op: Uuid,
        asset: Uuid,
        token: &str,
    ) -> Result<VerifiedReceipt> {
        let i = self.intent(p, op)?;
        let a = self
            .worker
            .store
            .submission_receipt(p, Some(op), asset, &self.gate(p, &i))?;
        let policy = self.worker.store.web_scan_proof(p, op, asset)?;
        let created_at = self.worker.store.web_source_created_at(p, op, asset)?;
        validate_created_at(&i, created_at.as_deref())?;
        if matches!(i.source, Source::Upload { .. } | Source::Link { .. })
            && policy != crate::scan::ScanPolicy::ReputationRequired
        {
            return Err(Error::Forbidden);
        }
        if !self
            .authority
            .reviewed(p, &i, &a, &i.provenance()?, policy, created_at.as_deref())?
        {
            return Err(Error::Forbidden);
        }
        Ok(VerifiedReceipt(self.signer.verify(
            token,
            p,
            &i,
            &a,
            policy,
            created_at.as_deref(),
        )?))
    }
}
fn principal(guild: &str, v: VerifiedMedia) -> Result<Principal> {
    if v.0.guild_id != guild {
        return Err(Error::NotFound);
    }
    v.0.validate()?;
    Ok(v.0)
}
fn reply(result: Result<serde_json::Value>) -> Response {
    let mut r = match result {
        Ok(v) => Json(json!({"data":v})).into_response(),
        Err(e) => crate::api::err(e),
    };
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    r
}
async fn run(f: impl FnOnce() -> Result<serde_json::Value> + Send + 'static) -> Response {
    reply(
        tokio::task::spawn_blocking(f)
            .await
            .unwrap_or(Err(Error::Storage)),
    )
}
fn manual(i: &Intent) -> Result<(u64, String)> {
    match &i.source {
        Source::Upload { bytes, sha256 } => Ok((*bytes, sha256.clone())),
        _ => Err(Error::Invalid),
    }
}
async fn create(
    State(a): State<SubmissionApi>,
    Path((guild, op)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let u = a.begin_file(&p, op)?;
        Ok(json!({"upload_id":u.upload_id,"offset":u.offset,"chunk_bytes":u.chunk_bytes}))
    })
    .await
}
async fn offset(
    State(a): State<SubmissionApi>,
    Path((guild, op, upload)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let u = a.file_status(&p, op)?;
        if u.upload_id != upload {
            return Err(Error::NotFound);
        }
        Ok(json!({"upload_id":upload,"offset":u.offset,"chunk_bytes":u.chunk_bytes}))
    })
    .await
}
async fn chunk(
    State(a): State<SubmissionApi>,
    Path((guild, op, upload)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
    bytes: Bytes,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        if a.file_status(&p, op)?.upload_id != upload {
            return Err(Error::NotFound);
        }
        if h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
            != Some("application/offset+octet-stream")
        {
            return Err(Error::Invalid);
        }
        let raw = h
            .get("upload-offset")
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Invalid)?;
        let offset = raw.parse::<u64>().map_err(|_| Error::Invalid)?;
        if offset.to_string() != raw {
            return Err(Error::Invalid);
        }
        let u = a.append_file(&p, op, offset, &bytes)?;
        Ok(json!({"offset":u.offset}))
    })
    .await
}
async fn complete(
    State(a): State<SubmissionApi>,
    Path((guild, op, upload)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        if a.file_status(&p, op)?.upload_id != upload {
            return Err(Error::NotFound);
        }
        let asset = a.complete_file(&p, op)?;
        Ok(json!({"asset_ref":asset.asset_ref,"state":"pending_review"}))
    })
    .await
}
async fn import_provider(
    State(a): State<SubmissionApi>,
    Path((guild, op)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let asset = a.import_provider(&p, op)?;
        Ok(json!({"asset_ref":asset.asset_ref,"state":"pending_review"}))
    })
    .await
}
async fn reviewed(
    State(a): State<SubmissionApi>,
    Path((guild, op, asset)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        Ok(json!({"receipt":a.reviewed_receipt(&p,op,asset)?}))
    })
    .await
}

#[async_trait::async_trait]
pub trait IntentPolicy: Send + Sync {
    async fn prepare(&self, p: &Principal) -> Result<()>;
    async fn prepare_review(&self, reviewer: &Principal, op: Uuid) -> Result<()>;
    async fn current(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        p: &Principal,
        op: Uuid,
    ) -> Result<Intent>;
    async fn bind_upload(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        p: &Principal,
        operation: Uuid,
        upload: Uuid,
    ) -> Result<()>;
    async fn review(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        reviewer: &Principal,
        op: Uuid,
        asset: Uuid,
    ) -> Result<(Intent, u32, String)>;
}
#[derive(Clone)]
pub struct PgSubmissionAuthority {
    pool: sqlx::PgPool,
    runtime: tokio::runtime::Handle,
    policy: Arc<dyn IntentPolicy>,
    guild: String,
}
fn db(_: sqlx::Error) -> Error {
    Error::Storage
}
fn integer(n: u64) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Limit)
}
fn validate_scan_policy(i: &Intent, policy: ScanPolicy) -> Result<&'static str> {
    match policy {
        ScanPolicy::ReputationRequired => Ok("reputation_required"),
        ScanPolicy::VerifiedDirect if matches!(&i.source,Source::Provider{canonical_uri,..} if provider_reference(canonical_uri).is_ok_and(|r|matches!(r.provider,Provider::Twitch|Provider::YouTube))) => {
            Ok("verified_direct")
        }
        _ => Err(Error::Forbidden),
    }
}
fn validate_created_at(i: &Intent, created_at: Option<&str>) -> Result<()> {
    match (&i.source, created_at) {
        (Source::Upload { .. } | Source::Link { .. }, None) => Ok(()),
        (Source::Provider { .. }, Some(t))
            if t.len() >= 20
                && t.len() <= 40
                && t.bytes()
                    .all(|b| b.is_ascii_digit() || b"-:T.Z+".contains(&b)) =>
        {
            Ok(())
        }
        _ => Err(Error::Forbidden),
    }
}
fn source_fields(i: &Intent, asset: Uuid) -> Result<(&'static str, String)> {
    match &i.source {
        Source::Upload { .. } | Source::Link { .. } => Ok(("upload", asset.to_string())),
        Source::Provider { canonical_uri, .. } => {
            let reference = provider_reference(canonical_uri)?;
            Ok((
                match reference.provider {
                    Provider::Twitch => "twitch",
                    Provider::YouTube => "youtube",
                    Provider::Medal => "medal",
                    Provider::Discord => return Err(Error::Forbidden),
                },
                reference.source_id,
            ))
        }
    }
}
impl PgSubmissionAuthority {
    pub fn new(
        pool: sqlx::PgPool,
        runtime: tokio::runtime::Handle,
        policy: Arc<dyn IntentPolicy>,
        guild: String,
    ) -> Result<Self> {
        if !crate::snowflake(&guild) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            pool,
            runtime,
            policy,
            guild,
        })
    }
    async fn lock(&self, p: &Principal) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
        self.open(p, false).await
    }
    async fn snapshot(&self, p: &Principal) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
        self.open(p, true).await
    }
    async fn open(
        &self,
        p: &Principal,
        read_only: bool,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
        p.validate()?;
        if p.guild_id != self.guild {
            return Err(Error::NotFound);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query(if read_only {
            "SET TRANSACTION READ ONLY"
        } else {
            "SELECT community_clips.lock_privacy_fence()"
        })
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let enabled: bool = sqlx::query_scalar(if read_only {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1"
        } else {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
        })
        .bind(&self.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        if !enabled {
            return Err(Error::Forbidden);
        }
        Ok(tx)
    }
    pub fn approve_review(&self, reviewer: &Principal, op: Uuid, asset: Uuid) -> Result<()> {
        self.runtime.block_on(async{
            self.policy.prepare_review(reviewer,op).await?;
            let mut tx=self.lock(reviewer).await?;
            let (i,version,binding)=self.policy.review(&mut tx,reviewer,op,asset).await?;
            i.validate(op)?;
            if version==0||!crate::valid_sha(&binding){return Err(Error::Forbidden);}
            let count=sqlx::query("UPDATE community_clips.web_media_receipts w SET reviewed_at=coalesce(reviewed_at,clock_timestamp()),reviewer_key_version=coalesce(reviewer_key_version,$8),reviewer_binding=coalesce(reviewer_binding,$9) WHERE guild_id=$1 AND operation_id=$2 AND asset_ref=$3 AND intent_revision=$4 AND actor_key_version=$5 AND actor_binding=$6 AND rights_binding=$7 AND provenance=$10 AND expires_epoch=$11 AND consumed_at IS NULL AND (reviewed_at IS NULL OR (reviewer_key_version=$8 AND reviewer_binding=$9)) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text)")
                .bind(&self.guild).bind(op).bind(asset).bind(integer(i.revision)?).bind(i32::try_from(i.actor_key_version).map_err(|_|Error::Invalid)?)
                .bind(&i.actor_binding).bind(&i.rights_binding).bind(i32::try_from(version).map_err(|_|Error::Invalid)?).bind(&binding)
                .bind(i.provenance()?).bind(integer(i.expires_at)?).execute(&mut *tx).await.map_err(db)?.rows_affected();
            if count!=1{return Err(Error::Conflict);}
            tx.commit().await.map_err(db)?;Ok(())
        })
    }
}
impl SubmissionAuthority for PgSubmissionAuthority {
    fn intent(&self, p: &Principal, op: Uuid) -> Result<Intent> {
        self.runtime.block_on(async {
            self.policy.prepare(p).await?;
            let mut tx = self.lock(p).await?;
            let i = self.policy.current(&mut tx, p, op).await?;
            i.validate(op)?;
            tx.commit().await.map_err(db)?;
            Ok(i)
        })
    }
    fn recheck_intent(&self, p: &Principal, op: Uuid) -> Result<Intent> {
        self.runtime.block_on(async {
            let mut tx = self.snapshot(p).await?;
            let i = self.policy.current(&mut tx, p, op).await?;
            i.validate(op)?;
            tx.commit().await.map_err(db)?;
            Ok(i)
        })
    }
    fn bind_upload(&self, p: &Principal, op: Uuid, upload: Uuid) -> Result<()> {
        if upload.is_nil() {
            return Err(Error::Invalid);
        }
        self.runtime.block_on(async {
            self.policy.prepare(p).await?;
            let mut tx = self.lock(p).await?;
            let before = self.policy.current(&mut tx, p, op).await?;
            before.validate(op)?;
            manual(&before)?;
            if before.upload_id.is_some_and(|id| id != upload) {
                return Err(Error::Conflict);
            }
            self.policy.bind_upload(&mut tx, p, op, upload).await?;
            let after = self.policy.current(&mut tx, p, op).await?;
            let mut expected = before;
            expected.upload_id = Some(upload);
            if after != expected {
                return Err(Error::Conflict);
            }
            tx.commit().await.map_err(db)
        })
    }
    fn record_verified(
        &self,
        p: &Principal,
        i: &Intent,
        a: &Asset,
        provenance: &str,
        scan_policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<()> {
        let policy = validate_scan_policy(i, scan_policy)?;
        validate_created_at(i, source_created_at)?;
        self.runtime.block_on(async{
            self.policy.prepare(p).await?;
            let mut tx=self.lock(p).await?;
            let current=self.policy.current(&mut tx,p,i.operation).await?;
            current.validate(i.operation)?;
            if current!=*i || provenance!=i.provenance()? || !crate::valid_sha(&a.checksum)
                || a.asset_ref.is_nil() || a.size_bytes==0 {return Err(Error::Conflict);}
            if let Source::Upload{bytes,sha256}=&i.source {
                if *bytes!=a.size_bytes||sha256!=&a.checksum{return Err(Error::Conflict);}
            }
            let (provider,source)=source_fields(i,a.asset_ref)?;
            let duration=integer(a.native.duration_ms.filter(|v|*v>0).ok_or(Error::Invalid)?)?;
            let width=i32::try_from(a.native.width).map_err(|_|Error::Invalid)?;
            let height=i32::try_from(a.native.height).map_err(|_|Error::Invalid)?;
            if width.min(height)<720 || width.max(height)<1280 {return Err(Error::Invalid);}
            let version=i32::try_from(i.actor_key_version).map_err(|_|Error::Invalid)?;
            sqlx::query("INSERT INTO community_clips.web_media_receipts(guild_id,operation_id,intent_revision,actor_key_version,actor_binding,rights_binding,provenance,provider,source_id,asset_ref,digest,bytes,duration_ms,expires_epoch,scan_policy,width,height,source_created_at) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18 WHERE ($18::text IS NULL OR ($18::text)::timestamptz<=clock_timestamp()) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$10::uuid::text) ON CONFLICT DO NOTHING")
                .bind(&self.guild).bind(i.operation).bind(integer(i.revision)?).bind(version).bind(&i.actor_binding).bind(&i.rights_binding)
                .bind(provenance).bind(provider).bind(&source).bind(a.asset_ref).bind(&a.checksum).bind(integer(a.size_bytes)?).bind(duration).bind(integer(i.expires_at)?).bind(policy).bind(width).bind(height).bind(source_created_at)
                .execute(&mut *tx).await.map_err(db)?;
            let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE guild_id=$1 AND operation_id=$2 AND intent_revision=$3 AND actor_key_version=$4 AND actor_binding=$5 AND rights_binding=$6 AND provenance=$7 AND provider=$8 AND source_id=$9 AND asset_ref=$10 AND digest=$11 AND bytes=$12 AND duration_ms=$13 AND expires_epoch=$14 AND scan_policy=$15 AND width=$16 AND height=$17 AND source_created_at IS NOT DISTINCT FROM $18 AND consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text))")
                .bind(&self.guild).bind(i.operation).bind(integer(i.revision)?).bind(version).bind(&i.actor_binding).bind(&i.rights_binding)
                .bind(provenance).bind(provider).bind(&source).bind(a.asset_ref).bind(&a.checksum).bind(integer(a.size_bytes)?).bind(duration).bind(integer(i.expires_at)?).bind(policy).bind(width).bind(height).bind(source_created_at)
                .fetch_one(&mut *tx).await.map_err(db)?;
            if !same{return Err(Error::Conflict);}
            tx.commit().await.map_err(db)?;Ok(())
        })
    }
    fn reviewed(
        &self,
        p: &Principal,
        i: &Intent,
        a: &Asset,
        provenance: &str,
        scan_policy: ScanPolicy,
        source_created_at: Option<&str>,
    ) -> Result<bool> {
        let policy = validate_scan_policy(i, scan_policy)?;
        validate_created_at(i, source_created_at)?;
        self.runtime.block_on(async{
            self.policy.prepare(p).await?;
            let mut tx=self.lock(p).await?;
            let current=self.policy.current(&mut tx,p,i.operation).await?;
            current.validate(i.operation)?;
            if current!=*i||provenance!=i.provenance()?{return Err(Error::Conflict);}
            let result:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE guild_id=$1 AND operation_id=$2 AND intent_revision=$3 AND actor_key_version=$4 AND actor_binding=$5 AND rights_binding=$6 AND provenance=$7 AND asset_ref=$8 AND digest=$9 AND bytes=$10 AND expires_epoch=$11 AND scan_policy=$12 AND width=$13 AND height=$14 AND duration_ms=$15 AND source_created_at IS NOT DISTINCT FROM $16 AND reviewed_at IS NOT NULL AND consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text))")
                .bind(&self.guild).bind(i.operation).bind(integer(i.revision)?).bind(i32::try_from(i.actor_key_version).map_err(|_|Error::Invalid)?)
                .bind(&i.actor_binding).bind(&i.rights_binding).bind(provenance).bind(a.asset_ref).bind(&a.checksum).bind(integer(a.size_bytes)?).bind(integer(i.expires_at)?).bind(policy).bind(i32::try_from(a.native.width).map_err(|_|Error::Invalid)?).bind(i32::try_from(a.native.height).map_err(|_|Error::Invalid)?).bind(integer(a.native.duration_ms.ok_or(Error::Invalid)?)?).bind(source_created_at)
                .fetch_one(&mut *tx).await.map_err(db)?;
            tx.commit().await.map_err(db)?;Ok(result)
        })
    }
}
pub async fn consume_reviewed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    current: &Intent,
    verified: &VerifiedReceipt,
    grant: Uuid,
    clip: Uuid,
) -> Result<()> {
    let receipt = verified.receipt();
    current.validate(receipt.operation)?;
    if receipt.version != 2
        || receipt.key_version == 0
        || receipt.tenant != tenant
        || receipt.revision != current.revision
        || receipt.actor_binding != current.actor_binding
        || receipt.actor_key_version != current.actor_key_version
        || receipt.rights_binding != current.rights_binding
        || receipt.provenance != current.provenance()?
        || receipt.expires_at != current.expires_at
        || grant.is_nil()
        || clip.is_nil()
        || receipt.asset.is_nil()
    {
        return Err(Error::Forbidden);
    }
    let policy = validate_scan_policy(current, receipt.scan_policy)?;
    validate_created_at(current, receipt.source_created_at.as_deref())?;
    let (provider, source) = source_fields(current, receipt.asset)?;
    let changed=sqlx::query("UPDATE community_clips.web_media_receipts w SET consumed_at=coalesce(consumed_at,clock_timestamp()),consumed_grant=$13,consumed_clip=$14 WHERE guild_id=$1 AND operation_id=$2 AND intent_revision=$3 AND actor_key_version=$4 AND actor_binding=$5 AND rights_binding=$6 AND provenance=$7 AND asset_ref=$8 AND digest=$9 AND bytes=$10 AND expires_epoch=$11 AND provider=$12 AND source_id=$15 AND scan_policy=$16 AND width=$17 AND height=$18 AND duration_ms=$19 AND source_created_at IS NOT DISTINCT FROM $20 AND reviewed_at IS NOT NULL AND expires_epoch>floor(extract(epoch from clock_timestamp()))::bigint AND (consumed_at IS NULL OR (consumed_grant=$13 AND consumed_clip=$14)) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text)")
        .bind(tenant).bind(receipt.operation).bind(integer(receipt.revision)?).bind(i32::try_from(receipt.actor_key_version).map_err(|_|Error::Invalid)?)
        .bind(&receipt.actor_binding).bind(&receipt.rights_binding).bind(&receipt.provenance).bind(receipt.asset).bind(&receipt.digest)
        .bind(integer(receipt.bytes)?).bind(integer(receipt.expires_at)?).bind(provider).bind(grant).bind(clip).bind(source).bind(policy).bind(i32::try_from(receipt.width).map_err(|_|Error::Invalid)?).bind(i32::try_from(receipt.height).map_err(|_|Error::Invalid)?).bind(integer(receipt.duration_ms)?).bind(receipt.source_created_at.as_deref())
        .execute(&mut **tx).await.map_err(db)?.rows_affected();
    if changed != 1 {
        return Err(Error::Conflict);
    }
    Ok(())
}
#[cfg(test)]
mod delta_media_receipt_tests {
    use super::*;
    fn fixture() -> (Principal, Intent, Asset) {
        let p = Principal {
            guild_id: "123".into(),
            actor_id: "discord:456".into(),
        };
        let a = Asset {
            asset_ref: Uuid::new_v4(),
            checksum: crate::sha256(b"media fixture"),
            size_bytes: 13,
            native: crate::probe::Native {
                width: 1280,
                height: 720,
                duration_ms: Some(1000),
                mime: "video/mp4".into(),
            },
        };
        let i = Intent {
            operation: Uuid::new_v4(),
            revision: 1,
            expires_at: now() + 600,
            actor_binding: "a".repeat(64),
            actor_key_version: 1,
            rights_binding: "b".repeat(64),
            upload_id: Some(Uuid::new_v4()),
            source: Source::Upload {
                bytes: a.size_bytes,
                sha256: a.checksum.clone(),
            },
        };
        (p, i, a)
    }
    #[test]
    fn receipt_binds_scope_revision_scan_and_exact_asset() {
        let (p, i, a) = fixture();
        let signer = ReceiptSigner::new(1, vec![7; 32]).unwrap();
        let signed = signer
            .sign(&p, &i, &a, ScanPolicy::ReputationRequired, None)
            .unwrap();
        assert!(signer
            .verify(&signed, &p, &i, &a, ScanPolicy::ReputationRequired, None)
            .is_ok());
        let mut changed = p.clone();
        changed.guild_id = "999".into();
        assert!(signer
            .verify(
                &signed,
                &changed,
                &i,
                &a,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = i.clone();
        changed.actor_binding = "c".repeat(64);
        assert!(signer
            .verify(
                &signed,
                &p,
                &changed,
                &a,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = i.clone();
        changed.upload_id = Some(Uuid::new_v4());
        assert!(signer
            .verify(
                &signed,
                &p,
                &changed,
                &a,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        changed.upload_id = None;
        assert!(signer
            .sign(&p, &changed, &a, ScanPolicy::ReputationRequired, None)
            .is_err());
        let mut changed = i.clone();
        changed.revision += 1;
        assert!(signer
            .verify(
                &signed,
                &p,
                &changed,
                &a,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = i.clone();
        changed.expires_at = now();
        assert!(signer
            .verify(
                &signed,
                &p,
                &changed,
                &a,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = a.clone();
        changed.native.duration_ms = Some(999);
        assert!(signer
            .verify(
                &signed,
                &p,
                &i,
                &changed,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = a.clone();
        changed.native.width = 1920;
        assert!(signer
            .verify(
                &signed,
                &p,
                &i,
                &changed,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        let mut changed = a.clone();
        changed.asset_ref = Uuid::new_v4();
        assert!(signer
            .verify(
                &signed,
                &p,
                &i,
                &changed,
                ScanPolicy::ReputationRequired,
                None
            )
            .is_err());
        assert!(signer
            .verify(&signed, &p, &i, &a, ScanPolicy::VerifiedDirect, None)
            .is_err());
        assert!(signer
            .verify(&signed, &p, &i, &a, ScanPolicy::Legacy, None)
            .is_err());
        assert!(ReceiptSigner::new(2, vec![7; 32])
            .unwrap()
            .verify(&signed, &p, &i, &a, ScanPolicy::ReputationRequired, None)
            .is_err());
        assert!(ReceiptSigner::new(1, vec![8; 32])
            .unwrap()
            .verify(&signed, &p, &i, &a, ScanPolicy::ReputationRequired, None)
            .is_err());
    }
    #[test]
    fn provider_receipt_requires_and_binds_observed_creation_time() {
        let (p, mut i, a) = fixture();
        i.upload_id = None;
        i.source = Source::Provider {
            canonical_uri: "https://clips.twitch.tv/Fixture".into(),
            creator: "123".into(),
        };
        let signer = ReceiptSigner::new(1, vec![7; 32]).unwrap();
        assert!(signer
            .sign(&p, &i, &a, ScanPolicy::VerifiedDirect, None)
            .is_err());
        let observed = "2026-01-01T00:00:00Z";
        let token = signer
            .sign(&p, &i, &a, ScanPolicy::VerifiedDirect, Some(observed))
            .unwrap();
        assert!(signer
            .verify(
                &token,
                &p,
                &i,
                &a,
                ScanPolicy::VerifiedDirect,
                Some(observed)
            )
            .is_ok());
        assert!(signer
            .verify(
                &token,
                &p,
                &i,
                &a,
                ScanPolicy::VerifiedDirect,
                Some("2026-01-02T00:00:00Z")
            )
            .is_err());
    }
    #[test]
    fn medal_and_manual_cannot_claim_verified_direct() {
        let (_, mut i, _) = fixture();
        assert!(validate_scan_policy(&i, ScanPolicy::VerifiedDirect).is_err());
        i.upload_id = None;
        i.source = Source::Provider {
            canonical_uri: "https://medal.tv/games/deadlock/clips/Example".into(),
            creator: "fixture".into(),
        };
        assert!(validate_scan_policy(&i, ScanPolicy::VerifiedDirect).is_err());
        i.upload_id = None;
        i.source = Source::Provider {
            canonical_uri: "https://clips.twitch.tv/Fixture".into(),
            creator: "123".into(),
        };
        assert!(validate_scan_policy(&i, ScanPolicy::VerifiedDirect).is_ok());
    }
}
