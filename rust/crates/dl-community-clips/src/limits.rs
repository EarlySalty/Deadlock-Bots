use std::{sync::OnceLock, time::Duration};

static OUTBOX_DELIVERY_MS: OnceLock<u64> = OnceLock::new();

pub fn configure_outbox_delivery_ms(value: u64) -> bool {
    OUTBOX_DELIVERY_MS.set(value).is_ok()
}

pub fn outbox_delivery() -> Duration {
    Duration::from_millis(OUTBOX_DELIVERY_MS.get().copied().unwrap_or(45_000))
}
