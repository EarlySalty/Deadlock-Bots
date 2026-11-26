//! Real router/session/DB/Discord adapter and Mux, loopback-only fixture APIs.
use super::*;
use super::super::{Members, LocalCentral, a_media_consumer::Lifecycle, c_media_wiring, fanout};
use axum::{body::{Body,to_bytes},http::Request as HttpRequest};
use serde_json::{json,Value};
use std::sync::atomic::{AtomicUsize,Ordering};
use tower::ServiceExt;

#[tokio::test(flavor="multi_thread",worker_threads=4)]
async fn studio_local_host_auth_and_fanout(){
    let db=dl_central_db::test_pool().await.unwrap();let pool=db.pool().clone();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true),('456','99',false)").execute(&pool).await.unwrap();
    let calls=Arc::new(AtomicUsize::new(0));let external=Arc::new(AtomicUsize::new(0));
    let counts=calls.clone();let effects=external.clone();
    let simulator=Router::new().fallback(move |req:Request| {
        let counts=counts.clone();let effects=effects.clone();
        async move{
            let path=req.uri().path().to_string();
            match path.as_str(){
                "/internal/v1/discord/initiate"=>{
                    if req.headers().get("X-Internal-Token").and_then(|v|v.to_str().ok())!=Some("fixture-relay-token-only-aaaaaaaaaaa"){return StatusCode::FORBIDDEN.into_response()}
                    counts.fetch_add(1,Ordering::SeqCst);
                    Json(json!({"authorize_url":"https://discord.com/oauth2/authorize?state=fixture","state_id":"fixture"})).into_response()
                }
                "/internal/v1/discord/consume-result"=>{
                    if req.headers().get("X-Internal-Token").and_then(|v|v.to_str().ok())!=Some("fixture-relay-token-only-aaaaaaaaaaa"){return StatusCode::FORBIDDEN.into_response()}
                    counts.fetch_add(1,Ordering::SeqCst);
                    Json(json!({"discord_id":"42","discord_name":"Fixture"})).into_response()
                }
                _ if path.ends_with("/guilds/123/members/42")=>{
                    let mut value=serde_json::to_value(serenity::all::Member::default()).unwrap();
                    value["user"]["id"]=json!("42");value["user"]["username"]=json!("Fixture");value["roles"]=json!([]);
                    Json(value).into_response()
                }
                _=>{effects.fetch_add(1,Ordering::SeqCst);(StatusCode::NOT_FOUND,Json(json!({"code":10007,"message":"fixture not found"}))).into_response()}
            }
        }
    });
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr=listener.local_addr().unwrap();
    let server=tokio::spawn(async move{axum::serve(listener,simulator).await.unwrap()});
    let discord=dl_discord::DiscordAdapter::local_simulator(addr);
    let members=Arc::new(Members{discord:discord.clone(),guild:"123".into(),read_roles:vec![],membership_slots:Arc::new(tokio::sync::Semaphore::new(16))});
    let authority=Arc::new(e::pg::PgAuthority::new(pool.clone(),tokio::runtime::Handle::current(),members.clone(),"123".into()).unwrap());
    let dir=tempfile::tempdir().unwrap();let store=e::store::Store::new(dir.path().join("private"),10_000_000,50_000_000).unwrap();
    let worker=Arc::new(e::worker::MediaWorker{store:store.clone(),probe:e::probe::Sandbox{timeout_seconds:30}});
    let resolver=Arc::new(c_media_wiring::Resolver{worker:worker.clone(),authority:authority.clone(),links:None});
    let guild=Snowflake::try_from("123".to_string()).unwrap();
    let central=Arc::new(LocalCentral{pool:pool.clone(),guild:guild.clone(),handle:tokio::runtime::Handle::current()});
    let lifecycle=Lifecycle{authority:authority.clone(),store,orphan_ttl:3600,upload_ttl:3600};
    let runtime=Runtime{guild:"123".into(),pool:pool.clone(),discord:discord.clone(),members,authority,worker,resolver,central,lifecycle:lifecycle.clone(),enabled:true};
    let origin="https://admin.deutsche-deadlock-community.de";
    let h=Host{runtime:runtime.clone(),relay:dl_webcore::dashboard::DashboardClient::new(format!("http://{addr}"),Some("fixture-relay-token-only-aaaaaaaaaaa".into()),None),origin:origin.into(),editorial:true};
    let user=build(Host{origin:USER_ORIGIN.into(),editorial:false,..h.clone()},None).unwrap();
    let app=build(h,Some((Arc::new(e::export::Signer::new(vec![7;32]).unwrap()),10_000_000))).unwrap();
    let req=|method:&str,path:&str,cookie:&str,csrf:&str,origin:&str,body:Value|{
        HttpRequest::builder().method(method).uri(path).header("Host",if origin==USER_ORIGIN {"deutsche-deadlock-community.de"}else{"admin.deutsche-deadlock-community.de"}).header("Cookie",cookie).header("X-CSRF-Token",csrf).header("Origin",origin).header("Content-Type","application/json").body(Body::from(body.to_string())).unwrap()
    };
    let boot="/api/community-clips/v1/guilds/123/dashboard";
    assert_eq!(app.clone().oneshot(req("GET",boot,"","","",Value::Null)).await.unwrap().status(),StatusCode::UNAUTHORIZED);
    let login=app.clone().oneshot(req("GET","/community-clips/login","","","",Value::Null)).await.unwrap();
    assert!(login.status().is_redirection());
    let nonce=login.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let callback="/community-clips/oauth-complete?state_id=fixture";
    let bad=app.clone().oneshot(req("GET",callback,"","","",Value::Null)).await.unwrap();
    assert_eq!(bad.status(),StatusCode::FORBIDDEN);
    let complete=app.clone().oneshot(req("GET",callback,&nonce,"","",Value::Null)).await.unwrap();
    assert!(complete.status().is_redirection());
    let session=complete.headers().get_all("set-cookie").iter().find_map(|v|v.to_str().ok().filter(|v|v.starts_with("__Host-ccs_session="))).unwrap().split(';').next().unwrap().to_string();
    assert_eq!(app.clone().oneshot(req("GET",callback,&nonce,"","",Value::Null)).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(calls.load(Ordering::SeqCst),2);
    let response=app.clone().oneshot(req("GET",boot,&session,"","",Value::Null)).await.unwrap();
    assert_eq!(response.status(),StatusCode::OK);
    let data:Value=serde_json::from_slice(&to_bytes(response.into_body(),65536).await.unwrap()).unwrap();let csrf=data["data"]["csrf_token"].as_str().unwrap();
    let stored:String=sqlx::query_scalar("SELECT csrf_token FROM community_clips.admin_sessions WHERE guild_id='123'").fetch_one(&pool).await.unwrap();
    assert_ne!(stored,csrf);
    assert_eq!(stored,csrf_hash(csrf));
    assert_eq!(user.clone().oneshot(req("GET","/community-clips/session",&session,"",USER_ORIGIN,Value::Null)).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(user.clone().oneshot(req("GET",boot,&session,"",USER_ORIGIN,Value::Null)).await.unwrap().status(),StatusCode::NOT_FOUND);
    assert_eq!(app.clone().oneshot(req("GET","/community-clips/self/status",&session,"","",Value::Null)).await.unwrap().status(),StatusCode::NOT_FOUND);
    assert!(permitted_origin(USER_ORIGIN,USER_ORIGIN,false));
    assert!(!permitted_origin(USER_ORIGIN,USER_ORIGIN,true));
    assert!(!permitted_origin("https://example.invalid","https://other.invalid",true));
    assert!(!canonical_origin("https://example.invalid/path"));
    let create="/api/community-clips/v1/guilds/123/projects";
    assert_eq!(app.clone().oneshot(req("POST",create,&session,"",origin,json!({"title":"blocked"}))).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(app.clone().oneshot(req("POST",create,&session,csrf,"https://example.invalid",json!({"title":"blocked"}))).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert!(!app.clone().oneshot(req("GET","/api/community-clips/v1/guilds/456/dashboard",&session,"","",Value::Null)).await.unwrap().status().is_success());
    assert_eq!(app.clone().oneshot(req("GET","/community-clips/owner/config",&session,"","",Value::Null)).await.unwrap().status(),StatusCode::OK);
    let project=Uuid::new_v4();let pid=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','published')").bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,privacy,public_url,idempotency_key) VALUES('123',$1,$2,repeat('a',64),'fixture','public','public','https://example.invalid/fixture','fixture')").bind(pid).bind(project).execute(&pool).await.unwrap();
    let event=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES('123',$1,'fixture','publication.public',$2)").bind(event).bind(json!({"publication_id":pid})).execute(&pool).await.unwrap();
    let mux=fanout::Mux::new(pool.clone(),discord.clone(),lifecycle.clone());
    let worker=a::worker::Worker::new(pool.clone());
    assert!(worker.run_once(&guild,&mux).await.unwrap());
    let receipts:Vec<String>=sqlx::query_scalar("SELECT consumer FROM community_clips.delivery_log WHERE guild_id='123' AND event_id=$1 ORDER BY consumer").bind(event).fetch_all(&pool).await.unwrap();
    assert_eq!(receipts,vec!["community-clips-fanout-v1","community-clips-ledger","community-clips-media-retention"]);
    assert!(!worker.run_once(&guild,&mux).await.unwrap());
    // No Discord effects are triggered by unverified events.
    let denied=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES('123',$1,'fixture','discord.announce',$2)").bind(denied).bind(json!({"publication_id":Uuid::new_v4()})).execute(&pool).await.unwrap();
    worker.run_once(&guild,&mux).await.unwrap();
    assert!(!sqlx::query_scalar::<_,bool>("SELECT delivered_at IS NOT NULL FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1").bind(denied).fetch_one(&pool).await.unwrap());
    assert_eq!(external.load(Ordering::SeqCst),0);
    sqlx::query("SELECT community_clips.erase_identity('discord:42')").execute(&pool).await.unwrap();
    assert!(!app.oneshot(req("GET",boot,&session,"","",Value::Null)).await.unwrap().status().is_success());
    server.abort();
}
