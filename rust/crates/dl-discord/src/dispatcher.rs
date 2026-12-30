use crate::guild_scope::GuildScope;
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Join {
        guild_id: u64,
        user_id: u64,
        channel_id: u64,
    },
    Leave {
        guild_id: u64,
        user_id: u64,
        channel_id: u64,
    },
    Move {
        guild_id: u64,
        user_id: u64,
        from_channel_id: u64,
        to_channel_id: u64,
    },
    Update {
        guild_id: u64,
        user_id: u64,
        channel_id: u64,
        was_muted: bool,
        is_muted: bool,
    },
}

#[derive(Debug, Clone)]
pub enum ChannelEvent {
    VoiceCategoryChanged {
        guild_id: u64,
        channel_id: u64,
        before_category_id: Option<u64>,
        after_category_id: Option<u64>,
    },
    VoiceChannelUpdated {
        guild_id: u64,
        channel_id: u64,
    },
    VoiceChannelStatusUpdated {
        guild_id: u64,
        channel_id: u64,
        old_status: Option<String>,
        status: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum GatewayEvent {
    Ready { guild_count: usize },
    CacheReady { guild_ids: Vec<u64> },
    GuildReloaded { guild_id: u64 },
}

#[derive(Debug, Clone, Copy)]
pub struct PresenceEvent {
    pub guild_id: u64,
    pub user_id: u64,
}

#[derive(Debug, Clone)]
pub struct InteractionEvent {
    pub guild_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub message_id: Option<u64>,
    pub interaction_id: u64,
    pub user_id: u64,
    pub interaction_kind: &'static str,
    pub route: Option<String>,
    pub occurred_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageAttachment {
    pub url: String,
    pub content_type: String,
    pub filename: String,
}

#[derive(Debug, Clone)]
pub struct MessageRevisionEvent {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub author_id: Option<u64>,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub edited_at: chrono::DateTime<chrono::Utc>,
    pub content: Option<String>,
    pub attachments: Option<Vec<MessageAttachment>>,
}

#[derive(Debug, Clone)]
pub struct MessageDeleteEvent {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_ids: Vec<u64>,
    pub deleted_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone)]
pub struct MessageEvent {
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub message_id: u64,
    pub author_id: u64,
    pub author_display_name: String,
    pub author_is_admin: bool,
    pub author_can_manage_messages: bool,
    pub author_can_manage_guild: bool,
    pub author_is_staff: bool,
    pub author_staff_status_known: bool,
    pub content: String,
    pub message_created_at: chrono::DateTime<chrono::Utc>,
    pub is_reply: bool,
    pub reply_message_id: Option<u64>,
    pub reply_channel_id: Option<u64>,
    pub attachment_count: u32,
    pub image_attachment_count: u32,
    pub image_attachment_urls: Vec<String>,
    pub attachments: Vec<MessageAttachment>,
    pub author_created_at: i64,
    pub author_joined_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub enum MemberEvent {
    Join {
        guild_id: u64,
        user_id: u64,
        display_name: String,
        account_created_at: i64,
        join_position: Option<i64>,
        is_bot: bool,
        metadata: serde_json::Value,
    },
    Remove {
        guild_id: u64,
        user_id: u64,
        display_name: String,
        is_bot: bool,
    },
    Ban {
        guild_id: u64,
        user_id: u64,
        display_name: String,
        is_bot: bool,
    },
    Unban {
        guild_id: u64,
        user_id: u64,
        display_name: String,
        is_bot: bool,
    },
    ScreeningCompleted {
        guild_id: u64,
        user_id: u64,
    },
    NativeOnboardingCompleted {
        guild_id: u64,
        user_id: u64,
    },
}

#[derive(Debug, Clone)]
pub enum RoleEvent {
    Gained {
        guild_id: u64,
        user_id: u64,
        role_ids: Vec<u64>,
    },
    Removed {
        guild_id: u64,
        user_id: u64,
        role_ids: Vec<u64>,
    },
}

pub fn role_events_from_diff(
    guild_id: u64,
    user_id: u64,
    before_roles: &[u64],
    after_roles: &[u64],
) -> Vec<RoleEvent> {
    let gained: Vec<u64> = after_roles
        .iter()
        .copied()
        .filter(|role_id| !before_roles.contains(role_id))
        .collect();
    let removed: Vec<u64> = before_roles
        .iter()
        .copied()
        .filter(|role_id| !after_roles.contains(role_id))
        .collect();

    let mut events = Vec::with_capacity(2);
    if !gained.is_empty() {
        events.push(RoleEvent::Gained {
            guild_id,
            user_id,
            role_ids: gained,
        });
    }
    if !removed.is_empty() {
        events.push(RoleEvent::Removed {
            guild_id,
            user_id,
            role_ids: removed,
        });
    }
    events
}

pub fn member_screening_completed_event(
    guild_id: u64,
    user_id: u64,
    before_pending: bool,
    after_pending: bool,
) -> Option<MemberEvent> {
    if before_pending && !after_pending {
        Some(MemberEvent::ScreeningCompleted { guild_id, user_id })
    } else {
        None
    }
}

const CHANNEL_CAPACITY: usize = 1024;

impl VoiceEvent {
    fn guild_id(&self) -> u64 {
        match self {
            Self::Join { guild_id, .. }
            | Self::Leave { guild_id, .. }
            | Self::Move { guild_id, .. }
            | Self::Update { guild_id, .. } => *guild_id,
        }
    }
}

impl ChannelEvent {
    fn guild_id(&self) -> u64 {
        match self {
            Self::VoiceCategoryChanged { guild_id, .. }
            | Self::VoiceChannelUpdated { guild_id, .. }
            | Self::VoiceChannelStatusUpdated { guild_id, .. } => *guild_id,
        }
    }
}

impl MemberEvent {
    fn guild_id(&self) -> u64 {
        match self {
            Self::Join { guild_id, .. }
            | Self::Remove { guild_id, .. }
            | Self::Ban { guild_id, .. }
            | Self::Unban { guild_id, .. }
            | Self::ScreeningCompleted { guild_id, .. }
            | Self::NativeOnboardingCompleted { guild_id, .. } => *guild_id,
        }
    }
}

impl RoleEvent {
    fn guild_id(&self) -> u64 {
        match self {
            Self::Gained { guild_id, .. } | Self::Removed { guild_id, .. } => *guild_id,
        }
    }
}

pub struct Dispatcher {
    scope: GuildScope,
    voice_tx: broadcast::Sender<VoiceEvent>,
    message_tx: broadcast::Sender<MessageEvent>,
    message_edit_tx: broadcast::Sender<MessageEvent>,
    message_revision_tx: broadcast::Sender<MessageRevisionEvent>,
    message_delete_tx: broadcast::Sender<MessageDeleteEvent>,
    member_tx: broadcast::Sender<MemberEvent>,
    role_tx: broadcast::Sender<RoleEvent>,
    channel_tx: broadcast::Sender<ChannelEvent>,
    interaction_tx: broadcast::Sender<InteractionEvent>,
    gateway_tx: broadcast::Sender<GatewayEvent>,
    presence_tx: broadcast::Sender<PresenceEvent>,
}

impl Dispatcher {
    pub fn new(scope: GuildScope) -> Self {
        let (voice_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (message_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (message_edit_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (message_revision_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (message_delete_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (member_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (role_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (channel_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (interaction_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (gateway_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (presence_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            scope,
            voice_tx,
            message_tx,
            message_edit_tx,
            message_revision_tx,
            message_delete_tx,
            member_tx,
            role_tx,
            channel_tx,
            interaction_tx,
            gateway_tx,
            presence_tx,
        }
    }

    pub fn scope(&self) -> &GuildScope {
        &self.scope
    }

    pub fn subscribe_voice(&self) -> broadcast::Receiver<VoiceEvent> {
        self.voice_tx.subscribe()
    }

    pub fn subscribe_messages(&self) -> broadcast::Receiver<MessageEvent> {
        self.message_tx.subscribe()
    }

    pub fn subscribe_message_edits(&self) -> broadcast::Receiver<MessageEvent> {
        self.message_edit_tx.subscribe()
    }

    pub fn subscribe_message_revisions(&self) -> broadcast::Receiver<MessageRevisionEvent> {
        self.message_revision_tx.subscribe()
    }

    pub fn subscribe_message_deletes(&self) -> broadcast::Receiver<MessageDeleteEvent> {
        self.message_delete_tx.subscribe()
    }

    pub fn subscribe_members(&self) -> broadcast::Receiver<MemberEvent> {
        self.member_tx.subscribe()
    }

    pub fn subscribe_roles(&self) -> broadcast::Receiver<RoleEvent> {
        self.role_tx.subscribe()
    }

    pub fn subscribe_channels(&self) -> broadcast::Receiver<ChannelEvent> {
        self.channel_tx.subscribe()
    }

    pub fn subscribe_interactions(&self) -> broadcast::Receiver<InteractionEvent> {
        self.interaction_tx.subscribe()
    }

    pub fn subscribe_gateway(&self) -> broadcast::Receiver<GatewayEvent> {
        self.gateway_tx.subscribe()
    }

    pub fn subscribe_presence(&self) -> broadcast::Receiver<PresenceEvent> {
        self.presence_tx.subscribe()
    }

    pub fn publish_voice(&self, event: VoiceEvent) {
        if self.scope.allows(event.guild_id()) {
            let _ = self.voice_tx.send(event);
        }
    }

    pub fn publish_message(&self, event: MessageEvent) {
        if self.scope.allows_optional(event.guild_id) {
            let _ = self.message_tx.send(event);
        }
    }

    pub fn publish_message_edit(&self, event: MessageEvent) {
        if self.scope.allows_optional(event.guild_id) {
            let _ = self.message_edit_tx.send(event);
        }
    }

    pub fn publish_message_revision(&self, event: MessageRevisionEvent) {
        if self.scope.allows(event.guild_id) {
            let _ = self.message_revision_tx.send(event);
        }
    }

    pub fn publish_message_delete(&self, event: MessageDeleteEvent) {
        if self.scope.allows(event.guild_id) {
            let _ = self.message_delete_tx.send(event);
        }
    }

    pub fn publish_member(&self, event: MemberEvent) {
        if self.scope.allows(event.guild_id()) {
            let _ = self.member_tx.send(event);
        }
    }

    pub fn publish_channel(&self, event: ChannelEvent) {
        if self.scope.allows(event.guild_id()) {
            let _ = self.channel_tx.send(event);
        }
    }

    pub fn publish_interaction(&self, event: InteractionEvent) {
        if self.scope.allows_optional(event.guild_id) {
            let _ = self.interaction_tx.send(event);
        }
    }

    pub fn publish_gateway(&self, event: GatewayEvent) {
        if let Some(event) = self.scoped_gateway_event(event) {
            let _ = self.gateway_tx.send(event);
        }
    }

    fn scoped_gateway_event(&self, event: GatewayEvent) -> Option<GatewayEvent> {
        match event {
            GatewayEvent::Ready { guild_count } => Some(GatewayEvent::Ready { guild_count }),
            GatewayEvent::CacheReady { guild_ids } => {
                let had_guilds = !guild_ids.is_empty();
                let guild_ids = self.scope.filter(guild_ids);
                (!had_guilds || !guild_ids.is_empty())
                    .then_some(GatewayEvent::CacheReady { guild_ids })
            }
            GatewayEvent::GuildReloaded { guild_id } => self
                .scope
                .allows(guild_id)
                .then_some(GatewayEvent::GuildReloaded { guild_id }),
        }
    }

    pub fn publish_presence(&self, event: PresenceEvent) {
        if self.scope.allows(event.guild_id) {
            let _ = self.presence_tx.send(event);
        }
    }

    pub fn publish_role(&self, event: RoleEvent) {
        if self.scope.allows(event.guild_id()) {
            let _ = self.role_tx.send(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn voice_events_erreichen_mehrere_subscriber() {
        let dispatcher = Dispatcher::new(GuildScope::new(1, []));
        let mut a = dispatcher.subscribe_voice();
        let mut b = dispatcher.subscribe_voice();
        dispatcher.publish_voice(VoiceEvent::Join {
            guild_id: 1,
            user_id: 2,
            channel_id: 3,
        });
        assert!(matches!(
            a.recv().await.expect("a"),
            VoiceEvent::Join { user_id: 2, .. }
        ));
        assert!(matches!(
            b.recv().await.expect("b"),
            VoiceEvent::Join { user_id: 2, .. }
        ));
    }

    #[tokio::test]
    async fn publish_ohne_subscriber_ist_ok() {
        let dispatcher = Dispatcher::new(GuildScope::new(1, []));
        dispatcher.publish_message(MessageEvent {
            guild_id: None,
            channel_id: 1,
            message_id: 2,
            author_id: 3,
            author_display_name: "x".into(),
            author_is_admin: false,
            author_can_manage_messages: false,
            author_can_manage_guild: false,
            author_is_staff: false,
            author_staff_status_known: true,
            content: "hallo".into(),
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
        });
    }

    #[test]
    fn rollen_diff_liefert_gain_und_remove_events() {
        let events = role_events_from_diff(1, 2, &[10, 20, 30], &[20, 30, 40]);
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[0],
            RoleEvent::Gained {
                guild_id: 1,
                user_id: 2,
                ref role_ids,
            } if role_ids == &[40]
        ));
        assert!(matches!(
            events[1],
            RoleEvent::Removed {
                guild_id: 1,
                user_id: 2,
                ref role_ids,
            } if role_ids == &[10]
        ));
    }

    #[test]
    fn pending_transition_liefert_screening_completed_event() {
        let event = member_screening_completed_event(1, 2, true, false);
        assert!(matches!(
            event,
            Some(MemberEvent::ScreeningCompleted {
                guild_id: 1,
                user_id: 2,
            })
        ));
        assert!(member_screening_completed_event(1, 2, false, false).is_none());
        assert!(member_screening_completed_event(1, 2, true, true).is_none());
    }

    fn interaction(guild_id: Option<u64>) -> InteractionEvent {
        InteractionEvent {
            guild_id,
            channel_id: None,
            message_id: None,
            interaction_id: 1,
            user_id: 1,
            interaction_kind: "command",
            route: None,
            occurred_at: 0,
        }
    }

    #[tokio::test]
    async fn foreign_events_reach_no_subscriber_while_direct_messages_do() {
        const HOME: u64 = 20;
        const FOREIGN: u64 = 10;
        let dispatcher = Dispatcher::new(GuildScope::new(HOME, []));
        let mut voice = dispatcher.subscribe_voice();
        let mut members = dispatcher.subscribe_members();
        let mut roles = dispatcher.subscribe_roles();
        let mut channels = dispatcher.subscribe_channels();
        let mut presence = dispatcher.subscribe_presence();
        let mut interactions = dispatcher.subscribe_interactions();
        let mut revisions = dispatcher.subscribe_message_revisions();
        let mut deletes = dispatcher.subscribe_message_deletes();
        let mut gateway = dispatcher.subscribe_gateway();

        dispatcher.publish_voice(VoiceEvent::Join {
            guild_id: FOREIGN,
            user_id: 1,
            channel_id: 2,
        });
        dispatcher.publish_member(MemberEvent::ScreeningCompleted {
            guild_id: FOREIGN,
            user_id: 1,
        });
        dispatcher.publish_role(RoleEvent::Gained {
            guild_id: FOREIGN,
            user_id: 1,
            role_ids: vec![3],
        });
        dispatcher.publish_channel(ChannelEvent::VoiceChannelUpdated {
            guild_id: FOREIGN,
            channel_id: 2,
        });
        dispatcher.publish_presence(PresenceEvent {
            guild_id: FOREIGN,
            user_id: 1,
        });
        dispatcher.publish_interaction(interaction(Some(FOREIGN)));
        dispatcher.publish_message_revision(MessageRevisionEvent {
            guild_id: FOREIGN,
            channel_id: 2,
            message_id: 4,
            author_id: None,
            created_at: None,
            edited_at: chrono::Utc::now(),
            content: None,
            attachments: None,
        });
        dispatcher.publish_message_delete(MessageDeleteEvent {
            guild_id: FOREIGN,
            channel_id: 2,
            message_ids: vec![4],
            deleted_at: chrono::Utc::now(),
        });
        dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: vec![FOREIGN],
        });
        dispatcher.publish_gateway(GatewayEvent::GuildReloaded { guild_id: FOREIGN });

        assert!(voice.try_recv().is_err());
        assert!(members.try_recv().is_err());
        assert!(roles.try_recv().is_err());
        assert!(channels.try_recv().is_err());
        assert!(presence.try_recv().is_err());
        assert!(interactions.try_recv().is_err());
        assert!(revisions.try_recv().is_err());
        assert!(deletes.try_recv().is_err());
        assert!(gateway.try_recv().is_err());

        dispatcher.publish_interaction(interaction(None));
        dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: vec![FOREIGN, HOME],
        });
        assert!(interactions.try_recv().is_ok());
        assert!(matches!(
            gateway.try_recv(),
            Ok(GatewayEvent::CacheReady { guild_ids }) if guild_ids == [HOME]
        ));
    }
}
