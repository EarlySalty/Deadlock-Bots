use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{watch, Semaphore};
use tokio::time::Instant;

use super::backend::{BackendError, CallTarget, FailureKind, ToolBackend};
use super::config::Target;
use super::types::{StopReason, ToolChatRequest, ToolChatResponse, ToolChoice, Usage};

pub const SHUTDOWN_CLOSE_BUDGET: Duration = Duration::from_millis(3500);
const LEDGER_FINISH_BUDGET: Duration = Duration::from_secs(2);
const LEDGER_BEGIN_GRACE: Duration = Duration::from_secs(1);
const TOOL_CHOICE_UNSUPPORTED: &str = "tool_choice_unsupported";
const IMAGES_UNSUPPORTED: &str = "images_unsupported";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shutdown {
    Serving,
    Draining,
    Closing,
}

fn shutting_down() -> BackendError {
    BackendError::new(FailureKind::Cancelled, "shutting_down")
}

fn adapt_tool_choice<'a>(
    request: &'a ToolChatRequest,
    backend: &dyn ToolBackend,
) -> Result<Cow<'a, ToolChatRequest>, BackendError> {
    if backend.forwards_tool_choice() {
        return Ok(Cow::Borrowed(request));
    }
    match request.tool_choice {
        ToolChoice::Auto => Ok(Cow::Borrowed(request)),
        ToolChoice::None => Ok(Cow::Owned(ToolChatRequest {
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            ..request.clone()
        })),
        ToolChoice::Any | ToolChoice::Tool { .. } if backend.supports_forced_tool_choice() => {
            Ok(Cow::Borrowed(request))
        }
        ToolChoice::Any | ToolChoice::Tool { .. } => Err(BackendError::new(
            FailureKind::InvalidRequest,
            TOOL_CHOICE_UNSUPPORTED,
        )),
    }
}

pub struct LedgerOutcome<'a> {
    pub usage: Option<Usage>,
    pub request_id: Option<&'a str>,
    pub error_code: Option<&'static str>,
}

#[async_trait]
pub trait LedgerEntry: Send {
    async fn finish(self: Box<Self>, outcome: LedgerOutcome<'_>);
}

#[async_trait]
pub trait UsageLedger: Send + Sync {
    async fn begin(
        &self,
        slot: &str,
        provider: &str,
        model: &str,
    ) -> Result<Box<dyn LedgerEntry>, BackendError>;
}

pub struct ProviderHandle {
    pub backend: Arc<dyn ToolBackend>,
    pub permits: Arc<Semaphore>,
    pub queue_timeout: Duration,
}

impl ProviderHandle {
    pub fn new(backend: Arc<dyn ToolBackend>, concurrency: usize, queue_timeout: Duration) -> Self {
        Self {
            backend,
            permits: Arc::new(Semaphore::new(concurrency)),
            queue_timeout,
        }
    }
}

pub struct Routed {
    pub response: ToolChatResponse,
    pub provider: String,
    pub attempts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    UnknownSlot,
    Failed { last: BackendError, attempts: usize },
}

pub struct SlotRouter {
    slots: BTreeMap<String, Vec<Target>>,
    providers: BTreeMap<String, ProviderHandle>,
    ledger: Arc<dyn UsageLedger>,
    shutdown: watch::Sender<Shutdown>,
}

impl SlotRouter {
    pub fn new(
        slots: BTreeMap<String, Vec<Target>>,
        providers: BTreeMap<String, ProviderHandle>,
        ledger: Arc<dyn UsageLedger>,
    ) -> Self {
        Self {
            slots,
            providers,
            ledger,
            shutdown: watch::Sender::new(Shutdown::Serving),
        }
    }

    pub fn start_drain(&self) {
        self.shutdown.send_replace(Shutdown::Draining);
    }

    pub fn cancel_all(&self) {
        self.shutdown.send_replace(Shutdown::Closing);
    }

    async fn cancelled(&self, target: &Target) {
        let limit = if target.cancel_on_shutdown {
            Shutdown::Draining
        } else {
            Shutdown::Closing
        };
        let mut stage = self.shutdown.subscribe();
        if stage.wait_for(|stage| *stage >= limit).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    async fn begin_entry(
        &self,
        slot: &str,
        target: &Target,
        deadline: Instant,
    ) -> Result<Box<dyn LedgerEntry>, BackendError> {
        let begin = tokio::time::timeout_at(
            deadline,
            self.ledger.begin(slot, &target.provider, &target.model),
        );
        let abandoned = async {
            self.cancelled(target).await;
            tokio::time::sleep(LEDGER_BEGIN_GRACE).await;
        };
        tokio::select! {
            biased;
            begun = begin => begun
                .map_err(|_| BackendError::new(FailureKind::Timeout, "ledger_timeout"))?,
            () = abandoned => Err(shutting_down()),
        }
    }

    pub fn slot_names(&self) -> Vec<&str> {
        self.slots.keys().map(String::as_str).collect()
    }

    pub async fn complete(
        &self,
        slot: &str,
        request: &ToolChatRequest,
    ) -> Result<Routed, RouteError> {
        self.complete_within(slot, request, None).await
    }

    pub async fn complete_within(
        &self,
        slot: &str,
        request: &ToolChatRequest,
        budget: Option<Duration>,
    ) -> Result<Routed, RouteError> {
        self.complete_capped(slot, request, budget, None).await
    }

    pub async fn complete_capped(
        &self,
        slot: &str,
        request: &ToolChatRequest,
        budget: Option<Duration>,
        provider_cap: Option<Duration>,
    ) -> Result<Routed, RouteError> {
        let configured = self.slots.get(slot).ok_or(RouteError::UnknownSlot)?;
        let slot_deadline = configured
            .first()
            .map_or(Duration::ZERO, |target| target.deadline);
        let deadline =
            Instant::now() + budget.map_or(slot_deadline, |asked| asked.min(slot_deadline));
        let targets: Vec<&Target> = configured
            .iter()
            .filter(|target| self.can_serve(target, request))
            .collect();
        if targets.is_empty() {
            return Err(RouteError::Failed {
                last: self.unservable(configured, request),
                attempts: 0,
            });
        }
        let mut last = BackendError::new(FailureKind::Unavailable, "no_target");
        for (index, target) in targets.iter().enumerate() {
            let last_target = index + 1 == targets.len();
            match self
                .attempt_with_retries(slot, target, request, (deadline, provider_cap), last_target)
                .await
            {
                Ok(response) => {
                    if index > 0 {
                        tracing::warn!(
                            slot,
                            provider = %target.provider,
                            attempt = index + 1,
                            "AI_GATEWAY_FALLBACK_SERVED"
                        );
                    }
                    return Ok(Routed {
                        response,
                        provider: target.provider.clone(),
                        attempts: index + 1,
                    });
                }
                Err(error) => {
                    let next = targets
                        .get(index + 1)
                        .filter(|_| error.kind.allows_fallback());
                    tracing::warn!(
                        slot,
                        provider = %target.provider,
                        kind = error.kind.as_str(),
                        reason = error.reason,
                        next_provider = next.map(|next| next.provider.as_str()).unwrap_or(""),
                        "AI_GATEWAY_ATTEMPT_FAILED"
                    );
                    last = error;
                    if next.is_none() {
                        return Err(RouteError::Failed {
                            last,
                            attempts: index + 1,
                        });
                    }
                }
            }
        }
        Err(RouteError::Failed {
            last,
            attempts: targets.len(),
        })
    }

    fn unservable(&self, configured: &[Target], request: &ToolChatRequest) -> BackendError {
        let only_images_block = request.has_images()
            && configured
                .iter()
                .any(|target| self.can_serve_tool_choice(target, request));
        let reason = if only_images_block {
            IMAGES_UNSUPPORTED
        } else {
            TOOL_CHOICE_UNSUPPORTED
        };
        BackendError::new(FailureKind::InvalidRequest, reason)
    }

    fn can_serve(&self, target: &Target, request: &ToolChatRequest) -> bool {
        self.can_serve_tool_choice(target, request) && self.can_serve_images(target, request)
    }

    fn can_serve_images(&self, target: &Target, request: &ToolChatRequest) -> bool {
        !request.has_images()
            || self
                .providers
                .get(&target.provider)
                .is_none_or(|handle| handle.backend.supports_images())
    }

    fn can_serve_tool_choice(&self, target: &Target, request: &ToolChatRequest) -> bool {
        !request.tool_choice.forces_tool()
            || self
                .providers
                .get(&target.provider)
                .is_none_or(|handle| handle.backend.supports_forced_tool_choice())
    }

    async fn attempt_with_retries(
        &self,
        slot: &str,
        target: &Target,
        request: &ToolChatRequest,
        limits: (Instant, Option<Duration>),
        last_target: bool,
    ) -> Result<ToolChatResponse, BackendError> {
        let (deadline, provider_cap) = limits;
        let provider_deadline =
            provider_cap.map_or(deadline, |cap| deadline.min(Instant::now() + cap));
        let retryable = |kind: FailureKind| {
            if last_target {
                kind.retryable_without_fallback()
            } else {
                kind.retryable()
            }
        };
        let mut tries = 1;
        loop {
            let wait = target
                .retry_backoff
                .saturating_mul(2u32.saturating_pow(tries - 1));
            match self
                .attempt(slot, target, request, provider_deadline, last_target)
                .await
            {
                Err(error)
                    if retryable(error.kind)
                        && tries < target.attempts
                        && Instant::now()
                            .checked_add(wait)
                            .is_some_and(|resume| resume < provider_deadline) =>
                {
                    tracing::warn!(
                        slot,
                        provider = %target.provider,
                        attempt = tries,
                        kind = error.kind.as_str(),
                        reason = error.reason,
                        wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                        "AI_GATEWAY_RETRY"
                    );
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = self.cancelled(target) => {}
                    }
                    tries += 1;
                }
                outcome => return outcome,
            }
        }
    }

    async fn attempt(
        &self,
        slot: &str,
        target: &Target,
        request: &ToolChatRequest,
        deadline: Instant,
        last_target: bool,
    ) -> Result<ToolChatResponse, BackendError> {
        if Instant::now() >= deadline {
            return Err(BackendError::new(FailureKind::Timeout, "request_deadline"));
        }
        let handle = self
            .providers
            .get(&target.provider)
            .ok_or(BackendError::new(
                FailureKind::Permanent,
                "unknown_provider",
            ))?;
        let request = &*adapt_tool_choice(request, handle.backend.as_ref())?;
        let attempt_started = Instant::now();
        let queue_limit = if last_target {
            handle.queue_timeout
        } else {
            target.queue_timeout.unwrap_or(handle.queue_timeout)
        };
        let queue_deadline = deadline.min(attempt_started + queue_limit);
        let queued =
            tokio::time::timeout_at(queue_deadline, Arc::clone(&handle.permits).acquire_owned());
        let permit = tokio::select! {
            biased;
            () = self.cancelled(target) => return Err(shutting_down()),
            permit = queued => permit
                .map_err(|_| BackendError::new(FailureKind::Busy, "queue_timeout"))?
                .map_err(|_| BackendError::new(FailureKind::Permanent, "pool_closed"))?,
        };
        let queued_ms = attempt_started.elapsed().as_millis();
        let deadline = deadline.min(Instant::now() + target.timeout);
        let call = CallTarget {
            model: target.model.clone(),
            max_tokens: request
                .max_tokens
                .map_or(target.max_tokens, |asked| asked.min(target.max_tokens)),
            temperature: target.temperature,
            effort: target.effort.clone(),
        };
        let ledger_started = Instant::now();
        let entry = if handle.backend.records_own_usage() {
            None
        } else {
            Some(self.begin_entry(slot, target, deadline).await?)
        };
        let ledger_begin_ms = ledger_started.elapsed().as_millis();
        let backend_started = Instant::now();
        let answered = crate::usage::with_purpose(
            slot,
            tokio::time::timeout_at(deadline, handle.backend.complete(request, &call)),
        );
        let result = tokio::select! {
            biased;
            () = self.cancelled(target) => Err(shutting_down()),
            answer = answered => answer
                .unwrap_or(Err(BackendError::new(FailureKind::Timeout, "slot_timeout"))),
        };
        let backend_ms = backend_started.elapsed().as_millis();
        drop(permit);
        log_max_tokens_stop(
            slot,
            target,
            &call,
            handle.backend.sent_max_tokens(&call),
            &result,
        );
        let ledger_finish_started = Instant::now();
        if let Some(entry) = entry {
            let outcome = match &result {
                Ok(response) => LedgerOutcome {
                    usage: response.usage,
                    request_id: response.request_id.as_deref(),
                    error_code: None,
                },
                Err(error) => LedgerOutcome {
                    usage: error.stopped.as_ref().and_then(|reply| reply.usage),
                    request_id: error
                        .stopped
                        .as_ref()
                        .and_then(|reply| reply.request_id.as_deref()),
                    error_code: Some(error.kind.ledger_code()),
                },
            };
            if tokio::time::timeout(LEDGER_FINISH_BUDGET, entry.finish(outcome))
                .await
                .is_err()
            {
                tracing::warn!(
                    slot,
                    provider = %target.provider,
                    "AI_GATEWAY_LEDGER_FINISH_LATE"
                );
            }
        }
        tracing::info!(
            slot,
            provider = %target.provider,
            queue_ms = u64::try_from(queued_ms).unwrap_or(u64::MAX),
            ledger_begin_ms = u64::try_from(ledger_begin_ms).unwrap_or(u64::MAX),
            backend_ms = u64::try_from(backend_ms).unwrap_or(u64::MAX),
            ledger_finish_ms = u64::try_from(ledger_finish_started.elapsed().as_millis()).unwrap_or(u64::MAX),
            total_ms = u64::try_from(attempt_started.elapsed().as_millis()).unwrap_or(u64::MAX),
            error_kind = result.as_ref().err().map(|error| error.kind.as_str()).unwrap_or("none"),
            "AI_GATEWAY_ATTEMPT_TIMING"
        );
        result
    }
}

fn log_max_tokens_stop(
    slot: &str,
    target: &Target,
    call: &CallTarget,
    sent_max_tokens: Option<u32>,
    result: &Result<ToolChatResponse, BackendError>,
) {
    let truncated = match result {
        Ok(response) if response.stop_reason == StopReason::MaxTokens => {
            let model = if response.model.is_empty() {
                target.model.as_str()
            } else {
                response.model.as_str()
            };
            Some((model, response.usage.map(|usage| usage.output_tokens)))
        }
        Err(error) => error
            .stopped
            .as_ref()
            .filter(|reply| reply.stop_reason == Some("max_tokens"))
            .map(|reply| {
                let model = if reply.model.is_empty() {
                    target.model.as_str()
                } else {
                    reply.model.as_str()
                };
                (model, reply.usage.map(|usage| usage.output_tokens))
            }),
        Ok(_) => None,
    };
    if let Some((model, output_tokens)) = truncated {
        tracing::warn!(
            slot,
            provider = %target.provider,
            model,
            requested_max_tokens = call.max_tokens,
            sent_max_tokens,
            output_tokens,
            "AI_GATEWAY_MAX_TOKENS_REACHED"
        );
    }
}

pub struct PostgresLedger;

struct PostgresEntry(crate::usage::Attempt);

#[async_trait]
impl LedgerEntry for PostgresEntry {
    async fn finish(self: Box<Self>, outcome: LedgerOutcome<'_>) {
        self.0
            .finish_call(
                outcome
                    .usage
                    .map(|usage| (usage.total_input(), usage.output_tokens)),
                outcome.request_id,
                outcome.error_code,
            )
            .await;
    }
}

#[async_trait]
impl UsageLedger for PostgresLedger {
    async fn begin(
        &self,
        slot: &str,
        provider: &str,
        model: &str,
    ) -> Result<Box<dyn LedgerEntry>, BackendError> {
        crate::usage::Attempt::begin_call(provider, slot, model)
            .await
            .map(|attempt| Box::new(PostgresEntry(attempt)) as Box<dyn LedgerEntry>)
            .map_err(|_| BackendError::new(FailureKind::Unavailable, "ledger_unavailable"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_chat::backend::StoppedReply;
    use crate::tool_chat::types::{ContentBlock, Message, Role, StopReason, Usage};
    use std::sync::Mutex;

    struct FakeBackend {
        outcomes: Mutex<Vec<Result<ToolChatResponse, BackendError>>>,
        calls: Mutex<Vec<CallTarget>>,
        requests: Mutex<Vec<ToolChatRequest>>,
        forwards: bool,
        supports_forced: bool,
        supports_images: bool,
    }

    impl FakeBackend {
        fn new(outcomes: Vec<Result<ToolChatResponse, BackendError>>) -> Arc<Self> {
            Self::build(outcomes, false, false, true)
        }
        fn forwarding(outcomes: Vec<Result<ToolChatResponse, BackendError>>) -> Arc<Self> {
            Self::build(outcomes, true, true, true)
        }
        fn emulating_forced(outcomes: Vec<Result<ToolChatResponse, BackendError>>) -> Arc<Self> {
            Self::build(outcomes, false, true, true)
        }
        fn text_only(outcomes: Vec<Result<ToolChatResponse, BackendError>>) -> Arc<Self> {
            Self::build(outcomes, false, true, false)
        }
        fn build(
            outcomes: Vec<Result<ToolChatResponse, BackendError>>,
            forwards: bool,
            supports_forced: bool,
            supports_images: bool,
        ) -> Arc<Self> {
            Arc::new(Self {
                outcomes: Mutex::new(outcomes),
                calls: Mutex::new(Vec::new()),
                requests: Mutex::new(Vec::new()),
                forwards,
                supports_forced,
                supports_images,
            })
        }
        fn requests(&self) -> Vec<ToolChatRequest> {
            self.requests.lock().map(|r| r.clone()).unwrap_or_default()
        }
        fn calls(&self) -> Vec<CallTarget> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }
    }

    #[async_trait]
    impl ToolBackend for FakeBackend {
        fn forwards_tool_choice(&self) -> bool {
            self.forwards
        }

        fn supports_forced_tool_choice(&self) -> bool {
            self.supports_forced
        }

        fn supports_images(&self) -> bool {
            self.supports_images
        }

        async fn complete(
            &self,
            request: &ToolChatRequest,
            target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(target.clone());
            }
            if let Ok(mut requests) = self.requests.lock() {
                requests.push(request.clone());
            }
            let mut outcomes = self
                .outcomes
                .lock()
                .map_err(|_| BackendError::new(FailureKind::Unavailable, "poisoned"))?;
            if outcomes.is_empty() {
                return Err(BackendError::new(FailureKind::Unavailable, "exhausted"));
            }
            outcomes.remove(0)
        }
    }

    type LedgerRows = Arc<Mutex<Vec<(String, String, String, Option<&'static str>, Option<u64>)>>>;

    #[derive(Default)]
    struct FakeLedger {
        rows: LedgerRows,
    }

    struct FakeEntry {
        rows: LedgerRows,
        key: (String, String, String),
    }

    #[async_trait]
    impl LedgerEntry for FakeEntry {
        async fn finish(self: Box<Self>, outcome: LedgerOutcome<'_>) {
            if let Ok(mut rows) = self.rows.lock() {
                rows.push((
                    self.key.0.clone(),
                    self.key.1.clone(),
                    self.key.2.clone(),
                    outcome.error_code,
                    outcome.usage.map(|usage| usage.output_tokens),
                ));
            }
        }
    }

    #[async_trait]
    impl UsageLedger for FakeLedger {
        async fn begin(
            &self,
            slot: &str,
            provider: &str,
            model: &str,
        ) -> Result<Box<dyn LedgerEntry>, BackendError> {
            Ok(Box::new(FakeEntry {
                rows: Arc::clone(&self.rows),
                key: (slot.into(), provider.into(), model.into()),
            }))
        }
    }

    struct StalledLedger {
        stall_begin: bool,
    }

    struct StalledEntry;

    #[async_trait]
    impl LedgerEntry for StalledEntry {
        async fn finish(self: Box<Self>, _outcome: LedgerOutcome<'_>) {
            std::future::pending::<()>().await;
        }
    }

    #[async_trait]
    impl UsageLedger for StalledLedger {
        async fn begin(
            &self,
            _slot: &str,
            _provider: &str,
            _model: &str,
        ) -> Result<Box<dyn LedgerEntry>, BackendError> {
            if self.stall_begin {
                std::future::pending::<()>().await;
            }
            Ok(Box::new(StalledEntry))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_ledger_neither_outlives_the_slot_timeout_nor_holds_the_permit() {
        for stall_begin in [true, false] {
            let backend = FakeBackend::new(vec![Ok(answer("one")), Ok(answer("two"))]);
            let router = SlotRouter::new(
                BTreeMap::from([("slot_a".to_owned(), vec![target("p", "m")])]),
                BTreeMap::from([(
                    "p".to_owned(),
                    ProviderHandle::new(backend, 1, Duration::from_millis(50)),
                )]),
                Arc::new(StalledLedger { stall_begin }),
            );
            let asked = request(None);
            let started = Instant::now();
            let (first, second) = tokio::join!(
                router.complete("slot_a", &asked),
                router.complete("slot_a", &asked)
            );
            let elapsed = started.elapsed();
            if stall_begin {
                assert!(matches!(
                    first,
                    Err(RouteError::Failed { ref last, .. }) if last.kind == FailureKind::Timeout
                ));
                assert!(elapsed <= Duration::from_secs(5));
            } else {
                assert!(first.is_ok());
                assert!(second.is_ok());
                assert!(elapsed <= LEDGER_FINISH_BUDGET);
            }
        }
    }

    fn answer(text: &str) -> ToolChatResponse {
        ToolChatResponse {
            model: "served".into(),
            content: vec![ContentBlock::Text {
                text: text.into(),
                cache_control: None,
            }],
            stop_reason: StopReason::EndTurn,
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 2,
                ..Usage::default()
            }),
            request_id: None,
        }
    }

    fn request(max_tokens: Option<u32>) -> ToolChatRequest {
        ToolChatRequest {
            system: String::new().into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "q".into(),
                    cache_control: None,
                }],
            }],
            tools: Vec::new(),
            max_tokens,
            tool_choice: Default::default(),
            output_schema: None,
        }
    }

    fn target(provider: &str, model: &str) -> Target {
        Target {
            provider: provider.into(),
            model: model.into(),
            timeout: Duration::from_secs(5),
            queue_timeout: None,
            max_tokens: 500,
            attempts: 1,
            retry_backoff: Duration::ZERO,
            deadline: Duration::from_secs(60),
            cancel_on_shutdown: false,
            temperature: None,
            effort: None,
        }
    }

    fn router(
        chain: Vec<Target>,
        backends: Vec<(&str, Arc<FakeBackend>)>,
        ledger: Arc<FakeLedger>,
    ) -> SlotRouter {
        let providers = backends
            .into_iter()
            .map(|(name, backend)| {
                (
                    name.to_owned(),
                    ProviderHandle::new(backend, 1, Duration::from_millis(50)),
                )
            })
            .collect();
        SlotRouter::new(
            BTreeMap::from([("slot_a".to_owned(), chain)]),
            providers,
            ledger,
        )
    }

    struct HangingBackend;

    #[async_trait]
    impl ToolBackend for HangingBackend {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_provider_leaves_time_for_the_next_one_when_the_caller_caps_providers() {
        let next = FakeBackend::new(vec![Ok(answer("from second"))]);
        let providers = BTreeMap::from([
            (
                "plan".to_owned(),
                ProviderHandle::new(Arc::new(HangingBackend), 1, Duration::from_millis(50)),
            ),
            (
                "fake".to_owned(),
                ProviderHandle::new(next, 1, Duration::from_millis(50)),
            ),
        ]);
        let mut first = target("plan", "m1");
        first.timeout = Duration::from_secs(30);
        first.attempts = 2;
        first.retry_backoff = Duration::from_secs(1);
        let router = SlotRouter::new(
            BTreeMap::from([("slot_a".to_owned(), vec![first, target("fake", "m2")])]),
            providers,
            Arc::new(FakeLedger::default()),
        );
        let routed = router
            .complete_capped(
                "slot_a",
                &request(None),
                Some(Duration::from_secs(12)),
                Some(Duration::from_secs(7)),
            )
            .await
            .expect("fallback within the budget");
        assert_eq!(routed.provider, "fake");
    }

    struct LateBackend {
        delay: Duration,
        outcome: Result<ToolChatResponse, BackendError>,
        calls: Mutex<usize>,
    }

    impl LateBackend {
        fn new(delay: Duration, outcome: Result<ToolChatResponse, BackendError>) -> Arc<Self> {
            Arc::new(Self {
                delay,
                outcome,
                calls: Mutex::new(0),
            })
        }
        fn calls(&self) -> usize {
            self.calls.lock().map(|calls| *calls).unwrap_or_default()
        }
    }

    #[async_trait]
    impl ToolBackend for LateBackend {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            if let Ok(mut calls) = self.calls.lock() {
                *calls += 1;
            }
            tokio::time::sleep(self.delay).await;
            self.outcome.clone()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_retryable_failures_share_one_time_limit_per_provider() {
        for (failure_after, expected_tries) in [(5000, 2), (6500, 1)] {
            let overloaded = LateBackend::new(
                Duration::from_millis(failure_after),
                Err(BackendError::new(
                    FailureKind::Overloaded,
                    "upstream_overloaded",
                )),
            );
            let next = LateBackend::new(Duration::from_secs(3), Ok(answer("from second")));
            let first = Target {
                timeout: Duration::from_secs(30),
                attempts: 2,
                retry_backoff: Duration::from_secs(1),
                ..target("plan", "m1")
            };
            let router = SlotRouter::new(
                BTreeMap::from([("slot_a".to_owned(), vec![first, target("fake", "m2")])]),
                BTreeMap::from([
                    (
                        "plan".to_owned(),
                        ProviderHandle::new(overloaded.clone(), 1, Duration::from_millis(50)),
                    ),
                    (
                        "fake".to_owned(),
                        ProviderHandle::new(next.clone(), 1, Duration::from_millis(50)),
                    ),
                ]),
                Arc::new(FakeLedger::default()),
            );
            let started = Instant::now();
            let routed = router
                .complete_capped(
                    "slot_a",
                    &request(None),
                    Some(Duration::from_secs(12)),
                    Some(Duration::from_secs(7)),
                )
                .await
                .expect("fallback within the budget");
            assert_eq!(routed.provider, "fake", "{failure_after}");
            assert_eq!(overloaded.calls(), expected_tries, "{failure_after}");
            assert!(started.elapsed() <= Duration::from_secs(12));
        }
    }

    #[tokio::test]
    async fn a_billed_reply_without_usable_output_is_ledgered_with_its_tokens() {
        let backend = FakeBackend::new(vec![Err(BackendError::stopped(
            "refusal",
            StoppedReply {
                stop_reason: Some("refusal"),
                model: "m1".into(),
                usage: Some(Usage {
                    output_tokens: 7,
                    ..Usage::default()
                }),
                request_id: Some("msg_1".into()),
            },
        ))]);
        let ledger = Arc::new(FakeLedger::default());
        let router = router(
            vec![target("plan", "m1")],
            vec![("plan", backend)],
            ledger.clone(),
        );
        assert!(router.complete("slot_a", &request(None)).await.is_err());
        let rows = ledger.rows.lock().map(|r| r.clone()).unwrap_or_default();
        assert_eq!(
            rows,
            vec![(
                "slot_a".into(),
                "plan".into(),
                "m1".into(),
                Some("invalid_output"),
                Some(7)
            )]
        );
    }

    #[tokio::test]
    async fn limit_on_the_primary_falls_back_in_order_and_both_attempts_are_ledgered() {
        let primary = FakeBackend::new(vec![Err(BackendError::new(
            FailureKind::Limit,
            "usage_limit",
        ))]);
        let second = FakeBackend::new(vec![Ok(answer("from second"))]);
        let ledger = Arc::new(FakeLedger::default());
        let router = router(
            vec![target("plan", "m1"), target("fake", "m2")],
            vec![("plan", primary.clone()), ("fake", second.clone())],
            ledger.clone(),
        );
        let routed = router
            .complete("slot_a", &request(Some(9000)))
            .await
            .expect("fallback");
        assert_eq!(routed.provider, "fake");
        assert_eq!(routed.attempts, 2);
        assert_eq!(second.calls()[0].max_tokens, 500);
        let rows = ledger.rows.lock().map(|r| r.clone()).unwrap_or_default();
        assert_eq!(
            rows,
            vec![
                (
                    "slot_a".into(),
                    "plan".into(),
                    "m1".into(),
                    Some("rate_limited"),
                    None
                ),
                ("slot_a".into(), "fake".into(), "m2".into(), None, Some(2)),
            ]
        );
    }

    #[tokio::test]
    async fn empty_chain_and_invalid_requests_do_not_fall_back() {
        let primary = FakeBackend::new(vec![Err(BackendError::new(
            FailureKind::Limit,
            "usage_limit",
        ))]);
        let ledger = Arc::new(FakeLedger::default());
        let alone = router(
            vec![target("plan", "m1")],
            vec![("plan", primary)],
            ledger.clone(),
        );
        assert_eq!(
            alone.complete("slot_a", &request(None)).await.err(),
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Limit, "usage_limit"),
                attempts: 1
            })
        );
        let invalid = FakeBackend::new(vec![Err(BackendError::new(
            FailureKind::InvalidRequest,
            "x",
        ))]);
        let spare = FakeBackend::new(vec![Ok(answer("never"))]);
        let chained = router(
            vec![target("plan", "m1"), target("fake", "m2")],
            vec![("plan", invalid), ("fake", spare.clone())],
            ledger,
        );
        assert!(chained.complete("slot_a", &request(None)).await.is_err());
        assert!(spare.calls().is_empty());
        assert_eq!(
            chained.complete("missing", &request(None)).await.err(),
            Some(RouteError::UnknownSlot)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn upstream_overload_is_retried_within_the_configured_attempts() {
        let overloaded = || {
            Err(BackendError::new(
                FailureKind::Overloaded,
                "upstream_overloaded",
            ))
        };
        let retried = Target {
            attempts: 3,
            retry_backoff: Duration::from_millis(100),
            ..target("plan", "m1")
        };
        let backend = FakeBackend::new(vec![overloaded(), overloaded(), Ok(answer("third"))]);
        let ledger = Arc::new(FakeLedger::default());
        let served = router(
            vec![retried.clone()],
            vec![("plan", backend.clone())],
            ledger.clone(),
        );
        let started = Instant::now();
        let routed = served
            .complete("slot_a", &request(None))
            .await
            .expect("third attempt serves");
        assert_eq!(backend.calls().len(), 3);
        assert_eq!(started.elapsed(), Duration::from_millis(300));
        assert_eq!(routed.provider, "plan");
        let exhausted = FakeBackend::new(vec![overloaded(), overloaded(), overloaded()]);
        let failing = router(
            vec![retried],
            vec![("plan", exhausted.clone())],
            ledger.clone(),
        );
        assert_eq!(
            failing.complete("slot_a", &request(None)).await.err(),
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Overloaded, "upstream_overloaded"),
                attempts: 1
            })
        );
        assert_eq!(exhausted.calls().len(), 3);
        let limited = FakeBackend::new(vec![
            Err(BackendError::new(FailureKind::Limit, "usage_limit")),
            Ok(answer("never")),
        ]);
        let once = router(
            vec![Target {
                attempts: 3,
                ..target("plan", "m1")
            }],
            vec![("plan", limited.clone())],
            ledger,
        );
        assert!(once.complete("slot_a", &request(None)).await.is_err());
        assert_eq!(limited.calls().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_stop_at_the_request_deadline() {
        let overloaded = || {
            Err(BackendError::new(
                FailureKind::Overloaded,
                "upstream_overloaded",
            ))
        };
        let bounded = Target {
            attempts: 8,
            retry_backoff: Duration::from_secs(1),
            deadline: Duration::from_secs(3),
            ..target("plan", "m1")
        };
        let backend = FakeBackend::new((0..8).map(|_| overloaded()).collect());
        let router = router(
            vec![bounded],
            vec![("plan", backend.clone())],
            Arc::new(FakeLedger::default()),
        );
        let started = Instant::now();
        assert!(router.complete("slot_a", &request(None)).await.is_err());
        assert_eq!(backend.calls().len(), 2);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_budget_caps_retries_below_the_slot_deadline() {
        let chain = || {
            vec![Target {
                attempts: 8,
                retry_backoff: Duration::from_secs(1),
                ..target("plan", "m1")
            }]
        };
        let overloaded = || {
            (0..8)
                .map(|_| {
                    Err(BackendError::new(
                        FailureKind::Overloaded,
                        "upstream_overloaded",
                    ))
                })
                .collect::<Vec<_>>()
        };
        let capped = FakeBackend::new(overloaded());
        let uncapped = FakeBackend::new(overloaded());
        let started = Instant::now();
        let capped_router = router(
            chain(),
            vec![("plan", capped.clone())],
            Arc::new(FakeLedger::default()),
        );
        assert!(capped_router
            .complete_within("slot_a", &request(None), Some(Duration::from_millis(2500)))
            .await
            .is_err());
        assert_eq!(capped.calls().len(), 2);
        assert!(started.elapsed() <= Duration::from_millis(2500));
        let uncapped_router = router(
            chain(),
            vec![("plan", uncapped.clone())],
            Arc::new(FakeLedger::default()),
        );
        assert!(uncapped_router
            .complete_within("slot_a", &request(None), Some(Duration::MAX))
            .await
            .is_err());
        assert!(uncapped.calls().len() > 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_budget_cuts_a_stalled_backend_call_short() {
        struct Stalled;
        #[async_trait]
        impl ToolBackend for Stalled {
            async fn complete(
                &self,
                _request: &ToolChatRequest,
                _target: &CallTarget,
            ) -> Result<ToolChatResponse, BackendError> {
                std::future::pending().await
            }
        }
        let providers = BTreeMap::from([(
            "plan".to_owned(),
            ProviderHandle::new(Arc::new(Stalled), 1, Duration::from_millis(50)),
        )]);
        let router = SlotRouter::new(
            BTreeMap::from([("slot_a".to_owned(), vec![target("plan", "m1")])]),
            providers,
            Arc::new(FakeLedger::default()),
        );
        let started = Instant::now();
        let failure = router
            .complete_within("slot_a", &request(None), Some(Duration::from_secs(2)))
            .await
            .err();
        assert_eq!(
            failure,
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Timeout, "slot_timeout"),
                attempts: 1
            })
        );
        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }

    #[tokio::test]
    async fn forced_tool_choice_skips_backends_that_cannot_honour_it_and_none_strips_their_tools() {
        let tool = || crate::tool_chat::types::ToolSpec {
            name: "lookup".into(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
            cache_control: None,
        };
        let forced = ToolChatRequest {
            tools: vec![tool()],
            tool_choice: ToolChoice::Tool {
                name: "lookup".into(),
            },
            ..request(None)
        };
        let plain = FakeBackend::new(vec![Ok(answer("plain"))]);
        let api = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "down")),
            Ok(answer("api")),
        ]);
        let mixed = router(
            vec![target("api", "m1"), target("plan", "m2")],
            vec![("api", api.clone()), ("plan", plain.clone())],
            Arc::new(FakeLedger::default()),
        );
        assert_eq!(
            mixed.complete("slot_a", &forced).await.err(),
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Unavailable, "down"),
                attempts: 1
            })
        );
        assert!(plain.calls().is_empty());
        assert_eq!(api.requests()[0].tool_choice, forced.tool_choice);
        assert_eq!(api.requests()[0].tools.len(), 1);

        let only_plain = router(
            vec![target("plan", "m2")],
            vec![("plan", plain.clone())],
            Arc::new(FakeLedger::default()),
        );
        assert_eq!(
            only_plain.complete("slot_a", &forced).await.err(),
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::InvalidRequest, TOOL_CHOICE_UNSUPPORTED),
                attempts: 0
            })
        );
        assert!(plain.calls().is_empty());

        let none = ToolChatRequest {
            tools: vec![tool()],
            tool_choice: ToolChoice::None,
            ..request(None)
        };
        assert!(only_plain.complete("slot_a", &none).await.is_ok());
        let seen = plain.requests();
        assert!(seen[0].tools.is_empty());
        assert_eq!(seen[0].tool_choice, ToolChoice::Auto);
        assert!(mixed.complete("slot_a", &none).await.is_ok());
        let seen = api.requests();
        assert_eq!(seen.last().map(|r| r.tools.len()), Some(1));
        assert_eq!(
            seen.last().map(|r| r.tool_choice.clone()),
            Some(ToolChoice::None)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_primary_leaves_the_default_deadline_to_the_fallback() {
        let config = crate::tool_chat::config::GatewayConfig::parse(
            r#"
listen = "127.0.0.1:18790"
max_request_bytes = 1024

[providers.plan]
kind = "codex_plan"
concurrency = 1
queue_timeout_ms = 1000
base_url = "http://127.0.0.1:1/v1"
request_timeout_ms = 1000

[providers.fake]
kind = "codex_plan"
concurrency = 1
queue_timeout_ms = 1000
base_url = "http://127.0.0.1:1/v1"
request_timeout_ms = 1000

[slots.slot_a]
provider = "plan"
model = "m1"
timeout_ms = 1000
max_tokens = 10
fallback = [{ provider = "fake", model = "m2", timeout_ms = 1000 }]
"#,
        )
        .expect("config");
        let chain = config.targets(&config.slots["slot_a"]);
        let stalled = Arc::new(StalledBackend);
        let second = FakeBackend::new(vec![Ok(answer("second"))]);
        let router = SlotRouter::new(
            BTreeMap::from([("slot_a".to_owned(), chain)]),
            BTreeMap::from([
                (
                    "plan".to_owned(),
                    ProviderHandle::new(stalled, 1, Duration::from_millis(50)),
                ),
                (
                    "fake".to_owned(),
                    ProviderHandle::new(second.clone(), 1, Duration::from_millis(50)),
                ),
            ]),
            Arc::new(FakeLedger::default()),
        );
        let routed = router
            .complete("slot_a", &request(None))
            .await
            .expect("fallback serves after the primary timeout");
        assert_eq!(routed.provider, "fake");
        assert_eq!(second.calls().len(), 1);
    }

    struct StalledBackend;

    #[async_trait]
    impl ToolBackend for StalledBackend {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn queued_requests_wait_for_a_permit_without_losing_their_call_time() {
        let backend = FakeBackend::new(vec![Ok(answer("one")), Ok(answer("two"))]);
        let short = Target {
            timeout: Duration::from_millis(100),
            ..target("plan", "m1")
        };
        let router = SlotRouter::new(
            BTreeMap::from([("slot_a".to_owned(), vec![short])]),
            BTreeMap::from([(
                "plan".to_owned(),
                ProviderHandle::new(backend.clone(), 1, Duration::from_secs(60)),
            )]),
            Arc::new(FakeLedger::default()),
        );
        let permit = router
            .providers
            .get("plan")
            .map(|handle| Arc::clone(&handle.permits))
            .expect("plan handle")
            .acquire_owned()
            .await
            .expect("permit");
        let release = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(permit);
        };
        let asked = request(None);
        let (routed, ()) = tokio::join!(router.complete("slot_a", &asked), release);
        assert!(routed.is_ok());
        assert_eq!(backend.calls().len(), 1);
    }

    #[tokio::test]
    async fn a_saturated_provider_reports_busy_and_hands_over() {
        let held = FakeBackend::new(Vec::new());
        let second = FakeBackend::new(vec![Ok(answer("second"))]);
        let ledger = Arc::new(FakeLedger::default());
        let router = router(
            vec![target("plan", "m1"), target("fake", "m2")],
            vec![("plan", held), ("fake", second)],
            ledger,
        );
        let permit = router
            .providers
            .get("plan")
            .map(|handle| Arc::clone(&handle.permits))
            .expect("plan handle")
            .acquire_owned()
            .await
            .expect("permit");
        let routed = router
            .complete("slot_a", &request(None))
            .await
            .expect("handover");
        assert_eq!(routed.provider, "fake");
        drop(permit);
    }

    #[tokio::test(start_paused = true)]
    async fn forced_tool_choice_retries_transient_529_on_the_last_usable_target() {
        let tool = crate::tool_chat::types::ToolSpec {
            name: "lookup".into(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
            cache_control: None,
        };
        let forced = ToolChatRequest {
            tools: vec![tool],
            tool_choice: ToolChoice::Any,
            ..request(None)
        };
        let api = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Err(BackendError::new(FailureKind::Unavailable, "http_status")),
            Ok(answer("served")),
        ]);
        let plan = FakeBackend::new(vec![Ok(answer("plan"))]);
        let primary = Target {
            attempts: 4,
            retry_backoff: Duration::from_millis(100),
            ..target("api", "m1")
        };
        let fallback = Target {
            attempts: 4,
            retry_backoff: Duration::from_millis(100),
            ..target("plan", "m2")
        };
        let routed_router = router(
            vec![primary, fallback],
            vec![("api", api.clone()), ("plan", plan.clone())],
            Arc::new(FakeLedger::default()),
        );
        let started = Instant::now();
        let routed = routed_router
            .complete("slot_a", &forced)
            .await
            .expect("transient 529 retried on last usable target");
        assert_eq!(routed.provider, "api");
        assert_eq!(routed.attempts, 1);
        assert_eq!(api.calls().len(), 3);
        assert!(plan.calls().is_empty());
        assert_eq!(started.elapsed(), Duration::from_millis(300));

        let capped_api = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Ok(answer("too late")),
        ]);
        let capped_router = router(
            vec![
                Target {
                    attempts: 4,
                    retry_backoff: Duration::from_secs(1),
                    ..target("api", "m1")
                },
                target("plan", "m2"),
            ],
            vec![("api", capped_api.clone()), ("plan", plan.clone())],
            Arc::new(FakeLedger::default()),
        );
        let budget_started = Instant::now();
        let err = capped_router
            .complete_within("slot_a", &forced, Some(Duration::from_millis(2500)))
            .await
            .err();
        assert_eq!(
            err,
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Unavailable, "http_529"),
                attempts: 1,
            })
        );
        assert_eq!(capped_api.calls().len(), 2);
        assert_eq!(budget_started.elapsed(), Duration::from_secs(1));

        for permanent in [
            BackendError::new(FailureKind::Permanent, "http_auth"),
            BackendError::new(FailureKind::Billing, "billing"),
            BackendError::new(FailureKind::InvalidRequest, "http_4xx"),
            BackendError::new(FailureKind::Limit, "http_429"),
            BackendError::new(FailureKind::InvalidOutput, "invalid_json"),
            BackendError::new(FailureKind::Timeout, "http_timeout"),
            BackendError::new(FailureKind::Busy, "queue_timeout"),
        ] {
            let backend =
                FakeBackend::forwarding(vec![Err(permanent.clone()), Ok(answer("never"))]);
            let single = router(
                vec![
                    Target {
                        attempts: 4,
                        retry_backoff: Duration::from_millis(100),
                        ..target("api", "m1")
                    },
                    target("plan", "m2"),
                ],
                vec![("api", backend.clone()), ("plan", plan.clone())],
                Arc::new(FakeLedger::default()),
            );
            assert_eq!(
                single.complete("slot_a", &forced).await.err(),
                Some(RouteError::Failed {
                    last: permanent.clone(),
                    attempts: 1,
                })
            );
            assert_eq!(backend.calls().len(), 1, "{permanent}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn transient_failure_hands_over_immediately_when_a_fallback_target_can_serve() {
        let api = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Ok(answer("must not retry before fallback")),
        ]);
        let plan = FakeBackend::new(vec![Ok(answer("from plan"))]);
        let primary = Target {
            attempts: 4,
            retry_backoff: Duration::from_secs(2),
            ..target("api", "m1")
        };
        let fallback = Target {
            attempts: 4,
            retry_backoff: Duration::from_secs(2),
            ..target("plan", "m2")
        };
        let routed_router = router(
            vec![primary.clone(), fallback.clone()],
            vec![("api", api.clone()), ("plan", plan.clone())],
            Arc::new(FakeLedger::default()),
        );
        let started = Instant::now();
        let routed = routed_router
            .complete("slot_a", &request(None))
            .await
            .expect("fallback serves immediately");
        assert_eq!(routed.provider, "plan");
        assert_eq!(routed.attempts, 2);
        assert_eq!(api.calls().len(), 1);
        assert_eq!(plan.calls().len(), 1);
        assert_eq!(started.elapsed(), Duration::ZERO);

        let tool = crate::tool_chat::types::ToolSpec {
            name: "lookup".into(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
            cache_control: None,
        };
        let forced = ToolChatRequest {
            tools: vec![tool],
            tool_choice: ToolChoice::Tool {
                name: "lookup".into(),
            },
            ..request(None)
        };
        let api_first = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Ok(answer("never retried")),
        ]);
        let api_second = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Unavailable, "http_529")),
            Ok(answer("second api on retry")),
        ]);
        let multi = router(
            vec![
                Target {
                    attempts: 4,
                    retry_backoff: Duration::from_millis(100),
                    ..target("api_first", "m1")
                },
                Target {
                    attempts: 4,
                    retry_backoff: Duration::from_millis(100),
                    ..target("api_second", "m2")
                },
                fallback,
            ],
            vec![
                ("api_first", api_first.clone()),
                ("api_second", api_second.clone()),
                ("plan", plan.clone()),
            ],
            Arc::new(FakeLedger::default()),
        );
        let started = Instant::now();
        let routed = multi
            .complete("slot_a", &forced)
            .await
            .expect("second forwarding target retries as last usable target");
        assert_eq!(routed.provider, "api_second");
        assert_eq!(routed.attempts, 2);
        assert_eq!(api_first.calls().len(), 1);
        assert_eq!(api_second.calls().len(), 2);
        assert_eq!(plan.calls().len(), 1);
        assert_eq!(started.elapsed(), Duration::from_millis(100));
    }

    #[tokio::test]
    async fn forced_tool_choice_falls_back_to_emulated_plan_while_incapable_backends_stay_refused()
    {
        let tool = crate::tool_chat::types::ToolSpec {
            name: "submit_answer".into(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
            cache_control: None,
        };
        let api = FakeBackend::forwarding(vec![
            Err(BackendError::new(FailureKind::Billing, "billing")),
            Err(BackendError::new(FailureKind::Billing, "billing")),
            Err(BackendError::new(FailureKind::Billing, "billing")),
        ]);
        let plan = FakeBackend::emulating_forced(vec![
            Ok(answer("any_served")),
            Ok(answer("named_served")),
            Ok(answer("none_served")),
        ]);
        let routed = router(
            vec![target("api", "m1"), target("plan", "m2")],
            vec![("api", api.clone()), ("plan", plan.clone())],
            Arc::new(FakeLedger::default()),
        );
        for choice in [
            ToolChoice::Any,
            ToolChoice::Tool {
                name: "submit_answer".into(),
            },
        ] {
            let forced = ToolChatRequest {
                tools: vec![tool.clone()],
                tool_choice: choice.clone(),
                ..request(None)
            };
            let reply = routed
                .complete("slot_a", &forced)
                .await
                .expect("plan fallback serves forced tool_choice");
            assert_eq!(reply.provider, "plan");
            assert_eq!(reply.attempts, 2);
            let seen = plan.requests();
            let last = seen.last().expect("recorded request");
            assert_eq!(last.tool_choice, choice);
            assert_eq!(last.tools.len(), 1);
        }

        let none = ToolChatRequest {
            tools: vec![tool.clone()],
            tool_choice: ToolChoice::None,
            ..request(None)
        };
        let reply = routed
            .complete("slot_a", &none)
            .await
            .expect("plan fallback strips tools for none");
        assert_eq!(reply.provider, "plan");
        let seen = plan.requests();
        let last = seen.last().expect("recorded none request");
        assert!(last.tools.is_empty());
        assert_eq!(last.tool_choice, ToolChoice::Auto);

        let local_proxy: Arc<dyn ToolBackend> =
            Arc::new(crate::tool_chat::AnthropicHttpBackend::new(
                "http://127.0.0.1:1/v1",
                Duration::from_secs(1),
            ));
        let chat_backend: Arc<dyn ToolBackend> =
            Arc::new(crate::tool_chat::ChatProviderBackend::new(
                crate::MockChatProvider::new(Vec::new()),
                true,
            ));
        assert!(!local_proxy.supports_forced_tool_choice());
        assert!(!chat_backend.supports_forced_tool_choice());
        let refused_router = SlotRouter::new(
            BTreeMap::from([(
                "slot_a".to_owned(),
                vec![target("codex", "m1"), target("chat", "m2")],
            )]),
            BTreeMap::from([
                (
                    "codex".to_owned(),
                    ProviderHandle::new(local_proxy, 1, Duration::from_millis(50)),
                ),
                (
                    "chat".to_owned(),
                    ProviderHandle::new(chat_backend, 1, Duration::from_millis(50)),
                ),
            ]),
            Arc::new(FakeLedger::default()),
        );
        for choice in [
            ToolChoice::Any,
            ToolChoice::Tool {
                name: "submit_answer".into(),
            },
        ] {
            let forced = ToolChatRequest {
                tools: vec![tool.clone()],
                tool_choice: choice,
                ..request(None)
            };
            assert_eq!(
                refused_router.complete("slot_a", &forced).await.err(),
                Some(RouteError::Failed {
                    last: BackendError::new(FailureKind::InvalidRequest, TOOL_CHOICE_UNSUPPORTED),
                    attempts: 0,
                })
            );
        }
    }

    fn image_request() -> ToolChatRequest {
        let mut asked = request(None);
        asked.messages[0].content.push(ContentBlock::Image {
            source: crate::tool_chat::types::ImageSource {
                kind: crate::tool_chat::types::ImageSourceKind::Base64,
                media_type: "image/png".into(),
                data: "aGk=".into(),
            },
            cache_control: None,
        });
        asked
    }

    #[tokio::test]
    async fn image_requests_skip_text_only_fallbacks() {
        let limited = || Err(BackendError::new(FailureKind::Limit, "usage_limit"));
        let primary = FakeBackend::new(vec![limited(), limited()]);
        let text_only = FakeBackend::text_only(vec![Ok(answer("text"))]);
        let chain = router(
            vec![target("plan", "m1"), target("text", "m2")],
            vec![("plan", primary.clone()), ("text", text_only.clone())],
            Arc::new(FakeLedger::default()),
        );
        assert_eq!(
            chain.complete("slot_a", &image_request()).await.err(),
            Some(RouteError::Failed {
                last: BackendError::new(FailureKind::Limit, "usage_limit"),
                attempts: 1,
            })
        );
        assert!(text_only.calls().is_empty());
        let served = chain
            .complete("slot_a", &request(None))
            .await
            .expect("text request reaches the fallback");
        assert_eq!(served.provider, "text");
    }

    #[tokio::test]
    async fn unservable_requests_name_the_capability_that_is_missing() {
        let forced = |base: ToolChatRequest| ToolChatRequest {
            tools: vec![crate::tool_chat::types::ToolSpec {
                name: "lookup".into(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
                cache_control: None,
            }],
            tool_choice: ToolChoice::Any,
            ..base
        };
        let only = |name: &str, backend: Arc<FakeBackend>| {
            router(
                vec![target(name, "m")],
                vec![(name, backend)],
                Arc::new(FakeLedger::default()),
            )
        };
        let text_only = only("text", FakeBackend::text_only(Vec::new()));
        let unforced = only("plain", FakeBackend::new(Vec::new()));
        for (chain, asked, reason) in [
            (&text_only, image_request(), IMAGES_UNSUPPORTED),
            (&text_only, forced(image_request()), IMAGES_UNSUPPORTED),
            (&unforced, forced(image_request()), TOOL_CHOICE_UNSUPPORTED),
            (&unforced, forced(request(None)), TOOL_CHOICE_UNSUPPORTED),
        ] {
            assert_eq!(
                chain.complete("slot_a", &asked).await.err(),
                Some(RouteError::Failed {
                    last: BackendError::new(FailureKind::InvalidRequest, reason),
                    attempts: 0,
                })
            );
        }
    }

    #[tokio::test]
    async fn the_target_effort_reaches_the_backend() {
        let backend = FakeBackend::new(vec![Ok(answer("ok"))]);
        let chain = router(
            vec![Target {
                effort: Some("high".into()),
                ..target("plan", "m1")
            }],
            vec![("plan", backend.clone())],
            Arc::new(FakeLedger::default()),
        );
        chain
            .complete("slot_a", &request(None))
            .await
            .expect("served");
        assert_eq!(backend.calls()[0].effort.as_deref(), Some("high"));
    }

    #[tokio::test]
    async fn target_queue_timeout_caps_only_its_own_slot_and_preserves_siblings() {
        struct GatedBackend {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            held: std::sync::atomic::AtomicBool,
        }
        #[async_trait]
        impl ToolBackend for GatedBackend {
            async fn complete(
                &self,
                _: &ToolChatRequest,
                _: &CallTarget,
            ) -> Result<ToolChatResponse, BackendError> {
                if !self.held.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    self.entered.notify_one();
                    self.release.notified().await;
                    return Ok(answer("first"));
                }
                Ok(answer("waited"))
            }
        }
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let shared = Arc::new(GatedBackend {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            held: std::sync::atomic::AtomicBool::new(false),
        });
        let fallback = FakeBackend::new(vec![Ok(answer("fallback"))]);
        let router = Arc::new(SlotRouter::new(
            BTreeMap::from([
                (
                    "fast_failover".to_owned(),
                    vec![
                        Target {
                            queue_timeout: Some(Duration::from_millis(20)),
                            ..target("shared", "m1")
                        },
                        target("fallback", "m2"),
                    ],
                ),
                ("patient_sibling".to_owned(), vec![target("shared", "m1")]),
            ]),
            BTreeMap::from([
                (
                    "shared".to_owned(),
                    ProviderHandle::new(shared, 1, Duration::from_secs(5)),
                ),
                (
                    "fallback".to_owned(),
                    ProviderHandle::new(fallback, 1, Duration::from_secs(5)),
                ),
            ]),
            Arc::new(FakeLedger::default()),
        ));
        let holder = {
            let router = Arc::clone(&router);
            tokio::spawn(async move { router.complete("patient_sibling", &request(None)).await })
        };
        entered.notified().await;
        let patient = {
            let router = Arc::clone(&router);
            tokio::spawn(async move { router.complete("patient_sibling", &request(None)).await })
        };
        let fast = router
            .complete("fast_failover", &request(None))
            .await
            .expect("failover");
        assert_eq!(fast.provider, "fallback");
        release.notify_one();
        let waited = patient.await.expect("join").expect("waited");
        assert_eq!(waited.provider, "shared");
        holder.await.expect("join").expect("first");
    }

    #[tokio::test]
    async fn target_queue_timeout_is_skipped_when_capability_filtering_makes_it_last_target() {
        struct GatedBackend {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            held: std::sync::atomic::AtomicBool,
        }
        #[async_trait]
        impl ToolBackend for GatedBackend {
            async fn complete(
                &self,
                _: &ToolChatRequest,
                _: &CallTarget,
            ) -> Result<ToolChatResponse, BackendError> {
                if !self.held.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    self.entered.notify_one();
                    self.release.notified().await;
                    return Ok(answer("first"));
                }
                Ok(answer("image_waited"))
            }
        }
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let shared = Arc::new(GatedBackend {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            held: std::sync::atomic::AtomicBool::new(false),
        });
        let text_only = FakeBackend::text_only(vec![Ok(answer("text_fallback"))]);
        let router = Arc::new(SlotRouter::new(
            BTreeMap::from([(
                "brain".to_owned(),
                vec![
                    Target {
                        queue_timeout: Some(Duration::from_millis(20)),
                        ..target("claude_plan", "m1")
                    },
                    target("antigravity_plan", "m2"),
                ],
            )]),
            BTreeMap::from([
                (
                    "claude_plan".to_owned(),
                    ProviderHandle::new(shared, 1, Duration::from_secs(5)),
                ),
                (
                    "antigravity_plan".to_owned(),
                    ProviderHandle::new(text_only, 1, Duration::from_secs(5)),
                ),
            ]),
            Arc::new(FakeLedger::default()),
        ));
        let holder = {
            let router = Arc::clone(&router);
            tokio::spawn(async move { router.complete("brain", &image_request()).await })
        };
        entered.notified().await;
        let image_waiter = {
            let router = Arc::clone(&router);
            tokio::spawn(async move { router.complete("brain", &image_request()).await })
        };
        let text_fast = router
            .complete("brain", &request(None))
            .await
            .expect("text failover");
        assert_eq!(text_fast.provider, "antigravity_plan");
        tokio::time::sleep(Duration::from_millis(40)).await;
        release.notify_one();
        let image_served = image_waiter.await.expect("join").expect("image waited");
        assert_eq!(image_served.provider, "claude_plan");
        holder.await.expect("join").expect("first");
    }

    #[tokio::test]
    async fn replies_stopped_at_max_tokens_are_warn_logged_with_slot_model_and_sent_limit() {
        use std::io;
        use tracing::instrument::WithSubscriber;

        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);

        struct Writer(Arc<Mutex<Vec<u8>>>);

        impl io::Write for Writer {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if let Ok(mut out) = self.0.lock() {
                    out.extend_from_slice(buf);
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
            type Writer = Writer;
            fn make_writer(&'a self) -> Self::Writer {
                Writer(Arc::clone(&self.0))
            }
        }

        struct TruncatingBackend {
            outcome: Mutex<Option<Result<ToolChatResponse, BackendError>>>,
            sent_limit: u32,
        }

        #[async_trait]
        impl ToolBackend for TruncatingBackend {
            fn sent_max_tokens(&self, _target: &CallTarget) -> Option<u32> {
                Some(self.sent_limit)
            }

            async fn complete(
                &self,
                _request: &ToolChatRequest,
                _target: &CallTarget,
            ) -> Result<ToolChatResponse, BackendError> {
                self.outcome
                    .lock()
                    .expect("outcome")
                    .take()
                    .expect("one outcome")
            }
        }

        let cases = [
            (
                Ok(ToolChatResponse {
                    model: "claude-haiku-5-5".into(),
                    content: vec![ContentBlock::Text {
                        text: "cut".into(),
                        cache_control: None,
                    }],
                    stop_reason: StopReason::MaxTokens,
                    usage: Some(Usage {
                        input_tokens: 10,
                        output_tokens: 9_408,
                        ..Usage::default()
                    }),
                    request_id: None,
                }),
                9_408_u32,
            ),
            (
                Err(BackendError::stopped(
                    "output_token_maximum",
                    StoppedReply {
                        stop_reason: Some("max_tokens"),
                        model: "claude-haiku-5-5".into(),
                        usage: Some(Usage {
                            input_tokens: 10,
                            output_tokens: 9_920,
                            ..Usage::default()
                        }),
                        request_id: None,
                    },
                )),
                9_920_u32,
            ),
        ];

        for (outcome, sent_limit) in cases {
            let buffer = Buffer::default();
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .with_writer(buffer.clone())
                .finish();
            let backend = Arc::new(TruncatingBackend {
                outcome: Mutex::new(Some(outcome)),
                sent_limit,
            });
            let router = SlotRouter::new(
                BTreeMap::from([(
                    "brain_bot_task".to_owned(),
                    vec![Target {
                        max_tokens: 16_384,
                        ..target("claude_plan", "claude-haiku-5-5")
                    }],
                )]),
                BTreeMap::from([(
                    "claude_plan".to_owned(),
                    ProviderHandle::new(backend, 1, Duration::from_secs(1)),
                )]),
                Arc::new(FakeLedger::default()),
            );
            let _ = router
                .complete("brain_bot_task", &request(Some(1_216)))
                .with_subscriber(subscriber)
                .await;
            let logged = String::from_utf8(buffer.0.lock().expect("log").clone()).expect("utf8");
            assert!(logged.contains("WARN"), "{logged}");
            assert!(logged.contains("AI_GATEWAY_MAX_TOKENS_REACHED"), "{logged}");
            assert!(logged.contains("slot=\"brain_bot_task\""), "{logged}");
            assert!(logged.contains("model=\"claude-haiku-5-5\""), "{logged}");
            assert!(
                logged.contains(&format!("sent_max_tokens={sent_limit}")),
                "{logged}"
            );
        }
    }
}
