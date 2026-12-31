use dl_discord::{FeatureKey, Scope};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_clip_studio::consent;
use dl_discord::member_chunks::Membership;
use dl_discord::{Dispatcher, MemberEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Notify;

use super::{Shared, Studio};

const RECONCILE_EVERY: Duration = Duration::from_secs(60 * 60);
const TICK: Duration = Duration::from_secs(30);
const INCOMPLETE_WARN_AFTER: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct Sync {
    wake: Notify,
    epoch: AtomicU64,
}

impl Sync {
    fn invalidate(&self, studio: &Studio) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        studio.members_reconciled.store(false, Ordering::SeqCst);
        self.wake.notify_one();
    }
}

pub fn spawn(studio: Shared, dispatcher: &Dispatcher) {
    let sync = Arc::new(Sync::default());
    tokio::spawn(listen(
        studio.clone(),
        dispatcher.subscribe_members(Scope::Feature(FeatureKey::ClipStudio)),
        sync.clone(),
    ));
    tokio::spawn(reconcile_loop(studio, sync));
}

async fn listen(
    studio: Shared,
    mut events: dl_discord::ScopedReceiver<MemberEvent>,
    sync: Arc<Sync>,
) {
    loop {
        match events.recv().await {
            Ok(MemberEvent::Remove {
                guild_id, user_id, ..
            }) if guild_id == studio.cfg.guild_id => {
                if !member_left(&studio, user_id).await {
                    sync.invalidate(&studio);
                }
            }
            Ok(_) => {}
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "Clip Studio: Member-Events verpasst, Abgleich folgt"
                );
                sync.invalidate(&studio);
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

async fn reconcile_loop(studio: Shared, sync: Arc<Sync>) {
    let mut last_run: Option<Instant> = None;
    let mut incomplete_since: Option<Instant> = None;
    let mut warned = false;
    loop {
        if studio.adapter.members_complete(studio.cfg.guild_id) {
            incomplete_since = None;
            warned = false;
            let due = !studio.members_reconciled.load(Ordering::SeqCst)
                || last_run.is_none_or(|at| at.elapsed() >= RECONCILE_EVERY);
            if due && reconcile(&studio, &sync).await {
                last_run = Some(Instant::now());
            }
        } else {
            studio.members_reconciled.store(false, Ordering::SeqCst);
            let since = *incomplete_since.get_or_insert_with(Instant::now);
            if !warned && since.elapsed() >= INCOMPLETE_WARN_AFTER {
                warned = true;
                tracing::warn!(
                    "Clip Studio: Mitgliederliste seit 10 Minuten unvollständig, Twitch-Importe bleiben gesperrt"
                );
            }
        }
        tokio::select! {
            () = tokio::time::sleep(TICK) => {}
            () = sync.wake.notified() => {}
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

async fn reconcile(studio: &Studio, sync: &Sync) -> bool {
    let epoch = sync.epoch.load(Ordering::SeqCst);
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
            let current = sync.epoch.load(Ordering::SeqCst) == epoch
                && studio.adapter.members_complete(studio.cfg.guild_id);
            studio.members_reconciled.store(current, Ordering::SeqCst);
            current
        }
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: Einwilligungen nicht beendet");
            false
        }
    }
}
