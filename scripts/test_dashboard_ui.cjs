#!/usr/bin/env node
// Usage: node scripts/test_dashboard_ui.cjs /absolute/path/to/jsdom [chart-test-node_modules]
// Install the test-only DOM dependency outside the repo: npm install --prefix /tmp/ddc-ui-test jsdom
// Real Canvas QA: npm install --prefix /tmp/ddc-chart-test chart.js@4.4.6 canvas@3.2.0
// Pass /tmp/ddc-chart-test/node_modules as the optional second path; PNGs go beside that directory.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');
const {spawn} = require('node:child_process');
const {JSDOM, VirtualConsole} = require(process.argv[2] || 'jsdom');
const chartTestModules=process.argv[3];
const html = fs.readFileSync(path.join(__dirname, '../service/static/dashboard.html'), 'utf8');
const SCRIPT_FILES = {'/api/brain/graph-ui.js':'visual-brain.js', '/api/admin/betriebskonfiguration.js':'operating-config.js'};
const DEFERRED = [...html.matchAll(/<script[^>]*\ssrc="([^"]+)"/g)].map(([, src]) => SCRIPT_FILES[src] || assert.fail('no test source for the page script '+src));
const deferredSource = name => fs.readFileSync(path.join(__dirname, '../service/static', name), 'utf8');
const deferredTags = (without = []) => DEFERRED.filter(name => !without.includes(name)).map(name => '<script>' + deferredSource(name) + '</script>').join('\n');
const settingsFixture = extra => ({revision:'a'.repeat(64), catalog:{version:1, fields:[{path:'a.b', label:'MrkFeld', group:'MrkGruppe', help:'MrkHilfe', kind:'text', writable:true, nullable:false}], values:{'a.b':'MrkWert'}}, ...extra});
const GRAPH_FIXTURE = {nodes:[{id:'d1', label:'MrkDokument', kind:'document', source_file:'public/concierge.md', group:'MrkGruppe'}], links:[], corpus_nodes:1, unlinked_documents:0, omitted_nodes:0, omitted_links:0, generated_at:'2026-09-08T10:00:00Z'};
const STATUS_FIXTURE = {schema_version:1, generated_at:'2026-09-08T10:00:00Z', refresh_status:'ok', totals:{public_documents:7331, verified_documents:1, pending_review:0, excluded_documents:0}, repositories:[], gaps:[], game_snapshot:null};
const networkStub = () => class { on() {} once() {} fit() {} moveTo() {} getScale() { return 1; } getViewPosition() { return {x: 0, y: 0}; } getBoundingBox() { return null; } redraw() {} body = {data: {nodes: {getIds: () => []}}}; destroy() {} };
const CHART_PATH = '/assets/chart-4.4.6.umd.min.js';
const CHART_SHA384 = 'Sse/HDqcypGpyTDpvZOJNnG0TT3feGQUkF9H+mnRvic+LjR+K1NhTt8f51KIQ3v3';
const ID_A = '1411350229747241010';
const ID_B = '1118439769626648601';
const GUILD_A = '1289721245281292288';
const GUILD_B = '1289721245281292299';
const calls = [], errors = [], chartCalls = [];
const backend = fs.readFileSync(path.join(__dirname,'../rust/crates/dl-dashboard/src/web.rs'),'utf8');
const routes = [...backend.matchAll(/\.route\(\s*"([^"]+)"/g)].map(match=>new RegExp('^'+match[1].replace(/\{[^}]+\}/g,'[^/]+')+'$'));
let voiceDelay = false;
let searchFails = false;
let clipsFail = false;
const failingReads = new Set();
const deniedReads = new Set();
let repoMissing = false;
let reactionRoles = [];
let insightsFail = false;
const rejectPaths = new Map();
let insightsDelay = false;
let authStatus = 200;
let mutationDenied = false;
let authResolvedAt = null;
let rateFixture = 'mixed';
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
function assertReadableChart({id,config},checkGeneratedLabels=true) {
    const options=config.options || {};
    const plugins=options.plugins || {};
    assert.equal(options.locale,'de-DE',id+': numbers use German formatting without relying on global defaults');
    assert.equal(plugins.legend?.labels?.color,'#f7e9d5',id+': legend text has an explicit light color');
    assert.ok(plugins.legend.labels.font?.size>=13,id+': legend font is at least 13px');
    for(const [axis,scale] of Object.entries(options.scales || {})) {
        assert.equal(scale.ticks?.color,'#b9ab96',id+'/'+axis+': axis ticks remain readable');
        assert.ok(scale.ticks.font?.size>=13,id+'/'+axis+': ticks are at least 13px');
        assert.equal(scale.grid?.color,'rgba(247,233,213,0.12)',id+'/'+axis+': grid has visible contrast');
        if(scale.title?.display) {
            assert.equal(scale.title.color,'#f7e9d5',id+'/'+axis+': axis title remains readable');
            assert.ok(scale.title.font?.size>=14,id+'/'+axis+': axis title is at least 14px');
        }
    }
    assert.equal(plugins.tooltip?.backgroundColor,'#28231d',id+': tooltip has an opaque dark surface');
    for(const part of ['title','body','footer']) {
        assert.equal(plugins.tooltip[part+'Color'],'#f7e9d5',id+': '+part+' tooltip text stays light');
        assert.ok(plugins.tooltip[part+'Font']?.size >= (part==='title'?14:13),id+': '+part+' tooltip font stays readable');
    }
    const generateLabels=plugins.legend.labels.generateLabels;
    if(generateLabels && checkGeneratedLabels) {
        const items=generateLabels({data:config.data,options,getDataVisibility:()=>true});
        assert.equal(items.length,config.data.labels.length,id+': custom legend covers every segment');
        for(const item of items) assert.equal(item.fontColor,'#f7e9d5',id+': generated legend items need their own Canvas fontColor');
    }
}
function copyChartConfig(value) {
    if(Array.isArray(value)) return value.map(copyChartConfig);
    if(value && typeof value==='object') return Object.fromEntries(Object.entries(value).map(([key,item])=>[key,copyChartConfig(item)]));
    return value;
}
function assertResolvedCharts(capturedCharts,poisonDefaults=false) {
    if(!chartTestModules) return;
    const {Chart,BasicPlatform,registerables}=require(path.join(chartTestModules,'chart.js'));
    const {createCanvas}=require(path.join(chartTestModules,'canvas'));
    const pinnedVersion=CHART_PATH.match(/chart-([\d.]+)\.umd/)[1];
    assert.equal(Chart.version,pinnedVersion,'Canvas QA uses the same pinned Chart.js version as the dashboard');
    Chart.register(...registerables);
    if(poisonDefaults) {
        Chart.defaults.color='#080808';Chart.defaults.font.size=5;
        Chart.defaults.plugins.legend.labels.color='#080808';
        Chart.defaults.plugins.legend.labels.font={size:5};
        Chart.defaults.plugins.tooltip.bodyColor='#080808';
        Chart.defaults.plugins.tooltip.bodyFont={size:5};
        Chart.defaults.scale.ticks.color='#080808';
        Chart.defaults.scale.ticks.font={size:5};
    }
    const outputDir=path.resolve(chartTestModules,'../chart-qa');
    fs.mkdirSync(outputDir,{recursive:true});
    const latestById=new Map(capturedCharts.map(chart=>[chart.id,chart]));
    for(const {id,config:captured} of latestById.values()) {
        const config=copyChartConfig(captured);
        config.platform=BasicPlatform;
        config.options={...config.options,responsive:false,animation:false,devicePixelRatio:1};
        config.plugins=[...(config.plugins||[]),{id:'testSurface',beforeDraw(chart){
            chart.ctx.save();chart.ctx.globalCompositeOperation='destination-over';
            chart.ctx.fillStyle='#1b1815';chart.ctx.fillRect(0,0,chart.width,chart.height);chart.ctx.restore();
        }}];
        const canvas=createCanvas(config.type==='doughnut'?440:640,config.type==='doughnut'?285:240);
        const chart=new Chart(canvas,config);
        try {
            for(const item of chart.legend?.legendItems || []) {
                assert.equal(item.fontColor,'#f7e9d5',id+': actual Chart.js legend uses light Canvas text');
            }
            assertReadableChart({id,config:chart},false);
            if(config.type==='doughnut') assert.deepEqual(Object.keys(chart.scales),[],id+': applying a theme does not add Cartesian axes to donuts');
            if(id==='voice-hourly-chart') assert.equal(Object.keys(chart.scales).filter(axis=>axis.startsWith('y')).length,2,'Voice retains exactly its hours and peak axes');
            fs.writeFileSync(path.join(outputDir,id+'.png'),canvas.toBuffer('image/png'));
            if(config.type==='doughnut') {
                chart.resize(280,285);
                assert.ok(chart.legend.left>=0 && chart.legend.right<=280,id+': narrow-screen legend stays inside the canvas');
                assert.ok(chart.legend.bottom<=285,id+': narrow-screen legend stays vertically inside the canvas');
                assert.ok(chart.chartArea.height>=120,id+': narrow-screen legend leaves visible space for the donut');
                fs.writeFileSync(path.join(outputDir,id+'-narrow.png'),canvas.toBuffer('image/png'));
            }
        } finally {chart.destroy();}
    }
    console.log('PASS: real Chart.js '+Chart.version+' resolves '+latestById.size+' dashboard charts'+(poisonDefaults?' after foreign default mutations':'')+'; PNGs: '+outputDir);
}
const dayBefore = count => new Date(Date.now() - count * 86400000).toISOString().slice(0, 10);
const FACT_WEEK = {period:{start:'2026-12-21',end:'2026-12-28'},cards:[{key:'new_members',value:12,previous:8,change_pct:50},{key:'contributors',value:40,previous:40,change_pct:0},{key:'messages_total',value:900,previous:1000,change_pct:-10}]};
function factPayload(uri) {
    const daily = uri.searchParams.get('interval') === 'daily' && uri.searchParams.get('to') === dayBefore(1);
    if (uri.pathname.endsWith('/growth') && daily) return {live:{periods:[{period_start:dayBefore(2),joins:{website:3,unknown:1},leaves:{lt_1_month:1},member_total:103},{period_start:dayBefore(1),joins:{twitch:1},leaves:{},member_total:104}]}};
    if (uri.pathname.endsWith('/growth') && uri.searchParams.get('interval') === 'weekly') return {live:{periods:[{period_start:'2026-12-14',joins:{website:2},leaves:{lt_1_month:1,'1_6_months':1},member_total:100},{period_start:'2026-12-21',joins:{website:3},leaves:{lt_1_month:4,'1_year_plus':1},member_total:103}]}};
    if (uri.pathname.endsWith('/engagement') && daily) return {live:{periods:[{period_start:dayBefore(1),messages_total:13}]}};
    return null;
}
function payload(url) {
    const uri = new URL(url, 'https://admin.example.test');
    const membershipBase = uri.searchParams.get('guild_id') === GUILD_B ? 900 : uri.searchParams.get('from') === '2026-09-01' ? 200 : 100;
    if (uri.pathname === '/api/admin/betriebskonfiguration') return settingsFixture({services:[{name:'MrkDienst', restart_required:false}], llm_selection:{model:'MrkModell'}});
    if (uri.pathname === '/api/admin/steam-betriebskonfiguration') return settingsFixture({active:[{service:'steam-bot', state:'current'}]});
    if (uri.pathname === '/api/brain/graph') return GRAPH_FIXTURE;
    if (uri.pathname === '/api/brain/knowledge-status') return STATUS_FIXTURE;
    if (uri.pathname === '/api/auth/me') return {authenticated:true,csrf_token:'fixture-csrf-test-only',user:{display_name:'Testadmin'}};
    if (uri.pathname === '/api/leave-timing') return {days:30,total:4,never_active:1,stayed:{under_day:1,under_month:2,under_half_year:0,under_year:0,over_year:1,unknown:0}};
    if (uri.pathname === '/api/user-retention') return {summary:{},recently_away:[{user_id:ID_B,display_name:'Robin',days_inactive:15}],candidates:[{user_id:ID_A,display_name:'Philipp <img src=x onerror=alert(1)>',days_inactive:14,last_active_at:'2026-09-01T12:00:00Z',membership_status:'left',last_message_status:'failed',last_message_at:'2026-09-02T12:00:00Z'}]};
    if (uri.pathname === '/api/voice-history') {
        if (uri.searchParams.has('search')) return {users:uri.searchParams.get('search') === 'nobody' ? [] : [{user_id:ID_A,display_name:'Alex <img src=x>'},{user_id:ID_B,display_name:'Alex <img src=x>'}]};
        const id=uri.searchParams.get('user_id');
        return {daily:[{day:dayBefore(1),total_seconds:5400}],top_users:[{user_id:ID_A,display_name:'Alex',total_seconds:7200}],range_days:14,mode:uri.searchParams.get('mode')||'hour',buckets:[{label:'0',total_seconds:0,avg_peak:0},{label:'19',total_seconds:5400,avg_peak:2.5}],user:id?{user_id:id,display_name:id===ID_A?'Philipp':'Alex'}:null,user_summary:id?{user_id:id,display_name:id===ID_A?'Philipp':'Alex',range_seconds:3600,range_sessions:2}:null,recent_sessions:[]};
    }
    if (uri.pathname === '/api/server-stats') return {member_sources:{tracked_joins:3,known_joins:3,bucket_counts:{website:1,twitch:2}}};
    if (uri.pathname === '/api/co-player-network') return {nodes:[{id:ID_A,name:'Philipp <img src=x>'},{id:ID_B,name:'Alex'}],links:[{source:ID_A,target:ID_B,minutes:60,shared_seconds:3600,last_played:'2026-09-07T18:00:00Z'}],meta:{range_days:30,generated_at:'2026-09-08T10:00:00Z'}};
    if (uri.pathname === '/api/scrim-runtime-control') return {mode:'legacy',operational_writer:'dl-bots',epoch:1,updated_at:1788850000};
    if (uri.pathname === '/api/scrims') return {teams:[{id:1,name:'Erstes Team',members:[]},{id:2,name:'Zweites Team',members:[]}],matches:[{id:12,team_a_id:1,team_b_id:2,status:'planned',lobby_state:'planned',scheduled_at:1788850000}],participants:[],match_request_summaries:[],lagebilder:[],lagebild_enabled:false};
    if (uri.pathname === '/api/scrims/match-requests/defaults') return {templates:[],presets:[]};
    if (uri.pathname === '/api/reaction-roles') return reactionRoles;
    if (uri.pathname === '/api/message-activity') return {summary:{total_users:1,total_messages:7,avg_per_user:7},top_users:[{display_name:'Schreiber',message_count:7}]};
    if (uri.pathname === '/api/leave-surveys') return {totals:{total:1},by_reason:[{reason_code:'unknown',count:1}],recent:[]};
    if (uri.pathname === '/api/clips/overview') return {waiting:3,ready:1,open_projects:2,failed_tasks:0};
    if (uri.pathname === '/api/deadlock/heroes') return {heroes:[]};
    if (uri.pathname === '/api/audit-log') return {entries:[],total:0,noise_hidden:0};
    if (uri.pathname === '/api/repo-activity') return repoMissing?{available:false,error:'Noch keine Daten',refresh:{running:false,last_error:'Zählung kaputt'}}:{generated_at:new Date().toISOString(),repos:[{name:'Diagramme – Prüfung',days:[{d:new Date().toISOString().slice(0,10),c:3,a:20,r:2,f:1}],total_commits:3}]};
    if (uri.pathname === '/api/brain/overview') return {report:{period_start:'2026-07-27T00:00:00Z',period_end:'2026-08-02T00:00:00Z',report_text:'Alter Bericht'},report_stale:true,effectiveness_week:{decisions:5028,shadow_decisions:5024,snapshots_created:4,measured_outcomes:16,successful_outcomes:0},ledger_week:[],top_reasons:[]};
    if (uri.pathname.startsWith('/api/insights/')) {
        const fact = factPayload(uri);
        if (fact) return fact;
        if (uri.pathname.endsWith('/import')) return {files:1,rows:1,results:[]};
        if (uri.pathname.endsWith('/overview')) return {live:FACT_WEEK,imported:[{import_kind:'membership',period_start:'2026-09-04',dimension:'total_membership',value:membershipBase},{import_kind:'membership',period_start:'2026-09-05',dimension:'total_membership',value:membershipBase+3},{import_kind:'retention',period_start:'2026-08-30',dimension:'pct_retained',value:12}],import_status:{rows:3,last_import_at:'2026-09-07T05:16:00Z',latest_period:'2026-09-05',kinds:['membership','retention']}};
        if(uri.pathname.endsWith('/growth')) return {live:{periods:[{period_start:'2026-09-05',joins:{website:3},leaves:{lt_1_month:1},member_total:103}],member_total_basis:'directory'}};
        if(uri.pathname.endsWith('/activation')) {
            const missing={period_start:'2026-02-01',data_available:false,same_day_interaction_rate:null,new_members:8,same_day_interaction_count:null};
            const zero={period_start:'2026-09-06',data_available:true,same_day_interaction_rate:null,new_members:0,same_day_interaction_count:0};
            return {live:{periods:rateFixture==='missing'?[missing]:rateFixture==='zero'?[zero]:[missing,{period_start:'2026-09-05',data_available:true,same_day_interaction_rate:0.5,new_members:4,same_day_interaction_count:2},zero]}};
        }
        if(uri.pathname.endsWith('/retention')) {
            const missing={cohort_week:'2026-02-02',data_available:false,retention_rate:null,joined:8,retained:null};
            const zero={cohort_week:'2026-08-24',data_available:true,retention_rate:null,joined:0,retained:0};
            return {live:{cohorts:rateFixture==='missing'?[missing]:rateFixture==='zero'?[zero]:[missing,{cohort_week:'2026-08-31',data_available:true,retention_rate:0.5,joined:4,retained:2}]}};
        }
        if(uri.pathname.endsWith('/engagement')) return {live:{periods:[{period_start:'2026-09-05',visitors:4,contributors:2,messages_total:13,avg_messages_per_contributor:6.5,voice_minutes_total:90}]}};
        if(uri.pathname.endsWith('/audience')) return {live:{member_tenure:{'<1_month':2,'1_6_months':1,'6_12_months':0,'1_year_plus':3},new_member_account_age_28d:{'<1_day':0,'<1_month':1,'1_month_plus':2}}};
        if(uri.pathname.endsWith('/top-invites')) return {live:{top_invites:[]}};
        return {live:{periods:[]}};
    }
    return {};
}
const RICH_NUMBER = 7331;
const MARKER = /Mrk|7\.?331/;
const LOADING = /Wird geladen|Wird geprüft|wird geladen|werden geladen|Daten werden geladen|Lade Kennzahlen|Lade…|Noch nicht geladen/;
const AGE_CLAIM = /Stand:? \d|den Stand von/;
function richPayload(url) {
    const uri = new URL(url, 'https://admin.example.test');
    const n = RICH_NUMBER, when = '2026-09-07T18:00:00Z';
    switch (uri.pathname) {
    case '/api/server-stats': return {total_messages:n,total_voice_hours:n,member_sources:{tracked_joins:n,known_joins:n,bucket_counts:{website:n},top_website:[{label:'MrkQuelle',count:n}]},member_events:{join:n,leave:n,ban:n}};
    case '/api/member-events': return {events:[{user_id:ID_A,display_name:'MrkBeitritt',event_type:'join',timestamp:when}]};
    case '/api/message-activity': return {summary:{total_users:n,total_messages:n,avg_per_user:n},top_users:[{display_name:'MrkSchreiber',message_count:n}]};
    case '/api/leave-timing': return {days:30,total:n,never_active:n,stayed:{under_day:n,under_month:0,under_half_year:0,under_year:0,over_year:0,unknown:0}};
    case '/api/user-retention': return {recently_away:[{user_id:ID_A,display_name:'MrkAbwesend',days_inactive:n}],summary:{tracked_users:n,active_7d:n},candidates:[{user_id:ID_A,display_name:'MrkInaktiv',days_inactive:n,last_active_at:when}]};
    case '/api/leave-surveys': return {totals:{total:n,sent:n,answered:n},by_reason:[{reason_code:'unknown',label:'MrkGrund',count:n}],recent:[{user_id:ID_A,display_name:'MrkAustritt',reason_code:'unknown',free_text:'MrkText',created_at:when,left_at:when}]};
    case '/api/voice-history': return {daily:[{day:dayBefore(1),total_seconds:n}],top_users:[{user_id:ID_A,display_name:'MrkRedner',total_seconds:n}],range_days:14,mode:'hour',buckets:[{label:'19',total_seconds:n,avg_peak:2}],user:null,user_summary:null,recent_sessions:[{user_id:ID_A,display_name:'MrkSprecher',channel_name:'MrkKanal',started_at:when,ended_at:when,duration_seconds:n,peak_users:2}]};
    case '/api/co-player-network': return {nodes:[{id:ID_A,name:'MrkEins'},{id:ID_B,name:'MrkZwei'}],links:[{source:ID_A,target:ID_B,shared_seconds:n,last_played:when}],meta:{range_days:30,generated_at:when}};
    case '/api/clips/overview': return {waiting:n,ready:n,open_projects:n,failed_tasks:n};
    case '/api/deadlock/heroes': return {heroes:[{hero_id:7,name:'MrkHeld',target_build_name_override:'MrkBuild',is_active:true,builds:[]}],config:{global_target_build_name:'MrkGlobal'}};
    case '/api/reaction-roles': return [{id:1,message_id:'1500000000000000001',source_channel_id:ID_A,source_channel_name:'MrkKanal',emoji:'✅',role_id:ID_B,role_name:'MrkRolle',dm_text:'MrkDm',active:true}];
    case '/api/scrim-runtime-control': return {mode:'legacy',operational_writer:'dl-bots',epoch:RICH_NUMBER,updated_at:1788850000};
    case '/api/scrims': return {teams:[{id:1,name:'MrkTeamEins',coach:'MrkCoach',members:[{display_name:'MrkSpieler',role:'player'}]},{id:2,name:'MrkTeamZwei',members:[]}],matches:[{id:12,team_a_id:1,team_b_id:2,status:'planned',lobby_state:'planned',scheduled_at:1788850000},{id:13,team_a_id:1,team_b_id:2,status:'played',lobby_state:'planned',scheduled_at:1788850000}],participants:[{id:3,display_name:'MrkTeilnehmer',status:'active',roles:['MrkPosition'],notes:'MrkNotiz'}],match_request_summaries:[],lagebilder:[{team_id:1,team_name:'MrkTeamEins',current:{generated_at:1788850000,source:'ai',status:'ok',lagebild_text:'MrkLagebild'}}],lagebild_enabled:true};
    case '/api/scrims/match-requests/defaults': return {templates:[],presets:[{id:5,name:'MrkVorlage',slots:[]}]};
    case '/api/audit-log': return {entries:[{occurred_at:when,action_name:'MrkAktion',actor:{id:ID_A,name:'MrkAkteur'},target:{id:ID_B,name:'MrkZiel',kind:'user'},changes:[],options:{},reason:'MrkAnlass'}],total:RICH_NUMBER,noise_hidden:RICH_NUMBER};
    case '/api/repo-activity': return {generated_at:when,repos:[{name:'MrkRepo',days:[{d:new Date().toISOString().slice(0,10),c:RICH_NUMBER,a:1,r:1,f:1}],total_commits:RICH_NUMBER}]};
    case '/api/brain/overview': return {report:{period_start:when,period_end:when,report_text:'MrkBericht'},report_stale:false,effectiveness_week:{decisions:n,shadow_decisions:n,snapshots_created:n,measured_outcomes:n,successful_outcomes:0},ledger_week:[{source:'brain.activation',decision:'yes',count:n}],top_reasons:[{source:'brain.activation',reason:'MrkBegründung des Eintrags',count:n}]};
    }
    if (uri.pathname === '/api/insights/overview') return {live:{...FACT_WEEK,cards:[{key:'new_members',label:'MrkKarte',value:n,previous:n}]},imported:[{import_kind:'membership',period_start:'2026-09-04',dimension:'total_membership',value:n}],import_status:{rows:n,last_import_at:when,latest_period:'2026-09-05',kinds:['membership']}};
    if (uri.pathname === '/api/insights/top-invites') return {live:{top_invites:[{invite_code:'MrkEinladung',label:'MrkEinladung',joins:n,uses:n}]}};
    return payload(url);
}
const VIEWERS = {
    member: {label:'Angemeldet: Testadmin', links:['none','inline-flex','none'], me:{authenticated:true,csrf_token:'fixture-csrf-test-only',user:{display_name:'Testadmin'}}},
    agent: {label:'Agenten-Sitzung: Testagent', links:['none','none','inline-flex'], me:{mode:'agent',authenticated:true,user:{display_name:'Testagent'}}},
    anonymous: {label:'Nicht angemeldet', links:['inline-flex','none','none'], me:{enabled:false,authenticated:false,mode:'none'}},
};
function deliver(viewer = 'member', data = {}, without = []) {
    const {label, links} = VIEWERS[viewer];
    const values = {
        AUTH_USER_LABEL: label,
        DISCORD_LOGIN_URL: '/auth/discord/login?next=%2Fadmin',
        AUTH_LOGOUT_URL: '/auth/logout',
        AUTH_LOGIN_DISPLAY: links[0],
        AUTH_LOGOUT_DISPLAY: links[1],
        AUTH_AGENT_EXIT_DISPLAY: links[2],
        MOD_AUDIT_DISPLAY: 'none',
        PAGE_DATA: JSON.stringify(data).replace(/</g, '\\u003c'),
    };
    return html.replace(/<script src=[^>]+><\/script>/g, '').replace('</body>', () => deferredTags(without) + '</body>').replace(/\{\{([A-Z_]+)\}\}/g, (found, name) => name in values ? values[name] : found);
}
const PART_PATHS = {server_stats:'/api/server-stats', member_events:'/api/member-events', clips:'/api/clips/overview', scrims:'/api/scrims', scrim_defaults:'/api/scrims/match-requests/defaults', scrim_runtime:'/api/scrim-runtime-control', brain:'/api/brain/overview'};
const FACT_PATHS = {overview:'/api/insights/overview', weeklyGrowth:'/api/insights/growth?interval=weekly', dailyGrowth:'/api/insights/growth?interval=daily&to='+dayBefore(1), dailyEngagement:'/api/insights/engagement?interval=daily&to='+dayBefore(1), retention:'/api/insights/retention?interval=weekly', voice:'/api/voice-history', chatRanking:'/api/message-activity', leaving:'/api/leave-timing', away:'/api/user-retention?view=away'};
const FACT_REQUEST = /^\/api\/(insights\/|voice-history\?range=31&top=5&top_range=30&|message-activity\?days=30&limit=5&|leave-timing\?guild_id=|user-retention\?view=away&guild_id=)/;
const factsData = () => ({today:new Date().toISOString().slice(0,10), guild:'1289721245281292288', bodies:Object.fromEntries(Object.entries(FACT_PATHS).map(([name, url]) => [name, richPayload(url)]))});
const partData = () => Object.fromEntries(Object.entries(PART_PATHS).map(([part, url]) => [part, richPayload(url)]));
const fullPageData = () => ({...partData(), facts:factsData()});
const PLACEHOLDER = /sobald|erscheint zusammen|Noch nicht geprüft|liegen noch nicht vor/;
function assertNoPlaceholders() {
    const {document} = new JSDOM(html).window;
    for (const panel of document.querySelectorAll('.tab-panel')) assert.doesNotMatch(panel.textContent, PLACEHOLDER, panel.dataset.tab + ' ships no placeholder sentence');
    for (const id of ['brain-knowledge-summary', 'brain-game-summary', 'brain-map-status', 'brain-map-summary']) {
        assert.equal(document.getElementById(id).textContent, '', id + ' is empty before its data arrives');
    }
    assert.equal(document.querySelectorAll('.tab-panel.active').length, 0, 'no view is visible before its data');
    assert.doesNotMatch(deferredTags(), PLACEHOLDER, 'the tab scripts write no placeholder sentence');
}
const INVALID_INPUT = 'Eine Eingabe ist ungültig. Bitte prüfe das Formular.';
function openDelivered({viewer = 'member', data = fullPageData(), hash = '', auth = 'ok', failing = [], library = true, holding = [], bodies = {}, without = [], stalled = false} = {}) {
    const page = {calls:[], requests:[], writes:[], errors:[], aborts:[], timers:[], failing:new Set(failing), denied:new Set(), expired:new Set(), holding:new Set(holding), held:[]};
    const virtualConsole = new VirtualConsole();
    virtualConsole.on('jsdomError', error => page.errors.push(error.message));
    page.dom = new JSDOM(deliver(viewer, data, without), {
        url:'https://admin.example.test/admin'+hash,runScripts:'dangerously',pretendToBeVisual:true,virtualConsole,
        beforeParse(window) {
            const listen = window.document.addEventListener.bind(window.document);
            window.document.addEventListener = (type, ...rest) => { if (!(stalled && type === 'DOMContentLoaded')) listen(type, ...rest); };
            const realSet = window.setTimeout.bind(window);
            window.setTimeout = (task, delay, ...rest) => {
                if (!(delay >= 4000)) return realSet(task, delay, ...rest);
                page.timers.push({ms:delay, task});
                return 0;
            };
            window.setInterval = () => 1;
            window.console.error = () => {};
            window.matchMedia = () => ({matches:false,addListener(){},addEventListener(){}});
            window.HTMLElement.prototype.scrollIntoView = function(){};
            window.HTMLCanvasElement.prototype.getContext = function() { return {canvas:this}; };
            if (library) {
                window.Chart = class { constructor(canvas,config) {this.data=config.data;this.options=config.options;} destroy(){} resize(){} update(){} };
                window.Chart.defaults={};
            }
            if (library) window.vis = {Network:networkStub()};
            window.AbortSignal.timeout = ms => {
                const controller = new window.AbortController();
                const fire = () => controller.abort(new window.DOMException('timeout','TimeoutError'));
                fire.ms = ms;
                page.aborts.push(fire);
                return controller.signal;
            };
            window.fetch = async function(url,options={}) {
                const uri = new URL(url,'https://admin.example.test');
                page.calls.push(uri.pathname);
                page.requests.push(uri.pathname+uri.search);
                if (options.method && options.method !== 'GET') page.writes.push(options.method+' '+uri.pathname);
                const isAuth = uri.pathname === '/api/auth/me';
                if (isAuth && auth === 'slow') return new Promise((_, reject) => options.signal.addEventListener('abort', () => reject(options.signal.reason)));
                if (page.holding.has(uri.pathname) || page.holding.has((options.method || 'GET')+' '+uri.pathname)) await new Promise((resolve, reject) => {
                    page.held.push({path:uri.pathname, url:uri.pathname+uri.search, resolve});
                    if (options.signal?.aborted) reject(options.signal.reason);
                    options.signal?.addEventListener('abort', () => reject(options.signal.reason));
                });
                const status = isAuth && auth !== 'ok' ? auth : page.expired.has(uri.pathname) ? 401 : page.denied.has(uri.pathname) ? 403 : page.failing.has(uri.pathname) ? 503 : uri.searchParams.get('guild_id') === 'invalid' ? 400 : 200;
                const given = bodies[uri.pathname];
                const body = status === 400 ? {error:INVALID_INPUT} : status !== 200 ? {} : isAuth ? VIEWERS[viewer].me : (typeof given === 'function' ? given(options, uri) : given) || richPayload(url);
                const response = {ok:status === 200,status,statusText:'Test',headers:{get(){return null;}},async json(){return body;},async text(){return JSON.stringify(body);}};
                response.clone = () => response;
                return response;
            };
        },
    });
    return page;
}
const paintReady = async () => { for (let turn = 0; turn < 20; turn++) await null; };
async function settled(page) {
    let calls = -1;
    for (let turn = 0; turn < 40 && calls !== page.calls.length; turn++) {
        calls = page.calls.length;
        await wait(5);
    }
}
function headerState(document) {
    const links = ['auth-login-link','auth-logout-link','auth-agent-exit-link'].map(id => document.getElementById(id));
    return {label:document.getElementById('auth-user-label').textContent, visible:links.filter(link => link.style.display !== 'none').map(link => link.id)};
}
const expectedHeader = viewer => ({label:VIEWERS[viewer].label, visible:[['auth-login-link','auth-logout-link','auth-agent-exit-link'][VIEWERS[viewer].links.indexOf('inline-flex')]]});
function assertStartView(page, label) {
    const {document} = page.dom.window;
    const panel = document.querySelector('.tab-panel[data-tab="overview"]');
    assert.ok(panel.classList.contains('ready') && !document.getElementById('tab-loading'), label+': no shared loading state');
    assert.doesNotMatch(panel.textContent, LOADING, label+': no part is still loading');
    assert.ok(document.querySelectorAll('#attention-list li').length, label+': the attention list is there');
    assert.equal(document.querySelectorAll('#server-stats-summary > *').length, 1, label+': the all-time line is there');
    assert.match(document.getElementById('attention-updated').textContent, /^Stand /, label);
    assert.match(document.getElementById('server-stats-updated').textContent, /^Stand /, label);
}
function assertClipCounts(page, label) {
    const {document} = page.dom.window;
    assert.equal(document.querySelectorAll('#clips-counts dd').length, 4, label+': the clip counts are there');
    assert.ok(document.querySelector('.tab-panel[data-tab="clips"]').classList.contains('ready'), label+': the clips tab is ready');
}
const PART_HASHES = {clips:'#clips', scrim_defaults:'#scrims', scrim_runtime:'#scrims'};
const FACT_BLOCKS = ['facts-week-body','facts-members','facts-messages','facts-voice','facts-sources','facts-retention','facts-leaving','facts-chat','facts-talk','facts-away'];
const factsTexts = document => Object.fromEntries(FACT_BLOCKS.map(id => [id, document.getElementById(id).textContent]));
async function checkDeliveredFacts() {
    const factRequests = page => {
        return page.requests.filter(url => FACT_REQUEST.test(url)).map(url => url.split('?')[0]);
    };
    const seeded = openDelivered();
    await paintReady();
    const {document} = seeded.dom.window;
    for (const [id, text] of Object.entries(factsTexts(document))) assert.ok(text.trim() && !/nicht geladen/.test(text), id+' is delivered with the page: '+text);
    await settled(seeded);
    assert.deepEqual(factRequests(seeded), [], 'delivered facts are not fetched again');
    seeded.dom.window.close();
    for (const hash of ['#clips', '#audit']) {
        for (const data of [fullPageData(), partData()]) {
            const page = openDelivered({hash, data});
            await settled(page);
            const early = factRequests(page);
            assert.deepEqual(early, [], hash+': facts are not requested while another tab is first');
            clickTab(page, 'overview');
            assert.equal(visible(page, 'overview'), Boolean(data.facts), hash+': delivered facts open the overview at once, missing ones load first');
            await settled(page);
            assert.ok(factRequests(page).length > 0, hash+': opening the overview loads or refreshes the facts');
            assert.ok(visible(page, 'overview'), hash+': the overview opens');
            assert.deepEqual(page.errors, []);
            page.dom.window.close();
        }
    }
    const partial = fullPageData();
    delete partial.facts.bodies.leaving;
    const missing = openDelivered({data:partial, failing:['/api/leave-timing']});
    await settled(missing);
    assert.deepEqual(factRequests(missing), ['/api/leave-timing'], 'only the missing source is fetched');
    assert.ok(visible(missing, 'overview'), 'the overview opens with the failure text');
    assert.match(factsTexts(missing.dom.window.document)['facts-leaving'], /Austritte konnten nicht geladen werden/);
    missing.dom.window.close();
    for (const change of [{today:'2000-01-01'}, {guild:'1'}]) {
        const data = fullPageData();
        Object.assign(data.facts, change);
        const page = openDelivered({data});
        await settled(page);
        assert.equal(factRequests(page).length, Object.keys(FACT_PATHS).length, 'facts for another day or server are each fetched once: '+JSON.stringify(change));
        page.dom.window.close();
    }
    const serverBound = ['/api/server-stats', '/api/member-events', '/api/insights/overview', '/api/leave-timing', '/api/user-retention?view=away', '/api/message-activity?days='];
    for (const data of [fullPageData(), partData()]) {
        for (const failing of [[], ['/api/server-stats']]) {
            const page = openDelivered({hash:'#clips', data});
            await settled(page);
            const {window} = page.dom.window;
            const field = window.document.getElementById('insights-guildId');
            field.value = GUILD_B;
            field.dispatchEvent(new window.Event('change'));
            await settled(page);
            failing.forEach(path => page.failing.add(path));
            const before = page.requests.length;
            clickTab(page, 'overview');
            assert.equal(visible(page, 'overview'), false, 'the overview waits for the figures of the typed server');
            await settled(page);
            const after = page.requests.slice(before);
            for (const path of serverBound) {
                const reads = after.filter(url => url.startsWith(path));
                assert.ok(reads.length && reads.every(url => url.includes('guild_id='+GUILD_B)), path+' follows the typed server: '+reads);
            }
            assert.ok(visible(page, 'overview'), 'the overview opens');
            const allTime = window.document.getElementById('server-stats-summary').textContent;
            if (failing.length) assert.ok(!/Seit Beginn/.test(allTime), 'figures of the previous server do not stay as last figures: '+allTime);
            assert.deepEqual(page.errors, []);
            page.dom.window.close();
        }
    }
    const typeServer = async (page, value) => {
        const {window} = page.dom.window;
        const field = window.document.getElementById('insights-guildId');
        field.value = value;
        field.dispatchEvent(new window.Event('change'));
        await settled(page);
    };
    for (const invalid of ['42', 'not-an-id']) {
        const page = openDelivered({hash:'#clips'});
        await settled(page);
        await typeServer(page, invalid);
        const before = page.requests.length;
        clickTab(page, 'overview');
        await settled(page);
        const sent = page.requests.slice(before).filter(url => url.includes('guild_id='));
        assert.ok(sent.length && sent.every(url => url.includes('guild_id=invalid')), 'an id the field rejects gets the invalid input answer: '+sent);
        assert.ok(visible(page, 'overview'), 'the overview opens with the answer');
        const {document} = page.dom.window;
        assert.ok(document.getElementById('facts-week-body').textContent.includes(INVALID_INPUT), 'the week block names the invalid input');
        for (const [id, text] of Object.entries(factsTexts(document))) assert.ok(text.includes(INVALID_INPUT) || /nicht geladen/.test(text), id+' shows a failure instead of figures: '+text);
        for (const id of ['server-stats-summary', 'overview-moves']) assert.match(document.getElementById(id).textContent, /nicht geladen/, id);
        assert.deepEqual(page.errors, []);
        page.dom.window.close();
    }
    const pending = openDelivered({data:partData(), holding:['/api/leave-timing']});
    await settled(pending);
    clickTab(pending, 'clips');
    await settled(pending);
    await typeServer(pending, GUILD_B);
    pending.holding.clear();
    for (const entry of pending.held.splice(0)) entry.resolve();
    await settled(pending);
    const before = pending.requests.length;
    clickTab(pending, 'overview');
    assert.equal(visible(pending, 'overview'), false, 'a load that started for the previous server does not open the overview');
    await settled(pending);
    const late = pending.requests.slice(before).filter(url => url.startsWith('/api/leave-timing'));
    assert.ok(late.length && late.every(url => url.includes('guild_id='+GUILD_B)), 'the overview loads for the typed server: '+late);
    assert.ok(visible(pending, 'overview'), 'the overview opens');
    assert.deepEqual(pending.errors, []);
    pending.dom.window.close();
}
const SERVER_READS = {
    audit: ['audit-log'],
    brain: ['brain/overview'],
    overview: ['server-stats?', 'member-events?', 'message-activity?limit=', 'message-activity?days=', 'insights/overview?', 'insights/growth?', 'insights/engagement?', 'insights/retention?', 'voice-history?range=', 'leave-timing?', 'user-retention?'],
    activity: ['voice-history?mode=', 'server-stats?', 'member-events?', 'message-activity?limit='],
    insights: ['insights/overview?', 'insights/growth?', 'insights/activation?', 'insights/retention?', 'insights/engagement?', 'insights/audience?', 'insights/top-invites?', 'server-stats?', 'member-events?', 'message-activity?limit=', 'leave-surveys?'],
};
const SERVER_PATHS = [...new Set([...Object.values(SERVER_READS).flat().map(read => '/api/'+read.split('?')[0]), '/api/co-player-network'])];
const ALL_SERVERS = url => /^\/api\/(co-player-network|user-retention(?!\?view=away)|voice-history\?([^#]*&)?(user_id|search)=)/.test(url);
const SERVER_A = /SrvA|1\.?313/, SERVER_B = /SrvB|2\.?424/, EVERY_SERVER = /Gesamt|7\.?575/;
const serverBodies = () => Object.fromEntries(SERVER_PATHS.map(path => [path, (options, uri) => {
    const guild = uri.searchParams.get('guild_id');
    const [name, figure] = guild === null ? ['Gesamt', '7575'] : guild === GUILD_B ? ['SrvB', '2424'] : ['SrvA', '1313'];
    const member = {user_id:ID_A, display_name:name+'Mitglied'};
    if (uri.searchParams.has('search')) return {users:[member]};
    const body = JSON.parse(JSON.stringify(richPayload(uri.href)).replaceAll('Mrk', name).replaceAll(String(RICH_NUMBER), figure));
    return uri.searchParams.has('user_id') ? {...body, user:member} : body;
}]));
const typeServer = async (page, value) => {
    const {window} = page.dom.window;
    const field = window.document.getElementById('insights-guildId');
    field.value = value;
    field.dispatchEvent(new window.Event('change'));
    await settled(page);
};
const releaseHeld = async (page, wanted) => {
    const chosen = page.held.filter(entry => wanted(entry.url));
    page.held = page.held.filter(entry => !wanted(entry.url));
    chosen.forEach(entry => entry.resolve());
    await settled(page);
};
const SERVER_BLOCKS = [
    '#server-stats-summary', '#facts-week-body', '#facts-members', '#facts-voice', '#overview-moves', '#voice-recent-sessions',
    '#co-network-list', '#message-activity-container', '#member-source-summary', '#member-events-container', '#retention-summary',
    '#retention-recent', '#leave-surveys-summary', '#leave-surveys-reasons', '#leave-surveys-recent', '#insights-kpiGrid',
    '#insights-invitesTable tbody', '#insights-activation-counts', '#insights-retention-counts', '#audit-entries',
    '#brain-effectiveness', '#brain-ledger-body', '#brain-report-text',
];
function assertNoEmptyBlock(page, tab, when, byDesign = []) {
    const blocks = SERVER_BLOCKS.filter(selector => !byDesign.includes(selector)).map(selector => [selector, page.dom.window.document.querySelector(selector)]);
    for (const [selector, block] of blocks) {
        if (!panelOf(page, tab).contains(block)) continue;
        assert.ok(block.textContent.trim() || block.querySelector('canvas,svg,img'), tab+': '+selector+' is not empty '+when);
    }
}
const FAILURE_TEXT = /nicht geladen|fehlgeschlagen|nicht verfügbar|Keine aktuellen Daten|gültige Server-ID|Eingabe ist ungültig/;
const CHANGES = [
    {name:'once', ids:[GUILD_B], shows:SERVER_B, hides:SERVER_A},
    {name:'and back', ids:[GUILD_B, GUILD_A], shows:SERVER_A, hides:SERVER_B},
    {name:'to an invalid id', ids:['not-an-id'], shows:FAILURE_TEXT, hides:SERVER_A},
    {name:'twice, from an invalid id', ids:['not-an-id', GUILD_B], shows:SERVER_B, hides:SERVER_A},
];
function assertNoSilentBlock(page, tab, when) {
    for (const selector of SERVER_BLOCKS) {
        const block = page.dom.window.document.querySelector(selector);
        if (!panelOf(page, tab).contains(block) || block.textContent.trim() || block.querySelector('canvas,svg,img')) continue;
        assert.match(block.closest('section').textContent, FAILURE_TEXT, tab+': '+selector+' is empty without a failure text '+when);
    }
}
async function changeWhileLoading(tab, change, firstPageLoad) {
    const page = openDelivered({hash:firstPageLoad ? '#'+tab : '#clips', data:{}, bodies:serverBodies(), holding:SERVER_PATHS});
    await settled(page);
    if (!firstPageLoad) clickTab(page, tab);
    await settled(page);
    assert.equal(visible(page, tab), false, 'still loading');
    const old = page.held.splice(0);
    for (const id of change.ids) await typeServer(page, id);
    for (const entry of old) entry.resolve();
    await settled(page);
    const newer = page.held.length;
    if (newer) assert.equal(visible(page, tab), false, 'answers of the previous server do not open the view');
    page.holding.clear();
    while (page.held.length) await releaseHeld(page, () => true);
    await settled(page);
    assert.ok(visible(page, tab), 'the view opens for the current server');
    const text = panelOf(page, tab).textContent;
    assert.match(text, change.shows, 'shows the current server');
    assert.doesNotMatch(text, change.hides, 'nothing of another server');
    assert.doesNotMatch(text, LOADING, 'nothing is left loading');
    if (change.shows === FAILURE_TEXT) assertNoSilentBlock(page, tab, 'after an invalid id');
    else assertNoEmptyBlock(page, tab, 'after the load', ['#voice-recent-sessions']);
    assert.deepEqual(page.errors, []);
    page.dom.window.close();
}
async function failAfterChange(tab) {
    const page = openDelivered({hash:'#'+tab, data:{}, bodies:serverBodies()});
    await settled(page);
    SERVER_PATHS.forEach(path => page.failing.add(path));
    await typeServer(page, GUILD_B);
    await settled(page);
    const text = panelOf(page, tab).textContent;
    assert.doesNotMatch(text, LOADING, 'nothing is left loading');
    assert.doesNotMatch(text, SERVER_A, 'no figure of the previous server');
    assert.match(text, FAILURE_TEXT, 'the failure is named');
    assertNoSilentBlock(page, tab, 'after a failed reload');
    assert.deepEqual(page.errors, []);
    page.dom.window.close();
}
async function checkChangeWhileLoading() {
    const failures = [];
    const run = async (name, task) => {
        try { await task(); } catch (error) { failures.push(name+': '+error.message.split('\n')[0].slice(0, 200)); }
    };
    for (const tab of Object.keys(SERVER_READS)) {
        for (const change of CHANGES) {
            await run(tab+', server changed '+change.name+' while the view loads', () => changeWhileLoading(tab, change, false));
        }
        await run(tab+', server changed during the first page load', () => changeWhileLoading(tab, CHANGES[0], true));
        await run(tab+', reload after the change fails', () => failAfterChange(tab));
    }
    assert.deepEqual(failures, []);
}
async function checkLoaderFailures() {
    const failed = {source:'agent.verbinder', count:3};
    const brain = {...richPayload('/api/brain/overview'), ledger_week:[{...failed, decision:'error'}], top_reasons:[{...failed, reason:'lade_t1:pool timed out'}]};
    const page = openDelivered({hash:'#brain', data:{...partData(), brain}});
    await settled(page);
    const {document} = page.dom.window;
    assert.match(document.getElementById('brain-ledger-body').textContent, /Verbinder-Vorschläge/, 'a row of a failed loader is listed');
    assert.equal(document.querySelector('#brain-ledger-body td.status-error').textContent, '3', 'it is counted in the error column');
    assert.match(document.getElementById('brain-reasons').textContent, /Suche nach Alleinsitzenden im Voice fehlgeschlagen/, 'its reason is named');
    assert.deepEqual(page.errors, []);
    page.dom.window.close();
}
async function checkServerChange() {
    const serverReads = requests => requests.filter(url => url !== '/api/brain/overview' && !ALL_SERVERS(url) && SERVER_PATHS.includes(url.split('?')[0]));
    const noServerOnWideReads = (page, tab) => assert.deepEqual(page.requests.filter(url => ALL_SERVERS(url) && url.includes('guild_id=')), [], tab+': views across all servers send no server id');
    const panelText = (page, tab) => panelOf(page, tab).textContent;
    const selectMember = async page => {
        const {document} = page.dom.window;
        document.getElementById('voice-history-user').value = 'Alex';
        document.getElementById('voice-user-apply').click();
        await settled(page);
        document.querySelector('.search-result').click();
        await settled(page);
    };
    for (const [tab, reads] of Object.entries(SERVER_READS)) {
        const data = partData();
        if (tab === 'brain') delete data.brain;
        const page = openDelivered({hash:'#'+tab, data, bodies:serverBodies()});
        await settled(page);
        const {document} = page.dom.window;
        assert.equal(document.getElementById('insights-guildId').getAttribute('autocomplete'), 'off', 'the browser never restores another server over the delivered figures');
        if (tab === 'activity') await selectMember(page);
        const note = document.getElementById('facts-server');
        assert.ok(note.hidden && !note.textContent, 'the main server is not named on the start page');
        noServerOnWideReads(page, tab);
        const unscoped = serverReads(page.requests).filter(url => !url.includes('guild_id='+GUILD_A));
        assert.deepEqual(unscoped, [], tab+': every server request names the typed server');
        assert.match(panelText(page, tab), SERVER_A, tab+': shows the first server');
        SERVER_PATHS.forEach(path => page.holding.add(path));
        clickTab(page, tab);
        await settled(page);
        const before = page.requests.length;
        await typeServer(page, GUILD_B);
        const sent = serverReads(page.requests.slice(before));
        for (const read of reads.filter(read => !(tab === 'activity' && read === 'voice-history?mode='))) assert.ok(sent.some(url => url.startsWith('/api/'+read)), tab+': the change reloads '+read+' at once: '+sent);
        assert.deepEqual(page.requests.slice(before).filter(ALL_SERVERS), [], tab+': views across all servers are not reloaded');
        assert.equal(note.textContent, `Zahlen für Server ${GUILD_B}.`, 'the start page names another server');
        assert.equal(note.hidden, false);
        assert.ok(sent.every(url => url.includes('guild_id='+GUILD_B) && !url.includes('user_id=')), tab+': reloads name the new server and no member: '+sent);
        assert.doesNotMatch(panelText(page, tab), SERVER_A, tab+': no figure of the previous server stays while loading');
        assert.match(panelText(page, tab), LOADING, tab+': the reload is named');
        assertNoEmptyBlock(page, tab, 'while the reload runs');
        page.holding.clear();
        await releaseHeld(page, url => url.includes('guild_id='+GUILD_B));
        await releaseHeld(page, () => true);
        assert.match(panelText(page, tab), SERVER_B, tab+': shows the new server');
        assert.doesNotMatch(panelText(page, tab), SERVER_A, tab+': a late answer of the previous server is dropped');
        if (tab === 'activity') {
            assert.match(document.getElementById('voice-search-hint').textContent, /Ausgewählt: GesamtMitglied\. Die Werte zu diesem Mitglied zählen alle Server\./, 'the member stays selected');
            for (const id of ['voice-recent-sessions', 'co-network-list']) assert.match(document.getElementById(id).textContent, EVERY_SERVER, id+' keeps its figures across all servers');
            assert.match(panelText(page, tab), /Gilt für alle Server\./, 'the co-players name their scope');
        }
        if (tab === 'insights') {
            assert.match(document.getElementById('retention-recent').textContent + document.getElementById('retention-summary').textContent, EVERY_SERVER, 'retention keeps its figures across all servers');
            assert.match(document.getElementById('retention-recent').closest('section').textContent, /Gilt für alle Server\./, 'retention names its scope');
        }
        noServerOnWideReads(page, tab);
        for (const other of Object.keys(SERVER_READS).filter(name => name !== tab)) {
            clickTab(page, other);
            await settled(page);
            assert.ok(visible(page, other), tab+' then '+other+': the other view opens');
            assert.match(panelText(page, other), SERVER_B, tab+' then '+other+': shows the new server');
            assert.doesNotMatch(panelText(page, other), SERVER_A, tab+' then '+other+': nothing of the previous server');
        }
        clickTab(page, tab);
        await settled(page);
        await typeServer(page, 'not-an-id');
        assert.doesNotMatch(panelText(page, tab), SERVER_A, tab+': an invalid id shows no figures');
        assert.doesNotMatch(panelText(page, tab), SERVER_B, tab+': an invalid id shows no figures');
        assert.match(panelText(page, tab), /nicht geladen|fehlgeschlagen|gültige Server-ID|Eingabe ist ungültig/, tab+': an invalid id is named');
        await typeServer(page, GUILD_A);
        assert.ok(note.hidden && !note.textContent, 'the main server is not named again');
        assert.match(panelText(page, tab), SERVER_A, tab+': the first server comes back');
        assert.doesNotMatch(panelText(page, tab), SERVER_B, tab+': nothing of the second server stays');
        for (const other of Object.keys(SERVER_READS).filter(name => name !== tab)) {
            clickTab(page, other);
            await settled(page);
            assert.match(panelText(page, other), SERVER_A, other+': a view opened before the change loads the typed server again');
            assert.doesNotMatch(panelText(page, other), SERVER_B, other+': a view opened before the change keeps nothing of the previous server');
        }
        assert.deepEqual(page.errors, []);
        page.dom.window.close();
    }
}
async function checkOverviewFacts() {
    const page = openDelivered({data:partData(), bodies:{'/api/leave-timing':payload('/api/leave-timing')}});
    const {document} = page.dom.window;
    await settled(page);
    for (const [id, text] of Object.entries(factsTexts(document))) assert.ok(text.trim() && !/nicht geladen/.test(text), id+' shows figures: '+text);
    assert.equal(document.querySelectorAll('.tab-panel[data-tab="overview"] canvas').length, 3, 'three curves are drawn');
    assert.doesNotMatch(document.querySelector('.tab-panel[data-tab="overview"]').textContent, /undefined|NaN|null/, 'no raw values');
    assert.match(factsTexts(document)['facts-leaving'], /Im ersten Monat2 · 50 %/);
    assert.match(factsTexts(document)['facts-leaving'], /4 Austritte in den letzten 30 Tagen\. Bei 1 davon ist weder eine Nachricht noch ein Voice-Besuch aufgezeichnet\./);
    assert.doesNotMatch(factsTexts(document)['facts-leaving'], /Beitritt unbekannt/, 'an empty unknown group is not listed');
    assert.equal(page.dom.window.document.querySelectorAll('.tab-panel[data-tab="overview"] details').length, 0, 'nothing on the start page is collapsed');
    for (const link of [...document.querySelectorAll('.tab-panel[data-tab="overview"] a.detail-link')]) {
        document.querySelector('.tab-btn[data-tab="overview"]').click();
        await settled(page);
        link.click();
        await settled(page);
        const tab = link.getAttribute('href').slice(1);
        const target = document.getElementById(link.dataset.section);
        assert.equal(document.querySelector('.tab-panel.active').dataset.tab, tab, 'detail link opens '+tab);
        assert.ok(target && document.querySelector('.tab-panel.active').contains(target), 'detail link target exists: '+link.dataset.section);
        for (let node = target.closest('details'); node; node = node.parentElement.closest('details')) assert.ok(node.open, 'collapsed section is opened for '+link.dataset.section);
    }
    assert.deepEqual(page.errors, [], 'facts: no script errors');
    page.dom.window.close();
    const failing = openDelivered({data:partData(), failing:['/api/leave-timing']});
    await settled(failing);
    const texts = factsTexts(failing.dom.window.document);
    assert.match(texts['facts-leaving'], /Austritte konnten nicht geladen werden/);
    for (const [id, text] of Object.entries(texts)) if (id !== 'facts-leaving') assert.doesNotMatch(text, /nicht geladen/, id+' stays when one source fails');
    failing.dom.window.close();
    const empty = openDelivered({data:partData(), bodies:{
        '/api/leave-timing':{days:30,total:0,never_active:0,stayed:{under_day:0,under_month:0,under_half_year:0,under_year:0,over_year:0,unknown:0}}, '/api/user-retention':{recently_away:[]}, '/api/message-activity':{top_users:[]},
        '/api/voice-history':{daily:[],top_users:[]}, '/api/insights/growth':{live:{periods:[]}}, '/api/insights/engagement':{live:{periods:[]}},
        '/api/insights/retention':{live:{cohorts:[]}}, '/api/insights/overview':{live:{period:{start:'2026-12-28',end:'2027-01-04'},cards:[{key:'new_members',value:3,previous:0,change_pct:null},{key:'contributors',value:null,previous:null,change_pct:null}]}},
    }});
    await settled(empty);
    const emptyText = empty.dom.window.document.querySelector('.tab-panel[data-tab="overview"]').textContent;
    assert.doesNotMatch(emptyText, /undefined|NaN|null|Infinity/, 'empty data stays readable');
    assert.match(emptyText, /28\. Dezember bis 3\. Januar gegen die Woche davor/);
    for (const id of FACT_BLOCKS) assert.ok(empty.dom.window.document.getElementById(id).textContent.trim(), id+' names its empty state');
    assert.deepEqual(empty.errors, [], 'facts: empty data causes no script errors');
    empty.dom.window.close();
}
async function checkDeliveredPage() {
    const partRequests = page => page.calls.filter(path => Object.values(PART_PATHS).includes(path));
    for (const viewer of Object.keys(VIEWERS)) {
        for (const hash of ['', '#clips']) {
            const label = viewer+(hash || '#overview');
            const page = openDelivered({viewer, hash, auth:'slow'});
            const {document} = page.dom.window;
            await paintReady();
            assert.deepEqual(headerState(document), expectedHeader(viewer), label+': header before the check answers');
            assertStartView(page, label);
            assertClipCounts(page, label);
            assert.equal(document.getElementById('tab-status').textContent, '', label+': the opened tab shows no waiting state');
            await wait(30);
            assert.deepEqual(partRequests(page), [], label+': delivered parts are not fetched again');
            for (const abort of page.aborts.splice(0)) abort();
            await wait(30);
            assert.deepEqual(headerState(document), expectedHeader(viewer), label+': header after the check timed out');
            assert.deepEqual(page.errors, [], label);
            page.dom.window.close();
        }
        for (const auth of ['ok', 500, 401]) {
            const page = openDelivered({viewer, auth});
            await wait(30);
            const state = headerState(page.dom.window.document);
            const signedOut = auth === 401;
            assert.deepEqual(state, expectedHeader(signedOut ? 'anonymous' : viewer), viewer+': header after auth/me '+auth);
            assert.equal(page.dom.window.document.getElementById('auth-login-link').getAttribute('href'), '/auth/discord/login?next=%2Fadmin');
            page.dom.window.close();
        }
    }
    const empty = openDelivered({data:{server_stats:richPayload(PART_PATHS.server_stats), member_events:{events:[]}, clips:{waiting:0,ready:0,open_projects:0,failed_tasks:0}, scrims:{match_request_summaries:[]}, brain:{report_stale:false}}});
    await paintReady();
    assertStartView(empty, 'nothing open');
    assert.equal(empty.dom.window.document.getElementById('attention-list').textContent, 'Nichts offen.');
    assert.match(empty.dom.window.document.getElementById('clips-counts').textContent, /Gerade ist nichts offen/);
    empty.dom.window.close();
    for (const [part, url] of Object.entries(PART_PATHS)) {
        for (const failing of [[], [url]]) {
            const label = 'without '+part+(failing.length ? ', request fails' : '');
            const data = fullPageData();
            delete data[part];
            const page = openDelivered({data, failing, hash:PART_HASHES[part] || ''});
            const {document} = page.dom.window;
            await paintReady();
            if (part === 'server_stats') assert.ok(document.querySelectorAll('#attention-list li').length, label+': the list is visible at once');
            else assert.equal(document.querySelectorAll('#server-stats-summary > *').length, 1, label+': the all-time line is visible at once');
            assert.ok(document.querySelector('.tab-panel[data-tab="overview"]').classList.contains('ready'), label);
            assert.doesNotMatch(document.getElementById('attention-list').textContent, /Nichts offen/, label+': an unchecked source is not reported as done');
            await wait(60);
            assert.ok(page.calls.includes(url), label+': the missing part is loaded the existing way');
            const active = document.querySelector('.tab-panel.active');
            assertShown(page, active, label);
            assert.doesNotMatch(active.textContent, LOADING, label);
            if (failing.length) assert.match(active.textContent, /Nicht geprüft|konnten? nicht geladen werden/, label+': the failure is named');
            assert.deepEqual(page.errors, [], label);
            page.dom.window.close();
        }
    }
    const later = openDelivered();
    await wait(30);
    later.dom.window.document.getElementById('server-stats-refresh').click();
    later.dom.window.document.querySelector('.tab-btn[data-tab="clips"]').click();
    await wait(30);
    later.dom.window.document.getElementById('clips-refresh').click();
    await wait(60);
    for (const part of ['server_stats','clips','scrims','brain']) assert.ok(later.calls.includes(PART_PATHS[part]), 'refresh reads '+PART_PATHS[part]+' again');
    assertStartView(later, 'after refresh');
    assertClipCounts(later, 'after refresh');
    assert.deepEqual(later.errors, []);
    later.dom.window.close();
    await checkFailedRefresh();
}
async function checkFailedRefresh() {
    for (const status of ['failing', 'denied']) {
        const page = openDelivered();
        const {document} = page.dom.window;
        await wait(30);
        const list = () => document.getElementById('attention-list').textContent;
        const counts = () => document.querySelectorAll('#clips-counts dd').length;
        const before = document.querySelectorAll('#attention-list a').length;
        for (const url of [PART_PATHS.clips, PART_PATHS.scrims, PART_PATHS.brain]) page[status].add(url);
        document.getElementById('server-stats-refresh').click();
        await wait(60);
        document.querySelector('.tab-btn[data-tab="clips"]').click();
        await wait(30);
        document.getElementById('clips-refresh').click();
        await wait(60);
        if (status === 'failing') {
            assert.equal(document.querySelectorAll('#attention-list a').length, before, 'a passing failure keeps the delivered rows');
            assert.equal(counts(), 4, 'a passing failure keeps the delivered counts');
            assert.match(list(), /Clips: Aktualisieren fehlgeschlagen.*Zweitgehirn: Aktualisieren fehlgeschlagen/);
        } else {
            assert.equal(document.querySelectorAll('#attention-list a').length, 0, 'a refused read removes the delivered rows');
            assert.equal(counts(), 0, 'a refused read removes the delivered counts');
            assert.match(list(), /Nicht geprüft: Clips, Scrims, Zweitgehirn/);
        }
        const refresh = () => refreshBoth(page);
        const marks = () => [document.querySelectorAll('#clips-counts .stale-hint').length, (list().match(/Clips: Aktualisieren fehlgeschlagen/g) || []).length];
        await refresh();
        if (status === 'failing') assert.deepEqual(marks(), [1, 1], 'two passing failures leave one mark each');
        page[status].clear();
        await refresh();
        assertRecovered(page, status);
        assert.deepEqual(page.errors, []);
        page.dom.window.close();
    }
    const data = fullPageData();
    delete data.clips;
    const page = openDelivered({data, failing:[PART_PATHS.clips]});
    const {document} = page.dom.window;
    await wait(60);
    document.querySelector('.tab-btn[data-tab="clips"]').click();
    await wait(60);
    assert.equal(document.querySelectorAll('#clips-counts dd').length, 0, 'no counts without any successful read');
    assert.match(document.getElementById('clips-counts').textContent, /konnte nicht geladen werden/);
    page.failing.clear();
    await refreshBoth(page);
    assertRecovered(page, 'missing part');
    assert.deepEqual(page.errors, []);
    page.dom.window.close();
}
async function refreshBoth(page) {
    const {document} = page.dom.window;
    for (const [tab, button] of [['overview', 'server-stats-refresh'], ['clips', 'clips-refresh']]) {
        document.querySelector('.tab-btn[data-tab="'+tab+'"]').click();
        await wait(30);
        document.getElementById(button).click();
        await wait(60);
    }
}
function assertRecovered(page, label) {
    const {document} = page.dom.window;
    assert.equal(document.querySelectorAll('#clips-counts dd').length, 4, label+': the counts come back');
    assert.equal(document.querySelectorAll('#clips-counts > *:not(dl)').length, 0, label+': no old note stays beside the counts');
    assert.doesNotMatch(document.getElementById('attention-list').textContent, /Aktualisieren fehlgeschlagen|Nicht geprüft|Wird geprüft/, label);
    assert.ok(document.querySelectorAll('#attention-list a').length, label+': the rows come back');
}
function loadPage(mode = 'ok', hang = null) {
    const page = {mode, errors:[], timers:new Map(), charts:[], aborts:[], held:[], hang, hold:null};
    const virtualConsole = new VirtualConsole();
    virtualConsole.on('jsdomError', error => page.errors.push(error.message));
    page.dom = new JSDOM(deliver(), {
        url:'https://admin.example.test/admin#betrieb',runScripts:'dangerously',pretendToBeVisual:true,virtualConsole,
        beforeParse(window) {
            const realSet = window.setTimeout.bind(window), realClear = window.clearTimeout.bind(window);
            let nextTimer = 1e9;
            window.setTimeout = (task, delay, ...rest) => {
                if (!(delay >= 4000)) return realSet(task, delay, ...rest);
                page.timers.set(++nextTimer, task);
                return nextTimer;
            };
            window.clearTimeout = id => { if (!page.timers.delete(id)) realClear(id); };
            window.setInterval = () => 1;
            window.console.error = () => {};
            window.matchMedia = () => ({matches:false,addListener(){},addEventListener(){}});
            window.HTMLElement.prototype.scrollIntoView = function(){};
            window.HTMLCanvasElement.prototype.getContext = function() { return {canvas:this}; };
            window.Chart = class { constructor(canvas,config) {this.canvas=canvas.canvas||canvas;this.data=config.data;this.options=config.options;page.charts.push(this);} destroy(){this.destroyed=true;} resize(){} update(){} };
            window.Chart.defaults={};
            window.vis = {Network:networkStub()};
            window.AbortSignal.timeout = () => {
                const controller = new window.AbortController();
                page.aborts.push(() => controller.abort(new window.DOMException('timeout','TimeoutError')));
                return controller.signal;
            };
            window.fetch = async function(url,options={}) {
                const uri = new URL(url,'https://admin.example.test');
                if (page.hang === uri.pathname) return new Promise((_, reject) => options.signal.addEventListener('abort', () => reject(options.signal.reason)));
                if (page.hold === uri.pathname) return new Promise(resolve => page.held.push(body => resolve({ok:true,status:200,statusText:'Test',headers:{get(){return null;}},async json(){return body;},async text(){return JSON.stringify(body);}})));
                const auth = uri.pathname === '/api/auth/me';
                const mode = auth ? 'ok' : page.mode;
                const status = {ok:200,expired:401,denied:403,down:503,agent:503}[mode];
                const body = mode === 'agent' ? {error:'agent_session_unavailable',message:'Die Agenten-Sitzung ist gerade nicht verfügbar.'} : mode === 'ok' ? richPayload(url) : {};
                const response = {ok:mode === 'ok',status,statusText:'Test',headers:{get(){return null;}},async json(){return body;},async text(){return mode === 'ok' || mode === 'agent' ? JSON.stringify(body) : 'Nicht verfügbar';}};
                response.clone = () => response;
                return response;
            };
        },
    });
    return page;
}
const isShown = element => {
    for (let node = element; node && node.classList && !node.classList.contains('tab-panel'); node = node.parentElement) {
        if (node.hidden || node.classList.contains('audit-hidden') || node.style.display === 'none') return false;
    }
    return true;
};
async function openTab(page, name) {
    const {document, Event} = page.dom.window;
    document.querySelector('.tab-btn[data-tab="'+name+'"]').click();
    await wait(15);
    const panel = document.querySelector('.tab-panel[data-tab="'+name+'"]');
    for (const button of panel.querySelectorAll('button[id]')) if (/refresh|map-reload/i.test(button.id)) button.click();
    panel.querySelector('#audit-filters')?.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true}));
    await wait(60);
    return panel;
}
const panelText = panel => [panel.textContent, ...[...panel.querySelectorAll('input:not([type=checkbox]):not([type=date]),textarea')].map(field => field.value)].join('\n');
function assertNothingPending(page, panel, label) {
    assert.doesNotMatch(panel.textContent, LOADING, label+': no loading text stays after the request ended');
    for (const empty of panel.querySelectorAll('[id$="-empty"],[id$="Empty"]')) {
        if (empty.id === 'insights-importedEmpty') { if (!/den Stand von/.test(panel.textContent)) assert.match(empty.textContent, /^Keine aktuellen Daten|Agenten-Sitzung/, label+': the import slot names the failure'); }
        else if (!/den Stand von/.test(panel.textContent)) assert.ok(!isShown(empty), label+': empty text '+empty.id+' is hidden after a failed load');
    }
}
function assertCleared(page, panel, label) {
    assertNothingPending(page, panel, label);
    const left = panelText(panel).split('\n').map(line => line.trim()).filter(line => MARKER.test(line));
    assert.deepEqual(left, [], label+': nothing of the old data stays');
    assert.doesNotMatch(panel.textContent, AGE_CLAIM, label+': a cleared view claims no age');
    for (const chart of page.charts) if (panel.contains(chart.canvas)) assert.ok(chart.destroyed, label+': chart '+chart.canvas.id+' is destroyed');
}
async function sweepEveryView() {
    const probe = loadPage();
    const tabs = [...probe.dom.window.document.querySelectorAll('.tab-btn[data-tab]')].map(button => button.dataset.tab);
    probe.dom.window.close();
    const scripted = tabs.filter(name => name !== 'betrieb');
    const problems = [];
    const check = (assertion) => { try { assertion(); } catch (error) { problems.push(error.message.split('\n').slice(0,6).join(' | ')); } };
    for (const name of scripted) {
        for (const failure of ['expired','denied','down','agent']) {
            const page = loadPage();
            await wait(250);
            let panel = await openTab(page, name);
            check(() => assert.match(panelText(panel), MARKER, name+': the fixture reaches the view'));
            page.mode = failure;
            panel = await openTab(page, name);
            if (failure === 'denied') check(() => assertCleared(page, panel, name+'/403'));
            if (failure === 'expired') check(() => assertCleared(page, panel, name+'/401'));
            if (failure === 'down') check(() => {
                assertNothingPending(page, panel, name+'/503');
                if (MARKER.test(panelText(panel))) assert.match(panel.textContent, /den Stand von/, name+'/503: kept data is marked as old');
                if (name === 'brain') {
                    for (const id of ['brain-map-error','brain-knowledge-stamp']) assert.match(panel.querySelector('#'+id).textContent, /den Stand von/, id+'/503: the kept part names its age');
                    assert.equal(panel.querySelector('#brain-map-layout').hidden, false, 'brain/503: the map stays');
                    assert.match(panel.querySelector('#brain-knowledge-summary').textContent, MARKER, 'brain/503: the knowledge figures stay');
                }
            });
            page.dom.window.close();
            const cold = loadPage(failure);
            await wait(250);
            panel = await openTab(cold, name);
            check(() => assertCleared(cold, panel, name+'/'+failure+' on first load'));
            check(() => assertShown(cold, panel, name+'/'+failure+' on first load'));
            if (failure === 'agent') {
                cold.mode = 'ok';
                for (let round = 0; round < 3; round++) {
                    const due = [...cold.timers.values()];
                    cold.timers.clear();
                    for (const task of due) task();
                    await wait(60);
                }
                check(() => assert.match(panelText(panel), MARKER, name+': the view recovers on its own after an agent failure'));
            }
            check(() => assert.deepEqual(cold.errors.filter(message => !(failure === 'expired' && /navigation to another Document/.test(message))), [], name+': no script errors'));
            cold.dom.window.close();
        }
    }
    assert.deepEqual(problems, []);
    return scripted.length;
}
function assertShown(page, panel, label) {
    assert.ok(panel.classList.contains('ready'), label+': a failed part never keeps the tab hidden');
    assert.equal(page.dom.window.document.getElementById('tab-status').textContent, '', label+': the waiting state is gone');
}
async function checkChartLibrary() {
    const bytes = fs.readFileSync(path.join(__dirname, '../service/static/vendor', path.basename(CHART_PATH)));
    assert.equal(createHash('sha384').update(bytes).digest('base64'), CHART_SHA384, 'the vendored library is the pinned release');
    assert.ok(routes.some(route => route.test(CHART_PATH)), 'the library has a route');
    const head = html.slice(0, html.indexOf('</head>'));
    assert.doesNotMatch(head, /<(script|link)\b[^>]*(src|href)\s*=\s*["'](https?:)?\/\/|@import/i, 'no external resource stands before the first view');
    const page = openDelivered({library: false});
    const {window} = page.dom;
    const {document} = window;
    const libraries = () => [...document.querySelectorAll('script[src="'+CHART_PATH+'"]')];
    const open = async name => { document.querySelector('.tab-btn[data-tab="'+name+'"]').click(); await wait(60); };
    const insights = document.querySelector('.tab-panel[data-tab="insights"]');
    await wait(60);
    assert.equal(libraries().length, 1, 'the three start view curves ask for the library once');
    libraries()[0].onerror();
    await wait(60);
    assert.equal(document.querySelectorAll('.tab-panel[data-tab="overview"] .chart-note').length, 3, 'each curve names the missing library');
    assert.ok(document.querySelectorAll('#facts-sources li').length, 'the figures beside the curves stay');
    await open('insights');
    assert.equal(libraries().length, 1, 'the next chart asks for the library again');
    libraries()[0].onerror();
    await wait(60);
    assert.equal(libraries().length, 0);
    assert.ok(insights.querySelectorAll('.chart-note').length > 0, 'a missing library is named in the chart area');
    for (const note of insights.querySelectorAll('.chart-note')) assert.equal(note.textContent, 'Das Diagramm konnte nicht geladen werden.');
    assert.ok(insights.classList.contains('ready') && insights.classList.contains('active'), 'the rest of the tab works');
    await open('overview');
    await open('insights');
    assert.equal(libraries().length, 1, 'the next opening tries again');
    const drawn = [];
    window.Chart = class { constructor(canvas) {drawn.push(canvas.id);} destroy(){} resize(){} update(){} };
    libraries()[0].onload();
    await wait(60);
    assert.ok(drawn.includes('member-source-chart'), 'the charts are drawn once the library is there');
    assert.equal(insights.querySelectorAll('.chart-note').length, 0);
    assert.deepEqual(page.errors, [], 'chart library: no script errors');
    window.close();
}
function watchSwitches(page) {
    const {document, MutationObserver} = page.dom.window;
    const violations = [];
    const check = () => {
        const active = [...document.querySelectorAll('.tab-panel.active')];
        if (!active.length) return;
        if (active.length !== 1) { violations.push('panels shown: '+active.length); return; }
        const name = active[0].dataset.tab;
        const button = document.querySelector('.tab-btn[data-tab="'+name+'"]');
        const label = button.textContent;
        const marked = [...document.querySelectorAll('.tab-btn.active')];
        if (marked.length !== 1 || marked[0] !== button) violations.push(name+': active button does not match');
        if (document.getElementById('page-title').textContent !== label) violations.push(name+': title does not match');
        if (document.title !== label+' · Discord-Verwaltung') violations.push(name+': document title does not match');
        if (!active[0].classList.contains('ready')) violations.push(name+': shown before it is ready');
        if (LOADING.test(active[0].textContent)) violations.push(name+': shows a loading text '+active[0].textContent.match(LOADING)[0]);
    };
    const observer = new MutationObserver(check);
    for (const panel of document.querySelectorAll('.tab-panel')) observer.observe(panel, {attributes:true, attributeFilter:['class']});
    return {violations, check};
}
const TAB_PATHS = {
    insights:'/api/insights/overview', activity:'/api/voice-history', deadlock:'/api/deadlock/heroes',
    audit:'/api/audit-log', entwicklung:'/api/repo-activity',
};
const SEEDED_TABS = ['clips', 'scrims', 'brain'];
function tabHarness(options = {}) {
    const page = openDelivered(options);
    const {document} = page.dom.window;
    page.watch = watchSwitches(page);
    page.shown = () => document.querySelector('.tab-panel.active')?.dataset.tab || null;
    page.status = () => document.getElementById('tab-status').textContent;
    page.busy = () => [...document.querySelectorAll('.tab-btn[aria-busy="true"]')].map(button => button.dataset.tab);
    page.label = name => document.querySelector('.tab-btn[data-tab="'+name+'"]').textContent;
    page.choose = async name => { document.querySelector('.tab-btn[data-tab="'+name+'"]').click(); await wait(30); };
    page.release = async (path = null) => {
        const due = page.held.filter(entry => !path || entry.path === path);
        page.held = page.held.filter(entry => !due.includes(entry));
        page.holding = new Set([...page.holding].filter(held => path && held !== path));
        for (const entry of due) entry.resolve();
        await wait(60);
    };
    return page;
}
function assertQuiet(page, label) {
    page.watch.check();
    assert.deepEqual(page.watch.violations, [], label);
    assert.deepEqual(page.errors.filter(message => !/navigation to another Document/.test(message)), [], label+': no script errors');
    page.dom.window.close();
}
function assertWaiting(page, target, from, label) {
    assert.equal(page.shown(), from, label+': the view before stays in place');
    assert.equal(page.status(), 'Bereich „'+page.label(target)+'“ wird geöffnet', label+': the status names the tab');
    assert.deepEqual(page.busy(), [target], label+': the chosen button is busy');
}
function assertArrived(page, target, label) {
    assert.equal(page.shown(), target, label);
    assert.equal(page.status(), '', label+': the status is empty');
    assert.deepEqual(page.busy(), [], label+': no button stays busy');
}
const LIMIT_MS = 8000;
const SCRIPT_GLOBALS = {'chart':window => { window.Chart = class { constructor(canvas, config) { this.data = config.data; this.options = config.options; } destroy() {} resize() {} update() {} }; window.Chart.defaults = {}; }, 'graph':window => { window.vis = {Network:networkStub()}; }};
const scriptsIn = page => [...page.dom.window.document.querySelectorAll('head script[src]')];
const panelOf = (page, name) => page.dom.window.document.querySelector('.tab-panel[data-tab="'+name+'"]');
const visible = (page, name) => panelOf(page, name).classList.contains('active');
const clickTab = (page, name) => page.dom.window.document.querySelector('.tab-btn[data-tab="'+name+'"]').click();
const SCRIPT = 'script:';
function scriptsOpenPage(data, hash, held) {
    const page = openDelivered({data, hash, library:false, holding:held.filter(path => !path.startsWith(SCRIPT))});
    page.holdingScripts = new Set(held.filter(path => path.startsWith(SCRIPT)).map(path => path.slice(SCRIPT.length)));
    page.finished = new Set();
    page.settle = () => {
        for (const script of scriptsIn(page)) {
            const src = script.getAttribute('src');
            if (page.finished.has(script) || page.holdingScripts.has(src)) continue;
            page.finished.add(script);
            SCRIPT_GLOBALS[src.includes('chart') ? 'chart' : 'graph'](page.dom.window);
            script.onload?.();
        }
    };
    return page;
}
async function rest(page) {
    for (let turn = 0; turn < 8; turn++) { await wait(15); page.settle(); }
}
async function openSettled(data, hash, held = []) {
    const page = scriptsOpenPage(data, hash, held);
    await rest(page);
    return page;
}
async function release(page) {
    page.holding = new Set();
    page.holdingScripts = new Set();
    for (const entry of page.held.splice(0)) entry.resolve();
    await rest(page);
}
async function reachLimit(page) {
    for (const abort of page.aborts.splice(0)) { if (abort.ms <= LIMIT_MS) abort(); else page.aborts.push(abort); }
    for (const timer of page.timers.splice(0)) { if (timer.ms <= LIMIT_MS) timer.task(); else page.timers.push(timer); }
    await rest(page);
}
const startedBy = page => [...page.calls.filter(path => path !== '/api/auth/me'), ...scriptsIn(page).map(script => SCRIPT+script.getAttribute('src'))];
async function requestsOfTab(data, name) {
    const page = scriptsOpenPage(data, name === 'overview' ? '' : '#clips', []);
    if (name !== 'overview') {
        await rest(page);
        page.calls.length = 0;
        clickTab(page, name);
    }
    await rest(page);
    const paths = [...new Set(startedBy(page))];
    assert.ok(visible(page, name), name+': the tab opens when every answer arrives');
    page.dom.window.close();
    return paths;
}
function settledMarkup(panel) {
    return panel.innerHTML;
}
async function changesAfterOpening(page, name) {
    const before = settledMarkup(panelOf(page, name));
    await release(page);
    const after = settledMarkup(panelOf(page, name));
    if (after === before) return '';
    let at = 0;
    while (before[at] === after[at]) at++;
    return 'changes after opening near '+JSON.stringify(after.slice(Math.max(0, at - 80), at + 60));
}
const fieldsOf = panel => [...panel.querySelectorAll('input,select,textarea,[contenteditable]')];
const isEditable = field => !['hidden','file'].includes(field.type) && !field.readOnly && !field.disabled;
const fieldValue = field => field.type === 'checkbox' || field.type === 'radio' ? field.checked : field.value;
function snapshot(panel) {
    const seen = new Map();
    return fieldsOf(panel).map(field => {
        const name = field.id || field.getAttribute('aria-label') || (field.closest('label')?.firstChild?.textContent || field.getAttribute('placeholder') || field.className || field.tagName).trim();
        const nth = seen.get(name) || 0;
        seen.set(name, nth + 1);
        return {key:name+'#'+nth, value:fieldValue(field), field};
    });
}
const TYPED_DATES = {date:'2026-08-03', time:'13:37', 'datetime-local':'2026-12-24T13:37'};
function typeInto(window, field, number) {
    const textual = field.tagName === 'TEXTAREA' || ['text','search'].includes(field.type);
    if (field.type === 'checkbox' || field.type === 'radio') field.checked = field.type === 'radio' || !field.checked;
    else if (field.tagName === 'SELECT') {
        const other = [...field.options].find(option => option.value !== field.value && !option.disabled);
        if (!other) return;
        field.value = other.value;
    } else if (field.type === 'number') field.value = String(4300 + number);
    else field.value = TYPED_DATES[field.type] || (field.inputMode === 'numeric' ? '98765' + number : 'MrkGetippt' + number);
    field.dispatchEvent(new window.Event('input', {bubbles:true}));
    if (!textual) field.dispatchEvent(new window.Event('change', {bubbles:true}));
}
async function typeEverywhere(page, name) {
    const {window} = page.dom.window;
    const panel = panelOf(page, name);
    const before = new Map(snapshot(panel).map(entry => [entry.key, entry.value]));
    const touched = new Set();
    for (let index = 0; index < fieldsOf(panel).length; index++) {
        const entry = snapshot(panel)[index];
        if (!isEditable(entry.field)) continue;
        typeInto(page.dom.window, entry.field, index);
        touched.add(entry.key);
        await paintReady();
    }
    await settled(page);
    return snapshot(panel).filter(entry => touched.has(entry.key) && before.get(entry.key) !== entry.value).map(({key, value, field}) => ({key, value, fixed:Boolean(field.id), choice:field.tagName === 'SELECT'}));
}
function lostFields(page, name, typed, only = () => true) {
    const now = new Map(snapshot(panelOf(page, name)).map(entry => [entry.key, entry]));
    const offered = entry => !entry.choice || [...(now.get(entry.key)?.field.options || [])].some(option => option.value === entry.value);
    return typed.filter(entry => only(entry, offered) && now.get(entry.key)?.value !== entry.value).map(entry => entry.key);
}
function typedBodies(state) {
    const t = text => state.version ? text + ' neu' : text;
    const n = number => number + state.version;
    const full = () => state.version !== 'empty';
    const list = rows => (state.empty && !state.version) || state.gone ? [] : rows;
    const slot = (day, from) => ({day, from, to:from + 120});
    const teams = [{id:1, name:t('MrkTeamEins'), members:[{display_name:'MrkSpieler', role:'player'}]}, {id:2, name:t('MrkTeamZwei'), members:[]}, {id:3, name:t('MrkTeamDrei'), members:[]}];
    const match = id => ({id, team_a_id:1, team_b_id:2, status:'planned', lobby_state:'planned', scheduled_at:n(1788850000), join_code:state.version ? 'NEU12' : 'ALT12'});
    const request = id => ({request_id:id, status:'open', team_a:{id:1, name:'MrkTeamEins'}, team_b:{id:2, name:'MrkTeamZwei'}, slots:[{index:0, slot:slot('mon', 1080), available_count:n(2)}, {index:1, slot:slot('tue', 1140), available_count:n(1)}], recommended_slot_index:0, released_slot_index:null, override_reason:t('MrkGrund'), replacement_needs:[], teams:[{team_id:1, team_name:'MrkTeamEins', missing:[{display_name:t('MrkFehlt')}]}]});
    const hero = (hero_id, name) => ({hero_id, name:t(name), target_build_name_override:t('MrkBuild'), is_active:!state.version, builds:[1, 2].map(k => ({build_id:n(hero_id * 100 + k), build_name:t('MrkBau' + k), author_name:t('MrkAutor' + k), is_active:!state.version, sort_order:n(10 * k)}))});
    const mapping = id => ({id, message_id:String(1500000000000000000n + BigInt(id) + BigInt(state.version) * 10n), source_channel_id:ID_A, source_channel_name:'MrkKanal', emoji:state.version ? '⭐' : '✅', role_id:ID_B, role_name:t('MrkRolle'), dm_text:t('MrkDm'), active:!state.version, dm_enabled:!state.version, remove_on_unreact:!state.version});
    const settings = extra => () => { const base = settingsFixture(extra); return {...base, revision:(state.version ? 'b' : 'a').repeat(64), catalog:{...base.catalog, values:{'a.b':t('MrkWert')}}}; };
    return {
        '/api/deadlock/heroes': options => options.method === 'POST' ? {hero:{hero_id:7}} : {heroes:list([hero(7, 'MrkHeld'), hero(8, 'MrkZweiter')]), config:{global_target_build_name:t('MrkGlobal')}},
        '/api/reaction-roles': options => options.method === 'POST' ? {mapping:mapping(1)} : list([mapping(1), mapping(2)]),
        '/api/scrim-runtime-control': () => ({mode:state.version ? 'draining' : 'legacy', operational_writer:'dl-bots', epoch:n(1), updated_at:1788850000}),
        '/api/scrims': () => ({teams:list(teams), matches:list([match(12), match(13)]), participants:list([{id:3, display_name:'MrkTeilnehmer', status:'active', roles:[], notes:t('MrkNotiz')}, {id:4, display_name:'MrkAndere', status:'active', roles:[], notes:''}]), match_request_summaries:list([{deadline_passed:true, batch:{id:1, deadline_at:1788850000}, matches:[request(1), request(2)]}]), lagebilder:list([1, 2].map(id => ({team_id:id, team_name:'MrkTeam' + id, current:{generated_at:n(1788850000), source:'ai', status:'ok', lagebild_text:t('MrkLagebild')}, corrections:[]}))), lagebild_enabled:true}),
        '/api/scrims/match-requests/defaults': () => ({templates:[], presets:list([{id:5, name:t('MrkVorlage'), slots:[slot('mon', 1080 + Number(state.version) * 30), slot('tue', 1140)]}, {id:6, name:t('MrkAbend'), slots:[slot('wed', 1080), slot('thu', 1140)]}])}),
        '/api/admin/betriebskonfiguration': settings({services:[{name:'MrkDienst', restart_required:false}], llm_selection:{model:'MrkModell'}}),
        '/api/admin/steam-betriebskonfiguration': settings({active:[{service:'steam-bot', state:'current'}]}),
    };
}
async function openTyped(name, {empty = false, failing = []} = {}) {
    const state = {version:0, gone:false, empty};
    const page = openDelivered({data:{}, hash:'#'+name, bodies:typedBodies(state), failing});
    page.state = state;
    page.settle = () => {};
    page.dom.window.confirm = () => false;
    await settled(page);
    return page;
}
async function reloadTab(page, name) {
    const {document} = page.dom.window;
    const other = name === 'clips' ? 'overview' : 'clips';
    const steps = {
        'same tab': () => clickTab(page, name),
        'tab away and back': async () => { clickTab(page, other); await settled(page); clickTab(page, name); },
        'timers': () => { for (const timer of page.timers.splice(0)) timer.task(); },
        'reload buttons': () => { for (const button of [...panelOf(page, name).querySelectorAll('button')].filter(item => /neu laden/i.test(item.textContent))) button.click(); },
    };
    return Object.entries(steps).map(([step, run]) => [step, async () => { await run(); await settled(page); return document; }]);
}
const SAVES = /speichern|freigeben|erinnern|umschalten|lobbycode aktualisieren|lobby ist offen|(match|terminabfragen) anlegen|korrektur/i;
const saveButtons = (page, name) => [...panelOf(page, name).querySelectorAll('button')].filter(button => !button.disabled && (SAVES.test(button.textContent) || (button.type === 'submit' && button.closest('form') && !['audit-filters'].includes(button.closest('form').id))));
function scopeOf(button, panel) {
    let node = button;
    while (node !== panel && !fieldsOf(node).some(isEditable)) node = node.parentElement;
    return node.closest('.scrim-release-controls') || node;
}
const LATE_SLOT = (day, from) => ({day, from, to:from + 120});
const lateRows = (form, store) => Object.fromEntries(store.map(row => [row.id, form.label(row)]));
const LATE_FORMS = {
    reaction: {
        tab:'deadlock', collection:'/api/reaction-roles', ids:[1, 2, 3, 4], next:3,
        save:'reaction-role-save', remove:'reaction-role-delete', create:'reaction-role-new', name:'reaction-role-emoji', message:'reaction-role-message',
        row:(id, label) => ({id, message_id:String(1500000000000000000n + BigInt(id)), source_channel_id:ID_A, source_channel_name:'MrkKanal', emoji:label, role_id:ID_B, role_name:'MrkRolle', dm_text:'', active:true, dm_enabled:false, remove_on_unreact:true}),
        label:row => row.emoji,
        list:store => store,
        item:(path, id) => path + '/' + id,
        write(store, form, options) {
            const sent = JSON.parse(options.body);
            let row = store.find(entry => entry.id === Number(sent.id));
            if (!row) { row = form.row(form.next++, ''); store.push(row); }
            Object.assign(row, {emoji:sent.emoji, message_id:sent.message_id, role_id:sent.role_id});
            return {mapping:{...row}};
        },
        open(page, label) {
            const row = [...page.dom.window.document.querySelectorAll('#reaction-role-rows tr')].find(entry => entry.textContent.includes(label));
            [...row.querySelectorAll('button')].find(button => button.textContent === 'Bearbeiten').click();
        },
        fresh(page, label, number) {
            put(page, 'reaction-role-source-channel-id', ID_A);
            put(page, 'reaction-role-message-id', String(1600000000000000000n + BigInt(number)));
            put(page, 'reaction-role-role-id', ID_B);
            put(page, 'reaction-role-emoji', label);
        },
        other(page) { put(page, 'reaction-role-dm-text', 'MrkText'); },
    },
    hero: {
        tab:'deadlock', collection:'/api/deadlock/heroes', ids:[7, 8, 21, 22],
        save:'deadlock-hero-save', remove:'deadlock-hero-delete', create:'deadlock-hero-new', name:'deadlock-hero-name', message:'deadlock-hero-message',
        seed:[7, 8],
        row:(id, label) => ({hero_id:id, id, name:label, target_build_name_override:'', is_active:true, builds:[]}),
        label:row => row.name,
        list:store => ({heroes:store, config:{global_target_build_name:'MrkGlobal'}}),
        item:(path, id) => path + '/' + id,
        write(store, form, options) {
            const sent = JSON.parse(options.body);
            let row = store.find(entry => entry.hero_id === sent.hero_id);
            if (!row) { row = form.row(sent.hero_id, ''); store.push(row); }
            row.name = sent.name;
            return {hero:{hero_id:row.hero_id}};
        },
        open(page, label) {
            [...page.dom.window.document.querySelectorAll('#deadlock-hero-list button')].find(button => button.textContent.includes(label)).click();
        },
        fresh(page, label, number) {
            put(page, 'deadlock-hero-id', String(20 + number));
            put(page, 'deadlock-hero-name', label);
        },
        other(page) { put(page, 'deadlock-hero-target-build-name-override', 'MrkZiel'); },
    },
    preset: {
        tab:'scrims', collection:'/api/scrims/slot-presets', list_path:'/api/scrims/match-requests/defaults', ids:[5, 6, 7, 8], next:7, seed:[5, 6],
        save:'scrim-preset-save', remove:'scrim-preset-delete', create:'scrim-preset-new', name:'scrim-preset-name', message:'scrim-message',
        row:(id, label) => ({id, name:label, slots:[LATE_SLOT('mon', 1080), LATE_SLOT('tue', 1140)]}),
        label:row => row.name,
        list:store => ({templates:[], presets:store}),
        item:(path, id) => path + '/' + id,
        write(store, form, options, id) {
            const sent = JSON.parse(options.body);
            let row = store.find(entry => entry.id === id);
            if (!row) { row = form.row(form.next++, ''); store.push(row); }
            Object.assign(row, {name:sent.name, slots:sent.slots});
            return {preset:{...row}};
        },
        open(page, label) {
            const select = page.dom.window.document.getElementById('scrim-preset-select');
            select.value = [...select.options].find(option => option.textContent === label).value;
            select.dispatchEvent(new page.dom.window.Event('change', {bubbles:true}));
        },
        fresh(page, label) { put(page, 'scrim-preset-name', label); },
        other(page) {
            const field = page.dom.window.document.querySelector('#scrim-preset-slots input[type="time"]');
            field.value = '17:15';
            field.dispatchEvent(new page.dom.window.Event('input', {bubbles:true}));
        },
    },
};
function put(page, id, value) {
    const field = page.dom.window.document.getElementById(id);
    field.value = value;
    field.dispatchEvent(new page.dom.window.Event('input', {bubbles:true}));
}
async function openLate(kind) {
    const form = {...LATE_FORMS[kind]};
    const [first, second] = form.seed || [1, 2];
    const store = [form.row(first, 'MrkA'), form.row(second, 'MrkB')];
    const listPath = form.list_path || form.collection;
    const bodies = typedBodies({version:0, gone:false, empty:false});
    bodies[listPath] = () => structuredClone(form.list(store));
    bodies[form.collection] = options => options.method === 'POST' ? form.write(store, form, options) : structuredClone(form.list(store));
    for (const id of form.ids) bodies[form.item(form.collection, id)] = options => {
        if (options.method !== 'DELETE') return form.write(store, form, options, id);
        const at = store.findIndex(row => row.id === id);
        if (at >= 0) store.splice(at, 1);
        return {ok:true};
    };
    const page = openDelivered({data:{}, hash:'#'+form.tab, bodies});
    page.asked = [];
    page.dom.window.confirm = text => (page.asked.push(text), true);
    await settled(page);
    const $ = id => page.dom.window.document.getElementById(id);
    const click = async id => { $(id).click(); await settled(page); };
    const writePaths = ['POST '+form.collection, ...form.ids.flatMap(id => ['PUT '+form.item(form.collection, id), 'DELETE '+form.item(form.collection, id)])];
    return {
        page, store, form, $, click,
        hold: () => writePaths.forEach(path => page.holding.add(path)),
        release: async (failed = false) => {
            page.holding.clear();
            if (failed) for (const held of page.held) page.failing.add(held.path);
            for (const held of page.held.splice(0)) held.resolve();
            await settled(page);
            page.failing.clear();
        },
        releaseFirst: async () => { page.held.shift().resolve(); await settled(page); },
        open: async label => { form.open(page, label); await settled(page); },
        type: async value => { put(page, form.name, value); await settled(page); },
        fresh: async (label, number) => { form.fresh(page, label, number); await settled(page); },
        create: () => click(form.create),
        save: () => click(form.save),
        remove: () => click(form.remove),
        stored: () => Object.values(lateRows(form, store)).sort(),
        shown: () => $(form.name).value,
    };
}
const LATE_CASES = {
    async 'save, open new, type, answer, save'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.create(); await ui.fresh('Neu1', 1);
        await ui.release(); await ui.save();
        assert.deepEqual(ui.stored(), ['A2', 'MrkB', 'Neu1']);
    },
    async 'save, open new, answer, type, save'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.create();
        const empty = ui.shown();
        await ui.release();
        assert.equal(ui.shown(), empty, 'the empty form stays empty');
        await ui.fresh('Neu1', 1); await ui.save();
        assert.deepEqual(ui.stored(), ['A2', 'MrkB', 'Neu1']);
    },
    async 'save new, open new again, type, answer, save'(ui) {
        await ui.create(); await ui.fresh('Neu1', 1); ui.hold(); await ui.save();
        await ui.create(); await ui.fresh('Neu2', 2);
        await ui.release(); await ui.save();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB', 'Neu1', 'Neu2']);
    },
    async 'save A, open B, answer, delete'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.open('MrkB');
        await ui.release();
        assert.equal(ui.shown(), 'MrkB');
        assert.match(ui.$(ui.form.message).textContent, /A2/, 'the message names the saved entry');
        await ui.remove();
        assert.deepEqual(ui.stored(), ['A2']);
    },
    async 'save A, open B, answer fails'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.open('MrkB'); await ui.type('B2');
        await ui.release(true);
        assert.equal(ui.shown(), 'B2');
        assert.match(ui.$(ui.form.message).textContent, /A2/, 'the failure names the entry that was sent');
        await ui.save();
        assert.deepEqual(ui.stored(), ['B2', 'MrkA']);
    },
    async 'delete A, open B and type, answer'(ui) {
        await ui.open('MrkA'); ui.hold(); await ui.remove();
        await ui.open('MrkB'); await ui.type('B2');
        await ui.release();
        assert.equal(ui.shown(), 'B2');
        assert.equal(ui.$(ui.form.remove).disabled, false, 'B stays selected');
        await ui.save();
        assert.deepEqual(ui.stored(), ['B2']);
    },
    async 'delete A, reopen A and type, answer, save'(ui) {
        await ui.open('MrkA'); ui.hold(); await ui.remove();
        await ui.open('MrkA'); await ui.type('A2');
        await ui.release();
        assert.equal(ui.shown(), 'A2');
        await ui.save();
        assert.deepEqual(ui.stored(), ['A2', 'MrkB']);
    },
    async 'two saves running, first answer, click again'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.create(); await ui.fresh('Neu1', 1); await ui.save();
        await ui.releaseFirst();
        assert.equal(ui.$(ui.form.save).disabled, true, 'the running save of the new entry stays locked');
        await ui.save();
        await ui.release();
        assert.deepEqual(ui.stored(), ['A2', 'MrkB', 'Neu1']);
    },
    async 'save new, keep typing, answer, save'(ui) {
        await ui.create(); await ui.fresh('Neu1', 1); ui.hold(); await ui.save();
        await ui.type('Neu1b');
        await ui.release();
        assert.equal(ui.shown(), 'Neu1b');
        await ui.save();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB', 'Neu1b']);
    },
    async 'double click on save of a new entry'(ui) {
        await ui.create(); await ui.fresh('Neu1', 1); ui.hold(); await ui.save(); await ui.save();
        await ui.release();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB', 'Neu1']);
    },
    async 'save A, reopen A, change another field, answer, save'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.open('MrkA');
        assert.equal(ui.shown(), 'A2', 'the reopened entry shows what is being saved');
        ui.form.other(ui.page); await settled(ui.page);
        await ui.release(); await ui.save();
        assert.deepEqual(ui.stored(), ['A2', 'MrkB']);
    },
    async 'save A, reopen A, answer fails'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.open('MrkB'); await ui.open('MrkA');
        await ui.release(true);
        assert.match(ui.$(ui.form.message).textContent, /A2/, 'the failure names the entry that was sent');
        await ui.open('MrkB'); await ui.open('MrkA');
        assert.equal(ui.shown(), 'MrkA', 'a failed save leaves the stored values');
    },
    async 'undo a field while its save runs'(ui) {
        await ui.open('MrkA'); await ui.type('A2'); ui.hold(); await ui.save();
        await ui.type('MrkA');
        await ui.release();
        assert.equal(ui.shown(), 'MrkA');
        await ui.save();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB']);
    },
};
const LATE_HERO_CASES = {
    async 'change the ID by hand while saving, then delete'(ui) {
        await ui.open('MrkA'); ui.hold(); await ui.save();
        put(ui.page, 'deadlock-hero-id', '31'); await ui.type('Neu31');
        await ui.release(); await ui.remove();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB']);
    },
    async 'change the ID by hand to another hero, then delete'(ui) {
        await ui.open('MrkA');
        put(ui.page, 'deadlock-hero-id', '8'); await settled(ui.page);
        assert.equal(ui.$(ui.form.remove).disabled, true, 'the form no longer shows the opened hero');
        await ui.remove();
        assert.deepEqual(ui.stored(), ['MrkA', 'MrkB']);
    },
};
async function checkLateAnswers() {
    const failures = [];
    let count = 0;
    for (const kind of Object.keys(LATE_FORMS)) {
        for (const [name, run] of Object.entries({...LATE_CASES, ...(kind === 'hero' ? LATE_HERO_CASES : {})})) {
            const ui = await openLate(kind);
            count++;
            try {
                await run(ui);
                assert.deepEqual(ui.page.errors, []);
            } catch (error) {
                failures.push(kind+': '+name+': '+(error.actual === undefined ? error.message : error.message.split('\n')[0]+' '+JSON.stringify(error.actual)));
            }
            ui.page.dom.window.close();
        }
    }
    assert.deepEqual(failures, [], `late answers: ${failures.length} of ${count} cases fail`);
    console.log(`PASS: ${count} late-answer cases across reaction roles, heroes and scrim presets.`);
}
function typedInputProcess() {
    const child = spawn(process.execPath, process.argv.slice(1, 3), {env:{...process.env, UI_CHECK:'typed'}, stdio:'inherit'});
    return new Promise(resolve => child.on('close', resolve));
}
async function checkBlurSave() {
    const page = await openTyped('scrims');
    const {window} = page.dom.window;
    const field = () => window.document.querySelector('.scrim-match-id-input');
    const writes = () => page.writes.filter(write => write.endsWith('/match-ids')).length;
    const type = () => { field().focus(); field().value = '987654'; field().dispatchEvent(new window.Event('input', {bubbles:true})); };
    type();
    const removed = field();
    removed.dispatchEvent(new window.Event('change', {bubbles:true}));
    removed.blur();
    removed.closest('.scrim-match-controls').remove();
    await settled(page);
    assert.equal(writes(), 0, 'a row that disappears under the cursor saves nothing');
    window.document.getElementById('scrim-refresh').click();
    await settled(page);
    assert.equal(field().value, '987654', 'the typed match ID is back');
    field().focus();
    field().blur();
    await settled(page);
    assert.equal(writes(), 1, 'leaving a reloaded field saves the typed match ID once');
    window.close();
    console.log('PASS: a typed match ID is saved when the field is left, never when its row disappears');
}
async function checkTypedInput() {
    const probe = await openTyped('overview');
    const {document} = probe.dom.window;
    const names = [...document.querySelectorAll('.tab-btn[data-tab]')].map(button => button.dataset.tab);
    assert.deepEqual(fieldsOf(document.body).filter(field => !field.closest('.tab-panel')).map(field => field.id), [], 'every field belongs to a tab');
    probe.dom.window.close();
    const problems = new Set(), seen = {};
    const note = (name, scenario, lost) => { for (const key of lost) problems.add(name+' '+scenario+': '+key); };
    for (const name of names) {
        const page = await openTyped(name);
        const typed = await typeEverywhere(page, name);
        if (!typed.length) { page.dom.window.close(); continue; }
        seen[name] = typed.map(entry => entry.key);
        page.state.version = 1;
        const carets = fieldsOf(panelOf(page, name)).filter(field => isEditable(field) && field.dataset.draft && (field.tagName === 'TEXTAREA' || ['text','search'].includes(field.type))).map(field => field.dataset.draft);
        for (const key of carets) {
            const {document} = page.dom.window;
            const field = panelOf(page, name).querySelector('[data-draft="'+key+'"]');
            field.focus();
            field.setSelectionRange(2, 2);
            for (const [step, run] of await reloadTab(page, name)) {
                if (step === 'tab away and back') continue;
                await run();
                if (document.activeElement.dataset.draft !== key || document.activeElement.selectionStart !== 2) note(name, step+', cursor', [key]);
            }
        }
        for (const [step, run] of await reloadTab(page, name)) { await run(); note(name, step, lostFields(page, name, typed)); }
        page.denied = new Set(page.calls.filter(path => path !== '/api/auth/me'));
        for (const [, run] of await reloadTab(page, name)) await run();
        page.denied = new Set();
        for (const [, run] of await reloadTab(page, name)) await run();
        note(name, 'denied and back', lostFields(page, name, typed));
        page.state.gone = true;
        for (const [, run] of await reloadTab(page, name)) await run();
        note(name, 'entry gone', lostFields(page, name, typed, (entry, offered) => entry.fixed && offered(entry)));
        page.dom.window.close();
        for (const scenario of ['empty then filled', 'failed then loaded']) {
            const paths = scenario === 'failed then loaded' ? [...new Set(page.calls.filter(path => path !== '/api/auth/me'))] : [];
            const late = await openTyped(name, {empty:scenario === 'empty then filled', failing:paths});
            const draft = await typeEverywhere(late, name);
            late.state.version = 1;
            late.failing = new Set();
            for (const [step, run] of await reloadTab(late, name)) { await run(); note(name, scenario+', '+step, lostFields(late, name, draft)); }
            late.dom.window.close();
        }
        const count = await openTyped(name);
        await typeEverywhere(count, name);
        const buttons = saveButtons(count, name).length;
        count.dom.window.close();
        for (let index = 0; index < buttons; index++) {
            const saving = await openTyped(name);
            const draft = await typeEverywhere(saving, name);
            const button = saveButtons(saving, name)[index];
            if (button) {
                const panel = panelOf(saving, name);
                const own = scopeOf(button, panel);
                const outside = new Set(snapshot(panel).filter(entry => !own.contains(entry.field)).map(entry => entry.key));
                const label = button.textContent.trim();
                saving.dom.window.confirm = () => true;
                saving.state.version = 1;
                button.click();
                await settled(saving);
                note(name, 'save '+label+' '+index, lostFields(saving, name, draft, entry => outside.has(entry.key)));
            }
            saving.dom.window.close();
        }
    }
    assert.ok(Object.keys(seen).length >= 5, 'the check finds the forms: '+Object.keys(seen).join(', '));
    console.log('typed fields: '+JSON.stringify(seen));
    assert.deepEqual([...problems], []);
    console.log('PASS: typed input survives reloads and neighbour saves in '+Object.keys(seen).join(', '));
}
async function checkTabsOpenSettled() {
    const problems = [];
    const probe = openDelivered();
    const names = [...probe.dom.window.document.querySelectorAll('.tab-btn[data-tab]')].map(button => button.dataset.tab);
    probe.dom.window.close();
    let cases = 0;
    for (const name of names) {
        const paths = await requestsOfTab({}, name);
        let gated = 0;
        for (const path of paths) {
            for (const outcome of ['late', 'limit']) {
                cases++;
                const label = name+' with '+path+' '+outcome;
                const note = problem => { if (problem) problems.push(label+': '+problem); };
                let page;
                if (name === 'overview') page = await openSettled({}, '', [path]);
                else {
                    page = await openSettled({}, '#clips');
                    if (name === 'clips') { page.dom.window.close(); page = await openSettled({}, '#activity'); }
                    if (path.startsWith(SCRIPT)) page.holdingScripts.add(path.slice(SCRIPT.length)); else page.holding.add(path);
                    clickTab(page, name);
                    await rest(page);
                }
                const early = visible(page, name);
                if (!early) gated++;
                if (early) {
                    const problem = await changesAfterOpening(page, name);
                    if (problem) note('visible while the request is pending, '+problem);
                } else if (outcome === 'limit') {
                    await reachLimit(page);
                    if (!visible(page, name)) note('not open at the limit');
                    else {
                        if (![...panelOf(page, name).querySelectorAll('button:not(:disabled)')].some(button => /neu laden/i.test(button.textContent) && isShown(button))) note('no working "Neu laden" at the limit');
                        note(await changesAfterOpening(page, name));
                        clickTab(page, name === 'clips' ? 'activity' : 'clips');
                        await rest(page);
                        clickTab(page, name);
                        await rest(page);
                        if (!visible(page, name)) note('does not open again');
                        else note(await changesAfterOpening(page, name));
                    }
                } else {
                    await release(page);
                    if (!visible(page, name)) note('not open after the answer');
                    else note(await changesAfterOpening(page, name));
                }
                page.dom.window.close();
            }
        }
        if (!gated) problems.push(name+': no request holds the tab back');
        for (const data of [{}, fullPageData()]) {
            for (const path of paths) {
                cases++;
                const page = await openSettled(data, '#'+name, [path]);
                if (visible(page, name)) {
                    const problem = await changesAfterOpening(page, name);
                    if (problem) problems.push('direct '+name+' with '+path+': '+problem);
                }
                page.dom.window.close();
            }
        }
    }
    assert.deepEqual(problems, []);
    console.log('PASS: '+names.length+' tabs open in one step, '+cases+' held request cases');
}
const SCRIPT_PARTS = {
    'operating-config.js': {tab:'betrieb', button:'#operating-config-cards button', loaded:'.settings-service:not(.settings-unloaded)'},
    'visual-brain.js': {tab:'brain', button:'#brain-map-reload', loaded:'#brain-map-layout:not([hidden])'},
};
async function checkMissingScripts() {
    assert.deepEqual(Object.keys(SCRIPT_PARTS).sort(), [...DEFERRED].sort(), 'every deferred script has a failure case');
    for (const script of DEFERRED) for (const stalled of [false, true]) {
        const {tab, button, loaded} = SCRIPT_PARTS[script];
        const label = script+(stalled ? ' never arrives' : ' is missing');
        const page = openDelivered({hash:'#'+tab, without:[script], stalled});
        page.settle = () => {};
        await rest(page);
        const document = page.dom.window.document;
        if (stalled) {
            assert.equal(visible(page, tab), false, label+': hidden before the limit');
            await reachLimit(page);
        }
        assert.ok(visible(page, tab), label+': the tab opens');
        assert.match(panelOf(page, tab).textContent, /konnten? nicht geladen werden/, label+': error text');
        const reload = document.querySelector(button);
        assert.ok(reload && !reload.disabled && isShown(reload) && /neu laden/i.test(reload.textContent), label+': working button');
        const errors = page.errors.length;
        reload.click();
        assert.ok(page.errors.slice(errors).some(message => /navigation/i.test(message)), label+': the button reloads the page');
        const before = panelOf(page, tab).innerHTML;
        const late = document.createElement('script');
        late.textContent = deferredSource(script);
        document.body.append(late);
        await rest(page);
        assert.equal(panelOf(page, tab).innerHTML, before, label+': a late script leaves the open tab alone');
        clickTab(page, 'clips');
        await rest(page);
        clickTab(page, tab);
        await rest(page);
        assert.ok(document.querySelector(loaded), label+': the next opening loads the part');
        if (tab === 'brain') assert.equal(document.querySelector(button).onclick, null, label+': the reload handler is removed');
        page.dom.window.close();
    }
    console.log('PASS: '+DEFERRED.length+' deferred scripts missing or never arriving');
}
async function checkTabGate() {
    for (const [name, url] of Object.entries(TAB_PATHS)) {
        for (const outcome of ['ok', 'failing', 'denied', 'expired', 'hang']) {
            const label = name+'/'+outcome;
            const page = tabHarness({holding:[url]});
            await wait(30);
            await page.choose(name);
            assertWaiting(page, name, 'overview', label);
            if (outcome === 'hang') {
                for (const abort of page.aborts.splice(0)) abort();
                await wait(80);
            } else {
                if (outcome !== 'ok') page[outcome].add(url);
                await page.release();
            }
            assertArrived(page, name, label);
            assertQuiet(page, label);
        }
    }
    for (const name of SEEDED_TABS) {
        const page = tabHarness({holding:[PART_PATHS.brain, PART_PATHS.scrims, PART_PATHS.clips]});
        await wait(30);
        await page.choose(name);
        assertArrived(page, name, name+': a delivered view switches without a request');
        assertQuiet(page, name+' delivered');
    }
    const names = [...Object.keys(TAB_PATHS), ...SEEDED_TABS, 'betrieb'];
    for (const name of names) {
        const url = TAB_PATHS[name];
        const page = tabHarness({hash:'#'+name, holding:url ? [url] : []});
        await wait(30);
        if (url) {
            assertWaiting(page, name, 'overview', 'direct '+name);
            await page.release();
        }
        assertArrived(page, name, 'direct address '+name);
        assert.equal(page.dom.window.location.hash, '#'+name);
        assertQuiet(page, 'direct '+name);
    }
    for (const hash of ['', '#gibtesnicht', '#overview']) {
        const page = tabHarness({hash});
        await wait(30);
        assertArrived(page, 'overview', 'address "'+hash+'" shows the start view');
        assertQuiet(page, 'address '+hash);
    }
    for (const order of [['insights', 'activity'], ['activity', 'insights']]) {
        const page = tabHarness({holding:[TAB_PATHS.insights, TAB_PATHS.activity]});
        await wait(30);
        await page.choose('insights');
        await page.choose('activity');
        assertWaiting(page, 'activity', 'overview', 'two quick choices');
        await page.release(TAB_PATHS[order[0]]);
        if (order[0] === 'insights') assertWaiting(page, 'activity', 'overview', 'the earlier choice never appears');
        await page.release(TAB_PATHS[order[1]]);
        assertArrived(page, 'activity', 'the last choice wins '+order.join(' then '));
        assertQuiet(page, 'two quick choices');
    }
    const back = tabHarness({holding:[TAB_PATHS.insights]});
    await wait(30);
    await back.choose('insights');
    await back.choose('overview');
    assertArrived(back, 'overview', 'a click on the visible tab cancels the wait');
    await back.release();
    assertArrived(back, 'overview', 'a cancelled tab stays closed');
    assert.equal(back.dom.window.location.hash, '#overview');
    assertQuiet(back, 'click back');
    const history = tabHarness({holding:[TAB_PATHS.audit]});
    await wait(30);
    await history.choose('clips');
    await history.choose('audit');
    history.dom.window.history.back();
    await wait(60);
    assertArrived(history, 'clips', 'the back button cancels the wait');
    await history.release();
    assertArrived(history, 'clips', 'a tab left by the back button stays closed');
    history.dom.window.history.back();
    await wait(60);
    assertArrived(history, 'overview', 'back to the address without a tab');
    history.dom.window.history.forward();
    await wait(60);
    assertArrived(history, 'clips', 'forward uses the same switch');
    assertQuiet(history, 'back button');
    const again = tabHarness();
    await wait(30);
    await again.choose('activity');
    await again.choose('overview');
    again.holding.add(TAB_PATHS.activity);
    const before = again.dom.window.document.getElementById('co-network-list').textContent;
    await again.choose('activity');
    assertArrived(again, 'activity', 'a tab seen once switches at once');
    assert.equal(again.dom.window.document.getElementById('co-network-list').textContent, before, 'values stay while it refreshes');
    assert.equal(again.dom.window.document.getElementById('voice-history-refresh').getAttribute('aria-busy'), 'true', 'the refresh state sits on the button');
    await again.release();
    assert.equal(again.dom.window.document.getElementById('voice-history-refresh').getAttribute('aria-busy'), null);
    assertQuiet(again, 'revisit');
    const revisited = tabHarness();
    await wait(30);
    await revisited.choose('insights');
    await revisited.choose('overview');
    const values = revisited.dom.window.document.getElementById('insights-importedValues').textContent;
    assert.match(values, MARKER, 'insights: the first view holds data');
    revisited.holding.add(TAB_PATHS.insights);
    await revisited.choose('insights');
    assertArrived(revisited, 'insights', 'insights seen once switches at once');
    assert.equal(revisited.dom.window.document.getElementById('insights-importedValues').textContent, values, 'insights: values stay while it refreshes');
    await revisited.release();
    assertQuiet(revisited, 'insights revisit');
    for (const [name, url, holder] of [['audit', TAB_PATHS.audit, 'audit-entries'], ['entwicklung', TAB_PATHS.entwicklung, 'repo-kpi-grid'], ['brain', PART_PATHS.brain, 'brain-effectiveness']]) {
        const page = tabHarness();
        const {document} = page.dom.window;
        await wait(30);
        await page.choose(name);
        await page.choose('overview');
        const kept = document.getElementById(holder).textContent;
        assert.match(kept, MARKER, name+': the first view holds data');
        page.failing.add(url);
        await page.choose(name);
        await wait(60);
        assert.ok(document.getElementById(holder).textContent.includes(kept), name+': a failed background refresh keeps the values');
        assert.match(document.querySelector('.tab-panel.active').textContent, /den Stand von/, name+': the kept values are marked');
        assertQuiet(page, name+' background refresh');
    }
    const limitedData = {server_stats:richPayload(PART_PATHS.server_stats), clips:richPayload(PART_PATHS.clips)};
    for (const viewer of ['agent', 'member']) {
        const page = tabHarness({viewer, data:limitedData, holding:[PART_PATHS.scrims]});
        await wait(30);
        await page.choose('scrims');
        assertWaiting(page, 'scrims', null, viewer+': the start view lacks the same part and stays closed too');
        page.denied.add(PART_PATHS.scrims);
        await page.release();
        assertArrived(page, 'scrims', viewer+': the refused tab opens with its error');
        assert.match(page.dom.window.document.querySelector('.tab-panel.active').textContent, /Berechtigung|nicht geladen/);
        await page.choose('brain');
        assertArrived(page, 'brain', viewer+': brain without delivery');
        assertQuiet(page, viewer+' limited');
    }
    const bare = tabHarness({data:{}, holding:['server_stats','clips','scrims','brain'].map(part => PART_PATHS[part])});
    await paintReady();
    assert.equal(bare.dom.window.document.getElementById('server-stats-summary').textContent, '', 'missing figures are not announced');
    assert.equal(bare.dom.window.document.getElementById('attention-list').textContent.trim(), '', 'no list before the first answer');
    await wait(30);
    assert.equal(bare.shown(), null, 'nothing is visible while the start view waits');
    await bare.release();
    assertArrived(bare, 'overview', 'the start view opens with its answers');
    assert.doesNotMatch(bare.dom.window.document.querySelector('.tab-panel.active').textContent, LOADING);
    assertQuiet(bare, 'nothing delivered');
}
async function checkServerLink() {
    const figures = richPayload(PART_PATHS.server_stats);
    const link = [{code:'ddc-eingang', url:'https://discord.gg/ddc-eingang'}];
    const withLinks = links => ({...figures, member_sources:{...figures.member_sources, public_links:links}});
    for (const [label, delivered, expected] of [['unknown link', figures, 1], ['known empty', withLinks([]), 0], ['known link', withLinks(link), 0]]) {
        const data = {...fullPageData(), server_stats:delivered};
        const page = tabHarness({data, bodies:{[PART_PATHS.server_stats]:withLinks(link)}});
        const {document} = page.dom.window;
        await wait(30);
        const reads = () => page.calls.filter(path => path === PART_PATHS.server_stats).length;
        assert.equal(reads(), 0, label+': delivered figures are not fetched at the start');
        await page.choose('insights');
        await wait(60);
        assert.equal(reads() > 0, expected > 0, label+': the link is fetched only when it is not known');
        assert.doesNotMatch(document.getElementById('member-source-public').textContent, /Kein Link bekannt/, label);
        if (label !== 'known empty') assert.match(document.getElementById('member-source-public').textContent, /discord\.gg\/ddc-eingang/, label+': the link appears');
        assertQuiet(page, label);
    }
}
async function checkStaleAnswers() {
    const page = loadPage();
    const {document, Event} = page.dom.window;
    const click = async id => { document.getElementById(id).click(); await wait(20); };
    const entries = name => ({entries:[{occurred_at:'2026-09-07T18:00:00Z',action_name:name,actor:null,target:null,changes:[],options:{}}],total:2,noise_hidden:0});
    await wait(50);
    document.querySelector('.tab-btn[data-tab="audit"]').click();
    await wait(60);
    page.hold = '/api/audit-log';
    await click('audit-more');
    document.getElementById('audit-filters').dispatchEvent(new Event('submit',{bubbles:true,cancelable:true}));
    await wait(20);
    const [page2, filtered] = page.held.splice(0);
    filtered(entries('NeuerFilter'));
    await wait(30);
    page2(entries('AltesBlaettern'));
    await wait(30);
    const audit = document.getElementById('audit-entries').textContent;
    assert.match(audit, /NeuerFilter/, 'the newest audit answer is shown');
    assert.doesNotMatch(audit, /AltesBlaettern/, 'an older page never lands in a newer filter');
    assert.match(document.getElementById('audit-summary').textContent, /^1 von 2/, 'paging counters follow the newest answer');
    page.hold = null;
    document.querySelector('.tab-btn[data-tab="deadlock"]').click();
    await wait(60);
    const mapping = name => [{id:1,message_id:'1500000000000000001',source_channel_id:ID_A,source_channel_name:name,emoji:'✅',role_id:ID_B,role_name:name,dm_text:'',active:true}];
    page.hold = '/api/reaction-roles';
    page.dom.window.eval('loadReactionRoles(); loadReactionRoles();');
    await wait(20);
    const [slow, fast] = page.held.splice(0);
    fast(mapping('NeuerStand'));
    await wait(30);
    slow(mapping('AlterStand'));
    await wait(30);
    const roles = document.getElementById('reaction-role-rows').textContent;
    assert.match(roles, /NeuerStand/);
    assert.doesNotMatch(roles, /AlterStand/, 'a slow first answer never overwrites a fast second one');
    assert.deepEqual(page.errors, [], 'stale answers: no script errors');
    page.dom.window.close();
}
function pseudoDeclarations(rules, element, pseudo) {
    const merged = {};
    for (const rule of rules) {
        const hit = rule.selectorText.split(',').map(part => part.trim()).some(part => {
            if (pseudo ? !part.endsWith(pseudo) : part.includes('::')) return false;
            const base = pseudo ? part.slice(0, -pseudo.length) : part;
            try { return element.matches(base); } catch { return false; }
        });
        if (hit) for (const name of rule.style) merged[name] = rule.style.getPropertyValue(name);
    }
    return merged;
}
function assertDisclosureMark(rules, summary, label) {
    const details = summary.parentElement;
    const was = details.open;
    const marks = [false, true].map(open => { details.open = open; return pseudoDeclarations(rules, summary, '::before'); });
    details.open = was;
    for (const mark of marks) {
        assert.ok(mark.content && mark.content !== 'none', label + ': has a disclosure mark');
        assert.ok(mark.width && mark.height && mark['border-right-style'] === 'solid' && mark['border-bottom-style'] === 'solid' && mark.display !== 'none', label + ': the mark is drawn');
    }
    assert.deepEqual(marks.map(mark => mark.transform), ['rotate(-45deg)', 'rotate(45deg)'], label + ': the mark points right when closed and down when open');
    assert.equal(pseudoDeclarations(rules, summary, '')['list-style-type'], 'none', label + ': no second mark');
}
const WEB_ANSWERS = '{"b2":"MrkGehalten","extra":"MrkExtra","Freies Feld":"MrkEins","q_neu":"MrkZwei","constructor":"MrkDrei","__proto__":"MrkVier"}';
async function checkDisclosureAndAnswers() {
    const data = fullPageData();
    data.scrims.lagebilder[0].timeline = [{id:1,generated_at:1788850000,source:'ai',text:'MrkVerlauf',evidences:[]}];
    const surveys = richPayload('/api/leave-surveys');
    surveys.recent[0].web_payload = {answers: JSON.parse(WEB_ANSWERS)};
    const page = openDelivered({data, bodies:{'/api/leave-surveys': surveys, '/api/scrims': data.scrims}});
    const {document} = page.dom.window;
    await settled(page);
    for (const button of [...document.querySelectorAll('.tab-btn[data-tab]')]) { button.click(); await settled(page); }
    const problems = [];
    const check = assertion => { try { assertion(); } catch (error) { problems.push(error.message.split('\n')[0]); } };
    const rules = [...document.styleSheets].flatMap(sheet => [...sheet.cssRules]).filter(rule => rule.selectorText);
    const summaries = [...document.querySelectorAll('summary')];
    for (const [built, selector] of [['match controls', '.scrim-match-controls > summary'], ['timeline', '.scrim-lagebild-timeline-item > summary'], ['settings group', '.settings-group > summary'], ['settings diff', '.settings-diff > summary']]) check(() => assert.ok(document.querySelector(selector), 'the fixture renders the ' + built));
    for (const summary of summaries) check(() => assertDisclosureMark(rules, summary, 'summary "' + summary.textContent.trim() + '"'));
    check(() => assert.deepEqual([...document.querySelectorAll('.leave-survey-answer-list li')].map(item => item.textContent), [
        'Was hätte dich gehalten?: MrkGehalten', 'Sonst noch etwas?: MrkExtra', 'Antwort 1: MrkEins', 'Antwort 2: MrkZwei', 'Antwort 3: MrkDrei', 'Antwort 4: MrkVier',
    ], 'every web answer names its question or stays apart'));
    assert.deepEqual(problems, []);
    page.dom.window.close();
}
async function checkWording() {
    const page = loadPage();
    await wait(50);
    const {document} = page.dom.window;
    const run = source => page.dom.window.eval(source);
    const first = run("unknownLabel('Unbekannter Grund','x_one')");
    assert.notEqual(first, run("unknownLabel('Unbekannter Grund','x_two')"), 'two unknown codes stay distinguishable');
    assert.equal(run("unknownLabel('Unbekannter Grund','x_one')"), first, 'one code keeps its label');
    assert.equal(run("unknownLabel('Unbekannter Grund', null)"), 'Unbekannter Grund');
    assert.equal(run("unknownLabel('Unbekannter Grund', '')"), 'Unbekannter Grund');
    assert.doesNotMatch(first, /x_one/, 'an internal code is not printed');
    assert.equal(run("leaveReasonLabel('')"), 'Kein Grund angegeben');
    document.querySelector('.tab-btn[data-tab="audit"]').click();
    await wait(60);
    page.hold = '/api/audit-log';
    document.getElementById('audit-filters').dispatchEvent(new page.dom.window.Event('submit',{bubbles:true,cancelable:true}));
    await wait(20);
    const image = (old_value,new_value) => ({key:'avatar_hash',old_value,new_value});
    page.held.splice(0)[0]({total:1,noise_hidden:0,entries:[{occurred_at:'2026-09-07T18:00:00Z',action_name:'Server geändert',actor:null,target:null,options:{},changes:[image(null,'b'),image('a',null),image('a','b'),{key:'name',old_value:'gleich',new_value:'gleich'}]}]});
    await wait(30);
    const changes = document.getElementById('audit-entries').textContent;
    for (const text of ['Bild hinzugefügt','Bild entfernt','Bild ersetzt','unverändert gleich']) assert.ok(changes.includes(text), 'audit names the change: '+text);
    assert.doesNotMatch(changes, /Bild → Bild|gleich → gleich/);
    page.dom.window.close();
}
const virtualConsole = new VirtualConsole();
virtualConsole.on('jsdomError', error => errors.push(error.message));
const dom = new JSDOM(deliver(), {
    url:'https://admin.example.test/admin#insights',runScripts:'dangerously',pretendToBeVisual:true,virtualConsole,
    beforeParse(window) {
        window.setInterval = () => 1;
        window.matchMedia = () => ({matches:false,addListener(){},addEventListener(){}});
        window.HTMLElement.prototype.scrollIntoView = function(){};
        window.HTMLCanvasElement.prototype.getContext = function() { return {canvas:this}; };
        window.Chart = class { constructor(canvas,config) {assert.ok(canvas,'chart target exists');this.config=config;this.canvas=canvas;this.data=config.data;this.options=config.options;chartCalls.push({id:canvas.id||canvas.canvas?.id,config});} destroy(){} resize(){} update(){} };
        window.Chart.defaults={};
        window.vis = {Network:networkStub()};
        window.fetch = async function(url,options={}) {
            calls.push({url:String(url),method:options.method||'GET',headers:options.headers,at:Date.now()});
            const uri=new URL(url,'https://admin.example.test');
            assert.ok(routes.some(route=>route.test(uri.pathname)), 'fixture request must exist in Rust router: '+uri.pathname);
            if (uri.pathname.startsWith('/api/insights/')) assert.ok([GUILD_A,GUILD_B].includes(uri.searchParams.get('guild_id')), 'every Insights request must carry an exact server ID');
            if (uri.pathname === '/api/auth/me') { await wait(180); authResolvedAt = Date.now(); }
            if (insightsDelay && uri.pathname.startsWith('/api/insights/') && uri.searchParams.get('from') === '2026-08-01') await wait(70);
            if (voiceDelay && uri.pathname==='/api/voice-history' && uri.searchParams.get('user_id')===ID_A) await wait(70);
            const fail=(uri.pathname === '/api/auth/me' && authStatus !== 200) || (mutationDenied && options.method === 'POST') || (searchFails && uri.searchParams.has('search')) || ((options.method||'GET') === 'GET' && (failingReads.has(uri.pathname) || deniedReads.has(uri.pathname))) || (clipsFail && uri.pathname === '/api/clips/overview') || (insightsFail && uri.pathname.startsWith('/api/insights/'));
            const rejected=rejectPaths.get(uri.pathname.startsWith('/api/insights/') && (options.method||'GET') === 'GET' ? '/api/insights/' : uri.pathname);
            if (rejected) return {ok:false,status:400,headers:{get(){return null;}},async json(){return JSON.parse(rejected);},async text(){return rejected;}};
            const body=payload(url);
            return {ok:!fail,status:uri.pathname === '/api/auth/me' ? authStatus : (mutationDenied && options.method === 'POST') || deniedReads.has(uri.pathname) ? 403 : fail?503:200,statusText:fail?'Nicht verfügbar':'OK',headers:{get(){return null;}},async json(){return body;},async text(){return fail?'Vorübergehend nicht verfügbar':JSON.stringify(body);}};
        };
    },
});
const {window} = dom, {document} = window;
const $ = id => document.getElementById(id);
async function tab(name) {document.querySelector('.tab-btn[data-tab="'+name+'"]').click();await wait(20);}
(async()=>{
    if (process.env.UI_CHECK === 'typed') { window.close(); await checkBlurSave(); await checkTypedInput(); await checkLateAnswers(); return; }
    if (process.env.UI_CHECK === 'server') { window.close(); await checkServerChange(); await checkChangeWhileLoading(); await checkLoaderFailures(); return; }
    if (process.env.UI_CHECK === 'late') { window.close(); await checkLateAnswers(); return; }
    const typedInput = typedInputProcess();
    await wait(60);
    assert.equal(document.querySelector('.tab-panel.active').dataset.tab,'insights','direct Insights link opens correct tab');
    assert.equal(document.querySelectorAll('.tab-panel').length,10);
    assert.equal(new Set([...document.querySelectorAll('[id]')].map(x=>x.id)).size,document.querySelectorAll('[id]').length,'all IDs unique');
    assert.equal(document.querySelectorAll('.tab-panel').length,document.querySelectorAll('#dashboard-main > .tab-panel').length,'panels share shell');
    const voiceChartBox=window.getComputedStyle($('voice-hourly-chart').parentElement);
    assert.equal(parseFloat(voiceChartBox.minHeight),0,'a legacy minimum height cannot override the compact Voice chart');
    assert.ok(parseFloat(voiceChartBox.height)<=320,'Voice chart has a bounded height');
    assert.equal($('insights-activation').parentElement,$('insights-retention').parentElement,'related activation and retention panels share one responsive row');
    assert.ok(parseFloat(window.getComputedStyle($('insights-activationChart').parentElement).height)<=240,'single-rate chart stays compact');
    const engagementGrid=$('insights-engagement').querySelector('.grid.three');
    assert.equal(window.getComputedStyle(engagementGrid).flexWrap,'wrap');
    assert.ok([...engagementGrid.children].every(card=>parseFloat(window.getComputedStyle(card).flexGrow)>0),'engagement cards fill the available row instead of leaving a half-empty last row');
    assert.ok(!html.includes('member-source-twitch-links'),'unused Twitch links removed');
    assert.ok(!html.includes('d3@'),'removed graph dependency');
    await tab('scrims');
    assert.equal($('scrim-lagebild-section').hidden,true,'disabled Lagebild hides its section');
    $('scrim-team-a').value='1';$('scrim-team-b').value='2';
    $('scrim-create-form').dispatchEvent(new window.Event('submit',{bubbles:true,cancelable:true}));
    assert.ok(!calls.some(call=>call.method==='POST'),'mutation waits while initial authentication is loading');
    await wait(180);
    const mutation=calls.find(call=>call.url==='/api/scrims/matches' && call.method==='POST');
    assert.ok(mutation,'real Scrim form submits');assert.equal(mutation.headers['X-CSRF-Token'],'fixture-csrf-test-only','CSRF comes from initial auth/me');assert.ok(mutation.at>=authResolvedAt);
    assert.equal(calls.filter(call=>call.url==='/api/auth/me').length,1,'all views share a single auth request');
    mutationDenied=true;$('scrim-create-form').dispatchEvent(new window.Event('submit',{bubbles:true,cancelable:true}));await wait(30);assert.match($('scrim-message').textContent,/Berechtigung|Sitzung/);mutationDenied=false;
    await tab('insights');
    const imported=chartCalls.find(x=>x.id==='insights-importedChart');
    assert.match($('insights-activation-counts').textContent,/2 von 4/,'activation numerator and denominator are visible without hovering');
    assert.match($('insights-retention-counts').textContent,/2 von 4/,'retention numerator and denominator are visible without hovering');
    assert.equal($('insights-activation-values').querySelectorAll('tbody tr').length,3,'all periods retain their counts, including zero-member periods');
    for(const target of ['activation','retention']) {
        const missingRow=$('insights-'+target+'-values').querySelector('tbody tr:last-child');
        assert.equal(missingRow.children[1].textContent,'8','known join denominator survives missing activity data');
        assert.equal(missingRow.children[2].textContent,'Nicht verfügbar','null activity counts must not become zero');
        assert.match(missingRow.children[3].textContent,/Keine vollständigen Rohdaten/);
        assert.match($('insights-'+target+'-counts').textContent,/Rohdaten/,'missing periods are visible outside the collapsed detail table');
        const config=chartCalls.filter(chart=>chart.id==='insights-'+target+'Chart').at(-1).config;
        assert.equal(config.data.datasets[0].data[0],null,'unavailable rates stay chart gaps');
        assert.equal(config.data.datasets[0].spanGaps,false,'missing raw data is not interpolated across');
        const tooltip=config.options.plugins.tooltip.callbacks.label({dataIndex:0,parsed:{y:null}}).join(' ');
        assert.match(tooltip,/Keine vollständigen Rohdaten/);
        assert.doesNotMatch(tooltip,/0 %|aktiviert: 0|Zurückgekehrt: 0/);
    }
    rateFixture='missing';$('insights-refreshInsights').click();await wait(25);
    for(const target of ['activation','retention']) assert.match($('insights-'+target+'-counts').textContent,/Keine vollständigen Rohdaten/,'an entirely unavailable period explains why no rate is shown');
    rateFixture='zero';$('insights-refreshInsights').click();await wait(25);
    for(const target of ['activation','retention']) {
        assert.match($('insights-'+target+'-counts').textContent,/Keine Beitritte/,'real zero-member periods have their own empty state');
        const cells=$('insights-'+target+'-values').querySelector('tbody tr').children;
        assert.equal(cells[1].textContent,'0');assert.equal(cells[2].textContent,'0');
        assert.match(cells[3].textContent,/Keine Beitritte/);
        assert.doesNotMatch($('insights-'+target+'-values').textContent,/Rohdaten|Nicht verfügbar/);
    }
    rateFixture='mixed';$('insights-refreshInsights').click();await wait(25);
    assertResolvedCharts(chartCalls);
    for(const chart of chartCalls) assertReadableChart(chart);
    assert.deepEqual(Array.from(imported.config.data.datasets[0].data),[100,103],'member totals are charted as snapshots, not summed');
    assert.ok($('insights-importStatus').textContent.includes('5.9.2026'));
    window.Chart.defaults={color:'#080808',font:{size:5},plugins:{legend:{labels:{color:'#080808',font:{size:5}}},tooltip:{bodyColor:'#080808',bodyFont:{size:5}}},scales:{linear:{ticks:{color:'#080808',font:{size:5}}}}};
    const beforeDefaultMutation=chartCalls.length;
    $('insights-from').value='2026-08-01';$('insights-from').dispatchEvent(new window.Event('change'));await wait(20);
    assert.ok(calls.some(x=>x.url.includes('/api/insights/overview?')&&x.url.includes('from=2026-08-01')&&!x.url.includes('insights-from')),'date filter reaches backend');
    insightsDelay=true;
    $('insights-from').value='2026-08-01';$('insights-from').dispatchEvent(new window.Event('change'));
    assert.equal(window.getComputedStyle(document.querySelector('.insights-panel')).opacity,'0.55','the panel visibly dims during a pending Insights request');
    $('insights-from').value='2026-09-01';$('insights-from').dispatchEvent(new window.Event('change'));await wait(100);
    assert.equal(document.querySelector('.insights-panel').classList.contains('loading'),false,'the loading state ends after the current request');
    const newestImport=chartCalls.filter(chart=>chart.id==='insights-importedChart').at(-1);
    assert.deepEqual(Array.from(newestImport.config.data.datasets[0].data),[200,203],'slower old Insights range cannot replace new range');
    insightsDelay=false;
    const insightsReads=()=>calls.filter(call=>call.method==='GET' && call.url.startsWith('/api/insights/'));
    $('insights-guildId').value=GUILD_B;$('insights-guildId').dispatchEvent(new window.Event('change'));await wait(20);
    assert.deepEqual(Array.from(chartCalls.filter(chart=>chart.id==='insights-importedChart').at(-1).config.data.datasets[0].data),[900,903],'second server shows its own snapshots');
    assert.equal(insightsReads().slice(-7).every(call=>new URL(call.url,'https://admin.example.test').searchParams.get('guild_id')===GUILD_B),true,'all seven read endpoints follow the selected server');
    const importInput=$('insights-fileInput');
    Object.defineProperty(importInput,'files',{value:[new window.File(['date,members\n2026-09-05,903'],'insights.csv',{type:'text/csv'})],configurable:true});
    importInput.dispatchEvent(new window.Event('change'));await wait(30);
    const upload=calls.find(call=>call.url.startsWith('/api/insights/import?') && call.method==='POST');
    assert.equal(new URL(upload.url,'https://admin.example.test').searchParams.get('guild_id'),GUILD_B,'upload uses the same exact server ID');
    const columns=['<b>x</b>',...Array.from({length:44},(_,index)=>'spalte_'+index)];
    rejectPaths.set('/api/insights/import',JSON.stringify({error:'Export-Typ nicht erkannt. Die gefundenen Spalten stehen unten, wir ergänzen die Erkennung dann.',details:{headers:columns}}));
    importInput.dispatchEvent(new window.Event('change'));await wait(30);
    assert.match($('insights-importLog').textContent,/stehen unten.*Gefundene Spalten: <b>x<\/b>, spalte_0.*und 15 weitere/,'the columns the message points to are listed as text');
    assert.equal($('insights-importLog').querySelector('b'),null,'column names never become markup');
    rejectPaths.clear();
    assert.equal(insightsReads().slice(-7).every(call=>new URL(call.url,'https://admin.example.test').searchParams.get('guild_id')===GUILD_B),true,'refresh after upload stays within its server');
    for(const invalid of ['', 'not-an-id', '9223372036854775808']) {
        const before=insightsReads().length;
        $('insights-guildId').value=invalid;$('insights-guildId').dispatchEvent(new window.Event('change'));await wait(20);
        assert.equal(insightsReads().length,before,'invalid or overflowing server IDs never issue unfiltered requests');
        assert.match($('insights-importStatus').textContent,/gültige Server-ID/);assert.equal($('insights-importMetric').disabled,true);
    }
    $('insights-guildId').value=GUILD_A;$('insights-guildId').dispatchEvent(new window.Event('change'));await wait(20);
    assert.deepEqual(Array.from(chartCalls.filter(chart=>chart.id==='insights-importedChart').at(-1).config.data.datasets[0].data),[200,203],'switching back restores only the first server');
    await tab('activity');
    $('voice-history-user').value='Alex';$('voice-user-apply').click();await wait(20);
    let results=[...document.querySelectorAll('.search-result')];assert.equal(results.length,2,'duplicate names remain distinct results');
    assert.ok(results[0].textContent.includes(ID_A));assert.ok(results[1].textContent.includes(ID_B));assert.equal($('voice-search-results').querySelectorAll('img').length,0,'search names are text, not HTML');
    results[1].click();await wait(20);assert.ok(calls.some(x=>x.url.includes('user_id='+ID_B)),'snowflake transmitted as exact string');
    assert.ok($('voice-user-summary').textContent.includes(ID_B));
    assert.ok($('co-network-list').textContent.includes('Philipp <img src=x>'));assert.equal($('co-network-list').querySelectorAll('img').length,0);
    assert.ok(!$('co-network-list').textContent.includes('Sessions'),'poll counters no longer sold as sessions');
    voiceDelay=true;
    window.selectVoiceMember({user_id:ID_A,display_name:'Philipp'});window.selectVoiceMember({user_id:ID_B,display_name:'Alex'});await wait(100);
    assert.ok($('voice-user-summary').textContent.includes(ID_B),'slower previous member response cannot overwrite selection');
    $('voice-history-user').value='nobody';$('voice-user-apply').click();await wait(20);assert.match($('voice-search-results').textContent,/Kein Mitglied/);
    searchFails=true;$('voice-history-user').value='Alex';$('voice-user-apply').click();await wait(20);assert.match($('voice-search-results').textContent,/Suche fehlgeschlagen/);searchFails=false;
    $('voice-user-reset').click();await wait(20);assert.equal($('voice-history-user').value,'');
    await tab('overview');assert.ok($('retention-recent').textContent.includes('Ausgetreten'));assert.ok($('retention-recent').textContent.includes('Versand fehlgeschlagen'));assert.equal($('retention-recent').querySelectorAll('img').length,0);
    await tab('scrims');assert.ok($('scrim-match-rows').textContent.includes('Erstes Team vs Zweites Team'));assert.ok($('scrim-match-rows').textContent.includes('Geplant'));assert.equal($('scrim-runtime-control').tagName,'DETAILS');assert.equal($('scrim-runtime-control').open,false);assert.equal(document.querySelector('.scrim-block-card').open,false);
    await tab('brain');assert.equal($('brain-verdict').textContent,'Ein Nutzen ist bisher nicht belegt');assert.ok($('brain-report-period').textContent.includes('Veraltet'));assert.ok(!document.getElementById('brain-wiki-nav')&&!document.querySelector('.brain-plan-card'),'retired feeder views are gone');
    for(const target of ['brain','insights']) {
        await tab(target);document.querySelector('.skip-link').click();await wait(10);
        assert.equal(document.querySelector('.tab-panel.active').dataset.tab,target,'skip link preserves current tab');assert.equal(window.location.hash,'#'+target);assert.equal(document.activeElement,$('dashboard-main'));
    }
    window.location.hash='#dashboard-main';await wait(20);assert.equal(document.querySelector('.tab-panel.active').dataset.tab,'insights','content anchors do not change tabs');
    for(const name of ['deadlock','audit','entwicklung','overview']){await tab(name);assert.equal(document.querySelector('.tab-panel.active').dataset.tab,name);assert.equal(window.location.hash,'#'+name);}
    await tab('deadlock');assert.equal($('reaction-role-message').textContent,'','loading reaction roles successfully shows no error');assert.equal($('reaction-role-backfill').checked,false,'a new reaction role does not message members by default');await tab('overview');
    const auditSource=fs.readFileSync(path.join(__dirname,'../rust/crates/dl-dashboard/src/audit.rs'),'utf8');
    const auditNames=auditSource.slice(auditSource.indexOf('fn action_name('),auditSource.indexOf('fn action_icon('));
    const rowNames=Object.fromEntries([...auditNames.matchAll(/(\d+) => "([^"]+)"/g)].map(match=>[match[1],match[2]]));
    assert.deepEqual(Object.fromEntries([...$('audit-action-type').options].filter(option=>option.value).map(option=>[option.value,option.textContent])),rowNames,'audit filter and rows use the same words');
    assert.match($('leave-surveys-reasons').textContent,/Kein Grund angegeben/);
    assert.match($('message-activity-container').textContent,/Schreiber/);
    failingReads.add('/api/message-activity');
    for(const refresh of ['server-stats-refresh','insights-refreshInsights']) {
        $(refresh).click();await wait(30);
        assert.match($('message-activity-container').textContent,/Schreiber/,'a failed poll keeps the last good data');
        assert.equal($('message-activity-container').querySelectorAll('.stale-hint').length,1,'the kept data is marked once');
        assert.equal($('server-stats-summary').querySelector('.stale-hint'),null,'a failed message request leaves the other figures alone');
    }
    failingReads.clear();$('insights-refreshInsights').click();await wait(30);
    assert.equal($('message-activity-container').querySelector('.stale-hint'),null,'the statistics refresh also reloads message activity');
    reactionRoles=['1500000000000000001','1500000000000000002'].map((message_id,index)=>({id:index+1,message_id,source_channel_id:ID_A,source_channel_name:'regeln',emoji:'✅',role_id:ID_B,role_name:'Mitglied',active:true}));
    await tab('deadlock');
    const roleCells=[...$('reaction-role-rows').rows].map(row=>row.cells[0].textContent);
    assert.equal(new Set(roleCells).size,2,'two mappings in one channel are distinguishable');assert.match(roleCells[0],/#regeln.*1500000000000000001/);
    let question='';window.confirm=text=>{question=text;return false;};
    $('reaction-role-rows').rows[1].cells[6].querySelector('button:last-child').click();
    for(const part of ['#regeln','1500000000000000002','✅','Mitglied']) assert.ok(question.includes(part),'delete question names '+part);
    reactionRoles=[];await tab('deadlock');
    assert.match($('reaction-role-rows').textContent,/Noch keine Zuordnung/);
    failingReads.add('/api/reaction-roles');await tab('deadlock');$('reaction-role-new').click();
    assert.doesNotMatch($('reaction-role-rows').textContent,/Noch keine Zuordnung/,'a failed load never claims an empty list');
    assert.ok($('reaction-role-message').classList.contains('error'),'a new mapping keeps the load error visible');
    const shown=[];
    await window.eval('reloadAfterChange')(async()=>false,(text,type)=>shown.push(text,type),'Gelöscht.');
    assert.match(shown[0],/^Gelöscht\. .*nicht neu geladen/);assert.equal(shown[1],'error');
    $('reaction-role-backfill').checked=true;$('reaction-role-dm-enabled').checked=false;$('reaction-role-dm-enabled').dispatchEvent(new window.Event('change'));
    assert.match($('reaction-role-backfill-warning').textContent,/nächsten Start des Bots/);assert.doesNotMatch($('reaction-role-backfill-warning').textContent,/Direktnachricht/);
    $('reaction-role-dm-enabled').checked=true;$('reaction-role-dm-enabled').dispatchEvent(new window.Event('change'));
    assert.match($('reaction-role-backfill-warning').textContent,/Direktnachricht/);
    failingReads.clear();await tab('overview');
    await tab('entwicklung');$('repo-activity-refresh').click();await wait(20);
    failingReads.add('/api/repo-activity');$('repo-activity-refresh').click();await wait(20);
    assert.match($('repo-activity-updated').textContent,/Du siehst den Stand von/,'a failed project reload marks the kept figures');
    assert.doesNotMatch($('repo-kpi-grid').textContent,/konnten nicht geladen werden/,'a failed project reload keeps the figures');
    failingReads.clear();mutationDenied=true;$('repo-activity-collect').click();await wait(20);mutationDenied=false;
    assert.match($('repo-activity-updated').textContent,/^Neu zählen fehlgeschlagen/);
    assert.doesNotMatch($('repo-kpi-grid').textContent,/konnten nicht geladen werden/,'a denied count keeps the figures');
    repoMissing=true;$('repo-activity-collect').click();await wait(20);repoMissing=false;
    assert.match($('repo-activity-updated').textContent,/Zählung ist fehlgeschlagen/,'a failed count without data does not stay on running');
    $('repo-activity-refresh').click();await wait(20);
    await tab('activity');await wait(20);
    for(const [url,refresh,status] of [['/api/voice-history','voice-history-refresh','voice-history-updated'],['/api/co-player-network','co-network-refresh','co-network-meta'],['/api/repo-activity','repo-activity-refresh','repo-activity-updated']]) {
        deniedReads.add(url);$(refresh).click();await wait(20);deniedReads.clear();
        failingReads.add(url);$(refresh).click();await wait(20);failingReads.clear();
        assert.doesNotMatch($(status).textContent,/Du siehst den Stand von/,url+': a cleared view never claims an older state');
        assert.match($(status).textContent,/fehlgeschlagen/,url+': the status names the failure');
        $(refresh).click();await wait(20);
    }
    await tab('overview');
    await tab('clips');assert.deepEqual([...$('clips-counts').querySelectorAll('dd')].map(x=>x.textContent),['3','1','2','0']);
    clipsFail=true;$('clips-refresh').click();await wait(20);assert.equal($('clips-counts').querySelectorAll('dd').length,4,'a passing clip failure keeps the numbers');assert.match($('clips-counts').textContent,/Aktualisieren fehlgeschlagen\. Du siehst den Stand von /);
    await tab('overview');await wait(20);assert.match($('attention-list').textContent,/Clips: Aktualisieren fehlgeschlagen/,'the overview marks sources it shows from before');clipsFail=false;
    await tab('clips');deniedReads.add('/api/clips/overview');$('clips-refresh').click();await wait(20);assert.equal($('clips-counts').querySelectorAll('dd').length,0,'a refused clip request never shows numbers');assert.match($('clips-counts').textContent,/konnte nicht geladen werden/);
    await tab('overview');await wait(20);assert.match($('attention-list').textContent,/Nicht geprüft: Clips/,'the overview names sources it may not read');deniedReads.clear();
    $('server-stats-refresh').click();await wait(20);
    const refreshedCharts=chartCalls.slice(beforeDefaultMutation);
    for(const canvas of document.querySelectorAll('canvas')) {
        assert.ok(refreshedCharts.some(chart=>chart.id===canvas.id),'fixture exercises '+canvas.id+' after another tab changes Chart.defaults');
    }
    for(const chart of refreshedCharts) assertReadableChart(chart);
    assertResolvedCharts(refreshedCharts,true);
    const voiceChart=refreshedCharts.filter(chart=>chart.id==='voice-hourly-chart').at(-1);
    const voiceTooltip=voiceChart.config.options.plugins.tooltip.callbacks.label;
    assert.match(voiceTooltip({dataset:{label:'Sprachzeit',yAxisID:'yHours'},parsed:{y:1.25}}),/1,25/,'Voice tooltip formats decimal hours in German');
    assert.match(voiceTooltip({dataset:{label:'Spitze',yAxisID:'yPeak'},parsed:{y:2.5}}),/2,5/,'Voice tooltip formats decimal peaks in German');
    await tab('insights');
    const shownFrom=$('insights-from').value;
    rejectPaths.set('/api/insights/','Das Startdatum muss vor dem Enddatum liegen.');
    $('insights-from').value='2026-08-03';$('insights-from').dispatchEvent(new window.Event('change'));await wait(30);
    assert.match($('insights-stale').textContent,/^Das Startdatum muss vor dem Enddatum liegen\./,'a rejected range shows the reason of the server');
    assert.notEqual($('insights-importedValues').textContent,'','a rejected range keeps the shown figures');
    rejectPaths.clear();$('insights-from').value=shownFrom;$('insights-from').dispatchEvent(new window.Event('change'));await wait(30);
    insightsFail=true;$('insights-refreshInsights').click();await wait(30);
    assert.match($('insights-stale').textContent,/Aktualisieren fehlgeschlagen.*den Stand von/,'a passing failure dates the kept figures');
    assert.notEqual($('insights-importedValues').textContent,'','a passing failure keeps the last figures');
    $('insights-from').value='2026-08-02';$('insights-from').dispatchEvent(new window.Event('change'));await wait(30);
    assert.equal($('insights-stale').hidden,true,'another range claims no older figures');
    assert.ok($('insights-importStatus').textContent.includes('Daten konnten nicht geladen werden'));assert.ok(!document.querySelector('.insights-panel').classList.contains('loading'));assert.equal($('insights-importMetric').disabled,true);assert.equal($('insights-importedValues').textContent,'','failed current range cannot reuse old values');
    insightsFail=false;await tab('scrims');
    authStatus=401;window.eval('authReady = null; csrfToken = "";');
    $('scrim-team-a').value='1';$('scrim-team-b').value='2';$('scrim-create-form').dispatchEvent(new window.Event('submit',{bubbles:true,cancelable:true}));await wait(210);
    assert.match($('scrim-message').textContent,/melde dich|Anmeldung/i,'expired session has useful feedback');
    assert.deepEqual(errors,[],'no unhandled DOM/script errors');
    const nonRead=calls.filter(call=>call.method!=='GET');assert.equal(nonRead.length,6,'only the two explicit Scrim submits, two CSV fixture uploads and two project counts mutate');
    assert.ok(calls.every(call=>!/^\/api\/(status|cogs|logs|standalone|bot\/restart|dashboard\/restart)/.test(call.url)),'removed Legacy routes are never called');
    await checkDeliveredPage();
    await checkDeliveredFacts();
    await checkServerChange();
    await checkChangeWhileLoading();
    await checkLoaderFailures();
    await checkOverviewFacts();
    await checkChartLibrary();
    assertNoPlaceholders();
    await checkTabsOpenSettled();
    await checkMissingScripts();
    await checkTabGate();
    await checkServerLink();
    await checkStaleAnswers();
    await checkWording();
    await checkDisclosureAndAnswers();
    const tabCount = await sweepEveryView();
    console.log('PASS: delivered page, tab gate, stale answers, labels and change wording; every one of the '+tabCount+' script-driven tabs (betrieb is covered by the settled-opening check) after expired, rejected, temporary and agent failures, native Insights, date filters, snapshots, initial Auth→Scrim mutation/CSRF, 401/403 errors, Rust-route inventory, Insights race, exact IDs, name duplicates/XSS, stale request guard, search errors, AFK membership, Scrims, Brain and load failure.');
    assert.equal(await typedInput, 0, 'the typed input check passes');
    window.close();
})().catch(error=>{console.error(error);console.error('DOM errors:',errors);window.close();process.exitCode=1;});
