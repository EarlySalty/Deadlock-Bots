#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use dl_discord::dm_gate::{attach_optout_button, DmIntent, DM_OPTOUT_CUSTOM_ID};
use serde_json::{json, Map, Value};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf()
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_the_gate_opens_dm_channels() {
    let root = workspace_root();
    let gate = root.join("crates/dl-discord/src/dm_gate.rs");
    let mut files = Vec::new();
    rust_sources(&root.join("crates"), &mut files);
    rust_sources(&root.join("bin"), &mut files);
    let forbidden = [
        "http.create_private_channel(",
        "recipient_id",
        "create_dm_channel(",
        "direct_message(",
    ];
    let offenders: Vec<String> = files
        .iter()
        .filter(|path| **path != gate && !path.ends_with("tests/dm_gate_contract.rs"))
        .filter_map(|path| {
            let source = std::fs::read_to_string(path).ok()?;
            forbidden
                .iter()
                .find(|needle| source.contains(*needle))
                .map(|needle| format!("{} enthaelt {needle}", path.display()))
        })
        .collect();
    assert!(offenders.is_empty(), "DM ohne Gate: {offenders:?}");
}

#[test]
fn only_proactive_dms_are_gated() {
    assert!(DmIntent::Proactive("test").is_gated());
    assert!(!DmIntent::Reply.is_gated());
    assert!(!DmIntent::Moderation.is_gated());
    assert!(!DmIntent::Security.is_gated());
    assert!(!DmIntent::Cleanup.is_gated());
    assert!(!DmIntent::Internal.is_gated());
    assert!(!DmIntent::CoachingDuty.is_gated());
}

#[test]
fn optout_button_is_attached_once() {
    let mut body: Map<String, Value> = Map::new();
    body.insert("content".into(), json!("Hallo"));
    attach_optout_button(&mut body);
    attach_optout_button(&mut body);
    let rendered = body["components"].to_string();
    assert_eq!(rendered.matches(DM_OPTOUT_CUSTOM_ID).count(), 1);
}

#[cfg(feature = "testing")]
mod db {
    use dl_central_db::testing::test_pool;
    use dl_discord::dm_gate::{check_dm_allowed, claim_requested_reply, DmError, DmIntent};

    async fn setup_keys(pool: &sqlx::PgPool) {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            dl_central_db::dm_optout::initialize_suppression_keys(&format!(
                "1;1:{}",
                "11".repeat(32)
            ))
            .unwrap()
        });
        dl_central_db::dm_optout::register_suppression_policy(pool)
            .await
            .expect("register suppression policy");
    }

    fn has_dsn() -> bool {
        ["CENTRAL_TEST_DSN", "DATABASE_URL", "DEADLOCK_CENTRAL_DSN"]
            .iter()
            .any(|name| std::env::var(name).is_ok())
    }

    #[tokio::test]
    #[ignore = "requires a central Postgres DSN; run with --include-ignored"]
    async fn opted_out_user_gets_no_proactive_dm_but_exempt_paths_pass() {
        if !has_dsn() {
            eprintln!(
                "skipping: CENTRAL_TEST_DSN, DATABASE_URL or DEADLOCK_CENTRAL_DSN is required"
            );
            return;
        }
        let db = test_pool().await.expect("create migrated test pool");
        let pool = db.pool();
        setup_keys(pool).await;
        let user_id = 292_362_192_219_668_480_u64;

        check_dm_allowed(Some(pool), user_id, DmIntent::Proactive("test"))
            .await
            .expect("not opted out yet");

        sqlx::query(
            "INSERT INTO bot.kv_store (ns, k, v) VALUES ('solo_lfg_never_ask', $1, 'true')",
        )
        .bind(user_id.to_string())
        .execute(pool)
        .await
        .expect("feature opt-out");

        assert!(dl_central_db::is_dm_opted_out(pool, user_id)
            .await
            .expect("read global opt-out"));
        assert!(matches!(
            check_dm_allowed(Some(pool), user_id, DmIntent::Proactive("voice_feedback")).await,
            Err(DmError::OptedOut)
        ));
        for intent in [
            DmIntent::Reply,
            DmIntent::Moderation,
            DmIntent::Security,
            DmIntent::Cleanup,
            DmIntent::CoachingDuty,
        ] {
            check_dm_allowed(Some(pool), user_id, intent)
                .await
                .expect("exempt path passes");
        }

        let other = 4_242_u64;
        dl_central_db::set_dm_opted_out(pool, other, "dm_optout_button")
            .await
            .expect("button opt-out");
        assert!(matches!(
            check_dm_allowed(Some(pool), other, DmIntent::Proactive("router_intro")).await,
            Err(DmError::OptedOut)
        ));
    }

    async fn requested_reply_allowed(pool: &sqlx::PgPool, user_id: u64) -> bool {
        match claim_requested_reply(Some(pool), user_id).await {
            Ok(claim) => {
                drop(claim);
                true
            }
            Err(DmError::OptedOut) => false,
            Err(err) => panic!("requested reply gate failed: {err}"),
        }
    }

    #[tokio::test]
    async fn privacy_hidden_members_get_requested_replies_unless_they_stopped_dms() {
        if !has_dsn() {
            eprintln!(
                "skipping: CENTRAL_TEST_DSN, DATABASE_URL or DEADLOCK_CENTRAL_DSN is required"
            );
            return;
        }
        let db = test_pool().await.expect("create migrated test pool");
        let pool = db.pool();
        setup_keys(pool).await;
        let opted_out_member = 5_101_u64;
        let deleted_member = 5_102_u64;
        let stopped_dms = 5_103_u64;
        let feature_stop = 5_104_u64;
        let ordinary = 5_105_u64;

        for user_id in [opted_out_member, stopped_dms, feature_stop] {
            exec(
                pool,
                "INSERT INTO core.user_privacy(user_id, opted_out, reason) VALUES($1, TRUE, 'test')",
                user_id,
            )
            .await;
        }
        exec(
            pool,
            "INSERT INTO core.user_privacy(user_id, opted_out, deleted_at, reason) VALUES($1, TRUE, now(), 'test')",
            deleted_member,
        )
        .await;
        dl_central_db::set_dm_opted_out(pool, stopped_dms, "dm_optout_button")
            .await
            .expect("button opt-out");
        sqlx::query(
            "INSERT INTO bot.kv_store (ns, k, v) VALUES ('solo_lfg_never_ask', $1, 'true')",
        )
        .bind(feature_stop.to_string())
        .execute(pool)
        .await
        .expect("feature opt-out");

        for user_id in [opted_out_member, deleted_member, stopped_dms, feature_stop] {
            assert!(
                matches!(
                    check_dm_allowed(Some(pool), user_id, DmIntent::Proactive("brain")).await,
                    Err(DmError::OptedOut)
                ),
                "proactive DM to hidden member {user_id}"
            );
        }
        assert!(requested_reply_allowed(pool, opted_out_member).await);
        assert!(requested_reply_allowed(pool, deleted_member).await);
        assert!(requested_reply_allowed(pool, ordinary).await);
        assert!(!requested_reply_allowed(pool, stopped_dms).await);
        assert!(!requested_reply_allowed(pool, feature_stop).await);
        assert!(matches!(
            claim_requested_reply(None, opted_out_member).await,
            Err(DmError::GateUnavailable(_))
        ));
    }

    async fn opted_out(pool: &sqlx::PgPool, user_id: u64) -> bool {
        dl_central_db::is_dm_opted_out(pool, user_id)
            .await
            .expect("read global opt-out")
    }

    async fn exec(pool: &sqlx::PgPool, sql: &str, user_id: u64) {
        sqlx::query(sql)
            .bind(i64::try_from(user_id).expect("user id fits"))
            .execute(pool)
            .await
            .expect("execute statement");
    }

    async fn retired_row_value(pool: &sqlx::PgPool, user_id: u64) -> String {
        sqlx::query_scalar("SELECT v FROM bot.kv_store WHERE ns = 'voice_pair_never' AND k = $1")
            .bind(user_id.to_string())
            .fetch_one(pool)
            .await
            .expect("retired row")
    }

    #[tokio::test]
    #[ignore = "requires a central Postgres DSN; run with --include-ignored"]
    async fn own_click_lifts_retired_survey_block_and_nothing_else_does() {
        if !has_dsn() {
            eprintln!(
                "skipping: CENTRAL_TEST_DSN, DATABASE_URL or DEADLOCK_CENTRAL_DSN is required"
            );
            return;
        }
        let db = test_pool().await.expect("create migrated test pool");
        let pool = db.pool();
        setup_keys(pool).await;
        let kv_on = "INSERT INTO bot.kv_store (ns, k, v) VALUES ('voice_pair_never', $1::BIGINT::TEXT, 'true')";

        let survey_only = 5_201_u64;
        let untouched = 5_202_u64;
        let second_source = 5_203_u64;
        for user_id in [survey_only, untouched, second_source] {
            exec(pool, kv_on, user_id).await;
        }
        dl_central_db::dm_optout::set_dm_opted_out(pool, survey_only, "dm_optout_button")
            .await
            .unwrap();
        let generation = dl_central_db::dm_optout::consent_generation(pool, survey_only)
            .await
            .unwrap()
            .expect("button offered");
        assert!(opted_out(pool, survey_only).await, "no click yet");
        assert!(dl_central_db::dm_optout::confirm_dm_opt_in(
            pool,
            survey_only,
            &generation,
            &generation
        )
        .await
        .unwrap());
        assert!(!opted_out(pool, survey_only).await);
        assert_eq!(retired_row_value(pool, survey_only).await, "false");
        assert!(opted_out(pool, untouched).await);
        assert_eq!(retired_row_value(pool, untouched).await, "true");

        exec(
            pool,
            "INSERT INTO turnier.tournament_dm_optout (discord_id, scope, created_at) VALUES ($1, 'fun', now())",
            second_source,
        )
        .await;
        assert!(
            dl_central_db::dm_optout::consent_generation(pool, second_source)
                .await
                .unwrap()
                .is_none()
        );
        assert!(opted_out(pool, second_source).await);
        assert_eq!(retired_row_value(pool, second_source).await, "true");
    }

    #[tokio::test]
    #[ignore = "requires a central Postgres DSN; run with --include-ignored"]
    async fn legacy_reversal_requires_explicit_global_consent_and_keeps_button() {
        if !has_dsn() {
            eprintln!(
                "skipping: CENTRAL_TEST_DSN, DATABASE_URL or DEADLOCK_CENTRAL_DSN is required"
            );
            return;
        }
        let db = test_pool().await.expect("create migrated test pool");
        let pool = db.pool();
        setup_keys(pool).await;
        let kv_on = "INSERT INTO bot.kv_store (ns, k, v) VALUES ('voice_pair_never', $1::BIGINT::TEXT, 'true')";
        let kv_delete =
            "DELETE FROM bot.kv_store WHERE ns = 'voice_pair_never' AND k = $1::BIGINT::TEXT";
        let tournament_on = "INSERT INTO turnier.tournament_dm_optout (discord_id, scope, created_at) VALUES ($1, 'fun', now())";
        let tournament_delete = "DELETE FROM turnier.tournament_dm_optout WHERE discord_id = $1";

        let two_sources = 5_001_u64;
        exec(pool, kv_on, two_sources).await;
        exec(pool, tournament_on, two_sources).await;
        exec(pool, kv_delete, two_sources).await;
        assert!(
            opted_out(pool, two_sources).await,
            "tournament source still active"
        );
        exec(pool, tournament_delete, two_sources).await;
        assert!(
            opted_out(pool, two_sources).await,
            "legacy reversal is not global consent"
        );

        let flipped = 5_002_u64;
        exec(pool, kv_on, flipped).await;
        assert!(opted_out(pool, flipped).await);
        exec(
            pool,
            "UPDATE bot.kv_store SET v = 'false' WHERE ns = 'voice_pair_never' AND k = $1::BIGINT::TEXT",
            flipped,
        )
        .await;
        assert!(
            opted_out(pool, flipped).await,
            "kv reversal is not global consent"
        );

        let button = 5_003_u64;
        exec(pool, kv_on, button).await;
        dl_central_db::set_dm_opted_out(pool, button, "dm_optout_button")
            .await
            .expect("button opt-out");
        exec(pool, kv_delete, button).await;
        assert!(
            opted_out(pool, button).await,
            "button source survives feature reversal"
        );
        let old = dl_central_db::dm_optout::consent_generation(pool, button)
            .await
            .unwrap()
            .unwrap();
        dl_central_db::set_dm_opted_out(pool, button, "dm_optout_button")
            .await
            .unwrap();
        let generation = dl_central_db::dm_optout::consent_generation(pool, button)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(old, generation);
        assert!(
            !dl_central_db::dm_optout::confirm_dm_opt_in(pool, button, &old, &old)
                .await
                .unwrap()
        );
        assert!(opted_out(pool, button).await);
        assert!(dl_central_db::dm_optout::confirm_dm_opt_in(
            pool,
            button,
            &generation,
            &generation
        )
        .await
        .unwrap());
        assert!(
            !opted_out(pool, button).await,
            "undo removes the global flag"
        );

        assert!(dl_central_db::dm_optout::confirm_dm_opt_in(
            pool,
            button,
            &generation,
            &generation
        )
        .await
        .unwrap());
        dl_central_db::set_dm_opted_out(pool, button, "dm_optout_button")
            .await
            .unwrap();
        assert!(!dl_central_db::dm_optout::confirm_dm_opt_in(
            pool,
            button,
            &generation,
            &generation
        )
        .await
        .unwrap());
        assert!(opted_out(pool, button).await);
        let erased = 5_004_u64;
        exec(pool, kv_on, erased).await;
        exec(
            pool,
            "INSERT INTO core.user_privacy (user_id, opted_out, deleted_at) VALUES ($1, TRUE, now())",
            erased,
        )
        .await;
        exec(pool, kv_delete, erased).await;
        assert!(
            opted_out(pool, erased).await,
            "erasure keeps the global flag"
        );
    }

    #[tokio::test]
    async fn missing_gate_fails_closed() {
        assert!(matches!(
            check_dm_allowed(None, 1, DmIntent::Proactive("test")).await,
            Err(DmError::GateUnavailable(_))
        ));
        check_dm_allowed(None, 1, DmIntent::Moderation)
            .await
            .expect("moderation needs no gate");
    }
}
