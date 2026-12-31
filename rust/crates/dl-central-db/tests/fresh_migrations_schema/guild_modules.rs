use std::{collections::BTreeSet, time::Duration};

use dl_central_db::testing::test_pool;
use sqlx::{Connection, PgPool, Row};

use crate::guild_rollbacks::{
    execute, migrate_server_packages, rollbacks, upgrade_from, LAST_PACKAGE,
};

const BEFORE_MODULES: i64 = 20261230173600;
const MODULE_TABLES: usize = 99;
const TABLES_SINCE_MODULES: usize = 1;
const MODULE_EDGES: usize = 174;
const CLIP_EDGES: usize = 2;
const FOREIGN: i64 = 7;

const PERSON_TABLES: [&str; 4] = [
    "turnier.rank_cache",
    "turnier.sessions",
    "turnier.user_consents",
    "turnier.user_profiles",
];

const PROTECTED_JOURNALS: [&str; 4] = [
    "scrim.ai_decision_refs",
    "scrim.audit_events",
    "scrim.match_result_selection_events",
    "scrim.runtime_control_history",
];

const MODULE_INDEXES: [&str; 18] = [
    "CREATE UNIQUE INDEX ai_runs_guild_active_idempotency_uidx ON scrim.ai_runs USING btree (guild_id, run_kind, idempotency_key) WHERE (state = ANY (ARRAY['queued'::text, 'running'::text, 'retry'::text]))",
    "CREATE UNIQUE INDEX ai_runs_guild_idempotency_generation_uidx ON scrim.ai_runs USING btree (guild_id, run_kind, idempotency_key, idempotency_generation)",
    "CREATE UNIQUE INDEX announcement_drafts_guild_active_idempotency_uidx ON scrim.announcement_drafts USING btree (guild_id, idempotency_key) WHERE (status = ANY (ARRAY['draft'::text, 'pending_approval'::text, 'approved'::text, 'publishing'::text]))",
    "CREATE UNIQUE INDEX announcement_drafts_guild_idempotency_generation_uidx ON scrim.announcement_drafts USING btree (guild_id, idempotency_key, idempotency_generation)",
    "CREATE UNIQUE INDEX audit_actor_pseudonyms_guild_actor_uidx ON scrim.audit_actor_pseudonyms USING btree (guild_id, actor_type, actor_ref)",
    "CREATE UNIQUE INDEX bans_guild_person_uidx ON coaching.bans USING btree (guild_id, discord_user_id)",
    "CREATE UNIQUE INDEX coach_rotation_guild_coach_uidx ON coaching.coach_rotation USING btree (guild_id, coach_id)",
    "CREATE UNIQUE INDEX command_receipts_guild_active_idempotency_uidx ON scrim.command_receipts USING btree (guild_id, command_scope, idempotency_key) WHERE (state = ANY (ARRAY['received'::text, 'processing'::text, 'retry'::text]))",
    "CREATE UNIQUE INDEX command_receipts_guild_idempotency_generation_uidx ON scrim.command_receipts USING btree (guild_id, command_scope, idempotency_key, idempotency_generation)",
    "CREATE UNIQUE INDEX inbox_events_guild_active_idempotency_uidx ON scrim.inbox_events USING btree (guild_id, event_source, idempotency_key) WHERE (state = ANY (ARRAY['received'::text, 'processing'::text, 'retry'::text]))",
    "CREATE UNIQUE INDEX inbox_events_guild_idempotency_generation_uidx ON scrim.inbox_events USING btree (guild_id, event_source, idempotency_key, idempotency_generation)",
    "CREATE UNIQUE INDEX inbox_events_guild_source_event_uidx ON scrim.inbox_events USING btree (guild_id, event_source, source_event_id) WHERE (source_event_id IS NOT NULL)",
    "CREATE UNIQUE INDEX outbox_effects_guild_active_idempotency_uidx ON scrim.outbox_effects USING btree (guild_id, effect_type, idempotency_key) WHERE (state = ANY (ARRAY['pending'::text, 'leased'::text, 'retry'::text]))",
    "CREATE UNIQUE INDEX outbox_effects_guild_idempotency_generation_uidx ON scrim.outbox_effects USING btree (guild_id, effect_type, idempotency_key, idempotency_generation)",
    "CREATE UNIQUE INDEX player_points_guild_person_uidx ON turnier.player_points USING btree (guild_id, discord_id)",
    "CREATE UNIQUE INDEX runtime_control_history_guild_epoch_uidx ON scrim.runtime_control_history USING btree (guild_id, control_key, epoch)",
    "CREATE UNIQUE INDEX sessions_legacy_guild_person_uidx ON coaching.sessions_legacy USING btree (guild_id, user_id)",
    "CREATE UNIQUE INDEX tournament_presets_guild_preset_key_uidx ON turnier.tournament_presets USING btree (guild_id, preset_key) WHERE (preset_key IS NOT NULL)",
];

pub(crate) const ROW_GENERATOR: &str = r#"
CREATE SEQUENCE public.seed_number START 1000;
CREATE FUNCTION public.seed_row(target regclass, given jsonb) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    columns text;
    filled jsonb;
BEGIN
    SELECT string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum),
           jsonb_object_agg(a.attname, COALESCE(given -> a.attname, CASE
               WHEN t.typcategory = 'A' THEN '[]'::jsonb
               WHEN t.typname = 'int2' THEN '1'::jsonb
               WHEN t.typcategory = 'N' THEN to_jsonb(nextval('public.seed_number'))
               WHEN t.typname = 'text' THEN to_jsonb(nextval('public.seed_number')::text)
               WHEN t.typcategory = 'D' THEN to_jsonb(now())
               WHEN t.typname = 'bool' THEN 'false'::jsonb
               WHEN t.typname = 'bytea' THEN to_jsonb('\x00'::text)
               ELSE '{}'::jsonb
           END))
      INTO columns, filled
      FROM pg_attribute a
      JOIN pg_type t ON t.oid = a.atttypid
     WHERE a.attrelid = target AND a.attnum > 0 AND NOT a.attisdropped
       AND (given ? a.attname OR (a.attnotnull AND a.attname <> 'guild_id'));
    EXECUTE format(
        'INSERT INTO %1$s (%2$s) OVERRIDING SYSTEM VALUE
         SELECT %2$s FROM jsonb_populate_record(NULL::%1$s, $1)', target, columns
    ) USING filled;
END
$$;
DO $$
DECLARE
    rule record;
BEGIN
    FOR rule IN
        SELECT conrelid::regclass AS target, conname FROM pg_constraint
         WHERE contype = 'c'
           AND connamespace::regnamespace::text
               IN ('clip_studio', 'coaching', 'scrim', 'turnier')
    LOOP
        EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', rule.target, rule.conname);
    END LOOP;
END
$$;
"#;

async fn module_tables(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT schemaname || '.' || tablename FROM pg_tables
          WHERE schemaname IN ('coaching', 'scrim', 'turnier')
            AND schemaname || '.' || tablename <> ALL ($1)
          ORDER BY 1",
    )
    .bind(&PERSON_TABLES[..])
    .fetch_all(pool)
    .await
    .expect("module tables")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn jede_modultabelle_traegt_den_server() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let with_server: Vec<String> = sqlx::query_scalar(
        "SELECT t.schemaname || '.' || t.tablename
           FROM pg_tables t
           JOIN pg_attribute a
             ON a.attrelid = format('%I.%I', t.schemaname, t.tablename)::regclass
            AND a.attname = 'guild_id' AND a.atttypid = 'bigint'::regtype AND a.attnotnull
           JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
            AND pg_get_expr(d.adbin, d.adrelid) = 'core.home_guild_id()'
           JOIN core.guild_table_registry r
             ON (r.schema_name, r.table_name) = (t.schemaname, t.tablename)
            AND (r.scope, r.purge_action, r.guild_path) = ('guild', 'delete', 'guild_id')
          WHERE t.schemaname IN ('coaching', 'scrim', 'turnier')
          ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .expect("tables with server column");
    assert_eq!(with_server, module_tables(pool).await);
    assert_eq!(with_server.len(), MODULE_TABLES + TABLES_SINCE_MODULES);

    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes
          WHERE schemaname IN ('coaching', 'scrim', 'turnier') AND indexdef LIKE '%(guild_id%'
          ORDER BY indexname",
    )
    .fetch_all(pool)
    .await
    .expect("module indexes");
    assert_eq!(indexes, MODULE_INDEXES);
}

#[derive(sqlx::FromRow, Debug, PartialEq)]
pub(crate) struct RowState {
    file: i64,
    version: String,
    position: String,
}

pub(crate) async fn row_states(pool: &PgPool, tables: &[String]) -> Vec<RowState> {
    let mut states = Vec::new();
    for table in tables {
        states.push(
            sqlx::query_as(&format!(
                "SELECT pg_relation_filenode('{table}')::bigint AS file,
                        xmin::text AS version, ctid::text AS position
                   FROM {table} ORDER BY ctid DESC LIMIT 1"
            ))
            .fetch_one(pool)
            .await
            .unwrap_or_else(|err| panic!("{table}: {err}")),
        );
    }
    states
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn bestandszeilen_bekommen_den_heimserver_ohne_update() {
    upgrade_from(BEFORE_MODULES, |pool| async move {
        execute(&pool, ROW_GENERATOR).await;
        let tables = module_tables(&pool).await;
        assert_eq!(tables.len(), MODULE_TABLES);
        for table in &tables {
            execute(
                &pool,
                &format!(
                    "SET session_replication_role = replica;
                     SELECT public.seed_row('{table}', '{{}}');
                     RESET session_replication_role"
                ),
            )
            .await;
        }
        let before = row_states(&pool, &tables).await;
        migrate_server_packages(&pool).await;
        let after = row_states(&pool, &tables).await;
        for ((table, before), after) in tables.iter().zip(&before).zip(&after) {
            assert_eq!(
                (before.file, &before.version, &before.position),
                (after.file, &after.version, &after.position),
                "{table} wurde umgeschrieben"
            );
            let foreign: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE guild_id <> core.home_guild_id()"
            ))
            .fetch_one(&pool)
            .await
            .expect("home rows");
            assert_eq!(foreign, 0, "{table}");
        }
        for table in PROTECTED_JOURNALS {
            let update = format!("UPDATE {table} SET guild_id = {FOREIGN}");
            assert!(
                sqlx::query(&update).execute(&pool).await.is_err(),
                "{table} muss ein UPDATE weiter ablehnen"
            );
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn offene_verbindungen_mit_sternabfrage_brauchen_einen_neustart() {
    upgrade_from(BEFORE_MODULES, |pool| async move {
        let mut open = pool.acquire().await.expect("open connection");
        let star = "SELECT * FROM turnier.tournaments";
        let named = "SELECT id FROM turnier.tournaments";
        for statement in [star, named] {
            sqlx::query(statement)
                .fetch_all(&mut *open)
                .await
                .expect("statement before the migration");
        }
        migrate_server_packages(&pool).await;
        sqlx::query(named)
            .fetch_all(&mut *open)
            .await
            .expect("named columns keep working");
        let error = sqlx::query(star)
            .fetch_all(&mut *open)
            .await
            .expect_err("star query on an open connection");
        assert!(
            error
                .to_string()
                .contains("cached plan must not change result type"),
            "{error}"
        );
        let mut fresh = sqlx::PgConnection::connect_with(&pool.connect_options())
            .await
            .expect("fresh connection");
        sqlx::query(star)
            .fetch_all(&mut fresh)
            .await
            .expect("star query after a restart");
        fresh.close().await.expect("close fresh connection");
    })
    .await;
}

#[derive(sqlx::FromRow, Debug)]
struct Edge {
    name: String,
    child: String,
    parent: String,
    key: String,
    link: String,
    kind: Option<Vec<String>>,
    optional: bool,
}

const EDGES: &str = r"
    SELECT t.tgname::text AS name, t.tgrelid::regclass::text AS child,
           a.args[1] || '.' || a.args[2] AS parent, a.args[3] AS key, a.args[4] AS link,
           regexp_match(pg_get_triggerdef(t.oid), '\(new\.(\w+) = ''(\w+)''::text\)') AS kind,
           NOT c.attnotnull AS optional
      FROM pg_trigger t
      CROSS JOIN LATERAL (
            SELECT string_to_array(encode(t.tgargs, 'escape'), '\000') AS args
      ) a
      JOIN pg_attribute c ON c.attrelid = t.tgrelid AND c.attname = a.args[4]
     WHERE t.tgfoid = 'core.refuse_foreign_guild_parent()'::regprocedure
       AND t.tgtype = 5 AND t.tgenabled = 'O'
     ORDER BY 2, 1";

async fn edges(pool: &PgPool) -> Vec<Edge> {
    let edges: Vec<Edge> = sqlx::query_as(EDGES)
        .fetch_all(pool)
        .await
        .expect("parent edges");
    assert_eq!(edges.len(), MODULE_EDGES + CLIP_EDGES);
    edges
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn elternliste_passt_zu_katalog_und_loeschreihenfolge() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let edges = edges(pool).await;

    let foreign_keys: Vec<(String, String)> = sqlx::query_as(
        "SELECT f.conrelid::regclass::text, a.attname::text
           FROM pg_constraint f
           JOIN pg_attribute a ON a.attrelid = f.conrelid AND a.attnum = ANY (f.conkey)
          WHERE f.contype = 'f'
            AND f.connamespace::regnamespace::text IN ('coaching', 'scrim', 'turnier')",
    )
    .fetch_all(pool)
    .await
    .expect("foreign keys");
    let covered: BTreeSet<(&str, &str)> = edges
        .iter()
        .map(|edge| (edge.child.as_str(), edge.link.as_str()))
        .collect();
    let uncovered: Vec<_> = foreign_keys
        .iter()
        .filter(|(child, link)| !covered.contains(&(child.as_str(), link.as_str())))
        .collect();
    assert!(
        uncovered.is_empty(),
        "Fremdschlüssel ohne Elternprüfung: {uncovered:?}"
    );

    for edge in &edges {
        let unique: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM pg_index i
                  JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = i.indkey[0]
                 WHERE i.indrelid = $1::regclass AND i.indisunique AND i.indnkeyatts = 1
                   AND a.attname = $2)",
        )
        .bind(&edge.parent)
        .bind(&edge.key)
        .fetch_one(pool)
        .await
        .expect("parent key");
        assert!(unique, "Elternschlüssel nicht eindeutig: {edge:?}");

        let circular =
            edge.child == "turnier.bracket_mini_groups" && edge.parent == "turnier.bracket_matches";
        if edge.child == edge.parent || circular {
            continue;
        }
        let child_first: bool = sqlx::query_scalar(
            "SELECT child.purge_order < parent.purge_order
               FROM core.guild_table_registry child, core.guild_table_registry parent
              WHERE child.schema_name || '.' || child.table_name = $1
                AND parent.schema_name || '.' || parent.table_name = $2",
        )
        .bind(&edge.child)
        .bind(&edge.parent)
        .fetch_one(pool)
        .await
        .expect("purge order");
        assert!(
            child_first,
            "Kind muss vor dem Eltern-Datensatz gelöscht werden: {edge:?}"
        );
    }
}

const WRITERS_WITHOUT_PARENT: &str = r"
    SELECT DISTINCT r.rolname || ' ' || a.parent
      FROM pg_trigger t
      CROSS JOIN LATERAL (
            SELECT string_to_array(encode(t.tgargs, 'escape'), '\000') AS args
      ) raw
      CROSS JOIN LATERAL (
            SELECT raw.args[1] AS schema, raw.args[1] || '.' || raw.args[2] AS parent,
                   raw.args[3] AS key
      ) a
      CROSS JOIN pg_roles r
     WHERE t.tgfoid = 'core.refuse_foreign_guild_parent()'::regprocedure
       AND NOT r.rolsuper AND r.rolname !~ '^pg_'
       AND has_any_column_privilege(r.oid, t.tgrelid, 'INSERT')
       AND NOT (has_schema_privilege(r.oid, a.schema, 'USAGE')
                AND has_column_privilege(r.oid, a.parent, a.key, 'SELECT')
                AND has_column_privilege(r.oid, a.parent, 'guild_id', 'SELECT'))
     ORDER BY 1";

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn wer_kinder_schreibt_darf_die_eltern_lesen() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let mut tx = db.pool().begin().await.expect("transaction");
    let steps: [(&str, &[&str]); 3] = [
        ("SELECT 1", &[]),
        (
            "CREATE ROLE guild_parent_probe;
             GRANT USAGE ON SCHEMA turnier TO guild_parent_probe;
             GRANT INSERT ON turnier.pug_requests TO guild_parent_probe",
            &[
                "guild_parent_probe turnier.tournament_presets",
                "guild_parent_probe turnier.tournaments",
            ],
        ),
        (
            "GRANT SELECT (id, guild_id) ON turnier.tournament_presets, turnier.tournaments
                TO guild_parent_probe",
            &[],
        ),
    ];
    for (step, expected) in steps {
        sqlx::raw_sql(step).execute(&mut *tx).await.expect(step);
        let hits: Vec<String> = sqlx::query_scalar(WRITERS_WITHOUT_PARENT)
            .fetch_all(&mut *tx)
            .await
            .expect("writers without parent");
        assert_eq!(hits, expected, "{step}");
    }
    sqlx::raw_sql(
        "INSERT INTO turnier.pug_requests (preset_id, requested_by, start_at)
         VALUES ((SELECT min(id) FROM turnier.tournament_presets), 9, now());
         SET LOCAL ROLE guild_parent_probe;
         INSERT INTO turnier.pug_requests (preset_id, requested_by, start_at)
         VALUES ((SELECT min(id) FROM turnier.tournament_presets), 10, now())",
    )
    .execute(&mut *tx)
    .await
    .expect("column rights on the parents are enough");
    tx.rollback().await.expect("rollback");
}

async fn insert_pair(
    pool: &PgPool,
    edge: &Edge,
    parent_guild: Option<i64>,
    child_guild: Option<i64>,
    linked: bool,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    let number: i64 = sqlx::query_scalar("SELECT nextval('public.seed_number')")
        .fetch_one(&mut *tx)
        .await?;
    let with_guild = |mut row: serde_json::Value, guild: Option<i64>| {
        if let Some(guild) = guild {
            row["guild_id"] = guild.into();
        }
        row
    };
    let seed = "SELECT public.seed_row($1::regclass, $2)";
    if let Some(guild) = parent_guild {
        let row = with_guild(serde_json::json!({ &edge.key: number }), Some(guild));
        sqlx::query(seed)
            .bind(&edge.parent)
            .bind(row)
            .execute(&mut *tx)
            .await?;
    }
    let link = linked.then_some(number);
    let mut row = with_guild(serde_json::json!({ &edge.link: link }), child_guild);
    if let Some(kind) = &edge.kind {
        row[&kind[0]] = kind[1].as_str().into();
    }
    sqlx::query(seed)
        .bind(&edge.child)
        .bind(row)
        .execute(&mut *tx)
        .await?;
    tx.rollback().await
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn kind_eines_anderen_servers_wird_abgelehnt() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, ROW_GENERATOR).await;
    let home: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(pool)
        .await
        .expect("home server");
    for edge in edges(pool).await {
        execute(
            pool,
            &format!(
                "ALTER TABLE {} ENABLE ALWAYS TRIGGER {}",
                edge.child, edge.name
            ),
        )
        .await;
        for (parent, child, linked) in [
            (Some(home), None, true),
            (Some(FOREIGN), Some(FOREIGN), true),
            (None, None, true),
            (None, Some(FOREIGN), true),
        ] {
            insert_pair(pool, &edge, parent, child, linked)
                .await
                .unwrap_or_else(|err| panic!("{edge:?} {parent:?} {child:?}: {err}"));
        }
        if edge.optional {
            insert_pair(pool, &edge, Some(FOREIGN), None, false)
                .await
                .unwrap_or_else(|err| panic!("{edge:?} ohne Eltern: {err}"));
        }
        for (parent, child) in [(FOREIGN, None), (home, Some(FOREIGN))] {
            let error = insert_pair(pool, &edge, Some(parent), child, true)
                .await
                .expect_err(&format!("{edge:?} muss abgelehnt werden"));
            let error = error.as_database_error().expect("database error");
            assert_eq!(
                (error.code().as_deref(), error.constraint(), error.message()),
                (
                    Some("23514"),
                    Some(edge.name.as_str()),
                    format!(
                        "row in {} belongs to another server than its parent in {}",
                        edge.child, edge.parent
                    )
                    .as_str()
                )
            );
        }
        execute(
            pool,
            &format!("ALTER TABLE {} ENABLE TRIGGER {}", edge.child, edge.name),
        )
        .await;
    }
}

pub(crate) const SLOW_PROBE: &str = "
    CREATE FUNCTION public.slow_probe(bigint) RETURNS bigint
    LANGUAGE plpgsql IMMUTABLE AS $$
    BEGIN
        PERFORM pg_sleep(
            COALESCE(NULLIF(current_setting('test.delay_ms', true), ''), '0')::int / 1000.0
        );
        RETURN $1;
    END $$";

pub(crate) const SLOW_INDEX_FIRST: &str = "
    DO $$
    DECLARE
        old record;
        rebuild text[] := '{}';
        statement text;
    BEGIN
        FOR old IN
            SELECT i.indexrelid::regclass AS index_name, c.conname,
                   CASE WHEN c.oid IS NULL THEN pg_get_indexdef(i.indexrelid)
                        ELSE format('ALTER TABLE {table} ADD CONSTRAINT %I %s', c.conname,
                                    pg_get_constraintdef(c.oid)) END AS definition
              FROM pg_index i
              LEFT JOIN pg_constraint c
                ON c.conindid = i.indexrelid AND c.contype IN ('p', 'u')
             WHERE i.indrelid = '{table}'::regclass AND i.indisunique
               AND NOT EXISTS (SELECT 1 FROM pg_constraint f
                                WHERE f.contype = 'f' AND f.conindid = i.indexrelid)
             ORDER BY i.indexrelid
        LOOP
            rebuild := rebuild || old.definition;
            IF old.conname IS NULL THEN
                EXECUTE format('DROP INDEX %s', old.index_name);
            ELSE
                EXECUTE format('ALTER TABLE {table} DROP CONSTRAINT %I', old.conname);
            END IF;
        END LOOP;
        CREATE INDEX ON {table} (public.slow_probe(guild_id));
        FOREACH statement IN ARRAY rebuild LOOP
            EXECUTE statement;
        END LOOP;
    END $$";

async fn delayed(pool: PgPool, statement: String, delay: u64) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(&format!(
        "SET LOCAL session_replication_role = replica; SET LOCAL test.delay_ms = {delay}"
    ))
    .execute(&mut *tx)
    .await?;
    tokio::time::sleep(Duration::from_millis(delay / 10)).await;
    sqlx::query(&statement).execute(&mut *tx).await?;
    tx.commit().await
}

pub(crate) async fn two_sessions(pool: &PgPool, table: &str, statement: &str) -> Vec<String> {
    execute(
        pool,
        &format!(
            "SET session_replication_role = replica; DELETE FROM {table};
             RESET session_replication_role"
        ),
    )
    .await;
    let statement = statement.to_string();
    let (first, second) = tokio::join!(
        delayed(pool.clone(), statement.clone(), 500),
        delayed(pool.clone(), statement.clone(), 1500)
    );
    [first, second]
        .into_iter()
        .filter_map(Result::err)
        .map(|err| {
            err.as_database_error()
                .and_then(|db| db.constraint())
                .unwrap_or_else(|| panic!("{statement}: {err}"))
                .to_string()
        })
        .collect()
}

const LEFT_OUT: [(&str, &str, &str); 9] = [
    (
        "coaching.coaches",
        "(guild_id, discord_user_id)",
        "INSERT INTO coaching.coaches (id, discord_user_id, created_at, updated_at)
         VALUES (gen_random_uuid()::text, 9, now(), now())
         ON CONFLICT (discord_user_id) DO UPDATE SET updated_at = now()",
    ),
    (
        "coaching.coachees",
        "(guild_id, discord_user_id)",
        "INSERT INTO coaching.coachees
            (id, discord_user_id, discord_username, display_name, created_at, updated_at)
         VALUES (gen_random_uuid()::text, 9, 'x', 'x', now(), now())
         ON CONFLICT (discord_user_id) DO UPDATE SET updated_at = now() RETURNING id",
    ),
    (
        "coaching.coach_onboarding",
        "(guild_id, coach_discord_id)",
        "INSERT INTO coaching.coach_onboarding (coach_discord_id, role_seen_at)
         VALUES (9, now()) ON CONFLICT (coach_discord_id) DO NOTHING",
    ),
    (
        "coaching.effect_attempts",
        "(guild_id, effect, subject)",
        "INSERT INTO coaching.effect_attempts AS ea (effect, subject, gave_up_at)
         VALUES ('e', 's', now())
         ON CONFLICT (effect, subject) DO UPDATE SET gave_up_at = now()
          WHERE ea.gave_up_at IS NULL",
    ),
    (
        "coaching.launch_steps",
        "(guild_id, step)",
        "INSERT INTO coaching.launch_steps (step, started_at, done_at)
         VALUES ('launch', now(), now())
         ON CONFLICT (step) DO UPDATE SET step = EXCLUDED.step RETURNING started_at",
    ),
    (
        "coaching.launch_steps",
        "(guild_id, step)",
        "INSERT INTO coaching.launch_steps (step, started_at, done_at)
         VALUES ('launch', now(), now()) ON CONFLICT (step) DO NOTHING",
    ),
    (
        "scrim.match_result_refs",
        "(guild_id, steam_match_id)",
        "INSERT INTO scrim.match_result_refs
            (match_id, steam_match_id, source_user_id, source_display_name, fetch_status,
             entered_at, updated_at)
         VALUES (1, 5, '9', 'x', 'pending', now(), now())
         ON CONFLICT (steam_match_id) DO NOTHING RETURNING id",
    ),
    (
        "turnier.tournament_dm_optout",
        "(guild_id, discord_id, scope)",
        "INSERT INTO turnier.tournament_dm_optout (discord_id, scope, created_at)
         VALUES (9, 'all', now()) ON CONFLICT (discord_id, scope) DO NOTHING",
    ),
    (
        "turnier.pug_requests",
        "(guild_id, requested_by, start_at) WHERE state = 'pending'",
        "INSERT INTO turnier.pug_requests (preset_id, requested_by, requested_name, start_at)
         VALUES (1, 9, 'x', '2027-01-01')
         ON CONFLICT (requested_by, start_at) WHERE state = 'pending' DO NOTHING RETURNING id",
    ),
];

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn weggelassene_indizes_wuerden_heutige_schreibwege_brechen() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, SLOW_PROBE).await;
    for (table, candidate, statement) in LEFT_OUT {
        execute(pool, &SLOW_INDEX_FIRST.replace("{table}", table)).await;
        assert_eq!(
            two_sessions(pool, table, statement).await,
            Vec::<String>::new(),
            "{table}"
        );
        execute(
            pool,
            &format!("CREATE UNIQUE INDEX candidate_uidx ON {table} {candidate}"),
        )
        .await;
        assert_eq!(
            two_sessions(pool, table, statement).await,
            ["candidate_uidx"],
            "{table}: ohne Fehler gehört der zweite Index in die Migration"
        );
        let schema = table.split('.').next().expect("schema");
        execute(pool, &format!("DROP INDEX {schema}.candidate_uidx")).await;
    }
}

const KEPT: [(&str, &str); 3] = [
    (
        "scrim.command_receipts",
        "INSERT INTO scrim.command_receipts
            (command_scope, idempotency_key, payload_hash, payload, state, lease_owner, lease_until)
         VALUES ('scope', 'key:1', decode(repeat('00', 32), 'hex'), '{}', 'processing', 'owner:1',
                 now() + interval '5 minutes')
         ON CONFLICT (command_scope, idempotency_key, idempotency_generation) DO NOTHING
         RETURNING id",
    ),
    (
        "scrim.inbox_events",
        "INSERT INTO scrim.inbox_events
            (event_source, source_event_id, idempotency_key, payload_hash, payload, state,
             lease_owner, lease_until)
         VALUES ('source', 'event:1', 'key:1', decode(repeat('00', 32), 'hex'), '{}',
                 'processing', 'owner:1', now() + interval '5 minutes')
         ON CONFLICT (event_source, source_event_id) WHERE source_event_id IS NOT NULL DO NOTHING",
    ),
    (
        "scrim.audit_actor_pseudonyms",
        "SELECT scrim.audit_actor_pseudonym('user', '9')",
    ),
];

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn neue_indizes_aendern_heutige_schreibwege_nicht() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, SLOW_PROBE).await;
    let mut with_new = Vec::new();
    for (table, statement) in KEPT {
        execute(pool, &SLOW_INDEX_FIRST.replace("{table}", table)).await;
        with_new.push(two_sessions(pool, table, statement).await);
    }
    for rollback in rollbacks(BEFORE_MODULES, i64::MAX) {
        execute(pool, rollback).await;
    }
    let mut today = Vec::new();
    for (table, statement) in KEPT {
        today.push(two_sessions(pool, table, statement).await);
    }
    assert_eq!(with_new, today);
    assert_eq!(with_new[2], Vec::<String>::new());
}

const CATALOG: &str = "
    WITH own AS (
        SELECT oid FROM pg_namespace
         WHERE nspname !~ '^(pg_|_timescaledb|timescaledb|information_schema)'
    )
    SELECT format('column %s.%s %s %s %s', a.attrelid::regclass, a.attname,
                  format_type(a.atttypid, a.atttypmod), a.attnotnull,
                  pg_get_expr(d.adbin, d.adrelid))
      FROM pg_attribute a
      JOIN pg_class c ON c.oid = a.attrelid AND c.relkind IN ('r', 'p', 'v', 'm')
      LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
     WHERE c.relnamespace IN (SELECT oid FROM own) AND a.attnum > 0 AND NOT a.attisdropped
    UNION ALL
    SELECT format('index %s', pg_get_indexdef(i.indexrelid))
      FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
     WHERE c.relnamespace IN (SELECT oid FROM own)
    UNION ALL
    SELECT format('constraint %s %s %s', conrelid::regclass, conname, pg_get_constraintdef(oid))
      FROM pg_constraint WHERE connamespace IN (SELECT oid FROM own)
    UNION ALL
    SELECT format('function %s', pg_get_functiondef(oid))
      FROM pg_proc WHERE pronamespace IN (SELECT oid FROM own) AND prokind IN ('f', 'p')
    UNION ALL
    SELECT format('trigger %s %s', tgenabled, pg_get_triggerdef(t.oid))
      FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
     WHERE NOT t.tgisinternal AND c.relnamespace IN (SELECT oid FROM own)
    UNION ALL
    SELECT format('view %s %s', c.oid::regclass, pg_get_viewdef(c.oid))
      FROM pg_class c WHERE c.relkind IN ('v', 'm') AND c.relnamespace IN (SELECT oid FROM own)";

pub(crate) async fn catalog(pool: &PgPool) -> BTreeSet<String> {
    sqlx::query(CATALOG)
        .fetch_all(pool)
        .await
        .expect("catalog")
        .iter()
        .map(|row| row.get(0))
        .collect()
}

pub(crate) async fn registry(pool: &PgPool) -> BTreeSet<(String, String)> {
    sqlx::query_as(
        "SELECT schema_name || '.' || table_name, to_jsonb(r)::text
           FROM core.guild_table_registry r",
    )
    .fetch_all(pool)
    .await
    .expect("registry")
    .into_iter()
    .collect()
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn rueckweg_laesst_nur_serverspalten_und_registerzeilen_stehen() {
    upgrade_from(BEFORE_MODULES, |pool| async move {
        let before = catalog(&pool).await;
        let registry_before = registry(&pool).await;
        let columns: BTreeSet<String> = module_tables(&pool)
            .await
            .into_iter()
            .map(|table| format!("column {table}.guild_id bigint t core.home_guild_id()"))
            .collect();
        migrate_server_packages(&pool).await;
        let migrated = catalog(&pool).await;
        let registry_migrated = registry(&pool).await;
        let changed: Vec<String> = registry_migrated
            .difference(&registry_before)
            .map(|(table, _)| table.clone())
            .collect();
        assert_eq!(changed, module_tables(&pool).await);
        assert_eq!(registry_migrated.len(), registry_before.len());
        assert_eq!(
            migrated.difference(&before).count(),
            MODULE_TABLES + MODULE_INDEXES.len() + MODULE_EDGES + 1
        );
        for _ in 0..2 {
            for rollback in rollbacks(BEFORE_MODULES, LAST_PACKAGE) {
                execute(&pool, rollback).await;
            }
            let rolled_back = catalog(&pool).await;
            let left: BTreeSet<String> = rolled_back.difference(&before).cloned().collect();
            let lost: Vec<&String> = before.difference(&rolled_back).collect();
            assert_eq!(left, columns);
            assert!(lost.is_empty(), "{lost:#?}");
            assert_eq!(registry(&pool).await, registry_migrated);
        }
    })
    .await;
}
