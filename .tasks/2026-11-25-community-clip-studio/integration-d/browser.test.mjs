import test from 'node:test';
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {readFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {resolve} from 'node:path';
import {randomUUID} from 'node:crypto';
const require=createRequire(import.meta.url);
const {chromium}=require('/opt/playwright-test/node_modules/playwright-core');
const assets=new URL('../../../service/static/community-clips/',import.meta.url);
const id=n=>'00000000-0000-4000-8000-'+String(n).padStart(12,'0');
const guild='123',base='/api/community-clips/v1/guilds/'+guild;
const response=(res,data,status=200)=>{res.writeHead(status,{'Content-Type':'application/json','Cache-Control':'no-store'});res.end(JSON.stringify(status===200?{data,request_id:'fixture'}:{code:status===409?'conflict':'fixture',request_id:'fixture',current_revision:data?.current_revision}));};
function fixture(){
  const p={project_id:id(10),guild_id:guild,title:'Fixture project',state:'ready',revision:1,items:[
    {item_id:id(21),clip_id:id(11),position:1,included:true,note:'',revision:1},{item_id:id(22),clip_id:id(12),position:2,included:true,note:'',revision:1}]};
  const clips=[11,12].map((n,i)=>({clip_id:id(n),guild_id:guild,source_id:'fixture-'+n,grant_id:id(40),credit:{name:'Fixture Creator '+n,platform:'twitch'},source:{title:i?'Clip B':'Clip A <img src=x onerror=alert(1)>',created_at:'2026-11-25T00:00:00Z',duration_ms:30000,width:1920,height:1080},provider:'twitch',creator_id:'twitch:123',rights:'active',editorial:'inbox',asset:'ready',revision:1}));
  const f={p,clips,uploads:[{upload_id:id(50),kind:'final_video',project_revision:1,size_bytes:'1234'}],exports:[],publications:[],calls:[],receipts:new Map(),media:false,loseNext:false,roleDowngrade:false,chunkLost:false,uploadOffset:0};
  const server=createServer(async(req,res)=>{
    try{
      const url=new URL(req.url,'http://127.0.0.1');const pathname=url.pathname;
      if(pathname.startsWith('/community-clips/'+guild+'/')){
        const asset=pathname.split('/').pop()||'index.html';
        const types={'index.html':'text/html','studio.css':'text/css','studio.mjs':'text/javascript','api.mjs':'text/javascript','ops.html':'text/html','ops.mjs':'text/javascript','delta_web_control.mjs':'text/javascript','delta_web_media_retry.mjs':'text/javascript','delta_web_vote_manage.mjs':'text/javascript'};
        if(!types[asset]){res.writeHead(404).end();return;}
        res.writeHead(200,{'Content-Type':types[asset],'Content-Security-Policy':"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; media-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"});
        res.end(await readFile(new URL(asset,assets)));return;
      }
      if(pathname==='/community-clips/review'&&req.method==='GET')return response(res,{items:f.reviewed?[]:[{operation_id:id(95),reviewed:!!f.persistedReview,committed:false}]});
      if(pathname==='/community-clips/review/'+id(95)+'/approve'&&req.method==='POST'){
        assert.equal(req.headers['x-csrf-token'],'fixture');
        const body=JSON.parse(Buffer.concat(await Array.fromAsync(req)).toString());assert.equal(body.confirmed_deadlock,!f.persistedReview);
        f.reviewed=true;return response(res,{clip_id:id(96)});
      }
      if(pathname==='/community-clips/owner/config'&&req.method==='GET')return response(res,{revision:7,config:{submit_channel_id:'123456789012345678',announce_channel_id:'223456789012345678',license_url:'https://fixture.invalid/license',poll_hours:24,max_upload_bytes:1234}});
      if(pathname==='/community-clips/owner/uncertain')return response(res,{items:[]});
      if(pathname==='/community-clips/review/web'&&req.method==='GET')return response(res,{items:[]});
      if(pathname==='/community-clips/studio/vote/api/contests'&&req.method==='GET')return response(res,{publications:[],policies:[]});
      if(pathname==='/community-clips/owner/dlq')return response(res,{items:[]});
      if(pathname==='/community-clips/owner/config'&&req.method==='POST'){
        assert.equal(req.headers['x-csrf-token'],'fixture');f.ownerMutation=JSON.parse(Buffer.concat(await Array.fromAsync(req)).toString());return response(res,{revision:8});
      }
      if(!pathname.startsWith(base+'/')){res.writeHead(404).end();return;}
      const path=pathname.slice(base.length);
      const edit=!f.roleDowngrade&&!String(req.headers.cookie||'').includes('reader=1');
      if(req.method==='GET'){
        if(path==='/dashboard/events'){f.sseHits=(f.sseHits||0)+1;if(f.sseDenied)return response(res,null,503);res.writeHead(200,{'Content-Type':'text/event-stream','Cache-Control':'no-store'});res.end('retry: 1000\nevent: refresh\ndata: {}\n\n');return;}
        if(path==='/dashboard'&&f.dashboardUnavailable)return response(res,null,503);
        if(path==='/dashboard')return response(res,{guild_id:guild,enabled:true,revision:1,csrf_token:'fixture',media_ready:f.media,target_channels:['fixture-channel'],community_pitch:'Fixture pitch',invite_url:'https://fixture.invalid/invite',standard_hashtags:['#Deadlock'],capabilities:{read:true,edit,download:edit,publish:edit,vote:edit,review:edit,approve:edit,configure:!!f.owner&&edit}});
        if(path.startsWith('/dashboard/receipts/'))return response(res,{committed:f.receipts.has(path.split('/').pop())});
        if(path==='/clips'){const filter=url.searchParams.get('editorial'),search=url.searchParams.get('search'),tag=url.searchParams.get('tag');f.lastSearch=search;return response(res,{items:f.clips.filter(c=>(!filter||c.editorial===filter)&&(!search||c.source.title.toLowerCase().includes(search.toLowerCase()))&&(!tag||c.tags?.includes(tag))),next_cursor:null});}
        if(path==='/projects')return response(res,{items:[f.p],next_cursor:null});
        if(path==='/dashboard/projects/'+p.project_id)return response(res,{project:f.p,clips:f.clips,exports:f.exports,uploads:f.uploads,publications:f.publications});
        return response(res,null,404);
      }
      if(req.method==='HEAD'&&path.endsWith('/uploads/'+id(60))){if(!edit)return res.writeHead(403).end();return res.writeHead(200,{'Upload-Offset':String(f.uploadOffset)}).end();}
      if(!edit)return response(res,null,403);
      assert.equal(req.headers['x-csrf-token'],'fixture');assert.ok(req.headers['idempotency-key']);
      let raw=Buffer.concat(await Array.fromAsync(req));let b;
      if(req.headers['content-type']==='application/offset+octet-stream')b=raw;else b=JSON.parse(raw.toString()||'{}');
      const key=req.headers['idempotency-key'];f.calls.push({path,method:req.method,key,body:b});
      if(f.receipts.has(key))return response(res,f.receipts.get(key));
      let data;
      if(path.endsWith('/items/reorder')){
        if(b.revision!==p.revision)return response(res,{current_revision:p.revision},409);
        assert.deepEqual([...b.item_ids].sort(),p.items.map(i=>i.item_id).sort());p.items=b.item_ids.map((id,n)=>{const i=p.items.find(x=>x.item_id===id);if(i.position!==n+1)i.revision++;return {...i,position:n+1};});p.revision++;data=p;
      }else if(path.startsWith('/project-items/')){
        const i=p.items.find(x=>x.item_id===path.split('/').pop());if(!i||i.revision!==b.revision)return response(res,{current_revision:i?.revision},409);
        i.note=b.note;i.included=b.included;i.revision++;p.revision++;data=i;
      }else if(path.endsWith('/annotations')){
        const c=f.clips.find(x=>x.clip_id===path.split('/')[2]);assert.equal(c.revision,b.revision);c.tags=b.tags;c.clip_note=b.clip_note;c.revision++;data=c;
      }else if(path==='/clips/bulk'){
        for(const row of b.clips){const c=f.clips.find(x=>x.clip_id===row.clip_id);assert.equal(c.revision,row.revision);c.editorial=b.action==='save'?'saved':'rejected';c.revision++;}
        data={items:f.clips};
      }else if(path.endsWith('/responsible')){
        assert.equal(b.revision,p.revision);p.responsible_id=b.responsible_id;p.revision++;data=p;
      }else if(path.endsWith('/actions')){
        const c=f.clips.find(x=>x.clip_id===path.split('/')[2]);if(c.revision!==b.revision)return response(res,{current_revision:c.revision},409);
        c.editorial=b.action==='save'?'saved':b.action==='reject'?'rejected':'inbox';c.revision++;data=c;
      }else if(path.endsWith('/uploads')){
        data={upload_id:id(60),offset:0,chunk_bytes:4};
      }else if(path.endsWith('/uploads/'+id(60))&&req.method==='PATCH'){
        assert.equal(Number(req.headers['upload-offset']),f.uploadOffset);f.uploadOffset+=raw.length;data={offset:f.uploadOffset};
        if(f.chunkLost){f.chunkLost=false;return response(res,null,503);}
      }else if(path.endsWith('/uploads/'+id(60)+'/complete')){
        f.uploads.push({upload_id:id(60),kind:'final_video',project_revision:p.revision,size_bytes:String(f.uploadOffset)});data={upload_id:id(60)};
      }else if(path.endsWith('/publish')){
        assert.equal(b.revision,p.revision);assert.deepEqual(b.confirmed_item_ids,p.items.filter(i=>i.included).map(i=>i.item_id));assert.equal(b.target_channel_ref,'fixture-channel');
        assert.deepEqual(b.checklist,{credits:true,pitch:true,content_review:true});
        p.state='publishing';p.revision++;
        data={publication_id:id(70),state:'queued',privacy:'private',public_url:null,candidates:[]};f.publications.push(data);
      }else return response(res,null,404);
      data=structuredClone(data);f.receipts.set(key,data);
      if(f.loseNext){f.loseNext=false;return response(res,null,503);}
      response(res,data);
    }catch(e){f.error=e;res.writeHead(500).end();}
  });
  return {...f,model:f,server};
}
async function setup(t,{media=false}={}){
  const {model:f,server}=fixture();f.media=media;
  await new Promise(r=>server.listen(0,'127.0.0.1',r));const origin='http://127.0.0.1:'+server.address().port;
  const browser=await chromium.launch({headless:true,args:['--no-sandbox','--disable-dev-shm-usage','--disable-background-networking','--disable-default-apps','--disable-sync','--no-first-run']});
  t.after(async()=>{await browser.close();await new Promise(r=>server.close(r));assert.ifError(f.error);});
  async function page({reader=false,mobile=false,live=false}={}){
    const ctx=await browser.newContext({viewport:mobile?{width:390,height:844}:{width:1280,height:900}});
    if(reader)await ctx.addCookies([{name:'reader',value:'1',url:origin}]);
    await ctx.route('**/*',route=>new URL(route.request().url()).origin===origin?route.continue():route.abort());
    const p=await ctx.newPage();const errors=[];p.on('pageerror',e=>errors.push(e.message));p.on('dialog',d=>d.accept());
    if(!live)await p.addInitScript(()=>{window.EventSource=undefined;});
    const diagnostics=[];p.on('console',m=>{if(m.type()==='error')diagnostics.push(m.text());});p.on('response',r=>{if(r.status()>=400)diagnostics.push(r.status()+' '+new URL(r.url()).pathname);});
    await p.goto(origin+'/community-clips/'+guild+'/');try{await p.getByRole('heading',{name:'Clip-Pool'}).waitFor({timeout:5000});}catch(e){throw new Error('startup: '+JSON.stringify({body:await p.locator('body').innerText(),errors,diagnostics,serverError:String(f.error||'')}),{cause:e});}
    t.after(()=>{assert.deepEqual(errors,[]);});
    return p;
  }
  return {f,page,origin};
}
async function open(p){await p.getByRole('button',{name:'Fixture project · ready'}).click();await p.getByText('Revision 1 · ready',{exact:true}).waitFor();}
test('read-only, mobile layout, no HTML injection, keyboard and direct denial', {timeout:45000}, async t=>{
  const {page}=await setup(t);
  const p=await page({reader:true,mobile:true});await open(p);
  assert.equal(await p.getByText('Nur Lesezugriff').count(),1);
  assert.equal(await p.getByRole('button',{name:'Aufheben',exact:true}).first().isEnabled(),false);
  assert.equal(await p.getByRole('button',{name:'Projekt speichern'}).isEnabled(),false);
  assert.equal(await p.getByRole('button',{name:'Veröffentlichung beauftragen'}).isEnabled(),false);
  assert.equal(await p.locator('img').count(),0);assert.equal(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await p.getByLabel('Streamer-ID').focus();await p.keyboard.press('Tab');assert.equal(await p.getByLabel('Redaktion').evaluate(e=>e===document.activeElement),true);
  const denied=await p.evaluate(async base=>{const r=await fetch(base+'/projects',{method:'POST',headers:{'X-CSRF-Token':'fixture','Idempotency-Key':crypto.randomUUID(),'Content-Type':'application/json'},body:'{"title":"forbidden"}'});return r.status;},base);
  assert.equal(denied,403);
});
test('two browser sessions: concurrent reorder conflict and refresh', {timeout:45000},async t=>{
  const {page,f}=await setup(t);
  const a=await page(),b=await page();await open(a);await open(b);
  await a.getByRole('button',{name:'Nach unten',exact:true}).first().click();
  await a.getByText('Revision 2 · ready',{exact:true}).waitFor();
  await b.getByRole('button',{name:'Nach unten',exact:true}).first().click();
  await b.getByText('Konflikt oder geänderte Rechte.',{exact:false}).waitFor();
  await b.getByText('Revision 2 · ready',{exact:true}).waitFor();
  assert.deepEqual(f.p.items.map(i=>i.item_id),[id(22),id(21)]);
  assert.equal(f.calls.filter(c=>c.path.endsWith('/items/reorder')).length,2);
  assert.equal(f.calls.filter(c=>c.path.endsWith('/items/reorder'))[1].body.revision,1);
});
test('lost ACK retries with same key and reload recovers server state', {timeout:45000},async t=>{
  const {page,f}=await setup(t);const p=await page();
  f.loseNext=true;await p.getByRole('button',{name:'Aufheben',exact:true}).first().click();
  await p.getByText('Ergebnis ungewiss.',{exact:false}).waitFor();
  await p.getByRole('button',{name:'Ungewisse Anfrage erneut prüfen'}).click();
  await p.getByText('Änderung bestätigt.').waitFor();
  assert.equal(f.calls[0].key,f.calls[1].key);assert.deepEqual(f.calls[0].body,f.calls[1].body);
  await p.reload();await p.getByText('twitch · saved · active · ready',{exact:false}).waitFor();
  assert.equal(f.clips[0].revision,2);
});
test('media fixture: resumable chunks, final form and confirmed public status', {timeout:60000},async t=>{
  const {page,f}=await setup(t,{media:true});const p=await page();await open(p);
  f.chunkLost=true;
  await p.getByLabel('Finales MP4').setInputFiles({name:'fixture.mp4',mimeType:'video/mp4',buffer:Buffer.from('12345678')});
  await p.getByRole('button',{name:'Datei laden / fortsetzen'}).first().click();
  await p.getByText('Upload nicht bestätigt.',{exact:false}).waitFor();
  await p.getByRole('button',{name:'Datei laden / fortsetzen'}).first().click();
  await p.getByText('Upload abgeschlossen;', {exact:false}).waitFor();
  assert.equal(f.uploadOffset,8);assert.equal(f.calls.filter(c=>c.method==='PATCH'&&c.path.includes('/uploads/')).length,2);
  await p.getByLabel('Verifiziertes Video',{exact:true}).selectOption(id(60));
  await p.getByLabel('Zielkanal (Allowlist)').selectOption('fixture-channel');
  for(const label of ['Enthaltene Clips und Reihenfolge bestätigt','Credits im Video geprüft','Community-Pitch im Video geprüft','Musik, Rechte, Qualität und Inhalt geprüft'])await p.getByLabel(label,{exact:true}).check();
  await p.getByRole('button',{name:'Veröffentlichung beauftragen'}).click();
  await p.getByText('Bestätigter Serverstatus: queued').waitFor();assert.equal(await p.getByRole('link',{name:'Öffentliches Video'}).count(),0);
  const body=f.calls.find(c=>c.path.endsWith('/publish')).body;assert.equal(body.upload_id,id(60));assert.equal(body.visibility,'private');
  f.publications[0].state='public';f.publications[0].privacy='public';f.publications[0].public_url='https://www.youtube.com/watch?v=fixture1234';
  await p.reload();await p.getByRole('button',{name:'Fixture project · publishing'}).click();await p.getByText('Bestätigter Serverstatus: public').waitFor();assert.equal(await p.getByRole('link',{name:'Öffentliches Video'}).count(),1);
});
test('live permission loss replaces editable state on fresh SSE/ACL', {timeout:45000},async t=>{
  const {page,f}=await setup(t);const p=await page({live:true});await open(p);
  assert.equal(await p.getByRole('button',{name:'Projekt speichern'}).isEnabled(),true);
  f.roleDowngrade=true;await p.getByText('Nur Lesezugriff',{exact:true}).waitFor();
  assert.equal(await p.getByRole('button',{name:'Projekt speichern'}).isEnabled(),false);
  assert.ok(f.sseHits>=1,'must use native SSE, not only a timer');
});

test('SSE outage hides stale content, fallback restores only fresh ACL', {timeout:45000},async t=>{
  const {page,f}=await setup(t);const p=await page({live:true});await open(p);
  const before=f.sseHits||0;
  f.dashboardUnavailable=true;f.sseDenied=true;
  await p.getByText('Zugriff vorübergehend nicht verifiziert',{exact:true}).waitFor();
  assert.equal(await p.locator('#content').isVisible(),false);
  assert.equal(await p.getByRole('button',{name:'Projekt speichern'}).isVisible(),false);
  f.dashboardUnavailable=false;f.roleDowngrade=true;f.sseDenied=false;
  await p.getByText('Nur Lesezugriff',{exact:true}).waitFor({timeout:32000});
  assert.equal(await p.getByRole('button',{name:'Projekt speichern'}).isEnabled(),false);
  assert.ok(f.sseHits>before);
});

test('reload after lost ACK uses actor receipt without automatically replaying', {timeout:45000},async t=>{
  const {page,f}=await setup(t);const p=await page();
  f.loseNext=true;await p.getByRole('button',{name:'Aufheben',exact:true}).first().click();
  await p.getByText('Ergebnis ungewiss.',{exact:false}).waitFor();
  await p.reload();
  await p.getByText('Vorherige Änderung durch Serverbeleg bestätigt.').waitFor();
  assert.equal(f.calls.length,1);assert.equal(f.clips[0].editorial,'saved');
  assert.equal(await p.getByRole('button',{name:'Aufheben',exact:true}).first().isEnabled(),true);
});

test('live disjoint item edits preserve local draft; same-item conflict is not rebased', {timeout:45000},async t=>{
  const {page,f}=await setup(t);const a=await page({live:true}),b=await page({live:true});await open(a);await open(b);
  await b.getByLabel('Schnittnotiz für Position 2',{exact:true}).fill('Cutter B local');
  await a.getByLabel('Schnittnotiz für Position 1',{exact:true}).fill('Cutter A');
  await a.getByRole('button',{name:'Notiz / Auswahl speichern'}).first().click();
  await b.getByText('Revision 2 · ready',{exact:true}).waitFor();
  assert.equal(await b.getByLabel('Schnittnotiz für Position 2',{exact:true}).inputValue(),'Cutter B local');
  await b.getByRole('button',{name:'Notiz / Auswahl speichern'}).nth(1).click();
  await b.getByText('Revision 3 · ready',{exact:true}).waitFor();
  assert.deepEqual(f.p.items.map(i=>i.note),['Cutter A','Cutter B local']);
  await a.getByText('Revision 3 · ready',{exact:true}).waitFor();
  await b.getByLabel('Schnittnotiz für Position 1',{exact:true}).fill('B conflicting draft');
  await a.getByLabel('Schnittnotiz für Position 1',{exact:true}).fill('A later revision');
  await a.getByRole('button',{name:'Notiz / Auswahl speichern'}).first().click();
  await b.getByText('Diese Position wurde inzwischen geändert.',{exact:false}).waitFor();
  assert.equal(await b.getByLabel('Schnittnotiz für Position 1',{exact:true}).inputValue(),'B conflicting draft');
  assert.equal(await b.getByRole('button',{name:'Notiz / Auswahl speichern'}).first().isEnabled(),false);
  await b.getByRole('button',{name:'Entwurf dieser Position verwerfen'}).click();
  assert.equal(await b.getByLabel('Schnittnotiz für Position 1',{exact:true}).inputValue(),'A later revision');
});

test('catalogue sends server search, annotation and atomic bulk body', {timeout:45000},async t=>{
 const {page,f}=await setup(t);const p=await page();
 await p.getByLabel('Katalog durchsuchen').fill('Clip B');
 await p.getByRole('button',{name:'Filtern'}).click();
 await p.getByRole('heading',{name:'Clip A',exact:false}).waitFor({state:'hidden'});
 await p.getByRole('heading',{name:'Clip B',exact:true}).waitFor();
 assert.equal(f.lastSearch,'Clip B');
 assert.equal(await p.getByRole('heading',{name:'Clip A',exact:false}).count(),0);
 await p.getByLabel('Tags (Komma getrennt)').fill('teamfight, finale');
 await p.getByLabel('Clip-Notiz').fill('fixture-note');
 await p.getByRole('button',{name:'Clip-Metadaten speichern'}).click();
 await p.getByText('Änderung bestätigt.').waitFor();
 await p.getByText('teamfight · finale',{exact:true}).waitFor();
 assert.deepEqual(f.clips[1].tags,['teamfight','finale']);
 await p.getByLabel('Clip auswählen').check();
 await p.getByRole('button',{name:'Auswahl aufheben'}).click();
 await p.getByText('twitch · saved · active · ready',{exact:false}).waitFor();
 assert.equal(f.calls.filter(c=>c.path==='/clips/bulk').length,1);
});
test('review requires explicit human confirmation and sends only bound operation', {timeout:45000},async t=>{
 const {page,f}=await setup(t);const p=await page();
 await p.getByRole('link',{name:'Einreichungen prüfen / Owner-Werkzeuge'}).click();
 await p.getByText('Spielprüfung erforderlich',{exact:false}).waitFor();
 await p.getByRole('button',{name:'Bestätigen und Einreichung fortsetzen'}).click();
 assert.equal(f.reviewed,undefined);
 await p.getByLabel('Ich habe die Vorschau geprüft und Deadlock bestätigt').check();
 await p.getByRole('button',{name:'Bestätigen und Einreichung fortsetzen'}).click();
 await p.getByText('Keine offenen Einreichungen.').waitFor();
 assert.equal(f.reviewed,true);
});

test('review resumes a persisted human confirmation without a new confirmation', {timeout:45000},async t=>{
 const {page,f}=await setup(t);f.persistedReview=true;const p=await page();
 await p.getByRole('link',{name:'Einreichungen prüfen / Owner-Werkzeuge'}).click();
 await p.getByRole('button',{name:'Denselben Vorgang fortsetzen'}).click();
 await p.getByText('Keine offenen Einreichungen.').waitFor();assert.equal(f.reviewed,true);
});
test('owner configuration uses revision, CSRF and string snowflakes', {timeout:45000},async t=>{
 const {page,f}=await setup(t);f.owner=true;const p=await page();
 await p.getByRole('link',{name:'Einreichungen prüfen / Owner-Werkzeuge'}).click();
 await p.getByLabel('Einreichungskanal-ID').fill('323456789012345678');
 await p.getByRole('button',{name:'Konfiguration speichern'}).click();
 await p.getByText('Server hat die Änderung bestätigt.').waitFor();
 assert.equal(f.ownerMutation.revision,7);assert.equal(f.ownerMutation.submit_channel_id,'323456789012345678');
});
