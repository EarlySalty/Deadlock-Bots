use std::collections::BTreeSet;

use dl_central_db::testing::test_pool;
use sqlx::PgPool;

use crate::guild_modules::{
    catalog, registry, row_states, two_sessions, SLOW_INDEX_FIRST, SLOW_PROBE,
};
use crate::guild_rollbacks::{execute, migrate_all, migrate_to, rollbacks, upgrade_from};

const BEFORE_CLIPS: i64 = 20261231120000;
const LAST_CLIPS: i64 = 20261231120600;
const HOME: i64 = 1289721245281292288;
const FOREIGN: i64 = 7;

const PURGE_ORDER: [&str; 15] = [
    "audit",
    "outbox",
    "ballots",
    "publication_items",
    "publications",
    "project_items",
    "projects",
    "clips",
    "import_blocks",
    "erasures",
    "consents",
    "settings",
    "license_versions",
    "person_requests",
    "twitch_state",
];

const NEW_COLUMN_TABLES: [&str; 10] = [
    "audit",
    "ballots",
    "consents",
    "erasures",
    "import_blocks",
    "license_versions",
    "outbox",
    "project_items",
    "publication_items",
    "publications",
];

const REMOVED_BY_ROLLBACK: [&str; 18] = [
    "constraint clip_studio.ballots ballots_guild_publication_fkey FOREIGN KEY (guild_id, publication_id) REFERENCES clip_studio.publications(guild_id, id) ON DELETE CASCADE",
    "constraint clip_studio.clips clips_guild_consent_fkey FOREIGN KEY (guild_id, consent_id) REFERENCES clip_studio.consents(guild_id, id)",
    "constraint clip_studio.consents consents_guild_license_fkey FOREIGN KEY (guild_id, license_version) REFERENCES clip_studio.license_versions(guild_id, version)",
    "constraint clip_studio.project_items project_items_guild_clip_fkey FOREIGN KEY (guild_id, clip_id) REFERENCES clip_studio.clips(guild_id, id) ON DELETE CASCADE",
    "constraint clip_studio.project_items project_items_guild_project_fkey FOREIGN KEY (guild_id, project_id) REFERENCES clip_studio.projects(guild_id, id) ON DELETE CASCADE",
    "constraint clip_studio.publication_items publication_items_guild_license_fkey FOREIGN KEY (guild_id, license_version) REFERENCES clip_studio.license_versions(guild_id, version)",
    "constraint clip_studio.publication_items publication_items_guild_publication_fkey FOREIGN KEY (guild_id, publication_id) REFERENCES clip_studio.publications(guild_id, id) ON DELETE CASCADE",
    "constraint clip_studio.publications publications_guild_project_fkey FOREIGN KEY (guild_id, project_id) REFERENCES clip_studio.projects(guild_id, id) ON DELETE SET NULL (project_id)",
    "constraint clip_studio.settings settings_guild_license_fkey FOREIGN KEY (guild_id, license_version) REFERENCES clip_studio.license_versions(guild_id, version)",
    "index CREATE UNIQUE INDEX clips_guild_id_uidx ON clip_studio.clips USING btree (guild_id, id)",
    "index CREATE UNIQUE INDEX clips_guild_live_source_uidx ON clip_studio.clips USING btree (guild_id, source_kind, external_id) WHERE ((external_id IS NOT NULL) AND (state <> ALL (ARRAY['blocked'::text, 'withdrawn'::text, 'erased'::text])))",
    "index CREATE UNIQUE INDEX consents_guild_id_uidx ON clip_studio.consents USING btree (guild_id, id)",
    "index CREATE UNIQUE INDEX consents_guild_one_active_uidx ON clip_studio.consents USING btree (guild_id, subject_kind, subject_id, mode) WHERE (revoked_at IS NULL)",
    "index CREATE UNIQUE INDEX license_versions_guild_version_uidx ON clip_studio.license_versions USING btree (guild_id, version)",
    "index CREATE UNIQUE INDEX projects_guild_id_uidx ON clip_studio.projects USING btree (guild_id, id)",
    "index CREATE UNIQUE INDEX publications_guild_id_uidx ON clip_studio.publications USING btree (guild_id, id)",
    "trigger O CREATE TRIGGER guild_parent_clip_id AFTER INSERT ON clip_studio.publication_items FOR EACH ROW WHEN ((new.clip_id IS NOT NULL)) EXECUTE FUNCTION core.refuse_foreign_guild_parent('clip_studio', 'clips', 'id', 'clip_id')",
    "trigger O CREATE TRIGGER guild_parent_consent_id AFTER INSERT ON clip_studio.publication_items FOR EACH ROW WHEN ((new.consent_id IS NOT NULL)) EXECUTE FUNCTION core.refuse_foreign_guild_parent('clip_studio', 'consents', 'id', 'consent_id')",
];

const NEW_LICENSE_PARTS: [&str; 7] = [
    "column clip_studio.license_versions.language text f ",
    "column clip_studio.license_versions.monetisation_allowed boolean f ",
    "column clip_studio.license_versions.rights_contact text f ",
    "column clip_studio.license_versions.rights_holder text f ",
    "constraint clip_studio.license_versions license_versions_language_check CHECK ((language <> ''::text))",
    "constraint clip_studio.license_versions license_versions_rights_contact_check CHECK ((rights_contact <> ''::text))",
    "constraint clip_studio.license_versions license_versions_rights_holder_check CHECK ((rights_holder <> ''::text))",
];

const NEW_TABLES: [&str; 31] = [
    "column clip_studio.person_requests.attempts integer t 0",
    "column clip_studio.person_requests.confirmed_at timestamp with time zone f ",
    "column clip_studio.person_requests.discord_id bigint f ",
    "column clip_studio.person_requests.guild_id bigint f ",
    "column clip_studio.person_requests.id bigint t ",
    "column clip_studio.person_requests.last_attempt_at timestamp with time zone f ",
    "column clip_studio.person_requests.requested_at timestamp with time zone t now()",
    "column clip_studio.person_requests.scope text t ",
    "column clip_studio.person_requests.twitch_ids text[] t '{}'::text[]",
    "column clip_studio.twitch_state.channel_name text f ",
    "column clip_studio.twitch_state.checked_at timestamp with time zone f ",
    "column clip_studio.twitch_state.guild_id bigint t ",
    "column clip_studio.twitch_state.presence text t 'unknown'::text",
    "column clip_studio.twitch_state.youtube_state text t 'unknown'::text",
    "constraint clip_studio.person_requests person_requests_attempts_check CHECK ((attempts >= 0))",
    "constraint clip_studio.person_requests person_requests_check CHECK (((scope = 'guild'::text) = (guild_id IS NOT NULL)))",
    "constraint clip_studio.person_requests person_requests_check1 CHECK (((confirmed_at IS NOT NULL) = ((discord_id IS NULL) AND (twitch_ids = '{}'::text[]))))",
    "constraint clip_studio.person_requests person_requests_discord_id_check CHECK ((discord_id > 0))",
    "constraint clip_studio.person_requests person_requests_guild_id_check CHECK ((guild_id > 0))",
    "constraint clip_studio.person_requests person_requests_pkey PRIMARY KEY (id)",
    "constraint clip_studio.person_requests person_requests_scope_check CHECK ((scope = ANY (ARRAY['guild'::text, 'all'::text])))",
    "constraint clip_studio.person_requests person_requests_twitch_ids_check CHECK (((array_position(twitch_ids, NULL::text) IS NULL) AND (array_position(twitch_ids, ''::text) IS NULL)))",
    "constraint clip_studio.twitch_state twitch_state_channel_name_check CHECK ((channel_name <> ''::text))",
    "constraint clip_studio.twitch_state twitch_state_guild_id_check CHECK ((guild_id > 0))",
    "constraint clip_studio.twitch_state twitch_state_pkey PRIMARY KEY (guild_id)",
    "constraint clip_studio.twitch_state twitch_state_presence_check CHECK ((presence = ANY (ARRAY['present'::text, 'missing'::text, 'unknown'::text])))",
    "constraint clip_studio.twitch_state twitch_state_youtube_state_check CHECK ((youtube_state = ANY (ARRAY['connected'::text, 'reconnect'::text, 'not_connected'::text, 'unknown'::text])))",
    "index CREATE INDEX person_requests_guild_idx ON clip_studio.person_requests USING btree (guild_id) WHERE (guild_id IS NOT NULL)",
    "index CREATE INDEX person_requests_open_idx ON clip_studio.person_requests USING btree (requested_at) WHERE (confirmed_at IS NULL)",
    "index CREATE UNIQUE INDEX person_requests_pkey ON clip_studio.person_requests USING btree (id)",
    "index CREATE UNIQUE INDEX twitch_state_pkey ON clip_studio.twitch_state USING btree (guild_id)",
];

fn studio_rows(guild: i64, server_column: bool) -> String {
    let (column, value) = match server_column {
        true => ("guild_id, ".to_string(), format!("{guild}, ")),
        false => (String::new(), String::new()),
    };
    let base = guild % 1000;
    let tag = format!("decode(repeat('{:02x}', 32), 'hex')", base % 256);
    let license = format!("v{base}");
    format!(
        "INSERT INTO clip_studio.license_versions ({column}version, text, checkbox, text_hash)
         VALUES ({value}'{license}', 't', 'c', {tag});
         INSERT INTO clip_studio.settings (guild_id, license_version)
         VALUES ({guild}, '{license}');
         INSERT INTO clip_studio.consents
             ({column}id, subject_kind, subject_id, mode, license_version)
         OVERRIDING SYSTEM VALUE VALUES ({value}{base}, 'discord', '{base}', 'manual', '{license}');
         INSERT INTO clip_studio.clips
             (guild_id, id, source_kind, external_id, credit_name, consent_id, state)
         OVERRIDING SYSTEM VALUE
         VALUES ({guild}, {base}, 'file', 'clip-{base}', 'x', {base}, 'ready');
         INSERT INTO clip_studio.projects (guild_id, id, title)
         OVERRIDING SYSTEM VALUE VALUES ({guild}, {base}, 'x');
         INSERT INTO clip_studio.project_items ({column}project_id, clip_id, position)
         VALUES ({value}{base}, {base}, 1);
         INSERT INTO clip_studio.publications ({column}id, project_id, content_hash)
         OVERRIDING SYSTEM VALUE VALUES ({value}{base}, {base}, {tag});
         INSERT INTO clip_studio.publication_items
             ({column}publication_id, position, clip_id, credit_name, consent_id,
              license_version, clip_sha256)
         VALUES ({value}{base}, 1, {base}, 'x', {base}, '{license}', {tag});
         INSERT INTO clip_studio.ballots ({column}publication_id, voter_id, clip_id)
         VALUES ({value}{base}, 9, {base});
         INSERT INTO clip_studio.outbox ({column}lane, kind, ref_id, first_due_at, scheduled_at)
         VALUES ({value}'fast', 'x', {base}, now(), now());
         INSERT INTO clip_studio.erasures ({column}subject_tag, scope)
         VALUES ({value}{tag}, 'clip_studio');
         INSERT INTO clip_studio.import_blocks ({column}subject_tag, kind)
         VALUES ({value}{tag}, 'clip_import');
         INSERT INTO clip_studio.audit ({column}action, target) VALUES ({value}'x', 'clip:{base}')"
    )
}

fn studio_tables() -> Vec<String> {
    PURGE_ORDER[..13]
        .iter()
        .map(|table| format!("clip_studio.{table}"))
        .collect()
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn jede_cliptabelle_traegt_den_server_und_eine_loeschstufe() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let rows: Vec<(String, String, String, String, i32)> = sqlx::query_as(
        "SELECT t.tablename::text, r.scope, r.purge_action, r.guild_path, r.purge_order
           FROM pg_tables t
           JOIN pg_attribute a
             ON a.attrelid = format('%I.%I', t.schemaname, t.tablename)::regclass
            AND a.attname = 'guild_id' AND a.atttypid = 'bigint'::regtype
            AND (a.attnotnull OR t.tablename = 'person_requests')
           JOIN core.guild_table_registry r
             ON (r.schema_name, r.table_name) = (t.schemaname, t.tablename)
          WHERE t.schemaname = 'clip_studio'
          ORDER BY r.purge_order",
    )
    .fetch_all(pool)
    .await
    .expect("clip tables");
    let expected: Vec<(String, String, String, String, i32)> = (1..)
        .zip(PURGE_ORDER)
        .map(|(step, table)| {
            (
                table.to_string(),
                "guild".to_string(),
                "delete".to_string(),
                "guild_id".to_string(),
                step * 10,
            )
        })
        .collect();
    assert_eq!(rows, expected);
    let tables: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = 'clip_studio'")
            .fetch_one(pool)
            .await
            .expect("table count");
    assert_eq!(usize::try_from(tables).ok(), Some(PURGE_ORDER.len()));

    execute(pool, &studio_rows(HOME, false)).await;
    execute(pool, &studio_rows(FOREIGN, true)).await;
    execute(
        pool,
        "INSERT INTO clip_studio.person_requests (scope, guild_id, discord_id) VALUES ('guild', 7, 9);
         INSERT INTO clip_studio.person_requests (scope, discord_id) VALUES ('all', 9);
         INSERT INTO clip_studio.twitch_state (guild_id) VALUES (7)",
    )
    .await;
    for table in PURGE_ORDER {
        let deleted = sqlx::query(&format!(
            "DELETE FROM clip_studio.{table} WHERE guild_id = {FOREIGN}"
        ))
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("{table}: {err}"))
        .rows_affected();
        assert_eq!(deleted, 1, "{table}");
        if table != "twitch_state" {
            let left: i64 =
                sqlx::query_scalar(&format!("SELECT count(*) FROM clip_studio.{table}"))
                    .fetch_one(pool)
                    .await
                    .expect("rows left");
            assert!(left > 0, "{table}");
        }
    }
}

const SAVE_SETTINGS: &str = "WITH s AS (
        UPDATE clip_studio.settings SET revision = revision + 1 WHERE guild_id = $1 RETURNING *)
    SELECT s.revision FROM s";
const GRANT_CONSENT: &str = "INSERT INTO clip_studio.consents
        (subject_kind, subject_id, mode, license_version)
     VALUES ('discord', $1::bigint::text, 'manual', 'v288') RETURNING id";

async fn todays_statements(open: &mut sqlx::PgConnection, subject: i64) {
    for (statement, value) in [(SAVE_SETTINGS, HOME), (GRANT_CONSENT, subject)] {
        sqlx::query(statement)
            .bind(value)
            .fetch_one(&mut *open)
            .await
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn cliptabellen_behalten_bestandszeilen_und_offene_verbindungen() {
    upgrade_from(BEFORE_CLIPS, |pool| async move {
        execute(&pool, &studio_rows(HOME, false)).await;
        let mut open = pool.acquire().await.expect("open connection");
        todays_statements(&mut open, 21).await;
        let tables = studio_tables();
        let before = row_states(&pool, &tables).await;
        migrate_all(&pool).await;
        assert_eq!(before, row_states(&pool, &tables).await);
        todays_statements(&mut open, 22).await;
        for table in &tables {
            let foreign: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE guild_id <> {HOME}"
            ))
            .fetch_one(&pool)
            .await
            .expect("home rows");
            assert_eq!(foreign, 0, "{table}");
        }
    })
    .await;
}

fn own_objects() -> BTreeSet<String> {
    REMOVED_BY_ROLLBACK.map(String::from).into()
}

fn columns_left() -> BTreeSet<String> {
    NEW_COLUMN_TABLES
        .iter()
        .map(|table| format!("column clip_studio.{table}.guild_id bigint t core.home_guild_id()"))
        .chain(NEW_LICENSE_PARTS.map(String::from))
        .collect()
}

fn in_new_table(entry: &str) -> bool {
    entry.contains("clip_studio.person_requests") || entry.contains("clip_studio.twitch_state")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn cliprueckweg_laesst_nur_spalten_tabellen_und_registerzeilen_stehen() {
    upgrade_from(BEFORE_CLIPS, |pool| async move {
        let before = catalog(&pool).await;
        let registry_before = registry(&pool).await;
        migrate_to(&pool, LAST_CLIPS).await;
        let migrated = catalog(&pool).await;
        let registry_migrated = registry(&pool).await;
        let (new_tables, added): (BTreeSet<String>, BTreeSet<String>) = migrated
            .difference(&before)
            .cloned()
            .partition(|entry| in_new_table(entry));
        assert_eq!(
            added,
            own_objects().union(&columns_left()).cloned().collect()
        );
        assert_eq!(new_tables, NEW_TABLES.map(String::from).into());
        assert!(before.is_subset(&migrated));
        assert_eq!(registry_migrated.len(), registry_before.len() + 2);

        for _ in 0..2 {
            for rollback in rollbacks(BEFORE_CLIPS, LAST_CLIPS) {
                execute(&pool, rollback).await;
            }
            let mut expected = before.clone();
            expected.extend(columns_left());
            expected.extend(new_tables.iter().cloned());
            assert_eq!(catalog(&pool).await, expected);
            assert_eq!(registry(&pool).await, registry_migrated);
        }
        execute(&pool, &studio_rows(HOME, false)).await;
    })
    .await;
}

const SERVER_KEYS: [(&str, &str); 9] = [
    ("settings", "settings_guild_license_fkey"),
    ("consents", "consents_guild_license_fkey"),
    ("publication_items", "publication_items_guild_license_fkey"),
    ("clips", "clips_guild_consent_fkey"),
    ("project_items", "project_items_guild_project_fkey"),
    ("project_items", "project_items_guild_clip_fkey"),
    ("publications", "publications_guild_project_fkey"),
    (
        "publication_items",
        "publication_items_guild_publication_fkey",
    ),
    ("ballots", "ballots_guild_publication_fkey"),
];

const KEEP_ONLY_ONE_KEY: &str = "
    DO $$
    DECLARE
        other record;
    BEGIN
        FOR other IN
            SELECT f.conrelid::regclass AS target, f.conname FROM pg_constraint f
             WHERE f.contype = 'f' AND f.conname <> '{key}'
               AND f.connamespace = 'clip_studio'::regnamespace
        LOOP
            EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', other.target, other.conname);
        END LOOP;
    END $$";

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn clipkind_eines_anderen_servers_wird_abgelehnt() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, &studio_rows(HOME, false)).await;
    execute(pool, &studio_rows(FOREIGN, true)).await;
    for (child, key) in SERVER_KEYS {
        let mut tx = pool.begin().await.expect("transaction");
        sqlx::raw_sql(&KEEP_ONLY_ONE_KEY.replace("{key}", key))
            .execute(&mut *tx)
            .await
            .expect("only one key");
        let error = sqlx::query(&format!(
            "UPDATE clip_studio.{child} SET guild_id = 8 WHERE guild_id = {FOREIGN}"
        ))
        .execute(&mut *tx)
        .await
        .expect_err(key);
        let error = error.as_database_error().expect("database error");
        assert_eq!(
            (error.code().as_deref(), error.constraint()),
            (Some("23503"), Some(key))
        );
        tx.rollback().await.expect("rollback");
    }
}

async fn publication(pool: &PgPool, guild: i64) -> (i64, Option<i64>) {
    sqlx::query_as("SELECT guild_id, project_id FROM clip_studio.publications WHERE guild_id = $1")
        .bind(guild)
        .fetch_one(pool)
        .await
        .expect("publication")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn geloeschtes_projekt_laesst_die_veroeffentlichung_mit_server_stehen() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, &studio_rows(HOME, false)).await;
    execute(pool, &studio_rows(FOREIGN, true)).await;
    execute(
        pool,
        &format!("DELETE FROM clip_studio.projects WHERE guild_id = {HOME}"),
    )
    .await;
    assert_eq!(publication(pool, HOME).await, (HOME, None));
    execute(
        pool,
        &format!(
            "ALTER TABLE clip_studio.publications DROP CONSTRAINT publications_project_id_fkey;
             DELETE FROM clip_studio.projects WHERE guild_id = {FOREIGN}"
        ),
    )
    .await;
    assert_eq!(publication(pool, FOREIGN).await, (FOREIGN, None));
}

const IMPORT_BLOCK: &str = "INSERT INTO clip_studio.import_blocks (subject_tag, kind)
     VALUES (decode(repeat('00', 32), 'hex'), 'clip_import')
     ON CONFLICT (subject_tag, kind) WHERE lifted_at IS NULL DO NOTHING";

const WRITERS: [(&str, &str); 6] = [
    ("clip_studio.import_blocks", IMPORT_BLOCK),
    (
        "clip_studio.outbox",
        "INSERT INTO clip_studio.outbox (lane, kind, ref_id, due_at, first_due_at, scheduled_at)
         VALUES ('fast', 'x', 1, now(), now(), now())
         ON CONFLICT (kind, ref_id) WHERE done_at IS NULL DO NOTHING",
    ),
    (
        "clip_studio.settings",
        "INSERT INTO clip_studio.settings (guild_id, license_version)
         SELECT core.home_guild_id(), NULL ON CONFLICT (guild_id) DO NOTHING",
    ),
    (
        "clip_studio.ballots",
        "INSERT INTO clip_studio.ballots (publication_id, voter_id, clip_id, updated_at)
         VALUES (1, 9, 1, now())
         ON CONFLICT (publication_id, voter_id)
         DO UPDATE SET clip_id = EXCLUDED.clip_id, updated_at = EXCLUDED.updated_at",
    ),
    (
        "clip_studio.consents",
        "INSERT INTO clip_studio.consents (subject_kind, subject_id, mode, license_version)
         VALUES ('discord', '9', 'manual', 'x')",
    ),
    (
        "clip_studio.clips",
        "INSERT INTO clip_studio.clips
             (guild_id, source_kind, external_id, credit_name, consent_id, state)
         VALUES (core.home_guild_id(), 'twitch', 'a', 'x', 1, 'processing')",
    ),
];

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn neue_clipindizes_aendern_heutige_schreibwege_nicht() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    execute(pool, SLOW_PROBE).await;
    let mut with_new = Vec::new();
    for (table, statement) in WRITERS {
        execute(pool, &SLOW_INDEX_FIRST.replace("{table}", table)).await;
        with_new.push(two_sessions(pool, table, statement).await);
    }
    for rollback in rollbacks(BEFORE_CLIPS, LAST_CLIPS) {
        execute(pool, rollback).await;
    }
    let mut today = Vec::new();
    for (table, statement) in WRITERS {
        today.push(two_sessions(pool, table, statement).await);
    }
    assert_eq!(with_new, today);
    let none: Vec<String> = Vec::new();
    assert_eq!(
        with_new,
        [
            none.clone(),
            none.clone(),
            none.clone(),
            none,
            vec!["consents_one_active_idx".to_string()],
            vec!["clips_live_source_idx".to_string()],
        ]
    );
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn zweiter_index_auf_importsperren_wuerde_den_heutigen_schreibweg_brechen() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let table = "clip_studio.import_blocks";
    execute(pool, SLOW_PROBE).await;
    execute(pool, &SLOW_INDEX_FIRST.replace("{table}", table)).await;
    execute(
        pool,
        "CREATE UNIQUE INDEX candidate_uidx ON clip_studio.import_blocks
             (guild_id, subject_tag, kind) WHERE lifted_at IS NULL",
    )
    .await;
    assert_eq!(
        two_sessions(pool, table, IMPORT_BLOCK).await,
        ["candidate_uidx"]
    );
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn personenanfragen_halten_die_person_bis_zur_bestaetigung() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let insert = |columns: &str, values: &str| {
        format!("INSERT INTO clip_studio.person_requests ({columns}) VALUES ({values})")
    };
    for (columns, values) in [
        ("scope, discord_id", "'guild', 9"),
        ("scope, guild_id, discord_id", "'all', 7, 9"),
        ("scope", "'all'"),
        ("scope, discord_id, confirmed_at", "'all', 9, now()"),
        ("scope, twitch_ids, confirmed_at", "'all', '{5}', now()"),
        ("scope, twitch_ids", "'all', '{NULL}'"),
        ("scope, twitch_ids", "'all', '{\"\"}'"),
        ("scope, twitch_ids", "'all', '{5,\"\"}'"),
        ("scope, discord_id, twitch_ids", "'all', 9, '{\"\"}'"),
    ] {
        let statement = insert(columns, values);
        let error = sqlx::query(&statement)
            .execute(pool)
            .await
            .expect_err(&statement);
        let code = error.as_database_error().and_then(|db| db.code());
        assert_eq!(code.as_deref(), Some("23514"), "{statement}");
    }
    execute(pool, &insert("scope, twitch_ids", "'all', '{5}'")).await;
    execute(
        pool,
        "UPDATE clip_studio.person_requests SET confirmed_at = now(), twitch_ids = '{}'",
    )
    .await;
}
