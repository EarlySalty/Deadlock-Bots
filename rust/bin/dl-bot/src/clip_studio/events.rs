use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use dl_clip_studio::model::Action;
use futures_util::stream::{self, Stream};
use serde::Serialize;
use tokio::sync::broadcast;

use super::{auth, ApiResult, Shared};

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Event {
    pub kind: &'static str,
    pub id: i64,
    pub revision: i64,
}

pub struct Bus {
    sender: broadcast::Sender<Event>,
}

impl Bus {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(256);
        Self { sender }
    }

    pub fn publish(&self, kind: &'static str, id: i64, revision: i64) {
        let _ = self.sender.send(Event { kind, id, revision });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.sender.subscribe()
    }
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

fn frame(event: Event) -> Result<SseEvent, Infallible> {
    Ok(SseEvent::default()
        .event("row")
        .json_data(event)
        .unwrap_or_else(|_| SseEvent::default().comment("skip")))
}

pub async fn stream(
    State(studio): State<Shared>,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>> {
    auth::resolve(&studio, &headers)
        .await
        .require(Action::ViewPool)?;
    let receiver = studio.events.subscribe();
    let events = stream::unfold(receiver, |mut receiver| async move {
        match receiver.recv().await {
            Ok(event) => Some((frame(event), receiver)),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let reload = SseEvent::default().event("reload").data("1");
                Some((Ok(reload), receiver))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}
