//! Direct adapter to the single authoritative MEDIA schedule ledger.
//! Registered only after MEDIA schedule_command/schedule_view are integrated.
use super::{
    a,
    delta_web_control::{PublicationCommand, PublicationControl},
    e, Runtime,
};
use a::{
    contract::Error,
    publishing::{Publisher, ScheduleCommand},
    rights::Actor,
};
use e::pg::Members as _;
use serde_json::Value;
use uuid::Uuid;
#[derive(Clone)]
pub(super) struct PublicationBinding(pub Runtime);
impl PublicationBinding {
    async fn roles(&self, actor: &Actor) -> Result<(String, Vec<String>), Error> {
        if actor.guild_id.as_str() != self.0.guild {
            return Err(Error::NotFound);
        }
        let id = actor
            .discord_user_id
            .as_ref()
            .ok_or(Error::Unauthenticated)?
            .as_str();
        if actor.actor_id.as_str() != format!("discord:{id}") {
            return Err(Error::Forbidden);
        }
        let m = self
            .0
            .members
            .fresh(&self.0.guild, id)
            .await
            .map_err(|e| match e {
                e::Error::Provider => Error::Storage,
                _ => Error::Forbidden,
            })?;
        Ok((id.to_owned(), m.roles))
    }
}
#[async_trait::async_trait]
impl PublicationControl for PublicationBinding {
    async fn view(&self, actor: &Actor, publication: Uuid) -> Result<Value, Error> {
        if !self.0.active() {
            return Err(Error::Forbidden);
        }
        let (id, roles) = self.roles(actor).await?;
        Publisher::new(self.0.pool.clone())
            .schedule_view(&actor.guild_id, &id, &roles, publication)
            .await
    }
    async fn command(
        &self,
        actor: &Actor,
        publication: Uuid,
        operation: Uuid,
        cmd: PublicationCommand,
    ) -> Result<Value, Error> {
        let (id, roles) = self.roles(actor).await?;
        let (revision, generation, action, due_at, timezone) = match cmd {
            PublicationCommand::Approve {
                revision,
                generation,
                confirmed: true,
            } => (revision, generation, "approve", None, None),
            PublicationCommand::Approve { .. } => return Err(Error::Invalid),
            PublicationCommand::Schedule {
                revision,
                generation,
                scheduled_at,
                timezone,
            } => (
                revision,
                generation,
                "schedule",
                Some(scheduled_at),
                Some(timezone),
            ),
            PublicationCommand::Reschedule {
                revision,
                generation,
                scheduled_at,
                timezone,
            } => (
                revision,
                generation,
                "reschedule",
                Some(scheduled_at),
                Some(timezone),
            ),
            PublicationCommand::Cancel {
                revision,
                generation,
            } => (revision, generation, "cancel", None, None),
        };
        Publisher::new(self.0.pool.clone())
            .schedule_command(
                &actor.guild_id,
                &id,
                &roles,
                publication,
                ScheduleCommand {
                    operation_id: operation,
                    revision,
                    generation,
                    action: action.into(),
                    due_at,
                    timezone,
                },
                self.0.active(),
            )
            .await
    }
}
