// A headless Property Inspector, for the half that lives in JavaScript.
//
// `pi.js` decides which action list wins and whether a binding survives being looked at. Neither
// decision is observable from Rust — the plugin sends the same message either way — so this loads
// the real `fields.js`, `actions.js` and `pi.js` into a stub DOM and drives them the way the
// Stream Deck app does. Run by `tests/pi_picker.rs`; `node tests/pi/harness.js <dir>` also works.
//
// The DOM stub models only what `pi.js` touches. `pi_picker.rs` asserts that the element ids it
// hard-codes still exist in `pi.html`, which is the join that would otherwise rot silently.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

const dir = process.argv[2];
if (!dir) {
  throw new Error('usage: node harness.js <propertyinspector dir>');
}

const TRIGGER = 'com.cloudimperiumgames.stardeck.trigger';
const GAUGE = 'com.cloudimperiumgames.stardeck.gauge';

// ---------------------------------------------------------------------------------------------
// A DOM, to the depth pi.js reaches
// ---------------------------------------------------------------------------------------------

const { Element, element } = require('./dom.js');

/// The subset of pi.html the trigger panel needs, plus the shared drift block.
function buildDocument() {
  const root = new Element('#document');

  const trigger = element('section', null, { 'data-action': TRIGGER });
  const select = element('select', 'trigger-action', { 'data-setting': 'action_name' });
  const hint = element('p', 'trigger-action-hint');
  const hold = element('input', 'trigger-hold', { 'data-setting': 'hold_to_confirm' });
  hold.type = 'checkbox';
  trigger.appendChild(select);
  trigger.appendChild(hint);
  trigger.appendChild(hold);
  trigger.appendChild(element('p', 'trigger-hold-hint'));
  const label = element('input', 'trigger-label', { 'data-setting': 'label_text' });
  label.type = 'text';
  trigger.appendChild(label);
  root.appendChild(trigger);

  // A gauge section for the press-kind rules (H3), as pi.html
  // declares it after the keyboard options were removed.
  const gauge = element('section', null, { 'data-action': GAUGE });
  const pressKind = element('select', 'gauge-press-kind', { 'data-setting': 'press_kind' });
  for (const [value, text] of [['none', 'Nothing'], ['game', 'Fire a game action']]) {
    const opt = element('option');
    opt.value = value;
    opt.textContent = text;
    pressKind.appendChild(opt);
  }
  gauge.appendChild(pressKind);
  const pressAction = element('select', 'gauge-press-action',
    { 'data-setting': 'press_action', 'data-actions': 'optional' });
  gauge.appendChild(pressAction);
  gauge.appendChild(element('p', 'gauge-press-action-hint'));
  // Turn controls (ids as pi.html declares them for instruments),
  // for the lone-turn-action rules.
  const turnKind = element('select', 'instr-turn-kind', { 'data-setting': 'turn_kind' });
  for (const [value, text] of [['', 'Next tab'], ['game', 'Fire game actions']]) {
    const opt = element('option');
    opt.value = value;
    opt.textContent = text;
    turnKind.appendChild(opt);
  }
  gauge.appendChild(turnKind);
  gauge.appendChild(element('select', 'instr-turn-right-action',
    { 'data-setting': 'turn_right_action', 'data-actions': 'optional' }));
  gauge.appendChild(element('select', 'instr-turn-left-action',
    { 'data-setting': 'turn_left_action', 'data-actions': 'optional' }));
  const gaugeLabel = element('input', 'gauge-label', { 'data-setting': 'label_text' });
  gaugeLabel.type = 'text';
  gauge.appendChild(gaugeLabel);
  root.appendChild(gauge);

  // A second section, so `showSection` has something to hide.
  root.appendChild(element('section', null, { 'data-action': 'com.cloudimperiumgames.stardeck.status' }));

  const drift = element('div', 'drift');
  drift.hidden = true;
  drift.appendChild(element('p', 'drift-missing'));
  drift.appendChild(element('p', 'drift-unknown'));
  root.appendChild(drift);

  root.appendChild(element('div', 'status-bar'));

  root.getElementById = (id) => root.querySelector('#' + id);
  root.createElement = (tag) => new Element(tag);
  return root;
}

// ---------------------------------------------------------------------------------------------
// Loading the real scripts
// ---------------------------------------------------------------------------------------------

/// A fresh Property Inspector, connected and registered, for one action with `settings`.
///
/// `pi.js` holds its socket in a top-level `let`, which in a classic script is a binding in the
/// global declarative record rather than a property of the global object — invisible from out
/// here. The stub keeps its own reference instead, which is what the events below are fired on.
function open(settings, action) {
  const document = buildDocument();
  const sent = [];
  let socket = null;

  class WebSocket {
    constructor() {
      this.readyState = WebSocket.OPEN;
      socket = this;
    }
    send(text) {
      sent.push(JSON.parse(text));
    }
  }
  WebSocket.OPEN = 1;

  const context = vm.createContext({ document, WebSocket, console });
  // `fields.js` and `actions.js` assign to `window`, and `pi.js` reads back from it.
  vm.runInContext('globalThis.window = globalThis;', context, { filename: 'harness' });
  for (const file of ['fields.js', 'actions.js', 'pi.js']) {
    const source = fs.readFileSync(path.join(dir, file), 'utf8');
    vm.runInContext(source, context, { filename: file });
  }

  const actionInfo = JSON.stringify({ action: action || TRIGGER, payload: { settings } });
  context.connectElgatoStreamDeckSocket(
    28196,
    'PI-UUID',
    'registerPropertyInspector',
    '{}',
    actionInfo
  );
  socket.onopen();

  return {
    document,
    sent,
    // Copied out of the vm realm: `deepStrictEqual` compares prototypes, and an array built
    // inside the context is not an outer-realm `Array` however equal its contents are.
    bundled: () => Array.from(context.SC_ACTIONS),
    picker: () => document.getElementById('trigger-action'),
    hint: () => document.getElementById('trigger-action-hint').textContent,
    names: () => document.getElementById('trigger-action').options.map((option) => option.value),
    deliver(payload) {
      socket.onmessage({
        data: JSON.stringify({ event: 'sendToPropertyInspector', payload }),
      });
    },
    get: (id) => document.getElementById(id),
    lastSave() {
      return sent.filter((message) => message.event === 'setSettings').pop();
    },
    change(id, value) {
      const input = document.getElementById(id);
      if (input.type === 'checkbox') input.checked = value;
      else input.value = value;
      input.dispatch('change');
      return this.lastSave();
    },
    settingsChanged(settings) {
      socket.onmessage({
        data: JSON.stringify({ event: 'didReceiveSettings', payload: { settings } }),
      });
    },
  };
}

const live = (actions, drift) => ({
  source: 'live',
  actions,
  drift: drift || { unknown_to_plugin: [], missing_from_game: [] },
});

const LIVE_THREE = [
  { name: 'v_lights', category: 'lights_controller' },
  { name: 'v_eject', category: 'seat_general' },
  { name: 'v_toggle_quantum_mode', category: 'spaceship_quantum' },
];

// ---------------------------------------------------------------------------------------------
// The properties
// ---------------------------------------------------------------------------------------------

const tests = {
  'the picker populates from the bundled list with the game closed'() {
    const pi = open({ action_name: 'v_lights' });
    const bundled = pi.bundled();

    assert.ok(bundled.length > 0, 'actions.js should carry the generated snapshot');
    assert.deepStrictEqual(
      pi.names(),
      bundled.map((action) => action.name).sort(compareByCategoryThenName(bundled)),
      'every bundled action is offered, grouped by category'
    );
    assert.match(
      pi.hint(),
      /bundled list/,
      'the fallback must say it is a fallback: ' + pi.hint()
    );
    assert.strictEqual(pi.picker().value, 'v_lights', 'the binding is selected');
  },

  'the live list supersedes the bundled one'() {
    const pi = open({ action_name: 'v_lights' });
    assert.strictEqual(
      pi.names().length,
      pi.bundled().length,
      'the picker starts on the whole bundled list'
    );

    pi.deliver(live(LIVE_THREE));

    // Grouped by category, categories sorted: lights_controller, seat_general, spaceship_quantum.
    assert.deepStrictEqual(pi.names(), ['v_lights', 'v_eject', 'v_toggle_quantum_mode']);
    assert.match(pi.hint(), /3 actions from the running game\./, pi.hint());
    assert.doesNotMatch(pi.hint(), /bundled/, 'the live list is not a fallback: ' + pi.hint());
    assert.strictEqual(pi.picker().value, 'v_lights', 'the binding survives the swap');
  },

  'losing the game falls back rather than keeping a stale list'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliver(live(LIVE_THREE));
    assert.strictEqual(pi.names().length, 3);

    pi.deliver({ source: 'none', actions: null, drift: null });

    assert.strictEqual(pi.names().length, pi.bundled().length, 'back to the bundled snapshot');
    assert.match(pi.hint(), /bundled list/, pi.hint());
  },

  'a binding the live list does not contain is preserved, not cleared'() {
    // The dangerous case: a key configured against a different game version. Opening the inspector
    // must not be what unbinds it.
    const pi = open({ action_name: 'v_mining_mode' });
    pi.deliver(live(LIVE_THREE));

    assert.ok(
      pi.names().includes('v_mining_mode'),
      'the binding was dropped from the picker: ' + pi.names().join(', ')
    );
    assert.strictEqual(pi.picker().value, 'v_mining_mode', 'and is still the selected value');
    assert.match(pi.hint(), /v_mining_mode/, 'the hint explains the unfamiliar entry: ' + pi.hint());

    // The failure this guards against is not visual. Touching any other control saves the whole
    // settings object, so a blanked picker would write the blank back over the binding.
    pi.document.getElementById('trigger-hold').dispatch('change');
    const saved = pi.sent.filter((message) => message.event === 'setSettings').pop();
    assert.ok(saved, 'the change should have saved');
    assert.strictEqual(
      saved.payload.action_name,
      'v_mining_mode',
      'saving another field unbound the key: ' + JSON.stringify(saved.payload)
    );
  },

  'a binding that arrives after the list is preserved as well'() {
    // `didReceiveSettings` can carry a binding the picker was not built for — the plugin writing
    // settings, or the app restoring them. Reapplying without rebuilding would blank the select.
    const pi = open({ action_name: 'v_lights' });
    pi.deliver(live(LIVE_THREE));

    pi.settingsChanged({ action_name: 'v_mining_mode' });

    assert.ok(pi.names().includes('v_mining_mode'), pi.names().join(', '));
    assert.strictEqual(pi.picker().value, 'v_mining_mode');
  },

  'a binding the bundled list does not contain is preserved too'() {
    const pi = open({ action_name: 'v_mining_mode' });
    assert.ok(pi.names().includes('v_mining_mode'), pi.names().join(', '));
    assert.strictEqual(pi.picker().value, 'v_mining_mode');
  },

  'drift is shown, with the two directions kept apart'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliver(
      live(LIVE_THREE, {
        unknown_to_plugin: ['v_toggle_quantum_mode'],
        missing_from_game: ['mobiglas', 'v_flightready'],
      })
    );

    const block = pi.document.getElementById('drift');
    const missing = pi.document.getElementById('drift-missing');
    const unknown = pi.document.getElementById('drift-unknown');

    assert.strictEqual(block.hidden, false, 'the drift block should be shown');
    assert.strictEqual(missing.hidden, false);
    assert.match(missing.textContent, /mobiglas, v_flightready/, missing.textContent);
    assert.match(missing.textContent, /nothing when pressed/, missing.textContent);
    assert.strictEqual(unknown.hidden, false);
    assert.match(unknown.textContent, /^The game offers 1 action/, unknown.textContent);
  },

  'a matching allowlist shows no drift block at all'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliver(live(LIVE_THREE));
    assert.strictEqual(pi.document.getElementById('drift').hidden, true);
  },

  'L1: all four dangerous actions lock hold-to-confirm checked'() {
    for (const name of ['v_eject', 'v_emergency_exit', 'v_self_destruct',
      'v_jettison_volatile_cargo']) {
      // Even a stored explicit false cannot unlock it.
      const pi = open({ action_name: name, hold_to_confirm: false });
      const hold = pi.get('trigger-hold');
      assert.strictEqual(hold.checked, true, name + ' shows hold checked');
      assert.strictEqual(hold.disabled, true, name + ' hold is locked');
      assert.match(pi.get('trigger-hold-hint').textContent, /always needs a 1\.5 s hold/);
      // A forced change attempt still saves hold true.
      const saved = pi.change('trigger-hold', false);
      assert.strictEqual(saved.payload.hold_to_confirm, true, name);
      assert.strictEqual(hold.checked, true, name + ' re-checks itself');
    }
  },

  'L1: switching to a dangerous action locks hold in the same save, switching away unlocks'() {
    const pi = open({ action_name: 'v_lights', hold_to_confirm: false });
    const hold = pi.get('trigger-hold');
    assert.strictEqual(hold.disabled, false, 'safe action: hold is a choice');
    assert.strictEqual(hold.checked, false);
    const saved = pi.change('trigger-action', 'v_self_destruct');
    assert.strictEqual(saved.payload.action_name, 'v_self_destruct');
    assert.strictEqual(saved.payload.hold_to_confirm, true,
      'the save that binds the dangerous action already holds');
    assert.strictEqual(hold.checked, true);
    assert.strictEqual(hold.disabled, true);
    pi.change('trigger-action', 'v_lights');
    assert.strictEqual(hold.disabled, false, 'safe again: unlocked');
  },

  'H3: Nothing is explicit disabled and clears press_action and press_keys'() {
    const pi = open(
      { press_kind: 'game', press_action: 'v_lights', press_keys: 'Ctrl+F5' }, GAUGE);
    assert.strictEqual(pi.get('gauge-press-kind').value, 'game');
    const saved = pi.change('gauge-press-kind', 'none');
    assert.strictEqual(saved.payload.press_kind, 'none', 'explicit disabled, not absent');
    assert.ok(!('press_action' in saved.payload), 'press_action cleared');
    assert.ok(!('press_keys' in saved.payload), 'press_keys cleared');
    // An unrelated save cannot resurrect the cleared action.
    const next = pi.change('gauge-label', 'x');
    assert.strictEqual(next.payload.press_kind, 'none');
    assert.ok(!('press_action' in next.payload));
  },

  'H3: a lone press_action is deleted, never promoted to game'() {
    // A lone press_action is legacy shortcut residue: the plugin
    // and shell require an explicit press_kind "game", so the
    // panel deletes it and shows Nothing instead of promoting it.
    const pi = open({ press_action: 'v_lights' }, GAUGE);
    assert.strictEqual(pi.get('gauge-press-kind').value, 'none',
      'lone press_action shows as Nothing');
    const saved = pi.change('gauge-label', 'x');
    assert.strictEqual(saved.payload.press_kind, 'none');
    assert.ok(!('press_action' in saved.payload),
      'lone press_action deleted from the save');
  },

  'H3: lone turn actions are deleted, never promoted to game'() {
    const pi = open(
      { turn_right_action: 'v_lights', turn_left_action: 'v_gear' }, GAUGE);
    assert.strictEqual(pi.get('instr-turn-kind').value, '',
      'lone turn actions show as the default turn');
    const saved = pi.change('gauge-label', 'x');
    assert.ok(!('turn_kind' in saved.payload), 'no promoted turn_kind');
    assert.ok(!('turn_right_action' in saved.payload));
    assert.ok(!('turn_left_action' in saved.payload));
    // A deliberate game turn survives, trimmed like the plugin.
    const chosen = open({ turn_kind: ' game ',
      turn_right_action: ' v_lights ', turn_left_action: 'v_gear' }, GAUGE);
    const kept = chosen.change('gauge-label', 'x');
    assert.strictEqual(kept.payload.turn_kind, 'game');
    assert.strictEqual(kept.payload.turn_right_action, 'v_lights');
    assert.strictEqual(kept.payload.turn_left_action, 'v_gear');
    // And a deliberate trimmed game press survives too.
    const press = open(
      { press_kind: ' game ', press_action: ' v_lights ' }, GAUGE);
    const keptPress = press.change('gauge-label', 'x');
    assert.strictEqual(keptPress.payload.press_kind, 'game');
    assert.strictEqual(keptPress.payload.press_action, 'v_lights');
  },

  'H3: legacy keyboard press is neutralised to Nothing and cleared'() {
    const pi = open(
      { press_kind: 'keys', press_action: 'v_lights', press_keys: 'Ctrl+F5' }, GAUGE);
    assert.strictEqual(pi.get('gauge-press-kind').value, 'none');
    const saved = pi.change('gauge-label', 'x');
    assert.strictEqual(saved.payload.press_kind, 'none');
    assert.ok(!('press_action' in saved.payload));
    assert.ok(!('press_keys' in saved.payload));
  },

  'H3: choosing no action disables the press explicitly'() {
    const pi = open({ press_kind: 'game', press_action: 'v_lights' }, GAUGE);
    const saved = pi.change('gauge-press-action', '');
    assert.strictEqual(saved.payload.press_kind, 'none');
    assert.ok(!('press_action' in saved.payload));
  },

  'H3/B3: no keyboard options remain in the inspector markup'() {
    const html = fs.readFileSync(path.join(dir, 'pi.html'), 'utf8');
    assert.ok(!html.includes('value="keys"'), 'no keyboard kind option');
    assert.ok(!/keyboard shortcut/i.test(html), 'no keyboard shortcut label');
    assert.ok(!html.includes('press_keys'), 'no press_keys control');
    assert.ok(!html.includes('turn_right_keys'), 'no turn keys control');
    assert.ok(!html.includes('turn_left_keys'), 'no turn keys control');
    // Every Nothing press option is the explicit disabled value.
    assert.ok(!html.includes('<option value="">Nothing</option>'),
      'Nothing is never the absent/default value');
    assert.strictEqual((html.match(/data-setting="press_kind"><option value="none">Nothing<\/option>/g) || []).length, 3,
      'gauge, boost and annunciator offer explicit Nothing');
  },
  'an unrecognised message is ignored rather than clearing the picker'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliver({ someOtherThing: true });
    assert.strictEqual(pi.names().length, pi.bundled().length, 'the bundled list is still there');
  },
};

/// The bundled list is grouped by category and the categories are sorted, so the expected order of
/// `select.options` is not `SC_ACTIONS` order. Rebuilds it the way `populateActionPicker` does.
function compareByCategoryThenName(actions) {
  const order = new Map();
  const categories = [...new Set(actions.map((action) => action.category))].sort((a, b) =>
    a.localeCompare(b)
  );
  let index = 0;
  for (const category of categories) {
    const members = actions.filter((entry) => entry.category === category);
    for (const action of members.sort((x, y) => x.name.localeCompare(y.name))) {
      order.set(action.name, index++);
    }
  }
  return (a, b) => order.get(a) - order.get(b);
}

let failures = 0;
for (const [name, run] of Object.entries(tests)) {
  try {
    run();
    console.log('ok   ' + name);
  } catch (error) {
    failures += 1;
    console.log('FAIL ' + name);
    console.log('     ' + (error && error.message ? error.message : error));
  }
}
console.log(Object.keys(tests).length - failures + ' passed, ' + failures + ' failed');
process.exit(failures === 0 ? 0 : 1);
