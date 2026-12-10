use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use dl_clip_studio::consent;
use dl_discord::member_chunks::Membership;
use dl_discord::{Dispatcher, MemberEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Notify;

use super::{Shared, Studio};

const RECONCILE_EVERY: Duration = Duration::from_secs(60 * 60);
const NOT_READY_RETRY: Duration = Duration::from_secs(30);

pub fn spawn(studio: Shared, dispatcher: &Dispatcher) {
    let wake = Arc::new(Notify::new());
    tokio::spawn(listen(
        studio.clone(),
        dispatcher.subscribe_members(),
        wake.clone(),
    ));
    tokio::spawn(reconcile_loop(studio, wake));
}

async fn listen(
    studio: Shared,
    mut events: tokio::sync::broadcast::Receiver<MemberEvent>,
    wake: Arc<Notify>,
) {
    loop {
        match events.recv().await {
            Ok(MemberEvent::Remove {
                guild_id, user_id, ..
            }) if guild_id == studio.cfg.guild_id => {
                if !member_left(&studio, user_id).await {
                    studio.members_reconciled.store(false, Ordering::SeqCst);
                    wake.notify_one();
                }
            }
            Ok(_) => {}
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "Clip Studio: Member-Events verpasst, Abgleich folgt"
                );
                studio.members_reconciled.store(false, Ordering::SeqCst);
                wake.notify_one();
            }
            Err(RecvError::Closed) => break,
        }
    }
}

async fn member_left(studio: &Studio, user_id: u64) -> bool {
    let Ok(discord_id) = i64::try_from(user_id) else {
        return true;
    };
    match consent::member_left(&studio.pool, discord_id).await {
        Ok(ended) => {
            if !ended.is_empty() {
                tracing::info!(
                    ended = ended.len(),
                    "Clip Studio: Einwilligungen nach Austritt beendet"
                );
            }
            true
        }
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: Austritt nicht verarbeitet, Abgleich folgt");
            false
        }
    }
}

async fn reconcile_loop(studio: Shared, wake: Arc<Notify>) {
    loop {
        let wait = if reconcile(&studio).await {
            RECONCILE_EVERY
        } else {
            NOT_READY_RETRY
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = wake.notified() => {}
        }
    }
}

async fn holder_left(studio: &Studio, discord_ids: &[i64]) -> bool {
    if discord_ids.is_empty() {
        return false;
    }
    let guild_id = studio.cfg.guild_id;
    for &discord_id in discord_ids {
        let Ok(user_id) = u64::try_from(discord_id) else {
            return false;
        };
        if studio.adapter.membership(guild_id, user_id).await != Membership::NotMember {
            return false;
        }
        if studio.adapter.confirmed_membership(guild_id, user_id).await != Membership::NotMember {
            return false;
        }
    }
    true
}

async fn reconcile(studio: &Studio) -> bool {
    if !studio.adapter.members_complete(studio.cfg.guild_id) {
        return false;
    }
    let holders = match consent::auto_holders(&studio.pool).await {
        Ok(holders) => holders,
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: Einwilligungen für Abgleich nicht lesbar");
            return false;
        }
    };
    let mut left = Vec::new();
    for holder in holders {
        if holder_left(studio, &holder.discord_ids).await {
            left.push(holder.consent_id);
        }
    }
    match consent::end_for_left(&studio.pool, &left).await {
        Ok(ended) => {
            if !ended.is_empty() {
                tracing::info!(
                    ended = ended.len(),
                    "Clip Studio: Einwilligungen ausgetretener Mitglieder beendet"
                );
            }
            studio.members_reconciled.store(true, Ordering::SeqCst);
            true
        }
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: Einwilligungen nicht beendet");
            false
        }
    }
}
