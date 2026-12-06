use std::{sync::OnceLock, time::Duration};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub provider_connect_ms: u64,
    pub provider_request_ms: u64,
    pub ingress_connect_ms: u64,
    pub ingress_request_ms: u64,
    pub scan_connect_ms: u64,
    pub scan_request_ms: u64,
    pub slot_wait_ms: u64,
    pub export_request_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            provider_connect_ms: 5_000,
            provider_request_ms: 15_000,
            ingress_connect_ms: 10_000,
            ingress_request_ms: 120_000,
            scan_connect_ms: 5_000,
            scan_request_ms: 15_000,
            slot_wait_ms: 2_000,
            export_request_ms: 15_000,
        }
    }
}

static LIMITS: OnceLock<Limits> = OnceLock::new();

pub fn configure(limits: Limits) -> bool {
    LIMITS.set(limits).is_ok()
}

pub fn current() -> Limits {
    LIMITS.get().copied().unwrap_or_default()
}

pub fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}
