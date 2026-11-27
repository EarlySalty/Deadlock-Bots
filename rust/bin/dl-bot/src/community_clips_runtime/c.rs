//! Integration source for package A, to be installed in dl-bot (not active in C).
//! A owns the router, worker scheduling, authenticated owner endpoints and DB migrations.
use async_trait::async_trait;
use dl_community::community_clips_discord as c;
use dl_community_clips as a;
use dl_discord::InteractionRouter;
use sqlx::PgPool;
use std::sync::Arc;

fn from_a(e: a::contract::Error) -> c::Error {
    use a::contract::Error::*;
    match e {
        Unauthenticated | Forbidden | NotFound => c::Error::Forbidden,
        Conflict(_) | DuplicateSource | Rights | Invalid | Media => c::Error::Invalid,
        RateLimited => c::Error::Retry,
        // Commit/response failure is not proof that the submission did not happen.
        Storage => c::Error::Uncertain,
    }
}

pub struct AConsentSubmission {
    pub pool: PgPool,
    /// E's trusted resolver verifies provider, identity/ownership, original upload receipt,
    /// canonical source, game, and credit; never accept client-supplied attestations.
    pub resolver: Arc<dyn a::submission::Resolver>,
}
#[async_trait]
impl c::dispatch_adapter::ConsentSubmission for AConsentSubmission {
    async fn create(
        &self,
        actor: &c::Actor,
        key: &str,
        input: c::Submission,
    ) -> Result<String, c::Error> {
        if !actor.member_present || !input.rights_confirmation {
            return Err(c::Error::Forbidden);
        }
        let discord = a::contract::Snowflake::try_from(actor.discord_user_id.clone())
            .map_err(|_| c::Error::Forbidden)?;
        let gateway_actor = a::rights::Actor {
            guild_id: a::contract::Snowflake::try_from(actor.guild_id.clone())
                .map_err(|_| c::Error::Forbidden)?,
            actor_id: a::contract::CreatorId::try_from(format!("discord:{}", discord.as_str()))
                .map_err(|_| c::Error::Forbidden)?,
            discord_user_id: Some(discord),
            creator_id: None,
            roles: vec![],
            member: true,
            dashboard_read: false,
            auto_eligible: false,
        };
        let input: a::submission::Submission =
            serde_json::from_value(serde_json::to_value(input).map_err(|_| c::Error::Invalid)?)
                .map_err(|_| c::Error::Invalid)?;
        if input.source.provider == "upload" {
            return super::review::stage(
                &self.pool,
                &gateway_actor,
                key,
                &input,
                &actor.channel_id,
            )
            .await
            .map_err(from_a);
        }
        let resolved = self
            .resolver
            .resolve_operation(&gateway_actor, key, &input)
            .await
            .map_err(from_a)?;
        // A's separate patch checks the configured submission channel in the same
        // privacy/tenant-locked transaction as license, consent, clip and receipt.
        let result = a::submission::submit_from_discord(
            &self.pool,
            &gateway_actor,
            key,
            &input,
            resolved,
            &actor.channel_id,
        )
        .await
        .map_err(from_a)?;
        result["clip_id"]
            .as_str()
            .map(str::to_owned)
            .ok_or(c::Error::Uncertain)
    }
}

pub fn register_c<M: c::dispatch_adapter::MediaImport + 'static>(
    router: &mut InteractionRouter,
    pool: PgPool,
    media: M,
    resolver: Arc<dyn a::submission::Resolver>,
) {
    let consent = AConsentSubmission {
        pool: pool.clone(),
        resolver,
    };
    c::native_handler::register(
        router,
        c::pg_authority::PgSettings(pool),
        c::dispatch_adapter::SubmissionBridge { media, consent },
    );
}
