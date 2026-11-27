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
    #[serde(default)]
    pub accepted_asset: Option<Uuid>,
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
    pub source_created_at: Option<String>,
}
pub trait OriginalResolver: Send + Sync {
    fn resolve(&self, source: &Source) -> Result<Original>;
    fn resolve_with_scan(&self, source: &Source) -> Result<(Original, crate::scan::ScanPolicy)> {
        self.resolve(source)
            .map(|o| (o, crate::scan::ScanPolicy::ReputationRequired))
    }
}

/// Trusted adapter response, never constructed from website form fields.
/// The provider implementation must verify the resource and its creator using
/// the authorized API and verify that the original-byte operation is permitted.
pub struct ProviderEvidence {
    pub provider: crate::ingress::Provider,
    pub source_id: String,
    pub creator_id: String,
    pub game_id: String,
    pub authorized_original_url: String,
    pub expected_bytes: u64,
    pub source_created_at: Option<String>,
}
pub trait ProviderOriginalAdapter: Send + Sync {
    /// Availability hint only; resolve_original must independently authorize.
    fn configured_creators(&self) -> Vec<String> {
        Vec::new()
    }
    fn supports_creator(&self, _creator: &str) -> bool {
        false
    }
    /// Only an explicitly installed authorized direct-byte adapter may opt in.
    /// Merely matching a provider URL or metadata API is insufficient.
    fn verified_direct_bytes(&self) -> bool {
        false
    }
    fn resolve_original(
        &self,
        reference: &crate::ingress::ProviderReference,
        expected_creator: &str,
    ) -> Result<ProviderEvidence>;
}
/// Installation is an explicit, trusted host configuration. It must not be
/// populated merely because a provider URL has an allowlisted hostname.
pub struct AuthorizedProvider {
    pub provider: crate::ingress::Provider,
    pub original_hosts: Vec<String>,
    pub adapter: std::sync::Arc<dyn ProviderOriginalAdapter>,
}
#[derive(Default)]
pub struct AuthorizedOriginals {
    providers: Vec<AuthorizedProvider>,
}
impl AuthorizedOriginals {
    pub fn twitch_creators(&self) -> Vec<String> {
        self.providers
            .iter()
            .filter(|p| p.provider == crate::ingress::Provider::Twitch)
            .flat_map(|p| p.adapter.configured_creators())
            .collect()
    }
    pub fn new(providers: Vec<AuthorizedProvider>) -> Result<Self> {
        for (index, entry) in providers.iter().enumerate() {
            if entry.provider == crate::ingress::Provider::Discord
                || entry.original_hosts.is_empty()
                || entry.original_hosts.iter().any(|host| {
                    let candidate = format!("https://{host}/");
                    crate::ingress::authorized_original(&candidate, std::slice::from_ref(host))
                        .is_err()
                })
                || providers[..index]
                    .iter()
                    .any(|other| other.provider == entry.provider)
            {
                return Err(Error::Invalid);
            }
        }
        Ok(Self { providers })
    }
}
impl OriginalResolver for AuthorizedOriginals {
    fn resolve(&self, source: &Source) -> Result<Original> {
        self.resolve_with_scan(source).map(|(o, _)| o)
    }
    fn resolve_with_scan(&self, source: &Source) -> Result<(Original, crate::scan::ScanPolicy)> {
        use crate::ingress::{provider_reference, Provider};
        let provider = match source.provider.as_str() {
            "twitch" => Provider::Twitch,
            "youtube" => Provider::YouTube,
            "medal" => Provider::Medal,
            _ => return Err(Error::Provider),
        };
        let reference = match source.source_uri.as_deref() {
            Some(uri) => provider_reference(uri)?,
            None if provider == Provider::Twitch => {
                // Auto-capture can carry the authoritative clip slug without a
                // presentation URL. This is metadata only, never a fetch URL.
                provider_reference(&format!("https://clips.twitch.tv/{}", source.source_id))?
            }
            None => return Err(Error::Provider),
        };
        if reference.provider != provider
            || reference.source_id != source.source_id
            || source.game_id != "2132205352"
            || source.grant_id.is_nil()
            || source.grant_revision == 0
        {
            return Err(Error::Forbidden);
        }
        // The existing Source contract can bind Twitch broadcaster identity.
        // Do not pretend it carries a verified YouTube/Medal creator identity:
        // those require the I2 creator-binding extension before enabling.
        if provider != Provider::Twitch {
            return Err(Error::Provider);
        }
        let creator = source
            .broadcaster_id
            .as_deref()
            .filter(|id| snowflake(id))
            .ok_or(Error::Forbidden)?;
        self.resolve_reference_with_scan(&reference, creator, &source.game_id)
    }
}
impl AuthorizedOriginals {
    pub fn enabled(&self, provider: crate::ingress::Provider) -> bool {
        self.providers.iter().any(|p| p.provider == provider)
    }
    pub fn supports_creator(&self, provider: crate::ingress::Provider, creator: &str) -> bool {
        self.providers
            .iter()
            .any(|p| p.provider == provider && p.adapter.supports_creator(creator))
    }
    pub fn allowed_hosts(&self) -> Vec<String> {
        self.providers
            .iter()
            .flat_map(|p| p.original_hosts.iter().cloned())
            .collect()
    }
    /// For the new I2 port, expected_creator is a provider-specific identity
    /// verified by Privacy, not the old Twitch-only broadcaster field.
    pub fn resolve_reference(
        &self,
        reference: &crate::ingress::ProviderReference,
        creator: &str,
        game: &str,
    ) -> Result<Original> {
        self.resolve_reference_with_scan(reference, creator, game)
            .map(|(o, _)| o)
    }
    pub(crate) fn resolve_reference_with_scan(
        &self,
        reference: &crate::ingress::ProviderReference,
        creator: &str,
        game: &str,
    ) -> Result<(Original, crate::scan::ScanPolicy)> {
        if creator.is_empty()
            || creator.len() > 256
            || creator.chars().any(char::is_control)
            || game != "2132205352"
            || reference.provider == crate::ingress::Provider::Discord
        {
            return Err(Error::Forbidden);
        }
        let provider = reference.provider;
        let entry = self
            .providers
            .iter()
            .find(|entry| entry.provider == provider)
            .ok_or(Error::Provider)?;
        let evidence = entry.adapter.resolve_original(reference, creator)?;
        if evidence.provider != provider
            || evidence.source_id != reference.source_id
            || evidence.creator_id != creator
            || evidence.game_id != game
            || evidence.expected_bytes == 0
        {
            return Err(Error::Forbidden);
        }
        let url = authorized_original(&evidence.authorized_original_url, &entry.original_hosts)?;
        let scan = if matches!(
            provider,
            crate::ingress::Provider::Twitch | crate::ingress::Provider::YouTube
        ) && entry.adapter.verified_direct_bytes()
        {
            crate::scan::ScanPolicy::VerifiedDirect
        } else {
            crate::scan::ScanPolicy::ReputationRequired
        };
        Ok((
            Original {
                url: url.to_string(),
                expected_bytes: evidence.expected_bytes,
                identity: reference.source_id.clone(),
                source_created_at: evidence.source_created_at,
            },
            scan,
        ))
    }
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
            if self.store.web_scan_proof(p, operation, a.asset_ref)?
                != crate::scan::ScanPolicy::ReputationRequired
            {
                return Err(Error::Provider);
            }
            return Ok(a);
        }
        crate::ingress::discord_fresh(&u, crate::store::now())?;
        let mut t = self
            .store
            .reserve_import(p, operation, bytes, &check, gate)?;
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
        self.store.finish_reserved_discord_import(
            p,
            operation,
            &identity,
            &t,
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
        let asset = if let Some(id) = s.accepted_asset {
            self.store
                .accepted_original(p, s.clip_id, s.revision, id, lease, gate)?
        } else if s.provider == "upload" {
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
            self.store.web_scan_proof(p, s.clip_id, a.asset_ref)?;
            a
        } else {
            let (original, policy) = resolver.resolve_with_scan(s)?;
            if policy == crate::scan::ScanPolicy::Legacy {
                return Err(Error::Forbidden);
            }
            // A provider resolver cannot substitute a different clip/video.
            // The returned URL is still constrained by the host allowlist and
            // the pinned HTTPS fetcher (no redirects or private destinations).
            if original.identity != s.source_id {
                return Err(Error::Forbidden);
            }
            let url = authorized_original(&original.url, allowed_hosts)?;
            let mut t =
                self.store
                    .reserve_import(p, s.clip_id, original.expected_bytes, &check, gate)?;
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
            self.store.finish_reserved_provider_import(
                p,
                s.clip_id,
                &identity,
                &t,
                &self.probe,
                s.revision,
                gate,
                lease,
                policy,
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

#[cfg(test)]
mod delta_media_provider_tests {
    use super::*;
    use crate::ingress::{Provider, ProviderReference};
    use std::sync::Arc;

    struct Adapter {
        provider: Provider,
        source_id: &'static str,
        creator_id: &'static str,
        game_id: &'static str,
        url: &'static str,
        bytes: u64,
    }
    impl ProviderOriginalAdapter for Adapter {
        fn resolve_original(&self, _: &ProviderReference, _: &str) -> Result<ProviderEvidence> {
            Ok(ProviderEvidence {
                provider: self.provider,
                source_id: self.source_id.into(),
                creator_id: self.creator_id.into(),
                game_id: self.game_id.into(),
                authorized_original_url: self.url.into(),
                expected_bytes: self.bytes,
                source_created_at: Some("2026-01-01T00:00:00Z".into()),
            })
        }
    }
    fn source() -> Source {
        Source {
            clip_id: Uuid::new_v4(),
            revision: 1,
            guild_id: "123".into(),
            provider: "twitch".into(),
            source_id: "Clip-id".into(),
            broadcaster_id: Some("456".into()),
            game_id: "2132205352".into(),
            source_uri: Some("https://clips.twitch.tv/Clip-id".into()),
            grant_id: Uuid::new_v4(),
            grant_revision: 1,
            accepted_asset: None,
        }
    }
    #[test]
    fn trusted_provider_metadata_binds_source_creator_game_and_host() {
        let source = source();
        for (provider, id, creator, game, url, bytes, accepted) in [
            (
                Provider::Twitch,
                "Clip-id",
                "456",
                "2132205352",
                "https://cdn.example.invalid/original.mp4",
                100,
                true,
            ),
            (
                Provider::Medal,
                "Clip-id",
                "456",
                "2132205352",
                "https://cdn.example.invalid/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Other-id",
                "456",
                "2132205352",
                "https://cdn.example.invalid/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Clip-id",
                "999",
                "2132205352",
                "https://cdn.example.invalid/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Clip-id",
                "456",
                "other",
                "https://cdn.example.invalid/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Clip-id",
                "456",
                "2132205352",
                "https://evil.invalid/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Clip-id",
                "456",
                "2132205352",
                "https://127.0.0.1/original.mp4",
                100,
                false,
            ),
            (
                Provider::Twitch,
                "Clip-id",
                "456",
                "2132205352",
                "https://cdn.example.invalid/original.mp4",
                0,
                false,
            ),
        ] {
            let registry = AuthorizedOriginals::new(vec![AuthorizedProvider {
                provider: Provider::Twitch,
                original_hosts: vec!["cdn.example.invalid".into()],
                adapter: Arc::new(Adapter {
                    provider,
                    source_id: id,
                    creator_id: creator,
                    game_id: game,
                    url,
                    bytes,
                }),
            }])
            .unwrap();
            assert_eq!(registry.resolve(&source).is_ok(), accepted);
        }
    }
    #[test]
    fn disabled_provider_never_resolves() {
        assert!(matches!(
            AuthorizedOriginals::default().resolve(&source()),
            Err(Error::Provider)
        ));
        let mut source = source();
        source.source_uri = Some("https://clips.twitch.tv/Different-id".into());
        assert!(matches!(
            AuthorizedOriginals::default().resolve(&source),
            Err(Error::Forbidden)
        ));
    }
}
