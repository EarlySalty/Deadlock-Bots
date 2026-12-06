import test from 'node:test';
import assert from 'node:assert/strict';
import {mediaBusyGet} from './delta_web_media_retry.mjs';
const resp = (status, code, after='1') => new Response(JSON.stringify({code}), {status,headers:{'Content-Type':'application/json','Retry-After':after}});
function fixture(responses) {
  let t=0;
  const calls=[];
  return {calls, clock:{now:()=>t,wall:()=>0,sleep:async ms=>{t+=ms;}}, transport:async (url,init)=>{calls.push({url,init});return responses.shift()||resp(503,'media_busy');}};
}
test('GET retry uses same URL and credentials and stops on fresh denial',async()=>{
 const f=fixture([resp(503,'media_busy'),resp(503,'media_busy'),resp(403,'forbidden')]);
 const init={method:'GET',credentials:'same-origin',cache:'no-store'};
 const r=await mediaBusyGet(f.transport,'/api/media',init,f.clock);
 assert.equal(r.status,403);assert.equal(f.calls.length,3);
 assert.ok(f.calls.every(c=>c.url==='/api/media'&&c.init===init));
});
test('bounded retries and Retry-After budget',async()=>{
 const f=fixture([]);assert.equal((await mediaBusyGet(f.transport,'/a',{},f.clock)).status,503);assert.equal(f.calls.length,5);
 const g=fixture([resp(503,'media_busy','15')]);await mediaBusyGet(g.transport,'/a',{},g.clock);assert.equal(g.calls.length,1);
});
test('no retries of other failures and methods',async()=>{
 for(const [status,code,method] of [[413,'limit','GET'],[403,'forbidden','GET'],[503,'unavailable','GET'],[503,'media_busy','POST'],[503,'media_busy','HEAD'],[503,'media_busy','PATCH']]){
  const f=fixture([resp(status,code)]);
  assert.equal((await mediaBusyGet(f.transport,'/a',{method},f.clock)).status,status);assert.equal(f.calls.length,1);
 }
});
