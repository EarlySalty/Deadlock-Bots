//! Physical PostgreSQL backup and restore drill on the exact disposable
//! test-db-run container. No production database, external host, or grants.
//! Restore is never a permission grant; compare a fresh independent witness
//! and do not register any restored reader/writer. Withdrawal remains blocked.
use anyhow::{ensure, Context, Result};
use sqlx::PgPool;
use std::{path::Path, process::Command, time::Duration};

const WITNESS:&str="SELECT jsonb_build_object(
 'epoch',(SELECT to_jsonb(e) FROM brain_authority.epoch e WHERE singleton),
 'generation',(SELECT generation FROM brain_knowledge.projection_generation WHERE singleton),
 'active',(SELECT release_id FROM brain_knowledge.active_release WHERE singleton),
 'receipts',(SELECT coalesce(jsonb_agg(jsonb_build_array(decision_id,request_hash,manifest_hash,epoch,digest,release_id,generation) ORDER BY decision_id),'[]'::jsonb) FROM brain_authority.projection_receipt),
 'tombstones',(SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY resource_id),'[]'::jsonb) FROM brain_knowledge.tombstones t),
 'permits',(SELECT count(*) FROM brain_authority.permit),
 'public',(SELECT coalesce(jsonb_agg(jsonb_build_array(public_id,content_sha256,encode(sha256(convert_to(body,'UTF8')),'hex')) ORDER BY public_id),'[]'::jsonb) FROM brain_knowledge.public_active),
 'protected',(SELECT coalesce(jsonb_agg(jsonb_build_array(resource_id,revision,record_json->>'content_hash',encode(sha256(convert_to(record_json->>'content','UTF8')),'hex')) ORDER BY resource_id,revision),'[]'::jsonb) FROM brain_knowledge.protected_documents)
)::text";
struct Container {
    name: String,
    db: String,
}
fn output(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().context("disposable backup tool unavailable")?;
    ensure!(
        out.status.success(),
        "disposable backup tool failed: {}",
        out.status
    );
    Ok(String::from_utf8(out.stdout)?.trim().into())
}
impl Container {
    fn verify(pool: &PgPool) -> Result<Self> {
        ensure!(
            std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref() == Ok("throwaway-only"),
            "disposable confirmation required"
        );
        let opts = pool.connect_options();
        let db = opts
            .get_database()
            .context("missing fixture db")?
            .to_owned();
        ensure!(
            opts.get_host() == "127.0.0.1"
                && db.starts_with("dlcentral_test_")
                && db.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && (40000..=65535).contains(&opts.get_port()),
            "unexpected DB target"
        );
        let name = format!("dl-central-test-postgres-{}", opts.get_port());
        let label = output(Command::new("docker").args([
            "inspect",
            "--format",
            "{{index .Config.Labels \"io.earlysalty.cargo-test\"}}",
            &name,
        ]))?;
        ensure!(
            label == "throwaway-only",
            "container is not the authorized throwaway fixture"
        );
        let port = output(Command::new("docker").args(["port", &name, "5432/tcp"]))?;
        ensure!(
            port == format!("127.0.0.1:{}", opts.get_port()),
            "container port mismatch"
        );
        Ok(Self { name, db })
    }
    fn exec(&self, args: &[&str]) -> Result<String> {
        output(
            Command::new("docker")
                .args(["exec", "-u", "postgres", &self.name])
                .args(args),
        )
    }
    fn backup(&self, path: &str) -> Result<()> {
        self.exec(&[
            "pg_basebackup",
            "-h",
            "/var/run/postgresql",
            "-p",
            "5432",
            "-U",
            "postgres",
            "--no-password",
            "-D",
            path,
            "-X",
            "stream",
            "--checkpoint=fast",
        ])?;
        self.exec(&["pg_verifybackup", path])?;
        Ok(())
    }
    fn restore<'a>(&'a self, path: &'a str) -> Result<Restored<'a>> {
        let r = Restored {
            container: self,
            path,
        };
        self.exec(&[
            "pg_ctl",
            "-D",
            path,
            "-l",
            &format!("{path}/restore.log"),
            "-o",
            "-p 55432 -h 127.0.0.1 -k /tmp",
            "-w",
            "-t",
            "30",
            "start",
        ])?;
        Ok(r)
    }
}
struct Restored<'a> {
    container: &'a Container,
    path: &'a str,
}
impl Drop for Restored<'_> {
    fn drop(&mut self) {
        let _ = self.container.exec(&[
            "pg_ctl", "-D", self.path, "-m", "fast", "-w", "-t", "30", "stop",
        ]);
    }
}
impl Restored<'_> {
    fn witness(&self) -> Result<serde_json::Value> {
        let wire = self.container.exec(&[
            "psql",
            "-h",
            "/tmp",
            "-p",
            "55432",
            "-U",
            "postgres",
            "-d",
            &self.container.db,
            "-X",
            "-qAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            WITNESS,
        ])?;
        Ok(serde_json::from_str(&wire)?)
    }
}
async fn live(pool: &PgPool) -> Result<serde_json::Value> {
    let wire: String = sqlx::query_scalar(WITNESS).fetch_one(pool).await?;
    Ok(serde_json::from_str(&wire)?)
}
pub(super) async fn exercise(pool: &PgPool, policy_file: &Path) -> Result<()> {
    let container = Container::verify(pool)?;
    let before = live(pool).await?;
    ensure!(
        before["receipts"].as_array().is_some_and(|a| a.len() == 1)
            && before["epoch"]["enabled"] == true,
        "expected committed fixture"
    );
    let stem = format!("/tmp/a21-physical-{}", std::process::id());
    let first = format!("{stem}-before");
    let second = format!("{stem}-after");
    container.backup(&first)?;
    let restored = container.restore(&first)?;
    let restored_before = restored.witness()?;
    ensure!(restored_before == before, "backup witness mismatch");
    drop(restored);
    // Actual Gate publisher observes loss of policy and revokes in same DB.
    std::fs::remove_file(policy_file)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let now = live(pool).await?;
            if now["epoch"]["enabled"] == false {
                return Ok::<_, anyhow::Error>(now);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    let after = live(pool).await?;
    ensure!(
        after["epoch"] != before["epoch"]
            && after["permits"] == 0
            && after["receipts"] == before["receipts"],
        "revocation/receipt binding mismatch"
    );
    ensure!(
        restored_before != after,
        "stale physical backup must not pass fresh witness"
    );
    container.backup(&second)?;
    let restored = container.restore(&second)?;
    ensure!(
        restored.witness()? == after,
        "post-revocation physical restore mismatch"
    );
    // A current physical image is not a read/activation grant. No route is
    // enabled. Actual guarded withdrawal is unavailable at this baseline.
    ensure!(
        sqlx::query("DELETE FROM brain_knowledge.protected_documents")
            .execute(pool)
            .await
            .is_err(),
        "unauthorized withdrawal accepted"
    );
    eprintln!("A21 physical pg_basebackup/pg_verifybackup: pre/post revocation restore, durable receipt intact, stale epoch differs, no restored runtime enabled");
    Ok(())
}
