use dl_central_db::testing::test_pool;
use sqlx::PgPool;

use crate::support::{guild_tables, tables_created_since_registry};

const BASE_TABLES: &str = "
    SELECT n.nspname::text AS schema_name, c.relname::text AS table_name, c.oid AS table_oid
      FROM pg_class c
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE c.relkind IN ('r', 'p')
       AND NOT c.relispartition
       AND n.nspname <> 'information_schema'
       AND left(n.nspname, 3) <> 'pg_'
       AND left(n.nspname, 12) <> '_timescaledb'
       AND left(n.nspname, 11) <> 'timescaledb'
       AND NOT EXISTS (
            SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'e'
       )";

const HAS_GUILD_ID: &str = "EXISTS (
    SELECT 1 FROM pg_attribute a
     WHERE a.attrelid = base.table_oid AND a.attname = 'guild_id' AND NOT a.attisdropped
)";

async fn list(pool: &PgPool, filter: &str) -> Vec<String> {
    let sql = format!(
        "WITH base AS ({BASE_TABLES})
         SELECT base.schema_name || '.' || base.table_name
           FROM base
           LEFT JOIN core.guild_table_registry r
             ON r.schema_name = base.schema_name AND r.table_name = base.table_name
          WHERE {filter}
          ORDER BY 1"
    );
    sqlx::query_scalar(&sql)
        .fetch_all(pool)
        .await
        .expect("registry query")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn jede_tabelle_steht_in_der_registry() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();

    let missing = list(pool, "r.table_name IS NULL").await;
    assert!(
        missing.is_empty(),
        "Tabellen ohne Registry-Zeile: {missing:#?}"
    );

    let mut in_database: Vec<String> = sqlx::query_scalar(
        "SELECT schema_name || '.' || table_name
           FROM core.guild_table_registry
          WHERE scope = 'guild'",
    )
    .fetch_all(pool)
    .await
    .expect("guild tables");
    in_database.sort();
    assert_eq!(
        guild_tables(),
        in_database,
        "Servertabellen aus den Migrationen passen nicht zur Datenbank"
    );

    let unexplained = list(
        pool,
        &format!(
            "r.scope NOT IN ('guild', 'home_only', 'other_service')
             AND r.reason IS NULL AND {HAS_GUILD_ID}"
        ),
    )
    .await;
    assert!(
        unexplained.is_empty(),
        "guild_id ohne Server-Scope und ohne Begründung: {unexplained:#?}"
    );

    let without_column = list(
        pool,
        &format!("r.guild_path = 'guild_id' AND NOT {HAS_GUILD_ID}"),
    )
    .await;
    assert!(
        without_column.is_empty(),
        "guild_path guild_id ohne Spalte: {without_column:#?}"
    );

    sqlx::query("CREATE TABLE public.zz_unregistered (guild_id bigint)")
        .execute(pool)
        .await
        .expect("create unregistered table");
    let found = list(pool, "r.table_name IS NULL").await;
    println!("Gegenprobe, Tabellen ohne Registry-Zeile: {found:?}");
    assert_eq!(found, ["public.zz_unregistered"]);
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn loeschreihenfolge_passt_zu_den_fremdschluesseln() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let wrong: Vec<String> = sqlx::query_scalar(
        "SELECT cn.nspname || '.' || c.relname || ' -> ' || pn.nspname || '.' || p.relname
           FROM pg_constraint f
           JOIN pg_class c ON c.oid = f.conrelid
           JOIN pg_namespace cn ON cn.oid = c.relnamespace
           JOIN pg_class p ON p.oid = f.confrelid
           JOIN pg_namespace pn ON pn.oid = p.relnamespace
           JOIN core.guild_table_registry child
             ON child.schema_name = cn.nspname AND child.table_name = c.relname
           JOIN core.guild_table_registry parent
             ON parent.schema_name = pn.nspname AND parent.table_name = p.relname
          WHERE f.contype = 'f'
            AND f.conrelid <> f.confrelid
            AND f.confdeltype NOT IN ('c', 'n')
            AND parent.purge_action IN ('delete', 'delete_via_parent')
            AND (child.purge_action = 'keep' OR child.purge_order >= parent.purge_order)
          ORDER BY 1",
    )
    .fetch_all(db.pool())
    .await
    .expect("foreign key query");
    assert!(
        wrong.is_empty(),
        "Kind muss vor dem Eltern-Datensatz gelöscht werden: {wrong:#?}"
    );
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn beide_registrys_nennen_denselben_dienst() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let different: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT p.schema_name || '.' || p.table_name || ': ' || r.owner_service || ' <> ' || p.owner_service
           FROM core.privacy_field_registry p
           JOIN core.guild_table_registry r USING (schema_name, table_name)
          WHERE p.schema_name || '.' || p.table_name = ANY($1)
            AND p.owner_service <> r.owner_service
          ORDER BY 1",
    )
    .bind(tables_created_since_registry())
    .fetch_all(db.pool())
    .await
    .expect("owner comparison");
    assert!(
        different.is_empty(),
        "Die beiden Registrys nennen verschiedene Dienste: {different:#?}"
    );
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn tabelle_mit_serverspalte_wird_nicht_mehr_behalten() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let stale = list(
        db.pool(),
        &format!(
            "r.purge_action = 'keep' AND {HAS_GUILD_ID}
             AND (r.reason LIKE '%comes later%' OR r.reason LIKE '%server column comes%')"
        ),
    )
    .await;
    assert!(
        stale.is_empty(),
        "Tabelle hat guild_id, wird aber beim Löschen eines Servers behalten: {stale:#?}"
    );
}
