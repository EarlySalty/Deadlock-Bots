//! Concrete C/E/A bridge, installed only by the common integration.
use async_trait::async_trait;
use dl_community_clips as a;
use dl_community_clips_media as e;
use std::sync::Arc;

fn a_error(e: e::Error) -> a::contract::Error {
    match e {
        e::Error::Forbidden => a::contract::Error::Forbidden,
        e::Error::NotFound => a::contract::Error::NotFound,
        e::Error::Invalid | e::Error::Limit => a::contract::Error::Media,
        e::Error::Conflict => a::contract::Error::Rights,
        e::Error::Storage | e::Error::Provider | e::Error::Busy => a::contract::Error::Storage,
    }
}
/// A's resolver is not permitted to infer the game from filename/size, and
/// link resolution is a separate trusted, provider-authorized metadata port.
/// Without positive proof (including a human review for uploads) fail closed.
pub struct Resolver {
    pub worker: Arc<e::worker::MediaWorker>,
    pub authority: Arc<e::pg::PgAuthority>,
    pub links: Option<Arc<dyn a::submission::Resolver>>,
}
impl Resolver {
    async fn resolve_link(
        &self,
        actor: &a::rights::Actor,
        key: Option<&str>,
        input: &a::submission::Submission,
    ) -> Result<a::submission::CanonicalSubmission, a::contract::Error> {
        if !actor.member || !input.rights_confirmation || input.source.provider == "upload" {
            return Err(a::contract::Error::Forbidden);
        }
        let links = self.links.as_ref().ok_or(a::contract::Error::Media)?;
        let url = input
            .source
            .url
            .as_ref()
            .ok_or(a::contract::Error::Invalid)?;
        let reference = e::ingress::provider_reference(url).map_err(a_error)?;
        let expected = match reference.provider {
            e::ingress::Provider::Twitch => "twitch",
            e::ingress::Provider::YouTube => "youtube",
            e::ingress::Provider::Medal => "medal",
            e::ingress::Provider::Discord => return Err(a::contract::Error::Invalid),
        };
        if expected != input.source.provider
            || input.source.upload_id.is_some()
            || input
                .source
                .source_id
                .as_ref()
                .is_some_and(|id| id != &reference.source_id)
        {
            return Err(a::contract::Error::Invalid);
        }
        let result = match key {
            Some(key) => links.resolve_operation(actor, key, input).await?,
            None => links.resolve(actor, input).await?,
        };
        if result.provider != expected
            || result.game_id != a::rights::DEADLOCK_GAME_ID
            || result.source_id != reference.source_id
            || (reference.provider == e::ingress::Provider::Twitch
                && result.broadcaster_id.is_none())
        {
            return Err(a::contract::Error::Media);
        }
        let canonical = result
            .source_uri
            .as_deref()
            .ok_or(a::contract::Error::Media)?;
        if e::ingress::provider_reference(canonical).map_err(a_error)? != reference {
            return Err(a::contract::Error::Media);
        }
        Ok(result)
    }
}
#[async_trait]
impl a::submission::Resolver for Resolver {
    async fn resolve(
        &self,
        actor: &a::rights::Actor,
        input: &a::submission::Submission,
    ) -> Result<a::submission::CanonicalSubmission, a::contract::Error> {
        self.resolve_link(actor, None, input).await
    }
    async fn resolve_operation(
        &self,
        actor: &a::rights::Actor,
        key: &str,
        input: &a::submission::Submission,
    ) -> Result<a::submission::CanonicalSubmission, a::contract::Error> {
        if input.source.provider != "upload" {
            return self.resolve_link(actor, Some(key), input).await;
        }
        if !actor.member || !input.rights_confirmation {
            return Err(a::contract::Error::Forbidden);
        }
        if input.source.url.is_some() || input.source.source_id.is_some() {
            return Err(a::contract::Error::Invalid);
        }
        let id = input.source.upload_id.ok_or(a::contract::Error::Invalid)?;
        let p = e::Principal {
            guild_id: actor.guild_id.as_str().to_owned(),
            actor_id: actor.actor_id.as_str().to_owned(),
        };
        let worker = self.worker.clone();
        let gate = self.authority.clone();
        let key = key.to_owned();
        let asset = tokio::task::spawn_blocking(move || {
            let op = gate.reviewed_receipt(&p, &key, id)?;
            worker
                .store
                .submission_receipt(&p, Some(op), id, gate.as_ref())
        })
        .await
        .map_err(|_| a::contract::Error::Storage)?
        .map_err(a_error)?;
        Ok(a::submission::CanonicalSubmission {
            provider: "upload".into(),
            source_id: id.to_string(),
            broadcaster_id: None,
            game_id: a::rights::DEADLOCK_GAME_ID.into(),
            created_at: chrono::Utc::now(),
            title: "Community-Original".into(),
            source_uri: None,
            duration_ms: asset.native.duration_ms,
            credit: input.credit.clone(),
        })
    }
}
