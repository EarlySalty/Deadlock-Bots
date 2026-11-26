use super::*;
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
const BROWSER_TEST_TOKEN: &str = "synthetic-browser-test-token-0000000";
const BROWSER_REVIEW_TOKEN: &str = "synthetic-browser-review-token-0000";
const BROWSER_ATTEST_KEY: &str = "synthetic-browser-attest-key-00000000";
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
    fixture_inner(policy, recorder, options, false).await
}

async fn fixture_inner(
    policy: Option<&str>,
    recorder: bool,
    options: StartOptions,
    projected: bool,
) -> Fixture {
    let members: Members = Arc::new(StdMutex::new(base_members()));
    let mock_members = members.clone();
    let messages = Arc::new(StdMutex::new(HashMap::<String, Value>::new()));
    let mock_messages = messages.clone();
    let sent = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let mock_sent = sent.clone();
    let lose_send_ack = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mock_lose = lose_send_ack.clone();
    let mock = Router::new().fallback(move |request: axum::extract::Request| {
        let members = mock_members.clone();
        let messages = mock_messages.clone();
        let sent = mock_sent.clone();
        let lose = mock_lose.clone();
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
                return axum::Json(json!({"payload_sha256":hex::encode(Sha256::digest(&bytes)), "receipt_id":"a".repeat(32)})).into_response();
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
    sqlx::raw_sql(include_str!("runtime_fence.sql"))
        .execute(&pool)
        .await
        .expect("runtime authority schema");
    if projected {
        seed_projected(&pool).await;
    }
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
    sqlx::raw_sql(include_str!("browser_session_fence.sql"))
        .execute(&pool)
        .await
        .expect("browser session fence");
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
        .with_browser_attest_key(Some(BROWSER_ATTEST_KEY.into()))
        .unwrap()
        .with_runtime_gate(
            "company-brain-dashboard-browser",
            Some(BROWSER_TEST_TOKEN.into()),
        )
        .unwrap()
        .with_runtime_gate(
            "company-brain-review-browser",
            Some(BROWSER_REVIEW_TOKEN.into()),
        )
        .unwrap()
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
        let status = provider_post(&fixture, &bad).await.status();
        // A generation mismatch is a rejected durable claim (unknown, never accepted).
        if key == "generation" {
            assert_eq!(status, 200);
        } else {
            assert_eq!(status, 403, "{key}");
        }
    }
    let mut changed = req.clone();
    changed.metrics[0].value = 18;
    changed.request.payload_sha256 = hex::encode(Sha256::digest(changed.payload().unwrap()));
    assert_eq!(provider_post(&fixture, &changed).await.status(), 403);
    for resource in ["fixture.small", "fixture.secret", "fixture.private"] {
        assert_eq!(
            provider_post(&fixture, &provider_request("provider-denied", resource))
                .await
                .status(),
            403
        );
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

fn browser_policy() -> String {
    human_runtime_policy()
        .replace(
            "company-brain-dashboard-human",
            "company-brain-dashboard-browser",
        )
        .replace(
            "company-brain-operator-human",
            "company-brain-operator-browser",
        )
        .replace("company-brain-review-human", "company-brain-review-browser")
}

fn browser_proof(
    id: &str,
    session: &str,
    csrf: &str,
    user: u64,
    op: dl_access_gate::resource::RuntimeOperation,
) -> dl_access_gate::resource::RuntimeBrowserProof {
    use dl_access_gate::resource::*;
    use sha2::{Digest, Sha256};
    let mut request = native_request(id);
    let hash = hex::encode(Sha256::digest(session));
    request.session_id = format!("dashboard.{hash}");
    request.human_actor_sha256 = Some(hex::encode(Sha256::digest(format!(
        "company-brain-browser-v1:{hash}:{user}"
    ))));
    request.binding.operation = op;
    request.binding.stage = if op == RuntimeOperation::Review {
        Stage::Effect
    } else {
        Stage::Prefilter
    };
    request.binding.service = op.browser_service().unwrap().into();
    request.binding.recipient = "human-actor".into();
    RuntimeBrowserProof {
        request,
        session_token: session.into(),
        csrf_token: csrf.into(),
    }
}

async fn seed_browser_session(
    fixture: &Fixture,
    proof: &dl_access_gate::resource::RuntimeBrowserProof,
    user: u64,
    signed: bool,
    expired: bool,
) {
    use sha2::{Digest, Sha256};
    let now = chrono::Utc::now().timestamp();
    let attestation = if signed {
        dl_webcore::session::SessionCodec::new(Some(BROWSER_ATTEST_KEY.into())).sign(
            &std::collections::BTreeMap::from([
                ("kind".into(), json!("company-brain-browser-v1")),
                ("user_id".into(), json!(user.to_string())),
                (
                    "session_sha256".into(),
                    json!(hex::encode(Sha256::digest(&proof.session_token))),
                ),
                (
                    "csrf_sha256".into(),
                    json!(hex::encode(Sha256::digest(&proof.csrf_token))),
                ),
                ("exp".into(), json!(now + 3600)),
            ]),
        )
    } else {
        None
    };
    let data = json!({"user_id":user,"username":"fixture","display_name":"fixture","reason":"fixture","access_level":"full","csrf_token":proof.csrf_token,"created_at":now,"last_seen_at":now,"expires_at":if expired{now-1}else{now+3600},"oauth_attestation":attestation});
    dl_central_db::kv::set(
        fixture.db.pool(),
        "dl_dashboard_admin_session",
        &proof.session_token,
        &data.to_string(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn browser_authority_live_session_actor_and_revocation() {
    use dl_access_gate::resource::*;
    let fixture = fixture(Some(&browser_policy()), true, CACHE_MS).await;
    let session = "s".repeat(43);
    let csrf = "z".repeat(43);
    let proof = browser_proof(
        "browser-one",
        &session,
        &csrf,
        102,
        RuntimeOperation::Dashboard,
    );
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            NATIVE_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        401
    );
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    seed_browser_session(&fixture, &proof, 102, false, false).await;
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    seed_browser_session(&fixture, &proof, 102, true, true).await;
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_TEST_TOKEN,
            &proof
        )
        .await
        .status(),
        403
    );
    seed_browser_session(&fixture, &proof, 102, true, false).await;
    let mut changed = proof.clone();
    changed.csrf_token = "d".repeat(43);
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_TEST_TOKEN,
            &changed
        )
        .await
        .status(),
        403
    );
    changed = proof.clone();
    changed.request.human_actor_sha256 = Some("d".repeat(64));
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_TEST_TOKEN,
            &changed
        )
        .await
        .status(),
        403
    );
    let response = resource_post(
        &fixture,
        BROWSER_RUNTIME_AUTHORIZE_PATH,
        BROWSER_TEST_TOKEN,
        &proof,
    )
    .await;
    assert_eq!(response.status(), 200);
    let d: RuntimeDecision = response.json().await.unwrap();
    assert!(d.matches_at(&proof.request, chrono::Utc::now().timestamp_millis() as u64));
    let wire = serde_json::to_string(&proof.request).unwrap();
    assert!(!wire.contains(&session));
    assert!(!wire.contains(&csrf));
    dl_central_db::kv::delete(fixture.db.pool(), "dl_dashboard_admin_session", &session)
        .await
        .unwrap();
    let consumed: bool = sqlx::query_scalar("SELECT brain_authority.consume_runtime($1,$2,$3,$4)")
        .bind(&d.decision_id)
        .bind(&d.policy_epoch)
        .bind(&d.policy_digest)
        .bind(&wire)
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert!(!consumed);
    let review = browser_proof(
        "browser-review",
        &"r".repeat(43),
        &"t".repeat(43),
        102,
        RuntimeOperation::Review,
    );
    seed_browser_session(&fixture, &review, 102, true, false).await;
    let response = resource_post(
        &fixture,
        BROWSER_RUNTIME_AUTHORIZE_PATH,
        BROWSER_REVIEW_TOKEN,
        &review,
    )
    .await;
    assert_eq!(response.status(), 200);
    let d: RuntimeDecision = response.json().await.unwrap();
    let wire = serde_json::to_string(&review.request).unwrap();
    let mut tx = fixture.db.pool().begin().await.unwrap();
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
    tx.commit().await.unwrap();
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_REVIEW_TOKEN,
            &review
        )
        .await
        .status(),
        403
    );
    let mut wrong = review.clone();
    wrong.request.request_id = "browser-wrong-session".into();
    wrong.session_token = session;
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_REVIEW_TOKEN,
            &wrong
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
    let mut revoked = review;
    revoked.request.request_id = "browser-revoked".into();
    assert_eq!(
        resource_post(
            &fixture,
            BROWSER_RUNTIME_AUTHORIZE_PATH,
            BROWSER_REVIEW_TOKEN,
            &revoked
        )
        .await
        .status(),
        403
    );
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
    let fixture = fixture_inner(Some(&policy), true, options(CACHE_MS, DECISION_MS), true).await;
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
async fn allows_are_stored_before_the_answer_with_minimized_audit_content() {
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
    assert_eq!(args, Some(json!({"withheld":true})));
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
    use sha2::{Digest, Sha256};
    let expected = format!(
        "access-gate-outcome-v1\0a{}",
        "x".repeat(dl_access_gate::MAX_OUTCOME_DETAIL_CHARS - 1)
    );
    assert_eq!(
        detail,
        format!(
            "sha256:{}",
            hex::encode(Sha256::digest(expected.as_bytes()))
        )
    );
    assert!(!detail.contains(&"x".repeat(8)));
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
    use sha2::{Digest, Sha256};
    let expected = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(b"access-gate-outcome-v1\0fixture"))
    );
    assert_eq!(
        stored(&fixture, &decision.decision_id)
            .await
            .expect("stored audit")
            .3
            .as_deref(),
        Some(expected.as_str())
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
    outcome.detail = Some("fixture".into());
    assert!(!fixture.client.outcome(&outcome).await.unwrap().queued);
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
async fn audit_final_http_reply_loss_stays_refused_and_receipt_recovers() {
    use dl_access_gate::{AuthorizeProposal, ReceiptRequest, AUTHORIZE_PATH, RECEIPT_PATH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn read_post(stream: &mut tokio::net::TcpStream, path: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        let (header_end, body_len) = loop {
            let mut chunk = [0u8; 1024];
            let n = stream.read(&mut chunk).await.expect("read HTTP request");
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
            assert!(bytes.len() < 32768);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let header = std::str::from_utf8(&bytes[..end]).expect("HTTP headers");
                assert_eq!(
                    header.lines().next(),
                    Some(format!("POST {path} HTTP/1.1").as_str())
                );
                let length = header
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then_some(value.trim())
                    })
                    .expect("bounded Content-Length")
                    .parse::<usize>()
                    .expect("length");
                assert!(length < 16384);
                break (end + 4, length);
            }
        };
        while bytes.len() < header_end + body_len {
            let mut chunk = [0u8; 1024];
            let n = stream.read(&mut chunk).await.expect("read HTTP body");
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
            assert!(bytes.len() <= header_end + body_len);
        }
        assert_eq!(bytes.len(), header_end + body_len);
        bytes.split_off(header_end)
    }

    let fixture = fixture(Some(POLICY), true, CACHE_MS).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("relay listener");
    let addr = listener.local_addr().expect("relay address");
    let target = fixture.addr;
    let relay = tokio::spawn(async move {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("relay HTTP");
        let (mut first, _) = listener.accept().await.expect("proposal connection");
        let request = read_post(&mut first, AUTHORIZE_PATH).await;
        let proposal = http
            .post(format!("http://{target}{AUTHORIZE_PATH}"))
            .bearer_auth("gate-token")
            .header("content-type", "application/json")
            .body(request)
            .send()
            .await
            .expect("actual Gate proposal");
        assert_eq!(proposal.status(), StatusCode::OK);
        let body = proposal.bytes().await.expect("actual proposal body");
        let parsed: AuthorizeProposal = serde_json::from_slice(&body).expect("proposal");
        assert!(parsed.receipt_required && !parsed.decision.allowed);
        let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        first
            .write_all(headers.as_bytes())
            .await
            .expect("forward headers");
        first
            .write_all(&body)
            .await
            .expect("forward pending proposal");
        first.shutdown().await.expect("close first connection");
        drop(first);
        let (mut second, _) = listener.accept().await.expect("receipt connection");
        let request = read_post(&mut second, RECEIPT_PATH).await;
        let receipt: ReceiptRequest = serde_json::from_slice(&request).expect("exact receipt");
        assert_eq!(receipt.decision_id, parsed.decision.decision_id);
        let final_answer = http
            .post(format!("http://{target}{RECEIPT_PATH}"))
            .bearer_auth("gate-token")
            .header("content-type", "application/json")
            .body(request)
            .send()
            .await
            .expect("actual Gate final response");
        assert_eq!(final_answer.status(), StatusCode::OK);
        let actual: AuthorizeResponse = final_answer.json().await.expect("actual final response");
        assert!(actual.allowed);
        assert_eq!(actual.decision_id, receipt.decision_id);
        // The upstream response has been produced after its actual COMMIT.
        // Drop the downstream TCP connection without sending any response bytes.
        drop(second);
        receipt
    });
    let client = GateClient::new(
        &format!("http://{addr}"),
        "gate-token",
        Duration::from_secs(10),
    )
    .expect("actual Gate client");
    let req = request(Some("101"), "discord.event.write", ActionClass::Write);
    assert_eq!(client.verdict(&req).await, dl_access_gate::Verdict::Refused);
    let receipt = tokio::time::timeout(Duration::from_secs(10), relay)
        .await
        .expect("relay completed")
        .expect("observed actual receipt");
    let state: (String, bool, bool) = sqlx::query_as(
        "SELECT delivery_state,allowed,outcome IS NULL FROM bot.access_gate_decisions WHERE decision_id=$1",
    ).bind(&receipt.decision_id).fetch_one(fixture.db.pool()).await.expect("committed receipt");
    assert_eq!(state, ("acknowledged".into(), true, true));
    let mut changed = receipt.clone();
    changed.request.args_hash = "f".repeat(64);
    assert_eq!(
        resource_post(&fixture, RECEIPT_PATH, "gate-token", &changed)
            .await
            .status(),
        403
    );
    let recovered: AuthorizeResponse =
        resource_post(&fixture, RECEIPT_PATH, "gate-token", &receipt)
            .await
            .json()
            .await
            .expect("exact receipt recovery");
    assert!(recovered.allowed);
    assert_eq!(recovered.decision_id, receipt.decision_id);
    // A formerly acknowledged receipt still cannot authorize after role removal.
    fixture
        .members
        .lock()
        .expect("member state")
        .insert(101, json!({"user":{"id":"101"},"roles":["3"]}));
    let refused: AuthorizeResponse = resource_post(&fixture, RECEIPT_PATH, "gate-token", &receipt)
        .await
        .json()
        .await
        .expect("fresh policy refusal");
    assert!(!refused.allowed);
    assert_eq!(refused.reason, Reason::MissingRight);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM bot.access_gate_decisions WHERE outcome IS NOT NULL",
    )
    .fetch_one(fixture.db.pool())
    .await
    .expect("no execution evidence");
    assert_eq!(count, 0);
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
fn audit_minimization_hides_arbitrary_keys_values_and_bounds_size() {
    for value in [
        json!({"name":"third-party","nested":[{"Api_Key":"s","note":"<@42>"}],"token":"s"}),
        json!({"42":{"ordinary":"sensitive"}}),
        json!({"nested":[{"ab":"one","a\u{0}b":"two"}]}),
        json!({"text":"x".repeat(5000)}),
    ] {
        assert_eq!(
            record::bounded(value.as_object()),
            Some(json!({"withheld":true}))
        );
    }
    assert_eq!(record::bounded(None), None);
    assert_eq!(record::bounded_detail(Some("\0".into())), None);
    assert_eq!(
        record::bounded_detail(Some("a\0b".into())),
        record::bounded_detail(Some("ab".into()))
    );
    assert_ne!(
        record::bounded_detail(Some("a".into())),
        record::bounded_detail(Some("b".into()))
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
