const status = document.querySelector('#status');
async function request(path, options = {}) {
  const r = await fetch('/community-clips/' + path, { credentials: 'same-origin', cache: 'no-store', ...options });
  if (!r.ok) throw new Error('Anfrage nicht verfügbar.');
  return r.status === 204 ? null : r.json();
}
function render(container, title, rows, describe, action) {
  const section = document.querySelector(container);
  const heading = document.createElement('h2'); heading.textContent = title;
  section.replaceChildren(heading);
  for (const row of rows) {
    const p = document.createElement('p'); p.textContent = describe(row);
    const b = document.createElement('button'); b.textContent = 'Widerrufen';
    b.disabled = row.status === 'revoked' || row.rights !== undefined && row.rights !== 'active';
    b.addEventListener('click', async () => {
      if (!confirm('Möchtest du diese Nutzungsfreigabe wirklich widerrufen?')) return;
      b.disabled = true;
      try { await action(row); await load(); status.textContent = 'Widerruf erfasst.'; }
      catch { status.textContent = 'Status unklar. Bitte neu laden und prüfen.'; }
    });
    p.append(' ', b); section.append(p);
  }
}
async function load() {
  const [{data}, {csrf_token}] = await Promise.all([request('self/status'), request('session')]);
  const post = (path, body) => request(path, {method:'POST', headers:{'Content-Type':'application/json','X-CSRF-Token':csrf_token},body:JSON.stringify({...body,key:crypto.randomUUID()})});
  render('#grants','Freigaben',data.grants,g => g.mode + ' – ' + g.status,g => post('self/revoke/' + encodeURIComponent(g.grant_id),{}));
  render('#clips','Clips',data.usages,c => c.source_id + ' – ' + c.rights,c => post('self/withdraw/' + encodeURIComponent(c.clip_id),{revision:c.revision}));
}
load().catch(() => {status.textContent = 'Deine Clip-Rechte konnten nicht geladen werden.';});
