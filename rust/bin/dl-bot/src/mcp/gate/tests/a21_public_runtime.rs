use super::*;
use a21_brain_contracts::{resource_authority as ra,RequestDeadline};
use a21_brain_policy::resource_authority::{ResourceAuthorityClient,RuntimePermit};
use a21_brain_job::knowledge_ingest::{Manifest,pg_projection as pg,public_render::{ReviewedCatalogue,ReviewedPage}};
use sha2::{Digest,Sha256};

async fn grant(origin:&str,token:&'static str,req:ra::RuntimeRequest)->RuntimePermit {
    let origin=origin.to_owned();
    tokio::task::spawn_blocking(move|| ResourceAuthorityClient::new(&origin,token.into()).unwrap()
        .authorize_runtime(req,&RequestDeadline::after(Duration::from_secs(4))).unwrap()).await.unwrap()
}
pub(super) async fn exercise(f:&Fixture,request:&ra::ResourceRequest,manifest:&Manifest,legacy_reader:&sqlx::PgPool) {
    use ra::{RuntimeOperation as O,Stage as S};
    let owner=f.db.pool();
    pg::install_retirement_fixture(owner).await.unwrap();
    pg::install_public_runtime_fixture(owner).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM brain_knowledge.public_active").fetch_one(legacy_reader).await.unwrap(),0);
    sqlx::raw_sql("CREATE ROLE a21_pub_worker LOGIN PASSWORD 'fixture-pub-worker';
      CREATE ROLE a21_route_worker LOGIN PASSWORD 'fixture-route-worker';
      GRANT USAGE ON SCHEMA brain_authority TO a21_pub_worker,a21_route_worker;
      GRANT EXECUTE ON FUNCTION brain_authority.publish_runtime_public(text,text,text,text,text),brain_authority.apply_projection_retirement(text,text,text,text,text) TO a21_pub_worker;
      GRANT EXECUTE ON FUNCTION brain_authority.read_runtime_public(text,text,text,text,text,text,text),brain_authority.runtime_bound(text,text) TO a21_route_worker;").execute(owner).await.unwrap();
    let worker=sqlx::postgres::PgPoolOptions::new().connect_with((*owner.connect_options()).clone().username("a21_pub_worker").password("fixture-pub-worker")).await.unwrap();
    let reader=sqlx::postgres::PgPoolOptions::new().connect_with((*owner.connect_options()).clone().username("a21_route_worker").password("fixture-route-worker")).await.unwrap();
    let route="/docs/fixture";let alias=manifest.entries[0].public_id.as_deref().unwrap();
    let catalogue=ReviewedCatalogue::new("https://example.invalid",vec![ReviewedPage{path:route.into(),title:"Synthetic fixture".into(),description:"Synthetic".into(),anchors:Default::default(),links:Default::default()}]).unwrap();
    let resource=request.resources.iter().find(|r|r.resource_id==manifest.entries[0].resource_id).unwrap().clone();
    let origin=format!("http://{}",f.addr);
    let make=|id:&str,op:O,stage:S,generation:u64,method:&str| {
        let (purpose,recipient,destination)=match op {
            O::PublicPublish=>("public-knowledge-publication","public-route-store","isolated-storage"),
            O::PublicRoute=>("public-knowledge-route","http-public","local-http"),
            _=>("projection-retirement","projection-store","isolated-storage"),
        };
        let mut req=ra::RuntimeRequest{schema_version:ra::AUTHORITY_VERSION,request_id:id.into(),session_id:"a21-public-runtime".into(),binding:ra::RuntimeBinding{operation:op,stage,service:op.service().unwrap().into(),purpose:purpose.into(),recipient:recipient.into(),provider:"local-only".into(),destination:destination.into(),model:None},resources:vec![ra::RuntimeResource{resource:resource.clone(),generation}],release_id:request.release_id.clone(),manifest_sha256:request.manifest_sha256.clone(),payload_sha256:String::new(),human_actor_sha256:None};
        let payload=if op==O::Invalidate {serde_json::to_string(&json!({"operation":op,"release_id":req.release_id,"resource_id":resource.resource_id,"revision":1,"content_sha256":resource.revision_sha256,"manifest_sha256":req.manifest_sha256,"generation":generation,"session_id":req.session_id,"request_id":req.request_id})).unwrap()}
        else {pg::public_runtime_payload(&req,method,route,alias,1,&catalogue).unwrap()};
        req.payload_sha256=hex::encode(Sha256::digest(payload.as_bytes()));
        (req,payload)
    };
    let pre=grant(&origin,ROUTE_TEST_TOKEN,make("before",O::PublicRoute,S::Prefilter,0,"GET").0).await;
    let deliver=grant(&origin,ROUTE_TEST_TOKEN,make("before",O::PublicRoute,S::Deliver,0,"GET").0).await;
    assert!(pg::render_runtime_public(&reader,&pre,&deliver,"GET",route,alias,1,&catalogue).await.is_err());
    let (r,payload)=make("publish",O::PublicPublish,S::Effect,0,"PUBLISH");
    let p=grant(&origin,PUBLISHER_TEST_TOKEN,r).await;
    pg::publish_runtime_public(&worker,&p,&payload).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM brain_knowledge.public_active").fetch_one(legacy_reader).await.unwrap(),0);
    let pre=grant(&origin,ROUTE_TEST_TOKEN,make("read",O::PublicRoute,S::Prefilter,0,"GET").0).await;
    let deliver=grant(&origin,ROUTE_TEST_TOKEN,make("read",O::PublicRoute,S::Deliver,0,"GET").0).await;
    let html=pg::render_runtime_public(&reader,&pre,&deliver,"GET",route,alias,1,&catalogue).await.unwrap().unwrap();
    assert!(html.contains("Synthetic document 0000")&&!html.contains("0001"));
    assert!(pg::render_runtime_public(&reader,&pre,&deliver,"GET",route,alias,1,&catalogue).await.is_err());
    let pre=grant(&origin,ROUTE_TEST_TOKEN,make("head",O::PublicRoute,S::Prefilter,0,"HEAD").0).await;
    let deliver=grant(&origin,ROUTE_TEST_TOKEN,make("head",O::PublicRoute,S::Deliver,0,"HEAD").0).await;
    assert!(pg::render_runtime_public(&reader,&pre,&deliver,"HEAD",route,alias,1,&catalogue).await.unwrap().is_none());
    let pre=grant(&origin,ROUTE_TEST_TOKEN,make("stale",O::PublicRoute,S::Prefilter,0,"GET").0).await;
    let deliver=grant(&origin,ROUTE_TEST_TOKEN,make("stale",O::PublicRoute,S::Deliver,0,"GET").0).await;
    let invalid=grant(&origin,LIFECYCLE_TEST_TOKEN,make("invalidate-public",O::Invalidate,S::Effect,0,"").0).await;
    pg::retire_authorized(&worker,&invalid,1).await.unwrap();
    assert!(pg::render_runtime_public(&reader,&pre,&deliver,"GET",route,alias,1,&catalogue).await.is_err());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM brain_knowledge.public_active").fetch_one(legacy_reader).await.unwrap(),0);
    assert!(sqlx::query("SELECT body FROM brain_knowledge.public_documents").execute(&reader).await.is_err());
    assert!(f.sent.lock().unwrap().is_empty());
    reader.close().await;worker.close().await;
}
