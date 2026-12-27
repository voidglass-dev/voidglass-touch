// A headless Property Inspector for the plugin-wide Profiles panel: page rows, delays, Decks, Reset.
//
// Loads the real pi.js into the stub DOM from dom.js, builds the panel's controls the way pi.html
// declares them, and drives them as the Stream Deck app does. Run by tests/pi_globals.rs, which
// also checks that every control built here exists in pi.html with the same attributes.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');
const { Element, element } = require('./dom.js');

const dir = process.argv[2];
if (!dir) {
  throw new Error('usage: node globals.js <propertyinspector dir>');
}

const TRIGGER = 'com.cloudimperiumgames.stardeck.trigger';
const PAGES = ['Flight', 'Ship', 'Ship Weapons', 'Ship IFCS', 'On Foot', 'Social', 'Mining', 'Salvage', 'Scanning'];

// [id, setting, "Same as" label or '', default], as pi.html declares each page row.
const PAGE_ROWS = [
  ['global-flight-page', 'profile_flight_page', '', 'Flight'],
  ['global-space-page', 'profile_space_page', 'Same as pilot seat', 'same'],
  ['global-crew-page', 'profile_crew_page', 'Same as pilot seat', 'Ship'],
  ['global-gunner-page', 'profile_gunner_page', 'Same as crew seat', 'Ship Weapons'],
  ['global-on-foot-page', 'profile_on_foot_page', '', 'On Foot'],
  ['global-eva-page', 'profile_eva_page', 'Same as on foot', 'same'],
  ['global-mining-page', 'profile_mining_page', '', 'Mining'],
  ['global-salvage-page', 'profile_salvage_page', '', 'Salvage'],
  ['global-scanning-page', 'profile_scanning_page', '', 'Scanning'],
];

// What Reset must write: the plugin's defaults, spelled out independently of pi.js.
const DEFAULTS = {
  auto_profile_switch: true,
  profile_flight_page: 'Flight',
  profile_space_page: 'same',
  profile_crew_page: 'Ship',
  profile_gunner_page: 'Ship Weapons',
  profile_on_foot_page: 'On Foot',
  profile_eva_page: 'same',
  profile_mining_page: 'Mining',
  profile_salvage_page: 'Salvage',
  profile_scanning_page: 'Scanning',
  profile_submodes_from_crew: true,
  profile_switch_delay: 1,
  profile_altitude_delay: 3,
  profile_manual: 'stay',
  profile_manual_return: 30,
  profile_decks_off: [],
  profile_on_launch: true,
};

const MAKERS = [
  'drake', 'anvil', 'greys', 'cnou', 'esperia', 'misc', 'banu', 'gatac',
  'mirai', 'origin', 'aegis', 'crusader', 'rsi', 'kruger', 'argo',
];

const THEME = {
  theme_accent: '#3d9df2',
  theme_mode: '#9b7cf2',
  theme_danger: '#ff4136',
  theme_caution: '#d9a441',
  theme_active: '#ffd01c',
  theme_ready: '#4cd96a',
  theme_charge: '#2fc4a8',
  theme_label: '#8fb3d9',
  theme_value: '#eaf4ff',
  theme_track: '#16263a',
  theme_face: '#0a1220',
  theme_absent: '#4f6378',
};

function optionOf(value) {
  const node = new Element('option');
  node.value = value;
  return node;
}

function selectOf(id, key, values, extra) {
  const node = element('select', id, Object.assign({ 'data-global': key }, extra || {}));
  for (const value of values) {
    node.appendChild(optionOf(value));
  }
  return node;
}

function numberOf(id, key, min, max, step) {
  const node = element('input', id, { 'data-global': key, 'data-type': 'number' });
  node.type = 'number';
  node.min = String(min);
  node.max = String(max);
  node.step = String(step);
  return node;
}

function buildDocument() {
  const root = new Element('#document');
  root.appendChild(element('section', null, { 'data-action': TRIGGER }));

  const panel = element('div', 'global-profiles');
  panel.appendChild(
    selectOf('global-auto-profile', 'auto_profile_switch', ['true', 'false'], { 'data-type': 'bool' })
  );
  for (const [id, key, same, fallback] of PAGE_ROWS) {
    panel.appendChild(
      element('select', id, { 'data-global': key, 'data-pages': same, 'data-default': fallback })
    );
  }
  panel.appendChild(
    selectOf('global-submodes-crew', 'profile_submodes_from_crew', ['true', 'false'], {
      'data-type': 'bool',
    })
  );
  panel.appendChild(numberOf('global-switch-delay', 'profile_switch_delay', 0, 5, 0.1));
  panel.appendChild(numberOf('global-altitude-delay', 'profile_altitude_delay', 0, 10, 0.1));
  panel.appendChild(selectOf('global-manual', 'profile_manual', ['stay', 'return', 'hold']));
  const returnRow = element('div', 'global-manual-return-row', {
    'data-global-show-when': 'profile_manual=return',
  });
  returnRow.appendChild(numberOf('global-manual-return', 'profile_manual_return', 5, 600, 1));
  panel.appendChild(returnRow);
  panel.appendChild(
    element('div', 'global-decks', { 'data-global': 'profile_decks_off', 'data-type': 'decks' })
  );
  const launch = element('input', 'global-profile-on-launch', {
    'data-global': 'profile_on_launch',
    'data-type': 'bool',
    'data-default': 'true',
  });
  launch.type = 'checkbox';
  panel.appendChild(launch);
  const demo = selectOf('global-demo-mode', 'demo_mode', ['off', 'data', 'deaths']);
  demo.disabled = true;
  const demoUnknown = optionOf('');
  demoUnknown.attributes.id = 'global-demo-unknown';
  demoUnknown.disabled = true;
  demoUnknown.selected = true;
  demoUnknown.textContent = 'Telemetry unknown';
  demo.appendChild(demoUnknown);
  demo.value = '';
  panel.appendChild(demo);
  const fromGame = element('input', 'global-passphrase-from-game', {
    'data-global': 'passphrase_from_game',
    'data-type': 'bool',
    'data-default': 'true',
  });
  fromGame.type = 'checkbox';
  panel.appendChild(fromGame);
  panel.appendChild(element('p', 'global-passphrase-source'));
  const passphrase = element('input', 'global-passphrase', {
    'data-global': 'passphrase',
    'data-type': 'passphrase',
  });
  passphrase.type = 'password';
  panel.appendChild(passphrase);
  const clearPassphrase = element('button', 'global-passphrase-clear');
  clearPassphrase.disabled = true;
  panel.appendChild(clearPassphrase);
  panel.appendChild(element('p', 'global-passphrase-error'));
  panel.appendChild(element('p', 'global-passphrase-refused'));
  panel.appendChild(element('button', 'global-profiles-reset'));
  root.appendChild(panel);

  const theme = element('div', 'global-theme');
  theme.appendChild(
    selectOf('global-theme-source', 'theme_source', ['default', 'auto', 'pinned', 'custom'])
  );
  const pinnedRow = element('div', 'global-theme-pinned-row', {
    'data-global-show-when': 'theme_source=pinned',
  });
  pinnedRow.appendChild(selectOf('global-theme-pinned', 'theme_pinned', MAKERS));
  theme.appendChild(pinnedRow);
  theme.appendChild(element('p', 'global-theme-current'));
  const edit = element('select', 'global-theme-edit');
  for (const value of ['default', 'custom', ...MAKERS]) {
    edit.appendChild(optionOf(value));
  }
  edit.value = 'default';
  theme.appendChild(edit);
  for (const slot of ['accent', 'bright', 'text', 'value', 'panel']) {
    const input = element('input', 'global-theme-custom-' + slot, { 'data-theme-slot': slot });
    input.type = 'color';
    theme.appendChild(input);
  }
  theme.appendChild(element('p', 'global-theme-customize-hint'));
  theme.appendChild(element('button', 'global-theme-reset-one'));
  theme.appendChild(element('button', 'global-theme-reset-all'));
  root.appendChild(theme);

  root.appendChild(element('div', 'status-bar'));
  root.getElementById = (id) => root.querySelector('#' + id);
  root.createElement = (tag) => new Element(tag);
  return root;
}

/// A connected inspector that has received `globals` (null: not yet arrived, drive it with
/// `receive`), with `devices` in its registration info.
function open(globals, devices) {
  const document = buildDocument();
  const sent = [];
  let socket = null;
  // Fake timers: debounces and the reconnect delay only run when a
  // test says so, which is what makes reset/switch-inside-the-window
  // and reconnect behaviour testable at all.
  const timers = new Map();
  let nextTimer = 1;
  const setTimeout = (fn, ms) => { const id = nextTimer++; timers.set(id, { fn, ms }); return id; };
  const clearTimeout = (id) => timers.delete(id);

  class WebSocket {
    constructor() {
      this.readyState = WebSocket.OPEN;
      socket = this;
    }
    send(text) {
      sent.push(JSON.parse(text));
    }
    close() {
      this.readyState = 3;
      if (this.onclose) this.onclose();
    }
  }
  WebSocket.OPEN = 1;

  const context = vm.createContext({ document, WebSocket, console, setTimeout, clearTimeout });
  vm.runInContext(
    'globalThis.window = globalThis; window.SC_FIELDS = []; window.SC_ACTIONS = null;',
    context,
    { filename: 'harness' }
  );
  vm.runInContext(fs.readFileSync(path.join(dir, 'pi.js'), 'utf8'), context, { filename: 'pi.js' });

  context.connectElgatoStreamDeckSocket(
    28196,
    'PI-UUID',
    'registerPropertyInspector',
    JSON.stringify({ devices: devices || [] }),
    JSON.stringify({ action: TRIGGER, payload: { settings: {} } })
  );
  socket.onopen();
  const receive = (settings) => socket.onmessage({
    data: JSON.stringify({ event: 'didReceiveGlobalSettings', payload: { settings } }),
  });
  if (globals !== null) {
    receive(globals);
  }

  const get = (id) => document.getElementById(id);
  return {
    get,
    receive,
    values: (id) => get(id).options.map((item) => item.value),
    labels: (id) => get(id).options.map((item) => item.textContent),
    change(id, value) {
      get(id).value = value;
      get(id).dispatch('change');
    },
    plugin(payload) {
      socket.onmessage({
        data: JSON.stringify({ event: 'sendToPropertyInspector', payload }),
      });
    },
    deliver(message) {
      socket.onmessage({ data: JSON.stringify(message) });
    },
    status: () => get('status-bar').textContent,
    lastGlobalSave() {
      return sent.filter((message) => message.event === 'setGlobalSettings').pop();
    },
    sent,
    runTimers() {
      // Run everything queued, including timers queued by timers.
      while (timers.size) {
        const due = [...timers.values()];
        timers.clear();
        for (const timer of due) timer.fn();
      }
    },
    closeSocket() { socket.close(); },
    reopen() {
      // The reconnect timer fires, a new socket connects and opens.
      this.runTimers();
      socket.onopen();
    },
    input(id, value) {
      get(id).value = value;
      get(id).dispatch('input');
    },
    saves: () => sent.filter((message) => message.event === 'setGlobalSettings').length,
    saved() {
      const last = sent.filter((message) => message.event === 'setGlobalSettings').pop();
      assert.ok(last, 'nothing was saved');
      return last.payload;
    },
  };
}

const tests = {
  "every page row lists the shipped pages, its fallback and Don't switch"() {
    const pi = open({});
    assert.deepStrictEqual(pi.values('global-flight-page'), [...PAGES, 'none']);
    assert.deepStrictEqual(pi.values('global-space-page'), [...PAGES, 'same', 'none']);
    assert.deepStrictEqual(pi.labels('global-eva-page').slice(-2), ['Same as on foot', "Don't switch"]);
    assert.deepStrictEqual(pi.labels('global-crew-page').slice(-2), ['Same as pilot seat', "Don't switch"]);
  },

  'an absent or empty row shows its default and none shows Don\'t switch'() {
    const pi = open({ profile_crew_page: '', profile_mining_page: 'none' });
    assert.strictEqual(pi.get('global-flight-page').value, 'Flight');
    assert.strictEqual(pi.get('global-space-page').value, 'same');
    assert.strictEqual(pi.get('global-crew-page').value, 'Ship');
    assert.strictEqual(pi.get('global-gunner-page').value, 'Ship Weapons');
    assert.strictEqual(pi.get('global-mining-page').value, 'none');
  },

  "a page name of the player's own shows as custom and stays selected"() {
    const pi = open({ profile_flight_page: 'Cockpit' });
    assert.strictEqual(pi.get('global-flight-page').value, 'Cockpit');
    assert.ok(pi.labels('global-flight-page').includes('Cockpit (custom)'), pi.labels('global-flight-page').join(', '));
    pi.change('global-manual', 'hold');
    assert.strictEqual(pi.saved().profile_flight_page, 'Cockpit', 'saving another row kept the name');
    assert.strictEqual(pi.saved().profile_manual, 'hold');
  },

  'choosing a page row saves its value'() {
    const pi = open({});
    pi.change('global-eva-page', 'none');
    assert.strictEqual(pi.saved().profile_eva_page, 'none');
    pi.change('global-submodes-crew', 'false');
    assert.strictEqual(pi.saved().profile_submodes_from_crew, false);
  },

  'a crew row left blank under the old Flight when seat shows Same as pilot seat'() {
    assert.strictEqual(open({ profile_flight_when: 'seat' }).get('global-crew-page').value, 'same');
    assert.strictEqual(
      open({ profile_flight_when: 'seat', profile_crew_page: ' ' }).get('global-crew-page').value,
      'same'
    );
    assert.strictEqual(
      open({ profile_flight_when: 'seat', profile_crew_page: 'Ship' }).get('global-crew-page').value,
      'Ship'
    );
    assert.strictEqual(open({ profile_flight_when: 'pilot' }).get('global-crew-page').value, 'Ship');
  },

  'a gunner row left blank under a saved crew page shows Same as crew seat'() {
    assert.strictEqual(open({ profile_crew_page: 'Mining' }).get('global-gunner-page').value, 'same');
    assert.strictEqual(
      open({ profile_crew_page: 'Mining', profile_gunner_page: ' ' }).get('global-gunner-page').value,
      'same'
    );
    assert.strictEqual(
      open({ profile_crew_page: 'Mining', profile_gunner_page: 'Social' }).get('global-gunner-page').value,
      'Social'
    );
    assert.strictEqual(open({ profile_crew_page: '' }).get('global-gunner-page').value, 'Ship Weapons');
  },

  'a gunner row left blank under the old Flight when seat shows Same as crew seat'() {
    assert.strictEqual(open({ profile_flight_when: 'seat' }).get('global-gunner-page').value, 'same');
    assert.strictEqual(
      open({ profile_flight_when: 'seat', profile_gunner_page: 'Social' }).get('global-gunner-page').value,
      'Social'
    );
    assert.strictEqual(open({ profile_flight_when: 'pilot' }).get('global-gunner-page').value, 'Ship Weapons');
  },

  'a stored page is read as the plugin reads it: trimmed, and same only where the row has one'() {
    const pi = open({ profile_flight_page: ' Ship ', profile_mining_page: 'same', profile_eva_page: ' same ' });
    assert.strictEqual(pi.get('global-flight-page').value, 'Ship');
    assert.ok(!pi.labels('global-flight-page').some((label) => label.endsWith('(custom)')));
    assert.strictEqual(pi.get('global-mining-page').value, 'Mining');
    assert.ok(!pi.labels('global-mining-page').some((label) => label.endsWith('(custom)')));
    assert.strictEqual(pi.get('global-eva-page').value, 'same');
  },

  'a shipped page stored in another case shows as that page and is kept as stored'() {
    const pi = open({ profile_flight_page: 'flight', profile_on_foot_page: ' on foot ' });
    assert.strictEqual(pi.get('global-flight-page').value, 'Flight');
    assert.strictEqual(pi.get('global-on-foot-page').value, 'On Foot');
    assert.ok(!pi.labels('global-flight-page').some((label) => label.endsWith('(custom)')));
    pi.change('global-manual', 'hold');
    assert.strictEqual(pi.saved().profile_flight_page, 'flight');
    assert.strictEqual(pi.saved().profile_on_foot_page, ' on foot ');
  },

  'a delay is saved and shown in tenths of a second'() {
    const pi = open({});
    pi.change('global-switch-delay', '0.25');
    assert.strictEqual(pi.saved().profile_switch_delay, 0.3);
    assert.strictEqual(pi.get('global-switch-delay').value, '0.3');
    pi.change('global-altitude-delay', '2.04');
    assert.strictEqual(pi.saved().profile_altitude_delay, 2);
    assert.strictEqual(pi.get('global-altitude-delay').value, '2');
    pi.change('global-manual-return', '30.5');
    assert.strictEqual(pi.saved().profile_manual_return, 30.5, 'a field without tenths is not rounded');
  },

  'a number out of range or unreadable is not saved and the stored value comes back'() {
    const pi = open({ profile_switch_delay: 2 });
    const before = pi.saves();
    for (const bad of ['7', '-0.1', 'abc', 'NaN', 'Infinity']) {
      pi.change('global-switch-delay', bad);
      assert.strictEqual(pi.saves(), before, bad + ' was saved');
      assert.strictEqual(pi.get('global-switch-delay').value, '2', 'after ' + bad);
    }
    pi.change('global-manual-return', '4');
    assert.strictEqual(pi.saves(), before, 'a return under 5 s was saved');
    assert.strictEqual(pi.get('global-manual-return').value, '', 'an absent value shows empty');
    pi.change('global-switch-delay', '5');
    assert.strictEqual(pi.saved().profile_switch_delay, 5, 'the maximum itself is accepted');
    pi.change('global-manual-return', '600');
    assert.strictEqual(pi.saved().profile_manual_return, 600);
  },

  'a cleared number field goes back to the default'() {
    const pi = open({ profile_switch_delay: 2 });
    assert.strictEqual(pi.get('global-switch-delay').value, '2');
    pi.change('global-switch-delay', '');
    assert.ok(!('profile_switch_delay' in pi.saved()), JSON.stringify(pi.saved()));
    pi.change('global-switch-delay', '0.5');
    assert.strictEqual(pi.saved().profile_switch_delay, 0.5);
  },

  'the return seconds show only for Return after'() {
    const pi = open({ profile_manual: 'stay' });
    assert.strictEqual(pi.get('global-manual-return-row').hidden, true);
    pi.change('global-manual', 'return');
    assert.strictEqual(pi.get('global-manual-return-row').hidden, false);
  },

  'the Decks list names each deck and writes the unticked ones'() {
    const pi = open({ profile_decks_off: ['GONE'] }, [
      { id: 'DECK-A', name: 'Desk', type: 7 },
      { id: 'DECK-B', name: 'Stream', type: 13 },
    ]);
    const box = pi.get('global-decks');
    const ticks = box.querySelectorAll('input[data-device]');
    assert.strictEqual(ticks.length, 2);
    assert.ok(ticks.every((tick) => tick.checked && !tick.disabled));
    assert.deepStrictEqual(
      box.querySelectorAll('span').map((label) => label.textContent),
      ['Desk (Touch deck (+ size))', 'Stream (Touch deck (+ XL size))']
    );

    ticks[1].checked = false;
    ticks[1].dispatch('change');
    assert.deepStrictEqual(pi.saved().profile_decks_off, ['GONE', 'DECK-B'], 'an unplugged deck keeps its setting');

    ticks[1].checked = true;
    ticks[1].dispatch('change');
    assert.deepStrictEqual(pi.saved().profile_decks_off, ['GONE']);
  },

  'with no deck connected the Decks list says so'() {
    for (const devices of [[], undefined]) {
      const box = open({}, devices).get('global-decks');
      assert.strictEqual(box.querySelectorAll('input[data-device]').length, 0);
      assert.deepStrictEqual(box.querySelectorAll('span').map((label) => label.textContent), ['No deck connected']);
    }
  },

  'a device without an id is skipped and one without a type shows its bare name'() {
    const box = open({}, [
      { id: '', name: 'Blank', type: 7 },
      { name: 'Nameless', type: 7 },
      { id: 42, name: 'Number', type: 7 },
      { id: 'DECK-C', name: 'Phone' },
    ]).get('global-decks');
    const ticks = box.querySelectorAll('input[data-device]');
    assert.deepStrictEqual(ticks.map((tick) => tick.dataset.device), ['DECK-C']);
    assert.deepStrictEqual(box.querySelectorAll('span').map((label) => label.textContent), ['Phone']);
  },

  'Reset writes every auto-switch default and drops the old Flight when'() {
    const pi = open({
      profile_flight_page: 'Cockpit',
      profile_flight_when: 'seat',
      profile_decks_off: ['DECK-A'],
      profile_manual: 'hold',
      dead_timeout: 10,
    });
    pi.get('global-profiles-reset').dispatch('click');
    assert.deepStrictEqual(pi.saved(), Object.assign({ dead_timeout: 10 }, DEFAULTS));
    assert.strictEqual(pi.get('global-flight-page').value, 'Flight');
    assert.ok(!pi.labels('global-flight-page').includes('Cockpit (custom)'));
  },

  'appearance_defaults_to_default_and_pinned_row_hides'() {
    const pi = open({});
    assert.strictEqual(pi.get('global-theme-source').value, 'default');
    assert.strictEqual(pi.get('global-theme-pinned').value, 'drake');
    assert.strictEqual(pi.get('global-theme-pinned-row').hidden, true);
    assert.strictEqual(pi.get('global-theme-current').textContent, 'Current: Default (StarDeck).');
    pi.change('global-theme-source', 'pinned');
    assert.strictEqual(pi.saved().theme_source, 'pinned');
    assert.strictEqual(pi.get('global-theme-pinned-row').hidden, false);
    assert.strictEqual(pi.get('global-theme-current').textContent, 'Current: Drake — pinned manufacturer.');
    pi.change('global-theme-pinned', 'anvil');
    assert.strictEqual(pi.saved().theme_pinned, 'anvil');
    assert.strictEqual(pi.get('global-theme-current').textContent, 'Current: Anvil — pinned manufacturer.');
  },

  'auto_label_is_truthful_before_and_after_the_plugin_reports'() {
    const pi = open({ theme_source: 'auto' });
    assert.ok(pi.get('global-theme-current').textContent.includes('waiting for the deck'),
      pi.get('global-theme-current').textContent);
    pi.plugin({ source: 'none', theme: { source: 'auto', id: 'aegis', name: 'Aegis Dynamics', manufacturer: 'Aegis Dynamics', roles: {} } });
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Aegis Dynamics — Auto, from your ship (Aegis Dynamics).');
    pi.plugin({ source: 'none', theme: { source: 'auto', id: 'default', name: 'Default (StarDeck)', manufacturer: 'Vanduul', roles: {} } });
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Default (StarDeck) — Auto found no known manufacturer (Vanduul).');
  },

  'customize_writes_per_theme_tweaks_and_resets'() {
    const pi = open({ theme_source: 'pinned', theme_pinned: 'drake', dead_timeout: 10 });
    // The Customize inputs show the selected theme's own palette.
    pi.change('global-theme-edit', 'drake');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#e4802f');
    assert.strictEqual(pi.get('global-theme-custom-panel').value, '#100b06');
    pi.change('global-theme-custom-accent', '#123456');
    assert.deepStrictEqual(pi.saved().theme_custom, { drake: { accent: '#123456' } });
    assert.strictEqual(pi.saved().dead_timeout, 10, 'other globals kept');
    pi.change('global-theme-edit', 'anvil');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#26d6ab',
      'another theme shows its own palette, not the tweak');
    pi.change('global-theme-edit', 'drake');
    pi.get('global-theme-reset-one').dispatch('click');
    assert.strictEqual(pi.saved().theme_custom, null,
      'reset deletes explicitly; omission is preserved by the deck');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#e4802f');
  },

  'customize_default_inputs_show_legacy_colours_plus_tweaks'() {
    const pi = open({
      theme_accent: '#112233', theme_mode: '#223344', theme_label: '#334455',
      theme_value: '#445566', theme_face: '#010203', theme_danger: '#ff00ff',
      theme_custom: { default: { panel: '#0a0b0c' } },
    });
    // Edit theme defaults to Default: inputs show what Default
    // draws (legacy, tweak on panel), not the stock palette.
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#112233');
    assert.strictEqual(pi.get('global-theme-custom-bright').value, '#223344');
    assert.strictEqual(pi.get('global-theme-custom-text').value, '#334455');
    assert.strictEqual(pi.get('global-theme-custom-value').value, '#445566');
    assert.strictEqual(pi.get('global-theme-custom-panel').value, '#0a0b0c',
      'the tweak wins over the legacy panel');
    const hint = pi.get('global-theme-customize-hint').textContent;
    assert.ok(hint.includes('older per-role colours'), hint);
    assert.ok(hint.includes('warning colours set that way apply in Default only'), hint);
    assert.ok(hint.includes('Reset this theme removes the tweaks and all older'), hint);
    // Custom starts from stock, not from Default's legacy colours.
    pi.change('global-theme-edit', 'custom');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#3d9df2');
    assert.ok(pi.get('global-theme-customize-hint').textContent
      .includes('starts from the stock StarDeck palette'));
    // Mirai's Bright is labelled for what it moves.
    pi.change('global-theme-edit', 'mirai');
    const mirai = pi.get('global-theme-customize-hint').textContent;
    assert.ok(mirai.includes('blue charge colour'), mirai);
    assert.ok(mirai.includes('pink mode colour stays'), mirai);
  },

  'a_debounced_pick_does_not_resurrect_after_reset_or_phantom_on_switch'() {
    // Reset inside the debounce window cancels the pick.
    const pi = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    pi.change('global-theme-edit', 'drake');
    pi.input('global-theme-custom-accent', '#123456');
    pi.get('global-theme-reset-one').dispatch('click');
    pi.runTimers();
    assert.strictEqual(pi.saved().theme_custom, null,
      'reset was undone by the debounced pick: ' + JSON.stringify(pi.saved()));
    // Reset-all likewise.
    const all = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    all.change('global-theme-edit', 'drake');
    all.input('global-theme-custom-accent', '#123456');
    all.get('global-theme-reset-all').dispatch('click');
    all.runTimers();
    assert.strictEqual(all.saved().theme_custom, null,
      'reset-all was undone by the debounced pick: ' + JSON.stringify(all.saved()));
    // Switching Edit theme inside the window: the pick lands on the
    // theme it was picked for, never the newly shown one.
    const switched = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    switched.change('global-theme-edit', 'drake');
    switched.input('global-theme-custom-accent', '#123456');
    switched.change('global-theme-edit', 'anvil');
    switched.runTimers();
    assert.deepStrictEqual(switched.saved().theme_custom,
      { drake: { accent: '#123456' } });
    assert.strictEqual(switched.get('global-theme-custom-accent').value, '#26d6ab',
      'Anvil still shows its own palette');
  },

  'reconnect_clears_the_stale_theme_and_requests_a_fresh_payload'() {
    const pi = open({ theme_source: 'auto' });
    pi.plugin({ source: 'none', theme: { source: 'auto', id: 'aegis', name: 'Aegis Dynamics', manufacturer: 'Aegis Dynamics', roles: {} } });
    assert.ok(pi.get('global-theme-current').textContent.includes('Aegis Dynamics'));
    pi.closeSocket();
    assert.ok(pi.get('global-theme-current').textContent.includes('waiting for the deck'),
      'stale ship still named while disconnected: '
        + pi.get('global-theme-current').textContent);
    const before = pi.sent.length;
    pi.reopen();
    const asked = pi.sent.slice(before).filter((message) =>
      message.event === 'sendToPlugin'
      && message.payload && message.payload.request_inspector_payload === true);
    assert.strictEqual(asked.length, 1, 'reconnect requests a fresh inspector payload');
    assert.ok(pi.get('global-theme-current').textContent.includes('waiting for the deck'),
      'still waiting until the fresh payload lands');
    pi.plugin({ source: 'none', theme: { source: 'auto', id: 'drake', name: 'Drake', manufacturer: 'Drake Interplanetary', roles: {} } });
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Drake — Auto, from your ship (Drake Interplanetary).');
  },

  'auto_label_ignores_a_report_from_another_source'() {
    const pi = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    pi.plugin({ source: 'none', theme: { source: 'pinned', id: 'drake', name: 'Drake', manufacturer: 'Aegis Dynamics', roles: {} } });
    pi.change('global-theme-source', 'auto');
    assert.ok(pi.get('global-theme-current').textContent.includes('waiting for the deck'),
      'pinned report named as Auto ship: ' + pi.get('global-theme-current').textContent);
  },

  'reset_all_themes_clears_tweaks_and_legacy_colours'() {
    const pi = open({
      theme_mode: '#ff0000',
      theme_custom: { drake: { accent: '#123456' } },
      theme_source: 'custom',
      dead_timeout: 10,
    });
    pi.get('global-theme-reset-all').dispatch('click');
    assert.deepStrictEqual(pi.saved(),
      { theme_source: 'custom', dead_timeout: 10, theme_custom: null });
  },

  'a_refused_pinned_theme_reverts_and_never_resurrects_on_an_unrelated_save'() {
    // Medium: the pinned save is refused (disk full), the panel kept
    // showing pinned, and the next unrelated global save persisted
    // it for real. The refusal echoes the authoritative globals;
    // the panel reverts to them and says Not saved.
    const pi = open({
      theme_source: 'default', theme_pinned: 'drake', profile_manual: 'stay',
    });
    pi.change('global-theme-source', 'pinned');
    pi.change('global-theme-pinned', 'anvil');
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Anvil — pinned manufacturer.');
    const refusedSave = pi.lastGlobalSave();
    pi.deliver({
      event: 'voidglassGlobalsRefused',
      payload: {
        why: 'the deck could not save those plugin-wide settings',
        settings: refusedSave.payload,
        current: {
          theme_source: 'default', theme_pinned: 'drake',
          profile_manual: 'stay', passphrase_set: false,
        },
        save_seq: refusedSave.voidglass_save_seq, save_id: refusedSave.voidglass_save_id,
      },
    });
    assert.match(pi.status(), /^Not saved/);
    assert.strictEqual(pi.get('global-theme-source').value, 'default',
      'panel reverted to the authoritative source');
    assert.strictEqual(pi.get('global-theme-pinned').value, 'drake');
    assert.strictEqual(pi.get('global-theme-pinned-row').hidden, true);
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Default (StarDeck).', 'label tells the truth after refusal');
    // The unrelated save that used to resurrect the refused theme.
    pi.change('global-manual', 'hold');
    assert.strictEqual(pi.saved().profile_manual, 'hold');
    assert.strictEqual(pi.saved().theme_source, 'default',
      'refused pinned source did not ride the unrelated save');
    assert.strictEqual(pi.saved().theme_pinned, 'drake',
      'refused pinned manufacturer did not ride the unrelated save');
  },

  'a_refusal_without_an_authoritative_echo_reverts_to_the_last_confirmed_globals'() {
    // An unadmitted inspector is owed no globals echo; the panel
    // still reverts to the last globals the deck confirmed.
    const pi = open({ theme_source: 'default', profile_manual: 'stay' });
    pi.change('global-theme-source', 'pinned');
    const refusedSave = pi.lastGlobalSave();
    pi.deliver({
      event: 'voidglassGlobalsRefused',
      payload: {
        why: 'this inspector is no longer connected to that slot',
        settings: refusedSave.payload,
        current: null,
        save_seq: refusedSave.voidglass_save_seq, save_id: refusedSave.voidglass_save_id,
      },
    });
    assert.match(pi.status(), /^Not saved/);
    assert.strictEqual(pi.get('global-theme-source').value, 'default');
    pi.change('global-manual', 'hold');
    assert.strictEqual(pi.saved().theme_source, 'default');
  },

  'debounced_picks_for_the_same_slot_of_two_themes_both_land'() {
    // Picking Drake accent, switching to Anvil and picking its accent
    // inside the debounce window used to cancel the Drake pick.
    const pi = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    pi.change('global-theme-edit', 'drake');
    pi.input('global-theme-custom-accent', '#111111');
    pi.change('global-theme-edit', 'anvil');
    pi.input('global-theme-custom-accent', '#222222');
    pi.runTimers();
    assert.deepStrictEqual(pi.saved().theme_custom, {
      drake: { accent: '#111111' },
      anvil: { accent: '#222222' },
    }, 'neither pick was lost: ' + JSON.stringify(pi.saved()));
  },

  'an_external_reset_cancels_a_pending_pick_instead_of_being_resurrected_by_it'() {
    // Another panel resets Drake while this panel's pick is still
    // debounced: the fresh globals arrive, and the pick must not
    // resurrect the tweak afterwards.
    const pi = open({
      theme_source: 'pinned', theme_pinned: 'drake',
      theme_custom: { drake: { accent: '#123456' } },
    });
    pi.change('global-theme-edit', 'drake');
    pi.input('global-theme-custom-accent', '#654321');
    const before = pi.saves();
    pi.receive({ theme_source: 'pinned', theme_pinned: 'drake' });
    pi.runTimers();
    assert.strictEqual(pi.saves(), before,
      'the pending pick saved over the external reset');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#e4802f',
      'Drake shows its stock palette after the external reset');
    // Reset-all from elsewhere likewise cancels a first-ever pick.
    const all = open({
      theme_source: 'pinned', theme_pinned: 'drake',
      theme_custom: { anvil: { accent: '#123456' } },
    });
    all.change('global-theme-edit', 'drake');
    all.input('global-theme-custom-accent', '#654321');
    const allBefore = all.saves();
    all.receive({ theme_source: 'pinned', theme_pinned: 'drake' });
    all.runTimers();
    assert.strictEqual(all.saves(), allBefore,
      'the pending pick saved over the external reset-all');
  },

  'whitespace_stored_theme_values_read_as_the_plugin_reads_them'() {
    const pi = open({
      theme_source: ' pinned ', theme_pinned: ' anvil ',
      theme_custom: { anvil: { accent: ' #123456 ' } },
    });
    assert.strictEqual(pi.get('global-theme-source').value, 'pinned');
    assert.strictEqual(pi.get('global-theme-pinned').value, 'anvil');
    assert.strictEqual(pi.get('global-theme-pinned-row').hidden, false);
    assert.strictEqual(pi.get('global-theme-current').textContent,
      'Current: Anvil — pinned manufacturer.');
    pi.change('global-theme-edit', 'anvil');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#123456',
      'a whitespace tweak colour shows in Customize');
    const legacy = open({ theme_accent: ' #112233 ', theme_mode: ' #223344 ' });
    assert.strictEqual(legacy.get('global-theme-custom-accent').value, '#112233');
    assert.strictEqual(legacy.get('global-theme-custom-bright').value, '#223344');
  },

  'repicking_default_bright_at_its_shown_colour_keeps_the_legacy_charge'() {
    // Bright shows the legacy mode colour; storing a tweak at that
    // same colour would move charge onto it too, destroying the
    // distinct legacy charge. A re-pick is a no-op; a real change
    // still stores (and sets both, as the hint says).
    const pi = open({ theme_mode: '#223344', theme_charge: '#445566' });
    assert.strictEqual(pi.get('global-theme-custom-bright').value, '#223344');
    pi.change('global-theme-custom-bright', '#223344');
    assert.strictEqual(pi.saves(), 0, 'a re-pick saved a tweak');
    pi.input('global-theme-custom-bright', '#223344');
    pi.runTimers();
    assert.strictEqual(pi.saves(), 0, 'a debounced re-pick saved a tweak');
    pi.change('global-theme-custom-bright', '#334455');
    assert.deepStrictEqual(pi.saved().theme_custom,
      { default: { bright: '#334455' } });
    assert.strictEqual(pi.saved().theme_charge, '#445566',
      'the legacy charge key itself is untouched by the tweak');
  },

  'custom_theme_tweaks_survive_mode_switches'() {
    const pi = open({ theme_source: 'custom' });
    pi.change('global-theme-edit', 'custom');
    pi.change('global-theme-custom-accent', '#ff69b4');
    assert.deepStrictEqual(pi.saved().theme_custom, { custom: { accent: '#ff69b4' } });
    for (const source of ['default', 'auto', 'pinned', 'custom']) {
      pi.change('global-theme-source', source);
      assert.deepStrictEqual(pi.saved().theme_custom, { custom: { accent: '#ff69b4' } },
        'switching to ' + source + ' forgot the custom tweak');
    }
    pi.change('global-theme-edit', 'custom');
    assert.strictEqual(pi.get('global-theme-custom-accent').value, '#ff69b4',
      'back on Custom, the hot pink is still there');
  },

  'a_debounced_pick_survives_the_echo_of_a_mode_switch'() {
    // Pick inside the debounce window, switch mode, and the deck's
    // echo of that mode-switch save (which cannot contain the
    // not-yet-stored pick) must not be read as an external reset.
    const pi = open({ theme_source: 'custom' });
    pi.change('global-theme-edit', 'custom');
    pi.input('global-theme-custom-accent', '#ff69b4');
    pi.change('global-theme-source', 'default');
    pi.receive(pi.saved());
    pi.runTimers();
    assert.strictEqual(pi.saved().theme_source, 'default');
    assert.deepStrictEqual(pi.saved().theme_custom, { custom: { accent: '#ff69b4' } },
      'the pick was forgotten by the mode-switch echo');
    pi.change('global-theme-source', 'custom');
    assert.deepStrictEqual(pi.saved().theme_custom, { custom: { accent: '#ff69b4' } });
  },

  'a_first_ever_pick_survives_an_unrelated_broadcast'() {
    // Another panel's unrelated save broadcasts globals with no
    // theme_custom; with no local tweaks either, nothing was
    // reset and the debounced pick must still land.
    const pi = open({ theme_source: 'pinned', theme_pinned: 'drake' });
    pi.change('global-theme-edit', 'drake');
    pi.input('global-theme-custom-accent', '#654321');
    pi.receive({ theme_source: 'pinned', theme_pinned: 'drake', key_intro: 'scan' });
    pi.runTimers();
    assert.deepStrictEqual(pi.saved().theme_custom, { drake: { accent: '#654321' } });
    assert.strictEqual(pi.saved().key_intro, 'scan',
      'the pick stored onto the adopted globals');
  },

  'plugin_death_clears_the_auto_theme_label'() {
    const pi = open({ theme_source: 'auto' });
    pi.plugin({ source: 'none', theme: { source: 'auto', id: 'aegis', name: 'Aegis Dynamics', manufacturer: 'Aegis Dynamics', roles: {} } });
    assert.ok(pi.get('global-theme-current').textContent.includes('Aegis Dynamics'));
    pi.deliver({ event: 'voidglassThemeCleared', payload: {} });
    assert.ok(pi.get('global-theme-current').textContent.includes('waiting for the deck'),
      'stale ship still named after plugin death: '
        + pi.get('global-theme-current').textContent);
  },
};

tests['telemetry shows unknown until the globals arrive, then the stored mode']= function () {
  const pi = open(null);
  const demo = pi.get('global-demo-mode');
  const unknown = pi.get('global-demo-unknown');
  assert.strictEqual(demo.value, '', 'no live claim before the globals arrive');
  assert.strictEqual(unknown.selected, true);
  assert.strictEqual(unknown.hidden, false);
  assert.strictEqual(demo.disabled, true);
  pi.receive({ demo_mode: 'data' });
  assert.strictEqual(demo.value, 'data');
  assert.strictEqual(unknown.hidden, true, 'placeholder hidden once the mode is known');
  assert.strictEqual(demo.disabled, false);
  pi.change('global-demo-mode', 'deaths');
  assert.strictEqual(pi.saved().demo_mode, 'deaths');
};


tests['H2: queued intentional demo change conflicts with an external change'] = function () {
  const pi = open({ demo_mode: 'off', voidglass_globals_generation: 5 });
  pi.closeSocket();
  pi.change('global-demo-mode', 'data'); // queued intentional change
  assert.strictEqual(pi.saves(), 0, 'queued while disconnected');
  pi.reopen();
  assert.strictEqual(pi.saves(), 0,
    'held until fresh globals arrive, not flushed stale');
  // Demo was set to deaths elsewhere meanwhile.
  pi.receive({ demo_mode: 'deaths', voidglass_globals_generation: 6 });
  assert.strictEqual(pi.saves(), 0,
    'conflicting queued demo never applied over the newer truth');
  assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
  assert.strictEqual(pi.get('global-demo-mode').value, 'deaths',
    'panel adopts the external demo truth');
};

tests['H2: queued intentional demo change flushes when uncontested'] = function () {
  const pi = open({ demo_mode: 'off', voidglass_globals_generation: 5 });
  pi.closeSocket();
  pi.change('global-demo-mode', 'data');
  pi.reopen();
  assert.strictEqual(pi.saves(), 0, 'held for fresh globals');
  pi.receive({ demo_mode: 'off', voidglass_globals_generation: 5 });
  assert.strictEqual(pi.saves(), 1, 'flushed after refresh');
  assert.strictEqual(pi.saved().demo_mode, 'data',
    'intentional demo change carried');
  assert.strictEqual(pi.lastGlobalSave().voidglass_globals_generation, 5);
};

tests['M01: sent passphrase write replays exactly, never-sent conflicts'] = function () {
  // Sent write, receipt lost, generation moved with presence
  // still true: replay the exact wire payload under the same
  // save id so the server history can ack its own write —
  // never a definite refusal guessed from presence alone.
  const pi = open({ demo_mode: 'off', passphrase_set: true,
    voidglass_globals_generation: 5 });
  pi.change('global-passphrase', 'replacement-secret');
  assert.strictEqual(pi.saves(), 1, 'passphrase save sent once');
  const first = pi.lastGlobalSave();
  pi.closeSocket();
  pi.reopen();
  pi.receive({ demo_mode: 'off', passphrase_set: true,
    voidglass_globals_generation: 6 });
  assert.strictEqual(pi.saves(), 2, 'sent write replayed for reconciliation');
  const replay = pi.lastGlobalSave();
  assert.deepStrictEqual(replay.payload, first.payload,
    'M01: exact wire payload replayed, not rebuilt');
  assert.ok(!/^Not saved/.test(pi.status()),
    'M01: sent write is not reported refused, got: ' + pi.status());

  // Never-sent queued replacement across an external rotation
  // stays a definite conflict: no replay, no overwrite.
  const pi2 = open({ demo_mode: 'off', passphrase_set: true,
    voidglass_globals_generation: 5 });
  pi2.closeSocket();
  pi2.change('global-passphrase', 'queued-secret');
  assert.strictEqual(pi2.saves(), 0, 'queued while disconnected');
  pi2.reopen();
  pi2.receive({ demo_mode: 'off', passphrase_set: true,
    voidglass_globals_generation: 6 });
  assert.strictEqual(pi2.saves(), 0,
    'M01: never-sent replacement never replayed over rotation');
  assert.match(pi2.status(), /^Not saved/,
    'M01: never-sent conflict is a definite refusal');
};

tests['absent or unreadable demo_mode shows live once the globals arrive']= function () {
  // The plugin's default is off, so after the globals arrive an
  // absent/bogus demo_mode truthfully reads as Live game data.
  for (const globals of [{}, { demo_mode: 'bogus' }, { demo_mode: 'off' }]) {
    const pi = open(globals);
    assert.strictEqual(pi.get('global-demo-mode').value, 'off', JSON.stringify(globals));
    assert.strictEqual(pi.get('global-demo-unknown').hidden, true);
  }
  const deaths = open({ demo_mode: 'deaths' });
  assert.strictEqual(deaths.get('global-demo-mode').value, 'deaths');
  assert.strictEqual(deaths.get('global-demo-unknown').hidden, true);
};

tests['a plugin message keeps installed_decks in the saved globals']= function () {
  const pi = open({});
  pi.plugin({ source: 'none', installed_decks: ['DECK-1', 'DECK-2'] });
  pi.change('global-manual', 'hold');
  assert.deepStrictEqual(pi.saved().installed_decks, ['DECK-1', 'DECK-2']);
};

tests['M8: the source hint is clear about Read from the game and manual']= function () {
  const pi = open({ passphrase_set: true });
  const hint = pi.get('global-passphrase-source');
  // Before any plugin payload the source is unknown, not fine (M5).
  assert.match(hint.textContent, /source unknown/);
  pi.plugin({ source: 'none', passphrase_source: { game: 'LIVE' }, passphrase_refused: false });
  assert.strictEqual(hint.hidden, false);
  assert.match(hint.textContent, /Using the passphrase from the game \(LIVE\)/);
  assert.match(hint.textContent, /passphrase below is not used while Read the passphrase from the game is on/);
  pi.plugin({ source: 'none', passphrase_source: 'manual', passphrase_refused: false });
  assert.strictEqual(hint.textContent, 'Game profile not found; using the passphrase below.');
  // Toggling Read from the game off re-renders the hint at once,
  // without waiting for the next plugin payload.
  const box = pi.get('global-passphrase-from-game');
  box.checked = false;
  box.dispatch('change');
  assert.strictEqual(pi.saved().passphrase_from_game, false);
  assert.strictEqual(hint.textContent,
    'Using the passphrase below. Read the passphrase from the game is off.');
  pi.plugin({ source: 'none', passphrase_source: { game: 'LIVE' }, passphrase_refused: false });
  assert.match(hint.textContent, /Read the passphrase from the game is off; using the passphrase below/);
  pi.plugin({ source: 'none', passphrase_source: null, passphrase_refused: false });
  assert.match(hint.textContent, /No passphrase is set below|no passphrase is set below/);
};

tests['M5: passphrase unknown is not refused, and refused is explicit']= function () {
  const pi = open({ passphrase_set: true });
  const refused = pi.get('global-passphrase-refused');
  const hint = pi.get('global-passphrase-source');
  assert.strictEqual(refused.hidden, true, 'unknown does not claim refused');
  assert.match(hint.textContent, /unknown/);
  // A payload with no refused field is still unknown.
  pi.plugin({ source: 'none', passphrase_source: 'manual' });
  assert.strictEqual(refused.hidden, true);
  assert.match(hint.textContent, /Passphrase status unknown/);
  pi.plugin({ source: 'none', passphrase_source: 'manual', passphrase_refused: true });
  assert.strictEqual(refused.hidden, false, 'explicit refusal shows');
  assert.doesNotMatch(hint.textContent, /status unknown/);
  pi.plugin({ source: 'none', passphrase_source: 'manual', passphrase_refused: false });
  assert.strictEqual(refused.hidden, true, 'known not-refused hides it');
};

tests['M1: passphrase is write-only — blank keeps, typing replaces, clear removes']= function () {
  const pi = open({ passphrase_set: true });
  const field = pi.get('global-passphrase');
  const clear = pi.get('global-passphrase-clear');
  assert.strictEqual(pi.get('global-passphrase-show'), null, 'no Show control');
  assert.strictEqual(field.type, 'password');
  assert.match(field.placeholder, /leave blank to keep, type to replace/);
  assert.doesNotMatch(field.placeholder, /Show|reveal/);
  assert.strictEqual(clear.disabled, false, 'clear offered for a set passphrase');
  // Blank change keeps the stored passphrase and saves nothing.
  const before = pi.saves();
  field.value = '';
  field.dispatch('change');
  assert.strictEqual(pi.saves(), before, 'blank does not clear or save');
  // Typing replaces it and the typed value leaves the DOM at once.
  field.value = 'replacement-words';
  field.dispatch('change');
  assert.strictEqual(pi.saved().passphrase, 'replacement-words');
  assert.strictEqual(field.value, '');
  assert.strictEqual(field.type, 'password');
  // Once acked, an unrelated save does not resend the passphrase.
  const replacement = pi.lastGlobalSave();
  pi.deliver({
    event: 'voidglassGlobalsSaved',
    payload: { settings: { passphrase_set: true }, save_seq: replacement.voidglass_save_seq, save_id: replacement.voidglass_save_id },
  });
  pi.change('global-manual', 'hold');
  assert.ok(!('passphrase' in pi.saved()), 'passphrase not resent');
  // Clear is explicit and write-only.
  clear.dispatch('click');
  assert.strictEqual(pi.saved().passphrase, '', 'clear saves an explicit empty passphrase');
  assert.strictEqual(clear.disabled, true, 'nothing left to clear');
  const cleared = pi.lastGlobalSave();
  pi.deliver({
    event: 'voidglassGlobalsSaved',
    payload: { settings: { passphrase_set: false }, save_seq: cleared.voidglass_save_seq, save_id: cleared.voidglass_save_id },
  });
  pi.change('global-manual', 'stay');
  assert.ok(!('passphrase' in pi.saved()), 'clear is not resent either');
  // The shipped markup/scripts carry no reveal path at all.
  const html = fs.readFileSync(path.join(dir, 'pi.html'), 'utf8');
  const js = fs.readFileSync(path.join(dir, 'pi.js'), 'utf8');
  assert.ok(!html.includes('global-passphrase-show'), 'no Show in pi.html');
  assert.ok(!html.includes('Show the passphrase'), 'no Show label in pi.html');
  assert.ok(!js.includes('passphrase-reveal'), 'no reveal fetch in pi.js');
  assert.ok(!js.includes('global-passphrase-show'), 'no Show wiring in pi.js');
};

tests['H5: external globals adopt confirmed fields and keep pending fields']= function () {
  const pi = open({ key_intro: 'power', profile_manual: 'stay' });
  // key_intro is not in this harness; use a page row as the pending
  // field and profile_manual as the confirmed field.
  pi.change('global-flight-page', 'Ship');
  const pending = pi.lastGlobalSave();
  assert.strictEqual(pending.payload.profile_flight_page, 'Ship');
  // External A->B for the confirmed field, old value for pending.
  pi.receive({ profile_flight_page: 'Flight', profile_manual: 'hold' });
  assert.strictEqual(pi.get('global-flight-page').value, 'Ship',
    'pending field not reverted by the external echo');
  assert.strictEqual(pi.get('global-manual').value, 'hold',
    'confirmed field adopts the external value');
  // Refusal reverts the pending field to confirmed truth and keeps
  // the external confirmed field; it cannot ride an unrelated save.
  pi.deliver({
    event: 'voidglassGlobalsRefused',
    payload: {
      why: 'disk full',
      settings: pending.payload,
      current: { profile_flight_page: 'Flight', profile_manual: 'hold' },
      save_seq: pending.voidglass_save_seq, save_id: pending.voidglass_save_id,
    },
  });
  assert.match(pi.status(), /^Not saved: disk full/);
  assert.strictEqual(pi.get('global-flight-page').value, 'Flight', 'refused field reverted');
  assert.strictEqual(pi.get('global-manual').value, 'hold', 'external field kept');
  pi.change('global-manual', 'stay');
  assert.strictEqual(pi.saved().profile_flight_page, 'Flight',
    'refused value does not ride the unrelated save');
};

tests['the launch checkbox saves a boolean and defaults on']= function () {
  const pi = open({});
  assert.strictEqual(pi.get('global-profile-on-launch').checked, true);
  pi.get('global-profile-on-launch').checked = false;
  pi.get('global-profile-on-launch').dispatch('change');
  assert.strictEqual(pi.saved().profile_on_launch, false);
};

tests['passphrase field never shows an example or value while masked']= function () {
  const unset = open({});
  const unsetField = unset.get('global-passphrase');
  assert.strictEqual(unsetField.type, 'password');
  assert.strictEqual(unsetField.value, '');
  assert.strictEqual(unsetField.placeholder, 'Not set — type passphrase');
  assert.ok(!/pilot-vanguard/.test(unsetField.placeholder));

  const set = open({ passphrase_set: true });
  const setField = set.get('global-passphrase');
  assert.strictEqual(setField.type, 'password');
  assert.strictEqual(setField.value, '');
  assert.ok(setField.placeholder.startsWith('••••••••'));
  assert.ok(!/pilot-vanguard/.test(setField.placeholder));
};

tests['M2: incidental save after sent passphrase reconciles, not false Not saved'] = function () {
  // Own write landed (generation 5 -> 6 echo, ack lost), then an
  // incidental change: it must go out stamped with the base
  // generation for the deck to distinguish, never refuse whole.
  const pi = open({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 5 });
  pi.change('global-passphrase', 'replacement-secret');
  assert.strictEqual(pi.saves(), 1, 'passphrase save sent');
  pi.receive({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 6 });
  pi.change('global-manual', 'hold');
  assert.strictEqual(pi.saves(), 2,
    'M2: incidental save sent, not refused whole');
  const incidental = pi.lastGlobalSave();
  assert.strictEqual(incidental.payload.passphrase, 'replacement-secret',
    'M2: carried passphrase rides for reconciliation');
  assert.strictEqual(incidental.payload.profile_manual, 'hold');
  assert.strictEqual(incidental.voidglass_globals_generation, 5,
    'M2: stamped with the base generation, not the fresh one');
  assert.ok(!/^Not saved/.test(pi.status()),
    'M2: no false Not saved, got: ' + pi.status());
  // Deck distinguishes own-landed: ack not stripped -> Saved,
  // and the passphrase is not resent afterwards.
  pi.deliver({ event: 'voidglassGlobalsSaved', payload: {
    settings: { demo_mode: 'off', passphrase_set: true,
      profile_manual: 'hold', voidglass_globals_generation: 7 },
    save_seq: incidental.voidglass_save_seq, save_id: incidental.voidglass_save_id, voidglass_stripped: false } });
  assert.match(pi.status(), /^Saved/, 'M2: own landed settles Saved');
  pi.change('global-manual', 'stay');
  assert.ok(!('passphrase' in pi.saved()), 'M2: settled passphrase not resent');

  // External rotation instead: deck strips, panel says Not
  // saved for the passphrase while the incidental field stands.
  const pi2 = open({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 5 });
  pi2.change('global-passphrase', 'replacement-secret');
  pi2.receive({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 6 });
  pi2.change('global-manual', 'hold');
  const inc2 = pi2.lastGlobalSave();
  assert.strictEqual(inc2.voidglass_globals_generation, 5);
  pi2.deliver({ event: 'voidglassGlobalsSaved', payload: {
    settings: { demo_mode: 'off', passphrase_set: true,
      profile_manual: 'hold', voidglass_globals_generation: 7 },
    save_seq: inc2.voidglass_save_seq, save_id: inc2.voidglass_save_id, voidglass_stripped: true } });
  assert.match(pi2.status(), /^Not saved: Demo or the passphrase changed elsewhere/,
    'M2: external rotation still Not saved for the passphrase');
  assert.strictEqual(pi2.get('global-manual').value, 'hold',
    'M2: incidental field saved stands');

  // Incidental made while disconnected behind the sent write:
  // queued, then flushed on reconnect as the exact incidental
  // payload (base stamp included), not lost or refused.
  const pi3 = open({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 5 });
  pi3.change('global-passphrase', 'replacement-secret');
  pi3.receive({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 6 });
  pi3.closeSocket();
  pi3.change('global-manual', 'hold');
  assert.strictEqual(pi3.saves(), 1, 'M2: incidental queued offline');
  pi3.reopen();
  pi3.receive({ demo_mode: 'off', passphrase_set: true,
    profile_manual: 'stay', voidglass_globals_generation: 6 });
  assert.strictEqual(pi3.saves(), 2,
    'M2: queued incidental flushed for reconciliation');
  const inc3 = pi3.lastGlobalSave();
  assert.strictEqual(inc3.payload.profile_manual, 'hold',
    'M2: incidental change not lost in the flush');
  assert.strictEqual(inc3.payload.passphrase, 'replacement-secret');
  assert.strictEqual(inc3.voidglass_globals_generation, 5,
    'M2: flushed with the base stamp');
  assert.ok(!/^Not saved/.test(pi3.status()),
    'M2: no false Not saved after reconnect, got: ' + pi3.status());
};

tests['M01: old ack settles claim, adopts nothing, generation monotonic'] = function () {
  // Own write lands at generation 6, an incidental external
  // change (demo + profile_manual) lands at 7, then the own
  // ack arrives late. It settles Saved but must not adopt its
  // older snapshot over the external truth, and the panel
  // generation must not regress to 6.
  const pi = open({ demo_mode: 'off', profile_manual: 'stay',
    profile_flight_page: 'Flight', voidglass_globals_generation: 5 });
  pi.change('global-flight-page', 'Ship');
  const own = pi.lastGlobalSave();
  assert.strictEqual(own.voidglass_globals_generation, 5);
  pi.receive({ demo_mode: 'deaths', profile_manual: 'hold',
    profile_flight_page: 'Ship', voidglass_globals_generation: 7 });
  assert.strictEqual(pi.get('global-demo-mode').value, 'deaths');
  assert.strictEqual(pi.get('global-manual').value, 'hold');
  pi.deliver({
    event: 'voidglassGlobalsSaved',
    payload: {
      settings: { demo_mode: 'off', profile_manual: 'stay',
        profile_flight_page: 'Ship', voidglass_globals_generation: 6 },
      save_seq: own.voidglass_save_seq, save_id: own.voidglass_save_id,
    },
  });
  assert.match(pi.status(), /^Saved/, 'old ack settles the claim');
  assert.strictEqual(pi.get('global-demo-mode').value, 'deaths',
    'M01: old ack does not adopt its demo over the external change');
  assert.strictEqual(pi.get('global-manual').value, 'hold',
    'M01: incidental external field survives the old ack');
  assert.strictEqual(pi.get('global-flight-page').value, 'Ship');
  // Replay of the same old ack, and a stale echo, change nothing.
  pi.deliver({
    event: 'voidglassGlobalsSaved',
    payload: {
      settings: { demo_mode: 'off', profile_manual: 'stay',
        profile_flight_page: 'Flight', voidglass_globals_generation: 6 },
      save_seq: own.voidglass_save_seq, save_id: own.voidglass_save_id,
    },
  });
  pi.receive({ demo_mode: 'off', profile_manual: 'stay',
    profile_flight_page: 'Flight', voidglass_globals_generation: 6 });
  assert.strictEqual(pi.get('global-demo-mode').value, 'deaths',
    'M01: replay/stale echo adopts nothing');
  assert.strictEqual(pi.get('global-manual').value, 'hold');
  // Next save is stamped with the monotonic latest generation.
  pi.change('global-manual', 'stay');
  assert.strictEqual(pi.lastGlobalSave().voidglass_globals_generation, 7,
    'M01: generation never regresses in the panel');
  assert.strictEqual(pi.saved().profile_flight_page, 'Ship');
  assert.ok(!('demo_mode' in pi.saved()),
    'incidental demo stripped, external demo preserved by deck');
};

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
