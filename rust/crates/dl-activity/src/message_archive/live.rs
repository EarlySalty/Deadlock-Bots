use dl_discord::{Scope, ScopedReceiver};
use std::sync::Arc;

use sqlx::PgPool;
use tokio::sync::broadcast::error::RecvError;

use super::cipher::ArchiveKeyring;
use super::store::{mark_deleted, record_live_message, record_revision};

enum Next {
    Message(dl_discord::MessageEvent),
    Revision(dl_discord::MessageRevisionEvent),
    Delete(dl_discord::MessageDeleteEvent),
    Lagged(&'static str, u64),
    Closed,
}

fn received<T>(stream: &'static str, result: Result<T, RecvError>, wrap: fn(T) -> Next) -> Next {
    match result {
        Ok(event) => wrap(event),
        Err(RecvError::Lagged(missed)) => Next::Lagged(stream, missed),
        Err(RecvError::Closed) => Next::Closed,
    }
}

async fn next_event(
    messages: &mut ScopedReceiver<dl_discord::MessageEvent>,
    revisions: &mut ScopedReceiver<dl_discord::MessageRevisionEvent>,
    deletes: &mut ScopedReceiver<dl_discord::MessageDeleteEvent>,
) -> Next {
    tokio::select! {
        biased;
        result = messages.recv() => received("messages", result, Next::Message),
        result = revisions.recv() => received("revisions", result, Next::Revision),
        result = deletes.recv() => received("deletes", result, Next::Delete),
    }
}

fn foreign(next: &Next, guild_id: u64) -> bool {
    match next {
        Next::Message(event) => event.guild_id != Some(guild_id),
        Next::Revision(event) => event.guild_id != guild_id,
        Next::Delete(event) => event.guild_id != guild_id,
        Next::Lagged(..) | Next::Closed => false,
    }
}

async fn handle(pool: &PgPool, keyring: &ArchiveKeyring, next: Next) -> bool {
    match next {
        Next::Message(event) => {
            if let Err(err) = record_live_message(pool, keyring, &event).await {
                tracing::warn!(%err, "Nachrichtenarchiv: neue Nachricht nicht gespeichert");
            }
        }
        Next::Revision(event) => {
            if let Err(err) = record_revision(pool, keyring, &event).await {
                tracing::warn!(%err, "Nachrichtenarchiv: Bearbeitung nicht gespeichert");
            }
        }
        Next::Delete(event) => {
            if let Err(err) = mark_deleted(pool, &event).await {
                tracing::warn!(%err, "Nachrichtenarchiv: Löschung nicht markiert");
            }
        }
        Next::Lagged(stream, missed) => {
            tracing::warn!(stream, missed, "Nachrichtenarchiv: Events verpasst");
        }
        Next::Closed => return false,
    }
    true
}

pub fn spawn_live(
    pool: PgPool,
    keyring: Arc<ArchiveKeyring>,
    dispatcher: &dl_discord::Dispatcher,
    guild_id: u64,
) -> tokio::task::JoinHandle<()> {
    let mut messages = dispatcher.subscribe_messages(Scope::HomeOnly);
    let mut revisions = dispatcher.subscribe_message_revisions(Scope::HomeOnly);
    let mut deletes = dispatcher.subscribe_message_deletes(Scope::HomeOnly);
    tokio::spawn(async move {
        loop {
            let next = next_event(&mut messages, &mut revisions, &mut deletes).await;
            if foreign(&next, guild_id) {
                continue;
            }
            if !handle(&pool, &keyring, next).await {
                break;
            }
        }
    })
}
