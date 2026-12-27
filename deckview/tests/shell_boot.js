// The whole shell script must boot: run ui.html's <script> end to
// end against DOM stubs and prove it reaches start(), opens the
// deck websocket, and wires the header controls.
//
// Why: the declutter bundle (26 Dec 2026) called applyDialButtons()
// during script load, which called the hoisted applyZoom() before
// `let userZoom` was initialised — a TDZ ReferenceError that killed
// the rest of the script. The header rendered, but the deck stayed
// blank and every button was dead, on the PC and on a paired
// tablet. Block-extraction tests cannot see load-order failures;
// only executing the shipped script top to bottom can.
//
// The stub is seeded from the ids actually present in the markup
// and returns null for unknown ids, like a real browser: a renamed
// id in the markup (or a typo'd $('…') in the script) throws here
// instead of blanking the deck for the tester.
//
// Run by the deckview Rust tests; `node deckview/tests/shell_boot.js`
// also works.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

// CRLF-normalize: Windows CI checkouts give ui.html CRLF endings.
const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'ui.html'), 'utf8')
  .replace(/\r\n?/g, '\n');
const match = html.match(/<script>([\s\S]*)<\/script>/);
assert.ok(match, 'ui.html script block not found');
const script = match[1];
const markup = html.slice(0, match.index);
const markupIds = new Set([...markup.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]));
const hiddenIds = new Set([...markup.matchAll(/<[^>]* id="([^"]+)"[^>]*\bhidden\b[^>]*>/g)]
  .map((m) => m[1]));
assert.ok(markupIds.size > 30, 'markup ids parsed: ' + markupIds.size);

// Header grouping (tester, 26 Dec 2026): the admin cluster sits on the
// right in one run — App settings, Pair device, Restart plugin,
// Revoke devices, Edit layout, Reset layout, status. Edit layout is
// directly next to Reset layout, with nothing between them, and App
// settings is in the right-hand group, not stranded in the middle
// next to Fullscreen. On a paired LAN device Telemetry and the
// admin-only buttons are hidden, so App settings lands right after
// Fullscreen there, with no Edit layout. Reset is labelled for its
// true scope.
{
  const order = ['id="pages"', 'id="zoom"', 'id="fit"', 'id="fullscreen"',
    'id="demo"', 'id="app-settings"', 'id="pair-tablet"',
    'id="restart"', 'id="revoke"', 'id="edit-layout"', 'id="reset"',
    'id="status"']
    .map((needle) => markup.indexOf(needle));
  assert.ok(order.every((i) => i >= 0), 'header ids present: ' + order);
  assert.deepStrictEqual([...order].sort((a, b) => a - b), order,
    'admin cluster right: App settings, Pair device, Restart plugin, ' +
    'Revoke devices, Edit layout, Reset layout, status');
  // Exact header id sequence: catches any control inserted into the
  // cluster (the 26 Dec audit miss was Edit layout separated from
  // Reset layout by Pair/Restart/Revoke while a looser order check
  // still passed).
  const header = markup.match(/<header>([\s\S]*?)<\/header>/);
  assert.ok(header, 'header markup present');
  const headerIds = [...header[1].matchAll(/ id="([^"]+)"/g)].map((m) => m[1]);
  assert.deepStrictEqual(headerIds,
    ['profile-button', 'pages', 'zoom', 'zoom-label', 'fit', 'fullscreen',
      'telemetry-wrap', 'demo', 'demo-unknown', 'app-settings',
      'pair-tablet', 'restart', 'revoke', 'edit-layout', 'reset', 'status'],
    'exact header order, Edit layout directly before Reset layout');
  // Adjacency in the rendered markup: the Edit layout button is
  // immediately followed by the Reset layout button.
  assert.ok(/id="edit-layout"[^>]*>Edit layout<\/button>\s*<button id="reset"/.test(markup),
    'Edit layout button directly adjacent to Reset layout button');
  // LAN exception: Telemetry wrap and admin-only buttons hidden, so
  // the visible run is Fullscreen then App settings, no Edit layout.
  assert.ok(markup.includes(
    'body:not(.admin) #telemetry-wrap, body:not(.admin) #status { display: none; }'),
    'LAN hides Telemetry, so App settings follows Fullscreen there');
  assert.ok(markup.includes('body:not(.admin) .admin-only { display: none !important; }'),
    'LAN hides admin-only buttons including Edit layout');
  for (const id of ['edit-layout', 'pair-tablet', 'restart', 'revoke', 'reset']) {
    assert.ok(markup.includes('id="' + id + '" class="admin-only"'),
      id + ' is admin-only');
  }
  assert.ok(!markup.includes('id="app-settings" class="admin-only"'),
    'App settings stays visible on LAN devices');
  // Sentence case in the cluster (page tabs keep proper names).
  for (const label of ['>App settings</button>', '>Edit layout</button>',
    '>Pair device</button>', '>Restart plugin</button>',
    '>Revoke devices</button>', '>Reset layout</button>']) {
    assert.ok(markup.includes(label), 'sentence case label ' + label);
  }
  assert.ok(markup.includes('>Reset layout</button>'),
    'reset button labelled Reset layout');
  assert.ok(!markup.includes('Reset edits'), 'old Reset edits label gone');
  assert.ok(markup.includes('App settings and theme are kept'),
    'reset tooltip states app settings/theme kept');
  assert.ok(script.includes('App settings and theme are kept.'),
    'reset confirm states app settings/theme kept');
  assert.ok(markup.includes('body.admin header { flex-wrap: wrap;'),
    'admin header wraps, never off-screen');
  assert.ok(markup.includes('header .pages { order: 5; flex-basis: 100%; }'),
    'narrow header pages take own full row, scoped off fullscreen bar');
  assert.ok(markup.includes('id="edit-layout" class="admin-only"'),
    'Edit layout hidden on paired LAN devices, admin PC only');
  assert.ok(!markup.includes('Global Plugin Settings'),
    'sentence case: no Global Plugin Settings');
  assert.ok(script.includes('requestAnimationFrame(() => { measureDeck(); applyZoom(); })'),
    'Fit/settings/dial toggle refit after layout settles');
  assert.ok(markup.includes('id="keep-awake"'), 'keep screen awake toggle present');
  assert.ok(script.includes("navigator.wakeLock.request('screen')"),
    'wake lock requested');
  // LAN HTTP: Wake Lock API absent (secure contexts only), so the
  // silent-video fallback must exist and status must stay truthful.
  assert.ok(script.includes('data:video/mp4;base64,'),
    'silent wake video embedded');
  assert.ok(script.includes('wakeVideoFallback'),
    'video fallback when Wake Lock absent/refused');
  assert.ok(script.includes('Wake Lock needs HTTPS; this LAN address is HTTP'),
    'wake status explains HTTP LAN fallback');
  assert.ok(script.includes('on iPad set Auto-Lock to Never, or Guided Access with Display Auto-Lock set to Never'),
    'wake guidance if tap/video still dims');
  assert.ok(markup.includes('body.admin #app-settings { margin-left: auto; }'),
    'admin cluster hard right, LAN App settings stays after Fullscreen');
  assert.ok(markup.includes('body.admin .status { margin-left: 0; }'),
    'one auto margin only, status does not split the admin cluster');
  assert.ok(script.includes('wakeGen++'), 'wake toggle bumps generation');
  assert.ok(script.includes('lock.released'),
    'released wake sentinel never claimed as held');
  assert.ok(script.includes('the browser refused Wake Lock'),
    'wake status reason matches actual cause');
  assert.ok(!markup.includes('Pair tablet'), 'Pair device, not Pair tablet');
  assert.ok(markup.includes('tablet, phone or laptop'),
    'pair wording covers tablet, phone and laptop');
  assert.ok(script.includes('!e.repeat && !editMode'),
    'dial keyboard ignores auto-repeat');
  assert.ok(markup.includes('button:focus-visible'), 'focus visible style');
  assert.ok(markup.includes(
    'padding: 6px 6px 6px max(104px, calc(env(safe-area-inset-left) + 96px))'),
    'fullscreen bar left inset clears iPad close overlay and Flight tab');
}

// Minimal element stub: every property the script touches at load
// time, permissive about the rest.
function element(id) {
  return {
    id: id || '', children: [], childNodes: [], dataset: {},
    style: { setProperty() {} },
    classList: {
      _set: new Set(),
      add(c) { this._set.add(c); },
      remove(c) { this._set.delete(c); },
      toggle(c, on) { if (on) this._set.add(c); else this._set.delete(c); },
      contains(c) { return this._set.has(c); },
    },
    _text: '',
    get textContent() { return this._text; },
    set textContent(v) { this._text = v; if (v === '') this.children = []; },
    value: '', checked: false, hidden: false, disabled: false,
    offsetWidth: 0, offsetHeight: 0, clientWidth: 800, clientHeight: 600,
    scrollWidth: 800, scrollHeight: 600, scrollLeft: 0, scrollTop: 0,
    _listeners: {},
    addEventListener(type, fn) { (this._listeners[type] ||= []).push(fn); },
    removeEventListener(type, fn) {
      const list = this._listeners[type] || [];
      const i = list.indexOf(fn); if (i >= 0) list.splice(i, 1);
    },
    appendChild(child) { this.children.push(child); return child; },
    append(...kids) { this.children.push(...kids); },
    removeChild(child) { return child; }, remove() {},
    setAttribute(name, value) { this[name] = value; },
    getAttribute() { return null; },
    querySelector() { return element(); },
    querySelectorAll() { return []; },
    closest() { return null; },
    focus() {}, click() { if (this.onclick) this.onclick(); }, scrollIntoView() {},
    getBoundingClientRect() { return { width: 200, height: 100, left: 0, top: 0 }; },
    setPointerCapture() {}, releasePointerCapture() {},
  };
}

async function boot(whoami, options = {}) {
  const byId = new Map();
  const documentStub = {
    body: element('body'),
    documentElement: element('html'),
    fullscreenElement: null,
    visibilityState: 'visible', hidden: false, activeElement: null,
    _listeners: {},
    getElementById(id) {
      // Slot elements are created by build() with slot-<key>
      // ids, like a real browser's live DOM.
      if (id.startsWith('slot-')) {
        const find = (el) => {
          if (!el) return null;
          if (el.id === id) return el;
          for (const child of el.children || []) {
            const hit = find(child);
            if (hit) return hit;
          }
          return null;
        };
        return find(byId.get('deck'));
      }
      if (!markupIds.has(id)) return null;  // like a real browser
      if (!byId.has(id)) {
        const el = element(id);
        el.hidden = hiddenIds.has(id);
        byId.set(id, el);
      }
      return byId.get(id);
    },
    querySelector() { return element(); },
    querySelectorAll() { return []; },
    createElement(tag) {
      if (tag === 'video' && options.video) return options.video;
      return element();
    },
    createElementNS() { return element(); },
    addEventListener(type, fn) { (this._listeners[type] ||= []).push(fn); },
    removeEventListener() {},
  };
  const timers = new Map();
  let nextTimer = 1;
  const fakeSetTimeout = (fn, ms) => {
    const id = nextTimer++; timers.set(id, { fn, ms }); return id;
  };
  const fakeClearTimeout = (id) => timers.delete(id);
  const storage = new Map(Object.entries(options.storage || {}));
  const sockets = [];
  class WebSocketStub {
    constructor(url) { this.url = url; this.readyState = 0; this.sent = []; sockets.push(this); }
    send(data) { this.sent.push(data); }
    close() {}
  }
  const sandbox = {
    console,
    document: documentStub,
    localStorage: {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k),
    },
    location: {
      protocol: 'http:', host: 'localhost:8642', hostname: 'localhost',
      port: '8642', origin: 'http://localhost:8642', hash: '', search: '',
      pathname: '/', reload() {}, ...(options.location || {}),
    },
    history: { replaceState(_state, _title, url) {
      if (typeof url === 'string') {
        const i = url.indexOf('#');
        sandbox.location.hash = i >= 0 ? url.slice(i) : '';
      }
    } },
    navigator: options.navigator || {
      wakeLock: { request: async () => ({ released: false, addEventListener() {} }) },
    },
    WebSocket: WebSocketStub,
    Image: class { },
    URLSearchParams,
    requestAnimationFrame: () => 0,
    setTimeout: fakeSetTimeout, clearTimeout: fakeClearTimeout,
    setInterval: () => 0, clearInterval,
    confirm: () => false,
    fetch: async (url, init) => {
      if (url === '/whoami') return { ok: true, json: async () => whoami };
      if (options.fetch) return options.fetch(url, init);
      assert.fail('unexpected fetch at boot: ' + url);
    },
    _windowListeners: {},
    performance: { now: () => 100000 },
  };
  sandbox.window = sandbox;
  sandbox.window.matchMedia = () => ({ matches: false });
  sandbox.window.addEventListener = (type, fn) => {
    (sandbox._windowListeners[type] ||= []).push(fn);
  };
  sandbox.window.ResizeObserver = class { observe() {} };
  sandbox.window.visualViewport = null;
  vm.createContext(sandbox);
  // The boot itself: any load-order throw (TDZ, missing element,
  // renamed id) fails here with the real error.
  vm.runInContext(script, sandbox, { filename: 'ui.html<script>' });
  // Let start()'s /whoami fetch settle.
  await new Promise((resolve) => setTimeout(resolve, 20));
  const fireTimers = (ms) => {
    for (const [id, t] of [...timers]) {
      if (ms === undefined || t.ms === ms) { timers.delete(id); t.fn(); }
    }
  };
  return { byId, documentStub, sockets, storage, sandbox, timers, fireTimers };
}

(async () => {
  // Paired admin, like the tester's gaming-PC browser.
  const admin = await boot({ paired: true, admin: true });
  assert.strictEqual(admin.sockets.length, 1,
    'start() opened exactly one deck websocket, got ' + admin.sockets.length);
  assert.ok(admin.sockets[0].url.endsWith('/ws'),
    'websocket targets /ws: ' + admin.sockets[0].url);
  assert.ok(admin.documentStub.body.classList.contains('admin'),
    'paired admin body class applied');

  // Header controls wired after the dial-settings block (the part
  // of the script the TDZ throw used to amputate).
  for (const id of ['profile-button', 'edit-layout', 'app-settings',
    'fit', 'fs-fit', 'fullscreen', 'fs-exit', 'demo', 'pair-tablet',
    'restart', 'revoke', 'reset']) {
    const el = admin.byId.get(id);
    assert.ok(el, '#' + id + ' was looked up at boot');
    const handler = el.onclick || el.onchange || el.oninput;
    assert.strictEqual(typeof handler, 'function',
      '#' + id + ' has a wired handler');
  }
  assert.strictEqual(typeof admin.byId.get('zoom').oninput, 'function',
    'zoom slider wired');
  // Reset layout: confirm-cancel sends nothing, confirm sends reset.
  admin.sockets[0].readyState = 1;
  admin.sandbox.confirm = () => false;
  admin.byId.get('reset').onclick();
  assert.strictEqual(admin.sockets[0].sent.length, 0,
    'reset cancel sends nothing');
  admin.sandbox.confirm = () => true;
  admin.byId.get('reset').onclick();
  assert.deepStrictEqual(admin.sockets[0].sent.map((d) => JSON.parse(d)),
    [{ t: 'reset' }], 'reset confirm sends exactly one reset');
  assert.strictEqual(admin.byId.get('controls').hidden, true,
    'dial button row hidden by default');

  // Dial-buttons toggle: shows the row, persists, and refits the
  // deck (applyZoom side-effect on the zoom label). Guards the
  // zoomReady flag's second half: if `zoomReady = true` is lost,
  // the toggle silently stops refitting.
  const toggle = admin.byId.get('dial-buttons');
  assert.strictEqual(typeof toggle.onchange, 'function',
    'dial-buttons toggle wired');
  admin.byId.get('zoom-label').textContent = 'stale';
  toggle.checked = true;
  toggle.onchange();
  assert.strictEqual(admin.byId.get('controls').hidden, false,
    'toggle shows the dial button row');
  assert.strictEqual(admin.storage.get('voidglass-touch-dial-buttons'), '1',
    'toggle persists on');
  assert.strictEqual(admin.byId.get('zoom-label').textContent, '100%',
    'toggle refits the deck (zoom label refreshed)');
  toggle.checked = false;
  toggle.onchange();
  assert.strictEqual(admin.byId.get('controls').hidden, true,
    'toggle hides the dial button row again');
  assert.strictEqual(admin.storage.get('voidglass-touch-dial-buttons'), '0',
    'toggle persists off');

  // Paired LAN tablet: websocket opens, no admin class, no pair form.
  const lan = await boot({ paired: true, admin: false });
  assert.strictEqual(lan.sockets.length, 1, 'LAN boot opens the websocket');
  assert.ok(!lan.documentStub.body.classList.contains('admin'),
    'LAN boot has no admin class');
  assert.strictEqual(lan.documentStub.getElementById('pair').hidden, true,
    'LAN boot does not show the pair form');

  // Unpaired device: no websocket, pair form shown.
  const unpaired = await boot({ paired: false, admin: false });
  assert.strictEqual(unpaired.sockets.length, 0,
    'unpaired boot opens no websocket');
  assert.strictEqual(unpaired.byId.get('pair').hidden, false,
    'unpaired boot shows the pair form');

  // --- gesture / telemetry / QR / edit-retry regressions -------------
  // Drive the shipped script with a real snapshot, pointer events and
  // fake timers; assert on the exact websocket messages it sends.
  const tick = () => new Promise((resolve) => setTimeout(resolve, 20));
  function snapshot(gen, slotSettings) {
    return {
      t: 'snapshot', generation: gen, mode_rev: 1,
      profiles: [{ name: 'P', columns: 2, rows: 1, dials: 1,
        pages: [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }] }],
      view: { profile: 0, page: 'a', folder: 0 },
      deck: { columns: 2, rows: 1, dials: 1, dialGrid: 0 },
      slots: [
        { key: 'k:0,0', uuid: 'x.trigger', context: 'ctx-1', input_rev: gen,
          binding: (slotSettings || { action_name: 'v_lights' }).action_name,
          settings: slotSettings || { action_name: 'v_lights' },
          plugin: false, name: 'Lights', column: 0, row: 0, controller: 'Keypad' },
        { key: 'e:0', uuid: 'x.encoder', context: 'ctx-e', input_rev: 100 + gen, binding: '', settings: {},
          plugin: false, name: 'Dial', column: 0, row: 0, controller: 'Encoder' },
      ],
      globals: { demo_mode: 'off' }, plugin: 'running', pluginPath: '',
      log: [], device: '', info: {}, theme: null,
      actions: [{ uuid: 'x.trigger', name: 'Trigger', description: '',
        controllers: ['Keypad'], icon: null }],
    };
  }
  async function freshDeck(options) {
    const ctx = await boot({ paired: true, admin: true }, options);
    const socket = ctx.sockets[0];
    socket.readyState = 1;
    if (socket.onopen) socket.onopen();
    const receive = (message) =>
      socket.onmessage({ data: JSON.stringify(message) });
    receive(snapshot(1));
    socket.sent.length = 0;
    const deck = ctx.byId.get('deck');
    const els = () => {
      const keys = deck.children[deck.children.length - 2];
      const strip = deck.children[deck.children.length - 1];
      const controls = ctx.byId.get('controls');
      const group = controls.children[controls.children.length - 1];
      const pages = ctx.byId.get('pages');
      return {
        key: keys.children[0], panel: strip.children[0],
        push: group.children.find((c) => c.textContent === 'Push'),
        pageB: pages.children[pages.children.length - 1],
      };
    };
    const sent = () => socket.sent.map((d) => JSON.parse(d));
    const dispatch = (el, type, event = {}) => {
      const e = { pointerId: 1, button: 0, altKey: false,
        clientX: 10, clientY: 10, preventDefault() {}, target: el, ...event };
      for (const fn of [...(el._listeners[type] || [])]) fn(e);
    };
    const fireWindow = (type) => {
      for (const fn of [...(ctx.sandbox._windowListeners[type] || [])]) fn({});
    };
    const fireDocument = (type, event = {}) => {
      for (const fn of [...(ctx.documentStub._listeners[type] || [])]) fn(event);
    };
    return { ...ctx, socket, receive, els, sent, dispatch, fireWindow, fireDocument };
  }

  { // B1: rebuild during the 120ms window retires the gesture.
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'pointerdown');
    d.receive(snapshot(2, { action_name: 'v_doors' }));
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key'), [],
      'B1: press started before a rebuild must not land on the new deck');
  }
  { // B1: a generation bump alone never re-stamps the gesture.
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'pointerdown');
    d.receive({ t: 'generation', generation: 2 });
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    const keys = d.sent().filter((m) => m.t === 'key');
    assert.deepStrictEqual(keys, [],
      'B01: a generation move without its slot retires the gesture, got ' + JSON.stringify(keys));
  }
  { // B1: page switch and disconnect retire a pending press.
    const d = await freshDeck();
    const { key, pageB } = d.els();
    d.dispatch(key, 'pointerdown');
    pageB.onclick();
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key'), [],
      'B1: page switch retires the pending press');
    assert.ok(d.sent().some((m) => m.t === 'view'), 'view still sent');

    const d2 = await freshDeck();
    const key2 = d2.els().key;
    d2.dispatch(key2, 'pointerdown');
    d2.socket.onclose();
    d2.fireTimers(120);
    d2.dispatch(key2, 'pointerup');
    assert.deepStrictEqual(d2.sent().filter((m) => m.t === 'key'), [],
      'B1: disconnect retires the pending press');
  }
  { // H1: blur / hidden / capture loss cancel holds truthfully.
    const d = await freshDeck();
    const { key, panel } = d.els();
    d.dispatch(key, 'pointerdown');
    d.fireTimers(120);  // down sent, hold in flight
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key').map((m) => m.down),
      [true], 'hold down sent');
    d.fireWindow('blur');
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key').map((m) => m.down),
      [true], 'H01: window blur sends no ordinary release');
    assert.strictEqual(d.sent().filter((m) => m.t === 'cancel').length, 1,
      'H01: window blur sends one distinct cancel');
    d.dispatch(key, 'pointerup');
    assert.strictEqual(d.sent().filter((m) => m.t === 'key').length, 1,
      'H01: lift after blur sends nothing');

    const d2 = await freshDeck();
    const key2 = d2.els().key;
    d2.dispatch(key2, 'pointerdown');
    d2.documentStub.visibilityState = 'hidden';
    d2.documentStub.hidden = true;
    d2.fireDocument('visibilitychange');
    d2.fireTimers(120);
    d2.dispatch(key2, 'pointerup');
    assert.deepStrictEqual(d2.sent().filter((m) => m.t === 'key'), [],
      'H1: hiding the page cancels a pending press');

    const d3 = await freshDeck();
    const panel3 = d3.els().panel;
    d3.dispatch(panel3, 'pointerdown');
    d3.dispatch(panel3, 'lostpointercapture');
    d3.fireTimers(500);
    d3.dispatch(panel3, 'pointerup');
    assert.deepStrictEqual(d3.sent().filter((m) => m.t === 'tap'), [],
      'H1: capture loss cancels the dial hold/tap');
    void panel;
  }
  { // M4: vertical / diagonal dial swipes are not taps; scrub still turns.
    const d = await freshDeck();
    const { panel } = d.els();
    d.dispatch(panel, 'pointerdown', { clientX: 100, clientY: 50 });
    d.dispatch(panel, 'pointermove', { clientX: 102, clientY: 95 });
    d.dispatch(panel, 'pointerup', { clientX: 102, clientY: 95 });
    d.fireTimers(500);
    assert.deepStrictEqual(d.sent().filter((m) => ['tap','rotate','key','dial'].includes(m.t)), [], 'M4: vertical swipe sends no input');

    const d2 = await freshDeck();
    const panel2 = d2.els().panel;
    d2.dispatch(panel2, 'pointerdown', { clientX: 100, clientY: 50 });
    d2.dispatch(panel2, 'pointermove', { clientX: 125, clientY: 95 });
    d2.dispatch(panel2, 'pointerup', { clientX: 125, clientY: 95 });
    assert.deepStrictEqual(d2.sent().filter((m) => ['tap','rotate','key','dial'].includes(m.t)), [],
      'M4: vertical-dominant diagonal swipe is not a tap or scrub');

    const d3 = await freshDeck();
    const panel3 = d3.els().panel;
    d3.dispatch(panel3, 'pointerdown', { clientX: 100, clientY: 50 });
    d3.dispatch(panel3, 'pointermove', { clientX: 155, clientY: 58 });
    d3.dispatch(panel3, 'pointerup', { clientX: 155, clientY: 58 });
    assert.ok(d3.sent().some((m) => m.t === 'rotate' && m.gen === 1),
      'horizontal scrub still rotates with the captured generation');
    assert.ok(!d3.sent().some((m) => m.t === 'tap'), 'scrub is not a tap');
  }
  { // B1/H1: dial Push held across a rebuild is released, not migrated.
    const d = await freshDeck();
    const { push } = d.els();
    d.dispatch(push, 'pointerdown');
    const pushDown = d.sent().filter((m) => m.t === 'dial');
    assert.strictEqual(pushDown.length, 1, 'push down sent once');
    assert.strictEqual(pushDown[0].gen, 1, 'push down captured gen');
    assert.strictEqual(pushDown[0].mode_rev, 1, 'push down captured mode revision');
    assert.ok(pushDown[0].gesture, 'push down carries its gesture id');
    d.receive(snapshot(2));
    const dials = d.sent().filter((m) => m.t === 'dial');
    assert.deepStrictEqual(dials.map((m) => m.down), [true],
      'H01: rebuild sends no ordinary dial release');
    assert.strictEqual(d.sent().filter((m) => m.t === 'cancel').length, 1,
      'H01: rebuild cancels the push distinctly');
    d.dispatch(push, 'pointerup');
    assert.strictEqual(d.sent().filter((m) => m.t === 'dial').length, 1);
  }
  { // M3: telemetry change is pending, input suspended, banner truthful.
    const d = await freshDeck();
    const demo = d.byId.get('demo');
    demo.value = 'data';
    demo.onchange();
    assert.ok(d.sent().some((m) => m.t === 'globals' &&
      m.globals.demo_mode === 'data'), 'telemetry change sent');
    assert.strictEqual(demo.disabled, true,
      'M3: selector suspended while the change is unconfirmed');
    assert.match(d.byId.get('banner').textContent, /telemetry/i,
      'M3: banner names the pending telemetry change');
    assert.match(d.byId.get('banner').textContent, /paused|confirm/i,
      'M3: banner says input is paused until confirmed');
    const { key } = d.els();
    d.dispatch(key, 'pointerdown');
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key'), [],
      'M3: deck input suspended while telemetry is pending');
    // A stale globals echo carrying the old mode racing the change
    // settles nothing: still pending, selector still suspended on
    // the requested mode, input still paused.
    d.receive({ t: 'globals', mode_rev: 1, globals: { demo_mode: 'off' } });
    assert.strictEqual(demo.disabled, true,
      'M3: stale globals echo does not settle pending telemetry');
    assert.strictEqual(demo.value, 'data',
      'M3: selector still shows the requested mode after a stale echo');
    assert.match(d.byId.get('banner').textContent, /telemetry/i,
      'M3: pending banner stands after a stale echo');
    d.socket.sent.length = 0;
    d.dispatch(key, 'pointerdown');
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.sent().filter((m) => m.t === 'key'), [],
      'M3: input stays paused after a stale globals echo');
    d.receive({ t: 'globals', mode_rev: 2, globals: { demo_mode: 'data' } });
    assert.strictEqual(demo.disabled, false, 'echo re-enables the selector');
    assert.strictEqual(demo.value, 'data');
    assert.match(d.byId.get('banner').textContent, /Demo data/,
      'demo banner after confirmation');
    d.socket.sent.length = 0;
    d.dispatch(key, 'pointerdown');
    d.dispatch(key, 'pointerup');
    assert.ok(d.sent().filter((m) => m.t === 'key').length === 2,
      'input resumes after telemetry confirms');

    // A bound refusal clears pending truthfully: an unrelated
    // refusal settles nothing, the refusal naming the requested
    // mode does, and the echo after it reverts the selector to
    // the mode still in force with input resumed.
    const d3 = await freshDeck();
    const demo3 = d3.byId.get('demo');
    demo3.value = 'deaths';
    demo3.onchange();
    assert.strictEqual(demo3.disabled, true, 'pending before refusal');
    d3.receive({ t: 'refused', why: 'stale page — press ignored' });
    assert.strictEqual(demo3.disabled, true,
      'M3: an unrelated refusal does not settle pending telemetry');
    assert.strictEqual(demo3.value, 'deaths');
    d3.receive({ t: 'refused', demo_mode: 'deaths',
      why: 'plugin-wide settings could not be saved — not changed' });
    assert.strictEqual(demo3.disabled, false,
      'M3: bound refusal clears pending telemetry');
    assert.strictEqual(demo3.value, 'off',
      'M3: selector reverts to the mode still in force');
    assert.match(d3.byId.get('banner').textContent, /not changed/,
      'M3: refusal banner stands, pending banner gone');
    d3.receive({ t: 'globals', mode_rev: 1, globals: { demo_mode: 'off' } });
    assert.strictEqual(demo3.disabled, false, 'echo after refusal is settled');
    assert.strictEqual(demo3.value, 'off');
    d3.socket.sent.length = 0;
    const key3 = d3.els().key;
    d3.dispatch(key3, 'pointerdown');
    d3.dispatch(key3, 'pointerup');
    assert.ok(d3.sent().filter((m) => m.t === 'key').length === 2,
      'M3: input resumes after a bound refusal');

    // A refused/echoed-old mode reverts the selector; connection loss
    // outranks the pending/demo banner.
    const d2 = await freshDeck();
    const demo2 = d2.byId.get('demo');
    demo2.value = 'deaths';
    demo2.onchange();
    d2.socket.onclose();
    assert.match(d2.byId.get('banner').textContent, /Connection lost/,
      'M3: connection loss outranks telemetry pending in the banner');
  }
  { // M2: QR fetch resolving after Close must not reopen; stale refresh loses.
    const pending = [];
    const fetch = () => new Promise((resolve) => pending.push(resolve));
    const qrData = (code) => ({ ok: true, json: async () => ({
            code, url: 'http://x/#pair=' + code, plain_url: 'http://x/',
      qr: null, candidates: [], revision: Number(code), expires_in_ms: 600000,
    }) });
    const d = await freshDeck({ fetch });
    d.byId.get('pair-tablet').onclick();
    d.byId.get('pair-qr-close').onclick();
    pending.shift()(qrData('111111'));
    await tick();
    assert.strictEqual(d.byId.get('pair-qr').hidden, true,
      'M2: QR response after Close does not reopen the panel');
    assert.notStrictEqual(d.documentStub.getElementById('pair-qr-manual').textContent, '111111',
      'M2: discarded QR code is not shown');

    d.byId.get('pair-tablet').onclick();
    pending.shift()(qrData('222222'));
    await tick();
    assert.strictEqual(d.byId.get('pair-qr').hidden, false, 'QR opens');
    assert.strictEqual(d.documentStub.getElementById('pair-qr-manual').textContent, '222222');
    d.byId.get('pair-qr-refresh').onclick();
    d.byId.get('pair-qr-refresh').onclick();
    const [older, newer] = pending.splice(0);
    newer(qrData('444444'));
    await tick();
    assert.strictEqual(d.documentStub.getElementById('pair-qr-manual').textContent, '444444');
    older(qrData('333333'));
    await tick();
    assert.strictEqual(d.documentStub.getElementById('pair-qr-manual').textContent, '444444',
      'M2: stale QR refresh cannot replace the newer code');
  }
  { // M02: two QR panels — open, rotate, use, expiry, stale
    // fetch, broadcast-lag revalidation. A retired code is
    // never left advertised on either panel.
    function qrPanel() {
      const pending = [];
      const fetch = () => new Promise((resolve) => pending.push(resolve));
      return { pending, fetch };
    }
    const qrReply = (code, revision, expires = 600000) => ({
      ok: true,
      json: async () => ({
        code, url: 'http://x/#pair=' + code, plain_url: 'http://x/',
        qr: null, candidates: [], revision, expires_in_ms: expires,
      }),
    });
    const shown = (d) =>
      d.documentStub.getElementById('pair-qr-manual').textContent;
    const a = qrPanel(); const b = qrPanel();
    const da = await freshDeck({ fetch: a.fetch });
    const db = await freshDeck({ fetch: b.fetch });
    // Open both panels on the same code (revision 10).
    da.byId.get('pair-tablet').onclick();
    db.byId.get('pair-tablet').onclick();
    a.pending.shift()(qrReply('101010', 10));
    b.pending.shift()(qrReply('101010', 10));
    await tick();
    assert.strictEqual(shown(da), '101010', 'M02: panel A opens on the code');
    assert.strictEqual(shown(db), '101010', 'M02: panel B opens on the code');
    // Rotate on A: A blanks while loading, then shows the new
    // code; the retirement notice blanks B.
    da.byId.get('pair-qr-refresh').onclick();
    assert.strictEqual(shown(da), '', 'M02: rotation blanks the old code at once');
    a.pending.shift()(qrReply('111111', 11));
    await tick();
    assert.strictEqual(shown(da), '111111', 'M02: rotated code shows on A');
    db.receive({ t: 'pair_code', revision: 11 });
    assert.strictEqual(shown(db), '',
      'M02: rotate notice blanks the other panel');
    // Broadcast-lag revalidation naming the shown revision
    // keeps it; naming a newer one blanks it.
    da.receive({ t: 'pair_code', revision: 11 });
    assert.strictEqual(shown(da), '111111',
      'M02: lag revalidation of the shown revision keeps the code');
    // Use: the code is consumed elsewhere, notice blanks A.
    da.receive({ t: 'pair_code', revision: 12 });
    assert.strictEqual(shown(da), '', 'M02: use notice blanks the panel');
    // Expiry: reopen on revision 13 with a short lifetime,
    // the expiry timer blanks it.
    da.byId.get('pair-tablet').onclick();
    a.pending.shift()(qrReply('131313', 13, 5000));
    await tick();
    assert.strictEqual(shown(da), '131313');
    // Transit is deducted from the lifetime (round3 M2), so
    // the expiry timer is a little under 5000 ms: fire all.
    da.fireTimers();
    assert.strictEqual(shown(da), '', 'M02: expiry blanks the panel');
    // Stale fetch: notice for revision 14 arrives while the
    // panel is blank/loading; the fetch then delivers the
    // retired revision 13 code and must be discarded.
    da.byId.get('pair-tablet').onclick();
    da.receive({ t: 'pair_code', revision: 14 });
    a.pending.shift()(qrReply('131313', 13));
    await tick();
    assert.strictEqual(shown(da), '',
      'M02: stale fetch after a notice is discarded, never shown');
    // A fresh fetch at the latest revision shows again.
    da.byId.get('pair-qr-refresh').onclick();
    a.pending.shift()(qrReply('141414', 14));
    await tick();
    assert.strictEqual(shown(da), '141414',
      'M02: current code shows after the stale fetch was discarded');
  }
  { // M1: QR blank on socket close, reconnect revalidation by
    // admin join epoch+revision, restart-safe epoch reset.
    const pending = [];
    const fetch = () => new Promise((resolve) => pending.push(resolve));
    const qrReply = (code, revision, epoch) => ({
      ok: true,
      json: async () => ({
        code, url: 'http://x/#pair=' + code, plain_url: 'http://x/',
        qr: null, candidates: [], revision, epoch, expires_in_ms: 600000,
      }),
    });
    const d = await freshDeck({ fetch });
    const shown = () =>
      d.documentStub.getElementById('pair-qr-manual').textContent;
    d.byId.get('pair-tablet').onclick();
    pending.shift()(qrReply('141414', 14, 'epoch-a'));
    await tick();
    assert.strictEqual(shown(), '141414', 'M1: panel opens on epoch A rev 14');
    // Socket close blanks at once; a fetch in flight resolving
    // after the close is discarded, never shown.
    d.byId.get('pair-qr-refresh').onclick();
    d.socket.onclose();
    assert.strictEqual(shown(), '', 'M1: socket close blanks the QR panel');
    pending.shift()(qrReply('151515', 15, 'epoch-a'));
    await tick();
    assert.strictEqual(shown(), '',
      'M1: fetch resolving after close does not revive a code');
    // Reconnect: admin join snapshot revalidates (rev 15), then
    // a fresh fetch at that revision shows (positive control).
    d.receive({ ...snapshot(2), pair_code: { epoch: 'epoch-a', revision: 15 } });
    assert.strictEqual(shown(), '', 'M1: reconnect snapshot keeps panel blank');
    d.byId.get('pair-qr-refresh').onclick();
    pending.shift()(qrReply('151515', 15, 'epoch-a'));
    await tick();
    assert.strictEqual(shown(), '151515', 'M1: current code shows after reconnect');
    // Snapshot naming the shown revision keeps it; naming a
    // newer one (missed retirement) blanks it.
    d.receive({ ...snapshot(3), pair_code: { epoch: 'epoch-a', revision: 15 } });
    assert.strictEqual(shown(), '151515',
      'M1: matching join revalidation keeps the code');
    d.receive({ ...snapshot(4), pair_code: { epoch: 'epoch-a', revision: 16 } });
    assert.strictEqual(shown(), '',
      'M1: join snapshot mismatch blanks the retired code');
    // Server restart: new epoch, revision restarted at 1. The
    // remembered latest (16) must not discard the fresh fetch.
    d.receive({ t: 'pair_code', epoch: 'epoch-b', revision: 1 });
    d.byId.get('pair-qr-refresh').onclick();
    pending.shift()(qrReply('010101', 1, 'epoch-b'));
    await tick();
    assert.strictEqual(shown(), '010101',
      'M1: restarted epoch rev 1 fetch shows, not discarded as stale');
    // Stale old-epoch fetch resolving after another restart
    // notice is discarded.
    d.byId.get('pair-qr-refresh').onclick();
    d.receive({ t: 'pair_code', epoch: 'epoch-c', revision: 1 });
    assert.strictEqual(shown(), '', 'M1: restart notice blanks the panel');
    pending.shift()(qrReply('020202', 2, 'epoch-b'));
    await tick();
    assert.strictEqual(shown(), '',
      'M1: old-epoch fetch after restart notice is discarded');
    d.byId.get('pair-qr-refresh').onclick();
    pending.shift()(qrReply('030303', 1, 'epoch-c'));
    await tick();
    assert.strictEqual(shown(), '030303',
      'M1: new epoch code shows after the stale fetch');
  }
  { // QR use blanks every code (tester, 27 Dec 2026): scanning a
    // fresh QR on an already-paired device must still consume
    // the code — whoami-first ignored the fragment, the deck
    // loaded on the old session, and the admin QR stayed up
    // advertising a live code. A stale fragment code on a
    // paired device falls back to the existing session instead
    // of landing on the manual form.
    const pairCalls = [];
    const d = await boot({ paired: true, admin: false }, {
      location: { hash: '#pair=123456' },
      fetch: async (url, init) => {
        if (url === '/pair') {
          pairCalls.push(JSON.parse(init.body).code);
          return { ok: true, json: async () => ({ paired: true, admin: false }) };
        }
        assert.fail('unexpected fetch: ' + url);
      },
    });
    assert.deepStrictEqual(pairCalls, ['123456'],
      'QR: already-paired scan consumes the fragment code');
    assert.strictEqual(d.sockets.length, 1,
      'QR: consumed scan connects exactly once');
    assert.strictEqual(d.byId.get('pair').hidden, true,
      'QR: consumed scan hides the manual form');
    const stale = await boot({ paired: true, admin: false }, {
      location: { hash: '#pair=654321' },
      fetch: async (url) => {
        if (url === '/pair') {
          return { ok: false, json: async () => ({ paired: false }) };
        }
        assert.fail('unexpected fetch: ' + url);
      },
    });
    assert.strictEqual(stale.sockets.length, 1,
      'QR: stale code on a paired device keeps the session');
    assert.strictEqual(stale.byId.get('pair').hidden, true,
      'QR: stale code on a paired device shows no manual form');
    // One-shot fragment (audit M1): reconnect re-runs start(),
    // and must not replay the consumed code — each replay burns
    // a server pair attempt. Exactly one /pair call ever.
    d.sockets[0].onclose();
    d.fireTimers(1500);
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.deepStrictEqual(pairCalls, ['123456'],
      'QR: reconnect does not replay the consumed fragment code');
    assert.strictEqual(d.sockets.length, 2,
      'QR: reconnect connects on the existing session');
    // Same-tab repeat scans (audit H1): navigating the open
    // deck to a fresh #pair= fragment fires only hashchange —
    // no reload. Each code must still be consumed and cleared,
    // second and third time, or the admin QR stays up.
    const rescan = async (hash) => {
      d.sandbox.location.hash = hash;
      for (const fn of d.sandbox._windowListeners.hashchange || []) fn();
      await new Promise((resolve) => setTimeout(resolve, 20));
    };
    await rescan('#pair=222222');
    assert.deepStrictEqual(pairCalls, ['123456', '222222'],
      'QR: same-tab second scan consumes its code');
    assert.strictEqual(d.sandbox.location.hash, '',
      'QR: same-tab scan clears the code from the address bar');
    await rescan('#pair=333333');
    assert.deepStrictEqual(pairCalls, ['123456', '222222', '333333'],
      'QR: same-tab third scan consumes its code');
    assert.strictEqual(d.byId.get('pair').hidden, true,
      'QR: repeat scans keep the deck, no manual form');
  }
  { // B01: binding identity names every effect field; an
    // unnamed face withholds presses until its image decodes.
    const d = await freshDeck();
    const slotMsg = (slot) => ({ t: 'slot', generation: 1, mode_rev: 1, slot });
    const base = {
      key: 'k:0,0', uuid: 'x.status', context: 'ctx-1',
      name: 'Status', column: 0, row: 0, controller: 'Keypad',
      plugin: true, title: null, feedback: {}, layout: '$X1', icon: null,
    };
    // Status press_kind flip behind an unchanged field_id: the
    // fallback face must name the new press effect.
    d.receive(slotMsg({ ...base, input_rev: 50,
      binding: 'field_id=health \u00b7 press_kind=game \u00b7 press_action=v_lights',
      settings: { field_id: 'health', press_kind: 'game', press_action: 'v_lights' },
      image: 'data:image/png;base64,AAAA' }));
    const keyEl = d.documentStub.getElementById('slot-k:0,0');
    const faceText = () => keyEl.children.map((c) => c.textContent).join(' ');
    assert.match(faceText(), /press_kind=game/,
      'B01: Status fallback names press_kind, got: ' + faceText());
    assert.match(faceText(), /press_action=v_lights/);
    d.receive(slotMsg({ ...base, input_rev: 51,
      binding: 'field_id=health \u00b7 press_kind=reconnect',
      settings: { field_id: 'health', press_kind: 'reconnect' },
      image: 'data:image/png;base64,BBBB' }));
    assert.match(faceText(), /press_kind=reconnect/,
      'B01: press_kind flip is presented, not hidden behind field_id');
    // Encoder turn_kind flip behind an unchanged press_action.
    d.receive(slotMsg({
      key: 'e:0', uuid: 'x.encoder', context: 'ctx-e', input_rev: 60,
      binding: 'press_kind=game \u00b7 press_action=v_lights \u00b7 turn_kind=game \u00b7 turn_right_action=v_doors \u00b7 turn_left_action=v_gear',
      settings: { press_kind: 'game', press_action: 'v_lights',
        turn_kind: 'game', turn_right_action: 'v_doors', turn_left_action: 'v_gear' },
      name: 'Dial', column: 0, row: 0, controller: 'Encoder',
      plugin: true, title: null, feedback: {}, layout: '$X1', icon: null,
      image: null,
    }));
    const dialEl = d.documentStub.getElementById('slot-e:0');
    assert.match(dialEl.children.map((c) => c.textContent).join(' '),
      /turn_kind=game/, 'B01: encoder fallback names turn_kind');
    // Unnamed slot with an image: fallback presents nothing,
    // presses are withheld until decode (which never lands
    // in this stub), so zero key messages leave.
    const d2 = await freshDeck();
    d2.receive(slotMsg({ ...base, uuid: 'x.trigger', input_rev: 70,
      binding: '', settings: {}, image: 'data:image/png;base64,CCCC' }));
    const key2 = d2.els().key;
    d2.dispatch(key2, 'pointerdown');
    d2.fireTimers(120);
    d2.dispatch(key2, 'pointerup');
    assert.deepStrictEqual(d2.sent().filter((m) => m.t === 'key'), [],
      'B01: unnamed face withholds presses until decode');
    // Named slot with an image: fallback presents it, press lands.
    d2.receive(slotMsg({ ...base, uuid: 'x.trigger', input_rev: 71,
      binding: 'v_doors', settings: { action_name: 'v_doors' },
      image: 'data:image/png;base64,DDDD' }));
    d2.dispatch(key2, 'pointerdown');
    d2.fireTimers(120);
    d2.dispatch(key2, 'pointerup');
    assert.strictEqual(d2.sent().filter((m) => m.t === 'key').length, 2,
      'B01: named binding fallback presents and presses');
  }
  { // H03: a late receipt reconciles an unknown warning (and
    // clears its banner); after a definite refusal it cannot
    // flip Not saved to Saved.
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'contextmenu');
    d.byId.get('settings').value = JSON.stringify({ action_name: 'v_doors' });
    d.socket.sent.length = 0;
    d.byId.get('apply').onclick();
    const op = d.sent().find((m) => m.t === 'settings');
    d.fireTimers(8000);  // save timeout: outcome unknown
    assert.match(d.byId.get('save-state').textContent, /^Save outcome unknown/,
      'H03: silence reads unknown');
    d.receive({ t: 'edit_receipt', op_id: op.op_id, kind: 'settings',
      view: op.view,
      bindings: { to: { key: 'k:0,0', uuid: 'x.trigger',
        binding: 'v_doors', settings: { action_name: 'v_doors' } } } });
    assert.match(d.byId.get('save-state').textContent, /Saved/,
      'H03: late bound receipt reconciles unknown to Saved');
    assert.ok(!/unconfirmed/.test(d.byId.get('banner').textContent),
      'H03: unknown banner cleared by the late receipt, got: ' +
        d.byId.get('banner').textContent);
    // Definite refusal first: a replayed receipt changes nothing.
    const d2 = await freshDeck();
    d2.dispatch(d2.els().key, 'contextmenu');
    d2.byId.get('settings').value = JSON.stringify({ action_name: 'v_doors' });
    d2.socket.sent.length = 0;
    d2.byId.get('apply').onclick();
    const op2 = d2.sent().find((m) => m.t === 'settings');
    d2.receive({ t: 'refused', op_id: op2.op_id, kind: 'settings',
      why: 'stale page — press ignored' });
    assert.match(d2.byId.get('save-state').textContent, /^Not saved/);
    d2.receive({ t: 'edit_receipt', op_id: op2.op_id, kind: 'settings',
      view: op2.view,
      bindings: { to: { key: 'k:0,0', uuid: 'x.trigger',
        binding: 'v_doors', settings: { action_name: 'v_doors' } } } });
    assert.match(d2.byId.get('save-state').textContent, /^Not saved/,
      'H03: receipt after a definite refusal does not flip it');
  }
  { // H6: a stale refusal never blind-retries an edit.
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'contextmenu');  // select for editing (admin)
    d.byId.get('settings').value = JSON.stringify({ action_name: 'v_doors' });
    d.socket.sent.length = 0;
    d.byId.get('apply').onclick();
    assert.strictEqual(d.sent().filter((m) => m.t === 'settings').length, 1,
      'settings edit sent once');
    d.receive({ t: 'refused', why: 'stale page — press ignored' });
    assert.strictEqual(d.sent().filter((m) => m.t === 'settings').length, 1,
      'H6: stale refusal does not resend the edit against a new generation');
    assert.match(d.byId.get('save-state').textContent, /^Saving/,
      'H03: a generic refusal does not settle the bound operation');
    const opId = d.sent().find((m) => m.t === 'settings').op_id;
    assert.ok(opId, 'settings operation carries an op id');
    d.receive({ t: 'refused', op_id: opId, kind: 'settings',
      why: 'stale page — press ignored' });
    assert.match(d.byId.get('save-state').textContent, /^Not saved/,
      'a bound refusal still says Not saved');
    d.receive({ t: 'refused', why: 'stale page — press ignored' });
    assert.strictEqual(d.sent().filter((m) => m.t === 'settings').length, 1,
      'H6: pendingEdit was cleared, nothing left to retry');

    // A landed edit is cleared too: a later stale refusal cannot
    // replay it over newer state.
    const d2 = await freshDeck();
    d2.dispatch(d2.els().key, 'contextmenu');
    d2.byId.get('settings').value = JSON.stringify({ action_name: 'v_doors' });
    d2.socket.sent.length = 0;
    d2.byId.get('apply').onclick();
    d2.receive(snapshot(2, { action_name: 'v_doors' }));
    assert.match(d2.byId.get('save-state').textContent, /^Saving/,
      'H03: a snapshot landing alone does not certify the operation');
    const op2 = d2.sent().find((m) => m.t === 'settings');
    d2.receive({ t: 'edit_receipt', op_id: op2.op_id, kind: 'settings',
      view: op2.view,
      bindings: { to: { key: 'k:0,0', uuid: 'x.trigger',
        binding: 'v_doors', settings: { action_name: 'v_doors' } } } });
    assert.match(d2.byId.get('save-state').textContent, /Saved/,
      'bound receipt confirms the landed edit');
    d2.receive({ t: 'refused', why: 'stale page — press ignored' });
    assert.strictEqual(d2.sent().filter((m) => m.t === 'settings').length, 1,
      'H6: confirmed edit is not replayed by a later stale refusal');
  }

  // --- keep-awake: status never claims awake unless held ---------
  // the tester's iPad (plain-HTTP LAN, no Wake Lock API) dimmed while the
  // status claimed the silent video was holding: play() resolving
  // is not playing. These drive the shipped script with mocked
  // wakeLock/video through rejection, immediate pause, visibility
  // and fullscreen transitions, and toggle races.
  function fakeVideo() {
    const v = element('wake-video');
    v.paused = true; v.ended = false; v.readyState = 4;
    v.playCalls = 0;
    v.playImpl = async () => { v.paused = false; };
    v.play = () => { v.playCalls++; return v.playImpl(); };
    v.pause = () => { v.paused = true; };
    v.fire = (type) => {
      for (const fn of [...(v._listeners[type] || [])]) fn({});
    };
    return v;
  }
  const lanLocation = {
    protocol: 'http:', host: '192.168.1.50:8642',
    hostname: '192.168.1.50', origin: 'http://192.168.1.50:8642',
  };
  const wakeText = (d) => d.byId.get('wake-status').textContent;
  { // LAN HTTP, no Wake Lock, play() rejects: tap guidance in the
    // App-settings status only, never "kept awake", and never a
    // banner. A tap on
    // the deck (capture pointerdown) then arms it for real.
    const video = fakeVideo();
    video.playImpl = async () => { throw new Error('NotAllowedError'); };
    const d = await freshDeck({
      location: lanLocation, navigator: {}, video,
    });
    await tick();
    assert.match(wakeText(d), /Screen lock unavailable on this connection/,
      'rejected play shows tap guidance, got: ' + wakeText(d));
    assert.ok(!/kept awake/.test(wakeText(d)),
      'rejected play never claims awake');
    assert.ok(!/Screen may dim|tap the deck/.test(d.byId.get('banner').textContent),
      'no wake banner on the deck (flicker, the tester 26 Dec 2026)');
    assert.strictEqual(d.documentStub.getElementById('fs-wake-status'), null,
      'no fullscreen wake status: App settings only');
    video.playImpl = async () => { video.paused = false; };
    const before = video.playCalls;
    d.fireDocument('pointerdown');  // tap anywhere, incl. on a key
    assert.ok(video.playCalls > before,
      'capture-phase pointerdown arms the video inside the tap');
    await tick();
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'actually-playing video claims awake with the HTTP reason');
    assert.ok(!/Screen may dim/.test(d.byId.get('banner').textContent),
      'banner never carries wake text, held or not');
    // L4: waiting/stalled playback has stopped for lack of data
    // while paused stays false and readyState stays high — the
    // claim must drop anyway, and only playing/canplay restores
    // it, never the stall events themselves or a play() call.
    assert.strictEqual(video.paused, false);
    assert.strictEqual(video.readyState, 4);
    video.fire('waiting');
    d.fireTimers(800);  // steady wording settles, then drops
    assert.ok(!/kept awake|Screen lock active/.test(wakeText(d)),
      'waiting video never claims a lock, got: ' + wakeText(d));
    assert.match(wakeText(d), /Screen lock unavailable on this connection/,
      'waiting video shows truthful guidance');
    assert.ok(!/Screen may dim|tap the deck/.test(d.byId.get('banner').textContent),
      'waiting video does not resurrect a wake banner');
    video.fire('stalled');
    assert.ok(!/kept awake/.test(wakeText(d)),
      'stalled video never claims awake');
    video.fire('canplay');
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'canplay resumes the claim');
    video.fire('waiting');
    d.fireTimers(800);
    assert.ok(!/Video playing/.test(wakeText(d)),
      'a second stall drops the playing wording again');
    video.fire('playing');
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'playing resumes the claim');
    // iOS pauses it while visible: claim drops immediately, the
    // throttled resume runs, and only real playing re-claims.
    video.paused = true;
    video.fire('pause');
    d.fireTimers(800);
    assert.ok(!/Video playing|Screen lock active/.test(wakeText(d)),
      'paused video never claims playing or a lock');
    d.fireTimers(0); d.fireTimers(5000);  // throttled resume
    await tick();
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'auto-resume re-claims only once playing again');
    // Hidden then visible (app switch / lock): re-arms on return.
    d.documentStub.visibilityState = 'hidden';
    video.paused = true;
    d.fireDocument('visibilitychange');
    await tick();
    d.fireTimers(800);
    assert.ok(!/Video playing|Screen lock active/.test(wakeText(d)),
      'hidden/paused never claims playing or a lock');
    d.documentStub.visibilityState = 'visible';
    d.fireDocument('visibilitychange');
    await tick();
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'visible again replays the video');
    // Fullscreen transitions re-arm too, both event names.
    video.paused = true;
    d.fireDocument('webkitfullscreenchange');
    await tick();
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'webkit fullscreen change replays the video');
    video.paused = true;
    d.fireDocument('fullscreenchange');
    await tick();
    d.fireTimers(800);
    assert.match(wakeText(d), /^Video playing\. Your screen may still lock\./,
      'fullscreen change replays the video');
    // Ended (loop failure) replays; error never claims.
    video.ended = true; video.paused = true;
    video.fire('ended');
    await tick();
    video.ended = false;
    assert.match(wakeText(d), /Video playing|Screen lock unavailable/,
      'ended video replays or guides, got: ' + wakeText(d));
    video.paused = true;
    video.fire('error');
    assert.ok(!/kept awake/.test(wakeText(d)),
      'errored video never claims awake');
  }
  { // Demo banner is demo-only: wake state never joins it, and
    // rapid waiting/playing flips (the mobile flicker the tester hit)
    // leave banner text/hidden byte-identical throughout.
    const video = fakeVideo();
    video.playImpl = async () => { throw new Error('NotAllowedError'); };
    const d = await freshDeck({
      location: lanLocation, navigator: {}, video,
    });
    await tick();
    d.receive({ t: 'globals', mode_rev: 2, globals: { demo_mode: 'data' } });
    assert.strictEqual(d.byId.get('banner').textContent,
      'Demo data — not the real game',
      'demo banner carries no wake warning');
    const bannerBefore = d.byId.get('banner').textContent;
    const hiddenBefore = d.byId.get('banner').hidden;
    for (let i = 0; i < 20; i++) {
      video.fire(i % 2 ? 'playing' : 'waiting');
      assert.strictEqual(d.byId.get('banner').textContent, bannerBefore,
        'banner text stable through wake flip ' + i);
      assert.strictEqual(d.byId.get('banner').hidden, hiddenBefore,
        'banner visibility stable through wake flip ' + i);
    }
    d.receive({ t: 'globals', mode_rev: 1, globals: { demo_mode: 'off' } });
    assert.ok(!/Screen may dim|tap the deck/.test(d.byId.get('banner').textContent),
      'no wake banner once demo is off either');
    assert.match(wakeText(d), /Screen lock unavailable|Video playing/,
      'truthful wake status still in App settings');
  }
  { // play() resolves but iOS has already paused it: no claim.
    const video = fakeVideo();
    video.playImpl = async () => { video.paused = true; };
    const d = await freshDeck({
      location: lanLocation, navigator: {}, video,
    });
    await tick();
    assert.ok(!/kept awake/.test(wakeText(d)),
      'resolved-but-paused play never claims awake, got: ' + wakeText(d));
    assert.match(wakeText(d), /Screen lock unavailable on this connection/);
  }
  { // Wake Lock held claims; release re-requests; refusal falls
    // back to the video started inside the tap.
    const video = fakeVideo();
    let lock = null;
    const navigator = {
      wakeLock: {
        request: async () => {
          lock = { released: false, _listeners: {},
            addEventListener(type, fn) { this._listeners[type] = fn; },
            async release() { this.released = true; } };
          return lock;
        },
      },
    };
    const d = await freshDeck({ navigator, video });
    await tick();
    assert.strictEqual(wakeText(d), 'Screen lock active.',
      'held Wake Lock claims awake');
    assert.strictEqual(video.paused, true,
      'insurance video stops once Wake Lock is held');
    const first = lock;
    first.released = true;
    first._listeners.release();
    await tick();
    assert.ok(lock !== first && !lock.released,
      'release event re-requests Wake Lock');
    assert.strictEqual(wakeText(d), 'Screen lock active.');
  }
  { // Wake Lock refuses: video fallback claims only when playing.
    const video = fakeVideo();
    const navigator = {
      wakeLock: { request: async () => { throw new Error('refused'); } },
    };
    const d = await freshDeck({ navigator, video });
    await tick();
    assert.match(wakeText(d),
      /^Video playing\. Your screen may still lock\./,
      'refused Wake Lock falls back to playing video, claimed truthfully');
  }
  { // Toggle off during a pending play: no claim, video stopped;
    // persisted off boots to "Screen may dim" with no play attempt.
    const video = fakeVideo();
    let settle;
    video.playImpl = () => new Promise((resolve) => {
      settle = () => { video.paused = false; resolve(); };
    });
    const d = await freshDeck({
      location: lanLocation, navigator: {}, video,
    });
    const box = d.byId.get('keep-awake');
    box.checked = false;
    box.onchange();
    settle();
    await tick();
    assert.strictEqual(wakeText(d), 'Off. Your screen may lock.',
      'toggle off wins over a pending play');
    assert.strictEqual(video.paused, true, 'video stopped when toggled off');

    const video2 = fakeVideo();
    const d2 = await freshDeck({
      location: lanLocation, navigator: {}, video: video2,
      storage: { 'voidglass-touch-keep-awake': '0' },
    });
    await tick();
    assert.strictEqual(wakeText(d2), 'Off. Your screen may lock.',
      'persisted off is truthful');
    assert.strictEqual(video2.playCalls, 0,
      'persisted off never attempts to play');
    assert.ok(!/Screen may dim: tap/.test(d2.byId.get('banner').textContent),
      'no wake banner when the user turned it off');
    assert.strictEqual(d2.byId.get('keep-awake').checked, false,
      'persisted off boots with the toggle actually off');
  }
  { // Real tap sequence on the toggle (the tester's iPad could not turn
    // it off): the browser flips `checked` before dispatching
    // click, capture-phase document listeners run next, and
    // onchange reads the box last. Re-arming/syncing from the
    // capture listener reverted the flip before onchange saw it.
    const video = fakeVideo();
    const d = await freshDeck({
      location: lanLocation, navigator: {}, video,
    });
    await tick();
    const box = d.byId.get('keep-awake');
    assert.strictEqual(box.checked, true, 'boots on by default');
    assert.match(wakeText(d), /Video playing/, 'video holding before tap');
    const tapToggle = () => {
      box.checked = !box.checked;  // browser pre-activation flip
      d.fireDocument('pointerdown', { target: box });
      d.fireDocument('click', { target: box });
      box.onchange();
    };
    tapToggle();  // off
    await tick();
    assert.strictEqual(box.checked, false, 'tap turns the toggle off');
    assert.strictEqual(wakeText(d), 'Off. Your screen may lock.',
      'status follows the toggle off');
    assert.strictEqual(video.paused, true, 'video stopped when tapped off');
    assert.strictEqual(d.storage.get('voidglass-touch-keep-awake'), '0',
      'off persisted');
    // Ordinary deck taps must not resurrect it while off.
    d.fireDocument('pointerdown', { target: d.byId.get('deck') });
    await tick();
    assert.strictEqual(box.checked, false, 'deck tap leaves toggle off');
    assert.strictEqual(wakeText(d), 'Off. Your screen may lock.',
      'deck tap does not re-arm while off');
    tapToggle();  // back on
    await tick();
    assert.strictEqual(box.checked, true, 'tap turns the toggle back on');
    d.fireTimers(800);
    assert.match(wakeText(d), /Video playing/, 'video holding again');
    assert.strictEqual(d.storage.get('voidglass-touch-keep-awake'), '1',
      'on persisted');
    // Reboot with the persisted off value: toggle off, no play.
    const video2 = fakeVideo();
    const d2 = await freshDeck({
      location: lanLocation, navigator: {}, video: video2,
      storage: { 'voidglass-touch-keep-awake': '0' },
    });
    await tick();
    assert.strictEqual(d2.byId.get('keep-awake').checked, false,
      'reboot honours persisted off in the toggle itself');
    assert.strictEqual(video2.playCalls, 0, 'reboot off never plays');

    // Label tap (the larger iPad target): capture listeners see
    // target=label and re-arm with the old value first; the
    // synthetic input click + onchange must still win.
    const label = {};
    const tapLabel = () => {
      d.fireDocument('pointerdown', { target: label });
      d.fireDocument('click', { target: label });
      box.checked = !box.checked;
      d.fireDocument('click', { target: box });
      box.onchange();
    };
    tapLabel();  // off via label
    await tick();
    assert.strictEqual(box.checked, false, 'label tap turns toggle off');
    assert.strictEqual(wakeText(d), 'Off. Your screen may lock.',
      'label tap off status truthful');
    assert.strictEqual(d.storage.get('voidglass-touch-keep-awake'), '0',
      'label tap off persisted');
    // Keyboard Space: keydown on the focused box, click on keyup.
    const spaceToggle = () => {
      d.fireDocument('keydown', { target: box });
      box.checked = !box.checked;
      d.fireDocument('click', { target: box });
      box.onchange();
    };
    spaceToggle();  // back on via Space
    await tick();
    assert.strictEqual(box.checked, true, 'Space turns toggle back on');
    d.fireTimers(800);
    assert.match(wakeText(d), /Video playing/, 'Space on re-arms video');
    spaceToggle();  // off via Space
    await tick();
    assert.strictEqual(box.checked, false, 'Space turns toggle off');
    assert.strictEqual(wakeText(d), 'Off. Your screen may lock.',
      'Space off status truthful');
  }

  console.log('shell_boot: script boots (admin/LAN/unpaired), websocket, header, dial toggle refit, gestures/telemetry/QR/edit-retry/keep-awake');
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
