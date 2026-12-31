//! Interaction-Dispatch: Gateway-Interactions → [`InteractionRouter`] → Response.
//!
//! Antwortet über die Raw-HTTP-Endpunkte (JSON statt Builder), damit die
//! deklarativen [`BridgeReply`]-Strukturen 1:1 durchgereicht werden können.
//! Verhalten wie das Python-Original: Antworten, die länger als 2 Sekunden
//! brauchen, werden per Defer + Followup geliefert.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use serenity::all::{
    CommandDataOption, CommandDataOptionValue, CommandInteraction, ComponentInteraction,
    ComponentInteractionDataKind, CreateAttachment, Interaction, ModalInteraction,
};

use crate::adapter::DiscordAdapter;
use crate::guild_gate::{Denied, Language};
use crate::interactions::{
    component_immediate_defer, BridgeInteraction, BridgeReply, ImmediateDefer, InteractionRouter,
    Refusal,
};

/// Discord-Antwort-Typen (Interaction-Callback).
const CB_MESSAGE: u8 = 4;
const CB_DEFER: u8 = 5;
const CB_DEFER_UPDATE: u8 = 6;
/// `UPDATE_MESSAGE` — editiert die Nachricht, an der die Komponente hängt
/// (nur für Button/Select-Interaktionen gültig).
const CB_UPDATE_MESSAGE: u8 = 7;
const CB_MODAL: u8 = 9;
const EPHEMERAL_FLAG: u64 = 64;

const DEFER_THRESHOLD: Duration = Duration::from_secs(2);
const DEFER_HTTP_TIMEOUT: Duration = Duration::from_secs(1);

fn modal_immediate_defer(custom_id: &str, in_dm: bool) -> ImmediateDefer {
    match component_immediate_defer(custom_id) {
        _ if in_dm && custom_id == "tv_prefs_name_limit_modal" => ImmediateDefer::Public,
        ImmediateDefer::Update => ImmediateDefer::Ephemeral,
        other => other,
    }
}

fn defer_callback_payload(immediate_defer: ImmediateDefer) -> Value {
    match immediate_defer {
        ImmediateDefer::Public => json!({ "type": CB_DEFER }),
        ImmediateDefer::Update => json!({ "type": CB_DEFER_UPDATE }),
        ImmediateDefer::None | ImmediateDefer::Ephemeral => {
            json!({ "type": CB_DEFER, "data": { "flags": EPHEMERAL_FLAG } })
        }
    }
}

async fn await_handler_with_bounded_defer<Handler, Defer, Reply, Error>(
    handler: Handler,
    defer: Defer,
    defer_timeout: Duration,
) -> (
    Reply,
    Result<Result<(), Error>, tokio::time::error::Elapsed>,
)
where
    Handler: std::future::Future<Output = Reply>,
    Defer: std::future::Future<Output = Result<(), Error>>,
{
    tokio::join!(handler, tokio::time::timeout(defer_timeout, defer))
}

pub async fn dispatch(
    adapter: &Arc<DiscordAdapter>,
    router: &Arc<InteractionRouter>,
    interaction: &Interaction,
) {
    match interaction {
        Interaction::Command(cmd) => dispatch_command(adapter, router, cmd).await,
        Interaction::Component(component) => dispatch_component(adapter, router, component).await,
        Interaction::Modal(modal) => dispatch_modal(adapter, router, modal).await,
        _ => {}
    }
}

#[derive(Clone, Copy)]
enum Surface {
    Command,
    Component,
}

fn denial_text(reason: Denied, surface: Surface, language: Language) -> &'static str {
    let (german, english) = match reason {
        Denied::HomeOnly => (
            "Diese Funktion gibt es auf diesem Server nicht.",
            "This feature is not available on this server.",
        ),
        Denied::SwitchedOff => (
            "Diese Funktion ist auf diesem Server nicht eingeschaltet.",
            "This feature is not switched on for this server.",
        ),
        Denied::NotInstalled | Denied::Removed => match surface {
            Surface::Component => (
                "Dieser Knopf ist nicht mehr aktiv.",
                "This button is no longer active.",
            ),
            Surface::Command => setup_open_texts(),
        },
        Denied::SetupIncomplete => setup_open_texts(),
        Denied::Paused | Denied::NotEntitled | Denied::BudgetReached => (
            "Die KI-Antworten pausieren gerade.",
            "AI answers are paused right now.",
        ),
        Denied::Outage
        | Denied::Stopped
        | Denied::SchemaNotReady
        | Denied::StoreUnavailable
        | Denied::ForeignDisabled => (
            "Diese Funktion ist gerade nicht verfügbar.",
            "This feature is currently not available.",
        ),
    };
    match language {
        Language::De => german,
        Language::En => english,
    }
}

fn setup_open_texts() -> (&'static str, &'static str) {
    (
        "Der Bot ist auf diesem Server noch nicht eingerichtet. Ein Admin kann das im Dashboard erledigen.",
        "The bot has not been set up on this server yet. An admin can do that in the dashboard.",
    )
}

async fn refuse(
    adapter: &DiscordAdapter,
    interaction_id: u64,
    token: &str,
    surface: Surface,
    refusal: Refusal,
) {
    let reply = BridgeReply::ephemeral_text(denial_text(refusal.reason, surface, refusal.language));
    if let Err(err) = create_response(adapter, interaction_id, token, CB_MESSAGE, &reply).await {
        tracing::warn!(%err, "Ablehnungsantwort fehlgeschlagen");
    }
}

async fn dispatch_command(
    adapter: &Arc<DiscordAdapter>,
    router: &Arc<InteractionRouter>,
    cmd: &CommandInteraction,
) {
    let (qualified_name, mut options) = flatten_command(&cmd.data.name, &cmd.data.options);
    resolve_attachments(&cmd.data.options, &cmd.data.resolved, &mut options);
    let Some(route) = router.command_route(&qualified_name) else {
        tracing::warn!(command = %qualified_name, "Kein Handler für Slash-Command");
        return;
    };
    let guild_id = cmd.guild_id.map(|g| g.get());
    if let Err(refusal) = router.admit(adapter.guild_scope().home(), guild_id, route.scope) {
        refuse(adapter, cmd.id.get(), &cmd.token, Surface::Command, refusal).await;
        return;
    }
    let handler = route.handler.clone();
    let immediate_defer = router.command_immediate_defer(&qualified_name);
    let bridge = BridgeInteraction {
        command: qualified_name,
        options,
        interaction_id: cmd.id.get(),
        user_id: cmd.user.id.get(),
        role_ids: interaction_role_ids(cmd.member.as_deref()),
        author_name: username(&cmd.user),
        author_display_name: interaction_display_name(cmd.member.as_deref(), &cmd.user),
        author_can_manage_roles: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_roles() || p.administrator())
            .unwrap_or(false),
        author_can_moderate_members: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.moderate_members() || p.administrator())
            .unwrap_or(false),
        author_can_ban_members: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.ban_members() || p.administrator())
            .unwrap_or(false),
        author_can_manage_guild: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_guild() || p.administrator())
            .unwrap_or(false),
        author_can_manage_messages: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_messages() || p.administrator())
            .unwrap_or(false),
        author_can_manage_channels: cmd
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_channels() || p.administrator())
            .unwrap_or(false),
        member_present: cmd.member.is_some(),
        guild_id: cmd.guild_id.map(|g| g.get()).unwrap_or(0),
        channel_id: cmd.channel_id.get(),
        ..BridgeInteraction::default()
    };
    respond(
        adapter,
        handler.handle(bridge),
        cmd.id.get(),
        &cmd.token,
        cmd.channel_id.get(),
        false,
        immediate_defer,
    )
    .await;
}

async fn dispatch_component(
    adapter: &Arc<DiscordAdapter>,
    router: &Arc<InteractionRouter>,
    component: &ComponentInteraction,
) {
    let custom_id = component.data.custom_id.to_string();
    let Some(route) = router.component_route(&custom_id) else {
        // Unbekannte custom_ids sind okay — bis zum Voll-Cutover bedient
        // der Python-Bot seine eigenen Views.
        tracing::debug!(%custom_id, "Kein Handler für Komponente");
        return;
    };
    let guild_id = component.guild_id.map(|g| g.get());
    if let Err(refusal) = router.admit(adapter.guild_scope().home(), guild_id, route.scope) {
        refuse(
            adapter,
            component.id.get(),
            &component.token,
            Surface::Component,
            refusal,
        )
        .await;
        return;
    }
    let handler = route.handler.clone();
    let values = match &component.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => {
            values.iter().map(|v| v.to_string()).collect()
        }
        ComponentInteractionDataKind::UserSelect { values } => {
            values.iter().map(|id| id.get().to_string()).collect()
        }
        _ => Vec::new(),
    };
    let immediate_defer = component_immediate_defer(&custom_id);
    let bridge = BridgeInteraction {
        custom_id,
        values,
        interaction_id: component.id.get(),
        user_id: component.user.id.get(),
        role_ids: interaction_role_ids(component.member.as_ref()),
        author_name: username(&component.user),
        author_display_name: interaction_display_name(component.member.as_ref(), &component.user),
        author_can_manage_roles: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_roles() || p.administrator())
            .unwrap_or(false),
        author_can_moderate_members: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.moderate_members() || p.administrator())
            .unwrap_or(false),
        author_can_ban_members: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.ban_members() || p.administrator())
            .unwrap_or(false),
        author_can_manage_guild: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_guild() || p.administrator())
            .unwrap_or(false),
        author_can_manage_messages: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_messages() || p.administrator())
            .unwrap_or(false),
        author_can_manage_channels: component
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_channels() || p.administrator())
            .unwrap_or(false),
        member_present: component.member.is_some(),
        guild_id: component.guild_id.map(|g| g.get()).unwrap_or(0),
        channel_id: component.channel_id.get(),
        message_id: Some(component.message.id.get()),
        ..BridgeInteraction::default()
    };
    respond(
        adapter,
        handler.handle(bridge),
        component.id.get(),
        &component.token,
        component.channel_id.get(),
        true,
        immediate_defer,
    )
    .await;
}

async fn dispatch_modal(
    adapter: &Arc<DiscordAdapter>,
    router: &Arc<InteractionRouter>,
    modal: &ModalInteraction,
) {
    let custom_id = modal.data.custom_id.to_string();
    let Some(route) = router.component_route(&custom_id) else {
        tracing::debug!(%custom_id, "Kein Handler für Modal");
        return;
    };
    let guild_id = modal.guild_id.map(|g| g.get());
    if let Err(refusal) = router.admit(adapter.guild_scope().home(), guild_id, route.scope) {
        refuse(
            adapter,
            modal.id.get(),
            &modal.token,
            Surface::Component,
            refusal,
        )
        .await;
        return;
    }
    let handler = route.handler.clone();
    let immediate_defer = modal_immediate_defer(&custom_id, modal.guild_id.is_none());
    let mut options = std::collections::HashMap::new();
    for row in &modal.data.components {
        for component in &row.components {
            if let serenity::all::ActionRowComponent::InputText(input) = component {
                options.insert(
                    input.custom_id.to_string(),
                    json!(input.value.clone().unwrap_or_default()),
                );
            }
        }
    }
    let bridge = BridgeInteraction {
        custom_id,
        options,
        interaction_id: modal.id.get(),
        user_id: modal.user.id.get(),
        role_ids: interaction_role_ids(modal.member.as_ref()),
        author_name: username(&modal.user),
        author_display_name: interaction_display_name(modal.member.as_ref(), &modal.user),
        author_can_manage_roles: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_roles() || p.administrator())
            .unwrap_or(false),
        author_can_moderate_members: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.moderate_members() || p.administrator())
            .unwrap_or(false),
        author_can_ban_members: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.ban_members() || p.administrator())
            .unwrap_or(false),
        author_can_manage_guild: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_guild() || p.administrator())
            .unwrap_or(false),
        author_can_manage_messages: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_messages() || p.administrator())
            .unwrap_or(false),
        author_can_manage_channels: modal
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map(|p| p.manage_channels() || p.administrator())
            .unwrap_or(false),
        member_present: modal.member.is_some(),
        guild_id: modal.guild_id.map(|g| g.get()).unwrap_or(0),
        channel_id: modal.channel_id.get(),
        message_id: modal.message.as_ref().map(|m| m.id.get()),
        ..BridgeInteraction::default()
    };
    respond(
        adapter,
        handler.handle(bridge),
        modal.id.get(),
        &modal.token,
        modal.channel_id.get(),
        false,
        immediate_defer,
    )
    .await;
}

fn username(user: &serenity::all::User) -> String {
    match user.discriminator {
        Some(d) => format!("{}#{:04}", user.name, d),
        None => user.name.to_string(),
    }
}

fn interaction_role_ids(member: Option<&serenity::all::Member>) -> Vec<u64> {
    member
        .map(|member| member.roles.iter().map(|role| role.get()).collect())
        .unwrap_or_default()
}

fn interaction_display_name(
    member: Option<&serenity::all::Member>,
    user: &serenity::all::User,
) -> String {
    display_name_from_parts(
        member.and_then(|m| m.nick.as_deref()),
        user.global_name.as_deref(),
        &user.name,
    )
}

fn display_name_from_parts(
    member_nick: Option<&str>,
    global_name: Option<&str>,
    username: &str,
) -> String {
    member_nick
        .filter(|name| !name.trim().is_empty())
        .or_else(|| global_name.filter(|name| !name.trim().is_empty()))
        .unwrap_or(username)
        .to_string()
}

/// Subcommands abflachen: ("steam", [links {…}]) → ("steam links", Optionen).
fn flatten_command(
    name: &str,
    options: &[CommandDataOption],
) -> (String, std::collections::HashMap<String, Value>) {
    if let Some(option) = options.first() {
        if let CommandDataOptionValue::SubCommand(inner) = &option.value {
            return (
                format!("{name} {}", option.name),
                inner.iter().map(option_to_pair).collect(),
            );
        }
        if let CommandDataOptionValue::SubCommandGroup(inner) = &option.value {
            let (sub_name, opts) = flatten_command(&option.name, inner);
            return (format!("{name} {sub_name}"), opts);
        }
    }
    (
        name.to_string(),
        options.iter().map(option_to_pair).collect(),
    )
}

fn resolve_attachments(
    source: &[CommandDataOption],
    resolved: &serenity::all::CommandDataResolved,
    target: &mut std::collections::HashMap<String, Value>,
) {
    for option in source {
        match &option.value {
            CommandDataOptionValue::Attachment(id) => {
                let value = resolved
                    .attachments
                    .get(id)
                    .map(|attachment| {
                        json!({
                            "url": attachment.url,
                            "content_type": attachment.content_type,
                        })
                    })
                    .unwrap_or(Value::Null);
                target.insert(option.name.clone(), value);
            }
            CommandDataOptionValue::SubCommand(children)
            | CommandDataOptionValue::SubCommandGroup(children) => {
                resolve_attachments(children, resolved, target)
            }
            _ => {}
        }
    }
}

fn option_to_pair(option: &CommandDataOption) -> (String, Value) {
    let value = match &option.value {
        CommandDataOptionValue::String(s) => json!(s),
        CommandDataOptionValue::Integer(i) => json!(i),
        CommandDataOptionValue::Number(n) => json!(n),
        CommandDataOptionValue::Boolean(b) => json!(b),
        CommandDataOptionValue::User(id) => json!(id.get()),
        CommandDataOptionValue::Channel(id) => json!(id.get()),
        CommandDataOptionValue::Role(id) => json!(id.get()),
        other => json!(format!("{other:?}")),
    };
    (option.name.to_string(), value)
}

fn message_data(reply: &BridgeReply) -> Value {
    let mut data = Map::new();
    if let Some(content) = &reply.content {
        data.insert("content".into(), json!(content));
    }
    if !reply.embeds.is_empty() {
        data.insert("embeds".into(), json!(reply.embeds));
    }
    if let Some(components) = &reply.components {
        data.insert("components".into(), components.clone());
    }
    if let Some(allowed_mentions) = &reply.allowed_mentions {
        data.insert("allowed_mentions".into(), allowed_mentions.clone());
    }
    if let Some(flags) = reply.message_flags {
        data.insert("flags".into(), json!(flags));
    } else if reply.ephemeral {
        data.insert("flags".into(), json!(EPHEMERAL_FLAG));
    }
    if !reply.attachments.is_empty() {
        // Discord ordnet die Multipart-Teile `files[i]` über diese id zu.
        let meta: Vec<Value> = reply
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| json!({ "id": i, "filename": a.filename }))
            .collect();
        data.insert("attachments".into(), json!(meta));
    }
    Value::Object(data)
}

/// In-Memory-Anhänge → serenity-`CreateAttachment` (Multipart erledigt serenity).
fn build_files(reply: &BridgeReply) -> Vec<CreateAttachment> {
    reply
        .attachments
        .iter()
        .map(|a| CreateAttachment::bytes(a.data.clone(), a.filename.clone()))
        .collect()
}

fn modal_data(modal: &crate::interactions::ModalSpec) -> Value {
    json!({
        "custom_id": modal.custom_id,
        "title": modal.title,
        "components": modal.fields.iter().map(|field| {
            let mut input = serde_json::Map::from_iter([
                ("type".to_string(), json!(4)),
                ("custom_id".to_string(), json!(field.custom_id)),
                ("label".to_string(), json!(field.label)),
                (
                    "style".to_string(),
                    json!(if field.paragraph { 2 } else { 1 }),
                ),
                ("placeholder".to_string(), json!(field.placeholder)),
                ("required".to_string(), json!(field.required)),
                ("min_length".to_string(), json!(field.min_length)),
                ("max_length".to_string(), json!(field.max_length)),
            ]);
            if let Some(value) = &field.value {
                input.insert("value".to_string(), json!(value));
            }
            json!({
                "type": 1,
                "components": [input],
            })
        }).collect::<Vec<_>>(),
    })
}

async fn respond(
    adapter: &Arc<DiscordAdapter>,
    handler_future: impl std::future::Future<Output = BridgeReply>,
    interaction_id: u64,
    token: &str,
    channel_id: u64,
    allow_update: bool,
    immediate_defer: ImmediateDefer,
) {
    let http = adapter.http.clone();
    tokio::pin!(handler_future);

    let reply = if immediate_defer != ImmediateDefer::None {
        let defer = defer_callback_payload(immediate_defer);
        let defer_result = tokio::time::timeout(
            DEFER_HTTP_TIMEOUT,
            http.create_interaction_response(interaction_id.into(), token, &defer, Vec::new()),
        )
        .await;
        match defer_result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(%err, "Sofort-Defer fehlgeschlagen"),
            Err(_) => tracing::warn!(
                timeout_ms = DEFER_HTTP_TIMEOUT.as_millis(),
                "Sofort-Defer-HTTP hat Zeitlimit ueberschritten"
            ),
        }
        handler_future.await
    } else {
        match tokio::time::timeout(DEFER_THRESHOLD, &mut handler_future).await {
            Ok(reply) => {
                send_initial(
                    adapter,
                    reply,
                    interaction_id,
                    token,
                    channel_id,
                    allow_update,
                )
                .await;
                return;
            }
            Err(_) => {
                // Defer (ephemeral) — Token bleibt 15 Minuten gültig
                let defer = json!({ "type": CB_DEFER, "data": { "flags": EPHEMERAL_FLAG } });
                let (reply, defer_result) = await_handler_with_bounded_defer(
                    &mut handler_future,
                    http.create_interaction_response(
                        interaction_id.into(),
                        token,
                        &defer,
                        Vec::new(),
                    ),
                    DEFER_HTTP_TIMEOUT,
                )
                .await;
                match defer_result {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => tracing::warn!(%err, "Defer fehlgeschlagen"),
                    Err(_) => tracing::warn!(
                        timeout_ms = DEFER_HTTP_TIMEOUT.as_millis(),
                        "Defer-HTTP hat Zeitlimit ueberschritten"
                    ),
                }
                reply
            }
        }
    };

    if immediate_defer == ImmediateDefer::Public
        && (reply.ephemeral || reply.channel_message.is_some())
        && !clear_public_placeholder(adapter, token).await
        && reply.channel_message.is_none()
    {
        send_private_reply_unavailable(adapter, token).await;
        return;
    }

    if let Some(channel_message) = &reply.channel_message {
        let outcome = send_channel_panel(adapter, channel_id, channel_message).await;
        if let ChannelPanelOutcome::Sent(message_id) = outcome {
            if let Some(hook) = &channel_message.response_message_hook {
                hook.on_response_message(message_id).await;
            }
        }
        let confirmation = json!({
            "content": channel_message_confirmation_text(outcome, &channel_message.confirmation),
            "flags": EPHEMERAL_FLAG,
        });
        if let Err(err) = adapter
            .rest(|http| http.create_followup_message(token, &confirmation, Vec::new()))
            .await
        {
            tracing::warn!(%err, "Followup (Bestätigung) fehlgeschlagen");
        }
        return;
    }
    if reply.modal.is_some() {
        tracing::warn!("Modal nach Defer nicht möglich — Handler-Design prüfen");
        return;
    }
    if immediate_defer == ImmediateDefer::Update && reply.update_message {
        finish_deferred_update(adapter, token, &reply).await;
        return;
    }
    match create_followup(adapter, token, &reply).await {
        Ok(message) => {
            run_response_hook(&reply, message.id.get()).await;
            send_followups(adapter, token, &reply.followups).await;
        }
        Err(err) => {
            tracing::warn!(%err, "Followup fehlgeschlagen");
            if !is_call_timeout(&err) {
                if let Some(fallback) = &reply.fallback {
                    if immediate_defer == ImmediateDefer::Public
                        && !reply.ephemeral
                        && fallback.ephemeral
                        && !clear_public_placeholder(adapter, token).await
                    {
                        send_private_reply_unavailable(adapter, token).await;
                    } else if let Err(fallback_err) =
                        create_followup(adapter, token, fallback).await
                    {
                        tracing::warn!(%fallback_err, "Fallback-Followup fehlgeschlagen");
                    }
                }
            }
        }
    }
}

const MESSAGE_UPDATE_FAILED_TEXT: &str = "Die Nachricht konnte gerade nicht aktualisiert werden. Bitte prüfe den aktuellen Stand, bevor du es noch einmal versuchst.";

async fn finish_deferred_update(adapter: &DiscordAdapter, token: &str, reply: &BridgeReply) {
    let mut result = edit_original(adapter, token, reply).await;
    if let (Err(err), Some(fallback)) = (&result, &reply.fallback) {
        tracing::warn!(%err, "Aufgeschobene Aktualisierung fehlgeschlagen");
        if !is_call_timeout(err) {
            result = edit_original(adapter, token, fallback).await;
        }
    }
    match result {
        Ok(message) => {
            run_response_hook(reply, message.id.get()).await;
            send_followups(adapter, token, &reply.followups).await;
        }
        Err(err) => {
            tracing::warn!(%err, "Nachricht nach dem Aufschub nicht aktualisiert");
            let notice = BridgeReply::ephemeral_text(MESSAGE_UPDATE_FAILED_TEXT);
            if let Err(err) = create_followup(adapter, token, &notice).await {
                tracing::warn!(%err, "Hinweis auf fehlgeschlagene Aktualisierung fehlgeschlagen");
            }
        }
    }
}

#[allow(clippy::result_large_err)]
async fn edit_original(
    adapter: &DiscordAdapter,
    token: &str,
    reply: &BridgeReply,
) -> Result<serenity::all::Message, serenity::Error> {
    let payload = message_data(&BridgeReply {
        ephemeral: false,
        message_flags: reply
            .message_flags
            .map(|flags| flags & !EPHEMERAL_FLAG)
            .filter(|flags| *flags != 0),
        ..reply.clone()
    });
    let files = build_files(reply);
    if files.is_empty() {
        adapter
            .rest(|http| http.edit_original_interaction_response(token, &payload, files))
            .await
    } else {
        adapter
            .rest_upload(|http| http.edit_original_interaction_response(token, &payload, files))
            .await
    }
}

const PRIVATE_REPLY_UNAVAILABLE_TEXT: &str =
    "Die Antwort konnte gerade nicht privat zugestellt werden. Bitte versuch es gleich noch einmal.";

async fn clear_public_placeholder(adapter: &DiscordAdapter, token: &str) -> bool {
    match adapter
        .rest(|http| http.delete_original_interaction_response(token))
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(%err, "Öffentlicher Platzhalter konnte nicht entfernt werden");
            false
        }
    }
}

async fn send_private_reply_unavailable(adapter: &DiscordAdapter, token: &str) {
    let notice = BridgeReply {
        content: Some(PRIVATE_REPLY_UNAVAILABLE_TEXT.to_string()),
        ..BridgeReply::default()
    };
    if let Err(err) = create_followup(adapter, token, &notice).await {
        tracing::warn!(%err, "Hinweis auf nicht zugestellte private Antwort fehlgeschlagen");
    }
}

#[allow(clippy::result_large_err)]
async fn create_followup(
    adapter: &DiscordAdapter,
    token: &str,
    reply: &BridgeReply,
) -> Result<serenity::all::Message, serenity::Error> {
    let payload = message_data(reply);
    let files = build_files(reply);
    if files.is_empty() {
        adapter
            .rest(|http| http.create_followup_message(token, &payload, files))
            .await
    } else {
        adapter
            .rest_upload(|http| http.create_followup_message(token, &payload, files))
            .await
    }
}

#[allow(clippy::result_large_err)]
async fn create_response(
    adapter: &DiscordAdapter,
    interaction_id: u64,
    token: &str,
    cb: u8,
    reply: &BridgeReply,
) -> Result<(), serenity::Error> {
    let response = json!({ "type": cb, "data": message_data(reply) });
    let files = build_files(reply);
    if files.is_empty() {
        adapter
            .rest(|http| {
                http.create_interaction_response(interaction_id.into(), token, &response, files)
            })
            .await
    } else {
        adapter
            .rest_upload(|http| {
                http.create_interaction_response(interaction_id.into(), token, &response, files)
            })
            .await
    }
}

async fn send_followups(adapter: &DiscordAdapter, token: &str, followups: &[BridgeReply]) {
    for followup in followups {
        let Err(err) = create_followup(adapter, token, followup).await else {
            continue;
        };
        tracing::warn!(%err, "Folgenachricht fehlgeschlagen");
        if !is_call_timeout(&err) {
            if let Some(fallback) = &followup.fallback {
                if let Err(fallback_err) = create_followup(adapter, token, fallback).await {
                    tracing::warn!(%fallback_err, "Fallback der Folgenachricht fehlgeschlagen");
                }
            }
        }
        return;
    }
}

const CHANNEL_PANEL_FAILURE_TEXT: &str = "⚠️ Nachricht konnte nicht im Zielkanal gesendet werden.";
const CHANNEL_PANEL_UNCERTAIN_TEXT: &str = "⚠️ Antwort von Discord hat zu lange gedauert. Bitte prüfe zuerst den Zielkanal, bevor du den Befehl erneut ausführst.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelPanelOutcome {
    Sent(u64),
    Uncertain,
    Failed,
}

fn channel_message_confirmation_text(outcome: ChannelPanelOutcome, confirmation: &str) -> &str {
    match outcome {
        ChannelPanelOutcome::Sent(_) => confirmation,
        ChannelPanelOutcome::Uncertain => CHANNEL_PANEL_UNCERTAIN_TEXT,
        ChannelPanelOutcome::Failed => CHANNEL_PANEL_FAILURE_TEXT,
    }
}

fn is_call_timeout(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Other(msg) if *msg == crate::adapter::DISCORD_CALL_TIMEOUT_MESSAGE
    )
}

async fn run_response_hook(reply: &BridgeReply, message_id: u64) {
    if let Some(hook) = &reply.response_message_hook {
        hook.on_response_message(message_id).await;
    }
}

async fn send_initial(
    adapter: &Arc<DiscordAdapter>,
    reply: BridgeReply,
    interaction_id: u64,
    token: &str,
    channel_id: u64,
    allow_update: bool,
) {
    if let Some(modal) = &reply.modal {
        let response = json!({ "type": CB_MODAL, "data": modal_data(modal) });
        if let Err(err) = adapter
            .rest(|http| {
                http.create_interaction_response(
                    interaction_id.into(),
                    token,
                    &response,
                    Vec::new(),
                )
            })
            .await
        {
            tracing::warn!(%err, "Modal-Response fehlgeschlagen");
        }
        return;
    }
    if let Some(channel_message) = &reply.channel_message {
        let outcome = send_channel_panel(adapter, channel_id, channel_message).await;
        if let ChannelPanelOutcome::Sent(message_id) = outcome {
            if let Some(hook) = &channel_message.response_message_hook {
                hook.on_response_message(message_id).await;
            }
        }
        let response = json!({
            "type": CB_MESSAGE,
            "data": {
                "content": channel_message_confirmation_text(outcome, &channel_message.confirmation),
                "flags": EPHEMERAL_FLAG,
            },
        });
        if let Err(err) = adapter
            .rest(|http| {
                http.create_interaction_response(
                    interaction_id.into(),
                    token,
                    &response,
                    Vec::new(),
                )
            })
            .await
        {
            tracing::warn!(%err, "Panel-Bestätigung fehlgeschlagen");
        }
        return;
    }
    let cb = if reply.update_message && allow_update {
        CB_UPDATE_MESSAGE
    } else {
        CB_MESSAGE
    };
    match create_response(adapter, interaction_id, token, cb, &reply).await {
        Ok(()) => {
            if reply.response_message_hook.is_some() {
                match adapter
                    .rest(|http| http.get_original_interaction_response(token))
                    .await
                {
                    Ok(message) => run_response_hook(&reply, message.id.get()).await,
                    Err(err) => {
                        tracing::warn!(%err, "Interaction-Response-ID konnte nicht geladen werden");
                    }
                }
            }
            send_followups(adapter, token, &reply.followups).await;
        }
        Err(err) => {
            tracing::warn!(%err, "Interaction-Response fehlgeschlagen");
            if !is_call_timeout(&err) {
                if let Some(fallback) = &reply.fallback {
                    if let Err(fallback_err) =
                        create_response(adapter, interaction_id, token, cb, fallback).await
                    {
                        tracing::warn!(%fallback_err, "Fallback-Interaction-Response fehlgeschlagen");
                    }
                }
            }
        }
    }
}

async fn send_channel_panel(
    adapter: &Arc<DiscordAdapter>,
    channel_id: u64,
    panel: &crate::interactions::ChannelMessage,
) -> ChannelPanelOutcome {
    let target_channel_id = panel.target_channel_id.unwrap_or(channel_id);
    let mut body = Map::new();
    if let Some(content) = &panel.content {
        body.insert("content".into(), json!(content));
    }
    if !panel.embeds.is_empty() {
        body.insert("embeds".into(), json!(panel.embeds));
    }
    if let Some(components) = &panel.components {
        body.insert("components".into(), components.clone());
    }
    if let Some(message_id) = panel.edit_message_id {
        match adapter
            .edit_raw_public(target_channel_id, message_id, &body)
            .await
        {
            Ok(()) => return ChannelPanelOutcome::Sent(message_id),
            Err(err) => {
                let status = panel_edit_status_code(&err);
                tracing::warn!(%err, ?status, target_channel_id, message_id, "Panel-Edit fehlgeschlagen");
                if is_call_timeout(&err) {
                    return ChannelPanelOutcome::Uncertain;
                }
                if !should_repost_after_panel_edit_error(&err) {
                    return ChannelPanelOutcome::Failed;
                }
            }
        }
    }
    match adapter.send_raw_bounded(target_channel_id, &body).await {
        Ok(message_id) => ChannelPanelOutcome::Sent(message_id),
        Err(err) => {
            tracing::warn!(%err, channel_id = target_channel_id, "Panel-Post fehlgeschlagen");
            if err.contains(crate::adapter::DISCORD_CALL_TIMEOUT_MESSAGE) {
                ChannelPanelOutcome::Uncertain
            } else {
                ChannelPanelOutcome::Failed
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelEditFailure {
    NotFound,
    Other,
}

fn classify_panel_edit_status(status: Option<u16>) -> PanelEditFailure {
    match status {
        Some(404) => PanelEditFailure::NotFound,
        _ => PanelEditFailure::Other,
    }
}

pub fn is_panel_edit_not_found_status(status: Option<u16>) -> bool {
    matches!(
        classify_panel_edit_status(status),
        PanelEditFailure::NotFound
    )
}

pub fn should_repost_after_panel_edit_error(err: &serenity::Error) -> bool {
    is_panel_edit_not_found_status(panel_edit_status_code(err))
}

pub fn panel_edit_status_code(err: &serenity::Error) -> Option<u16> {
    match err {
        serenity::Error::Http(http_err) => http_err.status_code().map(|status| status.as_u16()),
        _ => None,
    }
}

/// Slash-Commands syncen (Bulk-Overwrite). Guild-scoped wenn guild_id gesetzt.
pub async fn sync_commands(
    adapter: &DiscordAdapter,
    router: &InteractionRouter,
    guild_id: Option<u64>,
) -> Result<usize, Box<serenity::Error>> {
    let definitions = router.command_definitions();
    let count = definitions.len();
    let payload = json!(definitions);
    match guild_id {
        Some(guild_id) => {
            adapter
                .rest(|http| http.create_guild_commands(guild_id.into(), &payload))
                .await?;
        }
        None => {
            adapter
                .rest(|http| http.create_global_commands(&payload))
                .await?;
        }
    }
    Ok(count)
}

pub type CommandKey = (String, u64);

pub fn command_key(definition: &Value) -> Option<CommandKey> {
    let name = definition.get("name")?.as_str()?.to_string();
    let kind = definition.get("type").and_then(Value::as_u64).unwrap_or(1);
    Some((name, kind))
}

fn normalized_permissions(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(raw)) => Value::String(raw.clone()),
        Some(Value::Number(raw)) => Value::String(raw.to_string()),
        _ => Value::Null,
    }
}

fn normalized_description(definition: &Value) -> String {
    definition
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| *c != '\n' && *c != '\r')
        .collect::<String>()
        .trim()
        .to_string()
}

fn normalized_choices(option: &Value) -> Value {
    let choices = option
        .get("choices")
        .and_then(Value::as_array)
        .map(|choices| {
            choices
                .iter()
                .map(|choice| json!([choice.get("name"), choice.get("value")]))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Value::Array(choices)
}

fn normalized_options(definition: &Value) -> Value {
    let options = definition
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .map(|option| {
                    json!({
                        "type": option.get("type").and_then(Value::as_u64),
                        "name": option.get("name").and_then(Value::as_str),
                        "description": normalized_description(option),
                        "required": option.get("required").and_then(Value::as_bool).unwrap_or(false),
                        "autocomplete": option.get("autocomplete").and_then(Value::as_bool).unwrap_or(false),
                        "choices": normalized_choices(option),
                        "options": normalized_options(option),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Value::Array(options)
}

pub fn command_signature(definition: &Value) -> Value {
    json!({
        "description": normalized_description(definition),
        "default_member_permissions": normalized_permissions(definition.get("default_member_permissions")),
        "options": normalized_options(definition),
    })
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct CommandPlan {
    pub missing: Vec<Value>,
    pub drifted: Vec<String>,
}

pub fn plan_missing_commands(definitions: Vec<Value>, registered: &[Value]) -> CommandPlan {
    let registered: HashMap<CommandKey, &Value> = registered
        .iter()
        .filter_map(|command| command_key(command).map(|key| (key, command)))
        .collect();
    let mut plan = CommandPlan::default();
    for definition in definitions {
        let Some(key) = command_key(&definition) else {
            continue;
        };
        match registered.get(&key) {
            None => plan.missing.push(definition),
            Some(current) if command_signature(current) != command_signature(&definition) => {
                plan.drifted.push(key.0)
            }
            Some(_) => {}
        }
    }
    plan
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MissingCommandRegistration {
    pub created: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub drifted: Vec<String>,
}

async fn registered_commands(
    adapter: &DiscordAdapter,
    guild_id: Option<u64>,
) -> Result<Vec<Value>, Box<serenity::Error>> {
    let commands = match guild_id {
        Some(guild_id) => {
            adapter
                .rest(|http| http.get_guild_commands(guild_id.into()))
                .await?
        }
        None => adapter.rest(|http| http.get_global_commands()).await?,
    };
    Ok(commands
        .into_iter()
        .filter_map(|command| serde_json::to_value(command).ok())
        .collect())
}

async fn create_command(
    adapter: &DiscordAdapter,
    guild_id: Option<u64>,
    definition: &Value,
) -> Result<(), Box<serenity::Error>> {
    let created = match guild_id {
        Some(guild_id) => {
            adapter
                .rest(|http| http.create_guild_command(guild_id.into(), definition))
                .await
        }
        None => {
            adapter
                .rest(|http| http.create_global_command(definition))
                .await
        }
    };
    created.map(|_| ()).map_err(Box::new)
}

pub async fn register_missing_commands(
    adapter: &DiscordAdapter,
    router: &InteractionRouter,
    guild_id: Option<u64>,
) -> Result<MissingCommandRegistration, Box<serenity::Error>> {
    let registered = registered_commands(adapter, guild_id).await?;
    let plan = plan_missing_commands(router.command_definitions(), &registered);
    let mut outcome = MissingCommandRegistration {
        drifted: plan.drifted,
        ..MissingCommandRegistration::default()
    };
    for definition in plan.missing {
        let name = command_key(&definition)
            .map(|(name, _)| name)
            .unwrap_or_default();
        match create_command(adapter, guild_id, &definition).await {
            Ok(()) => outcome.created.push(name),
            Err(err) => outcome.failed.push((name, err.to_string())),
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STEAM_FRIEND_CODE_MODAL_CUSTOM_ID;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn plan_missing_commands_splits_missing_and_drifted_by_name_and_type() {
        let definitions = vec![
            json!({"name": "pug", "description": "neu"}),
            json!({"name": "rank", "description": "Rang", "options": [{"type": 3, "name": "spieler", "description": "Wer"}]}),
            json!({"name": "stats", "description": "Statistik", "default_member_permissions": 8}),
            json!({"name": "Profil", "type": 2}),
            json!({"description": "ohne Namen"}),
        ];
        let registered = vec![
            json!({"name": "rank", "type": 1, "description": "Rang", "options": []}),
            json!({"name": "stats", "type": 1, "description": "Statistik", "default_member_permissions": "8", "options": []}),
            json!({"name": "Profil", "type": 1, "description": ""}),
        ];
        let plan = plan_missing_commands(definitions, &registered);
        let keys: Vec<_> = plan.missing.iter().filter_map(command_key).collect();
        assert_eq!(
            keys,
            vec![("pug".to_string(), 1), ("Profil".to_string(), 2)]
        );
        assert_eq!(plan.drifted, vec!["rank".to_string()]);
    }

    #[test]
    fn command_signature_ignores_discord_defaults() {
        let local = json!({"name": "rank", "description": "Rang", "options": [{"type": 3, "name": "spieler", "description": "Wer"}]});
        let remote = json!({"id": "1", "name": "rank", "type": 1, "description": "Rang", "default_member_permissions": null, "options": [{"type": 3, "name": "spieler", "description": "Wer", "required": false, "autocomplete": false}]});
        assert_eq!(command_signature(&local), command_signature(&remote));
    }

    #[test]
    fn command_signature_matches_discord_stripped_newlines() {
        let local = json!({"name": "changelog", "description": "Post", "options": [{"type": 1, "name": "post", "description": "Post", "options": [{"type": 3, "name": "content", "description": "Inhalt (z. B. '- A\n- B')"}]}]});
        let remote = json!({"name": "changelog", "type": 1, "description": "Post", "options": [{"type": 1, "name": "post", "description": "Post", "options": [{"type": 3, "name": "content", "description": "Inhalt (z. B. '- A- B')"}]}]});
        assert_eq!(command_signature(&local), command_signature(&remote));
    }

    #[test]
    fn message_data_baut_flags_und_felder() {
        let reply = BridgeReply {
            content: Some("Hi".into()),
            embeds: vec![json!({"title": "T"})],
            components: Some(json!([{"type": 1, "components": []}])),
            ephemeral: true,
            allowed_mentions: Some(json!({"parse": []})),
            ..BridgeReply::default()
        };
        let data = message_data(&reply);
        assert_eq!(data["content"], "Hi");
        assert_eq!(data["flags"], 64);
        assert_eq!(data["embeds"][0]["title"], "T");
        assert_eq!(data["allowed_mentions"]["parse"], json!([]));

        let v2 = BridgeReply {
            message_flags: Some(64 | (1 << 15)),
            ..BridgeReply::default()
        };
        assert_eq!(message_data(&v2)["flags"], 64 | (1 << 15));

        let public = BridgeReply {
            content: Some("Pub".into()),
            ..BridgeReply::default()
        };
        assert!(message_data(&public).get("flags").is_none());
    }

    #[test]
    fn modal_data_format() {
        let modal = crate::interactions::ModalSpec {
            custom_id: "m1".into(),
            title: "Titel".into(),
            fields: vec![crate::interactions::ModalField {
                custom_id: "f1".into(),
                label: "Feld".into(),
                placeholder: "…".into(),
                value: Some("Vorbelegt".into()),
                required: true,
                min_length: 1,
                max_length: 32,
                paragraph: false,
            }],
        };
        let data = modal_data(&modal);
        assert_eq!(data["custom_id"], "m1");
        assert_eq!(data["components"][0]["components"][0]["type"], 4);
        assert_eq!(data["components"][0]["components"][0]["max_length"], 32);
        assert_eq!(data["components"][0]["components"][0]["value"], "Vorbelegt");
    }

    #[test]
    fn bridge_display_name_nutzt_nick_vor_global_name_vor_username() {
        assert_eq!(
            display_name_from_parts(Some("Server Nick"), Some("Global Name"), "username"),
            "Server Nick"
        );
        assert_eq!(
            display_name_from_parts(None, Some("Global Name"), "username"),
            "Global Name"
        );
        assert_eq!(display_name_from_parts(None, None, "username"), "username");
    }

    #[test]
    fn langsame_aimod_aktionen_deferen_vor_dem_handler() {
        for custom_id in [
            "aimod:accept:case-1",
            "aimod:ban:case-1",
            "aimod:denysubmit:case-1",
            "aimod:untimeout:case-1",
            "aimod:unban:case-1",
            "coach_claim_42",
            "devzugang:ok:42",
            "devzugang:no:42",
            "scam-revoke:42",
            "twitch-live:streamer:tok123",
            "spam-learning:correct:spam:123",
            "crew_ban:1509530433:sieg_deutschland",
            "slm:link:tok123",
            "slm:reject:tok123",
            "slm:manual_submit:streamer",
            "steam_link_panel:open",
            "steam_link_panel:rankcheck",
            "linkpanel_rank_check",
            "steam_link_panel:unlink",
            "steam_link_panel:unlink:confirm",
            "steam_link_panel:refriend",
            "steam_plus:open",
            "steam_plus:slot_add:76561198000000001",
            "steam_bridge:friend_code_modal",
        ] {
            assert_eq!(
                component_immediate_defer(custom_id),
                ImmediateDefer::Ephemeral,
                "{custom_id}"
            );
        }
        for custom_id in [
            "aimod:deny:case-1",
            "other:accept:case-1",
            "slm:manual:streamer",
            "steam_link_panel:friend_code",
            "linkpanel_friend_code",
        ] {
            assert_eq!(
                component_immediate_defer(custom_id),
                ImmediateDefer::None,
                "{custom_id}"
            );
        }
    }

    #[test]
    fn panel_edit_fallback_nur_bei_404() {
        assert_eq!(
            classify_panel_edit_status(Some(404)),
            PanelEditFailure::NotFound
        );
        assert_eq!(
            classify_panel_edit_status(Some(403)),
            PanelEditFailure::Other
        );
        assert_eq!(classify_panel_edit_status(None), PanelEditFailure::Other);
    }

    #[tokio::test]
    async fn defer_http_blockiert_den_laufenden_handler_nicht() {
        let handler_done = Arc::new(tokio::sync::Notify::new());
        let handler_done_signal = handler_done.clone();
        let defer_release = Arc::new(tokio::sync::Notify::new());
        let defer_release_waiter = defer_release.clone();
        let task = tokio::spawn(async move {
            await_handler_with_bounded_defer(
                async move {
                    handler_done_signal.notify_one();
                    42_u64
                },
                async move {
                    defer_release_waiter.notified().await;
                    Ok::<(), &'static str>(())
                },
                Duration::from_secs(5),
            )
            .await
        });

        tokio::time::timeout(Duration::from_millis(250), handler_done.notified())
            .await
            .expect("Handler muss waehrend des Defer-HTTP weitergepollt werden");
        defer_release.notify_one();
        let (reply, defer_result) = task.await.expect("orchestration task");
        assert_eq!(reply, 42);
        assert!(matches!(defer_result, Ok(Ok(()))));
    }

    #[tokio::test]
    async fn haengendes_defer_http_ist_hart_begrenzt() {
        let handler_finished = Arc::new(AtomicBool::new(false));
        let handler_finished_signal = handler_finished.clone();
        let completed = tokio::time::timeout(
            Duration::from_millis(250),
            await_handler_with_bounded_defer(
                async move {
                    handler_finished_signal.store(true, Ordering::SeqCst);
                    7_u64
                },
                std::future::pending::<Result<(), &'static str>>(),
                Duration::from_millis(20),
            ),
        )
        .await
        .expect("Defer-HTTP darf nicht unbegrenzt haengen");

        assert_eq!(completed.0, 7);
        assert!(completed.1.is_err(), "Defer muss als Timeout enden");
        assert!(handler_finished.load(Ordering::SeqCst));
    }

    #[test]
    fn channel_panel_outcome_distinguishes_sent_uncertain_and_failed() {
        assert_eq!(
            channel_message_confirmation_text(ChannelPanelOutcome::Sent(99), "Gesendet"),
            "Gesendet"
        );
        assert_eq!(
            channel_message_confirmation_text(ChannelPanelOutcome::Uncertain, "Gesendet"),
            CHANNEL_PANEL_UNCERTAIN_TEXT
        );
        assert_eq!(
            channel_message_confirmation_text(ChannelPanelOutcome::Failed, "Gesendet"),
            CHANNEL_PANEL_FAILURE_TEXT
        );
        assert!(is_call_timeout(&serenity::Error::Other(
            crate::adapter::DISCORD_CALL_TIMEOUT_MESSAGE
        )));
        assert!(!is_call_timeout(&serenity::Error::Other("other")));
    }

    #[tokio::test]
    async fn stalled_channel_panel_post_returns_uncertain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled panel mock");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let short_limit = Duration::from_millis(80);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, short_limit);
        let panel = crate::interactions::ChannelMessage {
            content: Some("Panel".to_string()),
            embeds: Vec::new(),
            components: None,
            confirmation: "Gesendet".to_string(),
            target_channel_id: Some(42),
            edit_message_id: None,
            response_message_hook: None,
        };

        let outcome = tokio::time::timeout(guard, send_channel_panel(&adapter, 42, &panel))
            .await
            .expect("panel send finished within guard");
        server.abort();

        assert_eq!(outcome, ChannelPanelOutcome::Uncertain);
        assert_eq!(
            channel_message_confirmation_text(outcome, &panel.confirmation),
            CHANNEL_PANEL_UNCERTAIN_TEXT
        );
    }

    #[derive(Debug, Clone)]
    struct RecordedDiscordRequest {
        method: String,
        path: String,
        body: Value,
    }

    async fn spawn_recording_discord_server() -> (
        std::net::SocketAddr,
        Arc<std::sync::Mutex<Vec<RecordedDiscordRequest>>>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        spawn_recording_discord_server_with_delete("204 No Content").await
    }

    async fn spawn_recording_discord_server_with_delete(
        delete_status: &'static str,
    ) -> (
        std::net::SocketAddr,
        Arc<std::sync::Mutex<Vec<RecordedDiscordRequest>>>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind discord mock");
        let addr = listener.local_addr().expect("local addr");
        let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_clone = recorded.clone();
        let notify = Arc::new(tokio::sync::Notify::new());
        let notify_clone = notify.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let recorded = recorded_clone.clone();
                let notify = notify_clone.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let header_text = String::from_utf8_lossy(&buf[..header_end]);
                    let mut request_line = header_text
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .split_whitespace();
                    let method = request_line.next().unwrap_or_default().to_string();
                    let path = request_line.next().unwrap_or_default().to_string();
                    let content_length = header_text
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_length {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body_bytes = &buf[header_end..buf.len().min(header_end + content_length)];
                    let body = serde_json::from_slice::<Value>(body_bytes).unwrap_or(Value::Null);
                    recorded
                        .lock()
                        .expect("recorded lock")
                        .push(RecordedDiscordRequest {
                            method: method.clone(),
                            path: path.clone(),
                            body,
                        });
                    notify.notify_waiters();

                    let response = if method == "DELETE" {
                        format!(
                            "HTTP/1.1 {delete_status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                    } else if path.contains("/callback") {
                        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    } else {
                        let msg = json!({
                            "id": "9001",
                            "channel_id": "42",
                            "author": {
                                "id": "1",
                                "username": "bot",
                                "discriminator": "0000"
                            },
                            "content": "",
                            "timestamp": "2026-12-28T00:00:00Z",
                            "tts": false,
                            "mention_everyone": false,
                            "mentions": [],
                            "mention_roles": [],
                            "attachments": [],
                            "embeds": [],
                            "pinned": false,
                            "type": 0
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            msg.len(),
                            msg
                        )
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (addr, recorded, notify, server)
    }

    fn test_command_interaction(name: &str) -> Interaction {
        serde_json::from_value(json!({
            "id": "1001",
            "application_id": "1",
            "type": 2,
            "data": {
                "id": "2001",
                "name": name,
                "type": 1
            },
            "guild_id": "7",
            "channel_id": "42",
            "member": {
                "user": {
                    "id": "55",
                    "username": "tester",
                    "discriminator": "0000"
                },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-cmd",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("command interaction")
    }

    fn test_component_interaction(custom_id: &str) -> Interaction {
        serde_json::from_value(json!({
            "id": "1002",
            "application_id": "1",
            "type": 3,
            "data": {
                "custom_id": custom_id,
                "component_type": 2
            },
            "guild_id": "7",
            "channel_id": "42",
            "message": {
                "id": "888",
                "channel_id": "42",
                "author": {
                    "id": "1",
                    "username": "bot",
                    "discriminator": "0000"
                },
                "content": "",
                "timestamp": "2026-12-28T00:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            },
            "member": {
                "user": {
                    "id": "55",
                    "username": "tester",
                    "discriminator": "0000"
                },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-comp",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("component interaction")
    }

    fn test_modal_interaction(custom_id: &str, field_id: &str, value: &str) -> Interaction {
        serde_json::from_value(json!({
            "id": "1003",
            "application_id": "1",
            "type": 5,
            "data": {
                "custom_id": custom_id,
                "components": [{
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": field_id,
                        "value": value
                    }]
                }]
            },
            "guild_id": "7",
            "channel_id": "42",
            "member": {
                "user": {
                    "id": "55",
                    "username": "tester",
                    "discriminator": "0000"
                },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-modal",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("modal interaction")
    }

    struct GatedReplyHandler {
        release: Arc<tokio::sync::Notify>,
        reply: BridgeReply,
    }

    #[async_trait::async_trait]
    impl crate::interactions::InteractionHandler for GatedReplyHandler {
        async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
            self.release.notified().await;
            self.reply.clone()
        }
    }

    struct ModalOpeningHandler(&'static str);

    #[async_trait::async_trait]
    impl crate::interactions::InteractionHandler for ModalOpeningHandler {
        async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
            BridgeReply {
                modal: Some(crate::interactions::ModalSpec {
                    custom_id: self.0.to_string(),
                    title: "Modal".to_string(),
                    fields: vec![crate::interactions::ModalField {
                        custom_id: "input".to_string(),
                        label: "Eingabe".to_string(),
                        placeholder: "Wert".to_string(),
                        value: None,
                        required: true,
                        min_length: 1,
                        max_length: 32,
                        paragraph: false,
                    }],
                }),
                ..BridgeReply::default()
            }
        }
    }

    #[tokio::test]
    async fn deferred_ephemeral_slash_command_defers_before_handler_and_stays_ephemeral() {
        let (addr, recorded, notify, server) = spawn_recording_discord_server().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));

        let release = Arc::new(tokio::sync::Notify::new());
        let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
        router.on_command_with_defer(
            "slow_ephemeral",
            crate::Scope::HomeOnly,
            crate::interactions::CommandSpec {
                definition: json!({ "name": "slow_ephemeral", "description": "test" }),
            },
            ImmediateDefer::Ephemeral,
            Arc::new(GatedReplyHandler {
                release: release.clone(),
                reply: BridgeReply::ephemeral_text("Geheim"),
            }),
        );
        let router = Arc::new(router);
        let interaction = test_command_interaction("slow_ephemeral");
        let task = tokio::spawn({
            let adapter = adapter.clone();
            let router = router.clone();
            async move {
                dispatch(&adapter, &router, &interaction).await;
            }
        });

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !recorded.lock().expect("lock").is_empty() {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("immediate defer must arrive before handler finishes");

        {
            let calls = recorded.lock().expect("lock");
            assert_eq!(calls.len(), 1);
            assert!(calls[0]
                .path
                .contains("/interactions/1001/tok-cmd/callback"));
            assert_eq!(calls[0].body["type"], CB_DEFER);
            assert_eq!(calls[0].body["data"]["flags"], EPHEMERAL_FLAG);
        }

        release.notify_one();
        task.await.expect("dispatch task");

        let calls = recorded.lock().expect("lock");
        assert_eq!(calls.len(), 2);
        assert!(calls[1].path.contains("/webhooks/1/tok-cmd"));
        assert_eq!(calls[1].body["content"], "Geheim");
        assert_eq!(calls[1].body["flags"], EPHEMERAL_FLAG);
        server.abort();
    }

    #[tokio::test]
    async fn deferred_public_slash_command_defers_publicly_and_stays_public() {
        let (addr, recorded, notify, server) = spawn_recording_discord_server().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));

        let release = Arc::new(tokio::sync::Notify::new());
        let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
        router.on_command_with_defer(
            "slow_public",
            crate::Scope::HomeOnly,
            crate::interactions::CommandSpec {
                definition: json!({ "name": "slow_public", "description": "test" }),
            },
            ImmediateDefer::Public,
            Arc::new(GatedReplyHandler {
                release: release.clone(),
                reply: BridgeReply {
                    content: Some("Sichtbar".to_string()),
                    ephemeral: false,
                    ..BridgeReply::default()
                },
            }),
        );
        let router = Arc::new(router);
        let interaction = test_command_interaction("slow_public");
        let task = tokio::spawn({
            let adapter = adapter.clone();
            let router = router.clone();
            async move {
                dispatch(&adapter, &router, &interaction).await;
            }
        });

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !recorded.lock().expect("lock").is_empty() {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("immediate public defer must arrive before handler finishes");

        {
            let calls = recorded.lock().expect("lock");
            assert_eq!(calls.len(), 1);
            assert!(calls[0]
                .path
                .contains("/interactions/1001/tok-cmd/callback"));
            assert_eq!(calls[0].body["type"], CB_DEFER);
            assert!(calls[0].body.get("data").is_none());
        }

        release.notify_one();
        task.await.expect("dispatch task");

        let calls = recorded.lock().expect("lock");
        assert_eq!(calls.len(), 2);
        assert!(calls[1].path.contains("/webhooks/1/tok-cmd"));
        assert_eq!(calls[1].body["content"], "Sichtbar");
        assert!(calls[1].body.get("flags").is_none());
        server.abort();
    }

    async fn dispatch_private_reply_after_public_defer(
        delete_status: &'static str,
        reply: BridgeReply,
    ) -> Vec<(String, Value)> {
        let (addr, recorded, _notify, server) =
            spawn_recording_discord_server_with_delete(delete_status).await;
        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        let release = Arc::new(tokio::sync::Notify::new());
        release.notify_one();
        let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
        router.on_command_with_defer(
            "slow_public",
            crate::Scope::HomeOnly,
            crate::interactions::CommandSpec {
                definition: json!({ "name": "slow_public", "description": "test" }),
            },
            ImmediateDefer::Public,
            Arc::new(GatedReplyHandler { release, reply }),
        );
        let router = Arc::new(router);
        dispatch(&adapter, &router, &test_command_interaction("slow_public")).await;
        server.abort();
        let calls = recorded.lock().expect("lock");
        calls
            .iter()
            .map(|call| (call.method.clone(), call.body.clone()))
            .collect()
    }

    #[tokio::test]
    async fn private_reply_after_public_defer_replaces_the_public_placeholder() {
        let calls = dispatch_private_reply_after_public_defer(
            "204 No Content",
            BridgeReply::ephemeral_text("Geheim"),
        )
        .await;

        let methods: Vec<&str> = calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(methods, ["POST", "DELETE", "POST"]);
        assert!(calls[0].1.get("data").is_none());
        assert_eq!(calls[2].1["content"], "Geheim");
        assert_eq!(calls[2].1["flags"], EPHEMERAL_FLAG);
    }

    #[tokio::test]
    async fn private_reply_is_never_written_into_a_remaining_public_placeholder() {
        let calls = dispatch_private_reply_after_public_defer(
            "403 Forbidden",
            BridgeReply::ephemeral_text("Geheim"),
        )
        .await;

        assert_eq!(
            calls.last().expect("notice").1["content"],
            PRIVATE_REPLY_UNAVAILABLE_TEXT
        );
        assert!(calls.iter().all(|(_, body)| body["content"] != "Geheim"));
    }

    async fn gated_component_calls(
        custom_id: &str,
        reply: BridgeReply,
    ) -> Vec<RecordedDiscordRequest> {
        let (addr, recorded, notify, server) = spawn_recording_discord_server().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        let release = Arc::new(tokio::sync::Notify::new());
        let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
        router.on_custom_id(
            custom_id,
            crate::Scope::HomeOnly,
            Arc::new(GatedReplyHandler {
                release: release.clone(),
                reply,
            }),
        );
        let router = Arc::new(router);
        let interaction = test_component_interaction(custom_id);
        let task = tokio::spawn(async move { dispatch(&adapter, &router, &interaction).await });
        tokio::time::timeout(Duration::from_millis(1500), async {
            while recorded.lock().expect("lock").is_empty() {
                let _ = tokio::time::timeout(Duration::from_millis(20), notify.notified()).await;
            }
        })
        .await
        .expect("defer must arrive before the handler finishes");
        assert_eq!(recorded.lock().expect("lock").len(), 1);
        release.notify_one();
        task.await.expect("dispatch task");
        server.abort();
        let calls = std::mem::take(&mut *recorded.lock().expect("lock"));
        calls
    }

    #[tokio::test]
    async fn slow_private_components_are_acknowledged_first_and_stay_private() {
        for custom_id in [
            "turnier-lobby:create:7",
            "turnier-proposal:y:7",
            "turnier-proposal:n-modal:7",
            "turnier-proposal:change-modal:7",
            "scrimreq:v1:x",
            "scrimrepl:v1:x",
            "scrimlobby:v1:create:x",
            "pug:time:x",
            "pug:req:approve:7",
            "pug:req:reason:7",
            "pug:t:signup:7",
            "pug:pick:7",
            "pug:pickmenu:7",
            "support:tier:x",
            "support:tip",
            "support:manage",
            "support:twitch",
            "twitch_link_panel:open",
            "welcome:team",
            "steam:openid",
            "privacy:confirm",
            "privacy:export",
            "streamer_suggest_modal_v1",
            "devzugang:no:7",
            "faq_chat:start",
            "faq_chat:close",
            "coach_handoff_claim_7",
            "coach_handoff_notime_7",
            "coach_notime_7",
            "coach_release_7_1",
            "coach_cancel_7_1",
            "coaching_complete_7",
            "lfg:open_lane:7",
            "lfg:join:7",
            "lfg:publish_lane",
            "router_spawn_ranked",
            "router_mode_ranked",
            "router_autojoin_toggle",
            "tv_minrank",
            "tv_kick_sel",
            "tv_region_e",
            "tv_moderation:x",
        ] {
            let calls =
                gated_component_calls(custom_id, BridgeReply::ephemeral_text("Geheim")).await;
            assert_eq!(calls.len(), 2, "{custom_id}");
            assert_eq!(calls[0].body["type"], CB_DEFER, "{custom_id}");
            assert_eq!(calls[0].body["data"]["flags"], EPHEMERAL_FLAG);
            assert_eq!(calls[1].method, "POST");
            assert_eq!(calls[1].body["flags"], EPHEMERAL_FLAG, "{custom_id}");
        }
    }

    #[tokio::test]
    async fn deferred_update_edits_the_same_message() {
        for custom_id in [
            "pug:pickpage:7:1",
            "lfg:create:mode:ranked",
            "lfg:watch:activate",
            "lfg:post:x",
            "router_dm_done",
            "router_automove_feedback:dm_optout:global",
            "tv_prefs_open",
            "tv_prefs_mode_ranked",
            "tv_prefs_rank_sub",
        ] {
            let reply = BridgeReply {
                components: Some(json!([])),
                message_flags: Some(EPHEMERAL_FLAG | (1 << 15)),
                update_message: true,
                ..BridgeReply::default()
            };
            let calls = gated_component_calls(custom_id, reply).await;
            assert_eq!(calls.len(), 2, "{custom_id}");
            assert_eq!(calls[0].body, json!({ "type": CB_DEFER_UPDATE }));
            assert_eq!(calls[1].method, "PATCH", "{custom_id}");
            assert!(calls[1].path.contains("/messages/@original"));
            assert_eq!(calls[1].body["flags"], 1 << 15);
            assert_eq!(calls[1].body["components"], json!([]));
        }
    }

    #[tokio::test]
    async fn private_reply_after_deferred_update_leaves_the_message_alone() {
        let calls =
            gated_component_calls("tv_prefs_open", BridgeReply::ephemeral_text("Geheim")).await;
        assert_eq!(calls[0].body["type"], CB_DEFER_UPDATE);
        assert_eq!(calls[1].method, "POST");
        assert_eq!(calls[1].body["content"], "Geheim");
        assert_eq!(calls[1].body["flags"], EPHEMERAL_FLAG);
    }

    #[test]
    fn lane_bound_clicks_are_acknowledged_like_the_plain_action() {
        for action in [
            "tv_owner_claim",
            "tv_kick",
            "tv_kick_sel",
            "tv_ban",
            "tv_ban_sel",
            "tv_unban",
            "tv_unban_sel",
            "tv_limit_modal",
            "tv_lane_rename_modal",
            "tv_mode_switch_select",
            "tv_preset_pick",
            "lfg:publish_lane",
        ] {
            let custom_id = format!("tv_lane:42:{action}");
            assert_eq!(
                component_immediate_defer(&custom_id),
                ImmediateDefer::Ephemeral,
                "{custom_id}"
            );
            assert_eq!(
                modal_immediate_defer(&custom_id, false),
                ImmediateDefer::Ephemeral,
                "{custom_id}"
            );
        }
        for custom_id in [
            "tv_lane:42:tv_rename_btn",
            "tv_lane:42:tv_limit_btn",
            "tv_lane:42:tv_mode_switch_btn",
            "tv_lane:0:tv_kick",
            "tv_lane:42:",
        ] {
            assert_eq!(
                component_immediate_defer(custom_id),
                ImmediateDefer::None,
                "{custom_id}"
            );
        }
        assert_eq!(
            component_immediate_defer("tv_panel_post"),
            ImmediateDefer::Ephemeral
        );
    }

    #[test]
    fn modal_openers_and_neighbour_ids_are_not_deferred() {
        for custom_id in [
            "turnier-proposal:n:7",
            "turnier-proposal:change:7",
            "pug:preset",
            "pug:req:decline:7",
            "support:become",
            "streamer_suggest_btn_v1",
            "lfg:create:start",
            "lfg:watch:start",
            "lfg:watch:mode:ranked",
            "router_automove_feedback:start",
            "tv_prefs_name_limit",
            "tv_limit_btn",
            "tv_preset_save",
            "tv_presets",
            "tv_rename_btn",
            "tv_minrank_sel",
            "tv_mode_switch_btn",
            "coaching_panel_start",
            "coaching_request_modal",
            "faq:show",
            "voice_feedback:start",
        ] {
            assert_eq!(
                component_immediate_defer(custom_id),
                ImmediateDefer::None,
                "{custom_id}"
            );
        }
        assert_eq!(
            modal_immediate_defer("tv_prefs_open", false),
            ImmediateDefer::Ephemeral
        );
        assert_eq!(
            modal_immediate_defer("tv_prefs_name_limit_modal", false),
            ImmediateDefer::Ephemeral
        );
        assert_eq!(
            modal_immediate_defer("tv_prefs_name_limit_modal", true),
            ImmediateDefer::Public
        );
    }

    #[tokio::test]
    async fn modal_buttons_send_modal_callback_without_defer() {
        for (custom_id, modal_id) in [
            ("slm:manual:streamer", "slm:manual_submit:streamer"),
            (
                "steam_link_panel:friend_code",
                STEAM_FRIEND_CODE_MODAL_CUSTOM_ID,
            ),
            ("linkpanel_friend_code", STEAM_FRIEND_CODE_MODAL_CUSTOM_ID),
        ] {
            let (addr, recorded, _notify, server) = spawn_recording_discord_server().await;
            let adapter = DiscordAdapter::local_simulator(addr);
            let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
            router.on_custom_id(
                custom_id,
                crate::Scope::HomeOnly,
                Arc::new(ModalOpeningHandler(modal_id)),
            );
            let router = Arc::new(router);

            dispatch(&adapter, &router, &test_component_interaction(custom_id)).await;

            let calls = recorded.lock().expect("lock");
            assert_eq!(calls.len(), 1, "{custom_id}");
            assert!(calls[0]
                .path
                .contains("/interactions/1002/tok-comp/callback"));
            assert_eq!(calls[0].body["type"], CB_MODAL, "{custom_id}");
            assert_eq!(calls[0].body["data"]["custom_id"], modal_id, "{custom_id}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn deferred_modal_submit_defers_before_slow_handler() {
        for custom_id in [
            "slm:manual_submit:streamer",
            STEAM_FRIEND_CODE_MODAL_CUSTOM_ID,
        ] {
            let (addr, recorded, notify, server) = spawn_recording_discord_server().await;
            let adapter = DiscordAdapter::local_simulator(addr);
            adapter
                .http
                .set_application_id(serenity::all::ApplicationId::new(1));

            let release = Arc::new(tokio::sync::Notify::new());
            let mut router = InteractionRouter::gated(crate::GuildGate::testing(7, &[]));
            router.on_custom_id(
                custom_id,
                crate::Scope::HomeOnly,
                Arc::new(GatedReplyHandler {
                    release: release.clone(),
                    reply: BridgeReply::ephemeral_text("Gespeichert"),
                }),
            );
            let router = Arc::new(router);
            let interaction = test_modal_interaction(custom_id, "friend_code", "123456");
            let task = tokio::spawn({
                let adapter = adapter.clone();
                let router = router.clone();
                async move {
                    dispatch(&adapter, &router, &interaction).await;
                }
            });

            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if !recorded.lock().expect("lock").is_empty() {
                        break;
                    }
                    notified.await;
                }
            })
            .await
            .expect("modal submit defer must arrive before handler finishes");

            {
                let calls = recorded.lock().expect("lock");
                assert_eq!(calls.len(), 1, "{custom_id}");
                assert_eq!(calls[0].body["type"], CB_DEFER, "{custom_id}");
                assert_eq!(
                    calls[0].body["data"]["flags"], EPHEMERAL_FLAG,
                    "{custom_id}"
                );
            }

            release.notify_one();
            task.await.expect("dispatch task");

            let calls = recorded.lock().expect("lock");
            assert_eq!(calls.len(), 2, "{custom_id}");
            assert_eq!(calls[1].body["content"], "Gespeichert", "{custom_id}");
            assert_eq!(calls[1].body["flags"], EPHEMERAL_FLAG, "{custom_id}");
            server.abort();
        }
    }

    struct CountingHandler {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::interactions::InteractionHandler for CountingHandler {
        async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
            self.calls.fetch_add(1, Ordering::SeqCst);
            BridgeReply::ephemeral_text("erledigt")
        }
    }

    fn counting(calls: &Arc<std::sync::atomic::AtomicUsize>) -> Arc<CountingHandler> {
        Arc::new(CountingHandler {
            calls: calls.clone(),
        })
    }

    async fn calls_for(
        router: InteractionRouter,
        interaction: Interaction,
    ) -> Vec<RecordedDiscordRequest> {
        let (addr, recorded, _notify, server) = spawn_recording_discord_server().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        dispatch(&adapter, &Arc::new(router), &interaction).await;
        server.abort();
        let calls = std::mem::take(&mut *recorded.lock().expect("lock"));
        calls
    }

    fn assert_refused(calls: &[RecordedDiscordRequest], text: &str) {
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].body["type"], CB_MESSAGE);
        assert_eq!(calls[0].body["data"]["content"], text);
        assert_eq!(calls[0].body["data"]["flags"], EPHEMERAL_FLAG);
    }

    fn command_router(
        gate: crate::GuildGate,
        scope: crate::Scope,
        calls: &Arc<std::sync::atomic::AtomicUsize>,
    ) -> InteractionRouter {
        let mut router = InteractionRouter::gated(gate);
        router.on_command_with_defer(
            "gated",
            scope,
            crate::interactions::CommandSpec {
                definition: json!({ "name": "gated", "description": "test" }),
            },
            ImmediateDefer::Ephemeral,
            counting(calls),
        );
        router
    }

    #[tokio::test]
    async fn denied_command_button_and_form_are_answered_before_any_defer() {
        use crate::FeatureKey;

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let gate = crate::GuildGate::testing(1, &[(7, &[])]);
        let switched_off = "Diese Funktion ist auf diesem Server nicht eingeschaltet.";

        let router = command_router(gate.clone(), crate::Scope::Feature(FeatureKey::Lfg), &calls);
        assert_refused(
            &calls_for(router, test_command_interaction("gated")).await,
            switched_off,
        );

        let mut router = InteractionRouter::gated(gate.clone());
        router.on_custom_id("pug:pick:7", crate::Scope::HomeOnly, counting(&calls));
        assert_refused(
            &calls_for(router, test_component_interaction("pug:pick:7")).await,
            "Diese Funktion gibt es auf diesem Server nicht.",
        );

        let mut router = InteractionRouter::gated(gate);
        router.on_custom_id(
            STEAM_FRIEND_CODE_MODAL_CUSTOM_ID,
            crate::Scope::Feature(FeatureKey::SteamLink),
            counting(&calls),
        );
        let interaction =
            test_modal_interaction(STEAM_FRIEND_CODE_MODAL_CUSTOM_ID, "friend_code", "123456");
        assert_refused(&calls_for(router, interaction).await, switched_off);

        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn always_on_answers_while_setup_is_still_open() {
        use crate::FeatureKey;
        use dl_guild_settings::gate_state::{self, GateState};
        use dl_guild_settings::multi_server::MultiServer;

        let gate = crate::GuildGate::testing(1, &[]);
        for (language, expected) in [
            (
                None,
                "Der Bot ist auf diesem Server noch nicht eingerichtet. Ein Admin kann das im Dashboard erledigen.",
            ),
            (
                Some("en"),
                "The bot has not been set up on this server yet. An admin can do that in the dashboard.",
            ),
        ] {
            gate.testing_apply(&GateState {
                home_guild_id: 1,
                home_rows: vec![1],
                servers: vec![gate_state::Server {
                    guild_id: 7,
                    status: "pending_setup".to_owned(),
                    unavailable: false,
                    deletion_requested: false,
                    paused: false,
                    stopped: false,
                    language: language.map(str::to_owned),
                    revision: 1,
                }],
                switches: Vec::new(),
                unknown_features: Default::default(),
                multi_server: Some(MultiServer {
                    foreign_enabled: true,
                    ..MultiServer::off()
                }),
            });
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let router = command_router(gate.clone(), crate::Scope::AlwaysOn, &calls);
            calls_for(router, test_command_interaction("gated")).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let router = command_router(
                gate.clone(),
                crate::Scope::Feature(FeatureKey::Lfg),
                &calls,
            );
            assert_refused(
                &calls_for(router, test_command_interaction("gated")).await,
                expected,
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn home_passes_every_scope_with_an_empty_and_a_lost_database() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy_with(
                sqlx::postgres::PgConnectOptions::new()
                    .host("127.0.0.1")
                    .port(1),
            );
        let lost = crate::GuildGate::new(pool, 7, None);
        let empty = crate::GuildGate::testing(7, &[]);
        for gate in [lost, empty] {
            for scope in [
                crate::Scope::HomeOnly,
                crate::Scope::AlwaysOn,
                crate::Scope::BotOwner,
                crate::Scope::Feature(crate::FeatureKey::Lfg),
            ] {
                let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let router = command_router(gate.clone(), scope, &calls);
                calls_for(router, test_command_interaction("gated")).await;
                assert_eq!(calls.load(Ordering::SeqCst), 1, "{}", scope.label());
            }
        }
    }
}
