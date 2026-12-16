// Rove Review Canvas — self-contained zero-network F1 / F5 / F6 SVG stage.
// Protocol { version: 1, type, ... }:
//   Host -> Canvas: setTheme, setMode, setSnapshot, syncFocus, appendDetourCard
//   Canvas -> Host: ready, openCode, pullDetourCard, toggleFocusMode, importTrace,
//                   selectBlastSymbol, expandCluster, pointerDown, focusExit
(() => {
  'use strict';
  const VERSION = 1, SVG_NS = 'http://www.w3.org/2000/svg', MIN_ZOOM = 0.25, MAX_ZOOM = 2.5;
  const $ = (id) => document.getElementById(id);
  const stage = $('stage'), svg = $('stage-svg'), viewport = $('viewport');
  const layerUnder = $('layer-under'), layerEdges = $('layer-edges'), layerNodes = $('layer-nodes'), layerOver = $('layer-over');
  const emptyState = $('empty-state'), emptyText = $('empty-text');
  const hudTl = $('hud-tl'), hudBl = $('hud-bl'), hudBr = $('hud-br'), tipEl = $('rove-tooltip');

  const PALETTE_CSS = {
    editorBg: '--editor-bg', editorFg: '--editor-fg', surfaceBg: '--surface-bg', widgetBg: '--widget-bg',
    elevatedBg: '--elevated-bg', border: '--border', inputBorder: '--input-border', fg: '--fg',
    fgStrong: '--fg-strong', fgMuted: '--fg-muted', fgDim: '--fg-dim', accent: '--accent',
    accentSoft: '--accent-soft', listHover: '--list-hover', listActive: '--list-active',
    green: '--green', greenBg: '--green-bg', amber: '--amber', amberBg: '--amber-bg', red: '--red', redBg: '--red-bg',
    heatHighGutter: '--heat-high-gutter', heatHighBg: '--heat-high-bg',
    heatMidGutter: '--heat-mid-gutter', heatMidBg: '--heat-mid-bg',
    blastInner: '--blast-inner', blastOuter: '--blast-outer',
    sequenceAdded: '--seq-added', sequenceRemoved: '--seq-removed',
    syntaxKw: '--kw', syntaxTy: '--ty', syntaxFn: '--fn', syntaxId: '--id', syntaxCm: '--cm', syntaxSt: '--st',
    dot: '--dot', editorFontFamily: '--editor-font', editorFontSize: '--editor-font-size', uiFontFamily: '--ui-font',
  };

  const KW = new Set([
    'public', 'private', 'protected', 'internal', 'static', 'readonly', 'const', 'virtual', 'override',
    'abstract', 'sealed', 'async', 'await', 'void', 'return', 'if', 'else', 'switch', 'case', 'default',
    'for', 'foreach', 'while', 'do', 'break', 'continue', 'try', 'catch', 'finally', 'throw', 'new',
    'null', 'true', 'false', 'this', 'base', 'class', 'struct', 'interface', 'enum', 'namespace',
    'using', 'var', 'let', 'fn', 'pub', 'impl', 'trait', 'match', 'in', 'out', 'ref',
  ]);

  const ICONS = {
    fit: [['path', { d: 'M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10' }]],
    target: [['circle', { cx: '8', cy: '8', r: '5.2' }], ['circle', { cx: '8', cy: '8', r: '1.6' }], ['path', { d: 'M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2' }]],
    cluster: [['rect', { x: '2.5', y: '4.5', width: '11', height: '8.5', rx: '1' }], ['path', { d: 'M5 4.5V2.8h6v1.7' }]],
    filter: [['path', { d: 'M2.5 3.5h11l-4.2 4.8v4.2l-2.6-1.3V8.3L2.5 3.5Z' }]],
    beaker: [['path', { d: 'M6 2.5h4M6.8 2.5v3.8L3.6 12a1.2 1.2 0 0 0 1 1.8h6.8a1.2 1.2 0 0 0 1-1.8L9.2 6.3V2.5' }]],
    warn: [['path', { d: 'M8 2.2L14 13H2L8 2.2Z' }], ['line', { x1: '8', y1: '6.3', x2: '8', y2: '9.4' }], ['circle', { cx: '8', cy: '11.2', r: '0.6', fill: 'currentColor' }]],
    check: [['path', { d: 'M3 8.5L6.5 12L13 4.5' }]],
    info: [['circle', { cx: '8', cy: '8', r: '5.8' }], ['line', { x1: '8', y1: '7.2', x2: '8', y2: '11.2' }], ['circle', { cx: '8', cy: '5.1', r: '0.6', fill: 'var(--amber)' }]],
    folder: [['path', { d: 'M2 4.2A1.2 1.2 0 0 1 3.2 3h3.2l1.2 1.4h5.2A1.2 1.2 0 0 1 14 5.6v6.2a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2Z' }]],
    pulse: [['path', { d: 'M2 8.5h2.8l1.6-4.2 2.4 7.4 1.8-3.2H14' }]],
  };

  const state = {
    mode: 'canvas', generation: 0, canvas: null, blast: null, sequence: null,
    focusPath: null, focusLine: null, selectedCardId: null, focusMode: false,
    dismissed: new Set(), folded: new Set(), blastFilter: 'all', seqChangesOnly: false,
    cameras: { canvas: { x: 0, y: 0, zoom: 1, fitted: false }, blast: { x: 0, y: 0, zoom: 1, fitted: false }, sequence: { x: 0, y: 0, zoom: 1, fitted: false } },
    bounds: null,
  };

  // ------------------------------------------------------------------ Bridge
  const post = (msg) => {
    const payload = Object.assign({ version: VERSION }, msg);
    try {
      if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function') {
        window.chrome.webview.postMessage(payload);
        return;
      }
    } catch (_) {}
    if (typeof window.__roveReviewPostMessage === 'function') window.__roveReviewPostMessage(payload);
    else if (Array.isArray(window.__roveReviewOutbox)) window.__roveReviewOutbox.push(payload);
  };

  const handleHostMessage = (msg) => {
    if (!msg || typeof msg !== 'object') return;
    if (msg.version !== undefined && msg.version !== VERSION) return;
    if (msg.type === 'setTheme') applyTheme(msg);
    else if (msg.type === 'setMode') setMode(msg.mode);
    else if (msg.type === 'setSnapshot') applySnapshot(msg);
    else if (msg.type === 'syncFocus') syncFocus(msg.path, msg.line);
    else if (msg.type === 'appendDetourCard') appendDetourCard(msg);
  };

  if (window.chrome && window.chrome.webview && typeof window.chrome.webview.addEventListener === 'function') {
    window.chrome.webview.addEventListener('message', (ev) => handleHostMessage(ev && ev.data));
  }
  window.__roveReviewReceive = handleHostMessage;

  // ------------------------------------------------------------------ Helpers
  const el = (tag, attrs, parent) => {
    const node = document.createElementNS(SVG_NS, tag);
    if (attrs) for (const [k, v] of Object.entries(attrs)) if (v !== null && v !== undefined) node.setAttribute(k, String(v));
    if (parent) parent.appendChild(node);
    return node;
  };
  const hEl = (tag, cls, tip) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (tip) n.dataset.tip = tip;
    return n;
  };
  const icon = (size, key, color) => {
    const s = el('svg', { width: size, height: size, viewBox: '0 0 16 16', fill: 'none', stroke: color || 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' });
    for (const [t, a] of ICONS[key]) el(t, a, s);
    return s;
  };
  const clear = (n) => { while (n.firstChild) n.removeChild(n.firstChild); };
  const trunc = (s, n) => (!s ? '' : (s.length <= n ? s : s.slice(0, Math.max(1, n - 1)) + '\u2026'));
  const baseName = (p) => { const n = String(p || '').replace(/\\/g, '/'); const i = n.lastIndexOf('/'); return i >= 0 ? n.slice(i + 1) : n; };
  const norm = (p) => (p ? String(p).replace(/\\/g, '/').toLowerCase() : '');
  const heatColor = (l) => (l === 'high' ? 'var(--heat-high-gutter)' : (l === 'mid' ? 'var(--heat-mid-gutter)' : 'var(--border)'));
  const actorId = (v) => (typeof v === 'string' ? v : (v && typeof v[0] === 'string' ? v[0] : String(v || '')));

  // ------------------------------------------------------------------ Theme & State
  function applyTheme(msg) {
    const kind = msg.kind || 'dark';
    document.body.classList.remove('theme-dark', 'theme-light', 'theme-hc-dark', 'theme-hc-light');
    document.body.classList.add(kind === 'light' ? 'theme-light' : (kind === 'hcDark' ? 'theme-hc-dark' : (kind === 'hcLight' ? 'theme-hc-light' : 'theme-dark')));
    if (msg.palette && typeof msg.palette === 'object') {
      const st = document.documentElement.style;
      for (const [k, cssVar] of Object.entries(PALETTE_CSS)) {
        if (msg.palette[k]) st.setProperty(cssVar, String(msg.palette[k]));
      }
    }
  }

  function setMode(mode) {
    if (mode !== 'canvas' && mode !== 'blast' && mode !== 'sequence') return;
    hideTip();
    state.mode = mode;
    render();
    if (!state.cameras[mode].fitted) fitToView();
  }

  function applySnapshot(msg) {
    hideTip();
    const gen = typeof msg.generation === 'number' ? msg.generation : state.generation + 1;
    if (gen !== state.generation) {
      state.dismissed.clear(); state.folded.clear();
      for (const k of ['canvas', 'blast', 'sequence']) state.cameras[k].fitted = false;
    }
    state.generation = gen;
    if (msg.canvas) {
      state.canvas = msg.canvas;
      state.focusMode = Boolean(msg.canvas.focusNodeId);
      if (msg.canvas.focusNodeId) state.selectedCardId = msg.canvas.focusNodeId;
      state.cameras.canvas.fitted = false;
    }
    if (msg.blast) { state.blast = msg.blast; state.cameras.blast.fitted = false; }
    if (msg.sequence) { state.sequence = msg.sequence; state.cameras.sequence.fitted = false; }
    render();
    fitToView();
  }

  function syncFocus(path, line) {
    state.focusPath = path || null;
    state.focusLine = typeof line === 'number' ? line : null;
    if (state.canvas && Array.isArray(state.canvas.cards) && path) {
      const target = norm(path);
      const hit = state.canvas.cards.find((c) => c.anchor && norm(c.anchor.path) === target && (state.focusLine === null || !c.lines || (state.focusLine >= c.lines.start && state.focusLine <= c.lines.end)))
        || state.canvas.cards.find((c) => c.anchor && norm(c.anchor.path) === target);
      if (hit) state.selectedCardId = hit.id;
    }
    render();
  }

  function appendDetourCard(msg) {
    if (!msg || !msg.card) return;
    if (!state.canvas) state.canvas = { generation: state.generation, mode: 'canvas', cards: [], edges: [], clusters: [], totalChangedEntities: 0, expandedCap: 12 };
    const card = Object.assign({}, msg.card, { isDetour: true });
    state.dismissed.delete(card.id);
    const idx = state.canvas.cards.findIndex((c) => c.id === card.id);
    if (idx >= 0) state.canvas.cards[idx] = card; else state.canvas.cards.push(card);
    if (msg.edge && !state.canvas.edges.some((e) => e.id === msg.edge.id)) state.canvas.edges.push(msg.edge);
    state.selectedCardId = card.id;
    if (state.mode === 'canvas') { render(); ensureVisible(card.x || 0, card.y || 0, card.width || 300, card.height || 120); }
  }

  // ------------------------------------------------------------------ Camera (Pan & Zoom)
  const cam = () => state.cameras[state.mode];
  const applyCam = () => {
    const c = cam();
    viewport.setAttribute('transform', `translate(${c.x.toFixed(1)},${c.y.toFixed(1)}) scale(${c.zoom.toFixed(4)})`);
    const zp = $('hud-zoom-pill');
    if (zp) zp.textContent = `${Math.round(c.zoom * 100)}%`;
  };

  function fitToView() {
    const b = state.bounds, w = Math.max(stage.clientWidth || 640, 120), h = Math.max(stage.clientHeight || 440, 120), c = cam();
    if (!b || b.width <= 0 || b.height <= 0) { c.x = 0; c.y = 0; c.zoom = 1; c.fitted = true; applyCam(); return; }
    c.zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, Math.min(Math.max(80, w - 88) / b.width, Math.max(80, h - 96) / b.height, 1.15)));
    c.x = (w - b.width * c.zoom) / 2 - b.minX * c.zoom;
    c.y = (h - b.height * c.zoom) / 2 - b.minY * c.zoom;
    c.fitted = true;
    applyCam();
  }

  function ensureVisible(rx, ry, rw, rh) {
    const c = cam(), w = stage.clientWidth || 640, h = stage.clientHeight || 440;
    if (rx * c.zoom + c.x < 36 || ry * c.zoom + c.y < 36 || (rx + rw) * c.zoom + c.x > w - 36 || (ry + rh) * c.zoom + c.y > h - 36) {
      c.x = w / 2 - (rx + rw / 2) * c.zoom;
      c.y = h / 2 - (ry + rh / 2) * c.zoom;
      applyCam();
    }
  }

  let spaceDown = false, drag = null, suppressClick = false;
  svg.addEventListener('wheel', (e) => {
    e.preventDefault(); hideTip();
    const c = cam(), rect = svg.getBoundingClientRect(), mx = e.clientX - rect.left, my = e.clientY - rect.top;
    const nz = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, c.zoom * (e.deltaY < 0 ? 1.12 : 1 / 1.12))), r = nz / c.zoom;
    c.x = mx - (mx - c.x) * r; c.y = my - (my - c.y) * r; c.zoom = nz; c.fitted = true; applyCam();
  }, { passive: false });

  svg.addEventListener('pointerdown', (e) => {
    if (e.isTrusted) post({ type: 'pointerDown' });
    const isBg = e.target === svg || e.target === viewport || e.target === layerUnder;
    if (e.button === 1 || (e.button === 0 && (spaceDown || isBg))) {
      hideTip();
      const c = cam();
      drag = { id: e.pointerId, sx: e.clientX, sy: e.clientY, ox: c.x, oy: c.y, moved: false };
      stage.classList.add('panning');
      try { svg.setPointerCapture(e.pointerId); } catch (_) {}
    }
  });
  svg.addEventListener('pointermove', (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    const dx = e.clientX - drag.sx, dy = e.clientY - drag.sy;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) drag.moved = true;
    const c = cam(); c.x = drag.ox + dx; c.y = drag.oy + dy; c.fitted = true; applyCam();
  });
  const endDrag = (e) => {
    if (!drag || (e && e.pointerId !== drag.id)) return;
    if (drag.moved) { suppressClick = true; setTimeout(() => { suppressClick = false; }, 0); }
    try { svg.releasePointerCapture(drag.id); } catch (_) {}
    drag = null; stage.classList.remove('panning');
  };
  svg.addEventListener('pointerup', endDrag);
  svg.addEventListener('pointercancel', endDrag);
  svg.addEventListener('dblclick', (e) => { if (e.target === svg || e.target === viewport || e.target === layerUnder) fitToView(); });
  window.addEventListener('keydown', (e) => {
    if (e.code === 'Space' && !e.ctrlKey && !e.altKey && !e.metaKey) spaceDown = true;
    else if (e.key === 'Tab' && !e.ctrlKey && !e.altKey && !e.metaKey) { e.preventDefault(); post({ type: 'focusExit', shift: e.shiftKey }); }
  }, true);
  window.addEventListener('keyup', (e) => { if (e.code === 'Space') spaceDown = false; }, true);
  window.addEventListener('resize', () => { if (!cam().fitted) fitToView(); });
  document.addEventListener('auxclick', (e) => e.preventDefault(), true);

  // ------------------------------------------------------------------ Safe Syntax Coloring
  function paintLine(textEl, text, kind) {
    const t = trunc(text || '', 44);
    if (kind === 'added') { textEl.setAttribute('fill', 'var(--green)'); textEl.textContent = '+ ' + t; return; }
    if (kind === 'removed') { textEl.setAttribute('fill', 'var(--red)'); textEl.textContent = '- ' + t; return; }
    const lead = t.trimStart();
    if (lead.startsWith('//') || lead.startsWith('/*') || lead.startsWith('*')) { textEl.setAttribute('fill', 'var(--cm)'); textEl.textContent = '  ' + t; return; }
    const re = /(\/\/.*$|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\b[A-Za-z_][A-Za-z0-9_]*\b)/g;
    el('tspan', { fill: 'var(--fg-dim)' }, textEl).textContent = '  ';
    let last = 0, m;
    while ((m = re.exec(t)) !== null) {
      if (m.index > last) el('tspan', { fill: 'var(--editor-fg)' }, textEl).textContent = t.slice(last, m.index);
      const tok = m[0];
      const fill = tok.startsWith('//') ? 'var(--cm)'
        : ((tok[0] === '"' || tok[0] === '\'') ? 'var(--st)' : (KW.has(tok) ? 'var(--kw)' : (/^[A-Z][A-Za-z0-9_]*$/.test(tok) ? 'var(--ty)' : 'var(--editor-fg)')));
      el('tspan', { fill }, textEl).textContent = tok;
      last = m.index + tok.length;
    }
    if (last < t.length) el('tspan', { fill: 'var(--editor-fg)' }, textEl).textContent = t.slice(last);
  }

  // ------------------------------------------------------------------ Master Render
  function render() {
    clear(layerUnder); clear(layerEdges); clear(layerNodes); clear(layerOver);
    clear(hudTl); clear(hudBl); clear(hudBr); state.bounds = null;
    if (state.mode === 'canvas') renderCanvas();
    else if (state.mode === 'blast') renderBlast();
    else if (state.mode === 'sequence') renderSequence();
    const fitBtn = hEl('button', 'hud-icon-btn', 'Fit graph to viewport (double-click canvas)');
    fitBtn.appendChild(icon(12, 'fit')); fitBtn.addEventListener('click', fitToView); hudBr.appendChild(fitBtn);
    const zp = hEl('button', 'hud-pill', 'Wheel to zoom · Drag background or Space+drag to pan · Click to reset');
    zp.id = 'hud-zoom-pill'; zp.textContent = `${Math.round(cam().zoom * 100)}%`; zp.addEventListener('click', fitToView); hudBr.appendChild(zp);
    applyCam();
  }
  const showEmpty = (msg) => { emptyText.textContent = msg; emptyState.classList.remove('hidden'); };
  const hideEmpty = () => emptyState.classList.add('hidden');

  // ------------------------------------------------------------------ F1: Spatial Canvas
  function focusHops(edges, centerId, maxHops) {
    const keep = new Set(); if (!centerId) return keep;
    const adj = new Map();
    for (const e of edges) {
      if (!adj.has(e.from)) adj.set(e.from, []);
      if (!adj.has(e.to)) adj.set(e.to, []);
      adj.get(e.from).push(e.to); adj.get(e.to).push(e.from);
    }
    keep.add(centerId);
    const q = [[centerId, 0]];
    while (q.length) {
      const [id, d] = q.shift();
      if (d >= maxHops) continue;
      for (const n of (adj.get(id) || [])) if (!keep.has(n)) { keep.add(n); q.push([n, d + 1]); }
    }
    return keep;
  }

  function renderCanvas() {
    const data = state.canvas;
    const cards = (data && Array.isArray(data.cards) ? data.cards : []).filter((c) => !state.dismissed.has(c.id));
    const edges = data && Array.isArray(data.edges) ? data.edges : [];
    const clusters = data && Array.isArray(data.clusters) ? data.clusters : [];
    if (!cards.length && !clusters.length) { showEmpty('No changed entities in spatial canvas'); return; }
    hideEmpty();

    const cardMap = new Map(), rects = new Map();
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    cards.forEach((c, i) => {
      cardMap.set(c.id, c);
      const folded = state.folded.has(c.id), w = c.width || 300, lines = Array.isArray(c.excerpt) ? c.excerpt : [];
      const shown = folded ? Math.min(2, lines.length) : Math.min(12, lines.length);
      const h = folded ? 52 : Math.max(72, 42 + shown * 17 + 12);
      const x = typeof c.x === 'number' ? c.x : (i % 3) * 356, y = typeof c.y === 'number' ? c.y : Math.floor(i / 3) * 220;
      rects.set(c.id, { x, y, w, h, shown, folded });
      minX = Math.min(minX, x); minY = Math.min(minY, y); maxX = Math.max(maxX, x + w); maxY = Math.max(maxY, y + h);
    });

    const activeId = state.selectedCardId || (cards[0] && cards[0].id);
    const keep = state.focusMode && activeId ? focusHops(edges, activeId, 2) : null;

    for (const e of edges) {
      const a = rects.get(e.from), b = rects.get(e.to);
      if (!a || !b) continue;
      const fc = cardMap.get(e.from), tc = cardMap.get(e.to), detour = Boolean((tc && tc.isDetour) || (fc && fc.isDetour));
      const dimmed = keep && (!keep.has(e.from) || !keep.has(e.to)), d = routeEdge(a, b);
      let stroke = detour ? 'var(--amber)' : 'var(--accent)', dash = null, marker = detour ? 'url(#arr-amber)' : 'url(#arr-accent)';
      if (e.kind === 'inherits') { dash = '5 3'; marker = 'url(#arr-inherits)'; stroke = 'var(--accent)'; }
      else if (e.kind === 'references') { dash = '2.5 3'; if (!detour) { stroke = 'var(--fg-muted)'; marker = 'url(#arr-muted)'; } }
      const tip = `${e.kind || 'edge'}: ${fc ? fc.title : e.from} \u2192 ${tc ? tc.title : e.to}${e.label ? '\n' + e.label : ''}`;
      const g = el('g', { class: 'svg-edge-group' + (dimmed ? ' dimmed' : ''), 'data-tip': tip }, layerEdges);
      el('path', { class: 'svg-edge-hit', d }, g);
      el('path', { class: 'svg-edge', d, fill: 'none', stroke, 'stroke-width': '1.5', 'stroke-dasharray': dash, 'marker-end': marker }, g);
    }

    for (const card of cards) {
      const r = rects.get(card.id);
      const focused = card.id === state.selectedCardId || (state.focusPath && card.anchor && norm(card.anchor.path) === norm(state.focusPath) &&
        (state.focusLine === null || !card.lines || (state.focusLine >= card.lines.start && state.focusLine <= card.lines.end)));
      const dimmed = keep && !keep.has(card.id);
      const tip = `${card.subtitle}:${(card.anchor ? card.anchor.line : 0) + 1}\n` +
        `${card.isDetour ? 'Untouched repo detour card' : `Heat ${card.heatScore} · ${card.layer || ''}`}` +
        `${card.signature ? '\n' + trunc(card.signature, 90) : ''}\nClick to open in CodeView`;

      const g = el('g', { class: `svg-node${focused ? ' focused' : ''}${dimmed ? ' dimmed' : ''}`, transform: `translate(${r.x},${r.y})`, 'data-card-id': card.id, 'data-tip': tip }, layerNodes);
      g.addEventListener('click', () => {
        if (suppressClick) return;
        state.selectedCardId = card.id; render();
        if (card.anchor) post({ type: 'openCode', path: card.anchor.path, line: card.anchor.line || 0, col: card.anchor.col || 0, pushDetour: Boolean(card.isDetour) });
      });

      el('rect', { class: 'node-box', width: r.w, height: r.h, rx: 4, fill: card.isDetour ? 'var(--editor-bg)' : 'var(--surface-bg)', stroke: focused ? 'var(--accent)' : (card.isDetour ? 'var(--amber)' : 'var(--border)'), 'stroke-width': focused ? '1.5' : '1.15', 'stroke-dasharray': card.isDetour ? '4 3' : null }, g);
      if (!card.isDetour) el('rect', { x: 0, y: 0, width: 3, height: r.h, rx: 1.5, fill: heatColor(card.heatLevel) }, g);
      el('line', { x1: 0, y1: 26, x2: r.w, y2: 26, stroke: 'var(--border)', 'stroke-width': '1' }, g);
      el('text', { x: 11, y: 17, 'font-size': '11.5', 'font-weight': '600', fill: card.isDetour ? 'var(--fg)' : 'var(--fg-strong)' }, g).textContent = trunc(card.title || baseName(card.subtitle), Math.floor((r.w - 108) / 6.8));

      const ax = r.w - 86;
      cardAction(g, ax, 5, 'Pull related detour card', 'M4.5 7.5h6M7.5 4.5v6', 'var(--amber)', () => {
        if (card.anchor) post({ type: 'pullDetourCard', path: card.anchor.path, line: card.anchor.line || 0, col: card.anchor.col || 0, symbol: card.title || baseName(card.anchor.path), fromCardId: card.id });
      });
      cardAction(g, ax + 21, 5, r.folded ? 'Expand code excerpt' : 'Collapse code excerpt', r.folded ? 'M4.5 6L7.5 9.2L10.5 6' : 'M4.5 9.2L7.5 6L10.5 9.2', 'var(--fg-muted)', () => {
        if (state.folded.has(card.id)) state.folded.delete(card.id); else state.folded.add(card.id); render();
      });
      cardAction(g, ax + 42, 5, 'Open in CodeView', 'M5.5 3.5H11v5.5M11 3.5L5 9.5', 'var(--fg-muted)', () => {
        if (card.anchor) post({ type: 'openCode', path: card.anchor.path, line: card.anchor.line || 0, col: card.anchor.col || 0, pushDetour: Boolean(card.isDetour) });
      });
      cardAction(g, ax + 63, 5, 'Dismiss card from canvas', 'M4.8 4.8l5.4 5.4M10.2 4.8l-5.4 5.4', 'var(--fg-muted)', () => {
        state.dismissed.add(card.id); render();
      });

      const lines = Array.isArray(card.excerpt) ? card.excerpt : [];
      if (!lines.length) {
        el('text', { x: 11, y: 44, class: 'code-mono', fill: 'var(--fg-muted)' }, g).textContent = trunc(card.signature || card.subtitle || '', 42);
      } else {
        for (let li = 0; li < r.shown; li++) {
          const lo = lines[li], ly = 32 + li * 17;
          const lg = el('g', { class: 'code-line-hit', 'data-tip': `${card.subtitle}:${(lo.line || 0) + 1} · Click to jump to line` }, g);
          lg.addEventListener('click', (ev) => {
            ev.stopPropagation();
            if (suppressClick || !card.anchor) return;
            state.selectedCardId = card.id;
            post({ type: 'openCode', path: card.anchor.path, line: lo.line || 0, col: 0, pushDetour: Boolean(card.isDetour) });
          });
          el('rect', { class: 'code-line-hover', x: 5, y: ly, width: r.w - 10, height: 16, rx: 2, fill: lo.kind === 'added' ? 'var(--green-bg)' : (lo.kind === 'removed' ? 'var(--red-bg)' : 'transparent') }, lg);
          paintLine(el('text', { x: 10, y: ly + 12, class: 'code-mono' }, lg), lo.text, lo.kind);
        }
      }
    }

    let overflow = 0;
    clusters.forEach((cl, i) => {
      overflow += cl.entityCount || 0;
      const cx = typeof cl.x === 'number' ? cl.x : i * 224, cy = typeof cl.y === 'number' ? cl.y : (isFinite(maxY) ? maxY + 32 : 40);
      minX = Math.min(minX, cx); minY = Math.min(minY, cy); maxX = Math.max(maxX, cx + 200); maxY = Math.max(maxY, cy + 28);
      const preview = Array.isArray(cl.filePaths) ? cl.filePaths.slice(0, 6).join('\n') : '';
      const cg = el('g', { class: 'cluster-pill', transform: `translate(${cx},${cy})`, 'data-tip': `Cluster: ${cl.title} (+${cl.entityCount} · peak heat ${cl.peakHeat})${preview ? '\n' + preview : ''}` }, layerOver);
      cg.addEventListener('click', () => {
        if (suppressClick) return;
        post({ type: 'expandCluster', clusterId: cl.id });
        if (Array.isArray(cl.filePaths) && cl.filePaths.length) post({ type: 'openCode', path: cl.filePaths[0], line: 0, col: 0, pushDetour: false });
      });
      el('rect', { class: 'cluster-box', width: 200, height: 28, rx: 14, fill: 'var(--widget-bg)', stroke: 'var(--border)', 'stroke-width': '1' }, cg);
      el('circle', { cx: 14, cy: 14, r: 3.5, fill: cl.peakHeat >= 80 ? 'var(--red)' : (cl.peakHeat >= 45 ? 'var(--amber)' : 'var(--fg-dim)') }, cg);
      el('text', { x: 24, y: 18, 'font-size': '11', fill: 'var(--fg)' }, cg).textContent = trunc(cl.title, 20);
      el('text', { x: 188, y: 18, 'text-anchor': 'end', 'font-size': '11', 'font-weight': '600', fill: 'var(--fg-muted)' }, cg).textContent = `+${cl.entityCount}`;
    });

    if (isFinite(minX)) state.bounds = { minX, minY, width: maxX - minX, height: maxY - minY };

    const fb = hEl('button', 'hud-icon-btn' + (state.focusMode ? ' active' : ''), state.focusMode ? 'Focus chain active (1-2 hop neighbors) · Click for full overview' : 'Focus chain (show 1-2 hop neighbors around selected card)');
    fb.appendChild(icon(13, 'target'));
    fb.addEventListener('click', () => {
      state.focusMode = !state.focusMode;
      post({ type: 'toggleFocusMode', focused: state.focusMode, cardId: state.selectedCardId || (cards[0] ? cards[0].id : null) });
      render();
    });
    hudBl.appendChild(fb);

    if (overflow > 0) {
      const pill = hEl('button', 'hud-pill', `Collapsed overflow clusters (+${overflow})\n${clusters.map((c) => `${c.title} (+${c.entityCount})`).join('\n')}`);
      pill.appendChild(icon(12, 'cluster'));
      const sp = document.createElement('span'); sp.textContent = `+${overflow}`; pill.appendChild(sp);
      pill.addEventListener('click', () => { if (clusters[0]) post({ type: 'expandCluster', clusterId: clusters[0].id }); });
      hudBl.appendChild(pill);
    }
    if (state.dismissed.size) {
      const rb = hEl('button', 'hud-pill', `Restore ${state.dismissed.size} dismissed card(s)`);
      rb.textContent = `\u21ba ${state.dismissed.size}`;
      rb.addEventListener('click', () => { state.dismissed.clear(); render(); });
      hudBl.appendChild(rb);
    }
  }

  function cardAction(parent, x, y, tip, d, stroke, fn) {
    const g = el('g', { class: 'card-action', transform: `translate(${x},${y})`, 'data-tip': tip }, parent);
    el('rect', { class: 'card-action-bg', width: 17, height: 16, rx: 3, fill: 'var(--elevated-bg)', stroke: 'var(--border)', 'stroke-width': '0.9' }, g);
    el('path', { d, fill: 'none', stroke, 'stroke-width': '1.3', 'stroke-linecap': 'round', 'stroke-linejoin': 'round', transform: 'translate(1,0.5)' }, g);
    g.addEventListener('click', (ev) => { ev.stopPropagation(); if (!suppressClick) fn(); });
  }

  function routeEdge(a, b) {
    const acx = a.x + a.w / 2, acy = a.y + a.h / 2, bcx = b.x + b.w / 2, bcy = b.y + b.h / 2;
    const dx = bcx - acx, dy = bcy - acy;
    let x1, y1, x2, y2, c1x, c1y, c2x, c2y;
    if (Math.abs(dx) >= Math.abs(dy)) {
      x1 = dx >= 0 ? a.x + a.w : a.x; y1 = acy; x2 = dx >= 0 ? b.x : b.x + b.w; y2 = bcy;
      const k = Math.max(28, Math.abs(x2 - x1) * 0.45);
      c1x = x1 + (dx >= 0 ? k : -k); c1y = y1; c2x = x2 + (dx >= 0 ? -k : k); c2y = y2;
    } else {
      x1 = acx; y1 = dy >= 0 ? a.y + a.h : a.y; x2 = bcx; y2 = dy >= 0 ? b.y : b.y + b.h;
      const k = Math.max(24, Math.abs(y2 - y1) * 0.45);
      c1x = x1; c1y = y1 + (dy >= 0 ? k : -k); c2x = x2; c2y = y2 + (dy >= 0 ? -k : k);
    }
    return `M ${x1.toFixed(1)} ${y1.toFixed(1)} C ${c1x.toFixed(1)} ${c1y.toFixed(1)}, ${c2x.toFixed(1)} ${c2y.toFixed(1)}, ${x2.toFixed(1)} ${y2.toFixed(1)}`;
  }

  // ------------------------------------------------------------------ F5: Blast-Radius Graph
  function renderBlast() {
    const payload = state.blast, graph = payload && payload.graph;
    if (!graph) { showEmpty('No blast-radius symbol data'); return; }
    hideEmpty();

    const rawIn = Array.isArray(graph.innerNodes) ? graph.innerNodes : [];
    const rawOut = Array.isArray(graph.outerNodes) ? graph.outerNodes : [];
    const inner = state.blastFilter === 'all' ? rawIn : [];
    const outer = rawOut.filter((n) => (state.blastFilter === 'tests' ? Boolean(n.isTestFile) : (state.blastFilter === 'highRisk' ? (n.riskScore || 0) >= 60 : true)));

    const cx = 340, cy = 260, r1 = Math.max(115, 92 + inner.length * 7);
    const r2 = Math.max(220, r1 + 98 + Math.min(outer.length, 24) * 3.5), stagger = outer.length > 16, maxR = stagger ? r2 + 54 : r2;
    el('circle', { class: 'blast-ring-guide', cx, cy, r: r1, 'stroke-dasharray': '3 3' }, layerUnder);
    el('circle', { class: 'blast-ring-guide', cx, cy, r: r2, 'stroke-dasharray': '4 4' }, layerUnder);

    inner.forEach((n, i) => {
      const a = (Math.PI * 2 * i) / Math.max(1, inner.length) - Math.PI / 2;
      drawBlastNode(cx, cy, cx + Math.cos(a) * r1, cy + Math.sin(a) * r1, n, false);
    });
    outer.forEach((n, i) => {
      const a = (Math.PI * 2 * i) / Math.max(1, outer.length) - Math.PI / 2 + 0.18;
      const rad = stagger && (i % 2 === 1) ? r2 + 46 : r2;
      drawBlastNode(cx, cy, cx + Math.cos(a) * rad, cy + Math.sin(a) * rad, n, true);
    });

    const cname = trunc(graph.symbolName || 'Symbol', 26), cw = Math.max(118, cname.length * 7.2 + 28);
    const ctip = `Ring 0 · ${graph.symbolName} (${graph.symbolKind || 'symbol'})` +
      `${graph.centerAnchor ? `\n${graph.centerAnchor.path}:${graph.centerAnchor.line + 1}` : ''}` +
      `\nRing 1 (changed): ${rawIn.length} · Ring 2 (untouched): ${graph.totalOuterCount || rawOut.length}` +
      `${graph.derivedTypeCount ? ` · Derived: ${graph.derivedTypeCount}` : ''}\nClick to open symbol in CodeView`;
    const cg = el('g', { class: 'svg-node', 'data-tip': ctip }, layerOver);
    cg.addEventListener('click', () => {
      if (!suppressClick && graph.centerAnchor) post({ type: 'openCode', path: graph.centerAnchor.path, line: graph.centerAnchor.line || 0, col: graph.centerAnchor.col || 0, pushDetour: true });
    });
    el('rect', { class: 'node-box', x: cx - cw / 2, y: cy - 17, width: cw, height: 34, rx: 17, fill: 'var(--accent-soft)', stroke: 'var(--accent)', 'stroke-width': '1.6' }, cg);
    el('text', { x: cx, y: cy + 4, 'text-anchor': 'middle', 'font-size': '12', 'font-weight': '600', fill: 'var(--fg-strong)' }, cg).textContent = cname;
    state.bounds = { minX: cx - maxR - 90, minY: cy - maxR - 40, width: (maxR + 90) * 2, height: (maxR + 40) * 2 };

    const syms = Array.isArray(payload.availableSymbols) ? payload.availableSymbols : [];
    if (syms.length > 1) {
      syms.slice(0, 5).forEach((s) => {
        const sel = s.symbolId === (payload.selectedSymbolId || graph.symbolId);
        const p = hEl('button', 'hud-pill' + (sel ? ' active' : ''), `${s.symbolName} (${s.path})\nRing 1: ${s.innerCount} · Ring 2: ${s.outerCount}${s.untouchedTestCount ? ` · Untouched tests: ${s.untouchedTestCount}` : ''}`);
        p.textContent = `${trunc(s.symbolName, 18)} (${s.outerCount})`;
        p.addEventListener('click', () => post({ type: 'selectBlastSymbol', symbolId: s.symbolId }));
        hudTl.appendChild(p);
      });
    }

    const totalOut = graph.totalOuterCount || rawOut.length;
    const leg = hEl('span', 'hud-pill static-pill', `Ring 1 (changed): ${rawIn.length}\nRing 2 (untouched): ${totalOut}${graph.overflowOuterCount ? ` (+${graph.overflowOuterCount} truncated)` : ''}`);
    leg.appendChild(hEl('span', 'legend-dot solid-green'));
    const c1 = document.createElement('span'); c1.textContent = String(rawIn.length); leg.appendChild(c1);
    const d2 = hEl('span', 'legend-dot dashed-amber'); d2.style.marginLeft = '4px'; leg.appendChild(d2);
    const c2 = document.createElement('span'); c2.textContent = `${totalOut}${graph.overflowOuterCount ? '+' : ''}`; leg.appendChild(c2);
    hudBl.appendChild(leg);

    blastFilter('untouched', 'filter', 'Show Ring 2 untouched consumers only');
    blastFilter('tests', 'beaker', 'Show untouched related tests only');
    blastFilter('highRisk', 'warn', 'Show high-risk untouched consumers only (risk >= 60)');

    const exact = graph.precision === 'exact', lbl = exact ? 'Exact' : (graph.precision === 'syntax' ? 'Syntax' : 'Approximate');
    const pp = hEl('span', 'hud-pill static-pill', exact ? 'Precision: Exact (Rove Roslyn C# semantic index)' : `Precision: ${lbl}\n${graph.approximationReason || 'C# semantic index not ready; fallback reference scan'}`);
    pp.appendChild(icon(11, exact ? 'check' : 'info', exact ? 'var(--green)' : 'var(--amber)'));
    const ps = document.createElement('span'); ps.textContent = lbl; pp.appendChild(ps); hudBr.appendChild(pp);
  }

  function blastFilter(mode, ico, tip) {
    const on = state.blastFilter === mode;
    const b = hEl('button', 'hud-icon-btn' + (on ? ' active' : ''), tip + (on ? ' (active — click to show all)' : ''));
    b.appendChild(icon(12, ico)); b.addEventListener('click', () => { state.blastFilter = on ? 'all' : mode; render(); }); hudBl.appendChild(b);
  }

  function drawBlastNode(cx, cy, nx, ny, n, outer) {
    const hi = outer && ((n.riskScore || 0) >= 70 || (Array.isArray(n.riskTags) && n.riskTags.includes('switchMissingEnumCase')));
    const color = !outer ? 'var(--blast-inner)' : (hi ? 'var(--red)' : 'var(--blast-outer)');
    const focused = state.focusPath && norm(n.path) === norm(state.focusPath);
    el('line', { x1: cx, y1: cy, x2: nx, y2: ny, stroke: color, 'stroke-width': hi ? '1.4' : '1.2', 'stroke-dasharray': outer ? '4 3' : null, opacity: outer ? '0.78' : '0.68' }, layerEdges);

    const label = trunc(n.displayName || baseName(n.path), 22), bw = Math.max(96, label.length * 6.6 + (n.isTestFile ? 28 : 20));
    const tip = `${n.tooltip || `${outer ? 'Ring 2 (untouched)' : 'Ring 1 (changed)'} · ${n.path}`}${n.snippet ? '\n' + trunc(n.snippet, 88) : ''}\nClick to open exact file:line (detour)`;
    const g = el('g', { class: 'svg-node' + (focused ? ' focused' : ''), 'data-tip': tip }, layerNodes);
    g.addEventListener('click', () => {
      if (!suppressClick && n.anchor) post({ type: 'openCode', path: n.anchor.path, line: n.anchor.line || 0, col: n.anchor.col || 0, pushDetour: true });
    });
    el('rect', { class: 'node-box', x: nx - bw / 2, y: ny - 13, width: bw, height: 26, rx: 4, fill: outer ? 'var(--editor-bg)' : 'var(--surface-bg)', stroke: focused ? 'var(--accent)' : color, 'stroke-width': hi || focused ? '1.45' : '1.15', 'stroke-dasharray': outer ? '4 3' : null }, g);
    el('text', { x: nx + (n.isTestFile ? 5 : 0), y: ny + 4, 'text-anchor': 'middle', 'font-size': '11', 'font-weight': hi ? '600' : '400', fill: color }, g).textContent = label;
    if (n.isTestFile) el('circle', { cx: nx - bw / 2 + 9, cy: ny, r: 2.6, fill: color }, g);
  }

  // ------------------------------------------------------------------ F6: Runtime Sequence Diff
  function renderSequence() {
    const diff = state.sequence && state.sequence.diff;
    const actors = diff && Array.isArray(diff.actors) ? diff.actors : [];
    const rawEdges = diff && Array.isArray(diff.edges) ? diff.edges : [];
    if (!diff || (!actors.length && !rawEdges.length)) { showEmpty('No call sequence diff available'); seqHud(diff); return; }
    hideEmpty();

    const edges = state.seqChangesOnly ? rawEdges.filter((e) => e.kind !== 'unchanged') : rawEdges;
    const colGap = 166, padLeft = 86, topY = 28, headerH = 28, rowStart = 92, rowStep = 56;
    const bottomY = Math.max(rowStart + Math.max(1, edges.length) * rowStep + 26, 260), axMap = new Map();

    actors.forEach((a, i) => {
      const aid = actorId(a.id), ax = padLeft + i * colGap, lbl = trunc(a.name || aid, 18), bw = Math.max(106, lbl.length * 6.8 + 20), entry = i === 0;
      axMap.set(aid, ax);
      const ag = el('g', { class: a.path ? 'svg-node' : '', 'data-tip': `${a.name}${a.path ? `\n${a.path}\nClick to open file` : ''}` }, layerNodes);
      if (a.path) ag.addEventListener('click', () => { if (!suppressClick) post({ type: 'openCode', path: a.path, line: 0, col: 0, pushDetour: false }); });
      el('line', { x1: ax, y1: topY + headerH, x2: ax, y2: bottomY, stroke: 'var(--border)', 'stroke-width': '1', 'stroke-dasharray': '4 4' }, layerUnder);
      el('rect', { class: 'node-box', x: ax - bw / 2, y: topY, width: bw, height: headerH, rx: 4, fill: 'var(--surface-bg)', stroke: entry ? 'var(--accent)' : 'var(--border)', 'stroke-width': entry ? '1.3' : '1' }, ag);
      el('text', { x: ax, y: topY + 18, 'text-anchor': 'middle', 'font-size': '11', 'font-weight': entry ? '600' : '400', fill: entry ? 'var(--fg-strong)' : 'var(--fg)' }, ag).textContent = lbl;
    });

    const totalW = Math.max(480, padLeft * 2 + Math.max(0, actors.length - 1) * colGap + 80);
    edges.forEach((e, i) => {
      const x1 = axMap.has(actorId(e.from)) ? axMap.get(actorId(e.from)) : padLeft;
      const x2 = axMap.has(actorId(e.to)) ? axMap.get(actorId(e.to)) : x1, y = rowStart + i * rowStep;
      const add = e.kind === 'added', del = e.kind === 'removedOrShortCircuited';
      const color = add ? 'var(--seq-added)' : (del ? 'var(--seq-removed)' : 'var(--fg-muted)');
      const marker = add ? 'url(#arr-seq-added)' : (del ? 'url(#arr-seq-removed)' : 'url(#arr-seq-unchanged)');
      const prefix = add ? '+ ' : (del ? '- ' : '');
      const loc = e.location ? `\n${e.location.path}:${(e.location.line || 0) + 1} · Click to open in CodeView` : '';
      const focused = state.focusPath && e.location && norm(e.location.path) === norm(state.focusPath) && (state.focusLine === null || Math.abs((e.location.line || 0) - state.focusLine) <= 2);

      const rg = el('g', { class: 'seq-edge-row' + (focused ? ' focused' : ''), 'data-tip': `${e.detailTooltip || (prefix + e.label)}${loc}` }, layerEdges);
      if (e.location) rg.addEventListener('click', () => { if (!suppressClick) post({ type: 'openCode', path: e.location.path, line: e.location.line || 0, col: e.location.col || 0, pushDetour: false }); });
      el('rect', { class: 'seq-row-bg', x: 16, y: y - 22, width: totalW - 32, height: 36, rx: 3, fill: focused ? 'var(--accent-soft)' : 'transparent' }, rg);

      if (Math.abs(x2 - x1) < 2) {
        const d = `M ${x1} ${y - 6} C ${x1 + 48} ${y - 6}, ${x1 + 48} ${y + 14}, ${x1 + 6} ${y + 14}`;
        el('path', { class: 'seq-arrow', d, fill: 'none', stroke: color, 'stroke-width': add || del ? '1.8' : '1.4', 'stroke-dasharray': del ? '5 3' : null, 'marker-end': marker }, rg);
        el('text', { x: x1 + 10, y: y - 10, class: 'code-mono', fill: color, 'text-decoration': del ? 'line-through' : null }, rg).textContent = trunc(prefix + (e.label || ''), 36);
      } else {
        el('line', { class: 'seq-arrow', x1, y1: y, x2: x2 - (x2 > x1 ? 6 : -6), y2: y, stroke: color, 'stroke-width': add || del ? '1.8' : '1.4', 'stroke-dasharray': del ? '5 3' : null, 'marker-end': marker }, rg);
        el('text', { x: Math.min(x1, x2) + 10, y: y - 8, class: 'code-mono', fill: color, 'text-decoration': del ? 'line-through' : null }, rg).textContent = trunc(prefix + (e.label || ''), Math.max(16, Math.floor((Math.abs(x2 - x1) - 18) / 6.5)));
      }
    });

    state.bounds = { minX: 12, minY: 16, width: totalW, height: bottomY };
    if (diff.entryLabel) { const ep = hEl('span', 'hud-pill static-pill', `Entry method: ${diff.entryLabel}`); ep.textContent = trunc(diff.entryLabel, 36); hudTl.appendChild(ep); }
    seqHud(diff);
  }

  function seqHud(diff) {
    if (diff) {
      const st = hEl('span', 'hud-pill static-pill', `Added: ${diff.addedCount || 0}\nRemoved / short-circuited: ${diff.removedCount || 0}\nUnchanged: ${diff.unchangedCount || 0}`);
      for (const [cls, txt] of [['stat-add', `+${diff.addedCount || 0}`], ['stat-del', `-${diff.removedCount || 0}`], ['stat-eq', `=${diff.unchangedCount || 0}`]]) {
        const s = hEl('span', cls); s.textContent = txt; st.appendChild(s);
      }
      hudBl.appendChild(st);
      const cb = hEl('button', 'hud-icon-btn' + (state.seqChangesOnly ? ' active' : ''), state.seqChangesOnly ? 'Showing changed calls only · Click to show all' : 'Hide unchanged calls (diff only)');
      cb.appendChild(icon(12, 'filter')); cb.addEventListener('click', () => { state.seqChangesOnly = !state.seqChangesOnly; render(); }); hudBl.appendChild(cb);
    }
    const imp = hEl('button', 'hud-icon-btn', 'Import before/after .rove-trace.json files');
    imp.appendChild(icon(12, 'folder')); imp.addEventListener('click', () => post({ type: 'importTrace' })); hudBl.appendChild(imp);

    const src = (diff && diff.source) || { kind: 'staticInferred', precision: 'syntax' }, isTrace = src.kind === 'recordedTrace';
    const tip = isTrace
      ? `Data source: Recorded runtime trace (.rove-trace.json)\nBefore: ${src.beforePath || ''}\nAfter: ${src.afterPath || ''}\nClick to import a different trace pair`
      : `Data source: Static call-graph inference (${src.precision || 'syntax'})\nDerived from Git before/after AST + Roslyn (not runtime execution)\nClick to import .rove-trace.json for recorded runtime diff`;
    const pill = hEl('button', 'hud-pill', tip);
    pill.appendChild(icon(11, isTrace ? 'beaker' : 'pulse', isTrace ? 'var(--green)' : 'var(--amber)'));
    const sp = document.createElement('span'); sp.textContent = isTrace ? 'Trace' : 'Static'; pill.appendChild(sp);
    pill.addEventListener('click', () => post({ type: 'importTrace' })); hudBr.appendChild(pill);
  }

  // ------------------------------------------------------------------ Native Rove Hover Tooltip
  let tipTimer = null, tipTarget = null;
  const hideTip = () => { clearTimeout(tipTimer); tipTarget = null; tipEl.classList.remove('show'); };
  const placeTip = (x, y) => {
    const pad = 10, r = tipEl.getBoundingClientRect();
    let left = x + 12, top = y + 16;
    if (left + r.width > window.innerWidth - pad) left = Math.max(pad, x - r.width - 10);
    if (top + r.height > window.innerHeight - pad) top = Math.max(pad, y - r.height - 10);
    tipEl.style.left = `${left}px`; tipEl.style.top = `${top}px`;
  };
  document.addEventListener('mouseover', (e) => {
    if (drag) return;
    const t = e.target && e.target.closest ? e.target.closest('[data-tip]') : null;
    if (!t) return;
    tipTarget = t; clearTimeout(tipTimer);
    const cx = e.clientX, cy = e.clientY;
    tipTimer = setTimeout(() => {
      if (tipTarget !== t) return;
      const txt = t.getAttribute('data-tip'); if (!txt) return;
      tipEl.textContent = txt; tipEl.classList.add('show'); placeTip(cx, cy);
    }, 120);
  });
  document.addEventListener('mousemove', (e) => { if (tipEl.classList.contains('show')) placeTip(e.clientX, e.clientY); });
  document.addEventListener('mouseout', (e) => {
    const t = e.target && e.target.closest ? e.target.closest('[data-tip]') : null;
    if (!t || (e.relatedTarget && t.contains(e.relatedTarget))) return;
    hideTip();
  });

  render();
  post({ type: 'ready' });
})();
