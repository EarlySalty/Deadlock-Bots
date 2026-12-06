// I5: only explicit media_busy GET responses may be retried.
// Preserve method/URL/credentials, never retry an upload, mutation, quota
// response, unknown 503, or authorization failure. The server rechecks rights.
const MAX_RETRIES = 4;
const MAX_MS = 15_000;

function delayMs(response, nowWall) {
  const value = response.headers.get('Retry-After');
  if (value === null) return 1000;
  if (/^\d+$/.test(value)) {
    const n = Number(value);
    return Number.isSafeInteger(n) ? Math.max(100, n * 1000) : Infinity;
  }
  const time = Date.parse(value);
  return Number.isFinite(time) ? Math.max(100, time - nowWall()) : Infinity;
}
async function busy(response) {
  if (response.status !== 503 || !/^application\/json(?:\s*;|$)/i.test(response.headers.get('Content-Type') || '')) return false;
  // The error contract is tiny. Never buffer an arbitrary proxy error body.
  const copy = response.clone();
  const reader = copy.body?.getReader();
  if (!reader) return false;
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const {value, done} = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > 4096) { void reader.cancel(); return false; }
      chunks.push(value);
    }
    const bytes = new Uint8Array(length);
    let offset = 0;
    for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
    return JSON.parse(new TextDecoder().decode(bytes))?.code === 'media_busy';
  } catch { return false; }
}
function wait(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(signal.reason); return; }
    const abort = () => { clearTimeout(timer); reject(signal.reason); };
    const timer = setTimeout(() => { signal?.removeEventListener('abort', abort); resolve(); }, ms);
    signal?.addEventListener('abort', abort, {once:true});
  });
}
export async function mediaBusyGet(transport, url, init = {}, clock = {}) {
  const method = (init.method || 'GET').toUpperCase();
  if (method !== 'GET') return transport(url, init);
  const now = clock.now || (() => performance.now());
  const wall = clock.wall || (() => Date.now());
  const sleep = clock.sleep || wait;
  const start = now();
  let response = await transport(url, init);
  for (let retry = 0; retry < MAX_RETRIES && await busy(response); retry++) {
    const delay = delayMs(response, wall);
    if (!Number.isFinite(delay) || now() - start + delay >= MAX_MS) break;
    await sleep(delay, init.signal);
    if (init.signal?.aborted) throw init.signal.reason;
    if (now() - start >= MAX_MS) break;
    if (response.body) void response.body.cancel().catch(() => {});
    response = await transport(url, init);
  }
  return response;
}
export const mediaBusyMessage = 'Die Medienverarbeitung ist derzeit ausgelastet. Bitte versuche es später erneut.';
