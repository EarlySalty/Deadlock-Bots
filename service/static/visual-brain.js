(function () {
    'use strict';
    const byId = id => document.getElementById(id);
    const ui = {
        search: byId('brain-map-search'), filter: byId('brain-map-filter'),
        results: byId('brain-map-results'), count: byId('brain-map-count'),
        status: byId('brain-map-status'), error: byId('brain-map-error'),
        layout: byId('brain-map-layout'), summary: byId('brain-map-summary'),
        title: byId('brain-map-title'), meta: byId('brain-map-meta'),
        source: byId('brain-map-source'), evidence: byId('brain-map-evidence'),
        links: byId('brain-map-links'), canvas: byId('brain-map-canvas'),
        scope: byId('brain-map-scope'), more: byId('brain-map-more'),
        knowledgeMode: byId('brain-map-mode-knowledge'), systemMode: byId('brain-map-mode-system'),
        detailClose: byId('brain-map-detail-close'), semanticSearch: byId('brain-map-semantic-search'),
        retrievalResults: byId('brain-map-retrieval-results'),
    };
    const relationLabels = {documents: 'belegt', shared_evidence: 'gemeinsamer Beleg', calls: 'ruft auf', contains: 'enthält', defines: 'definiert', imports: 'importiert', imports_from: 'importiert aus', uses: 'nutzt', references: 'verweist auf', depends_on: 'hängt ab von', rationale_for: 'begründet', method: 'Methode'};
    const dateFormat = new Intl.DateTimeFormat('de-DE', {day: 'numeric', month: 'numeric', year: 'numeric', hour: '2-digit', minute: '2-digit'});
    const formatDate = value => dateFormat.format(new Date(value));
    const displayStand = value => /^\d{4}-\d{2}-\d{2}$/.test(value) ? value.split('-').reverse().map(Number).join('.') : /^\d{4}-\d{2}-\d{2}T/.test(value) ? formatDate(value) : value;
    let graph = null;
    let nodes = new Map();
    let neighbors = new Map();
    let network = null;
    let drawPending = false;
    let selected = null;
    let pageSize = 60;
    let loading = false;
    let libraryPromise = null;
    let statusGeneration = 0;
    let retrievalGeneration = 0;
    let mapMode = 'knowledge';
    let view = {type: 'overview'};
    let topics = new Map();
    const topicNames = {'discord-server': 'Discord & Concierge', 'deadlock-helden': 'Deadlock · Helden', 'twitch-bot': 'Twitch', wissensbasis: 'Wissensbasis', dokus: 'Interne Dokumentation', 'patchnotes-bot': 'Patchnotes', 'steam-bot': 'Steam', 'index.html': 'Überblick', turniere: 'Turniere', website: 'Website', quellen: 'Quellen', 'deadlock-patches': 'Deadlock · Patches', internal: 'Intern · Allgemein', 'internal/betrieb': 'Intern · Betrieb', 'internal/deadlock-bots': 'Intern · Discord-Bot', 'internal/deadlock-brain': 'Intern · Deadlock Brain', 'internal/deadlock-steam-bot': 'Intern · Steam-Bot', 'internal/deadlock-turniere': 'Intern · Turniere', 'internal/deadlock-twitch-bot': 'Intern · Twitch-Bot', 'internal/patchnotes-bot': 'Intern · Patchnotes', 'internal/website': 'Intern · Website'};

    function topicKey(node) {
        return node.kind === 'document' ? 'docs:' + (node.group || 'Dokumente') : 'code:' + (node.source_file.match(/rust\/(?:crates|bin)\/([^/]+)/)?.[1] || node.source_file.split('/')[0] || 'Weitere Quellen');
    }

    function topicName(key) {
        const value = key.slice(key.indexOf(':') + 1);
        return key.startsWith('docs:') ? (topicNames[value] || value.replace(/^internal\//, 'Intern · ')) : value.split('/').slice(-2).join('/');
    }

    function counted(count, one, many) {
        return count + ' ' + (count === 1 ? one : many);
    }

    function groupName(node) {
        return node.group && node.kind === 'document' ? topicName('docs:' + node.group) : node.group;
    }

    function defaultFilter() {
        return mapMode === 'knowledge' ? 'documents' : 'all';
    }

    function isKnowledgeNode(node) {
        return node?.layer ? node.layer === 'knowledge' : node?.kind === 'document';
    }

    function knowledgeNeighborhood(id) {
        const ids = new Set([id]);
        const evidenceTargets = new Set(
            (neighbors.get(id) || [])
                .filter(link => link.relation === 'documents' && link.source === id)
                .map(link => link.target)
        );
        if (!evidenceTargets.size) return ids;
        for (const link of graph.links) {
            if (link.relation !== 'documents' || !evidenceTargets.has(link.target)) continue;
            const source = nodes.get(link.source);
            if (isKnowledgeNode(source)) ids.add(link.source);
        }
        return ids;
    }

    function sharedKnowledgeEdges(ids, limit = 160) {
        const evidence = new Map();
        for (const link of graph.links) {
            if (link.relation !== 'documents' || !ids.has(link.source)) continue;
            const source = nodes.get(link.source);
            if (!isKnowledgeNode(source)) continue;
            if (!evidence.has(link.target)) evidence.set(link.target, []);
            evidence.get(link.target).push(link.source);
        }
        const pairs = new Map();
        for (const docs of evidence.values()) {
            const unique = [...new Set(docs)].sort();
            for (let left = 0; left < unique.length; left++) {
                for (let right = left + 1; right < unique.length; right++) {
                    const key = unique[left] + '\u0000' + unique[right];
                    pairs.set(key, (pairs.get(key) || 0) + 1);
                    if (pairs.size >= limit) break;
                }
                if (pairs.size >= limit) break;
            }
            if (pairs.size >= limit) break;
        }
        return [...pairs].map(([key, count]) => {
            const [source, target] = key.split('\u0000');
            return {source, target, relation: 'shared_evidence', confidence: 'INFERRED', count};
        });
    }

    function wrap(value, width = 28) {
        return String(value).match(new RegExp('.{1,' + width + '}(?:\\s|$)|.{1,' + width + '}', 'g'))?.map(line => line.trim()).join('\n') || value;
    }

    function openTopic(key) {
        view = {type: 'topic', key};
        pageSize = 60;
        showResults();
        renderMap();
        ui.status.textContent = topicName(key) + ' geöffnet. Wähle einen Eintrag, um die Zusammenhänge zu erkunden.';
    }

    function overview() {
        selected = null;
        view = {type: 'overview'};
        ui.search.value = '';
        ui.filter.value = defaultFilter();
        showResults();
        renderMap();
    }

    function setMapMode(mode) {
        if (mode !== 'knowledge' && mode !== 'system') return;
        mapMode = mode;
        selected = null;
        view = {type: 'overview'};
        ui.search.value = '';
        ui.filter.value = defaultFilter();
        const codeOption = ui.filter.querySelector('option[value="code"]');
        const allOption = ui.filter.querySelector('option[value="all"]');
        if (codeOption) codeOption.disabled = mode === 'knowledge';
        if (allOption) allOption.textContent = mode === 'knowledge' ? 'Gesamtes Wissen' : 'Alle Bereiche';
        ui.knowledgeMode.setAttribute('aria-pressed', String(mode === 'knowledge'));
        ui.systemMode.setAttribute('aria-pressed', String(mode === 'system'));
        showResults();
        renderMap();
        ui.status.textContent = mode === 'knowledge'
            ? 'Wissensansicht aktiv. Technische Belege bleiben ausgeblendet, bis du zur Technikansicht wechselst.'
            : 'Technikansicht aktiv. Dokumente, Code und belegte Beziehungen werden gemeinsam dargestellt.';
    }

    async function readAgentError(response, key = null, retryTask = null) {
        if (typeof window.readAgentRejection === 'function') {
            const rejection = await window.readAgentRejection(response);
            if (rejection && typeof window.notifyAgentRejection === 'function') {
                window.notifyAgentRejection(rejection, key, retryTask);
            }
            return rejection;
        }
        if (response.ok) return null;
        const readable = typeof response.clone === 'function' ? response.clone() : response;
        const body = await readable.json().catch(() => null);
        if (!body || !String(body.error || '').startsWith('agent_')) return null;
        const message = String(body.message || body.detail || '').trim();
        if (!message) return null;
        const error = new Error(message);
        error.isAgentRejection = true;
        error.agentError = String(body.error);
        error.agentStatus = response.status;
        return error;
    }

    function loadLibrary() {
        if (window.vis?.Network) return Promise.resolve();
        if (libraryPromise) return libraryPromise;
        libraryPromise = new Promise((resolve, reject) => {
            const script = document.createElement('script');
            const timer = setTimeout(() => { script.remove(); reject(new Error('Die Graphanzeige lädt zu lange. Bitte erneut versuchen.')); }, PART_LIMIT_MS);
            script.src = '/api/brain/graph-library.js';
            script.onload = () => { clearTimeout(timer); window.vis?.Network ? resolve() : reject(new Error('Die Graphanzeige ist nicht verfügbar.')); };
            script.onerror = async () => {
                clearTimeout(timer);
                script.remove();
                try {
                    const probe = await fetch('/api/brain/graph-library.js', {credentials: 'same-origin', signal: window.readSignal()});
                    const rejection = await readAgentError(probe, '/api/brain/graph-library.js', () => load(true));
                    if (rejection) {
                        reject(rejection);
                        return;
                    }
                    if (!probe.ok) window.settleAgentRejection?.('/api/brain/graph-library.js', probe.status);
                } catch (_) {}
                reject(new Error('Die Graphanzeige ist nicht verfügbar. Bitte erneut anmelden oder später versuchen.'));
            };
            document.head.append(script);
        }).catch(error => { libraryPromise = null; throw error; });
        return libraryPromise;
    }

    function matches(node) {
        const query = ui.search.value.trim().toLocaleLowerCase('de');
        const text = [node.label, node.source_file, node.source_location, node.group, groupName(node)].join(' ').toLocaleLowerCase('de');
        if (mapMode === 'knowledge' && !isKnowledgeNode(node)) return false;
        if (query && !text.includes(query)) return false;
        if (view.type === 'topic' && topicKey(node) !== view.key) return false;
        if (view.type === 'node') {
            const visible = mapMode === 'knowledge'
                ? knowledgeNeighborhood(selected)
                : new Set([selected, ...(neighbors.get(selected) || []).flatMap(edge => [edge.source, edge.target])]);
            if (!visible.has(node.id)) return false;
        }
        if (ui.filter.value === 'documents') return isKnowledgeNode(node);
        if (ui.filter.value === 'code') return node.kind === 'code';
        if (ui.filter.value === 'discord') return /discord|concierge|onboarding|pate|dl-community/.test(text);
        return true;
    }

    function showResults() {
        if (!graph) return;
        const matchesList = graph.nodes.filter(matches).sort((a, b) => (a.kind === 'document' ? 0 : 1) - (b.kind === 'document' ? 0 : 1) || a.label.localeCompare(b.label, 'de'));
        ui.count.textContent = matchesList.length + ' Treffer';
        ui.results.replaceChildren();
        for (const node of matchesList.slice(0, pageSize)) {
            const button = document.createElement('button');
            button.type = 'button';
            button.dataset.nodeId = node.id;
            button.setAttribute('aria-pressed', String(node.id === selected));
            const name = document.createElement('span');
            name.textContent = node.label || node.id;
            const hint = document.createElement('small');
            hint.textContent = node.kind === 'document' ? (node.source_file.startsWith('public/') ? 'Öffentliche Quelle · ' : 'Interne Dokumentation · ') + (groupName(node) || 'Dokument') : 'Code · ' + node.source_file;
            button.append(name, hint);
            button.addEventListener('click', () => { view = {type: 'node'}; ui.search.value = ''; ui.filter.value = defaultFilter(); select(node.id); showResults(); });
            ui.results.append(button);
        }
        if (!matchesList.length) ui.results.textContent = 'Keine Treffer. Versuche einen anderen Begriff oder Bereich.';
        ui.more.hidden = matchesList.length <= pageSize;
        ui.more.textContent = 'Weitere Treffer (' + Math.max(0, matchesList.length - pageSize) + ')';
    }

    async function semanticSearch() {
        const question = ui.search.value.trim();
        if (!question) {
            ui.search.focus();
            ui.status.textContent = 'Gib zuerst eine Suchfrage ein.';
            return;
        }
        const generation = ++retrievalGeneration;
        ui.semanticSearch.disabled = true;
        ui.retrievalResults.hidden = false;
        ui.retrievalResults.replaceChildren();
        const loading = document.createElement('p');
        loading.textContent = 'Das Wissen wird durchsucht …';
        ui.retrievalResults.append(loading);
        ui.layout.classList.add('brain-results-open');
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 6000);
        try {
            const response = await fetch('/api/brain/retrieve', {
                method: 'POST',
                credentials: 'same-origin',
                headers: {'content-type': 'application/json'},
                body: JSON.stringify({question}),
                signal: controller.signal
            });
            if (!response.ok) {
                const rejection = await readAgentError(response, 'POST /api/brain/retrieve');
                if (rejection) throw rejection;
                window.settleAgentRejection?.('POST /api/brain/retrieve', response.status);
                const reason = [400, 409, 413, 422].includes(response.status) ? await window.rejectionReason?.(response) : '';
                throw Object.assign(new Error(reason || 'Die Wissenssuche ist gerade nicht verfügbar. Bitte später erneut versuchen.'), {rejected: Boolean(reason)});
            }
            const data = await response.json();
            window.clearAgentRejection?.('POST /api/brain/retrieve');
            if (generation !== retrievalGeneration) return;
            if (!Array.isArray(data.evidence) || !['ready', 'no_evidence'].includes(data.status)) {
                throw new Error('Die Wissenssuche hat eine ungültige Antwort geliefert.');
            }
            ui.retrievalResults.replaceChildren();
            if (data.status === 'no_evidence' || !data.evidence.length) {
                const empty = document.createElement('p');
                empty.textContent = 'Nicht gefunden. Im freigegebenen Wissensstand gibt es keinen belegten Treffer.';
                ui.retrievalResults.append(empty);
                ui.status.textContent = 'Kein belegter Treffer.';
                return;
            }
            for (const item of data.evidence) {
                if (!item?.source?.title || !item?.source?.path || typeof item.text !== 'string') continue;
                const article = document.createElement('article');
                article.className = 'brain-retrieval-result';
                const title = document.createElement('strong');
                title.textContent = item.source.title;
                const meta = document.createElement('small');
                meta.textContent = item.observed_at ? 'Stand ' + displayStand(item.observed_at) : '';
                const body = document.createElement('p');
                body.textContent = item.text;
                article.append(title, meta, body);
                ui.retrievalResults.append(article);
            }
            ui.status.textContent = data.evidence.length + ' belegte Textstelle' + (data.evidence.length === 1 ? '' : 'n') + ' gefunden.';
        } catch (error) {
            if (generation !== retrievalGeneration) return;
            ui.retrievalResults.replaceChildren();
            const failed = document.createElement('p');
            failed.textContent = error.name === 'AbortError'
                ? 'Die Wissenssuche hat zu lange gedauert. Bitte erneut versuchen.'
                : failureText(error);
            ui.retrievalResults.append(failed);
            ui.status.textContent = error && error.isAgentRejection ? error.message : error && error.rejected ? 'Suche abgelehnt.' : 'Wissenssuche nicht verfügbar.';
        } finally {
            clearTimeout(timer);
            if (generation === retrievalGeneration) ui.semanticSearch.disabled = false;
        }
    }

    function draw() { renderMap(); }

    function freeMapArea() {
        const canvas = ui.canvas.getBoundingClientRect();
        const gap = 14;
        const covering = selector => [...ui.layout.querySelectorAll(selector)]
            .map(element => element.getBoundingClientRect())
            .filter(rect => rect.width && rect.height);
        const full = {left: gap, right: canvas.width - gap, top: gap, bottom: canvas.height - gap};
        const left = Math.max(full.left, ...covering('.brain-map-results-panel').map(rect => rect.right - canvas.left + gap));
        const right = Math.min(full.right, ...covering('.brain-map-detail').map(rect => rect.left - canvas.left - gap));
        const top = Math.max(full.top, ...covering('.brain-map-toolbar').map(rect => rect.bottom - canvas.top + gap));
        const bottom = Math.min(full.bottom, ...covering('.brain-map-scope, .brain-map-topic-picker').map(rect => rect.top - canvas.top - gap));
        return {
            ...(right - left >= 200 ? {left, right} : {left: full.left, right: full.right}),
            ...(bottom - top >= 160 ? {top, bottom} : {top: full.top, bottom: full.bottom})
        };
    }

    function mapBounds() {
        network.redraw();
        const boxes = network.body.data.nodes.getIds().map(id => network.getBoundingBox(id)).filter(Boolean);
        return boxes.length ? {
            left: Math.min(...boxes.map(box => box.left)),
            right: Math.max(...boxes.map(box => box.right)),
            top: Math.min(...boxes.map(box => box.top)),
            bottom: Math.max(...boxes.map(box => box.bottom))
        } : null;
    }

    function placeMap(point, pixel, scale, animation = false) {
        network.moveTo({
            position: {
                x: point.x - (pixel.x - ui.canvas.clientWidth / 2) / scale,
                y: point.y - (pixel.y - ui.canvas.clientHeight / 2) / scale
            },
            scale,
            animation
        });
    }

    function areaCenter(area) {
        return {x: (area.left + area.right) / 2, y: (area.top + area.bottom) / 2};
    }

    function fitMap(animation = false) {
        const bounds = network && mapBounds();
        if (!bounds) return;
        const area = freeMapArea();
        const scale = Math.min(1,
            (area.right - area.left) / Math.max(1, bounds.right - bounds.left),
            (area.bottom - area.top) / Math.max(1, bounds.bottom - bounds.top));
        placeMap(areaCenter(bounds), areaCenter(area), scale, animation);
    }

    function showMapStart() {
        const bounds = mapBounds();
        if (!bounds) return;
        const area = freeMapArea();
        const width = ui.canvas.clientWidth;
        const scale = width < 600
            ? Math.max(.7, Math.min(1, width / 280))
            : Math.min(.85, (area.right - area.left) / Math.max(1, bounds.right - bounds.left));
        placeMap({x: areaCenter(bounds).x, y: bounds.top}, {x: areaCenter(area).x, y: area.top}, scale);
    }

    function zoomMap(factor) {
        if (!network) return;
        const pixel = areaCenter(freeMapArea());
        const scale = network.getScale();
        const position = network.getViewPosition();
        placeMap({
            x: position.x + (pixel.x - ui.canvas.clientWidth / 2) / scale,
            y: position.y + (pixel.y - ui.canvas.clientHeight / 2) / scale
        }, pixel, scale * factor);
    }

    function renderMap() {
        if (!graph || !window.vis?.Network) return;
        drawPending = !document.querySelector('.tab-panel[data-tab="brain"].active');
        if (drawPending) return;
        let entries = [];
        let edges = [];
        const sourceGroups = new Map();
        const expectedFilter = defaultFilter();
        const searching = Boolean(ui.search.value.trim()) || ui.filter.value !== expectedFilter;
        const overviewMode = view.type === 'overview' && !searching;
        const knowledgeMode = mapMode === 'knowledge';
        byId('brain-map-fit').textContent = window.innerWidth <= 720 ? 'Lesbar' : 'Einpassen';
        ui.layout.classList.toggle('brain-overview', view.type !== 'node' || searching);
        ui.layout.classList.toggle('brain-results-open', searching || view.type === 'topic');
        byId('brain-map-detail').hidden = view.type !== 'node' || searching;

        if (overviewMode) {
            const visibleTopics = [...topics].filter(([key]) => !knowledgeMode || key.startsWith('docs:'));
            entries = visibleTopics.map(([id, members]) => ({
                id,
                label: topicName(id),
                kind: id.startsWith('docs:') ? 'document' : 'code',
                member_count: members.length,
                subtitle: id.startsWith('docs:')
                    ? counted(members.length, 'Dokument', 'Dokumente')
                    : counted(members.length, 'technischer Knoten', 'technische Knoten')
            }));
            if (!knowledgeMode) {
                const aggregate = new Map();
                for (const edge of graph.links) {
                    const source = nodes.get(edge.source), target = nodes.get(edge.target);
                    if (!source || !target) continue;
                    const from = topicKey(source), to = topicKey(target);
                    if (from === to) continue;
                    const key = JSON.stringify([from, to]);
                    const current = aggregate.get(key) || {from, to, count: 0};
                    current.count++;
                    aggregate.set(key, current);
                }
                edges = [...aggregate.values()].map(edge => ({
                    ...edge,
                    label: String(edge.count),
                    width: Math.min(4, 1 + Math.log2(edge.count + 1))
                }));
            }
            byId('brain-map-view-title').textContent = knowledgeMode ? 'Wissenslandschaft' : 'Technik & Belege';
            ui.status.textContent = knowledgeMode
                ? 'Wähle ein Wissensgebiet oder suche direkt nach einem Thema.'
                : 'Wähle einen Bereich, um technische Belege und Abhängigkeiten zu erkunden.';
            ui.scope.textContent = knowledgeMode
                ? 'Die Dokumente sind nach Thema gebündelt. Code erscheint nur in der Technikansicht.'
                : 'Die Technikansicht zeigt Dokumente, Codebereiche und die vorhandenen Belegbeziehungen.';
        } else {
            let ids;
            if (view.type === 'node' && !searching) {
                if (knowledgeMode) {
                    ids = knowledgeNeighborhood(selected);
                } else {
                    const incident = neighbors.get(selected) || [];
                    ids = new Set([selected, ...incident.flatMap(edge => [edge.source, edge.target])]);
                }
                byId('brain-map-view-title').textContent = 'Verbindungen · ' + (nodes.get(selected)?.label || 'Auswahl');
            } else {
                ids = new Set(graph.nodes.filter(matches).map(node => node.id));
                byId('brain-map-view-title').textContent = searching ? 'Suchergebnisse' : topicName(view.key);
            }
            entries = [...ids]
                .map(id => nodes.get(id))
                .filter(Boolean)
                .map(node => ({
                    ...node,
                    subtitle: isKnowledgeNode(node)
                        ? (node.visibility === 'public' || node.source_file.startsWith('public/')
                            ? 'Öffentliche Wissensquelle'
                            : 'Interne Dokumentation')
                        : node.source_file.split('/').pop() + (node.source_location ? ':' + node.source_location : '')
                }));
            if (knowledgeMode) {
                edges = sharedKnowledgeEdges(ids).map(edge => ({
                    from: edge.source,
                    to: edge.target,
                    label: edge.count > 1 ? 'gemeinsame Belege · ' + edge.count : 'gemeinsamer Beleg',
                    dashes: true,
                    relation: edge.relation,
                    color: '#7d776d'
                }));
                ui.scope.textContent = counted(entries.length, 'Dokument', 'Dokumente') + ' · ' + counted(edges.length, 'Verbindung', 'Verbindungen') + '. Eine gestrichelte Linie heißt: Beide Dokumente stützen sich auf denselben Code.';
            } else {
                edges = graph.links
                    .filter(edge => ids.has(edge.source) && ids.has(edge.target))
                    .map(edge => ({
                        from: edge.source,
                        to: edge.target,
                        label: relationLabels[edge.relation] || window.unknownLabel('Andere Verbindung', edge.relation),
                        dashes: edge.confidence === 'INFERRED',
                        relation: edge.relation,
                        color: edge.relation === 'documents' ? '#cfa85c' : '#6c675e'
                    }));
                ui.scope.textContent = counted(entries.length, 'Eintrag', 'Einträge') + ' · ' + counted(edges.length, 'Verbindung', 'Verbindungen') + '. Gestrichelte Linien sind abgeleitet.';
            }
        }

        if (!knowledgeMode && view.type === 'node' && !searching) {
            const originals = entries;
            const mapped = new Map();
            const expanded = new Set(view.expanded || []);
            const individual = [];
            for (const entry of originals) {
                if (entry.id === selected || expanded.has(entry.source_file)) {
                    mapped.set(entry.id, entry.id);
                    individual.push(entry);
                    continue;
                }
                const key = '@source:' + entry.source_file;
                mapped.set(entry.id, key);
                if (!sourceGroups.has(key)) {
                    sourceGroups.set(key, {
                        id: key,
                        label: entry.source_file.split('/').pop() || entry.source_file,
                        source_file: entry.source_file,
                        kind: entry.kind,
                        members: [],
                        internal: 0
                    });
                }
                sourceGroups.get(key).members.push(entry.id);
            }
            const groupedEdges = new Map();
            for (const edge of edges) {
                const from = mapped.get(edge.from), to = mapped.get(edge.to);
                if (from === to && sourceGroups.has(from)) {
                    sourceGroups.get(from).internal++;
                    continue;
                }
                const key = JSON.stringify([from, to, edge.label, Boolean(edge.dashes)]);
                const existing = groupedEdges.get(key) || {...edge, from, to, count: 0};
                existing.count++;
                groupedEdges.set(key, existing);
            }
            edges = [...groupedEdges.values()].map(edge => ({
                ...edge,
                label: edge.label + (edge.count > 1 ? ' · ' + edge.count : '')
            }));
            entries = [
                ...individual,
                ...[...sourceGroups.values()].map(group => ({
                    ...group,
                    member_count: group.members.length,
                    subtitle: counted(group.members.length, 'Knoten', 'Knoten') + ' · ' + counted(group.internal, 'interne Beziehung', 'interne Beziehungen')
                }))
            ];
            ui.scope.textContent = counted(originals.length, 'Eintrag', 'Einträge') + ' in der Umgebung. Einträge aus derselben Datei sind gebündelt und lassen sich aufklappen.';
        }

        entries.sort((a, b) =>
            (view.type === 'node' && !searching ? Number(b.id === selected) - Number(a.id === selected) : 0)
            || (isKnowledgeNode(a) ? 0 : 1) - (isKnowledgeNode(b) ? 0 : 1)
            || a.label.localeCompare(b.label, 'de')
        );

        const columns = ui.canvas.clientWidth < 600 ? 1 : overviewMode ? 4 : 3;
        const compactFocus = view.type === 'node' && !searching && entries.length <= 6;
        const usePhysics = entries.length > 1 && entries.length <= 240
            && (overviewMode || knowledgeMode || view.type === 'topic');
        function position(entry, index) {
            if (compactFocus && columns > 1) {
                if (entry.id === selected) return {x: 0, y: 0};
                return {x: ((index - 1) % columns - 1) * 300, y: 210 + Math.floor((index - 1) / columns) * 170};
            }
            return {
                x: (index % columns - (columns - 1) / 2) * (overviewMode ? 240 : 300),
                y: Math.floor(index / columns) * (overviewMode ? 120 : 165)
            };
        }

        const data = {
            nodes: entries.map((entry, index) => {
                const knowledge = isKnowledgeNode(entry);
                const cluster = overviewMode || entry.id.startsWith('docs:') || entry.id.startsWith('code:');
                const count = Number(entry.member_count || 1);
                const size = cluster ? Math.min(38, 16 + Math.sqrt(count) * 3.4) : (entry.id === selected ? 21 : 15);
                const label = wrap(entry.label, cluster ? 24 : 30) + (cluster ? '\n' + count : '');
                return {
                    id: entry.id,
                    label,
                    title: entry.subtitle || '',
                    shape: 'dot',
                    size,
                    ...(usePhysics ? {} : position(entry, index)),
                    color: {
                        background: knowledge ? '#cfa85c' : '#3f3c37',
                        border: entry.id === selected ? '#e0bc73' : knowledge ? '#e0bc73' : '#7d776d',
                        highlight: {background: knowledge ? '#e0bc73' : '#57524b', border: '#ffffff'},
                        hover: {background: knowledge ? '#e0bc73' : '#4d4942', border: '#e0bc73'}
                    },
                    borderWidth: entry.id === selected ? 3 : 1.5,
                    font: {
                        color: '#f2ece1',
                        size: cluster ? 15 : 13,
                        face: 'system-ui',
                        vadjust: -6,
                        strokeWidth: 5,
                        strokeColor: '#0e0d0b'
                    },
                    shadow: {enabled: true, color: '#00000080', size: 10, x: 0, y: 4}
                };
            }),
            edges: edges.map((edge, index) => ({
                ...edge,
                id: index,
                arrows: knowledgeMode ? undefined : {to: {enabled: true, scaleFactor: .45}},
                width: edge.width || 1,
                font: {
                    size: 10,
                    color: '#9e9689',
                    strokeWidth: 4,
                    strokeColor: '#0e0d0b',
                    align: 'horizontal'
                },
                smooth: {enabled: true, type: 'continuous', roundness: .16}
            }))
        };

        network?.destroy();
        network = new window.vis.Network(ui.canvas, data, {
            autoResize: true,
            interaction: {hover: true, keyboard: false, zoomView: true, dragView: true},
            layout: {improvedLayout: false},
            physics: usePhysics ? {
                enabled: true,
                solver: 'forceAtlas2Based',
                stabilization: {enabled: true, iterations: 120, updateInterval: 20, fit: true},
                forceAtlas2Based: {
                    gravitationalConstant: -48,
                    centralGravity: .008,
                    springLength: overviewMode ? 190 : 145,
                    springConstant: .045,
                    damping: .52,
                    avoidOverlap: .35
                }
            } : false
        });
        if (usePhysics) {
            network.once('stabilizationIterationsDone', () => {
                network?.setOptions({physics: false});
                fitMap({duration: 220, easingFunction: 'easeInOutQuad'});
            });
        }
        network.on('click', params => {
            if (!params.nodes.length) return;
            const id = params.nodes[0];
            if (overviewMode) {
                openTopic(id);
            } else if (sourceGroups.has(id)) {
                view.expanded = [...(view.expanded || []), sourceGroups.get(id).source_file];
                renderMap();
            } else {
                view = {type: 'node'};
                ui.search.value = '';
                ui.filter.value = defaultFilter();
                select(id);
                showResults();
            }
        });
        if (!usePhysics) {
            if ((overviewMode || entries.length <= 6) && ui.canvas.clientWidth > 600) {
                fitMap();
            } else {
                showMapStart();
            }
        }

        const picker = document.querySelector('.brain-map-topic-picker');
        if (window.innerWidth <= 720) picker.open = false;
        const nav = byId('brain-map-topics');
        nav.replaceChildren();
        if (!knowledgeMode) {
            for (const group of sourceGroups.values()) {
                const button = document.createElement('button');
                button.type = 'button';
                button.textContent = 'Aufklappen: ' + group.label + ' · ' + group.members.length;
                button.addEventListener('click', () => {
                    view.expanded = [...(view.expanded || []), group.source_file];
                    renderMap();
                });
                nav.append(button);
            }
        }
        const orderedTopics = [...topics]
            .filter(([key]) => !knowledgeMode || key.startsWith('docs:'))
            .sort(([a], [b]) =>
                Number(b.startsWith('docs:')) - Number(a.startsWith('docs:'))
                || topicName(a).localeCompare(topicName(b), 'de')
            );
        for (const [key, members] of orderedTopics) {
            const button = document.createElement('button');
            button.type = 'button';
            button.textContent = topicName(key) + ' · ' + members.length;
            button.setAttribute('aria-pressed', String(view.type === 'topic' && view.key === key));
            button.addEventListener('click', () => {
                ui.search.value = '';
                ui.filter.value = defaultFilter();
                openTopic(key);
            });
            nav.append(button);
        }
    }

    function select(id) {
        const node = nodes.get(id);
        if (!node) return;
        selected = id;
        for (const button of ui.results.querySelectorAll('button[data-node-id]')) {
            button.setAttribute('aria-pressed', String(button.dataset.nodeId === id));
        }
        ui.title.textContent = node.label || node.id;
        const knowledge = isKnowledgeNode(node);
        ui.meta.textContent = [
            knowledge
                ? (node.visibility === 'public' || node.source_file.startsWith('public/')
                    ? 'Öffentliche Wissensquelle'
                    : 'Interne Dokumentation')
                : 'Technischer Beleg',
            groupName(node),
            node.stand ? 'Stand: ' + displayStand(node.stand) : ''
        ].filter(Boolean).join(' · ');
        ui.source.value = [node.source_file, node.source_location].filter(Boolean).join(':');

        const rawIncident = neighbors.get(id) || [];
        let incident = rawIncident;
        if (mapMode === 'knowledge' && knowledge) {
            incident = sharedKnowledgeEdges(knowledgeNeighborhood(id))
                .filter(link => link.source === id || link.target === id);
            const evidenceCount = rawIncident.filter(link => link.relation === 'documents' && link.source === id).length;
            if (incident.length) {
                ui.evidence.textContent = incident.length + (incident.length === 1 ? ' Wissensdokument teilt' : ' Wissensdokumente teilen')
                    + ' mindestens einen technischen Beleg mit dieser Quelle. '
                    + counted(evidenceCount, 'direkter technischer Beleg ist', 'direkte technische Belege sind') + ' in der Technikansicht nachvollziehbar.';
            } else if (evidenceCount) {
                ui.evidence.textContent = counted(evidenceCount, 'technischer Beleg ist', 'technische Belege sind') + ' vorhanden. In diesem Ausschnitt ergibt sich daraus noch keine Verbindung zu einem weiteren Wissensdokument.';
            } else {
                ui.evidence.textContent = 'Für dieses Dokument ist in der aktuellen Karte noch kein technischer Beleg hinterlegt.';
            }
        } else if (knowledge) {
            const documents = rawIncident.filter(link => link.relation === 'documents' && link.source === id);
            ui.evidence.textContent = documents.length
                ? counted(documents.length, 'direkter technischer Beleg ist', 'direkte technische Belege sind') + ' mit diesem Dokument verknüpft.'
                : 'Für dieses Dokument ist in der aktuellen Karte noch kein technischer Beleg hinterlegt.';
        } else {
            ui.evidence.textContent = 'Dieser Eintrag stammt aus dem Code. Abgeleitete Verbindungen sind gestrichelt.';
        }

        ui.links.replaceChildren();
        const heading = document.createElement('h5');
        heading.textContent = mapMode === 'knowledge'
            ? 'Verwandtes Wissen (' + incident.length + ')'
            : 'Verbindungen (' + incident.length + ')';
        ui.links.append(heading);
        for (const link of incident) {
            const target = nodes.get(link.source === id ? link.target : link.source);
            if (!target || (mapMode === 'knowledge' && !isKnowledgeNode(target))) continue;
            const button = document.createElement('button');
            button.type = 'button';
            if (link.relation === 'shared_evidence') {
                button.textContent = '↔ Gemeinsamer technischer Beleg: ' + (target.label || target.id);
            } else {
                const direction = link.source === id ? '→' : '←';
                button.textContent = direction + ' ' + (relationLabels[link.relation] || window.unknownLabel('Andere Verbindung', link.relation)) + ': '
                    + (target.label || target.id) + (link.confidence === 'INFERRED' ? ' (abgeleitet)' : '');
            }
            button.addEventListener('click', () => {
                view = {type: 'node'};
                ui.search.value = '';
                ui.filter.value = defaultFilter();
                select(target.id);
                showResults();
                ui.title.focus?.();
            });
            ui.links.append(button);
        }
        if (!incident.length) {
            const empty = document.createElement('p');
            empty.textContent = mapMode === 'knowledge'
                ? 'Noch keine verwandten Dokumente mit gemeinsamen Belegen.'
                : 'Für diesen Eintrag sind noch keine Verbindungen hinterlegt.';
            ui.links.append(empty);
        }
        ui.status.textContent = 'Ausgewählt: ' + (node.label || node.id) + '.';
        draw();
    }

    function failureText(error) {
        if (error && error.name === 'TypeError') return 'Keine Verbindung zum Server. Bitte versuche es erneut.';
        if (error && error.name === 'SyntaxError') return 'Die Antwort des Servers war nicht lesbar. Bitte versuche es erneut.';
        return error.message;
    }

    function renderGameStatus(snapshot) {
        const summary=byId('brain-game-summary'), sources=byId('brain-game-sources');
        sources.replaceChildren();
        if(!snapshot) { summary.textContent='Kein bestätigter Stand der Spielquellen verfügbar.'; return; }
        const date=value=>value?formatDate(value):'nicht belegt';
        summary.textContent=snapshot.entries+' Wissenseinträge. Übersicht erstellt: '+date(snapshot.rendered_at)+'. Die Spielquellen wurden dabei nicht neu abgerufen.';
        for(const [name,source] of Object.entries(snapshot.provenance)) {
            const item=document.createElement('p');
            const revisions=Object.values(source.revisions).map(date).join('; ') || 'nicht belegt';
            const label=name==='deadlock_data'?'Spieldaten':name==='deadlock_wiki'?'Spiel-Wiki':window.unknownLabel('Weitere Quelle', name);
            item.textContent=label+': '+counted(source.entries,'Eintrag','Einträge')+'. Quellstand: '+revisions+'. Zuletzt abgerufen: '+date(source.latest_fetched_at)+'.';sources.append(item);
        }
    }

    function failedAnswer(message, status) {
        return Object.assign(new Error(message), {status});
    }

    async function loadKnowledgeStatus() {
        const generation=++statusGeneration;
        const summary=byId('brain-knowledge-summary'), stamp=byId('brain-knowledge-stamp');
        const repositories=byId('brain-knowledge-repositories'), gaps=byId('brain-knowledge-gaps');
        try {
            const response=await fetch('/api/brain/knowledge-status',{credentials:'same-origin',signal:window.readSignal()});
            if (!response.ok) {
                const rejection = await readAgentError(response, '/api/brain/knowledge-status', () => loadKnowledgeStatus());
                if (rejection) throw rejection;
                window.settleAgentRejection?.('/api/brain/knowledge-status', response.status);
                throw failedAnswer('unavailable', response.status);
            }
            const status=await response.json();
            window.clearAgentRejection?.('/api/brain/knowledge-status');
            if(generation!==statusGeneration) return;
            if(status.schema_version!==1 || !status.totals || !Array.isArray(status.repositories) || !Array.isArray(status.gaps)) throw new Error('invalid');
            const totals=status.totals;
            repositories.replaceChildren();gaps.replaceChildren();
            renderGameStatus(status.game_snapshot);
            summary.textContent=totals.public_documents+' öffentliche Dokumente · '+totals.verified_documents+' sachlich geprüft · '+totals.pending_review+' noch zu prüfen · '+totals.excluded_documents+' ausgeschlossen.';
            const generated=new Date(status.generated_at);
            stamp.textContent='Stand: '+formatDate(generated)+'. Die Inhalte wurden dabei nicht neu geprüft.'+(status.refresh_status==='failed'?' Der letzte Aktualisierungslauf ist fehlgeschlagen; die Angaben beziehen sich auf den vorhandenen Stand.':'');
            for(const repo of status.repositories) {
                const section=document.createElement('section');
                const title=document.createElement('h5');title.textContent=repo.label;
                const text=document.createElement('p');
                text.textContent=repo.public_documents+' öffentlich · '+repo.verified_documents+' geprüft · '+repo.pending_review+' offen. Zuletzt inhaltlich geprüft: '+(repo.last_verified_at ? formatDate(repo.last_verified_at) : 'noch nie')+'.';
                section.append(title,text);repositories.append(section);
            }
            for(const gap of status.gaps) {
                const item=document.createElement('li');
                item.textContent=gap.title+': '+(/^[a-z0-9]*[_.:][a-z0-9_.:-]*$/.test(gap.reason)?window.unknownLabel('Grund ohne Klartext', gap.reason):gap.reason)+' ('+(gap.status==='excluded'?'ausgeschlossen':'noch zu prüfen')+').';gaps.append(item);
            }
            if(!status.gaps.length) { const item=document.createElement('li');item.textContent='Keine Lücken gemeldet. Unbekannte Lücken sind trotzdem möglich.';gaps.append(item); }
            keptStands.set('brain-knowledge', formatClock());
        } catch (error) {
            if(generation!==statusGeneration) return;
            const hint=keptStandHint('brain-knowledge', error);
            if(hint) { stamp.textContent=hint; return; }
            keptStands.delete('brain-knowledge');
            renderGameStatus(null);repositories.replaceChildren();gaps.replaceChildren();if(error && error.isAgentRejection){summary.textContent=error.message;stamp.textContent='';}else{summary.textContent='Der Prüfstand des Wissens konnte nicht geladen werden.';stamp.textContent='Die Wissenskarte wird unabhängig davon geladen.';}
        }
    }

    let loadRun = null;

    function load(force = false) {
        if (loading || (graph && !force)) return loadRun;
        loadRun = loadMap();
        return loadRun;
    }

    function clearMapTexts() {
        for (const part of [ui.results, ui.count, ui.title, ui.meta, ui.source, ui.evidence, ui.links, byId('brain-map-topics')]) part.replaceChildren();
    }

    async function loadMap() {
        loading = true;
        const knowledge = loadKnowledgeStatus();
        if (graph) ui.error.hidden = true;
        if (!graph) ui.status.textContent = '';
        byId('brain-map-reload').disabled = true;
        const signal = window.readSignal();
        loadLibrary().catch(() => {});
        try {
            const response = await fetch('/api/brain/graph', {credentials: 'same-origin', signal});
            if (!response.ok) {
                const rejection = await readAgentError(response, '/api/brain/graph', () => load(true));
                if (rejection) throw rejection;
                window.settleAgentRejection?.('/api/brain/graph', response.status);
                throw failedAnswer(response.status === 401 ? 'Bitte melde dich erneut an, um die Wissenskarte zu öffnen.' : response.status === 403 ? 'Die Wissenskarte ist nur mit vollem Admin-Zugriff verfügbar.' : 'Die Wissenskarte ist gerade nicht verfügbar. Bitte später erneut laden.', response.status);
            }
            const data = await response.json();
            window.clearAgentRejection?.('/api/brain/graph');
            if (!Array.isArray(data.nodes) || !Array.isArray(data.links) || !data.nodes.length) throw failedAnswer('Die Wissenskarte enthält noch keine Dokumente.', response.status);
            graph = data;
            ui.error.hidden = true;
            topics = new Map();
            for (const node of data.nodes) { const key = topicKey(node); if (!topics.has(key)) topics.set(key, []); topics.get(key).push(node); }
            nodes = new Map(data.nodes.map(node => [node.id, node]));
            neighbors = new Map(data.nodes.map(node => [node.id, []]));
            for (const link of data.links) {
                if (!nodes.has(link.source) || !nodes.has(link.target)) continue;
                neighbors.get(link.source).push(link);
                if (link.source !== link.target) neighbors.get(link.target).push(link);
            }
            const stamp = formatDate(data.generated_at);
            ui.summary.textContent = data.corpus_nodes + ' Dokumente · ' + data.nodes.length + ' Einträge · ' + data.links.length + ' Verbindungen. ' + counted(data.unlinked_documents, 'Dokument hat', 'Dokumente haben') + ' noch keine Belege im Code. Karte erstellt: ' + stamp + '.' + (data.omitted_nodes || data.omitted_links ? ' Die Karte ist gekürzt: ' + data.omitted_nodes + ' weitere Einträge und ' + data.omitted_links + ' Verbindungen sind ausgeblendet.' : '');
            ui.layout.hidden = false;
            showResults();
            const initial = data.nodes.find(node => node.id === selected) || data.nodes.find(node => node.kind === 'document' && /concierge/.test(node.source_file) && (neighbors.get(node.id)?.length || 0) > 0) || data.nodes.find(node => node.kind === 'document' && (neighbors.get(node.id)?.length || 0) > 0) || data.nodes.find(node => node.kind === 'document') || data.nodes[0];
            if (view.type === 'node') select(initial.id); else selected = null;
            showResults();
            keptStands.set('brain-map', formatClock());
            try { await loadLibrary(); window.clearAgentRejection?.('/api/brain/graph-library.js'); const current = nodes.get(selected) || initial; draw(current, neighbors.get(current.id) || []); }
            catch (error) { ui.error.textContent = error.message + ' Suche und Verbindungsliste bleiben bedienbar.'; ui.error.hidden = false; }
        } catch (error) {
            const hint = graph ? keptStandHint('brain-map', error) : '';
            if (hint) {
                ui.error.textContent = hint;
                ui.error.hidden = false;
                return;
            }
            keptStands.delete('brain-map');
            clearMapTexts();
            graph = null;
            ui.summary.textContent = 'Kein aktueller Kartenstand verfügbar.';
            network?.destroy();
            network = null;
            ui.layout.hidden = true;
            ui.status.textContent = '';
            ui.error.textContent = error.name === 'TimeoutError' || error.name === 'AbortError' ? 'Das Laden dauert zu lange. Bitte versuche es erneut.' : failureText(error);
            ui.error.hidden = false;
        } finally {
            loading = false;
            byId('brain-map-reload').disabled = false;
            await knowledge;
        }
    }

    ui.search.addEventListener('input', () => {
        view = {type: 'overview'};
        pageSize = 60;
        ui.retrievalResults.hidden = true;
        ui.retrievalResults.replaceChildren();
        showResults();
        renderMap();
    });
    ui.search.addEventListener('keydown', event => {
        if (event.key === 'Enter') {
            event.preventDefault();
            void semanticSearch();
        }
    });
    ui.filter.addEventListener('change', () => { view = {type: 'overview'}; pageSize = 60; showResults(); renderMap(); });
    ui.semanticSearch.addEventListener('click', () => void semanticSearch());
    ui.more.addEventListener('click', () => { const previous = pageSize; pageSize += 60; showResults(); ui.results.querySelectorAll('button')[previous]?.focus(); });
    byId('brain-map-reload').addEventListener('click', () => load(true));
    byId('brain-map-copy').addEventListener('click', async () => {
        try { await navigator.clipboard.writeText(ui.source.value); ui.status.textContent = 'Quellenpfad kopiert.'; }
        catch (_) { ui.source.focus(); ui.source.select(); ui.status.textContent = 'Quellenpfad markiert. Kopiere ihn mit Strg+C oder ⌘C.'; }
    });
    byId('brain-map-overview').addEventListener('click', overview);
    ui.knowledgeMode.addEventListener('click', () => setMapMode('knowledge'));
    ui.systemMode.addEventListener('click', () => setMapMode('system'));
    ui.detailClose.addEventListener('click', overview);
    byId('brain-map-fit').addEventListener('click', () => { if(window.innerWidth<=720) renderMap(); else fitMap(); });
    byId('brain-map-zoom-in').addEventListener('click', () => zoomMap(1.3));
    byId('brain-map-zoom-out').addEventListener('click', () => zoomMap(1 / 1.3));
    document.addEventListener('keydown', event => {
        const typing = event.target instanceof HTMLElement && event.target.matches('input, textarea, select, [contenteditable="true"]');
        if (event.key === '/' && !typing && document.querySelector('.tab-panel[data-tab="brain"].active')) {
            event.preventDefault();
            ui.search.focus();
            ui.search.select();
        } else if (event.key === 'Escape' && document.querySelector('.tab-panel[data-tab="brain"].active')) {
            if (view.type === 'node' || ui.search.value) {
                event.preventDefault();
                overview();
                ui.search.focus();
            }
        }
    });
    let resizeTimer;
    window.addEventListener('resize', () => { clearTimeout(resizeTimer); resizeTimer=setTimeout(renderMap,120); });
    let prepared = false;
    window.loadVisualBrain = force => {
        if (!prepared) {
            prepared = true;
            setMapMode('knowledge');
        }
        return load(force);
    };
    window.drawVisualBrain = () => { if (drawPending) renderMap(); };
})();
