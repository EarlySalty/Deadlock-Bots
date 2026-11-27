//! Native C interaction handler. The raw data is accepted ONLY from the authenticated
//! gateway dispatcher, never from an HTTP client. No tokens in reply or logs.
use super::*;
use async_trait::async_trait;

pub const RAW_DATA_OPTION: &str = "__ccs_authenticated_modal_data";
pub const FORM_PREFIX: &str = "ccs:v1:form:";

#[derive(Debug, PartialEq)]
pub enum Response {
    Modal(Value),
    Ephemeral(&'static str),
    NotHandled,
}

#[async_trait]
pub trait SettingsPort: Send + Sync {
    async fn settings(&self, guild: &str) -> Result<Settings, Error>;
}

/// Stable error text without secret-bearing provider errors. Submission success
/// means accepted for review, not that media/rights have already been verified.
pub fn error_reply(err: Error) -> Response {
    Response::Ephemeral(match err {
        Error::Forbidden | Error::Disabled => "Die Einreichung ist hier nicht verfügbar.",
        Error::StaleLicense => "Die Nutzungsbedingungen haben sich geändert. Öffne das Formular erneut.",
        Error::Invalid => "Bitte lade eine gültige Originaldatei hoch, gib Credits an und bestätige die Rechte. Links werden derzeit nicht unterstützt. Falls der Upload abgelaufen ist, lade die Originaldatei erneut hoch.",
        Error::Retry | Error::Backend => "Die Einreichung ist derzeit nicht verfügbar. Bitte versuche es später erneut.",
        Error::Uncertain => "Der Status deiner Einreichung ist unklar. Bitte wende dich an das Team, bevor du erneut einreichst.",
    })
}

/// Manual submissions now enter through the Website. Keep the exact legacy
/// component routes registered so an already rendered panel/modal cannot fall
/// through to another handler or create a new upload. No import or submit call.
pub async fn dispatch(
    actor: &Actor,
    custom_id: &str,
    _data: Option<&Value>,
    settings: &impl SettingsPort,
    _submission: &impl SubmissionPort,
) -> Response {
    if custom_id != PANEL_ID && !custom_id.starts_with(FORM_PREFIX) {
        return Response::NotHandled;
    }
    if !actor.member_present || !snowflake(&actor.guild_id) || !snowflake(&actor.discord_user_id) {
        return error_reply(Error::Forbidden);
    }
    let s = match settings.settings(&actor.guild_id).await {
        Ok(s) => s,
        Err(e) => return error_reply(e),
    };
    if !s.enabled || s.guild_id != actor.guild_id || s.submit_channel_id != actor.channel_id {
        return error_reply(Error::Forbidden);
    }
    Response::Ephemeral(WEB_SUBMISSION_NOTICE)
}

/// Narrow E port. Only an attachment already resolved by Discord is handed over.
/// E must quarantine, bound byte count, validate media and keep the imported
/// upload bound to actor/guild/operation. No arbitrary URL fetch here.
#[async_trait]
pub trait MediaImport: Send + Sync {
    async fn import_discord_original(
        &self,
        actor: &Actor,
        operation_key: &str,
        attachment: &Attachment,
    ) -> Result<String, Error>;
}
/// A must atomically bind the actor, active license and (for uploads) E's
/// verified upload receipt to the consent and submission. No fake successes.
#[async_trait]
pub trait ConsentSubmission: Send + Sync {
    async fn create(
        &self,
        actor: &Actor,
        operation_key: &str,
        submission: Submission,
    ) -> Result<String, Error>;
}
pub struct SubmissionBridge<M, C> {
    pub media: M,
    pub consent: C,
}
#[async_trait]
impl<M: MediaImport, C: ConsentSubmission> SubmissionPort for SubmissionBridge<M, C> {
    async fn import_attachment(
        &self,
        actor: &Actor,
        key: &str,
        attachment: &Attachment,
    ) -> Result<String, Error> {
        self.media
            .import_discord_original(actor, key, attachment)
            .await
    }
    async fn submit(
        &self,
        actor: &Actor,
        key: &str,
        submission: Submission,
    ) -> Result<String, Error> {
        self.consent.create(actor, key, submission).await
    }
}
