use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::time::{timeout_at, Instant};

tokio::task_local! {
    static IDENTIFIED_REQUEST_SENT: Arc<AtomicBool>;
}

pub fn mark_identified_request_sent() {
    let _ = IDENTIFIED_REQUEST_SENT.try_with(|sent| sent.store(true, Ordering::Relaxed));
}

pub async fn answered_by<T>(
    deadline: Instant,
    work: impl Future<Output = T>,
    outcome_unknown: T,
) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    let sent = IDENTIFIED_REQUEST_SENT
        .try_with(Arc::clone)
        .unwrap_or_default();
    let scoped = IDENTIFIED_REQUEST_SENT.scope(Arc::clone(&sent), work);
    match timeout_at(deadline, scoped).await {
        Ok(answer) => Some(answer),
        Err(_) if sent.load(Ordering::Relaxed) => {
            tracing::warn!(
                klasse = "frist",
                "Brain-Anfrage gesendet, Ausgang unbekannt"
            );
            Some(outcome_unknown)
        }
        Err(_) => None,
    }
}
