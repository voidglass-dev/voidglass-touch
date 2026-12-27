// Shell save-state binding, extracted from the real ui.html.
//
// M1: a JSON-tab Apply that deleted action_name (or an inspector save
// missing its binding) is healed by the deck before persisting, so
// the slot/ack that comes back differs from the snapshot sent — that
// must still confirm "Saved", not time out into a false "Not saved".
// M2: a stale pi-refused for an earlier save must not clear a newer
// save's pending confirmation.
// Fix round (25 Dec 2026 audit, 0B/0H/4M):
// M1 Done-then-timeout erased its own "Not saved" on exit and left
//    the inspector frame/socket alive to land the save late under a
//    header that no longer warned; a late landing must reconcile
//    truthfully (bound to that save) or not flip the warning at all.
// M3 moving selection destroyed the panel holding a queued save, and
//    Done-then-select left pendingExit armed to close under the user.
// M4 a server 'refused' while Done was pending never settled the exit.
// Orphan panel: Done blanks the frame; a debounced change is flushed
//    (pi-dirty/pi-flush) before exit/selection instead of dying with it.
// Fix round 3 (25 Dec 2026 re-audit): global saves were untracked — a
// queued key_intro change was destroyed silently by Done, and a
// debounced global colour left "Saving…" (or "Saving… closing…") up
// forever. Globals now live in the same save-state machine.
// Run by the deckview Rust tests; `node deckview/tests/save_state.js` also works.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

// Normalize CRLF (Windows checkout) so extraction anchors behave the
// same as on Linux LF; see banner_telemetry.js.
const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'ui.html'), 'utf8')
  .replace(/\r\n?/g, '\n');
const start = html.indexOf('let appSettingsMode');
const end = html.indexOf("window.addEventListener('message'");
assert.ok(start >= 0 && end > start, 'save-state block not found in ui.html');
const block = html.slice(start, end);
for (const name of ['markSaving', 'confirmSaved', 'refusalSettlesPending', 'healedMatch']) {
  assert.ok(block.includes('function ' + name), name + ' missing from extracted block');
}
// The real select/closeInspector/exitEditing, so exit behaviour is
// tested as shipped, not as a stub imagines it.
const selStart = html.indexOf('function select(key');
const selEnd = html.indexOf('function inspect(key');
assert.ok(selStart >= 0 && selEnd > selStart, 'select block not found in ui.html');
const selectBlock = html.slice(selStart, selEnd);

// The real panel stamps every save notice with its context and
// save_kind (round3 M1/L3); model that unless a test overrides
// a field explicitly (null = the field is absent/wrong).
function piNotice(data) {
  const out = { ...data };
  if (!('context' in out) && /^pi-(global-)?(save|saved|refused)$/.test(out.voidglass)) {
    out.context = 'ctx-1';
  }
  if (!('save_kind' in out) && /^pi-(global-)?(save|saved|refused)$/.test(out.voidglass)) {
    out.save_kind = out.voidglass.startsWith('pi-global-') ? 'globals' : 'settings';
  }
  return out;
}

function open() {
  const state = { text: '', error: false, exits: 0, inspected: [], sent: [], flushed: [],
    banner: '', bannerCleared: 0 };
  const timers = new Map();
  let nextTimer = 1;
  const frame = {
    src: '/bundle/propertyinspector/pi.html?context=ctx-1',
    hidden: false,
    contentWindow: { postMessage: (message) => state.flushed.push(message) },
  };
  const loading = { hidden: true };
  const context = vm.createContext({
    console,
    setTimeout: (fn, ms) => { const id = nextTimer++; timers.set(id, { fn, ms }); return id; },
    clearTimeout: (id) => timers.delete(id),
    setSaveState: (text, error) => { state.text = text; state.error = Boolean(error); },
    setStatus: () => {},
    showBannerMessage: (text) => { state.banner = text; },
    // Mirrors ui.html: only a stale Saving banner is cleared.
    clearBannerMessage: () => {
      if (state.banner.startsWith('Saving')) { state.banner = ''; state.bannerCleared += 1; }
    },
    $: (id) => (id === 'pi' ? frame : id === 'pi-loading' ? loading : null),
    document: { querySelectorAll: () => [] },
    location: { origin: 'http://localhost:8642' },
    paint: () => {},
    inspect: (key) => state.inspected.push(key),
    setEditMode: (on) => { context.editMode = on; if (!on) state.exits += 1; },
    send: (message) => state.sent.push(message),
    selected: 'k:0,0',
    isAdmin: true,
    editMode: true,
    piContext: 'ctx-1',
    pendingEdit: { t: 'settings', key: 'k:0,0' },
    slots: new Map(),
  });
  vm.runInContext(block, context, { filename: 'ui.html save-state' });
  vm.runInContext(selectBlock, context, { filename: 'ui.html select/exit' });
  const call = (name) => (...args) => {
    assert.strictEqual(typeof context[name], 'function', name + ' missing from ui.html');
    return context[name](...args);
  };
  return {
    state,
    frame,
    timers,
    setSlot: (settings, key = 'k:0,0', slotContext = 'ctx-1', uuid = 'x.trigger') =>
      context.slots.set(key, { settings, context: slotContext, uuid, key }),
    markSaving: (settings, seq, binding) => context.markSaving(settings, seq, binding),
    // Default source models the bound slot (k:0,0 / ctx-1) landing;
    // H4 tests pass another key/context explicitly.
    confirmSaved: (settings, seq, source) => context.confirmSaved(settings, seq,
      source === undefined
        ? { key: 'k:0,0', context: 'ctx-1', uuid: 'x.trigger' } : source),
    refusalSettles: (data) => context.refusalSettlesPending(data),
    piMessage: (data) => context.piMessage(piNotice(data)),
    piHook: () => (data) => context.__voidglassPiMessage(piNotice(data)),
    confirmGlobalSaved: call('confirmGlobalSaved'),
    jsonApplyOrWarn: call('jsonApplyOrWarn'),
    assignOrWarn: call('assignOrWarn'),
    serverRefused: call('serverRefused'),
    editReceipt: call('editReceipt'),
    viewOrDefer: call('viewOrDefer'),
    select: (key) => context.select(key),
    exitEditing: () => context.exitEditing(),
    selected: () => context.selected,
    piContext: () => context.piContext,
    pendingEdit: () => context.pendingEdit,
    pendingExit: () => vm.runInContext('pendingExit', context),
    setPendingExit: () => vm.runInContext('pendingExit = true', context),
    fireTimers: () => { for (const [id, t] of [...timers]) { timers.delete(id); t.fn(); } },
    fireTimer(ms) {
      const entry = [...timers.entries()].find(([, t]) => t.ms === ms);
      assert.ok(entry, 'no timer of ' + ms + 'ms pending: ' +
        [...timers.values()].map((t) => t.ms).join(','));
      timers.delete(entry[0]);
      entry[1].fn();
    },
  };
}

const tests = {
  'pi-ready through the synchronous hook unhides the panel at once'() {
    const sh = open();
    sh.frame.hidden = true;
    // A stale panel's ready must not unhide the slot now loading.
    sh.piMessage({ voidglass: 'pi-ready', context: 'ctx-stale' });
    assert.strictEqual(sh.frame.hidden, true);
    sh.piMessage({ voidglass: 'pi-ready' });
    assert.strictEqual(sh.frame.hidden, true);
    sh.piMessage({ voidglass: 'pi-ready', context: 'ctx-1' });
    assert.strictEqual(sh.frame.hidden, false);
  },

  'M1: JSON-tab save healed by the deck confirms from the slot'() {
    const sh = open();
    sh.setSlot({ label_text: 'old', action_name: 'v_lights' });
    sh.markSaving({ label_text: 'Healed' }); // action_name deleted in the JSON tab
    assert.strictEqual(sh.state.text, 'Saving…');
    const healed = { label_text: 'Healed', action_name: 'v_lights' };
    sh.setSlot(healed);
    sh.confirmSaved(healed);
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'M1: blank binding healed to the default confirms'() {
    const sh = open();
    sh.markSaving({ action_name: '', label_text: 'x' });
    const healed = { action_name: 'v_lights', label_text: 'x' };
    sh.setSlot(healed);
    sh.confirmSaved(healed);
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'M1: inspector healed ack settles the save it names'() {
    const sh = open();
    sh.setSlot({ label_text: 'old', action_name: 'v_lights' });
    sh.markSaving({ label_text: 'Healed' }, 'inst:3');
    const healed = { label_text: 'Healed', action_name: 'v_lights' };
    // The ack means persisted on the deck; it settles even before the
    // slot face update lands, and even if selection/page moved on.
    sh.confirmSaved(healed, 'inst:3');
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'L1: healed/stripped settings receipt settles; different change does not'() {
    // Exact permutations of the coordinator's healing
    // (strip_legacy_keyboard + binding fill), each settling.
    const cases = [
      // press_keys stripped, keys -> none, binding healed.
      [{ label_text: 'x', press_kind: 'keys', press_keys: 'v', press_action: 'v' },
       { label_text: 'x', press_kind: 'none', action_name: 'v_lights' }],
      // Lone press_action and turn legacy residue dropped.
      [{ action_name: 'v_doors', press_action: 'v', turn_kind: 'keys',
         turn_right_keys: 'v', turn_right_action: 'v', turn_left_action: 'b' },
       { action_name: 'v_doors' }],
      // Deliberate game press trimmed, not stripped.
      [{ action_name: 'v_doors', press_kind: ' game ', press_action: ' v_lights ',
         turn_kind: 'game', turn_right_action: ' v_doors ' },
       { action_name: 'v_doors', press_kind: 'game', press_action: 'v_lights',
         turn_kind: 'game', turn_right_action: 'v_doors' }],
      // Reconnect carries no game action.
      [{ action_name: 'v_doors', press_kind: 'reconnect', press_action: 'v' },
       { action_name: 'v_doors', press_kind: 'reconnect' }],
      // Bogus kind: kind and action both dropped.
      [{ action_name: 'v_doors', press_kind: 'KEYS', press_action: 'v' },
       { action_name: 'v_doors' }],
    ];
    for (const [sent, healed] of cases) {
      const sh = open();
      sh.markSaving(sent);
      sh.setSlot(healed);
      sh.confirmSaved(healed);
      assert.strictEqual(sh.state.text, 'Saved ✓',
        'L1: healed landing settles ' + JSON.stringify(sent));
    }
    // Bound operation receipt with stripped settings settles.
    const sh = open();
    const sent = { label_text: 'x', press_kind: 'keys', press_keys: 'v' };
    sh.markSaving(sent, undefined, {
      key: 'k:0,0', opId: 'op-l1', kind: 'settings',
      view: { profile: 0, page: 'a1' },
      expectedTo: { key: 'k:0,0', settings: sent },
    });
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.editReceipt({ op_id: 'op-l1', kind: 'settings',
      view: { profile: 0, page: 'a1' },
      bindings: { to: { key: 'k:0,0', uuid: 'x.trigger',
        settings: { label_text: 'x', press_kind: 'none',
          action_name: 'v_lights' } } } });
    assert.strictEqual(sh.state.text, 'Saved ✓',
      'L1: stripped receipt settles the bound operation');
    // Negative controls: stripping present but another field
    // genuinely different settles nothing.
    for (const [sent2, landed] of [
      [{ label_text: 'x', press_keys: 'v' },
       { label_text: 'y', action_name: 'v_lights' }],
      [{ press_kind: 'game', press_action: 'v_lights' },
       { press_kind: 'game', press_action: 'v_doors', action_name: 'v_lights' }],
      [{ label_text: 'x', press_keys: 'v' },
       { label_text: 'x', action_name: 'v_lights', unexpected: 1 }],
    ]) {
      const neg = open();
      neg.markSaving(sent2);
      neg.setSlot(landed);
      neg.confirmSaved(landed);
      assert.strictEqual(neg.state.text, 'Saving…',
        'L1: different change does not settle ' + JSON.stringify(landed));
    }
  },

  'Done during a pending save closes only after confirmation'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights' }, 'inst:1');
    sh.setPendingExit();
    assert.strictEqual(sh.state.exits || 0, 0, 'not closed while unconfirmed');
    sh.confirmSaved({ action_name: 'v_lights' }, 'inst:1');
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.state.exits, 1, 'closed once confirmed');
  },

  'Done during a save that never confirms warns, then closes'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights' }, 'inst:1');
    sh.setPendingExit();
    sh.fireTimers(); // 8s unconfirmed timeout
    assert.match(sh.state.text, /^Save outcome unknown/);
    assert.strictEqual(sh.state.exits, 1, 'closed after the truthful warning');
  },

  'a different change coming back does not confirm the save'() {
    const sh = open();
    sh.markSaving({ label_text: 'a' });
    sh.setSlot({ label_text: 'b', action_name: 'v_lights' });
    sh.confirmSaved({ label_text: 'b', action_name: 'v_lights' });
    assert.strictEqual(sh.state.text, 'Saving…', 'changed label is not our save');
    sh.setSlot({ label_text: 'a', unexpected: 1 });
    sh.confirmSaved({ label_text: 'a', unexpected: 1 });
    assert.strictEqual(sh.state.text, 'Saving…', 'extra non-binding key is not healing');
  },

  'M2: stale refusal does not settle a newer save; its ack still lands'() {
    const sh = open();
    const a = { action_name: 'v_lights', hold_to_confirm: false };
    const b = { action_name: 'v_lights', hold_to_confirm: true };
    sh.markSaving(a, 1);
    sh.markSaving(b, 2);
    assert.strictEqual(sh.refusalSettles(
      { seq: 1, settings: a, context: 'ctx-1', save_kind: 'settings' }), false);
    assert.strictEqual(sh.refusalSettles({ settings: a }), false,
      'content alone never settles (round3 M1)');
    sh.setSlot(b);
    sh.confirmSaved(b, 2);
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.refusalSettles(
      { seq: 2, settings: b, context: 'ctx-1', save_kind: 'settings' }), false,
      'no pending save left for a late refusal to flip');
  },

  'a refusal naming the save in flight settles it'() {
    const sh = open();
    const b = { action_name: 'v_lights', hold_to_confirm: true };
    sh.markSaving(b, 2);
    assert.strictEqual(sh.refusalSettles(
      { seq: 2, settings: b, context: 'ctx-1', save_kind: 'settings' }), true);
    const legacy = open();
    legacy.markSaving(b);
    assert.strictEqual(legacy.refusalSettles({ settings: b }), false,
      'a content-only refusal settles nothing (round3 M1/L3)');
  },

  // --- fix round ---------------------------------------------------

  'M1: Done-then-timeout keeps Save outcome unknown visible and blanks the frame'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights', label_text: 'Late' }, 'inst:1');
    sh.exitEditing(); // Done while unconfirmed: waits
    assert.strictEqual(sh.state.exits, 0, 'not closed while unconfirmed');
    sh.fireTimer(8000); // never confirmed
    assert.match(sh.state.text, /^Save outcome unknown/, 'warning survives the exit it triggered');
    assert.strictEqual(sh.state.error, true);
    assert.strictEqual(sh.state.exits, 1, 'closed after the warning');
    assert.strictEqual(sh.frame.src, 'about:blank', 'orphan panel/socket killed on exit');
    assert.strictEqual(sh.piContext(), null);
    assert.strictEqual(sh.selected(), null);
  },

  'M1: a late content landing does not reconcile a timed-out PI save; its bound ack does'() {
    const sh = open();
    const settings = { action_name: 'v_lights', label_text: 'Late' };
    sh.markSaving(settings, 'inst:1');
    sh.exitEditing();
    sh.fireTimer(8000);
    assert.match(sh.state.text, /^Save outcome unknown/);
    // Identical settings landing on the bound key/context may
    // be a second writer's, not this save's (round3 M1
    // permutation): content alone never reconciles a PI save.
    sh.confirmSaved(settings);
    assert.match(sh.state.text, /^Save outcome unknown/,
      'identical content landing leaves the warning up');
    // The bound ack is the only reconciliation.
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound late ack reconciles');
  },

  'M1: an unrelated late landing does not erase the Save outcome unknown warning'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights', label_text: 'Late' }, 'inst:1');
    sh.exitEditing();
    sh.fireTimer(8000);
    assert.match(sh.state.text, /^Save outcome unknown/);
    sh.confirmSaved({ action_name: 'v_doors', label_text: 'Other' });
    assert.match(sh.state.text, /^Save outcome unknown/, 'unrelated settings must not flip the warning');
    sh.piMessage({ voidglass: 'pi-saved', settings: { action_name: 'v_doors' }, seq: 'inst:99' });
    assert.match(sh.state.text, /^Save outcome unknown/, 'unrelated ack must not flip the warning');
    // The ack bound to the timed-out save itself still reconciles.
    sh.piMessage({
      voidglass: 'pi-saved',
      settings: { action_name: 'v_lights', label_text: 'Late' },
      seq: 'inst:1',
    });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'M1: refusal-then-Done keeps the warning; nothing flips a refusal'() {
    const sh = open();
    const settings = { action_name: 'v_lights', label_text: 'Nope' };
    sh.markSaving(settings, 'inst:2');
    sh.exitEditing();
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:2' });
    assert.match(sh.state.text, /^Not saved/);
    assert.strictEqual(sh.state.exits, 1, 'exit completed on refusal');
    assert.strictEqual(sh.frame.src, 'about:blank');
    // A second writer landing identical settings, and a late
    // ack naming the refused save, both leave Not saved up
    // (round3 M1 header): a definite refusal is final.
    sh.confirmSaved(settings);
    assert.match(sh.state.text, /^Not saved/,
      'identical content landing never settles a refused record');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:2' });
    assert.match(sh.state.text, /^Not saved/,
      'late ack for the refused save settles nothing');
  },

  'M3: selection move waits for the queued save instead of destroying it'() {
    const sh = open();
    const settings = { action_name: 'v_lights', label_text: 'Queued' };
    sh.markSaving(settings, 'inst:1');
    sh.select('k:1,0');
    assert.strictEqual(sh.selected(), 'k:0,0', 'panel holding the save is not torn down');
    assert.ok(!sh.state.inspected.includes('k:1,0'), 'new slot not inspected yet');
    sh.confirmSaved(settings, 'inst:1');
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.selected(), 'k:1,0', 'deferred selection completes once saved');
  },

  'M3: selection move proceeds after a refusal, warning kept'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.markSaving(settings, 'inst:1');
    sh.select('k:1,0');
    assert.strictEqual(sh.selected(), 'k:0,0');
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1' });
    assert.strictEqual(sh.selected(), 'k:1,0', 'move completes once the save settles');
    assert.match(sh.state.text, /^Not saved/, 'warning not erased by the move');
  },

  'M3: Done then select cancels the pending exit'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.markSaving(settings, 'inst:1');
    sh.exitEditing(); // Done: pendingExit armed
    assert.strictEqual(sh.pendingExit(), true);
    sh.select('k:1,0'); // user keeps editing another slot instead
    assert.strictEqual(sh.pendingExit(), false, 'select cancels the armed exit');
    sh.confirmSaved(settings, 'inst:1');
    assert.strictEqual(sh.state.exits, 0, 'panel does not close under the user');
    assert.strictEqual(sh.selected(), 'k:1,0');
  },

  'M4: bound server refusal while Done is pending settles the exit'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights' }, undefined,
      { kind: 'settings', opId: 'op-1' });
    sh.exitEditing();
    assert.strictEqual(sh.pendingExit(), true);
    sh.serverRefused('the deck refused the edit',
      { op_id: 'op-1', kind: 'settings' });
    assert.match(sh.state.text, /^Not saved: the deck refused the edit/);
    assert.strictEqual(sh.state.exits, 1, 'exit completed, not stuck armed');
    assert.strictEqual(sh.pendingExit(), false);
    assert.strictEqual(sh.frame.src, 'about:blank');
    // Nothing later re-triggers the exit.
    sh.confirmSaved({ action_name: 'v_doors' });
    assert.strictEqual(sh.state.exits, 1);
    assert.match(sh.state.text, /^Not saved/);
  },

  'M4: bound server refusal also releases a deferred selection'() {
    const sh = open();
    sh.markSaving({ action_name: 'v_lights' }, undefined,
      { kind: 'settings', opId: 'op-1' });
    sh.select('k:1,0');
    assert.strictEqual(sh.selected(), 'k:0,0');
    sh.serverRefused('nope', { op_id: 'op-1', kind: 'settings' });
    assert.strictEqual(sh.selected(), 'k:1,0');
    assert.match(sh.state.text, /^Not saved/);
  },

  'orphan: a debounced change is flushed before Done exits'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' }); // typed label, debounce pending in the panel
    sh.exitEditing();
    assert.strictEqual(sh.state.exits, 0, 'exit waits for the debounced change');
    assert.deepStrictEqual(sh.state.flushed.map((m) => m.voidglass), ['pi-flush'],
      'panel asked to flush its debounce now');
    const settings = { action_name: 'v_lights', label_text: 'Typed' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-flushed' });
    assert.strictEqual(sh.state.exits, 0, 'still waiting for the deck to confirm');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.state.exits, 1, 'exit completes after the flushed save confirms');
    assert.strictEqual(sh.frame.src, 'about:blank');
  },

  'orphan: flush with nothing to save lets Done exit'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' });
    sh.exitEditing();
    sh.piMessage({ voidglass: 'pi-flushed' }); // debounce had already fired / global only
    assert.strictEqual(sh.state.exits, 1);
  },

  'orphan: a panel that never answers the flush does not wedge Done'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' });
    sh.exitEditing();
    assert.strictEqual(sh.state.exits, 0);
    sh.fireTimer(1500); // flush watchdog
    assert.match(sh.state.text, /^Save outcome unknown/);
    assert.strictEqual(sh.state.exits, 1, 'exit proceeds with the warning up');
    assert.strictEqual(sh.frame.src, 'about:blank');
  },

  'page/profile view waits for the save instead of tearing the panel down'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.markSaving(settings, 'inst:1');
    sh.viewOrDefer({ t: 'view', profile: 0, page: 'Ship' });
    assert.deepStrictEqual(sh.state.sent, [], 'view not sent while the save is queued');
    sh.confirmSaved(settings, 'inst:1');
    assert.deepStrictEqual(sh.state.sent, [{ t: 'view', profile: 0, page: 'Ship' }]);
  },

  // --- fix round 3: global saves in the save-state machine ----------

  'global: a queued key_intro change is not destroyed silently by Done'() {
    const sh = open();
    // Panel socket down: the change queues in the panel, which now
    // tells the shell before Done can tear the panel (and queue) down.
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.exitEditing();
    assert.strictEqual(sh.state.exits, 0, 'Done waits for the queued global');
    assert.match(sh.state.text, /closing when the deck confirms/);
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.state.exits, 1, 'exit completes once the global confirms');
    assert.strictEqual(sh.frame.src, 'about:blank');
    assert.strictEqual(sh.state.banner, '', 'stale Saving banner cleared on exit');
  },

  'global: Done then timeout warns Save outcome unknown; late bound ack reconciles'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh.exitEditing();
    sh.fireTimer(8000);
    assert.match(sh.state.text, /^Save outcome unknown/, 'warning survives the exit it triggered');
    assert.strictEqual(sh.state.exits, 1);
    assert.ok(!/^Saving/.test(sh.state.banner),
      'Saving banner does not outlive the exit (the Not saved banner may stay)');
    // An unrelated global landing must not erase the warning.
    sh.confirmGlobalSaved({ key_intro: 'wipe' });
    assert.match(sh.state.text, /^Save outcome unknown/);
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound late ack reconciles truthfully');
  },

  'global: selection and page/profile view wait for a queued global'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh.select('k:1,0');
    assert.strictEqual(sh.selected(), 'k:0,0', 'panel holding the global queue stays');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.selected(), 'k:1,0');
    assert.strictEqual(sh.state.text, 'Saved ✓');

    const sh2 = open();
    sh2.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh2.viewOrDefer({ t: 'view', profile: 1 });
    assert.deepStrictEqual(sh2.state.sent, [], 'view not sent while the global is queued');
    sh2.piMessage({ voidglass: 'pi-global-refused', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.deepStrictEqual(sh2.state.sent, [{ t: 'view', profile: 1 }],
      'view proceeds once the global settles refused');
    assert.match(sh2.state.text, /^Not saved/, 'refusal warning kept across the switch');
  },

  'global: debounced colour settles the header instead of Saving forever'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' }); // colour picker debounce in the panel
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro_color: '#ff0000' }, seq: 'inst:2' });
    sh.piMessage({ voidglass: 'pi-flushed' }); // debounce drained; ack still owed
    assert.strictEqual(sh.state.text, 'Saving…', 'flushed is not saved');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro_color: '#ff0000' }, seq: 'inst:2' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'header settles, not Saving forever');
  },

  'global: Done during a debounced colour flushes, waits, then closes Saved'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' });
    sh.exitEditing();
    assert.strictEqual(sh.state.exits, 0);
    assert.deepStrictEqual(sh.state.flushed.map((m) => m.voidglass), ['pi-flush']);
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro_color: '#00ff00' }, seq: 'inst:3' });
    sh.piMessage({ voidglass: 'pi-flushed' });
    assert.strictEqual(sh.state.exits, 0, 'still waiting for the deck to confirm the colour');
    assert.match(sh.state.text, /closing when the deck confirms/);
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro_color: '#00ff00' }, seq: 'inst:3' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'no Saving-closing header after exit');
    assert.strictEqual(sh.state.exits, 1);
    assert.strictEqual(sh.state.banner, '', 'stale Saving banner cleared on exit');
  },

  'global+settings: header stays Saving until both confirm, either order'() {
    for (const globalFirst of [false, true]) {
      const sh = open();
      const settings = { action_name: 'v_lights' };
      sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
      sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:2' });
      const confirmSettings = () =>
        sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
      const confirmGlobal = () =>
        sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:2' });
      if (globalFirst) { confirmGlobal(); } else { confirmSettings(); }
      assert.strictEqual(sh.state.text, 'Saving…',
        'one confirmation must not claim Saved while the other is in flight');
      if (globalFirst) { confirmSettings(); } else { confirmGlobal(); }
      assert.strictEqual(sh.state.text, 'Saved ✓');
    }
  },

  'global+settings: a refusal warning is not erased by the other confirming'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:2' });
    sh.exitEditing();
    sh.piMessage({ voidglass: 'pi-global-refused', settings: { key_intro: 'scan' }, seq: 'inst:2' });
    assert.strictEqual(sh.state.exits, 0, 'settings save still in flight');
    assert.match(sh.state.text, /closing when the deck confirms/);
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.match(sh.state.text, /^Not saved/,
      'the global refusal stays visible after the settings save confirms');
    assert.strictEqual(sh.state.exits, 1);
  },

  'global: a stale global refusal does not settle a newer global'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'wipe' }, seq: 'inst:2' });
    sh.piMessage({ voidglass: 'pi-global-refused', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saving…', 'newer global still in flight');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'wipe' }, seq: 'inst:2' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'global: the shell globals echo never settles a PI global save; its bound ack does'() {
    const sh = open();
    sh.piMessage({
      voidglass: 'pi-global-save',
      settings: { key_intro: 'scan', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: false,
    });
    sh.confirmGlobalSaved({ key_intro: 'wipe' }); // someone else's globals
    assert.strictEqual(sh.state.text, 'Saving…');
    // Identical globals echoing back may be a second writer's
    // landing, not this save's (round3 M1 permutation).
    sh.confirmGlobalSaved({ key_intro: 'scan' }); // server echo, passphrase redacted
    assert.strictEqual(sh.state.text, 'Saving…',
      'identical globals echo does not settle a PI global save');
    sh.piMessage({
      voidglass: 'pi-global-saved',
      settings: { key_intro: 'scan' }, seq: 'inst:1',
    });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound ack settles');
  },

  // Fix round 4 (spot audit Medium): a queued passphrase change is
  // passphrase-blind in every redacted snapshot, so the deck's echo of
  // the OLD globals content-matches the queued save. That echo must
  // not settle it: Done then destroyed the panel queue and the header
  // claimed Saved for a passphrase that never reached the deck. Only
  // the seq-bound ack settles a passphrase-changed global.
  'global: a passphrase-blind echo never settles a queued passphrase change'() {
    const sh = open();
    sh.piMessage({
      voidglass: 'pi-global-save',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.exitEditing();
    assert.strictEqual(sh.state.exits, 0, 'Done waits for the queued passphrase');
    // Snapshot / t:globals echo of the globals the deck already held:
    // identical once redacted, but the passphrase change is still queued.
    sh.confirmGlobalSaved({ key_intro: 'power', passphrase_set: true });
    assert.match(sh.state.text, /closing when the deck confirms/,
      'echo must not settle a passphrase-changed global');
    assert.strictEqual(sh.state.exits, 0, 'Done must not destroy the queue');
    // A content-only pi-global-saved (no seq) is just as blind.
    sh.piMessage({
      voidglass: 'pi-global-saved',
      settings: { key_intro: 'power', passphrase_set: true },
      passphrase_changed: true,
    });
    assert.strictEqual(sh.state.exits, 0, 'unbound ack must not settle it either');
    // The seq-bound ack is the only settlement.
    sh.piMessage({
      voidglass: 'pi-global-saved',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.state.exits, 1, 'exit completes once the ack lands');
  },

  'global: an echo never reconciles an unconfirmed passphrase change'() {
    const sh = open();
    sh.piMessage({
      voidglass: 'pi-global-save',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    sh.exitEditing();
    sh.fireTimer(8000); // timed out: Save outcome unknown, exit completes truthfully
    assert.match(sh.state.text, /^Save outcome unknown/);
    assert.strictEqual(sh.state.exits, 1);
    // The blind echo arriving late must not flip the warning to Saved:
    // it cannot tell the new passphrase from the old one.
    sh.confirmGlobalSaved({ key_intro: 'power', passphrase_set: true });
    assert.match(sh.state.text, /^Save outcome unknown/,
      'echo must not reconcile a passphrase-changed warning');
    sh.piMessage({
      voidglass: 'pi-global-saved',
      settings: { key_intro: 'power', passphrase_set: true },
      passphrase_changed: true,
    });
    assert.match(sh.state.text, /^Save outcome unknown/, 'unbound ack must not reconcile it');
    // Only the late seq-bound ack reconciles.
    sh.piMessage({
      voidglass: 'pi-global-saved',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound late ack reconciles');
  },

  'global: a blind refusal does not settle a passphrase change'() {
    const sh = open();
    sh.piMessage({
      voidglass: 'pi-global-save',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    sh.piMessage({
      voidglass: 'pi-global-refused',
      settings: { key_intro: 'power', passphrase_set: true },
      passphrase_changed: true,
    });
    assert.strictEqual(sh.state.text, 'Saving…',
      'content-only refusal is passphrase-blind too');
    sh.piMessage({
      voidglass: 'pi-global-refused',
      settings: { key_intro: 'power', passphrase_set: true }, seq: 'inst:1',
      passphrase_changed: true,
    });
    assert.match(sh.state.text, /^Not saved/, 'bound refusal settles truthfully');
  },

  'flush with nothing to save clears the Saving header and banner on exit'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-dirty' });
    sh.exitEditing();
    assert.match(sh.state.text, /closing when the deck confirms/);
    sh.piMessage({ voidglass: 'pi-flushed' });
    assert.strictEqual(sh.state.exits, 1);
    assert.strictEqual(sh.state.text, '', 'no Saving-closing header left after exit');
    assert.strictEqual(sh.state.banner, '', 'stale Saving banner cleared on exit');
  },

  'JSON apply is refused while a debounced/queued save could overwrite it'() {
    const sh = open();
    assert.strictEqual(sh.jsonApplyOrWarn(), true, 'settled: apply may proceed');
    sh.piMessage({ voidglass: 'pi-dirty' });
    assert.strictEqual(sh.jsonApplyOrWarn(), false, 'debounce pending: apply refused, not raced');
    assert.ok(sh.state.flushed.some((m) => m.voidglass === 'pi-flush'),
      'the debounced change is flushed so it can settle');
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-flushed' });
    assert.strictEqual(sh.jsonApplyOrWarn(), false, 'global in flight: still refused');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.jsonApplyOrWarn(), true);
  },

  'same-task change and Done: the synchronous hook is heard before exit'() {
    // Low (25 Dec 2026 audit): postMessage queues behind the Done
    // click, so a change made and Done clicked in one task exited
    // before the shell heard a save was owed. The panel now hands
    // notices over synchronously through this hook when present.
    const sh = open();
    const hook = sh.piHook();
    assert.strictEqual(typeof hook, 'function', 'shell exposes the synchronous hook');
    hook({ voidglass: 'pi-save', settings: { action_name: 'v_gear' }, seq: 'inst:1' });
    sh.exitEditing(); // same task as the change
    assert.strictEqual(sh.state.exits, 0, 'Done waits for the save it just heard about');
    assert.match(sh.state.text, /closing when the deck confirms/);
    hook({ voidglass: 'pi-saved', settings: { action_name: 'v_gear' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.exits, 1, 'the bound ack completes the exit');
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'assign is refused while a queued global could be destroyed by it'() {
    const sh = open();
    assert.strictEqual(sh.assignOrWarn(), true);
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.assignOrWarn(), false,
      'replacing the action must not tear down the panel holding the global queue');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.assignOrWarn(), true);
  },

  // --- H4: confirmation bound to context + operation ----------------
  'H4: another key with identical settings cannot confirm a save'() {
    const sh = open();
    const settings = { action_name: 'v_lights', label_text: 'Same' };
    sh.markSaving(settings); // bound to selected k:0,0 / ctx-1 at save time
    sh.confirmSaved(settings, undefined,
      { key: 'k:1,0', context: 'ctx-2', uuid: 'x.trigger' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'identical settings on another key are not this save landing');
    sh.confirmSaved(settings, undefined,
      { key: 'k:0,0', context: 'ctx-other', uuid: 'x.trigger' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'same key under a different context is not this save either');
    sh.confirmSaved(settings, undefined, null);
    assert.strictEqual(sh.state.text, 'Saving…',
      'an unbound content landing cannot confirm');
    sh.confirmSaved(settings, undefined,
      { key: 'k:0,0', context: 'ctx-1', uuid: 'x.trigger' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound key+context confirms');
  },

  'H4: a pi ack from another context cannot confirm, seq or not'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1', context: 'ctx-1' });
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1', context: 'ctx-other' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'ack bound to a different context must not settle this save');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1', context: 'ctx-1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'H4: assign confirms only on its own key landing with the new action'() {
    const sh = open();
    sh.markSaving(null, undefined,
      { key: 'k:0,0', context: 'ctx-1', uuid: 'x.new' });
    sh.confirmSaved({}, undefined,
      { key: 'k:1,0', context: 'ctx-2', uuid: 'x.new' });
    assert.strictEqual(sh.state.text, 'Saving…', 'other key assign does not confirm');
    sh.confirmSaved({}, undefined,
      { key: 'k:0,0', context: 'ctx-new', uuid: 'x.other' });
    assert.strictEqual(sh.state.text, 'Saving…', 'wrong action does not confirm');
    sh.confirmSaved({ action_name: 'v_lights' }, undefined,
      { key: 'k:0,0', context: 'ctx-new', uuid: 'x.new' });
    assert.strictEqual(sh.state.text, 'Saved ✓',
      'own key with the assigned action (new context) confirms');
  },

  'H4/M5: no content landing reconciles a timed-out PI save; its bound ack can'() {
    const sh = open();
    const settings = { action_name: 'v_lights', label_text: 'Late' };
    sh.markSaving(settings, 'inst:1');
    sh.fireTimer(8000);
    assert.match(sh.state.text, /^Save outcome unknown/,
      'M5: a timeout is unknown, not a known Not saved');
    assert.match(sh.state.text, /may or may not|not confirmed/i);
    sh.confirmSaved(settings, undefined,
      { key: 'k:1,0', context: 'ctx-2', uuid: 'x.trigger' });
    assert.match(sh.state.text, /^Save outcome unknown/,
      'identical settings on another key do not reconcile');
    sh.confirmSaved(settings, undefined,
      { key: 'k:0,0', context: 'ctx-1', uuid: 'x.trigger' });
    assert.match(sh.state.text, /^Save outcome unknown/,
      'identical settings on the bound key may be a second writer');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'bound late ack reconciles');
  },

  'M5/H6: a refusal with no save in flight does not claim Not saved'() {
    const sh = open();
    sh.serverRefused('stale page — press ignored');
    assert.strictEqual(sh.state.text, '',
      'press refusal leaves the save header alone');
    assert.strictEqual(sh.pendingEdit(), null, 'pending edit cleared');
  },

  'H6: a confirmed save clears the pending edit'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.markSaving(settings, 'inst:1');
    sh.confirmSaved(settings, 'inst:1');
    assert.strictEqual(sh.state.text, 'Saved ✓');
    assert.strictEqual(sh.pendingEdit(), null);
  },

  'H4: a global ack from another context cannot confirm'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save', settings: { key_intro: 'scan' },
      seq: 'inst:1', context: 'ctx-1' });
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' },
      seq: 'inst:1', context: 'ctx-other' });
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.piMessage({ voidglass: 'pi-global-saved', settings: { key_intro: 'scan' },
      seq: 'inst:1', context: 'ctx-1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  // --- round3 M1/L3: exact notice binding -------------------------
  'round3: wrong-kind/context/missing-field notices settle nothing'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    // An unbound save notice binds nothing.
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1',
      save_kind: null });
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1',
      context: null });
    assert.notStrictEqual(sh.state.text, 'Saving…',
      'unbound pi-save starts no tracking');
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saving…');
    for (const bad of [
      { voidglass: 'pi-saved', settings, seq: 'inst:1', save_kind: 'globals' },
      { voidglass: 'pi-saved', settings, seq: 'inst:1', save_kind: null },
      { voidglass: 'pi-saved', settings, seq: 'inst:1', context: null },
      { voidglass: 'pi-refused', settings, seq: 'inst:1', save_kind: 'globals' },
      { voidglass: 'pi-refused', settings, save_kind: 'settings' },
      { voidglass: 'pi-global-refused', settings, seq: 'inst:1' },
    ]) {
      sh.piMessage(bad);
      assert.strictEqual(sh.state.text, 'Saving…',
        'wrong-identity notice settles nothing: ' + JSON.stringify(bad));
    }
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'exact notice settles');
  },

  'round3: bound refusal resolves unknown, duplicates idempotent'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'unknown' });
    assert.match(sh.state.text, /^Save outcome unknown/);
    // The definite bound refusal arrives late: unknown -> refused.
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'refused' });
    assert.match(sh.state.text, /^Not saved/);
    const banner = sh.state.banner;
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'refused' });
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'unknown' });
    assert.match(sh.state.text, /^Not saved/, 'duplicate/unknown keeps refused');
    assert.strictEqual(sh.state.banner, banner, 'duplicate refusal is silent');
    // Global twin.
    const sh2 = open();
    sh2.piMessage({ voidglass: 'pi-global-save',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh2.piMessage({ voidglass: 'pi-global-refused',
      settings: { key_intro: 'scan' }, seq: 'inst:1', outcome: 'unknown' });
    assert.match(sh2.state.text, /^Save outcome unknown/);
    sh2.piMessage({ voidglass: 'pi-global-refused',
      settings: { key_intro: 'scan' }, seq: 'inst:1', outcome: 'refused' });
    assert.match(sh2.state.text, /^Not saved/);
    sh2.confirmGlobalSaved({ key_intro: 'scan' });
    assert.match(sh2.state.text, /^Not saved/,
      'identical globals landing never settles a refused record');
  },

  'round3: generic stale refusal does not settle a PI save'() {
    const sh = open();
    const settings = { action_name: 'v_lights' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh.serverRefused('stale page — press ignored');
    assert.strictEqual(sh.state.text, 'Saving…',
      'generic refusal leaves the PI save saving');
    sh.serverRefused('stale page — press ignored',
      { op_id: 'op-x', kind: 'settings' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'a shell-op refusal is not the PI save either');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓', 'its own ack still lands');
    // Wrong-kind bound refusal does not settle a shell operation.
    const sh2 = open();
    sh2.markSaving(settings, undefined, { kind: 'swap', opId: 'op-9' });
    sh2.serverRefused('nope', { op_id: 'op-9', kind: 'settings' });
    assert.strictEqual(sh2.state.text, 'Saving…',
      'same id, wrong kind settles nothing (L3)');
    sh2.serverRefused('nope', { op_id: 'op-9', kind: 'swap' });
    assert.match(sh2.state.text, /^Not saved/, 'exact bound refusal settles');
  },

  // --- round3 M1 permutation: second-writer identical landing ---
  'round3 M1 permutation: identical landing does not settle own PI save; own refusal then tells truth'() {
    const sh = open();
    const settings = { action_name: 'v_eject', label_text: 'Same' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saving…');
    // A second writer lands identical settings on the same
    // key/context while our save is still pending.
    sh.confirmSaved(settings, undefined,
      { key: 'k:0,0', context: 'ctx-1', uuid: 'x.trigger' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'identical second-writer landing must not claim Saved');
    // Our own bound refusal arrives: header and panel agree.
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1' });
    assert.match(sh.state.text, /^Not saved/,
      'own bound refusal settles Not saved, not ignored');
    // Positive control: a fresh save acked bound says Saved.
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:2' });
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:2' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'round3 M1 permutation: bound refusal after Saved flips the header back'() {
    const sh = open();
    const settings = { action_name: 'v_eject' };
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
    // An unknown-outcome notice after the bound ack proves
    // nothing against it.
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'unknown' });
    assert.strictEqual(sh.state.text, 'Saved ✓',
      'unknown notice does not flip a proven Saved');
    // The definite bound refusal for that same save is the
    // truth: flip, never leave Saved over a refused save.
    sh.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1',
      outcome: 'refused' });
    assert.match(sh.state.text, /^Not saved/,
      'late bound refusal flips Saved to Not saved');
    // And it stays refused: identical landing / late ack for
    // the refused save settle nothing (reverse direction).
    sh.confirmSaved(settings, undefined,
      { key: 'k:0,0', context: 'ctx-1', uuid: 'x.trigger' });
    assert.match(sh.state.text, /^Not saved/);
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.match(sh.state.text, /^Not saved/,
      'late ack never un-refuses a definite refusal');
    // A refusal for a superseded save flips nothing once a
    // newer save is pending.
    const sh2 = open();
    sh2.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1' });
    sh2.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1' });
    assert.strictEqual(sh2.state.text, 'Saved ✓');
    sh2.piMessage({ voidglass: 'pi-save',
      settings: { action_name: 'v_doors' }, seq: 'inst:2' });
    sh2.piMessage({ voidglass: 'pi-refused', settings, seq: 'inst:1' });
    assert.strictEqual(sh2.state.text, 'Saving…',
      'superseded save refusal does not settle the newer save');
    sh2.piMessage({ voidglass: 'pi-saved',
      settings: { action_name: 'v_doors' }, seq: 'inst:2' });
    assert.strictEqual(sh2.state.text, 'Saved ✓');
  },

  'round3 M1 permutation (globals): identical echo does not settle; own refusal tells truth'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saving…');
    // Second writer lands identical globals; the echo arrives
    // while our save is pending.
    sh.confirmGlobalSaved({ key_intro: 'scan' });
    assert.strictEqual(sh.state.text, 'Saving…',
      'identical second-writer globals echo must not claim Saved');
    sh.piMessage({ voidglass: 'pi-global-refused',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.match(sh.state.text, /^Not saved/,
      'own bound global refusal settles Not saved');
    // Positive control.
    sh.piMessage({ voidglass: 'pi-global-save',
      settings: { key_intro: 'scan' }, seq: 'inst:2' });
    sh.piMessage({ voidglass: 'pi-global-saved',
      settings: { key_intro: 'scan' }, seq: 'inst:2' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
  },

  'round3 M1 permutation (globals): bound refusal after Saved flips the header back'() {
    const sh = open();
    sh.piMessage({ voidglass: 'pi-global-save',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    sh.piMessage({ voidglass: 'pi-global-saved',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.strictEqual(sh.state.text, 'Saved ✓');
    sh.piMessage({ voidglass: 'pi-global-refused',
      settings: { key_intro: 'scan' }, seq: 'inst:1', outcome: 'unknown' });
    assert.strictEqual(sh.state.text, 'Saved ✓',
      'unknown notice does not flip a proven Saved');
    sh.piMessage({ voidglass: 'pi-global-refused',
      settings: { key_intro: 'scan' }, seq: 'inst:1', outcome: 'refused' });
    assert.match(sh.state.text, /^Not saved/,
      'late bound global refusal flips Saved to Not saved');
    sh.confirmGlobalSaved({ key_intro: 'scan' });
    assert.match(sh.state.text, /^Not saved/,
      'identical globals landing never un-refuses');
    sh.piMessage({ voidglass: 'pi-global-saved',
      settings: { key_intro: 'scan' }, seq: 'inst:1' });
    assert.match(sh.state.text, /^Not saved/,
      'late global ack never un-refuses a definite refusal');
  },

  'round3 B1 rotation: outcomes bind across the context rotation'() {
    const sh = open();
    const settings = { action_name: 'v_eject' };
    // Save created under ctx-1; applying it rotated the panel
    // to ctx-2, and the ack notice names ctx-2 with ctx-1 as
    // a previous context. It settles the record bound to ctx-1.
    sh.piMessage({ voidglass: 'pi-save', settings, seq: 'inst:1',
      context: 'ctx-1' });
    assert.strictEqual(sh.state.text, 'Saving…');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1',
      context: 'ctx-other', prev_contexts: ['ctx-nope'] });
    assert.strictEqual(sh.state.text, 'Saving…',
      'wrong previous context binds nothing');
    sh.piMessage({ voidglass: 'pi-saved', settings, seq: 'inst:1',
      context: 'ctx-2', prev_contexts: ['ctx-1'] });
    assert.strictEqual(sh.state.text, 'Saved ✓',
      'rotated-context ack settles the pre-rotation record');
    // The next save is reported under the new context while
    // the shell still names the panel ctx-1: the learned
    // alias admits it, and its refusal binds too.
    sh.piMessage({ voidglass: 'pi-save',
      settings: { action_name: 'v_doors' }, seq: 'inst:2',
      context: 'ctx-2', prev_contexts: ['ctx-1'] });
    assert.strictEqual(sh.state.text, 'Saving…',
      'post-rotation save notice is tracked, not dropped as stale');
    sh.piMessage({ voidglass: 'pi-refused',
      settings: { action_name: 'v_doors' }, seq: 'inst:2',
      context: 'ctx-2', prev_contexts: ['ctx-1'] });
    assert.match(sh.state.text, /^Not saved/);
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
console.log(Object.keys(tests).length + ' shell save-state tests passed');
