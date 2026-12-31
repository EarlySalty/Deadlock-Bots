use std::process::ExitCode;

use dl_central_db::{
    connect_pool_profile, parse_legacy_link_state, LinkStateTakeover, PoolProfile,
};
use dl_central_migrate::peer_config;

const STEAM_CREDENTIAL_VERSIONS: [i64; 2] = [20260930220100, 20260930220400];

fn steam_credentials_migrator(
    applied: &std::collections::BTreeSet<i64>,
) -> sqlx::migrate::Migrator {
    let mut migrator = sqlx::migrate!("../../crates/dl-central-db/migrations");
    migrator.migrations = std::borrow::Cow::Owned(
        migrator
            .iter()
            .filter(|migration| {
                applied.contains(&migration.version)
                    || STEAM_CREDENTIAL_VERSIONS.contains(&migration.version)
            })
            .cloned()
            .collect(),
    );
    migrator
}

const CANONICAL_SCRIM_1602_SHA384: &str =
    "423022abe243dbe00f81ac78fa7b159d842b5257cd38d67abf1fc4b432c00a471645a5fcb60d9fcfd301c74d625ddd78";
const TRANSIENT_SCRIM_1602_SHA384: &str =
    "d9a559ac1702de6542a4a3d86a41267e9e6952be135200f103f739359b6d71fa5d1465928b7321b715d3a570044c186a";

fn is_transient_scrim_checksum(checksum: &str) -> bool {
    checksum == TRANSIENT_SCRIM_1602_SHA384
}

fn validate_steam_history(checksum: Option<&str>) -> anyhow::Result<()> {
    // Kanonische bestehende Historie ist eine Voraussetzung dieses begrenzten
    // Modus, keine automatisch zu reparierende Eingabe. Siehe README.md.
    anyhow::ensure!(
        !checksum.is_some_and(is_transient_scrim_checksum),
        "Begrenzte Steam-Migration abgebrochen: vorhandene Scrim-Prüfsumme benötigt eine separate Freigabe. In diesem Modus wird keine fremde Migrationshistorie geändert."
    );
    Ok(())
}

async fn reconcile_transient_scrim_1602_checksum(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    let migrations_table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !migrations_table_exists {
        return Ok(false);
    }

    let checksum: Option<String> = sqlx::query_scalar(
        "SELECT encode(checksum, 'hex')
           FROM _sqlx_migrations
          WHERE version = 2026071602 AND success",
    )
    .fetch_optional(pool)
    .await?;
    if !checksum.as_deref().is_some_and(is_transient_scrim_checksum) {
        return Ok(false);
    }

    let result = sqlx::query(
        "UPDATE _sqlx_migrations
            SET checksum = decode($1, 'hex')
          WHERE version = 2026071602
            AND success
            AND encode(checksum, 'hex') = $2",
    )
    .bind(CANONICAL_SCRIM_1602_SHA384)
    .bind(TRANSIENT_SCRIM_1602_SHA384)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn take_over_link_state(
    source: peer_config::LinkStateSource,
    args: &[std::ffi::OsString],
) -> anyhow::Result<LinkStateTakeover> {
    anyhow::ensure!(
        !peer_config::steam_only_from_args(args)?,
        "Steam-Modus und Übernahme des alten Stands schließen sich aus."
    );
    let rows = match source {
        peer_config::LinkStateSource::File(path) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|_| anyhow::anyhow!("Alte Stand-Datei ist nicht lesbar."))?;
            parse_legacy_link_state(&raw)?
        }
        peer_config::LinkStateSource::Empty => Vec::new(),
    };
    let dsn = peer_config::central_dsn_from_process()?;
    let pool = connect_pool_profile(dsn, &PoolProfile::CENTRAL_MIGRATE)
        .await
        .map_err(|_| anyhow::anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))?;
    Ok(dl_central_db::take_over_link_state(&pool, rows).await?)
}

fn link_state_report(result: LinkStateTakeover) -> String {
    if result.already_taken_over {
        return "Der alte Stand war schon übernommen, es wurde nichts geschrieben.".to_string();
    }
    format!(
        "Alter Stand übernommen: processed={} manual_pending={} pending={} schon_vorhanden={} opt_out_bereinigt={} namen_verworfen={}",
        result.processed,
        result.manual_pending,
        result.pending,
        result.kept_existing,
        result.opted_out_redacted,
        result.moderator_names_dropped
    )
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match peer_config::split_link_state_args(&args) {
        Ok((None, _)) => {}
        Ok((Some(source), rest)) => {
            return match take_over_link_state(source, &rest).await {
                Ok(result) => {
                    eprintln!("dl-central-migrate: {}", link_state_report(result));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("dl-central-migrate: Übernahme fehlgeschlagen: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        Err(err) => {
            eprintln!("dl-central-migrate: {err}");
            return ExitCode::FAILURE;
        }
    }
    eprintln!("dl-central-migrate: wende zentrale DB-Migrationen an …");

    let result = async {
        let steam_only = peer_config::steam_only_from_args(&args)?;
        let dsn = peer_config::central_dsn_from_process()?;
        let profile = if steam_only {
            PoolProfile {
                max_connections: 1,
                ..PoolProfile::CENTRAL_MIGRATE
            }
        } else {
            PoolProfile::CENTRAL_MIGRATE
        };
        let pool = connect_pool_profile(dsn, &profile)
            .await
            .map_err(|_| anyhow::anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))?;
        if steam_only {
            // Dieser Modus gilt für die bestehende zentrale Datenbank. Auch die
            // bekannte alte Scrim-Historie wird hier ausdrücklich nicht repariert.
            let checksum: Option<String> = sqlx::query_scalar(
                "SELECT encode(checksum, 'hex') FROM public._sqlx_migrations WHERE version=2026071602 AND success"
            ).fetch_optional(&pool).await?;
            validate_steam_history(checksum.as_deref())?;
            // SQLx behält Lock, Ledger und Prüfsummenprüfung. Bereits angewandte
            // fremde Versionen bleiben enthalten; offene fremde Versionen nicht.
            let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM public._sqlx_migrations")
                .fetch_all(&pool)
                .await?;
            let migrator = steam_credentials_migrator(&applied.into_iter().collect());
            migrator.run(&pool).await?;
            return Ok::<(), anyhow::Error>(());
        }
        if reconcile_transient_scrim_1602_checksum(&pool).await? {
            eprintln!(
                "dl-central-migrate: kurzzeitig veroeffentlichte Scrim-Migrationspruefsumme abgeglichen."
            );
        }
        sqlx::migrate!("../../crates/dl-central-db/migrations")
            .run(&pool)
            .await?;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    match result {
        Ok(()) => {
            eprintln!("dl-central-migrate: Migrationen erfolgreich angewendet.");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("dl-central-migrate: Migration fehlgeschlagen: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_mode_rejects_legacy_checksum_without_modifying_foreign_history() {
        assert!(validate_steam_history(Some(TRANSIENT_SCRIM_1602_SHA384)).is_err());
        assert!(validate_steam_history(Some(CANONICAL_SCRIM_1602_SHA384)).is_ok());
        // Unbekannte Prüfsummen bleiben der unveränderten SQLx-Prüfung überlassen.
        assert!(validate_steam_history(Some("unknown")).is_ok());
        assert!(validate_steam_history(None).is_ok());
    }

    #[test]
    fn steam_mode_preserves_history_and_excludes_unrelated_pending_migrations() {
        let applied = std::collections::BTreeSet::from([2026071602, 2026093004]);
        let migrator = steam_credentials_migrator(&applied);
        let selected: std::collections::BTreeSet<_> = migrator.iter().map(|m| m.version).collect();
        assert_eq!(
            selected,
            applied
                .union(&STEAM_CREDENTIAL_VERSIONS.into_iter().collect())
                .copied()
                .collect()
        );
        assert!(!selected.contains(&20260930220000));
        assert!(!migrator.ignore_missing);
        assert!(migrator.locking);
    }

    #[test]
    fn steam_mode_keeps_already_applied_token_hash_migration_for_checksum_validation() {
        let applied = std::collections::BTreeSet::from([20260930220000]);
        let migrator = steam_credentials_migrator(&applied);
        assert!(migrator.iter().any(|m| m.version == 20260930220000));
        assert_eq!(migrator.iter().count(), 3);
    }

    #[test]
    fn nur_die_bekannte_kurzzeitig_veroeffentlichte_pruefsumme_wird_abgeglichen() {
        assert!(is_transient_scrim_checksum(TRANSIENT_SCRIM_1602_SHA384));
        assert!(!is_transient_scrim_checksum(CANONICAL_SCRIM_1602_SHA384));
        assert!(!is_transient_scrim_checksum("unbekannt"));
    }

    #[tokio::test]
    #[ignore = "braucht die Wegwerf-DB aus test-db-run"]
    async fn bekannte_kurzzeit_pruefsumme_wird_vor_sqlx_lauf_reconciled() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("create migrated test pool");
        let pool = db.pool().clone();
        sqlx::query(
            "UPDATE _sqlx_migrations
                SET checksum = decode($1, 'hex')
              WHERE version = 2026071602 AND success",
        )
        .bind(TRANSIENT_SCRIM_1602_SHA384)
        .execute(&pool)
        .await
        .expect("simulate transient published checksum");

        assert!(reconcile_transient_scrim_1602_checksum(&pool)
            .await
            .expect("reconcile checksum"));
        let checksum: String = sqlx::query_scalar(
            "SELECT encode(checksum, 'hex')
               FROM _sqlx_migrations
              WHERE version = 2026071602 AND success",
        )
        .fetch_one(&pool)
        .await
        .expect("read reconciled checksum");
        assert_eq!(checksum, CANONICAL_SCRIM_1602_SHA384);

        sqlx::migrate!("../../crates/dl-central-db/migrations")
            .run(&pool)
            .await
            .expect("migrator accepts reconciled history");
    }
}
