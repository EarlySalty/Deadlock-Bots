// Test-only browser fixture; run exclusively in the network-isolated host suite.
const assert=require('node:assert/strict');
const {chromium}=require('/home/nathanael/repos/Deadlock-Twitch-Bot/bot/dashboard_v2/node_modules/playwright-core');
const port=process.argv[2], admin='https://admin.deutsche-deadlock-community.de', user='https://deutsche-deadlock-community.de';
const boot='/api/community-clips/v1/guilds/123/dashboard';
(async()=>{
 const browser=await chromium.launch({executablePath:'/usr/local/bin/google-chrome',headless:true,args:['--no-sandbox','--disable-dev-shm-usage','--disable-background-networking','--disable-default-apps','--disable-sync','--no-first-run','--no-proxy-server','--host-resolver-rules=MAP admin.deutsche-deadlock-community.de 127.0.0.1:'+port+', MAP deutsche-deadlock-community.de 127.0.0.1:'+port+', EXCLUDE localhost']});
 try{
  const c=await browser.newContext({ignoreHTTPSErrors:true});
  let target=admin;
  await c.route('**/*',async r=>{
   const u=new URL(r.request().url());
   if(u.origin==='https://discord.com'&&u.pathname==='/oauth2/authorize')return r.fulfill({status:302,headers:{location:target+'/community-clips/oauth-complete?state_id=fixture'}});
   if([admin,user].includes(u.origin))return r.continue();
   return r.abort();
  });
  const p=await c.newPage();
  await p.goto(admin+'/community-clips/login');
  assert.equal(new URL(p.url()).origin,admin);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),200);
  const adminCookie=(await c.cookies(admin)).find(x=>x.name==='__Host-ccs_session');
  assert(adminCookie&&adminCookie.secure&&adminCookie.httpOnly&&adminCookie.sameSite==='Lax'&&adminCookie.path==='/');
  assert.equal((await c.cookies(user)).filter(x=>x.name==='__Host-ccs_session').length,0);
  assert.equal(await p.evaluate(async()=> (await fetch('/api/community-clips/v1/guilds/456/dashboard')).status)>=400,true);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot.replace('/dashboard','/projects'),{method:'POST',headers:{'Content-Type':'application/json'},body:'{}'})).status,boot),403);
  const tabs=await Promise.all(Array.from({length:10},()=>c.newPage()));
  const statuses=await Promise.all(tabs.map(async t=>{const r=await t.goto(admin+boot);return r.status()}));
  assert.deepEqual(statuses,Array(10).fill(200));
  await Promise.all(tabs.map(t=>t.close()));
  target=user;
  await p.goto(user+'/community-clips/login');
  assert.equal(new URL(p.url()).origin,user);
  assert.equal(await p.evaluate(async()=> (await fetch('/community-clips/session')).status),200);
  assert([403,404].includes(await p.evaluate(async boot=>(await fetch(boot)).status,boot)));
  const userCookie=(await c.cookies(user)).find(x=>x.name==='__Host-ccs_session');
  assert(userCookie&&userCookie.secure&&userCookie.httpOnly&&userCookie.value!==adminCookie.value);
  console.log('Browser OAuth/cookies/CSRF/IDOR/10 concurrent tabs: passed');
 }finally{await browser.close()}
})().catch(e=>{console.error(e);process.exitCode=1});
