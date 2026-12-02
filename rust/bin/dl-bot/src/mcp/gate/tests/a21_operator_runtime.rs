use super::*;
use a21_brain_contracts::{resource_authority as ra,RequestDeadline};
use a21_brain_policy::resource_authority::{ResourceAuthorityClient,RuntimePermit};
use a21_brain_job::knowledge_ingest::{Manifest,pg_projection as pg};
use sha2::{Digest,Sha256};

async fn grant(origin:&str,token:&'static str,req:ra::RuntimeRequest)->RuntimePermit {
    let origin=origin.to_owned();
    tokio::task::spawn_blocking(move|| ResourceAuthorityClient::new(&origin,token.into()).unwrap()
        .authorize_runtime(req,&RequestDeadline::after(Duration::from_secs(4))).unwrap()).await.unwrap()
}
async fn generation(owner:&sqlx::PgPool,resource:&str)->u64 {
    let g:Option<i64>=sqlx::query_scalar("SELECT generation FROM brain_authority.resource_lifecycle WHERE resource_id=$1").bind(resource).fetch_optional(owner).await.unwrap();
    g.unwrap_or(0) as u64
}
fn operator(id:&str,stage:ra::Stage,resource:&ra::ResourceBinding,generation:u64,request:&ra::ResourceRequest,revision:u64)->ra::RuntimeRequest {
    let op=ra::RuntimeOperation::Operator;
    let mut req=ra::RuntimeRequest{schema_version:ra::AUTHORITY_VERSION,request_id:id.into(),session_id:"a21-operator-runtime".into(),binding:ra::RuntimeBinding{operation:op,stage,service:op.service().unwrap().into(),purpose:"internal-knowledge-operator".into(),recipient:"local-operator".into(),provider:"local-only".into(),destination:"local-unix".into(),model:None},resources:vec![ra::RuntimeResource{resource:resource.clone(),generation}],release_id:request.release_id.clone(),manifest_sha256:request.manifest_sha256.clone(),payload_sha256:String::new(),human_actor_sha256:None};
    req.payload_sha256=hex::encode(Sha256::digest(pg::operator_runtime_payload(&req,revision).unwrap().as_bytes()));
    req
}
fn retirement(op:ra::RuntimeOperation,id:&str,resource:&ra::ResourceBinding,generation:u64,request:&ra::ResourceRequest)->ra::RuntimeRequest {
    let mut r=ra::RuntimeRequest{schema_version:ra::AUTHORITY_VERSION,request_id:id.into(),session_id:"a21-operator-runtime".into(),binding:ra::RuntimeBinding{operation:op,stage:ra::Stage::Effect,service:op.service().unwrap().into(),purpose:"projection-retirement".into(),recipient:"projection-store".into(),provider:"local-only".into(),destination:"isolated-storage".into(),model:None},resources:vec![ra::RuntimeResource{resource:resource.clone(),generation}],release_id:request.release_id.clone(),manifest_sha256:request.manifest_sha256.clone(),payload_sha256:String::new(),human_actor_sha256:None};
    let payload=serde_json::to_string(&json!({"operation":op,"release_id":r.release_id,"resource_id":resource.resource_id,"revision":1,"content_sha256":resource.revision_sha256,"manifest_sha256":r.manifest_sha256,"generation":generation,"session_id":r.session_id,"request_id":r.request_id})).unwrap();
    r.payload_sha256=hex::encode(Sha256::digest(payload.as_bytes()));
    r
}
async fn chain(origin:&str,id:&str,resource:&ra::ResourceBinding,generation:u64,request:&ra::ResourceRequest)->[RuntimePermit;3] {
    use ra::Stage as S;
    [grant(origin,OPERATOR_TEST_TOKEN,operator(id,S::Prefilter,resource,generation,request,1)).await,
     grant(origin,OPERATOR_TEST_TOKEN,operator(id,S::Materialize,resource,generation,request,1)).await,
     grant(origin,OPERATOR_TEST_TOKEN,operator(id,S::Deliver,resource,generation,request,1)).await]
}
async fn read(reader:&sqlx::PgPool,p:[&RuntimePermit;3])->Result<pg::OperatorExcerpt,String> {
    pg::read_runtime_operator(reader,p,1).await.map_err(|e|e.to_string())
}
pub(super) async fn exercise(f:&Fixture,request:&ra::ResourceRequest,manifest:&Manifest) {
    use ra::{RuntimeOperation as O,Stage as S};
    let owner=f.db.pool();
    pg::install_operator_runtime_fixture(owner).await.unwrap();
    sqlx::raw_sql("CREATE ROLE a21_operator_worker LOGIN PASSWORD 'fixture-operator-worker';
      GRANT USAGE ON SCHEMA brain_authority TO a21_operator_worker;
      GRANT EXECUTE ON FUNCTION brain_authority.read_runtime_operator(text,text,text,text,text,text,text,text,text) TO a21_operator_worker;").execute(owner).await.unwrap();
    let reader=sqlx::postgres::PgPoolOptions::new().connect_with((*owner.connect_options()).clone().username("a21_operator_worker").password("fixture-operator-worker")).await.unwrap();
    let retirer=sqlx::postgres::PgPoolOptions::new().connect_with((*owner.connect_options()).clone().username("a21_pub_worker").password("fixture-pub-worker")).await.unwrap();
    let origin=format!("http://{}",f.addr);
    let find=|i:usize| request.resources.iter().find(|r|r.resource_id==manifest.entries[i].resource_id).unwrap().clone();
    let (public,private)=(find(0),find(1));
    let canary="Synthetic document 0001";
    assert!(sqlx::query("SELECT record_json FROM brain_knowledge.protected_documents").execute(&reader).await.is_err());

    let base=operator("refused",S::Prefilter,&private,0,request,1);
    let status=|token:&'static str,req:ra::RuntimeRequest| async move {resource_post(f,dl_access_gate::resource::RUNTIME_AUTHORIZE_PATH,token,&req).await.status().as_u16()};
    assert_eq!(status(NATIVE_TEST_TOKEN,base.clone()).await,401);
    assert_eq!(status(ROUTE_TEST_TOKEN,base.clone()).await,401);
    let mut foreign_release=base.clone();foreign_release.release_id="foreign-release".into();
    let mut foreign_purpose=base.clone();foreign_purpose.binding.purpose="public-knowledge-route".into();
    let mut foreign_recipient=base.clone();foreign_recipient.binding.recipient="http-public".into();
    let mut unknown=base.clone();unknown.resources[0].resource.resource_id="deadlock.synthetic.absent".into();
    let mut stale=base.clone();stale.resources[0].resource.revision_sha256="0".repeat(64);
    for r in [foreign_release,foreign_purpose,foreign_recipient,unknown,stale] {
        assert_eq!(status(OPERATOR_TEST_TOKEN,r).await,403);
    }
    let mut citation=operator("public-cites-internal",S::Prefilter,&private,0,request,1);
    citation.binding.operation=O::PublicRoute;citation.binding.service=O::PublicRoute.service().unwrap().into();
    citation.binding.purpose="public-knowledge-route".into();citation.binding.recipient="http-public".into();citation.binding.destination="local-http".into();
    assert_eq!(status(ROUTE_TEST_TOKEN,citation).await,403);

    let wrong_class=chain(&origin,"operator-public",&public,generation(owner,&public.resource_id).await,request).await;
    let class_error=read(&reader,wrong_class.each_ref()).await.unwrap_err();
    let ok=chain(&origin,"operator-read",&private,0,request).await;
    let mixed=chain(&origin,"operator-mixed",&private,0,request).await;
    let mixed_error=read(&reader,[&ok[0],&mixed[1],&mixed[2]]).await.unwrap_err();
    assert_eq!(mixed_error,class_error);
    assert!(!class_error.contains(canary)&&!class_error.contains(&private.resource_id)&&!class_error.contains(&public.resource_id));
    let excerpt=read(&reader,ok.each_ref()).await.unwrap();
    assert_eq!((excerpt.resource_id.as_str(),excerpt.revision),(private.resource_id.as_str(),1));
    assert!(excerpt.body.contains(canary)&&!excerpt.body.contains("0000"));
    assert_eq!(read(&reader,ok.each_ref()).await.unwrap_err(),class_error);

    let pending=chain(&origin,"operator-revoked",&private,0,request).await;
    let invalid=grant(&origin,LIFECYCLE_TEST_TOKEN,retirement(O::Invalidate,"invalidate-operator",&private,0,request)).await;
    pg::retire_authorized(&retirer,&invalid,1).await.unwrap();
    assert_eq!(read(&reader,pending.each_ref()).await.unwrap_err(),class_error);
    assert_eq!(status(OPERATOR_TEST_TOKEN,operator("after-invalidate-stale",S::Prefilter,&private,0,request,1)).await,403);
    let current=generation(owner,&private.resource_id).await;
    assert_eq!(current,1);
    let refreshed=chain(&origin,"operator-after-invalidate",&private,current,request).await;
    assert!(read(&reader,refreshed.each_ref()).await.unwrap().body.contains(canary));
    let withdrawn=chain(&origin,"operator-withdrawn",&private,current,request).await;
    let withdraw=grant(&origin,LIFECYCLE_TEST_TOKEN,retirement(O::Withdraw,"withdraw-operator",&private,current,request)).await;
    pg::retire_authorized(&retirer,&withdraw,1).await.unwrap();
    assert_eq!(read(&reader,withdrawn.each_ref()).await.unwrap_err(),class_error);
    let after=generation(owner,&private.resource_id).await;
    assert_eq!(after,2);
    assert_eq!(status(OPERATOR_TEST_TOKEN,operator("after-withdraw",S::Prefilter,&private,after,request,1)).await,403);
    let left:i64=sqlx::query_scalar("SELECT count(*) FROM brain_knowledge.protected_documents WHERE resource_id=$1").bind(&private.resource_id).fetch_one(owner).await.unwrap();
    assert_eq!(left,0);
    let consumed:i64=sqlx::query_scalar("SELECT count(*) FROM brain_authority.permit WHERE runtime_consumed_xid IS NOT NULL AND runtime_wire::jsonb->'binding'->>'operation'='operator'").fetch_one(owner).await.unwrap();
    assert_eq!(consumed,6);
    assert!(f.sent.lock().unwrap().is_empty());
    reader.close().await;retirer.close().await;
}
