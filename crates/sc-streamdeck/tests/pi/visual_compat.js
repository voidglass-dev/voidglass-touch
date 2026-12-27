// Visual/Reading compatibility, extracted from the real pi.js.
// Only provably non-working combos may be hidden: fraction visuals
// (progress/ring/spatter) need a fraction, numeric visuals need a
// numeric value. Run by tests/pi_visual_compat.rs.
'use strict';
const fs = require('fs');
const path = require('path');
const assert = require('assert');
const dir = process.argv[2];
if (!dir) throw new Error('usage: node visual_compat.js <propertyinspector dir>');
// Normalize CRLF (Windows checkout) so extraction anchors behave the
// same as on Linux LF; see deckview/tests/banner_telemetry.js.
const pi = fs.readFileSync(path.join(dir, 'pi.js'), 'utf8').replace(/\r\n?/g, '\n');
const start = pi.indexOf('const AVAILABILITY_FIELDS');
const end = pi.indexOf('function updateVisualCompatibility');
assert(start >= 0 && end > start, 'compatibility block present');
let settings = {};
const visualWorks = new Function('settings', pi.slice(start, end) + '\nreturn visualWorks;');
// Rebind per case so the extracted code reads the case's settings.
const works = (visual, field, s) => visualWorks(s || {})(visual, field);
const F = (id, kind) => ({ id, kind, long_label: id });
const ALL = ['', 'none', 'progress', 'ring', 'line', 'bars', 'spatter', 'ekg', 'tape', 'vu', 'led_arc', 'pointer', 'rings'];
const shown = (field, s) => ALL.filter((v) => works(v, field, s));
// Ratio01 and Gauge: everything draws.
assert.deepStrictEqual(shown(F('h2_fuel', 'Ratio01')), ALL);
assert.deepStrictEqual(shown(F('health', 'Gauge')), ALL);
// Enum text: only default/none.
assert.deepStrictEqual(shown(F('gear', 'Enum')), ['', 'none']);
assert.deepStrictEqual(shown(F('veh_name', 'Enum')), ['', 'none']);
// Bool and Availability: fraction visuals work, numeric ones do not.
for (const field of [F('lights', 'Bool'), F('ifcs_coupled', 'Enum'), F('ifcs_prox_assist_landing', 'Enum')]) {
  assert.deepStrictEqual(shown(field), ['', 'none', 'progress', 'ring', 'spatter'], field.id);
}
// Scalar/Count without a Range: fraction visuals hidden, numeric kept.
for (const field of [F('uec', 'Count'), F('speed', 'Scalar')]) {
  assert.deepStrictEqual(shown(field),
    ['', 'none', 'line', 'bars', 'ekg', 'tape', 'vu', 'led_arc', 'pointer', 'rings'], field.id);
  // With a valid Range they appear; invalid ranges do not unlock them.
  assert.deepStrictEqual(shown(field, { range_min: '0', range_max: '1000' }), ALL, field.id);
  assert(!works('spatter', field, { range_min: '1000', range_max: '0' }));
  assert(!works('spatter', field, { range_min: '', range_max: '1000' }));
  assert(!works('spatter', field, { range_min: 'x', range_max: '1000' }));
  assert(!works('spatter', field, { range_min: '0x10', range_max: '1000' }));
  assert(works('spatter', field, { range_min: '1e3', range_max: '2e3' }));
}
// Unknown visual from a newer build: kept, renderer falls back itself.
assert(works('hologram', F('gear', 'Enum')));
// Unknown field: nothing hidden.
assert.deepStrictEqual(shown(null), ALL);
// Saved values that show as another option (data-same), extracted
// the same way: the removed Audimat Mono names show as Saira
// Condensed (''), several pairs may share one control, and the
// original single-pair form still works.
const shownStart = pi.indexOf('function shownValue');
const shownEnd = pi.indexOf('function bindInputs');
assert(shownStart >= 0 && shownEnd > shownStart, 'shownValue block present');
const shownValue = new Function(pi.slice(shownStart, shownEnd) + '\nreturn shownValue;')();
const fontSelect = { dataset: { same: 'mono:;mono_light:' } };
assert.strictEqual(shownValue(fontSelect, 'mono'), '');
assert.strictEqual(shownValue(fontSelect, 'mono_light'), '');
assert.strictEqual(shownValue(fontSelect, 'orbitron'), 'orbitron');
assert.strictEqual(shownValue(fontSelect, ''), '');
assert.strictEqual(shownValue({ dataset: { same: 'top:' } }, 'top'), '');
assert.strictEqual(shownValue({ dataset: {} }, 'mono'), 'mono');
console.log('visual compatibility: all cases pass');
