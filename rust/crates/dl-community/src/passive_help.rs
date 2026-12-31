use dl_discord::{FeatureKey, Scope};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use dl_brain::{
    AiAnswerer, ChatEntry, ConversationReply, DiscordConversation, DiscordConversationRequest,
};
use dl_discord::MessageEvent;
use tokio::sync::Mutex;

use crate::brain_reply_owner::{BrainMessageOwner, BrainReplier, BrainReplyOwners};
use crate::voice_change_hint::VoiceHintReplyPort;

#[async_trait::async_trait]
pub trait ReadableChannels: Send + Sync {
    async fn readable_channel_ids(&self, guild_id: u64, user_id: u64) -> BTreeSet<u64>;
}

const CONTEXT_AGE: Duration = Duration::from_secs(5 * 60);
const REPLY_GAP: Duration = Duration::from_secs(90);
const DEDUP_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60 * 60);
const ATTEMPTS_PER_WINDOW: usize = 30;
const REPEAT_WINDOW: Duration = Duration::from_secs(10 * 60);
fn answer_body(text: &str) -> &str {
    ["\n\nQuelle: <", "\n\nGrafik: "]
        .iter()
        .filter_map(|marker| text.find(marker))
        .min()
        .map_or(text, |end| &text[..end])
}

#[derive(Default)]
struct State {
    recent: VecDeque<(u64, Instant, String)>,
    seen: VecDeque<(u64, Instant)>,
    answered: VecDeque<(String, Instant)>,
    attempts: VecDeque<Instant>,
    last_reply: Option<Instant>,
}

impl State {
    fn reply_gap_open(&self, now: Instant) -> bool {
        self.last_reply
            .is_some_and(|at| now.saturating_duration_since(at) < REPLY_GAP)
    }
}

pub struct PassiveHelpResponder {
    channel_id: u64,
    command_prefix: String,
    brain: Arc<dyn AiAnswerer>,
    port: Arc<dyn VoiceHintReplyPort>,
    readable: Arc<dyn ReadableChannels>,
    state: Mutex<State>,
    admission: tokio::sync::Semaphore,
    timeout: Duration,
    owners: Arc<BrainReplyOwners>,
}

pub struct PassiveHelpOwner {
    channel_id: u64,
}

impl PassiveHelpOwner {
    fn owns(&self, event: &MessageEvent) -> bool {
        self.channel_id != 0 && event.channel_id == self.channel_id && event.guild_id.is_some()
    }
}

#[async_trait::async_trait]
impl BrainMessageOwner for PassiveHelpOwner {
    fn replier(&self) -> BrainReplier {
        BrainReplier::PassiveHelp
    }

    async fn claims_message(&self, event: &MessageEvent) -> bool {
        self.owns(event)
    }
}

impl PassiveHelpResponder {
    pub fn new(
        channel_id: u64,
        command_prefix: String,
        brain: Arc<dyn AiAnswerer>,
        port: Arc<dyn VoiceHintReplyPort>,
        readable: Arc<dyn ReadableChannels>,
        timeout: Duration,
        owners: Arc<BrainReplyOwners>,
    ) -> Self {
        Self {
            channel_id,
            command_prefix,
            brain,
            port,
            readable,
            state: Mutex::new(State::default()),
            admission: tokio::sync::Semaphore::new(1),
            timeout,
            owners,
        }
    }

    async fn suppressed(&self, key: &str, now: Instant) -> bool {
        let state = self.state.lock().await;
        let budget_used = state
            .attempts
            .iter()
            .filter(|at| now.duration_since(**at) < ATTEMPT_WINDOW)
            .count();
        budget_used >= ATTEMPTS_PER_WINDOW
            || state
                .answered
                .iter()
                .any(|(previous, at)| previous == key && now.duration_since(*at) < REPEAT_WINDOW)
    }

    pub fn owner(&self) -> Arc<dyn BrainMessageOwner> {
        Arc::new(PassiveHelpOwner {
            channel_id: self.channel_id,
        })
    }

    pub async fn handle_message(&self, event: &MessageEvent) {
        if let Some(recent_messages) = self.observe(event).await {
            self.answer(event, recent_messages, self.deadline()).await;
        }
    }

    fn deadline(&self) -> tokio::time::Instant {
        tokio::time::Instant::now() + self.timeout
    }

    async fn observe(&self, event: &MessageEvent) -> Option<Vec<ChatEntry>> {
        let content = event.content.trim();
        let age = chrono::Utc::now().signed_duration_since(event.message_created_at);
        if age.num_seconds() > CONTEXT_AGE.as_secs() as i64 {
            tracing::debug!(
                message_id = event.message_id,
                "Automatische Hilfe überspringt eine veraltete Nachricht"
            );
            return None;
        }
        let owner = PassiveHelpOwner {
            channel_id: self.channel_id,
        };
        if !owner.owns(event)
            || content.is_empty()
            || content.starts_with(['!', '/'])
            || (!self.command_prefix.is_empty() && content.starts_with(&self.command_prefix))
        {
            return None;
        }
        let now = Instant::now();
        let mut state = self.state.lock().await;
        state
            .seen
            .retain(|(_, at)| now.duration_since(*at) < DEDUP_AGE);
        if state.seen.iter().any(|(id, _)| *id == event.message_id) {
            return None;
        }
        state.seen.push_back((event.message_id, now));
        while state.seen.len() > 2048 {
            state.seen.pop_front();
        }
        state
            .recent
            .retain(|(_, at, _)| now.duration_since(*at) < CONTEXT_AGE);
        let recent_messages = state
            .recent
            .iter()
            .map(|(author, _, text)| ChatEntry {
                author: author.to_string(),
                text: text.clone(),
            })
            .collect::<Vec<_>>();
        state.recent.push_back((
            event.author_id,
            now.checked_sub(Duration::from_millis(age.num_milliseconds().max(0) as u64))
                .unwrap_or(now),
            content.chars().take(500).collect(),
        ));
        while state.recent.len() > 6 {
            state.recent.pop_front();
        }
        if content.chars().count() > 1000 || !passes_prefilter(content) || state.reply_gap_open(now)
        {
            return None;
        }
        Some(recent_messages)
    }

    async fn answer(
        &self,
        event: &MessageEvent,
        recent_messages: Vec<ChatEntry>,
        deadline: tokio::time::Instant,
    ) {
        let content = event.content.trim();
        let now = Instant::now();
        if !self
            .owners
            .may_reply(BrainReplier::PassiveHelp, event)
            .await
        {
            tracing::debug!(
                message_id = event.message_id,
                "Automatische Hilfe überlässt die Nachricht einem anderen Brain-Weg"
            );
            return;
        }
        let key = normalize(content);
        if self.suppressed(&key, now).await {
            return;
        }
        let readable_channel_ids = match event.guild_id {
            Some(guild_id) => {
                self.readable
                    .readable_channel_ids(guild_id, event.author_id)
                    .await
            }
            None => BTreeSet::new(),
        };
        let Ok(Ok(_permit)) = tokio::time::timeout_at(deadline, self.admission.acquire()).await
        else {
            tracing::info!(
                message_id = event.message_id,
                "Automatische Hilfe: Antwort hat das Zeitlimit erreicht"
            );
            return;
        };
        {
            let mut state = self.state.lock().await;
            if state.reply_gap_open(Instant::now()) {
                return;
            }
            state
                .attempts
                .retain(|at| now.duration_since(*at) < ATTEMPT_WINDOW);
            if state.attempts.len() >= ATTEMPTS_PER_WINDOW {
                tracing::debug!(
                    channel_id = event.channel_id,
                    "Automatische Hilfe: Stundenbudget erreicht"
                );
                return;
            }
            state.attempts.push_back(now);
        }
        {
            let mut state = self.state.lock().await;
            state
                .answered
                .retain(|(_, at)| now.duration_since(*at) < REPEAT_WINDOW);
            if state.answered.iter().any(|(previous, _)| previous == &key) {
                return;
            }
        }
        let request = DiscordConversationRequest {
            user_id: event.author_id,
            channel_id: event.channel_id,
            guild_id: event.guild_id,
            task: DiscordConversation::PassiveHelp {
                message: content.to_string(),
                recent_messages,
                readable_channel_ids,
            },
            images: dl_brain::AttachedImages::new(
                event.channel_id,
                event.image_attachment_urls.clone(),
            ),
            message: None,
        };
        let result = tokio::time::timeout_at(deadline, self.brain.converse(&request)).await;
        let (text, actions) = match result {
            Ok(Ok(ConversationReply::Answered { text, actions }))
                if !text.trim().is_empty()
                    && answer_body(&text).chars().count() <= 650
                    && !has_forbidden_pause(&text) =>
            {
                (text, actions)
            }
            Ok(Ok(reply)) => {
                let reason = match reply {
                    ConversationReply::Silent => "still",
                    ConversationReply::Answered { ref text, .. }
                        if answer_body(text).chars().count() > 650 =>
                    {
                        "Antwort überschreitet das Kurzbudget"
                    }
                    ConversationReply::Answered { ref text, .. } if has_forbidden_pause(text) => {
                        "Antwort enthält verbotene Gedankenstrichpausen"
                    }
                    ConversationReply::Answered { .. } => "leere Antwort",
                    _ => "unerwartete Antwortart",
                };
                tracing::info!(
                    message_id = event.message_id,
                    reason,
                    "Automatische Hilfe bleibt still"
                );
                return;
            }
            Ok(Err(dl_brain::BrainError::Withheld)) => {
                tracing::info!(
                    message_id = event.message_id,
                    "Automatische Hilfe bleibt nach Datenschutz-Opt-out still"
                );
                return;
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    message_id = event.message_id,
                    %error,
                    "Automatische Hilfe: Antwort fehlgeschlagen"
                );
                return;
            }
            Err(_) => {
                tracing::warn!(
                    message_id = event.message_id,
                    "Automatische Hilfe: Antwort hat das Zeitlimit erreicht"
                );
                return;
            }
        };
        if let Err(error) = self
            .port
            .reply_text(
                event.channel_id,
                event.message_id,
                &text,
                crate::concierge_community::link_rows(&actions),
            )
            .await
        {
            tracing::warn!(
                message_id = event.message_id,
                %error,
                "Automatische Hilfe konnte nicht gesendet werden"
            );
            return;
        }
        let mut state = self.state.lock().await;
        state.last_reply = Some(Instant::now());
        state.answered.push_back((key, Instant::now()));
        tracing::info!(
            channel_id = event.channel_id,
            message_id = event.message_id,
            "Automatische Hilfe hat eine belegte Antwort gesendet"
        );
    }
}

fn has_forbidden_pause(text: &str) -> bool {
    text.contains('—')
        || [" – ", " - ", " -- "]
            .iter()
            .any(|pause| text.contains(pause))
}

fn normalize(content: &str) -> String {
    content
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .collect()
}

pub fn passes_prefilter(content: &str) -> bool {
    let lower = content.to_lowercase();
    let subject = [
        "sprachkan",
        "voice",
        "router",
        "discord",
        "bot",
        "client",
        "fähigkeit",
        "item",
        "rang-gate",
    ]
    .iter()
    .any(|word| lower.contains(word));
    let blocked = ["nicht", "kein", "fehl", "kaputt", "verschwund"]
        .iter()
        .any(|word| lower.contains(word));
    crate::voice_change_hint::passes_voice_change_prefilter(content)
        || (subject && blocked)
        || [
            "wie ",
            "wie?",
            "wo ",
            "was ",
            "welch",
            "wofür",
            "wozu",
            "woran",
            "womit",
            "wann ",
            "kann ich",
            "darf ich",
            "können wir",
            "warum",
            "wieso",
            "weshalb",
            "hilfe",
            "help",
            "geht nicht",
            "klappt nicht",
            "keine ahnung",
            "kein plan",
            "ka ",
            "ka,",
            "weiß",
            "weiss",
            "versteh",
            "funktioniert",
            "fehler",
            "problem",
            "kann man",
            "könnte",
            "geht das",
            "bekomme",
            "finde",
            "how ",
            "where ",
        ]
        .iter()
        .any(|signal| lower.contains(signal))
}

pub fn spawn(
    responder: Arc<PassiveHelpResponder>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let mut messages = dispatcher.subscribe_messages(Scope::Feature(FeatureKey::PassiveHelp));
    let queue = crate::user_queue::UserQueue::new("passive_help");
    tokio::spawn(async move {
        loop {
            match messages.recv().await {
                Ok(event) => {
                    let Some(recent_messages) = responder.observe(&event).await else {
                        continue;
                    };
                    let responder = responder.clone();
                    queue.push(event.author_id, async move {
                        let deadline = responder.deadline();
                        responder.answer(&event, recent_messages, deadline).await;
                    });
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                    tracing::warn!(count, "Automatische Hilfe hat Nachrichten verpasst")
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer_support::test_brain::ScriptedBrain;
    use dl_brain::ConversationReply;
    use std::sync::Mutex as StdMutex;

    const GROUNDED: &str = "Tritt dem Deadlock Router bei und wähle deinen Spielmodus.";

    #[derive(Default)]
    struct Port(StdMutex<Vec<String>>);
    #[async_trait::async_trait]
    impl VoiceHintReplyPort for Port {
        async fn reply_text(
            &self,
            _: u64,
            _: u64,
            content: &str,
            _: Option<serde_json::Value>,
        ) -> Result<u64, String> {
            self.0
                .lock()
                .expect("Fixture-Mutex")
                .extend([content.to_owned()]);
            Ok(123)
        }
    }

    #[async_trait::async_trait]
    impl ReadableChannels for Port {
        async fn readable_channel_ids(&self, _: u64, _: u64) -> BTreeSet<u64> {
            BTreeSet::from([7, 8])
        }
    }

    fn responder(brain: Arc<ScriptedBrain>) -> (PassiveHelpResponder, Arc<Port>) {
        let port = Arc::new(Port::default());
        let owners = BrainReplyOwners::new();
        let responder = PassiveHelpResponder::new(
            123,
            "!".into(),
            brain,
            port.clone(),
            port.clone(),
            Duration::from_secs(55),
            owners.clone(),
        );
        assert!(owners.install(vec![responder.owner()]).is_ok());
        (responder, port)
    }

    fn event(message_id: u64, content: &str) -> MessageEvent {
        MessageEvent {
            guild_id: Some(1),
            channel_id: 123,
            message_id,
            author_id: 42,
            author_display_name: "Testperson".into(),
            author_is_admin: false,
            author_can_manage_messages: false,
            author_can_manage_guild: false,
            author_is_staff: false,
            author_staff_status_known: true,
            content: content.into(),
            message_created_at: chrono::Utc::now(),
            is_reply: false,
            reply_message_id: None,
            reply_channel_id: None,
            attachment_count: 0,
            image_attachment_count: 0,
            image_attachment_urls: vec![],
            attachments: vec![],
            author_created_at: 0,
            author_joined_at: None,
        }
    }

    #[tokio::test]
    async fn posts_only_answered_brain_replies() {
        for (brain, sent) in [
            (ScriptedBrain::answering(GROUNDED), 1),
            (ScriptedBrain::replying(Vec::new()), 0),
            (ScriptedBrain::failing(), 0),
            (
                ScriptedBrain::replying(vec![Ok(ConversationReply::answered(" "))]),
                0,
            ),
        ] {
            let (responder, port) = responder(brain.clone());
            responder
                .handle_message(&event(1, "Wie erstelle ich einen Sprachkanal?"))
                .await;
            assert_eq!(brain.call_count(), 1);
            assert_eq!(port.0.lock().expect("Fixture-Mutex").len(), sent);
        }
    }

    struct MentionClaim;

    #[async_trait::async_trait]
    impl BrainMessageOwner for MentionClaim {
        fn replier(&self) -> BrainReplier {
            BrainReplier::Mention
        }

        async fn claims_message(&self, _event: &MessageEvent) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn nachricht_eines_vorrangigen_brain_wegs_bleibt_ohne_hilfe() {
        let brain = ScriptedBrain::answering(GROUNDED);
        let port = Arc::new(Port::default());
        let owners = BrainReplyOwners::new();
        let responder = PassiveHelpResponder::new(
            123,
            "!".into(),
            brain.clone(),
            port.clone(),
            port.clone(),
            Duration::from_secs(55),
            owners.clone(),
        );
        assert!(owners
            .install(vec![responder.owner(), Arc::new(MentionClaim)])
            .is_ok());

        responder
            .handle_message(&event(1, "Wie erstelle ich einen Sprachkanal?"))
            .await;

        assert_eq!(brain.call_count(), 0);
        assert!(port.0.lock().expect("Fixture-Mutex").is_empty());
    }

    #[tokio::test]
    async fn unpassender_antwortstil_bleibt_ohne_umschreibung_still() {
        for text in [
            "x".repeat(651),
            "Geh hinein \u{2013} dann klappt es.".into(),
            "Geh hinein \u{2014} dann klappt es.".into(),
            "Geh hinein - dann klappt es.".into(),
            "Geh hinein -- dann klappt es.".into(),
        ] {
            let (responder, port) = responder(ScriptedBrain::answering(&text));
            responder.handle_message(&event(1, "wie geht das?")).await;
            assert!(port.0.lock().expect("Fixture-Mutex").is_empty());
        }
        let (responder, port) =
            responder(ScriptedBrain::answering("Das dauert 3\u{2013}4 Minuten."));
        responder.handle_message(&event(1, "wie geht das?")).await;
        assert_eq!(port.0.lock().expect("Fixture-Mutex").len(), 1);
    }

    #[test]
    fn vorfilter_laesst_bedienhilfe_durch_und_spart_smalltalk() {
        assert!(passes_prefilter(
            "kannst du nen server aufmachen, ka wie man das hier macht XD"
        ));
        for text in [
            "Was bedeutet das Rang-Gate?",
            "Kann ich den Sprachkanal umbenennen?",
            "Wofür ist der Router?",
            "voice channels weg?",
            "sprachkanäle fehlen",
            "Ich kann dem Sprachkanal nicht beitreten",
            "Ich kann die Fähigkeit nicht aktivieren",
            "Kannst du den Server aufmachen? Kein Plan.",
        ] {
            assert!(passes_prefilter(text), "{text}");
        }
        for text in [
            "server call?",
            "suchst noch?",
            "joa",
            "qp? dann Ghosta mitspielen wenn er will",
            "mach mal server auf",
            "heute nicht",
            "ich spiele nicht mehr",
            "nicht ranked",
            "Ranked hab ich eh nicht frei",
        ] {
            assert!(!passes_prefilter(text), "{text}");
        }
    }

    #[tokio::test]
    async fn verlauf_geht_als_kontext_mit_und_antwort_kommt_einmal() {
        let brain = ScriptedBrain::always(GROUNDED);
        let (responder, port) = responder(brain.clone());
        responder.handle_message(&event(1, "server call?")).await;
        let help = event(
            2,
            "kannst du nen server aufmachen, ka wie man das hier macht XD",
        );
        responder.handle_message(&help).await;
        responder.handle_message(&help).await;
        responder
            .handle_message(&event(3, "wie funktioniert das?"))
            .await;
        assert_eq!(port.0.lock().expect("Fixture-Mutex").len(), 1);
        assert_eq!(brain.call_count(), 1);
        let requests = brain.requests.lock().expect("requests");
        let dl_brain::DiscordConversation::PassiveHelp {
            recent_messages,
            readable_channel_ids,
            ..
        } = &requests[0].task
        else {
            panic!("Passive Hilfe erwartet");
        };
        assert_eq!(readable_channel_ids, &BTreeSet::from([7, 8]));
        assert!(recent_messages
            .iter()
            .any(|line| line.text == "server call?"));
    }

    #[derive(Default)]
    struct PermitProbe {
        responder: std::sync::OnceLock<std::sync::Weak<PassiveHelpResponder>>,
        free_permits: StdMutex<Vec<usize>>,
    }

    #[async_trait::async_trait]
    impl ReadableChannels for PermitProbe {
        async fn readable_channel_ids(&self, _: u64, _: u64) -> BTreeSet<u64> {
            if let Some(responder) = self.responder.get().and_then(std::sync::Weak::upgrade) {
                self.free_permits
                    .lock()
                    .expect("Fixture-Mutex")
                    .push(responder.admission.available_permits());
            }
            BTreeSet::from([7])
        }
    }

    #[tokio::test]
    async fn scope_lookup_runs_without_the_admission_permit() {
        let brain = ScriptedBrain::answering(GROUNDED);
        let probe = Arc::new(PermitProbe::default());
        let owners = BrainReplyOwners::new();
        let responder = Arc::new(PassiveHelpResponder::new(
            123,
            "!".into(),
            brain.clone(),
            Arc::new(Port::default()),
            probe.clone(),
            Duration::from_secs(55),
            owners.clone(),
        ));
        assert!(owners.install(vec![responder.owner()]).is_ok());
        assert!(probe.responder.set(Arc::downgrade(&responder)).is_ok());
        responder
            .handle_message(&event(1, "Wie erstelle ich einen Sprachkanal?"))
            .await;
        assert_eq!(brain.call_count(), 1);
        assert_eq!(*probe.free_permits.lock().expect("Fixture-Mutex"), vec![1]);
    }

    #[tokio::test]
    async fn exhausted_budget_skips_the_scope_lookup() {
        let brain = ScriptedBrain::answering(GROUNDED);
        let probe = Arc::new(PermitProbe::default());
        let owners = BrainReplyOwners::new();
        let responder = Arc::new(PassiveHelpResponder::new(
            123,
            "!".into(),
            brain.clone(),
            Arc::new(Port::default()),
            probe.clone(),
            Duration::from_secs(55),
            owners.clone(),
        ));
        assert!(owners.install(vec![responder.owner()]).is_ok());
        assert!(probe.responder.set(Arc::downgrade(&responder)).is_ok());
        responder
            .state
            .lock()
            .await
            .attempts
            .extend(std::iter::repeat_n(Instant::now(), 30));
        responder
            .handle_message(&event(1, "Wie erstelle ich einen Sprachkanal?"))
            .await;
        assert_eq!(brain.call_count(), 0);
        assert!(probe.free_permits.lock().expect("Fixture-Mutex").is_empty());
    }

    #[tokio::test]
    async fn fremde_kanaele_commands_und_dms_bleiben_still() {
        let brain = ScriptedBrain::always(GROUNDED);
        let (responder, port) = responder(brain.clone());
        let mut other = event(1, "wie erstelle ich einen server?");
        other.channel_id = 456;
        responder.handle_message(&other).await;
        let mut dm = event(2, "wie erstelle ich einen server?");
        dm.guild_id = None;
        responder.handle_message(&dm).await;
        responder
            .handle_message(&event(3, "!brain wie erstelle ich einen server?"))
            .await;
        responder
            .handle_message(&event(4, "/brain wie erstelle ich einen server?"))
            .await;
        assert_eq!(brain.call_count(), 0);
        assert!(port.0.lock().expect("Fixture-Mutex").is_empty());
    }

    #[tokio::test]
    async fn gleiche_hilfe_nach_cooldown_wird_nicht_doppelt_gesendet() {
        let brain = ScriptedBrain::always(GROUNDED);
        let (responder, port) = responder(brain.clone());
        responder
            .handle_message(&event(1, "wie funktioniert das?"))
            .await;
        responder.state.lock().await.last_reply = None;
        responder
            .handle_message(&event(2, "Wie funktioniert das?"))
            .await;
        assert_eq!(port.0.lock().expect("Fixture-Mutex").len(), 1);
        assert_eq!(brain.call_count(), 1);
    }
}
