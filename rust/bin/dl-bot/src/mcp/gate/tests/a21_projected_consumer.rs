//! The actual A21 Rust writer already committed the exact manifest through
//! the real Gate. Exercise A20's consuming Brain client against that data.
//! No owner DML seed, no external Discord connection, no production grants.
use super::*;
use a21_brain_contracts::{resource_authority as wire, RequestDeadline};
use a21_brain_job::knowledge_ingest::Manifest;
use a21_brain_policy::resource_authority::{DeliveryKnowledge, ResourceAuthorityClient};
use dl_access_gate::resource as gate;
use sqlx::PgPool;
use std::path::Path;

fn proof(
    f: &Fixture,
    r: &gate::ResourceRequest,
    stage: gate::Stage,
    seq: u64,
) -> wire::DelegatedRequest {
    let mut r = r.clone();
    r.stage = stage;
    serde_json::from_value(serde_json::to_value(challenge(f, r, seq, "102")).unwrap()).unwrap()
}
fn request(import: &wire::ResourceRequest, id: &str) -> gate::ResourceRequest {
    let mut r: gate::ResourceRequest =
        serde_json::from_value(serde_json::to_value(import).unwrap()).unwrap();
    r.resources.retain(|p| p.profile_id == "fixture.private");
    assert_eq!(r.resources.len(), 1);
    r.request_id = id.into();
    r.session_id = "discord.202".into();
    r.operation = gate::Operation::Read;
    r.stage = gate::Stage::Prefilter;
    r.purpose = "synthetic-read".into();
    r.destination = gate::PROJECTED_READ_DESTINATION.into();
    r.guild_id = Some("1".into());
    r.delegated_user_id = Some("102".into());
    r.recipient_id = Some("102".into());
    r
}
pub(super) async fn exercise(
    f: &Fixture,
    writer: &PgPool,
    import: &wire::ResourceRequest,
    manifest: &Manifest,
    repo: &Path,
) {
    // No broader reader grants for the nonowner import writer.
    assert!(
        sqlx::query("SELECT record_json FROM brain_knowledge.protected_documents")
            .execute(writer)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("SELECT brain_authority.projected_verified_body('{}')")
            .execute(writer)
            .await
            .is_err()
    );
    let r = request(import, "actual-writer-read");
    let entry = manifest
        .entries
        .iter()
        .find(|e| e.resource_id == r.resources[0].resource_id)
        .unwrap();
    let body = std::fs::read_to_string(repo.join(&entry.path)).unwrap();
    assert!(body.encode_utf16().count() <= 2000);
    let a = proof(f, &r, gate::Stage::Prefilter, 201);
    let b = proof(f, &r, gate::Stage::Materialize, 202);
    let c = proof(f, &r, gate::Stage::Deliver, 203);
    let origin = format!("http://{}", f.addr);
    let o = origin.clone();
    let delivered = tokio::task::spawn_blocking(move || {
        let client = ResourceAuthorityClient::new(&o, DELEGATED_TEST_TOKEN.into()).unwrap();
        let d = RequestDeadline::after(Duration::from_secs(15));
        let result = client
            .begin_projected_read(&a, &d)
            .unwrap()
            .materialize(&b, &d)
            .unwrap()
            .deliver(&c, &d)
            .unwrap();
        assert!(matches!(result, DeliveryKnowledge::Accepted { .. }));
        assert_eq!(client.recover_projected_delivery(&c, &d).unwrap(), result);
        result
    })
    .await
    .unwrap();
    let DeliveryKnowledge::Accepted { decision_id } = delivered else {
        panic!("missing positive receipt")
    };
    assert_eq!(f.sent.lock().unwrap().len(), 1);
    assert_eq!(f.sent.lock().unwrap()[0]["content"], body);
    let pool = f.db.pool();
    let state: String = sqlx::query_scalar(
        "SELECT state FROM brain_authority.delivery_attempt WHERE decision_id=$1",
    )
    .bind(decision_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "accepted");
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM brain_authority.projected_read_stage WHERE generation=1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(count, 3);
    // Different revision fails before materialization, even with fresh proof.
    let mut wrong = request(import, "wrong-revision");
    wrong.resources[0].revision_sha256 = "f".repeat(64);
    let a = proof(f, &wrong, gate::Stage::Prefilter, 204);
    let o = origin.clone();
    tokio::task::spawn_blocking(move || {
        let client = ResourceAuthorityClient::new(&o, DELEGATED_TEST_TOKEN.into()).unwrap();
        assert!(client
            .begin_projected_read(&a, &RequestDeadline::after(Duration::from_secs(5)))
            .is_err());
    })
    .await
    .unwrap();
    // Materialize under correct actor then revoke that actor before Deliver.
    let r = request(import, "revoke-after-materialize");
    let a = proof(f, &r, gate::Stage::Prefilter, 205);
    let b = proof(f, &r, gate::Stage::Materialize, 206);
    let c = proof(f, &r, gate::Stage::Deliver, 207);
    let members = f.members.clone();
    let o = origin.clone();
    tokio::task::spawn_blocking(move || {
        let client = ResourceAuthorityClient::new(&o, DELEGATED_TEST_TOKEN.into()).unwrap();
        let d = RequestDeadline::after(Duration::from_secs(15));
        let session = client
            .begin_projected_read(&a, &d)
            .unwrap()
            .materialize(&b, &d)
            .unwrap();
        members
            .lock()
            .unwrap()
            .insert(102, json!({"user":{"id":"102"},"roles":["3"]}));
        assert_eq!(session.deliver(&c, &d).unwrap(), DeliveryKnowledge::Unknown);
        assert_eq!(
            client.recover_projected_delivery(&c, &d).unwrap(),
            DeliveryKnowledge::Unknown
        );
    })
    .await
    .unwrap();
    assert_eq!(f.sent.lock().unwrap().len(), 1);
    eprintln!("A21 actual Rust writer -> exact projected prefilter -> materialize -> deliver/recover; wrong revision and revoked materialized session denied");
}
