// Save acknowledgement binding, driven through the real pi.js in the
// shell-embedded (http) mode where acknowledgements exist.
//
// Two orderings used to leave a false "Not saved" on a save that had
// in fact persisted:
//   M1  the deck heals a missing binding before persisting, so the
//       acked settings differ from what was sent and never matched;
//   M2  a stale refusal for an earlier save arrived after a newer
//       save and cancelled the newer save's ack tracking.
// Saves now carry a sequence the deck echoes; these tests drive both
// orderings (including identical-settings saves, where content alone
// cannot tell the saves apart) and the reconnect-retry path.
// Run by tests/pi_save_ack.rs; `node tests/pi/save_ack.js <dir>` also works.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

const dir = process.argv[2];
if (!dir) throw new Error('usage: node save_ack.js <propertyinspector dir>');

const TRIGGER = 'com.cloudimperiumgames.stardeck.trigger';
const { Element, element } = require('./dom.js');

function buildDocument() {
  const root = new Element('#document');
  const trigger = element('section', null, { 'data-action': TRIGGER });
  const select = element('select', 'trigger-action', { 'data-setting': 'action_name' });
  trigger.appendChild(select);
  trigger.appendChild(element('p', 'trigger-action-hint'));
  const hold = element('input', 'trigger-hold', { 'data-setting': 'hold_to_confirm' });
  hold.type = 'checkbox';
  trigger.appendChild(hold);
  trigger.appendChild(element('p', 'trigger-hold-hint'));
  const label = element('input', 'trigger-label', { 'data-setting': 'label_text' });
  label.type = 'text';
  trigger.appendChild(label);
  root.appendChild(trigger);
  // Plugin-wide (global) controls, as pi.html declares them: the
  // key_intro select and its debounced colour picker.
  const globals = element('div', 'global-settings');
  const intro = element('select', 'global-key-intro', { 'data-global': 'key_intro' });
  for (const value of ['power', 'scan', 'wipe']) {
    const opt = element('option');
    opt.value = value;
    intro.appendChild(opt);
  }
  globals.appendChild(intro);
  const row = element('div', null, { class: 'row' });
  row.appendChild(element('label'));
  const colour = element('span', 'global-key-intro-colour',
    { 'data-colour': '', 'data-global': 'key_intro_color', 'data-default': 'role:accent' });
  row.appendChild(colour);
  globals.appendChild(row);
  const passphrase = element('input', 'global-passphrase', {
    'data-global': 'passphrase', 'data-type': 'passphrase',
  });
  passphrase.type = 'password';
  globals.appendChild(passphrase);
  const fromGame = element('input', 'global-passphrase-from-game', {
    'data-global': 'passphrase_from_game', 'data-type': 'bool', 'data-default': 'true',
  });
  fromGame.type = 'checkbox';
  globals.appendChild(fromGame);
  const clearPassphrase = element('button', 'global-passphrase-clear');
  clearPassphrase.disabled = true;
  globals.appendChild(clearPassphrase);
  globals.appendChild(element('p', 'global-passphrase-error'));
  globals.appendChild(element('p', 'global-passphrase-source'));
  globals.appendChild(element('p', 'global-passphrase-refused'));
  root.appendChild(globals);
  root.appendChild(element('section', null, { 'data-action': 'com.cloudimperiumgames.stardeck.status' }));
  const drift = element('div', 'drift');
  drift.appendChild(element('p', 'drift-missing'));
  drift.appendChild(element('p', 'drift-unknown'));
  root.appendChild(drift);
  root.appendChild(element('div', 'status-bar'));
  root.getElementById = (id) => root.querySelector('#' + id);
  root.createElement = (tag) => new Element(tag);
  return root;
}

function open(settings, location) {
  const document = buildDocument();
  const sent = [];
  const shell = [];
  const sockets = [];
  const timers = new Map();
  let nextTimer = 1;

  class WebSocket {
    constructor(url) {
      this.url = url;
      this.readyState = WebSocket.OPEN;
      sockets.push(this);
    }
    send(text) { sent.push(JSON.parse(text)); }
    close() {
      this.readyState = 3;
      if (this.onclose) this.onclose();
    }
  }
  WebSocket.OPEN = 1;

  const context = vm.createContext({
    document,
    WebSocket,
    console,
    location: location || { protocol: 'http:', origin: 'http://localhost:8642', host: 'localhost:8642' },
    setTimeout: (fn, ms) => { const id = nextTimer++; timers.set(id, { fn, ms }); return id; },
    clearTimeout: (id) => timers.delete(id),
  });
  const listeners = {};
  context.addEventListener = (type, fn) => { (listeners[type] = listeners[type] || []).push(fn); };
  vm.runInContext('globalThis.window = globalThis;', context, { filename: 'save_ack' });
  // Cloned out of the vm realm: deepStrictEqual compares prototypes.
  context.parent = { postMessage: (message) => shell.push(JSON.parse(JSON.stringify(message))) };
  for (const file of ['fields.js', 'actions.js', 'pi.js']) {
    vm.runInContext(fs.readFileSync(path.join(dir, file), 'utf8'), context, { filename: file });
  }
  context.connectElgatoStreamDeckSocket(
    28196, 'PI-UUID', 'registerPropertyInspector', '{}',
    JSON.stringify({ action: TRIGGER, payload: { settings } })
  );
  sockets[sockets.length - 1].onopen();

  const saves = () => sent.filter((m) => m.event === 'setSettings');
  return {
    document,
    sent,
    shell,
    saves,
    status: () => document.getElementById('status-bar').textContent,
    hold: () => document.getElementById('trigger-hold'),
    change(checked) {
      const hold = document.getElementById('trigger-hold');
      if (checked !== undefined) hold.checked = checked;
      hold.dispatch('change');
      return saves()[saves().length - 1];
    },
    deliver(message) {
      sockets[sockets.length - 1].onmessage({ data: JSON.stringify(message) });
    },
    fireTimer(ms) {
      const entry = [...timers.entries()].find(([, t]) => t.ms === ms);
      assert.ok(entry, 'no timer of ' + ms + 'ms pending: ' +
        [...timers.values()].map((t) => t.ms).join(','));
      timers.delete(entry[0]);
      entry[1].fn();
    },
    reopen() { sockets[sockets.length - 1].onopen(); },
    dropSocket() {
      const socket = sockets[sockets.length - 1];
      socket.readyState = 3;
      if (socket.onclose) socket.onclose();
    },
    label: () => document.getElementById('trigger-label'),
    actionPicker: () => document.getElementById('trigger-action'),
    deliverSettings(settings) {
      sockets[sockets.length - 1].onmessage({
        data: JSON.stringify({ event: 'didReceiveSettings', payload: { settings } }),
      });
    },
    typeLabel(value) {
      const label = document.getElementById('trigger-label');
      label.value = value;
      label.dispatch('input');
    },
    flushFromShell() {
      for (const fn of listeners.message || []) {
        fn({ source: context.parent, origin: 'http://localhost:8642',
             data: { voidglass: 'pi-flush' } });
      }
    },
    globalSaves: () => sent.filter((m) => m.event === 'setGlobalSettings'),
    deliverGlobals(settings) {
      sockets[sockets.length - 1].onmessage({
        data: JSON.stringify({ event: 'didReceiveGlobalSettings', payload: { settings } }),
      });
    },
    changeGlobal(value) {
      const intro = document.getElementById('global-key-intro');
      intro.value = value;
      intro.dispatch('change');
    },
    changePassphrase(value) {
      const field = document.getElementById('global-passphrase');
      field.value = value;
      field.dispatch('change');
    },
    pickGlobalColour(value) {
      const picker = document.getElementById('global-key-intro-colour').colourParts.picker;
      picker.value = value;
      picker.dispatch('input');
    },
    shellKinds: () => shell.map((m) => m.voidglass),
    setShellHook(fn) { context.parent.__voidglassPiMessage = fn; },
    socketUrls: () => sockets.map((s) => s.url),
  };
}

const tests = {
  'M1: a healed acknowledgement settles the save and is adopted'() {
    const pi = open({ label_text: 'Healed' }); // no action_name: JSON-tab deletion
    const save = pi.change(false);
    assert.strictEqual(save.payload.action_name, undefined);
    assert.ok(save.voidglass_save_seq >= 1, 'save carries a sequence');
    assert.strictEqual(pi.status(), 'Saving…');

    const healed = { label_text: 'Healed', hold_to_confirm: false, action_name: 'v_lights' };
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'healed ack must not read Not saved');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-saved').pop();
    assert.deepStrictEqual(told.settings, healed, 'shell hears the healed settings');
    assert.strictEqual(told.seq, save.voidglass_save_id, 'shell hears the instance-bound save id');

    // Adopted: the next save carries the healed binding instead of
    // re-deleting it.
    const next = pi.change(true);
    assert.strictEqual(next.payload.action_name, 'v_lights');
  },

  'M2: a stale refusal does not cancel a newer save'() {
    const pi = open({ action_name: 'v_lights' });
    const a = pi.change(false);
    const b = pi.change(true);
    assert.notStrictEqual(a.voidglass_save_seq, b.voidglass_save_seq);

    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'stale', settings: a.payload, save_seq: a.voidglass_save_seq, save_id: a.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…', 'newer save still in flight');
    assert.ok(!pi.shellKinds().includes('pi-refused'), 'shell not told refused');

    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: b.payload, sent: b.payload, save_seq: b.voidglass_save_seq, save_id: b.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'ack B still lands after refusal A');
  },

  'M2: identical saves are told apart by sequence alone'() {
    const pi = open({ action_name: 'v_lights' });
    const a = pi.change(false);
    const b = pi.change(false); // same settings content as A
    assert.deepStrictEqual(a.payload, b.payload);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'stale', settings: a.payload, save_seq: a.voidglass_save_seq, save_id: a.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…');
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: b.payload, sent: b.payload, save_seq: b.voidglass_save_seq, save_id: b.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
  },

  'a refusal bound to the save in flight still reports Not saved'() {
    const pi = open({ action_name: 'v_lights' });
    const save = pi.change(true);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved: disk full/);
    const told = pi.shell.filter((m) => m.voidglass === 'pi-refused').pop();
    assert.strictEqual(told.seq, save.voidglass_save_id);
    assert.deepStrictEqual(told.settings, save.payload);
    // A duplicate refusal after a later save has saved changes nothing.
    const next = pi.change(false);
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: next.payload, sent: next.payload, save_seq: next.voidglass_save_seq, save_id: next.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'late duplicate', settings: next.payload, save_seq: next.voidglass_save_seq, save_id: next.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'stale refusal after ack is ignored');
  },

  'M1: the reconnect retry tracks the healed settings it resends'() {
    const pi = open({ label_text: 'Healed' });
    const save = pi.change(false);
    const healed = { label_text: 'Healed', hold_to_confirm: false, action_name: 'v_lights' };
    // The healed echo arrives but the ack is lost: the panel adopts
    // the binding, then the ack timer retries over a reconnect.
    pi.deliver({ event: 'didReceiveSettings', payload: { settings: healed } });
    pi.fireTimer(4000); // ack timeout -> queue resend, close socket
    pi.fireTimer(1000); // reconnect delay -> new socket
    pi.reopen();        // flushes the queued retry
    const retry = pi.saves()[pi.saves().length - 1];
    assert.strictEqual(retry.voidglass_save_seq, save.voidglass_save_seq, 'same save');
    assert.strictEqual(retry.voidglass_save_id, save.voidglass_save_id, 'replay keeps its id for deck dedupe');
    assert.deepStrictEqual(retry.payload, healed, 'retry resends the healed settings');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-save').pop();
    assert.deepStrictEqual(told.settings, healed, 'shell pending updated to healed');
    assert.strictEqual(told.seq, save.voidglass_save_id);
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: retry.payload, save_seq: retry.voidglass_save_seq, save_id: retry.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'retry ack matches updated tracking');
    assert.ok(!pi.shellKinds().includes('pi-refused'));
  },
  'the shell socket is same-origin, never cross-host 127.0.0.1'() {
    // tester, 25 Dec 2026: shell opened as localhost, panel socketed to
    // 127.0.0.1 — cookie not sent, Origin != Host, upgrade refused,
    // panel stuck Disconnected and every save unconfirmed. The
    // matrix used 127.0.0.1 for both and never saw it.
    const pi = open({ action_name: 'v_lights' });
    assert.deepStrictEqual(pi.socketUrls(), ['ws://localhost:8642/']);
    const save = pi.change(true);
    assert.ok(save.voidglass_save_id && save.voidglass_save_id.endsWith(':' + save.voidglass_save_seq));
    const next = pi.change(false);
    assert.notStrictEqual(next.voidglass_save_id, save.voidglass_save_id);
  },

  'M1: a late ack after the final timeout reconciles truthfully'() {
    const pi = open({ action_name: 'v_lights' });
    const save = pi.change(true);
    pi.fireTimer(4000); // ack timeout -> reconnect + resend once
    pi.fireTimer(1000); // reconnect delay -> new socket
    pi.reopen();        // retry goes out, same save id
    pi.fireTimer(4000); // still unconfirmed -> outcome unknown, not refused (M5)
    assert.match(pi.status(), /^Save outcome unknown/);
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-refused').pop().outcome, 'unknown');
    assert.ok(pi.shellKinds().includes('pi-refused'));
    // The retry had in fact landed; its ack arrives late. The footer
    // and the shell must be told the truth, bound to that save.
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'late bound ack reconciles');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-saved').pop();
    assert.ok(told, 'shell told the save landed late');
    assert.strictEqual(told.seq, save.voidglass_save_id);
  },

  'M1: a queued save dropped at the final timeout never lands late'() {
    const pi = open({ action_name: 'v_lights' });
    pi.dropSocket(); // socket down: the change queues in the panel
    pi.change(true);
    assert.strictEqual(pi.saves().length, 0, 'queued, not sent');
    pi.fireTimer(4000); // retry: still queued behind the reconnect
    pi.fireTimer(1000); // new socket created, not yet open
    pi.fireTimer(4000); // final timeout -> outcome unknown
    assert.match(pi.status(), /^Save outcome unknown/);
    pi.reopen(); // reconnect flush must not resurrect the dead save
    assert.strictEqual(pi.saves().length, 0,
      'save told Not saved must not land afterwards from the queue');
  },

  'orphan: a debounced label flushes on shell request, dirty told first'() {
    const pi = open({ action_name: 'v_lights' });
    pi.typeLabel('Typed');
    assert.ok(pi.shellKinds().includes('pi-dirty'),
      'shell knows a debounced change is pending before Done/selection');
    assert.strictEqual(pi.saves().length, 0, 'still debounced');
    pi.flushFromShell(); // Done/selection: save now, do not die with the panel
    assert.strictEqual(pi.saves().length, 1, 'flushed immediately');
    assert.strictEqual(pi.saves()[0].payload.label_text, 'Typed');
    const kinds = pi.shellKinds();
    assert.ok(kinds.indexOf('pi-save') < kinds.lastIndexOf('pi-flushed'),
      'pi-save precedes pi-flushed so the shell tracks the save');
    // A debounce that fires on its own also drains pi-dirty.
    const pi2 = open({ action_name: 'v_lights' });
    pi2.typeLabel('Later');
    pi2.fireTimer(250);
    assert.strictEqual(pi2.saves().length, 1);
    assert.ok(pi2.shellKinds().includes('pi-flushed'),
      'drained debounce clears the shell dirty flag');
  },

  // --- fix round 3: global saves tracked like setSettings ----------

  'global: a queued key_intro change is told to the shell, then persists on reconnect'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.dropSocket(); // panel socket down: the change queues in the panel
    pi.changeGlobal('scan');
    assert.strictEqual(pi.globalSaves().length, 0, 'queued, not sent');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.ok(told, 'shell told about the queued global before Done can destroy it');
    assert.strictEqual(told.settings.key_intro, 'scan');
    assert.ok(told.seq, 'global save carries its instance-bound id');
    pi.fireTimer(1000); // reconnect delay -> new socket
    pi.reopen();
    // Audit H2: a queued global save is held until fresh globals
    // arrive on the new socket and it can be rebased onto them;
    // flushing the stale snapshot first could flip Demo or
    // resurrect a passphrase changed while disconnected.
    assert.strictEqual(pi.globalSaves().length, 0,
      'queued global held until fresh globals arrive');
    pi.deliverGlobals({ key_intro: 'power' });
    assert.strictEqual(pi.globalSaves().length, 1, 'queued global sent after refresh');
    const save = pi.globalSaves()[0];
    assert.strictEqual(save.payload.key_intro, 'scan', 'the queued value persists');
    assert.strictEqual(save.voidglass_save_id, told.seq, 'wire id binds the ack to this save');
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: save.payload, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
    const acked = pi.shell.filter((m) => m.voidglass === 'pi-global-saved').pop();
    assert.ok(acked && acked.seq === told.seq, 'shell told the global confirmed');
  },

  'global: a debounced colour save is tracked until its ack'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.pickGlobalColour('#ff0000');
    assert.ok(pi.shellKinds().includes('pi-dirty'), 'shell knows the debounce is pending');
    assert.strictEqual(pi.globalSaves().length, 0, 'still debounced');
    pi.fireTimer(150);
    assert.strictEqual(pi.globalSaves().length, 1, 'debounce fired the global save');
    assert.strictEqual(pi.globalSaves()[0].payload.key_intro_color, '#ff0000');
    const kinds = pi.shellKinds();
    assert.ok(kinds.indexOf('pi-global-save') >= 0 &&
      kinds.indexOf('pi-global-save') < kinds.lastIndexOf('pi-flushed'),
      'pi-global-save precedes pi-flushed so the shell keeps waiting for the ack');
    const save = pi.globalSaves()[0];
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: save.payload, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.ok(pi.shellKinds().includes('pi-global-saved'), 'shell told the colour confirmed');
    assert.strictEqual(pi.status(), 'Saved ✓');
  },

  'global: an unconfirmed global retries once, then refuses out loud'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.changeGlobal('scan');
    assert.strictEqual(pi.globalSaves().length, 1);
    pi.fireTimer(4000); // ack timeout -> reconnect + resend once
    pi.fireTimer(1000);
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 1,
      'retry held until fresh globals arrive');
    pi.deliverGlobals({ key_intro: 'power' });
    assert.strictEqual(pi.globalSaves().length, 2, 'resent once over the reconnect');
    assert.strictEqual(pi.globalSaves()[1].voidglass_save_id,
      pi.globalSaves()[0].voidglass_save_id, 'same save id on the retry');
    pi.fireTimer(4000); // still unconfirmed -> outcome unknown, shell told
    assert.match(pi.status(), /^Save outcome unknown/);
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop().outcome, 'unknown');
    assert.ok(pi.shellKinds().includes('pi-global-refused'));
    assert.strictEqual(
      pi.document.getElementById('global-key-intro').value, 'power',
      'reverted while Not saved stands');
    // The retry had in fact landed: a late bound ack reconciles.
    const save = pi.globalSaves()[1];
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: save.payload, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'late bound ack reconciles truthfully');
    assert.ok(pi.shellKinds().includes('pi-global-saved'));
    assert.strictEqual(
      pi.document.getElementById('global-key-intro').value, 'scan',
      'late ack re-adopted the landed globals in the panel');
  },

  'global: a queued global dropped at the final timeout never lands late'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.dropSocket();
    pi.changeGlobal('scan');
    assert.strictEqual(pi.globalSaves().length, 0, 'queued, not sent');
    pi.fireTimer(4000); // retry: still queued behind the reconnect
    pi.fireTimer(1000); // new socket, not yet open
    pi.fireTimer(4000); // final timeout -> outcome unknown
    assert.match(pi.status(), /^Save outcome unknown/);
    assert.ok(pi.shellKinds().includes('pi-global-refused'));
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 0,
      'global told Not saved must not land afterwards from the queue');
  },

  'global: a timed-out global reverts, and a late bound ack re-adopts it'() {
    // Told Not saved at the final timeout, the panel must stop
    // showing the change: otherwise the next unrelated save
    // persists it under a Saved ✓ (the refused-save resurrection).
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.changeGlobal('scan');
    pi.fireTimer(4000); // retry
    pi.fireTimer(1000);
    pi.reopen();
    pi.deliverGlobals({ key_intro: 'power' }); // refresh, then resend
    pi.fireTimer(4000); // final timeout -> outcome unknown
    assert.match(pi.status(), /^Save outcome unknown/);
    assert.strictEqual(
      pi.document.getElementById('global-key-intro').value, 'power',
      'panel reverted to the last confirmed globals');
    // An unrelated colour save carries the confirmed intro, not scan.
    pi.pickGlobalColour('#ff0000');
    pi.fireTimer(150);
    const unrelated = pi.globalSaves().pop();
    assert.strictEqual(unrelated.payload.key_intro, 'power',
      'timed-out change did not ride the unrelated save');
    assert.strictEqual(unrelated.payload.key_intro_color, '#ff0000');
  },

  'global: a stale global refusal does not cancel a newer global'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.changeGlobal('scan');
    pi.changeGlobal('wipe');
    const [a, b] = pi.globalSaves();
    pi.deliver({
      event: 'voidglassGlobalsRefused',
      payload: { why: 'stale', settings: a.payload, save_seq: a.voidglass_save_seq, save_id: a.voidglass_save_id },
    });
    assert.ok(!pi.shellKinds().includes('pi-global-refused'), 'shell not told refused');
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: b.payload, sent: b.payload, save_seq: b.voidglass_save_seq, save_id: b.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'ack B still lands after refusal A');
  },

  'global: the shell snapshot never carries the passphrase'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase: 'secret-value' });
    pi.changeGlobal('scan');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.ok(told, 'shell told');
    assert.ok(!('passphrase' in told.settings), 'passphrase redacted from the shell notice');
    assert.ok(!JSON.stringify(pi.shell).includes('secret-value'));
  },

  // Fix round 4 (spot audit Medium): the shell snapshot of a queued
  // passphrase change is passphrase-blind, so the deck's echo of the
  // old globals content-matched it, the header claimed Saved, and
  // Done destroyed the queue. The panel must tell the shell a
  // value-free passphrase_changed flag, and only the seq-bound ack
  // may settle the change (footer or shell).
  'global: a queued passphrase change flags the shell, value-free, until its ack'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.dropSocket(); // queued in the panel, not yet on the deck
    pi.changePassphrase('new-secret-words');
    assert.strictEqual(pi.globalSaves().length, 0, 'queued, not sent');
    assert.match(pi.status(), /Connecting|Saving/, 'footer does not claim Saved');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.ok(told, 'shell told about the queued passphrase change');
    assert.strictEqual(told.passphrase_changed, true,
      'shell hears the value-free flag');
    assert.ok(!('passphrase' in told.settings), 'no passphrase key to the shell');
    assert.ok(!JSON.stringify(pi.shell).includes('new-secret-words'),
      'the value never rides to the shell');
    // The deck echoing the globals it already holds settles nothing.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    assert.match(pi.status(), /Connecting|Saving/, 'blind echo does not settle');
    assert.ok(!pi.shellKinds().includes('pi-global-saved'));
    // Reconnect holds the queued change until fresh globals
    // arrive, then flushes the change itself.
    pi.fireTimer(1000);
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 0,
      'queued passphrase held until fresh globals arrive');
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    assert.strictEqual(pi.globalSaves().length, 1, 'queued change sent after refresh');
    const save = pi.globalSaves()[0];
    assert.strictEqual(save.payload.passphrase, 'new-secret-words',
      'the queued passphrase itself persists');
    assert.strictEqual(save.voidglass_save_id, told.seq);
    // A content-only ack (no seq) is passphrase-blind: no settlement.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: { key_intro: 'power', passphrase_set: true } },
    });
    assert.match(pi.status(), /[Ss]aving/, 'unbound ack does not settle');
    assert.ok(!pi.shellKinds().includes('pi-global-saved'));
    // The seq-bound ack settles, flag value-free.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', passphrase_set: true },
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
      },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
    const acked = pi.shell.filter((m) => m.voidglass === 'pi-global-saved').pop();
    assert.ok(acked && acked.seq === told.seq, 'shell told, bound to the save');
    assert.strictEqual(acked.passphrase_changed, true);
    assert.ok(!JSON.stringify(pi.shell).includes('new-secret-words'));
  },

  'global: a later global save cannot coalesce away a queued passphrase'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.dropSocket();
    pi.changePassphrase('queued-secret');
    pi.changeGlobal('scan'); // coalesces the queued global save
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.strictEqual(told.passphrase_changed, true,
      'the coalesced save still names the passphrase change');
    assert.ok(!JSON.stringify(pi.shell).includes('queued-secret'));
    pi.fireTimer(1000);
    pi.reopen();
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    assert.strictEqual(pi.globalSaves().length, 1);
    assert.strictEqual(pi.globalSaves()[0].payload.key_intro, 'scan');
    assert.strictEqual(pi.globalSaves()[0].payload.passphrase, 'queued-secret',
      'queued passphrase rides the coalesced save, not destroyed by it');
  },

  'global: the ack-timeout retry resends the passphrase change itself'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.changePassphrase('retry-secret');
    assert.strictEqual(pi.globalSaves().length, 1);
    assert.strictEqual(pi.globalSaves()[0].payload.passphrase, 'retry-secret');
    pi.fireTimer(4000); // ack timeout -> reconnect + resend once
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.strictEqual(told.passphrase_changed, true, 'retry keeps the flag');
    assert.ok(!JSON.stringify(pi.shell).includes('retry-secret'));
    pi.fireTimer(1000);
    pi.reopen();
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    assert.strictEqual(pi.globalSaves().length, 2, 'resent once');
    assert.strictEqual(pi.globalSaves()[1].payload.passphrase, 'retry-secret',
      'retry carries the change, not a passphrase-blind snapshot');
    assert.strictEqual(pi.globalSaves()[1].voidglass_save_id,
      pi.globalSaves()[0].voidglass_save_id, 'same save id on the retry');
  },

  'global: a blind late ack never reconciles a failed passphrase change'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.changePassphrase('late-secret');
    const save = pi.globalSaves()[0];
    pi.fireTimer(4000); // retry
    pi.fireTimer(1000);
    pi.reopen();
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.fireTimer(4000); // final timeout -> outcome unknown, shell told
    assert.match(pi.status(), /^Save outcome unknown/);
    const refused = pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop();
    assert.strictEqual(refused.passphrase_changed, true);
    assert.ok(!JSON.stringify(pi.shell).includes('late-secret'));
    // Content-only late ack: passphrase-blind, must not flip footer/shell.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: { key_intro: 'power', passphrase_set: true } },
    });
    assert.match(pi.status(), /^Save outcome unknown/, 'blind ack does not reconcile');
    assert.ok(!pi.shellKinds().includes('pi-global-saved'));
    // Seq-bound late ack reconciles truthfully.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', passphrase_set: true },
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
      },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
    const acked = pi.shell.filter((m) => m.voidglass === 'pi-global-saved').pop();
    assert.strictEqual(acked.passphrase_changed, true);
    assert.ok(!JSON.stringify(pi.shell).includes('late-secret'));
  },

  'global: a non-passphrase save flags passphrase_changed false'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true });
    pi.changeGlobal('scan');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.strictEqual(told.passphrase_changed, false);
  },

  'shell notices are synchronous when the shell offers its hook'() {
    // Low (25 Dec 2026 audit): change + Done in one task exited
    // before the queued postMessage landed. With the same-origin
    // hook present the shell hears pi-save during the change
    // handler itself, and postMessage is not also sent.
    const pi = open({ action_name: 'v_lights' });
    const heard = [];
    pi.setShellHook((message) => heard.push(message.voidglass));
    pi.change(true);
    assert.deepStrictEqual(heard, ['pi-save'],
      'the shell heard the save synchronously');
    assert.ok(!pi.shellKinds().includes('pi-save'),
      'no duplicate postMessage behind it');
    // A hook that throws falls back to postMessage, never silence.
    pi.setShellHook(() => { throw new Error('hook broke'); });
    pi.change(false);
    assert.ok(pi.shellKinds().includes('pi-save'),
      'postMessage fallback after a broken hook');
  },

  'H5: external A-B-C — confirmed adopts, pending and dirty survive, refusal reverts pending only'() {
    const pi = open({ action_name: 'v_lights', hold_to_confirm: false, label_text: 'A' });
    const pending = pi.change(true); // hold: pending B
    pi.typeLabel('C-dirty'); // label: dirty, unsent
    // External: confirmed action changes, pending/dirty fields carry
    // external values that must not revert the local edits.
    pi.deliverSettings({
      action_name: 'v_toggle_quantum_mode', hold_to_confirm: false, label_text: 'external',
    });
    assert.strictEqual(pi.actionPicker().value, 'v_toggle_quantum_mode',
      'confirmed field adopts the external value');
    assert.strictEqual(pi.hold().checked, true, 'pending field survives external');
    assert.strictEqual(pi.label().value, 'C-dirty', 'dirty field survives external');
    // The pending save is refused: its field reverts to the external
    // confirmed truth, confirmed/dirty fields are untouched.
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: pending.payload, save_seq: pending.voidglass_save_seq, save_id: pending.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved: disk full/);
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-refused').pop().outcome, 'refused');
    assert.strictEqual(pi.hold().checked, false, 'refused pending field reverted');
    assert.strictEqual(pi.actionPicker().value, 'v_toggle_quantum_mode',
      'confirmed external field kept through the refusal');
    assert.strictEqual(pi.label().value, 'C-dirty', 'dirty field kept through the refusal');
    // Flushing the dirty edit saves it over the confirmed truth;
    // the refused hold value does not ride along.
    pi.flushFromShell();
    const flushed = pi.saves()[pi.saves().length - 1];
    assert.strictEqual(flushed.payload.label_text, 'C-dirty');
    assert.strictEqual(flushed.payload.hold_to_confirm, false,
      'refused value does not resurrect on the next save');
    assert.strictEqual(flushed.payload.action_name, 'v_toggle_quantum_mode');
  },

  'H5: a refused save reverts and cannot ride an unrelated save'() {
    const pi = open({ action_name: 'v_lights', hold_to_confirm: false, label_text: 'keep' });
    const save = pi.change(true);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.hold().checked, false, 'panel shows confirmed, not refused');
    pi.typeLabel('other');
    pi.flushFromShell();
    const next = pi.saves()[pi.saves().length - 1];
    assert.strictEqual(next.payload.hold_to_confirm, false);
    assert.strictEqual(next.payload.label_text, 'other');
  },

  'M5: explicit refusal is final — a late ack does not reconcile it'() {
    const pi = open({ action_name: 'v_lights', hold_to_confirm: false });
    const save = pi.change(true);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved/);
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved/, 'refused stays refused');
    assert.ok(!pi.shellKinds().includes('pi-saved'));
    assert.strictEqual(pi.hold().checked, false, 'reverted value stands');
  },

  'M5: global explicit refusal is final and reverts, unknown reconciles'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power' });
    pi.changeGlobal('scan');
    const save = pi.globalSaves()[0];
    pi.deliver({
      event: 'voidglassGlobalsRefused',
      payload: {
        why: 'disk full', settings: save.payload,
        current: { key_intro: 'power' }, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
      },
    });
    assert.match(pi.status(), /^Not saved: disk full/);
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop().outcome, 'refused');
    assert.strictEqual(pi.document.getElementById('global-key-intro').value, 'power');
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: save.payload, save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved/, 'late ack cannot un-refuse');
    assert.ok(!pi.shellKinds().includes('pi-global-saved'));
  },


  // Audit H2: a queued global snapshot flushing on reconnect
  // before fresh globals arrive could silently flip Demo off or
  // resurrect a passphrase changed while the panel was away.
  'H2: queued incidental save across a demo change carries no demo'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', demo_mode: 'data',
      voidglass_globals_generation: 5 });
    pi.dropSocket();
    pi.changeGlobal('scan'); // incidental: demo untouched
    const told = pi.shell.filter((m) => m.voidglass === 'pi-global-save').pop();
    assert.ok(!('demo_mode' in told.settings),
      'incidental snapshot names no demo_mode');
    pi.fireTimer(1000);
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 0,
      'held until fresh globals arrive');
    // Demo was turned off elsewhere meanwhile, generation moved.
    pi.deliverGlobals({ key_intro: 'power', demo_mode: 'off',
      voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 1, 'flushed after refresh');
    const save = pi.globalSaves()[0];
    assert.strictEqual(save.payload.key_intro, 'scan', 'queued change rebased');
    assert.ok(!('demo_mode' in save.payload),
      'stale demo_mode stripped, deck merge-preserves its truth');
    assert.ok(!('passphrase' in save.payload), 'no incidental passphrase');
    assert.strictEqual(save.voidglass_globals_generation, 6,
      'save names the fresh generation it was rebased onto');
  },

  'H2: queued passphrase across an external clear is refused, not resurrected'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.dropSocket();
    pi.changePassphrase('queued-secret');
    pi.fireTimer(1000);
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 0, 'held for fresh globals');
    // The passphrase was cleared elsewhere while disconnected.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: false,
      voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 0,
      'stale passphrase never flushed over the external clear');
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
    const refused = pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop();
    assert.ok(refused && refused.outcome === 'refused',
      'shell told the truth, bound to the save');
    assert.ok(!JSON.stringify(pi.shell).includes('queued-secret'));
    // And it does not ride the next unrelated save either.
    pi.changeGlobal('scan');
    const next = pi.globalSaves().pop();
    assert.ok(next && !('passphrase' in next.payload),
      'refused passphrase does not resurrect on an unrelated save');
  },

  // Re-audit M1: passphrase_set is true on both sides of a
  // set->set rotation, so the boolean conflict check alone let a
  // queued older passphrase flush over the external rotation,
  // stamped with the fresh generation so the deck's stale strip
  // never fired. The save is bound to the globals generation it
  // was built against; a moved generation refuses it.
  'M1: queued passphrase across a set->set rotation is refused, not flushed'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.dropSocket();
    pi.changePassphrase('queued-older-secret');
    pi.fireTimer(1000);
    pi.reopen();
    assert.strictEqual(pi.globalSaves().length, 0, 'held for fresh globals');
    // Rotated elsewhere while disconnected: still set, generation moved.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 0,
      'queued older passphrase never overwrites the rotation');
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
    const refused = pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop();
    assert.ok(refused && refused.outcome === 'refused'
      && refused.passphrase_changed === true,
      'shell told the truth, bound and value-free');
    assert.ok(!JSON.stringify(pi.shell).includes('queued-older-secret'));
    pi.changeGlobal('scan');
    const next = pi.globalSaves().pop();
    assert.ok(next && !('passphrase' in next.payload),
      'refused passphrase does not ride an unrelated save');
    assert.strictEqual(next.voidglass_globals_generation, 6);

    // Positive control: generation unmoved, the queued change
    // flushes with its base stamp.
    const pi2 = open({ action_name: 'v_lights' });
    pi2.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi2.dropSocket();
    pi2.changePassphrase('queued-current-secret');
    pi2.fireTimer(1000);
    pi2.reopen();
    pi2.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    assert.strictEqual(pi2.globalSaves().length, 1,
      'unmoved generation flushes the queued passphrase');
    assert.strictEqual(pi2.globalSaves()[0].payload.passphrase,
      'queued-current-secret');
    assert.strictEqual(pi2.globalSaves()[0].voidglass_globals_generation, 5);
  },

  'M1: queued clear across a set->set rotation is refused, not flushed'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.dropSocket();
    pi.document.getElementById('global-passphrase-clear').dispatch('click');
    pi.fireTimer(1000);
    pi.reopen();
    // Rotated elsewhere: still set, so the boolean check saw no
    // flip and the queued clear would have removed the rotation.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 0,
      'queued clear never removes the rotated passphrase');
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
    const refused = pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop();
    assert.ok(refused && refused.outcome === 'refused'
      && refused.passphrase_changed === true);
    pi.changeGlobal('scan');
    const next = pi.globalSaves().pop();
    assert.ok(next && !('passphrase' in next.payload),
      'refused clear does not ride an unrelated save');
  },

  'M1: queued passphrase across an external demo change is refused'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', demo_mode: 'off',
      passphrase_set: true, voidglass_globals_generation: 5 });
    pi.dropSocket();
    pi.changePassphrase('queued-demo-secret');
    pi.fireTimer(1000);
    pi.reopen();
    // Demo turned on elsewhere; passphrase_set unchanged, but the
    // generation moved, so the queued change cannot prove the
    // passphrase it was built against is still the truth.
    pi.deliverGlobals({ key_intro: 'power', demo_mode: 'data',
      passphrase_set: true, voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 0,
      'generation move refuses the queued passphrase');
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
    assert.ok(!JSON.stringify(pi.shell).includes('queued-demo-secret'));
  },

  'M01: ack-timeout retry after a set->set rotation is unknown, never resends'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.changePassphrase('retry-older-secret');
    assert.strictEqual(pi.globalSaves().length, 1);
    assert.strictEqual(pi.globalSaves()[0].voidglass_globals_generation, 5);
    // The rotation arrives while the save is unacknowledged; the
    // retry must not resend the older change under the fresh stamp.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 6 });
    pi.fireTimer(4000); // ack timeout -> exact-replay check, not a resend
    assert.strictEqual(pi.globalSaves().length, 1,
      'retry never resends over the rotation');
    pi.fireTimer(4000); // still unconfirmed -> unknown
    assert.match(pi.status(), /^Save outcome unknown/,
      'M01: a sent write whose receipt was lost is unknown, not refused');
    const refused = pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop();
    assert.ok(refused && refused.outcome === 'unknown'
      && refused.passphrase_changed === true);
    assert.ok(!JSON.stringify(pi.shell).includes('retry-older-secret'));
    pi.changeGlobal('scan');
    assert.strictEqual(pi.globalSaves().length, 1,
      'unknown retry does not ride an unrelated save');
  },

  'M2: incidental save after sent passphrase reconciles by base stamp'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.changePassphrase('carried-older-secret');
    assert.strictEqual(pi.globalSaves().length, 1);
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 6 });
    // The generation move may be the sent write's own landing
    // or an external rotation; the panel cannot tell, so the
    // incidental save goes out stamped with the base generation
    // for the deck to distinguish by fingerprint — never
    // coalesced onto the fresh stamp, which would overwrite a
    // rotation, and never refused whole as a false unknown.
    pi.changeGlobal('scan');
    assert.strictEqual(pi.globalSaves().length, 2,
      'M2: incidental save sent for reconciliation');
    const incidental = pi.globalSaves()[1];
    assert.strictEqual(incidental.voidglass_globals_generation, 5,
      'M2: base stamp, not fresh');
    assert.strictEqual(incidental.payload.passphrase, 'carried-older-secret');
    assert.strictEqual(incidental.payload.key_intro, 'scan');
    assert.ok(!/^Save outcome unknown/.test(pi.status()),
      'M2: no false unknown, got: ' + pi.status());
    assert.ok(!JSON.stringify(pi.shell).includes('carried-older-secret'));
    // Deck distinguishes external rotation: stripped ack ->
    // Not saved for the passphrase, incidental field stands,
    // shell hears the bound refusal, next save is clean.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'scan', passphrase_set: true,
          voidglass_globals_generation: 7 },
        save_seq: incidental.voidglass_save_seq, save_id: incidental.voidglass_save_id,
        voidglass_stripped: true,
      },
    });
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/);
    const kinds = pi.shellKinds();
    assert.deepStrictEqual(kinds.slice(-2),
      ['pi-global-save', 'pi-global-refused'],
      'shell hears the save, then its bound refusal');
    pi.changeGlobal('wipe');
    const next = pi.globalSaves().pop();
    assert.ok(next && next.payload.key_intro === 'wipe'
      && !('passphrase' in next.payload),
      'the next save is clean and carries no stale passphrase');
  },

  'H2: a deck-stripped stale save reports Not saved and adopts truth'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', demo_mode: 'off',
      passphrase_set: false, voidglass_globals_generation: 5 });
    pi.changePassphrase('racing-secret');
    const save = pi.globalSaves()[0];
    assert.strictEqual(save.voidglass_globals_generation, 5,
      'save names its base generation');
    // The deck had moved on: it stripped the passphrase, applied
    // the rest, and acks with the truth plus the strip flag.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', demo_mode: 'data',
          passphrase_set: true, voidglass_globals_generation: 7 },
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
        voidglass_stripped: true,
      },
    });
    assert.match(pi.status(), /^Not saved: Demo or the passphrase changed elsewhere/,
      'stripped change never claims Saved');
    assert.ok(pi.shellKinds().includes('pi-global-refused'));
    assert.ok(!pi.shellKinds().includes('pi-global-saved'));
    // Next save carries neither the stripped passphrase nor a
    // stale demo: it names the adopted generation.
    pi.changeGlobal('scan');
    const next = pi.globalSaves().pop();
    assert.ok(!('passphrase' in next.payload));
    assert.ok(!('demo_mode' in next.payload),
      'adopted demo is incidental now, stripped from the snapshot');
    assert.strictEqual(next.voidglass_globals_generation, 7);
  },

  // Round 3 H3: the stripped-field outcome check used to require
  // a currently pending save, so the identical stripped ack
  // arriving after the final timeout flipped unknown to Saved —
  // certifying a passphrase an external rotation had replaced.
  // Pending and timed-out writes resolve through the one
  // identity + field-outcome check.
  'H3: a late stripped passphrase ack resolves Not saved, never Saved'() {
    const pi = open({ action_name: 'v_lights' });
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi.changePassphrase('replacement-secret');
    const save = pi.globalSaves()[0];
    pi.fireTimer(4000); // ack timeout -> exact-replay reconciliation queued
    pi.fireTimer(1000); // reconnect
    pi.reopen();
    // Fresh generation 6, same presence bit: an external rotation
    // (or the own write) moved the globals; the replay goes out.
    pi.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 6 });
    assert.strictEqual(pi.globalSaves().length, 2, 'exact replay sent');
    assert.strictEqual(pi.globalSaves()[1].voidglass_save_id,
      save.voidglass_save_id, 'same save identity on the replay');
    pi.fireTimer(4000); // held past the second deadline -> unknown
    assert.match(pi.status(), /^Save outcome unknown/);
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-global-refused').pop().outcome,
      'unknown');
    // The coordinator's successful envelope, stripped: the
    // conflicting secret was excluded. Late, it must resolve
    // exactly as it would have on time — Not saved.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', passphrase_set: true,
          voidglass_globals_generation: 6 },
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
        voidglass_stripped: true,
      },
    });
    assert.match(pi.status(),
      /^Not saved: Demo or the passphrase changed elsewhere/,
      'late stripped ack must not certify the rejected passphrase');
    assert.ok(!pi.shellKinds().includes('pi-global-saved'),
      'shell never told Saved for the stripped change');
    const refused = pi.shell.filter(
      (m) => m.voidglass === 'pi-global-refused').pop();
    assert.strictEqual(refused.outcome, 'refused',
      'unknown resolves to a definite refusal');
    assert.strictEqual(refused.seq, save.voidglass_save_id);
    assert.strictEqual(refused.passphrase_changed, true);
    assert.ok(!JSON.stringify(pi.shell).includes('replacement-secret'));
    // The refused passphrase does not ride the next save, and a
    // duplicate stripped ack changes nothing.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', passphrase_set: true,
          voidglass_globals_generation: 6 },
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id,
        voidglass_stripped: true,
      },
    });
    assert.match(pi.status(), /^Not saved/);
    pi.changeGlobal('scan');
    assert.ok(!('passphrase' in pi.globalSaves().pop().payload),
      'stripped passphrase never resurrects');
  },

  'H3: wrong save id or missing sequence never certifies a save'() {
    // Healed settings outcome, pending: identity or nothing.
    const pi = open({ label_text: 'Healed' });
    const save = pi.change(false);
    const healed = { label_text: 'Healed', hold_to_confirm: false, action_name: 'v_lights' };
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: save.payload,
        save_seq: save.voidglass_save_seq, save_id: 'other-instance:' + save.voidglass_save_seq },
    });
    assert.strictEqual(pi.status(), 'Saving…',
      'wrong save id with matching sequence settles nothing');
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: save.payload },
    });
    assert.strictEqual(pi.status(), 'Saving…',
      'missing sequence/id certifies nothing, healed content or not');
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: save.payload,
        save_seq: save.voidglass_save_seq + 1, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…', 'wrong sequence settles nothing');
    assert.ok(!pi.shellKinds().includes('pi-saved'));
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: healed, sent: save.payload,
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓', 'exact identity settles');

    // Negative outcome, pending: same strictness.
    const pi2 = open({ action_name: 'v_lights' });
    const save2 = pi2.change(true);
    pi2.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save2.payload,
        save_seq: save2.voidglass_save_seq, save_id: 'other:' + save2.voidglass_save_seq },
    });
    assert.strictEqual(pi2.status(), 'Saving…', 'wrong-id refusal settles nothing');
    pi2.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save2.payload },
    });
    assert.strictEqual(pi2.status(), 'Saving…', 'unsequenced refusal settles nothing');
    assert.ok(!pi2.shellKinds().includes('pi-refused'));
    pi2.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save2.payload,
        save_seq: save2.voidglass_save_seq, save_id: save2.voidglass_save_id },
    });
    assert.match(pi2.status(), /^Not saved: disk full/);

    // Passphrase globals, pending and stripped: wrong id and
    // missing sequence both leave it saving; exact identity
    // resolves the stripped field outcome to Not saved.
    const pi3 = open({ action_name: 'v_lights' });
    pi3.deliverGlobals({ key_intro: 'power', passphrase_set: true,
      voidglass_globals_generation: 5 });
    pi3.changePassphrase('identity-secret');
    const save3 = pi3.globalSaves()[0];
    const strippedAck = (identity) => pi3.deliver({
      event: 'voidglassGlobalsSaved',
      payload: {
        settings: { key_intro: 'power', passphrase_set: true,
          voidglass_globals_generation: 6 },
        voidglass_stripped: true, ...identity,
      },
    });
    strippedAck({ save_seq: save3.voidglass_save_seq, save_id: 'other:1' });
    assert.strictEqual(pi3.status(), 'Saving…', 'wrong-id stripped ack settles nothing');
    strippedAck({});
    assert.strictEqual(pi3.status(), 'Saving…', 'missing sequence settles nothing');
    assert.ok(!pi3.shellKinds().includes('pi-global-saved'));
    assert.ok(!pi3.shellKinds().includes('pi-global-refused'));
    strippedAck({ save_seq: save3.voidglass_save_seq, save_id: save3.voidglass_save_id });
    assert.match(pi3.status(), /^Not saved: Demo or the passphrase/);
    assert.ok(!JSON.stringify(pi3.shell).includes('identity-secret'));
  },

  // Round 3 M1 (PI side): a second writer landing identical
  // content must not erase a definite refusal. The panel adopts
  // the content as truth, holds Not saved, and re-asserts the
  // bound refusal so the shell header can hold it too.
  'M1: second writer identical settings cannot erase a definite refusal'() {
    const pi = open({ action_name: 'v_lights', hold_to_confirm: false });
    const save = pi.change(true);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload,
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved: disk full/);
    assert.strictEqual(pi.hold().checked, false, 'refused value reverted');
    const refusalsBefore = pi.shell.filter(
      (m) => m.voidglass === 'pi-refused').length;
    // Another writer lands exactly the refused settings.
    pi.deliverSettings(save.payload);
    assert.strictEqual(pi.hold().checked, true,
      'second writer content is the truth on screen');
    assert.match(pi.status(), /^Not saved: disk full/,
      'identical landing does not un-refuse this save');
    const reasserted = pi.shell.filter(
      (m) => m.voidglass === 'pi-refused').pop();
    assert.strictEqual(pi.shell.filter(
      (m) => m.voidglass === 'pi-refused').length, refusalsBefore + 1,
      'bound refusal re-asserted for the shell header');
    assert.strictEqual(reasserted.seq, save.voidglass_save_id);
    assert.strictEqual(reasserted.outcome, 'refused');
    assert.strictEqual(reasserted.context, 'PI-UUID');
    assert.strictEqual(reasserted.save_kind, 'settings');
    assert.ok(!pi.shellKinds().includes('pi-saved'));
    // And a late ack for the refused save still settles nothing.
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload,
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved/, 'refusal stays final');

    // Globals twin.
    const pi2 = open({ action_name: 'v_lights' });
    pi2.deliverGlobals({ key_intro: 'power' });
    pi2.changeGlobal('scan');
    const gsave = pi2.globalSaves()[0];
    pi2.deliver({
      event: 'voidglassGlobalsRefused',
      payload: { why: 'disk full', settings: gsave.payload,
        current: { key_intro: 'power' },
        save_seq: gsave.voidglass_save_seq, save_id: gsave.voidglass_save_id },
    });
    assert.match(pi2.status(), /^Not saved: disk full/);
    pi2.deliverGlobals({ key_intro: 'scan' }); // second writer, identical
    assert.strictEqual(
      pi2.document.getElementById('global-key-intro').value, 'scan',
      'second writer globals adopted as truth');
    assert.match(pi2.status(), /^Not saved: disk full/,
      'identical globals do not un-refuse the save');
    const greasserted = pi2.shell.filter(
      (m) => m.voidglass === 'pi-global-refused').pop();
    assert.strictEqual(greasserted.seq, gsave.voidglass_save_id);
    assert.strictEqual(greasserted.outcome, 'refused');
    assert.strictEqual(greasserted.context, 'PI-UUID');
    assert.strictEqual(greasserted.save_kind, 'globals');
    assert.ok(!pi2.shellKinds().includes('pi-global-saved'));
  },

  // Round 3 L3 (PI side): negatives and healed outcomes bind
  // kind, context/view identity and save id as strictly as
  // positives; shell notices carry kind + context + id.
  'L3: wrong kind or context settles nothing; notices name kind/context/id'() {
    const pi = open({ action_name: 'v_lights' });
    const save = pi.change(true);
    const toldSave = pi.shell.filter((m) => m.voidglass === 'pi-save').pop();
    assert.strictEqual(toldSave.context, 'PI-UUID');
    assert.strictEqual(toldSave.save_kind, 'settings');
    assert.strictEqual(toldSave.seq, save.voidglass_save_id);
    // A globals outcome carrying this save's identity: wrong kind.
    pi.deliver({
      event: 'voidglassGlobalsSaved',
      payload: { settings: save.payload,
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…', 'wrong-kind outcome settles nothing');
    // Right event, another panel's context.
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload, context: 'OTHER-UUID',
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…', 'wrong context settles nothing');
    // Right event and context, wrong declared kind.
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload,
        context: 'PI-UUID', kind: 'globals',
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saving…', 'wrong declared kind settles nothing');
    assert.ok(!pi.shellKinds().includes('pi-saved'));
    pi.deliver({
      event: 'voidglassSettingsSaved',
      payload: { settings: save.payload, sent: save.payload,
        context: 'PI-UUID', kind: 'settings',
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.strictEqual(pi.status(), 'Saved ✓');
    const told = pi.shell.filter((m) => m.voidglass === 'pi-saved').pop();
    assert.strictEqual(told.context, 'PI-UUID');
    assert.strictEqual(told.save_kind, 'settings');
    assert.strictEqual(told.seq, save.voidglass_save_id);

    // Negative twin: a settings refusal cannot settle a global
    // save, and a wrong-context global refusal settles nothing.
    const pi2 = open({ action_name: 'v_lights' });
    pi2.deliverGlobals({ key_intro: 'power' });
    pi2.changeGlobal('scan');
    const gsave = pi2.globalSaves()[0];
    pi2.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: gsave.payload,
        save_seq: gsave.voidglass_save_seq, save_id: gsave.voidglass_save_id },
    });
    assert.strictEqual(pi2.status(), 'Saving…', 'wrong-kind refusal settles nothing');
    pi2.deliver({
      event: 'voidglassGlobalsRefused',
      payload: { why: 'disk full', settings: gsave.payload, context: 'OTHER-UUID',
        current: { key_intro: 'power' },
        save_seq: gsave.voidglass_save_seq, save_id: gsave.voidglass_save_id },
    });
    assert.strictEqual(pi2.status(), 'Saving…', 'wrong-context refusal settles nothing');
    assert.ok(!pi2.shellKinds().includes('pi-global-refused'));
    pi2.deliver({
      event: 'voidglassGlobalsRefused',
      payload: { why: 'disk full', settings: gsave.payload,
        context: 'PI-UUID', kind: 'globals',
        current: { key_intro: 'power' },
        save_seq: gsave.voidglass_save_seq, save_id: gsave.voidglass_save_id },
    });
    assert.match(pi2.status(), /^Not saved: disk full/);
    const gtold = pi2.shell.filter(
      (m) => m.voidglass === 'pi-global-refused').pop();
    assert.strictEqual(gtold.context, 'PI-UUID');
    assert.strictEqual(gtold.save_kind, 'globals');
    assert.strictEqual(gtold.seq, gsave.voidglass_save_id);
  },

  // Round 3 L3: a late matching refusal resolves an
  // unknown-outcome save to a definite Not saved (it used to
  // leave unknown standing), bound by the same identity check.
  'L3: a late bound refusal resolves unknown to Not saved'() {
    const pi = open({ action_name: 'v_lights' });
    const save = pi.change(true);
    pi.fireTimer(4000);
    pi.fireTimer(1000);
    pi.reopen();
    pi.fireTimer(4000); // final timeout -> unknown
    assert.match(pi.status(), /^Save outcome unknown/);
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload,
        save_seq: save.voidglass_save_seq, save_id: 'other:1' },
    });
    assert.match(pi.status(), /^Save outcome unknown/,
      'wrong-id late refusal resolves nothing');
    pi.deliver({
      event: 'voidglassSettingsRefused',
      payload: { why: 'disk full', settings: save.payload,
        save_seq: save.voidglass_save_seq, save_id: save.voidglass_save_id },
    });
    assert.match(pi.status(), /^Not saved: disk full/,
      'late bound refusal is definite');
    assert.strictEqual(
      pi.shell.filter((m) => m.voidglass === 'pi-refused').pop().outcome,
      'refused');

    const pi2 = open({ action_name: 'v_lights' });
    pi2.deliverGlobals({ key_intro: 'power' });
    pi2.changeGlobal('scan');
    const gsave = pi2.globalSaves()[0];
    pi2.fireTimer(4000);
    pi2.fireTimer(1000);
    pi2.reopen();
    pi2.deliverGlobals({ key_intro: 'power' });
    pi2.fireTimer(4000); // final timeout -> unknown
    assert.match(pi2.status(), /^Save outcome unknown/);
    pi2.deliver({
      event: 'voidglassGlobalsRefused',
      payload: { why: 'disk full', settings: gsave.payload,
        current: { key_intro: 'power' },
        save_seq: gsave.voidglass_save_seq, save_id: gsave.voidglass_save_id },
    });
    assert.match(pi2.status(), /^Not saved: disk full/);
    assert.strictEqual(
      pi2.shell.filter((m) => m.voidglass === 'pi-global-refused').pop().outcome,
      'refused');
    assert.strictEqual(
      pi2.document.getElementById('global-key-intro').value, 'power');
  },

  'the Elgato app socket stays on loopback (file mode)'() {
    const pi = open({ action_name: 'v_lights' },
      { protocol: 'file:', origin: 'null', host: '' });
    assert.deepStrictEqual(pi.socketUrls(), ['ws://127.0.0.1:28196']);
  },
};

let failed = 0;
for (const [name, run] of Object.entries(tests)) {
  try {
    run();
    console.log('ok - ' + name);
  } catch (error) {
    failed += 1;
    console.error('FAIL - ' + name + '\n' + (error && error.stack || error));
  }
}
if (failed) process.exit(1);
console.log(Object.keys(tests).length + ' save-ack tests passed');
