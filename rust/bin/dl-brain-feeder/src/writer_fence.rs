//! Shared writer-ownership fence, not a resource or provider grant.
//! Same transaction advisory lock and generation as brain-job native-cycle.
//! No fallback when the owner-controlled migration is absent.
use anyhow::{ensure,Context,Result};
use sqlx::{PgPool,Postgres,Transaction};

pub(crate) struct LegacyFence {
    tx: Transaction<'static,Postgres>,
    generation: i64,
}
impl LegacyFence {
    pub(crate) async fn enter(pool:&PgPool)->Result<Self> {
        let mut tx=pool.begin().await?;
        let eligible:bool=sqlx::query_scalar("SELECT current_user=session_user
            AND current_user<>'brain_native_worker'
            AND EXISTS(SELECT 1 FROM pg_roles WHERE rolname=current_user AND NOT rolsuper
                AND NOT rolcreaterole AND NOT rolcreatedb AND NOT rolreplication AND NOT rolbypassrls)
            AND NOT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname='brain_feeder_native'
                AND pg_has_role(current_user,nspowner,'MEMBER'))").fetch_one(&mut *tx).await?;
        ensure!(eligible,"legacy writer identity unavailable");
        sqlx::raw_sql("SET LOCAL lock_timeout='1000ms'; SET LOCAL statement_timeout='5000ms'")
            .execute(&mut *tx).await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('brain.native.publisher.regular')::bigint)")
            .execute(&mut *tx).await?;
        let row:Option<(String,i64)>=sqlx::query_as("SELECT writer,generation FROM brain_feeder_native.publisher_control WHERE singleton")
            .fetch_optional(&mut *tx).await?;
        let (writer,generation)=row.context("legacy writer state unavailable")?;
        ensure!(writer=="legacy" && generation>=2,"legacy writer not selected");
        Ok(Self{tx,generation})
    }
    pub(crate) async fn verify(&mut self)->Result<()> {
        let row:Option<(String,i64)>=sqlx::query_as("SELECT writer,generation FROM brain_feeder_native.publisher_control WHERE singleton")
            .fetch_optional(&mut *self.tx).await?;
        ensure!(row==Some(("legacy".into(),self.generation)),"legacy writer generation changed");
        Ok(())
    }
    pub(crate) async fn finish(self)->Result<()> {
        self.tx.commit().await?;
        Ok(())
    }
}
