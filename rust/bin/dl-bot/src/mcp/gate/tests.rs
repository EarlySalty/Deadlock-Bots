use super::*;
#[path = "tests/a21_native_sources.rs"]
mod a21_native_sources;
#[path = "tests/a21_review_publisher.rs"]
mod a21_review_publisher;
use crate::mcp::access::{HISTORY, SEND, SEND_DEPENDENT, VIEW};
use axum::{response::IntoResponse, Router};
use dl_access_gate::{GateClient, GateError, Origin};
use dl_core::runtime_config::StartOptions;
use std::sync::Mutex as StdMutex;

const CACHE_MS: u64 = 60_000;
const LOOKUP_MS: u64 = 2_000;
const DECISION_MS: u64 = 6_000;
const RELOAD_MS: u64 = 500;
const SLOW_MS: u64 = 1_500;
const PURGE_SECS: u64 = 21_600;
const RETENTION_DAYS: u64 = 180;

const RETIRED_BITS: [u32; 1] = [47];
const RESOURCE_TEST_TOKEN: &str = "synthetic-resource-test-token-000000";
const DELEGATED_TEST_TOKEN: &str = "synthetic-delegated-test-token-00000";
const NATIVE_TEST_TOKEN: &str = "synthetic-native-test-token-0000000";
const OPERATOR_TEST_TOKEN: &str = "synthetic-operator-test-token-00000";
const REVIEW_TEST_TOKEN: &str = "synthetic-review-test-token-0000000";
const PUBLISHER_TEST_TOKEN: &str = "synthetic-publisher-test-token-0000";
const ROUTE_TEST_TOKEN: &str = "synthetic-public-route-test-token-0";
const LIFECYCLE_TEST_TOKEN: &str = "synthetic-lifecycle-test-token-0000";
const PROVIDER_TEST_TOKEN: &str = "synthetic-provider-test-token-000000";
const RESTORE_TEST_TOKEN: &str = "synthetic-restore-test-token-00000";

fn named(name: &str) -> u64 {
    bits::bit(name).unwrap_or_else(|| panic!("known permission {name}"))
}

const POLICY: &str = r#"
schema_version = 1

[connectors.brain]
enabled = true
shadow = true

[connectors.off]
enabled = false
shadow = true

[areas.moderation]
channels = ["200", "201", "203"]

[capabilities."discord.event.write"]
permissions = ["manage_events", "create_events"]

[capabilities."discord.moderation.ban"]
area = "moderation"
permissions = ["ban_members"]

[capabilities."discord.moderation.read"]
area = "moderation"
permissions = ["ban_members"]
confirm = false
shadow = false

[capabilities."knowledge.public.read"]
public = true

[capabilities."owner.thing"]
owner_only = true
"#;

type Members = Arc<StdMutex<HashMap<u64, Value>>>;

struct Fixture {
    client: GateClient,
    addr: std::net::SocketAddr,
    members: Members,
    messages: Arc<StdMutex<HashMap<String, Value>>>,
    sent: Arc<StdMutex<Vec<Value>>>,
    lose_send_ack: Arc<std::sync::atomic::AtomicBool>,
    provider_reply: Arc<StdMutex<Option<Value>>>,
    dir: tempfile::TempDir,
    db: dl_central_db::testing::TestDb,
}

fn roles() -> Value {
    let ban = named("ban_members");
    json!([
        {"id":"1","permissions":"0","position":0},
        {"id":"3","permissions":VIEW.to_string(),"position":1},
        {"id":"5","permissions":(named("manage_events") | named("create_events")).to_string(),"position":10},
        {"id":"9","permissions":named("create_events").to_string(),"position":10},
        {"id":"6","permissions":ban.to_string(),"position":20},
        {"id":"7","permissions":(ADMIN | ban).to_string(),"position":30},
        {"id":"8","permissions":ban.to_string(),"position":30}
    ])
}

fn restricted(id: &str, extra: Option<&str>) -> Value {
    let mut overwrites = vec![
        json!({"id":"1","type":0,"deny":VIEW.to_string(),"allow":"0"}),
        json!({"id":"6","type":0,"deny":"0","allow":VIEW.to_string()}),
        json!({"id":"7","type":0,"deny":"0","allow":VIEW.to_string()}),
    ];
    if let Some(user) = extra {
        overwrites.push(json!({"id":user,"type":1,"deny":"0","allow":VIEW.to_string()}));
    }
    json!({"id":id,"guild_id":"1","type":0,"permission_overwrites":overwrites})
}

fn mock_answer(path: &str, members: &Members) -> Response {
    let found = |value: Value| axum::Json(value).into_response();
    match path {
        "/guilds/1/roles" => found(roles()),
        "/guilds/1/members/104" => StatusCode::FORBIDDEN.into_response(),
        "/channels/200" => {
            found(json!({"id":"200","guild_id":"1","type":0,"permission_overwrites":[]}))
        }
        "/channels/201" => found(restricted("201", None)),
        "/channels/203" => found(restricted("203", Some("100"))),
        "/channels/202" => found(json!({"id":"202","type":1,"recipients":[{"id":"102"}]})),
        _ => path
            .strip_prefix("/guilds/1/members/")
            .and_then(|user| user.parse::<u64>().ok())
            .and_then(|user| members.lock().ok()?.get(&user).cloned())
            .map_or_else(|| StatusCode::NOT_FOUND.into_response(), found),
    }
}

fn base_members() -> HashMap<u64, Value> {
    [
        (100, vec!["3"]),
        (101, vec!["3", "5"]),
        (102, vec!["3", "6"]),
        (103, vec!["3", "7"]),
        (106, vec!["3", "8"]),
        (110, vec!["3", "6"]),
        (111, vec!["3"]),
        (112, vec!["3", "9"]),
    ]
    .into_iter()
    .map(|(id, roles)| (id, json!({"user":{"id":id.to_string()},"roles":roles})))
    .collect()
}

async fn serve(router: Router) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener");
    let addr = listener.local_addr().expect("test address");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("test server");
    });
    addr
}

fn options(cache_ms: u64, decision_ms: u64) -> StartOptions {
    StartOptions {
        access_gate_cache_ttl_ms: Some(cache_ms),
        access_gate_lookup_timeout_ms: Some(LOOKUP_MS),
        access_gate_decision_timeout_ms: Some(decision_ms),
        access_gate_reload_ms: Some(RELOAD_MS),
        access_gate_purge_every_secs: Some(PURGE_SECS),
        access_gate_retention_days: Some(RETENTION_DAYS),
        mcp_discord_timeout_ms: Some(10_000),
        mcp_public_facts_cache_secs: Some(60),
        ..StartOptions::default()
    }
}

async fn fixture(policy: Option<&str>, recorder: bool, cache_ms: u64) -> Fixture {
    fixture_with(policy, recorder, options(cache_ms, DECISION_MS)).await
}

async fn fixture_with(policy: Option<&str>, recorder: bool, options: StartOptions) -> Fixture {
    fixture_inner(policy, recorder, options, false, false).await
}

async fn fixture_inner(
    policy: Option<&str>,
    recorder: bool,
    options: StartOptions,
    projected: bool,
    empty_projection: bool,
) -> Fixture {
    let members: Members = Arc::new(StdMutex::new(base_members()));
    let mock_members = members.clone();
    let messages = Arc::new(StdMutex::new(HashMap::<String, Value>::new()));
    let mock_messages = messages.clone();
    let sent = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let mock_sent = sent.clone();
    let lose_send_ack = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mock_lose = lose_send_ack.clone();
    let provider_reply = Arc::new(StdMutex::new(None::<Value>));
    let mock_reply = provider_reply.clone();
    let mock = Router::new().fallback(move |request: axum::extract::Request| {
        let members = mock_members.clone();
        let messages = mock_messages.clone();
        let sent = mock_sent.clone();
        let lose = mock_lose.clone();
        let reply = mock_reply.clone();
        async move {
            let path = request.uri().path().to_owned();
            if path.starts_with("/provider/") && request.method() == axum::http::Method::POST {
                use sha2::{Digest, Sha256};
                assert_eq!(request.headers().get("content-type").unwrap(), "application/json");
                assert!(request.headers().get("authorization").is_none());
                assert!(request.uri().query().is_none());
                let bytes = axum::body::to_bytes(request.into_body(), 4096).await.unwrap();
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                sent.lock().unwrap().push(json!({"route":path,"body":data}));
                if lose.load(std::sync::atomic::Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let mut ack = json!({"payload_sha256":hex::encode(Sha256::digest(&bytes)), "receipt_id":"a".repeat(32)});
                if let Some(extra) = reply.lock().unwrap().clone() {
                    ack.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                }
                return axum::Json(ack).into_response();
            }
            if path == "/channels/202/messages" && request.method() == axum::http::Method::POST {
                let bytes = axum::body::to_bytes(request.into_body(), 4096)
                    .await
                    .unwrap();
                let value: Value = serde_json::from_slice(&bytes).unwrap();
                sent.lock().unwrap().push(value);
                if lose.load(std::sync::atomic::Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                return axum::Json(json!({"id":"123456","channel_id":"202"})).into_response();
            }
            if path.ends_with("/members/110") || path.ends_with("/members/111") {
                tokio::time::sleep(Duration::from_millis(SLOW_MS)).await;
            }
            let message = messages.lock().expect("messages").get(&path).cloned();
            if let Some(message) = message {
                return axum::Json(message).into_response();
            }
            mock_answer(&path, &members)
        }
    });
    let mock_addr = serve(mock).await;
    let dir = tempfile::tempdir().expect("test dir");
    let file = dir.path().join("access-gate.toml");
    if let Some(policy) = policy {
        std::fs::write(
            &file,
            policy.replace(
                "http://127.0.0.1:1/provider/",
                &format!("http://{mock_addr}/provider/"),
            ),
        )
        .expect("test policy");
    }
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("throwaway test database");
    let pool = db.pool().clone();
    let mut state = McpState::from_config("bot-token".into(), Some("general".into()), &options)
        .expect("test state")
        .with_public_source(
            dl_discord::DiscordAdapter::new("synthetic-bot"),
            pool.clone(),
            1,
        );
    state.public_policy.mcp_verified_role_id = Some(3);
    state.discord_api = format!("http://{mock_addr}");
    sqlx::raw_sql(include_str!("fence.sql"))
        .execute(&pool)
        .await
        .expect("isolated authority schema");
    sqlx::raw_sql(include_str!("fence_v2.sql"))
        .execute(&pool)
        .await
        .expect("delegation schema");
    sqlx::raw_sql(include_str!("fence_v3.sql"))
        .execute(&pool)
        .await
        .expect("delivery schema");
    if projected {
        seed_projected(&pool).await;
    } else if empty_projection {
        a21_brain_job::knowledge_ingest::authority_admission::install_projection_fixture(&pool).await.unwrap();
        sqlx::raw_sql(include_str!("projected_read.sql")).execute(&pool).await.unwrap();
    }
    // Combined projection v4 precedes both immutable runtime migrations.
    sqlx::raw_sql(include_str!("runtime_fence.sql"))
        .execute(&pool)
        .await
        .expect("runtime authority schema");
    sqlx::raw_sql(include_str!("runtime_service_fence.sql"))
        .execute(&pool)
        .await
        .expect("runtime service fence");
    sqlx::raw_sql(include_str!("runtime_human_fence.sql"))
        .execute(&pool)
        .await
        .expect("human runtime fence");
    sqlx::raw_sql(include_str!("provider_egress.sql"))
        .execute(&pool)
        .await
        .expect("provider egress fence");
    let mut settings =
        GateSettings::from_options(file, Some(999), recorder.then_some(pool.clone()), &options)
            .expect("valid gate settings");
    settings.as_mut().expect("settings").resource_fence_pool = Some(pool);
    assert!(settings.is_some(), "gate settings");
    let state = state
        .with_gate(Some("gate-token".into()), settings)
        .expect("gate state")
        .with_resource_gate(Some(RESOURCE_TEST_TOKEN.into()))
        .expect("resource gate state")
        .with_synthetic_delegated_gate(DELEGATED_TEST_TOKEN.into())
        .expect("delegated fixture gate")
        .with_runtime_gate(
            dl_access_gate::resource::NATIVE_SERVICE,
            Some(NATIVE_TEST_TOKEN.into()),
        )
        .expect("native fixture gate")
        .with_runtime_gate(
            dl_access_gate::resource::PROVIDER_SERVICE,
            Some(PROVIDER_TEST_TOKEN.into()),
        )
        .unwrap()
        .with_runtime_gate("company-brain-operator", Some(OPERATOR_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate("company-brain-review", Some(REVIEW_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate("company-brain-publisher", Some(PUBLISHER_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate("company-brain-public-route", Some(ROUTE_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate("company-brain-lifecycle", Some(LIFECYCLE_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate("company-brain-restore", Some(RESTORE_TEST_TOKEN.into()))
        .unwrap()
        .with_runtime_gate(
            "company-brain-dashboard-human",
            Some("synthetic-dashboard-human-token-000".into()),
        )
        .unwrap()
        .with_runtime_gate(
            "company-brain-operator-human",
            Some("synthetic-operator-human-token-0000".into()),
        )
        .unwrap()
        .with_runtime_gate(
            "company-brain-review-human",
            Some("synthetic-review-human-token-000000".into()),
        )
        .unwrap();
    let addr = serve(super::super::router(Arc::new(state))).await;
    let client = GateClient::new(
        &format!("http://{addr}"),
        "gate-token",
        Duration::from_secs(10),
    )
    .expect("gate client");
    Fixture {
        client,
        addr,
        members,
        messages,
        sent,
        lose_send_ack,
        provider_reply,
        dir,
        db,
    }
}

const PROJECTED_BODY: &str = "Synthetic projected resource, exact revision.";
const PROJECTED_ID: &str = "deadlock.synthetic.guide";
fn projected_manifest() -> (String, String, String) {
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(PROJECTED_BODY.as_bytes()));
    let manifest = json!({"contract_version":"brain-knowledge-v1","release_id":"fixture-release","commit":"a".repeat(40),
        "policy_revision":"b".repeat(64),"entries":[{"resource_id":PROJECTED_ID,"path":"guide.md","content_sha256":hash,
        "profile":"fixture.private","classification":"confidential","public_id":null,
        "provenance":[{"source_repo":"Synthetic","source_commit":"a".repeat(40),"source_path":"guide.md"}]}]});
    let wire = serde_json::to_string(&manifest).unwrap();
    let digest = hex::encode(Sha256::digest(wire.as_bytes()));
    (wire, digest, hash)
}

async fn seed_projected(pool: &sqlx::PgPool) {
    for sql in [
        include_str!("test_projection/projection_v1.sql"),
        include_str!("test_projection/withdrawal_v2.sql"),
        include_str!("test_projection/authority_v3.sql"),
        include_str!("projected_read.sql"),
    ] {
        sqlx::raw_sql(sql)
            .execute(pool)
            .await
            .expect("pinned projection or authority schema");
    }
    let (wire, digest, hash) = projected_manifest();
    let epoch = "1".repeat(32);
    let policy = "2".repeat(64);
    let id = "3".repeat(32);
    let req_hash = "4".repeat(64);
    let published: bool =
        sqlx::query_scalar("SELECT brain_authority.publish_epoch(NULL,$1,$2,true)")
            .bind(&epoch)
            .bind(&policy)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(published);
    let expiry = chrono::Utc::now().timestamp_millis() + 5000;
    let issued: bool = sqlx::query_scalar(
        "SELECT brain_authority.issue_permit($1,$2,$3,$4,$5,'fixture-release',$6)",
    )
    .bind(&id)
    .bind(&epoch)
    .bind(&policy)
    .bind(&req_hash)
    .bind(&digest)
    .bind(expiry)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(issued);
    let mut tx = pool.begin().await.unwrap();
    let consumed: bool = sqlx::query_scalar(
        "SELECT brain_authority.consume_permit($1,$2,$3,$4,$5,'fixture-release')",
    )
    .bind(&id)
    .bind(&epoch)
    .bind(&policy)
    .bind(&req_hash)
    .bind(&digest)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(consumed);
    let bound: bool = sqlx::query_scalar("SELECT brain_authority.bind_projection($1,$2,NULL)")
        .bind(&id)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(bound);
    sqlx::query("INSERT INTO brain_knowledge.releases VALUES('fixture-release',$1,$2,$3::jsonb)")
        .bind("a".repeat(40))
        .bind("b".repeat(64))
        .bind(wire)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO brain_knowledge.registry VALUES('fixture-release',$1,1,'confidential',NULL)",
    )
    .bind(PROJECTED_ID)
    .execute(&mut *tx)
    .await
    .unwrap();
    let record = json!({"source_id":"brain-knowledge-v1","logical_id":PROJECTED_ID,"revision":1,"tombstone":false,"visibility":"private",
        "content_hash":hash,"content":PROJECTED_BODY,"metadata":{"brain.knowledge.profile":"fixture.private"}});
    sqlx::query("INSERT INTO brain_knowledge.protected_documents(release_id,resource_id,revision,record_json) VALUES('fixture-release',$1,1,$2)").bind(PROJECTED_ID).bind(record).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO brain_knowledge.active_release VALUES(true,'fixture-release')")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE brain_knowledge.projection_generation SET generation=1 WHERE singleton")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO brain_knowledge.invalidations VALUES(1,'fixture-release',NULL,'activation')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit()
        .await
        .expect("actual projection commit with pinned triggers");
}

fn projected_policy() -> String {
    let (_, manifest, hash) = projected_manifest();
    delegated_policy().replace("allow_delegated_synthetic = true","allow_delegated_synthetic = false\nallow_projected_synthetic_read = true")
        .replace("fixture.a",PROJECTED_ID)
        .replace(&"b".repeat(64),&manifest).replace(&"a".repeat(64),&hash)
        .replace("operations = [\"import\",\"read\",\"search\",\"graph\",\"metadata\",\"citation\",\"cache\"]",
            "operations = [\"import\",\"read\"]\nprojected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]")
        .replace("synthetic-dm","synthetic-projection-dm")
}

#[tokio::test]
async fn a21_runtime_actual_projection_retirement() {
    use a21_brain_contracts::{resource_authority::*, RequestDeadline};
    use a21_brain_policy::resource_authority::ResourceAuthorityClient;
    use a21_brain_job::knowledge_ingest::pg_projection::{install_retirement_fixture,retire_authorized};
    use sha2::{Digest,Sha256};
    let policy=projected_policy()
        .replace("{kind=\"role\",id=\"6\"}]", "{kind=\"role\",id=\"6\"},{kind=\"service\",id=\"company-brain-lifecycle\"},{kind=\"service\",id=\"company-brain-restore\"}]")
        .replace("projected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]",
            "projected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]\nruntime_bindings = [{operation=\"invalidate\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"withdraw\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"delete\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"restore\",stage=\"effect\",service=\"company-brain-restore\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"}]")
        .replace("\"synthetic-read\"]","\"synthetic-read\",\"projection-retirement\"]");
    let f=fixture_inner(Some(&policy),true,options(CACHE_MS,DECISION_MS),true,false).await;
    let owner=f.db.pool();
    install_retirement_fixture(owner).await.unwrap();
    sqlx::raw_sql("CREATE ROLE a21_lifecycle_worker LOGIN PASSWORD 'fixture-lifecycle-worker';
        GRANT USAGE ON SCHEMA brain_authority TO a21_lifecycle_worker;
        GRANT EXECUTE ON FUNCTION brain_authority.apply_projection_retirement(text,text,text,text,text) TO a21_lifecycle_worker;")
        .execute(owner).await.unwrap();
    let worker=sqlx::postgres::PgPoolOptions::new().max_connections(2)
        .connect_with((*owner.connect_options()).clone().username("a21_lifecycle_worker").password("fixture-lifecycle-worker")).await.unwrap();
    let (_,manifest,hash)=projected_manifest();
    let make=|id:&str,op:RuntimeOperation,generation:u64,rev:u64| {
        let mut req=RuntimeRequest{schema_version:AUTHORITY_VERSION,request_id:id.into(),session_id:"a21-lifecycle-session".into(),
            binding:RuntimeBinding{operation:op,stage:Stage::Effect,service:op.service().unwrap().into(),
                purpose:"projection-retirement".into(),recipient:"projection-store".into(),provider:"local-only".into(),destination:"isolated-storage".into(),model:None},
            resources:vec![RuntimeResource{resource:ResourceBinding{resource_id:PROJECTED_ID.into(),profile_id:"fixture.private".into(),revision_sha256:hash.clone()},generation}],
            release_id:"fixture-release".into(),manifest_sha256:manifest.clone(),payload_sha256:String::new(),human_actor_sha256:None};
        let payload=json!({"operation":op,"release_id":req.release_id,"resource_id":PROJECTED_ID,"revision":rev,"content_sha256":hash,
            "manifest_sha256":manifest,"generation":generation,"session_id":req.session_id,"request_id":req.request_id});
        req.payload_sha256=hex::encode(Sha256::digest(serde_json::to_vec(&payload).unwrap()));req
    };
    let origin=format!("http://{}",f.addr);
    let authorize=|req:RuntimeRequest,token:&'static str| {
        let origin=origin.clone();
        tokio::task::spawn_blocking(move || ResourceAuthorityClient::new(&origin,token.into()).unwrap()
            .authorize_runtime(req,&RequestDeadline::after(Duration::from_secs(4))))
    };
    let mut read=projected_request("a21-retained-read");
    for (stage,seq) in [(dl_access_gate::resource::Stage::Prefilter,71),(dl_access_gate::resource::Stage::Materialize,72)] {
        read.stage=stage;
        let proof=challenge(&f,read.clone(),seq,"102");
        assert_eq!(resource_post(&f,dl_access_gate::resource::DELEGATED_AUTHORIZE_PATH,DELEGATED_TEST_TOKEN,&proof).await.status(),200);
    }
    let stale=authorize(make("stale-withdraw",RuntimeOperation::Withdraw,0,1),LIFECYCLE_TEST_TOKEN).await.unwrap().unwrap();
    let bad=authorize(make("wrong-revision",RuntimeOperation::Withdraw,0,2),LIFECYCLE_TEST_TOKEN).await.unwrap().unwrap();
    assert!(retire_authorized(&worker,&bad,2).await.is_err());
    assert!(retire_authorized(&worker,&stale,2).await.is_err());
    let invalid=authorize(make("invalidate",RuntimeOperation::Invalidate,0,1),LIFECYCLE_TEST_TOKEN).await.unwrap().unwrap();
    assert_eq!(retire_authorized(&worker,&invalid,1).await.unwrap(),2);
    assert!(retire_authorized(&worker,&stale,1).await.is_err());
    read.stage=dl_access_gate::resource::Stage::Deliver;
    let proof=challenge(&f,read,73,"102");
    assert_eq!(resource_post(&f,dl_access_gate::resource::DELEGATED_DELIVER_PATH,DELEGATED_TEST_TOKEN,&proof).await.status(),403);
    let current=authorize(make("withdraw",RuntimeOperation::Withdraw,1,1),LIFECYCLE_TEST_TOKEN).await.unwrap().unwrap();
    assert_eq!(retire_authorized(&worker,&current,1).await.unwrap(),3);
    assert!(retire_authorized(&worker,&current,1).await.is_err());
    assert!(authorize(make("restore-terminal",RuntimeOperation::Restore,2,1),RESTORE_TEST_TOKEN).await.unwrap().is_err());
    assert!(authorize(make("delete-terminal",RuntimeOperation::Delete,2,1),LIFECYCLE_TEST_TOKEN).await.unwrap().is_err());
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM brain_knowledge.protected_documents),(SELECT count(*) FROM brain_knowledge.tombstones),(SELECT count(*) FROM brain_authority.projection_retirement),(SELECT generation FROM brain_authority.resource_lifecycle WHERE resource_id='deadlock.synthetic.guide' AND terminal)").fetch_one(owner).await.unwrap();
    assert_eq!(counts,(0,1,2,2));
    assert!(f.sent.lock().unwrap().is_empty());
    assert!(sqlx::query("DELETE FROM brain_knowledge.registry").execute(&worker).await.is_err());
    assert!(sqlx::query("SELECT brain_authority.issue_permit('x','x','x','x','x','x',0)").execute(&worker).await.is_err());
    worker.close().await;
}

#[tokio::test]
async fn a21_runtime_actual_projection_delete() {
    use a21_brain_contracts::{resource_authority::*, RequestDeadline};
    use a21_brain_policy::resource_authority::ResourceAuthorityClient;
    use a21_brain_job::knowledge_ingest::pg_projection::{install_retirement_fixture,retire_authorized};
    use sha2::{Digest,Sha256};
    let policy=projected_policy()
        .replace("{kind=\"role\",id=\"6\"}]", "{kind=\"role\",id=\"6\"},{kind=\"service\",id=\"company-brain-lifecycle\"},{kind=\"service\",id=\"company-brain-restore\"}]")
        .replace("projected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]",
            "projected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]\nruntime_bindings = [{operation=\"invalidate\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"withdraw\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"delete\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"restore\",stage=\"effect\",service=\"company-brain-restore\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"}]")
        .replace("\"synthetic-read\"]","\"synthetic-read\",\"projection-retirement\"]");
    let f=fixture_inner(Some(&policy),true,options(CACHE_MS,DECISION_MS),true,false).await;
    let owner=f.db.pool();
    install_retirement_fixture(owner).await.unwrap();
    sqlx::raw_sql("CREATE ROLE a21_lifecycle_worker LOGIN PASSWORD 'fixture-lifecycle-worker';
        GRANT USAGE ON SCHEMA brain_authority TO a21_lifecycle_worker;
        GRANT EXECUTE ON FUNCTION brain_authority.apply_projection_retirement(text,text,text,text,text) TO a21_lifecycle_worker;")
        .execute(owner).await.unwrap();
    let worker=sqlx::postgres::PgPoolOptions::new().max_connections(2)
        .connect_with((*owner.connect_options()).clone().username("a21_lifecycle_worker").password("fixture-lifecycle-worker")).await.unwrap();
    let (_,manifest,hash)=projected_manifest();
    let make=|id:&str,op:RuntimeOperation,generation:u64,rev:u64| {
        let mut req=RuntimeRequest{schema_version:AUTHORITY_VERSION,request_id:id.into(),session_id:"a21-lifecycle-session".into(),
            binding:RuntimeBinding{operation:op,stage:Stage::Effect,service:op.service().unwrap().into(),
                purpose:"projection-retirement".into(),recipient:"projection-store".into(),provider:"local-only".into(),destination:"isolated-storage".into(),model:None},
            resources:vec![RuntimeResource{resource:ResourceBinding{resource_id:PROJECTED_ID.into(),profile_id:"fixture.private".into(),revision_sha256:hash.clone()},generation}],
            release_id:"fixture-release".into(),manifest_sha256:manifest.clone(),payload_sha256:String::new(),human_actor_sha256:None};
        let payload=json!({"operation":op,"release_id":req.release_id,"resource_id":PROJECTED_ID,"revision":rev,"content_sha256":hash,
            "manifest_sha256":manifest,"generation":generation,"session_id":req.session_id,"request_id":req.request_id});
        req.payload_sha256=hex::encode(Sha256::digest(serde_json::to_vec(&payload).unwrap()));req
    };
    let origin=format!("http://{}",f.addr);
    let authorize=|req:RuntimeRequest,token:&'static str| {
        let origin=origin.clone();
        tokio::task::spawn_blocking(move || ResourceAuthorityClient::new(&origin,token.into()).unwrap()
            .authorize_runtime(req,&RequestDeadline::after(Duration::from_secs(4))))
    };
    let current=authorize(make("positive-delete",RuntimeOperation::Delete,0,1),LIFECYCLE_TEST_TOKEN).await.unwrap().unwrap();
    assert_eq!(retire_authorized(&worker,&current,1).await.unwrap(),2);
    assert!(retire_authorized(&worker,&current,1).await.is_err());
    assert!(authorize(make("restore-after-delete",RuntimeOperation::Restore,1,1),RESTORE_TEST_TOKEN).await.unwrap().is_err());
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM brain_knowledge.protected_documents),(SELECT count(*) FROM brain_knowledge.tombstones),(SELECT count(*) FROM brain_authority.projection_retirement WHERE operation='delete'),(SELECT generation FROM brain_authority.resource_lifecycle WHERE resource_id='deadlock.synthetic.guide' AND terminal)").fetch_one(owner).await.unwrap();
    assert_eq!(counts,(0,1,1,1));
    assert!(sqlx::query("DELETE FROM brain_knowledge.registry").execute(&worker).await.is_err());
    assert!(f.sent.lock().unwrap().is_empty());
    worker.close().await;
}

fn projected_request(id: &str) -> dl_access_gate::resource::ResourceRequest {
    use dl_access_gate::resource::*;
    let (_, manifest, hash) = projected_manifest();
    let mut r = resource_request(id);
    r.resources[0].resource_id = PROJECTED_ID.into();
    r.resources[0].revision_sha256 = hash;
    r.manifest_sha256 = manifest;
    r.operation = Operation::Read;
    r.stage = Stage::Prefilter;
    r.session_id = "discord.202".into();
    r.purpose = "synthetic-read".into();
    r.destination = PROJECTED_READ_DESTINATION.into();
    r.guild_id = Some("1".into());
    r.delegated_user_id = Some("102".into());
    r.recipient_id = Some("102".into());
    r
}

fn resource_policy() -> String {
    format!(
        r#"{POLICY}

[strict_import]
enabled = true
shadow = false
allow_activation = true
release_id = "fixture-release"
manifest_sha256 = "{}"

[strict_import.profiles."fixture.base"]
enabled = true
allow = [{{kind = "service", id = "company-brain-ingest"}}]
operations = ["import"]
purposes = ["company-brain-ingest"]
destinations = ["isolated-storage"]
providers = ["local-only"]

[strict_import.profiles."fixture.private"]
enabled = true
parents = ["fixture.base"]
allow = [{{kind = "service", id = "company-brain-ingest"}}]
operations = ["import"]
purposes = ["company-brain-ingest"]
destinations = ["isolated-storage"]
providers = ["local-only"]

[strict_import.resources."fixture.a"]
profile_id = "fixture.private"
revision_sha256 = "{}"
"#,
        "b".repeat(64),
        "a".repeat(64)
    )
}

fn native_policy() -> String {
    resource_policy()
        .replace("fixture.a", "deadlock.synthetic.source")
        .replace("allow = [{kind = \"service\", id = \"company-brain-ingest\"}]", "allow = [{kind = \"service\", id = \"company-brain-ingest\"}, {kind = \"service\", id = \"company-brain-native\"}]")
        .replace("operations = [\"import\"]", "operations = [\"import\"]\nruntime_bindings = [{operation=\"native_source\",stage=\"prefilter\",service=\"company-brain-native\",purpose=\"native-test\",recipient=\"native-worker\",provider=\"local-only\",destination=\"native-test\"},{operation=\"snapshot\",stage=\"pre_store\",service=\"company-brain-native\",purpose=\"native-test\",recipient=\"native-worker\",provider=\"local-only\",destination=\"native-test\"}]")
        .replace("purposes = [\"company-brain-ingest\"]", "purposes = [\"company-brain-ingest\",\"native-test\"]")
        .replace("destinations = [\"isolated-storage\"]", "destinations = [\"isolated-storage\",\"native-test\"]")
}

#[path = "../../../../dl-brain-feeder/src/writer_fence.rs"]
mod a21_legacy_writer_fence;

#[tokio::test]
async fn a21_legacy_writer_uses_shared_generation_fence() {
    use a21_brain_job::native_second_brain::regular::authority::install_review_schema;
    use a21_legacy_writer_fence::LegacyFence;
    assert_eq!(std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),Ok("throwaway-only"));
    let db=dl_central_db::testing::test_pool().await.unwrap();
    let owner=db.pool();
    install_review_schema(owner).await.unwrap();
    sqlx::raw_sql("CREATE ROLE a21_legacy_worker LOGIN PASSWORD 'fixture-legacy-worker';
        GRANT USAGE ON SCHEMA brain_feeder_native TO a21_legacy_worker;
        GRANT SELECT ON brain_feeder_native.publisher_control TO a21_legacy_worker;")
        .execute(owner).await.unwrap();
    let worker=sqlx::postgres::PgPoolOptions::new().max_connections(2)
        .connect_with((*owner.connect_options()).clone().username("a21_legacy_worker").password("fixture-legacy-worker")).await.unwrap();
    assert!(LegacyFence::enter(owner).await.is_err());
    let mut guard=LegacyFence::enter(&worker).await.unwrap();
    guard.verify().await.unwrap();
    assert!(sqlx::query("UPDATE brain_feeder_native.publisher_control SET writer='native',generation=3 WHERE singleton").execute(&worker).await.is_err());
    let other=owner.clone();
    let switch=tokio::spawn(async move {
        sqlx::query("UPDATE brain_feeder_native.publisher_control SET writer='native',generation=3 WHERE singleton")
            .execute(&other).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!switch.is_finished(),"owner cutover must wait for the actual legacy lease");
    guard.verify().await.unwrap();
    guard.finish().await.unwrap();
    switch.await.unwrap();
    assert!(LegacyFence::enter(&worker).await.is_err());
    sqlx::query("UPDATE brain_feeder_native.publisher_control SET writer='legacy',generation=4 WHERE singleton").execute(owner).await.unwrap();
    let mut fresh=LegacyFence::enter(&worker).await.unwrap();
    fresh.verify().await.unwrap();
    fresh.finish().await.unwrap();
    let events:i64=sqlx::query_scalar("SELECT count(*) FROM brain_feeder_native.writer_events").fetch_one(owner).await.unwrap();
    assert_eq!(events,2);
    worker.close().await;
}

#[tokio::test]
async fn a21_native_source_actual_ledger_transaction() {
    use a21_brain_contracts::resource_authority::{ResourceBinding, RuntimeResource};
    use a21_brain_job::native_second_brain::regular::authority::{
        install_review_schema, patch_count_revision, run_patch_count_cycle, PatchCountPlan,
    };
    use sqlx::postgres::{PgConnectOptions,PgPoolOptions};
    assert_eq!(std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),Ok("throwaway-only"));
    let url=std::env::var("CENTRAL_TEST_DSN").or_else(|_|std::env::var("DATABASE_URL")).unwrap();
    let opts:PgConnectOptions=url.parse().unwrap();
    assert_eq!(opts.get_database(),Some("dlcentral_test_a21_native"));
    let start=0;
    let end=604800;
    let revision=patch_count_revision(start,end,2).unwrap();
    let policy=native_policy().replace("deadlock.synthetic.source","deadlock.synthetic.patch-count")
        .replace(&"a".repeat(64),&revision)
        .replace("{operation=\"snapshot\",stage=\"pre_store\"",
            "{operation=\"native_source\",stage=\"materialize\",service=\"company-brain-native\",purpose=\"native-test\",recipient=\"native-worker\",provider=\"local-only\",destination=\"native-test\"},{operation=\"snapshot\",stage=\"pre_store\"");
    let f=fixture(Some(&policy),true,CACHE_MS).await;
    let owner=f.db.pool();
    install_review_schema(owner).await.unwrap();
    sqlx::raw_sql("INSERT INTO brain.patch_events(legacy_patch_snapshot_id,patch_external_id,source_kind,posted_at,line_index,entity_type,change_type,raw_line,normalized_line,confidence,event_hash,created_at)
        SELECT 1,'fixture','fixture',to_timestamp(t),t,'fixture','fixture','restricted-fixture-canary','restricted-fixture-canary',1,t::text,now()
        FROM unnest(ARRAY[0,1,604800]) t;
        CREATE ROLE brain_native_worker LOGIN PASSWORD 'fixture-native-worker';
        GRANT USAGE ON SCHEMA brain,brain_feeder_native,brain_authority TO brain_native_worker;
        GRANT EXECUTE ON FUNCTION brain_feeder_native.read_authorized_aggregates(text,text,text,text,bigint,bigint,boolean) TO brain_native_worker;
        GRANT SELECT ON brain_feeder_native.publisher_control TO brain_native_worker;
        GRANT SELECT,INSERT ON brain_feeder_native.digest_runs,brain_feeder_native.digest_attempts,brain_feeder_native.publish_intents,brain_feeder_native.plan_runs,brain_feeder_native.model_errors,brain_feeder_native.source_receipts TO brain_native_worker;
        GRANT USAGE ON ALL SEQUENCES IN SCHEMA brain_feeder_native TO brain_native_worker;
        GRANT EXECUTE ON FUNCTION brain_authority.consume_runtime(text,text,text,text),brain_authority.runtime_bound(text,text) TO brain_native_worker;
        UPDATE brain_feeder_native.publisher_control SET writer='native',generation=3 WHERE singleton;")
        .execute(owner).await.unwrap();
    let db:String=sqlx::query_scalar("SELECT current_database()").fetch_one(owner).await.unwrap();
    let worker=PgPoolOptions::new().max_connections(2).connect_with(opts.database(&db).username("brain_native_worker").password("fixture-native-worker")).await.unwrap();
    let plan=PatchCountPlan { request_id:"native-actual-1".into(),session_id:"native-actual-session".into(),release_id:"fixture-release".into(),manifest_sha256:"b".repeat(64),
        resource:RuntimeResource {resource:ResourceBinding{resource_id:"deadlock.synthetic.patch-count".into(),profile_id:"fixture.private".into(),revision_sha256:revision},generation:0}};
    let origin=format!("http://{}",f.addr);
    let first=run_patch_count_cycle(&worker,start,end,&origin,NATIVE_TEST_TOKEN,plan.clone()).await.unwrap();
    assert_eq!((first.input_count,first.output_count,first.partial),(2,1,true));
    let raw:String=sqlx::query_scalar("SELECT canonical_snapshot::text FROM brain_feeder_native.digest_runs WHERE id=$1").bind(first.id).fetch_one(owner).await.unwrap();
    assert!(!raw.contains("restricted-fixture-canary"));
    assert!(run_patch_count_cycle(&worker,start,end,&origin,NATIVE_TEST_TOKEN,plan.clone()).await.is_err());
    let mut next=plan.clone();next.request_id="native-actual-2".into();
    let replay=run_patch_count_cycle(&worker,start,end,&origin,NATIVE_TEST_TOKEN,next).await.unwrap();
    assert_eq!((first.id,&first.digest),(replay.id,&replay.digest));
    assert_ne!(first.attempt,replay.attempt);
    // Same registered revision no longer matches the materialized aggregate.
    sqlx::query("UPDATE brain.patch_events SET posted_at=to_timestamp(2) WHERE line_index=604800").execute(owner).await.unwrap();
    let mut bad=plan.clone();bad.request_id="native-actual-changed".into();
    assert!(run_patch_count_cycle(&worker,start,end,&origin,NATIVE_TEST_TOKEN,bad).await.is_err());
    let mut bad=plan.clone();bad.request_id="native-actual-generation".into();bad.resource.generation=1;
    assert!(run_patch_count_cycle(&worker,start,end,&origin,NATIVE_TEST_TOKEN,bad).await.is_err());
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM brain_feeder_native.digest_runs),(SELECT count(*) FROM brain_feeder_native.digest_attempts),(SELECT count(*) FROM brain_feeder_native.source_receipts),(SELECT count(*) FROM brain_authority.permit WHERE runtime_consumed_xid IS NOT NULL)").fetch_one(owner).await.unwrap();
    assert_eq!(counts,(1,2,2,6));
    let errors:i64=sqlx::query_scalar("SELECT count(*) FROM brain_feeder_native.model_errors WHERE reason='egress_denied'").fetch_one(owner).await.unwrap();
    assert_eq!(errors,2);
    assert!(f.sent.lock().unwrap().is_empty());
    assert!(sqlx::query("SELECT raw_line FROM brain.patch_events").fetch_one(&worker).await.is_err());
    assert!(sqlx::query("SELECT posted_at FROM brain.patch_events").fetch_one(&worker).await.is_err());
    assert!(sqlx::query("SELECT * FROM brain_feeder_native.read_authorized_aggregates(\'x\',\'{}\',\'x\',\'{}\',0,604800,false)").fetch_all(&worker).await.is_err());
    assert!(sqlx::query("SELECT brain_authority.runtime_resources_current('{}'::jsonb)").fetch_one(&worker).await.is_err());
    worker.close().await;
}

fn native_request(id: &str) -> dl_access_gate::resource::RuntimeRequest {
    use dl_access_gate::resource::*;
    RuntimeRequest {
        schema_version: AUTHORITY_VERSION,
        request_id: id.into(),
        session_id: "native-session".into(),
        binding: RuntimeBinding {
            operation: RuntimeOperation::NativeSource,
            stage: Stage::Prefilter,
            service: NATIVE_SERVICE.into(),
            purpose: "native-test".into(),
            recipient: "native-worker".into(),
            provider: "local-only".into(),
            destination: "native-test".into(),
            model: None,
        },
        resources: vec![RuntimeResource {
            resource: ResourceBinding {
                resource_id: "deadlock.synthetic.source".into(),
                profile_id: "fixture.private".into(),
                revision_sha256: "a".repeat(64),
            },
            generation: 0,
        }],
        release_id: "fixture-release".into(),
        manifest_sha256: "b".repeat(64),
        payload_sha256: "c".repeat(64),
        human_actor_sha256: None,
    }
}

fn provider_policy() -> String {
    let primary = r#"{operation="provider_egress",stage="provider_egress",service="company-brain-provider-egress",purpose="aggregate-review",recipient="local-primary",provider="fixture-primary",destination="provider-test",model="fixture-model"}"#;
    let fallback = r#"{operation="provider_egress",stage="provider_egress",service="company-brain-provider-egress",purpose="aggregate-review",recipient="local-fallback",provider="fixture-fallback",destination="provider-test",model="fixture-alternate"}"#;
    let mut policy = resource_policy()
        .replace("allow = [{kind = \"service\", id = \"company-brain-ingest\"}]", "allow = [{kind = \"service\", id = \"company-brain-ingest\"},{kind=\"service\",id=\"company-brain-provider-egress\"}]")
        .replace("operations = [\"import\"]", &format!("operations = [\"import\"]\nruntime_bindings = [{primary},{fallback}]"))
        .replace("purposes = [\"company-brain-ingest\"]", "purposes = [\"company-brain-ingest\",\"aggregate-review\"]")
        .replace("destinations = [\"isolated-storage\"]", "destinations = [\"isolated-storage\",\"provider-test\"]")
        .replace("providers = [\"local-only\"]", "providers = [\"local-only\",\"fixture-primary\",\"fixture-fallback\"]")
        .replace("[strict_import.profiles.\"fixture.base\"]", &format!("provider_routes = [{{binding={primary},endpoint=\"http://127.0.0.1:1/provider/primary\"}},{{binding={fallback},endpoint=\"http://127.0.0.1:1/provider/fallback\"}}]\n\n[strict_import.profiles.\"fixture.base\"]"));
    policy.push_str("\nprovider_aggregate = {classification=\"internal_aggregate\",cohort=40,metric=\"quality_count\",value=17}\n");
    for (id, class, cohort, value) in [
        ("fixture.b", "public", 40, 17),
        ("fixture.small", "public", 20, 17),
        ("fixture.secret", "confidential", 40, 17),
        ("fixture.private", "restricted", 40, 17),
    ] {
        policy.push_str(&format!("\n[strict_import.resources.\"{id}\"]\nprofile_id=\"fixture.private\"\nrevision_sha256=\"{}\"\nprovider_aggregate={{classification=\"{class}\",cohort={cohort},metric=\"quality_count\",value={value}}}\n", "a".repeat(64)));
    }
    policy
}

fn provider_request(id: &str, resource_id: &str) -> dl_access_gate::resource::ProviderDispatch {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    let mut request = native_request(id);
    request.resources[0].resource.resource_id = resource_id.into();
    request.binding = RuntimeBinding {
        operation: RuntimeOperation::ProviderEgress,
        stage: Stage::ProviderEgress,
        service: PROVIDER_SERVICE.into(),
        purpose: "aggregate-review".into(),
        recipient: "local-primary".into(),
        provider: "fixture-primary".into(),
        destination: "provider-test".into(),
        model: Some("fixture-model".into()),
    };
    let metrics = vec![ProviderMetric {
        metric: ProviderMetricKind::QualityCount,
        value: 17,
    }];
    request.payload_sha256 = hex::encode(Sha256::digest(serde_json::to_vec(&metrics).unwrap()));
    ProviderDispatch { request, metrics }
}

async fn provider_post(
    fixture: &Fixture,
    d: &dl_access_gate::resource::ProviderDispatch,
) -> reqwest::Response {
    resource_post(
        fixture,
        dl_access_gate::resource::PROVIDER_DISPATCH_PATH,
        PROVIDER_TEST_TOKEN,
        d,
    )
    .await
}

#[tokio::test]
async fn provider_egress_exact_dto_and_durable_effect() {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    use std::sync::atomic::Ordering;
    let fixture = fixture(Some(&provider_policy()), true, CACHE_MS).await;
    let req = provider_request("provider-first", "fixture.a");
    assert_eq!(
        resource_post(&fixture, PROVIDER_DISPATCH_PATH, NATIVE_TEST_TOKEN, &req)
            .await
            .status(),
        401
    );
    assert_eq!(
        resource_post(
            &fixture,
            RUNTIME_AUTHORIZE_PATH,
            PROVIDER_TEST_TOKEN,
            &req.request
        )
        .await
        .status(),
        403
    );
    for key in [
        "purpose",
        "recipient",
        "provider",
        "model",
        "destination",
        "revision",
        "manifest",
        "profile",
        "generation",
        "payload",
    ] {
        let mut bad = req.clone();
        match key {
            "purpose" => bad.request.binding.purpose = "other".into(),
            "recipient" => bad.request.binding.recipient = "other".into(),
            "provider" => bad.request.binding.provider = "other".into(),
            "model" => bad.request.binding.model = Some("other".into()),
            "destination" => bad.request.binding.destination = "other".into(),
            "revision" => bad.request.resources[0].resource.revision_sha256 = "e".repeat(64),
            "manifest" => bad.request.manifest_sha256 = "e".repeat(64),
            "profile" => bad.request.resources[0].resource.profile_id = "fixture.base".into(),
            "generation" => bad.request.resources[0].generation = 1,
            "payload" => bad.request.payload_sha256 = "e".repeat(64),
            _ => unreachable!(),
        }
        let response = provider_post(&fixture, &bad).await;
        assert_eq!(response.status(), 200, "{key}");
        let state = response.json::<ProviderReceipt>().await.unwrap().state;
        if key == "generation" {
            assert_eq!(state, ProviderEffectState::Unknown);
        } else {
            assert_eq!(state, ProviderEffectState::Denied, "{key}");
        }
    }
    let mut changed = req.clone();
    changed.metrics[0].value = 18;
    changed.request.payload_sha256 = hex::encode(Sha256::digest(changed.payload().unwrap()));
    let denied: ProviderReceipt = provider_post(&fixture, &changed)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(denied.state, ProviderEffectState::Denied);
    assert_eq!(denied.response_sha256, None);
    for resource in ["fixture.small", "fixture.secret", "fixture.private"] {
        let denied: ProviderReceipt =
            provider_post(&fixture, &provider_request("provider-denied", resource))
                .await
                .json()
                .await
                .unwrap();
        assert_eq!(denied.state, ProviderEffectState::Denied, "{resource}");
    }
    let mut injected = serde_json::to_value(&req).unwrap();
    injected["metrics"][0]["raw_comment"] = json!("DENIED_METADATA_CANARY");
    assert_eq!(
        resource_post(
            &fixture,
            PROVIDER_DISPATCH_PATH,
            PROVIDER_TEST_TOKEN,
            &injected
        )
        .await
        .status(),
        403
    );
    assert!(fixture.sent.lock().unwrap().is_empty());
    let result = provider_post(&fixture, &req).await;
    assert_eq!(result.status(), 200);
    let receipt: ProviderReceipt = result.json().await.unwrap();
    assert_eq!(receipt.state, ProviderEffectState::Accepted);
    let query = ProviderReceiptQuery {
        request_id: req.request.request_id.clone(),
        request_sha256: hex::encode(Sha256::digest(serde_json::to_vec(&req.request).unwrap())),
    };
    assert!(receipt.matches(&query));
    assert_eq!(
        *fixture.sent.lock().unwrap(),
        vec![json!({"route":"/provider/primary","body":[{"metric":"quality_count","value":17}]})]
    );
    let replay: ProviderReceipt = provider_post(&fixture, &req).await.json().await.unwrap();
    assert_eq!(replay, receipt);
    let mut duplicate = req.clone();
    duplicate.request.request_id = "provider-duplicate".into();
    duplicate.request.session_id = "different-session".into();
    let replay: ProviderReceipt = provider_post(&fixture, &duplicate)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(replay.state, ProviderEffectState::Unknown);
    let mut fallback = duplicate;
    fallback.request.binding.provider = "fixture-fallback".into();
    fallback.request.binding.recipient = "local-fallback".into();
    fallback.request.binding.model = Some("fixture-alternate".into());
    let replay: ProviderReceipt = provider_post(&fixture, &fallback)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(replay.state, ProviderEffectState::Unknown);
    let recovered: ProviderReceipt =
        resource_post(&fixture, PROVIDER_RECEIPT_PATH, PROVIDER_TEST_TOKEN, &query)
            .await
            .json()
            .await
            .unwrap();
    assert_eq!(recovered, receipt);
    fixture.lose_send_ack.store(true, Ordering::SeqCst);
    let unknown = provider_request("provider-unknown", "fixture.b");
    let result: ProviderReceipt = provider_post(&fixture, &unknown)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(result.state, ProviderEffectState::Unknown);
    let replay: ProviderReceipt = provider_post(&fixture, &unknown)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(replay.state, ProviderEffectState::Unknown);
    let mut alternative = unknown.clone();
    alternative.request.request_id = "provider-fallback".into();
    alternative.request.binding = fallback.request.binding;
    let replay: ProviderReceipt = provider_post(&fixture, &alternative)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(replay.state, ProviderEffectState::Unknown);
    assert_eq!(fixture.sent.lock().unwrap().len(), 2);
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM brain_authority.provider_attempt ORDER BY request_id",
    )
    .fetch_all(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(states, vec!["accepted", "unknown"]);
}

#[tokio::test]
async fn provider_egress_real_tcp_loss_is_not_replayed() {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/provider/primary", listener.local_addr().unwrap());
    let policy = provider_policy().replace("http://127.0.0.1:1/provider/primary", &endpoint);
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let request = provider_request("provider-tcp-loss", "fixture.a");
    let expected = request.payload().unwrap();
    let receiver = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        loop {
            let mut chunk = [0u8; 1024];
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0);
            received.extend_from_slice(&chunk[..n]);
            assert!(received.len() < 8192);
            if let Some(header_end) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                if received.len() >= header_end + 4 + expected.len() {
                    assert_eq!(&received[header_end + 4..], expected.as_slice());
                    let headers = std::str::from_utf8(&received[..header_end])
                        .unwrap()
                        .to_lowercase();
                    assert!(!headers.contains("authorization:"));
                    assert!(!headers.contains("fixture.a"));
                    break;
                }
            }
        }
        // A real TCP peer closes after receiving the complete payload, without
        // acknowledging it. No synthetic HTTP failure code or fake timeout.
        drop(stream);
        listener
    });
    let response: ProviderReceipt = provider_post(&fixture, &request)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(response.state, ProviderEffectState::Unknown);
    let listener = tokio::time::timeout(Duration::from_secs(5), receiver)
        .await
        .unwrap()
        .unwrap();
    let query = ProviderReceiptQuery {
        request_id: request.request.request_id.clone(),
        request_sha256: hex::encode(Sha256::digest(
            serde_json::to_vec(&request.request).unwrap(),
        )),
    };
    let recovery: ProviderReceipt =
        resource_post(&fixture, PROVIDER_RECEIPT_PATH, PROVIDER_TEST_TOKEN, &query)
            .await
            .json()
            .await
            .unwrap();
    assert_eq!(response, recovery);
    let replay: ProviderReceipt = provider_post(&fixture, &request)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(replay, recovery);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_err()
    );
    let state: String = sqlx::query_scalar(
        "SELECT state FROM brain_authority.provider_attempt WHERE request_id='provider-tcp-loss'",
    )
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(state, "unknown");
}

#[tokio::test]
async fn provider_egress_rechecks_generation_after_durable_claim() {
    use dl_access_gate::resource::*;
    let fixture = fixture(Some(&provider_policy()), true, CACHE_MS).await;
    // Deterministic isolated injection between claim and final dispatch:
    // retire the resource inside the claim commit, so the old wire cannot pass
    // the final authority check. No actual provider send is allowed.
    sqlx::raw_sql(r#"
        CREATE FUNCTION brain_authority.test_retire_before_dispatch() RETURNS trigger
        LANGUAGE plpgsql AS $$
        BEGIN
            INSERT INTO brain_authority.resource_lifecycle(resource_id,generation,terminal,decision_id)
            VALUES('fixture.a',1,true,NEW.decision_id);
            RETURN NEW;
        END; $$;
        CREATE TRIGGER test_retire_before_dispatch AFTER INSERT ON brain_authority.provider_attempt
        FOR EACH ROW EXECUTE FUNCTION brain_authority.test_retire_before_dispatch();
    "#).execute(fixture.db.pool()).await.unwrap();
    let req = provider_request("provider-retired", "fixture.a");
    let response: ProviderReceipt = provider_post(&fixture, &req).await.json().await.unwrap();
    assert_eq!(response.state, ProviderEffectState::Unknown);
    assert!(fixture.sent.lock().unwrap().is_empty());
    let state: String = sqlx::query_scalar(
        "SELECT state FROM brain_authority.provider_attempt WHERE request_id='provider-retired'",
    )
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(state, "attempted");
    let replay: ProviderReceipt = provider_post(&fixture, &req).await.json().await.unwrap();
    assert_eq!(replay.state, ProviderEffectState::Unknown);
    assert!(fixture.sent.lock().unwrap().is_empty());
}

fn human_runtime_policy() -> String {
    native_policy()
        .replace("{kind = \"service\", id = \"company-brain-native\"}", "{kind = \"service\", id = \"company-brain-native\"},{kind=\"user\",id=\"102\"}")
        .replace("runtime_bindings = [", "runtime_bindings = [{operation=\"dashboard\",stage=\"prefilter\",service=\"company-brain-dashboard-human\",purpose=\"native-test\",recipient=\"human-actor\",provider=\"local-only\",destination=\"native-test\"},{operation=\"operator\",stage=\"deliver\",service=\"company-brain-operator-human\",purpose=\"native-test\",recipient=\"human-actor\",provider=\"local-only\",destination=\"native-test\"},{operation=\"review\",stage=\"effect\",service=\"company-brain-review-human\",purpose=\"native-test\",recipient=\"human-actor\",provider=\"local-only\",destination=\"native-test\"},")
}

fn human_runtime_proof(
    fixture: &Fixture,
    op: dl_access_gate::resource::RuntimeOperation,
    stage: dl_access_gate::resource::Stage,
    seq: u64,
    author: &str,
) -> dl_access_gate::resource::RuntimeHumanProof {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    let mut request = native_request(&format!("human-{seq}"));
    let actor = hex::encode(Sha256::digest("company-brain-human-v1:1:102:202"));
    request.session_id = format!("discord.{actor}");
    request.human_actor_sha256 = Some(actor);
    request.binding.operation = op;
    request.binding.stage = stage;
    request.binding.service = op.human_service().unwrap().into();
    request.binding.recipient = "human-actor".into();
    let now = chrono::Utc::now();
    let message_id = (((now.timestamp_millis() as u64 - 1420070400000) << 22) | seq).to_string();
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&request).unwrap()));
    fixture.messages.lock().unwrap().insert(format!("/channels/202/messages/{message_id}"), json!({
        "id":message_id,"channel_id":"202","author":{"id":author,"bot":false},
        "type":0,"timestamp":now.to_rfc3339(),"edited_timestamp":null,"content":format!("!brain-authorize {hash}")
    }));
    RuntimeHumanProof {
        request,
        guild_id: "1".into(),
        user_id: "102".into(),
        channel_id: "202".into(),
        message_id,
    }
}

#[tokio::test]
async fn runtime_authority_human_actor_challenge_and_legacy_issuer() {
    use dl_access_gate::resource::*;
    let fixture = fixture(Some(&human_runtime_policy()), true, CACHE_MS).await;
    let dashboard = "synthetic-dashboard-human-token-000";
    let op = "synthetic-operator-human-token-0000";
    let review = "synthetic-review-human-token-000000";
    for (seq, operation, stage, token) in [
        (1, RuntimeOperation::Dashboard, Stage::Prefilter, dashboard),
        (2, RuntimeOperation::Operator, Stage::Deliver, op),
        (3, RuntimeOperation::Review, Stage::Effect, review),
    ] {
        let proof = human_runtime_proof(&fixture, operation, stage, seq, "102");
        assert_eq!(
            resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, token, &proof.request)
                .await
                .status(),
            403
        );
        assert_eq!(
            resource_post(
                &fixture,
                HUMAN_RUNTIME_AUTHORIZE_PATH,
                NATIVE_TEST_TOKEN,
                &proof
            )
            .await
            .status(),
            401
        );
        let mut altered = proof.clone();
        altered.request.payload_sha256 = "d".repeat(64);
        assert_eq!(
            resource_post(&fixture, HUMAN_RUNTIME_AUTHORIZE_PATH, token, &altered)
                .await
                .status(),
            403
        );
        altered = proof.clone();
        altered.user_id = "110".into();
        assert_eq!(
            resource_post(&fixture, HUMAN_RUNTIME_AUTHORIZE_PATH, token, &altered)
                .await
                .status(),
            403
        );
        let response = resource_post(&fixture, HUMAN_RUNTIME_AUTHORIZE_PATH, token, &proof).await;
        assert_eq!(response.status(), 200);
        let d: RuntimeDecision = response.json().await.unwrap();
        assert!(d.matches_at(&proof.request, chrono::Utc::now().timestamp_millis() as u64));
        let wire = serde_json::to_string(&proof.request).unwrap();
        let mut tx = fixture.db.pool().begin().await.unwrap();
        let consumed: bool =
            sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
                .bind(&d.decision_id)
                .bind(&d.policy_epoch)
                .bind(&d.policy_digest)
                .bind(&wire)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert!(consumed);
        tx.commit().await.unwrap();
        assert_eq!(
            resource_post(&fixture, HUMAN_RUNTIME_AUTHORIZE_PATH, token, &proof)
                .await
                .status(),
            403
        );
        // Even a role retaining access to the seven-argument legacy function cannot mint a permit.
        let old: bool =
            sqlx::query_scalar("SELECT brain_authority.issue_permit($1,$2,$3,$4,$5,$6,$7)")
                .bind("a".repeat(32))
                .bind(&d.policy_epoch)
                .bind(&d.policy_digest)
                .bind("b".repeat(64))
                .bind(&proof.request.manifest_sha256)
                .bind(&proof.request.release_id)
                .bind(chrono::Utc::now().timestamp_millis() + 4000)
                .fetch_one(fixture.db.pool())
                .await
                .unwrap();
        assert!(!old);
    }
    let wrong_author =
        human_runtime_proof(&fixture, RuntimeOperation::Review, Stage::Effect, 4, "110");
    assert_eq!(
        resource_post(
            &fixture,
            HUMAN_RUNTIME_AUTHORIZE_PATH,
            review,
            &wrong_author
        )
        .await
        .status(),
        403
    );
    fixture
        .members
        .lock()
        .unwrap()
        .insert(102, json!({"user":{"id":"102"},"roles":["6"]}));
    let revoked = human_runtime_proof(&fixture, RuntimeOperation::Review, Stage::Effect, 5, "102");
    assert_eq!(
        resource_post(&fixture, HUMAN_RUNTIME_AUTHORIZE_PATH, review, &revoked)
            .await
            .status(),
        403
    );
}

#[tokio::test]
async fn runtime_authority_native_exact_fence() {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    let fixture = fixture(Some(&native_policy()), true, CACHE_MS).await;
    let req = native_request("native-first");
    for token in ["gate-token", RESOURCE_TEST_TOKEN, DELEGATED_TEST_TOKEN] {
        assert_eq!(
            resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, token, &req)
                .await
                .status(),
            401
        );
    }
    let mut bad = req.clone();
    bad.binding.stage = Stage::Materialize;
    assert_eq!(
        resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &bad)
            .await
            .status(),
        403
    );
    bad = req.clone();
    bad.binding.recipient = "other".into();
    assert_eq!(
        resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &bad)
            .await
            .status(),
        403
    );
    bad = req.clone();
    bad.resources[0].resource.revision_sha256 = "d".repeat(64);
    assert_eq!(
        resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &bad)
            .await
            .status(),
        403
    );
    bad = req.clone();
    bad.resources[0].generation = 1;
    assert_eq!(
        resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &bad)
            .await
            .status(),
        403
    );
    let response = resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &req).await;
    assert_eq!(response.status(), 200);
    let d: RuntimeDecision = response.json().await.unwrap();
    assert!(d.matches_at(&req, chrono::Utc::now().timestamp_millis() as u64));
    assert_eq!(
        resource_post(&fixture, RUNTIME_AUTHORIZE_PATH, NATIVE_TEST_TOKEN, &req)
            .await
            .status(),
        403
    );
    let pool = fixture.db.pool();
    let wire = serde_json::to_string(&req).unwrap();
    let hash = hex::encode(Sha256::digest(wire.as_bytes()));
    let mut tx = pool.begin().await.unwrap();
    let import: bool =
        sqlx::query_scalar("SELECT brain_authority.consume_permit($1,$2,$3,$4,$5,$6)")
            .bind(&d.decision_id)
            .bind(&d.policy_epoch)
            .bind(&d.policy_digest)
            .bind(hash)
            .bind(&req.manifest_sha256)
            .bind(&req.release_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(!import);
    let mut bad = req.clone();
    bad.payload_sha256 = "e".repeat(64);
    let denied: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&d.decision_id)
        .bind(&d.policy_epoch)
        .bind(&d.policy_digest)
        .bind(serde_json::to_string(&bad).unwrap())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!denied);
    let consumed: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&d.decision_id)
        .bind(&d.policy_epoch)
        .bind(&d.policy_digest)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(consumed);
    let bound: bool = sqlx::query_scalar("SELECT brain_authority.runtime_bound($1,$2)")
        .bind(&d.decision_id)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(bound);
    let import_bound: bool = sqlx::query_scalar("SELECT brain_authority.effect_bound($1,$2)")
        .bind(&req.release_id)
        .bind(&req.manifest_sha256)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!import_bound);
    tx.commit().await.unwrap();
    let bound: bool = sqlx::query_scalar("SELECT brain_authority.runtime_bound($1,$2)")
        .bind(&d.decision_id)
        .bind(&wire)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!bound);
    let mut snapshot = native_request("native-snapshot");
    snapshot.binding.operation = RuntimeOperation::Snapshot;
    snapshot.binding.stage = Stage::PreStore;
    assert_eq!(
        resource_post(
            &fixture,
            RUNTIME_AUTHORIZE_PATH,
            NATIVE_TEST_TOKEN,
            &snapshot
        )
        .await
        .status(),
        200
    );
    let mut withdrawal = native_request("native-withdrawal");
    withdrawal.binding.operation = RuntimeOperation::Withdraw;
    withdrawal.binding.stage = Stage::Effect;
    assert_eq!(
        resource_post(
            &fixture,
            RUNTIME_AUTHORIZE_PATH,
            NATIVE_TEST_TOKEN,
            &withdrawal
        )
        .await
        .status(),
        403
    );
}

#[tokio::test]
async fn runtime_authority_durable_lifecycle_primitive() {
    use dl_access_gate::resource::*;
    // Direct owner-only SQL test of the lifecycle primitive, NOT a positive withdrawal ingress.
    let fixture = fixture(Some(&native_policy()), true, CACHE_MS).await;
    let request = native_request("generation-before");
    let response = resource_post(
        &fixture,
        RUNTIME_AUTHORIZE_PATH,
        NATIVE_TEST_TOKEN,
        &request,
    )
    .await;
    assert_eq!(response.status(), 200);
    let old: RuntimeDecision = response.json().await.unwrap();
    let pool = fixture.db.pool();
    let mut invalidation = native_request("invalidate");
    invalidation.binding.operation = RuntimeOperation::Invalidate;
    invalidation.binding.service = "company-brain-lifecycle".into();
    invalidation.binding.stage = Stage::Effect;
    let wire = serde_json::to_string(&invalidation).unwrap();
    let id = "8".repeat(32);
    let issued: bool =
        sqlx::query_scalar("SELECT brain_authority.issue_runtime_permit($1,$2,$3,$4,$5)")
            .bind(&id)
            .bind(&old.policy_epoch)
            .bind(&old.policy_digest)
            .bind(&wire)
            .bind(chrono::Utc::now().timestamp_millis() + 4500)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(issued);
    let mut tx = pool.begin().await.unwrap();
    let consumed: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&id)
        .bind(&old.policy_epoch)
        .bind(&old.policy_digest)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(consumed);
    let retired: bool = sqlx::query_scalar("SELECT brain_authority.retire_runtime($1,$2)")
        .bind(&id)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(retired);
    tx.commit().await.unwrap();
    let stale: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&old.decision_id)
        .bind(&old.policy_epoch)
        .bind(&old.policy_digest)
        .bind(serde_json::to_string(&request).unwrap())
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!stale);
    let mut current = native_request("generation-after");
    current.resources[0].generation = 1;
    assert_eq!(
        resource_post(
            &fixture,
            RUNTIME_AUTHORIZE_PATH,
            NATIVE_TEST_TOKEN,
            &current
        )
        .await
        .status(),
        200
    );
    let mut withdrawal = current.clone();
    withdrawal.request_id = "withdraw".into();
    withdrawal.binding.operation = RuntimeOperation::Withdraw;
    withdrawal.binding.service = "company-brain-lifecycle".into();
    withdrawal.binding.stage = Stage::Effect;
    let wire = serde_json::to_string(&withdrawal).unwrap();
    let id = "9".repeat(32);
    let issued: bool =
        sqlx::query_scalar("SELECT brain_authority.issue_runtime_permit($1,$2,$3,$4,$5)")
            .bind(&id)
            .bind(&old.policy_epoch)
            .bind(&old.policy_digest)
            .bind(&wire)
            .bind(chrono::Utc::now().timestamp_millis() + 4500)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(issued);
    let mut tx = pool.begin().await.unwrap();
    let consumed: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&id)
        .bind(&old.policy_epoch)
        .bind(&old.policy_digest)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(consumed);
    let retired: bool = sqlx::query_scalar("SELECT brain_authority.retire_runtime($1,$2)")
        .bind(&id)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(retired);
    tx.commit().await.unwrap();
    current.request_id = "after-withdraw".into();
    current.resources[0].generation = 2;
    assert_eq!(
        resource_post(
            &fixture,
            RUNTIME_AUTHORIZE_PATH,
            NATIVE_TEST_TOKEN,
            &current
        )
        .await
        .status(),
        403
    );
}

fn runtime_services_policy(public: bool) -> String {
    let mut policy = native_policy().replace("deadlock.synthetic.source", "activity.weekly_pulse");
    let services = [
        "company-brain-operator",
        "company-brain-review",
        "company-brain-publisher",
        "company-brain-public-route",
        "company-brain-lifecycle",
        "company-brain-restore",
    ];
    let more_allow = services
        .iter()
        .map(|s| format!(", {{kind=\"service\",id=\"{s}\"}}"))
        .collect::<String>();
    policy = policy.replace(
        "{kind = \"service\", id = \"company-brain-native\"}]",
        &format!("{{kind = \"service\", id = \"company-brain-native\"}}{more_allow}]"),
    );
    let specs = [
        ("operator", "materialize", services[0]),
        ("review", "effect", services[1]),
        ("publisher", "effect", services[2]),
        ("public_publish", "effect", services[2]),
        ("public_route", "deliver", services[3]),
        ("invalidate", "effect", services[4]),
        ("withdraw", "effect", services[4]),
        ("delete", "effect", services[4]),
        ("restore", "effect", services[5]),
    ];
    let more_bindings = specs.iter().map(|(op,stage,service)| format!(",{{operation=\"{op}\",stage=\"{stage}\",service=\"{service}\",purpose=\"native-test\",recipient=\"native-worker\",provider=\"local-only\",destination=\"native-test\"}}")).collect::<String>();
    policy = policy.replace(
        "destination=\"native-test\"}]\npurposes",
        &format!("destination=\"native-test\"}}{more_bindings}]\npurposes"),
    );
    if public {
        policy.push_str("\nruntime_public = true\n");
    }
    policy
}

#[tokio::test]
async fn runtime_authority_fixed_service_scopes_and_retirement() {
    use dl_access_gate::resource::*;
    let fixture = fixture(Some(&runtime_services_policy(true)), true, CACHE_MS).await;
    let request = |id: &str, op: RuntimeOperation, stage: Stage, generation: u64| {
        let mut r = native_request(id);
        r.binding.operation = op;
        r.binding.stage = stage;
        r.binding.service = op.service().unwrap().into();
        r.resources[0].resource.resource_id = "activity.weekly_pulse".into();
        r.resources[0].generation = generation;
        r
    };
    let fixture_ref = &fixture;
    let authorize = |r: RuntimeRequest, token: &'static str| async move {
        resource_post(fixture_ref, RUNTIME_AUTHORIZE_PATH, token, &r).await
    };
    let native = request(
        "regular-source",
        RuntimeOperation::NativeSource,
        Stage::Prefilter,
        0,
    );
    let d: RuntimeDecision = authorize(native.clone(), NATIVE_TEST_TOKEN)
        .await
        .json()
        .await
        .unwrap();
    let ops = [
        (
            RuntimeOperation::Operator,
            Stage::Materialize,
            OPERATOR_TEST_TOKEN,
        ),
        (RuntimeOperation::Review, Stage::Effect, REVIEW_TEST_TOKEN),
        (
            RuntimeOperation::Publisher,
            Stage::Effect,
            PUBLISHER_TEST_TOKEN,
        ),
        (
            RuntimeOperation::PublicPublish,
            Stage::Effect,
            PUBLISHER_TEST_TOKEN,
        ),
        (
            RuntimeOperation::PublicRoute,
            Stage::Deliver,
            ROUTE_TEST_TOKEN,
        ),
        (RuntimeOperation::Restore, Stage::Effect, RESTORE_TEST_TOKEN),
        (
            RuntimeOperation::Delete,
            Stage::Effect,
            LIFECYCLE_TEST_TOKEN,
        ),
    ];
    for (i, (op, stage, token)) in ops.into_iter().enumerate() {
        let r = request(&format!("scope-{i}"), op, stage, 0);
        assert_eq!(authorize(r.clone(), NATIVE_TEST_TOKEN).await.status(), 401);
        let response = authorize(r.clone(), token).await;
        assert_eq!(response.status(), 200, "{op:?}");
        let decision: RuntimeDecision = response.json().await.unwrap();
        assert_eq!(decision.request, r);
    }
    let mut legacy = resource_request("legacy-before");
    legacy.resources[0].resource_id = "activity.weekly_pulse".into();
    assert_eq!(
        resource_post(
            &fixture,
            AUTHORIZE_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &legacy
        )
        .await
        .status(),
        200
    );
    let invalidation = request(
        "invalidate-real",
        RuntimeOperation::Invalidate,
        Stage::Effect,
        0,
    );
    let response = authorize(invalidation.clone(), LIFECYCLE_TEST_TOKEN).await;
    assert_eq!(response.status(), 200);
    let id: RuntimeDecision = response.json().await.unwrap();
    let pool = fixture.db.pool();
    let mut tx = pool.begin().await.unwrap();
    let wire = serde_json::to_string(&native).unwrap();
    let ok: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&d.decision_id)
        .bind(&d.policy_epoch)
        .bind(&d.policy_digest)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(ok);
    let invalidation_wire = serde_json::to_string(&invalidation).unwrap();
    let other = pool.clone();
    let concurrent = tokio::spawn(async move {
        let mut tx = other.begin().await.unwrap();
        let ok: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
            .bind(&id.decision_id)
            .bind(&id.policy_epoch)
            .bind(&id.policy_digest)
            .bind(&invalidation_wire)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert!(ok);
        let ok: bool = sqlx::query_scalar("SELECT brain_authority.retire_runtime($1,$2)")
            .bind(&id.decision_id)
            .bind(&invalidation_wire)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert!(ok);
        tx.commit().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !concurrent.is_finished(),
        "invalidation must wait for the live read transaction"
    );
    tx.commit().await.unwrap();
    concurrent.await.unwrap();
    legacy.request_id = "legacy-after".into();
    assert_eq!(
        resource_post(
            &fixture,
            AUTHORIZE_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &legacy
        )
        .await
        .status(),
        403
    );
    let stale = request("stale", RuntimeOperation::NativeSource, Stage::Prefilter, 0);
    assert_eq!(authorize(stale, NATIVE_TEST_TOKEN).await.status(), 403);
    let current = request(
        "current",
        RuntimeOperation::NativeSource,
        Stage::Prefilter,
        1,
    );
    assert_eq!(authorize(current, NATIVE_TEST_TOKEN).await.status(), 200);
    let withdraw = request(
        "withdraw-real",
        RuntimeOperation::Withdraw,
        Stage::Effect,
        1,
    );
    let response = authorize(withdraw.clone(), LIFECYCLE_TEST_TOKEN).await;
    assert_eq!(response.status(), 200);
    let decision: RuntimeDecision = response.json().await.unwrap();
    let wire = serde_json::to_string(&withdraw).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let ok: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&decision.decision_id)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(ok);
    let ok: bool = sqlx::query_scalar("SELECT brain_authority.retire_runtime($1,$2)")
        .bind(&decision.decision_id)
        .bind(&wire)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(ok);
    tx.commit().await.unwrap();
    let restore = request(
        "restore-retired",
        RuntimeOperation::Restore,
        Stage::Effect,
        2,
    );
    assert_eq!(authorize(restore, RESTORE_TEST_TOKEN).await.status(), 403);
    let route = request(
        "route-retired",
        RuntimeOperation::PublicRoute,
        Stage::Deliver,
        2,
    );
    assert_eq!(authorize(route, ROUTE_TEST_TOKEN).await.status(), 403);
}

fn resource_request(id: &str) -> dl_access_gate::resource::ResourceRequest {
    use dl_access_gate::resource::*;
    ResourceRequest {
        schema_version: AUTHORITY_VERSION,
        request_id: id.into(),
        session_id: "fixture-session".into(),
        operation: Operation::Import,
        stage: Stage::PreIngest,
        purpose: INGEST_SERVICE.into(),
        resources: vec![ResourceBinding {
            resource_id: "fixture.a".into(),
            profile_id: "fixture.private".into(),
            revision_sha256: "a".repeat(64),
        }],
        manifest_sha256: "b".repeat(64),
        release_id: "fixture-release".into(),
        guild_id: None,
        delegated_user_id: None,
        recipient_id: None,
        provider: "local-only".into(),
        destination: "isolated-storage".into(),
    }
}

async fn resource_post(
    fixture: &Fixture,
    path: &str,
    token: &str,
    body: &impl serde::Serialize,
) -> reqwest::Response {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("fixture client")
        .post(format!("http://{}{path}", fixture.addr))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .expect("fixture response")
}

// Agent21: exact Brain client and the native gate fixture in one process.
// Only synthetic resources, disposable DB, loopback and rollback-only staging.
#[tokio::test]
async fn a21_typed_authority_import_staging_contract() {
    use a21_brain_contracts::{
        resource_authority::Stage,
        source::SourcePolicy,
        value::{Observed, UnknownReason},
        RequestDeadline, SourceVisibility,
    };
    use a21_brain_job::knowledge_ingest::{
        self as ingest,
        authority_admission::{exercise_rollback_only, request_for, Admission, RollbackFixture},
        Approval, ApprovalAuthority, Classification, Entry, Manifest, Provenance,
    };
    use a21_brain_policy::resource_authority::ResourceAuthorityClient;
    use sha2::{Digest, Sha256};
    assert_eq!(
        std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
        Ok("throwaway-only")
    );
    let url = std::env::var("DATABASE_URL").unwrap();
    assert!(url.ends_with("/dlcentral_test_a21_authority"));
    let stage_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "synthetic git fixture failed");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/EarlySalty/Deadlock-Brain.git",
    ]);
    std::fs::create_dir_all(repo.path().join("knowledge/public")).unwrap();
    std::fs::create_dir_all(repo.path().join("knowledge/company")).unwrap();
    let rows = [
        (
            "deadlock.synthetic.public",
            "knowledge/public/a.md",
            "fixture.public",
            "# Synthetic public\n",
            Classification::Public,
            Some("fixture-public".to_string()),
        ),
        (
            "deadlock.synthetic.private",
            "knowledge/company/b.md",
            "fixture.private",
            "# Synthetic protected canary\n",
            Classification::Confidential,
            None,
        ),
    ];
    for (_, path, _, body, _, _) in &rows {
        std::fs::write(repo.path().join(path), body).unwrap();
    }
    git(&["add", "knowledge"]);
    git(&[
        "-c",
        "user.name=Synthetic",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);
    let commit = git(&["rev-parse", "HEAD"]);
    let manifest = Manifest {
        contract_version: ingest::CONTRACT.into(),
        commit: commit.clone(),
        release_id: "synthetic-fixture".into(),
        policy_revision: "a".repeat(64),
        entries: rows
            .iter()
            .map(|(id, path, profile, body, class, alias)| Entry {
                resource_id: (*id).into(),
                path: (*path).into(),
                profile: (*profile).into(),
                content_sha256: hex::encode(Sha256::digest(body.as_bytes())),
                classification: *class,
                provenance: vec![Provenance {
                    source_repo: "Synthetic".into(),
                    source_commit: commit.clone(),
                    source_path: (*path).into(),
                }],
                public_id: alias.clone(),
            })
            .collect(),
    };
    let request = request_for(&manifest, "staging-ok", "synthetic-stage").unwrap();
    let mut policy_text=format!("{POLICY}\n[strict_import]\nenabled = true\nshadow = false\nallow_activation = true\nrelease_id = \"{}\"\nmanifest_sha256 = \"{}\"\n",request.release_id,request.manifest_sha256);
    for profile in ["fixture.public", "fixture.private"] {
        policy_text.push_str(&format!("[strict_import.profiles.\"{profile}\"]\nenabled = true\nallow = [{{kind = \"service\", id = \"company-brain-ingest\"}}]\noperations = [\"import\"]\npurposes = [\"company-brain-ingest\"]\ndestinations = [\"isolated-storage\"]\nproviders = [\"local-only\"]\n"));
    }
    for resource in &request.resources {
        policy_text.push_str(&format!(
            "[strict_import.resources.\"{}\"]\nprofile_id = \"{}\"\nrevision_sha256 = \"{}\"\n",
            resource.resource_id, resource.profile_id, resource.revision_sha256
        ));
    }
    let f = fixture(Some(&policy_text), true, CACHE_MS).await;
    let origin = format!("http://{}", f.addr);
    struct FixtureClassification;
    impl ApprovalAuthority for FixtureClassification {
        fn approve(&self, m: &Manifest, e: &Entry) -> anyhow::Result<Approval> {
            let public = e.classification == Classification::Public;
            Ok(Approval {
                contract_version: ingest::CONTRACT.into(),
                commit: m.commit.clone(),
                release_id: m.release_id.clone(),
                policy_revision: m.policy_revision.clone(),
                entry: e.clone(),
                policy: SourcePolicy {
                    visibility: if public {
                        SourceVisibility::Public
                    } else {
                        SourceVisibility::Private
                    },
                    allowed_scopes: std::collections::BTreeSet::from(["synthetic.scope".into()]),
                    authorization_ref: Observed::known("synthetic-classification-only".into()),
                    license: Observed::unknown(UnknownReason::NotPresent),
                    publication_allowed: public,
                    provider_egress_allowed: false,
                    raw_retention_allowed: false,
                },
            })
        }
    }
    exercise_rollback_only(
        &stage_pool,
        RollbackFixture {
            origin: origin.clone(),
            credential: RESOURCE_TEST_TOKEN.into(),
            repo: repo.path().into(),
            manifest: manifest.clone(),
            request_id: "staging-ok".into(),
        },
        FixtureClassification,
        || Ok(()),
    )
    .await
    .unwrap();
    let no_temp: bool = sqlx::query_scalar("SELECT to_regclass('pg_temp.a21_quarantine') IS NULL")
        .fetch_one(&stage_pool)
        .await
        .unwrap();
    assert!(no_temp);
    // Duplicate admission and an altered manifest are denied by actual gate.
    let m = manifest.clone();
    let o = origin.clone();
    tokio::task::spawn_blocking(move || {
        let c = ResourceAuthorityClient::new(&o, RESOURCE_TEST_TOKEN.into()).unwrap();
        let deadline = RequestDeadline::after(Duration::from_secs(20));
        assert!(Admission::begin(&c, &deadline, &m, "staging-ok", "synthetic-stage").is_err());
        let mut bad = m.clone();
        bad.entries[0].content_sha256 = "f".repeat(64);
        assert!(Admission::begin(&c, &deadline, &bad, "tampered", "synthetic-stage").is_err());
        let chain =
            Admission::begin(&c, &deadline, &m, "exact-transition", "synthetic-stage").unwrap();
        let mut changed = m.clone();
        changed.entries[0].provenance[0].source_path = "other.md".into();
        assert!(chain.advance(&changed, Stage::PreStore).is_err());
        let chain = Admission::begin(&c, &deadline, &m, "wrong-stage", "synthetic-stage").unwrap();
        assert!(chain.advance(&m, Stage::PreActivate).is_err());
        let chain = Admission::begin(&c, &deadline, &m, "expired", "synthetic-stage").unwrap();
        std::thread::sleep(Duration::from_millis(5100));
        assert!(chain.advance(&m, Stage::PreStore).is_err());
    })
    .await
    .unwrap();
    // A second raw recheck on the same server permit loses the race.
    let raw: dl_access_gate::resource::ResourceRequest = serde_json::from_value(
        serde_json::to_value(request_for(&manifest, "raw-race", "synthetic-stage").unwrap())
            .unwrap(),
    )
    .unwrap();
    let response = resource_post(
        &f,
        dl_access_gate::resource::AUTHORIZE_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &raw,
    )
    .await;
    assert_eq!(response.status(), 200);
    let decision: dl_access_gate::resource::ResourceDecision = response.json().await.unwrap();
    let mut next = raw;
    next.stage = dl_access_gate::resource::Stage::PreStore;
    let recheck = dl_access_gate::resource::RecheckRequest {
        previous_decision_id: decision.decision_id,
        policy_epoch: decision.policy_epoch,
        policy_digest: decision.policy_digest,
        request: next,
    };
    let (a, b) = tokio::join!(
        resource_post(
            &f,
            dl_access_gate::resource::RECHECK_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &recheck
        ),
        resource_post(
            &f,
            dl_access_gate::resource::RECHECK_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &recheck
        )
    );
    assert!(matches!(
        (a.status().as_u16(), b.status().as_u16()),
        (200, 403) | (403, 200)
    ));
    // Revoke after the staged writes and before PreActivate. Rollback is
    // mandatory even if the authority no longer admits the request.
    let policy_file = f.dir.path().join("access-gate.toml");
    let revoked_file = policy_file.clone();
    let revoked = exercise_rollback_only(
        &stage_pool,
        RollbackFixture {
            origin: origin.clone(),
            credential: RESOURCE_TEST_TOKEN.into(),
            repo: repo.path().into(),
            manifest: manifest.clone(),
            request_id: "staging-revoked".into(),
        },
        FixtureClassification,
        move || {
            std::fs::remove_file(revoked_file)?;
            Ok(())
        },
    )
    .await;
    assert!(revoked.is_err());
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('pg_temp.a21_quarantine') IS NULL")
            .fetch_one(&stage_pool)
            .await
            .unwrap()
    );
    // Reinstalling an identical policy creates a new epoch; do not
    // treat a prior final-stage permit as a storage transaction fence.
    std::fs::write(&policy_file, &policy_text).unwrap();
    let m = manifest.clone();
    let o = origin.clone();
    tokio::task::spawn_blocking(move || {
        let c = ResourceAuthorityClient::new(&o, RESOURCE_TEST_TOKEN.into()).unwrap();
        let d = RequestDeadline::after(Duration::from_secs(20));
        let admission = Admission::begin(&c, &d, &m, "no-atomic-fence", "synthetic-stage")
            .unwrap()
            .advance(&m, Stage::PreStore)
            .unwrap()
            .advance(&m, Stage::PreActivate)
            .unwrap();
        assert!(admission.require_atomic_activation(&m).is_err());
    })
    .await
    .unwrap();

    // Phase 2: real projection DML and actual authority tables in the SAME
    // database as the native Gate's FencePublisher, not the earlier temp DB.
    use a21_brain_job::knowledge_ingest::pg_projection::{
        resolve_projection_commit, CommitKnowledge,
    };
    use ingest::authority_admission::{
        fixture_projection_roles, install_projection_fixture, prepare_fixture_admission,
    };
    use ingest::pg_projection::{persist_authorized, persist_authorized_expiry_fixture};
    let pool = f.db.pool();
    install_projection_fixture(pool).await.unwrap();
    let (writer, reader) = fixture_projection_roles(pool).await.unwrap();
    for sql in [
        "SELECT manifest_json FROM brain_knowledge.releases",
        "SELECT * FROM brain_authority.projection_receipt",
        "SELECT * FROM brain_knowledge.protected_documents",
        "SELECT * FROM brain_knowledge.registry",
        "SELECT * FROM brain_knowledge.tombstones",
    ] {
        assert!(sqlx::query(sql).execute(&reader).await.is_err());
    }
    assert!(sqlx::query("SELECT * FROM brain_knowledge.public_active")
        .execute(&reader)
        .await
        .is_ok());
    for sql in [
        "SELECT manifest_json FROM brain_knowledge.releases",
        "SELECT * FROM brain_authority.projection_receipt",
        "UPDATE brain_knowledge.projection_generation SET generation=1",
        "INSERT INTO brain_knowledge.releases VALUES('forged',repeat('a',40),repeat('b',64),'{}')",
        "TRUNCATE brain_knowledge.public_documents",
        "SELECT brain_authority.publish_epoch(NULL,repeat('a',32),repeat('b',64),true)",
    ] {
        assert!(sqlx::query(sql).execute(&writer).await.is_err(), "{sql}");
    }
    let acquire = |id: &str| {
        let m = manifest.clone();
        let o = origin.clone();
        let r = repo.path().to_owned();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            let c = ResourceAuthorityClient::new(&o, RESOURCE_TEST_TOKEN.into()).unwrap();
            let d = RequestDeadline::after(Duration::from_secs(20));
            prepare_fixture_admission(&c, &d, &r, &m, &id, &FixtureClassification).unwrap()
        })
    };
    let (prepared, expired) = acquire("commit-expiry").await.unwrap();
    assert_eq!(
        persist_authorized_expiry_fixture(
            &writer,
            &prepared,
            &FixtureClassification,
            &expired,
            None
        )
        .await
        .unwrap(),
        CommitKnowledge::Unknown
    );
    assert_eq!(
        resolve_projection_commit(&writer, &expired).await,
        CommitKnowledge::Unknown
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.releases")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    // Rollback after actual consume due to a storage constraint failure.
    let (prepared, decision) = acquire("rollback-then-retry").await.unwrap();
    sqlx::query("ALTER TABLE brain_knowledge.protected_documents ADD CONSTRAINT fixture_reject CHECK(false)").execute(pool).await.unwrap();
    assert!(
        persist_authorized(&writer, &prepared, &FixtureClassification, &decision, None)
            .await
            .is_err()
    );
    assert_eq!(
        resolve_projection_commit(&writer, &decision).await,
        CommitKnowledge::Unknown
    );
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT consumed_xid IS NULL FROM brain_authority.permit WHERE id=$1"
    )
    .bind(&decision.decision_id)
    .fetch_one(pool)
    .await
    .unwrap());
    sqlx::query("ALTER TABLE brain_knowledge.protected_documents DROP CONSTRAINT fixture_reject")
        .execute(pool)
        .await
        .unwrap();

    // Block actual release INSERT after consume. Removing the actual Gate
    // policy and requesting authorization forces FencePublisher to attempt
    // the epoch update concurrently, but it cannot publish before commit.
    sqlx::raw_sql("CREATE FUNCTION brain_knowledge.fixture_hold() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(1987654321::bigint); RETURN NEW; END $$;
        CREATE TRIGGER fixture_hold BEFORE INSERT ON brain_knowledge.releases FOR EACH ROW EXECUTE FUNCTION brain_knowledge.fixture_hold();").execute(pool).await.unwrap();
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(1987654321::bigint)")
        .execute(&mut *hold)
        .await
        .unwrap();
    let (committed,())=tokio::time::timeout(Duration::from_secs(4),async{
        tokio::join!(persist_authorized(&writer,&prepared,&FixtureClassification,&decision,None),async{
            loop{
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND objid=1987654321 AND NOT granted)").fetch_one(pool).await.unwrap();
                if waiting {break;}tokio::time::sleep(Duration::from_millis(10)).await;
            }
            std::fs::remove_file(&policy_file).unwrap();
            let o=origin.clone();
            let request=dl_access_gate::resource::ResourceRequest{request_id:"concurrent-revoke".into(),..serde_json::from_value(serde_json::to_value(request_for(&manifest,"concurrent-revoke","synthetic-stage").unwrap()).unwrap()).unwrap()};
            let pending=tokio::spawn(async move{
                reqwest::Client::builder().no_proxy().build().unwrap()
                    .post(format!("{o}{}",dl_access_gate::resource::AUTHORIZE_RESOURCE_PATH)).bearer_auth(RESOURCE_TEST_TOKEN).json(&request).send().await.unwrap().status()
            });
            // Observe the actual pending publisher via database lock wait.
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT brain_authority.publish_epoch%')").fetch_one(pool).await.unwrap();
                if waiting {break;}tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let epoch:String=sqlx::query_scalar("SELECT epoch FROM brain_authority.epoch WHERE singleton").fetch_one(pool).await.unwrap();
            assert_eq!(epoch,decision.policy_epoch);
            hold.commit().await.unwrap();
            assert_eq!(pending.await.unwrap().as_u16(),403);
        })
    }).await.unwrap();
    // Simulate lost acknowledgement at the caller: discard the returned
    // receipt; recover from durable rows, not from the old Gate permit.
    assert_eq!(committed.unwrap(), CommitKnowledge::Committed);
    assert_eq!(
        resolve_projection_commit(&writer, &decision).await,
        CommitKnowledge::Committed
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.registry")
            .fetch_one(pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.protected_documents")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.public_active")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT enabled FROM brain_authority.epoch WHERE singleton"
    )
    .fetch_one(pool)
    .await
    .unwrap());
    assert!(persist_authorized(
        &writer,
        &prepared,
        &FixtureClassification,
        &decision,
        Some(&manifest.release_id)
    )
    .await
    .is_err());
    assert_eq!(
        resolve_projection_commit(&writer, &decision).await,
        CommitKnowledge::Committed
    );
}

/// Real max-size request and full Git -> Gate -> projection transaction.
#[tokio::test]
async fn a21_full_4096_manifest_fenced_projection() {
    a21_full_manifest(4096, None, false, false).await;
}

#[tokio::test]
async fn a21_full_647_manifest_fenced_projection() {
    a21_full_manifest(647, None, false, false).await;
}

mod a21_projection_fault;
#[tokio::test]
async fn a21_commit_fault_before_server_commit() {
    a21_full_manifest(
        2,
        Some(a21_projection_fault::Fault::BeforeCommit),
        false,
        false,
    )
    .await;
}
#[tokio::test]
async fn a21_commit_fault_after_server_commit() {
    a21_full_manifest(
        2,
        Some(a21_projection_fault::Fault::AfterServerCommit),
        false,
        false,
    )
    .await;
}

mod a21_physical_restore;
#[tokio::test]
async fn a21_physical_backup_restore_epoch_and_receipt() {
    a21_full_manifest(2, None, true, false).await;
}

mod a21_public_runtime;
mod a21_operator_runtime;
mod a21_projected_consumer;
#[tokio::test]
async fn a21_actual_writer_projected_read_materialize_deliver() {
    a21_full_manifest(2, None, false, true).await;
}

#[tokio::test]
async fn a21_actual_public_runtime_projection() {
    a21_full_manifest_mode(2,None,false,false,true).await;
}
async fn a21_full_manifest(size:usize,fault:Option<a21_projection_fault::Fault>,physical_restore:bool,projected_read:bool) {
    a21_full_manifest_mode(size,fault,physical_restore,projected_read,false).await;
}
async fn a21_full_manifest_mode(
    size: usize,
    fault: Option<a21_projection_fault::Fault>,
    physical_restore: bool,
    projected_read: bool,
    public_runtime: bool,
) {
    use a21_brain_contracts::{
        resource_authority::Stage,
        source::SourcePolicy,
        value::{Observed, UnknownReason},
        RequestDeadline, SourceVisibility,
    };
    use a21_brain_job::knowledge_ingest::{
        self as ingest,
        authority_admission::{install_projection_fixture, prepare_fixture_admission, request_for},
        Approval, ApprovalAuthority, Classification, Entry, Manifest, Provenance,
    };
    use a21_brain_policy::resource_authority::ResourceAuthorityClient;
    use sha2::{Digest, Sha256};
    assert_eq!(
        std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
        Ok("throwaway-only")
    );
    assert!(std::env::var("DATABASE_URL")
        .unwrap()
        .ends_with("/dlcentral_test_a21_large"));
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "synthetic git failure");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/EarlySalty/Deadlock-Brain.git",
    ]);
    for dir in ["knowledge/public", "knowledge/company"] {
        std::fs::create_dir_all(repo.path().join(dir)).unwrap();
    }
    let mut entries = Vec::new();
    for i in 0..size {
        let public = i % 2 == 0;
        let path = format!(
            "knowledge/{}/fixture-{i:04}.md",
            if public { "public" } else { "company" }
        );
        let body = format!(
            "# Synthetic document {i:04}\n\n{}\n",
            format!("Synthetic body {i:04}. ").repeat(if size == 647 { 200 } else { 45 })
        );
        std::fs::write(repo.path().join(&path), body.as_bytes()).unwrap();
        entries.push(Entry {
            resource_id: format!("deadlock.synthetic.large.{i:04}"),
            path: path.clone(),
            content_sha256: hex::encode(Sha256::digest(body.as_bytes())),
            classification: if public {
                Classification::Public
            } else {
                Classification::Confidential
            },
            profile: if public {
                "fixture.public"
            } else {
                "fixture.private"
            }
            .into(),
            provenance: vec![Provenance {
                source_repo: "Synthetic".into(),
                source_commit: "a".repeat(40),
                source_path: path,
            }],
            public_id: public.then(|| format!("fixture-large-{i:04}")),
        });
    }
    git(&["add", "knowledge"]);
    git(&[
        "-c",
        "user.name=Synthetic",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "large fixture",
    ]);
    let commit = git(&["rev-parse", "HEAD"]);
    for e in &mut entries {
        e.provenance[0].source_commit = commit.clone();
    }
    let manifest = Manifest {
        contract_version: ingest::CONTRACT.into(),
        commit,
        release_id: "synthetic-large".into(),
        policy_revision: "a".repeat(64),
        entries,
    };
    let request = request_for(&manifest, "full-4096", "synthetic-stage").unwrap();
    assert_eq!(request.resources.len(), size);
    let wire = serde_json::to_vec(&request).unwrap().len();
    assert!(wire < 2 * 1024 * 1024);
    let mut over = manifest.clone();
    over.entries.push(over.entries[0].clone());
    assert!(request_for(&over, "over", "synthetic-stage").is_err());
    let mut policy_text=format!("{POLICY}\n[strict_import]\nenabled = true\nshadow = false\nallow_activation = true\nrelease_id = \"{}\"\nmanifest_sha256 = \"{}\"\n",request.release_id,request.manifest_sha256);
    for profile in ["fixture.public", "fixture.private"] {
        policy_text.push_str(&format!("[strict_import.profiles.\"{profile}\"]\nenabled = true\nallow = [{{kind = \"service\", id = \"company-brain-ingest\"}}]\noperations = [\"import\"]\npurposes = [\"company-brain-ingest\"]\ndestinations = [\"isolated-storage\"]\nproviders = [\"local-only\"]\n"));
    }
    for r in &request.resources {
        policy_text.push_str(&format!(
            "[strict_import.resources.\"{}\"]\nprofile_id = \"{}\"\nrevision_sha256 = \"{}\"\n",
            r.resource_id, r.profile_id, r.revision_sha256
        ));
    }
    if projected_read {
        policy_text=policy_text.replace("allow_activation = true","allow_activation = true\nallow_projected_synthetic_read = true")
            .replace("allow = [{kind = \"service\", id = \"company-brain-ingest\"}]", "allow = [{kind = \"service\", id = \"company-brain-ingest\"},{kind=\"role\",id=\"6\"}]")
            .replace("operations = [\"import\"]","operations = [\"import\",\"read\"]\nprojected_read_stages = [\"prefilter\",\"materialize\",\"deliver\"]")
            .replace("purposes = [\"company-brain-ingest\"]","purposes = [\"company-brain-ingest\",\"synthetic-read\"]")
            .replace("destinations = [\"isolated-storage\"]","destinations = [\"isolated-storage\",\"synthetic-projection-dm\"]");
    }
    if public_runtime {
        policy_text=policy_text.replace("allow = [{kind = \"service\", id = \"company-brain-ingest\"}]","allow = [{kind = \"service\", id = \"company-brain-ingest\"},{kind=\"service\",id=\"company-brain-publisher\"},{kind=\"service\",id=\"company-brain-public-route\"},{kind=\"service\",id=\"company-brain-lifecycle\"},{kind=\"service\",id=\"company-brain-operator\"}]")
        .replace("operations = [\"import\"]","operations = [\"import\"]\nruntime_bindings = [{operation=\"public_publish\",stage=\"effect\",service=\"company-brain-publisher\",purpose=\"public-knowledge-publication\",recipient=\"public-route-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"public_route\",stage=\"prefilter\",service=\"company-brain-public-route\",purpose=\"public-knowledge-route\",recipient=\"http-public\",provider=\"local-only\",destination=\"local-http\"},{operation=\"public_route\",stage=\"deliver\",service=\"company-brain-public-route\",purpose=\"public-knowledge-route\",recipient=\"http-public\",provider=\"local-only\",destination=\"local-http\"},{operation=\"invalidate\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"withdraw\",stage=\"effect\",service=\"company-brain-lifecycle\",purpose=\"projection-retirement\",recipient=\"projection-store\",provider=\"local-only\",destination=\"isolated-storage\"},{operation=\"operator\",stage=\"prefilter\",service=\"company-brain-operator\",purpose=\"internal-knowledge-operator\",recipient=\"local-operator\",provider=\"local-only\",destination=\"local-unix\"},{operation=\"operator\",stage=\"materialize\",service=\"company-brain-operator\",purpose=\"internal-knowledge-operator\",recipient=\"local-operator\",provider=\"local-only\",destination=\"local-unix\"},{operation=\"operator\",stage=\"deliver\",service=\"company-brain-operator\",purpose=\"internal-knowledge-operator\",recipient=\"local-operator\",provider=\"local-only\",destination=\"local-unix\"}]")
        .replace("purposes = [\"company-brain-ingest\"]","purposes = [\"company-brain-ingest\",\"public-knowledge-publication\",\"public-knowledge-route\",\"projection-retirement\",\"internal-knowledge-operator\"]")
        .replace("destinations = [\"isolated-storage\"]","destinations = [\"isolated-storage\",\"local-http\",\"local-unix\"]");
        policy_text=policy_text.replace("profile_id = \"fixture.public\"","runtime_public = true\nprofile_id = \"fixture.public\"");
    }
    assert!(policy_text.len() < 2 * 1024 * 1024);
    let f = fixture_inner(Some(&policy_text), true, options(CACHE_MS,DECISION_MS), false, projected_read||public_runtime).await;
    let pool = f.db.pool();
    if !projected_read && !public_runtime {
        install_projection_fixture(pool).await.unwrap();
    }
    let (writer, reader) = ingest::authority_admission::fixture_projection_roles(pool)
        .await
        .unwrap();
    let origin = format!("http://{}", f.addr);
    struct ClassificationFixture;
    impl ApprovalAuthority for ClassificationFixture {
        fn approve(&self, m: &Manifest, e: &Entry) -> anyhow::Result<Approval> {
            let public = e.classification == Classification::Public;
            Ok(Approval {
                contract_version: ingest::CONTRACT.into(),
                commit: m.commit.clone(),
                release_id: m.release_id.clone(),
                policy_revision: m.policy_revision.clone(),
                entry: e.clone(),
                policy: SourcePolicy {
                    visibility: if public {
                        SourceVisibility::Public
                    } else {
                        SourceVisibility::Private
                    },
                    allowed_scopes: std::collections::BTreeSet::from(["synthetic.scope".into()]),
                    authorization_ref: Observed::known("synthetic-classification-only".into()),
                    license: Observed::unknown(UnknownReason::NotPresent),
                    publication_allowed: public,
                    provider_egress_allowed: false,
                    raw_retention_allowed: false,
                },
            })
        }
    }
    let m = manifest.clone();
    let o = origin.clone();
    let r = repo.path().to_owned();
    let begin = std::time::Instant::now();
    let (prepared, decision) = tokio::task::spawn_blocking(move || {
        let client = ResourceAuthorityClient::new(&o, RESOURCE_TEST_TOKEN.into()).unwrap();
        let deadline = RequestDeadline::after(Duration::from_secs(20));
        prepare_fixture_admission(
            &client,
            &deadline,
            &r,
            &m,
            "full-4096",
            &ClassificationFixture,
        )
        .unwrap()
    })
    .await
    .unwrap();
    let preparation_ms = begin.elapsed().as_millis();
    let start = std::time::Instant::now();
    let proxy = if let Some(mode) = fault {
        Some(a21_projection_fault::start(&writer, mode).await.unwrap())
    } else {
        None
    };
    let write_pool = proxy.as_ref().map_or(&writer, |p| &p.pool);
    let receipt = ingest::pg_projection::persist_authorized(
        write_pool,
        &prepared,
        &ClassificationFixture,
        &decision,
        None,
    )
    .await
    .unwrap();
    let write_ms = start.elapsed().as_millis();
    if let Some(proxy) = &proxy {
        assert!(
            proxy.fired.load(std::sync::atomic::Ordering::SeqCst),
            "actual commit fault not injected"
        );
        proxy.pool.close().await;
    }
    if fault == Some(a21_projection_fault::Fault::BeforeCommit) {
        assert_eq!(receipt, ingest::pg_projection::CommitKnowledge::Unknown);
        assert_eq!(
            ingest::pg_projection::resolve_projection_commit(&writer, &decision).await,
            ingest::pg_projection::CommitKnowledge::Unknown
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.releases")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_authority.projection_receipt")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT consumed_xid IS NULL FROM brain_authority.permit WHERE id=$1"
        )
        .bind(&decision.decision_id)
        .fetch_one(pool)
        .await
        .unwrap());
        eprintln!(
            "A21 actual TCP close before COMMIT: unknown, no projection or receipt, no replay"
        );
        return;
    }
    assert_eq!(receipt, ingest::pg_projection::CommitKnowledge::Committed);
    if fault.is_some() {
        eprintln!("A21 actual TCP close after server COMMIT, before acknowledgement: exact receipt recovered");
    }
    assert_eq!(
        ingest::pg_projection::resolve_projection_commit(&writer, &decision).await,
        ingest::pg_projection::CommitKnowledge::Committed
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM brain_knowledge.public_active")
            .fetch_one(&reader)
            .await
            .unwrap(),
        size.div_ceil(2) as i64
    );
    for (table, expected) in [
        ("registry", size as i64),
        ("public_active", size.div_ceil(2) as i64),
        ("protected_documents", (size / 2) as i64),
    ] {
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM brain_knowledge.{table}"))
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(count, expected, "{table}");
    }
    if public_runtime {
        a21_public_runtime::exercise(&f,&request,&manifest,&reader).await;
        a21_operator_runtime::exercise(&f,&request,&manifest).await;
        return;
    }
    if projected_read {
        a21_projected_consumer::exercise(&f, &writer, &request, &manifest, repo.path()).await;
        return;
    }
    if physical_restore {
        a21_physical_restore::exercise(pool, &f.dir.path().join("access-gate.toml"))
            .await
            .unwrap();
        return;
    }
    // Actual native server refuses incomplete coverage at PreActivate, even
    // if a subset is allowed at the previous stages.
    let o = origin.clone();
    let mut partial = request.clone();
    partial.request_id = "incomplete-4096".into();
    partial.resources.pop();
    tokio::task::spawn_blocking(move || {
        let c = ResourceAuthorityClient::new(&o, RESOURCE_TEST_TOKEN.into()).unwrap();
        let d = RequestDeadline::after(Duration::from_secs(20));
        let permit = c.authorize_import(partial.clone(), &d).unwrap();
        partial.stage = Stage::PreStore;
        let store = c.recheck_import(permit, partial.clone(), &d).unwrap();
        partial.stage = Stage::PreActivate;
        assert!(c.recheck_import(store, partial, &d).is_err());
    })
    .await
    .unwrap();
    eprintln!("A21 full manifest: {size} resources, {wire} request bytes, {} policy bytes, preparation+admission {preparation_ms}ms, fenced storage {write_ms}ms",policy_text.len());
}

fn delegated_policy() -> String {
    resource_policy().replace("allow_activation = true","allow_activation = true\nallow_delegated_synthetic = true")
        .replace("allow = [{kind = \"service\", id = \"company-brain-ingest\"}]", "allow = [{kind = \"service\", id = \"company-brain-ingest\"},{kind=\"role\",id=\"6\"}]")
        .replace("operations = [\"import\"]","operations = [\"import\",\"read\",\"search\",\"graph\",\"metadata\",\"citation\",\"cache\"]")
        .replace("purposes = [\"company-brain-ingest\"]","purposes = [\"company-brain-ingest\",\"synthetic-read\"]")
        .replace("destinations = [\"isolated-storage\"]","destinations = [\"isolated-storage\",\"synthetic-dm\"]")
}

fn challenge(
    fixture: &Fixture,
    request: dl_access_gate::resource::ResourceRequest,
    seq: u64,
    author: &str,
) -> dl_access_gate::resource::DelegatedRequest {
    use sha2::{Digest, Sha256};
    let now = chrono::Utc::now();
    let message_id = (((now.timestamp_millis() as u64 - 1420070400000) << 22) | seq).to_string();
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&request).unwrap()));
    fixture.messages.lock().unwrap().insert(format!("/channels/202/messages/{message_id}"), json!({
        "id":message_id,"channel_id":"202","author":{"id":author,"bot":false},
        "type":0,"timestamp":now.to_rfc3339(),"edited_timestamp":null,"content":format!("!brain-authorize {hash}")
    }));
    dl_access_gate::resource::DelegatedRequest {
        request,
        message_id,
        channel_id: "202".into(),
    }
}

#[tokio::test]
async fn resource_authority_maximum_registry_and_concurrent_capacity() {
    use dl_access_gate::resource::*;
    let mut policy = resource_policy();
    policy.truncate(policy.find("[strict_import.resources.").unwrap());
    let mut bindings = Vec::new();
    for i in 0..MAX_RESOURCES {
        let id = format!("fixture.r{i:04}");
        policy.push_str(&format!("\n[strict_import.resources.\"{id}\"]\nprofile_id = \"fixture.private\"\nrevision_sha256 = \"{}\"\n","a".repeat(64)));
        bindings.push(ResourceBinding {
            resource_id: id,
            profile_id: "fixture.private".into(),
            revision_sha256: "a".repeat(64),
        });
    }
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let mut req = resource_request("max-binding");
    req.resources = bindings;
    let bytes = serde_json::to_vec(&req).unwrap().len();
    let start = std::time::Instant::now();
    let response =
        resource_post(&fixture, AUTHORIZE_RESOURCE_PATH, RESOURCE_TEST_TOKEN, &req).await;
    assert_eq!(response.status(), 200);
    eprintln!(
        "4096 bindings bytes={bytes} elapsed_ms={}",
        start.elapsed().as_millis()
    );
    let decision: ResourceDecision = response.json().await.unwrap();
    assert_eq!(decision.request.resources.len(), MAX_RESOURCES);
    req.resources.push(ResourceBinding {
        resource_id: "fixture.zzz".into(),
        profile_id: "fixture.private".into(),
        revision_sha256: "a".repeat(64),
    });
    assert_eq!(
        resource_post(&fixture, AUTHORIZE_RESOURCE_PATH, RESOURCE_TEST_TOKEN, &req)
            .await
            .status(),
        403
    );
    req.resources.truncate(1);
    let mut jobs = tokio::task::JoinSet::new();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for i in 0..17 {
        let mut req = req.clone();
        req.request_id = format!("concurrent-{i}");
        let url = format!("http://{}{AUTHORIZE_RESOURCE_PATH}", fixture.addr);
        let client = client.clone();
        jobs.spawn(async move {
            client
                .post(url)
                .bearer_auth(RESOURCE_TEST_TOKEN)
                .json(&req)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        });
    }
    let mut statuses = Vec::new();
    while let Some(status) = jobs.join_next().await {
        statuses.push(status.unwrap());
    }
    assert!(statuses.iter().all(|&s| s == 200 || s == 403));
    let accepted = statuses.iter().filter(|&&s| s == 200).count();
    eprintln!("17 concurrent additional requests accepted={accepted}");
    assert!(accepted <= 16 && accepted > 0);
    assert!(statuses.contains(&403));
}

#[tokio::test]
async fn projected_read_uses_actual_active_projection_and_independent_stage_proofs() {
    use dl_access_gate::resource::*;
    let policy = projected_policy();
    let fixture = fixture_inner(Some(&policy), true, options(CACHE_MS, DECISION_MS), true, false).await;
    let mut request = projected_request("projected-read-chain");
    request.stage = Stage::Materialize;
    let proof = challenge(&fixture, request.clone(), 41, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    request.stage = Stage::Prefilter;
    let mut wrong = request.clone();
    wrong.resources[0].revision_sha256 = "f".repeat(64);
    let proof = challenge(&fixture, wrong, 42, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    let proof = challenge(&fixture, request.clone(), 43, "102");
    let response = resource_post(
        &fixture,
        DELEGATED_AUTHORIZE_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await;
    assert_eq!(response.status(), 200);
    assert!(!response.text().await.unwrap().contains(PROJECTED_BODY));
    request.stage = Stage::Materialize;
    let mut changed = request.clone();
    changed.purpose = "different-purpose".into();
    let proof = challenge(&fixture, changed, 44, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    let proof = challenge(&fixture, request.clone(), 45, "102");
    let response = resource_post(
        &fixture,
        DELEGATED_AUTHORIZE_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await;
    assert_eq!(response.status(), 200);
    assert!(!response.text().await.unwrap().contains(PROJECTED_BODY));
    request.stage = Stage::Deliver;
    let proof = challenge(&fixture, request.clone(), 46, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    let response = resource_post(
        &fixture,
        DELEGATED_DELIVER_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await;
    assert_eq!(response.status(), 200);
    drop(response);
    assert_eq!(fixture.sent.lock().unwrap()[0]["content"], PROJECTED_BODY);
    let recovered: DeliveryRecovery = resource_post(
        &fixture,
        DELEGATED_RECOVERY_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await
    .json()
    .await
    .unwrap();
    assert!(recovered.decision_id.is_some());
    assert_eq!(recovered.state, "accepted");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_DELIVER_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    assert_eq!(fixture.sent.lock().unwrap().len(), 1);
    fixture
        .lose_send_ack
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut unknown = projected_request("unknown-effect");
    for (stage, seq) in [(Stage::Prefilter, 51), (Stage::Materialize, 52)] {
        unknown.stage = stage;
        let proof = challenge(&fixture, unknown.clone(), seq, "102");
        assert_eq!(
            resource_post(
                &fixture,
                DELEGATED_AUTHORIZE_PATH,
                DELEGATED_TEST_TOKEN,
                &proof
            )
            .await
            .status(),
            200
        );
    }
    unknown.stage = Stage::Deliver;
    let proof = challenge(&fixture, unknown, 53, "102");
    let result: DeliveryReceipt = resource_post(
        &fixture,
        DELEGATED_DELIVER_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(result.state, "unknown");
    let recovered: DeliveryRecovery = resource_post(
        &fixture,
        DELEGATED_RECOVERY_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(recovered.state, "unknown");
    assert_eq!(recovered.decision_id, Some(result.decision_id));
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_DELIVER_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    assert_eq!(fixture.sent.lock().unwrap().len(), 2);
    let mut revoked = projected_request("revocation-chain");
    let proof = challenge(&fixture, revoked.clone(), 47, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        200
    );
    fixture
        .members
        .lock()
        .unwrap()
        .insert(102, json!({"user":{"id":"102"},"roles":["3"]}));
    revoked.stage = Stage::Materialize;
    let proof = challenge(&fixture, revoked, 48, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
}

#[tokio::test]
async fn delegated_challenge_capacity_rejects_overflow_without_evicting_live_claims() {
    let db = dl_central_db::testing::test_pool().await.unwrap();
    let pool = db.pool();
    for sql in [include_str!("fence.sql"), include_str!("fence_v2.sql")] {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }
    let epoch = "1".repeat(32);
    let digest = "2".repeat(64);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT brain_authority.publish_epoch(NULL,$1,$2,true)")
            .bind(&epoch)
            .bind(&digest)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let expiry = chrono::Utc::now().timestamp_millis() + 29_000;
    let start = std::time::Instant::now();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM generate_series(1,4096) n WHERE brain_authority.claim_challenge(encode(sha256(convert_to(n::text,'UTF8')),'hex'),$1,$2,$3,$4)")
        .bind("3".repeat(64)).bind(&epoch).bind(&digest).bind(expiry).fetch_one(pool).await.unwrap();
    assert_eq!(count, 4096);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM brain_authority.delegated_challenge")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(count, 4096);
    for n in [1, 4097] {
        let claimed:bool=sqlx::query_scalar("SELECT brain_authority.claim_challenge(encode(sha256(convert_to($1,'UTF8')),'hex'),$2,$3,$4,$5)")
            .bind(n.to_string()).bind("3".repeat(64)).bind(&epoch).bind(&digest).bind(expiry).fetch_one(pool).await.unwrap();
        assert!(!claimed);
    }
    eprintln!(
        "4096 durable challenge claims elapsed_ms={}",
        start.elapsed().as_millis()
    );
}

#[tokio::test]
async fn delegated_delivery_uses_exact_dm_and_durable_at_most_once_claim() {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(SYNTHETIC_DELIVERY_CONTENT.as_bytes()));
    let policy = delegated_policy().replace(&"a".repeat(64), &hash);
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let mut request = resource_request("synthetic-delivery-operation");
    request.operation = Operation::Read;
    request.stage = Stage::Deliver;
    request.session_id = "discord.202".into();
    request.purpose = "synthetic-read".into();
    request.destination = "synthetic-dm".into();
    request.guild_id = Some("1".into());
    request.delegated_user_id = Some("102".into());
    request.recipient_id = Some("102".into());
    request.resources[0].revision_sha256 = hash;
    let proof = challenge(&fixture, request.clone(), 30, "102");
    let receipt: DeliveryReceipt = resource_post(
        &fixture,
        DELEGATED_DELIVER_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(receipt.state, "accepted");
    assert_eq!(fixture.sent.lock().unwrap().len(), 1);
    assert_eq!(
        fixture.sent.lock().unwrap()[0]["content"],
        SYNTHETIC_DELIVERY_CONTENT
    );
    assert_eq!(
        fixture.sent.lock().unwrap()[0]["allowed_mentions"]["parse"],
        json!([])
    );
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_DELIVER_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    let replay = challenge(&fixture, request, 31, "102");
    let repeat: DeliveryReceipt = resource_post(
        &fixture,
        DELEGATED_DELIVER_PATH,
        DELEGATED_TEST_TOKEN,
        &replay,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(repeat.state, "unknown");
    assert_eq!(fixture.sent.lock().unwrap().len(), 1);
    let receipt_request = DeliveryReceiptRequest {
        decision_id: receipt.decision_id,
        request_hash: receipt.request_hash,
    };
    let durable: DeliveryReceipt = resource_post(
        &fixture,
        DELEGATED_RECEIPT_PATH,
        DELEGATED_TEST_TOKEN,
        &receipt_request,
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(durable.state, "accepted");
}

#[tokio::test]
async fn delegated_authority_binds_discord_authorship_recipient_operation_and_epoch() {
    use dl_access_gate::resource::*;
    let policy = delegated_policy();
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let mut request = resource_request("delegated-first");
    request.operation = Operation::Read;
    request.stage = Stage::Materialize;
    request.session_id = "discord.202".into();
    request.purpose = "synthetic-read".into();
    request.destination = "synthetic-dm".into();
    request.guild_id = Some("1".into());
    request.delegated_user_id = Some("102".into());
    request.recipient_id = Some("102".into());
    let proof = challenge(&fixture, request.clone(), 1, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            RESOURCE_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        401
    );
    let mut wrong = proof.clone();
    wrong.request.operation = Operation::Citation;
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &wrong
        )
        .await
        .status(),
        403
    );
    let forged = challenge(&fixture, request.clone(), 2, "103");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &forged
        )
        .await
        .status(),
        403
    );
    let response = resource_post(
        &fixture,
        DELEGATED_AUTHORIZE_PATH,
        DELEGATED_TEST_TOKEN,
        &proof,
    )
    .await;
    assert_eq!(response.status(), 200);
    let allowed: ResourceDecision = response.json().await.unwrap();
    assert!(allowed.matches_delegated_at(&request, chrono::Utc::now().timestamp_millis() as u64));
    assert!(!allowed.matches_at(&request, chrono::Utc::now().timestamp_millis() as u64));
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    std::fs::write(
        fixture.dir.path().join("access-gate.toml"),
        format!("{policy}\n# rotate\n"),
    )
    .unwrap();
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    for (i, (operation, stage)) in [
        (Operation::Search, Stage::Prefilter),
        (Operation::Graph, Stage::Materialize),
        (Operation::Metadata, Stage::Deliver),
        (Operation::Citation, Stage::Deliver),
        (Operation::Cache, Stage::Prefilter),
    ]
    .into_iter()
    .enumerate()
    {
        let mut req = request.clone();
        req.operation = operation;
        req.stage = stage;
        req.request_id = format!("delegated-{i}");
        let proof = challenge(&fixture, req, (i + 10) as u64, "102");
        assert_eq!(
            resource_post(
                &fixture,
                DELEGATED_AUTHORIZE_PATH,
                DELEGATED_TEST_TOKEN,
                &proof
            )
            .await
            .status(),
            200
        );
    }
    let mut egress = request.clone();
    egress.operation = Operation::Summarize;
    egress.stage = Stage::ProviderEgress;
    egress.provider = "external".into();
    let proof = challenge(&fixture, egress, 20, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    fixture
        .members
        .lock()
        .unwrap()
        .insert(102, json!({"user":{"id":"102"},"roles":["3"]}));
    let proof = challenge(&fixture, request.clone(), 21, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    fixture
        .members
        .lock()
        .unwrap()
        .insert(102, json!({"user":{"id":"102"},"roles":["6"]}));
    let proof = challenge(&fixture, request, 22, "102");
    assert_eq!(
        resource_post(
            &fixture,
            DELEGATED_AUTHORIZE_PATH,
            DELEGATED_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
}

#[tokio::test]
async fn resource_publisher_restart_serializes_claim_and_rotates_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.toml");
    std::fs::write(&path, resource_policy()).unwrap();
    let db = dl_central_db::testing::test_pool().await.unwrap();
    let pool = db.pool().clone();
    sqlx::raw_sql(include_str!("fence.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let start = || {
        fence::FencePublisher::start(
            pool.clone(),
            Arc::new(policy::PolicyStore::new(path.clone())),
            Duration::from_secs(3600),
            Duration::from_secs(2),
        )
    };
    let a = start();
    let (first, _) = a.sync().await.unwrap();
    let b = start();
    assert!(b.sync().await.is_none());
    drop(a);
    let (next, _) = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(value) = b.sync().await {
                break value;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_ne!(next.epoch, first.epoch);
    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM brain_authority.epoch WHERE singleton AND epoch=$1",
    )
    .bind(&next.epoch)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(enabled);
}

#[tokio::test]
async fn resource_authority_binds_manifest_epoch_and_consumes_recheck_once() {
    use dl_access_gate::resource::*;
    let policy = resource_policy();
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let request = resource_request("first");
    let denied = resource_post(&fixture, AUTHORIZE_RESOURCE_PATH, "gate-token", &request).await;
    assert_eq!(denied.status(), 401);
    let response = resource_post(
        &fixture,
        AUTHORIZE_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &request,
    )
    .await;
    assert_eq!(response.status(), 200);
    let decision: ResourceDecision = response.json().await.expect("permit");
    let replay = resource_post(
        &fixture,
        AUTHORIZE_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &request,
    )
    .await;
    assert_eq!(replay.status(), 403);
    let mut next = request.clone();
    next.stage = Stage::PreStore;
    let recheck = RecheckRequest {
        previous_decision_id: decision.decision_id,
        policy_epoch: decision.policy_epoch,
        policy_digest: decision.policy_digest,
        request: next.clone(),
    };
    let (a, b) = tokio::join!(
        resource_post(
            &fixture,
            RECHECK_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &recheck
        ),
        resource_post(
            &fixture,
            RECHECK_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &recheck
        )
    );
    let (allowed, denied) = if a.status() == 200 { (a, b) } else { (b, a) };
    assert_eq!(allowed.status(), 200);
    assert_eq!(denied.status(), 403);
    let stored: ResourceDecision = allowed.json().await.expect("store permit");
    let mut activate = next;
    activate.stage = Stage::PreActivate;
    let activation = RecheckRequest {
        previous_decision_id: stored.decision_id,
        policy_epoch: stored.policy_epoch,
        policy_digest: stored.policy_digest,
        request: activate,
    };
    std::fs::remove_file(fixture.dir.path().join("access-gate.toml")).expect("policy revoke");
    let revoked = resource_post(
        &fixture,
        RECHECK_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &activation,
    )
    .await;
    assert_eq!(revoked.status(), 403);
}

async fn activation_permit(
    fixture: &Fixture,
    id: &str,
) -> dl_access_gate::resource::ResourceDecision {
    use dl_access_gate::resource::*;
    let mut request = resource_request(id);
    let response = resource_post(
        fixture,
        AUTHORIZE_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &request,
    )
    .await;
    assert_eq!(response.status(), 200);
    let mut decision: ResourceDecision = response.json().await.expect("ingest decision");
    for stage in [Stage::PreStore, Stage::PreActivate] {
        request.stage = stage;
        let recheck = RecheckRequest {
            previous_decision_id: decision.decision_id,
            policy_epoch: decision.policy_epoch,
            policy_digest: decision.policy_digest,
            request: request.clone(),
        };
        let response = resource_post(
            fixture,
            RECHECK_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &recheck,
        )
        .await;
        assert_eq!(response.status(), 200);
        decision = response.json().await.expect("next decision");
    }
    decision
}

async fn consume(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    decision: &dl_access_gate::resource::ResourceDecision,
    manifest: &str,
) -> bool {
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(
        serde_json::to_vec(&decision.request).expect("request"),
    ));
    sqlx::query_scalar("SELECT brain_authority.consume_permit($1,$2,$3,$4,$5,$6)")
        .bind(&decision.decision_id)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(hash)
        .bind(manifest)
        .bind(&decision.request.release_id)
        .fetch_one(&mut **tx)
        .await
        .expect("consume permit")
}

#[tokio::test]
async fn resource_authority_fence_serializes_revocation_and_recovers_rollback() {
    let policy = resource_policy();
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let decision = activation_permit(&fixture, "fenced").await;
    let pool = fixture.db.pool();
    sqlx::query("CREATE TABLE synthetic_effect(id integer PRIMARY KEY)")
        .execute(pool)
        .await
        .expect("fixture effect");
    let mut tx = pool.begin().await.expect("transaction");
    assert!(!consume(&mut tx, &decision, &"f".repeat(64)).await);
    assert!(consume(&mut tx, &decision, &decision.request.manifest_sha256).await);
    let bound: bool = sqlx::query_scalar("SELECT brain_authority.effect_bound($1,$2)")
        .bind(&decision.request.release_id)
        .bind(&decision.request.manifest_sha256)
        .fetch_one(&mut *tx)
        .await
        .expect("effect proof");
    assert!(bound);
    assert!(!consume(&mut tx, &decision, &decision.request.manifest_sha256).await);
    sqlx::query("INSERT INTO synthetic_effect VALUES (1)")
        .execute(&mut *tx)
        .await
        .expect("effect");
    let mut revoke = pool.begin().await.expect("revoke transaction");
    sqlx::query("SET LOCAL lock_timeout = '100ms'")
        .execute(&mut *revoke)
        .await
        .expect("bounded wait");
    let blocked =
        sqlx::query_scalar::<_, bool>("SELECT brain_authority.publish_epoch($1,$2,$3,false)")
            .bind(&decision.policy_epoch)
            .bind("1".repeat(32))
            .bind("2".repeat(64))
            .fetch_one(&mut *revoke)
            .await
            .expect_err("epoch locked by effect");
    assert_eq!(
        blocked
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("55P03")
    );
    revoke.rollback().await.expect("rollback revocation");
    tx.rollback().await.expect("rollback effect");
    let mut retry = pool.begin().await.expect("retry transaction");
    assert!(consume(&mut retry, &decision, &decision.request.manifest_sha256).await);
    sqlx::query("INSERT INTO synthetic_effect VALUES (1)")
        .execute(&mut *retry)
        .await
        .expect("effect retry");
    retry.commit().await.expect("atomic effect and consume");
    let mut replay = pool.begin().await.expect("replay");
    assert!(!consume(&mut replay, &decision, &decision.request.manifest_sha256).await);
    replay.rollback().await.expect("rollback replay");
    std::fs::remove_file(fixture.dir.path().join("access-gate.toml")).expect("revoke file");
    let denied = resource_post(
        &fixture,
        dl_access_gate::resource::AUTHORIZE_RESOURCE_PATH,
        RESOURCE_TEST_TOKEN,
        &resource_request("after-revoke"),
    )
    .await;
    assert_eq!(denied.status(), 403);
    let active: bool =
        sqlx::query_scalar("SELECT enabled FROM brain_authority.epoch WHERE singleton")
            .fetch_one(pool)
            .await
            .expect("durable revoked epoch");
    assert!(!active);
    let effects: i64 = sqlx::query_scalar("SELECT count(*) FROM synthetic_effect")
        .fetch_one(pool)
        .await
        .expect("effects");
    assert_eq!(effects, 1);
}

#[test]
fn resource_profiles_inherit_all_constraints_and_reject_cycles() {
    let fixture = resource_policy();
    let request = resource_request("profile-test");
    let allowed = |s: &str| {
        policy::parse(s)
            .expect("policy")
            .strict_import
            .expect("registry")
            .approves(&request)
    };
    assert!(allowed(&fixture));
    let denied = fixture.replace(
        "[strict_import.profiles.\"fixture.base\"]\nenabled = true",
        "[strict_import.profiles.\"fixture.base\"]\nenabled = false",
    );
    assert!(!allowed(&denied));
    let denied = fixture.replace("[strict_import.profiles.\"fixture.base\"]",
        "[strict_import.profiles.\"fixture.base\"]\ndeny = [{kind = \"service\", id = \"company-brain-ingest\"}]");
    assert!(!allowed(&denied));
    let cycle = fixture.replace(
        "[strict_import.profiles.\"fixture.base\"]",
        "[strict_import.profiles.\"fixture.base\"]\nparents = [\"fixture.private\"]",
    );
    assert!(policy::parse(&cycle).is_err());
    let unknown = fixture.replace("parents = [\"fixture.base\"]", "parents = [\"missing\"]");
    assert!(policy::parse(&unknown).is_err());
}

#[tokio::test]
async fn resource_authority_refuses_unregistered_mixed_and_untrusted_context() {
    use dl_access_gate::resource::*;
    let policy = resource_policy();
    let fixture = fixture(Some(&policy), true, CACHE_MS).await;
    let base = resource_request("negative");
    let mut requests = Vec::new();
    let mut wrong = base.clone();
    wrong.resources[0].revision_sha256 = "f".repeat(64);
    requests.push(wrong);
    let mut wrong = base.clone();
    wrong.resources.push(ResourceBinding {
        resource_id: "fixture.b".into(),
        profile_id: "fixture.private".into(),
        revision_sha256: "a".repeat(64),
    });
    requests.push(wrong);
    let mut wrong = base.clone();
    wrong.manifest_sha256 = "f".repeat(64);
    requests.push(wrong);
    let mut wrong = base.clone();
    wrong.guild_id = Some("1".into());
    wrong.delegated_user_id = Some("999".into());
    requests.push(wrong);
    let mut wrong = base.clone();
    wrong.provider = "external".into();
    requests.push(wrong);
    let mut wrong = base.clone();
    wrong.operation = Operation::Search;
    requests.push(wrong);
    for request in requests {
        assert_eq!(
            resource_post(
                &fixture,
                AUTHORIZE_RESOURCE_PATH,
                RESOURCE_TEST_TOKEN,
                &request
            )
            .await
            .status(),
            403
        );
    }
    std::fs::write(
        fixture.dir.path().join("access-gate.toml"),
        policy.replace(
            "enabled = true\nshadow = false\nallow_activation",
            "enabled = false\nshadow = false\nallow_activation",
        ),
    )
    .expect("disabled policy");
    assert_eq!(
        resource_post(
            &fixture,
            AUTHORIZE_RESOURCE_PATH,
            RESOURCE_TEST_TOKEN,
            &base
        )
        .await
        .status(),
        403
    );
}

fn request(user: Option<&str>, capability: &str, class: ActionClass) -> AuthorizeRequest {
    AuthorizeRequest {
        caller: "brain".into(),
        origin: Origin::DiscordMessage,
        user_id: user.map(str::to_owned),
        channel_id: None,
        dm: false,
        capability: capability.into(),
        class,
        internal: false,
        target_user_id: None,
        target_role_id: None,
        args_hash: "0".repeat(64),
        args_redacted: json!({"name":"Turnier","api_token":"hidden"})
            .as_object()
            .cloned(),
    }
}

async fn reason(fixture: &Fixture, request: &AuthorizeRequest) -> AuthorizeResponse {
    fixture
        .client
        .authorize(request)
        .await
        .expect("authorize answer")
}

fn checked(answer: &AuthorizeResponse, expected: Reason) {
    assert_eq!(answer.reason, expected, "{answer:?}");
    assert_eq!(answer.allowed, expected == Reason::Allowed, "{answer:?}");
    assert_eq!(answer.decision_id.len(), 32);
}

#[tokio::test]
async fn token_and_request_shape_are_enforced() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let wrong = GateClient::new(
        &format!("http://{}", fixture.addr),
        "general",
        Duration::from_secs(5),
    )
    .expect("client");
    let request = request(Some("101"), "discord.event.write", ActionClass::Write);
    assert!(matches!(
        wrong.authorize(&request).await,
        Err(GateError::Status(401))
    ));
    assert_eq!(
        wrong.verdict(&request).await,
        dl_access_gate::Verdict::Refused
    );
    let raw = reqwest::Client::new();
    for path in [
        dl_access_gate::ACCESS_PATH,
        dl_access_gate::AUTHORIZE_PATH,
        dl_access_gate::OUTCOME_PATH,
    ] {
        let status = raw
            .post(format!("http://{}{path}", fixture.addr))
            .json(&json!({}))
            .send()
            .await
            .expect("answer")
            .status();
        assert_eq!(status.as_u16(), 401, "{path}");
    }
    let malformed = AuthorizeRequest {
        args_hash: "XYZ".into(),
        ..request.clone()
    };
    assert!(matches!(
        fixture.client.authorize(&malformed).await,
        Err(GateError::Status(400))
    ));
    let answer = reason(&fixture, &request).await;
    checked(&answer, Reason::Allowed);
    for (path, body) in [
        (dl_access_gate::ACCESS_PATH, json!({"user_id":"0"})),
        (dl_access_gate::ACCESS_PATH, json!({"user_id":"abc"})),
        (
            dl_access_gate::ACCESS_PATH,
            json!({"user_id":"9223372036854775808"}),
        ),
        (
            dl_access_gate::OUTCOME_PATH,
            json!({"decision_id":"XYZ","caller":"brain","status":"ok"}),
        ),
        (
            dl_access_gate::OUTCOME_PATH,
            json!({"decision_id":answer.decision_id,"caller":"Brain","status":"ok"}),
        ),
    ] {
        let status = raw
            .post(format!("http://{}{path}", fixture.addr))
            .bearer_auth("gate-token")
            .json(&body)
            .send()
            .await
            .expect("answer")
            .status();
        assert_eq!(status.as_u16(), 400, "{path} {body}");
    }
    let outcome = fixture
        .client
        .outcome(&OutcomeRequest {
            decision_id: answer.decision_id,
            caller: "brain".into(),
            status: dl_access_gate::OutcomeStatus::Ok,
            detail: Some("x".repeat(5000)),
        })
        .await
        .expect("outcome answer");
    assert!(outcome.queued);
}

async fn stored(
    fixture: &Fixture,
    decision_id: &str,
) -> Option<(bool, String, Option<Value>, Option<String>)> {
    sqlx::query_as(
        "SELECT allowed, reason, args_redacted, outcome_detail FROM bot.access_gate_decisions WHERE decision_id = $1",
    )
    .bind(decision_id)
    .fetch_optional(fixture.db.pool())
    .await
    .expect("record query")
}

async fn stored_eventually(
    fixture: &Fixture,
    decision_id: &str,
    done: impl Fn(&(bool, String, Option<Value>, Option<String>)) -> bool,
) -> (bool, String, Option<Value>, Option<String>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(row) = stored(fixture, decision_id).await.filter(|row| done(row)) {
            return row;
        }
        assert!(
            Instant::now() < deadline,
            "record {decision_id} never arrived"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn allows_are_stored_before_the_answer_and_text_loses_nul() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let mut allowed = request(Some("101"), "discord.event.write", ActionClass::Write);
    allowed.args_redacted = json!({"na\u{0}me":"Tur\u{0}nier","list":["a\u{0}b"]})
        .as_object()
        .cloned();
    let answer = reason(&fixture, &allowed).await;
    checked(&answer, Reason::Allowed);
    let (is_allowed, why, args, _) = stored(&fixture, &answer.decision_id)
        .await
        .expect("allow row exists when the answer arrives");
    assert!(is_allowed);
    assert_eq!(why, "allowed");
    assert_eq!(args, Some(json!({"name":"Turnier","list":["ab"]})));
    fixture
        .client
        .outcome(&OutcomeRequest {
            decision_id: answer.decision_id.clone(),
            caller: "brain".into(),
            status: dl_access_gate::OutcomeStatus::Error,
            detail: Some(format!("a\u{0}{}", "x".repeat(5000))),
        })
        .await
        .expect("outcome answer");
    let (_, _, _, detail) =
        stored_eventually(&fixture, &answer.decision_id, |row| row.3.is_some()).await;
    let detail = detail.expect("detail");
    assert!(!detail.contains('\0'));
    assert_eq!(
        detail.chars().count(),
        dl_access_gate::MAX_OUTCOME_DETAIL_CHARS
    );
    let refused = reason(
        &fixture,
        &request(Some("100"), "discord.event.write", ActionClass::Write),
    )
    .await;
    checked(&refused, Reason::MissingRight);
    let (is_allowed, why, _, _) = stored_eventually(&fixture, &refused.decision_id, |_| true).await;
    assert!(!is_allowed);
    assert_eq!(why, "missing_right");
}

#[tokio::test]
async fn audit_outcome_is_durable_idempotent_and_privacy_lock_refuses() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let req = request(Some("101"), "discord.event.write", ActionClass::Write);
    let decision = reason(&fixture, &req).await;
    let mut outcome = OutcomeRequest {
        decision_id: decision.decision_id.clone(),
        caller: "brain".into(),
        status: dl_access_gate::OutcomeStatus::Ok,
        detail: Some("fixture".into()),
    };
    assert!(fixture.client.outcome(&outcome).await.unwrap().queued);
    assert_eq!(
        stored(&fixture, &decision.decision_id)
            .await
            .unwrap()
            .3
            .as_deref(),
        Some("fixture")
    );
    assert!(fixture.client.outcome(&outcome).await.unwrap().queued);
    outcome.detail = Some("conflict".into());
    assert!(!fixture.client.outcome(&outcome).await.unwrap().queued);
    sqlx::query(
        "INSERT INTO core.user_privacy(user_id,opted_out,updated_at) VALUES(101,true,now())",
    )
    .execute(fixture.db.pool())
    .await
    .unwrap();
    let denied = reason(&fixture, &req).await;
    checked(&denied, Reason::RecordUnavailable);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM bot.access_gate_decisions WHERE decision_id=$1")
            .bind(&denied.decision_id)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn late_allow_insert_stays_refused_without_receipt() {
    let fixture = fixture_with(Some(POLICY), true, options(CACHE_MS, LOOKUP_MS)).await;
    let mut lock = fixture.db.pool().begin().await.expect("lock transaction");
    sqlx::query("LOCK TABLE bot.access_gate_decisions IN SHARE MODE")
        .execute(&mut *lock)
        .await
        .expect("table lock");
    let answer = reason(
        &fixture,
        &request(Some("101"), "discord.event.write", ActionClass::Write),
    )
    .await;
    checked(&answer, Reason::RecordUnavailable);
    assert!(answer.confirm_required && answer.shadow && !answer.place_ok);
    assert!(stored(&fixture, &answer.decision_id).await.is_none());
    lock.commit().await.expect("release lock");
    let (is_allowed, why, _, _) =
        stored_eventually(&fixture, &answer.decision_id, |row| row.1 != "allowed").await;
    assert!(!is_allowed);
    assert_eq!(why, "record_unavailable");
    let state: String = sqlx::query_scalar(
        "SELECT delivery_state FROM bot.access_gate_decisions WHERE decision_id=$1",
    )
    .bind(&answer.decision_id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(state, "pending");
    let receipt = dl_access_gate::ReceiptRequest {
        decision_id: answer.decision_id,
        request: request(Some("101"), "discord.event.write", ActionClass::Write),
    };
    assert_eq!(
        resource_post(
            &fixture,
            dl_access_gate::RECEIPT_PATH,
            "gate-token",
            &receipt
        )
        .await
        .status(),
        403
    );
}

#[tokio::test]
async fn audit_receipt_is_exact_and_durable_and_old_clients_are_refused() {
    use dl_access_gate::{AuthorizeProposal, ReceiptRequest, RECEIPT_PATH};
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let req = request(Some("101"), "discord.event.write", ActionClass::Write);
    let proposal: AuthorizeProposal =
        resource_post(&fixture, dl_access_gate::AUTHORIZE_PATH, "gate-token", &req)
            .await
            .json()
            .await
            .unwrap();
    assert!(proposal.receipt_required);
    assert!(!proposal.decision.allowed);
    assert!(!proposal.decision.place_ok);
    let id = proposal.decision.decision_id;
    let pending = stored(&fixture, &id).await.unwrap();
    assert!(!pending.0);
    let mut receipt = ReceiptRequest {
        decision_id: id.clone(),
        request: req,
    };
    receipt.request.args_hash = "f".repeat(64);
    assert_eq!(
        resource_post(&fixture, RECEIPT_PATH, "gate-token", &receipt)
            .await
            .status(),
        403
    );
    receipt.request.args_hash = "0".repeat(64);
    let outcome = OutcomeRequest {
        decision_id: id.clone(),
        caller: "brain".into(),
        status: dl_access_gate::OutcomeStatus::Ok,
        detail: None,
    };
    assert!(!fixture.client.outcome(&outcome).await.unwrap().queued);
    for _ in 0..2 {
        let answer: AuthorizeResponse =
            resource_post(&fixture, RECEIPT_PATH, "gate-token", &receipt)
                .await
                .json()
                .await
                .unwrap();
        assert!(answer.allowed);
        assert_eq!(answer.decision_id, id);
    }
    assert!(fixture.client.outcome(&outcome).await.unwrap().queued);
    let state: String = sqlx::query_scalar(
        "SELECT delivery_state FROM bot.access_gate_decisions WHERE decision_id=$1",
    )
    .bind(&id)
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(state, "acknowledged");
}

#[tokio::test]
async fn receipt_rechecks_role_and_privacy_before_promoting_pending() {
    use dl_access_gate::{AuthorizeProposal, ReceiptRequest, RECEIPT_PATH};
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let req = request(Some("101"), "discord.event.write", ActionClass::Write);
    for privacy in [false, true] {
        let proposal: AuthorizeProposal =
            resource_post(&fixture, dl_access_gate::AUTHORIZE_PATH, "gate-token", &req)
                .await
                .json()
                .await
                .unwrap();
        assert!(proposal.receipt_required);
        let receipt = ReceiptRequest {
            decision_id: proposal.decision.decision_id,
            request: req.clone(),
        };
        if privacy {
            sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out,updated_at) VALUES(101,true,now())").execute(fixture.db.pool()).await.unwrap();
        } else {
            fixture
                .members
                .lock()
                .unwrap()
                .insert(101, json!({"user":{"id":"101"},"roles":["3"]}));
        }
        let answer: AuthorizeResponse =
            resource_post(&fixture, RECEIPT_PATH, "gate-token", &receipt)
                .await
                .json()
                .await
                .unwrap();
        assert!(!answer.allowed);
        assert_eq!(
            answer.reason,
            if privacy {
                Reason::RecordUnavailable
            } else {
                Reason::MissingRight
            }
        );
        assert!(!stored(&fixture, &receipt.decision_id).await.unwrap().0);
        fixture
            .members
            .lock()
            .unwrap()
            .insert(101, json!({"user":{"id":"101"},"roles":["3","5"]}));
    }
}

#[tokio::test]
async fn every_known_reason_passes_the_record_checks() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    for (index, reason) in Reason::KNOWN.into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO bot.access_gate_decisions (decision_id, caller, origin, dm, capability, class, internal, args_hash, allowed, reason, shadow, confirm_required, place_ok) VALUES ($1, 'brain', 'none', false, 'a.b', 'read', false, $2, $3, $4, true, false, false)",
        )
        .bind(format!("{index:032x}"))
        .bind("0".repeat(64))
        .bind(reason == Reason::Allowed)
        .bind(reason.as_str())
        .execute(fixture.db.pool())
        .await
        .unwrap_or_else(|error| panic!("{}: {error}", reason.as_str()));
    }
}

#[tokio::test]
async fn decision_timeout_refuses_with_confirmation() {
    let fixture = fixture_with(Some(POLICY), true, options(CACHE_MS, LOOKUP_MS)).await;
    let slow = AuthorizeRequest {
        target_user_id: Some("111".into()),
        ..request(Some("110"), "discord.moderation.read", ActionClass::Read)
    };
    let answer = reason(&fixture, &slow).await;
    checked(&answer, Reason::LookupFailed);
    assert!(answer.confirm_required && answer.shadow && !answer.place_ok);
}

#[tokio::test]
async fn decision_table() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let write = |user| request(Some(user), "discord.event.write", ActionClass::Write);
    checked(&reason(&fixture, &write("100")).await, Reason::MissingRight);
    checked(&reason(&fixture, &write("112")).await, Reason::MissingRight);
    let streamer = reason(&fixture, &write("101")).await;
    checked(&streamer, Reason::Allowed);
    assert!(streamer.confirm_required && streamer.shadow && streamer.place_ok);
    checked(&reason(&fixture, &write("104")).await, Reason::LookupFailed);
    checked(&reason(&fixture, &write("105")).await, Reason::NotMember);
    checked(
        &reason(
            &fixture,
            &AuthorizeRequest {
                origin: Origin::None,
                ..write("103")
            },
        )
        .await,
        Reason::NoIdentity,
    );
    checked(
        &reason(
            &fixture,
            &request(None, "knowledge.public.read", ActionClass::Read),
        )
        .await,
        Reason::Allowed,
    );
    checked(
        &reason(
            &fixture,
            &AuthorizeRequest {
                caller: "nobody".into(),
                ..write("101")
            },
        )
        .await,
        Reason::UnknownCaller,
    );
    checked(
        &reason(
            &fixture,
            &AuthorizeRequest {
                caller: "off".into(),
                ..write("101")
            },
        )
        .await,
        Reason::ConnectorDisabled,
    );
    let unmapped = |user| request(Some(user), "discord.unknown.thing", ActionClass::Write);
    checked(&reason(&fixture, &unmapped("106")).await, Reason::Unmapped);
    checked(&reason(&fixture, &unmapped("103")).await, Reason::Unmapped);
    checked(&reason(&fixture, &unmapped("999")).await, Reason::Unmapped);
    let owner_thing = |user| request(Some(user), "owner.thing", ActionClass::Destructive);
    checked(
        &reason(&fixture, &owner_thing("103")).await,
        Reason::OwnerOnly,
    );
    checked(
        &reason(&fixture, &owner_thing("999")).await,
        Reason::NotMember,
    );
}

#[tokio::test]
async fn hierarchy_refuses_equal_or_higher_targets() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let ban = |user: &str, target: Option<&str>, role: Option<&str>| AuthorizeRequest {
        target_user_id: target.map(str::to_owned),
        target_role_id: role.map(str::to_owned),
        ..request(
            Some(user),
            "discord.moderation.ban",
            ActionClass::Destructive,
        )
    };
    checked(
        &reason(&fixture, &ban("102", Some("103"), None)).await,
        Reason::Hierarchy,
    );
    checked(
        &reason(&fixture, &ban("102", Some("100"), None)).await,
        Reason::Allowed,
    );
    checked(
        &reason(&fixture, &ban("102", Some("105"), None)).await,
        Reason::Allowed,
    );
    checked(
        &reason(&fixture, &ban("102", Some("104"), None)).await,
        Reason::TargetLookupFailed,
    );
    checked(
        &reason(&fixture, &ban("103", Some("106"), None)).await,
        Reason::Hierarchy,
    );
    checked(
        &reason(&fixture, &ban("103", Some("999"), None)).await,
        Reason::Hierarchy,
    );
    checked(
        &reason(&fixture, &ban("102", None, Some("7"))).await,
        Reason::Hierarchy,
    );
    checked(
        &reason(&fixture, &ban("102", None, Some("6"))).await,
        Reason::Hierarchy,
    );
    checked(
        &reason(&fixture, &ban("102", None, Some("5"))).await,
        Reason::Allowed,
    );
    checked(
        &reason(&fixture, &ban("102", None, Some("77"))).await,
        Reason::TargetLookupFailed,
    );
    checked(
        &reason(&fixture, &ban("999", Some("103"), None)).await,
        Reason::NotMember,
    );
}

#[tokio::test]
async fn place_ok_follows_channel_visibility() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let internal = |channel: &str, dm: bool| AuthorizeRequest {
        channel_id: Some(channel.into()),
        dm,
        internal: true,
        ..request(Some("102"), "discord.moderation.read", ActionClass::Read)
    };
    for (channel, dm, expected) in [
        ("200", false, false),
        ("201", false, false),
        ("203", false, false),
        ("202", true, true),
        ("201", true, false),
    ] {
        let answer = reason(&fixture, &internal(channel, dm)).await;
        checked(&answer, Reason::Allowed);
        assert_eq!(answer.place_ok, expected, "{channel} {dm}");
        assert!(!answer.confirm_required);
        assert!(answer.shadow);
    }
    let unbound = AuthorizeRequest {
        capability: "discord.event.write".into(),
        ..internal("201", false)
    };
    let answer = reason(
        &fixture,
        &AuthorizeRequest {
            user_id: Some("103".into()),
            ..unbound
        },
    )
    .await;
    checked(&answer, Reason::MissingRight);
    assert!(!answer.place_ok);
}

#[tokio::test]
async fn access_answers_match_roles_and_fail_closed() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let access = |user: &str, channel: Option<&str>| AccessRequest {
        user_id: user.into(),
        channel_id: channel.map(str::to_owned),
    };
    let moderator = fixture
        .client
        .access(&access("103", Some("201")))
        .await
        .expect("access");
    assert!(moderator.member && !moderator.owner);
    assert!(moderator.permissions.contains(&"administrator".to_owned()));
    assert_eq!(moderator.top_role_position, 30);
    assert!(moderator
        .channel_permissions
        .is_some_and(|names| names.contains(&"view_channel".to_owned())));
    let base = fixture
        .client
        .access(&access("100", Some("201")))
        .await
        .expect("access");
    assert_eq!(base.permissions, ["view_channel"]);
    assert_eq!(base.channel_permissions, Some(Vec::new()));
    assert_eq!(base.role_ids, ["3"]);
    let hidden = fixture
        .client
        .access(&access("101", Some("201")))
        .await
        .expect("access");
    assert!(hidden.permissions.contains(&"manage_events".to_owned()));
    assert_eq!(hidden.channel_permissions, Some(Vec::new()));
    let owner = fixture
        .client
        .access(&access("999", None))
        .await
        .expect("access");
    assert_eq!(
        owner,
        AccessResponse {
            owner: true,
            ..AccessResponse::no_rights(MemberStatus::NotMember)
        }
    );
    for (user, status) in [
        ("104", MemberStatus::LookupFailed),
        ("105", MemberStatus::NotMember),
    ] {
        let answer = fixture
            .client
            .access(&access(user, None))
            .await
            .expect("access");
        assert_eq!(answer, AccessResponse::no_rights(status));
    }
}

#[tokio::test]
async fn role_removal_is_visible_without_cache_delay() {
    let cache_ms = 3_000;
    let fixture = fixture(Some(POLICY), true, cache_ms).await;
    let write = request(Some("101"), "discord.event.write", ActionClass::Write);
    checked(&reason(&fixture, &write).await, Reason::Allowed);
    fixture
        .members
        .lock()
        .expect("members")
        .insert(101, json!({"user":{"id":"101"},"roles":["3"]}));
    checked(&reason(&fixture, &write).await, Reason::MissingRight);
}

#[tokio::test]
async fn missing_file_or_recorder_never_allows() {
    let write = request(Some("101"), "discord.event.write", ActionClass::Write);
    let no_file = fixture(None, true, CACHE_MS).await;
    checked(
        &reason(&no_file, &write).await,
        Reason::AccessFileUnavailable,
    );
    let no_record = fixture(Some(POLICY), false, CACHE_MS).await;
    checked(&reason(&no_record, &write).await, Reason::RecordUnavailable);
    let mut refused = request(Some("100"), "discord.event.write", ActionClass::Write);
    refused.args_redacted = None;
    checked(&reason(&no_record, &refused).await, Reason::MissingRight);
}

async fn eventually(fixture: &Fixture, request: &AuthorizeRequest, expected: Reason) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if reason(fixture, request).await.reason == expected {
            return;
        }
        assert!(Instant::now() < deadline, "never reached {expected:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn malformed_or_missing_file_revokes_access() {
    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let file = fixture.dir.path().join("access-gate.toml");
    let write = request(Some("101"), "discord.event.write", ActionClass::Write);
    std::fs::write(
        &file,
        format!(
            "{}\n[capabilities.\"x\"]\npublic = true\nowner_only = true\n",
            POLICY.replace(
                "[connectors.brain]\nenabled = true",
                "[connectors.brain]\nenabled = false",
            )
        ),
    )
    .expect("bad policy");
    eventually(&fixture, &write, Reason::AccessFileUnavailable).await;
    std::fs::write(
        &file,
        POLICY.replace(
            "[connectors.brain]\nenabled = true",
            "[connectors.brain]\nenabled = false",
        ),
    )
    .expect("changed policy");
    eventually(&fixture, &write, Reason::ConnectorDisabled).await;
    std::fs::remove_file(&file).expect("remove policy");
    eventually(&fixture, &write, Reason::AccessFileUnavailable).await;
    std::fs::write(&file, POLICY).expect("restored policy");
    eventually(&fixture, &write, Reason::Allowed).await;
}

#[test]
fn shipped_access_file_is_valid() {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../config/access-gate.toml"
    ));
    let parsed = policy::parse(text).expect("shipped access file");
    assert!(parsed.connectors.values().all(|connector| connector.shadow));
    let event = parsed
        .capabilities
        .get("discord.event.write")
        .expect("event capability");
    assert_eq!(event.mask, named("manage_events") | named("create_events"));
    for bad in [
        "schema_version = 2",
        "schema_version = 1\nunknown = 1",
        "schema_version = 1\n[capabilities.\"a.b\"]\npermissions = [\"no_such_bit\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\narea = \"missing\"",
        "schema_version = 1\n[capabilities.\"a.b\"]\nroles = [\"abc\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\nroles = [\" 5\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\nroles = [\"05\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\nroles = [\"9223372036854775808\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\npublic = true\nroles = [\"5\"]",
        "schema_version = 1\n[capabilities.\"a.b\"]\npermissions = [\"administrator\"]",
    ] {
        assert!(policy::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn redaction_hides_secret_keys_and_bounds_size() {
    let value = json!({"name":"x","nested":[{"Api_Key":"s","note":"ok"}],"token":"s"});
    assert_eq!(
        record::bounded(value.as_object()),
        Some(
            json!({"name":"x","nested":[{"Api_Key":"[redacted]","note":"ok"}],"token":"[redacted]"})
        )
    );
    for key in [
        "auth",
        "session",
        "bearer",
        "pass",
        "pwd",
        "otp",
        "jwt",
        "signature",
    ] {
        let mut map = serde_json::Map::new();
        map.insert(key.into(), json!("sensitive"));
        assert_eq!(record::bounded(Some(&map)).unwrap()[key], "[redacted]");
    }
    let collision = json!({"nested":[{"ab":"one","a\u{0}b":"two"}]});
    assert_eq!(
        record::bounded(collision.as_object()),
        Some(json!({"redacted":true,"reason":"key_collision"}))
    );
    let big = json!({"text":"x".repeat(5000)});
    assert_eq!(
        record::bounded(big.as_object()).and_then(|value| value.get("truncated").cloned()),
        Some(json!(true))
    );
}

#[test]
fn gate_settings_are_off_when_missing_and_an_error_when_invalid() {
    let complete = options(CACHE_MS, DECISION_MS);
    let build = |options: &StartOptions| {
        GateSettings::from_options(PathBuf::from("access-gate.toml"), None, None, options)
    };
    assert!(matches!(build(&complete), Ok(Some(_))));
    assert!(matches!(
        build(&StartOptions {
            access_gate_reload_ms: None,
            ..complete.clone()
        }),
        Ok(None)
    ));
    for broken in [
        StartOptions {
            access_gate_retention_days: Some(0),
            ..complete.clone()
        },
        StartOptions {
            access_gate_cache_ttl_ms: Some(1),
            ..complete.clone()
        },
        StartOptions {
            access_gate_decision_timeout_ms: Some(LOOKUP_MS - 1),
            ..complete.clone()
        },
    ] {
        assert!(build(&broken).is_err());
    }
}

#[test]
fn reused_gate_token_stops_the_start() {
    let state = || {
        McpState::from_config(
            "bot-token".into(),
            Some("general".into()),
            &options(CACHE_MS, DECISION_MS),
        )
        .expect("state")
    };
    let gate_first = |public: &str, gate: &str| {
        state()
            .with_gate(Some(gate.into()), None)
            .and_then(|state| state.with_public_token(Some(public.into())))
    };
    let public_first = |public: &str, gate: &str| {
        state()
            .with_public_token(Some(public.into()))
            .and_then(|state| state.with_gate(Some(gate.into()), None))
    };
    for (public, gate) in [
        ("public", "public"),
        ("public", " public "),
        ("public", "general"),
        ("general", "gate"),
        ("public", " "),
        (" ", "gate"),
    ] {
        assert!(gate_first(public, gate).is_err(), "{public} {gate}");
        assert!(public_first(public, gate).is_err(), "{public} {gate}");
    }
    assert!(state().with_gate(Some("general".into()), None).is_err());
    assert!(state().with_gate(Some(" ".into()), None).is_err());
    assert!(gate_first("public", "gate").is_ok());
    assert!(public_first("public", "gate").is_ok());
}

fn row(decision_id: &str, id: Option<i64>, name: &str, args_hash: &str) -> record::Decision {
    let mut request = request(None, name, ActionClass::Read);
    request.caller = name.into();
    request.args_hash = args_hash.into();
    record::Decision {
        decision_id: decision_id.into(),
        request,
        user_id: id,
        channel_id: id,
        target_user_id: id,
        target_role_id: id,
        allowed: false,
        reason: Reason::Unmapped.as_str(),
        shadow: false,
        confirm_required: false,
        place_ok: false,
    }
}

#[tokio::test]
async fn wire_ids_and_names_follow_the_record_checks() {
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("throwaway test database");
    let pool = db.pool();
    let hash = "0".repeat(64);
    let mut rows = 0_u32;
    let mut stores = |id: Option<i64>, name: &str, decision_id: Option<&str>, args_hash: &str| {
        rows += 1;
        let decision_id = decision_id.map_or_else(|| format!("{rows:032x}"), str::to_owned);
        let decision = row(&decision_id, id, name, args_hash);
        async move { record::insert(pool, &decision).await.is_ok() }
    };
    for good in ["1", "9223372036854775807"] {
        let id = snowflake_id(good).and_then(|id| i64::try_from(id).ok());
        assert!(id.is_some(), "{good}");
        assert!(stores(id, "brain", None, &hash).await, "{good}");
    }
    for bad in [
        "",
        "0",
        "00",
        "012",
        "+12",
        " 12",
        "12 ",
        "-1",
        "9223372036854775808",
        "1a",
    ] {
        assert!(snowflake_id(bad).is_none(), "{bad}");
    }
    for unstorable in [0_i64, -1] {
        assert!(
            !stores(Some(unstorable), "brain", None, &hash).await,
            "{unstorable}"
        );
    }
    let longest = "a".repeat(dl_access_gate::MAX_NAME_CHARS);
    for good in [longest.as_str(), "a.b-c_1"] {
        assert!(name_ok(good), "{good}");
        assert!(stores(None, good, None, &hash).await, "{good}");
    }
    for bad in [
        String::new(),
        format!("{longest}a"),
        "A".into(),
        "a b".into(),
        "\u{e4}".into(),
    ] {
        assert!(!name_ok(&bad), "{bad}");
        assert!(!stores(None, &bad, None, &hash).await, "{bad}");
    }
    let upper_id = "A".repeat(32);
    let upper_hash = "A".repeat(64);
    assert!(!lower_hex(&upper_id, 32) && !lower_hex(&upper_hash, 64));
    assert!(!stores(None, "brain", Some(&upper_id), &hash).await);
    assert!(!stores(None, "brain", None, &upper_hash).await);
    assert!(!stores(None, "brain", Some(&"a".repeat(31)), &hash).await);
}

#[test]
fn every_discord_permission_bit_has_a_name() {
    let known = bits::all_known();
    let serenity = serenity::all::Permissions::all().bits();
    assert_eq!(serenity & !known, 0, "serenity knows a bit without a name");
    let highest = 63 - known.leading_zeros();
    for bit in (0..=highest).filter(|bit| !RETIRED_BITS.contains(bit)) {
        let names = bits::names(1 << bit);
        assert!(
            names.len() == 1 && !names[0].starts_with("bit_"),
            "bit {bit} has no name"
        );
        assert_eq!(bits::bit(&names[0]), Some(1 << bit));
    }
    let admin = permission_names(ADMIN);
    assert_eq!(admin, bits::names(known));
    assert!(admin.contains(&"set_voice_channel_status".to_owned()));
    assert_eq!(bits::bit("view_channel"), Some(VIEW));
    assert_eq!(bits::bit("send_messages"), Some(SEND));
    assert_eq!(bits::bit("read_message_history"), Some(HISTORY));
    assert_eq!(bits::bit("administrator"), Some(ADMIN));
    assert_eq!(
        [
            "send_tts_messages",
            "embed_links",
            "attach_files",
            "mention_everyone"
        ]
        .iter()
        .fold(0, |mask, name| mask | named(name)),
        SEND_DEPENDENT
    );
}

#[test]
fn direct_message_audience_must_be_exactly_one_recipient() {
    assert!(decide::dm_with(
        &json!({"type":1,"recipients":[{"id":"102"}]}),
        102
    ));
    assert!(!decide::dm_with(
        &json!({"type":1,"recipients":[{"id":"102"},{"id":"103"}]}),
        102
    ));
    assert!(!decide::dm_with(
        &json!({"type":1,"recipients":[{"id":"103"}]}),
        102
    ));
    assert!(!decide::dm_with(
        &json!({"type":3,"recipients":[{"id":"102"}]}),
        102
    ));
}

fn probe(base: u64) -> Access {
    Access {
        user_id: Some(100),
        guild: "1".into(),
        roles: vec!["3".into()],
        base,
        timed_out: false,
        top_position: 1,
    }
}

#[test]
fn implicit_denies_follow_view_and_send() {
    let events = named("manage_events");
    let base = VIEW | SEND | SEND_DEPENDENT | events;
    let channel = |deny: u64| json!({"id":"9","guild_id":"1","permission_overwrites":[{"id":"1","type":0,"deny":deny.to_string(),"allow":"0"}]});
    assert_eq!(effective_permissions(&channel(0), &probe(base)), Some(base));
    assert_eq!(effective_permissions(&channel(VIEW), &probe(base)), Some(0));
    assert_eq!(
        effective_permissions(&channel(SEND), &probe(base)),
        Some(VIEW | events)
    );
    assert_eq!(
        effective_permissions(&channel(VIEW), &probe(base | ADMIN)),
        Some(u64::MAX)
    );
}

#[test]
fn contract_numbers_and_reasons_follow_the_code() {
    let contract = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/dl-access-gate/CONTRACT.md"
    ));
    for expected in [
        "guild channel disclosure is denied".into(),
        "pending records stay refused".into(),
        format!(
            "cut at {} characters",
            dl_access_gate::MAX_OUTCOME_DETAIL_CHARS
        ),
        format!(
            "more than {} bytes are stored as a size marker",
            dl_access_gate::MAX_REDACTED_ARGS_BYTES
        ),
        format!(
            "names are 1 to {} characters",
            dl_access_gate::MAX_NAME_CHARS
        ),
        format!("### `POST {}`", dl_access_gate::ACCESS_PATH),
        format!("### `POST {}`", dl_access_gate::AUTHORIZE_PATH),
        format!("### `POST {}`", dl_access_gate::OUTCOME_PATH),
    ] {
        assert!(contract.contains(&expected), "CONTRACT.md lacks {expected}");
    }
    let migration = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/dl-central-db/migrations/20261110180000_access_gate_decisions.sql"
    ));
    for expected in [
        format!("Above {} bytes", dl_access_gate::MAX_REDACTED_ARGS_BYTES),
        format!(
            "cut to {} characters",
            dl_access_gate::MAX_OUTCOME_DETAIL_CHARS
        ),
        format!("BETWEEN 1 AND {}", dl_access_gate::MAX_OUTCOME_DETAIL_CHARS),
        format!("[a-z0-9._-]{{1,{}}}$'", dl_access_gate::MAX_NAME_CHARS),
    ] {
        assert!(migration.contains(&expected), "migration lacks {expected}");
    }
    for reason in Reason::KNOWN {
        assert!(
            migration.contains(&format!("'{}'", reason.as_str())),
            "migration lacks reason {}",
            reason.as_str()
        );
        let row = format!("| `{}` |", reason.as_str());
        assert!(contract.contains(&row), "CONTRACT.md lacks reason {row}");
    }
}
