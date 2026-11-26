//! Actual Bots caller -> pinned Brain router -> actual invite-turn producer.
//! Only model generation and Discord delivery are substituted. No real effects.
use brain_api::{router, ApiService};
use brain_contracts::{
    bot_conversation::GeneratedReply,
    bot_tasks::{
        BotCapability, ConversationPort, ConversationPrompt, DeliveryTarget, DiscordDelivery,
        DiscordDeliveryPort, ProviderIssue, TaskFailure, TaskUsage,
    },
    AnswerResponse, AuthorizedContext, Budget, ProviderEgress, PublicScope, Query, RequestDeadline,
};
use brain_kernel::AnswerKernelPort;
use brain_policy::{AuthGrant, CredentialRegistry, PolicyEngine};
use dl_brain::{
    brain_api::BrainApiAnswerer, AiAnswerer, AttachedImages, ConversationReply,
    DiscordConversation, DiscordConversationRequest, InviteIntent, InviteLoungeUpdate,
    InviteMemberState, InviteNotice, InviteRequestPhase, InviteTurn, InviteTurnAction,
    NoticeTarget,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

struct NoRetrieval;
impl AnswerKernelPort for NoRetrieval {
    fn answer(&self, _: &Query, _: &AuthorizedContext) -> AnswerResponse {
        panic!("invite task must not fall back to retrieval")
    }
    fn answer_for_publication(&self, _: &Query, _: &AuthorizedContext) -> AnswerResponse {
        panic!("invite task must not fall back to publication")
    }
}
struct Model {
    calls: Arc<Mutex<usize>>,
    result: Result<&'static str, TaskFailure>,
}
impl ConversationPort for Model {
    fn readiness(&self) -> Result<(), ProviderIssue> {
        Ok(())
    }
    fn generate(
        &self,
        _: &ConversationPrompt,
        _: &RequestDeadline,
    ) -> Result<GeneratedReply, TaskFailure> {
        *self.calls.lock().expect("fixture model calls") += 1;
        Ok(GeneratedReply {
            text: self.result?.into(),
            model: "fixture".into(),
            usage: TaskUsage::default(),
        })
    }
}
struct Delivery {
    calls: Arc<Mutex<Vec<DiscordDelivery>>>,
    result: Result<Option<u64>, TaskFailure>,
}
impl DiscordDeliveryPort for Delivery {
    fn deliver(
        &self,
        delivery: &DiscordDelivery,
        _: &RequestDeadline,
    ) -> Result<Option<u64>, TaskFailure> {
        self.calls
            .lock()
            .expect("fixture delivery calls")
            .push(delivery.clone());
        self.result
    }
}
struct Stop(tokio::task::JoinHandle<()>);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn request(task: DiscordConversation) -> DiscordConversationRequest {
    DiscordConversationRequest {
        guild_id: Some(11),
        channel_id: 12,
        user_id: 13,
        task,
        images: AttachedImages::default(),
    }
}
fn turn(phase: InviteRequestPhase) -> DiscordConversation {
    DiscordConversation::InviteTurn {
        turn: InviteTurn {
            message: "Noch keine Einladung erhalten".into(),
            recent: vec![],
            reply_to: None,
            member: InviteMemberState {
                phase,
                has_friend_code: true,
                code_in_message: false,
                already_invited: false,
                last_update: None,
            },
        },
    }
}
async fn paired(
    result: Result<&'static str, TaskFailure>,
    delivery: Result<Option<u64>, TaskFailure>,
    allowed: bool,
) -> (
    BrainApiAnswerer,
    Arc<Mutex<usize>>,
    Arc<Mutex<Vec<DiscordDelivery>>>,
    Stop,
) {
    let calls = Arc::new(Mutex::new(0));
    let deliveries = Arc::new(Mutex::new(Vec::new()));
    let scopes = BTreeSet::from([PublicScope::Bot.as_str().into()]);
    let service = ApiService::new(
        PolicyEngine::new(CredentialRegistry::new(vec![AuthGrant::from_secret(
            "fixture-h9-paired",
            "bot",
            "discord",
            scopes.clone(),
            BTreeSet::from([ProviderEgress::Public.as_str().into()]),
        )])),
        NoRetrieval,
        "fixture-h9-paired-release",
        3000,
        Budget::default(),
    )
    .with_discord_consumers(BTreeSet::from([("bot".into(), "discord".into())]))
    .with_bot_task_consumers(BTreeMap::from([(
        ("bot".into(), "discord".into()),
        if allowed {
            BTreeSet::from([BotCapability::DiscordInviteLounge])
        } else {
            BTreeSet::new()
        },
    )]))
    .with_conversation(Arc::new(Model {
        calls: calls.clone(),
        result,
    }))
    .with_discord_delivery(Arc::new(Delivery {
        calls: deliveries.clone(),
        result: delivery,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fixture listener");
    let endpoint = format!("http://{}", listener.local_addr().expect("fixture address"));
    let stop = Stop(tokio::spawn(async move {
        axum::serve(listener, router(service))
            .await
            .expect("fixture server")
    }));
    let client = BrainApiAnswerer::new(
        &endpoint,
        "fixture-h9-paired",
        Duration::from_secs(5),
        "paired-h9".into(),
        scopes,
    )
    .expect("actual caller");
    (client, calls, deliveries, stop)
}
#[tokio::test]
async fn paired_h9_actual_producer_to_consumer() {
    const INVITE: &str =
        r#"{"intent":"wants_invite","action":"invite","text":"ignored","confidence":0.9}"#;
    let (client, calls, deliveries, _server) = paired(Ok(INVITE), Ok(Some(77)), true).await;
    let reply = client
        .converse(&request(turn(InviteRequestPhase::None)))
        .await
        .expect("actual decision");
    let ConversationReply::Decided { decision } = reply else {
        panic!("expected decision")
    };
    assert_eq!(decision.intent, InviteIntent::WantsInvite);
    assert_eq!(decision.action, InviteTurnAction::Invite);
    assert_eq!(decision.text, None);
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(deliveries.lock().unwrap().is_empty());

    // Same model intent cannot bypass the current member phase.
    assert_eq!(
        client
            .converse(&request(turn(InviteRequestPhase::InProgress)))
            .await
            .unwrap(),
        ConversationReply::Silent
    );
    assert_eq!(*calls.lock().unwrap(), 2);
    assert!(deliveries.lock().unwrap().is_empty());

    // A decided reply is delivered by the real producer with the bound actor,
    // reply target and original stable idempotency key, not model-supplied IDs.
    let notice = InviteNotice {
        idempotency_key: "fixture-h9:14:reply".into(),
        update: InviteLoungeUpdate::Reply {},
        target: NoticeTarget::Reply {
            channel_id: 12,
            message_id: 14,
        },
        already_invited: false,
        answer: Some("Hier ist die Antwort".into()),
    };
    let task = request(DiscordConversation::InviteNotice {
        notice: notice.clone(),
    });
    for _ in 0..2 {
        assert_eq!(
            client.converse(&task).await.unwrap(),
            ConversationReply::Delivered {
                content: "<@13> Hier ist die Antwort".into(),
                message_id: Some(77)
            }
        );
    }
    let exact = DiscordDelivery::new(
        notice.idempotency_key.clone(),
        DeliveryTarget::Reply {
            channel_id: 12,
            message_id: 14,
        },
        "<@13> Hier ist die Antwort".into(),
    )
    .unwrap();
    assert_eq!(*deliveries.lock().unwrap(), vec![exact.clone(), exact]);
    assert_eq!(
        *calls.lock().unwrap(),
        2,
        "fixed notice must not call model"
    );
    let mut foreign = notice;
    foreign.target = NoticeTarget::Reply {
        channel_id: 999,
        message_id: 14,
    };
    assert!(client
        .converse(&request(DiscordConversation::InviteNotice {
            notice: foreign
        }))
        .await
        .is_err());
    assert_eq!(deliveries.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn paired_h9_actual_producer_terminal_failures() {
    let (client, calls, deliveries, _server) =
        paired(Err(TaskFailure::ProviderUnavailable), Ok(Some(77)), true).await;
    assert!(client
        .converse(&request(turn(InviteRequestPhase::None)))
        .await
        .is_err());
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(deliveries.lock().unwrap().is_empty());
    let (client, calls, deliveries, _server) =
        paired(Ok("<silent>"), Err(TaskFailure::DeliveryRejected), true).await;
    let task = request(DiscordConversation::InviteNotice {
        notice: InviteNotice {
            idempotency_key: "fixture-h9:dm:13".into(),
            update: InviteLoungeUpdate::Confirmed {},
            target: NoticeTarget::DirectMessage {},
            already_invited: true,
            answer: None,
        },
    });
    assert_eq!(
        client.converse(&task).await.unwrap(),
        ConversationReply::Rejected
    );
    assert_eq!(*calls.lock().unwrap(), 0);
    assert_eq!(
        deliveries.lock().unwrap()[0].target(),
        DeliveryTarget::DirectMessage { user_id: 13 }
    );
    let (client, calls, deliveries, _server) = paired(Ok("<silent>"), Ok(Some(77)), false).await;
    assert!(client
        .converse(&request(turn(InviteRequestPhase::None)))
        .await
        .is_err());
    assert_eq!(*calls.lock().unwrap(), 0);
    assert!(deliveries.lock().unwrap().is_empty());
}
