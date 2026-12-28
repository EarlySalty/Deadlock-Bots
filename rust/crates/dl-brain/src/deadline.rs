use std::future::Future;
use tokio::time::{timeout_at, Instant};

pub async fn answered_by<T>(deadline: Instant, work: impl Future<Output = T>) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    timeout_at(deadline, work).await.ok()
}
