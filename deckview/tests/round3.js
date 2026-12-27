// Round-3 audit regressions (B1/B2/M2/L2 shell findings,
// plus the lost-pointer-ending M1):
// drive the shipped shell script against a DOM fixture that
// resolves dynamically created slots, runs animation-frame
// paint jobs, controls image decode, and delivers the real
// pointerdown -> pointerup -> click sequence. Assert on
// painted faces and exact websocket messages (recording
// backend), with a working positive control either side of
// every refusal. No real game commands are sent.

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

const tick = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms));

async function boot(options = {}) {
  const byId = new Map();
  const failSrcs = new Set(options.failSrcs || []);
  const manualSrcs = new Set(options.manualSrcs || []);
  const pendingDecodes = new Map();  // src -> {resolve, reject}

  function matches(el, selector) {
    if (selector.includes(',')) {
      return selector.split(',').some((s) => matches(el, s.trim()));
    }
    if (selector === '[id^="slot-"]') return (el.id || '').startsWith('slot-');
    if (selector === '#controls button') {
      return el.tagName === 'button' && Boolean(el.closest('#controls'));
    }
    if (selector.startsWith('.')) {
      return Boolean(el.classList && el.classList.contains(selector.slice(1)));
    }
    if (selector.startsWith('#')) return el.id === selector.slice(1);
    return el.tagName === selector;
  }
  function walk(root, out = []) {
    if (!root || out.includes(root)) return out;
    out.push(root);
    for (const child of root.children || []) walk(child, out);
    return out;
  }
  function allElements() {
    const out = [];
    for (const el of byId.values()) walk(el, out);
    return out;
  }

  function element(tag) {
    const el = {
      tagName: tag || 'div', id: '', children: [], parent: null,
      dataset: {}, style: { setProperty() {} },
      _text: '', value: '', checked: false, hidden: false, disabled: false,
      offsetWidth: 200, offsetHeight: 100, clientWidth: 800, clientHeight: 600,
      scrollWidth: 800, scrollHeight: 600, scrollLeft: 0, scrollTop: 0,
      _listeners: {}, _classes: new Set(),
      classList: {
        add(c) { el._classes.add(c); },
        remove(c) { el._classes.delete(c); },
        toggle(c, on) { if (on) el._classes.add(c); else el._classes.delete(c); },
        contains(c) { return el._classes.has(c); },
      },
      addEventListener(type, fn) { (this._listeners[type] ||= []).push(fn); },
      removeEventListener(type, fn) {
        const list = this._listeners[type] || [];
        const i = list.indexOf(fn); if (i >= 0) list.splice(i, 1);
      },
      appendChild(child) {
        if (child.parent) child.remove();
        child.parent = this; this.children.push(child); return child;
      },
      append(...kids) { for (const k of kids) this.appendChild(k); },
      insertBefore(child, ref) {
        if (child.parent) child.remove();
        child.parent = this;
        const i = this.children.indexOf(ref);
        if (i < 0) this.children.push(child); else this.children.splice(i, 0, child);
        return child;
      },
      removeChild(child) {
        const i = this.children.indexOf(child);
        if (i >= 0) this.children.splice(i, 1);
        child.parent = null; return child;
      },
      remove() { if (this.parent) this.parent.removeChild(this); },
      setAttribute(name, value) { this[name] = value; },
      getAttribute(name) { return this[name] ?? null; },
      querySelector(sel) { return this.querySelectorAll(sel)[0] || null; },
      querySelectorAll(sel) {
        return walk(this).filter((e) => e !== this && matches(e, sel));
      },
      closest(sel) {
        let node = this;
        while (node) { if (matches(node, sel)) return node; node = node.parent; }
        return null;
      },
      focus() {}, scrollIntoView() {},
      click() { if (this.onclick) this.onclick({ detail: 0, preventDefault() {} }); },
      getBoundingClientRect() {
        return { width: 200, height: 100, left: 0, top: 0, right: 200, bottom: 100 };
      },
      setPointerCapture() {}, releasePointerCapture() {},
      cloneNode() {
        const copy = element(this.tagName);
        copy.id = this.id; copy.src = this.src; copy._text = this._text;
        return copy;
      },
    };
    Object.defineProperty(el, 'textContent', {
      get() { return this._text + this.children.map((c) => c.textContent).join(''); },
      set(v) { this._text = String(v ?? ''); for (const c of this.children) c.parent = null; this.children = []; },
    });
    Object.defineProperty(el, 'firstChild', {
      get() { return this.children[0] || null; },
    });
    Object.defineProperty(el, 'className', {
      get() { return [...this._classes].join(' '); },
      set(v) { this._classes = new Set(String(v || '').split(/\s+/).filter(Boolean)); },
    });
    return el;
  }

  const documentStub = {
    body: element('body'),
    documentElement: element('html'),
    fullscreenElement: null,
    visibilityState: 'visible', hidden: false, activeElement: null,
    _listeners: {},
    getElementById(id) {
      if (markupIds.has(id)) {
        if (!byId.has(id)) {
          const el = element('div');
          el.id = id;
          el.hidden = hiddenIds.has(id);
          byId.set(id, el);
        }
        return byId.get(id);
      }
      // Dynamically created slots/controls resolve like a browser.
      return allElements().find((el) => el.id === id) || null;
    },
    querySelector(sel) {
      // Markup-only elements (e.g. .stage) get a stable stub;
      // dynamically created slots/controls resolve for real.
      const found = this.querySelectorAll(sel)[0];
      if (found) return found;
      if (!this._stubs) this._stubs = new Map();
      if (!this._stubs.has(sel)) this._stubs.set(sel, element('div'));
      return this._stubs.get(sel);
    },
    querySelectorAll(sel) { return allElements().filter((el) => matches(el, sel)); },
    elementFromPoint() {
      return options.elementFromPoint ? options.elementFromPoint() : null;
    },
    createElement(tag) { return element(tag); },
    createElementNS(_ns, tag) { return element(tag); },
    addEventListener(type, fn) { (this._listeners[type] ||= []).push(fn); },
    removeEventListener() {},
  };

  const timers = new Map();
  const intervals = new Map();
  let nextTimer = 1;
  let nowMs = 100000;
  const frames = [];
  const storage = new Map(Object.entries(options.storage || {}));
  const sockets = [];
  class WebSocketStub {
    constructor(url) { this.url = url; this.readyState = 0; this.sent = []; sockets.push(this); }
    send(data) { this.sent.push(data); }
    close() { this.readyState = 3; }
  }
  class ImageStub {
    constructor() { this.tagName = 'img'; this.children = []; this.src = ''; }
    cloneNode() { const c = new ImageStub(); c.src = this.src; return c; }
    decode() {
      if (failSrcs.has(this.src)) return Promise.reject(new Error('decode failed'));
      if (manualSrcs.has(this.src)) {
        return new Promise((resolve, reject) => {
          pendingDecodes.set(this.src, { resolve, reject });
        });
      }
      return Promise.resolve();
    }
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
      pathname: '/', reload() {},
    },
    history: { replaceState() {} },
    navigator: {
      wakeLock: { request: async () => ({ released: false, addEventListener() {} }) },
    },
    WebSocket: WebSocketStub,
    Image: ImageStub,
    URLSearchParams,
    requestAnimationFrame: (fn) => { frames.push(fn); return frames.length; },
    setTimeout: (fn, ms) => { const id = nextTimer++; timers.set(id, { fn, ms }); return id; },
    clearTimeout: (id) => timers.delete(id),
    setInterval: (fn, ms) => { const id = nextTimer++; intervals.set(id, { fn, ms }); return id; },
    clearInterval: (id) => intervals.delete(id),
    confirm: () => false,
    fetch: async (url, init) => {
      if (url === '/whoami') return { ok: true, json: async () => ({ paired: true, admin: true }) };
      if (options.fetch) return options.fetch(url, init);
      assert.fail('unexpected fetch: ' + url);
    },
    _windowListeners: {},
    performance: { now: () => nowMs },
  };
  sandbox.window = sandbox;
  sandbox.window.matchMedia = () => ({ matches: false });
  sandbox.window.addEventListener = (type, fn) => {
    (sandbox._windowListeners[type] ||= []).push(fn);
  };
  sandbox.window.ResizeObserver = class { observe() {} };
  sandbox.window.visualViewport = null;
  vm.createContext(sandbox);
  vm.runInContext(script, sandbox, { filename: 'ui.html<script>' });
  await tick();

  const fireTimers = (ms) => {
    for (const [id, t] of [...timers]) {
      if (ms === undefined || t.ms === ms) { timers.delete(id); t.fn(); }
    }
  };
  const flushFrames = () => { while (frames.length) frames.shift()(); };
  const fireIntervals = (ms) => {
    for (const t of [...intervals.values()]) {
      if (ms === undefined || t.ms === ms) t.fn();
    }
  };
  return {
    byId, documentStub, sockets, sandbox, timers, intervals,
    fireTimers, fireIntervals, flushFrames,
    advanceNow: (ms) => { nowMs += ms; },
    failSrcs, manualSrcs, pendingDecodes,
  };
}

function snapshot(gen, slots, extra = {}) {
  return {
    t: 'snapshot', generation: gen, mode_rev: 1,
    profiles: [{ name: 'P', columns: 2, rows: 1, dials: 1,
      pages: [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }] }],
    view: { profile: 0, page: 'a', folder: 0 },
    deck: { columns: 2, rows: 1, dials: 1, dialGrid: 0 },
    slots,
    globals: { demo_mode: 'off' }, plugin: 'running', pluginPath: '',
    log: [], device: '', info: {}, theme: null,
    actions: [{ uuid: 'x.trigger', name: 'Trigger', description: '',
      controllers: ['Keypad'], icon: null }],
    ...extra,
  };
}
const keySlot = (over = {}) => ({
  key: 'k:0,0', uuid: 'x.trigger', context: 'ctx-1', input_rev: 1,
  binding: 'v_lights', settings: { action_name: 'v_lights' },
  plugin: true, image: 'data:LIGHTS', title: 'Lights', feedback: {},
  layout: '$X1', icon: null, name: 'Trigger',
  column: 0, row: 0, controller: 'Keypad', ...over,
});
const dialSlot = (over = {}) => ({
  key: 'e:0', uuid: 'x.encoder', context: 'ctx-e', input_rev: 101,
  binding: '', settings: {}, plugin: false, image: null, title: null,
  feedback: {}, layout: '$X1', icon: null, name: 'Dial',
  column: 0, row: 0, controller: 'Encoder', ...over,
});

async function freshDeck(options = {}, slots = [keySlot(), dialSlot()]) {
  const ctx = await boot(options);
  const socket = ctx.sockets[0];
  socket.readyState = 1;
  if (socket.onopen) socket.onopen();
  const receive = (message) => socket.onmessage({ data: JSON.stringify(message) });
  receive(snapshot(1, slots));
  ctx.flushFrames();
  await tick();
  socket.sent.length = 0;
  const sent = () => socket.sent.map((d) => JSON.parse(d));
  const inputs = () => sent().filter((m) =>
    ['key', 'dial', 'tap', 'rotate'].includes(m.t));
  const dispatch = (el, type, event = {}) => {
    const e = { pointerId: 1, button: 0, altKey: false,
      clientX: 10, clientY: 10, preventDefault() {}, target: el, ...event };
    for (const fn of [...(el._listeners[type] || [])]) fn(e);
    return e;
  };
  const fireClick = (el, detail = 1) => {
    dispatch(el, 'click', { detail });
    if (el.onclick) el.onclick({ detail, preventDefault() {}, target: el });
  };
  // The real pointer-generated click sequence.
  const clickSequence = (el) => {
    dispatch(el, 'pointerdown');
    dispatch(el, 'pointerup');
    fireClick(el, 1);
  };
  const tapKey = (el) => {
    dispatch(el, 'pointerdown');
    ctx.fireTimers(120);
    dispatch(el, 'pointerup');
  };
  const els = () => {
    const controls = ctx.byId.get('controls');
    const group = controls.children[controls.children.length - 1];
    return {
      key: ctx.documentStub.getElementById('slot-k:0,0'),
      panel: ctx.documentStub.getElementById('slot-e:0'),
      button: (text) => group.children.find((c) => c.textContent === text),
    };
  };
  const faceImgs = (el) => el.children.filter((c) => c.tagName === 'img')
    .map((c) => c.src);
  return { ...ctx, socket, receive, sent, inputs, dispatch, fireClick,
    clickSequence, tapKey, els, faceImgs };
}

(async () => {
  // L2: the save hint must not promise immediate durable
  // saving while the header can say unknown.
  assert.ok(!markup.includes('saved immediately'),
    'L2: no immediate-durable-saving promise');
  assert.match(markup, /Wait for “Saved ✓”/,
    'L2: hint tells users to wait for confirmation');
  assert.match(markup, /Save outcome unknown/,
    'L2: hint names the unknown outcome');

  // B1 named: cached Lights face cannot operate the Eject
  // replacement. Old gesture dies, fallback names Eject and
  // is never repainted by the retained image/title, a fresh
  // deliberate press on the fallback fires once at the new
  // revision, and the correct frame then paints.
  {
    const d = await freshDeck();
    const { key } = d.els();
    assert.deepStrictEqual(d.faceImgs(key), ['data:LIGHTS'],
      'B1: Lights face painted before rebind (positive control)');
    d.dispatch(key, 'pointerdown');  // gesture begun on Lights
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: 'v_eject',
      settings: { action_name: 'v_eject' },
      // Retained face, exactly as the host serialises it
      // before the renderer replies:
      image: 'data:LIGHTS', title: 'Lights',
    }) });
    d.flushFrames();
    await tick();
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.inputs(), [],
      'B1: old-face gesture sends zero inputs after rebind');
    assert.ok(d.sent().some((m) => m.t === 'cancel'),
      'B1: rebind cancels the old gesture distinctly');
    assert.deepStrictEqual(d.faceImgs(key), [],
      'B1: cached Lights image does not repaint over the fallback');
    assert.match(key.textContent, /v_eject/,
      'B1: fallback names the new binding, got: ' + key.textContent);
    assert.ok(!/Lights/.test(key.textContent),
      'B1: retained Lights title is not shown, got: ' + key.textContent);
    // Late identical frame for the same context/revision.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: 'v_eject',
      settings: { action_name: 'v_eject' },
      image: 'data:LIGHTS', title: 'Lights',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), [],
      'B1: late retained frame still does not paint');
    // Deliberate press on the presented Eject fallback.
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1: deliberate press on named fallback fires once');
    assert.strictEqual(d.inputs()[0].input_rev, 9);
    // The correct frame arrives and paints.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: 'v_eject',
      settings: { action_name: 'v_eject' },
      image: 'data:EJECT', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:EJECT'],
      'B1: correct new frame paints');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1: fresh press on the correct face fires once');
  }

  // B1: a differing image does not launder a retained title.
  {
    const d = await freshDeck();
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: 'v_eject',
      settings: { action_name: 'v_eject' },
      image: 'data:EJECT', title: 'Lights',  // title retained
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:EJECT'],
      'B1: differing image paints');
    assert.ok(!/Lights/.test(key.textContent),
      'B1: retained title suppressed beside the new image');
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: 'v_eject',
      settings: { action_name: 'v_eject' },
      image: 'data:EJECT', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    assert.match(key.textContent, /Eject/,
      'B1: updated title shows once it moves on');
  }

  // B1 unnamed: no binding to name the effect, so input is
  // withheld through the retained face, a late identical
  // frame and a failed decode, until a differing face paints.
  {
    const d = await freshDeck();
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: '', settings: {},
      image: 'data:LIGHTS', title: 'Lights',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), [],
      'B1 unnamed: retained image does not paint');
    assert.ok(!/Lights/.test(key.textContent),
      'B1 unnamed: retained title hidden');
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'B1 unnamed: press withheld behind retained face');
    d.failSrcs.add('data:BROKEN');
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: '', settings: {},
      image: 'data:BROKEN', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'B1 unnamed: failed decode still withholds');
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: '', settings: {},
      image: 'data:EJECT', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:EJECT'],
      'B1 unnamed: differing face paints');
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1 unnamed: press allowed once the new face is presented');
  }

  // B1: an unpresented start is rejected at pointerdown even
  // when decode completes before the 120 ms timer.
  {
    const d = await freshDeck({ manualSrcs: ['data:NEW'] });
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, binding: '', settings: {},
      image: 'data:NEW', title: 'New',
    }) });
    d.flushFrames();  // paint job starts, decode pending
    d.dispatch(key, 'pointerdown');  // face not yet presented
    assert.ok(d.pendingDecodes.has('data:NEW'), 'decode is in flight');
    d.pendingDecodes.get('data:NEW').resolve();
    await tick();  // decode lands and paints, well before 120 ms
    assert.deepStrictEqual(d.faceImgs(key), ['data:NEW'],
      'B1: face presented during the tap window');
    d.fireTimers(120);
    d.dispatch(key, 'pointerup');
    assert.deepStrictEqual(d.inputs(), [],
      'B1: start before presentation sends nothing');
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1: fresh start after presentation fires once');
  }

  // B1 render revision, if the host provides one: matching
  // render_rev presents even an identical face; a stale
  // render_rev withholds an unnamed binding.
  {
    const d = await freshDeck();
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, render_rev: 1, binding: '', settings: {},
      image: 'data:LIGHTS', title: 'Lights',
    }) });
    d.flushFrames();
    await tick();
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'B1: stale render_rev withholds');
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 9, render_rev: 9, binding: '', settings: {},
      image: 'data:LIGHTS', title: 'Lights',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:LIGHTS'],
      'B1: matching render_rev paints the identical face');
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1: matching render_rev presents');
  }

  // B1 context rotation: a settings rebind rotates the plugin
  // context, so the late pre-rebind Lights frame names the old
  // context and the host drops it — the shell only ever sees
  // the fallback (render_rev still the old revision, no image,
  // no title) until the new context renders Eject. Zero stale
  // face at every step, and the fallback press fires Eject.
  {
    const d = await freshDeck();
    const { key } = d.els();
    assert.deepStrictEqual(d.faceImgs(key), ['data:LIGHTS'],
      'B1 rotation: Lights painted before rebind (positive control)');
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      context: 'ctx-2', input_rev: 9, render_rev: 1,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      image: null, title: null,
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), [],
      'B1 rotation: no stale Lights image after rebind');
    assert.match(key.textContent, /v_eject/,
      'B1 rotation: fallback names Eject, got: ' + key.textContent);
    assert.ok(!/Lights/.test(key.textContent),
      'B1 rotation: no stale Lights title, got: ' + key.textContent);
    // The late Lights frame reaches the host naming ctx-1 and
    // is dropped there; the next slot state the shell can see
    // is still fallback-only at the old render_rev.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      context: 'ctx-2', input_rev: 9, render_rev: 1,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      image: null, title: null,
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), [],
      'B1 rotation: late frame leaves zero stale images');
    assert.ok(!/Lights/.test(key.textContent),
      'B1 rotation: late frame leaves zero stale title');
    assert.match(key.textContent, /v_eject/,
      'B1 rotation: fallback only after the late frame');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B1 rotation: deliberate press on the Eject fallback fires once');
    assert.strictEqual(d.inputs()[0].input_rev, 9);
    // The new context renders: only now does a face paint.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      context: 'ctx-2', input_rev: 9, render_rev: 9,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      image: 'data:EJECT', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:EJECT'],
      'B1 rotation: new-context frame paints');
  }

  // Load / page transition (tester, 27 Dec 2026): a snapshot slot
  // whose face has not rendered for its input revision yet
  // (host render_rev 0 on appear) must not flash the binding
  // fallback text ("State Toggle — pwr_shields") behind/around
  // the arriving face. It stays blank (no new visual, like a
  // Stream Deck key awaiting its face)
  // and withholds presses until the rendered face paints; the
  // settled face and press are unchanged. A settings rotation
  // during loading stays text-free, and a second snapshot (page
  // change) repeats the same contract.
  {
    const loadingKey = (over = {}) => keySlot({
      input_rev: 5, render_rev: 0, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: null, title: null, ...over,
    });
    const d = await freshDeck({}, [loadingKey(), dialSlot({
      input_rev: 105, render_rev: 0, plugin: true,
      binding: 'turn_right_action=v_doors',
      settings: { turn_right_action: 'v_doors' }, name: 'Encoder',
    })]);
    let { key, panel } = d.els();
    assert.strictEqual(key.textContent, '',
      'load: no fallback text on a loading key, got: ' + key.textContent);
    assert.strictEqual(key.children.length, 0,
      'load: loading key is blank, no placeholder visual');
    assert.strictEqual(panel.textContent, '',
      'load: no fallback text on a loading panel, got: ' + panel.textContent);
    assert.strictEqual(panel.children.length, 0,
      'load: loading panel is blank, no placeholder visual');
    d.tapKey(key);
    d.dispatch(panel, 'pointerdown');
    d.fireTimers(500);
    d.dispatch(panel, 'pointerup');
    assert.deepStrictEqual(d.inputs(), [],
      'load: presses withheld while the face is loading');
    // Settings rotation during loading (plugin seeding defaults
    // on appear): still text-free, still withheld.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: loadingKey({
      context: 'ctx-2', input_rev: 6, render_rev: 0,
    }) });
    d.flushFrames();
    await tick();
    assert.strictEqual(key.textContent, '',
      'load: rotation during loading stays text-free, got: ' + key.textContent);
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'load: press still withheld after rotation during loading');
    // The rendered face arrives: paints over the blank slot, and
    // a deliberate press fires exactly once at that revision.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: loadingKey({
      context: 'ctx-2', input_rev: 6, render_rev: 6,
      image: 'data:SHIELDS', title: 'Shields',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:SHIELDS'],
      'load: rendered face paints over the blank slot');
    assert.ok(!key.children.some((c) => c.classList && c.classList.contains('loading')),
      'load: no placeholder visual once settled');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'load: settled press fires once (positive control)');
    assert.strictEqual(d.inputs()[0].input_rev, 6);
    // Page change: a fresh snapshot at a new revision with no
    // rendered face yet repeats blank + withheld, never
    // the binding text, even for a dangerous binding.
    d.receive(snapshot(3, [loadingKey({
      context: 'ctx-3', input_rev: 20, render_rev: 0,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      name: 'Trigger',
    }), dialSlot()]));
    d.flushFrames();
    await tick();
    ({ key } = d.els());
    assert.strictEqual(key.textContent, '',
      'page change: no fallback text, got: ' + key.textContent);
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'page change: press withheld until the face paints');
    d.receive({ t: 'slot', generation: 3, mode_rev: 1, slot: loadingKey({
      context: 'ctx-3', input_rev: 20, render_rev: 20,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      name: 'Trigger', image: 'data:EJECT', title: 'Eject',
    }) });
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:EJECT'],
      'page change: rendered face paints');
  }

  // Load neighbours: a broken rendered image keeps the
  // blank slot and withholds (never falls back to
  // binding text); a title-only rendered face settles and
  // presents; a settled reconnect snapshot (render_rev already
  // current) paints its face directly, never blank.
  {
    const d = await freshDeck({ failSrcs: ['data:BROKEN'] }, [keySlot({
      input_rev: 5, render_rev: 0, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: null, title: null,
    }), dialSlot()]);
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 5, render_rev: 5, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: 'data:BROKEN', title: null,
    }) });
    d.flushFrames();
    await tick();
    assert.strictEqual(key.textContent, '',
      'load: broken face stays text-free, got: ' + key.textContent);
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'load: broken face withholds presses');
    // Title-only render settles the same slot.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 5, render_rev: 5, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: null, title: 'Shields',
    }) });
    d.flushFrames();
    await tick();
    assert.match(key.textContent, /Shields/,
      'load: title-only rendered face paints');
    assert.ok(!key.children.some((c) =>
      c.classList && c.classList.contains('loading')),
      'load: title-only face has no placeholder visual');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'load: title-only face presents and presses');
    // Settled reconnect: render_rev already current in the
    // snapshot, so it is never blank and the face paints directly.
    d.receive(snapshot(3, [keySlot({
      input_rev: 30, render_rev: 30, image: 'data:LIGHTS', title: 'Lights',
    }), dialSlot()]));
    d.flushFrames();
    await tick();
    const settled = d.els().key;
    assert.deepStrictEqual(d.faceImgs(settled), ['data:LIGHTS'],
      'settled snapshot: face paints directly');
    assert.ok(!settled.children.some((c) =>
      c.classList && c.classList.contains('loading')),
      'settled snapshot: no placeholder visual');
    d.socket.sent.length = 0;
    d.tapKey(settled);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'settled snapshot: press fires once');
  }

  // Audit M1: a good current-rev face queued behind a slow
  // decode that ultimately fails must still paint — the blank
  // placeholder clears _facePending, so the failed branch must
  // capture it before rendering, or the slot sticks blank and
  // unpressable until some later update.
  {
    const d = await freshDeck({ manualSrcs: ['data:SLOWBROKEN'] }, [keySlot({
      input_rev: 5, render_rev: 0, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: null, title: null,
    }), dialSlot()]);
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 5, render_rev: 5, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: 'data:SLOWBROKEN', title: null,
    }) });
    d.flushFrames();
    await tick();
    assert.ok(d.pendingDecodes.has('data:SLOWBROKEN'),
      'M1: slow decode in flight');
    // Recovery face arrives during the decode: queued pending.
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 5, render_rev: 5, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: 'data:SHIELDS', title: 'Shields',
    }) });
    d.flushFrames();
    await tick();
    d.pendingDecodes.get('data:SLOWBROKEN').reject(new Error('decode failed'));
    await tick();
    d.flushFrames();
    await tick();
    assert.deepStrictEqual(d.faceImgs(key), ['data:SHIELDS'],
      'M1: queued recovery face paints after the failed decode');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'M1: recovered face presents and presses once');
  }

  // Load audit neighbours: edit mode on a loading tile still
  // selects (highlight shown) and drag-swaps — editing sends no
  // game input, so the presented-face gate must not block it —
  // and a broken image with a rendered title settles on the
  // title instead of sticking blank forever.
  {
    let dropEl = null;
    const d = await freshDeck(
      { elementFromPoint: () => dropEl },
      [keySlot({
        input_rev: 5, render_rev: 0, binding: 'pwr_shields',
        settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
        image: null, title: null,
      }), keySlot({
        key: 'k:1,0', context: 'ctx-2', column: 1, input_rev: 6,
        render_rev: 6,
      }), dialSlot()]);
    const { key } = d.els();
    dropEl = d.documentStub.getElementById('slot-k:1,0');
    d.dispatch(key, 'contextmenu');  // select for editing (admin)
    assert.ok(key.classList.contains('selected'),
      'load edit: loading tile shows the selection highlight');
    d.socket.sent.length = 0;
    d.dispatch(key, 'pointerdown');
    d.dispatch(key, 'pointermove', { clientX: 120, clientY: 10 });
    d.dispatch(key, 'pointerup', { clientX: 120, clientY: 10 });
    const swaps = d.sent().filter((m) => m.t === 'swap');
    assert.strictEqual(swaps.length, 1,
      'load edit: drag-swap from a loading tile sends one swap');
    assert.strictEqual(swaps[0].key, 'k:0,0');
    assert.strictEqual(swaps[0].to, 'k:1,0');
    assert.deepStrictEqual(d.inputs(), [],
      'load edit: editing sends zero game inputs');
  }
  {
    const d = await freshDeck({ failSrcs: ['data:BROKEN'] }, [keySlot({
      input_rev: 5, render_rev: 0, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: null, title: null,
    }), dialSlot()]);
    const { key } = d.els();
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      input_rev: 5, render_rev: 5, binding: 'pwr_shields',
      settings: { field_id: 'pwr_shields' }, name: 'State Toggle',
      image: 'data:BROKEN', title: 'Shields',
    }) });
    d.flushFrames();
    await tick();
    assert.match(key.textContent, /Shields/,
      'load: broken image with a title settles on the title');
    assert.ok(!key.children.some((c) =>
      c.classList && c.classList.contains('loading')),
      'load: broken image with a title has no placeholder visual');
    d.socket.sent.length = 0;
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'load: title face from a broken image presents and presses');
  }

  // B1 rotation, inspector flow: the open panel migrates to
  // the rotated context without the frame reloading (an
  // in-flight save / debounced edit / focus survives), and a
  // save notice under the new context is tracked, not dropped
  // as a stale panel's.
  {
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'contextmenu');  // select for editing (admin)
    const frame = d.documentStub.getElementById('pi');
    assert.match(frame.src || '', /context=ctx-1/,
      'B1 rotation: panel loaded for the original context');
    const loadedSrc = frame.src;
    d.receive({ t: 'slot', generation: 2, mode_rev: 1, slot: keySlot({
      context: 'ctx-2', input_rev: 9, render_rev: 1,
      binding: 'v_eject', settings: { action_name: 'v_eject' },
      image: null, title: null,
    }) });
    d.flushFrames();
    await tick();
    assert.strictEqual(frame.src, loadedSrc,
      'B1 rotation: panel frame is not reloaded on rebind');
    // The migrated panel reports its next save under ctx-2.
    d.sandbox.__voidglassPiMessage({
      voidglass: 'pi-save', settings: { action_name: 'v_doors' },
      seq: 'inst:1', context: 'ctx-2', prev_contexts: ['ctx-1'],
      save_kind: 'settings',
    });
    assert.strictEqual(
      d.documentStub.getElementById('save-state').textContent, 'Saving…',
      'B1 rotation: post-rotation save notice is tracked');
    d.sandbox.__voidglassPiMessage({
      voidglass: 'pi-saved', settings: { action_name: 'v_doors' },
      seq: 'inst:1', context: 'ctx-2', prev_contexts: ['ctx-1'],
      save_kind: 'settings',
    });
    assert.strictEqual(
      d.documentStub.getElementById('save-state').textContent, 'Saved ✓',
      'B1 rotation: post-rotation ack settles');
  }

  // B2: every dial button binds at pointerdown. Demo down ->
  // live globals -> lift -> real click sends nothing; a fresh
  // live click sequence sends exactly one.
  for (const text of ['◀', '▶', 'Tap', 'Hold']) {
    const d = await freshDeck();
    d.receive({ t: 'globals', mode_rev: 2, globals: { demo_mode: 'data' } });
    const b = d.els().button(text);
    assert.ok(b, 'dial button present: ' + text);
    d.dispatch(b, 'pointerdown');
    d.receive({ t: 'globals', mode_rev: 3, globals: { demo_mode: 'off' } });
    d.dispatch(b, 'pointerup');
    d.fireClick(b, 1);
    assert.deepStrictEqual(d.inputs(), [],
      `B2: ${text} Demo press cannot become a live action`);
    d.clickSequence(b);
    assert.strictEqual(d.inputs().length, 1,
      `B2: fresh live ${text} fires once`);
    assert.strictEqual(d.inputs()[0].mode_rev, 3,
      `B2: fresh live ${text} stamps the live revision`);
  }
  // B2: rebinding the turn between down and click retires it.
  {
    const d = await freshDeck();
    const b = d.els().button('▶');
    d.dispatch(b, 'pointerdown');
    d.receive({ t: 'slot', generation: 1, mode_rev: 1, slot: dialSlot({
      input_rev: 102, binding: 'turn_right_action=v_doors',
      settings: { turn_right_action: 'v_doors' },
    }) });
    d.dispatch(b, 'pointerup');
    d.fireClick(b, 1);
    assert.deepStrictEqual(d.inputs(), [],
      'B2: rebind between down and click sends nothing');
    d.clickSequence(b);
    assert.strictEqual(d.inputs().length, 1,
      'B2: fresh turn after rebind fires once');
    assert.strictEqual(d.inputs()[0].input_rev, 102);
  }
  // B2: keyboard activation is single-shot, and a later
  // pointer click is not eaten by keyboard suppression.
  {
    const d = await freshDeck();
    const b = d.els().button('▶');
    d.dispatch(b, 'keydown', { key: ' ' });
    d.dispatch(b, 'keydown', { key: ' ', repeat: true });
    d.dispatch(b, 'keyup', { key: ' ' });
    d.fireClick(b, 0);  // native keyboard click, if it arrives
    assert.strictEqual(d.inputs().length, 1,
      'B2: keyboard Space fires exactly once');
    d.clickSequence(b);
    assert.strictEqual(d.inputs().length, 2,
      'B2: pointer click after keyboard still fires');
  }
  // B2 Push: down in Demo, live before lift: distinct
  // cancel, no ordinary release.
  {
    const d = await freshDeck();
    d.receive({ t: 'globals', mode_rev: 2, globals: { demo_mode: 'deaths' } });
    const push = d.els().button('Push');
    d.dispatch(push, 'pointerdown');
    assert.strictEqual(d.inputs().filter((m) => m.t === 'dial' && m.down).length, 1,
      'B2: Push down sent in Demo');
    d.receive({ t: 'globals', mode_rev: 3, globals: { demo_mode: 'off' } });
    d.dispatch(push, 'pointerup');
    d.fireClick(push, 1);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'dial' && !m.down).length, 0,
      'B2: Push lift after mode loss is not an ordinary release');
    assert.ok(d.sent().some((m) => m.t === 'cancel'),
      'B2: Push mode loss cancels distinctly');
  }
  // Round4 H1: Push accepts primary pointer/keyboard only;
  // right/middle/Alt send nothing, repeated x3 without reload,
  // fresh primary pair still works each time.
  {
    const d = await freshDeck();
    const push = d.els().button('Push');
    for (let i = 0; i < 3; i++) {
      for (const ev of [{ button: 2 }, { button: 1 }, { button: 0, altKey: true }, { button: 0, ctrlKey: true }, { button: 0, metaKey: true }, { button: 0, shiftKey: true }]) {
        d.dispatch(push, 'pointerdown', ev);
        d.dispatch(push, 'contextmenu', ev);
        d.dispatch(push, 'pointerup', ev);
        d.fireClick(push, 1);
      }
      assert.strictEqual(d.inputs().length, 2 * i,
        `R4-H1: secondary/Alt Push sends nothing (run ${i + 1})`);
      d.dispatch(push, 'pointerdown');
      d.dispatch(push, 'pointerup');
      assert.strictEqual(
        d.inputs().filter((m) => m.t === 'dial').length, 2 * (i + 1),
        `R4-H1: fresh primary Push pair fires (run ${i + 1})`);
    }
    d.dispatch(push, 'keydown', { key: ' ', altKey: true });
    d.dispatch(push, 'keyup', { key: ' ', altKey: true });
    assert.strictEqual(d.inputs().filter((m) => m.t === 'dial').length, 6,
      'R4-H1: Alt+Space Push sends nothing');
    d.dispatch(push, 'keydown', { key: ' ' });
    d.dispatch(push, 'keydown', { key: ' ', repeat: true });
    d.dispatch(push, 'keyup', { key: ' ' });
    assert.strictEqual(d.inputs().filter((m) => m.t === 'dial').length, 8,
      'R4-H1: keyboard Push one pair, repeat ignored');
  }
  // Round4 H1: wheel turns on plain vertical only; horizontal,
  // zero-vertical and Ctrl/Meta zoom send nothing and do not
  // consume the throttle, repeated x3.
  {
    const d = await freshDeck();
    const { panel } = d.els();
    const wheelEv = (ev) => { d.advanceNow(100); d.dispatch(panel, 'wheel', ev); };
    for (let i = 0; i < 3; i++) {
      wheelEv({ deltaX: -80, deltaY: 0 });
      wheelEv({ deltaX: 80, deltaY: 0 });
      wheelEv({ deltaX: 90, deltaY: 80 });
      wheelEv({ deltaY: 80, ctrlKey: true });
      wheelEv({ deltaY: -80, metaKey: true });
      wheelEv({ deltaY: 80, altKey: true });
      wheelEv({ deltaY: 80, shiftKey: true });
      assert.strictEqual(d.inputs().filter((m) => m.t === 'rotate').length, 2 * i,
        `R4-H1: horizontal/zoom wheel sends nothing (run ${i + 1})`);
      wheelEv({ deltaY: -80 });
      wheelEv({ deltaY: 80 });
      const turns = d.inputs().filter((m) => m.t === 'rotate');
      assert.strictEqual(turns.length, 2 * (i + 1),
        `R4-H1: plain vertical wheel turns (run ${i + 1})`);
      assert.deepStrictEqual(turns.slice(-2).map((m) => m.ticks), [-1, 1],
        `R4-H1: vertical wheel signs preserved (run ${i + 1})`);
    }
  }
  // B2 neighbour: a slot carrying an unexplained mode
  // revision suspends input instead of adopting the revision
  // behind a Demo banner.
  {
    const d = await freshDeck();
    d.receive({ t: 'globals', mode_rev: 2, globals: { demo_mode: 'data' } });
    d.receive({ t: 'slot', generation: 1, mode_rev: 3, slot: keySlot() });
    const { key } = d.els();
    d.tapKey(key);
    assert.deepStrictEqual(d.inputs(), [],
      'B2: unexplained mode revision suspends input');
    assert.match(d.byId.get('banner').textContent, /unknown/i,
      'B2: banner says mode unknown, got: ' + d.byId.get('banner').textContent);
    d.receive({ t: 'globals', mode_rev: 3, globals: { demo_mode: 'off' } });
    d.tapKey(key);
    assert.strictEqual(d.inputs().filter((m) => m.t === 'key').length, 2,
      'B2: matching globals resume input');
    assert.strictEqual(d.inputs()[0].mode_rev, 3);
  }

  // M2: reopening while the socket is down cannot show a
  // code; reconnect + revalidation restores it.
  {
    const pending = [];
    let fetches = 0;
    const fetch = () => { fetches++; return new Promise((r) => pending.push(r)); };
    const qrReply = (code, revision, expires = 600000) => ({
      ok: true,
      json: async () => ({
        code, url: 'http://x/#pair=' + code, plain_url: 'http://x/',
        qr: null, candidates: [], revision, epoch: 'epoch-a',
        expires_in_ms: expires,
      }),
    });
    const d = await freshDeck({ fetch });
    const shown = () => d.documentStub.getElementById('pair-qr-manual').textContent;
    d.socket.onclose();
    d.byId.get('pair-tablet').onclick();
    await tick();
    assert.strictEqual(fetches, 0,
      'M2: reopen while socket down does not even fetch a code');
    assert.strictEqual(shown(), '', 'M2: no code shown while down');
    assert.match(d.documentStub.getElementById('pair-qr-url').textContent,
      /Connection lost/, 'M2: panel explains the hidden code');
    d.byId.get('pair-qr-refresh').onclick();
    await tick();
    assert.strictEqual(fetches, 0,
      'M2: refresh while socket down does not fetch either');
    // Reconnect: join snapshot revalidates epoch+revision.
    d.receive(snapshot(2, [keySlot(), dialSlot()],
      { pair_code: { epoch: 'epoch-a', revision: 15 } }));
    d.flushFrames();
    await tick();
    d.byId.get('pair-qr-refresh').onclick();
    assert.strictEqual(fetches, 1, 'M2: fetch resumes after revalidation');
    pending.shift()(qrReply('151515', 15));
    await tick();
    assert.strictEqual(shown(), '151515',
      'M2: current code shows after reconnect (positive control)');
    // Fetch in flight, socket drops: response is discarded.
    d.byId.get('pair-qr-refresh').onclick();
    d.socket.onclose();
    pending.shift()(qrReply('161616', 16));
    await tick();
    assert.strictEqual(shown(), '',
      'M2: fetch resolving after socket drop is not shown');
  }
  // M2: transit is deducted from the relative lifetime; a
  // response crossing expiry in transit is never displayed.
  {
    const pending = [];
    const fetch = () => new Promise((r) => pending.push(r));
    const d = await freshDeck({ fetch });
    const shown = () => d.documentStub.getElementById('pair-qr-manual').textContent;
    d.byId.get('pair-tablet').onclick();
    await tick(60);  // response in transit past its lifetime
    pending.shift()({ ok: true, json: async () => ({
      code: '202020', url: 'http://x/#pair=202020', plain_url: 'http://x/',
      qr: null, candidates: [], revision: 20, epoch: 'epoch-a',
      expires_in_ms: 20,
    }) });
    await tick();
    assert.strictEqual(shown(), '',
      'M2: code expiring in transit is never displayed');
    assert.match(d.documentStub.getElementById('pair-qr-url').textContent,
      /expired/, 'M2: panel says the code expired');
    // Positive control with transit deducted from the timer.
    d.byId.get('pair-qr-refresh').onclick();
    await tick(40);
    pending.shift()({ ok: true, json: async () => ({
      code: '212121', url: 'http://x/#pair=212121', plain_url: 'http://x/',
      qr: null, candidates: [], revision: 21, epoch: 'epoch-a',
      expires_in_ms: 5000,
    }) });
    await tick();
    assert.strictEqual(shown(), '212121', 'M2: live code shows');
    const expiryTimers = [...d.timers.values()].map((t) => t.ms)
      .filter((ms) => ms > 1000 && ms <= 5000);
    assert.ok(expiryTimers.length && expiryTimers.every((ms) => ms < 4975),
      'M2: expiry timer deducts transit, got: ' + expiryTimers.join(','));
    d.fireTimers();
    assert.strictEqual(shown(), '', 'M2: expiry blanks the panel');
  }

  // B3: still beats are sequenced with monotonic held_ms from
  // the down send; exactly one still_final on the first tick at
  // held_ms >= 1600 while still down; beats continue after it;
  // lift stops generation, and an early lift never finals.
  {
    const d = await freshDeck();
    const { key } = d.els();
    d.dispatch(key, 'pointerdown');
    d.fireTimers(120);  // down sent; still timer armed
    assert.strictEqual(d.inputs().filter((m) => m.down).length, 1,
      'B3: down sent (positive control)');
    const beats = () => d.sent().filter((m) =>
      m.t === 'still' || m.t === 'still_final');
    for (let step = 1; step <= 9; step++) {
      d.advanceNow(200);
      d.fireIntervals(200);
    }
    assert.deepStrictEqual(beats().map((m) => [m.t, m.seq, m.held_ms]), [
      ['still', 1, 200], ['still', 2, 400], ['still', 3, 600],
      ['still', 4, 800], ['still', 5, 1000], ['still', 6, 1200],
      ['still', 7, 1400], ['still_final', 8, 1600], ['still', 9, 1800],
    ], 'B3: seq from 1, held_ms monotonic, one final at 1600, beats continue');
    assert.ok(beats().every((m) => m.key === 'k:0,0' && m.gesture),
      'B3: beats name key and gesture');
    d.dispatch(key, 'pointerup');
    const sentAtLift = d.sent().length;
    d.advanceNow(1000);
    d.fireIntervals(200);
    assert.strictEqual(d.sent().length, sentAtLift,
      'B3: no beat generated after lift');
    // Early lift: no final is ever generated for that gesture.
    const d2 = await freshDeck();
    const key2 = d2.els().key;
    d2.dispatch(key2, 'pointerdown');
    d2.fireTimers(120);
    for (let step = 1; step <= 7; step++) {
      d2.advanceNow(200);
      d2.fireIntervals(200);
    }
    d2.dispatch(key2, 'pointerup');  // lifted at 1400 held_ms
    d2.advanceNow(1000);
    d2.fireIntervals(200);
    const beats2 = d2.sent().filter((m) =>
      m.t === 'still' || m.t === 'still_final');
    assert.strictEqual(beats2.length, 7, 'B3: early lift stops beats');
    assert.ok(beats2.every((m) => m.t === 'still'),
      'B3: early lift generates no still_final');
    // Cancel (blur) also stops generation.
    const d3 = await freshDeck();
    const key3 = d3.els().key;
    d3.dispatch(key3, 'pointerdown');
    d3.fireTimers(120);
    d3.advanceNow(200);
    d3.fireIntervals(200);
    for (const fn of d3.sandbox._windowListeners.blur || []) fn();
    const sentAtCancel = d3.sent().length;
    d3.advanceNow(2000);
    d3.fireIntervals(200);
    assert.strictEqual(d3.sent().length, sentAtCancel,
      'B3: no beat generated after cancel');
    assert.ok(d3.sent().some((m) => m.t === 'cancel'),
      'B3: blur cancels distinctly');
  }

  // H1 (public preflight): one owner per physical contact.
  // A modified key press must never become repeated dial
  // commands through the browser's native click, a modified
  // strip touch must never tap/hold/scrub, and plain controls
  // plus standalone accessible activation keep working.
  // Native activation is simulated faithfully: Enter's click
  // is generated during keydown and Space's after keyup, in
  // each case only when the keydown was not prevented; forced
  // echo clicks are also dispatched while a contact is held
  // to prove its owner ignores them. Every sequence repeats
  // x3 without reload, with a plain positive control after
  // each refusal.
  {
    const d = await freshDeck();
    const count = () => d.inputs().length;
    const clickMod = (el, detail, mods = {}) => {
      d.dispatch(el, 'click', { detail, ...mods });
      if (el.onclick) {
        el.onclick({ detail, preventDefault() {}, target: el, ...mods });
      }
    };
    const keyEv = (el, type, ev = {}) => {
      const e = { key: 'Enter', repeat: false, altKey: false,
        ctrlKey: false, metaKey: false, shiftKey: false,
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        target: el, ...ev };
      for (const fn of [...(el._listeners[type] || [])]) fn(e);
      return e;
    };
    const MODS = [{ shiftKey: true }, { ctrlKey: true },
      { metaKey: true }, { altKey: true }];
    for (const text of ['◀', '▶', 'Tap', 'Hold', 'Push']) {
      const el = d.els().button(text);
      const plain = text === 'Push' ? 2 : 1;  // Push is a down/up pair
      for (let cycle = 0; cycle < 3; cycle++) {
        let base = count();
        // Modified Enter, one auto-repeat, forced native
        // echoes, modifier released before the key: nothing.
        for (const mod of MODS) {
          const down = keyEv(el, 'keydown', mod);
          assert.ok(down.defaultPrevented,
            `H1: ${text} modified Enter consumed (cycle ${cycle + 1})`);
          clickMod(el, 0, mod);  // native echo, if generated
          keyEv(el, 'keydown', { ...mod, repeat: true });
          clickMod(el, 0, mod);  // repeat echo
          keyEv(el, 'keyup', {});  // modifier already released
          assert.strictEqual(count(), base,
            `H1: ${text} modified Enter+repeat sends nothing (cycle ${cycle + 1})`);
        }
        // Plain Enter with repeat and echoes: exactly one.
        keyEv(el, 'keydown', {});
        clickMod(el, 0, {});
        keyEv(el, 'keydown', { repeat: true });
        clickMod(el, 0, {});
        keyEv(el, 'keyup', {});
        assert.strictEqual(count(), base + plain,
          `H1: ${text} plain Enter fires once (cycle ${cycle + 1})`);
        base = count();
        // Modified Space with repeat: nothing, and its
        // would-be native click after keyup is absorbed.
        const sDown = keyEv(el, 'keydown', { key: ' ', shiftKey: true });
        assert.ok(sDown.defaultPrevented,
          `H1: ${text} modified Space consumed (cycle ${cycle + 1})`);
        keyEv(el, 'keydown', { key: ' ', shiftKey: true, repeat: true });
        clickMod(el, 0, { shiftKey: true });  // forced echo while held
        keyEv(el, 'keyup', { key: ' ', shiftKey: true });
        if (!sDown.defaultPrevented) clickMod(el, 0, { shiftKey: true });
        clickMod(el, 0, { shiftKey: true });  // late echo, same task
        assert.strictEqual(count(), base,
          `H1: ${text} Shift+Space+repeat sends nothing (cycle ${cycle + 1})`);
        d.fireTimers(0);  // echo window expires with the task
        // Plain Space with repeat: exactly one.
        const pDown = keyEv(el, 'keydown', { key: ' ' });
        keyEv(el, 'keydown', { key: ' ', repeat: true });
        keyEv(el, 'keyup', { key: ' ' });
        if (!pDown.defaultPrevented) clickMod(el, 0, {});
        assert.strictEqual(count(), base + plain,
          `H1: ${text} plain Space fires once (cycle ${cycle + 1})`);
        d.fireTimers(0);
        base = count();
        // Standalone accessible activation (no owning
        // contact): discrete buttons fire once; Push is a
        // hold and a click alone still issues no press.
        clickMod(el, 0, {});
        assert.strictEqual(count(), base + (text === 'Push' ? 0 : 1),
          `H1: ${text} standalone click (cycle ${cycle + 1})`);
      }
    }
    // No stale suppression: a standalone click right after a
    // plain or a modified Enter is fresh input, not an echo.
    const right = d.els().button('▶');
    for (let cycle = 0; cycle < 3; cycle++) {
      let base = count();
      keyEv(right, 'keydown', {}); keyEv(right, 'keyup', {});
      clickMod(right, 0, {});
      assert.strictEqual(count(), base + 2,
        `H1: standalone after plain Enter fires (cycle ${cycle + 1})`);
      base = count();
      keyEv(right, 'keydown', { shiftKey: true });
      keyEv(right, 'keydown', { shiftKey: true, repeat: true });
      keyEv(right, 'keyup', {});
      clickMod(right, 0, {});
      assert.strictEqual(count(), base + 1,
        `H1: standalone after Shift+Enter fires (cycle ${cycle + 1})`);
      base = count();
      d.clickSequence(right);
      assert.strictEqual(count(), base + 1,
        `H1: plain pointer turn after keyboard fires (cycle ${cycle + 1})`);
    }
    // Modified pointer contacts: discrete button and strip,
    // including a drag/scrub and the modifier released
    // before lift and click. Plain controls either side.
    const { panel } = d.els();
    for (let cycle = 0; cycle < 3; cycle++) {
      let base = count();
      for (const mod of MODS) {
        d.dispatch(right, 'pointerdown', { pointerId: 7, ...mod });
        d.dispatch(right, 'pointerup', { pointerId: 7, ...mod });
        clickMod(right, 1, mod);
        assert.strictEqual(count(), base,
          `H1: modified pointer turn sends nothing (cycle ${cycle + 1})`);
      }
      d.dispatch(right, 'pointerdown', { pointerId: 7, shiftKey: true });
      d.dispatch(right, 'pointerup', { pointerId: 7 });
      clickMod(right, 1, {});
      assert.strictEqual(count(), base,
        `H1: modifier released mid-contact cannot arm a turn (cycle ${cycle + 1})`);
      d.clickSequence(right);
      assert.strictEqual(count(), base + 1,
        `H1: plain pointer turn fires (cycle ${cycle + 1})`);
      base = count();
      for (const mod of MODS) {
        d.dispatch(panel, 'pointerdown', { pointerId: 8, ...mod });
        d.dispatch(panel, 'pointermove',
          { pointerId: 8, clientX: 160, ...mod });  // scrub drag
        d.dispatch(panel, 'pointerup', { pointerId: 8, ...mod });
        // Alt+click inspects on admin; covered separately.
        if (!mod.altKey) clickMod(panel, 1, mod);
        assert.strictEqual(count(), base,
          `H1: modified strip touch/drag sends nothing (cycle ${cycle + 1})`);
      }
      d.dispatch(panel, 'pointerdown', { pointerId: 8, shiftKey: true });
      d.dispatch(panel, 'pointermove', { pointerId: 8, clientX: 160 });
      d.dispatch(panel, 'pointerup', { pointerId: 8 });
      clickMod(panel, 1, {});
      assert.strictEqual(count(), base,
        `H1: modifier released mid-strip-drag cannot arm a scrub (cycle ${cycle + 1})`);
      d.dispatch(panel, 'pointerdown', { pointerId: 8 });
      d.dispatch(panel, 'pointerup', { pointerId: 8 });
      assert.strictEqual(count(), base + 1,
        `H1: plain strip tap fires (cycle ${cycle + 1})`);
      base = count();
      d.dispatch(panel, 'pointerdown', { pointerId: 8 });
      d.dispatch(panel, 'pointermove', { pointerId: 8, clientX: 60 });
      d.dispatch(panel, 'pointerup', { pointerId: 8 });
      assert.strictEqual(count(), base + 1,
        `H1: plain strip scrub turns once (cycle ${cycle + 1})`);
      assert.strictEqual(d.inputs().at(-1).t, 'rotate',
        `H1: plain strip scrub is a turn (cycle ${cycle + 1})`);
    }
  }
  // H1: Alt+click on the strip still inspects on admin and
  // issues no dial input; while editing, keyboard, pointer
  // and standalone activation on dial buttons issue nothing.
  {
    const d = await freshDeck();
    const { panel } = d.els();
    const right = d.els().button('▶');
    d.clickSequence(right);
    assert.strictEqual(d.inputs().length, 1,
      'H1: plain turn before edit (positive control)');
    d.dispatch(panel, 'pointerdown', { pointerId: 8, altKey: true });
    d.dispatch(panel, 'pointermove', { pointerId: 8, clientX: 160, altKey: true });
    d.dispatch(panel, 'pointerup', { pointerId: 8, altKey: true });
    d.dispatch(panel, 'click', { detail: 1, altKey: true });
    assert.strictEqual(d.inputs().length, 1,
      'H1: Alt strip touch/drag/click sends no dial input');
    assert.ok(right.disabled, 'H1: Alt+click entered edit on admin');
    for (const fn of [...(right._listeners.keydown || [])]) {
      fn({ key: 'Enter', repeat: false, preventDefault() {}, target: right });
    }
    d.clickSequence(right);
    if (right.onclick) right.onclick({ detail: 0, preventDefault() {}, target: right });
    assert.strictEqual(d.inputs().length, 1,
      'H1: editing admits no keyboard/pointer/standalone turn');
  }
  // H1: blur and second starts. A held Push cancelled by
  // blur releases nothing and a fresh press still works; a
  // second start for a held origin (Enter while Space is
  // held, a repeat pointerdown for a held pointer) issues
  // nothing and does not steal the owner's ending.
  {
    const d = await freshDeck();
    const count = () => d.inputs().length;
    const keyEv = (el, type, ev = {}) => {
      const e = { key: 'Enter', repeat: false, altKey: false,
        ctrlKey: false, metaKey: false, shiftKey: false,
        preventDefault() {}, target: el, ...ev };
      for (const fn of [...(el._listeners[type] || [])]) fn(e);
      return e;
    };
    const blur = () => {
      for (const fn of d.sandbox._windowListeners.blur || []) fn();
    };
    const push = d.els().button('Push');
    const right = d.els().button('▶');
    for (let cycle = 0; cycle < 3; cycle++) {
      let base = count();
      keyEv(push, 'keydown', {});
      assert.strictEqual(count(), base + 1,
        `H1: Push down before blur (cycle ${cycle + 1})`);
      blur();
      keyEv(push, 'keyup', {});
      if (push.onclick) push.onclick({ detail: 0, preventDefault() {}, target: push });
      assert.strictEqual(count(), base + 1,
        `H1: blur-cancelled Push releases nothing (cycle ${cycle + 1})`);
      assert.ok(d.sent().some((m) => m.t === 'cancel'),
        `H1: blur cancels Push distinctly (cycle ${cycle + 1})`);
      keyEv(push, 'keydown', {}); keyEv(push, 'keyup', {});
      assert.strictEqual(count(), base + 3,
        `H1: fresh Push pair after blur (cycle ${cycle + 1})`);
      // Rejected key held across blur, keyup lost: the next
      // plain press is fresh, not a repeat of the rejected one.
      base = count();
      keyEv(right, 'keydown', { shiftKey: true });
      blur();
      keyEv(right, 'keydown', {}); keyEv(right, 'keyup', {});
      assert.strictEqual(count(), base + 1,
        `H1: plain Enter after blurred Shift+Enter fires once (cycle ${cycle + 1})`);
      // Second keyboard start while Space is held.
      base = count();
      keyEv(right, 'keydown', { key: ' ' });
      keyEv(right, 'keydown', {});  // Enter, second start
      if (right.onclick) right.onclick({ detail: 0, preventDefault() {}, target: right });
      keyEv(right, 'keyup', {});  // Enter up does not end Space
      keyEv(right, 'keyup', { key: ' ' });
      d.fireTimers(0);
      assert.strictEqual(count(), base + 1,
        `H1: second start for held keyboard sends nothing (cycle ${cycle + 1})`);
      keyEv(right, 'keydown', {}); keyEv(right, 'keyup', {});
      assert.strictEqual(count(), base + 2,
        `H1: fresh Enter after held Space fires (cycle ${cycle + 1})`);
      // Second pointer start for a held pointer, on another
      // control: the Push owner keeps its matched release.
      base = count();
      d.dispatch(push, 'pointerdown', { pointerId: 3 });
      d.dispatch(right, 'pointerdown', { pointerId: 3 });
      d.dispatch(right, 'pointerup', { pointerId: 3 });
      d.fireClick(right, 1);
      d.dispatch(push, 'pointerup', { pointerId: 3 });
      assert.deepStrictEqual(
        d.inputs().slice(base).map((m) => [m.t, m.down]),
        [['dial', true], ['dial', false]],
        `H1: held pointer cannot start a second control (cycle ${cycle + 1})`);
    }
  }

  // Lost pointer ending (audit M1): a drag-off release
  // outside a discrete button, a rejected strip contact or a
  // rejected Push contact is delivered to whatever is under
  // the pointer, never to the owner (none of those capture),
  // so the record used to stay held and wedge that pointerId
  // for every dial surface. The window ending must finish
  // the contact with no effect, and the same pointerId must
  // then work on another control. On-element endings bubble
  // to the window after the owner handler, so every helper
  // below delivers that window ending too: a discrete click
  // still fires, a strip tap still taps, Push still pairs.
  // Every sequence repeats x3 without reload.
  {
    const d = await freshDeck();
    const { panel } = d.els();
    const right = d.els().button('▶');
    const push = d.els().button('Push');
    const count = () => d.inputs().length;
    // An ending delivered outside the owner: it reaches the
    // window (target under the pointer), not the owner.
    const windowEnd = (type, ev = {}) => {
      const e = { pointerId: 11,
        button: type === 'pointercancel' ? -1 : 0,
        clientX: 500, clientY: 500, preventDefault() {},
        target: d.documentStub.body, ...ev };
      for (const fn of [...(d.sandbox._windowListeners[type] || [])]) fn(e);
    };
    // Positive other-control controls, same pointerId, with
    // the faithful owner-then-window ending order.
    const turnOther = (id) => {
      d.dispatch(right, 'pointerdown', { pointerId: id });
      d.dispatch(right, 'pointerup', { pointerId: id });
      windowEnd('pointerup', { pointerId: id, clientX: 10, clientY: 10 });
      d.fireClick(right, 1);
    };
    const pushOther = (id) => {
      d.dispatch(push, 'pointerdown', { pointerId: id });
      d.dispatch(push, 'pointerup', { pointerId: id });
      windowEnd('pointerup', { pointerId: id, clientX: 10, clientY: 10 });
      d.fireClick(push, 1);
    };
    const stripTapOther = (id) => {
      d.dispatch(panel, 'pointerdown', { pointerId: id });
      d.dispatch(panel, 'pointerup', { pointerId: id });
      windowEnd('pointerup', { pointerId: id, clientX: 10, clientY: 10 });
    };
    // Discrete buttons, active: drag off and release (or
    // cancel) outside; no click reaches the button, and a
    // forced click afterwards is not promoted either.
    for (const text of ['◀', '▶', 'Tap', 'Hold']) {
      const el = d.els().button(text);
      for (let cycle = 0; cycle < 3; cycle++) {
        const base = count();
        d.dispatch(el, 'pointerdown', { pointerId: 11 });
        windowEnd(cycle === 1 ? 'pointercancel' : 'pointerup',
          { pointerId: 11 });
        d.fireClick(el, 1);  // no owner left to promote
        assert.strictEqual(count(), base,
          `M1: ${text} drag-off release sends nothing (cycle ${cycle + 1})`);
        pushOther(11);
        assert.strictEqual(count(), base + 2,
          `M1: same pointer Push pair after ${text} drag-off (cycle ${cycle + 1})`);
      }
    }
    // Discrete buttons, rejected (modified/secondary):
    // drag-off ending outside, then another control works.
    for (const text of ['◀', '▶', 'Tap', 'Hold']) {
      const el = d.els().button(text);
      const starts = [{ shiftKey: true }, { button: 2 }, { ctrlKey: true }];
      for (let cycle = 0; cycle < 3; cycle++) {
        const base = count();
        d.dispatch(el, 'pointerdown', { pointerId: 11, ...starts[cycle] });
        windowEnd(cycle === 2 ? 'pointercancel' : 'pointerup',
          { pointerId: 11, button: starts[cycle].button || 0 });
        d.fireClick(el, 1);
        assert.strictEqual(count(), base,
          `M1: rejected ${text} drag-off sends nothing (cycle ${cycle + 1})`);
        stripTapOther(11);
        assert.strictEqual(count(), base + 1,
          `M1: same pointer strip tap after rejected ${text} (cycle ${cycle + 1})`);
      }
    }
    // Rejected strip: modified/secondary drag, release
    // outside; no tap/hold/scrub, then a turn works.
    {
      const starts = [{ shiftKey: true }, { button: 2 }, { metaKey: true }];
      for (let cycle = 0; cycle < 3; cycle++) {
        const base = count();
        d.dispatch(panel, 'pointerdown', { pointerId: 12, ...starts[cycle] });
        d.dispatch(panel, 'pointermove',
          { pointerId: 12, clientX: 160, ...starts[cycle] });
        windowEnd(cycle === 2 ? 'pointercancel' : 'pointerup',
          { pointerId: 12, button: starts[cycle].button || 0 });
        d.dispatch(panel, 'click', { detail: 1 });
        assert.strictEqual(count(), base,
          `M1: rejected strip drag-off sends nothing (cycle ${cycle + 1})`);
        turnOther(12);
        assert.strictEqual(count(), base + 1,
          `M1: same pointer turn after rejected strip (cycle ${cycle + 1})`);
      }
    }
    // Active strip: capture retargets a drag-off release to
    // the panel (far, so no tap); a vertical swipe cancels;
    // and if capture itself fails the window ending finishes
    // the contact. A turn on the same pointer follows each.
    for (let cycle = 0; cycle < 3; cycle++) {
      const base = count();
      const captureStub = panel.setPointerCapture;
      if (cycle === 2) {
        panel.setPointerCapture = () => { throw new Error('no capture'); };
      }
      d.dispatch(panel, 'pointerdown', { pointerId: 12 });
      if (cycle === 1) {
        d.dispatch(panel, 'pointermove',
          { pointerId: 12, clientX: 10, clientY: 160 });  // swipe: cancel
      }
      if (cycle === 2) {
        windowEnd('pointerup', { pointerId: 12 });  // capture lost
        panel.setPointerCapture = captureStub;
      } else {
        d.dispatch(panel, 'pointerup',
          { pointerId: 12, clientX: 500, clientY: 500 });
        windowEnd('pointerup', { pointerId: 12 });
      }
      assert.strictEqual(count(), base,
        `M1: active strip drag-off sends no tap (cycle ${cycle + 1})`);
      turnOther(12);
      assert.strictEqual(count(), base + 1,
        `M1: same pointer turn after strip drag-off (cycle ${cycle + 1})`);
    }
    // Active strip scrub, then drag-off release: the scrub
    // stands, no tap is added, the pointer is free again.
    {
      const base = count();
      d.dispatch(panel, 'pointerdown', { pointerId: 12 });
      d.dispatch(panel, 'pointermove', { pointerId: 12, clientX: 60 });
      d.dispatch(panel, 'pointerup',
        { pointerId: 12, clientX: 500, clientY: 500 });
      windowEnd('pointerup', { pointerId: 12 });
      assert.strictEqual(count(), base + 1,
        'M1: strip scrub then drag-off adds no tap');
      assert.strictEqual(d.inputs().at(-1).t, 'rotate',
        'M1: strip scrub before drag-off is the turn');
      turnOther(12);
      assert.strictEqual(count(), base + 2,
        'M1: same pointer turn after scrub drag-off');
    }
    // Rejected Push: modified/secondary drag-off release
    // outside; no press, then a turn works.
    {
      const starts = [{ shiftKey: true }, { button: 2 }, { ctrlKey: true }];
      for (let cycle = 0; cycle < 3; cycle++) {
        const base = count();
        d.dispatch(push, 'pointerdown', { pointerId: 13, ...starts[cycle] });
        d.dispatch(push, 'pointermove',
          { pointerId: 13, clientX: 500, clientY: 500, ...starts[cycle] });
        windowEnd(cycle === 2 ? 'pointercancel' : 'pointerup',
          { pointerId: 13, button: starts[cycle].button || 0 });
        d.fireClick(push, 1);
        assert.strictEqual(count(), base,
          `M1: rejected Push drag-off sends nothing (cycle ${cycle + 1})`);
        turnOther(13);
        assert.strictEqual(count(), base + 1,
          `M1: same pointer turn after rejected Push (cycle ${cycle + 1})`);
      }
    }
    // Active Push drag-off: the move out cancels distinctly,
    // the outside release is never an ordinary release, and
    // both another control and a fresh Push pair then work
    // on the same pointer. Cycle 3 loses capture instead:
    // the window ending alone must finish it, still with no
    // ordinary release.
    for (let cycle = 0; cycle < 3; cycle++) {
      const base = count();
      const cancels = d.sent().filter((m) => m.t === 'cancel').length;
      const captureStub = push.setPointerCapture;
      if (cycle === 2) {
        push.setPointerCapture = () => { throw new Error('no capture'); };
      }
      d.dispatch(push, 'pointerdown', { pointerId: 13 });
      assert.strictEqual(count(), base + 1,
        `M1: Push down before drag-off (cycle ${cycle + 1})`);
      if (cycle === 2) {
        windowEnd('pointerup', { pointerId: 13 });  // capture lost
        push.setPointerCapture = captureStub;
      } else {
        d.dispatch(push, 'pointermove',
          { pointerId: 13, clientX: 500, clientY: 500 });
        if (cycle === 1) {
          windowEnd('pointercancel', { pointerId: 13 });
        } else {
          d.dispatch(push, 'pointerup',
            { pointerId: 13, clientX: 500, clientY: 500 });
          windowEnd('pointerup', { pointerId: 13 });
        }
      }
      d.fireClick(push, 1);
      assert.strictEqual(count(), base + 1,
        `M1: Push drag-off sends no ordinary release (cycle ${cycle + 1})`);
      assert.ok(d.sent().filter((m) => m.t === 'cancel').length > cancels,
        `M1: Push drag-off cancels distinctly (cycle ${cycle + 1})`);
      turnOther(13);
      assert.strictEqual(count(), base + 2,
        `M1: same pointer turn after Push drag-off (cycle ${cycle + 1})`);
      pushOther(13);
      assert.strictEqual(count(), base + 4,
        `M1: fresh Push pair after drag-off (cycle ${cycle + 1})`);
    }
    // Releasing a different mouse button is not this
    // contact's ending: a held primary discrete contact
    // survives a secondary release elsewhere and still
    // clicks; a rejected secondary strip/Push contact
    // survives a primary release elsewhere (the pointer is
    // still owned) and ends on its own button's release.
    {
      let base = count();
      d.dispatch(right, 'pointerdown', { pointerId: 14 });
      windowEnd('pointerup', { pointerId: 14, button: 2 });
      d.dispatch(right, 'pointerup', { pointerId: 14 });
      windowEnd('pointerup', { pointerId: 14, clientX: 10, clientY: 10 });
      d.fireClick(right, 1);
      assert.strictEqual(count(), base + 1,
        'M1: secondary release does not end a primary contact');
      for (const el of [panel, push]) {
        base = count();
        d.dispatch(el, 'pointerdown', { pointerId: 14, button: 2 });
        windowEnd('pointerup', { pointerId: 14, button: 0 });
        turnOther(14);  // still owned: this start is ignored
        assert.strictEqual(count(), base,
          'M1: primary release does not end a secondary contact');
        windowEnd('pointerup', { pointerId: 14, button: 2 });
        turnOther(14);
        assert.strictEqual(count(), base + 1,
          'M1: own-button release frees the pointer');
      }
    }
    // Ending never delivered (released outside the browser
    // window): a buttons-free move afterwards finishes the
    // contact; a held move (button still down) does not.
    for (const el of [right, panel, push]) {
      const base = count();
      const start = el === right ? {} : { shiftKey: true };
      d.dispatch(el, 'pointerdown', { pointerId: 16, ...start });
      for (const fn of [...(d.sandbox._windowListeners.pointermove || [])]) {
        fn({ pointerId: 16, buttons: 1, clientX: 500, clientY: 500,
          preventDefault() {}, target: d.documentStub.body });
      }
      // Still held: a second start on another control (with
      // no ending delivered) is ignored.
      const other = el === right ? push : right;
      d.dispatch(other, 'pointerdown', { pointerId: 16 });
      d.fireClick(other, 1);
      assert.strictEqual(count(), base,
        'M1: held move does not finish a contact');
      for (const fn of [...(d.sandbox._windowListeners.pointermove || [])]) {
        fn({ pointerId: 16, buttons: 0, clientX: 500, clientY: 500,
          preventDefault() {}, target: d.documentStub.body });
      }
      assert.strictEqual(count(), base,
        'M1: lost ending itself sends nothing');
      turnOther(16);
      assert.strictEqual(count(), base + 1,
        'M1: buttons-free move frees the pointer');
    }
    // Captured owners keep sole authority (second-start
    // invariant, now with the window ending delivered): a
    // stray up/click on another control does not steal a
    // held Push release or a strip tap.
    {
      let base = count();
      d.dispatch(push, 'pointerdown', { pointerId: 15 });
      d.dispatch(right, 'pointerdown', { pointerId: 15 });
      d.dispatch(right, 'pointerup', { pointerId: 15 });
      windowEnd('pointerup', { pointerId: 15, clientX: 10, clientY: 10 });
      d.fireClick(right, 1);
      d.dispatch(push, 'pointerup', { pointerId: 15 });
      windowEnd('pointerup', { pointerId: 15, clientX: 10, clientY: 10 });
      assert.deepStrictEqual(
        d.inputs().slice(base).map((m) => [m.t, m.down]),
        [['dial', true], ['dial', false]],
        'M1: stray ending does not steal a captured Push release');
      base = count();
      d.dispatch(panel, 'pointerdown', { pointerId: 15 });
      d.dispatch(right, 'pointerdown', { pointerId: 15 });
      d.dispatch(right, 'pointerup', { pointerId: 15 });
      windowEnd('pointerup', { pointerId: 15, clientX: 10, clientY: 10 });
      d.fireClick(right, 1);
      d.dispatch(panel, 'pointerup', { pointerId: 15 });
      windowEnd('pointerup', { pointerId: 15, clientX: 10, clientY: 10 });
      assert.strictEqual(count(), base + 1,
        'M1: stray ending does not steal a captured strip tap');
      assert.strictEqual(d.inputs().at(-1).t, 'tap',
        'M1: captured strip ending is the tap');
    }
  }

  console.log('round3: B1/B2/B3/M2/L2 + lost-ending M1 shell regressions passed');
})().catch((error) => { console.error(error); process.exit(1); });
