//! Worker interfaces aligned with A's actual attestation DTOs and C's attachment port.
//! The authority implementation must check a fresh central grant/lease and actor role.
use crate::ingress::{authorized_original, discord_original, Fetch};
use crate::probe::Sandbox;
use crate::store::{Asset, Store};
use crate::{authorize, sha256, snowflake, Action, Check, Error, Gate, Kind, Principal, Result};
use serde::{Deserialize, Serialize};
use std::{io::Write, time::Duration};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize)]
pub struct Source {
    pub clip_id: Uuid,
    pub revision: u64,
    pub guild_id: String,
    pub provider: String,
    pub source_id: String,
    pub broadcaster_id: Option<String>,
    pub game_id: String,
    pub source_uri: Option<String>,
    pub grant_id: Uuid,
    pub grant_revision: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct NativeAttestation {
    pub clip_id: Uuid,
    pub revision: u64,
    pub width: u32,
    pub height: u32,
    pub checksum: String,
    pub asset_ref: Uuid,
}
#[derive(Clone, Debug, Serialize)]
pub struct UploadAttestation {
    pub upload_id: Uuid,
    pub project_id: Uuid,
    pub project_revision: u64,
    pub kind: Kind,
    pub sha256: String,
    pub asset_ref: Uuid,
    pub size_bytes: String,
}
pub trait Central: Send + Sync {
    fn sources(&self, guild: &str) -> Result<Vec<Source>>;
    fn native(&self, guild: &str, attestation: &NativeAttestation) -> Result<()>;
    fn native_leased(&self, guild: &str, a: &NativeAttestation, lease: &str) -> Result<()> {
        let _ = lease;
        self.native(guild, a)
    }
    fn upload(&self, guild: &str, attestation: &UploadAttestation) -> Result<()>;
}
/// Existing secret-manager token passed into constructor; no token files, no
/// Debug or raw HTTP errors. Loopback HTTP or approved HTTPS only.
pub struct Broker {
    client: reqwest::blocking::Client,
    base: url::Url,
    guild: String,
    token: String,
}
impl Broker {
    pub fn new(base: &str, guild: String, token: String) -> Result<Self> {
        let base = url::Url::parse(base).map_err(|_| Error::Invalid)?;
        if !snowflake(&guild)
            || token.is_empty()
            || base.username() != ""
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path() != "/"
            || !(base.scheme() == "https"
                || (base.scheme() == "http"
                    && matches!(base.host_str(), Some("127.0.0.1" | "[::1]"))))
        {
            return Err(Error::Invalid);
        }
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| Error::Storage)?;
        Ok(Self {
            client,
            base,
            guild,
            token,
        })
    }
    fn request(
        &self,
        guild: &str,
        route: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        if guild != self.guild {
            return Err(Error::Forbidden);
        }
        let url = self
            .base
            .join(&format!("internal/master/v1/community-clips/{route}"))
            .map_err(|_| Error::Invalid)?;
        let r = match body {
            Some(b) => self.client.post(url).json(&b),
            None => self.client.get(url),
        }
        .header("X-Internal-Token", &self.token)
        .send()
        .map_err(|_| Error::Provider)?;
        if !r.status().is_success() {
            return Err(match r.status().as_u16() {
                401 | 403 | 409 => Error::Forbidden,
                404 => Error::NotFound,
                422 => Error::Invalid,
                _ => Error::Provider,
            });
        }
        use std::io::Read;
        let mut bytes = Vec::new();
        r.take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Provider)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(Error::Limit);
        }
        let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Error::Provider)?;
        v.get("data").cloned().ok_or(Error::Provider)
    }
}
impl Central for Broker {
    fn sources(&self, guild: &str) -> Result<Vec<Source>> {
        let v: Vec<Source> = serde_json::from_value(self.request(guild, "sources", None)?)
            .map_err(|_| Error::Provider)?;
        if v.iter().any(|s| s.guild_id != guild) {
            return Err(Error::Forbidden);
        }
        Ok(v)
    }
    fn native(&self, _guild: &str, _a: &NativeAttestation) -> Result<()> {
        Err(Error::Forbidden)
    }
    fn native_leased(&self, guild: &str, a: &NativeAttestation, lease: &str) -> Result<()> {
        let token = Uuid::parse_str(lease).map_err(|_| Error::Forbidden)?;
        let mut body = serde_json::to_value(a)?;
        body["lease_token"] = serde_json::json!(token);
        let v = self.request(guild, "media/native", Some(body))?;
        if v["revision"].as_u64().is_none() {
            return Err(Error::Provider);
        }
        Ok(())
    }
    fn upload(&self, guild: &str, a: &UploadAttestation) -> Result<()> {
        let v = self.request(guild, "media/uploads", Some(serde_json::to_value(a)?))?;
        if v["verified"] != true
            || v["upload_id"].as_str() != Some(a.upload_id.to_string().as_str())
        {
            return Err(Error::Provider);
        }
        Ok(())
    }
}
/// Provider adapters resolve metadata via authorized API. No scraping or
/// unauthorised YouTube/Medal downloading. Unknown source => request original.
pub struct Original {
    pub url: String,
    pub expected_bytes: u64,
    pub identity: String,
}
pub trait OriginalResolver: Send + Sync {
    fn resolve(&self, source: &Source) -> Result<Original>;
}
pub struct MediaWorker {
    pub store: Store,
    pub probe: Sandbox,
}
impl MediaWorker {
    /// The C operation key is deterministic per authenticated interaction.
    pub fn discord_operation(key: &str) -> Result<Uuid> {
        let id = key
            .strip_prefix("discord:submission:")
            .filter(|s| snowflake(s))
            .ok_or(Error::Invalid)?;
        let mut bytes = [0u8; 16];
        let hash = hex::decode(sha256(format!("ccs-discord:{id}").as_bytes()))
            .map_err(|_| Error::Invalid)?;
        bytes.copy_from_slice(&hash[..16]);
        // UUID variant/version bits for an opaque, deterministic application ID.
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Ok(Uuid::from_bytes(bytes))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn import_discord(
        &self,
        p: &Principal,
        key: &str,
        id: &str,
        url: &str,
        bytes: u64,
        fetch: &dyn Fetch,
        gate: &dyn Gate,
    ) -> Result<Asset> {
        let _slot = self.store.slot()?;
        let operation = Self::discord_operation(key)?;
        if !p.actor_id.starts_with("discord:") || !snowflake(&p.actor_id[8..]) {
            return Err(Error::Forbidden);
        }
        let u = discord_original(url, id)?;
        let identity = sha256(format!("discord:{id}:{bytes}").as_bytes());
        let check = Check {
            principal: p,
            action: Action::Import,
            resource: operation,
            revision: None,
            asset: None,
            lease: None,
        };
        if let Some(a) = self
            .store
            .import_receipt(p, operation, &identity, None, gate, None)?
        {
            return Ok(a);
        }
        crate::ingress::discord_fresh(&u, crate::store::now())?;
        let mut t = self.store.quarantine()?;
        fetch.fetch(
            &u,
            bytes,
            self.store.max_upload(),
            t.as_file_mut(),
            gate,
            &check,
        )?;
        t.as_file_mut().flush()?;
        if t.as_file().metadata()?.len() != bytes {
            return Err(Error::Invalid);
        }
        self.store.finish_import(
            p,
            operation,
            &identity,
            t.path(),
            &self.probe,
            None,
            gate,
            None,
        )
    }
    /// Concrete PostgreSQL import entrypoint: central source and grant identity
    /// come from the fenced database row, not an untrusted scheduler payload.
    #[allow(clippy::too_many_arguments)]
    pub fn import_claimed(
        &self,
        authority: &crate::pg::PgAuthority,
        clip: Uuid,
        revision: u64,
        lease: &str,
        resolver: &dyn OriginalResolver,
        allowed_hosts: &[String],
        fetch: &dyn Fetch,
        central: &dyn Central,
    ) -> Result<Asset> {
        let s = authority.leased_source(clip, revision, lease)?;
        self.import_source(
            &authority.service("media"),
            &s,
            lease,
            resolver,
            allowed_hosts,
            fetch,
            authority,
            central,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn import_source(
        &self,
        p: &Principal,
        s: &Source,
        lease: &str,
        resolver: &dyn OriginalResolver,
        allowed_hosts: &[String],
        fetch: &dyn Fetch,
        gate: &dyn Gate,
        central: &dyn Central,
    ) -> Result<Asset> {
        let _slot = self.store.slot()?;
        if s.guild_id != p.guild_id
            || s.game_id != "2132205352"
            || s.grant_id.is_nil()
            || lease.is_empty()
        {
            return Err(Error::Forbidden);
        }
        let check = Check {
            principal: p,
            action: Action::Import,
            resource: s.clip_id,
            revision: Some(s.revision),
            asset: None,
            lease: Some(lease),
        };
        authorize(gate, &check)?;
        // Immutable source identity; receipt allows retry of uncertain A attestation.
        let identity = sha256(
            format!(
                "{}:{}:{}:{}",
                s.provider, s.source_id, s.grant_id, s.grant_revision
            )
            .as_bytes(),
        );
        let asset = if s.provider == "upload" {
            let id = Uuid::parse_str(&s.source_id).map_err(|_| Error::Invalid)?;
            self.store
                .accepted_original(p, s.clip_id, s.revision, id, lease, gate)?
        } else if let Some(a) = self.store.import_receipt(
            p,
            s.clip_id,
            &identity,
            Some(s.revision),
            gate,
            Some(lease),
        )? {
            a
        } else {
            let original = resolver.resolve(s)?;
            let url = authorized_original(&original.url, allowed_hosts)?;
            let mut t = self.store.quarantine()?;
            fetch.fetch(
                &url,
                original.expected_bytes,
                self.store.max_upload(),
                t.as_file_mut(),
                gate,
                &check,
            )?;
            t.as_file_mut().flush()?;
            if t.as_file().metadata()?.len() != original.expected_bytes {
                return Err(Error::Invalid);
            }
            self.store.finish_import(
                p,
                s.clip_id,
                &identity,
                t.path(),
                &self.probe,
                Some(s.revision),
                gate,
                Some(lease),
            )?
        };
        authorize(gate, &check)?;
        central.native_leased(
            &p.guild_id,
            &NativeAttestation {
                clip_id: s.clip_id,
                revision: s.revision,
                width: asset.native.width,
                height: asset.native.height,
                checksum: asset.checksum.clone(),
                asset_ref: asset.asset_ref,
            },
            lease,
        )?;
        Ok(asset)
    }
    // Explicit identity fields are kept separate to prevent an accidental attestation of a different session.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_upload(
        &self,
        p: &Principal,
        project: Uuid,
        revision: u64,
        id: Uuid,
        kind: Kind,
        gate: &dyn Gate,
        central: &dyn Central,
    ) -> Result<Asset> {
        let check = Check {
            principal: p,
            action: Action::Upload,
            resource: project,
            revision: Some(revision),
            asset: None,
            lease: None,
        };
        authorize(gate, &check)?;
        // Never accept caller-supplied revision/kind as a new attestation for an old session.
        self.store
            .verify_upload_binding(p, project, revision, id, kind, gate)?;
        let a = self.store.complete(p, project, id, &self.probe, gate)?;
        authorize(gate, &check)?;
        central.upload(
            &p.guild_id,
            &UploadAttestation {
                upload_id: id,
                project_id: project,
                project_revision: revision,
                kind,
                sha256: a.checksum.clone(),
                asset_ref: a.asset_ref,
                size_bytes: a.size_bytes.to_string(),
            },
        )?;
        Ok(a)
    }
}
