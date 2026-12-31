use std::time::Instant;

use crate::{
    guild_modules::ROW_GENERATOR,
    guild_rollbacks::{execute, upgrade_from},
};

const BEFORE: i64 = 20261230173600;

const FILL: &str = "
    SET session_replication_role = replica;
    SELECT public.seed_row(format('%I.%I', schemaname, tablename)::regclass, '{}')
      FROM pg_tables, generate_series(1, 500)
     WHERE schemaname IN ('coaching', 'scrim', 'turnier')
       AND tablename IN ('matches', 'teams', 'coaches', 'coachees', 'sessions', 'goals');
    SELECT public.seed_row('scrim.lagebild_snapshots', jsonb_build_object('id', n))
      FROM generate_series(1000001, 1011000) n;
    SELECT public.seed_row('scrim.ai_runs', jsonb_build_object('id', n))
      FROM generate_series(1000001, 1011000) n;
    SELECT public.seed_row('scrim.ai_decision_refs', jsonb_build_object('run_id', n))
      FROM generate_series(1000001, 1011000) n;
    INSERT INTO scrim.lagebild_evidences (snapshot_id, evidence_type, label, payload)
    SELECT 1000001 + n % 11000, 'x', 'x', '{}' FROM generate_series(1, 121000) n;
    RESET session_replication_role;
    ANALYZE";

const MEASURE: &str = "
    SELECT clock_timestamp() - now(), string_agg(mode || ' ' || tables, ', ')
      FROM (SELECT l.mode, count(*) AS tables FROM pg_locks l
              JOIN pg_class c ON c.oid = l.relation AND c.relkind = 'r'
               AND c.relnamespace::regnamespace::text IN ('coaching', 'scrim', 'turnier')
             WHERE l.pid = pg_backend_pid() GROUP BY 1) held";

const INSERTS: [(&str, &str); 2] = [
    (
        "scrim.lagebild_evidences",
        "INSERT INTO scrim.lagebild_evidences (snapshot_id, evidence_type, label, payload)
         SELECT 1000001 + n % 11000, 'x', 'x', '{}' FROM generate_series(1, 20000) n",
    ),
    (
        "scrim.ai_decision_refs",
        "SELECT public.seed_row('scrim.ai_decision_refs',
                                jsonb_build_object('run_id', 1000001 + n % 11000))
           FROM generate_series(1, 5000) n",
    ),
];

#[tokio::test]
#[ignore = "measurement"]
async fn guild_module_measurement() {
    upgrade_from(BEFORE, |pool| async move {
        execute(&pool, ROW_GENERATOR).await;
        execute(&pool, FILL).await;
        execute(
            &pool,
            "CREATE TABLE public.measured (took interval, locks text)",
        )
        .await;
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
        for (table, insert) in INSERTS {
            for round in 0..3 {
                for mode in ["ENABLE", "DISABLE"] {
                    let switch = format!(
                        "DO $$ DECLARE t text; BEGIN
                           FOR t IN SELECT tgname FROM pg_trigger
                                     WHERE tgrelid = '{table}'::regclass
                                       AND tgname LIKE 'guild_parent%'
                           LOOP EXECUTE format('ALTER TABLE {table} {mode} TRIGGER %I', t);
                           END LOOP; END $$"
                    );
                    execute(&pool, &switch).await;
                    let start = Instant::now();
                    execute(&pool, insert).await;
                    println!(
                        "MEASURE {table} round {round} trigger {mode} {:?}",
                        start.elapsed()
                    );
                }
            }
        }
    })
    .await;
}
