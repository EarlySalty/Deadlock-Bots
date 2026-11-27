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
    async fn native_policy(&self, _guild: &str) -> Result<Option<NativePolicy>, Error> {
        Ok(None)
    }
    /// Only the integrated, approved website authority may report ready.
    /// Default preserves the existing native flow; no inferred readiness.
    async fn web_submission_ready(&self, _guild: &str) -> Result<bool, Error> {
        Ok(false)
    }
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

pub async fn dispatch(
    actor: &Actor,
    custom_id: &str,
    data: Option<&Value>,
    settings: &impl SettingsPort,
    submission: &impl SubmissionPort,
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
    // During the transition retain the existing approved native flow. Once the
    // authoritative cutover is enabled, stale panels and modal replays are fenced.
    if let Err(err) = actor.authorize(&s) {
        return error_reply(err);
    }
    match settings.web_submission_ready(&actor.guild_id).await {
        Ok(true) => return Response::Ephemeral(WEB_SUBMISSION_NOTICE),
        Ok(false) => {}
        Err(err) => return error_reply(err),
    }
    let policy = match settings.native_policy(&actor.guild_id).await {
        Ok(v) => v,
        Err(e) => return error_reply(e),
    };
    if custom_id == PANEL_ID {
        if data.is_some() {
            return error_reply(Error::Invalid);
        }
        return match policy
            .as_ref()
            .map_or_else(|| modal(&s, actor), |p| modal_attested(&s, actor, p))
        {
            Ok(value) => Response::Modal(value),
            Err(e) => error_reply(e),
        };
    }
    let Some(data) = data else {
        return error_reply(Error::Invalid);
    };
    if data["custom_id"].as_str() != Some(custom_id) {
        return error_reply(Error::Invalid);
    }
    let mut form = match decode_form(data) {
        Ok(f) => f,
        Err(e) => return error_reply(e),
    };
    if let Some(policy) = policy.as_ref() {
        if let Err(err) = bind_native_assent(&mut form, policy) {
            return error_reply(err);
        }
    }
    match submit(&s, actor, form, submission).await {
        Ok(_) => Response::Ephemeral("Dein Clip wurde zur Prüfung eingereicht. Danke!"),
        Err(e) => error_reply(e),
    }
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
