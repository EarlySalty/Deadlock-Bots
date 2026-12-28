/* Vollständiger Katalog; Anmeldung, Origin und CSRF bleiben im vorhandenen fetchJSON. */
(() => {
    'use strict';
    const definitions = [
        { key: 'discord', title: 'Discord', endpoint: '/api/admin/betriebskonfiguration' },
        { key: 'steam', title: 'Steam', endpoint: '/api/admin/steam-betriebskonfiguration' },
    ];
    const mounted = new Map();
    const equal = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    const choiceLabels = new Map([['fireworks', 'Fireworks'], ['openai', 'OpenAI'], ['none', 'Aus'], ['low', 'Niedrig'], ['medium', 'Mittel'], ['high', 'Hoch'], ['broker', 'Über den Broker'], ['noop', 'Nichts senden'], ['guild', 'Nur dieser Server'], ['global', 'Alle Server'], ['both', 'Beides']]);
    const choiceLabel = value => choiceLabels.get(value) ?? String(value);
    const displayValue = value => value === null ? 'Dienststandard' : value === true ? 'An' : value === false ? 'Aus' : Array.isArray(value) ? (value.join(', ') || 'Leere Liste') : choiceLabel(value);
    function parseValue(field, raw) {
        if (raw === null) {
            if (!field.nullable) throw new Error('Dieses Feld braucht einen Wert.');
            return null;
        }
        if (field.kind === 'boolean') {
            if (raw !== true && raw !== false) throw new Error('Bitte An, Aus oder Dienststandard wählen.');
            return raw;
        }
        if (field.kind === 'integer') {
            const value = String(raw).trim();
            if (!/^(0|-?[1-9][0-9]*)$/.test(value)) throw new Error('Bitte eine ganze Zahl ohne Dezimalstellen eingeben.');
            const number = BigInt(value);
            if ((field.min !== null && number < BigInt(field.min)) || (field.max !== null && number > BigInt(field.max))) {
                throw new Error(`Erlaubt sind ganze Zahlen von ${field.min} bis ${field.max}.`);
            }
            return value; // IDs niemals durch Number() runden.
        }
        if (field.kind === 'number') {
            if (String(raw).trim() === '') throw new Error('Bitte eine Zahl eingeben.');
            const value = Number(raw);
            if (!Number.isFinite(value)) throw new Error('Bitte eine gültige Zahl eingeben.');
            if ((field.min !== null && value < Number(field.min)) || (field.max !== null && value > Number(field.max))) throw new Error(`Erlaubt sind Werte von ${field.min} bis ${field.max}.`);
            return value;
        }
        if (field.kind === 'integer_list' || field.kind === 'string_list') {
            const parts = Array.isArray(raw) ? raw : String(raw).split(field.kind === 'integer_list' ? /[\n,]/ : /\n/).map(value => value.trim()).filter(Boolean);
            if (parts.length > 512 || (field.length !== null && parts.length !== field.length)) {
                throw new Error(field.length !== null ? `Diese Liste braucht genau ${field.length} Einträge.` : 'Höchstens 512 Einträge.');
            }
            return parts.map(value => parseValue({ ...field, kind: field.kind === 'integer_list' ? 'integer' : 'string', nullable: false }, value));
        }
        const value = String(raw);
        if (new TextEncoder().encode(value).length > 2048 || /[\u0000-\u001f\u007f-\u009f]/.test(value)) throw new Error('Der Text ist zu lang oder enthält Steuerzeichen.');
        if (field.kind === 'choice' && !field.choices.includes(value)) throw new Error('Bitte einen angebotenen Wert auswählen.');
        return value;
    }
    // Kleine reine Funktionen sind ohne Browser und ohne API testbar.
    if (typeof module !== 'undefined' && module.exports) module.exports = { parseValue, equal };
    if (typeof document === 'undefined') return;
    function element(tag, text, className) {
        const node = document.createElement(tag);
        if (text !== undefined) node.textContent = text;
        if (className) node.className = className;
        return node;
    }
    function button(text, action) {
        const node = element('button', text); node.type = 'button'; node.addEventListener('click', action); return node;
    }
    function styles() {
        if (document.getElementById('operating-settings-style')) return;
        const node = element('style'); node.id = 'operating-settings-style';
        node.textContent = `
        #operating-config-cards .settings-service {padding:0;border:0;background:none;margin-bottom:2.5rem;}
        .settings-service {min-width:0;}
        .settings-header,.settings-tools,.settings-actions {display:flex;align-items:center;gap:.75rem;flex-wrap:wrap;}
        .settings-header {justify-content:space-between;margin-bottom:.75rem;}
        .settings-count,.settings-hint {color:var(--muted);font-size:.8125rem;}
        .settings-status {display:grid;gap:.25rem;margin:0 0 1rem;color:var(--muted);font-size:.875rem;}
        .settings-error {color:var(--parchment);white-space:pre-wrap;padding:.625rem .75rem;border-radius:var(--radius);border:1px solid var(--crimson);background:var(--crimson-bg);}
        .settings-error:empty {display:none;}
        .settings-tools {margin:1rem 0;}
        .settings-tools label {display:flex;align-items:center;gap:.5rem;min-height:44px;}
        .settings-search {flex:1;min-width:min(100%,240px);}
        .settings-field input:not([type=checkbox]),.settings-field select,.settings-field textarea {box-sizing:border-box;width:100%;}
        .settings-service :disabled {opacity:.55;}
        .settings-service fieldset {border:0;padding:0;margin:0;min-width:0;}
        .settings-group {border-top:1px solid var(--line);}
        .settings-group>summary {margin-bottom:0;padding:.25rem 0;}
        .settings-fields {display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr));gap:1.25rem;padding:.75rem 0 1.5rem;}
        .settings-field {min-width:0;}
        .settings-field.is-changed .settings-label {color:var(--brass-bright);}
        .settings-field.is-changed :is(input,select,textarea) {border-color:var(--brass);}
        .settings-label {display:block;font-weight:600;font-size:.875rem;margin-bottom:.375rem;}
        .settings-field .settings-hint {margin:.375rem 0 0;}
        .settings-override {display:flex;gap:.5rem;align-items:center;min-height:44px;font-size:.875rem;}
        .settings-actions {position:sticky;bottom:0;z-index:2;padding:.75rem 0;background:var(--bg-0);border-top:1px solid var(--line-hover);margin-top:1rem;}
        .settings-actions button[type="submit"] {background:var(--brass);border-color:var(--brass);color:var(--brass-ink);}
        .settings-actions button[type="button"] {border-color:transparent;color:var(--muted);}
        .settings-diff {margin:1rem 0;border-top:1px solid var(--line);}
        .settings-diff li {margin:.625rem 0;overflow-wrap:anywhere;}
        .settings-diff code {font-size:.8125rem;white-space:pre-wrap;color:var(--brass-bright);}
        .settings-empty {padding:1rem 0;color:var(--muted);}
        .settings-field[hidden],.settings-group[hidden] {display:none!important;}
        .settings-unloaded :is(.settings-tools, fieldset, .settings-diff, .settings-hint, [type=submit], .settings-draft) {display:none!important;}
        @media(max-width:720px){.settings-actions{position:static}.settings-tools{align-items:stretch;flex-direction:column}}
        `;
        document.head.append(node);
    }
    function mount(definition) {
        const root = document.getElementById('operating-config-cards');
        const card = element('section', undefined, 'card settings-service settings-unloaded');
        card.dataset.service = definition.key;
        const heading = element('div', undefined, 'settings-header');
        const count = element('span', '', 'settings-count');
        heading.append(element('h2', definition.title), count);
        const status = element('div', undefined, 'settings-status'); status.setAttribute('role', 'status'); status.setAttribute('aria-live', 'polite');
        const error = element('p', undefined, 'settings-error'); error.setAttribute('role', 'alert');
        const form = element('form'); form.noValidate = true;
        const tools = element('div', undefined, 'settings-tools');
        const search = element('input', undefined, 'settings-search'); search.type = 'search'; search.placeholder = 'Einstellung suchen: Modell, Voice, Rolle, Wartezeit …'; search.setAttribute('aria-label', `${definition.title}-Einstellungen durchsuchen`);
        function filterControl(text) { const label = element('label'); const input = element('input'); input.type = 'checkbox'; label.append(input, document.createTextNode(` ${text}`)); tools.append(label); return input; }
        tools.append(search);
        const changedOnly = filterControl('Nur geändert'); const protectedToo = filterControl('Geschützte Infrastruktur anzeigen');
        const fieldset = element('fieldset');
        const empty = element('p', 'Keine passenden Einstellungen.', 'settings-empty'); empty.hidden = true;
        const diff = element('details', undefined, 'settings-diff'); diff.hidden = true;
        const diffTitle = element('summary'); const diffList = element('ul'); diff.append(diffTitle, diffList);
        const actions = element('div', undefined, 'settings-actions');
        const submit = element('button', 'Änderungen speichern'); submit.type = 'submit'; submit.disabled = true;
        const reload = button('Stand neu laden', () => { void load(true); });
        const draftStatus = element('span', 'Keine ungespeicherten Änderungen', 'settings-count settings-draft');
        actions.append(submit, reload, draftStatus);
        form.append(tools, fieldset, empty, diff, element('p', 'Speichern ändert die Betriebsdatei, startet aber keinen Dienst neu. „Dienststandard“ entfernt deinen eigenen Wert. Ob ein Dienst den gespeicherten Stand schon nutzt, steht oben.', 'settings-hint'), actions);
        card.append(heading, status, error, form); root.append(card);
        const state = { loaded: null, entries: new Map(), groups: [], dirty: false, busy: false };
        function read(entry) {
            const { field, control, override } = entry;
            const raw = override && !override.checked ? null : field.kind === 'boolean' ? (field.nullable ? control.value === '' ? null : control.value === 'true' : control.checked) : field.kind === 'choice' && field.nullable && control.value === '' ? null : control.value;
            control.setCustomValidity('');
            try { return parseValue(field, raw); }
            catch (problem) { control.setCustomValidity(problem.message); throw problem; }
        }
        function set(entry, value) {
            const { field, control, override } = entry;
            if (override) { override.checked = value !== null; control.disabled = value === null; }
            if (field.kind === 'boolean' && !field.nullable) control.checked = value === true;
            else control.value = value === null ? '' : Array.isArray(value) ? value.join('\n') : String(value);
        }
        function filter() {
            const query = search.value.trim().toLocaleLowerCase('de'); let visible = 0;
            for (const group of state.groups) {
                let groupVisible = 0;
                for (const entry of group.entries) {
                    const matches = (!query || entry.search.includes(query)) && (!changedOnly.checked || entry.changed) && (entry.field.writable || protectedToo.checked);
                    entry.wrapper.hidden = !matches;
                    if (matches) groupVisible++;
                }
                group.node.hidden = groupVisible === 0;
                if (query || changedOnly.checked) group.node.open = groupVisible > 0;
                visible += groupVisible;
            }
            empty.hidden = visible !== 0 || !state.loaded;
        }
        function draft() {
            let changed = 0; diffList.replaceChildren();
            for (const entry of state.entries.values()) {
                let value; let invalid = false;
                try { value = read(entry); } catch (_) { invalid = true; }
                entry.changed = invalid || !equal(value, state.loaded.catalog.values[entry.field.path]);
                entry.wrapper.classList.toggle('is-changed', entry.changed);
                if (!entry.changed) continue;
                changed++;
                const item = element('li');
                item.append(element('strong', `${entry.field.group}: ${entry.field.label}`), element('br'), element('code', `${displayValue(state.loaded.catalog.values[entry.field.path])} → ${invalid ? 'Eingabe noch ungültig' : displayValue(value)}`));
                diffList.append(item);
            }
            state.dirty = changed > 0; diff.hidden = !state.dirty;
            diffTitle.textContent = `${changed} Änderung${changed === 1 ? '' : 'en'} vor dem Speichern prüfen`;
            draftStatus.textContent = changed ? `${changed} ungespeicherte Änderung${changed === 1 ? '' : 'en'}` : 'Keine ungespeicherten Änderungen';
            submit.disabled = state.busy || !state.dirty;
            reload.textContent = state.dirty ? 'Entwurf verwerfen und neu laden' : 'Stand neu laden'; filter();
        }
        function busy(value) { state.busy = value; fieldset.disabled = value; reload.disabled = value; submit.disabled = value || !state.dirty; }
        function render(data) {
            if (!data.catalog || data.catalog.version !== 1 || !Array.isArray(data.catalog.fields) || !data.catalog.values || !/^[a-f0-9]{64}$/i.test(data.revision)) {
                throw new Error('Dieser Dienst liefert seine Einstellungen noch nicht vollständig und muss aktualisiert werden. Dein Entwurf bleibt erhalten.');
            }
            const reportedServices = definition.key === 'discord' ? data.services : data.active;
            if (!Array.isArray(reportedServices) || data.catalog.fields.some(field => field.writable && !Object.hasOwn(data.catalog.values, field.path))) {
                throw new Error('Die Dienstantwort ist unvollständig. Dein vorhandener Entwurf bleibt erhalten.');
            }
            const services = reportedServices.map(item => {
                if (definition.key === 'discord') {
                    if (typeof item.name !== 'string' || ![true, false, null].includes(item.restart_required)) throw new Error('Ungültiger Dienststatus. Dein vorhandener Entwurf bleibt erhalten.');
                    return item;
                }
                if (typeof item.service !== 'string' || !['unknown', 'restart_required', 'current'].includes(item.state)) throw new Error('Ungültiger Dienststatus. Dein vorhandener Entwurf bleibt erhalten.');
                return { name: item.service === 'steam-bot' ? 'Steam-Bot' : item.service.replace('steam-core-', 'Steam-Konto '), restart_required: item.state === 'unknown' ? null : item.state === 'restart_required' };
            });
            state.loaded = data; state.entries = new Map(); state.groups = []; fieldset.replaceChildren(); card.classList.remove('settings-unloaded');
            const editable = data.catalog.fields.filter(field => field.writable).length;
            count.textContent = `${editable} änderbar · ${data.catalog.fields.length - editable} geschützt`;
            status.replaceChildren(...services.map(item => element('span', `${item.name}: ${item.restart_required === null ? 'Laufender Stand unbekannt' : item.restart_required ? 'Gespeichert, Neustart noch ausstehend' : 'Gespeicherter Stand ist aktiv'}`)));
            if (definition.key === 'discord') {
                const selection = data.llm_selection;
                const selected = selection?.model;
                fieldset.append(element('p', selected
                    ? `Automatisch: neuestes DeepSeek Flash. Aktiv: ${selected}.`
                    : 'Die automatische Modellauswahl ist gerade nicht verfügbar. KI-Anfragen sind so lange angehalten.', 'settings-hint'));
            }
            const byGroup = new Map();
            for (const field of data.catalog.fields) { if (!byGroup.has(field.group)) byGroup.set(field.group, []); byGroup.get(field.group).push(field); }
            const groupOrder = name => name === 'KI · Standard' ? 0 : name.startsWith('KI') ? 1 : 2;
            const ordered = [...byGroup].sort(([a], [b]) => groupOrder(a) - groupOrder(b) || a.localeCompare(b, 'de'));
            for (const [name, fields] of ordered) {
                const group = element('details', undefined, 'settings-group'); group.open = name === 'KI · Standard';
                group.append(element('summary', `${name} · ${fields.length}`));
                const grid = element('div', undefined, 'settings-fields'); group.append(grid); fieldset.append(group);
                const groupState = { node: group, entries: [] }; state.groups.push(groupState);
                for (const field of fields) {
                    const wrapper = element('div', undefined, 'settings-field');
                    const id = `setting-${definition.key}-${field.path.replaceAll('.', '-')}`;
                    const caption = element('label', field.label, 'settings-label'); caption.htmlFor = id; wrapper.append(caption);
                    const entry = { field, wrapper, changed: false, search: `${name} ${field.label} ${field.path} ${field.help}`.toLocaleLowerCase('de') };
                    groupState.entries.push(entry); grid.append(wrapper);
                    if (!field.writable) {
                        caption.removeAttribute('for'); wrapper.append(element('p', field.help, 'settings-hint')); continue;
                    }
                    let control; let override = null;
                    if (field.kind === 'choice' || (field.kind === 'boolean' && field.nullable)) {
                        control = element('select');
                        const options = field.kind === 'boolean' ? [['true', 'An'], ['false', 'Aus']] : field.choices.map(value => [value, choiceLabel(value)]);
                        if (field.nullable) options.unshift(['', 'Dienststandard']);
                        for (const [value, text] of options) { const option = element('option', text); option.value = value; control.append(option); }
                    } else if (field.kind.endsWith('_list')) { control = element('textarea'); control.rows = 3; control.placeholder = 'Ein Eintrag pro Zeile'; }
                    else { control = element('input'); control.type = field.kind === 'boolean' ? 'checkbox' : field.kind === 'number' ? 'number' : 'text'; if (field.kind === 'number') control.step = 'any'; if (field.kind === 'integer') control.inputMode = 'numeric'; }
                    control.id = id; control.name = field.path;
                    if (field.nullable && field.kind !== 'boolean' && field.kind !== 'choice') {
                        const label = element('label', undefined, 'settings-override'); override = element('input'); override.type = 'checkbox'; override.setAttribute('aria-label', `${field.label}: eigenen Wert verwenden`); label.append(override, document.createTextNode('Eigenen Wert verwenden')); wrapper.append(label);
                        override.addEventListener('change', () => { control.disabled = !override.checked; draft(); });
                    }
                    entry.control = control; entry.override = override;
                    const hint = element('p', field.help, 'settings-hint'); hint.id = `${id}-help`; control.setAttribute('aria-describedby', hint.id);
                    wrapper.append(control, hint);
                    set(entry, data.catalog.values[field.path] ?? null);
                    control.addEventListener('input', draft); control.addEventListener('change', draft); state.entries.set(field.path, entry);
                }
            }
            draft();
        }
        function discard() {
            state.loaded = null; state.entries = new Map(); state.groups = []; state.dirty = false; card.classList.add('settings-unloaded');
            fieldset.replaceChildren(); status.replaceChildren(); diffList.replaceChildren(); diffTitle.textContent = ''; diff.hidden = true;
            draftStatus.textContent = 'Keine ungespeicherten Änderungen'; reload.textContent = 'Stand neu laden'; submit.disabled = true;
        }
        async function load(confirmDiscard, keepDraft = false) {
            if (state.busy || (confirmDiscard && state.dirty && !window.confirm('Ungespeicherte Änderungen wirklich verwerfen und den aktuellen Stand laden?'))) return;
            busy(true); if (state.loaded) error.textContent = ''; empty.hidden = true;
            try {
                const data = await fetchJSON(definition.endpoint, { cache: 'no-store' });
                if (!(keepDraft && state.dirty)) render(data);
                error.textContent = '';
            }
            catch (problem) {
                const code = problem.agentStatus || problem.status;
                const temporary = !code || code >= 500 || code === 408 || code === 429;
                const reason = problem.message || 'Einstellungen konnten nicht geladen werden.';
                if (!temporary && !state.dirty) discard();
                error.textContent = state.loaded ? `Aktualisieren fehlgeschlagen. Du siehst den zuletzt geladenen Stand. ${reason}` : reason;
                if (!state.loaded) count.textContent = 'Nicht geladen';
                window.handleLoadError?.(definition.endpoint, problem, () => load(false, true));
            }
            finally { busy(false); }
        }
        search.addEventListener('input', filter); changedOnly.addEventListener('change', filter); protectedToo.addEventListener('change', filter);
        form.addEventListener('submit', async event => {
            event.preventDefault(); if (!state.loaded || !state.dirty || state.busy) return;
            const changes = Object.create(null);
            try {
                for (const [path, entry] of state.entries) { const value = read(entry); if (!equal(value, state.loaded.catalog.values[path])) changes[path] = value; }
            } catch (problem) {
                error.textContent = problem.message; for (const entry of state.entries.values()) if (!entry.control.checkValidity()) { entry.wrapper.closest('details').open = true; entry.wrapper.hidden = false; entry.wrapper.closest('details').hidden = false; entry.control.reportValidity(); break; } return;
            }
            if (!Object.keys(changes).length) return;
            busy(true); error.textContent = '';
            try {
                const data = await fetchJSON(definition.endpoint, { method: 'PATCH', body: JSON.stringify({ revision: state.loaded.revision, changes }) });
                render(data); status.prepend(element('span', 'Änderungen gespeichert. Kein Dienst wurde automatisch neu gestartet.'));
            } catch (problem) { error.textContent = `${problem.message || 'Speichern fehlgeschlagen.'} Dein Entwurf bleibt erhalten.`; }
            finally { busy(false); }
        });
        let opening = null;
        function open() {
            if (state.loaded) return null;
            opening ||= load(false).finally(() => { opening = null; });
            return opening;
        }
        return { open, dirty: () => state.dirty };
    }
    window.loadOperatingConfig = () => {
        if (!document.getElementById('operating-config-cards')) return; styles();
        for (const definition of definitions) if (!mounted.has(definition.key)) mounted.set(definition.key, mount(definition));
        const views = [...mounted.values()];
        return Promise.allSettled(views.map(view => view.open()));
    };
    window.addEventListener('beforeunload', event => { if ([...mounted.values()].some(view => view.dirty())) { event.preventDefault(); event.returnValue = ''; } });
})();
