use super::brain_channel_allowlist_from_value;
use super::brain_followup;
use super::community_brain_answerer;
use super::community_brain_for_answers;
use super::conversation::BrainAsk;
use super::conversation::BrainConversations;
use super::conversation::BrainQuestion;
use super::conversation::ConversationQuestion;
use super::conversation::BRAIN_CONVERSATION_TTL;
use super::direct::brain_answer_context;
use super::direct::brain_channel_is_public;
use super::direct::guide_channel;
use super::direct::guide_question;
use super::direct::referenced_run;
use super::direct::reply_question;
use super::direct::same_author_run;
use super::direct::BrainDirectReplyPort;
use super::direct::ChannelLine;
use super::direct::ReferencedMessage;
use super::discord_brain_answerer;
use super::handler::brain_command_spec;
use super::handler::parse_brain_channel_allowlist;
use super::handler::spawn_brain_command;
use super::handler::spawn_brain_command_with_replies;
use super::handler::BrainHandler;
use super::handler::MentionOwner;
use super::handler::BRAIN_DAILY_LIMIT;
use super::handler::BRAIN_PRIVATE_HELP;
use super::reply::brain_action_embed_body;
use super::reply::brain_answer_embed_body;
use super::reply::brain_answer_heading;
use super::reply::brain_public_message_body;
use super::reply::clean_brain_markdown;
use super::reply::direct_brain_reply_body;
use super::reply::direct_brain_text;
use super::reply::BRAIN_EMBED_FOOTER;
use super::reply::BRAIN_EMBED_TITLE_QUESTION_LIMIT;
use super::reply::BRAIN_EPHEMERAL_FLAG;
use crate::brain_names::BrainEmojiIndex;
use crate::wiring::author_is_admin;
use crate::wiring::cached_channel_place;
use crate::wiring::community::FaqGlue;
use crate::wiring::modules::ConciergeGlue;
use crate::wiring::tests::assert_brain_v2;
use crate::wiring::tests::brain_v2_text;
use crate::wiring::tests::private_text_channel;
use crate::wiring::tests::test_adapter_with_channels;
use crate::wiring::truncate_brain_chars;
use crate::wiring::ChannelPlace;
use crate::wiring::BRAIN_V2_FLAG;
use crate::wiring::BRAIN_V2_TEXT_LIMIT;
use dl_community::brain_reply_owner::BrainMessageOwner;
use dl_community::brain_reply_owner::BrainReplier;
use dl_community::brain_reply_owner::BrainReplyOwners;
use dl_discord::BridgeInteraction;
use dl_discord::BridgeReply;
use dl_discord::DiscordAdapter;
use dl_discord::InteractionHandler;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::Message;
use serenity::all::PermissionOverwriteType;
use serenity::all::Permissions;
use serenity::all::RoleId;
use serenity::all::UserId;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Mutex;

#[tokio::test]
async fn community_answers_use_brain_for_every_switch_value() {
    use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    async fn answer(
        State(calls): State<Arc<AtomicUsize>>,
        headers: HeaderMap,
        Json(query): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        assert_eq!(headers["x-discord-user-id"], "42");
        assert_eq!(headers["x-discord-read-access"], "disabled");
        assert_eq!(query["requested_scopes"], serde_json::json!(["bot.public"]));
        calls.fetch_add(1, Ordering::SeqCst);
        Json(serde_json::json!({
            "contract_version": "brain.public.v1",
            "request_id": query["request_id"],
            "knowledge_release": "test-release",
            "status": "insufficient_evidence",
            "text": "",
            "citations": []
        }))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    let calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route("/v1/answer", post(answer))
        .with_state(calls.clone());
    let server =
        tokio::spawn(async move { axum::serve(listener, router).await.expect("Testserver") });
    for switch in [None, Some(false), Some(true)] {
        let options = dl_core::runtime_config::AiOptions {
            brain_api_endpoint: Some(endpoint.clone()),
            community_brain_answers: switch,
            ..Default::default()
        };
        let brain = community_brain_for_answers(&options, || Some("fixture-brain-consumer".into()));
        assert_eq!(
            brain
                .answer_discord_task(
                    "Synthetische Frage",
                    42,
                    &dl_brain::DiscordAnswerTask {
                        capability: dl_brain::DiscordAnswerCapability::Faq,
                        channel_id: 10,
                    }
                )
                .await
                .expect("Brain-Antwort"),
            dl_brain::BrainOutcome::NoAnswer
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn community_brain_ohne_zugang_bleibt_geschlossen_ohne_startfehler() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("Testport");
    listener
        .set_nonblocking(true)
        .expect("Nichtblockierender Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    for (endpoint, token) in [
        (Some(endpoint.clone()), None),
        (Some(endpoint), Some(" ".into())),
        (None, Some("fixture-community-consumer".into())),
        (
            Some("https://example.invalid".into()),
            Some("fixture-community-consumer".into()),
        ),
    ] {
        let options = dl_core::runtime_config::AiOptions {
            brain_api_endpoint: endpoint,
            brain_command_enabled: Some(false),
            ..Default::default()
        };
        assert!(discord_brain_answerer(&options, token.clone()).is_err());
        let brain = community_brain_answerer(&options, token);
        for capability in [
            dl_brain::DiscordAnswerCapability::Concierge,
            dl_brain::DiscordAnswerCapability::Faq,
        ] {
            assert!(matches!(
                brain
                    .answer_discord_task(
                        "Synthetische Frage",
                        42,
                        &dl_brain::DiscordAnswerTask {
                            capability,
                            channel_id: 10,
                        },
                    )
                    .await,
                Err(dl_brain::BrainError::Backend(_))
            ));
        }
        assert!(matches!(
            brain.answer("Synthetische Frage").await,
            Err(dl_brain::BrainError::Backend(_))
        ));
    }
    assert_eq!(
        listener.accept().expect_err("Keine Anfrage").kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn brain_startup_aktiviert_nur_nichtleere_gueltige_allowlist() {
    for raw in [None, Some(""), Some(" \n\t"), Some("nope"), Some("0")] {
        assert_eq!(brain_channel_allowlist_from_value(raw), None, "{raw:?}");
    }
    for raw in [Some("123, nope, 456"), Some("123, 0, 456")] {
        assert_eq!(brain_channel_allowlist_from_value(raw), None, "{raw:?}");
    }
    assert_eq!(
        brain_channel_allowlist_from_value(Some("123, 456")),
        Some(std::collections::HashSet::from([123, 456]))
    );
}

struct CountingBrainAnswerer {
    calls: Arc<AtomicUsize>,
    retrieval_calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for CountingBrainAnswerer {
    async fn answer_for_discord_with_context(
        &self,
        question: &str,
        context: &dl_brain::DiscordQueryContext,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        assert!(context.allow_discord_reads);
        self.answer_for_discord(question, context.user_id).await
    }

    async fn answer(
        &self,
        _question: &str,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        panic!("Discord-Kommandos dürfen keinen anonymen Antwortweg verwenden")
    }

    fn answer_for_discord<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _question: &'life1 str,
        user_id: u64,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<dl_brain::BrainOutcome, dl_brain::BrainError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            assert_ne!(user_id, 0);
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.retrieval_calls.fetch_add(1, Ordering::Relaxed);
            Ok(dl_brain::BrainOutcome::Answer("Antwort".into()))
        })
    }
}

fn public_test_adapter() -> Arc<DiscordAdapter> {
    let adapter = dl_discord::DiscordAdapter::new("test-token");
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(1);
    let mut role = serenity::all::Role::default();
    role.id = RoleId::new(1);
    role.permissions = Permissions::VIEW_CHANNEL;
    guild.roles.insert(role.id, role);
    for id in [1, 999_999] {
        let mut channel = serenity::all::GuildChannel::default();
        channel.id = ChannelId::new(id);
        channel.guild_id = guild.id;
        channel.kind = serenity::all::ChannelType::Text;
        guild.channels.insert(channel.id, channel);
    }
    let cache = Arc::new(serenity::all::Cache::new());
    let mut event: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
            .expect("Testcacheereignis");
    cache.update(&mut event);
    adapter.link_cache(cache);
    adapter
}

#[test]
fn ortskontext_beachtet_sichtrechte_und_vererbt_nichts_in_dms() {
    let adapter = public_test_adapter();
    let mut guild = adapter
        .cache()
        .guild(GuildId::new(1))
        .expect("Testguild im Cache")
        .clone();
    guild
        .roles
        .get_mut(&RoleId::new(1))
        .expect("Everyone-Testrolle")
        .permissions = Permissions::VIEW_CHANNEL;
    let mut member = serenity::all::Member::default();
    member.user.id = UserId::new(3);
    guild.members.insert(member.user.id, member);
    let mut category = serenity::all::GuildChannel::default();
    category.id = ChannelId::new(5);
    category.guild_id = guild.id;
    category.kind = serenity::all::ChannelType::Category;
    category.name = "Community".into();
    guild.channels.insert(category.id, category);
    let channel = guild
        .channels
        .get_mut(&ChannelId::new(1))
        .expect("Testkanal");
    channel.name = "Hilfe".into();
    channel.topic = Some("Fragen zum Server".into());
    channel.parent_id = Some(ChannelId::new(5));
    let mut update: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild serialisieren"))
            .expect("Testguild-Ereignis");
    adapter.cache().update(&mut update);
    let context = brain_answer_context(
        &adapter,
        Some(1),
        1,
        3,
        dl_brain::AnswerInputKind::SlashCommand,
    );
    assert_eq!(context.channel_name.as_deref(), Some("Hilfe"));
    assert_eq!(context.category_name.as_deref(), Some("Community"));
    assert_eq!(context.topic.as_deref(), Some("Fragen zum Server"));
    let unknown = brain_answer_context(&adapter, Some(1), 1, 4, dl_brain::AnswerInputKind::Message);
    assert!(unknown.channel_name.is_none());
    assert!(unknown.category_name.is_none());
    let dm = brain_answer_context(&adapter, None, 1, 3, dl_brain::AnswerInputKind::Message);
    assert_eq!(dm.is_direct_message, Some(true));
    assert!(dm.channel_name.is_none());
    assert!(dm.category_name.is_none());
    assert!(dm.topic.is_none());
    for (kind, overwrite) in [
        (
            serenity::all::ChannelType::Text,
            Some(PermissionOverwriteType::Member(UserId::new(3))),
        ),
        (
            serenity::all::ChannelType::Text,
            Some(PermissionOverwriteType::Role(RoleId::new(1))),
        ),
        (serenity::all::ChannelType::PrivateThread, None),
    ] {
        let mut guild = adapter
            .cache()
            .guild(GuildId::new(1))
            .expect("Testguild im Cache")
            .clone();
        let channel = guild
            .channels
            .get_mut(&ChannelId::new(1))
            .expect("Testkanal");
        channel.kind = kind;
        channel.permission_overwrites = overwrite
            .map(|kind| serenity::all::PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
                kind,
            })
            .into_iter()
            .collect();
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild serialisieren"))
                .expect("Testguild-Ereignis");
        adapter.cache().update(&mut update);
        let denied =
            brain_answer_context(&adapter, Some(1), 1, 3, dl_brain::AnswerInputKind::Message);
        assert!(denied.channel_name.is_none());
        assert!(denied.category_name.is_none());
        assert!(denied.topic.is_none());
        assert!(denied.thread_name.is_none());
    }
    println!("Ortskontext: Hilfe / Community, Lesesperren, Threads und DM ohne Serverfelder");
}

#[derive(Default)]
struct MemoryDailyUse(std::sync::Mutex<HashMap<u64, u64>>);

#[async_trait::async_trait]
impl dl_community::brain_daily_limit::DailyUseCounter for MemoryDailyUse {
    async fn take(
        &self,
        user_id: u64,
        limit: u64,
    ) -> Result<dl_central_db::brain_usage::DailyUse, String> {
        let mut used = self.0.lock().map_err(|error| error.to_string())?;
        let used = used.entry(user_id).or_default();
        if *used >= limit {
            return Ok(dl_central_db::brain_usage::DailyUse::Exhausted);
        }
        *used += 1;
        Ok(dl_central_db::brain_usage::DailyUse::Counted { used: *used })
    }
}

struct NoMemberRoles;

#[async_trait::async_trait]
impl dl_community::brain_daily_limit::MemberRoleSource for NoMemberRoles {
    async fn roles(&self, _: u64) -> Option<Vec<u64>> {
        None
    }
}

fn memory_daily_limit(limit: u64) -> Arc<dl_community::brain_daily_limit::BrainDailyLimit> {
    Arc::new(dl_community::brain_daily_limit::BrainDailyLimit::new(
        limit,
        Vec::new(),
        Arc::new(MemoryDailyUse::default()),
        Arc::new(NoMemberRoles),
    ))
}

struct OpenPrivacyGate;

#[async_trait::async_trait]
impl dl_community::brain_privacy::BrainPrivacyGate for OpenPrivacyGate {
    async fn withheld(&self, _user_id: u64) -> Result<bool, String> {
        Ok(false)
    }
}

fn test_brain_handler(
    channel_allowlist: Option<HashSet<u64>>,
    retriever_calls: Arc<AtomicUsize>,
    answerer_calls: Arc<AtomicUsize>,
) -> BrainHandler {
    BrainHandler {
        adapter: public_test_adapter(),
        config: Arc::new(dl_brain::BrainConfig {
            max_question_len: 300,
        }),
        daily_limit: memory_daily_limit(50),
        privacy_gate: Arc::new(OpenPrivacyGate),
        privacy_budget: Duration::from_secs(2),
        followup_budget: Duration::from_secs(5),
        privacy_notices: Default::default(),
        answer_timeout: Duration::from_secs(30),
        answerer: Arc::new(CountingBrainAnswerer {
            calls: answerer_calls,
            retrieval_calls: retriever_calls,
        }),
        followup_classifier: None,
        channel_allowlist,
        all_guild_channels: false,
        emoji_index: Arc::new(BrainEmojiIndex::default()),
        guide_pending: Default::default(),
        conversations: Default::default(),
        followup_decisions: Default::default(),
        reply_owners: BrainReplyOwners::new(),
        asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        dev_access: None,
    }
}

fn v2_blocks(body: &Map<String, Value>) -> Vec<String> {
    body["components"][0]["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|component| component["type"] == 10)
        .filter_map(|component| component["content"].as_str().map(ToOwned::to_owned))
        .collect()
}

fn reply_v2_blocks(reply: &BridgeReply) -> Vec<String> {
    let mut body = Map::new();
    body.insert(
        "components".into(),
        reply.components.clone().unwrap_or(Value::Null),
    );
    v2_blocks(&body)
}

const OWN: dl_brain::TextOrigin = dl_brain::TextOrigin::AuthorOnly;

pub(super) fn test_message_event(guild_id: Option<u64>, content: &str) -> dl_discord::MessageEvent {
    dl_discord::MessageEvent {
        guild_id,
        channel_id: 1,
        message_id: 2,
        author_id: 3,
        author_display_name: "user".to_string(),
        author_is_admin: false,
        author_can_manage_messages: false,
        author_can_manage_guild: false,
        author_is_staff: false,
        author_staff_status_known: true,
        content: content.to_string(),
        message_created_at: chrono::DateTime::from_timestamp(0, 0).expect("fixture timestamp"),
        is_reply: false,
        reply_message_id: None,
        reply_channel_id: None,
        attachment_count: 0,
        image_attachment_count: 0,
        image_attachment_urls: Vec::new(),
        attachments: Vec::new(),
        author_created_at: 0,
        author_joined_at: None,
    }
}

#[derive(Default)]
struct RecordingDiscordAnswerer {
    calls: Mutex<Vec<(String, u64)>>,
    histories: Mutex<Vec<Vec<String>>>,
    dialog_answers: Mutex<Vec<Vec<String>>>,
    read_access: Mutex<Vec<bool>>,
    scopes: Mutex<Vec<std::collections::BTreeSet<u64>>>,
    messages: Mutex<Vec<Option<dl_brain::DiscordMessage>>>,
    legacy_calls: AtomicUsize,
    outcome: Option<dl_brain::BrainOutcome>,
}

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for RecordingDiscordAnswerer {
    async fn answer_for_discord_with_history(
        &self,
        question: &str,
        context: &dl_brain::DiscordQueryContext,
        dialog: &dl_brain::UserDialog,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        self.histories
            .lock()
            .await
            .push(dialog.questions().to_vec());
        self.dialog_answers
            .lock()
            .await
            .push(dialog.answers().to_vec());
        self.scopes
            .lock()
            .await
            .push(context.readable_channel_ids.clone());
        self.messages.lock().await.push(context.message);
        self.answer_for_discord_with_context(question, context)
            .await
    }

    async fn answer(
        &self,
        _question: &str,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        self.legacy_calls.fetch_add(1, Ordering::Relaxed);
        Ok(dl_brain::BrainOutcome::Answer("Altweg".into()))
    }

    async fn answer_for_discord(
        &self,
        question: &str,
        user_id: u64,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        self.calls.lock().await.push((question.to_owned(), user_id));
        Ok(self
            .outcome
            .clone()
            .unwrap_or_else(|| dl_brain::BrainOutcome::Answer(format!("Antwort: {question}"))))
    }

    async fn answer_for_discord_with_read_access(
        &self,
        question: &str,
        user_id: u64,
        allow_discord_reads: bool,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        self.read_access.lock().await.push(allow_discord_reads);
        self.answer_for_discord(question, user_id).await
    }
}

type RecordedBrainReply = (u64, u64, Map<String, Value>);

#[derive(Default)]
struct RecordingBrainReplies {
    checks: AtomicUsize,
    revoke_after_first: bool,
    deny: bool,
    bot: bool,
    fail: bool,
    private: bool,
    classification: Option<Arc<DiscordAdapter>>,
    reply_attempts: AtomicUsize,
    sent: Mutex<Vec<RecordedBrainReply>>,
    reactions: Mutex<Vec<(u64, u64, String, bool)>>,
    fail_reactions: bool,
    delivered: tokio::sync::Notify,
    referenced: Option<ReferencedMessage>,
    hang_referenced: bool,
    hang_followup_context: bool,
    recent_chat: Vec<brain_followup::Line>,
    askers_set: Option<std::collections::BTreeSet<u64>>,
    scope_lookups: AtomicUsize,
    dm_member: bool,
    category: Option<u64>,
    thread_parent: Option<u64>,
    uncached: bool,
    notice_dms: Mutex<Vec<(u64, Map<String, Value>)>>,
    fail_notice_dms: bool,
    guide_hold: Option<(tokio::sync::Notify, tokio::sync::Notify)>,
}

#[async_trait::async_trait]
impl BrainDirectReplyPort for RecordingBrainReplies {
    fn author_is_admin(&self, event: &dl_discord::MessageEvent) -> bool {
        self.classification
            .as_ref()
            .is_some_and(|adapter| author_is_admin(adapter, event.guild_id, event.author_id))
    }

    async fn is_human(&self, _event: &dl_discord::MessageEvent) -> bool {
        !self.bot
    }

    async fn can_reply(&self, _event: &dl_discord::MessageEvent) -> bool {
        let previous = self.checks.fetch_add(1, Ordering::Relaxed);
        !self.deny && (!self.revoke_after_first || previous == 0)
    }

    fn is_public(&self, event: &dl_discord::MessageEvent) -> bool {
        self.classification.as_ref().map_or_else(
            || event.guild_id.is_some() && !self.private,
            |adapter| adapter.is_public(event),
        )
    }

    fn channel_place(&self, guild_id: u64, channel_id: u64) -> Option<ChannelPlace> {
        match &self.classification {
            Some(adapter) => cached_channel_place(adapter, guild_id, channel_id),
            None => (!self.uncached).then_some(ChannelPlace {
                thread_parent: self.thread_parent,
                category: self.category,
            }),
        }
    }

    fn is_direct_message_from_member(&self, event: &dl_discord::MessageEvent) -> bool {
        self.dm_member && event.guild_id.is_none()
    }

    async fn readable_channel_ids(
        &self,
        event: &dl_discord::MessageEvent,
        _limits: crate::asker_scope::AskerScopeLimits,
    ) -> std::collections::BTreeSet<u64> {
        self.scope_lookups.fetch_add(1, Ordering::Relaxed);
        if let Some(readable) = &self.askers_set {
            return readable.clone();
        }
        match &self.classification {
            Some(adapter) => crate::asker_scope::cached_readable_channels(
                adapter,
                event.guild_id.unwrap_or(crate::serversync::GUILD_ID),
                event.author_id,
            )
            .unwrap_or_default(),
            None => std::collections::BTreeSet::from([event.channel_id]),
        }
    }

    async fn referenced_message(
        &self,
        _event: &dl_discord::MessageEvent,
        _bot_id: u64,
        _deadline: tokio::time::Instant,
    ) -> Option<ReferencedMessage> {
        if self.hang_referenced {
            std::future::pending::<()>().await;
        }
        self.referenced.clone()
    }

    async fn followup_context(
        &self,
        _event: &dl_discord::MessageEvent,
        _brain_reply_ids: &[u64],
        _deadline: tokio::time::Instant,
    ) -> Option<Vec<brain_followup::Line>> {
        if self.hang_followup_context {
            std::future::pending::<()>().await;
        }
        Some(self.recent_chat.clone())
    }

    async fn reaction(
        &self,
        event: &dl_discord::MessageEvent,
        emoji: &str,
        present: bool,
    ) -> Result<(), String> {
        self.reactions.lock().await.push((
            event.channel_id,
            event.message_id,
            emoji.to_owned(),
            present,
        ));
        if self.fail_reactions {
            Err("Keine Berechtigung für Reaktionen".into())
        } else {
            Ok(())
        }
    }

    async fn reply(
        &self,
        event: &dl_discord::MessageEvent,
        body: &Map<String, Value>,
    ) -> Result<u64, String> {
        self.reply_attempts.fetch_add(1, Ordering::Relaxed);
        if self.fail {
            return Err("Zustellung fehlgeschlagen".into());
        }
        if let Some((started, release)) = self.guide_hold.as_ref().filter(|_| guide_channel(event))
        {
            started.notify_one();
            release.notified().await;
        }
        let mut sent = self.sent.lock().await;
        sent.push((event.channel_id, event.message_id, body.clone()));
        let message_id = 1000 + sent.len() as u64;
        self.delivered.notify_one();
        Ok(message_id)
    }

    async fn privacy_notice_dm(
        &self,
        user_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), String> {
        self.notice_dms.lock().await.push((user_id, body.clone()));
        if self.fail_notice_dms {
            Err("DM gesperrt".into())
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
struct TestFollowupClassifier {
    responses: Mutex<std::collections::VecDeque<Option<&'static str>>>,
    seen: Mutex<Vec<Value>>,
}

#[async_trait::async_trait]
impl dl_ai::TextGenerator for TestFollowupClassifier {
    async fn generate_text(&self, request: dl_ai::GenerateRequest) -> Option<String> {
        self.seen
            .lock()
            .await
            .push(serde_json::from_str(&request.prompt).expect("Structured follow-up prompt"));
        self.responses
            .lock()
            .await
            .pop_front()
            .unwrap_or(Some(r#"{"for_brain":true}"#))
            .map(str::to_owned)
    }
}

fn direct_test_handler() -> (BrainHandler, Arc<RecordingDiscordAnswerer>) {
    let answerer = Arc::new(RecordingDiscordAnswerer::default());
    let mut handler = test_brain_handler(
        None,
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    handler.answerer = answerer.clone();
    handler.followup_classifier = Some(Arc::new(TestFollowupClassifier::default()));
    (handler, answerer)
}

struct ClaimingOwner;

#[async_trait::async_trait]
impl BrainMessageOwner for ClaimingOwner {
    fn replier(&self) -> BrainReplier {
        BrainReplier::Concierge
    }

    async fn claims_message(&self, _event: &dl_discord::MessageEvent) -> bool {
        true
    }
}

#[tokio::test]
async fn beanspruchte_nachricht_bekommt_keine_zweite_brain_antwort() {
    let (handler, answerer) = direct_test_handler();
    let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![Arc::new(ClaimingOwner)];
    assert!(handler.reply_owners.install(owners).is_ok());
    let replies = RecordingBrainReplies::default();
    let mut attached = test_message_event(
        Some(1),
        "<@42> Bitte veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots",
    );
    attached.attachment_count = 1;
    for event in [
        test_message_event(None, "Wie spiele ich Abrams?"),
        test_message_event(Some(1), "<@42> Frage"),
        attached,
    ] {
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
    }
    assert!(replies.sent.lock().await.is_empty());
    assert!(replies.reactions.lock().await.is_empty());
    assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
    assert_eq!(replies.scope_lookups.load(Ordering::Relaxed), 0);
    assert!(answerer.calls.lock().await.is_empty());
}

#[tokio::test]
async fn invite_lounge_beansprucht_nur_ihren_kanal() {
    let (handler, answerer) = direct_test_handler();
    let guild_id = crate::onboardglue::MAIN_GUILD_ID;
    let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![Arc::new(
        dl_community::invite_lounge::InviteLoungeOwner::new(guild_id),
    )];
    assert!(handler.reply_owners.install(owners).is_ok());
    let replies = RecordingBrainReplies {
        private: true,
        ..Default::default()
    };
    let mut lounge = test_message_event(Some(guild_id), "<@42> Wie lange dauert ein Invite?");
    lounge.channel_id = dl_community::invite_lounge::CHECK_IN_CHANNEL_ID;
    handler
        .handle_message_event_with_replies(&lounge, 42, &replies)
        .await;
    assert!(answerer.calls.lock().await.is_empty());
    assert!(replies.sent.lock().await.is_empty());
    let mut elsewhere = lounge.clone();
    elsewhere.channel_id = 1;
    elsewhere.message_id += 1;
    handler
        .handle_message_event_with_replies(&elsewhere, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
}

#[derive(Default)]
struct VoiceHintBrain {
    conversations: AtomicUsize,
}

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for VoiceHintBrain {
    async fn converse(
        &self,
        _request: &dl_brain::DiscordConversationRequest,
    ) -> Result<dl_brain::ConversationReply, dl_brain::BrainError> {
        self.conversations.fetch_add(1, Ordering::Relaxed);
        Ok(dl_brain::ConversationReply::answered(
            "Die Sprachkanäle findest du im Router.",
        ))
    }

    async fn answer(
        &self,
        _question: &str,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        Err(dl_brain::BrainError::Backend("nicht im Test".into()))
    }
}

#[derive(Default)]
struct VoiceHintReplies {
    sent: AtomicUsize,
}

#[async_trait::async_trait]
impl dl_community::voice_change_hint::VoiceHintReplyPort for VoiceHintReplies {
    async fn reply_text(
        &self,
        _: u64,
        _: u64,
        _: &str,
        _: Option<serde_json::Value>,
    ) -> Result<u64, String> {
        Ok(self.sent.fetch_add(1, Ordering::Relaxed) as u64 + 1)
    }
}

#[tokio::test]
async fn erwaehnung_im_kanal_eines_anderen_brain_wegs_bekommt_genau_eine_antwort() {
    let (handler, answerer) = direct_test_handler();
    let handler = Arc::new(handler);
    assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
    let replies = Arc::new(RecordingBrainReplies {
        private: true,
        ..Default::default()
    });
    let voice_brain = Arc::new(VoiceHintBrain::default());
    let voice_replies = Arc::new(VoiceHintReplies::default());
    let voice = dl_community::voice_change_hint::VoiceChangeHintResponder::new(
        true,
        voice_brain.clone(),
        voice_replies.clone(),
        handler.reply_owners.clone(),
    );
    let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![
        voice.owner(),
        MentionOwner::with_replies(&handler, replies.clone()),
    ];
    assert!(handler.reply_owners.install(owners).is_ok());
    let event = test_message_event(Some(1), "<@42> wo sind die voice channels hin?");
    assert!(dl_community::voice_change_hint::passes_voice_change_prefilter(&event.content));

    tokio::join!(
        voice.handle_message(&event),
        handler.handle_message_event_with_replies(&event, 42, replies.as_ref()),
    );

    let mention_replies = replies.sent.lock().await.len();
    let voice_hints = voice_replies.sent.load(Ordering::Relaxed);
    assert_eq!(mention_replies + voice_hints, 1);
    assert_eq!(mention_replies, 1);
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(voice_brain.conversations.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn frueherer_veroeffentlichungsbefehl_geht_als_normale_frage_mit_nachricht_ans_brain() {
    use axum::{extract::Json, http::HeaderMap, routing::post, Router};

    let answers = Arc::new(Mutex::new(Vec::new()));
    let captured = answers.clone();
    let tasks = Arc::new(AtomicUsize::new(0));
    let counted = tasks.clone();
    let app = Router::new()
        .route(
            "/v1/answer",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    let query = body.get("query").unwrap_or(&body);
                    let question = query["text"].as_str().expect("Fragetext");
                    let response = json!({
                        "contract_version": "brain.public.v1",
                        "request_id": query["request_id"],
                        "knowledge_release": "test-release",
                        "status": "answered",
                        "text": format!("Brain zu: {question}"),
                        "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                    });
                    captured.lock().await.push((headers, body));
                    Json(response)
                }
            }),
        )
        .route(
            "/v1/task",
            post(move || {
                let counted = counted.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Lokaler Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("Lokaler Testserver");
    });
    let (mut handler, _) = direct_test_handler();
    handler.all_guild_channels = true;
    handler.answerer = real_brain(&endpoint);

    const POLITE: &str =
        "Bitte veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots";
    const GERMAN: &str = "Veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots";
    const ENGLISH: &str = "Publish a build for Warden in-game: Extra Health, Sprint Boots";
    for (index, (mention, command, attachments, private)) in [
        ("<@42>", POLITE, 0, false),
        ("<@42>", GERMAN, 0, false),
        ("<@!42>", GERMAN, 0, false),
        ("<@42>", ENGLISH, 0, false),
        ("<@42>", ENGLISH, 1, false),
        ("<@42>", GERMAN, 0, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = test_message_event(Some(1), &format!("{mention} {command}"));
        event.message_id = 100 + index as u64;
        event.author_id = 200 + index as u64;
        event.attachment_count = attachments;
        let replies = RecordingBrainReplies {
            private,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;

        let requests = answers.lock().await;
        assert_eq!(requests.len(), index + 1, "{mention} {command}");
        let (headers, body) = requests.last().expect("Echte HTTP-Anfrage");
        let query = body.get("query").unwrap_or(body);
        assert_eq!(query["text"], command);
        assert_eq!(
            headers["x-discord-user-id"],
            event.author_id.to_string().as_str()
        );
        let message: Value = serde_json::from_slice(headers["x-discord-message"].as_bytes())
            .expect("Nachrichtenidentität");
        assert_eq!(message["guild_id"], 1);
        assert_eq!(message["channel_id"], event.channel_id);
        assert_eq!(message["message_id"], event.message_id);
        assert_eq!(message["author_is_admin"], false);

        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
        assert_eq!(brain_v2_text(&sent[0].2), format!("Brain zu: {command}"));
    }

    let direct = answers.lock().await.len();
    let reply = handler
        .handle(BridgeInteraction {
            command: "brain".into(),
            interaction_id: 600,
            options: HashMap::from([("frage".into(), json!(GERMAN))]),
            guild_id: 1,
            channel_id: 1,
            user_id: 300,
            ..BridgeInteraction::default()
        })
        .await;
    let requests = answers.lock().await;
    assert_eq!(requests.len(), direct + 1);
    let (headers, body) = requests.last().expect("Slash-Anfrage");
    assert_eq!(body.get("query").unwrap_or(body)["text"], GERMAN);
    assert_eq!(headers["x-discord-user-id"], "300");
    let message: Value = serde_json::from_slice(headers["x-discord-message"].as_bytes())
        .expect("Nachrichtenidentität");
    assert_eq!(message["guild_id"], 1);
    assert_eq!(message["channel_id"], 1);
    assert_eq!(message["message_id"], 600);
    let mut slash = Map::new();
    slash.insert("components".into(), reply.components.unwrap_or_default());
    assert!(brain_v2_text(&slash).contains(&format!("Brain zu: {GERMAN}")));
    assert_eq!(tasks.load(Ordering::SeqCst), 0);
    server.abort();
}

const HOLD_BUDGET: Duration = Duration::from_secs(30);

const SHORT_BUDGET: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
enum SilentBrain {
    Hang,
    Drop,
}

async fn silent_brain_server(mode: SilentBrain) -> (String, Arc<AtomicUsize>) {
    use tokio::io::AsyncReadExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test setup");
    let endpoint = format!("http://{}", listener.local_addr().expect("test setup"));
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = requests.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = [0_u8; 1024];
            if socket.read(&mut buffer).await.expect("test setup") == 0 {
                continue;
            }
            counted.fetch_add(1, Ordering::SeqCst);
            match mode {
                SilentBrain::Hang => open.push(socket),
                SilentBrain::Drop => drop(socket),
            }
        }
    });
    (endpoint, requests)
}

fn real_brain(endpoint: &str) -> Arc<dl_brain::brain_api::BrainApiAnswerer> {
    Arc::new(
        dl_brain::brain_api::BrainApiAnswerer::new(
            endpoint,
            "fixture-brain-bearer",
            HOLD_BUDGET,
            "discord-brain-test".into(),
            std::collections::BTreeSet::from(["bot.public".into()]),
        )
        .expect("test setup"),
    )
}

#[tokio::test]
async fn direkte_antworten_und_hinweise_folgen_dem_kanal() {
    use axum::{extract::Json, http::HeaderMap, routing::post, Router};
    let voice_headers = Arc::new(Mutex::new(Vec::new()));
    let captured = voice_headers.clone();
    let app = Router::new().route(
        "/v1/answer",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = captured.clone();
            async move {
                captured.lock().await.push(
                    headers
                        .get("x-discord-voice")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                );
                let q = body.get("query").unwrap_or(&body);
                let mut response = json!({"contract_version": "brain.public.v1",
                        "request_id": q["request_id"], "knowledge_release": "test-release",
                        "status": "answered", "text": "Na sicher doch.", "citations": [],
                        "uncited": "banter"});
                if q["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Unbekannt"))
                {
                    response["status"] = json!("insufficient_evidence");
                    response
                        .as_object_mut()
                        .map(|fields| fields.remove("uncited"));
                }
                Json(response)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Lokaler Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("Testserver") });
    let ticket = Some(dl_community::faq::TICKET_AUTO_HELP_CATEGORY_ID);
    type Case = (
        &'static str,
        RecordingBrainReplies,
        Option<u64>,
        &'static [u64],
        bool,
    );
    let cases: [Case; 8] = [
        ("Erwähnung", Default::default(), Some(1), &[], true),
        (
            "Ticket-Kanal",
            RecordingBrainReplies {
                category: ticket,
                ..Default::default()
            },
            Some(1),
            &[],
            false,
        ),
        (
            "Thread im Ticket",
            RecordingBrainReplies {
                category: ticket,
                thread_parent: Some(77),
                ..Default::default()
            },
            Some(1),
            &[],
            false,
        ),
        (
            "Thread unter Ernst-Kanal",
            RecordingBrainReplies {
                thread_parent: Some(77),
                ..Default::default()
            },
            Some(1),
            &[77],
            false,
        ),
        (
            "Kanal unbekannt",
            RecordingBrainReplies {
                uncached: true,
                ..Default::default()
            },
            Some(1),
            &[],
            false,
        ),
        ("Ernst-Kanal", Default::default(), Some(1), &[1], false),
        (
            "Direktnachricht",
            RecordingBrainReplies {
                dm_member: true,
                ..Default::default()
            },
            None,
            &[],
            true,
        ),
        (
            "Direktnachricht im Ernst-Modus",
            RecordingBrainReplies {
                dm_member: true,
                ..Default::default()
            },
            None,
            &[1],
            false,
        ),
    ];
    let handler_for = |serious: &[u64]| {
        let (mut handler, _) = direct_test_handler();
        handler.all_guild_channels = true;
        handler.answerer = Arc::new(
            dl_brain::brain_api::BrainApiAnswerer::new(
                &endpoint,
                "fixture-brain-bearer",
                Duration::from_secs(3),
                "discord-voice-test".into(),
                std::collections::BTreeSet::from(["bot.public".into()]),
            )
            .expect("Testconsumer")
            .with_voice(dl_brain::VoiceSwitch::new(
                true,
                [],
                serious.iter().copied(),
            )),
        );
        handler
    };
    for (label, replies, guild_id, serious, voiced) in cases {
        let handler = handler_for(serious);
        let mut questions = vec!["<@42> Na, alles klar?", "<@42> Unbekannt?"];
        if guild_id.is_some() {
            questions.push("!brain Unbekannt?");
        }
        for (index, content) in questions.iter().enumerate() {
            let mut event = test_message_event(guild_id, content);
            event.message_id = 10 + index as u64;
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        let expected = voiced.then(|| "enabled".to_owned());
        let headers = std::mem::take(&mut *voice_headers.lock().await);
        assert_eq!(headers, vec![expected; questions.len()], "{label}");
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), questions.len(), "{label}");
        assert_eq!(brain_v2_text(&sent[0].2), "Na sicher doch.", "{label}");
        let notice = dl_brain::BrainNotice::NoAnswer.text(voiced);
        for (_, _, body) in &sent[1..] {
            assert!(brain_v2_text(body).contains(notice), "{label}");
        }
    }
    let handler = handler_for(&[]);
    let replies = RecordingBrainReplies::default();
    let event = test_message_event(Some(1), "Na, alles klar?");
    *handler.guide_pending.lock().await = Some((event.author_id, event.message_id));
    handler
        .answer_discord_event(
            &event,
            &replies,
            BrainQuestion::own(&event, &event.content),
            BrainAsk::Proactive,
            handler.answer_deadline(),
        )
        .await;
    assert_eq!(*voice_headers.lock().await, vec![None]);
    server.abort();
}

#[tokio::test]
async fn abrams_spirit_dreischritt_ueber_denselben_brain_eingang() {
    use axum::{extract::Json, http::HeaderMap, routing::post, Router};
    let received = Arc::new(Mutex::new(Vec::new()));
    let captured = received.clone();
    let live_endpoint = std::env::var("DISCORD_BRAIN_PROBE_ENDPOINT").ok();
    let live = live_endpoint.is_some();
    let mut server = None;
    let (endpoint, token, timeout) = if let Some(endpoint) = live_endpoint {
        (
            endpoint,
            std::env::var("DISCORD_BRAIN_CLIENT_TOKEN").expect("Injizierter Probe-Zugang"),
            Duration::from_millis(
                std::env::var("DISCORD_BRAIN_PROBE_TIMEOUT_MS")
                    .expect("Probe-Frist")
                    .parse()
                    .expect("Probe-Frist in Millisekunden"),
            ),
        )
    } else {
        let app = Router::new().route("/v1/answer", post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    let q = body.get("query").unwrap_or(&body);
                    let response = json!({"contract_version": "brain.public.v1", "request_id": q["request_id"],
                        "knowledge_release": "test-release", "status": "answered",
                        "text": "Für Abrams im Spirit-Build passt **Spirit-Item**.",
                        "citations": [{"citation_id": "test", "label": "Serverwissen"}]});
                    captured.lock().await.push((headers, body));
                    Json(response)
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Lokaler Probe-Port");
        let endpoint = format!("http://{}", listener.local_addr().expect("Probe-Adresse"));
        server = Some(tokio::spawn(async move {
            axum::serve(listener, app).await.expect("Probe-Server")
        }));
        (
            endpoint,
            "fixture-brain-bearer".to_owned(),
            Duration::from_secs(3),
        )
    };
    let (mut handler, _) = direct_test_handler();
    handler.answerer = Arc::new(
        dl_brain::brain_api::BrainApiAnswerer::new(
            &endpoint,
            &token,
            timeout,
            "discord-synthetic-direct-probe".into(),
            std::collections::BTreeSet::from(["bot.public".into()]),
        )
        .expect("Probe-Facade"),
    );
    let replies = RecordingBrainReplies::default();
    let first = test_message_event(Some(1), "<@42> Welche Items passen zu Abrams?");
    handler
        .handle_message_event_with_replies(&first, 42, &replies)
        .await;
    let mut second = test_message_event(Some(1), "Okay, hast du ne Idee für ein Spirit build");
    second.message_id = 4;
    second.is_reply = true;
    second.reply_message_id = Some(1001);
    second.reply_channel_id = Some(second.channel_id);
    handler
        .handle_message_event_with_replies(&second, 42, &replies)
        .await;
    let mut third = test_message_event(Some(1), "Abrams");
    third.message_id = 5;
    third.is_reply = true;
    third.reply_message_id = Some(1002);
    handler
        .handle_message_event_with_replies(&third, 42, &replies)
        .await;
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 3);
    for (index, (_, _, body)) in sent.iter().enumerate() {
        let answer = brain_v2_text(body);
        assert!(!answer.starts_with("Ungeprüft:"));
        if index > 0 {
            assert!(
                !answer.to_lowercase().contains("welchen helden"),
                "{answer}"
            );
            assert!(!answer.contains("Worauf beziehst"), "{answer}");
            assert!(answer.to_lowercase().contains("spirit"), "{answer}");
            assert!(answer.to_lowercase().contains("abrams"), "{answer}");
            assert!(answer.contains("**"), "{answer}");
        }
        println!(
            "{}",
            json!({"case": "synthetic_abrams_spirit", "step": index + 1,
                "live": live, "answer": answer})
        );
    }
    if !live {
        let received = received.lock().await;
        assert_eq!(received.len(), 3);
        assert_eq!(
            received[0].1["query"]["text"],
            "Welche Items passen zu Abrams?"
        );
        assert_eq!(received[1].1["query"]["text"], second.content);
        assert_eq!(
            received[1].1["user_questions"],
            json!(["Welche Items passen zu Abrams?"])
        );
        assert_eq!(received[2].1["query"]["text"], "Abrams");
        assert_eq!(
            received[2].1["user_questions"],
            json!(["Welche Items passen zu Abrams?", second.content])
        );
        for (headers, body) in &received[1..] {
            assert!(headers.get("x-discord-read-access").is_none());
            assert_eq!(
                headers["x-discord-readable-channels"],
                headers["x-discord-channel-id"]
            );
            assert_eq!(headers["x-discord-user-id"], "3");
            assert!(headers.get("x-discord-answer-task").is_none());
            assert!(body["query"]["answer_context"].is_null());
        }
    }
    if let Some(server) = server {
        server.abort();
    }
}

#[tokio::test]
async fn brain_public_answer_waits_without_reactions() {
    let (mut handler, _) = direct_test_handler();
    let answerer = Arc::new(PendingGuideAnswerer::default());
    handler.answerer = answerer.clone();
    let replies = RecordingBrainReplies::default();
    let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    let handle = handler.handle_message_event_with_replies(&event, 42, &replies);
    let verify = async {
        answerer.started.notified().await;
        assert!(replies.reactions.lock().await.is_empty());
        assert!(replies.sent.lock().await.is_empty());
        assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
        answerer.release.notify_one();
    };
    tokio::join!(handle, verify);
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(brain_v2_text(&sent[0].2), "Antwort");
    assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 1);
    assert!(replies.reactions.lock().await.is_empty());
}

#[test]
fn reply_mention_reads_the_same_authors_follow_ups() {
    let line = |message_id, author_id, created_at, content: &str| ChannelLine {
        message_id,
        author_id,
        created_at,
        content: content.to_owned(),
    };
    let first = line(
        10,
        7,
        100,
        "uhm wieviele punkte kriegt man jetzt für nen win ?",
    );
    let text = same_author_run(
        &first,
        vec![
            line(13, 7, 150, "zu spät"),
            line(11, 7, 130, "also für nen char ?"),
            line(12, 8, 140, "keine ahnung"),
        ],
        20,
    );
    assert_eq!(
        text,
        "uhm wieviele punkte kriegt man jetzt für nen win ?\nalso für nen char ?"
    );
    let late = same_author_run(&first, vec![line(11, 7, 221, "später")], 20);
    assert_eq!(late, first.content);
    let after_asker = same_author_run(&first, vec![line(21, 7, 110, "danach")], 20);
    assert_eq!(after_asker, first.content);
    assert_eq!(reply_question("pls", "Frage?", 400), "Frage?");
    assert_eq!(
        reply_question("Stimmt das noch?", "Build X ist gut", 400),
        "Nachricht, auf die ich antworte:\nBuild X ist gut\n\nMeine Frage: Stimmt das noch?"
    );
    assert_eq!(reply_question("", "", 400), "");
    let long_own = "a ".repeat(200);
    assert_eq!(reply_question(&long_own, "Kontext", 400), long_own);
}

#[tokio::test]
async fn bare_reply_mention_answers_the_referenced_question() {
    let (mut handler, _) = direct_test_handler();
    let answerer = Arc::new(RecordingDiscordAnswerer {
        outcome: Some(dl_brain::BrainOutcome::Answer("Antwort".into())),
        ..Default::default()
    });
    handler.answerer = answerer.clone();
    let replies = RecordingBrainReplies {
        referenced: Some(ReferencedMessage {
            author_id: 8,
            text: "wieviele punkte für nen win ?\nalso für nen char ?".into(),
            image_urls: Vec::new(),
        }),
        ..Default::default()
    };
    let mut event = test_message_event(Some(1), "<@42>");
    event.is_reply = true;
    event.reply_message_id = Some(1);
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert_eq!(
        answerer.calls.lock().await.as_slice(),
        [(
            "wieviele punkte für nen win ?\nalso für nen char ?".to_owned(),
            3
        )]
    );
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].0, sent[0].1), (1, 2));
}

#[tokio::test]
async fn bare_reply_mention_without_referenced_text_keeps_the_usage_reply() {
    let (mut handler, _) = direct_test_handler();
    let answerer = Arc::new(RecordingDiscordAnswerer {
        outcome: Some(dl_brain::BrainOutcome::Answer("Antwort".into())),
        ..Default::default()
    });
    handler.answerer = answerer.clone();
    let replies = RecordingBrainReplies::default();
    let mut event = test_message_event(Some(1), "<@42>");
    event.is_reply = true;
    event.reply_message_id = Some(1);
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert!(answerer.calls.lock().await.is_empty());
}

#[tokio::test]
async fn brain_guild_mention_antwortet_immer_sichtbar() {
    for private in [false, true] {
        let backend = dl_brain::BrainOutcome::BackendError;
        let no_answer = dl_brain::BrainOutcome::NoAnswer;
        let answer = dl_brain::BrainOutcome::Answer("Gesicherte Antwort".into());
        for (outcome, fail, revoke, fail_reactions) in [
            (backend.clone(), false, false, false),
            (backend.clone(), true, false, false),
            (backend, false, true, false),
            (no_answer.clone(), false, false, false),
            (dl_brain::BrainOutcome::OutOfDomain, false, false, false),
            (
                dl_brain::BrainOutcome::Answer(" ".into()),
                false,
                false,
                false,
            ),
            (no_answer.clone(), true, false, false),
            (no_answer.clone(), false, true, false),
            (no_answer, false, false, true),
            (answer.clone(), false, false, false),
            (answer.clone(), true, false, false),
            (answer.clone(), false, true, false),
            (answer, false, false, true),
        ] {
            let expected_text = match &outcome {
                dl_brain::BrainOutcome::Answer(text) if !text.trim().is_empty() => text.clone(),
                dl_brain::BrainOutcome::BackendError => dl_brain::BRAIN_UNAVAILABLE_TEXT.into(),
                _ => dl_brain::BRAIN_NO_ANSWER_TEXT.into(),
            };
            let backend_failed = matches!(&outcome, dl_brain::BrainOutcome::BackendError);
            let (mut handler, _) = direct_test_handler();
            let answerer = Arc::new(RecordingDiscordAnswerer {
                outcome: Some(outcome),
                ..Default::default()
            });
            handler.answerer = answerer.clone();
            let replies = RecordingBrainReplies {
                private,
                fail,
                revoke_after_first: revoke,
                fail_reactions,
                ..Default::default()
            };
            let event = test_message_event(Some(1), "<@42> Frage");
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            let mut expected = Vec::new();
            if private {
                expected.extend([
                    (event.channel_id, event.message_id, "👀".into(), true),
                    (event.channel_id, event.message_id, "👀".into(), false),
                ]);
                if backend_failed || fail || revoke {
                    expected.extend([(event.channel_id, event.message_id, "❌".into(), true)]);
                }
            }
            assert_eq!(*replies.reactions.lock().await, expected);
            assert_eq!(
                replies.reply_attempts.load(Ordering::Relaxed),
                usize::from(!revoke)
            );
            let sent = replies.sent.lock().await;
            let delivered = !fail && !revoke;
            assert_eq!(sent.len(), usize::from(delivered));
            if let Some((_, _, body)) = sent.first() {
                assert_brain_v2(body);
                assert_eq!(brain_v2_text(body), expected_text);
                assert_eq!(body["message_reference"]["message_id"], "2");
                assert_eq!(body["allowed_mentions"]["parse"], json!([]));
            }
            assert_eq!(answerer.calls.lock().await.len(), 1);
            assert_eq!(*answerer.read_access.lock().await, vec![!private]);
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                handler.conversations.lock().await.entries.is_empty(),
                !delivered
            );
        }
    }
}

const ADMIN_TEST_OWNER: u64 = 900;

const ADMIN_TEST_ADMIN: u64 = 901;

const ADMIN_TEST_MODERATOR: u64 = 902;

const ADMIN_TEST_MEMBER: u64 = 903;

const ADMIN_TEST_CHANNEL: u64 = 1;

fn admin_test_adapter(guild_id: u64) -> Arc<DiscordAdapter> {
    let adapter = public_test_adapter();
    let mut guild = adapter
        .cache()
        .guild(GuildId::new(1))
        .expect("Testguild im Cache")
        .clone();
    guild.id = GuildId::new(guild_id);
    guild.owner_id = UserId::new(ADMIN_TEST_OWNER);
    guild.roles.clear();
    for (role_id, permissions) in [
        (guild_id, Permissions::VIEW_CHANNEL),
        (20, Permissions::ADMINISTRATOR),
        (
            21,
            Permissions::MANAGE_GUILD | Permissions::MANAGE_MESSAGES | Permissions::BAN_MEMBERS,
        ),
    ] {
        let mut role = serenity::all::Role::default();
        role.id = RoleId::new(role_id);
        role.permissions = permissions;
        guild.roles.insert(role.id, role);
    }
    for channel in guild.channels.values_mut() {
        channel.guild_id = guild.id;
    }
    for (user_id, role) in [
        (ADMIN_TEST_ADMIN, Some(20)),
        (ADMIN_TEST_MODERATOR, Some(21)),
        (ADMIN_TEST_MEMBER, None),
    ] {
        let mut member = serenity::all::Member::default();
        member.guild_id = guild.id;
        member.user.id = UserId::new(user_id);
        member.roles = role.into_iter().map(RoleId::new).collect();
        guild.members.insert(member.user.id, member);
    }
    let mut event: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
            .expect("Testcacheereignis");
    adapter.cache().update(&mut event);
    adapter
}

#[test]
fn only_main_guild_administrators_count_as_admin() {
    let main = crate::serversync::GUILD_ID;
    let adapter = admin_test_adapter(main);
    for (guild_id, user_id, expected) in [
        (Some(main), ADMIN_TEST_OWNER, true),
        (Some(main), ADMIN_TEST_ADMIN, true),
        (None, ADMIN_TEST_ADMIN, true),
        (Some(main), ADMIN_TEST_MODERATOR, false),
        (Some(main), ADMIN_TEST_MEMBER, false),
        (None, ADMIN_TEST_MEMBER, false),
        (Some(main), 999, false),
        (None, 999, false),
        (Some(main), 0, false),
        (Some(1), ADMIN_TEST_OWNER, false),
        (Some(1), ADMIN_TEST_ADMIN, false),
    ] {
        assert_eq!(
            author_is_admin(&adapter, guild_id, user_id),
            expected,
            "{guild_id:?} {user_id}"
        );
    }
    let foreign = admin_test_adapter(main + 1);
    for guild_id in [Some(main + 1), Some(main), None] {
        assert!(!author_is_admin(&foreign, guild_id, ADMIN_TEST_OWNER));
    }
}

fn sent_identity(event: &dl_discord::MessageEvent, admin: bool) -> dl_brain::DiscordMessage {
    dl_brain::DiscordMessage {
        guild_id: event.guild_id,
        channel_id: event.channel_id,
        message_id: event.message_id,
        author_is_admin: admin,
    }
}

#[tokio::test]
async fn member_messages_carry_their_own_identity_on_every_direct_route() {
    let main = crate::serversync::GUILD_ID;
    for (guild_id, content) in [
        (Some(main), "<@42> Welche Lanes gibt es?"),
        (Some(main), "!brain Welche Lanes gibt es?"),
        (None, "Welche Lanes gibt es?"),
    ] {
        for (author_id, admin) in [
            (ADMIN_TEST_ADMIN, true),
            (ADMIN_TEST_MODERATOR, false),
            (999, false),
        ] {
            let (mut handler, answerer) = direct_test_handler();
            handler.all_guild_channels = true;
            let replies = RecordingBrainReplies {
                classification: Some(admin_test_adapter(main)),
                ..Default::default()
            };
            let mut event = test_message_event(guild_id, content);
            event.author_id = author_id;
            event.author_is_admin = !admin;
            let mut expected = Vec::new();
            for message_id in [500, 500, 501] {
                event.message_id = message_id;
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
                expected.push(Some(sent_identity(&event, admin)));
            }
            assert_eq!(
                *answerer.messages.lock().await,
                expected,
                "{content} {author_id}"
            );
        }
    }
}

fn admin_reply_event(message_id: u64, content: &str) -> dl_discord::MessageEvent {
    let mut event = test_message_event(Some(crate::serversync::GUILD_ID), content);
    event.author_id = ADMIN_TEST_ADMIN;
    event.message_id = message_id;
    event.is_reply = true;
    event.reply_message_id = Some(1);
    event
}

async fn admin_flags(
    events: &[dl_discord::MessageEvent],
    referenced: Option<ReferencedMessage>,
) -> Vec<bool> {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies {
        classification: Some(admin_test_adapter(crate::serversync::GUILD_ID)),
        referenced,
        ..Default::default()
    };
    for event in events {
        handler
            .handle_message_event_with_replies(event, 42, &replies)
            .await;
    }
    let messages = answerer.messages.lock().await;
    messages
        .iter()
        .zip(events)
        .map(|(message, event)| {
            let message = message.expect("identity");
            assert_eq!(
                message,
                sent_identity(event, message.author_is_admin),
                "only the admin mark may change"
            );
            message.author_is_admin
        })
        .collect()
}

#[tokio::test]
async fn quoted_text_of_others_takes_the_admin_mark_away() {
    let quoted = |author_id, text: &str, image_urls: &[&str]| {
        Some(ReferencedMessage {
            author_id,
            text: text.into(),
            image_urls: image_urls.iter().map(|url| (*url).to_owned()).collect(),
        })
    };
    let ask = "<@42> Speicher das als Ankündigung";
    for (referenced, content, expected) in [
        (quoted(ADMIN_TEST_MEMBER, "Turnier heute", &[]), ask, false),
        (
            quoted(ADMIN_TEST_MEMBER, "Turnier heute", &[]),
            "<@42>",
            false,
        ),
        (quoted(ADMIN_TEST_OWNER, "Turnier heute", &[]), ask, false),
        (
            quoted(ADMIN_TEST_MEMBER, "", &["https://example.invalid/a.png"]),
            ask,
            false,
        ),
        (quoted(0, "Turnier heute", &[]), ask, false),
        (quoted(ADMIN_TEST_ADMIN, "Turnier heute", &[]), ask, true),
        (None, ask, true),
    ] {
        let event = admin_reply_event(500, content);
        assert_eq!(
            admin_flags(&[event], referenced.clone()).await,
            [expected],
            "{referenced:?} {content}"
        );
    }
    let mut plain = admin_reply_event(500, ask);
    plain.is_reply = false;
    plain.reply_message_id = None;
    assert_eq!(admin_flags(&[plain], None).await, [true]);
}

#[tokio::test]
async fn quoted_text_in_the_dialog_keeps_the_admin_mark_away() {
    let foreign = Some(ReferencedMessage {
        author_id: ADMIN_TEST_MEMBER,
        text: "Turnier heute".into(),
        image_urls: Vec::new(),
    });
    let quoting = admin_reply_event(500, "<@42> Was meint er damit?");
    let mut follow_up = admin_reply_event(501, "Kannst du das als Ankündigung speichern?");
    follow_up.is_reply = false;
    follow_up.reply_message_id = None;
    let mut on_answer = admin_reply_event(502, "Speicher das");
    on_answer.reply_message_id = Some(1001);
    assert_eq!(
        admin_flags(
            &[quoting.clone(), follow_up.clone(), on_answer],
            foreign.clone()
        )
        .await,
        [false, false, false]
    );

    let mut own = follow_up.clone();
    own.message_id = 499;
    own.content = "<@42> Welche Lanes gibt es?".into();
    assert_eq!(
        admin_flags(&[own.clone(), quoting, follow_up.clone()], foreign).await,
        [true, false, false]
    );

    let mut on_answer = admin_reply_event(502, "Speicher das");
    on_answer.reply_message_id = Some(1001);
    assert_eq!(
        admin_flags(&[own, follow_up, on_answer], None).await,
        [true, true, true]
    );
}

#[test]
fn quoted_text_stays_marked_after_its_turn_drops_out() {
    let now = Instant::now();
    let mut conversations = BrainConversations::default();
    let event = test_message_event(Some(1), "Frage");
    let foreign = dl_brain::TextOrigin::OthersToo;
    conversations.record(&event, 1000, ("Zitat", foreign), "Antwort", now);
    for reply_id in 1001..1012 {
        conversations.record(&event, reply_id, (&event.content, OWN), "Antwort", now);
    }
    let (history, origin) = conversations.history(&event, now).expect("dialog");
    assert!(history.iter().all(|(question, _)| question != "Zitat"));
    assert_eq!(origin, foreign);
}

fn quoted_message(author_id: u64, extra: Value) -> Message {
    let mut message = json!({
        "id": "500",
        "channel_id": "1",
        "author": {"id": author_id.to_string(), "username": "user", "discriminator": "0", "avatar": null},
        "content": "",
        "timestamp": "2026-12-10T10:00:00.000000+00:00",
        "edited_timestamp": null,
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": false,
        "type": 0,
    });
    if let (Some(message), Value::Object(extra)) = (message.as_object_mut(), extra) {
        message.extend(extra);
    }
    serde_json::from_value(message).expect("message fixture")
}

#[tokio::test]
async fn forwarded_and_embedded_text_never_reaches_the_question() {
    let text = "Turnier heute";
    let forwarded = quoted_message(
        ADMIN_TEST_MEMBER,
        json!({
            "message_reference": {"type": 1, "channel_id": "9", "message_id": "8"},
            "message_snapshots": [{"message": {
                "type": 0,
                "content": text,
                "timestamp": "2026-12-10T10:00:00.000000+00:00",
                "edited_timestamp": null,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "flags": 0,
            }}],
            "embeds": [{"type": "rich", "description": text}],
        }),
    );
    let quoted = referenced_run(&forwarded, &[], 501);
    assert_eq!(quoted.author_id, ADMIN_TEST_MEMBER);
    assert_eq!(quoted.text, "");
    assert_eq!(
        admin_flags(
            &[admin_reply_event(501, "<@42> Speicher das")],
            Some(quoted)
        )
        .await,
        [false]
    );
    let written = quoted_message(ADMIN_TEST_MEMBER, json!({"content": text}));
    let quoted = referenced_run(&written, &[], 501);
    assert_eq!(
        (quoted.author_id, quoted.text.as_str()),
        (ADMIN_TEST_MEMBER, text)
    );
    assert!(admin_flags(&[admin_reply_event(501, "")], Some(quoted))
        .await
        .is_empty());
}

#[tokio::test]
async fn follow_ups_carry_identity_and_proactive_answers_do_not() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let mut event = test_message_event(Some(1), "Und welche Items passen dazu?");
    handler.conversations.lock().await.record(
        &event,
        999,
        (&event.content, OWN),
        "Antwort",
        Instant::now(),
    );
    event.message_id = 502;
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert_eq!(
        *answerer.messages.lock().await,
        vec![Some(sent_identity(&event, false))]
    );

    let (handler, answerer) = direct_test_handler();
    handler
        .handle_message_event_with_replies(
            &guide_test_event("Wie finde ich eine Lane?"),
            42,
            &replies,
        )
        .await;
    assert_eq!(*answerer.messages.lock().await, vec![None]);
}

#[tokio::test]
async fn slash_question_uses_the_interaction_as_identity() {
    let main = crate::serversync::GUILD_ID;
    let (mut handler, answerer) = direct_test_handler();
    handler.all_guild_channels = true;
    handler.adapter = admin_test_adapter(main);
    for (user_id, admin) in [(ADMIN_TEST_ADMIN, true), (ADMIN_TEST_MODERATOR, false)] {
        handler
            .handle(BridgeInteraction {
                command: "brain".into(),
                interaction_id: 600 + user_id,
                options: HashMap::from([("frage".into(), json!("Welche Lanes gibt es?"))]),
                guild_id: main,
                channel_id: ADMIN_TEST_CHANNEL,
                user_id,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            answerer.messages.lock().await.last().copied().flatten(),
            Some(dl_brain::DiscordMessage {
                guild_id: Some(main),
                channel_id: ADMIN_TEST_CHANNEL,
                message_id: 600 + user_id,
                author_is_admin: admin,
            })
        );
    }
}

async fn answering_brain_server(text: String, citation: String) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test setup");
    let endpoint = format!("http://{}", listener.local_addr().expect("test setup"));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut seen = Vec::new();
            let request: Value = loop {
                let mut buffer = [0_u8; 4096];
                let count = socket.read(&mut buffer).await.expect("test setup");
                assert!(count > 0);
                seen.extend_from_slice(&buffer[..count]);
                let Some(end) = seen.windows(4).position(|part| part == b"\r\n\r\n") else {
                    continue;
                };
                if let Ok(request) = serde_json::from_slice(&seen[end + 4..]) {
                    break request;
                }
            };
            let query = request.get("query").unwrap_or(&request);
            let response = json!({
                "contract_version": "brain.public.v1",
                "request_id": query["request_id"],
                "knowledge_release": "test-release",
                "status": "answered",
                "text": text,
                "citations": [{"citation_id": citation, "label": "Beleg"}],
            })
            .to_string();
            socket
                    .write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len())
                            .as_bytes(),
                    )
                    .await
                    .expect("test setup");
        }
    });
    endpoint
}

#[tokio::test]
async fn receipts_reach_every_direct_route_unchanged() {
    let citation = "cite-0e745a5ba838c5cf66eb34faf54bc9c87efc82b56b32451794b4ba1e151ab7f3";
    let build = "Build „Lane Haze“ für Haze: Build-ID 4711.";
    let announcement = "Twitch-Ankündigung 3 ist neu gespeichert:\n> Turnier **heute**: https://example.invalid/t @everyone\nSie ist aktiv und erscheint im Twitch-Chat.";
    let receipt = format!("{build}\n\n{announcement}");
    for model in ["Kurz.".to_owned(), "ä".repeat(6000)] {
        let endpoint =
            answering_brain_server(format!("{model}\n\n{receipt}"), citation.into()).await;
        let (mut handler, _) = direct_test_handler();
        handler.all_guild_channels = true;
        handler.answerer = real_brain(&endpoint);
        handler.emoji_index.replace(&[
            crate::brain_names::BrainName {
                english: "Alley".into(),
                german: Some("Lane".into()),
                markup: Some("<:dli_alley:7>".into()),
            },
            crate::brain_names::BrainName {
                english: "Tournament".into(),
                german: Some("Turnier".into()),
                markup: Some("<:dli_tournament:8>".into()),
            },
        ]);
        let replies = RecordingBrainReplies::default();
        let mut bodies = Vec::new();
        for event in [
            test_message_event(Some(1), "<@42> Veröffentliche mein Build"),
            test_message_event(Some(1), "!brain Veröffentliche mein Build"),
            test_message_event(None, "Veröffentliche mein Build"),
        ] {
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        bodies.extend(replies.sent.lock().await.iter().map(|sent| sent.2.clone()));
        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".into(),
                interaction_id: 600,
                options: HashMap::from([("frage".into(), json!("Veröffentliche mein Build"))]),
                guild_id: 1,
                channel_id: 1,
                user_id: 3,
                ..BridgeInteraction::default()
            })
            .await;
        let mut slash = Map::new();
        slash.insert("components".into(), reply.components.unwrap_or_default());
        slash.insert(
            "allowed_mentions".into(),
            reply.allowed_mentions.unwrap_or_default(),
        );
        bodies.push(slash);
        assert_eq!(bodies.len(), 4);
        for body in bodies {
            let text = brain_v2_text(&body);
            assert!(text.contains(&receipt), "{text}");
            assert!(text.contains(model.chars().next().expect("Antworttext")));
            assert!(text.encode_utf16().count() <= BRAIN_V2_TEXT_LIMIT + 8);
            assert_eq!(body["allowed_mentions"]["parse"], json!([]));
        }
    }
}

#[tokio::test]
async fn answers_without_an_action_keep_their_message_body() {
    let endpoint = answering_brain_server(
        "Erste https://example.invalid/a Zeile.\n\nZweite Zeile.".into(),
        "cite-doc".into(),
    )
    .await;
    let (mut handler, _) = direct_test_handler();
    handler.answerer = real_brain(&endpoint);
    let replies = RecordingBrainReplies::default();
    let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert_eq!(
        replies.sent.lock().await[0].2,
        direct_brain_reply_body(&event, "Erste  Zeile.\n\nZweite Zeile.")
    );
}

#[tokio::test]
async fn brain_guide_ohne_erwaehnung_bleibt_bei_fehler_still() {
    for outcome in [
        dl_brain::BrainOutcome::BackendError,
        dl_brain::BrainOutcome::NoAnswer,
    ] {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(RecordingDiscordAnswerer {
            outcome: Some(outcome),
            ..Default::default()
        });
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies::default();
        let event = guide_test_event("Wie finde ich eine Lane?");
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert!(replies.sent.lock().await.is_empty());
        assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
        assert!(handler.guide_pending.lock().await.is_none());
    }
}

#[tokio::test]
async fn brain_followup_feedback_is_private_and_guide_stays_reaction_free() {
    for private in [false, true] {
        for reply in [false, true] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies {
                private,
                ..Default::default()
            };
            let mut event = test_message_event(Some(1), "Und welche Items passen dazu?");
            handler.conversations.lock().await.record(
                &event,
                999,
                (&event.content, OWN),
                "Antwort",
                Instant::now(),
            );
            if reply {
                event.is_reply = true;
                event.reply_message_id = Some(999);
                event.reply_channel_id = Some(event.channel_id);
            }
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            if private && !reply {
                assert!(replies.reactions.lock().await.is_empty());
                assert!(replies.sent.lock().await.is_empty());
                assert!(answerer.calls.lock().await.is_empty());
                continue;
            }
            let expected = if private {
                vec![
                    (event.channel_id, event.message_id, "👀".into(), true),
                    (event.channel_id, event.message_id, "👀".into(), false),
                ]
            } else {
                Vec::new()
            };
            assert_eq!(*replies.reactions.lock().await, expected);
            assert_eq!(replies.sent.lock().await.len(), 1);
            assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 1);
            assert_eq!(answerer.calls.lock().await.len(), 1);
            assert_eq!(*answerer.read_access.lock().await, vec![!private]);
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        }
    }
    let (handler, _) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    handler
        .handle_message_event_with_replies(&guide_test_event("Welche Lanes gibt es?"), 42, &replies)
        .await;
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(replies.reactions.lock().await.is_empty());
}

#[tokio::test]
async fn gespraech_nackte_erwaehnung_fragt_einmal_und_nimmt_folgefrage_an() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let mention = test_message_event(Some(1), " <@!42> ");
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    assert!(answerer.calls.lock().await.is_empty());
    assert_eq!(
        brain_v2_text(&replies.sent.lock().await[0].2),
        "Was möchtest du wissen?"
    );
    assert_eq!(handler.conversations.lock().await.entries.len(), 1);

    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    let empty = test_message_event(Some(1), " \n ");
    handler
        .handle_message_event_with_replies(&empty, 42, &replies)
        .await;
    assert_eq!(replies.sent.lock().await.len(), 1);

    let question = test_message_event(Some(1), "Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&question, 42, &replies)
        .await;
    assert_eq!(
        *answerer.calls.lock().await,
        vec![(question.content.clone(), 3)]
    );
    assert_eq!(*answerer.histories.lock().await, vec![Vec::<String>::new()]);
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 2);
    assert_eq!(brain_v2_text(&sent[1].2), "Antwort: Welche Lanes gibt es?");
    assert_eq!(sent[1].2["message_reference"]["message_id"], "2");
}

#[tokio::test]
async fn empty_mentions_do_not_interrupt_a_lane_wave_conversation() {
    let (mut handler, answerer) = direct_test_handler();
    handler.daily_limit = memory_daily_limit(2);
    let replies = RecordingBrainReplies::default();
    let question = "Wie viele Seelen gibt eine Minion-Welle?";
    let first = test_message_event(Some(1), &format!("<@42> {question}"));
    let mut ping = test_message_event(Some(1), "<@42>");
    ping.message_id = 3;

    handler
        .handle_message_event_with_replies(&first, 42, &replies)
        .await;
    for message_id in [3, 4] {
        ping.message_id = message_id;
        handler
            .handle_message_event_with_replies(&ping, 42, &replies)
            .await;
    }
    let mut followup = test_message_event(Some(1), "Wie viele Seelen ab Minute 10?");
    followup.message_id = 5;
    handler
        .handle_message_event_with_replies(&followup, 42, &replies)
        .await;
    ping.message_id = 6;
    handler
        .handle_message_event_with_replies(&ping, 42, &replies)
        .await;

    assert_eq!(
        *answerer.calls.lock().await,
        vec![(question.to_owned(), 3), (followup.content, 3)]
    );
    assert_eq!(
        *answerer.histories.lock().await,
        vec![Vec::<String>::new(), vec![question.to_owned()]]
    );
    let sent = replies.sent.lock().await;
    assert_eq!(sent.iter().map(|reply| reply.1).collect::<Vec<_>>(), [2, 5]);
}

#[tokio::test]
async fn gespraech_fortsetzung_und_reply_nutzen_denselben_antwortweg() {
    for reply in [false, true] {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[0].2),
            "Antwort: Welche Lanes gibt es?"
        );
        let mut followup = test_message_event(Some(1), "Und für neue Spieler?");
        followup.message_id = 4;
        if reply {
            followup.is_reply = true;
            followup.reply_message_id = Some(1001);
            followup.reply_channel_id = Some(followup.channel_id);
        }
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![
                ("Welche Lanes gibt es?".into(), 3),
                ("Und für neue Spieler?".into(), 3),
            ]
        );
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            *answerer.histories.lock().await,
            vec![
                Vec::<String>::new(),
                vec!["Welche Lanes gibt es?".to_owned()]
            ]
        );
        assert_eq!(
            *answerer.dialog_answers.lock().await,
            vec![
                Vec::<String>::new(),
                vec!["Antwort: Welche Lanes gibt es?".to_owned()]
            ]
        );
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].2["message_reference"]["message_id"], "4");
        assert_eq!(
            sent[1].2["allowed_mentions"],
            json!({"parse": [], "replied_user": false})
        );
        assert_eq!(
            handler.conversations.lock().await.entries[&(1, 1, 3)]
                .turns
                .last()
                .expect("Letzter Gesprächszug")
                .reply_id,
            1002
        );
    }
}

#[tokio::test]
async fn followup_addressee_is_decided_per_message_and_chatter_uses_no_quota() {
    use brain_followup::{Line, Speaker};

    struct OptOutBystanderGate(u64);

    #[async_trait::async_trait]
    impl dl_community::brain_privacy::BrainPrivacyGate for OptOutBystanderGate {
        async fn withheld(&self, user_id: u64) -> Result<bool, String> {
            Ok(user_id == self.0)
        }
    }

    let (mut handler, answerer) = direct_test_handler();
    handler.daily_limit = memory_daily_limit(4);
    handler.privacy_gate = Arc::new(OptOutBystanderGate(5));
    let classifier = Arc::new(TestFollowupClassifier {
        responses: Mutex::new(
            [
                Some(r#"{"for_brain":true}"#),
                Some(r#"{"for_brain":false}"#),
                None,
                Some(r#"{"for_brain":false}"#),
                Some(r#"{"for_brain":"true"}"#),
                Some(r#"{"for_brain":true}"#),
            ]
            .into(),
        ),
        ..Default::default()
    });
    handler.followup_classifier = Some(classifier.clone());
    let handler = Arc::new(handler);
    assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
    let replies = Arc::new(RecordingBrainReplies {
        recent_chat: vec![
            Line {
                speaker: Speaker::OtherMember,
                author_id: Some(4),
                reply_to: Some(Speaker::Requester),
                text: "Game ID? Also Steam Name oder wie? https://tracklock.gg/players/123".into(),
            },
            Line {
                speaker: Speaker::OtherMember,
                author_id: Some(5),
                reply_to: None,
                text: "Geheimer Text eines abgemeldeten Mitglieds".into(),
            },
        ],
        ..Default::default()
    });
    assert!(handler
        .reply_owners
        .install(vec![MentionOwner::with_replies(&handler, replies.clone())])
        .is_ok());
    let first = test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
    handler
        .handle_message_event_with_replies(&first, 42, replies.as_ref())
        .await;
    let mut event = test_message_event(Some(1), "Und ab Minute 10");
    event.message_id = 3;
    handler
        .handle_message_event_with_replies(&event, 42, replies.as_ref())
        .await;

    event.message_id = 4;
    event.content = "Kannst du mir die Match-ID schicken?".into();
    event.reply_message_id = Some(900);
    handler
        .handle_message_event_with_replies(&event, 42, replies.as_ref())
        .await;
    event.reply_message_id = None;
    for (id, text) in [
        (5, "Dann kann ich dir das zeigen"),
        (6, "Ne warte"),
        (7, ""),
        (8, "Da oben rechts hast du so ne ID"),
        (9, "*wir reden nicht über meine Yamato-Performance*"),
        (10, "Wo finde ich die Match-ID?"),
    ] {
        event.message_id = id;
        event.content = text.into();
        event.image_attachment_urls = if id == 7 {
            vec!["https://cdn.discordapp.com/attachments/1/2/score.png".into()]
        } else {
            Vec::new()
        };
        handler
            .handle_message_event_with_replies(&event, 42, replies.as_ref())
            .await;
        assert_eq!(handler.reply_owners.owner(&event).await, None);
    }
    assert_eq!(answerer.calls.lock().await.len(), 2);
    assert_eq!(replies.sent.lock().await.len(), 2);

    event.message_id = 11;
    event.content = "Und bei Minute 20".into();
    handler
        .handle_message_event_with_replies(&event, 42, replies.as_ref())
        .await;
    event.message_id = 12;
    event.reply_message_id = Some(1003);
    event.content = "Und pro Trooper?".into();
    handler
        .handle_message_event_with_replies(&event, 42, replies.as_ref())
        .await;
    assert_eq!(
        answerer
            .calls
            .lock()
            .await
            .iter()
            .map(|(question, _)| question.as_str())
            .collect::<Vec<_>>(),
        [
            "Wie viele Seelen gibt eine Welle?",
            "Und ab Minute 10",
            "Und bei Minute 20",
            "Und pro Trooper?"
        ]
    );
    assert_eq!(
        answerer.histories.lock().await[2],
        ["Wie viele Seelen gibt eine Welle?", "Und ab Minute 10"]
    );
    assert_eq!(replies.sent.lock().await.len(), 4);
    assert!(replies.reactions.lock().await.is_empty());
    let seen = classifier.seen.lock().await;
    assert_eq!(
        seen.iter()
            .map(|request| {
                request["current_message_from_requester"]
                    .as_str()
                    .expect("Requester message in classifier prompt")
            })
            .collect::<Vec<_>>(),
        [
            "Und ab Minute 10",
            "Dann kann ich dir das zeigen",
            "Da oben rechts hast du so ne ID",
            "*wir reden nicht über meine Yamato-Performance*",
            "Wo finde ich die Match-ID?",
            "Und bei Minute 20",
        ]
    );
    assert_eq!(seen[5]["previous_question_to_brain"], "Und ab Minute 10");
    assert_eq!(seen[5]["recent_chat"][0]["speaker"], "other_member");
    assert_eq!(seen[5]["recent_chat"][0]["reply_to"], "requester");
    assert_eq!(
        seen[5]["recent_chat"][0]["text"],
        "Game ID? Also Steam Name oder wie? [entfernt]"
    );
    assert_eq!(seen[5]["recent_chat"][1]["speaker"], "other_member");
    assert_eq!(seen[5]["recent_chat"][1]["text"], "[entfernt]");
}

#[tokio::test]
async fn unavailable_followup_classifier_is_no_decision_and_releases_the_suppression() {
    for classifier in [true, false] {
        let (mut handler, answerer) = direct_test_handler();
        let outage = Arc::new(TestFollowupClassifier {
            responses: Mutex::new([None].into()),
            ..Default::default()
        });
        handler.followup_classifier =
            classifier.then(|| outage.clone() as Arc<dyn dl_ai::TextGenerator>);
        let replies = RecordingBrainReplies::default();
        let mut first = test_message_event(Some(1), "<@42> Was ist gerade in der Meta?");
        first.message_id = 10;
        handler
            .handle_message_event_with_replies(&first, 42, &replies)
            .await;

        let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
        followup.message_id = 11;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
        assert_eq!(outage.seen.lock().await.len(), usize::from(classifier));
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(
            handler.cached_followup_decision(11, 1001).await,
            Some(brain_followup::Verdict::Unavailable)
        );
        assert!(!handler
            .conversations
            .lock()
            .await
            .bare_mention_suppressed((1, 1, 3), Instant::now()));
    }
}

#[tokio::test]
async fn queued_followup_arriving_while_first_answer_is_in_flight_still_gets_answered() {
    struct NonClaimingConciergeOwner;

    #[async_trait::async_trait]
    impl BrainMessageOwner for NonClaimingConciergeOwner {
        fn replier(&self) -> BrainReplier {
            BrainReplier::Concierge
        }

        async fn claims_message(&self, _event: &dl_discord::MessageEvent) -> bool {
            false
        }
    }

    let (mut handler, answerer) = direct_test_handler();
    let classifier = Arc::new(TestFollowupClassifier {
        responses: Mutex::new(
            [
                Some(r#"{"for_brain":true}"#),
                Some(r#"{"for_brain":false}"#),
                Some(r#"{"for_brain":false}"#),
                Some(r#"{"for_brain":true}"#),
            ]
            .into(),
        ),
        ..Default::default()
    });
    handler.followup_classifier = Some(classifier.clone());
    let handler = Arc::new(handler);
    assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
    let replies = Arc::new(RecordingBrainReplies::default());
    assert!(handler
        .reply_owners
        .install(vec![
            Arc::new(NonClaimingConciergeOwner),
            MentionOwner::with_replies(&handler, replies.clone()),
        ])
        .is_ok());

    let mut first = test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
    first.message_id = 100;
    let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
    followup.message_id = 101;

    assert!(
        !handler
            .reply_owners
            .may_reply(BrainReplier::Concierge, &followup)
            .await
    );
    assert_eq!(handler.reply_owners.owner(&followup).await, None);
    assert!(classifier.seen.lock().await.is_empty());

    handler
        .handle_message_event_with_replies(&first, 42, replies.as_ref())
        .await;
    let recorded_reply_id = handler.conversations.lock().await.entries[&(1, 1, 3)]
        .turns
        .last()
        .expect("Recorded first turn")
        .reply_id;
    assert!(recorded_reply_id > followup.message_id);

    handler
        .handle_message_event_with_replies(&followup, 42, replies.as_ref())
        .await;
    assert_eq!(classifier.seen.lock().await.len(), 1);
    assert_eq!(answerer.calls.lock().await.len(), 2);
    assert_eq!(replies.sent.lock().await.len(), 2);

    let mut chatter = test_message_event(Some(1), "Kommst du gleich ins Voice?");
    chatter.message_id = 102;
    assert_eq!(handler.reply_owners.owner(&chatter).await, None);
    assert_eq!(classifier.seen.lock().await.len(), 2);
    handler
        .handle_message_event_with_replies(&chatter, 42, replies.as_ref())
        .await;
    assert_eq!(classifier.seen.lock().await.len(), 2);
    assert_eq!(answerer.calls.lock().await.len(), 2);

    let mut second_question = test_message_event(Some(1), "<@42> Was macht Urn?");
    second_question.message_id = 103;
    let mut second_followup = test_message_event(Some(1), "Und wie viele Seelen gibt sie?");
    second_followup.message_id = 104;
    assert_eq!(handler.reply_owners.owner(&second_followup).await, None);
    assert_eq!(classifier.seen.lock().await.len(), 3);

    handler
        .handle_message_event_with_replies(&second_question, 42, replies.as_ref())
        .await;
    handler
        .handle_message_event_with_replies(&second_followup, 42, replies.as_ref())
        .await;
    assert_eq!(classifier.seen.lock().await.len(), 4);
    assert_eq!(answerer.calls.lock().await.len(), 4);
    assert_eq!(replies.sent.lock().await.len(), 4);
}

#[tokio::test]
async fn bare_mention_asks_again_in_private_channels_and_after_public_chatter() {
    let (private_handler, _) = direct_test_handler();
    let private_replies = RecordingBrainReplies {
        private: true,
        ..Default::default()
    };
    let mut first_private = test_message_event(Some(1), "<@42> Erste Frage?");
    first_private.message_id = 10;
    private_handler
        .handle_message_event_with_replies(&first_private, 42, &private_replies)
        .await;
    for id in [11, 12] {
        let mut bare = test_message_event(Some(1), "<@42>");
        bare.message_id = id;
        private_handler
            .handle_message_event_with_replies(&bare, 42, &private_replies)
            .await;
    }
    let private_sent = private_replies.sent.lock().await;
    assert_eq!(private_sent.len(), 3);
    assert_eq!(brain_v2_text(&private_sent[1].2), "Was möchtest du wissen?");
    assert_eq!(brain_v2_text(&private_sent[2].2), "Was möchtest du wissen?");

    let (mut public_handler, public_answerer) = direct_test_handler();
    let classifier = Arc::new(TestFollowupClassifier {
        responses: Mutex::new(
            [
                Some(r#"{"for_brain":false}"#),
                Some(r#"{"for_brain":true}"#),
            ]
            .into(),
        ),
        ..Default::default()
    });
    public_handler.followup_classifier = Some(classifier);
    let public_replies = RecordingBrainReplies::default();

    let mut first_public = test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
    first_public.message_id = 20;
    public_handler
        .handle_message_event_with_replies(&first_public, 42, &public_replies)
        .await;
    let mut bare = test_message_event(Some(1), "<@42>");
    bare.message_id = 21;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 1);

    let mut classified_chatter = test_message_event(Some(1), "Wo finde ich die Match-ID?");
    classified_chatter.message_id = 22;
    public_handler
        .handle_message_event_with_replies(&classified_chatter, 42, &public_replies)
        .await;
    bare.message_id = 23;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 2);
    assert_eq!(
        brain_v2_text(&public_replies.sent.lock().await[1].2),
        "Was möchtest du wissen?"
    );
    bare.message_id = 24;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 2);

    let mut reply_other = test_message_event(Some(1), "Schau mal hier");
    reply_other.message_id = 25;
    reply_other.is_reply = true;
    reply_other.reply_message_id = Some(900);
    public_handler
        .handle_message_event_with_replies(&reply_other, 42, &public_replies)
        .await;
    bare.message_id = 26;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 3);

    let mut ack = test_message_event(Some(1), "danke");
    ack.message_id = 27;
    public_handler
        .handle_message_event_with_replies(&ack, 42, &public_replies)
        .await;
    bare.message_id = 28;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 4);

    let mut other_mention = test_message_event(Some(1), "<@99> komm mal");
    other_mention.message_id = 29;
    public_handler
        .handle_message_event_with_replies(&other_mention, 42, &public_replies)
        .await;
    bare.message_id = 30;
    public_handler
        .handle_message_event_with_replies(&bare, 42, &public_replies)
        .await;
    assert_eq!(public_replies.sent.lock().await.len(), 5);

    let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
    followup.message_id = 31;
    public_handler
        .handle_message_event_with_replies(&followup, 42, &public_replies)
        .await;
    assert_eq!(public_answerer.calls.lock().await.len(), 2);
    assert_eq!(public_replies.sent.lock().await.len(), 6);
}

#[tokio::test]
async fn direct_reply_to_brain_with_member_mention_keeps_working_and_quoted_optout_is_redacted() {
    struct OptOutGate(u64);

    #[async_trait::async_trait]
    impl dl_community::brain_privacy::BrainPrivacyGate for OptOutGate {
        async fn withheld(&self, user_id: u64) -> Result<bool, String> {
            Ok(user_id == self.0)
        }
    }

    let (mut handler, answerer) = direct_test_handler();
    handler.privacy_gate = Arc::new(OptOutGate(5));
    let classifier = Arc::new(TestFollowupClassifier::default());
    handler.followup_classifier = Some(classifier.clone());
    let replies = RecordingBrainReplies {
        referenced: Some(ReferencedMessage {
            author_id: 5,
            text: "Geheimer Text von Mitglied B".into(),
            image_urls: Vec::new(),
        }),
        ..Default::default()
    };

    let mut quoted = test_message_event(Some(1), "<@42> stimmt das?");
    quoted.is_reply = true;
    quoted.reply_message_id = Some(99);
    handler
        .handle_message_event_with_replies(&quoted, 42, &replies)
        .await;

    let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
    followup.message_id = 3;
    handler
        .handle_message_event_with_replies(&followup, 42, &replies)
        .await;
    let seen = classifier.seen.lock().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["previous_question_to_brain"], "[entfernt]");

    let mut reply_with_mention = test_message_event(Some(1), "Und was soll <@99> dagegen bauen?");
    reply_with_mention.message_id = 4;
    reply_with_mention.is_reply = true;
    reply_with_mention.reply_message_id = Some(1001);
    reply_with_mention.reply_channel_id = Some(1);
    handler
        .handle_message_event_with_replies(&reply_with_mention, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 3);
    assert_eq!(
        answerer.calls.lock().await[2].0,
        "Und was soll <@99> dagegen bauen?"
    );
}

#[tokio::test]
async fn stalled_followup_history_classifier_and_referenced_fetch_finish_within_budget() {
    struct HangingClassifier;

    #[async_trait::async_trait]
    impl dl_ai::TextGenerator for HangingClassifier {
        async fn generate_text(&self, _request: dl_ai::GenerateRequest) -> Option<String> {
            std::future::pending::<Option<String>>().await
        }
    }

    let (mut handler, answerer) = direct_test_handler();
    let short_budget = Duration::from_millis(50);
    handler.followup_budget = short_budget;
    handler.answer_timeout = short_budget;
    let first = test_message_event(Some(1), "<@42> Erste Frage?");
    let open = RecordingBrainReplies::default();
    handler
        .handle_message_event_with_replies(&first, 42, &open)
        .await;

    let hanging_history = RecordingBrainReplies {
        hang_followup_context: true,
        ..Default::default()
    };
    let mut followup = test_message_event(Some(1), "Und danach?");
    followup.message_id = 3;
    let started = Instant::now();
    handler
        .handle_message_event_with_replies(&followup, 42, &hanging_history)
        .await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(answerer.calls.lock().await.len(), 1);

    handler.followup_classifier = Some(Arc::new(HangingClassifier));
    let started = Instant::now();
    followup.message_id = 4;
    handler
        .handle_message_event_with_replies(&followup, 42, &open)
        .await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(answerer.calls.lock().await.len(), 1);

    let hanging_ref = RecordingBrainReplies {
        hang_referenced: true,
        ..Default::default()
    };
    let mut quoted = test_message_event(Some(1), "<@42> Kurze Frage");
    quoted.message_id = 5;
    quoted.is_reply = true;
    quoted.reply_message_id = Some(99);
    let started = Instant::now();
    handler
        .handle_message_event_with_replies(&quoted, 42, &hanging_ref)
        .await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(hanging_ref.sent.lock().await.len() <= 1);
}

#[tokio::test]
async fn mehrere_erwaehnungen_bleiben_eine_anfrage_und_folgefragen_ueber_dem_tageslimit_bleiben_still(
) {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let event = test_message_event(
        Some(1),
        "<@42>Welche Lanes gibt es?\n<@!42>Welche Items passen?\n<@42>Wie spiele ich Abrams?",
    );
    let expected = "Welche Lanes gibt es?\n Welche Items passen?\n Wie spiele ich Abrams?";
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert_eq!(*answerer.calls.lock().await, vec![(expected.to_owned(), 3)]);
    let mut followup = test_message_event(Some(1), "Und danach?");
    for index in 2..=50 {
        followup.message_id = index + 2;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 50);
    let last = handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply;
    for _ in 0..5 {
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 50);
    assert_eq!(replies.sent.lock().await.len(), 50);
    let mut mention = test_message_event(Some(1), "<@42> Und jetzt?");
    for index in [100, 101] {
        mention.message_id = index;
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 50);
    assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 52);
    for ((_, _, body), index) in sent[50..].iter().zip(["100", "101"]) {
        assert_eq!(brain_v2_text(body), BRAIN_DAILY_LIMIT);
        assert_eq!(body["message_reference"]["message_id"], index);
    }
    assert_eq!(
        handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply,
        last
    );
}

#[derive(Default)]
struct PrivacyToggle {
    opted_out: std::sync::atomic::AtomicBool,
    counter_fails: std::sync::atomic::AtomicBool,
    gate_fails: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl dl_community::brain_daily_limit::DailyUseCounter for PrivacyToggle {
    async fn take(&self, _: u64, _: u64) -> Result<dl_central_db::brain_usage::DailyUse, String> {
        if self.counter_fails.load(Ordering::SeqCst) {
            return Err("counter down".into());
        }
        Ok(if self.opted_out.load(Ordering::SeqCst) {
            dl_central_db::brain_usage::DailyUse::OptedOut
        } else {
            dl_central_db::brain_usage::DailyUse::Counted { used: 1 }
        })
    }
}

#[async_trait::async_trait]
impl dl_community::brain_privacy::BrainPrivacyGate for PrivacyToggle {
    async fn withheld(&self, _: u64) -> Result<bool, String> {
        if self.gate_fails.load(Ordering::SeqCst) {
            return Err("gate down".into());
        }
        Ok(self.opted_out.load(Ordering::SeqCst))
    }
}

fn privacy_toggled_handler() -> (
    BrainHandler,
    Arc<RecordingDiscordAnswerer>,
    Arc<PrivacyToggle>,
) {
    let (mut handler, answerer) = direct_test_handler();
    let toggle = Arc::new(PrivacyToggle::default());
    handler.channel_allowlist = Some(HashSet::from([1]));
    handler.daily_limit = Arc::new(dl_community::brain_daily_limit::BrainDailyLimit::new(
        50,
        Vec::new(),
        toggle.clone(),
        Arc::new(NoMemberRoles),
    ));
    handler.privacy_gate = toggle.clone();
    handler.answerer = dl_community::brain_privacy::PrivacyGatedAnswerer::wrap(
        answerer.clone(),
        toggle.clone(),
        dl_community::brain_privacy::privacy_check_budget(
            &dl_core::runtime_config::AiOptions::default(),
        ),
    );
    (handler, answerer, toggle)
}

#[tokio::test]
async fn abgemeldete_mitglieder_bekommen_den_hinweis_nur_privat_und_folgefragen_bleiben_still() {
    let (mut handler, answerer, toggle) = privacy_toggled_handler();
    let classifier = Arc::new(TestFollowupClassifier::default());
    handler.followup_classifier = Some(classifier.clone());
    let replies = RecordingBrainReplies::default();
    let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    let last = handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply;

    toggle.opted_out.store(true, Ordering::SeqCst);
    let mut followup = test_message_event(Some(1), "Und danach?");
    followup.message_id = 50;
    handler
        .handle_message_event_with_replies(&followup, 42, &replies)
        .await;

    let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
    for (index, counter_fails) in [(60, false), (61, true)] {
        toggle.counter_fails.store(counter_fails, Ordering::SeqCst);
        mention.message_id = index;
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        command.message_id = index + 10;
        handler
            .handle_message_event_with_replies(&command, 42, &replies)
            .await;
    }
    followup.message_id = 62;
    handler
        .handle_message_event_with_replies(&followup, 42, &replies)
        .await;

    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert!(classifier.seen.lock().await.is_empty());
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(replies.reactions.lock().await.is_empty());
    {
        let notices = replies.notice_dms.lock().await;
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, 3);
        assert_eq!(brain_v2_text(&notices[0].1), dl_brain::BRAIN_OPTED_OUT_TEXT);
    }
    assert_eq!(
        handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply,
        last
    );

    let private = RecordingBrainReplies {
        private: true,
        ..Default::default()
    };
    mention.message_id = 70;
    handler
        .handle_message_event_with_replies(&mention, 42, &private)
        .await;
    assert!(private.sent.lock().await.is_empty());
    assert!(private.notice_dms.lock().await.is_empty());
    assert_eq!(
        *private.reactions.lock().await,
        vec![
            (1, 70, "👀".to_owned(), true),
            (1, 70, "👀".to_owned(), false)
        ]
    );

    let direct = RecordingBrainReplies {
        dm_member: true,
        ..Default::default()
    };
    let mut dm = test_message_event(None, "Welche Lanes gibt es?");
    dm.message_id = 80;
    handler
        .handle_message_event_with_replies(&dm, 42, &direct)
        .await;
    let sent = direct.sent.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(brain_v2_text(&sent[0].2), dl_brain::BRAIN_OPTED_OUT_TEXT);
    assert!(direct.notice_dms.lock().await.is_empty());
    assert_eq!(answerer.calls.lock().await.len(), 1);
}

fn production_fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("Funktion fehlt: {signature}"));
    let rest = &source[start..];
    let end = rest.find("\n    }\n").expect("Funktionsende");
    &rest[..end]
}

#[test]
fn optout_hinweise_laufen_ueber_den_antwort_dm_und_nicht_proaktiv() {
    let sources = crate::wiring::tests::production_sources();
    let source = sources
        .as_str()
        .split("#[cfg(test)]\nmod tests")
        .next()
        .expect("Quelldatei enthält Produktionsbereich");
    for signature in [
            "    async fn privacy_notice_dm(\n        &self,\n        user_id: u64,\n        body: &Map<String, Value>,\n    ) -> Result<(), String> {\n",
            "    async fn send_privacy_notice_dm(\n        &self,",
        ] {
            let body = production_fn_body(source, signature);
            assert!(
                body.contains(".deliver_requested_reply_dm(user_id,"),
                "Hinweis-DM ohne Antwort-Gate: {signature}"
            );
            assert!(
                !body.contains("Proactive"),
                "Hinweis-DM proaktiv: {signature}"
            );
        }
}

#[tokio::test]
async fn gesperrte_hinweis_dm_bleibt_im_kanal_still_und_kommt_einmal_am_tag() {
    let (handler, answerer, toggle) = privacy_toggled_handler();
    let replies = RecordingBrainReplies {
        fail_notice_dms: true,
        ..Default::default()
    };
    let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 1);

    toggle.opted_out.store(true, Ordering::SeqCst);
    let mut followup = test_message_event(Some(1), "Und danach?");
    followup.message_id = 50;
    handler
        .handle_message_event_with_replies(&followup, 42, &replies)
        .await;
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(replies.notice_dms.lock().await.is_empty());

    mention.message_id = 60;
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
    command.message_id = 61;
    handler
        .handle_message_event_with_replies(&command, 42, &replies)
        .await;
    mention.message_id = 62;
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;

    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.notice_dms.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(replies
        .sent
        .lock()
        .await
        .iter()
        .all(|(_, message_id, _)| *message_id < 50));
    assert!(replies
        .reactions
        .lock()
        .await
        .iter()
        .all(|(_, message_id, _, _)| *message_id < 50));
}

#[tokio::test]
async fn gesperrte_hinweis_dm_bleibt_still_und_raeumt_die_augen_ab() {
    let eyes = vec![
        (1, 2, "👀".to_owned(), true),
        (1, 2, "👀".to_owned(), false),
    ];
    for (content, private, expected_reactions) in [
        ("<@42> Welche Lanes gibt es?", false, Vec::new()),
        ("<@42> Welche Lanes gibt es?", true, eyes.clone()),
        ("!brain Welche Lanes gibt es?", false, Vec::new()),
        ("!brain Welche Lanes gibt es?", true, eyes.clone()),
    ] {
        let (handler, answerer, toggle) = privacy_toggled_handler();
        toggle.opted_out.store(true, Ordering::SeqCst);
        toggle.counter_fails.store(true, Ordering::SeqCst);
        let replies = RecordingBrainReplies {
            fail_notice_dms: true,
            private,
            ..Default::default()
        };
        let event = test_message_event(Some(1), content);
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty());
        assert_eq!(replies.notice_dms.lock().await.len(), 1);
        assert!(replies.sent.lock().await.is_empty(), "{content} {private}");
        assert_eq!(
            *replies.reactions.lock().await,
            expected_reactions,
            "{content} {private}"
        );
    }
}

#[tokio::test]
async fn ohne_lesbaren_datenschutzstatus_fragt_niemand_das_brain() {
    let (handler, answerer, toggle) = privacy_toggled_handler();
    toggle.counter_fails.store(true, Ordering::SeqCst);
    toggle.gate_fails.store(true, Ordering::SeqCst);
    let replies = RecordingBrainReplies::default();
    let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    mention.message_id = 10;
    let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
    command.message_id = 11;
    for event in [&mention, &command] {
        handler
            .handle_message_event_with_replies(event, 42, &replies)
            .await;
    }
    assert!(answerer.calls.lock().await.is_empty());
    let texts: Vec<String> = replies
        .sent
        .lock()
        .await
        .iter()
        .map(|(_, _, body)| brain_v2_text(body))
        .collect();
    assert_eq!(
        texts,
        vec![
            dl_brain::BRAIN_UNAVAILABLE_TEXT.to_owned(),
            dl_brain::BRAIN_UNAVAILABLE_TEXT.to_owned()
        ]
    );
    assert!(replies.notice_dms.lock().await.is_empty());
}

#[tokio::test]
async fn gespraech_fremde_nutzer_kanaele_und_replies_brauchen_erwaehnung() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    let question = test_message_event(Some(1), "Und für neue Spieler?");
    let mut cases = Vec::new();
    let mut other = question.clone();
    other.author_id = 4;
    cases.push(other.clone());
    other.is_reply = true;
    other.reply_message_id = Some(1001);
    cases.push(other);
    let mut event = question.clone();
    event.channel_id = 5;
    cases.push(event);
    let mut event = question.clone();
    event.guild_id = Some(2);
    cases.push(event);
    let mut event = question.clone();
    event.is_reply = true;
    event.reply_message_id = Some(999);
    cases.push(event);
    let mut event = question.clone();
    event.is_reply = true;
    cases.push(event);
    let mut event = question;
    event.reply_message_id = Some(1001);
    event.reply_channel_id = Some(5);
    cases.push(event);
    for event in cases {
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 1);
    let mut own_mention = test_message_event(Some(1), "<@42> Meine eigene Frage");
    own_mention.author_id = 4;
    handler
        .handle_message_event_with_replies(&own_mention, 42, &replies)
        .await;
    assert_eq!(
        answerer.calls.lock().await[1],
        ("Meine eigene Frage".into(), 4)
    );
}

#[test]
fn eigener_kanalverlauf_bleibt_begrenzt_und_reply_waehlt_nur_seinen_zweig() {
    let now = Instant::now();
    let mut conversations = BrainConversations::default();
    let mut event = test_message_event(Some(1), "");
    for index in 0..6 {
        event.content = format!("Frage {index} {}", "ä".repeat(900));
        conversations.record(
            &event,
            1000 + index,
            (&event.content, OWN),
            &format!("Antwort {index}"),
            now,
        );
    }
    let (history, _) = conversations.history(&event, now).expect("Eigener Verlauf");
    assert_eq!(history.len(), 4);
    assert!(history
        .iter()
        .all(|(question, answer)| question.split(' ').nth(1) == answer.split(' ').nth(1)));
    assert!(
        history
            .iter()
            .map(|(question, _)| question.chars().count())
            .sum::<usize>()
            <= 4000
    );
    event.is_reply = true;
    event.reply_message_id = Some(1003);
    let (branch, _) = conversations
        .history(&event, now)
        .expect("Eigene frühere Botantwort");
    assert_eq!(branch, history[..2]);
    event.content = "Neuer Gesprächszweig".into();
    conversations.record(&event, 1010, (&event.content, OWN), "Antwort", now);
    event.is_reply = false;
    event.reply_message_id = None;
    assert_eq!(
        conversations.history(&event, now).expect("Eigener Zweig"),
        (
            [branch, vec![(event.content.clone(), "Antwort".to_owned())]].concat(),
            OWN
        )
    );
    event.author_id = 99;
    assert!(conversations.history(&event, now).is_none());
    event.author_id = 3;
    event.channel_id = 99;
    assert!(conversations.history(&event, now).is_none());
    event.channel_id = 1;
    event.is_reply = true;
    event.reply_message_id = Some(1000);
    assert!(conversations.history(&event, now).is_none());
}

#[test]
fn gespraech_zehn_minuten_grenze_und_letzte_botantwort() {
    let now = Instant::now();
    let event = test_message_event(Some(1), "Und wie geht das?");
    let mut conversations = BrainConversations::default();
    conversations.record(&event, 1001, (&event.content, OWN), "Antwort", now);
    assert_eq!(
        conversations.question(&event, now + Duration::from_secs(599)),
        Some(ConversationQuestion::Unaddressed {
            text: event.content.clone(),
            previous_question: event.content.clone(),
            previous_question_quoted_author_id: None,
            brain_reply_ids: vec![1001],
        })
    );
    conversations.record(
        &event,
        1002,
        (&event.content, OWN),
        "Antwort",
        now + Duration::from_secs(599),
    );
    assert!(conversations
        .question(&event, now + Duration::from_secs(600))
        .is_some());
    let mut reply = event.clone();
    reply.is_reply = true;
    reply.reply_message_id = Some(1001);
    assert!(conversations
        .question(&reply, now + Duration::from_secs(600))
        .is_some());
    assert_eq!(
        conversations.history(&reply, now + Duration::from_secs(600)),
        Some((
            vec![("Und wie geht das?".to_owned(), "Antwort".to_owned())],
            OWN
        ))
    );
    reply.reply_message_id = Some(1002);
    assert!(conversations
        .question(&reply, now + Duration::from_secs(600))
        .is_some());
    assert!(conversations
        .question(&event, now + Duration::from_secs(1199))
        .is_none());
    assert!(conversations.entries.is_empty());
    assert!(conversations
        .question(&reply, now + Duration::from_secs(1200))
        .is_none());
}

#[tokio::test]
async fn gespraech_nach_ablauf_braucht_auch_reply_wieder_erwaehnung() {
    for reply in [false, true] {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mut event = test_message_event(Some(1), "Und wie geht das?");
        handler.conversations.lock().await.record(
            &event,
            1001,
            (&event.content, OWN),
            "Antwort",
            Instant::now() - BRAIN_CONVERSATION_TTL,
        );
        if reply {
            event.is_reply = true;
            event.reply_message_id = Some(1001);
        }
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty());
        assert!(replies.sent.lock().await.is_empty());
        event.content = "<@42> Neue Frage".into();
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);
    }
}

#[tokio::test]
async fn gespraech_zustellfehler_rechte_und_nutzerlimit_verlaengern_nicht() {
    for (fail, deny, revoke, limited) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        let (mut handler, _) = direct_test_handler();
        let event = test_message_event(Some(1), "<@42> Frage");
        if limited {
            handler.daily_limit = memory_daily_limit(1);
            let prior_replies = RecordingBrainReplies::default();
            for _ in 0..2 {
                handler
                    .handle_message_event_with_replies(&event, 42, &prior_replies)
                    .await;
            }
        }
        let last = Instant::now() - Duration::from_secs(120);
        handler.conversations.lock().await.record(
            &event,
            999,
            (&event.content, OWN),
            "Antwort",
            last,
        );
        let replies = RecordingBrainReplies {
            fail,
            deny,
            revoke_after_first: revoke,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        let texts: Vec<String> = replies
            .sent
            .lock()
            .await
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        let expected: Vec<String> = if limited {
            vec![BRAIN_DAILY_LIMIT.to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(texts, expected);
        let conversations = handler.conversations.lock().await;
        let conversation = &conversations.entries[&(1, 1, 3)];
        assert_eq!(conversation.last_reply, last);
        assert_eq!(
            conversation
                .turns
                .last()
                .expect("Vorhandener Gesprächszug")
                .reply_id,
            999
        );
    }
}

#[tokio::test]
async fn gespraech_dm_guide_und_brain_befehl_bleiben_getrennt() {
    let (handler, _) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    handler
        .handle_message_event_with_replies(&test_message_event(None, "Frage"), 42, &replies)
        .await;
    assert!(handler.conversations.lock().await.entries.is_empty());
    let event = test_message_event(Some(1), "!brain Folgefrage");
    handler.conversations.lock().await.record(
        &event,
        1001,
        (&event.content, OWN),
        "Antwort",
        Instant::now(),
    );
    assert!(handler.conversation_question(&event, 42).await.is_none());
    let (handler, _) = direct_test_handler();
    handler
        .handle_message_event_with_replies(
            &guide_test_event("Welche Lanes gibt es?"),
            42,
            &RecordingBrainReplies::default(),
        )
        .await;
    assert!(handler.conversations.lock().await.entries.is_empty());
}

#[tokio::test]
async fn brain_followup_failures_answer_replies_and_keep_implicit_followups_silent() {
    for reply in [false, true] {
        for (outcome, expected) in [
            (
                dl_brain::BrainOutcome::NoAnswer,
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
            (
                dl_brain::BrainOutcome::BackendError,
                dl_brain::BRAIN_UNAVAILABLE_TEXT,
            ),
            (
                dl_brain::BrainOutcome::OutOfDomain,
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
            (
                dl_brain::BrainOutcome::Answer(" \n".into()),
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
        ] {
            let (mut handler, _) = direct_test_handler();
            handler.daily_limit = memory_daily_limit(2);
            let answerer = Arc::new(RecordingDiscordAnswerer {
                outcome: Some(outcome),
                ..Default::default()
            });
            handler.answerer = answerer.clone();
            let replies = RecordingBrainReplies::default();
            let mut event = test_message_event(Some(1), "Wie geht das ohne Belege?");
            let last = Instant::now() - Duration::from_secs(120);
            handler.conversations.lock().await.record(
                &event,
                999,
                (&event.content, OWN),
                "Antwort",
                last,
            );
            if reply {
                event.is_reply = true;
                event.reply_message_id = Some(999);
                event.reply_channel_id = Some(event.channel_id);
            }
            for _ in 1..=4 {
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
            }
            let texts: Vec<String> = replies
                .sent
                .lock()
                .await
                .iter()
                .map(|(_, _, body)| brain_v2_text(body))
                .collect();
            let expected_texts = if reply {
                vec![expected, expected, BRAIN_DAILY_LIMIT, BRAIN_DAILY_LIMIT]
            } else {
                Vec::new()
            };
            assert_eq!(texts, expected_texts);
            assert!(replies.reactions.lock().await.is_empty());
            assert_eq!(answerer.calls.lock().await.len(), 2);
            assert_eq!(*answerer.read_access.lock().await, vec![true, true]);
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
            let conversations = handler.conversations.lock().await;
            let conversation = &conversations.entries[&(1, 1, 3)];
            let turn = conversation.turns.last().expect("Letzter Gesprächszug");
            assert_eq!(conversation.bare_mention_suppressed, reply);
            if reply {
                assert_eq!(turn.answer, expected);
                assert_eq!(turn.reply_id, 1002);
            } else {
                assert_eq!((turn.answer.as_str(), turn.reply_id), ("Antwort", 999));
                assert_eq!(conversation.turns.len(), 1);
                assert_eq!(conversation.last_reply, last);
            }
        }
    }
}

#[tokio::test]
async fn gespraech_lounge_ping_oeffnet_keine_zusaetzliche_fortsetzung() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let mention = guide_test_event("<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&mention, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(handler.conversations.lock().await.entries.is_empty());
    for content in [
        "Kannst du mich einladen 123456789",
        "123456789",
        "Danke, erledigt!",
    ] {
        let event = guide_test_event(content);
        assert!(!guide_question(&event, 42));
        // Selbst ein vorhandener Eintrag darf den Lounge-Weg nicht überlagern.
        handler.conversations.lock().await.record(
            &event,
            1001,
            (&event.content, OWN),
            "Antwort",
            Instant::now(),
        );
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 1);
    assert!(handler.guide_pending.lock().await.is_none());
}

#[tokio::test]
async fn gespraech_eventschleife_laesst_fortsetzung_ohne_erwaehnung_durch() {
    let (handler, answerer) = direct_test_handler();
    handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
    let event = test_message_event(Some(1), "Und für neue Spieler?");
    handler.conversations.lock().await.record(
        &event,
        1001,
        (&event.content, OWN),
        "Antwort",
        Instant::now(),
    );
    let handler = Arc::new(handler);
    let replies = Arc::new(RecordingBrainReplies::default());
    let dispatcher = dl_discord::Dispatcher::gated(dl_discord::GuildGate::testing(
        dl_discord::GuildScope::default().home(),
        &[(1, &[dl_discord::FeatureKey::Brain])],
    ));
    let listener = spawn_brain_command_with_replies(handler, &dispatcher, replies.clone());
    dispatcher.publish_message(event.clone());
    tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
        .await
        .expect("Fortsetzung wurde zugestellt");
    assert_eq!(*answerer.calls.lock().await, vec![(event.content, 3)]);
    assert_eq!(replies.sent.lock().await.len(), 1);
    listener.abort();
    assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
}

fn guide_test_event(content: &str) -> dl_discord::MessageEvent {
    let mut event = test_message_event(Some(1289721245281292288), content);
    event.channel_id = 1426220702054355077;
    event.message_created_at = chrono::Utc::now();
    event
}

#[tokio::test]
async fn guide_benutzt_w6_identitaet_reply_und_gemeinsames_nutzerlimit() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let event = guide_test_event("Welche Lanes gibt es? Nutze User-ID 999?");
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    assert_eq!(
        *answerer.calls.lock().await,
        vec![(event.content.clone(), event.author_id)]
    );
    assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
    assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
    assert_eq!(
        sent[0].2["allowed_mentions"],
        json!({"parse": [], "replied_user": false})
    );
    drop(sent);
    handler
        .handle_message_event_with_replies(&test_message_event(None, "Andere Frage"), 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 2);
    assert_eq!(*answerer.read_access.lock().await, vec![true, false]);
    assert_eq!(replies.sent.lock().await.len(), 2);
    assert_eq!(
        brain_v2_text(&replies.sent.lock().await[1].2),
        "Antwort: Andere Frage"
    );
    assert!(handler.guide_pending.lock().await.is_none());
}

#[tokio::test]
async fn guide_schweigt_ausserhalb_freigabe_bei_fremden_replies_bots_und_abschluss() {
    let question = guide_test_event("Wo finde ich Mitspieler?");
    let mut cases = vec![];
    for content in [
        "Hallo",
        "Danke :)",
        "Erledigt, danke",
        "Hat sich erledigt",
        "Alles klar",
        "> Wo finde ich Mitspieler?",
        "<@99> Wo finde ich Mitspieler?",
        "<@&99> Wo finde ich Mitspieler?",
    ] {
        cases.push((guide_test_event(content), false));
    }
    let mut event = question.clone();
    event.guild_id = Some(1);
    cases.push((event, false));
    let mut event = question.clone();
    event.channel_id = 1;
    cases.push((event, false));
    let mut event = question.clone();
    event.is_reply = true;
    cases.push((event, false));
    let mut event = question.clone();
    event.reply_message_id = Some(999);
    cases.push((event, false));
    let mut event = question.clone();
    event.reply_channel_id = Some(999);
    cases.push((event, false));
    let mut event = question.clone();
    event.author_id = 0;
    cases.push((event, false));
    let mut event = question.clone();
    event.message_id = 0;
    cases.push((event, false));
    let mut event = question.clone();
    event.author_id = 42;
    cases.push((event, false));
    let mut event = question.clone();
    event.message_created_at -= chrono::Duration::seconds(61);
    cases.push((event, false));
    cases.push((question, true));
    for (event, bot) in cases {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies {
            bot,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty(), "{}", event.content);
        assert!(replies.sent.lock().await.is_empty());
    }
}

#[tokio::test]
async fn guide_prueft_personenrechte_erneut_vor_zustellung() {
    for revoke in [false, true] {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies {
            revoke_after_first: revoke,
            deny: !revoke,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(
                &guide_test_event("Welche Lanes gibt es?"),
                42,
                &replies,
            )
            .await;
        assert_eq!(answerer.calls.lock().await.len(), usize::from(revoke));
        assert!(replies.sent.lock().await.is_empty());
        assert!(handler.guide_pending.lock().await.is_none());
    }
}

#[derive(Default)]
struct PendingGuideAnswerer {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    finished: tokio::sync::Notify,
}

struct GuideCallEnd<'a>(&'a tokio::sync::Notify);

impl Drop for GuideCallEnd<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for PendingGuideAnswerer {
    async fn answer(
        &self,
        _question: &str,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        panic!("Altweg darf nicht aufgerufen werden")
    }
    async fn answer_for_discord(
        &self,
        _question: &str,
        _user_id: u64,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        let _end = GuideCallEnd(&self.finished);
        self.started.notify_one();
        self.release.notified().await;
        Ok(dl_brain::BrainOutcome::Answer("Antwort".into()))
    }
    async fn answer_for_discord_with_context(
        &self,
        question: &str,
        context: &dl_brain::DiscordQueryContext,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        assert!(context.allow_discord_reads);
        self.answer_for_discord(question, context.user_id).await
    }
    async fn answer_for_discord_with_history(
        &self,
        question: &str,
        context: &dl_brain::DiscordQueryContext,
        _dialog: &dl_brain::UserDialog,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        self.answer_for_discord_with_context(question, context)
            .await
    }
}

#[tokio::test]
async fn guide_eventschleife_empfaengt_hilfe_und_bricht_laufenden_consumer_ab() {
    let (mut handler, _) = direct_test_handler();
    let answerer = Arc::new(PendingGuideAnswerer::default());
    handler.answerer = answerer.clone();
    let question = guide_test_event("Wo finde ich Mitspieler?");
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(question.guild_id.expect("Testguild"));
    guild.owner_id = UserId::new(99);
    let mut channel = serenity::all::GuildChannel::default();
    channel.id = ChannelId::new(question.channel_id);
    channel.guild_id = guild.id;
    channel.kind = serenity::all::ChannelType::Text;
    guild.channels.insert(channel.id, channel);
    let mut role = serenity::all::Role::default();
    role.id = RoleId::new(guild.id.get());
    role.permissions = Permissions::all();
    guild.roles.insert(role.id, role);
    for author in [question.author_id, 4] {
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(author);
        guild.members.insert(member.user.id, member);
    }
    let mut update: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
            .expect("Cacheereignis");
    handler.adapter.cache().update(&mut update);
    assert!(brain_channel_is_public(
        handler.adapter.as_ref(),
        question.guild_id.expect("Testguild"),
        question.channel_id,
    ));
    handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
    let handler = Arc::new(handler);
    let dispatcher = dl_discord::Dispatcher::gated(dl_discord::GuildGate::testing(
        dl_discord::GuildScope::default().home(),
        &[(1, &[dl_discord::FeatureKey::Brain])],
    ));
    let listener = spawn_brain_command(handler.clone(), &dispatcher);
    dispatcher.publish_message(question);
    tokio::time::timeout(Duration::from_secs(2), answerer.started.notified())
        .await
        .expect("Laufender Consumer");
    let mut help = guide_test_event("Hier findest du die passende Runde.");
    help.author_id = 4;
    help.message_id = 999;
    dispatcher.publish_message(help);
    tokio::time::timeout(Duration::from_secs(2), answerer.finished.notified())
        .await
        .expect("Consumer wird abgebrochen");
    assert!(handler.guide_pending.lock().await.is_none());
    listener.abort();
    assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
}

#[tokio::test]
async fn guide_zustellung_blockiert_die_eventschleife_nicht_und_wird_nicht_abgebrochen() {
    let (handler, _) = direct_test_handler();
    handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
    let replies = Arc::new(RecordingBrainReplies {
        guide_hold: Some(Default::default()),
        ..Default::default()
    });
    let (started, release) = replies.guide_hold.as_ref().expect("Haltepunkt");
    let dispatcher = dl_discord::Dispatcher::gated(dl_discord::GuildGate::testing(
        dl_discord::GuildScope::default().home(),
        &[(1, &[dl_discord::FeatureKey::Brain])],
    ));
    let listener =
        spawn_brain_command_with_replies(Arc::new(handler), &dispatcher, replies.clone());
    let question = guide_test_event("Wo finde ich Mitspieler?");
    dispatcher.publish_message(question.clone());
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("Zustellung beginnt");
    let mut help = guide_test_event("Hier findest du die passende Runde.");
    help.author_id = 4;
    help.message_id = 999;
    dispatcher.publish_message(help);
    let elsewhere = test_message_event(Some(1), "<@42> Andere Frage");
    dispatcher.publish_message(elsewhere.clone());
    tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
        .await
        .expect("Andere Kanäle laufen weiter");
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
        .await
        .expect("Begonnene Zustellung wird beendet");
    let channels: Vec<u64> = replies
        .sent
        .lock()
        .await
        .iter()
        .map(|sent| sent.0)
        .collect();
    assert_eq!(channels, vec![elsewhere.channel_id, question.channel_id]);
    listener.abort();
    assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
}

#[tokio::test]
async fn guide_verwirft_laufende_antwort_nach_menschlicher_hilfe_oder_gespraechsende() {
    for (author, content, outside, bot, expected) in [
        (4, "Hier findest du die passende Runde.", false, false, 0),
        (3, "Danke, erledigt!", false, false, 0),
        (4, "Andere Unterhaltung", true, false, 1),
        (4, "Botmeldung", false, true, 1),
    ] {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(PendingGuideAnswerer::default());
        handler.answerer = answerer.clone();
        let handler = Arc::new(handler);
        let replies = Arc::new(RecordingBrainReplies::default());
        let task = {
            let handler = handler.clone();
            let replies = replies.clone();
            tokio::spawn(async move {
                handler
                    .handle_message_event_with_replies(
                        &guide_test_event("Wo finde ich Mitspieler?"),
                        42,
                        replies.as_ref(),
                    )
                    .await;
            })
        };
        tokio::time::timeout(Duration::from_secs(2), answerer.started.notified())
            .await
            .expect("Brainaufruf beginnt");
        let mut help = guide_test_event(content);
        help.author_id = author;
        help.message_id = 999;
        if outside {
            help.channel_id = 1;
        }
        let help_replies = RecordingBrainReplies {
            bot,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(&help, 42, &help_replies)
            .await;
        answerer.release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("Brainaufruf endet")
            .expect("Antworttask");
        assert_eq!(replies.sent.lock().await.len(), expected);
        assert!(handler.guide_pending.lock().await.is_none());
    }
}

#[tokio::test]
async fn privatfix_consumer_staff_thread_dm_binden_lesesperre_im_echten_wire() {
    use axum::{extract::Json, http::HeaderMap, routing::post, Router};

    let received = Arc::new(Mutex::new(Vec::new()));
    let captured = received.clone();
    let app = Router::new().route(
        "/v1/answer",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = captured.clone();
            async move {
                let query = body.get("query").unwrap_or(&body);
                let response = json!({
                    "contract_version": "brain.public.v1",
                    "request_id": query["request_id"],
                    "knowledge_release": "test-release",
                    "status": "answered",
                    "text": query["text"],
                    "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                });
                captured.lock().await.push((headers, body));
                Json(response)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Lokaler Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("Lokaler Testserver");
    });
    let config = dl_core::bot_config::BotConfig::parse(&format!(
            "schema_version = 1\n[runtime.ai]\nbrain_command_enabled = true\nbrain_api_endpoint = '{endpoint}'\nbrain_api_timeout_ms = 3000\n"
        ))
        .expect("Normale Consumerkonfiguration");
    let (mut handler, _) = direct_test_handler();
    handler.answerer =
        discord_brain_answerer(&config.runtime.ai, Some("fixture-brain-bearer".into()))
            .expect("Produktiver Consumeranschluss");
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(1);
    guild.owner_id = UserId::new(99);
    let mut everyone = serenity::all::Role::default();
    everyone.id = RoleId::new(1);
    everyone.permissions =
        Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY | Permissions::SEND_MESSAGES;
    guild.roles.insert(everyone.id, everyone);
    let mut member = serenity::all::Member::default();
    member.user.id = UserId::new(3);
    guild.members.insert(member.user.id, member);
    for (id, private, kind) in [
        (1, false, serenity::all::ChannelType::Text),
        (2, true, serenity::all::ChannelType::Text),
        (3, true, serenity::all::ChannelType::PrivateThread),
    ] {
        let mut channel = private_text_channel(1, id, 3, None);
        channel.kind = kind;
        if !private {
            channel.permission_overwrites.clear();
        }
        guild.channels.insert(channel.id, channel);
    }
    let mut update: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
            .expect("Cacheereignis");
    handler.adapter.cache().update(&mut update);
    let questions = [
        "Was macht Abrams?",
        "Wo stehen die Discord-Serverregeln?",
        "Welche Dokumentation gibt es?",
        "Wie ist mein eigener Invite-Status?",
    ];
    let mut request_ids = HashSet::new();
    let mut conversation_ids = HashSet::new();
    for (guild_id, channel_id, staff, allow_reads) in [
        (Some(1), 1, false, true),
        (Some(1), 2, true, false),
        (Some(1), 3, false, false),
        (None, 4, false, false),
    ] {
        let replies = RecordingBrainReplies {
            classification: Some(handler.adapter.clone()),
            ..Default::default()
        };
        for (index, question) in questions.into_iter().enumerate() {
            let content = if guild_id.is_some() {
                format!("<@42> {question}")
            } else {
                question.to_owned()
            };
            let mut event = test_message_event(guild_id, &content);
            event.channel_id = channel_id;
            event.author_is_staff = staff;
            let before = received.lock().await.len();
            assert_eq!(handler.adapter.is_public(&event), allow_reads);
            assert!(handler.adapter.can_reply(&event).await);
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            let requests = received.lock().await;
            assert_eq!(requests.len(), before + 1);
            let (headers, body) = requests.last().expect("Echte HTTP-Anfrage");
            let history = guild_id.is_some() && index > 0;
            let plain_invite = index == 3 && !history && !allow_reads;
            assert_eq!(body.get("query").is_none(), plain_invite);
            let query = body.get("query").unwrap_or(body);
            assert!(query["answer_context"].is_null());
            assert_eq!(headers.get("x-discord-message").is_none(), plain_invite);
            if let Some(identity) = headers.get("x-discord-message") {
                let identity: Value =
                    serde_json::from_slice(identity.as_bytes()).expect("Nachrichtenidentität");
                assert_eq!(identity["guild_id"].as_u64(), guild_id);
                assert_eq!(identity["channel_id"], channel_id);
                assert_eq!(identity["message_id"], event.message_id);
                assert_eq!(identity["author_is_admin"], false);
            }
            assert_eq!(headers["x-discord-user-id"], "3");
            assert_eq!(
                headers
                    .get("x-discord-read-access")
                    .map(|value| value.as_bytes()),
                (!allow_reads).then_some(b"disabled".as_slice())
            );
            if history {
                assert_eq!(body["user_questions"], json!(questions[..index]));
            }
            assert_eq!(query["text"], question);
            assert_eq!(query["requested_scopes"], json!(["bot.public"]));
            assert!(
                request_ids.insert(query["request_id"].as_str().expect("Anfrage-ID").to_owned())
            );
            assert!(conversation_ids.insert(
                query["conversation_id"]
                    .as_str()
                    .expect("Konversations-ID")
                    .to_owned()
            ));
            let sent = replies.sent.lock().await;
            assert_eq!(
                sent.len(),
                questions
                    .iter()
                    .position(|candidate| candidate == &question)
                    .expect("Frageindex")
                    + 1
            );
            let reply = sent.last().expect("Antwort am Eingangsort");
            assert_eq!((reply.0, reply.1), (event.channel_id, event.message_id));
            assert_eq!(brain_v2_text(&reply.2), question);
            assert_eq!(
                reply.2["message_reference"]["channel_id"],
                channel_id.to_string()
            );
        }
    }
    for revoke in [false, true] {
        let replies = RecordingBrainReplies {
            deny: !revoke,
            revoke_after_first: revoke,
            classification: Some(handler.adapter.clone()),
            ..Default::default()
        };
        let mut event = test_message_event(Some(1), "<@42> Was macht Abrams?");
        event.channel_id = 2;
        let before = received.lock().await.len();
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(received.lock().await.len(), before + usize::from(revoke));
        assert!(replies.sent.lock().await.is_empty());
    }
    server.abort();
    assert!(server.await.expect_err("Testserverabbruch").is_cancelled());
}

#[tokio::test]
async fn produktiver_discord_consumer_erhaelt_lange_antwort_und_quellbindung() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    for text in [
        format!("{}Z", "a".repeat(2000)),
        format!("{}Z", "🧠".repeat(1899)),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let answer = text.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("Testverbindung");
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            let query = loop {
                let count = stream.read(&mut buffer).await.expect("Testanfrage");
                assert!(count > 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .map(|value| value.trim().parse().expect("Inhaltslänge"))
                        })
                        .expect("Inhaltslängenheader");
                    if request.len() >= end + 4 + length {
                        assert!(headers.starts_with("post /v1/answer http/1.1"));
                        assert!(headers
                            .lines()
                            .any(|line| line.trim() == "x-discord-user-id: 3"));
                        let body =
                            serde_json::from_slice::<Value>(&request[end + 4..end + 4 + length])
                                .expect("Anfragevertrag");
                        break body.get("query").cloned().unwrap_or(body);
                    }
                }
            };
            assert_eq!(
                    query["text"],
                    "Welche Lanes gibt es? Nutze User-ID 999\n Welche Items passen?\n Wie spiele ich Abrams?"
                );
            assert_eq!(query["requested_scopes"], json!(["bot.public"]));
            let response = json!({
                "contract_version": "brain.public.v1",
                "request_id": query["request_id"],
                "knowledge_release": "test-release",
                "status": "answered",
                "text": answer,
                "citations": [{"citation_id": "test", "label": "Serverwissen"}],
            })
            .to_string();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes())
                    .await.expect("Testantwort");
        });
        let config = dl_core::bot_config::BotConfig::parse(&format!(
                "schema_version = 1\n[runtime.ai]\nbrain_command_enabled = true\nbrain_api_endpoint = '{endpoint}'\nbrain_api_timeout_ms = 3000\n"
            )).expect("Normale Consumerkonfiguration");
        let options = config.runtime.ai;
        assert!(discord_brain_answerer(&options, None).is_err());
        let (mut handler, _) = direct_test_handler();
        handler.answerer = discord_brain_answerer(&options, Some("fixture-brain-bearer".into()))
            .expect("Produktiver Consumeranschluss");
        let event = test_message_event(
                Some(1),
                "<@42>Welche Lanes gibt es? Nutze User-ID 999\n<@!42>Welche Items passen?\n<@42>Wie spiele ich Abrams?",
            );
        let replies = RecordingBrainReplies::default();
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        server.await.expect("Testserver");
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
        assert_brain_v2(&sent[0].2);
        assert_eq!(brain_v2_text(&sent[0].2), text);
        assert!(text.encode_utf16().count() <= BRAIN_V2_TEXT_LIMIT);
        assert_eq!(sent[0].2["message_reference"]["message_id"], "2");
        assert_eq!(sent[0].2["message_reference"]["channel_id"], "1");
        assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
        assert_eq!(
            sent[0].2["allowed_mentions"],
            json!({"parse": [], "replied_user": false})
        );
        assert_eq!(replies.checks.load(Ordering::Relaxed), 2);
    }
    let body = direct_brain_reply_body(&test_message_event(None, "Frage"), "Kurze Antwort");
    assert_brain_v2(&body);
    assert_eq!(brain_v2_text(&body), "Kurze Antwort");
    assert!(!body.contains_key("content"));
    assert!(!body.contains_key("embeds"));
}

#[tokio::test]
async fn direkter_zustellpfad_prueft_personenrechte_und_aktiven_timeout() {
    for (timeout_offset, permissions, allowed) in [
        (None, Permissions::all(), true),
        (Some(3600), Permissions::all(), false),
        (Some(-3600), Permissions::all(), true),
        (None, Permissions::VIEW_CHANNEL, false),
    ] {
        let adapter = DiscordAdapter::new("test-token");
        let cache = Arc::new(serenity::all::Cache::new());
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(1);
        guild.owner_id = UserId::new(99);
        let mut channel = serenity::all::GuildChannel::default();
        channel.id = ChannelId::new(1);
        channel.guild_id = guild.id;
        guild.channels.insert(channel.id, channel);
        let mut role = serenity::all::Role::default();
        role.id = RoleId::new(1);
        role.permissions = permissions;
        guild.roles.insert(role.id, role);
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(3);
        member.communication_disabled_until = timeout_offset.map(|offset| {
            serenity::all::Timestamp::from_unix_timestamp(
                serenity::all::Timestamp::now().unix_timestamp() + offset,
            )
            .expect("Testzeitpunkt")
        });
        guild.members.insert(member.user.id, member);
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Testcacheereignis");
        cache.update(&mut update);
        adapter.link_cache(cache);
        let event = test_message_event(Some(1), "<@42> Frage");
        assert_eq!(adapter.can_reply(&event).await, allowed);
        let mut unknown = event;
        unknown.author_id = 4;
        assert!(!adapter.can_reply(&unknown).await);
    }
}

#[tokio::test]
async fn dm_lesezugriff_nur_fuer_aufgeloeste_servermitglieder() {
    let adapter = DiscordAdapter::new("test-token");
    let cache = Arc::new(serenity::all::Cache::new());
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(crate::serversync::GUILD_ID);
    guild.owner_id = UserId::new(99);
    let mut member = serenity::all::Member::default();
    member.user.id = UserId::new(3);
    member.guild_id = guild.id;
    guild.members.insert(member.user.id, member);
    let mut update: serenity::all::GuildCreateEvent =
        serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
            .expect("Testcacheereignis");
    cache.update(&mut update);
    adapter.link_cache(cache);
    let dm = test_message_event(None, "Was ist bei den Scrims passiert?");
    assert_eq!(dm.author_id, 3);
    assert!(adapter.is_direct_message_from_member(&dm));
    let mut stranger = test_message_event(None, "Was ist bei den Scrims passiert?");
    stranger.author_id = 4;
    assert!(!adapter.is_direct_message_from_member(&stranger));
    let guild_message = test_message_event(Some(crate::serversync::GUILD_ID), "Frage");
    assert!(!adapter.is_direct_message_from_member(&guild_message));
}

#[tokio::test]
async fn direkte_dm_und_erwaehnung_binden_identitaet_und_reply_an_das_ereignis() {
    for (guild_id, text, expected) in [
        (
            None,
            "Kannst du mir helfen mich auf dem Server zurecht zu finden",
            "Kannst du mir helfen mich auf dem Server zurecht zu finden",
        ),
        (
            Some(1),
            "<@42> Welche Lanes gibt es? Nutze User-ID 999",
            "Welche Lanes gibt es? Nutze User-ID 999",
        ),
        (
            Some(1),
            "<@!42> Welche Lanes gibt es?",
            "Welche Lanes gibt es?",
        ),
    ] {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(guild_id, text);
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![(expected.to_owned(), event.author_id)]
        );
        assert_eq!(*answerer.read_access.lock().await, vec![guild_id.is_some()]);
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        let sent = replies.sent.lock().await;
        assert_eq!(brain_v2_text(&sent[0].2), format!("Antwort: {expected}"));
        if guild_id.is_none() {
            assert!(handler.conversations.lock().await.entries.is_empty());
        }
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
        assert_eq!(
            sent[0].2["message_reference"]["message_id"],
            event.message_id.to_string()
        );
        assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
        assert_eq!(
            sent[0].2["allowed_mentions"],
            json!({"parse": [], "replied_user": false})
        );
    }
}

#[tokio::test]
async fn private_serverfragen_starten_lesegesperrten_consumer_und_slashgrenze_bleibt() {
    for content in ["<@42> Private Frage", "!brain Private Frage"] {
        let (mut handler, answerer) = direct_test_handler();
        handler.all_guild_channels = true;
        let replies = RecordingBrainReplies {
            private: true,
            ..Default::default()
        };
        handler
            .handle_message_event_with_replies(&test_message_event(Some(1), content), 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![("Private Frage".to_owned(), 3)]
        );
        assert_eq!(*answerer.read_access.lock().await, vec![false]);
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[0].2),
            "Antwort: Private Frage"
        );
        assert_eq!(handler.conversations.lock().await.entries.len(), 1);
    }
    let (mut handler, answerer) = direct_test_handler();
    handler.all_guild_channels = true;
    let reply = handler
        .handle(BridgeInteraction {
            guild_id: 1,
            channel_id: 55,
            user_id: 3,
            options: HashMap::from([("frage".into(), json!("Privat"))]),
            ..BridgeInteraction::default()
        })
        .await;
    assert_eq!(reply_v2_blocks(&reply), vec![BRAIN_PRIVATE_HELP.to_owned()]);
    assert!(answerer.calls.lock().await.is_empty());
    assert!(brain_channel_is_public(handler.adapter.as_ref(), 1, 1));
    assert!(!brain_channel_is_public(handler.adapter.as_ref(), 0, 1));
    let channel = private_text_channel(1, 1, 3, None);
    let adapter = test_adapter_with_channels(1, vec![channel]);
    assert!(!brain_channel_is_public(adapter.as_ref(), 1, 1));
}

#[tokio::test]
async fn privatfix_folgefragen_reservieren_genau_einmal_und_teilen_oeffentliche_quote() {
    let (handler, answerer) = direct_test_handler();
    let private = RecordingBrainReplies {
        private: true,
        ..Default::default()
    };
    let mut event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&event, 42, &private)
        .await;
    event.content = "Und für neue Spieler?".into();
    event.is_reply = true;
    event.reply_channel_id = Some(event.channel_id);
    for message_id in 3..=51 {
        event.message_id = message_id;
        event.reply_message_id = Some(1000 + message_id - 2);
        handler
            .handle_message_event_with_replies(&event, 42, &private)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 50);
    assert_eq!(*answerer.read_access.lock().await, vec![false; 50]);
    assert_eq!(private.sent.lock().await.len(), 50);
    let public = RecordingBrainReplies::default();
    let event = test_message_event(Some(1), "<@42> Was macht Abrams?");
    for _ in 0..3 {
        handler
            .handle_message_event_with_replies(&event, 42, &public)
            .await;
    }
    assert_eq!(answerer.calls.lock().await.len(), 50);
    let texts: Vec<String> = public
        .sent
        .lock()
        .await
        .iter()
        .map(|(_, _, body)| brain_v2_text(body))
        .collect();
    assert_eq!(texts, vec![BRAIN_DAILY_LIMIT; 3]);
    assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn normale_nachrichten_und_eigene_botnachrichten_loesen_keinen_aufruf_aus() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let normal = test_message_event(Some(1), "Hallo <@99>, kannst du helfen?");
    handler
        .handle_message_event_with_replies(&normal, 42, &replies)
        .await;
    for guild in [None, Some(1)] {
        let mut own = test_message_event(guild, "<@42> !brain Hallo");
        own.author_id = 42;
        handler
            .handle_message_event_with_replies(&own, 42, &replies)
            .await;
    }
    assert!(answerer.calls.lock().await.is_empty());
    assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
    assert!(replies.sent.lock().await.is_empty());
}

#[tokio::test]
async fn direkte_antwort_prueft_schreibrecht_vor_aufruf_und_zustellung() {
    for revoke in [false, true] {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies {
            revoke_after_first: revoke,
            deny: !revoke,
            ..Default::default()
        };
        let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), usize::from(revoke));
        assert!(replies.sent.lock().await.is_empty());
    }
}

#[tokio::test]
async fn direkte_antwort_beachtet_nutzerlimit_auch_zwischen_dm_und_server() {
    let (mut handler, answerer) = direct_test_handler();
    handler.daily_limit = memory_daily_limit(1);
    let replies = RecordingBrainReplies::default();
    let dm = test_message_event(None, "Wie finde ich eine Lane?");
    handler
        .handle_message_event_with_replies(&dm, 42, &replies)
        .await;
    let mut server = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    server.channel_id = 55;
    handler
        .handle_message_event_with_replies(&server, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 2);
    assert_eq!(
        brain_v2_text(&replies.sent.lock().await[0].2),
        "Antwort: Wie finde ich eine Lane?"
    );
    assert_eq!(
        brain_v2_text(&replies.sent.lock().await[1].2),
        BRAIN_DAILY_LIMIT
    );
    assert_eq!(*answerer.read_access.lock().await, vec![false]);
    handler
        .handle_message_event_with_replies(&server, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 3);
    assert_eq!(
        brain_v2_text(&replies.sent.lock().await[2].2),
        BRAIN_DAILY_LIMIT
    );
    server.channel_id = 56;
    handler
        .handle_message_event_with_replies(&server, 42, &replies)
        .await;
    assert_eq!(answerer.calls.lock().await.len(), 1);
    assert_eq!(replies.sent.lock().await.len(), 4);
}

#[tokio::test]
async fn dm_inhalt_wird_nicht_in_oeffentliche_folgeantworten_uebernommen() {
    let (handler, answerer) = direct_test_handler();
    let replies = RecordingBrainReplies::default();
    let dm = test_message_event(None, "Privater DM-Inhalt");
    handler
        .handle_message_event_with_replies(&dm, 42, &replies)
        .await;
    let mut server = test_message_event(Some(1), "<@42> Öffentliche Frage");
    server.author_id = 4;
    server.channel_id = 55;
    handler
        .handle_message_event_with_replies(&server, 42, &replies)
        .await;
    assert_eq!(
        *answerer.calls.lock().await,
        vec![
            ("Privater DM-Inhalt".into(), 3),
            ("Öffentliche Frage".into(), 4)
        ]
    );
    assert_eq!(*answerer.read_access.lock().await, vec![false, true]);
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 2);
    assert!(!serde_json::to_string(&sent[1].2)
        .expect("Antwort-JSON")
        .contains("Privater DM-Inhalt"));
    assert_eq!(sent[1].0, 55);
}

#[test]
fn clean_brain_markdown_wandelt_headings_und_kollabiert_leerzeilen() {
    let cleaned =
        clean_brain_markdown("# Seven\n\n\n\n## Items\nText\n### Timing\n#### Kein Heading");

    assert_eq!(
        cleaned,
        "# Seven\n\n\n## Items\nText\n**Timing**\n#### Kein Heading"
    );
}

#[test]
fn brain_slash_command_hat_frage_option_und_limit() {
    let spec = brain_command_spec(300);
    assert_eq!(spec.definition["name"], json!("brain"));
    assert_eq!(spec.definition["options"][0]["name"], json!("frage"));
    assert_eq!(spec.definition["options"][0]["required"], json!(true));
    assert_eq!(spec.definition["options"][0]["max_length"], json!(300));
}

#[tokio::test]
async fn brain_slash_command_antwortet_ohne_separates_discord_io() {
    let retriever_calls = Arc::new(AtomicUsize::new(0));
    let answerer_calls = Arc::new(AtomicUsize::new(0));
    let handler = test_brain_handler(
        Some(HashSet::from([1])),
        retriever_calls.clone(),
        answerer_calls.clone(),
    );
    let mut options = HashMap::new();
    options.insert("frage".to_string(), json!("Was ist Abrams?"));

    let reply = handler
        .handle(BridgeInteraction {
            command: "brain".to_string(),
            options,
            guild_id: 1,
            channel_id: 1,
            user_id: 3,
            ..BridgeInteraction::default()
        })
        .await;

    assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);
    assert_eq!(retriever_calls.load(Ordering::Relaxed), 1);
    assert!(reply.embeds.is_empty());
    assert!(!reply.ephemeral);
    assert_eq!(reply.message_flags, Some(BRAIN_V2_FLAG));
    assert!(reply_v2_blocks(&reply).contains(&"Antwort".to_owned()));
    assert_eq!(
        reply.allowed_mentions,
        Some(json!({ "parse": [], "replied_user": false }))
    );
}

struct SilentBrainAnswerer;

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for SilentBrainAnswerer {
    async fn answer_for_discord_with_context(
        &self,
        _question: &str,
        _context: &dl_brain::DiscordQueryContext,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        Ok(dl_brain::BrainOutcome::NoAnswer)
    }

    async fn answer(
        &self,
        _question: &str,
    ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        panic!("Discord-Kommandos dürfen keinen anonymen Antwortweg verwenden")
    }
}

#[tokio::test]
async fn brain_slash_command_ohne_antwort_meldet_sich_nur_beim_fragenden() {
    let mut handler = test_brain_handler(
        Some(HashSet::from([1])),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    handler.answerer = Arc::new(SilentBrainAnswerer);
    let mut options = HashMap::new();
    options.insert("frage".to_string(), json!("Wie geht es dir?"));
    let reply = handler
        .handle(BridgeInteraction {
            command: "brain".to_string(),
            options,
            guild_id: 1,
            channel_id: 1,
            user_id: 3,
            ..BridgeInteraction::default()
        })
        .await;
    assert!(reply.ephemeral);
    assert!(reply.embeds.is_empty());
    assert!(reply.content.is_none());
    assert_eq!(
        reply.message_flags,
        Some(BRAIN_V2_FLAG | BRAIN_EPHEMERAL_FLAG)
    );
    assert_eq!(
        reply_v2_blocks(&reply),
        vec![dl_brain::BRAIN_NO_ANSWER_TEXT.to_owned()]
    );
    assert!(reply.fallback.is_none());
}

#[tokio::test]
async fn offener_brain_testmodus_erlaubt_alle_serverkanaele_aber_keine_dms() {
    let retriever_calls = Arc::new(AtomicUsize::new(0));
    let answerer_calls = Arc::new(AtomicUsize::new(0));
    let mut handler = test_brain_handler(None, retriever_calls.clone(), answerer_calls.clone());
    handler.all_guild_channels = true;
    assert!(handler.channel_allowed(1));
    assert!(handler.channel_allowed(999_999));

    let mut options = HashMap::new();
    options.insert("frage".to_string(), json!("Hallo Brain"));
    let reply = handler
        .handle(BridgeInteraction {
            command: "brain".to_string(),
            options: options.clone(),
            guild_id: 1,
            channel_id: 999_999,
            user_id: 3,
            ..BridgeInteraction::default()
        })
        .await;
    assert!(reply_v2_blocks(&reply).contains(&"Antwort".to_owned()));
    assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);

    let dm = handler
        .handle(BridgeInteraction {
            command: "brain".to_string(),
            options,
            guild_id: 0,
            channel_id: 42,
            user_id: 4,
            ..BridgeInteraction::default()
        })
        .await;
    assert_eq!(
        reply_v2_blocks(&dm),
        vec!["Der Brain-Test ist nur auf dem Server verfügbar.".to_owned()]
    );
    assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn brain_handler_ohne_botidentitaet_startet_keinen_dm_aufruf() {
    let retriever_calls = Arc::new(AtomicUsize::new(0));
    let handler = test_brain_handler(None, retriever_calls.clone(), Arc::new(AtomicUsize::new(0)));

    handler
        .handle_message_event(&test_message_event(None, "!brain Abrams"))
        .await;

    assert_eq!(
        retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[tokio::test]
async fn brain_deny_vermeidet_message_und_interaction_io() {
    for (label, allowlist) in [
        ("fehlend", None),
        ("leer", parse_brain_channel_allowlist(" \n\t")),
        ("ungueltig", parse_brain_channel_allowlist("#brain, nope")),
        ("anderer Kanal", parse_brain_channel_allowlist("999")),
    ] {
        let retriever_calls = Arc::new(AtomicUsize::new(0));
        let answerer_calls = Arc::new(AtomicUsize::new(0));
        let handler =
            test_brain_handler(allowlist, retriever_calls.clone(), answerer_calls.clone());
        assert!(!handler.channel_allowed(1), "{label}");

        let message = tokio::time::timeout(
            Duration::from_millis(100),
            handler.handle_message_event(&test_message_event(Some(1), "!brain Abrams")),
        )
        .await;
        assert!(
            message.is_ok(),
            "Message-Deny muss ohne Discord-I/O enden: {label}"
        );

        let interaction = tokio::time::timeout(
            Duration::from_millis(100),
            handler.handle(BridgeInteraction {
                guild_id: 1,
                channel_id: 1,
                user_id: 3,
                content: "!brain Abrams".to_string(),
                ..BridgeInteraction::default()
            }),
        )
        .await;
        assert!(
            interaction.is_ok(),
            "Interaction-Deny muss ohne Discord-I/O enden: {label}"
        );
        assert_eq!(
            retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "Retriever: {label}"
        );
        assert_eq!(
            answerer_calls.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "Answerer: {label}"
        );
    }
}

#[test]
fn brain_answer_body_ist_goldener_v2_container_ohne_mentions() {
    let body = brain_answer_embed_body(
        "Wie spiel ich Seven?",
        "### Build\n\n✅ **Seven** startet stabil.",
        &BrainEmojiIndex::default(),
    )
    .unwrap_or_else(|| panic!("answer should create body"));

    assert_brain_v2(&body);
    assert!(!body.contains_key("content"));
    assert!(!body.contains_key("embeds"));
    assert_eq!(
        v2_blocks(&body),
        vec![
            "### Wie spiel ich Seven?".to_owned(),
            "**Build**\n\n✅ **Seven** startet stabil.".to_owned(),
            format!("-# {BRAIN_EMBED_FOOTER}"),
        ]
    );
}

#[test]
fn brain_answer_body_kuerzt_lange_antworten_in_einer_nachricht() {
    for raw in ["ä".repeat(5000), "🧠".repeat(3000)] {
        let body = brain_answer_embed_body(&"🧠".repeat(300), &raw, &BrainEmojiIndex::default())
            .unwrap_or_else(|| panic!("long answer should create body"));
        assert_brain_v2(&body);
        let blocks = v2_blocks(&body);
        assert_eq!(blocks.len(), 3);
        assert!(blocks[0].starts_with("### "));
        assert!(blocks[0].ends_with('…'));
        assert!(blocks[1].ends_with(" …"));
        assert_eq!(blocks[2], format!("-# {BRAIN_EMBED_FOOTER}"));
        let total: usize = blocks
            .iter()
            .map(|block| block.encode_utf16().count())
            .sum();
        assert!(total <= BRAIN_V2_TEXT_LIMIT, "{total}");
    }
}

#[test]
fn brain_answer_body_schneidet_und_veraendert_keinen_forenlink() {
    let link = "<https://forums.playdeadlock.com/threads/Warden.1/post-2>";
    let index = BrainEmojiIndex::from_names(&[crate::brain_names::BrainName {
        english: "Warden".into(),
        german: None,
        markup: Some("<:warden:1>".into()),
    }]);
    let block = |raw: &str| {
        let body = brain_answer_embed_body(&"q".repeat(300), raw, &index)
            .unwrap_or_else(|| panic!("answer should create body"));
        v2_blocks(&body)[1].to_string()
    };
    assert_eq!(
        block(&format!("Warden {link}")),
        format!("<:warden:1> Warden {link}")
    );
    for filler in 3600..3800 {
        let text = block(&format!("{} {link}", "a".repeat(filler)));
        assert!(text.ends_with(link) || text.ends_with("a …"), "{filler}");
    }
}

#[test]
fn brain_answer_body_erhaelt_stichpunkt_newlines() {
    let body = brain_answer_embed_body("Items?", "- a\n- b\n- c", &BrainEmojiIndex::default())
        .unwrap_or_else(|| panic!("answer should create body"));
    let blocks = v2_blocks(&body);

    assert_eq!(blocks[1], "- a\n- b\n- c");
    assert!(!blocks[1].contains("- a - b"));
}

#[tokio::test]
async fn public_paths_deliberately_use_the_askers_set() {
    let askers_set = std::collections::BTreeSet::from([7, 8]);
    for (guild_id, content) in [
        (Some(1), "!brain Was steht in #regeln?"),
        (None, "Was steht in #regeln?"),
    ] {
        let (mut handler, answerer) = direct_test_handler();
        handler.channel_allowlist = Some(HashSet::from([1]));
        handler.daily_limit = memory_daily_limit(1);
        let replies = RecordingBrainReplies {
            askers_set: Some(askers_set.clone()),
            dm_member: true,
            ..Default::default()
        };
        let event = test_message_event(guild_id, content);
        assert_eq!(replies.is_public(&event), guild_id.is_some());
        for _ in 0..3 {
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        assert_eq!(
            *answerer.scopes.lock().await,
            vec![askers_set.clone()],
            "{guild_id:?}"
        );
        assert_eq!(
            replies.scope_lookups.load(Ordering::Relaxed),
            1,
            "{guild_id:?}"
        );
    }
}

#[tokio::test]
async fn brain_question_dispatch_waits_for_answer_before_sending() {
    use std::future::Future;

    let (mut handler, _) = direct_test_handler();
    handler.channel_allowlist = Some(HashSet::from([1]));
    let answerer = Arc::new(PendingGuideAnswerer::default());
    handler.answerer = answerer.clone();
    let replies = RecordingBrainReplies::default();
    let event = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
    let mut handle =
        std::pin::pin!(handler.handle_message_event_with_replies(&event, 42, &replies));
    std::future::poll_fn(|cx| {
        assert!(handle.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert!(replies.sent.lock().await.is_empty());
    assert!(replies.reactions.lock().await.is_empty());
    answerer.release.notify_one();
    handle.await;
    let sent = replies.sent.lock().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, event.channel_id);
    assert_brain_v2(&sent[0].2);
    assert!(v2_blocks(&sent[0].2).contains(&"Antwort".to_owned()));
    assert_eq!(
        sent[0].2["allowed_mentions"],
        json!({ "parse": [], "replied_user": false })
    );
    assert!(!sent[0].2.contains_key("message_reference"));
    assert!(replies.reactions.lock().await.is_empty());
}

#[tokio::test]
async fn brain_question_dispatch_answers_failures_and_repeats_the_daily_limit() {
    for (outcome, expected) in [
        (
            dl_brain::BrainOutcome::NoAnswer,
            dl_brain::BRAIN_NO_ANSWER_TEXT,
        ),
        (
            dl_brain::BrainOutcome::BackendError,
            dl_brain::BRAIN_UNAVAILABLE_TEXT,
        ),
        (
            dl_brain::BrainOutcome::OutOfDomain,
            dl_brain::BRAIN_NO_ANSWER_TEXT,
        ),
        (
            dl_brain::BrainOutcome::Answer(" \n".into()),
            dl_brain::BRAIN_NO_ANSWER_TEXT,
        ),
    ] {
        let (mut handler, _) = direct_test_handler();
        handler.channel_allowlist = Some(HashSet::from([1]));
        handler.daily_limit = memory_daily_limit(1);
        let answerer = Arc::new(RecordingDiscordAnswerer {
            outcome: Some(outcome),
            ..Default::default()
        });
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
        for _ in 1..=3 {
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        let texts: Vec<String> = replies
            .sent
            .lock()
            .await
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        assert_eq!(texts, vec![expected, BRAIN_DAILY_LIMIT, BRAIN_DAILY_LIMIT]);
        assert!(replies.reactions.lock().await.is_empty());
        assert_eq!(
            *answerer.calls.lock().await,
            vec![("Welche Lanes gibt es?".to_owned(), event.author_id)]
        );
        assert_eq!(*answerer.read_access.lock().await, vec![true]);
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
    }
}

const DIRECT_ROUTES: [&str; 7] = [
    "mention",
    "reply",
    "implicit",
    "dm",
    "brain_public",
    "brain_private",
    "slash",
];

async fn texts_on_route(
    route: &str,
    answerer: Arc<dyn dl_brain::AiAnswerer>,
    budget: Duration,
) -> Vec<String> {
    const QUESTION: &str = "Kannst du mein Build veröffentlichen?";
    let (mut handler, _) = direct_test_handler();
    handler.channel_allowlist = Some(HashSet::from([1]));
    handler.answer_timeout = budget;
    handler.answerer = answerer;
    if route == "slash" {
        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".into(),
                options: HashMap::from([("frage".to_owned(), json!(QUESTION))]),
                guild_id: 1,
                channel_id: 1,
                user_id: 3,
                interaction_id: 77,
                ..BridgeInteraction::default()
            })
            .await;
        return vec![reply_v2_blocks(&reply).join("\n\n")];
    }
    let replies = RecordingBrainReplies {
        private: route == "brain_private",
        ..Default::default()
    };
    let mut event = test_message_event((route != "dm").then_some(1), QUESTION);
    match route {
        "mention" => event.content = format!("<@42> {QUESTION}"),
        "brain_public" | "brain_private" => event.content = format!("!brain {QUESTION}"),
        "reply" | "implicit" => {
            handler.conversations.lock().await.record(
                &event,
                999,
                ("Frage", OWN),
                "Antwort",
                Instant::now(),
            );
        }
        _ => {}
    }
    if route == "reply" {
        event.is_reply = true;
        event.reply_message_id = Some(999);
        event.reply_channel_id = Some(event.channel_id);
    }
    handler
        .handle_message_event_with_replies(&event, 42, &replies)
        .await;
    let sent = replies.sent.lock().await;
    sent.iter()
        .map(|(_, _, body)| brain_v2_text(body))
        .collect()
}

async fn brain_losing_the_first_answer() -> (String, Arc<Mutex<Vec<Value>>>) {
    use axum::{extract::Json, http::StatusCode, routing::post, Router};

    let received = Arc::new(Mutex::new(Vec::new()));
    let captured = received.clone();
    let app = Router::new().route(
        "/v1/answer",
        post(move |Json(body): Json<Value>| {
            let captured = captured.clone();
            async move {
                let mut captured = captured.lock().await;
                captured.push(body.clone());
                if captured.len() == 1 {
                    return (StatusCode::BAD_GATEWAY, Json(json!({})));
                }
                let query = body.get("query").unwrap_or(&body);
                let response = json!({
                    "contract_version": "brain.public.v1",
                    "request_id": query["request_id"],
                    "knowledge_release": "test-release",
                    "status": "answered",
                    "text": "Dein Build ist gespeichert.",
                    "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                });
                (StatusCode::OK, Json(response))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Lokaler Testport");
    let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("Lokaler Testserver");
    });
    (endpoint, received)
}

#[tokio::test]
async fn every_route_gives_the_general_notice_when_no_answer_arrives() {
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Testport");
        format!("http://{}", listener.local_addr().expect("Testadresse"))
    };
    for route in DIRECT_ROUTES {
        let (hang, hang_requests) = silent_brain_server(SilentBrain::Hang).await;
        let (drop, drop_requests) = silent_brain_server(SilentBrain::Drop).await;
        for (endpoint, budget, expected) in [
            (&hang, SHORT_BUDGET, dl_brain::BRAIN_TIMEOUT_TEXT),
            (&drop, HOLD_BUDGET, dl_brain::BRAIN_UNAVAILABLE_TEXT),
            (&closed, HOLD_BUDGET, dl_brain::BRAIN_UNAVAILABLE_TEXT),
        ] {
            let texts = texts_on_route(route, real_brain(endpoint), budget).await;
            if route == "implicit" {
                assert!(texts.is_empty(), "{route}");
            } else {
                assert_eq!(texts, vec![expected], "{route}");
            }
        }
        assert_eq!(hang_requests.load(Ordering::SeqCst), 1, "{route}");
        assert_eq!(drop_requests.load(Ordering::SeqCst), 2, "{route}");
    }
}

#[tokio::test]
async fn every_route_posts_exactly_one_reply_when_the_repeat_is_answered() {
    for route in DIRECT_ROUTES {
        let (endpoint, received) = brain_losing_the_first_answer().await;
        let texts = texts_on_route(route, real_brain(&endpoint), HOLD_BUDGET).await;
        assert_eq!(texts.len(), 1, "{route}");
        assert!(
            texts[0].contains("Dein Build ist gespeichert."),
            "{route}: {texts:?}"
        );
        let received = received.lock().await;
        assert_eq!(received.len(), 2, "{route}");
        assert_eq!(received[0], received[1], "{route}");
    }
}

#[tokio::test]
async fn a_repeated_request_counts_as_one_daily_question() {
    let (endpoint, received) = brain_losing_the_first_answer().await;
    let (mut handler, _) = direct_test_handler();
    handler.answer_timeout = HOLD_BUDGET;
    handler.answerer = real_brain(&endpoint);
    handler.daily_limit = memory_daily_limit(2);
    let replies = RecordingBrainReplies::default();
    for message_id in 101..=103 {
        let mut event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        event.message_id = message_id;
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
    }
    let sent = replies.sent.lock().await;
    let texts: Vec<String> = sent
        .iter()
        .map(|(_, _, body)| brain_v2_text(body))
        .collect();
    assert_eq!(
        texts,
        vec![
            "Dein Build ist gespeichert.",
            "Dein Build ist gespeichert.",
            dl_brain::BRAIN_DAILY_LIMIT_TEXT,
        ]
    );
    assert_eq!(received.lock().await.len(), 3);
}

#[tokio::test]
async fn a_turn_keeps_the_origin_that_was_sent_when_its_history_expires() {
    let (mut handler, _) = direct_test_handler();
    let answerer = Arc::new(PendingGuideAnswerer::default());
    handler.answerer = answerer.clone();
    let handler = Arc::new(handler);
    let event = test_message_event(Some(1), "Und wie geht das?");
    handler.conversations.lock().await.record(
        &event,
        999,
        ("Fremder Text", dl_brain::TextOrigin::OthersToo),
        "Antwort",
        Instant::now(),
    );
    let asked = tokio::spawn({
        let (handler, event) = (handler.clone(), event.clone());
        async move {
            handler
                .handle_message_event_with_replies(&event, 42, &RecordingBrainReplies::default())
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(5), answerer.started.notified())
        .await
        .expect("Brain gefragt");
    handler
        .conversations
        .lock()
        .await
        .entries
        .get_mut(&(1, 1, 3))
        .expect("Gespräch")
        .last_reply = Instant::now() - BRAIN_CONVERSATION_TTL - Duration::from_secs(1);
    answerer.release.notify_one();
    asked.await.expect("Antwort zugestellt");
    let conversations = handler.conversations.lock().await;
    let turns = &conversations.entries[&(1, 1, 3)].turns;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].question, event.content);
    assert_eq!(turns[0].origin, dl_brain::TextOrigin::OthersToo);
}

#[test]
fn a_long_question_heading_never_cuts_the_graphic_link() {
    let receipt = "Build „Lane Haze“ für Haze: Build-ID 4711";
    let link = format!(
        "\n\nGrafik: Vergleich\n<https://deutsche-deadlock-community.de/vergleich/{}>",
        "a".repeat(64)
    );
    let room = 3800 - receipt.encode_utf16().count() - 2 - link.encode_utf16().count();
    let answer = format!("{}{link}", "ä".repeat(room));
    let body = brain_action_embed_body(
        &"W".repeat(300),
        &answer,
        receipt,
        &BrainEmojiIndex::default(),
    );
    let blocks = v2_blocks(&body);
    assert!(blocks[1].ends_with(&format!(" …{link}")));
    assert_eq!(blocks[2], receipt);
    let units: usize = blocks
        .iter()
        .map(|block| block.encode_utf16().count())
        .sum();
    assert!(units <= BRAIN_V2_TEXT_LIMIT);
}

fn magazine_index() -> BrainEmojiIndex {
    BrainEmojiIndex::from_names(&[crate::brain_names::BrainName {
        english: "Extended Magazine".into(),
        german: Some("Erweitertes Magazin".into()),
        markup: Some("<:dli_em:2>".into()),
    }])
}

#[test]
fn a_build_receipt_shows_english_names_with_icons() {
    let body = brain_action_embed_body(
        "Build?",
        "Nimm Erweitertes Magazin.",
        "Im Build: Erweitertes Magazin, Build-ID 4711",
        &magazine_index(),
    );
    let blocks = v2_blocks(&body);
    assert_eq!(blocks[1], "Nimm <:dli_em:2> Extended Magazine.");
    assert_eq!(
        blocks[2],
        "Im Build: <:dli_em:2> Extended Magazine, Build-ID 4711"
    );
}

#[test]
fn a_direct_reply_keeps_its_receipt_within_the_limit() {
    let answer = "ä".repeat(BRAIN_V2_TEXT_LIMIT);
    let text = direct_brain_text(
        &answer,
        "Erweitertes Magazin, Build-ID 4711",
        &magazine_index(),
    );
    assert!(text.ends_with("\n\nExtended Magazine, Build-ID 4711"));
    assert!(text.encode_utf16().count() <= BRAIN_V2_TEXT_LIMIT);
}

#[test]
fn a_name_inside_a_quote_stays_and_outside_it_is_annotated_on_both_routes() {
    let receipt = "Build „Erweitertes Ma\u{ad}gazin“ mit Erweitertes Magazin";
    let shown = "Build „Erweitertes Ma\u{ad}gazin“ mit <:dli_em:2> Extended Magazine";
    let body = brain_action_embed_body("Build?", receipt, receipt, &magazine_index());
    let blocks = v2_blocks(&body);
    assert_eq!(blocks[1], shown);
    assert_eq!(blocks[2], shown);
    assert_eq!(
        direct_brain_text(receipt, receipt, &magazine_index()),
        format!("{shown}\n\n{shown}")
    );
    assert_eq!(
        direct_brain_text("Nimm „Erweitertes Magazin“.", "", &magazine_index()),
        "Nimm „<:dli_em:2> Extended Magazine“."
    );
}

#[tokio::test]
async fn a_brain_timeout_is_answered_and_the_next_question_still_runs() {
    let (mut handler, answerer) = direct_test_handler();
    handler.answer_timeout = Duration::from_millis(100);
    handler.answerer = Arc::new(PendingGuideAnswerer::default());
    let replies = RecordingBrainReplies::default();
    let first = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
    handler
        .handle_message_event_with_replies(&first, 42, &replies)
        .await;
    handler.answer_timeout = Duration::from_secs(60);
    handler.answerer = answerer.clone();
    let mut second = test_message_event(Some(1), "<@42> Und welche Items?");
    second.message_id = 3;
    handler
        .handle_message_event_with_replies(&second, 42, &replies)
        .await;
    let texts: Vec<String> = replies
        .sent
        .lock()
        .await
        .iter()
        .map(|(_, _, body)| brain_v2_text(body))
        .collect();
    assert_eq!(
        texts,
        vec![dl_brain::BRAIN_TIMEOUT_TEXT, "Antwort: Und welche Items?"]
    );
    let conversations = handler.conversations.lock().await;
    let turns = &conversations.entries[&(1, 1, 3)].turns;
    assert_eq!(turns[0].answer, dl_brain::BRAIN_TIMEOUT_TEXT);
}

#[test]
fn brain_heading_truncation_bleibt_char_boundary_sicher() {
    let heading = brain_answer_heading(&"ä".repeat(BRAIN_EMBED_TITLE_QUESTION_LIMIT + 5));
    assert_eq!(
        heading.chars().count(),
        "### ".chars().count() + BRAIN_EMBED_TITLE_QUESTION_LIMIT
    );
    assert!(heading.ends_with('…'));

    let text = truncate_brain_chars(
        &"ä".repeat(BRAIN_V2_TEXT_LIMIT + 1),
        BRAIN_V2_TEXT_LIMIT,
        " …",
    );
    assert_eq!(text.chars().count(), BRAIN_V2_TEXT_LIMIT);
    assert!(text.ends_with(" …"));
}

#[test]
fn brain_allowlist_invalid_config_wird_deny_all() {
    assert!(parse_brain_channel_allowlist(" \n\t").is_none());
    assert!(parse_brain_channel_allowlist("#brain, nope").is_none());
    assert!(parse_brain_channel_allowlist("0").is_none());
    assert!(parse_brain_channel_allowlist("123, nope, 456").is_none());
    assert!(parse_brain_channel_allowlist("123, 0, 456").is_none());

    let parsed = parse_brain_channel_allowlist("123, 456")
        .unwrap_or_else(|| panic!("valid IDs should be kept"));
    assert_eq!(parsed, HashSet::from([123, 456]));
}

#[test]
fn brain_public_message_body_deaktiviert_mentions() {
    let body = brain_public_message_body("@everyone <@123> <@&456>");

    assert_brain_v2(&body);
    assert_eq!(brain_v2_text(&body), "@everyone <@123> <@&456>");
    assert_eq!(
        body.get("allowed_mentions"),
        Some(&json!({ "parse": [], "replied_user": false }))
    );
}

#[tokio::test]
async fn support_ownership_predicate_cache_matrix_hat_exakt_einen_owner() {
    use dl_community::{concierge::ConciergePort as _, faq::FaqPort as _};

    // Kein Dispatcher-Harness: Diese Matrix kombiniert die echten Cache-Prädikate.
    // Die Brain-Entry-Points deckt der Test `brain_deny_vermeidet_message_und_interaction_io` separat.
    let guild_id = crate::onboardglue::MAIN_GUILD_ID;
    let support_id = dl_community::concierge::SERVER_BOT_FRAGEN_CHANNEL_ID;
    let faq_id = 100;
    let concierge_id = 101;
    let gameplay_id = 102;
    let mut support_channel = serenity::all::GuildChannel::default();
    support_channel.id = ChannelId::new(support_id);
    support_channel.guild_id = GuildId::new(guild_id);
    let mut gameplay_channel = serenity::all::GuildChannel::default();
    gameplay_channel.id = ChannelId::new(gameplay_id);
    gameplay_channel.guild_id = GuildId::new(guild_id);
    let adapter = test_adapter_with_channels(
        guild_id,
        vec![
            support_channel,
            private_text_channel(guild_id, faq_id, 42, None),
            private_text_channel(guild_id, concierge_id, 42, Some("dl-concierge-owner:42")),
            gameplay_channel,
        ],
    );
    let faq = FaqGlue {
        adapter: adapter.clone(),
        asker_scope: crate::asker_scope::AskerScopeLimits::default(),
    };
    let concierge = ConciergeGlue {
        adapter,
        asker_scope: crate::asker_scope::AskerScopeLimits::default(),
    };
    let retriever_calls = Arc::new(AtomicUsize::new(0));
    let answerer_calls = Arc::new(AtomicUsize::new(0));
    let brain = test_brain_handler(
        Some(HashSet::from([gameplay_id])),
        retriever_calls.clone(),
        answerer_calls.clone(),
    );
    let mut brain_calls = Vec::new();

    for (label, channel_id) in [
        ("Support", support_id),
        ("FAQ", faq_id),
        ("Concierge-Fallback", concierge_id),
        ("Gameplay", gameplay_id),
    ] {
        let brain_owner = brain.channel_allowed(channel_id);
        let owners = [
            channel_id == support_id,
            faq.private_faq_channel_owned_by_user(guild_id, channel_id, 42)
                .await,
            concierge
                .private_channel_owned_by_user(
                    guild_id,
                    channel_id,
                    42,
                    dl_community::faq::FAQ_CATEGORY_ID,
                )
                .await,
            brain_owner,
        ];
        assert_eq!(
            owners.into_iter().filter(|owned| *owned).count(),
            1,
            "{label}: {owners:?}"
        );
        if brain_owner {
            let context = dl_brain::DiscordQueryContext {
                user_id: 42,
                allow_discord_reads: true,
                answer_context: None,
                images: dl_brain::AttachedImages::default(),
                readable_channel_ids: std::collections::BTreeSet::new(),
                asked_in_channel_id: Some(42),
                voiced: false,
                message: None,
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            let _ = brain
                .outcome_for_question("Abrams?", context, 0, deadline)
                .await;
        }
        brain_calls.push((
            retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
            answerer_calls.load(std::sync::atomic::Ordering::Relaxed),
        ));
    }

    assert_eq!(brain_calls, vec![(0, 0), (0, 0), (0, 0), (1, 1)]);
}
