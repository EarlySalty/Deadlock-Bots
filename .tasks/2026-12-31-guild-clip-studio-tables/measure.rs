use std::time::Instant;

use crate::guild_rollbacks::{execute, upgrade_from};

const BEFORE: i64 = 20261231120000;

const FILL: &str = "
    INSERT INTO clip_studio.license_versions (version, text, checkbox, text_hash)
    VALUES ('m', 't', 'c', decode(repeat('00', 32), 'hex'));
    INSERT INTO clip_studio.settings (guild_id, license_version)
    VALUES (core.home_guild_id(), 'm');
    INSERT INTO clip_studio.consents (id, subject_kind, subject_id, mode, license_version)
    OVERRIDING SYSTEM VALUE
    SELECT n, 'discord', n::text, 'manual', 'm' FROM generate_series(1, 20000) n;
    INSERT INTO clip_studio.clips
        (guild_id, id, source_kind, external_id, credit_name, consent_id, state)
    OVERRIDING SYSTEM VALUE
    SELECT core.home_guild_id(), n, 'file', n::text, 'x', 1 + n % 20000, 'ready'
      FROM generate_series(1, 100000) n;
    INSERT INTO clip_studio.projects (guild_id, id, title) OVERRIDING SYSTEM VALUE
    SELECT core.home_guild_id(), n, 'x' FROM generate_series(1, 5000) n;
    INSERT INTO clip_studio.project_items (project_id, clip_id, position)
    SELECT 1 + (n - 1) / 20, n, 1 + (n - 1) % 20 FROM generate_series(1, 100000) n;
    INSERT INTO clip_studio.publications (id, project_id, content_hash) OVERRIDING SYSTEM VALUE
    SELECT n, n, decode(repeat('00', 32), 'hex') FROM generate_series(1, 5000) n;
    INSERT INTO clip_studio.publication_items
        (publication_id, position, clip_id, credit_name, consent_id, license_version, clip_sha256)
    SELECT 1 + (n - 1) / 20, 1 + (n - 1) % 20, n, 'x', 1, 'm', decode(repeat('00', 32), 'hex')
      FROM generate_series(1, 100000) n;
    INSERT INTO clip_studio.ballots (publication_id, voter_id, clip_id)
    SELECT 1 + (n - 1) / 20, voter, n
      FROM generate_series(1, 100000, 20) n, generate_series(1, 20) voter;
    INSERT INTO clip_studio.audit (action, target)
    SELECT 'x', 'clip:' || n FROM generate_series(1, 200000) n;
    INSERT INTO clip_studio.outbox (lane, kind, ref_id, first_due_at, scheduled_at)
    SELECT 'fast', 'x', n, now(), now() FROM generate_series(1, 100000) n;
    ANALYZE";

const MEASURE: &str = "
    SELECT clock_timestamp() - now(), string_agg(mode || ' ' || tables, ', ')
      FROM (SELECT l.mode, count(*) AS tables FROM pg_locks l
              JOIN pg_class c ON c.oid = l.relation AND c.relkind = 'r'
               AND c.relnamespace::regnamespace::text = 'clip_studio'
             WHERE l.pid = pg_backend_pid() GROUP BY 1) held";

const ITEMS: &str = "INSERT INTO clip_studio.publication_items
        (publication_id, position, clip_id, credit_name, consent_id, license_version, clip_sha256)
     SELECT 1, n, 20 + n, 'x', 1, 'm', decode(repeat('00', 32), 'hex')
       FROM generate_series(101, 20100) n";

#[tokio::test]
#[ignore = "measurement"]
async fn guild_clip_measurement() {
    upgrade_from(BEFORE, |pool| async move {
        execute(&pool, FILL).await;
        execute(
            &pool,
            "CREATE TABLE public.measured (took interval, locks text)",
        )
        .await;
        let insert = |step: &'static str| {
            let pool = pool.clone();
            async move {
                for round in 0..3 {
                    let start = Instant::now();
                    execute(&pool, ITEMS).await;
                    println!("MEASURE {step} round {round} {:?}", start.elapsed());
                    execute(
                        &pool,
                        "DELETE FROM clip_studio.publication_items WHERE position > 100",
                    )
                    .await;
                }
            }
        };
        insert("20000 items before").await;
        let all = sqlx::migrate!("./migrations");
        for migration in all.iter().filter(|migration| migration.version > BEFORE) {
            let measured = format!(
                "BEGIN; {}; INSERT INTO public.measured {MEASURE}; COMMIT",
                migration.sql
            );
            execute(&pool, &measured).await;
        }
        let measured: Vec<(String, String)> =
            sqlx::query_as("SELECT took::text, coalesce(locks, 'none') FROM public.measured")
                .fetch_all(&pool)
                .await
                .expect("measured");
        for (migration, (took, locks)) in all
            .iter()
            .filter(|migration| migration.version > BEFORE)
            .zip(measured)
        {
            println!("MEASURE {} {took} {locks}", migration.version);
        }
        insert("20000 items after").await;
    })
    .await;
}
