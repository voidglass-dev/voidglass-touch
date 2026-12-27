// Demo banner + Telemetry selector, checked against the real
// ui.html / pi.html as shipped.
//
// tester, 25 Dec 2026: the fixed top-centre "Demo data" banner covered
// the header's Fit/Fullscreen/Telemetry controls. The banner is now
// an in-flow strip between header and deck, so it can only shrink
// the stage, never cover a control; in fullscreen it drops below
// the floating fs-bar. The Telemetry selector lists Live game data
// first (values off/data/deaths unchanged for persistence), with a
// disabled, initially-selected "Telemetry unknown" so the closed
// selector never claims live data before the deck reports a mode.
// The PI's Telemetry select carries the same placeholder: it sat
// disabled on "Live game data" until the globals arrived, even in
// Demo (25 Dec 2026 audit).
// Run by the deckview Rust tests; `node deckview/tests/banner_telemetry.js`
// also works.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

// Normalize CRLF: a Windows checkout (GitHub CI) gives ui.html/pi.html
// CRLF line endings, which broke the '\n}\n' extraction anchor below
// ('showGlobals end not found', 25 Dec 2026 CI) while Linux LF passed.
const readLf = (file) => fs.readFileSync(file, 'utf8').replace(/\r\n?/g, '\n');
const html = readLf(path.join(__dirname, '..', 'src', 'ui.html'));
const pi = readLf(path.join(__dirname, '..', '..',
  'com.cloudimperiumgames.stardeck.sdPlugin', 'propertyinspector', 'pi.html'));

// --- banner is in flow, not an overlay ---------------------------------------

const bannerCss = html.match(/#banner \{([^}]*)\}/);
assert.ok(bannerCss, '#banner rule not found');
assert.ok(!/position:\s*(fixed|absolute)/.test(bannerCss[1]),
  '#banner must not be positioned over the header: ' + bannerCss[1]);
assert.ok(!/transform:/.test(bannerCss[1]), '#banner must not be transform-centred over controls');
assert.ok(/flex:\s*none/.test(bannerCss[1]), '#banner strip is flex:none in the body column');
assert.ok(/body\.fullscreen #banner \{[^}]*margin-top:/.test(html),
  'fullscreen banner drops below the fs-bar instead of under it');
assert.ok(html.includes('body.fullscreen #banner:not([hidden]) ~ main'),
  'fullscreen deck padding gives way to the visible banner strip');

const headerEnd = html.indexOf('</header>');
const bannerDiv = html.indexOf('<div id="banner"');
const mainStart = html.indexOf('<main>');
assert.ok(headerEnd >= 0 && bannerDiv > headerEnd && mainStart > bannerDiv,
  'banner strip sits between header and main in the flow');

// --- Telemetry options: order, labels, values --------------------------------

function optionsOf(source, selectId) {
  const start = source.indexOf(`id="${selectId}"`);
  assert.ok(start >= 0, selectId + ' select not found');
  const block = source.slice(start, source.indexOf('</select>', start));
  return [...block.matchAll(/<option value="([^"]*)"([^>]*)>([^<]*)<\/option>/g)]
    .map((m) => ({ value: m[1], attrs: m[2], label: m[3] }));
}

const expected = [
  { value: 'off', label: 'Live game data' },
  { value: 'data', label: 'Demo data' },
  { value: 'deaths', label: 'Demo data + deaths' },
];

function assertTelemetryOptions(options, where) {
  assert.deepStrictEqual(options.slice(0, 3).map(({ value, label }) => ({ value, label })), expected,
    where + ' Telemetry order/labels (values unchanged for persistence)');
  assert.strictEqual(options.length, 4, where + ' Telemetry has exactly the unknown placeholder extra');
  const unknown = options[3];
  assert.strictEqual(unknown.value, '');
  assert.strictEqual(unknown.label, 'Telemetry unknown');
  assert.ok(/\bdisabled\b/.test(unknown.attrs), where + ' unknown is not selectable');
  assert.ok(/\bselected\b/.test(unknown.attrs),
    where + ' unknown is selected until the mode is known (never claims live first)');
}

assertTelemetryOptions(optionsOf(html, 'demo'), 'shell');
assertTelemetryOptions(optionsOf(pi, 'global-demo-mode'), 'PI');

// --- showGlobals reflects the model truthfully --------------------------------

const fnStart = html.indexOf('function showGlobals()');
assert.ok(fnStart >= 0, 'showGlobals not found');
const fnEnd = html.indexOf('\n}\n', fnStart);
assert.ok(fnEnd > fnStart, 'showGlobals end not found');

const demo = { value: '', disabled: false };
const demoUnknown = { hidden: false };
// Setter-counting banner: idempotent updateBanner must not
// rewrite identical text/class/hidden (rewrite = layout work =
// flicker risk on telemetry-rate calls).
const bannerWrites = { textContent: 0, className: 0, hidden: 0 };
const bannerState = { textContent: '', className: '', hidden: true };
const banner = {};
for (const key of Object.keys(bannerState)) {
  Object.defineProperty(banner, key, {
    get: () => bannerState[key],
    set: (v) => { bannerWrites[key]++; bannerState[key] = v; },
  });
}
const context = vm.createContext({
  $: (id) => (id === 'demo' ? demo
    : id === 'demo-unknown' ? demoUnknown
    : id === 'banner' ? banner : null),
  model: null,
  telemetryPending: null,
  telemetryUnknown: false,
  editMode: false,
  isAdmin: true,
  connected: true,
  lastHeard: Date.now(),
  bannerMessage: '',
  bannerMessageUntil: 0,
  keepAwake: true,
  wakeHeld: true,
});
vm.runInContext(html.slice(fnStart, fnEnd + 3), context);
const bannerStart = html.indexOf('function updateBanner()');
assert.ok(bannerStart >= 0, 'updateBanner not found');
const bannerEnd = html.indexOf('\n}\n', bannerStart);
assert.ok(bannerEnd > bannerStart, 'updateBanner end not found');
vm.runInContext(html.slice(bannerStart, bannerEnd + 3), context);

for (const mode of ['off', 'data', 'deaths']) {
  context.model = { globals: { demo_mode: mode } };
  context.showGlobals();
  assert.strictEqual(demo.value, mode, 'selected value reflects demo_mode ' + mode);
  assert.strictEqual(demoUnknown.hidden, true, 'unknown placeholder hidden once ' + mode + ' is known');
}
for (const model of [null, {}, { globals: {} }, { globals: { demo_mode: 'bogus' } }]) {
  context.model = model;
  context.showGlobals();
  assert.strictEqual(demo.value, '', 'unknown mode selects the placeholder, not a guess');
  assert.strictEqual(demoUnknown.hidden, false, 'unknown placeholder visible while unknown');
}

// M3: a telemetry change in flight is a visible pending state: the
// selector shows the requested mode but is suspended until the deck
// echoes the mode actually in force.
context.model = { globals: { demo_mode: 'off' }, plugin: 'running' };
context.telemetryPending = { mode: 'data' };
context.showGlobals();
assert.strictEqual(demo.value, 'data', 'pending selector shows the requested mode');
assert.strictEqual(demo.disabled, true, 'pending selector is suspended');
context.telemetryPending = null;
context.showGlobals();
assert.strictEqual(demo.value, 'off', 'echoed mode replaces the pending guess');
assert.strictEqual(demo.disabled, false, 'selector re-enabled once confirmed');
context.connected = false;
context.showGlobals();
assert.strictEqual(demo.disabled, true, 'selector suspended while disconnected');
context.connected = true;

// M3 banner priority: connection loss and a stopped plugin outrank
// transient messages, which outrank telemetry pending/demo truth.
context.model = { globals: { demo_mode: 'data' }, plugin: 'running' };
context.telemetryPending = { mode: 'off' };
context.bannerMessage = '';
context.bannerMessageUntil = 0;
context.updateBanner();
assert.match(banner.textContent, /telemetry/i, 'pending telemetry banner');
assert.match(banner.textContent, /paused|confirm/i, 'pending banner says input paused');
context.bannerMessage = 'A settings change was not saved.';
context.bannerMessageUntil = Date.now() + 8000;
context.updateBanner();
assert.strictEqual(banner.textContent, 'A settings change was not saved.',
  'transient warning outranks telemetry pending');
context.model.plugin = 'stopped';
context.updateBanner();
assert.match(banner.textContent, /Plugin stopped/,
  'stopped plugin outranks transient message and demo');
context.connected = false;
context.updateBanner();
assert.match(banner.textContent, /Connection lost/,
  'connection loss outranks everything');
context.connected = true;
context.model.plugin = 'running';
context.bannerMessageUntil = 0;
context.telemetryPending = null;
context.updateBanner();
assert.match(banner.textContent, /Demo data/, 'demo banner lowest priority');

// Keep-awake is never a banner (tester, 26 Dec 2026): mobile video
// waiting/playing events flipped held/not-held many times a
// second and the red wake banner flickered at headache speed,
// shifting the deck each time. Wake status lives in App
// settings only; the banner must be identical whatever the
// wake mechanism is doing, in demo and live alike.
for (const held of [false, true, false, true, false]) {
  context.wakeHeld = held;
  context.updateBanner();
  assert.strictEqual(banner.textContent, 'Demo data — not the real game',
    'demo banner carries no wake warning, held=' + held);
  assert.strictEqual(banner.className, 'demo', 'demo styling unchanged');
  assert.strictEqual(banner.hidden, false, 'demo banner stays put');
}
context.model = { globals: { demo_mode: 'off' }, plugin: 'running' };
for (const held of [false, true, false]) {
  context.wakeHeld = held;
  context.updateBanner();
  assert.strictEqual(banner.textContent, '',
    'no wake banner in live mode, held=' + held);
  assert.strictEqual(banner.hidden, true, 'banner stays hidden in live mode');
}
assert.ok(!html.includes('fs-wake-status'),
  'no fullscreen wake status: App settings is the only wake spot');
assert.strictEqual((html.match(/id="wake-status"/g) || []).length, 1,
  'exactly one wake status element, in App settings');
// Renamed-surface guard: no wake text/element in the fullscreen
// bar under any name, and refreshWakeStatus writes nowhere else.
const fsBar = html.slice(html.indexOf('<div id="fs-bar">'),
  html.indexOf('</div>', html.indexOf('id="fs-exit"')));
assert.ok(!/wake|dim/i.test(fsBar),
  'fullscreen bar carries no wake surface under any name');
const wakeFn = html.slice(html.indexOf('function refreshWakeStatus()'),
  html.indexOf('\n}\n', html.indexOf('function refreshWakeStatus()')));
assert.ok(!/setStatus|showBannerMessage|document\.title|updateBanner/.test(wakeFn),
  'refreshWakeStatus writes only the App-settings status');
// Idempotency: repeating updateBanner with unchanged state
// performs zero DOM writes.
context.model = { globals: { demo_mode: 'data' }, plugin: 'running' };
context.updateBanner();
const writesBefore = { ...bannerWrites };
context.updateBanner(); context.updateBanner(); context.updateBanner();
assert.deepStrictEqual(bannerWrites, writesBefore,
  'unchanged banner is never rewritten');

// --- brand lockup + dial button row declutter ---------------------------------
assert.ok(html.includes('class="brand-mark" src="/icon-256.png"'), 'header brand mark');
assert.ok(html.includes('Voidglass <span class="touch">Touch</span><span class="dot">.</span>'),
  'header wordmark lockup');
assert.ok(html.includes('id="dial-buttons" type="checkbox"'), 'dial buttons toggle');
assert.ok(html.includes("localStorage.getItem('voidglass-touch-dial-buttons') === '1'"),
  'dial buttons hidden unless the device opted in');

assert.ok(html.includes('id="dial-settings" hidden'), 'dial scrub lives in App settings, hidden by default');
assert.ok(html.indexOf('id="dial-settings"') > html.indexOf('id="inspector"'), 'dial settings inside inspector card');
assert.ok(html.includes('id="fs-zoom"'), 'fullscreen zoom slider beside Fit');
assert.ok(!html.includes('Drag sideways on the strip to scrub that dial. “Edit layout”'),
  'bottom instructions moved to README, dangerous-hold tip only');

assert.ok(html.includes('body:not(.admin).app-settings-open aside { display: flex; }'),
  'LAN App settings unhides the aside holding device settings');
assert.ok(html.includes("classList.add('app-settings-open')"), 'opening App settings marks the body');
assert.ok(/applyDialButtons\(\) \{[^}]*applyZoom\(\)/.test(html), 'dial button toggle refits the deck');
assert.ok(html.includes("push.addEventListener('keydown'"), 'Push is keyboard accessible');

console.log('banner_telemetry: all assertions passed');
