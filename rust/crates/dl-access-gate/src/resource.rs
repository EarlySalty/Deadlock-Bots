use serde::{Deserialize, Serialize};

pub const AUTHORITY_VERSION: u32 = 2;
pub const AUTHORIZE_RESOURCE_PATH: &str = "/gate/v2/authorize";
pub const RECHECK_RESOURCE_PATH: &str = "/gate/v2/recheck";
pub const INGEST_SERVICE: &str = "company-brain-ingest";
pub const DELEGATED_SERVICE: &str = "company-brain-delegated";
pub const DELEGATED_AUTHORIZE_PATH: &str = "/gate/v2/delegated-authorize";
pub const DELEGATED_DELIVER_PATH: &str = "/gate/v2/delegated-deliver";
pub const DELEGATED_RECEIPT_PATH: &str = "/gate/v2/delegated-receipt";
pub const DELEGATED_RECOVERY_PATH: &str = "/gate/v2/delegated-recovery";
pub const SYNTHETIC_DELIVERY_CONTENT: &str = "Synthetic authority output fixture.";
pub const PROTECTED_SCOPE: &str = "company.protected";
pub const PROJECTED_SYNTHETIC_PREFIX: &str = "deadlock.synthetic.";
pub const PROJECTED_READ_DESTINATION: &str = "synthetic-projection-dm";
pub const MAX_RESOURCES: usize = 4096;
pub const MAX_PERMIT_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    List,
    Search,
    Read,
    Summarize,
    Edit,
    Import,
    Export,
    Publish,
    Execute,
    Administer,
    Graph,
    Metadata,
    Citation,
    Cache,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    PreIngest,
    PreStore,
    PreActivate,
    Prefilter,
    Materialize,
    Deliver,
    ProviderEgress,
    Effect,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResourceBinding {
    pub resource_id: String,
    pub profile_id: String,
    pub revision_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResourceRequest {
    pub schema_version: u32,
    pub request_id: String,
    pub session_id: String,
    pub operation: Operation,
    pub stage: Stage,
    pub purpose: String,
    pub resources: Vec<ResourceBinding>,
    pub manifest_sha256: String,
    pub release_id: String,
    pub guild_id: Option<String>,
    pub delegated_user_id: Option<String>,
    pub recipient_id: Option<String>,
    pub provider: String,
    pub destination: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DelegatedRequest {
    pub request: ResourceRequest,
    pub message_id: String,
    pub channel_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeliveryReceiptRequest {
    pub decision_id: String,
    pub request_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeliveryReceipt {
    pub decision_id: String,
    pub request_hash: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeliveryRecovery {
    pub decision_id: Option<String>,
    pub request_hash: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecheckRequest {
    pub previous_decision_id: String,
    pub policy_epoch: String,
    pub policy_digest: String,
    pub request: ResourceRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResourceDecision {
    pub schema_version: u32,
    pub allowed: bool,
    pub reason: String,
    pub service: String,
    pub decision_id: String,
    pub policy_epoch: String,
    pub policy_digest: String,
    pub request: ResourceRequest,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}

pub fn canonical_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl ResourceRequest {
    pub fn valid_import(&self) -> bool {
        self.schema_version == AUTHORITY_VERSION
            && self.operation == Operation::Import
            && matches!(
                self.stage,
                Stage::PreIngest | Stage::PreStore | Stage::PreActivate
            )
            && canonical_name(&self.request_id)
            && canonical_name(&self.session_id)
            && canonical_name(&self.release_id)
            && self.purpose == INGEST_SERVICE
            && self.destination == "isolated-storage"
            && self.provider == "local-only"
            && self.guild_id.is_none()
            && self.delegated_user_id.is_none()
            && self.recipient_id.is_none()
            && lower_hex(&self.manifest_sha256, 64)
            && !self.resources.is_empty()
            && self.resources.len() <= MAX_RESOURCES
            && self.resources.iter().all(|r| {
                canonical_name(&r.resource_id)
                    && canonical_name(&r.profile_id)
                    && lower_hex(&r.revision_sha256, 64)
            })
            && self
                .resources
                .windows(2)
                .all(|w| w[0].resource_id < w[1].resource_id)
    }

    pub fn projected_read(&self) -> bool {
        self.destination == PROJECTED_READ_DESTINATION
            && self.operation == Operation::Read
            && matches!(
                self.stage,
                Stage::Prefilter | Stage::Materialize | Stage::Deliver
            )
            && self.resources.len() == 1
            && self.resources[0]
                .resource_id
                .strip_prefix(PROJECTED_SYNTHETIC_PREFIX)
                .is_some_and(canonical_name)
    }

    pub fn valid_delegated(&self) -> bool {
        // Only an isolated synthetic request is admissible in this revision.
        self.schema_version == AUTHORITY_VERSION
            && (self.projected_read()
                || (self.destination == "synthetic-dm"
                    && matches!(
                        (self.operation, self.stage),
                        (
                            Operation::List
                                | Operation::Search
                                | Operation::Graph
                                | Operation::Metadata
                                | Operation::Cache,
                            Stage::Prefilter
                        ) | (
                            Operation::Read
                                | Operation::Citation
                                | Operation::Graph
                                | Operation::Metadata
                                | Operation::Cache,
                            Stage::Materialize
                        ) | (
                            Operation::Read | Operation::Citation | Operation::Metadata,
                            Stage::Deliver
                        )
                    )))
            && canonical_name(&self.request_id)
            && canonical_name(&self.session_id)
            && canonical_name(&self.release_id)
            && canonical_name(&self.purpose)
            && self.provider == "local-only"
            && self.guild_id.as_ref().is_some_and(|s| canonical_name(s))
            && self
                .delegated_user_id
                .as_ref()
                .is_some_and(|s| canonical_name(s))
            && self.recipient_id == self.delegated_user_id
            && lower_hex(&self.manifest_sha256, 64)
            && !self.resources.is_empty()
            && self.resources.len() <= MAX_RESOURCES
            && self.resources.iter().all(|r| {
                (self.projected_read()
                    || r.resource_id
                        .strip_prefix("fixture.")
                        .is_some_and(canonical_name))
                    && canonical_name(&r.resource_id)
                    && canonical_name(&r.profile_id)
                    && lower_hex(&r.revision_sha256, 64)
            })
            && self
                .resources
                .windows(2)
                .all(|w| w[0].resource_id < w[1].resource_id)
    }

    pub fn follows(&self, old: &Self) -> bool {
        let next = match old.stage {
            Stage::PreIngest => Stage::PreStore,
            Stage::PreStore => Stage::PreActivate,
            _ => return false,
        };
        let mut expected = old.clone();
        expected.stage = next;
        self == &expected
    }
}

impl ResourceDecision {
    pub fn matches_delegated_at(&self, request: &ResourceRequest, now_ms: u64) -> bool {
        self.schema_version == AUTHORITY_VERSION
            && self.allowed
            && self.reason == "allowed"
            && self.service == DELEGATED_SERVICE
            && lower_hex(&self.decision_id, 32)
            && lower_hex(&self.policy_epoch, 32)
            && lower_hex(&self.policy_digest, 64)
            && &self.request == request
            && request.valid_delegated()
            && self.issued_at_ms <= now_ms
            && now_ms < self.expires_at_ms
            && self
                .expires_at_ms
                .checked_sub(self.issued_at_ms)
                .is_some_and(|ttl| ttl > 0 && ttl <= MAX_PERMIT_MS)
    }

    pub fn matches_at(&self, request: &ResourceRequest, now_ms: u64) -> bool {
        self.schema_version == AUTHORITY_VERSION
            && self.allowed
            && self.reason == "allowed"
            && self.service == INGEST_SERVICE
            && lower_hex(&self.decision_id, 32)
            && lower_hex(&self.policy_epoch, 32)
            && lower_hex(&self.policy_digest, 64)
            && &self.request == request
            && request.valid_import()
            && self.issued_at_ms <= now_ms
            && now_ms < self.expires_at_ms
            && self
                .expires_at_ms
                .checked_sub(self.issued_at_ms)
                .is_some_and(|ttl| ttl > 0 && ttl <= MAX_PERMIT_MS)
    }
}

pub const RUNTIME_AUTHORIZE_PATH: &str = "/gate/v2/runtime-authorize";
pub const NATIVE_SERVICE: &str = "company-brain-native";

/// A distinct operation, not a synonym for Import, Read, or Execute.
/// No runtime permission is inherited from a legacy operation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeOperation {
    NativeSource,
    Snapshot,
    Operator,
    Dashboard,
    Review,
    Publisher,
    ProviderEgress,
    PublicRoute,
    PublicPublish,
    Withdraw,
    Delete,
    Invalidate,
    Restore,
}

impl RuntimeOperation {
    /// Fixed authenticated service identities; never a claim of a dashboard user.
    pub fn service(self) -> Option<&'static str> {
        Some(match self {
            Self::NativeSource | Self::Snapshot => NATIVE_SERVICE,
            Self::Operator => "company-brain-operator",
            Self::Review => "company-brain-review",
            Self::Publisher | Self::PublicPublish => "company-brain-publisher",
            Self::PublicRoute => "company-brain-public-route",
            Self::Withdraw | Self::Delete | Self::Invalidate => "company-brain-lifecycle",
            Self::Restore => "company-brain-restore",
            // Human dashboard identity and external-provider dispatch need separate proof.
            Self::Dashboard | Self::ProviderEgress => return None,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeBinding {
    pub operation: RuntimeOperation,
    pub stage: Stage,
    pub service: String,
    pub purpose: String,
    pub recipient: String,
    pub provider: String,
    pub destination: String,
    pub model: Option<String>,
}

impl RuntimeBinding {
    pub fn valid(&self) -> bool {
        use RuntimeOperation::*;
        let stage_ok = match self.operation {
            NativeSource => self.stage == Stage::Prefilter || self.stage == Stage::Materialize,
            Snapshot => self.stage == Stage::PreStore,
            Operator | Dashboard => matches!(
                self.stage,
                Stage::Prefilter | Stage::Materialize | Stage::Deliver
            ),
            Review | Publisher | PublicPublish | Withdraw | Delete | Invalidate | Restore => {
                self.stage == Stage::Effect
            }
            PublicRoute => matches!(self.stage, Stage::Prefilter | Stage::Deliver),
            ProviderEgress => self.stage == Stage::ProviderEgress,
        };
        stage_ok
            && [
                &self.service,
                &self.purpose,
                &self.recipient,
                &self.provider,
                &self.destination,
            ]
            .iter()
            .all(|s| canonical_name(s))
            && if self.operation == ProviderEgress {
                self.provider != "local-only"
                    && self.model.as_ref().is_some_and(|m| canonical_name(m))
            } else {
                self.provider == "local-only" && self.model.is_none()
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeResource {
    pub resource: ResourceBinding,
    /// Durable authority generation, not a cache TTL or projection generation.
    pub generation: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRequest {
    pub schema_version: u32,
    pub request_id: String,
    pub session_id: String,
    pub binding: RuntimeBinding,
    pub resources: Vec<RuntimeResource>,
    pub release_id: String,
    pub manifest_sha256: String,
    /// Hash of the exact source selector, snapshot, route, review or outbound payload.
    pub payload_sha256: String,
    /// Commitment to the verified guild/user/DM channel. Raw IDs stay out of the permit wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_actor_sha256: Option<String>,
}

/// Ephemeral proof: the Gate retrieves the actual Discord message and current member.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeHumanProof {
    pub request: RuntimeRequest,
    pub guild_id: String,
    pub user_id: String,
    pub channel_id: String,
    pub message_id: String,
}

impl RuntimeOperation {
    pub fn human_service(self) -> Option<&'static str> {
        match self {
            Self::Dashboard => Some("company-brain-dashboard-human"),
            Self::Operator => Some("company-brain-operator-human"),
            Self::Review => Some("company-brain-review-human"),
            _ => None,
        }
    }
}

pub const HUMAN_RUNTIME_AUTHORIZE_PATH: &str = "/gate/v2/human-runtime-authorize";

/// Raw browser credentials are ephemeral and intentionally do not implement Debug.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeBrowserProof {
    pub request: RuntimeRequest,
    pub session_token: String,
    pub csrf_token: String,
}

impl RuntimeBrowserProof {
    pub fn valid(&self) -> bool {
        self.request.browser_ingress()
            && [&self.session_token, &self.csrf_token].iter().all(|s| {
                s.len() == 43
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
    }
}

pub const BROWSER_RUNTIME_AUTHORIZE_PATH: &str = "/gate/v2/browser-runtime-authorize";

impl RuntimeOperation {
    pub fn browser_service(self) -> Option<&'static str> {
        match self {
            Self::Dashboard => Some("company-brain-dashboard-browser"),
            Self::Operator => Some("company-brain-operator-browser"),
            Self::Review => Some("company-brain-review-browser"),
            _ => None,
        }
    }
}

impl RuntimeRequest {
    pub fn valid(&self) -> bool {
        self.schema_version == AUTHORITY_VERSION
            && self.binding.valid()
            && canonical_name(&self.request_id)
            && canonical_name(&self.session_id)
            && canonical_name(&self.release_id)
            && lower_hex(&self.manifest_sha256, 64)
            && lower_hex(&self.payload_sha256, 64)
            && !self.resources.is_empty()
            && self.resources.len() <= MAX_RESOURCES
            && self.resources.iter().all(|r| {
                canonical_name(&r.resource.resource_id)
                    && canonical_name(&r.resource.profile_id)
                    && lower_hex(&r.resource.revision_sha256, 64)
                    && r.generation <= i64::MAX as u64
            })
            && self
                .resources
                .windows(2)
                .all(|w| w[0].resource.resource_id < w[1].resource.resource_id)
            && (!matches!(
                self.binding.operation,
                RuntimeOperation::Withdraw
                    | RuntimeOperation::Delete
                    | RuntimeOperation::Invalidate
            ) || self.resources.len() == 1)
    }

    /// Machine identity only. The resource registry and profiles must still
    /// explicitly authorize this exact operation, stage and binding.
    pub fn service_ingress(&self) -> bool {
        self.valid()
            && self.human_actor_sha256.is_none()
            && self.binding.operation.service() == Some(self.binding.service.as_str())
    }

    /// A structurally valid human request is not yet proof of a human.
    pub fn human_ingress(&self) -> bool {
        self.valid()
            && self.binding.operation.human_service() == Some(self.binding.service.as_str())
            && self.binding.recipient == "human-actor"
            && self.human_actor_sha256.as_ref().is_some_and(|actor| {
                lower_hex(actor, 64) && self.session_id == format!("discord.{actor}")
            })
    }

    pub fn browser_ingress(&self) -> bool {
        self.valid()
            && self.binding.operation.browser_service() == Some(self.binding.service.as_str())
            && self.binding.recipient == "human-actor"
            && self
                .session_id
                .strip_prefix("dashboard.")
                .is_some_and(|s| lower_hex(s, 64))
            && self
                .human_actor_sha256
                .as_ref()
                .is_some_and(|s| lower_hex(s, 64))
    }

    pub fn native_service(&self) -> bool {
        self.service_ingress() && self.binding.service == NATIVE_SERVICE
    }

    /// Narrow compatibility predicate for the phase-6 checkpoint-1 fixture.
    pub fn native_fixture(&self) -> bool {
        self.valid()
            && self.binding.service == NATIVE_SERVICE
            && matches!(
                self.binding.operation,
                RuntimeOperation::NativeSource | RuntimeOperation::Snapshot
            )
            && self.resources.iter().all(|r| {
                r.resource
                    .resource_id
                    .strip_prefix(PROJECTED_SYNTHETIC_PREFIX)
                    .is_some_and(canonical_name)
            })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeDecision {
    pub schema_version: u32,
    pub decision_id: String,
    pub policy_epoch: String,
    pub policy_digest: String,
    pub request: RuntimeRequest,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}

impl RuntimeDecision {
    pub fn matches_at(&self, request: &RuntimeRequest, now_ms: u64) -> bool {
        self.schema_version == AUTHORITY_VERSION
            && request.valid()
            && &self.request == request
            && lower_hex(&self.decision_id, 32)
            && lower_hex(&self.policy_epoch, 32)
            && lower_hex(&self.policy_digest, 64)
            && self.issued_at_ms <= now_ms
            && now_ms < self.expires_at_ms
            && self
                .expires_at_ms
                .checked_sub(self.issued_at_ms)
                .is_some_and(|ttl| ttl > 0 && ttl <= MAX_PERMIT_MS)
    }
}

pub const PROVIDER_SERVICE: &str = "company-brain-provider-egress";
pub const PROVIDER_DISPATCH_PATH: &str = "/gate/v2/provider-dispatch";
pub const PROVIDER_RECEIPT_PATH: &str = "/gate/v2/provider-receipt";
pub const MIN_PROVIDER_CELL: u64 = 10;
pub const MAX_PROVIDER_METRICS: usize = 64;

/// Closed, numeric-only external DTO. No free text, names, IDs, revisions,
/// cohort sizes, provenance, timestamps, or arbitrary metadata on the wire.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderMetricKind {
    QualityCount,
    ReviewCount,
    CoverageCount,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderMetric {
    pub metric: ProviderMetricKind,
    pub value: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderDispatch {
    pub request: RuntimeRequest,
    /// One exact registry-approved metric per resource, in resource order.
    pub metrics: Vec<ProviderMetric>,
}

impl ProviderDispatch {
    pub fn valid(&self) -> bool {
        let r = &self.request;
        r.valid()
            && r.binding.operation == RuntimeOperation::ProviderEgress
            && r.binding.service == PROVIDER_SERVICE
            && r.human_actor_sha256.is_none()
            && self.metrics.len() == r.resources.len()
            && self.metrics.len() <= MAX_PROVIDER_METRICS
            && self
                .metrics
                .iter()
                .all(|m| m.value >= MIN_PROVIDER_CELL && m.value <= 1_000_000_000)
    }

    /// The only bytes that can reach the receiver.
    pub fn payload(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&self.metrics)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderReceiptQuery {
    pub request_id: String,
    pub request_sha256: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderEffectState {
    Accepted,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderReceipt {
    pub request_id: String,
    pub request_sha256: String,
    pub state: ProviderEffectState,
    pub response_sha256: Option<String>,
}

impl ProviderReceipt {
    pub fn matches(&self, query: &ProviderReceiptQuery) -> bool {
        self.request_id == query.request_id
            && self.request_sha256 == query.request_sha256
            && match self.state {
                ProviderEffectState::Accepted => self
                    .response_sha256
                    .as_ref()
                    .is_some_and(|s| lower_hex(s, 64)),
                ProviderEffectState::Unknown => self.response_sha256.is_none(),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ResourceRequest {
        ResourceRequest {
            schema_version: AUTHORITY_VERSION,
            request_id: "fixture-request".into(),
            session_id: "fixture-session".into(),
            operation: Operation::Import,
            stage: Stage::PreIngest,
            purpose: INGEST_SERVICE.into(),
            resources: vec![ResourceBinding {
                resource_id: "fixture.a".into(),
                profile_id: "fixture.private".into(),
                revision_sha256: "a".repeat(64),
            }],
            manifest_sha256: "b".repeat(64),
            release_id: "fixture-release".into(),
            guild_id: None,
            delegated_user_id: None,
            recipient_id: None,
            provider: "local-only".into(),
            destination: "isolated-storage".into(),
        }
    }

    #[test]
    fn projected_read_is_a_distinct_exact_namespace_and_stage_contract() {
        let mut r = request();
        r.operation = Operation::Read;
        r.destination = PROJECTED_READ_DESTINATION.into();
        r.purpose = "protected-read".into();
        r.session_id = "discord.202".into();
        r.guild_id = Some("1".into());
        r.delegated_user_id = Some("102".into());
        r.recipient_id = Some("102".into());
        r.resources[0].resource_id = "deadlock.synthetic.guide".into();
        for stage in [Stage::Prefilter, Stage::Materialize, Stage::Deliver] {
            r.stage = stage;
            assert!(r.valid_delegated());
            assert!(r.projected_read());
            assert!(!r.valid_import());
        }
        let mut wrong = r.clone();
        wrong.destination = "synthetic-dm".into();
        assert!(!wrong.valid_delegated());
        let mut wrong = r.clone();
        wrong.resources[0].resource_id = "fixture.a".into();
        assert!(!wrong.valid_delegated());
        let mut wrong = r.clone();
        wrong.recipient_id = Some("103".into());
        assert!(!wrong.valid_delegated());
        let mut wrong = r.clone();
        wrong.stage = Stage::ProviderEgress;
        assert!(!wrong.valid_delegated());
        let mut wrong = r.clone();
        wrong.operation = Operation::Export;
        assert!(!wrong.valid_delegated());
    }

    #[test]
    fn only_exact_local_import_is_admissible() {
        let base = request();
        assert!(base.valid_import());
        for op in [
            Operation::List,
            Operation::Search,
            Operation::Read,
            Operation::Summarize,
            Operation::Edit,
            Operation::Export,
            Operation::Publish,
            Operation::Execute,
            Operation::Administer,
        ] {
            let mut request = base.clone();
            request.operation = op;
            assert!(!request.valid_import());
        }
        let mut request = base.clone();
        request.delegated_user_id = Some("123".into());
        assert!(!request.valid_import());
        let mut request = base.clone();
        request.guild_id = Some("456".into());
        assert!(!request.valid_import());
        let mut request = base.clone();
        request.recipient_id = Some("123".into());
        assert!(!request.valid_import());
        let mut request = base.clone();
        request.provider = "external".into();
        assert!(!request.valid_import());
        let mut request = base.clone();
        request.resources.push(request.resources[0].clone());
        assert!(!request.valid_import());
        let mut request = base.clone();
        request.destination = "public".into();
        assert!(!request.valid_import());
    }

    #[test]
    fn exact_response_and_transition_are_required() {
        let base = request();
        let mut decision = ResourceDecision {
            schema_version: AUTHORITY_VERSION,
            allowed: true,
            reason: "allowed".into(),
            service: INGEST_SERVICE.into(),
            decision_id: "c".repeat(32),
            policy_epoch: "d".repeat(32),
            policy_digest: "e".repeat(64),
            request: base.clone(),
            issued_at_ms: 100,
            expires_at_ms: 110,
        };
        assert!(decision.matches_at(&base, 101));
        assert!(!decision.matches_at(&base, 99));
        assert!(!decision.matches_at(&base, 110));
        let mut next = base.clone();
        next.stage = Stage::PreStore;
        assert!(next.follows(&base));
        next.stage = Stage::PreActivate;
        assert!(!next.follows(&base));
        next.stage = Stage::PreStore;
        next.resources[0].revision_sha256 = "f".repeat(64);
        assert!(!next.follows(&base));
        decision.reason = "unknown".into();
        assert!(!decision.matches_at(&base, 101));
    }

    #[test]
    fn wire_rejects_unknown_and_duplicate_fields() {
        let json = serde_json::to_string(&request()).expect("fixture");
        for prefix in [r#"{"schema_version":2,"#, r#"{"caller":"owner","#] {
            assert!(
                serde_json::from_str::<ResourceRequest>(&format!("{prefix}{}", &json[1..]))
                    .is_err()
            );
        }
    }
}
