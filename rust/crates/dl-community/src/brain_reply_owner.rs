use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use dl_discord::MessageEvent;
use tokio::sync::OnceCell;

const DECISION_TTL: Duration = Duration::from_secs(15 * 60);
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BrainReplier {
    InviteLounge,
    Faq,
    Concierge,
    Mention,
    PassiveHelp,
    VoiceHint,
}

#[async_trait::async_trait]
pub trait BrainMessageOwner: Send + Sync {
    fn replier(&self) -> BrainReplier;
    async fn claims_message(&self, event: &MessageEvent) -> bool;
}

type Decision = Arc<OnceCell<Option<BrainReplier>>>;

#[derive(Default)]
pub struct BrainReplyOwners {
    owners: OnceLock<Vec<Arc<dyn BrainMessageOwner>>>,
    decisions: Mutex<HashMap<u64, (Instant, Decision)>>,
    pruned_at: Mutex<Option<Instant>>,
}

impl BrainReplyOwners {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn install(&self, mut owners: Vec<Arc<dyn BrainMessageOwner>>) -> Result<(), String> {
        owners.sort_by_key(|owner| owner.replier());
        if owners
            .windows(2)
            .any(|pair| pair[0].replier() == pair[1].replier())
        {
            return Err("Brain-Antwortzuständigkeit doppelt registriert".into());
        }
        self.owners
            .set(owners)
            .map_err(|_| "Brain-Antwortzuständigkeit war bereits gesetzt".into())
    }

    pub async fn owner(&self, event: &MessageEvent) -> Option<BrainReplier> {
        let owners = self.owners.get()?;
        let Some(decision) = self.decision(event.message_id) else {
            return first_claim(owners, event).await;
        };
        *decision.get_or_init(|| first_claim(owners, event)).await
    }

    pub async fn may_reply(&self, replier: BrainReplier, event: &MessageEvent) -> bool {
        self.owner(event).await == Some(replier)
    }

    pub async fn owned_by_other(&self, replier: BrainReplier, event: &MessageEvent) -> bool {
        self.owner(event)
            .await
            .is_some_and(|owner| owner != replier)
    }

    fn decision(&self, message_id: u64) -> Option<Decision> {
        if message_id == 0 {
            return None;
        }
        let now = Instant::now();
        let mut decisions = self
            .decisions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let live = |at: Instant| now.saturating_duration_since(at) < DECISION_TTL;
        if self.prune_due(now) {
            decisions.retain(|_, (at, _)| live(*at));
        } else if decisions.get(&message_id).is_some_and(|(at, _)| !live(*at)) {
            decisions.remove(&message_id);
        }
        Some(
            decisions
                .entry(message_id)
                .or_insert_with(|| (now, Arc::new(OnceCell::new())))
                .1
                .clone(),
        )
    }

    fn prune_due(&self, now: Instant) -> bool {
        let mut pruned_at = self
            .pruned_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let due = pruned_at.is_none_or(|at| now.saturating_duration_since(at) >= PRUNE_INTERVAL);
        if due {
            *pruned_at = Some(now);
        }
        due
    }
}

async fn first_claim(
    owners: &[Arc<dyn BrainMessageOwner>],
    event: &MessageEvent,
) -> Option<BrainReplier> {
    for owner in owners {
        if owner.claims_message(event).await {
            return Some(owner.replier());
        }
    }
    None
}

#[async_trait::async_trait]
impl BrainMessageOwner for crate::concierge::Concierge {
    fn replier(&self) -> BrainReplier {
        BrainReplier::Concierge
    }

    async fn claims_message(&self, event: &MessageEvent) -> bool {
        self.owns_message(event).await
    }
}

#[async_trait::async_trait]
impl BrainMessageOwner for crate::faq::FaqChat {
    fn replier(&self) -> BrainReplier {
        BrainReplier::Faq
    }

    async fn claims_message(&self, event: &MessageEvent) -> bool {
        self.owns_message(event).await
    }
}

#[async_trait::async_trait]
impl BrainMessageOwner for crate::invite_lounge::InviteLoungeOwner {
    fn replier(&self) -> BrainReplier {
        BrainReplier::InviteLounge
    }

    async fn claims_message(&self, event: &MessageEvent) -> bool {
        self.owns_message(event)
    }
}
