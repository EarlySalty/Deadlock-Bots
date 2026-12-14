use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use serenity::gateway::{ConnectionStage, ShardManager};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[async_trait::async_trait]
pub trait HeartbeatProbe: Send + Sync {
    fn name(&self) -> &'static str;
    async fn heartbeat(&self) -> Option<Duration>;
}

pub struct GatewayLink {
    name: &'static str,
    manager: OnceLock<Arc<ShardManager>>,
}

impl GatewayLink {
    pub fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            manager: OnceLock::new(),
        })
    }

    pub fn connect(&self, manager: Arc<ShardManager>) {
        if self.manager.set(manager).is_err() {
            tracing::error!(
                client = self.name,
                "Gateway-Watchdog: Client doppelt verbunden"
            );
        }
    }
}

#[async_trait::async_trait]
impl HeartbeatProbe for GatewayLink {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn heartbeat(&self) -> Option<Duration> {
        let manager = self.manager.get()?;
        let runners = tokio::time::timeout(PROBE_TIMEOUT, manager.runners.lock())
            .await
            .ok()?;
        runners
            .values()
            .find(|runner| runner.stage == ConnectionStage::Connected)
            .and_then(|runner| runner.latency)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicBool, Ordering},
    };

    use axum::{routing::get, Json, Router};
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use serenity::{all::GatewayIntents, client::ClientBuilder, http::HttpBuilder};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;

    async fn serve_session(stream: TcpStream, url: String, unreachable: Arc<AtomicBool>) {
        if unreachable.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let mut socket = tokio_tungstenite::accept_async(stream)
            .await
            .expect("websocket handshake");
        let hello = json!({"op": 10, "d": {"heartbeat_interval": 100}});
        socket
            .send(Message::text(hello.to_string()))
            .await
            .expect("hello");
        while let Some(Ok(message)) = socket.next().await {
            let Ok(text) = message.to_text() else {
                continue;
            };
            let request: Value = serde_json::from_str(text).unwrap_or_default();
            let reply = match request["op"].as_u64() {
                Some(1) if !unreachable.load(Ordering::SeqCst) => json!({"op": 11}),
                Some(2) => json!({"op": 0, "t": "READY", "s": 1, "d": {
                    "v": 10,
                    "user": {"id": "1", "username": "fixture", "discriminator": "0", "avatar": null, "bot": true},
                    "guilds": [],
                    "session_id": "fixture",
                    "resume_gateway_url": url,
                    "shard": [0, 1],
                    "application": {"id": "7", "flags": 0},
                }}),
                _ => continue,
            };
            if socket.send(Message::text(reply.to_string())).await.is_err() {
                return;
            }
        }
    }

    async fn loopback_gateway(unreachable: Arc<AtomicBool>) -> serenity::Client {
        let sockets = TcpListener::bind("127.0.0.1:0").await.expect("socket port");
        let url = format!("ws://{}", sockets.local_addr().expect("address"));
        let session_url = url.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = sockets.accept().await {
                tokio::spawn(serve_session(
                    stream,
                    session_url.clone(),
                    unreachable.clone(),
                ));
            }
        });
        let info = json!({"url": url, "shards": 1, "session_start_limit": {
            "total": 1000, "remaining": 1000, "reset_after": 0, "max_concurrency": 1
        }});
        let bot_info = info.clone();
        let api = Router::new()
            .route("/api/v10/gateway", get(|| async move { Json(info) }))
            .route(
                "/api/v10/gateway/bot",
                get(|| async move { Json(bot_info) }),
            );
        let http = TcpListener::bind("127.0.0.1:0").await.expect("http port");
        let address = http.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(http, api).await });
        let http = HttpBuilder::new("fixture-only-not-a-token")
            .proxy(format!("http://{address}"))
            .ratelimiter_disabled(true)
            .build();
        ClientBuilder::new_with_http(http, GatewayIntents::GUILDS)
            .application_id(serenity::all::ApplicationId::new(7))
            .await
            .expect("client")
    }

    async fn heartbeats_within(link: &GatewayLink, window: Duration) -> HashSet<Duration> {
        let end = tokio::time::Instant::now() + window;
        let mut seen = HashSet::new();
        while tokio::time::Instant::now() < end {
            seen.extend(link.heartbeat().await);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        seen
    }

    #[tokio::test]
    async fn real_client_reports_progress_only_while_the_gateway_answers() {
        let unreachable = Arc::new(AtomicBool::new(false));
        let mut client = loopback_gateway(unreachable.clone()).await;
        let link = GatewayLink::new("fixture");
        assert_eq!(link.heartbeat().await, None);
        link.connect(client.shard_manager.clone());
        let run = tokio::spawn(async move { client.start().await });
        let healthy = heartbeats_within(&link, Duration::from_secs(3)).await;
        assert!(healthy.len() >= 3, "{healthy:?}");
        unreachable.store(true, Ordering::SeqCst);
        let last = heartbeats_within(&link, Duration::from_millis(500)).await;
        let frozen = heartbeats_within(&link, Duration::from_secs(2)).await;
        assert!(frozen.is_subset(&last), "{last:?} {frozen:?}");
        assert!(frozen.len() <= 1, "{frozen:?}");
        assert!(!run.is_finished());
        run.abort();
    }

    #[tokio::test]
    async fn real_client_that_never_reaches_ready_has_no_heartbeat() {
        let mut client = loopback_gateway(Arc::new(AtomicBool::new(true))).await;
        let link = GatewayLink::new("fixture");
        link.connect(client.shard_manager.clone());
        let run = tokio::spawn(async move { client.start().await });
        assert!(heartbeats_within(&link, Duration::from_secs(2))
            .await
            .is_empty());
        assert!(!run.is_finished());
        run.abort();
    }
}
