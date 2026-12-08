const status = document.querySelector('#status');
const rights = {active: ['Freigegeben', 'ok'], pending: ['Wird geprüft', 'wait'], revoked: ['Zurückgezogen', 'off'], blocked: ['Gesperrt', 'off']};
const grantStates = {active: ['Aktiv', 'ok'], revoked: ['Widerrufen', 'off']};
const modes = {manual: 'Freigabe für einzelne Clips', auto: 'Automatische Freigabe'};
const say = (text, tone = '') => { status.textContent = text; status.dataset.tone = tone; };
async function request(path, options = {}) {
  const r = await fetch('/community-clips/' + path, {credentials: 'same-origin', cache: 'no-store', redirect: 'error', ...options});
  if (!r.ok) throw Object.assign(new Error('request'), {status: r.status});
  return r.status === 204 ? null : r.json();
}
function badge([label, tone]) {
  const b = document.createElement('span');
  b.className = 'ccs-badge';
  b.dataset.tone = tone;
  b.textContent = label;
  return b;
}
function dateText(value) {
  if (typeof value !== 'string' || !value) return '';
  const d = new Date(value);
  return Number.isFinite(d.getTime()) ? d.toLocaleDateString('de-DE', {day: '2-digit', month: '2-digit', year: 'numeric'}) : '';
}
function row(title, meta, state, action, lead) {
  const li = document.createElement('li');
  li.className = 'ccs-row';
  const main = document.createElement('div');
  main.className = 'ccs-row-main';
  const t = document.createElement('div');
  t.className = 'ccs-row-title';
  t.textContent = title;
  main.append(t);
  if (meta) main.append(meta);
  const side = document.createElement('div');
  side.className = 'ccs-row-side';
  side.append(badge(state));
  if (action) side.append(action);
  if (lead) {
    const wrap = document.createElement('div');
    wrap.className = 'ccs-clip-lead';
    wrap.append(lead, main);
    li.append(wrap, side);
  } else {
    li.append(main, side);
  }
  return li;
}
function filmIcon() {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.8');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  for (const d of ['M4 5h16v14H4z', 'M8 5v14', 'M16 5v14', 'M4 9h4', 'M4 15h4', 'M16 9h4', 'M16 15h4']) {
    const p = document.createElementNS(ns, 'path');
    p.setAttribute('d', d);
    svg.append(p);
  }
  return svg;
}
const posterQueue = [];
let postersLoading = 0;
function nextPoster() {
  while (postersLoading < 2 && posterQueue.length) {
    const job = posterQueue.shift();
    if (!job.img.isConnected) continue;
    postersLoading += 1;
    job.img.src = job.src + (job.tries ? '?retry=' + job.tries : '');
  }
}
function posterDone(job, ok) {
  postersLoading -= 1;
  if (ok) job.img.dataset.ready = '';
  else if (job.tries < 2 && job.img.isConnected) {
    job.tries += 1;
    setTimeout(() => { posterQueue.push(job); nextPoster(); }, 5000 * job.tries);
  } else job.img.remove();
  nextPoster();
}
function thumb(c) {
  const box = document.createElement('div');
  box.className = 'ccs-thumb';
  box.append(filmIcon());
  if (c.poster !== true || typeof c.clip_id !== 'string') return box;
  const img = document.createElement('img');
  img.alt = '';
  img.decoding = 'async';
  img.width = 112;
  img.height = 63;
  const job = {img, src: '/community-clips/self/poster/' + encodeURIComponent(c.clip_id), tries: 0};
  img.addEventListener('load', () => posterDone(job, true));
  img.addEventListener('error', () => posterDone(job, false));
  box.append(img);
  posterQueue.push(job);
  queueMicrotask(nextPoster);
  return box;
}
function actionButton(label, question, run) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 'ccs-btn ccs-btn--quiet';
  b.textContent = label;
  b.addEventListener('click', async () => {
    if (!confirm(question)) return;
    b.disabled = true;
    let done = true;
    try { await run(); } catch { done = false; }
    try {
      await load();
      if (done) say('Erledigt. Dein Widerruf ist erfasst.', 'ok');
      else say('Wir konnten den Widerruf nicht bestätigen. Unten siehst du den aktuellen Stand, bei Bedarf kannst du es dort noch einmal versuchen.', 'error');
    } catch {
      if (done) say('Dein Widerruf ist erfasst. Die Liste konnte nicht neu geladen werden, bitte lade die Seite neu.', 'ok');
      else say('Wir konnten den Widerruf nicht bestätigen und den aktuellen Stand nicht laden. Bitte lade die Seite neu und prüfe den Stand.', 'error');
    }
  });
  return b;
}
function clipTitle(c) {
  const title = typeof c.title === 'string' ? c.title.trim() : '';
  if (title) return title;
  const date = dateText(c.created_at);
  return date ? 'Clip vom ' + date : 'Clip ohne Titel';
}
function clipMeta(c) {
  const date = typeof c.title === 'string' && c.title.trim() ? dateText(c.created_at) : '';
  const links = uses(c.uses);
  if (!date) return links;
  const meta = links || Object.assign(document.createElement('div'), {className: 'ccs-row-meta'});
  meta.prepend(date, links ? ' · ' : '');
  return meta;
}
function uses(list) {
  const urls = (Array.isArray(list) ? list : []).filter(u => { try { return new URL(u).protocol === 'https:'; } catch { return false; } });
  if (!urls.length) return null;
  const meta = document.createElement('div');
  meta.className = 'ccs-row-meta';
  urls.forEach((u, i) => {
    const a = document.createElement('a');
    a.href = u;
    a.rel = 'noreferrer';
    a.target = '_blank';
    a.textContent = urls.length > 1 ? 'Video ' + (i + 1) : 'Im Video ansehen';
    if (i) meta.append(' · ');
    meta.append(a);
  });
  return meta;
}
async function load() {
  const [{data}, {csrf_token}] = await Promise.all([request('self/status'), request('session')]);
  const post = (path, body) => request(path, {method: 'POST', headers: {'Content-Type': 'application/json', 'X-CSRF-Token': csrf_token}, body: JSON.stringify({...body, key: crypto.randomUUID()})});
  const clips = Array.isArray(data?.usages) ? data.usages : [];
  const grants = Array.isArray(data?.grants) ? data.grants : [];
  document.querySelector('#clip-rows').replaceChildren(...clips.map(c => {
    const state = rights[c.rights] || ['Unbekannt', 'off'];
    const action = c.rights === 'active' || c.rights === 'pending' ? actionButton('Zurückziehen', 'Diesen Clip wirklich zurückziehen? Er kommt danach in kein neues Video.', () => post('self/withdraw/' + encodeURIComponent(c.clip_id), {revision: c.revision})) : null;
    return row(clipTitle(c), clipMeta(c), state, action, thumb(c));
  }));
  document.querySelector('#grant-rows').replaceChildren(...grants.map(g => {
    const state = grantStates[g.status] || ['Unbekannt', 'off'];
    const since = dateText(g.effective_from);
    const meta = since ? Object.assign(document.createElement('div'), {className: 'ccs-row-meta', textContent: 'Seit ' + since}) : null;
    const action = g.status === 'active' ? actionButton('Widerrufen', 'Möchtest du diese Nutzungsfreigabe wirklich widerrufen?', () => post('self/revoke/' + encodeURIComponent(g.grant_id), {})) : null;
    return row(modes[g.mode] || 'Freigabe', meta, state, action);
  }));
  document.querySelector('#clips').hidden = !clips.length;
  document.querySelector('#grants').hidden = !grants.length;
  document.querySelector('#empty').hidden = clips.length + grants.length > 0;
  say('');
}
load().catch(e => {
  if (e.status === 401) { say('Bitte melde dich mit Discord an.'); return; }
  say('Deine Clips konnten gerade nicht geladen werden. Bitte versuche es gleich noch einmal.', 'error');
});
