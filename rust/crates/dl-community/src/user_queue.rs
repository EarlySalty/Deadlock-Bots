use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

type Job = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
type Lanes = HashMap<u64, VecDeque<Job>>;

#[derive(Clone)]
pub struct UserQueue {
    name: &'static str,
    lanes: Arc<Mutex<Lanes>>,
}

impl UserQueue {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            lanes: Arc::default(),
        }
    }

    pub fn push<F>(&self, user_id: u64, job: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let job: Job = Box::pin(job);
        let start = {
            let mut lanes = self.lanes();
            match lanes.get_mut(&user_id) {
                Some(lane) => {
                    lane.push_back(job);
                    false
                }
                None => {
                    lanes.insert(user_id, VecDeque::from([job]));
                    true
                }
            }
        };
        if start {
            tokio::spawn(self.clone().drain(user_id));
        }
    }

    async fn drain(self, user_id: u64) {
        while let Some(job) = self.next(user_id) {
            if let Err(error) = tokio::spawn(job).await {
                tracing::error!(
                    queue = self.name,
                    user_id,
                    %error,
                    "Nachrichtenauftrag abgebrochen, die Warteschlange läuft weiter"
                );
            }
        }
    }

    fn next(&self, user_id: u64) -> Option<Job> {
        let mut lanes = self.lanes();
        let job = lanes.get_mut(&user_id)?.pop_front();
        if job.is_none() {
            lanes.remove(&user_id);
        }
        job
    }

    fn lanes(&self) -> MutexGuard<'_, Lanes> {
        self.lanes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::{mpsc, oneshot};

    #[tokio::test]
    async fn one_user_runs_in_send_order_while_others_pass() {
        let queue = UserQueue::new("test");
        let (done, mut finished) = mpsc::unbounded_channel();
        let (release, held) = oneshot::channel::<()>();
        let first = done.clone();
        queue.push(1, async move {
            let _ = held.await;
            let _ = first.send((1, 1));
        });
        for step in 2..=4 {
            let done = done.clone();
            queue.push(1, async move {
                let _ = done.send((1, step));
            });
        }
        let other = done.clone();
        queue.push(2, async move {
            let _ = other.send((2, 1));
        });
        let passed = tokio::time::timeout(Duration::from_secs(1), finished.recv())
            .await
            .ok()
            .flatten();
        assert_eq!(passed, Some((2, 1)));
        let _ = release.send(());
        let mut order = Vec::new();
        for _ in 0..4 {
            order.extend(
                tokio::time::timeout(Duration::from_secs(1), finished.recv())
                    .await
                    .ok()
                    .flatten(),
            );
        }
        assert_eq!(order, vec![(1, 1), (1, 2), (1, 3), (1, 4)]);
    }

    #[tokio::test]
    async fn a_panicking_job_does_not_drop_the_next_message() {
        let queue = UserQueue::new("test");
        let (done, mut finished) = mpsc::unbounded_channel();
        queue.push(7, async {
            panic!("Testabbruch");
        });
        queue.push(7, async move {
            let _ = done.send(7);
        });
        let next = tokio::time::timeout(Duration::from_secs(1), finished.recv())
            .await
            .ok()
            .flatten();
        assert_eq!(next, Some(7));
    }

    #[tokio::test]
    async fn every_pushed_message_runs_once() {
        let queue = UserQueue::new("test");
        let (done, mut finished) = mpsc::unbounded_channel();
        for message in 0..600u64 {
            let done = done.clone();
            queue.push(message % 3, async move {
                tokio::task::yield_now().await;
                let _ = done.send(message);
            });
        }
        drop(done);
        let mut seen = Vec::new();
        while let Some(message) = tokio::time::timeout(Duration::from_secs(5), finished.recv())
            .await
            .ok()
            .flatten()
        {
            seen.push(message);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..600).collect::<Vec<_>>());
    }
}
