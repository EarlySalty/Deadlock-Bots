use super::*;
use async_trait::async_trait;

#[derive(Debug, PartialEq)]
pub enum Response {
    Ephemeral(&'static str),
    NotHandled,
}

#[async_trait]
pub trait SettingsPort: Send + Sync {
    async fn settings(&self, guild: &str) -> Result<Settings, Error>;
    async fn web_submission_ready(&self, _guild: &str) -> Result<bool, Error> {
        Ok(false)
    }
}

pub fn error_reply(err: Error) -> Response {
    Response::Ephemeral(match err {
        Error::Forbidden | Error::Disabled | Error::StaleLicense | Error::Invalid => {
            "Die Einreichung ist hier nicht verfügbar."
        }
        Error::Retry | Error::Backend | Error::Uncertain => {
            "Die Einreichung ist derzeit nicht verfügbar. Bitte versuche es später erneut."
        }
    })
}

pub async fn dispatch(actor: &Actor, custom_id: &str, settings: &impl SettingsPort) -> Response {
    if custom_id != PANEL_ID {
        return Response::NotHandled;
    }
    if !actor.member_present || !snowflake(&actor.guild_id) || !snowflake(&actor.discord_user_id) {
        return error_reply(Error::Forbidden);
    }
    let s = match settings.settings(&actor.guild_id).await {
        Ok(s) => s,
        Err(e) => return error_reply(e),
    };
    if let Err(err) = actor.authorize(&s) {
        return error_reply(err);
    }
    match settings.web_submission_ready(&actor.guild_id).await {
        Ok(true) => Response::Ephemeral(WEB_SUBMISSION_NOTICE),
        Ok(false) => error_reply(Error::Disabled),
        Err(err) => error_reply(err),
    }
}
