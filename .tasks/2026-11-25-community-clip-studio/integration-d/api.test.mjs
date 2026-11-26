import test from 'node:test';
import assert from 'node:assert/strict';
import {Client, ApiError, guildFromPath, mayEdit, reorder, publishBody, description, transfer, usable} from '../../../service/static/community-clips/api.mjs';
const id=n=>'00000000-0000-4000-8000-'+String(n).padStart(12,'0');
const project={project_id:id(1),guild_id:'123',state:'ready',revision:7,items:[{item_id:id(2),clip_id:id(3),included:true,position:2},{item_id:id(4),clip_id:id(5),included:true,position:1},{item_id:id(6),clip_id:id(7),included:false,position:3}]};
const clips=new Map([3,5].map(n=>[id(n),{rights:'active',asset:'ready',credit:{name:'Creator '+n,platform:'twitch'}}]));
const settings={target_channels:['fixture-channel'],community_pitch:'Fixture pitch',invite_url:'https://fixture.invalid/invite',standard_hashtags:['#Deadlock']};
const form={confirmed:true,upload_id:id(8),title:'Fixture',intro:'Einleitung',visibility:'private',target_channel_ref:'fixture-channel',checklist:{credits:true,pitch:true,content_review:true}};
const uploads=[{upload_id:id(8),kind:'final_video',project_revision:7}];
test('guild ID stays decimal string, route stays same-origin',async()=>{
  const guild='18446744073709551615';assert.equal(guildFromPath('/community-clips/'+guild+'/'),guild);
  assert.throws(()=>guildFromPath('/community-clips/123/../'));
  const calls=[];const c=new Client(guild,async(path,opts)=>{calls.push({path,opts});return new Response(JSON.stringify({data:{items:[],next_cursor:null},request_id:'fixture'}));},()=>id(11));
  await c.list('/clips',{creator:'twitch:123',editorial:'saved'},id(10));
  assert.match(calls[0].path,/18446744073709551615\/clips\?creator=twitch%3A123/);
  assert.equal(calls[0].opts.credentials,'same-origin');assert.equal(calls[0].opts.redirect,'error');
  assert.rejects(c.request('//evil.invalid'));
});
test('mutation requires CSRF, uses stable supplied key, exact body and envelope',async()=>{
  const calls=[];const c=new Client('123',async(path,opts)=>{calls.push(opts);return new Response(JSON.stringify({data:null,request_id:'fixture'}));},()=>id(1));
  await assert.rejects(c.mutate('/projects','POST',{title:'fixture'}),e=>e.status===403);
  c.csrf='fixture';await c.mutate('/projects','POST',{title:'fixture'},id(9));await c.mutate('/projects','POST',{title:'fixture'},id(9));
  assert.deepEqual(calls[0],calls[1]);assert.equal(calls[0].headers['X-CSRF-Token'],'fixture');assert.equal(calls[0].headers['Idempotency-Key'],id(9));
  assert.equal(calls[0].body,'{"title":"fixture"}');
});
test('409 keeps current revision, never silently rebases',async()=>{
  const c=new Client('123',async()=>new Response(JSON.stringify({code:'conflict',message:'fixture',request_id:'fixture',current_revision:9}),{status:409}));
  await assert.rejects(c.request('/projects'),e=>e instanceof ApiError&&e.currentRevision===9);
});
test('role and state deny all editorial actions by default',()=>{
  assert.equal(mayEdit(null),false);assert.equal(mayEdit({edit:false}),false);assert.equal(mayEdit({edit:true},{state:'publishing'}),false);assert.equal(mayEdit({edit:true},{state:'published'}),false);assert.equal(mayEdit({edit:true},{state:'draft'}),true);
  assert.equal(usable({rights:'revoked',asset:'ready'}),false);assert.equal(usable({rights:'active',asset:'metadata'}),false);
});
test('reorder sends entire ordered ID permutation and project CAS revision',()=>{
  assert.deepEqual(reorder(project,id(2),-1),{item_ids:[id(2),id(4),id(6)],revision:7});assert.throws(()=>reorder(project,id(4),-1));
});
test('publish form sends exact confirmed order, verified upload and explicit checklist',()=>{
  const body=publishBody(project,clips,form,settings,uploads);
  assert.deepEqual(body.confirmed_item_ids,[id(4),id(2)]);assert.equal(body.revision,7);assert.equal(body.upload_id,id(8));assert.equal(body.thumbnail_upload_id,null);assert.equal(body.visibility,'private');
  assert.equal(Object.hasOwn(body,'description'),false);
  for(const invalid of [{...form,confirmed:false},{...form,checklist:{...form.checklist,pitch:false}},{...form,target_channel_ref:'other-channel'},{...form,upload_id:id(9)},{...form,visibility:'private',scheduled_at:'2099-01-01T00:00:00Z'}])assert.throws(()=>publishBody(project,clips,invalid,settings,uploads));
  assert.throws(()=>publishBody(project,clips,form,settings,[{...uploads[0],project_revision:6}]));
  const revoked=new Map(clips);revoked.set(id(3),{rights:'revoked',asset:'ready'});assert.throws(()=>publishBody(project,revoked,form,settings,uploads));
});
test('description preview uses only ordered included credits and protected blocks',()=>{
  const s=description(project,clips,settings,'Intro');assert.match(s,/Fixture pitch/);assert.match(s,/1\. Creator 5 \(twitch\)\n2\. Creator 3/);assert.match(s,/#Deadlock/);assert.match(s,/Stimme für deinen Lieblingsclip/);
});
test('resumable E fixture uses authoritative offset, exact slices and complete',async()=>{
  const file=new Blob(['0123456789']);const chunks=[];let offset=4;
  const port={offset:async()=>offset,chunk:async(_id,o,b)=>{assert.equal(o,offset);const t=await b.text();chunks.push(t);offset+=t.length;return offset;},complete:async u=>({upload_id:u})};
  assert.deepEqual(await transfer(file,{upload_id:id(8),chunk_bytes:3},port),{upload_id:id(8)});assert.deepEqual(chunks,['456','789']);
  await assert.rejects(transfer(file,{upload_id:id(8),chunk_bytes:0},port));
  await assert.rejects(transfer(file,{upload_id:id(8),chunk_bytes:3},{...port,offset:async()=>11}));
});
test('lost chunk acknowledgment resumes from fresh offset; stale ACK aborts',async()=>{
  const file=new Blob(['abcdefgh']);let off=0,fail=true;const sent=[];
  const port={offset:async()=>off,chunk:async(_id,start,blob)=>{sent.push(start);off=start+blob.size;if(fail){fail=false;throw new Error('lost ACK');}return off;},complete:async()=>true};
  const session={upload_id:id(8),chunk_bytes:4};await assert.rejects(transfer(file,session,port));assert.equal(await transfer(file,session,port),true);assert.deepEqual(sent,[0,4]);
  await assert.rejects(transfer(file,session,{...port,offset:async()=>0,chunk:async()=>0}));
});
