use super::bits;
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

const SCHEMA_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPolicy {
    schema_version: u32,
    #[serde(default)]
    connectors: BTreeMap<String, RawConnector>,
    #[serde(default)]
    areas: BTreeMap<String, RawArea>,
    #[serde(default)]
    capabilities: BTreeMap<String, RawCapability>,
    #[serde(default)]
    strict_import: Option<StrictImport>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictImport {
    enabled: bool,
    shadow: bool,
    #[serde(default)]
    allow_activation: bool,
    #[serde(default)]
    allow_delegated_synthetic: bool,
    #[serde(default)]
    allow_projected_synthetic_read: bool,
    release_id: String,
    manifest_sha256: String,
    resources: BTreeMap<String, StrictResource>,
    profiles: BTreeMap<String, super::profiles::Profile>,
    #[serde(default)]
    provider_routes: Vec<ProviderRoute>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictResource {
    profile_id: String,
    revision_sha256: String,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    runtime_public: bool,
    #[serde(default)]
    provider_aggregate: Option<ProviderAggregate>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderRoute {
    binding: dl_access_gate::resource::RuntimeBinding,
    endpoint: String,
}

impl ProviderRoute {
    fn valid(&self) -> bool {
        use dl_access_gate::resource::{RuntimeOperation, PROVIDER_SERVICE};
        self.binding.valid()
            && self.binding.operation == RuntimeOperation::ProviderEgress
            && self.binding.service == PROVIDER_SERVICE
            && self.url().is_some()
    }

    // This revision deliberately supports only an explicitly configured loopback
    // recipient. External HTTPS, redirects, DNS and request-provided URLs are denied.
    fn url(&self) -> Option<reqwest::Url> {
        let url = reqwest::Url::parse(&self.endpoint).ok()?;
        (url.as_str() == self.endpoint
            && url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && url.path() != "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProviderAggregateClass {
    Public,
    InternalAggregate,
    Confidential,
    Restricted,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderAggregate {
    classification: ProviderAggregateClass,
    cohort: u64,
    metric: dl_access_gate::resource::ProviderMetricKind,
    value: u64,
}

impl ProviderAggregate {
    fn permits(&self, metric: &dl_access_gate::resource::ProviderMetric) -> bool {
        use dl_access_gate::resource::MIN_PROVIDER_CELL;
        matches!(
            self.classification,
            ProviderAggregateClass::Public | ProviderAggregateClass::InternalAggregate
        ) && self.cohort <= 1_000_000_000
            && self.value >= MIN_PROVIDER_CELL
            && self
                .cohort
                .checked_sub(self.value)
                .is_some_and(|n| n >= MIN_PROVIDER_CELL)
            && self.metric == metric.metric
            && self.value == metric.value
    }
}

impl StrictImport {
    pub(super) fn is_enabled(&self) -> bool {
        self.enabled && !self.shadow
    }

    fn valid(&self) -> bool {
        use dl_access_gate::resource::{canonical_name, lower_hex};
        canonical_name(&self.release_id)
            && lower_hex(&self.manifest_sha256, 64)
            && self.provider_routes.len() <= 32
            && self.provider_routes.iter().enumerate().all(|(i, r)| {
                r.valid()
                    && !self.provider_routes[..i]
                        .iter()
                        .any(|p| p.binding == r.binding || p.url() == r.url())
            })
            && super::profiles::valid(&self.profiles)
            && !self.resources.is_empty()
            && self.resources.len() <= 4096
            && self.resources.iter().all(|(id, r)| {
                canonical_name(id)
                    && self.profiles.contains_key(&r.profile_id)
                    && lower_hex(&r.revision_sha256, 64)
                    && self.resource_chain(id).is_some()
            })
    }

    fn resource_chain<'a>(&'a self, id: &'a str) -> Option<Vec<&'a StrictResource>> {
        let mut next = Some(id);
        let mut chain = Vec::new();
        let mut visited = BTreeSet::new();
        while let Some(id) = next {
            if chain.len() >= 17 || !visited.insert(id) {
                return None;
            }
            let entry = self.resources.get(id)?;
            chain.push(entry);
            next = entry.parent.as_deref();
        }
        Some(chain)
    }

    pub fn approves(&self, request: &dl_access_gate::resource::ResourceRequest) -> bool {
        self.enabled
            && !self.shadow
            && request.valid_import()
            && request.release_id == self.release_id
            && request.manifest_sha256 == self.manifest_sha256
            && (request.stage != dl_access_gate::resource::Stage::PreActivate
                || (self.allow_activation && request.resources.len() == self.resources.len()))
            && self.bindings_allowed(request, &super::profiles::Subject::import())
    }

    pub(super) fn approves_delegated(
        &self,
        request: &dl_access_gate::resource::ResourceRequest,
        subject: &super::profiles::Subject<'_>,
    ) -> bool {
        self.is_enabled()
            && (if request.projected_read() {
                self.allow_projected_synthetic_read
            } else {
                self.allow_delegated_synthetic
            })
            && request.valid_delegated()
            && request.release_id == self.release_id
            && request.manifest_sha256 == self.manifest_sha256
            && self.bindings_allowed(request, subject)
    }

    pub(super) fn approves_runtime(
        &self,
        request: &dl_access_gate::resource::RuntimeRequest,
        subject: &super::profiles::Subject<'_>,
    ) -> bool {
        self.is_enabled()
            && request.valid()
            && request.release_id == self.release_id
            && request.manifest_sha256 == self.manifest_sha256
            && request.resources.iter().all(|r| {
                let b = &r.resource;
                self.resources.get(&b.resource_id).is_some_and(|entry| {
                    entry.profile_id == b.profile_id
                        && entry.revision_sha256 == b.revision_sha256
                        && (!matches!(
                            request.binding.operation,
                            dl_access_gate::resource::RuntimeOperation::PublicRoute
                                | dl_access_gate::resource::RuntimeOperation::PublicPublish
                        ) || entry.runtime_public)
                        && self.resource_chain(&b.resource_id).is_some_and(|chain| {
                            chain.iter().all(|ancestor| {
                                super::profiles::allows_runtime(
                                    &self.profiles,
                                    &ancestor.profile_id,
                                    &request.binding,
                                    subject,
                                )
                            })
                        })
                })
            })
    }

    pub(super) fn provider_endpoint(
        &self,
        dispatch: &dl_access_gate::resource::ProviderDispatch,
    ) -> Option<reqwest::Url> {
        use dl_access_gate::resource::PROVIDER_SERVICE;
        if !dispatch.valid()
            || !self.approves_runtime(
                &dispatch.request,
                &super::profiles::Subject::service(PROVIDER_SERVICE),
            )
        {
            return None;
        }
        let bytes = dispatch.payload().ok()?;
        if hex::encode(Sha256::digest(&bytes)) != dispatch.request.payload_sha256 {
            return None;
        }
        for (resource, metric) in dispatch.request.resources.iter().zip(&dispatch.metrics) {
            let id = &resource.resource.resource_id;
            let chain = self.resource_chain(id)?;
            // Ancestors must explicitly admit the same aggregate class boundary;
            // a classified or unregistered ancestor never inherits egress.
            let entry = chain.first()?.provider_aggregate.as_ref()?;
            if !entry.permits(metric)
                || chain.iter().any(|r| {
                    r.provider_aggregate.as_ref().is_none_or(|a| {
                        !matches!(
                            a.classification,
                            ProviderAggregateClass::Public
                                | ProviderAggregateClass::InternalAggregate
                        )
                    })
                })
            {
                return None;
            }
        }
        self.provider_routes
            .iter()
            .find(|r| r.binding == dispatch.request.binding)?
            .url()
    }

    fn bindings_allowed(
        &self,
        request: &dl_access_gate::resource::ResourceRequest,
        subject: &super::profiles::Subject<'_>,
    ) -> bool {
        request.resources.iter().all(|binding| {
            self.resources.get(&binding.resource_id).is_some_and(|r| {
                r.profile_id == binding.profile_id
                    && r.revision_sha256 == binding.revision_sha256
                    && self
                        .resource_chain(&binding.resource_id)
                        .is_some_and(|chain| {
                            chain.iter().all(|ancestor| {
                                super::profiles::allows(
                                    &self.profiles,
                                    &ancestor.profile_id,
                                    request,
                                    subject,
                                )
                            })
                        })
            })
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConnector {
    enabled: bool,
    shadow: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArea {
    channels: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCapability {
    #[serde(default)]
    area: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    owner_only: bool,
    #[serde(default)]
    confirm: Option<bool>,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_true")]
    shadow: bool,
    #[serde(default)]
    public: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug)]
pub struct Connector {
    pub enabled: bool,
    pub shadow: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Capability {
    pub mask: u64,
    pub roles: BTreeSet<String>,
    pub owner_only: bool,
    pub confirm: Option<bool>,
    pub enabled: bool,
    pub shadow: bool,
    pub public: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub connectors: BTreeMap<String, Connector>,
    pub capabilities: BTreeMap<String, Capability>,
    pub strict_import: Option<StrictImport>,
    pub epoch: String,
    pub receipt_epoch: String,
}

fn snowflake(raw: &str) -> Result<String> {
    super::snowflake_id(raw)
        .map(|id| id.to_string())
        .with_context(|| format!("id {raw} is not a positive canonical Discord id"))
}

fn capability(
    name: &str,
    raw: RawCapability,
    areas: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Capability> {
    ensure!(super::name_ok(name), "capability name {name} is invalid");
    if let Some(area) = &raw.area {
        ensure!(
            areas.contains_key(area),
            "capability {name} names unknown area {area}"
        );
    }
    ensure!(
        !(raw.public && raw.owner_only),
        "capability {name} is both public and owner_only"
    );
    ensure!(
        !(raw.public && (!raw.permissions.is_empty() || !raw.roles.is_empty())),
        "public capability {name} must not list permissions or roles"
    );
    let mut mask = 0;
    for permission in &raw.permissions {
        let bit = bits::bit(permission)
            .with_context(|| format!("capability {name} names unknown permission {permission}"))?;
        ensure!(
            bit != bits::bit("administrator").unwrap_or_default(),
            "capability {name} must not list administrator"
        );
        mask |= bit;
    }
    let roles = raw
        .roles
        .iter()
        .map(|role| snowflake(role).with_context(|| format!("capability {name} role {role}")))
        .collect::<Result<BTreeSet<_>>>()?;
    Ok(Capability {
        mask,
        roles,
        owner_only: raw.owner_only,
        confirm: raw.confirm,
        enabled: raw.enabled,
        shadow: raw.shadow,
        public: raw.public,
    })
}

pub fn parse(text: &str) -> Result<Policy> {
    let raw: RawPolicy = toml::from_str(text).context("access file is not valid TOML")?;
    if raw.schema_version != SCHEMA_VERSION {
        bail!("access file schema_version must be {SCHEMA_VERSION}");
    }
    let mut connectors = BTreeMap::new();
    for (name, connector) in raw.connectors {
        ensure!(super::name_ok(&name), "connector name {name} is invalid");
        connectors.insert(
            name,
            Connector {
                enabled: connector.enabled,
                shadow: connector.shadow,
            },
        );
    }
    let mut areas = BTreeMap::new();
    for (name, area) in raw.areas {
        ensure!(super::name_ok(&name), "area name {name} is invalid");
        let channels = area
            .channels
            .iter()
            .map(|channel| snowflake(channel).with_context(|| format!("area {name} channel")))
            .collect::<Result<BTreeSet<_>>>()?;
        areas.insert(name, channels);
    }
    let mut capabilities = BTreeMap::new();
    for (name, raw_capability) in raw.capabilities {
        let parsed = capability(&name, raw_capability, &areas)?;
        capabilities.insert(name, parsed);
    }
    ensure!(
        raw.strict_import.as_ref().is_none_or(StrictImport::valid),
        "invalid strict import registry"
    );
    Ok(Policy {
        connectors,
        capabilities,
        strict_import: raw.strict_import,
        epoch: String::new(),
        receipt_epoch: String::new(),
    })
}

pub struct PolicyStore {
    path: PathBuf,
    current: RwLock<Option<(Arc<Policy>, [u8; 32])>>,
    last_problem: Mutex<Option<String>>,
    reload_lock: Mutex<()>,
}

impl PolicyStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            current: RwLock::new(None),
            last_problem: Mutex::new(None),
            reload_lock: Mutex::new(()),
        }
    }

    fn first_report(&self, problem: String) -> bool {
        match self.last_problem.lock() {
            Ok(last) if last.as_deref() == Some(problem.as_str()) => false,
            Ok(mut last) => {
                *last = Some(problem);
                true
            }
            Err(_) => true,
        }
    }

    pub fn current(&self) -> Option<Arc<Policy>> {
        self.current
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(policy, _)| policy.clone()))
    }

    pub fn snapshot(&self) -> Option<(Arc<Policy>, String)> {
        self.current.read().ok().and_then(|guard| {
            guard
                .as_ref()
                .map(|(policy, digest)| (policy.clone(), hex::encode(digest)))
        })
    }

    fn known_digest(&self) -> Option<[u8; 32]> {
        self.current
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(_, digest)| *digest))
    }

    pub(super) fn invalidate(&self) {
        if let Ok(mut current) = self.current.write() {
            *current = None;
        }
    }

    pub fn reload(&self) {
        self.reload_inner(false);
    }

    pub(super) fn reload_for_takeover(&self) {
        self.reload_inner(true);
    }

    fn reload_inner(&self, rotate: bool) {
        let Ok(_reload) = self.reload_lock.lock() else {
            self.invalidate();
            return;
        };
        let read = || -> std::io::Result<String> {
            use std::io::Read;
            const MAX_POLICY_BYTES: usize = 2 * 1024 * 1024;
            let mut text = String::new();
            std::fs::File::open(&self.path)?
                .take((MAX_POLICY_BYTES + 1) as u64)
                .read_to_string(&mut text)?;
            if text.len() > MAX_POLICY_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "policy exceeds size bound",
                ));
            }
            Ok(text)
        };
        let text = match read() {
            Ok(text) => text,
            Err(error) => {
                self.invalidate();
                if self.first_report(format!("unreadable {:?}", error.kind())) {
                    tracing::warn!(path = %self.path.display(), %error, "access file unreadable, access denied");
                }
                return;
            }
        };
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        if self.known_digest() == Some(digest) {
            if rotate {
                if let Ok(mut current) = self.current.write() {
                    if let Some((policy, known)) = current.as_mut() {
                        if *known == digest {
                            let mut next = (**policy).clone();
                            next.epoch = hex::encode(rand::random::<[u8; 16]>());
                            *policy = Arc::new(next);
                        }
                    }
                }
            }
            return;
        }
        match parse(&text) {
            Ok(policy) => self.install(policy, digest),
            Err(_) => {
                self.invalidate();
                if self.first_report(format!("refused {}", hex::encode(digest))) {
                    tracing::warn!("access file refused, access denied");
                }
            }
        }
    }

    fn install(&self, mut policy: Policy, digest: [u8; 32]) {
        policy.epoch = hex::encode(rand::random::<[u8; 16]>());
        policy.receipt_epoch = hex::encode(rand::random::<[u8; 16]>());
        let capabilities = policy.capabilities.len();
        match self.current.write() {
            Ok(mut guard) => {
                *guard = Some((Arc::new(policy), digest));
                if let Ok(mut last) = self.last_problem.lock() {
                    *last = None;
                }
                tracing::info!(path = %self.path.display(), capabilities, "access file loaded");
            }
            Err(_) => tracing::error!("access file state is poisoned"),
        }
    }
}

pub fn spawn_reload(store: Arc<PolicyStore>, interval: Duration) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let reload_store = store.clone();
            if tokio::task::spawn_blocking(move || reload_store.reload())
                .await
                .is_err()
            {
                store.invalidate();
                tracing::error!("access file reload task failed");
            }
        }
    });
}
