use crate::guild_gate::{GuildGate, Registration, Scope};
use crate::guild_scope::GuildScope;
use std::panic::Location;
use std::sync::{Mutex, PoisonError};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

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

pub trait GatedEvent: Clone + Sized + sealed::Sealed {
    fn reaches_home_lane(&self, direct_messages: bool) -> bool;
    fn admitted(self, gate: &GuildGate, scope: Scope) -> Option<Self>;
}

mod sealed {
    pub trait Sealed {}
}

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

fn admit_guild<T>(event: T, guild_id: u64, gate: &GuildGate, scope: Scope) -> Option<T> {
    gate.enforce(guild_id, scope).is_ok().then_some(event)
}

macro_rules! server_events {
    ($($event:ty => |$value:ident| $guild:expr;)*) => {
        $(
            impl sealed::Sealed for $event {}

            impl GatedEvent for $event {
                fn reaches_home_lane(&self, _direct_messages: bool) -> bool {
                    true
                }

                fn admitted(self, gate: &GuildGate, scope: Scope) -> Option<Self> {
                    let $value = &self;
                    let guild_id = $guild;
                    admit_guild(self, guild_id, gate, scope)
                }
            }
        )*
    };
}

macro_rules! private_capable_events {
    ($($event:ty;)*) => {
        $(
            impl sealed::Sealed for $event {}

            impl GatedEvent for $event {
                fn reaches_home_lane(&self, direct_messages: bool) -> bool {
                    direct_messages || self.guild_id.is_some()
                }

                fn admitted(self, gate: &GuildGate, scope: Scope) -> Option<Self> {
                    let guild_id = self.guild_id?;
                    admit_guild(self, guild_id, gate, scope)
                }
            }
        )*
    };
}

server_events! {
    VoiceEvent => |event| event.guild_id();
    ChannelEvent => |event| event.guild_id();
    MemberEvent => |event| event.guild_id();
    RoleEvent => |event| event.guild_id();
    PresenceEvent => |event| event.guild_id;
    MessageRevisionEvent => |event| event.guild_id;
    MessageDeleteEvent => |event| event.guild_id;
}

private_capable_events! {
    MessageEvent;
    InteractionEvent;
}

impl sealed::Sealed for GatewayEvent {}

impl GatedEvent for GatewayEvent {
    fn reaches_home_lane(&self, _direct_messages: bool) -> bool {
        true
    }

    fn admitted(self, gate: &GuildGate, scope: Scope) -> Option<Self> {
        match self {
            Self::Ready { .. } => None,
            Self::CacheReady { mut guild_ids } => {
                guild_ids.retain(|&guild_id| gate.enforce(guild_id, scope).is_ok());
                (!guild_ids.is_empty()).then_some(Self::CacheReady { guild_ids })
            }
            Self::GuildReloaded { guild_id } => {
                admit_guild(Self::GuildReloaded { guild_id }, guild_id, gate, scope)
            }
        }
    }
}

struct Lanes<T> {
    home: broadcast::Sender<T>,
    foreign: broadcast::Sender<T>,
}

impl<T: GatedEvent> Lanes<T> {
    fn new() -> Self {
        Self {
            home: broadcast::channel(CHANNEL_CAPACITY).0,
            foreign: broadcast::channel(CHANNEL_CAPACITY).0,
        }
    }

    fn subscribe(
        &self,
        gate: Option<&GuildGate>,
        scope: Scope,
        stream: &'static str,
    ) -> ScopedReceiver<T> {
        let foreign = gate
            .filter(|_| scope.listens_abroad())
            .map(|gate| ForeignLane {
                events: self.foreign.subscribe(),
                gate: gate.clone(),
            });
        ScopedReceiver {
            home: self.home.subscribe(),
            home_closed: false,
            foreign,
            scope,
            direct_messages: false,
            stream,
        }
    }
}

struct ForeignLane<T> {
    events: broadcast::Receiver<T>,
    gate: GuildGate,
}

pub struct ScopedReceiver<T> {
    home: broadcast::Receiver<T>,
    home_closed: bool,
    foreign: Option<ForeignLane<T>>,
    scope: Scope,
    direct_messages: bool,
    stream: &'static str,
}

fn report_foreign_lag(stream: &'static str, scope: Scope, missed: u64) {
    tracing::warn!(
        stream,
        scope = scope.label(),
        missed,
        "events from other servers were skipped"
    );
}

impl<T: GatedEvent> ScopedReceiver<T> {
    pub fn with_direct_messages(mut self) -> Self {
        self.direct_messages = true;
        self
    }

    pub async fn recv(&mut self) -> Result<T, RecvError> {
        loop {
            let Some(foreign) = &mut self.foreign else {
                let event = self.home.recv().await?;
                if event.reaches_home_lane(self.direct_messages) {
                    return Ok(event);
                }
                continue;
            };
            tokio::select! {
                biased;
                received = self.home.recv(), if !self.home_closed => match received {
                    Ok(event) => {
                        if event.reaches_home_lane(self.direct_messages) {
                            return Ok(event);
                        }
                    }
                    Err(RecvError::Closed) => self.home_closed = true,
                    Err(lagged) => return Err(lagged),
                },
                received = foreign.events.recv() => match received {
                    Ok(event) => {
                        if let Some(event) = event.admitted(&foreign.gate, self.scope) {
                            return Ok(event);
                        }
                    }
                    Err(RecvError::Lagged(missed)) => {
                        report_foreign_lag(self.stream, self.scope, missed);
                    }
                    Err(RecvError::Closed) => self.foreign = None,
                },
            }
        }
    }

    pub fn try_recv(&mut self) -> Result<T, TryRecvError> {
        loop {
            match self.home.try_recv() {
                Ok(event) => {
                    if event.reaches_home_lane(self.direct_messages) {
                        return Ok(event);
                    }
                }
                Err(state @ (TryRecvError::Empty | TryRecvError::Closed)) => {
                    return self.try_recv_foreign().ok_or(state);
                }
                Err(lagged) => return Err(lagged),
            }
        }
    }

    fn try_recv_foreign(&mut self) -> Option<T> {
        let foreign = self.foreign.as_mut()?;
        loop {
            match foreign.events.try_recv() {
                Ok(event) => {
                    if let Some(event) = event.admitted(&foreign.gate, self.scope) {
                        return Some(event);
                    }
                }
                Err(TryRecvError::Lagged(missed)) => {
                    report_foreign_lag(self.stream, self.scope, missed);
                }
                Err(TryRecvError::Empty | TryRecvError::Closed) => return None,
            }
        }
    }

    pub fn resubscribe(&self) -> Self {
        Self {
            home: self.home.resubscribe(),
            home_closed: false,
            foreign: self.foreign.as_ref().map(|foreign| ForeignLane {
                events: foreign.events.resubscribe(),
                gate: foreign.gate.clone(),
            }),
            scope: self.scope,
            direct_messages: self.direct_messages,
            stream: self.stream,
        }
    }
}

pub struct Dispatcher {
    home: u64,
    gate: Option<GuildGate>,
    voice: Lanes<VoiceEvent>,
    messages: Lanes<MessageEvent>,
    message_edits: Lanes<MessageEvent>,
    message_revisions: Lanes<MessageRevisionEvent>,
    message_deletes: Lanes<MessageDeleteEvent>,
    members: Lanes<MemberEvent>,
    roles: Lanes<RoleEvent>,
    channels: Lanes<ChannelEvent>,
    interactions: Lanes<InteractionEvent>,
    gateway: Lanes<GatewayEvent>,
    presence: Lanes<PresenceEvent>,
    registrations: Mutex<Vec<Registration>>,
}

impl Dispatcher {
    pub fn new(scope: GuildScope) -> Self {
        Self::build(scope.home(), None)
    }

    pub fn gated(gate: GuildGate) -> Self {
        Self::build(gate.home(), Some(gate))
    }

    fn build(home: u64, gate: Option<GuildGate>) -> Self {
        Self {
            home,
            gate,
            voice: Lanes::new(),
            messages: Lanes::new(),
            message_edits: Lanes::new(),
            message_revisions: Lanes::new(),
            message_deletes: Lanes::new(),
            members: Lanes::new(),
            roles: Lanes::new(),
            channels: Lanes::new(),
            interactions: Lanes::new(),
            gateway: Lanes::new(),
            presence: Lanes::new(),
            registrations: Mutex::default(),
        }
    }

    pub fn home(&self) -> u64 {
        self.home
    }

    pub fn gate(&self) -> Option<&GuildGate> {
        self.gate.as_ref()
    }

    pub(crate) fn registrations(&self) -> Vec<Registration> {
        self.registrations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn register(&self, scope: Scope, call: &str, stream: &str, at: &Location<'_>) {
        self.registrations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Registration::new(scope, call, stream, at));
    }

    pub fn serves(&self, guild_id: u64) -> bool {
        guild_id == self.home
            || self
                .gate
                .as_ref()
                .is_some_and(|gate| gate.is_active(guild_id))
    }

    #[track_caller]
    pub fn subscribe_voice(&self, scope: Scope) -> ScopedReceiver<VoiceEvent> {
        self.register(scope, "subscribe", "voice", Location::caller());
        self.voice.subscribe(self.gate.as_ref(), scope, "voice")
    }

    #[track_caller]
    pub fn subscribe_messages(&self, scope: Scope) -> ScopedReceiver<MessageEvent> {
        self.register(scope, "subscribe", "messages", Location::caller());
        self.messages
            .subscribe(self.gate.as_ref(), scope, "messages")
    }

    #[track_caller]
    pub fn subscribe_message_edits(&self, scope: Scope) -> ScopedReceiver<MessageEvent> {
        self.register(scope, "subscribe", "message_edits", Location::caller());
        self.message_edits
            .subscribe(self.gate.as_ref(), scope, "message_edits")
    }

    #[track_caller]
    pub fn subscribe_message_revisions(
        &self,
        scope: Scope,
    ) -> ScopedReceiver<MessageRevisionEvent> {
        self.register(scope, "subscribe", "message_revisions", Location::caller());
        self.message_revisions
            .subscribe(self.gate.as_ref(), scope, "message_revisions")
    }

    #[track_caller]
    pub fn subscribe_message_deletes(&self, scope: Scope) -> ScopedReceiver<MessageDeleteEvent> {
        self.register(scope, "subscribe", "message_deletes", Location::caller());
        self.message_deletes
            .subscribe(self.gate.as_ref(), scope, "message_deletes")
    }

    #[track_caller]
    pub fn subscribe_members(&self, scope: Scope) -> ScopedReceiver<MemberEvent> {
        self.register(scope, "subscribe", "members", Location::caller());
        self.members.subscribe(self.gate.as_ref(), scope, "members")
    }

    #[track_caller]
    pub fn subscribe_roles(&self, scope: Scope) -> ScopedReceiver<RoleEvent> {
        self.register(scope, "subscribe", "roles", Location::caller());
        self.roles.subscribe(self.gate.as_ref(), scope, "roles")
    }

    #[track_caller]
    pub fn subscribe_channels(&self, scope: Scope) -> ScopedReceiver<ChannelEvent> {
        self.register(scope, "subscribe", "channels", Location::caller());
        self.channels
            .subscribe(self.gate.as_ref(), scope, "channels")
    }

    #[track_caller]
    pub fn subscribe_interactions(&self, scope: Scope) -> ScopedReceiver<InteractionEvent> {
        self.register(scope, "subscribe", "interactions", Location::caller());
        self.interactions
            .subscribe(self.gate.as_ref(), scope, "interactions")
    }

    #[track_caller]
    pub fn subscribe_gateway(&self, scope: Scope) -> ScopedReceiver<GatewayEvent> {
        self.register(scope, "subscribe", "gateway", Location::caller());
        self.gateway.subscribe(self.gate.as_ref(), scope, "gateway")
    }

    #[track_caller]
    pub fn subscribe_presence(&self, scope: Scope) -> ScopedReceiver<PresenceEvent> {
        self.register(scope, "subscribe", "presence", Location::caller());
        self.presence
            .subscribe(self.gate.as_ref(), scope, "presence")
    }

    fn route<T: GatedEvent>(&self, lanes: &Lanes<T>, guild_id: Option<u64>, event: T) {
        match guild_id {
            Some(guild_id) if guild_id != self.home => {
                if self.serves(guild_id) {
                    let _ = lanes.foreign.send(event);
                }
            }
            _ => {
                let _ = lanes.home.send(event);
            }
        }
    }

    pub fn publish_voice(&self, event: VoiceEvent) {
        self.route(&self.voice, Some(event.guild_id()), event);
    }

    pub fn publish_message(&self, event: MessageEvent) {
        self.route(&self.messages, event.guild_id, event);
    }

    pub fn publish_message_edit(&self, event: MessageEvent) {
        self.route(&self.message_edits, event.guild_id, event);
    }

    pub fn publish_message_revision(&self, event: MessageRevisionEvent) {
        self.route(&self.message_revisions, Some(event.guild_id), event);
    }

    pub fn publish_message_delete(&self, event: MessageDeleteEvent) {
        self.route(&self.message_deletes, Some(event.guild_id), event);
    }

    pub fn publish_member(&self, event: MemberEvent) {
        self.route(&self.members, Some(event.guild_id()), event);
    }

    pub fn publish_channel(&self, event: ChannelEvent) {
        self.route(&self.channels, Some(event.guild_id()), event);
    }

    pub fn publish_interaction(&self, event: InteractionEvent) {
        self.route(&self.interactions, event.guild_id, event);
    }

    pub fn publish_gateway(&self, event: GatewayEvent) {
        match event {
            GatewayEvent::Ready { .. } => self.route(&self.gateway, None, event),
            GatewayEvent::CacheReady { guild_ids } => self.publish_cache_ready(guild_ids),
            GatewayEvent::GuildReloaded { guild_id } => {
                self.route(&self.gateway, Some(guild_id), event);
            }
        }
    }

    fn publish_cache_ready(&self, guild_ids: Vec<u64>) {
        let had_guilds = !guild_ids.is_empty();
        let (home, mut abroad): (Vec<u64>, Vec<u64>) = guild_ids
            .into_iter()
            .partition(|&guild_id| guild_id == self.home);
        abroad.retain(|&guild_id| self.serves(guild_id));
        if !had_guilds || !home.is_empty() {
            let _ = self
                .gateway
                .home
                .send(GatewayEvent::CacheReady { guild_ids: home });
        }
        if !abroad.is_empty() {
            let _ = self
                .gateway
                .foreign
                .send(GatewayEvent::CacheReady { guild_ids: abroad });
        }
    }

    pub fn publish_presence(&self, event: PresenceEvent) {
        self.route(&self.presence, Some(event.guild_id), event);
    }

    pub fn publish_role(&self, event: RoleEvent) {
        self.route(&self.roles, Some(event.guild_id()), event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dl_core::feature_key::FeatureKey;

    const HOME: u64 = 20;
    const ABROAD: u64 = 10;
    const ACTIVITY: Scope = Scope::Feature(FeatureKey::ActivityStats);

    fn private_message() -> MessageEvent {
        MessageEvent {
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
        }
    }

    #[tokio::test]
    async fn voice_events_erreichen_mehrere_subscriber() {
        let dispatcher = Dispatcher::new(GuildScope::new(1, []));
        let mut a = dispatcher.subscribe_voice(Scope::HomeOnly);
        let mut b = dispatcher.subscribe_voice(ACTIVITY);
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
        dispatcher.publish_message(private_message());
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
        let dispatcher = Dispatcher::new(GuildScope::new(HOME, []));
        let mut voice = dispatcher.subscribe_voice(ACTIVITY);
        let mut members = dispatcher.subscribe_members(ACTIVITY);
        let mut roles = dispatcher.subscribe_roles(ACTIVITY);
        let mut channels = dispatcher.subscribe_channels(ACTIVITY);
        let mut presence = dispatcher.subscribe_presence(ACTIVITY);
        let mut interactions = dispatcher.subscribe_interactions(ACTIVITY);
        let mut revisions = dispatcher.subscribe_message_revisions(ACTIVITY);
        let mut deletes = dispatcher.subscribe_message_deletes(ACTIVITY);
        let mut gateway = dispatcher.subscribe_gateway(ACTIVITY);
        let mut undeclared = dispatcher.subscribe_interactions(ACTIVITY);
        let mut declared = dispatcher
            .subscribe_interactions(ACTIVITY)
            .with_direct_messages();
        let mut undeclared_messages = dispatcher.subscribe_messages(ACTIVITY);
        let mut declared_messages = dispatcher
            .subscribe_messages(ACTIVITY)
            .with_direct_messages();

        dispatcher.publish_voice(VoiceEvent::Join {
            guild_id: ABROAD,
            user_id: 1,
            channel_id: 2,
        });
        dispatcher.publish_member(MemberEvent::ScreeningCompleted {
            guild_id: ABROAD,
            user_id: 1,
        });
        dispatcher.publish_role(RoleEvent::Gained {
            guild_id: ABROAD,
            user_id: 1,
            role_ids: vec![3],
        });
        dispatcher.publish_channel(ChannelEvent::VoiceChannelUpdated {
            guild_id: ABROAD,
            channel_id: 2,
        });
        dispatcher.publish_presence(PresenceEvent {
            guild_id: ABROAD,
            user_id: 1,
        });
        dispatcher.publish_interaction(interaction(Some(ABROAD)));
        dispatcher.publish_message_revision(MessageRevisionEvent {
            guild_id: ABROAD,
            channel_id: 2,
            message_id: 4,
            author_id: None,
            created_at: None,
            edited_at: chrono::Utc::now(),
            content: None,
            attachments: None,
        });
        dispatcher.publish_message_delete(MessageDeleteEvent {
            guild_id: ABROAD,
            channel_id: 2,
            message_ids: vec![4],
            deleted_at: chrono::Utc::now(),
        });
        dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: vec![ABROAD],
        });
        dispatcher.publish_gateway(GatewayEvent::GuildReloaded { guild_id: ABROAD });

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
        dispatcher.publish_message(private_message());
        dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: vec![ABROAD, HOME],
        });
        assert!(interactions.try_recv().is_err());
        assert!(undeclared.try_recv().is_err());
        assert!(declared.try_recv().is_ok());
        assert!(undeclared_messages.try_recv().is_err());
        assert!(declared_messages.try_recv().is_ok());
        assert!(matches!(
            gateway.try_recv(),
            Ok(GatewayEvent::CacheReady { guild_ids }) if guild_ids == [HOME]
        ));
    }

    fn join(guild_id: u64, user_id: u64) -> VoiceEvent {
        VoiceEvent::Join {
            guild_id,
            user_id,
            channel_id: 1,
        }
    }

    fn joined(event: VoiceEvent) -> (u64, u64) {
        match event {
            VoiceEvent::Join {
                guild_id, user_id, ..
            } => (guild_id, user_id),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_foreign_flood_never_lags_or_reorders_home() {
        let gate = GuildGate::testing(HOME, &[(ABROAD, &[FeatureKey::ActivityStats])]);
        let dispatcher = Dispatcher::gated(gate);
        let mut voice = dispatcher.subscribe_voice(ACTIVITY);
        for user_id in 0..100 {
            dispatcher.publish_voice(join(HOME, user_id));
            for foreign_user in 0..50 {
                dispatcher.publish_voice(join(ABROAD, foreign_user));
            }
        }
        for user_id in 0..100 {
            assert_eq!(joined(voice.recv().await.expect("home")), (HOME, user_id));
        }
        assert_eq!(joined(voice.recv().await.expect("abroad")).0, ABROAD);
    }

    #[tokio::test]
    async fn a_home_lag_is_still_reported() {
        let dispatcher = Dispatcher::gated(GuildGate::testing(HOME, &[]));
        let mut voice = dispatcher.subscribe_voice(ACTIVITY);
        for user_id in 0..2000 {
            dispatcher.publish_voice(join(HOME, user_id));
        }
        assert!(matches!(voice.recv().await, Err(RecvError::Lagged(_))));
    }

    #[tokio::test]
    async fn switching_a_feature_off_closes_a_running_subscriber_at_once() {
        let gate = GuildGate::testing(HOME, &[(ABROAD, &[FeatureKey::ActivityStats])]);
        let dispatcher = Dispatcher::gated(gate.clone());
        let mut voice = dispatcher.subscribe_voice(ACTIVITY);
        dispatcher.publish_voice(join(ABROAD, 1));
        assert_eq!(joined(voice.try_recv().expect("switched on")), (ABROAD, 1));

        dispatcher.publish_voice(join(ABROAD, 2));
        gate.testing_publish(&[(ABROAD, &[])]);
        dispatcher.publish_voice(join(HOME, 3));
        assert_eq!(joined(voice.try_recv().expect("home")), (HOME, 3));
        assert!(matches!(voice.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn home_only_and_bot_owner_never_hear_other_servers() {
        let gate = GuildGate::testing(HOME, &[(ABROAD, &[FeatureKey::ActivityStats])]);
        let dispatcher = Dispatcher::gated(gate);
        let mut home_only = dispatcher.subscribe_voice(Scope::HomeOnly);
        let mut owner = dispatcher.subscribe_voice(Scope::BotOwner);
        let mut always = dispatcher.subscribe_voice(Scope::AlwaysOn);
        dispatcher.publish_voice(join(ABROAD, 1));
        assert!(matches!(home_only.try_recv(), Err(TryRecvError::Empty)));
        assert!(matches!(owner.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(joined(always.recv().await.expect("always on")), (ABROAD, 1));
    }

    #[tokio::test]
    async fn home_passes_every_scope_with_an_empty_and_a_lost_database() {
        let lost = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(
            sqlx::postgres::PgConnectOptions::new()
                .host("127.0.0.1")
                .port(1),
        );
        for gate in [
            GuildGate::new(lost, HOME, None),
            GuildGate::testing(HOME, &[]),
        ] {
            let dispatcher = Dispatcher::gated(gate);
            let scopes = [Scope::HomeOnly, Scope::AlwaysOn, Scope::BotOwner, ACTIVITY];
            let mut receivers: Vec<_> = scopes
                .into_iter()
                .map(|scope| dispatcher.subscribe_voice(scope))
                .collect();
            dispatcher.publish_voice(join(HOME, 1));
            for voice in &mut receivers {
                assert_eq!(joined(voice.recv().await.expect("home")), (HOME, 1));
            }
        }
    }

    #[tokio::test]
    async fn closing_the_dispatcher_drains_both_lanes_and_then_closes() {
        let gate = GuildGate::testing(HOME, &[(ABROAD, &[FeatureKey::ActivityStats])]);
        let dispatcher = Dispatcher::gated(gate);
        let mut voice = dispatcher.subscribe_voice(ACTIVITY);
        dispatcher.publish_voice(join(ABROAD, 1));
        dispatcher.publish_voice(join(HOME, 2));
        drop(dispatcher);
        assert_eq!(joined(voice.recv().await.expect("home")), (HOME, 2));
        assert_eq!(joined(voice.recv().await.expect("abroad")), (ABROAD, 1));
        assert!(matches!(voice.recv().await, Err(RecvError::Closed)));
        assert!(matches!(voice.try_recv(), Err(TryRecvError::Closed)));
    }

    #[tokio::test]
    async fn cache_ready_is_split_by_lane() {
        let gate = GuildGate::testing(HOME, &[(ABROAD, &[FeatureKey::ActivityStats])]);
        let dispatcher = Dispatcher::gated(gate);
        let mut feature = dispatcher.subscribe_gateway(ACTIVITY);
        let mut home_only = dispatcher.subscribe_gateway(Scope::HomeOnly);
        dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: vec![ABROAD, HOME, 99],
        });
        for receiver in [&mut feature, &mut home_only] {
            assert!(matches!(
                receiver.try_recv(),
                Ok(GatewayEvent::CacheReady { guild_ids }) if guild_ids == [HOME]
            ));
        }
        assert!(matches!(
            feature.try_recv(),
            Ok(GatewayEvent::CacheReady { guild_ids }) if guild_ids == [ABROAD]
        ));
        assert!(matches!(home_only.try_recv(), Err(TryRecvError::Empty)));
    }
}
