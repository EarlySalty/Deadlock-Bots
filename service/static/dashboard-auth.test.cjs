'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = process.env.DASHBOARD_STATIC_DIR || __dirname;
const dashboard = fs.readFileSync(path.join(root, 'dashboard.html'), 'utf8');
const brain = fs.readFileSync(path.join(root, 'visual-brain.js'), 'utf8');

function slice(source, start, end, required = true) {
    const from = source.indexOf(start);
    if (from < 0 && !required) return '';
    assert.notEqual(from, -1, `Anker fehlt: ${start}`);
    const to = source.indexOf(end, from);
    assert.notEqual(to, -1, `Ende fehlt: ${end}`);
    return source.slice(from, to + end.length);
}

const program = [
    "let csrfToken = '';",
    slice(dashboard, '    function headers() {', '\n    }\n'),
    slice(dashboard, "    const AGENT_EXIT_URL =", '    function esc(s)').replace(/ {4}function esc\(s\)$/, ''),
    slice(dashboard, '    function renderAuth(info = {}) {', '\n    }\n', false),
    slice(dashboard, 'async function ensureCsrf() {', '\n}\n'),
    slice(dashboard, 'async function uploadCsvs(files) {', '\n}\n'),
    slice(brain, '    async function readAgentError(', '\n    }\n'),
    slice(brain, '    let retrievalGeneration = ', ';\n'),
    slice(brain, '    async function semanticSearch() {', '\n    }\n'),
    'function startPage() {',
    slice(dashboard, '    ensureAuth().catch(error => {', '\n    });\n'),
    '}',
    'globalThis.api = { startPage, ensureAuth, fetchJSON, semanticSearch, uploadCsvs, token: () => csrfToken };',
].join('\n');

const agentInfo = { mode: 'agent', authenticated: true, user: { display_name: 'Test' } };
const userInfo = { authenticated: true, csrf_token: 'neu', user: { display_name: 'Test' } };
const refusal = (status, error, message) => ({ status, body: { error, message } });
const answers = {
    agent200: { status: 200, body: agentInfo },
    user200: { status: 200, body: userInfo },
    signedOut200: { status: 200, body: { authenticated: false, user: null } },
    broken200: { status: 200, broken: true },
    null200: { status: 200, body: null },
    plain401: { status: 401, body: { error: 'unauthorized' } },
    agent503: refusal(503, 'agent_session_unavailable', 'nicht prüfbar'),
    agent403: refusal(403, 'agent_action_blocked', 'gesperrt'),
    agent401: refusal(401, 'agent_session_invalid', 'ungültig'),
    plain500: { status: 500, body: { error: 'internal' } },
    plain502: { status: 502, broken: true },
    network: { network: true },
};
const temporary = new Set(['broken200', 'null200', 'agent503', 'plain500', 'plain502', 'network']);
const unknownLabel = 'Anmeldung noch nicht geprüft';

function respond(spec) {
    if (spec.network) throw new TypeError('Failed to fetch');
    const response = {
        status: spec.status,
        ok: spec.status < 400,
        statusText: '',
        headers: { get: () => null },
        clone: () => response,
        text: async () => '',
        json: async () => {
            if (spec.broken) throw new SyntaxError('Unexpected token');
            return JSON.parse(JSON.stringify(spec.body));
        },
    };
    return response;
}

async function flush() {
    for (let turn = 0; turn < 4; turn += 1) await new Promise(resolve => setImmediate(resolve));
}

function element(textContent = '') {
    return { textContent, style: {}, dataset: {}, classList: { add() {} }, append() {}, replaceChildren() {} };
}

function createPage() {
    const routes = new Map();
    const calls = [];
    const timers = new Map();
    let now = 0;
    let nextTimer = 1;
    const label = element('Startwert');
    const login = element();
    const logout = element();
    const exit = element();
    const importLog = element();
    const context = {
        console: { error() {} },
        AbortController,
        AbortSignal,
        FormData: class { append() {} },
        nf: { format: String },
        esc: String,
        log() {},
        loadAll() {},
        insightsGuildId: () => '1',
        authUserLabel: label,
        authLoginLink: login,
        authLogoutLink: logout,
        authAgentExitLink: exit,
        document: { createElement: () => element(), getElementById: () => importLog },
        ui: {
            search: { value: 'Frage', focus() {} },
            status: element(),
            semanticSearch: {},
            retrievalResults: element(),
            layout: element(),
        },
        setTimeout(callback, delay) {
            const id = nextTimer;
            nextTimer += 1;
            timers.set(id, { at: now + delay, callback });
            return id;
        },
        clearTimeout: id => { timers.delete(id); },
        async fetch(url) {
            const target = String(url).split('?')[0];
            calls.push(target);
            const spec = routes.get(target);
            assert.ok(spec, `Antwort fehlt: ${target}`);
            return respond(await (typeof spec === 'function' ? spec() : spec));
        },
    };
    context.window = context;
    context.location = {};
    vm.runInNewContext(program, context);
    const attempt = async promise => {
        const result = promise.then(value => ({ value }), error => ({ error }));
        await flush();
        return result;
    };
    return {
        api: context.api,
        label, login, logout, exit, timers, attempt, calls,
        set: (url, spec) => routes.set(url, spec),
        authCalls: () => calls.filter(url => url === '/api/auth/me').length,
        async start() { context.api.startPage(); await flush(); },
        async advance(milliseconds) {
            const end = now + milliseconds;
            for (;;) {
                const due = [...timers].filter(([, timer]) => timer.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
                if (!due) break;
                now = due[1].at;
                timers.delete(due[0]);
                due[1].callback();
                await flush();
            }
            now = end;
        },
    };
}

async function pageWithPendingRecheck(state) {
    const page = createPage();
    const first = { unknown: answers.plain502, signedIn: answers.user200, agent: answers.agent200, signedOut: answers.signedOut200, refused: answers.agent503 }[state];
    page.set('/api/auth/me', first);
    await page.start();
    page.set('/api/read', answers.agent503);
    await page.attempt(page.api.fetchJSON('/api/read'));
    page.set('/api/brain/retrieve', answers.agent503);
    await page.attempt(page.api.semanticSearch());
    page.set('/api/read', { status: 200, body: {} });
    await page.attempt(page.api.fetchJSON('/api/read'));
    return page;
}

const others = {
    none: async () => {},
    blockedSearch: async page => {
        page.set('/api/brain/retrieve', answers.agent403);
        await page.attempt(page.api.semanticSearch());
        await page.attempt(page.api.semanticSearch());
    },
    searchSucceeds: async page => {
        page.set('/api/brain/retrieve', { status: 200, body: { status: 'no_evidence', evidence: [] } });
        await page.attempt(page.api.semanticSearch());
    },
    readRecorded: async page => {
        page.set('/api/other', answers.agent503);
        await page.attempt(page.api.fetchJSON('/api/other'));
    },
    readCleared: async page => {
        await others.readRecorded(page);
        page.set('/api/other', { status: 200, body: {} });
        await page.attempt(page.api.fetchJSON('/api/other'));
    },
    readBlocked: async page => {
        page.set('/api/other', answers.agent403);
        await page.attempt(page.api.fetchJSON('/api/other'));
    },
};

const definiteLabels = {
    agent200: 'Agenten-Sitzung: Test',
    user200: 'Angemeldet: Test',
    signedOut200: 'Nicht angemeldet',
    plain401: 'Nicht angemeldet',
    agent403: 'gesperrt',
    agent401: 'ungültig',
};

for (const state of ['unknown', 'signedIn', 'agent', 'signedOut', 'refused']) {
    for (const [answerName, answer] of Object.entries(answers)) {
        test(`Kopfzeile: ${state}, Prüfung antwortet ${answerName}`, async () => {
            for (const [otherName, other] of Object.entries(others)) {
                const page = await pageWithPendingRecheck(state);
                const before = page.authCalls();
                await other(page);
                assert.equal(page.authCalls(), before, `${otherName}: Prüfung lief zu früh`);
                page.set('/api/auth/me', answer);
                await page.advance(5000);
                assert.equal(page.authCalls(), before + 1, `${otherName}: genau eine Prüfung nach fünf Sekunden`);
                if (state !== 'signedOut' && temporary.has(answerName)) assert.notEqual(page.label.textContent, 'Nicht angemeldet', otherName);
                if (otherName === 'readRecorded') {
                    assert.equal(page.label.textContent, answerName === 'agent401' ? 'ungültig' : 'nicht prüfbar');
                    page.set('/api/other', { status: 200, body: {} });
                    await page.attempt(page.api.fetchJSON('/api/other'));
                }
                if (temporary.has(answerName)) {
                    const known = ['signedIn', 'agent', 'signedOut'].includes(state);
                    const cleared = ['blockedSearch', 'searchSucceeds'].includes(otherName);
                    page.set('/api/auth/me', answers.agent200);
                    await page.advance(300000);
                    if (!known || !cleared) assert.equal(page.label.textContent, 'Agenten-Sitzung: Test', `${otherName}: Prüfung kommt nicht mehr`);
                    assert.notEqual(page.label.textContent, unknownLabel, otherName);
                } else {
                    assert.equal(page.label.textContent, definiteLabels[answerName], otherName);
                    const settled = page.authCalls();
                    await page.advance(600000);
                    assert.equal(page.authCalls(), settled, `${otherName}: Prüfung läuft nach endgültiger Antwort weiter`);
                    assert.equal(page.label.textContent, definiteLabels[answerName], otherName);
                }
                assert.equal(page.timers.size, 0, `${otherName}: Timer übrig`);
            }
        });
    }
}

test('Zwei gesperrte Suchen brechen die ausstehende Prüfung nicht ab', async () => {
    const page = createPage();
    page.set('/api/auth/me', answers.agent503);
    page.set('/api/brain/retrieve', answers.agent403);
    await page.start();
    page.set('/api/auth/me', answers.agent200);
    await page.attempt(page.api.semanticSearch());
    await page.advance(1000);
    await page.attempt(page.api.semanticSearch());
    await page.advance(5000);
    assert.equal(page.label.textContent, 'Agenten-Sitzung: Test');
    assert.equal(page.timers.size, 0);
});

test('Eine gesperrte Suche nach 502 stößt die Prüfung an, ohne die Kopfzeile zu ändern', async () => {
    const page = createPage();
    page.set('/api/auth/me', answers.plain502);
    page.set('/api/brain/retrieve', answers.agent403);
    await page.start();
    const before = page.label.textContent;
    await page.attempt(page.api.semanticSearch());
    assert.equal(page.label.textContent, before);
    page.set('/api/auth/me', answers.agent200);
    await page.advance(5000);
    assert.equal(page.label.textContent, 'Agenten-Sitzung: Test');
});

test('Wiederholte Fehlschläge vergrößern die Pausen', async () => {
    const page = createPage();
    page.set('/api/auth/me', answers.agent503);
    await page.start();
    for (const [pause, count] of [[4999, 1], [1, 2], [9999, 2], [1, 3], [19999, 3], [1, 4]]) {
        await page.advance(pause);
        assert.equal(page.authCalls(), count);
    }
});

test('Schreibzugriff und Lesezugriff derselben Adresse teilen keinen Eintrag', async () => {
    const page = createPage();
    page.set('/api/auth/me', answers.agent200);
    await page.start();
    page.set('/api/settings', answers.agent503);
    await page.attempt(page.api.fetchJSON('/api/settings'));
    page.set('/api/settings', answers.agent403);
    await page.attempt(page.api.fetchJSON('/api/settings', { method: 'PATCH' }));
    assert.equal(page.label.textContent, 'nicht prüfbar');
});

for (const [name, write, url] of [
    ['fetchJSON', page => page.api.fetchJSON('/api/write', { method: 'POST' }), '/api/write'],
    ['CSV-Import', page => page.api.uploadCsvs([{ name: 'a.csv' }]), '/api/insights/import'],
    ['Wissenssuche', page => page.api.semanticSearch(), '/api/brain/retrieve'],
]) {
    test(`${name}: 503 wird nur über die Anmeldeprüfung aufgelöst, nie wiederholt`, async () => {
        const page = createPage();
        page.set('/api/auth/me', answers.agent200);
        await page.start();
        page.set(url, answers.agent503);
        await page.attempt(write(page));
        assert.equal(page.label.textContent, 'nicht prüfbar');
        await page.advance(5000);
        assert.equal(page.label.textContent, 'Agenten-Sitzung: Test');
        await page.advance(600000);
        assert.equal(page.calls.filter(call => call === url).length, 1);
        assert.equal(page.timers.size, 0);
    });
}

for (const [name, late] of Object.entries(answers)) {
    test(`Eine überholte Antwort (${name}) ändert nichts`, async () => {
        for (const lateFirst of [true, false]) {
            const page = createPage();
            const pending = [];
            page.set('/api/auth/me', () => new Promise(resolve => pending.push(resolve)));
            const older = page.api.ensureAuth().then(info => info, error => error);
            await flush();
            const newer = page.api.ensureAuth(true).then(info => info, error => error);
            await flush();
            pending[lateFirst ? 0 : 1](lateFirst ? late : answers.user200);
            await flush();
            pending[lateFirst ? 1 : 0](lateFirst ? answers.user200 : late);
            assert.equal((await newer).csrf_token, 'neu');
            assert.equal((await older).csrf_token, 'neu');
            assert.equal(page.label.textContent, 'Angemeldet: Test');
            assert.equal(page.api.token(), 'neu');
            await page.api.ensureAuth();
            assert.equal(page.authCalls(), 2);
            assert.equal(page.timers.size, 0);
        }
    });
}

test('Ohne Agenten-Ablehnung bleiben Texte wie bisher und keine Prüfung wird geplant', async () => {
    const expected = {
        user200: ['Angemeldet: Test', 'none'],
        signedOut200: ['Für Änderungen ist eine gültige Discord-Anmeldung nötig.', 'inline-flex'],
        broken200: ['Die Antwort des Servers war nicht lesbar. Bitte versuche es erneut.', 'inline-flex'],
        plain401: ['Bitte melde dich erneut mit Discord an.', 'inline-flex'],
        plain500: ['Die Anmeldung konnte nicht geprüft werden. Bitte erneut versuchen.', 'inline-flex'],
        plain502: ['Die Anmeldung konnte nicht geprüft werden. Bitte erneut versuchen.', 'inline-flex'],
        network: ['Keine Verbindung zum Server. Bitte versuche es erneut.', 'inline-flex'],
    };
    for (const [name, [text, loginDisplay]] of Object.entries(expected)) {
        const page = createPage();
        page.set('/api/auth/me', answers[name]);
        await page.start();
        assert.equal(page.label.textContent, text, name);
        assert.equal(page.login.style.display, loginDisplay, name);
        assert.equal(page.timers.size, 0, name);
    }
});

test('Ein Anmeldeverlust ohne Agenten-Ablehnung lässt die Kopfzeile stehen', async () => {
    const page = createPage();
    page.set('/api/auth/me', answers.user200);
    await page.start();
    page.set('/api/auth/me', answers.plain401);
    await page.attempt(page.api.ensureAuth(true));
    assert.equal(page.label.textContent, 'Angemeldet: Test');
});

test('Nur die Anmeldeprüfung selbst nennt ihre Adresse', () => {
    const config = fs.readFileSync(path.join(root, 'operating-config.js'), 'utf8');
    assert.equal((dashboard + brain + config).split('/api/auth/me').length - 1, 1);
});
