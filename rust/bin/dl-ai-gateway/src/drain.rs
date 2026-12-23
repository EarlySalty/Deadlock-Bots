use std::future::{Future, IntoFuture};
use std::sync::Arc;
use std::time::Duration;

use dl_ai::tool_chat::{SlotRouter, SHUTDOWN_CLOSE_BUDGET};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::{timeout, timeout_at, Instant};

pub async fn serve(
    listener: TcpListener,
    router: Arc<SlotRouter>,
    max_request_bytes: usize,
    drain: Duration,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let (close, closed) = oneshot::channel::<()>();
    let app = crate::http::app(router.clone(), max_request_bytes);
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = closed.await;
        })
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        outcome = &mut server => return outcome,
        () = stop => {}
    }
    let limit = Instant::now() + drain + SHUTDOWN_CLOSE_BUDGET;
    tracing::info!(
        drain_ms = u64::try_from(drain.as_millis()).unwrap_or(u64::MAX),
        "AI_GATEWAY_DRAINING"
    );
    router.start_drain();
    let _ = close.send(());
    let outcome = match timeout(drain, &mut server).await {
        Ok(outcome) => outcome,
        Err(_) => {
            tracing::warn!("AI_GATEWAY_DRAIN_LIMIT_REACHED");
            router.cancel_all();
            timeout_at(limit, &mut server).await.unwrap_or_else(|_| {
                tracing::warn!("AI_GATEWAY_CONNECTIONS_ABANDONED");
                Ok(())
            })
        }
    };
    if timeout_at(limit, dl_ai::usage::wait_for_recoveries())
        .await
        .is_err()
    {
        tracing::warn!("AI_GATEWAY_LEDGER_RECOVERY_LATE");
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use dl_ai::tool_chat::{
        BackendError, CallTarget, LedgerEntry, LedgerOutcome, ProviderHandle, Target, ToolBackend,
        ToolChatRequest, ToolChatResponse, UsageLedger, MAX_SHUTDOWN_DRAIN,
    };
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::task::JoinHandle;

    const DRAIN: Duration = Duration::from_millis(600);
    const LAUNCHER_STOP_LIMIT: Duration = Duration::from_secs(10);

    struct Hanging;

    #[async_trait]
    impl ToolBackend for Hanging {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            std::future::pending().await
        }
    }

    #[derive(Default)]
    struct Rows {
        open: Mutex<Vec<String>>,
        closed: Mutex<Vec<(String, Option<&'static str>)>>,
    }

    struct Recorder(Arc<Rows>);

    struct Row(Arc<Rows>, String);

    #[async_trait]
    impl LedgerEntry for Row {
        async fn finish(self: Box<Self>, outcome: LedgerOutcome<'_>) {
            self.0
                .closed
                .lock()
                .expect("rows")
                .push((self.1.clone(), outcome.error_code));
        }
    }

    #[async_trait]
    impl UsageLedger for Recorder {
        async fn begin(
            &self,
            slot: &str,
            _provider: &str,
            _model: &str,
        ) -> Result<Box<dyn LedgerEntry>, BackendError> {
            self.0.open.lock().expect("rows").push(slot.to_owned());
            Ok(Box::new(Row(self.0.clone(), slot.to_owned())))
        }
    }

    fn slot(name: &str, cancel_on_shutdown: bool) -> (String, Vec<Target>) {
        let target = Target {
            provider: name.into(),
            model: "m".into(),
            timeout: Duration::from_secs(600),
            queue_timeout: None,
            max_tokens: 10,
            attempts: 2,
            retry_backoff: Duration::from_secs(5),
            deadline: Duration::from_secs(1800),
            cancel_on_shutdown,
            temperature: None,
            effort: None,
        };
        (name.to_owned(), vec![target])
    }

    struct Gateway {
        address: std::net::SocketAddr,
        rows: Arc<Rows>,
        stop: oneshot::Sender<()>,
        served: JoinHandle<std::io::Result<()>>,
    }

    async fn gateway() -> Gateway {
        let rows = Arc::new(Rows::default());
        let provider = |name: &str| {
            let handle = ProviderHandle::new(Arc::new(Hanging), 1, Duration::from_secs(300));
            (name.to_owned(), handle)
        };
        let router = SlotRouter::new(
            BTreeMap::from([slot("bulk", true), slot("live", false)]),
            BTreeMap::from([provider("bulk"), provider("live")]),
            Arc::new(Recorder(rows.clone())),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let (stop, stopped) = oneshot::channel::<()>();
        let served = tokio::spawn(serve(listener, Arc::new(router), 1 << 20, DRAIN, async {
            let _ = stopped.await;
        }));
        Gateway {
            address,
            rows,
            stop,
            served,
        }
    }

    impl Gateway {
        async fn call(&self, slot: &str) -> JoinHandle<(String, Instant)> {
            let body = r#"{"max_tokens":5,"messages":[{"role":"user","content":"q"}]}"#;
            let mut client = tokio::net::TcpStream::connect(self.address)
                .await
                .expect("connect");
            let head = format!(
                "POST /v1/messages HTTP/1.1\r\nhost: gateway\r\nx-dl-ai-slot: {slot}\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            client.write_all(head.as_bytes()).await.expect("send");
            tokio::spawn(async move {
                let mut reply = String::new();
                client.read_to_string(&mut reply).await.expect("reply");
                (reply, Instant::now())
            })
        }

        async fn wait_for_open_rows(&self, count: usize) {
            for _ in 0..200 {
                if self.rows.open.lock().expect("rows").len() == count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{count} calls never reached the ledger");
        }
    }

    fn assert_cancelled(reply: &str) {
        assert!(reply.starts_with("HTTP/1.1 503"), "{reply}");
        assert!(reply.contains("cancelled: shutting_down"), "{reply}");
    }

    #[tokio::test]
    async fn hanging_and_queued_bulk_calls_end_at_once_and_close_their_ledger_row() {
        let gateway = gateway().await;
        let running = gateway.call("bulk").await;
        gateway.wait_for_open_rows(1).await;
        let queued = gateway.call("bulk").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let stopped = Instant::now();
        gateway.stop.send(()).expect("stop");
        gateway.served.await.expect("join").expect("served");
        assert!(stopped.elapsed() < DRAIN, "{:?}", stopped.elapsed());
        assert_cancelled(&running.await.expect("join").0);
        assert_cancelled(&queued.await.expect("join").0);
        assert_eq!(gateway.rows.open.lock().expect("rows").len(), 1);
        assert_eq!(
            *gateway.rows.closed.lock().expect("rows"),
            [("bulk".to_owned(), Some("cancelled"))]
        );
    }

    #[tokio::test]
    async fn a_live_call_keeps_the_drain_time_and_is_then_closed_too() {
        let gateway = gateway().await;
        let bulk = gateway.call("bulk").await;
        let live = gateway.call("live").await;
        gateway.wait_for_open_rows(2).await;
        let stopped = Instant::now();
        gateway.stop.send(()).expect("stop");
        gateway.served.await.expect("join").expect("served");
        let elapsed = stopped.elapsed();
        assert!(
            elapsed >= DRAIN && elapsed < DRAIN + SHUTDOWN_CLOSE_BUDGET,
            "{elapsed:?}"
        );
        let (reply, answered) = bulk.await.expect("join");
        assert_cancelled(&reply);
        assert!(answered.duration_since(stopped) < DRAIN);
        let (reply, answered) = live.await.expect("join");
        assert_cancelled(&reply);
        assert!(answered.duration_since(stopped) >= DRAIN);
        assert_eq!(
            *gateway.rows.closed.lock().expect("rows"),
            [
                ("bulk".to_owned(), Some("cancelled")),
                ("live".to_owned(), Some("cancelled"))
            ]
        );
    }

    #[tokio::test]
    async fn a_client_that_never_finishes_its_request_cannot_hold_the_exit() {
        let gateway = gateway().await;
        let mut client = tokio::net::TcpStream::connect(gateway.address)
            .await
            .expect("connect");
        client
            .write_all(b"POST /v1/messages HTTP/1.1\r\nhost: gateway\r\ncontent-length: 9\r\n\r\n{")
            .await
            .expect("send");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let stopped = Instant::now();
        gateway.stop.send(()).expect("stop");
        gateway.served.await.expect("join").expect("served");
        assert!(stopped.elapsed() < DRAIN + SHUTDOWN_CLOSE_BUDGET + Duration::from_secs(1));
    }

    #[test]
    fn every_allowed_drain_ends_before_the_launcher_and_systemd_kill_the_process() {
        let unit = include_str!("../../../../service/systemd/dl-ai-gateway.service");
        let stop_limit = unit
            .lines()
            .find_map(|line| line.strip_prefix("TimeoutStopSec="))
            .and_then(|seconds| seconds.parse().ok())
            .map(Duration::from_secs)
            .expect("TimeoutStopSec in seconds");
        let launcher = include_str!("../../dl-infisical-env/src/main.rs");
        let armed = format!(
            "stop_deadline = Some(Instant::now() + Duration::from_secs({}))",
            LAUNCHER_STOP_LIMIT.as_secs()
        );
        assert_eq!(launcher.matches(&armed).count(), 2);
        let longest = MAX_SHUTDOWN_DRAIN + SHUTDOWN_CLOSE_BUDGET + crate::RUNTIME_STOP_BUDGET;
        assert!(longest < LAUNCHER_STOP_LIMIT);
        assert!(LAUNCHER_STOP_LIMIT < stop_limit);
    }
}
