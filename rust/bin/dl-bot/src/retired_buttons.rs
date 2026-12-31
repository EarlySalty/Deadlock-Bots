use dl_discord::Scope;
use std::sync::Arc;

use dl_discord::dm_gate::DmOptoutHandler;
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use sqlx::PgPool;

const LEGACY_OPTOUT_IDS: &[&str] = &["voice_pair:never", "voice_mate:never"];
const LEGACY_OPTOUT_PREFIXES: &[&str] = &["solo_lfg:never:"];
const RETIRED_PREFIXES: &[&str] = &[
    "voice_pair:",
    "solo_lfg:",
    "voice_mate:",
    "clip_vote_select_v1:",
    "clip_vote_mine_v1:",
];
const RETIRED_CUSTOM_IDS: &[&str] = &[
    "voice_mate_comment",
    "clip_submit_btn_v1",
    "clip_perm_yes_v1",
    "clip_submit_modal_v1",
    "ccs:v1:submit",
];
const RETIRED_HINT: &str = "Diese Anfrage gibt es nicht mehr.";

struct RetiredButtonHandler;

#[async_trait::async_trait]
impl InteractionHandler for RetiredButtonHandler {
    async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
        BridgeReply::ephemeral_text(RETIRED_HINT)
    }
}

pub fn register(router: &mut InteractionRouter, pool: PgPool) {
    let optout: Arc<dyn InteractionHandler> = DmOptoutHandler::new(pool);
    for custom_id in LEGACY_OPTOUT_IDS {
        router.on_custom_id(*custom_id, Scope::HomeOnly, optout.clone());
    }
    for prefix in LEGACY_OPTOUT_PREFIXES {
        router.on_prefix(*prefix, Scope::HomeOnly, optout.clone());
    }
    let retired: Arc<dyn InteractionHandler> = Arc::new(RetiredButtonHandler);
    for prefix in RETIRED_PREFIXES {
        router.on_prefix(*prefix, Scope::HomeOnly, retired.clone());
    }
    for custom_id in RETIRED_CUSTOM_IDS {
        router.on_custom_id(*custom_id, Scope::HomeOnly, retired.clone());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use dl_discord::dm_gate::DM_OPTOUT_FAILED;
    use sqlx::postgres::PgPoolOptions;

    use super::*;

    fn router() -> InteractionRouter {
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://retired@127.0.0.1:1/unreachable")
            .expect("lazy pool");
        let mut router = InteractionRouter::new();
        register(&mut router, pool);
        router
    }

    async fn reply_text(router: &InteractionRouter, custom_id: &str) -> Option<String> {
        let handler = router.resolve_component(custom_id)?;
        let interaction = BridgeInteraction {
            custom_id: custom_id.to_string(),
            user_id: 1,
            ..BridgeInteraction::default()
        };
        handler.handle(interaction).await.content
    }

    #[tokio::test]
    async fn old_never_buttons_reach_the_global_dm_optout() {
        let router = router();
        for custom_id in [
            "voice_pair:never",
            "voice_mate:never",
            "solo_lfg:never:1289721245281292288:1376335502919335936",
        ] {
            assert_eq!(
                reply_text(&router, custom_id).await.as_deref(),
                Some(DM_OPTOUT_FAILED),
                "{custom_id}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via central_test_db.sh"]
    async fn legacy_never_buttons_persist_global_optout_for_clicking_user() {
        use dl_discord::dm_gate::{
            check_dm_allowed, DmError, DmIntent, DM_OPTIN_CONFIRMATION, DM_OPTIN_CUSTOM_ID,
            DM_OPTOUT_CONFIRMATION,
        };

        let db = dl_central_db::test_pool()
            .await
            .expect("private migrated database");
        let pool = db.pool();
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)))
            .ok();
        dl_central_db::dm_optout::register_suppression_policy(pool)
            .await
            .expect("register suppression policy");
        let mut router = InteractionRouter::new();
        dl_discord::dm_gate::register(&mut router, pool.clone());
        register(&mut router, pool.clone());
        for (user_id, custom_id) in [
            (5001, "voice_pair:never"),
            (5002, "voice_mate:never"),
            (5003, "solo_lfg:never:123:9999"),
        ] {
            assert!(!dl_central_db::is_dm_opted_out(pool, user_id).await.unwrap());
            let reply = router
                .resolve_component(custom_id)
                .expect("legacy button route")
                .handle(BridgeInteraction {
                    custom_id: custom_id.to_owned(),
                    user_id,
                    ..BridgeInteraction::default()
                })
                .await;
            assert_eq!(reply.content.as_deref(), Some(DM_OPTOUT_CONFIRMATION));
            assert!(reply
                .components
                .unwrap()
                .to_string()
                .contains(DM_OPTIN_CUSTOM_ID));
            assert!(dl_central_db::is_dm_opted_out(pool, user_id).await.unwrap());
            assert!(matches!(
                check_dm_allowed(
                    Some(pool),
                    user_id,
                    DmIntent::Proactive("clip_studio_creator")
                )
                .await,
                Err(DmError::OptedOut)
            ));
            check_dm_allowed(Some(pool), user_id, DmIntent::Reply)
                .await
                .expect("user-requested reply stays available");
        }
        assert!(!dl_central_db::is_dm_opted_out(pool, 9999).await.unwrap());
        let ordinary = router
            .resolve_component("voice_mate:comment:42")
            .unwrap()
            .handle(BridgeInteraction {
                custom_id: "voice_mate:comment:42".into(),
                user_id: 5004,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(ordinary.content.as_deref(), Some(RETIRED_HINT));
        assert!(!dl_central_db::is_dm_opted_out(pool, 5004).await.unwrap());
        let generation = dl_central_db::dm_optout::consent_generation(pool, 5001)
            .await
            .unwrap()
            .unwrap();
        let undo_id = format!("{DM_OPTIN_CUSTOM_ID}:{generation}");
        let undo = router
            .resolve_component(&undo_id)
            .unwrap()
            .handle(BridgeInteraction {
                custom_id: undo_id,
                user_id: 5001,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(undo.content.as_deref(), Some(DM_OPTIN_CONFIRMATION));
        assert!(!dl_central_db::is_dm_opted_out(pool, 5001).await.unwrap());
        assert!(dl_central_db::is_dm_opted_out(pool, 5002).await.unwrap());
        assert!(dl_central_db::is_dm_opted_out(pool, 5003).await.unwrap());
    }

    #[tokio::test]
    async fn other_old_buttons_get_the_retired_hint() {
        let router = router();
        for custom_id in [
            "voice_pair:yes:42",
            "solo_lfg:enter:1:2",
            "solo_lfg:later:1:2",
            "solo_lfg:join:1:2",
            "solo_lfg:modal",
            "voice_mate:rate:again:42:1:600",
            "voice_mate:comment:42",
            "voice_mate_comment",
            "clip_submit_btn_v1",
            "clip_perm_yes_v1",
            "clip_submit_modal_v1",
            "clip_vote_select_v1:7",
            "clip_vote_mine_v1:7",
            "ccs:v1:submit",
        ] {
            assert_eq!(
                reply_text(&router, custom_id).await.as_deref(),
                Some(RETIRED_HINT),
                "{custom_id}"
            );
        }
    }
}
