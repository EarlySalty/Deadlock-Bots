use super::*;
use a21_brain_contracts::resource_authority::{
    ResourceBinding, RuntimeBinding, RuntimeHumanProof, RuntimeOperation, RuntimeRequest,
    RuntimeResource, Stage, AUTHORITY_VERSION,
};
use a21_brain_job::native_second_brain::regular::{
    authority::install_review_schema,
    publication::{
        publish, review, review_payload, Decision, GitTarget, HumanReview, Outcome, PublishCommand,
        PublishPlan, PublishResult,
    },
    run_denied_cycle,
};
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const BRANCH: &str = "native/candidates";
const HUMAN_TOKEN: &str = "synthetic-review-human-token-000000";
const WORKER: &str = "brain_native_worker";
const WORKER_SECRET: &str = "fixture-native-worker";
const ACCEPTED: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const REJECTED: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn policy() -> String {
    human_runtime_policy()
        .replace(
            "{kind=\"user\",id=\"102\"}",
            "{kind=\"user\",id=\"102\"},{kind=\"service\",id=\"company-brain-publisher\"}",
        )
        .replace(
            "runtime_bindings = [",
            "runtime_bindings = [{operation=\"publisher\",stage=\"effect\",service=\"company-brain-publisher\",purpose=\"native-test\",recipient=\"native-worker\",provider=\"local-only\",destination=\"native-test\"},",
        )
}
fn resource() -> RuntimeResource {
    RuntimeResource {
        resource: ResourceBinding {
            resource_id: "deadlock.synthetic.source".into(),
            profile_id: "fixture.private".into(),
            revision_sha256: "a".repeat(64),
        },
        generation: 0,
    }
}
fn actor() -> String {
    hex::encode(Sha256::digest("company-brain-human-v1:1:102:202"))
}
fn proof(
    f: &Fixture,
    seq: u64,
    author: &str,
    cmd: &HumanReview<'_>,
) -> anyhow::Result<RuntimeHumanProof> {
    let actor = actor();
    let request = RuntimeRequest {
        schema_version: AUTHORITY_VERSION,
        request_id: format!("native-review-{seq}"),
        session_id: format!("discord.{actor}"),
        binding: RuntimeBinding {
            operation: RuntimeOperation::Review,
            stage: Stage::Effect,
            service: "company-brain-review-human".into(),
            purpose: "native-test".into(),
            recipient: "human-actor".into(),
            provider: "local-only".into(),
            destination: "native-test".into(),
            model: None,
        },
        resources: vec![resource()],
        release_id: "fixture-release".into(),
        manifest_sha256: "b".repeat(64),
        payload_sha256: review_payload(cmd)?,
        human_actor_sha256: Some(actor),
    };
    let gate: dl_access_gate::resource::RuntimeRequest =
        serde_json::from_value(serde_json::to_value(&request)?)?;
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&gate)?));
    let now = chrono::Utc::now();
    let message_id = (((now.timestamp_millis() as u64 - 1420070400000) << 22) | seq).to_string();
    f.messages.lock().map_err(|_| anyhow::anyhow!("fixture messages poisoned"))?.insert(format!("/channels/202/messages/{message_id}"), json!({
        "id":message_id,"channel_id":"202","author":{"id":author,"bot":false},
        "type":0,"timestamp":now.to_rfc3339(),"edited_timestamp":null,"content":format!("!brain-authorize {hash}")
    }));
    Ok(RuntimeHumanProof {
        request,
        guild_id: "1".into(),
        user_id: "102".into(),
        channel_id: "202".into(),
        message_id,
    })
}
fn plan(id: &str) -> PublishPlan {
    PublishPlan {
        request_id: id.into(),
        session_id: "native-publisher".into(),
        release_id: "fixture-release".into(),
        manifest_sha256: "b".repeat(64),
        resources: vec![resource()],
    }
}
fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    assert!(out.status.success(), "git {args:?}");
    Ok(String::from_utf8(out.stdout)?.trim_end().to_string())
}
fn refuse_upstream(root: &Path, refused: bool) -> anyhow::Result<()> {
    let mode = if refused { 0o555 } else { 0o755 };
    std::fs::set_permissions(
        root.join("upstream.git/refs/heads/native"),
        std::fs::Permissions::from_mode(mode),
    )?;
    Ok(())
}
fn upstream_head(root: &Path) -> anyhow::Result<String> {
    git(
        &root.join("upstream.git"),
        &["rev-parse", &format!("refs/heads/{BRANCH}")],
    )
}
fn upstream_count(root: &Path) -> anyhow::Result<i64> {
    Ok(git(
        &root.join("upstream.git"),
        &["rev-list", "--count", &format!("refs/heads/{BRANCH}")],
    )?
    .parse()?)
}
async fn ledger(
    owner: &sqlx::PgPool,
) -> anyhow::Result<(
    Vec<(String, i64, String)>,
    i64,
    Vec<(Option<String>, String, i64)>,
)> {
    let subjects = sqlx::query_as("SELECT proposal_hash,version,status FROM brain_feeder_native.review_subjects ORDER BY proposal_hash")
        .fetch_all(owner).await?;
    let events = sqlx::query_scalar("SELECT count(*) FROM brain_feeder_native.review_events")
        .fetch_one(owner)
        .await?;
    let receipts = sqlx::query_as("SELECT candidate_commit,status,writer_generation FROM brain_feeder_native.local_publish_receipts")
        .fetch_all(owner).await?;
    Ok((subjects, events, receipts))
}
async fn child(
    root: &Path,
    db: &str,
    origin: &str,
    run: i64,
    head: &str,
    id: &str,
) -> anyhow::Result<String> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "mcp::gate::tests::a21_review_publisher::publisher_restart_child",
            "--ignored",
            "--nocapture",
        ])
        .env("A21_PUBLISH_CHILD", "1")
        .env("A21_PUBLISH_ROOT", root)
        .env("A21_PUBLISH_DB", db)
        .env("A21_PUBLISH_ORIGIN", origin)
        .env("A21_PUBLISH_RUN", run.to_string())
        .env("A21_PUBLISH_HEAD", head)
        .env("A21_PUBLISH_REQUEST", id);
    let out = tokio::task::spawn_blocking(move || command.output()).await??;
    assert!(
        out.status.success(),
        "publisher child failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("native publisher child: "))
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("publisher child result missing"))
}

#[tokio::test]
async fn a21_human_review_and_gated_publisher_effect() -> anyhow::Result<()> {
    let f = fixture(Some(&policy()), true, CACHE_MS).await;
    let owner = f.db.pool();
    install_review_schema(owner).await?;
    sqlx::raw_sql("DO $$BEGIN CREATE ROLE brain_native_worker LOGIN PASSWORD 'fixture-native-worker'; EXCEPTION WHEN duplicate_object THEN NULL; END$$;
        GRANT USAGE ON SCHEMA brain_feeder_native,brain_authority TO brain_native_worker;
        GRANT SELECT ON brain_feeder_native.publisher_control TO brain_native_worker;
        GRANT SELECT,INSERT ON brain_feeder_native.digest_runs,brain_feeder_native.digest_attempts,brain_feeder_native.publish_intents,brain_feeder_native.plan_runs,brain_feeder_native.model_errors,brain_feeder_native.review_events TO brain_native_worker;
        GRANT SELECT,UPDATE ON brain_feeder_native.review_subjects TO brain_native_worker;
        GRANT SELECT,INSERT,UPDATE ON brain_feeder_native.local_publish_receipts TO brain_native_worker;
        GRANT USAGE ON ALL SEQUENCES IN SCHEMA brain_feeder_native TO brain_native_worker;
        GRANT EXECUTE ON FUNCTION brain_authority.consume_runtime(text,text,text,text),brain_authority.runtime_bound(text,text) TO brain_native_worker;
        UPDATE brain_feeder_native.publisher_control SET writer='native',generation=3 WHERE singleton;")
        .execute(owner).await?;
    let worker_options = (*owner.connect_options())
        .clone()
        .username(WORKER)
        .password(WORKER_SECRET);
    let worker = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(worker_options)
        .await?;
    let origin = format!("http://{}", f.addr);
    run_denied_cycle(&worker, 0, 604800).await?;
    let run: i64 = sqlx::query_scalar("SELECT id FROM brain_feeder_native.digest_runs")
        .fetch_one(owner)
        .await?;
    sqlx::query("INSERT INTO brain_feeder_native.review_subjects(run_id,proposal_hash) VALUES($1,$2),($1,$3)")
        .bind(run).bind(ACCEPTED).bind(REJECTED).execute(owner).await?;

    let root = f.dir.path().join("publication");
    std::fs::create_dir(&root)?;
    git(
        &root,
        &["init", "-q", "--bare", "-b", BRANCH, "upstream.git"],
    )?;
    git(&root, &["init", "-q", "-b", BRANCH, "work"])?;
    let work = root.join("work");
    std::fs::write(work.join("base.md"), "synthetic base\n")?;
    git(&work, &["add", "base.md"])?;
    git(&work, &["commit", "-qm", "fixture base"])?;
    git(
        &work,
        &[
            "remote",
            "add",
            "origin",
            root.join("upstream.git")
                .to_str()
                .context("upstream path")?,
        ],
    )?;
    git(
        &work,
        &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )?;
    let target = GitTarget::open(work.clone(), BRANCH)?;
    let base = target.head()?;
    assert_eq!(target.remote()?, base);
    let publish_at = |proposal: &'static str, generation: i64, id: &str| {
        let (worker, origin, target, base, id) = (
            worker.clone(),
            origin.clone(),
            &target,
            base.clone(),
            id.to_string(),
        );
        async move {
            publish(
                &worker,
                &origin,
                PUBLISHER_TEST_TOKEN,
                target,
                plan(&id),
                PublishCommand {
                    run,
                    proposal,
                    generation,
                    expected_head: &base,
                    expected_remote: &base,
                },
            )
            .await
        }
    };

    assert_eq!(
        publish_at(ACCEPTED, 3, "publish-open").await?,
        PublishResult::Denied
    );
    let issued: i64 = sqlx::query_scalar("SELECT count(*) FROM brain_authority.permit WHERE runtime_wire::jsonb->'binding'->>'operation'='publisher'")
        .fetch_one(owner).await?;
    assert_eq!(issued, 1, "gate issued the publisher permit");
    let (subjects, events, receipts) = ledger(owner).await?;
    assert_eq!(
        subjects,
        vec![
            (ACCEPTED.into(), 0, "open".into()),
            (REJECTED.into(), 0, "open".into())
        ]
    );
    assert_eq!((events, receipts.len()), (0, 0));
    assert_eq!(
        (target.head()?, upstream_head(&root)?),
        (base.clone(), base.clone())
    );

    let reject = HumanReview {
        run,
        proposal: REJECTED,
        expected: 0,
        key: "reject-e",
        decision: Decision::Reject,
    };
    assert_eq!(
        review(
            &worker,
            &origin,
            HUMAN_TOKEN,
            proof(&f, 1, "999", &reject)?,
            again(&reject)
        )
        .await?,
        Outcome::Denied
    );
    assert_eq!(ledger(owner).await?.1, 0, "foreign author cannot review");
    let mut forged = proof(&f, 2, "102", &reject)?;
    forged.request.payload_sha256 = "f".repeat(64);
    assert_eq!(
        review(&worker, &origin, HUMAN_TOKEN, forged, again(&reject)).await?,
        Outcome::Denied
    );
    assert_eq!(
        review(
            &worker,
            &origin,
            HUMAN_TOKEN,
            proof(&f, 3, "102", &reject)?,
            again(&reject)
        )
        .await?,
        Outcome::Applied(1)
    );
    let actors: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT actor_hash,old_status,new_status FROM brain_feeder_native.review_events",
    )
    .fetch_all(owner)
    .await?;
    assert_eq!(actors, vec![(actor(), "open".into(), "rejected".into())]);
    assert_eq!(
        publish_at(REJECTED, 3, "publish-rejected").await?,
        PublishResult::Denied
    );

    let accept = HumanReview {
        run,
        proposal: ACCEPTED,
        expected: 0,
        key: "accept-d",
        decision: Decision::Accept,
    };
    assert_eq!(
        review(
            &worker,
            &origin,
            HUMAN_TOKEN,
            proof(&f, 4, "102", &accept)?,
            again(&accept)
        )
        .await?,
        Outcome::Applied(1)
    );
    assert_eq!(
        review(
            &worker,
            &origin,
            HUMAN_TOKEN,
            proof(&f, 5, "102", &accept)?,
            again(&accept)
        )
        .await?,
        Outcome::Replayed(1)
    );
    let (subjects, events, receipts) = ledger(owner).await?;
    assert_eq!(
        subjects,
        vec![
            (ACCEPTED.into(), 1, "accepted".into()),
            (REJECTED.into(), 1, "rejected".into())
        ]
    );
    assert_eq!((events, receipts.len()), (2, 0));
    assert_eq!(upstream_head(&root)?, base);

    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(owner)
        .await?;
    refuse_upstream(&root, true)?;
    assert_eq!(
        child(&root, &db, &origin, run, &base, "publish-child-1").await?,
        "PushUnknown"
    );
    let candidate = target.head()?;
    assert_ne!(candidate, base);
    assert_eq!(upstream_head(&root)?, base);
    assert_eq!(
        ledger(owner).await?.2,
        vec![(Some(candidate.clone()), "push_unknown".into(), 3)]
    );
    refuse_upstream(&root, false)?;
    assert_eq!(
        child(&root, &db, &origin, run, &base, "publish-child-2").await?,
        "Committed"
    );
    assert_eq!(
        (upstream_head(&root)?, upstream_count(&root)?),
        (candidate.clone(), 2)
    );
    assert_eq!(
        ledger(owner).await?.2,
        vec![(Some(candidate.clone()), "committed".into(), 3)]
    );

    assert_eq!(sqlx::query("UPDATE brain_feeder_native.publisher_control SET writer='legacy',generation=generation+1 WHERE singleton AND generation=3")
        .execute(owner).await?.rows_affected(), 1);
    assert!(publish_at(ACCEPTED, 3, "publish-legacy").await.is_err());
    assert!(publish_at(ACCEPTED, 4, "publish-legacy-current")
        .await
        .is_err());
    assert_eq!(sqlx::query("UPDATE brain_feeder_native.publisher_control SET writer='native',generation=generation+1 WHERE singleton AND generation=4")
        .execute(owner).await?.rows_affected(), 1);
    assert!(publish_at(ACCEPTED, 3, "publish-stale").await.is_err());
    assert_eq!(
        publish_at(ACCEPTED, 5, "publish-current").await?,
        PublishResult::Committed
    );
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM brain_feeder_native.digest_runs")
        .fetch_all(owner)
        .await?;
    assert_eq!(ids, vec![run]);
    assert_eq!(
        ledger(owner).await?.2,
        vec![(Some(candidate.clone()), "committed".into(), 3)]
    );
    assert_eq!(
        (
            target.head()?,
            upstream_head(&root)?,
            upstream_count(&root)?
        ),
        (candidate.clone(), candidate, 2)
    );
    worker.close().await;
    Ok(())
}
fn again<'a>(c: &HumanReview<'a>) -> HumanReview<'a> {
    HumanReview {
        run: c.run,
        proposal: c.proposal,
        expected: c.expected,
        key: c.key,
        decision: c.decision,
    }
}

#[tokio::test]
#[ignore = "only invoked as exact subprocess by the native publisher harness test"]
async fn publisher_restart_child() -> anyhow::Result<()> {
    if std::env::var("A21_PUBLISH_CHILD").as_deref() != Ok("1") {
        return Ok(());
    }
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let opts: sqlx::postgres::PgConnectOptions = var("DATABASE_URL").parse()?;
    let pool = sqlx::PgPool::connect_with(
        opts.database(&var("A21_PUBLISH_DB"))
            .username(WORKER)
            .password(WORKER_SECRET),
    )
    .await?;
    let root = std::path::PathBuf::from(var("A21_PUBLISH_ROOT"));
    let target = GitTarget::open(root.join("work"), BRANCH)?;
    let head = var("A21_PUBLISH_HEAD");
    let result = publish(
        &pool,
        &var("A21_PUBLISH_ORIGIN"),
        PUBLISHER_TEST_TOKEN,
        &target,
        plan(&var("A21_PUBLISH_REQUEST")),
        PublishCommand {
            run: var("A21_PUBLISH_RUN").parse()?,
            proposal: ACCEPTED,
            generation: 3,
            expected_head: &head,
            expected_remote: &head,
        },
    )
    .await?;
    pool.close().await;
    println!("native publisher child: {result:?}");
    Ok(())
}
