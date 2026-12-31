use std::ffi::OsString;

use anyhow::{anyhow, ensure, Result};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

mod origin;
mod preflight;
mod report;
mod sql;
pub mod tables;

use origin::Origin;
pub use report::{FillCounts, PairCounts, Report};
use tables::{Fill, Pair, Target, CASES, FILLS, PAIRS};

const ATTEMPTS: usize = 3;
const LIMITS: &str = "SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '120s'";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Apply,
    Check,
    Undo,
}

impl Mode {
    fn from_flag(flag: &OsString) -> Option<Self> {
        match flag.to_str()? {
            "--dry-run" => Some(Self::DryRun),
            "--apply" => Some(Self::Apply),
            "--check" => Some(Self::Check),
            "--undo" => Some(Self::Undo),
            _ => None,
        }
    }

    fn writes(self) -> bool {
        self != Self::Check
    }

    fn keeps(self) -> bool {
        matches!(self, Self::Apply | Self::Undo)
    }

    fn copies(self) -> bool {
        matches!(self, Self::Apply | Self::DryRun)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub mode: Mode,
    pub replace_home: bool,
}

impl From<Mode> for Order {
    fn from(mode: Mode) -> Self {
        Self {
            mode,
            replace_home: false,
        }
    }
}

pub fn order_from_args(args: &[OsString]) -> Result<Order> {
    let mut mode = None;
    let mut replace_home = false;
    let mut rest = Vec::new();
    for arg in args {
        if arg == "--replace-home" {
            replace_home = true;
            continue;
        }
        match Mode::from_flag(arg) {
            Some(found) => ensure!(
                mode.replace(found).is_none(),
                "Es darf nur ein Modus angegeben werden."
            ),
            None => rest.push(arg.clone()),
        }
    }
    let known = match rest.as_slice() {
        [] => true,
        [flag, _] => flag == "--config",
        [flag] => flag.to_string_lossy().starts_with("--config="),
        _ => false,
    };
    ensure!(
        known,
        "Erwartet: --dry-run | --apply | --check | --undo, dazu [--replace-home] [--config <Bot-TOML>]"
    );
    dl_core::config::config_path_from_args(rest)?;
    let mode =
        mode.ok_or_else(|| anyhow!("Modus fehlt: --dry-run | --apply | --check | --undo"))?;
    ensure!(
        !replace_home || mode.copies(),
        "--replace-home gilt nur mit --dry-run oder --apply."
    );
    Ok(Order { mode, replace_home })
}

pub fn configured_review_channel() -> Result<i64> {
    let channel = dl_moderation::moderation_channel::moderation_channel_id_from_lookup(
        dl_core::runtime_config::lookup,
    );
    Ok(i64::try_from(channel)?)
}

pub async fn run(pool: &PgPool, order: impl Into<Order>, review_channel: i64) -> Result<Report> {
    ensure!(review_channel > 0, "Der Kanal für Moderationsfälle fehlt.");
    let order = order.into();
    for _ in 1..ATTEMPTS {
        match attempt(pool, order, review_channel).await {
            Err(error) if is_conflict(&error) => {}
            other => return other.map_err(describe),
        }
    }
    attempt(pool, order, review_channel).await.map_err(describe)
}

fn is_conflict(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code == "40001" || code == "40P01")
}

fn describe(error: sqlx::Error) -> anyhow::Error {
    let Some(database) = error.as_database_error() else {
        return anyhow!("Verbindung zur Datenbank abgebrochen. Stand mit --check prüfen.");
    };
    let hint = match database.code().as_deref() {
        Some("55P03") => "Sperre nicht rechtzeitig erhalten",
        Some("57014") => "Zeitgrenze einer Anweisung erreicht",
        Some("42501") => "Rechte der Datenbankrolle reichen nicht",
        Some("40001" | "40P01") => "Mehrfach mit laufenden Schreibzugriffen zusammengestoßen",
        _ => "Datenbankfehler",
    };
    anyhow!(
        "{hint} (Code {}, Tabelle {}, Regel {}). Es wurde nichts geändert.",
        database.code().unwrap_or_default(),
        database.table().unwrap_or("unbekannt"),
        database.constraint().unwrap_or("keine")
    )
}

async fn attempt(pool: &PgPool, order: Order, review_channel: i64) -> Result<Report, sqlx::Error> {
    let mode = order.mode;
    let mut erasure_guard = if mode.writes() {
        Some(hold_erasure_lock(pool).await?)
    } else {
        None
    };
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(if mode.writes() {
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"
    } else {
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
    })
    .execute(&mut *tx)
    .await?;
    sqlx::raw_sql(LIMITS).execute(&mut *tx).await?;
    let mut report = work(&mut tx, order, review_channel).await?;
    if let Some(guard) = erasure_guard.as_mut() {
        sqlx::query("SELECT 1").execute(&mut **guard).await?;
    }
    if mode.keeps() && report.is_clean() {
        tx.commit().await?;
        report.committed = true;
    } else {
        tx.rollback().await?;
    }
    if let Some(guard) = erasure_guard {
        let _ = guard.rollback().await;
    }
    Ok(report)
}

async fn hold_erasure_lock(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut guard = pool.begin().await?;
    sqlx::raw_sql(LIMITS).execute(&mut *guard).await?;
    dl_central_db::lock_raw_event_retention_erasure(&mut guard).await?;
    Ok(guard)
}

async fn work(
    conn: &mut PgConnection,
    order: Order,
    review_channel: i64,
) -> Result<Report, sqlx::Error> {
    let mode = order.mode;
    let mut report = Report::new(mode);
    let home: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&mut *conn)
        .await?;
    let origin = Origin::load(conn, mode.copies(), order.replace_home).await?;
    report.blockers = blockers(conn, order, home, review_channel, &origin).await?;
    if !report.blockers.is_empty() {
        return Ok(report);
    }
    for pair in &PAIRS {
        let counts = pair_step(conn, pair, mode, home, &origin).await?;
        report.pairs.push(counts);
    }
    for fill in &FILLS {
        report
            .fills
            .push(fill_step(conn, fill, mode, &origin).await?);
    }
    report.cases = cases_step(conn, mode, home, review_channel, &origin).await?;
    if mode.copies() {
        origin.note(conn, report.changed_rows() > 0).await?;
    }
    if mode == Mode::Undo && report.is_clean() {
        origin::forget(conn).await?;
    }
    Ok(report)
}

async fn blockers(
    conn: &mut PgConnection,
    order: Order,
    home: i64,
    review_channel: i64,
    origin: &Origin,
) -> Result<Vec<String>, sqlx::Error> {
    if order.mode == Mode::Undo {
        return preflight::undo_blockers(conn, home, origin).await;
    }
    let mut found = preflight::blockers(conn).await?;
    if !found.is_empty() || !order.mode.copies() {
        return Ok(found);
    }
    found.extend(preflight::case_blockers(conn, home, review_channel, origin).await?);
    if !order.replace_home {
        found.extend(preflight::replaced_writers(conn, home, origin).await?);
    }
    Ok(found)
}

async fn pair_step(
    conn: &mut PgConnection,
    pair: &Pair,
    mode: Mode,
    home: i64,
    origin: &Origin,
) -> Result<PairCounts, sqlx::Error> {
    let mut counts = PairCounts {
        table: pair.new,
        ..PairCounts::default()
    };
    counts.without_source =
        sql::count(conn, &sql::count_without_source(pair, home, origin)).await?;
    counts.hidden_persons = sql::count(conn, &sql::rows_of_hidden_persons(pair)).await?;
    match mode {
        Mode::Apply | Mode::DryRun => copy_pair(conn, pair, home, origin, &mut counts).await?,
        Mode::Undo => counts.deleted = sql::execute(conn, &sql::undo_copies(pair, origin)).await?,
        Mode::Check => {}
    }
    counts.old_rows = sql::count(conn, &format!("SELECT count(*) FROM {}", pair.old)).await?;
    counts.home_rows = sql::count(
        conn,
        &format!("SELECT count(*) FROM {} WHERE guild_id = {home}", pair.new),
    )
    .await?;
    counts.foreign_without_source =
        sql::count(conn, &sql::foreign_without_source(pair, home, origin)).await?;
    counts.unknown_foreign =
        sql::count(conn, &sql::unknown_foreign_rows(pair, home, origin)).await?;
    if mode == Mode::Undo {
        counts.extra_in_new = sql::count(conn, &sql::rows_left_by_undo(pair, home, origin)).await?;
    } else {
        counts.unknown_without_source = sql::count(
            conn,
            &sql::unknown_foreign_without_source(pair, home, origin),
        )
        .await?;
        counts.missing_in_new = sql::count(conn, &sql::missing_in_new(pair, home)).await?;
        counts.extra_in_new = sql::count(conn, &sql::extra_in_new(pair, home, origin)).await?;
    }
    Ok(counts)
}

async fn copy_pair(
    conn: &mut PgConnection,
    pair: &Pair,
    home: i64,
    origin: &Origin,
    counts: &mut PairCounts,
) -> Result<(), sqlx::Error> {
    counts.deleted = sql::execute(conn, &sql::delete_without_source(pair, home, origin)).await?;
    if pair.gate.is_some() {
        set_replication_role(conn, "replica").await?;
    }
    (counts.inserted, counts.updated) = sqlx::query_as(&sql::upsert(pair, home, origin))
        .fetch_one(&mut *conn)
        .await?;
    if pair.gate.is_some() {
        set_replication_role(conn, "origin").await?;
    }
    Ok(())
}

async fn set_replication_role(conn: &mut PgConnection, role: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('session_replication_role', $1, true)")
        .bind(role)
        .execute(conn)
        .await?;
    Ok(())
}

async fn fill_step(
    conn: &mut PgConnection,
    fill: &Fill,
    mode: Mode,
    origin: &Origin,
) -> Result<FillCounts, sqlx::Error> {
    let table = fill.target.table;
    let mut counts = FillCounts {
        table,
        ..FillCounts::default()
    };
    if let Some(parent) = &fill.parent {
        if mode.copies() {
            counts.changed = sql::count(conn, &sql::fill_from_parent(fill, parent, origin)).await?;
        }
        if mode == Mode::Undo {
            undo_values(conn, &fill.target, origin, &mut counts).await?;
        } else {
            counts.differences =
                sql::count(conn, &sql::differs_from_parent(fill, parent, origin)).await?;
        }
    }
    counts.set_by_others = sql::count(conn, &sql::set_by_others(fill, origin)).await?;
    counts.with_guild = sql::count(conn, &sql::rows_with_guild(table, true)).await?;
    counts.without_guild = sql::count(conn, &sql::rows_with_guild(table, false)).await?;
    Ok(counts)
}

async fn undo_values(
    conn: &mut PgConnection,
    target: &Target,
    origin: &Origin,
    counts: &mut FillCounts,
) -> Result<(), sqlx::Error> {
    counts.changed = sql::execute(conn, &sql::undo_values(target, origin)).await?;
    counts.differences = sql::count(conn, &sql::noted_values(target)).await?;
    Ok(())
}

async fn cases_step(
    conn: &mut PgConnection,
    mode: Mode,
    home: i64,
    review_channel: i64,
    origin: &Origin,
) -> Result<FillCounts, sqlx::Error> {
    let mut counts = FillCounts {
        table: CASES.table,
        ..FillCounts::default()
    };
    if mode.copies() {
        let update = format!(
            "UPDATE moderation.ai_moderation_cases c SET review_channel_id = {review_channel} \
              WHERE c.guild_id = {home} AND c.review_post IS NULL AND c.review_channel_id IS NULL"
        );
        counts.changed = sql::count(conn, &origin::noting(&CASES, &update)).await?;
    }
    if mode == Mode::Undo {
        undo_values(conn, &CASES, origin, &mut counts).await?;
    }
    let open: i64;
    (
        counts.with_guild,
        counts.without_guild,
        counts.set_by_others,
        open,
    ) = sqlx::query_as(&format!(
        "SELECT count(c.review_channel_id),
                count(*) FILTER (WHERE c.review_channel_id IS NULL),
                count(*) FILTER (WHERE c.review_channel_id IS NOT NULL
                                   AND c.review_post IS NULL AND NOT {}),
                count(*) FILTER (WHERE c.review_channel_id IS NULL AND c.review_post IS NULL)
           FROM moderation.ai_moderation_cases c WHERE c.guild_id = {home}",
        origin.wrote_value(&CASES)
    ))
    .fetch_one(conn)
    .await?;
    if mode != Mode::Undo {
        counts.differences = open;
    }
    Ok(counts)
}

pub async fn run_from_process(args: &[OsString]) -> Result<Report> {
    let order = order_from_args(args)?;
    let dsn = crate::peer_config::central_dsn_from_process()?;
    let review_channel = configured_review_channel()?;
    let pool =
        dl_central_db::connect_pool_profile(dsn, &dl_central_db::PoolProfile::CENTRAL_MIGRATE)
            .await
            .map_err(|_| anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))?;
    let report = run(&pool, order, review_channel).await;
    pool.close().await;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> Result<Order> {
        order_from_args(&values.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn genau_ein_modus_muss_ausdruecklich_genannt_sein() {
        for (flag, mode) in [
            ("--dry-run", Mode::DryRun),
            ("--apply", Mode::Apply),
            ("--check", Mode::Check),
            ("--undo", Mode::Undo),
        ] {
            assert_eq!(parse(&[flag]).expect("Modus"), mode.into());
            assert_eq!(
                parse(&["--config", "/srv/bot.toml", flag]).expect("Modus mit TOML"),
                mode.into()
            );
        }
        assert!(
            parse(&["--apply", "--replace-home"])
                .expect("Ersetzen")
                .replace_home
        );
        for values in [
            vec![],
            vec!["--undo", "--replace-home"],
            vec!["--check", "--replace-home"],
            vec!["--replace-home"],
            vec!["--config", "/srv/bot.toml"],
            vec!["--apply", "--undo"],
            vec!["--apply", "--apply"],
            vec!["--apply", "--force"],
            vec!["--apply", "--config"],
            vec!["--apply", "--config", "a.toml", "--config", "b.toml"],
        ] {
            assert!(parse(&values).is_err(), "{values:?}");
        }
    }

    #[test]
    fn unterschiede_und_hindernisse_sind_nie_sauber() {
        assert!(Report::new(Mode::Check).is_clean());
        let pair = PairCounts::default;
        for counts in [
            PairCounts {
                missing_in_new: 1,
                ..pair()
            },
            PairCounts {
                extra_in_new: 1,
                ..pair()
            },
            PairCounts {
                unknown_without_source: 1,
                ..pair()
            },
        ] {
            let mut report = Report::new(Mode::Check);
            report.pairs.push(counts);
            assert!(!report.is_clean());
        }
        let open = || FillCounts {
            differences: 1,
            ..FillCounts::default()
        };
        let mut report = Report::new(Mode::Check);
        report.fills.push(open());
        assert!(!report.is_clean());
        let mut report = Report::new(Mode::Check);
        report.cases = open();
        assert!(!report.is_clean());
        let mut report = Report::new(Mode::Apply);
        report.blockers.push("Beispiel".into());
        assert!(!report.is_clean());
    }
}
