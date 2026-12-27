'use strict';

// Property Inspector for all seven action types.
//
// Settings this writes, by action UUID — the plugin reads the same keys:
//
//   trigger           { action_name: string, hold_to_confirm: bool, ...face }
//   state-toggle      { field_id: string, ...face, toggle look, label }
//   gauge             { field_id: string, ...face, label, number, visual (incl. tape) }
//   annunciator       { field_id: string, ...face }
//   status (Game)     { gk_view, gk_demo_color, gm_window, gm_low_fps, gm_low_secs, gm_frame, gm_color, status_fx_*, label, press_*, see_through }
//   encoder-master-mode { ...segment look }
//   encoder-instruments { fd_start, fd_hdg..fd_g, fd_auto, fd_atmo_ref, fd_g_caution, fd_g_danger, ...segment look, turn_*, press_* }
//   encoder-navigation { navd_start, navd_auto, navd_push, ...segment look }
//   navigation        { nk_animate, nk_frame, nk_color, ...face }
//   mission           { ms_press, ms_progress, ms_critical, ms_frame, ms_color, ms_obj_color, label, ...face }
//   encoder-mission   { msd_start, msd_auto, msd_announce, ms_critical, ms_obj_color, ...segment look }
//   encoder-game      { gmd_start, gm_low_fps, gm_low_secs, ...segment look }
//   flight-instrument { fi_metric, fi_display, fi_spd_unit, fi_spd_top, fi_atmo_ref, fi_frame, fi_color, fi_press, label, ...face }
//   pilot             { pl_view, pl_frame, pl_seat, pl_color, pl_press, label, ...face }
//   encoder-pilot     { pld_start, pld_style, pld_auto, pld_seat, ...segment look }
//   ship-status       { ss_vital, ss_display, ss_frame, ss_color, ss_press, label, ...face }
//   encoder-ship      { ssd_start, ssd_all, ssd_def, ssd_fuel, ssd_arms, ssd_auto, ssd_logo, ...segment look, press, turn }
//   page-nav          { nav_kind, nav_page, nav_also, nav_label, nav_icon, nav_image, nav_color, ...face }
//
// `face` is the look every keypad key shares: background, bg_opacity, art_blend / bg_color and
// dead_tint. The full list per action is `ACTION_SETTINGS` in `settings.rs`, which
// `tests/settings_seam.rs` holds against this page's markup.
//
// **An absent setting means "the default", and the plugin owns the defaults.** A <select> option
// whose value is '' therefore *removes* its setting rather than writing an empty string, and
// checkboxes and colour inputs show their `data-default` until the user touches them.
//
// Every picker stores a `fields.toml` id, never a proto path and never an action name — the toggle
// bindings live in the catalog, so the plugin resolves id -> action at press time and a renamed
// proto path stays a one-place edit.

// The ten annunciator systems are fixed by the proto, so this list is static rather than
// generated. The ids are their `fields.toml` entries, which keeps the plugin on one lookup path.
const ANNUNCIATORS = [
  { id: 'ann_pwr', label: 'Power' },
  { id: 'ann_wpn', label: 'Weapons' },
  { id: 'ann_thr', label: 'Thrusters' },
  { id: 'ann_shld', label: 'Shields' },
  { id: 'ann_cool', label: 'Cooling' },
  { id: 'ann_qdrv', label: 'Quantum Drive' },
  { id: 'ann_radr', label: 'Radar' },
  { id: 'ann_prox', label: 'Proximity' },
  { id: 'ann_hit', label: 'Hit' },
  { id: 'ann_misl', label: 'Missile' },
];

let websocket = null;
let piUuid = null;
// Contexts this panel held before settings rebinds rotated the
// slot's plugin context (round3 B1: willDisappear old /
// willAppear new, so a late frame rendered for the old settings
// can never be presented as the new binding's face). The deck
// migrates this panel to the new context and says so; the
// panel adopts it without reloading, so an in-flight save, a
// debounced edit and the user's place all survive. Previous
// contexts ride along on shell notices so the shell can bind
// an outcome to the save record it created under the old
// context, whichever side of the rotation each message lands.
let piPreviousContexts = [];
let actionUuid = null;
let settings = {};
let sectionMatched = false;

// Connection state for the inspector socket. The panel is usable the
// moment it renders, but the socket takes a beat to open (and can
// drop): a save made in that window used to be silently discarded by
// `send`, so the first option changed after placing an action — or
// every option while the footer said "Disconnected" — never reached
// the deck, with no sign anything was wrong. Saves now queue while
// connecting/disconnected, flush on (re)connect, and the footer says
// which state the panel is in. The Elgato app connects the same way,
// so this is also correct there.
let piPort = null;
let piRegisterEvent = null;
let pendingSaves = [];
let lastSentSettings = null;
// Truthful save state: "Saved" only once the deck acknowledges the
// settings are persisted and applied (voidglassSettingsSaved). A save
// in flight says "Saving…"; no acknowledgement within a few seconds
// reconnects and resends once, then says "Not saved" out loud instead
// of leaving a stale success on screen. Only the Voidglass Touch
// shell (http) sends acknowledgements; in the Elgato app (file) the
// panel keeps its previous behaviour and never waits for one.
let awaitingAck = null;
// Every save carries a sequence the deck echoes in its saved/refused
// acknowledgement, and the shell hears the same sequence. Content
// alone cannot bind an acknowledgement to a save: the deck may heal
// a missing binding before persisting (so the acked settings differ
// from what was sent), and two saves can carry identical settings
// (so a stale refusal for the first must not cancel the second).
let saveSeq = 0;
let awaitingSeq = null;
// One id per panel instance: the sequence alone restarts at 1 for
// every panel load, so a reconnect replay and a fresh panel's first
// save could otherwise be mistaken for each other (by the shell's
// pending-save tracking and by the deck's replay dedupe).
const piInstance = Math.random().toString(36).slice(2) + Date.now().toString(36);
const saveId = (seq) => piInstance + ':' + seq;
let ackTimer = null;
let ackRetried = false;
// The last save told "Not saved" (final timeout or a bound refusal),
// kept so a late acknowledgement bound to that exact save can
// reconcile the footer/shell to the truth instead of leaving a false
// Not saved on a save that did land. A new save supersedes it.
let failedSave = null;  // { seq, settings: '<json>', outcome, superseded }
// H5 field states, per key: `confirmedSettings` is the last settings
// the deck is known to hold (initial, an external didReceiveSettings,
// or a bound ack); the pending save is awaitingAck; a dirty field is
// a debounced edit still only in its control. External updates merge
// three-way against these, so a confirmed field adopts the external
// value while a pending/dirty field is never reverted by it, and a
// refused save reverts only the fields it carried that the user has
// not changed since.
let confirmedSettings = null;
const dirtyFields = new Map();  // setting -> { input, value } (value undefined = cleared)
// Plugin-wide (global) saves get the same tracking as per-key
// settings: they used to be fire-and-forget, so a queued key_intro
// change was destroyed silently by Done and a debounced global
// colour left the shell header at "Saving…" forever (25 Dec 2026
// re-audit). The deck acks them bound to their sequence
// (voidglassGlobalsSaved/Refused); the shell hears pi-global-save /
// pi-global-saved / pi-global-refused and waits like it does for
// setSettings. Sequences come from the same counter, so a global
// save id can never collide with a settings save id.
let awaitingGlobalAck = null;  // '<json>' of the redacted snapshot sent
let awaitingGlobalSeq = null;
let globalAckTimer = null;
let globalAckRetried = false;
let failedGlobalSave = null;  // { seq, settings: '<json>', passphraseChanged, outcome, superseded }
// A passphrase change in flight is invisible in every redacted
// snapshot: the deck's echo of the globals it already holds
// content-matches the queued save, so the shell settled it, claimed
// Saved, and Done destroyed the panel queue (25 Dec 2026 spot
// audit). The shell therefore hears a value-free
// passphrase_changed flag with every pi-global-* notice, and only
// the seq-bound ack may settle such a save. The value itself is
// kept only here, in the panel, until that ack/refusal: a later
// global save, the ack-timeout retry and a reconnect resend must
// all carry the change itself, not a passphrase-blind snapshot
// the deck would ack while merge-preserving the old passphrase.
let awaitingGlobalPassphraseChanged = false;
let pendingPassphraseChange = null;  // { value } while unacknowledged
// Sent vs never-sent (M01): the exact wire payload of a global
// save that actually reached the socket, and whether it did. A
// sent passphrase write whose ack is lost is reconciled by
// replaying that exact payload under the same save id: the deck
// acks its own persisted write from history, or strips the
// passphrase as stale if an external rotation landed instead —
// either way the outcome is proven, never guessed as a refusal.
// A never-sent queued change across an external rotation stays a
// definite conflict and is never replayed. The wire copy (which
// carries the passphrase value) lives only in panel memory and
// is cleared when the save settles.
let awaitingGlobalWire = null;
let awaitingGlobalSent = false;
function clearAwaitingGlobalWire() {
  awaitingGlobalWire = null;
  awaitingGlobalSent = false;
}
// The globals the deck last confirmed it holds (didReceiveGlobalSettings
// or a bound saved ack), redacted. A refused/timed-out global save
// reverts the panel's local copy to this — or to the fresher
// authoritative echo the refusal itself carries — instead of leaving
// the refused change on screen for the next unrelated save to
// persist for real (a pinned theme refused on a full disk, then
// resurrected by an unrelated change).
let lastConfirmedGlobals = null;
let globalsGeneration = 0; // external echoes supersede stale acks/refusals
// Stale-snapshot binding (audit H2): the deck stamps every globals
// snapshot it sends with voidglass_globals_generation, bumped on
// each change. A save names the generation its snapshot was built
// against; if the deck has moved on, the deck strips the save's
// demo_mode/passphrase instead of applying them over the newer
// truth. Incidental demo_mode is also stripped panel-side (see
// buildGlobalSnapshot), and a queued global save is held on
// reconnect until fresh globals arrive and it can be rebased —
// a queued snapshot flushing first could silently flip Demo off
// or resurrect a passphrase changed while the panel was away.
let lastConfirmedGlobalsGeneration = null;
// { demo, passphraseSet, generation } the save was built against.
// The generation binding is what catches a set->set passphrase
// rotation elsewhere: passphrase_set stays true across it, so the
// boolean alone cannot tell the queued older change from the
// newer truth it would overwrite (re-audit M1).
let awaitingGlobalBase = null;
let awaitingFreshGlobalsSocket = null;  // held global flush waits on it
const shellEmbedded = typeof location !== 'undefined' &&
  (location.protocol === 'http:' || location.protocol === 'https:');
const globalsOnly = shellEmbedded && typeof location !== 'undefined'
  && /(?:^|[?&])globals(?:=|&|$)/.test(location.search || '');
if (shellEmbedded && typeof document !== 'undefined' && document.body) {
  document.body.classList.add(globalsOnly ? 'globals-only' : 'shell-embedded');
  if (globalsOnly) {
    const wide = document.getElementById('plugin-wide');
    if (wide) {
      wide.open = true;
      const summary = wide.querySelector('summary');
      if (summary) summary.textContent = 'App settings';
      const install = document.getElementById('install-profiles');
      if (install) install.textContent = 'Switch decks to profile';
    }
  }
}
// Settings compare by content, not key order: the deck may store
// the same settings with keys in a different order than the panel
// sent them, and that must still count as the save landing.
function sameSettings(a, b) {
  const canon = (v) => Array.isArray(v) ? v.map(canon)
    : v && typeof v === 'object'
      ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, canon(v[k])]))
      : v;
  return JSON.stringify(canon(a)) === JSON.stringify(canon(b));
}
const cloneJson = (value) => JSON.parse(JSON.stringify(value || {}));
const hasKey = (obj, key) => Object.prototype.hasOwnProperty.call(obj || {}, key);
const normalizedDemo = (value) =>
  (value === 'data' || value === 'deaths' ? value : 'off');
// The deck's generation stamp is binding metadata, never a global
// setting: record it, then keep it out of every local copy,
// snapshot and comparison.
function extractGlobalsGeneration(settings) {
  if (settings && typeof settings === 'object') {
    if (typeof settings.voidglass_globals_generation === 'number') {
      // Monotonic (M01): a stale echo, replayed ack or delayed
      // refusal carrying an older stamp must never move the
      // panel's generation backwards — the next save would be
      // stamped stale and its demo/passphrase stripped, and
      // conflict checks would compare against a regressed base.
      // The deck persists the generation, so it does not reset
      // across a coordinator restart either.
      if (lastConfirmedGlobalsGeneration === null
        || settings.voidglass_globals_generation
          > lastConfirmedGlobalsGeneration) {
        lastConfirmedGlobalsGeneration =
          settings.voidglass_globals_generation;
      }
    }
    delete settings.voidglass_globals_generation;
  }
  return settings;
}
// The generation stamp a globals payload carries, without
// recording it: an ack older than the truth already confirmed
// settles its claim but must not adopt its snapshot over the
// newer external state (M01).
function globalsGenerationOf(settings) {
  return settings && typeof settings === 'object'
    && typeof settings.voidglass_globals_generation === 'number'
    ? settings.voidglass_globals_generation : null;
}
// Three-way field merge (H5): `base` is confirmed, `local` is what
// the panel shows (pending save and/or dirty edits overlaid by the
// caller), `incoming` is the deck's external truth. A field the
// user has not touched since base adopts incoming; a field changed
// locally (pending or dirty) keeps the local value, while confirmed
// still advances to incoming so a later refusal reverts to the
// external truth, not the stale base. Absent keys are values too:
// a local deletion is a change, and an external deletion of an
// untouched field deletes it here.
function mergeExternal(base, local, incoming) {
  const merged = {};
  const keys = new Set([
    ...Object.keys(base || {}), ...Object.keys(local || {}), ...Object.keys(incoming || {}),
  ]);
  for (const key of keys) {
    const localChanged = hasKey(local, key) !== hasKey(base, key)
      || !sameSettings(local && local[key], base && base[key]);
    const source = localChanged ? local : incoming;
    if (hasKey(source, key)) merged[key] = cloneJson({ v: source[key] }).v;
  }
  return merged;
}
// Local settings with dirty (debounced, unsent) field values overlaid.
function localSettingsWithDirty() {
  const local = cloneJson(settings);
  for (const [key, dirty] of dirtyFields) {
    if (dirty.value === undefined) delete local[key];
    else local[key] = dirty.value;
  }
  return local;
}
// One identity check for every save outcome, pending or timed
// out, positive, healed or negative (round 3 H3/L3): the outcome
// must name this panel instance's save exactly — sequence AND
// instance-bound save id — for the right kind of save. Content
// alone never certifies (identical settings from a second writer,
// a healed binding, and a passphrase-blind redacted echo all
// content-match saves they do not belong to), a missing sequence
// or id certifies nothing, and a wrong id with a matching
// sequence is a different save. When the deck also names the
// inspector context / save kind, those must match this panel and
// the outcome's kind exactly; the context is this panel's
// slot/view identity.
function saveOutcomeBound(payload, seq, kind) {
  return seq != null && Boolean(payload)
    && payload.save_seq === seq
    && payload.save_id === saveId(seq)
    && (payload.context == null || payload.context === piUuid
      || piPreviousContexts.includes(payload.context))
    && (payload.kind == null || payload.kind === kind);
}
// The field outcome of a globals acknowledgement, checked the
// same way whether the save is still pending or already timed
// out unknown (round 3 H3): a stripped intentional demo /
// passphrase change did not save, whenever the ack arrives. The
// retained intent is the redacted snapshot plus the value-free
// passphrase_changed flag — never the secret itself.
function strippedSaveConflict(payload, sent, passphraseChanged, acked) {
  return payload.voidglass_stripped === true
    && (passphraseChanged
      || (Boolean(sent) && hasKey(sent, 'demo_mode')
        && normalizedDemo(sent.demo_mode)
          !== normalizedDemo(acked && acked.demo_mode)));
}
function tellShell(kind, payload, seq, extra) {
  if (!shellEmbedded || typeof window === 'undefined' || window.parent === window) return;
  // Every save notice names its kind, this panel's context
  // (slot/view identity) and the instance-bound save id, so the
  // shell can bind positives and negatives as strictly as the
  // panel binds the deck's outcomes (round 3 M1/L3).
  const saveKind = kind.startsWith('pi-global-') ? 'globals'
    : (seq != null ? 'settings' : null);
  const message = {
    voidglass: kind, settings: payload,
    seq: seq == null ? seq : saveId(seq),
    ...(piUuid ? { context: piUuid } : {}),
    ...(piPreviousContexts.length
      ? { prev_contexts: [...piPreviousContexts] } : {}),
    ...(saveKind ? { save_kind: saveKind } : {}),
    ...(extra || {}),
  };
  try {
    // Same-origin shell: hand the notice over synchronously when
    // the shell offers its hook, so a change made and Done
    // clicked in the same task cannot exit before the shell hears
    // a save is owed (postMessage alone queues behind the click).
    // The panel is the only same-origin frame, so this grants no
    // caller the postMessage source check did not already trust.
    // Anywhere else (the real Stream Deck app) this is absent or
    // cross-origin and postMessage remains the path.
    const hook = window.parent.__voidglassPiMessage;
    if (typeof hook === 'function') { hook(message); return; }
  } catch (error) { /* no hook (or it failed): postMessage below */ }
  try {
    window.parent.postMessage(message, location.origin);
  } catch (error) { /* shell not listening: footer still tells the truth */ }
}
// Debounced saves (typed labels, sliders, colour picker): the shell
// is told the moment one is scheduled (pi-dirty), so Done/selection
// can flush it now (pi-flush) and wait for its confirmation instead
// of the change dying silently when the panel is torn down.
const pendingDebounces = new Set();
// Debounced Customize picks in flight, by theme and slot, so a reset
// — this panel's buttons or another panel's, arriving as fresh
// globals — can cancel the picks it supersedes instead of letting
// one resurrect the tweak the reset just removed.
const pendingThemePicks = new Set();  // { id, slot, entry, forget }
function cancelThemePicks(match) {
  let cancelled = false;
  for (const pick of [...pendingThemePicks]) {
    if (match(pick)) {
      cancelDebounce(pick.entry);
      pendingThemePicks.delete(pick);
      if (pick.forget) pick.forget();
      cancelled = true;
    }
  }
  // Cancelling the last debounce settles the shell's pi-dirty,
  // which only a fired debounce would otherwise clear.
  if (cancelled && pendingDebounces.size === 0) {
    tellShell('pi-flushed');
  }
}
function debounceSave(fn, ms) {
  const entry = {
    timer: null,
    fire: () => {
      pendingDebounces.delete(entry);
      fn();
      // Drained: tell the shell even when this debounce saved a
      // global (no pi-save follows), or its pi-dirty would stick
      // and the header would claim Saving… forever. After a
      // pi-save this is harmless: the shell still waits for the ack.
      if (pendingDebounces.size === 0) tellShell('pi-flushed');
    },
  };
  entry.timer = later(entry.fire, ms);
  pendingDebounces.add(entry);
  tellShell('pi-dirty');
  return entry;
}
function cancelDebounce(entry) {
  if (!entry) return;
  cancelLater(entry.timer);
  pendingDebounces.delete(entry);
}
function flushDebouncedSaves() {
  for (const entry of [...pendingDebounces]) {
    cancelLater(entry.timer);
    entry.fire();
  }
}
if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
  window.addEventListener('message', (event) => {
    if (event.source !== window.parent) return;
    if (shellEmbedded && event.origin !== location.origin) return;
    if (event.data && event.data.voidglass === 'pi-flush') {
      flushDebouncedSaves();
      // After any pi-save the flush produced, so the shell tracks
      // the save before it hears the flush is done.
      tellShell('pi-flushed');
    }
  });
}
// A settled save's queued copy must never flush on a later reconnect:
// a save already told Not saved landing afterwards (or a saved one
// re-landing) is exactly the late-landing lie. The deck dedupes by
// save id too; this stops it leaving the panel at all.
function dropQueuedSave(seq) {
  pendingSaves = pendingSaves.filter(
    (queued) => !(queued.event === 'setSettings' && queued.voidglass_save_seq === seq));
}
function dropQueuedGlobalSave(seq) {
  pendingSaves = pendingSaves.filter(
    (queued) => !(queued.event === 'setGlobalSettings' && queued.voidglass_save_seq === seq));
}
// The passphrase never rides to the shell (or sits in ack tracking):
// the shell snapshot and every comparison use the redacted form the
// deck echoes back, with passphrase_set naming only that one exists.
function redactedGlobals(snapshot) {
  const redacted = Object.assign({}, snapshot);
  if (redacted.passphrase) redacted.passphrase_set = true;
  delete redacted.passphrase;
  delete redacted.voidglass_globals_generation;
  return redacted;
}
function sameGlobals(a, b) {
  const strip = (value) => {
    const copy = Object.assign({}, value);
    delete copy.passphrase;
    delete copy.passphrase_set;
    delete copy.voidglass_globals_generation;
    return copy;
  };
  return sameSettings(strip(a || {}), strip(b || {}));
}
// Revert the panel's globals to the truth after a refusal or a
// final ack timeout: the refusal's authoritative echo when the deck
// sent one, else the last globals it confirmed. Field-level (H5):
// a field changed locally since the refused snapshot (a newer edit
// or a debounced pick already stored) is kept; every other field
// adopts the truth, so the panel stops showing the refused change
// and a later unrelated save cannot resurrect it. A debounced pick
// still in flight is untouched: it stores its own change onto the
// reverted copy when it fires, as a new save.
function revertGlobalSettings(authoritative, refusedSnapshot) {
  if (authoritative && typeof authoritative === 'object') {
    // An authoritative echo older than the truth already
    // confirmed (delayed refusal after an external change)
    // must not regress the panel to it (M01).
    const generation = globalsGenerationOf(authoritative);
    if (generation !== null && lastConfirmedGlobalsGeneration !== null
      && generation < lastConfirmedGlobalsGeneration) {
      authoritative = null;
    } else {
      extractGlobalsGeneration(authoritative);
    }
  }
  const truth = authoritative && typeof authoritative === 'object'
    ? redactedGlobals(authoritative) : lastConfirmedGlobals;
  if (!truth || typeof truth !== 'object') {
    return;
  }
  lastConfirmedGlobals = cloneJson(truth);
  globalSettings = refusedSnapshot
    ? mergeExternal(refusedSnapshot, globalSettings || {}, truth)
    : cloneJson(truth);
  applyGlobalSettings();
}
// The per-key twin: revert a refused (or outcome-unknown) save's
// fields to the last confirmed settings, keeping any field changed
// since that snapshot. Dirty debounced fields keep their control
// value (restored after the re-render) and save when they fire.
function revertSettings(refusedSnapshot, authoritative) {
  const truth = authoritative && typeof authoritative === 'object'
    ? authoritative : confirmedSettings;
  if (!truth || typeof truth !== 'object') return;
  confirmedSettings = cloneJson(truth);
  settings = refusedSnapshot
    ? mergeExternal(refusedSnapshot, settings, truth)
    : cloneJson(truth);
  normalizePressSettings(settings);
  populateActionPicker(liveActions);
  applySettings();
  restoreDirtyFields();
}
function restoreDirtyFields() {
  for (const dirty of dirtyFields.values()) {
    if (dirty.input && dirty.rawValue !== undefined) {
      dirty.input.value = dirty.rawValue;
    }
  }
  const section = currentSection();
  if (section) updateOutputs(section);
}
// Fresh globals from elsewhere (another panel, the shell, the
// plugin) supersede a debounced Customize pick they reset: the
// whole tweak map gone (reset all), that theme's tweaks gone
// (reset this theme), that slot's tweak changed/removed, or — for
// Default — its legacy colours removed. A pick for anything the
// fresh globals did not touch survives and stores onto them.
function cancelThemePicksSupersededBy(incoming) {
  if (!globalSettings || pendingThemePicks.size === 0) {
    return;
  }
  // The echo of this panel's own in-flight save (a theme-mode switch
  // made inside the debounce window, say) is not an external reset:
  // it cannot contain the not-yet-stored pick, and treating its
  // omission as a reset-all silently forgot the custom colour.
  if (awaitingGlobalAck && sameGlobals(incoming, JSON.parse(awaitingGlobalAck))) {
    return;
  }
  const localCustom = globalSettings.theme_custom;
  const incomingCustom = incoming && incoming.theme_custom;
  const tweakOf = (custom, id, slot) => custom && typeof custom === 'object'
    && custom[id] && typeof custom[id] === 'object' ? custom[id][slot] : undefined;
  const themeOf = (custom, id) => custom && typeof custom === 'object'
    ? custom[id] : undefined;
  cancelThemePicks((pick) => {
    // Reset-all only supersedes a pick when there were tweaks to
    // reset: with none locally, an unrelated broadcast that also
    // has none (another panel's key_intro save) touched nothing.
    if (!incomingCustom && localCustom
      && Object.keys(localCustom).length > 0) return true;
    if (themeOf(localCustom, pick.id) && !themeOf(incomingCustom, pick.id)) return true;
    if (tweakOf(localCustom, pick.id, pick.slot)
      !== tweakOf(incomingCustom, pick.id, pick.slot)) return true;
    if (pick.id === 'default') {
      return Object.keys(THEME_DEFAULTS).some((key) =>
        globalSettings[key] !== undefined && incoming[key] === undefined);
    }
    return false;
  });
}
// Every pi-global-* notice carries the value-free flag: the shell
// must never settle a passphrase-changed save from a redacted echo.
function tellShellGlobal(kind, payload, seq, passphraseChanged, outcome) {
  tellShell(kind, payload, seq, {
    passphrase_changed: passphraseChanged === true,
    ...(outcome ? { outcome } : {}),
  });
}
// The globals snapshot a save/resend must carry: what the panel
// holds now, plus the unacknowledged passphrase change itself (it
// was deleted from globalSettings after the first send so later
// saves do not keep resending a settled passphrase). Incidental
// demo_mode is stripped: unless the panel's demo differs from the
// last deck-confirmed demo (an intentional change), the snapshot
// names no demo at all and the deck merge-preserves its current
// mode, so a stale snapshot can never flip Demo off (audit H2).
// The passphrase likewise only ever rides as an explicit pending
// change, never as incidental snapshot content.
function buildGlobalSnapshot() {
  const snapshot = JSON.parse(JSON.stringify(globalSettings || {}));
  delete snapshot.voidglass_globals_generation;
  if (normalizedDemo(snapshot.demo_mode)
      === normalizedDemo(lastConfirmedGlobals && lastConfirmedGlobals.demo_mode)) {
    delete snapshot.demo_mode;
  }
  if (pendingPassphraseChange) snapshot.passphrase = pendingPassphraseChange.value;
  return snapshot;
}
function globalSnapshotForResend() {
  return buildGlobalSnapshot();
}
// Does a held/carried intentional demo/passphrase change now
// conflict with the fresh truth? Demo conflicts when the deck's
// mode moved from the save's base to a third value. A passphrase
// change conflicts when passphrase_set flipped from its base OR
// the globals generation moved from the generation it was built
// against: a set->set rotation (or a clear of a rotated
// passphrase, or any external change at all) keeps the boolean
// while moving the generation, and flushing the queued older
// change with the fresh generation stamp would bypass the deck's
// stale-snapshot strip and overwrite the newer truth (M1). The
// generation is coarse — an incidental external change also
// refuses a queued passphrase — but refusing out loud and asking
// for the change again is the safe direction. Both generations
// unstamped (a deck that predates stamping) cannot prove a move;
// the boolean check still catches a set/clear flip there.
function globalSaveConflict(intended, fresh, freshGeneration, passphraseCarried) {
  const base = awaitingGlobalBase
    || { demo: 'off', passphraseSet: false, generation: null };
  const freshDemo = normalizedDemo(fresh && fresh.demo_mode);
  const demoConflict = hasKey(intended, 'demo_mode')
    && freshDemo !== base.demo
    && freshDemo !== normalizedDemo(intended.demo_mode);
  const passphraseConflict = passphraseCarried
    && (((fresh && fresh.passphrase_set) === true) !== base.passphraseSet
      || (base.generation === undefined ? null : base.generation)
        !== (freshGeneration === undefined ? null : freshGeneration));
  return demoConflict || passphraseConflict;
}
// Refuse the global save in flight for the conflict above: drop
// its queued copy and pending passphrase, revert the panel to the
// fresh truth, and tell the shell bound to the save's sequence.
// Never applied over the newer truth, never silently dropped.
function refuseGlobalSaveConflict(fresh, intended, outcome) {
  const seq = awaitingGlobalSeq;
  const passphraseChanged = awaitingGlobalPassphraseChanged;
  const unknown = outcome === 'unknown';
  failedGlobalSave = {
    seq, settings: awaitingGlobalAck, passphraseChanged,
    outcome: unknown ? 'unknown' : 'refused',
    why: 'Demo or the passphrase changed elsewhere. '
      + 'Change it again to retry.',
  };
  dropQueuedGlobalSave(seq);
  awaitingGlobalAck = null;
  awaitingGlobalSeq = null;
  awaitingGlobalBase = null;
  awaitingGlobalPassphraseChanged = false;
  pendingPassphraseChange = null;
  clearAwaitingGlobalWire();
  globalAckRetried = false;
  cancelLater(globalAckTimer);
  revertGlobalSettings(fresh, intended);
  setStatus(unknown
    ? 'Save outcome unknown — the passphrase change was sent but not confirmed; it may or may not have saved. Check before changing it again.'
    : 'Not saved: Demo or the passphrase changed elsewhere. '
      + 'Change it again to retry.');
  tellShellGlobal('pi-global-refused', redactedGlobals(fresh || {}),
    seq, passphraseChanged, unknown ? 'unknown' : 'refused');
}
// A queued/unacknowledged global save held across a reconnect is
// flushed only after fresh globals arrive on the new socket and
// have merged into the panel copy. The snapshot is then rebuilt
// from the merged copy (rebased onto the fresh truth, generation
// updated), unless the save's intentional demo/passphrase change
// now conflicts with a different external change made meanwhile:
// then it is refused out loud and reverted, never applied over
// the newer truth and never silently dropped.
function flushHeldGlobalSave(fresh) {
  if (!awaitingGlobalAck) {
    pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setGlobalSettings');
    return;
  }
  const intended = JSON.parse(awaitingGlobalAck);
  if (awaitingGlobalSent && awaitingGlobalPassphraseChanged && awaitingGlobalWire) {
    // Sent-write reconciliation (M01): replay the exact wire
    // payload under the same save id instead of refusing on the
    // generation move its own write may have caused. The deck
    // answers from its save history (own write: Saved) or strips
    // the stale passphrase (external rotation: definite refusal),
    // without ever returning the secret.
    pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setGlobalSettings');
    tellShellGlobal('pi-global-save', intended,
      awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
    send(JSON.parse(JSON.stringify(awaitingGlobalWire)));
    armGlobalAckTimer();
    return;
  }
  // extractGlobalsGeneration already recorded the fresh stamp
  // before this flush; an unstamped fresh echo leaves the last
  // stamp standing, which is the base itself when nothing moved.
  if (globalSaveConflict(intended, fresh, lastConfirmedGlobalsGeneration,
    Boolean(pendingPassphraseChange))) {
    refuseGlobalSaveConflict(fresh, intended);
    return;
  }
  const snapshot = buildGlobalSnapshot();
  awaitingGlobalAck = JSON.stringify(redactedGlobals(snapshot));
  awaitingGlobalPassphraseChanged = Boolean(pendingPassphraseChange);
  tellShellGlobal('pi-global-save', JSON.parse(awaitingGlobalAck),
    awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
  pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setGlobalSettings');
  send({
    event: 'setGlobalSettings',
    context: piUuid,
    payload: snapshot,
    voidglass_save_seq: awaitingGlobalSeq,
    voidglass_save_id: saveId(awaitingGlobalSeq),
    ...(lastConfirmedGlobalsGeneration === null
      ? {} : { voidglass_globals_generation: lastConfirmedGlobalsGeneration }),
  });
  armGlobalAckTimer();
}
function armGlobalAckTimer() {
  if (!shellEmbedded) return;
  cancelLater(globalAckTimer);
  globalAckTimer = later(() => {
    if (!awaitingGlobalAck) return;
    if (!globalAckRetried) {
      if (awaitingGlobalSent && awaitingGlobalPassphraseChanged && awaitingGlobalWire) {
        // Exact replay reconciliation (M01), as in the reconnect
        // flush: no conflict guess, no rebuilt snapshot.
        globalAckRetried = true;
        setStatus('Not confirmed yet — reconnecting and checking…');
        tellShellGlobal('pi-global-save', JSON.parse(awaitingGlobalAck),
          awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
        pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setGlobalSettings');
        pendingSaves.push(JSON.parse(JSON.stringify(awaitingGlobalWire)));
        if (websocket) websocket.close();
        armGlobalAckTimer();
        return;
      }
      // The retry is bound by the same conflict check as the
      // reconnect flush (M1): an external demo/passphrase change
      // that arrived while this save was unacknowledged (a
      // set->set rotation included — generation moved, boolean
      // unchanged) must not be overwritten by resending the older
      // change stamped with the fresh generation. Refuse out
      // loud instead of reconnecting to resend it. While still
      // disconnected nothing fresh has arrived, so this passes
      // and the flush after reconnect makes the same check
      // against the fresh globals.
      if (globalSaveConflict(JSON.parse(awaitingGlobalAck),
        lastConfirmedGlobals, lastConfirmedGlobalsGeneration,
        Boolean(pendingPassphraseChange))) {
        refuseGlobalSaveConflict(lastConfirmedGlobals,
          JSON.parse(awaitingGlobalAck));
        return;
      }
      // Same recovery as a settings save: reconnect (which
      // re-registers) and resend the globals the panel holds now,
      // once, under the same sequence.
      globalAckRetried = true;
      setStatus('Not confirmed yet — reconnecting and resending…');
      const snapshot = globalSnapshotForResend();
      awaitingGlobalAck = JSON.stringify(redactedGlobals(snapshot));
      tellShellGlobal('pi-global-save', JSON.parse(awaitingGlobalAck),
        awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
      pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setGlobalSettings');
      pendingSaves.push({
        event: 'setGlobalSettings', context: piUuid, payload: snapshot,
        voidglass_save_seq: awaitingGlobalSeq,
        voidglass_save_id: saveId(awaitingGlobalSeq),
        ...(lastConfirmedGlobalsGeneration === null
          ? {} : { voidglass_globals_generation: lastConfirmedGlobalsGeneration }),
      });
      if (websocket) websocket.close();
      armGlobalAckTimer();
    } else {
      const refused = JSON.parse(awaitingGlobalAck);
      const seq = awaitingGlobalSeq;
      const passphraseChanged = awaitingGlobalPassphraseChanged;
      // M5: a timeout is an unknown outcome, not a refusal — the
      // save may have landed. The panel reverts to confirmed (so an
      // unrelated save cannot resurrect it under a Saved ✓) and a
      // late bound ack reconciles; an explicit refusal below is
      // final and never reconciles.
      failedGlobalSave = { seq, settings: awaitingGlobalAck, passphraseChanged, outcome: 'unknown' };
      dropQueuedGlobalSave(seq);
      awaitingGlobalAck = null;
      awaitingGlobalSeq = null;
      awaitingGlobalBase = null;
      awaitingGlobalPassphraseChanged = false;
      pendingPassphraseChange = null;
      clearAwaitingGlobalWire();
      clearAwaitingGlobalWire();
      revertGlobalSettings(null, refused);
      setStatus('Save outcome unknown — the deck did not confirm. Showing the last confirmed settings; change the option again to retry.');
      tellShellGlobal('pi-global-refused', refused, seq, passphraseChanged, 'unknown');
    }
  }, 4000);
}
function armAckTimer() {
  if (!shellEmbedded) return;
  cancelLater(ackTimer);
  ackTimer = later(() => {
    if (!awaitingAck) return;
    if (!ackRetried) {
      // The save may never have reached the deck (dropped socket, a
      // refused/stale inspector registration): reconnect, which
      // re-registers and resends the same settings, once.
      ackRetried = true;
      setStatus('Not confirmed yet — reconnecting and resending…');
      // Resend what the panel holds now — it may have adopted the
      // deck's healed binding from the echo since the first send —
      // and track exactly that snapshot under the same sequence, or
      // the healed acknowledgement can never match what we await.
      const snapshot = JSON.parse(JSON.stringify(settings));
      lastSentSettings = JSON.stringify(snapshot);
      awaitingAck = lastSentSettings;
      tellShell('pi-save', snapshot, awaitingSeq);
      pendingSaves = pendingSaves.filter((queued) => queued.event !== 'setSettings');
      pendingSaves.push({ event: 'setSettings', context: piUuid, payload: snapshot, voidglass_save_seq: awaitingSeq, voidglass_save_id: saveId(awaitingSeq) });
      if (websocket) websocket.close();
      armAckTimer();
    } else {
      const refused = JSON.parse(awaitingAck);
      const seq = awaitingSeq;
      // Unknown outcome (M5), not a refusal: revert to confirmed so
      // the change cannot ride a later unrelated save, and let a
      // late bound ack reconcile if it did land.
      failedSave = { seq, settings: awaitingAck, outcome: 'unknown' };
      dropQueuedSave(seq);
      awaitingAck = null;
      awaitingSeq = null;
      revertSettings(refused, null);
      setStatus('Save outcome unknown — the deck did not confirm. Showing the last confirmed settings; change the option again to retry.');
      tellShell('pi-refused', refused, seq, { outcome: 'unknown' });
    }
  }, 4000);
}
let reconnectDelay = 1000;
const later = (fn, ms) => (typeof setTimeout === 'function' ? setTimeout(fn, ms) : fn());
const cancelLater = (timer) => {
  if (typeof clearTimeout === 'function') clearTimeout(timer);
};

// The live `ListTriggerableActions` result the plugin pushes on `propertyInspectorDidAppear`,
// or null while none has arrived. **Live wins**: `window.SC_ACTIONS` is a
// build-time snapshot of actions.toml, which is itself a snapshot of the game's action list, so it
// is one hop further from the truth and is only consulted when there is no wire to prefer. The
// variable is what makes the precedence a single decision rather than one per call site.
let liveActions = null;

// Plugin-wide settings, as last received. Null until `didReceiveGlobalSettings` arrives — and the
// global controls stay disabled until then, because writing before reading would replace every
// other global the plugin holds with just the one that changed.
let globalSettings = null;

// The allowlist drift, as pushed alongside the list. Null until the plugin reports one.
let actionDrift = null;

// The registration info the app passes the inspector, for its `devices`. Null if it did not parse.
let registrationInfo = null;

// The page names the generated profiles use, in their order. Kept valid JSON: a test parses it.
const PAGE_NAMES = ["Flight", "Ship", "Ship Weapons", "Ship IFCS", "On Foot", "Social", "Mining", "Salvage", "Scanning"];

// The Decks list's name for each device type the app reports. Kept valid JSON: a test parses it.
const DECK_KINDS = {
  "0": "Touch deck (MK.2 size)",
  "1": "Touch deck (Mini size)",
  "2": "Touch deck (XL size)",
  "3": "Touch deck (Mobile size)",
  "7": "Touch deck (+ size)",
  "9": "Touch deck (Neo size)",
  "11": "Virtual touch deck",
  "12": "Galleon 100 SD",
  "13": "Touch deck (+ XL size)"
};

// What Reset writes: the plugin's default for every auto-switch key. Kept valid JSON: a test parses it.
const AUTO_SWITCH_DEFAULTS = {
  "auto_profile_switch": true,
  "profile_flight_page": "Flight",
  "profile_space_page": "same",
  "profile_crew_page": "Ship",
  "profile_gunner_page": "Ship Weapons",
  "profile_on_foot_page": "On Foot",
  "profile_eva_page": "same",
  "profile_mining_page": "Mining",
  "profile_salvage_page": "Salvage",
  "profile_scanning_page": "Scanning",
  "profile_submodes_from_crew": true,
  "profile_switch_delay": 1,
  "profile_altitude_delay": 3,
  "profile_manual": "stay",
  "profile_manual_return": 30,
  "profile_decks_off": [],
  "profile_on_launch": true
};

// What Reset terrain warning writes: the plugin's default for every terrain key. Kept valid JSON: a test parses it.
const TERRAIN_DEFAULTS = {
  "terrain_caution": 800,
  "terrain_warning": 500,
  "terrain_critical": 100,
  "terrain_when": "descending"
};

// The Default (StarDeck) theme's role colours. Kept valid JSON: a test parses it.
const THEME_DEFAULTS = {
  "theme_accent": "#3d9df2",
  "theme_mode": "#9b7cf2",
  "theme_danger": "#ff4136",
  "theme_caution": "#d9a441",
  "theme_active": "#ffd01c",
  "theme_ready": "#4cd96a",
  "theme_charge": "#2fc4a8",
  "theme_label": "#8fb3d9",
  "theme_value": "#eaf4ff",
  "theme_track": "#16263a",
  "theme_face": "#0a1220",
  "theme_absent": "#4f6378"
};

// Manufacturer palettes: accent/bright/text/value/panel colour facts the tester
// supplied from SC Overlay (25 Dec 2026); no CSS or code copied. Mirai's
// pink secondary and Argo's safety-yellow secondary take the Mode role. Kept valid JSON: a seam test holds
// this table against the plugin's own in style.rs.
const MANUFACTURER_THEMES = {
  "drake": {
    "name": "Drake",
    "accent": "#e4802f",
    "bright": "#fbb24a",
    "text": "#e7d6c0",
    "value": "#ffc24a",
    "panel": "#100b06"
  },
  "anvil": {
    "name": "Anvil",
    "accent": "#26d6ab",
    "bright": "#5fe8cc",
    "text": "#c4e7df",
    "value": "#e7bc52",
    "panel": "#060f0d"
  },
  "greys": {
    "name": "Grey's",
    "accent": "#83d93e",
    "bright": "#a6f062",
    "text": "#dcefc4",
    "value": "#efa23e",
    "panel": "#080a06"
  },
  "cnou": {
    "name": "Consolidated Outland (CNOU)",
    "accent": "#cff0f6",
    "bright": "#eafbfe",
    "text": "#dbeef3",
    "value": "#ffd27a",
    "panel": "#091218"
  },
  "esperia": {
    "name": "Esperia",
    "accent": "#e8455a",
    "bright": "#ff7e8c",
    "text": "#ebc7cd",
    "value": "#f4b44e",
    "panel": "#110709"
  },
  "misc": {
    "name": "MISC",
    "accent": "#e7b93e",
    "bright": "#f8d468",
    "text": "#e6dbc4",
    "value": "#6fdcec",
    "panel": "#0f0c05"
  },
  "banu": {
    "name": "Banu",
    "accent": "#f2511e",
    "bright": "#ff7a4a",
    "text": "#efd0c0",
    "value": "#f5ce4e",
    "panel": "#120804"
  },
  "gatac": {
    "name": "Gatac",
    "accent": "#a47ce8",
    "bright": "#c4a6f5",
    "text": "#d8cbec",
    "value": "#f2c85a",
    "panel": "#0d0816"
  },
  "mirai": {
    "name": "Mirai",
    "accent": "#3e9bf2",
    "bright": "#6fb8fa",
    "text": "#c4daf0",
    "value": "#f2b84e",
    "panel": "#060c16",
    "secondary": "#e86aa8"
  },
  "origin": {
    "name": "Origin",
    "accent": "#77a9f4",
    "bright": "#cfdaec",
    "text": "#eaf2ff",
    "value": "#e8c98a",
    "panel": "#0b1220"
  },
  "aegis": {
    "name": "Aegis Dynamics",
    "accent": "#5cbbd9",
    "bright": "#8ad6ee",
    "text": "#c6dee8",
    "value": "#efe077",
    "panel": "#070d11"
  },
  "crusader": {
    "name": "Crusader",
    "accent": "#0084dd",
    "bright": "#0be3f9",
    "text": "#c6dcef",
    "value": "#f2c766",
    "panel": "#0a1a3a"
  },
  "rsi": {
    "name": "RSI",
    "accent": "#8b90e9",
    "bright": "#aeb2f4",
    "text": "#e6e8f7",
    "value": "#f5983c",
    "panel": "#090914"
  },
  "kruger": {
    "name": "Kruger",
    "accent": "#5cdd90",
    "bright": "#8cedb1",
    "text": "#cde8d6",
    "value": "#f2d06a",
    "panel": "#060f0a"
  },
  "argo": {
    "name": "Argo",
    "accent": "#ff7a1a",
    "bright": "#ffe600",
    "text": "#fff2d9",
    "value": "#ffe600",
    "panel": "#171106",
    "secondary": "#ffe600"
  }
};

const THEME_SLOTS = ['accent', 'bright', 'text', 'value', 'panel'];
// What the plugin last reported about the resolved theme (Auto's ship is
// only known there): { source, id, name, manufacturer, roles } or null.
let pluginTheme = null;

// The Stream Deck app calls this global with the same five arguments it passes the plugin binary.
function connectElgatoStreamDeckSocket(inPort, inPropertyInspectorUUID, inRegisterEvent, inInfo, inActionInfo) {
  piUuid = inPropertyInspectorUUID;
  piPreviousContexts = [];
  try {
    registrationInfo = JSON.parse(inInfo);
  } catch (error) {
    registrationInfo = null;
  }

  const actionInfo = JSON.parse(inActionInfo);
  actionUuid = actionInfo.action;
  settings = (actionInfo.payload && actionInfo.payload.settings) || {};
  confirmedSettings = cloneJson(settings);
  normalizePressSettings(settings);

  buildColourControls(document);
  buildIconPickers(document);
  showSection();
  populatePickers();
  applySettings();
  bindInputs();
  bindGlobals();

  piPort = inPort;
  piRegisterEvent = inRegisterEvent;
  connectSocket();
  // Inputs are bound now: the shell keeps the panel hidden until
  // this, so a change can never be made in a stale/unbound panel
  // and silently dropped.
  tellShell('pi-ready', settings, null, { context: piUuid, globals: globalsOnly });
}

function connectSocket() {
  // In the Voidglass Touch shell the socket must be same-origin:
  // the shell is opened as http://localhost:<port> (launcher/printed
  // link), and a socket to 127.0.0.1 is a different host — the
  // session cookie (host-only, SameSite=Strict) is not sent and the
  // Origin does not match the Host, so the deck refused the upgrade
  // (403/401) and the panel sat at "Disconnected — reconnecting"
  // with every save unconfirmed (tester, 25 Dec 2026; the test matrix
  // used 127.0.0.1 for both, so it never saw this). Same-origin
  // works for localhost, 127.0.0.1, [::1] and any hostname alike.
  // In the Elgato app (file://) there is no origin host: keep the
  // app's own loopback socket exactly as upstream.
  const socket = new WebSocket(shellEmbedded && location.host
    ? (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/'
    : 'ws://127.0.0.1:' + piPort);
  websocket = socket;

  socket.onopen = () => {
    reconnectDelay = 1000;
    socket.send(JSON.stringify({ event: piRegisterEvent, uuid: piUuid }));
    socket.send(JSON.stringify({ event: 'getGlobalSettings', context: piUuid, id: 'inspector' }));
    // The ship/theme may have changed while disconnected, and a
    // same-context reconnect gets no fresh propertyInspectorDidAppear
    // push: ask the plugin for a fresh payload instead of trusting
    // the cleared pluginTheme.
    socket.send(JSON.stringify({
      event: 'sendToPlugin', action: actionUuid, context: piUuid,
      payload: { request_inspector_payload: true },
    }));
    // Anything changed while connecting/disconnected saves now, in
    // the order it was made (coalesced to the latest per event) —
    // except a global save: its snapshot was built against the
    // globals confirmed before the disconnect, and flushing it
    // before the fresh globals above arrive could flip Demo or
    // resurrect a passphrase changed meanwhile (audit H2). It is
    // held until didReceiveGlobalSettings lands on this socket,
    // then rebased onto the fresh truth (flushHeldGlobalSave).
    const queued = pendingSaves;
    pendingSaves = [];
    for (const payload of queued) {
      if (payload.event === 'setGlobalSettings') {
        pendingSaves.push(payload);
        awaitingFreshGlobalsSocket = socket;
      } else {
        socket.send(JSON.stringify(payload));
      }
    }
    // Sent is not saved: the footer says so until the deck's
    // acknowledgement lands. An unacknowledged save from before a
    // disconnect is resent (same settings, idempotent).
    if (awaitingAck && !queued.some((payload) => payload.event === 'setSettings')) {
      const snapshot = JSON.parse(JSON.stringify(settings));
      lastSentSettings = JSON.stringify(snapshot);
      awaitingAck = lastSentSettings;
      tellShell('pi-save', snapshot, awaitingSeq);
      socket.send(JSON.stringify({ event: 'setSettings', context: piUuid, payload: snapshot, voidglass_save_seq: awaitingSeq, voidglass_save_id: saveId(awaitingSeq) }));
    }
    // Same for an unacknowledged global save from before a
    // disconnect: resent under the same sequence, but only after
    // fresh globals arrive and it is rebased (above).
    if (awaitingGlobalAck && !queued.some((payload) => payload.event === 'setGlobalSettings')) {
      awaitingFreshGlobalsSocket = socket;
    }
    if (sectionMatched) {
      setStatus(awaitingAck || awaitingGlobalAck || queued.length ? 'Connected — saving…' : '');
    }
  };

  socket.onmessage = (message) => {
    let event;
    try {
      event = JSON.parse(message.data);
    } catch (error) {
      return;
    }
    handle(event);
  };

  socket.onclose = () => {
    if (websocket !== socket) {
      return;
    }
    websocket = null;
    // What the plugin last reported describes a ship that may no
    // longer be current: drop it so the label says "waiting" rather
    // than naming a stale manufacturer until the reconnect's fresh
    // payload lands.
    pluginTheme = null;
    renderThemeControls();
    renderColourControls();
    setStatus('Disconnected — reconnecting… changes are kept and will save when it reconnects.');
    later(connectSocket, reconnectDelay);
    reconnectDelay = Math.min(reconnectDelay * 2, 5000);
  };
  socket.onerror = () => {
    if (websocket === socket) {
      setStatus('Connection failed — reconnecting… changes are kept and will save when it reconnects.');
    }
  };
}

function handle(event) {
  switch (event.event) {
    case 'didReceiveGlobalSettings': {
      // A stale echo older than the confirmed generation
      // (delayed/replayed broadcast) adopts nothing and does
      // not flush a held save against regressed truth (M01).
      const incomingGeneration = globalsGenerationOf(
        event.payload && event.payload.settings);
      if (incomingGeneration !== null
        && lastConfirmedGlobalsGeneration !== null
        && incomingGeneration < lastConfirmedGlobalsGeneration) {
        break;
      }
      const incoming = extractGlobalsGeneration(
        (event.payload && event.payload.settings) || {});
      // An external reset supersedes debounced picks it removed;
      // cancel them before adopting, while the local copy they were
      // picked against is still here to compare.
      const clean = redactedGlobals(incoming);
      cancelThemePicksSupersededBy(clean);
      const externalChange = !sameGlobals(clean, lastConfirmedGlobals || {});
      if (externalChange) globalsGeneration++;
      // Only a genuinely newer external state supersedes an
      // unknown-outcome save's late ack; an echo of the confirmed
      // globals does not. A definite refusal is never superseded
      // by external content (round 3 M1): a second writer landing
      // identical globals makes those globals the truth, but it
      // does not un-refuse this panel's save.
      if (failedGlobalSave && failedGlobalSave.outcome === 'unknown'
        && externalChange) failedGlobalSave.superseded = true;
      // H5: confirmed fields adopt the external globals; fields in
      // a pending save (local differs from confirmed) keep their
      // pending value instead of being reverted by an old echo.
      // First arrival has no confirmed base: adopt wholesale.
      globalSettings = lastConfirmedGlobals && globalSettings
        ? mergeExternal(lastConfirmedGlobals, globalSettings, clean)
        : clean;
      lastConfirmedGlobals = cloneJson(clean);
      applyGlobalSettings();
      // Round 3 M1: identical globals from a second writer must
      // not erase a definite refusal — not in this footer, and
      // not in the shell header, which may have content-matched
      // the second writer's landing. Re-assert the bound refusal
      // (same save id, kind and context) so the shell can hold
      // Not saved against its refused record.
      if (failedGlobalSave && failedGlobalSave.outcome === 'refused'
        && !awaitingGlobalAck
        && sameGlobals(clean, JSON.parse(failedGlobalSave.settings))) {
        if (!awaitingAck) {
          setStatus('Not saved: ' + (failedGlobalSave.why
            || 'the deck refused the save'));
        }
        tellShellGlobal('pi-global-refused',
          JSON.parse(failedGlobalSave.settings), failedGlobalSave.seq,
          failedGlobalSave.passphraseChanged, 'refused');
      }
      // Fresh truth is merged: a global save held across the
      // reconnect may flush now, rebased (or refused on conflict).
      if (awaitingFreshGlobalsSocket && websocket === awaitingFreshGlobalsSocket) {
        awaitingFreshGlobalsSocket = null;
        flushHeldGlobalSave(clean);
      }
      break;
    }

    case 'didReceiveSettings': {
      const incoming = (event.payload && event.payload.settings) || {};
      // H5 three-way merge: confirmed is the base, local carries
      // pending-save and dirty debounced fields. An external change
      // to a confirmed field is adopted; a pending/dirty field is
      // never reverted by the external value (or by an echo of the
      // old confirmed state), and a local deletion stays deleted.
      // Confirmed advances to the external truth either way, so a
      // later refusal reverts to it, not to the stale base.
      const base = confirmedSettings || {};
      // As with globals: external content supersedes only an
      // unknown outcome's late ack, never a definite refusal
      // (round 3 M1).
      if (failedSave && failedSave.outcome === 'unknown'
        && !sameSettings(incoming, base)) {
        failedSave.superseded = true;
      }
      settings = mergeExternal(base, localSettingsWithDirty(), incoming);
      // Dirty values live in their controls until they fire; do
      // not bake them into settings early (an unrelated save must
      // not carry a half-typed label), but keep them on screen.
      for (const key of dirtyFields.keys()) {
        // Settings holds the truth until the dirty edit fires: the
        // pending save's sent value, else the external value.
        const truth = awaitingAck ? JSON.parse(awaitingAck) : incoming;
        if (hasKey(truth, key)) settings[key] = cloneJson({ v: truth[key] }).v;
        else delete settings[key];
      }
      confirmedSettings = cloneJson(incoming);
      normalizePressSettings(settings);
      // Rebuilt, not just reapplied: a binding that arrives here and is not in the current list
      // needs the same rescue an already-loaded one gets, or the picker blanks (`preserveBinding`).
      populateActionPicker(liveActions);
      applySettings();
      restoreDirtyFields();
      // Round 3 M1, per-key twin of the globals re-assertion
      // above: a second writer landing settings identical to a
      // definitely refused save adopts them as the truth but
      // must not erase the refusal in footer or shell header.
      if (failedSave && failedSave.outcome === 'refused'
        && !awaitingAck
        && sameSettings(incoming, JSON.parse(failedSave.settings))) {
        if (!awaitingGlobalAck) {
          setStatus('Not saved: ' + (failedSave.why
            || 'the deck refused the save'));
        }
        tellShell('pi-refused', JSON.parse(failedSave.settings),
          failedSave.seq, { outcome: 'refused' });
      }
      break;
    }

    case 'voidglassSettingsSaved': {
      const payload = event.payload || {};
      const acked = payload.settings || {};
      // The deck may heal a missing binding before persisting, so
      // the acked settings can legitimately differ from what was
      // sent: only the strict identity check binds this healed
      // outcome to the save in flight — never content equality,
      // never a missing sequence/id (round 3 H3/L3).
      const bound = Boolean(awaitingAck && lastSentSettings
        && saveOutcomeBound(payload, awaitingSeq, 'settings'));
      // A late ack bound to the save already told Not saved (its
      // retry landed after the final timeout): reconcile to Saved
      // and tell the shell, bound to that save — never leave a false
      // Not saved, and never let an unrelated ack flip the warning.
      // Only an outcome-unknown save can reconcile late (M5): an
      // explicit refusal is final, so a contradictory late ack for
      // it settles nothing. The same identity check applies.
      const lateBound = !bound && Boolean(failedSave
        && failedSave.outcome === 'unknown'
        && saveOutcomeBound(payload, failedSave.seq, 'settings'));
      if (bound || lateBound) {
        const seq = bound ? awaitingSeq : failedSave.seq;
        const superseded = lateBound && failedSave.superseded;
        if (lateBound) lastSentSettings = failedSave.settings;
        // Adopt the healed settings as the persisted truth, field
        // by field: a field changed locally since sending (pending
        // newer edit or dirty) keeps its local value; a field the
        // deck healed or deleted takes the acked truth. A late ack
        // superseded by a newer external state settles the shell
        // but does not overwrite that state in the panel.
        const sent = JSON.parse(lastSentSettings);
        if (!superseded) {
          settings = mergeExternal(sent, settings, acked);
          confirmedSettings = cloneJson(acked);
          normalizePressSettings(settings);
          populateActionPicker(liveActions);
          applySettings();
          restoreDirtyFields();
        }
        lastSentSettings = JSON.stringify(acked);
        awaitingAck = null;
        awaitingSeq = null;
        failedSave = null;
        ackRetried = false;
        cancelLater(ackTimer);
        dropQueuedSave(seq);
        setStatus('Saved ✓');
        tellShell('pi-saved', acked, seq);
      }
      // An acknowledgement for an earlier save while a newer one is
      // in flight leaves "Saving…" up: only the latest counts.
      break;
    }

    case 'voidglassSettingsRefused': {
      const payload = event.payload || {};
      // Only a refusal strictly bound to the save still in flight
      // settles it — or, arriving late, to the save that timed
      // out unknown, which it resolves to a definite Not saved
      // (round 3 L3). A stale refusal (an earlier save refused
      // after a newer one was sent, or a duplicate after the ack)
      // must not cancel the newer save's tracking or flip a saved
      // panel to "Not saved" — its acknowledgement is still
      // coming. Content, a missing sequence/id, or a wrong id
      // settle nothing.
      const bound = Boolean(awaitingAck
        && saveOutcomeBound(payload, awaitingSeq, 'settings'));
      const lateBound = !bound && Boolean(failedSave
        && failedSave.outcome === 'unknown'
        && saveOutcomeBound(payload, failedSave.seq, 'settings'));
      if (!bound && !lateBound) {
        break;
      }
      const refusedJson = bound ? awaitingAck : failedSave.settings;
      const refused = JSON.parse(refusedJson);
      const seq = bound ? awaitingSeq : failedSave.seq;
      const why = payload.why || 'the deck refused the save';
      failedSave = { seq, settings: refusedJson, outcome: 'refused', why };
      dropQueuedSave(seq);
      if (bound) {
        awaitingAck = null;
        awaitingSeq = null;
        ackRetried = false;
        cancelLater(ackTimer);
      }
      // H5: a refused save reverts its fields to the confirmed
      // settings (or the authoritative current the refusal carries,
      // when the deck sends one), keeping fields changed since.
      // Leaving it on screen let the next unrelated save persist
      // the refused change for real.
      revertSettings(refused,
        payload.current && typeof payload.current === 'object' ? payload.current : null);
      setStatus('Not saved: ' + why);
      tellShell('pi-refused', refused, seq, { outcome: 'refused' });
      break;
    }

    case 'voidglassGlobalsSaved': {
      const payload = event.payload || {};
      const ackGeneration = globalsGenerationOf(payload.settings);
      const acked = redactedGlobals(
        extractGlobalsGeneration(payload.settings || {}));
      // Bound to the global save in flight by the strict identity
      // check (content alone cannot tell two identical saves
      // apart, and every content comparison here is
      // passphrase-blind); a late ack bound the same way to the
      // save that timed out unknown reconciles it. A missing
      // sequence/id or a wrong id certifies nothing, passphrase
      // change or not (round 3 H3).
      const bound = Boolean(awaitingGlobalAck
        && saveOutcomeBound(payload, awaitingGlobalSeq, 'globals'));
      const lateBound = !bound && Boolean(failedGlobalSave
        && failedGlobalSave.outcome === 'unknown'
        && saveOutcomeBound(payload, failedGlobalSave.seq, 'globals'));
      if (bound || lateBound) {
        const seq = bound ? awaitingGlobalSeq : failedGlobalSave.seq;
        const passphraseChanged = bound
          ? awaitingGlobalPassphraseChanged : failedGlobalSave.passphraseChanged;
        // The retained intent, pending or timed out alike: the
        // field-outcome check below must not depend on whether
        // the ack beat the final timeout (round 3 H3 — a late
        // stripped passphrase ack used to read Saved).
        const sentGlobals = JSON.parse(
          bound ? awaitingGlobalAck : failedGlobalSave.settings);
        // The deck stripped this save's demo_mode/passphrase
        // because its snapshot was built against an older globals
        // generation (changed elsewhere in between): the rest
        // saved, but the stripped change did not, and claiming
        // Saved for it would be a lie. Adopt the acked truth and
        // report Not saved for that change.
        const strippedConflict = strippedSaveConflict(
          payload, sentGlobals, passphraseChanged, acked);
        awaitingGlobalAck = null;
        awaitingGlobalSeq = null;
        awaitingGlobalBase = null;
        awaitingGlobalPassphraseChanged = false;
        pendingPassphraseChange = null;
        clearAwaitingGlobalWire();
        // Old ack (M01): bound to this save, so it settles the
        // claim, but its snapshot predates external truth the
        // panel already confirmed (own write, then an external
        // change, then the delayed ack — or a replay of it).
        // Adopting it would regress confirmed globals and force
        // its demo/passphrase_set over the external change; an
        // incidental external field must survive. Settle only.
        const oldAck = ackGeneration !== null
          && lastConfirmedGlobalsGeneration !== null
          && ackGeneration < lastConfirmedGlobalsGeneration;
        const superseded = oldAck
          || (lateBound && failedGlobalSave && failedGlobalSave.superseded);
        failedGlobalSave = null;
        globalAckRetried = false;
        cancelLater(globalAckTimer);
        dropQueuedGlobalSave(seq);
        if (!superseded) {
          // Adopt healed/normalised fields the user has not changed
          // since sending; keep newer local fields. A late ack for
          // an unknown-outcome save re-adopts the landed globals
          // over the reverted panel the same way.
          const base = bound ? sentGlobals : (lastConfirmedGlobals || {});
          globalSettings = mergeExternal(base, globalSettings || {}, acked);
          // Demo and passphrase state are the deck's truth after
          // an ack, never a stale local copy: a stripped save
          // must not leave its demo/passphrase state on screen
          // for the next save to ride in on.
          if (hasKey(acked, 'demo_mode')) globalSettings.demo_mode = acked.demo_mode;
          if (hasKey(acked, 'passphrase_set')) {
            globalSettings.passphrase_set = acked.passphrase_set;
          }
          delete globalSettings.passphrase;
          lastConfirmedGlobals = cloneJson(acked);
          applyGlobalSettings();
        }
        if (strippedConflict) {
          failedGlobalSave = {
            seq, settings: JSON.stringify(sentGlobals),
            passphraseChanged, outcome: 'refused',
            why: 'Demo or the passphrase changed elsewhere; '
              + 'the other settings saved. Change it again to retry.',
          };
          setStatus('Not saved: Demo or the passphrase changed elsewhere; '
            + 'the other settings saved. Change it again to retry.');
          tellShellGlobal('pi-global-refused', acked, seq,
            passphraseChanged, 'refused');
        } else {
          setStatus('Saved ✓');
          tellShellGlobal('pi-global-saved', acked, seq, passphraseChanged);
        }
      }
      break;
    }

    case 'voidglassGlobalsRefused': {
      const payload = event.payload || {};
      // Only a refusal strictly bound to the global save in
      // flight settles it — or, arriving late, to the save that
      // timed out unknown, resolving it to a definite Not saved
      // (round 3 L3). A stale refusal leaves the newer save's
      // ack tracking; content, a missing sequence/id, or a wrong
      // id settle nothing.
      const bound = Boolean(awaitingGlobalAck
        && saveOutcomeBound(payload, awaitingGlobalSeq, 'globals'));
      const lateBound = !bound && Boolean(failedGlobalSave
        && failedGlobalSave.outcome === 'unknown'
        && saveOutcomeBound(payload, failedGlobalSave.seq, 'globals'));
      if (!bound && !lateBound) {
        break;
      }
      const refusedJson = bound ? awaitingGlobalAck : failedGlobalSave.settings;
      const refused = JSON.parse(refusedJson);
      const seq = bound ? awaitingGlobalSeq : failedGlobalSave.seq;
      const passphraseChanged = bound
        ? awaitingGlobalPassphraseChanged : failedGlobalSave.passphraseChanged;
      const why = payload.why || 'the deck refused the save';
      failedGlobalSave = {
        seq, settings: refusedJson, passphraseChanged,
        outcome: 'refused', why,
      };
      dropQueuedGlobalSave(seq);
      if (bound) {
        awaitingGlobalAck = null;
        awaitingGlobalSeq = null;
        awaitingGlobalBase = null;
        awaitingGlobalPassphraseChanged = false;
        pendingPassphraseChange = null;
        clearAwaitingGlobalWire();
        globalAckRetried = false;
        cancelLater(globalAckTimer);
      }
      // Revert to the authoritative globals the deck still holds
      // (echoed in the refusal), or the last it confirmed: leaving
      // the refused change in the local copy showed it as current
      // and let the next unrelated save persist it for real.
      revertGlobalSettings(payload.current, refused);
      setStatus('Not saved: ' + why);
      tellShellGlobal('pi-global-refused', refused, seq, passphraseChanged, 'refused');
      break;
    }

    // The plugin's answer to `propertyInspectorDidAppear`: the live ListTriggerableActions result
    // so the picker reflects the connected game version, and the allowlist drift.
    //
    // `source` is what distinguishes "the game answered with nothing" from "there is no game".
    // Testing `payload.actions` alone would collapse the two, and an empty live list would then
    // silently show the bundled one as though it were current.
    case 'sendToPropertyInspector':
      onPluginMessage(event.payload || {});
      break;

    // The plugin died or is restarting (the shell's notice): its
    // resolved-theme report describes a ship that may no longer be
    // current, so the Current label waits for a fresh report
    // instead of naming the last ship under Auto indefinitely.
    case 'voidglassThemeCleared':
      pluginTheme = null;
      renderThemeControls();
      renderColourControls();
      break;

    // A settings rebind rotated this slot's plugin context
    // (round3 B1). Adopt the new context in place — no panel
    // reload, so an in-flight save, debounced edits and focus
    // survive — and re-register on the same socket so the
    // deck routes later saves under the new identity. Only a
    // rotation naming the context this panel currently holds
    // (or one it held) is ours; anything else is stale.
    case 'voidglassContextRotated': {
      const payload = event.payload || {};
      const next = payload.context;
      const previous = payload.previous_context;
      if (!next || next === piUuid) break;
      if (previous !== piUuid && !piPreviousContexts.includes(previous)) break;
      if (piUuid && !piPreviousContexts.includes(piUuid)) {
        piPreviousContexts.push(piUuid);
        if (piPreviousContexts.length > 16) piPreviousContexts.shift();
      }
      piUuid = next;
      for (const queued of pendingSaves) {
        if (queued && typeof queued === 'object') queued.context = next;
      }
      if (websocket && websocket.readyState === 1 && piRegisterEvent) {
        websocket.send(JSON.stringify({ event: piRegisterEvent, uuid: piUuid }));
      }
      break;
    }

    default:
      break;
  }
}

function onPluginMessage(payload) {
  if (payload.source !== 'live' && payload.source !== 'none') {
    // Not one of ours. A future message type must not be able to blank the picker.
    return;
  }
  // `none` means the session went away, so the bundled list takes over again rather than a list
  // that described a game which is no longer running.
  if (payload.theme && typeof payload.theme === 'object') {
    pluginTheme = payload.theme;
    renderThemeControls();
    renderColourControls();
  } else if (payload.theme === null) {
    pluginTheme = null;
    renderThemeControls();
    renderColourControls();
  }
  showPassphraseRefused(payload.passphrase_refused);
  showPassphraseSource(payload.passphrase_source);
  if (Array.isArray(payload.installed_decks) && globalSettings !== null) {
    // The plugin owns this key; keeping it here stops a later save from dropping it.
    globalSettings.installed_decks = payload.installed_decks;
  }
  liveActions =
    payload.source === 'live' && Array.isArray(payload.actions) ? payload.actions : null;
  actionDrift = payload.drift || null;
  populateActionPicker(liveActions);
  applySettings();
  renderDrift();
}

function send(payload) {
  if (websocket && websocket.readyState === WebSocket.OPEN) {
    websocket.send(JSON.stringify(payload));
    if (payload.event === 'setGlobalSettings' &&
        payload.voidglass_save_seq === awaitingGlobalSeq) {
      awaitingGlobalWire = JSON.parse(JSON.stringify(payload));
      awaitingGlobalSent = true;
    }
    return true;
  }
  // Not connected yet (or dropped): never silently discard a save.
  // Queue the latest payload per event; connectSocket flushes them
  // after re-registering. Reads (getGlobalSettings) are re-sent on
  // connect, so they are not queued.
  if (['setSettings', 'setGlobalSettings', 'sendToPlugin'].includes(payload.event)) {
    pendingSaves = pendingSaves.filter((queued) => queued.event !== payload.event);
    pendingSaves.push(payload);
    setStatus('Connecting… this change will save as soon as the inspector connects.');
  }
  return false;
}

function saveSettings() {
  normalizePressSettings(settings);
  if (dangerousAction(settings.action_name)) settings.hold_to_confirm = true;
  const snapshot = JSON.parse(JSON.stringify(settings));
  lastSentSettings = JSON.stringify(snapshot);
  awaitingAck = lastSentSettings;
  awaitingSeq = ++saveSeq;
  ackRetried = false;
  failedSave = null;
  if (shellEmbedded) setStatus('Saving…');
  tellShell('pi-save', snapshot, awaitingSeq);
  armAckTimer();
  send({ event: 'setSettings', context: piUuid, payload: snapshot, voidglass_save_seq: awaitingSeq, voidglass_save_id: saveId(awaitingSeq) });
}

function setStatus(text) {
  const bar = document.getElementById('status-bar');
  bar.textContent = text;
  bar.hidden = text === '';
}

// -------------------------------------------------------------------------------------------
// Sections
// -------------------------------------------------------------------------------------------

function showSection() {
  sectionMatched = false;
  for (const section of document.querySelectorAll('section[data-action]')) {
    const visible = sameAction(section.dataset.action);
    section.hidden = !visible;
    sectionMatched = sectionMatched || visible;
  }
  if (!sectionMatched) {
    setStatus('No settings for ' + actionUuid + '.');
  }

  // The death tint is a keypad-key feature; an encoder's or the Game key's inspector does not
  // show its plugin-wide setting.
  const global = document.getElementById('global-settings');
  if (global) {
    const section = currentSection();
    global.hidden = !(section && section.querySelector('[data-setting="dead_tint"]'));
  }
}

function currentSection() {
  return [...document.querySelectorAll('section[data-action]')].find((section) =>
    sameAction(section.dataset.action)
  ) || null;
}

// Stream Deck 7.5 lowercases action UUIDs, so they are compared without regard to case.
function sameAction(uuid) {
  return typeof uuid === 'string' && typeof actionUuid === 'string'
    && uuid.toLowerCase() === actionUuid.toLowerCase();
}

// -------------------------------------------------------------------------------------------
// Pickers
// -------------------------------------------------------------------------------------------

function fieldLabel(field) {
  return field.unit ? field.long_label + ' (' + field.unit + ')' : field.long_label;
}

function option(value, label, disabled) {
  const element = document.createElement('option');
  element.value = value;
  element.textContent = label;
  if (disabled) {
    element.disabled = true;
  }
  return element;
}

function populatePickers() {
  const section = currentSection();
  if (!section) {
    return;
  }

  // `all` includes ReadOnly; `writable` is the intersection of the display set and the
  // trigger set, which is what a state-toggle has to be.
  for (const select of section.querySelectorAll('[data-fields]')) {
    const fields = window.SC_FIELDS.filter(
      (field) => select.dataset.fields === 'all' || field.access !== 'ReadOnly'
    );
    fields.sort((a, b) => fieldLabel(a).localeCompare(fieldLabel(b)));
    for (const field of fields) {
      select.appendChild(option(field.id, fieldLabel(field)));
    }
  }

  for (const select of section.querySelectorAll('[data-annunciators]')) {
    for (const system of ANNUNCIATORS) {
      select.appendChild(option(system.id, system.label));
    }
  }

  populateActionPicker(liveActions);
}

// `actions` is the live [{name, category}] list from the plugin, or null when none has arrived.
// Live wins; the build-time snapshot is consulted only for null.
//
// Whatever the key is already bound to stays selectable either way — see `preserveBinding`.
// Every action picker in the open section: the trigger's own, and the `data-actions` pickers of
// the keys whose press can be given an action. Each stores under its own `data-setting`.
function populateActionPicker(actions) {
  const section = currentSection();
  if (!section) {
    return;
  }
  const pickers = [...section.querySelectorAll('[data-actions]')];
  const trigger = section.querySelector('#trigger-action');
  if (trigger && !pickers.includes(trigger)) {
    pickers.push(trigger);
  }
  for (const select of pickers) {
    fillActionPicker(select, actions);
  }
}

function fillActionPicker(select, actions) {
  const key = select.dataset.setting;
  const hint = document.getElementById(select.id + '-hint') || { textContent: '' };
  select.textContent = '';

  // Fall back to the build-time snapshot of actions.toml. Without this the picker
  // is unusable with the game closed — the key cannot be bound at all, so the trigger action is
  // dead on arrival for anyone configuring their deck before launching.
  let usingFallback = false;
  if (!actions) {
    actions = window.SC_ACTIONS || null;
    usingFallback = actions !== null;
  }

  if (!actions) {
    if (settings[key]) {
      select.appendChild(option(settings[key], settings[key]));
    } else {
      select.appendChild(option('', 'Waiting for the game…', true));
    }
    hint.textContent = 'Start the game to list its actions.';
    return;
  }

  const byCategory = new Map();
  for (const action of actions) {
    if (!byCategory.has(action.category)) {
      byCategory.set(action.category, []);
    }
    byCategory.get(action.category).push(action);
  }

  // An optional picker starts on nothing chosen, so opening the inspector cannot bind an action.
  if (select.dataset.actions === 'optional') {
    select.appendChild(option('', 'Choose an action…'));
  } else if (select.dataset.actions === 'nothing') {
    select.appendChild(option('none', 'Nothing'));
  }

  const grouped = [...byCategory].sort((a, b) => a[0].localeCompare(b[0]));
  for (const [category, members] of grouped) {
    const group = document.createElement('optgroup');
    group.label = category;
    const byName = [...members].sort((a, b) => a.name.localeCompare(b.name));
    for (const action of byName) {
      group.appendChild(option(action.name, action.name));
    }
    select.appendChild(group);
  }

  const preserved = preserveBinding(select, actions, settings[key]);
  hint.textContent = usingFallback
    ? actions.length + ' actions from the bundled list. Start the game for its own list.'
    : actions.length + ' actions from the running game.';
  if (preserved) {
    hint.textContent +=
      ' Kept ' + preserved + ', which is not in this list.';
  }
}

// Keep a binding the list does not contain.
//
// A <select> silently deselects a value it has no <option> for, and the next change to any other
// control on the panel would then save the blank back over the binding. That must not happen just
// because the inspector was opened: the game the key was configured against may be a patch behind
// or a patch ahead, and either way the action is the user's, not ours to drop. Returns the name if
// one had to be rescued, so the hint can say why an unfamiliar entry is in the list.
function preserveBinding(select, actions, bound) {
  if (!bound || actions.some((action) => action.name === bound)) {
    return null;
  }
  const group = document.createElement('optgroup');
  group.label = 'Not offered by this game';
  group.appendChild(option(bound, bound));
  select.insertBefore(group, select.firstChild);
  return bound;
}

// The allowlist drift between actions.toml and the live list from the game.
//
// The two directions are not symmetrical and are not presented as though they were. Actions the
// game has that we do not are informational — today that is ~101 of 111 by design, actions.toml
// being a deliberate seed — and cannot break anything, because the picker never offers them. The
// reverse is the one that costs the user a key: it is listed, bindable, and answers UNKNOWN_ACTION
// when pressed.
function renderDrift() {
  const block = document.getElementById('drift');
  if (!block) {
    return;
  }
  const missing = (actionDrift && actionDrift.missing_from_game) || [];
  const unknown = (actionDrift && actionDrift.unknown_to_plugin) || [];

  const danger = document.getElementById('drift-missing');
  danger.hidden = missing.length === 0;
  if (missing.length > 0) {
    danger.textContent =
      missing.length +
      ' action(s) this plugin offers are missing from the running game. A key bound to one will ' +
      'do nothing when pressed: ' +
      missing.join(', ');
  }

  const notice = document.getElementById('drift-unknown');
  notice.hidden = unknown.length === 0;
  if (unknown.length > 0) {
    notice.textContent =
      'The game offers ' +
      unknown.length +
      ' action(s) this plugin has no bundled artwork or label for. They are selectable above.';
  }

  block.hidden = missing.length === 0 && unknown.length === 0;
}

// -------------------------------------------------------------------------------------------
// Settings <-> inputs
// -------------------------------------------------------------------------------------------

// H3: "Nothing" is an explicit disabled press, stored as
// press_kind "none" with press_action/press_keys cleared. It must
// never be stored as an absent kind beside a stale press_action:
// a lone press_action is legacy shortcut residue (the plugin and
// the shell both require an explicit press_kind "game"), so the
// panel deletes it rather than promoting it to a game press.
// Keyboard shortcuts are not offered at all (B3): a legacy
// press_kind/turn_kind "keys" is neutralised to Nothing/default
// and its shortcut fields are cleared on the next save.
function ensureNothingOption(select) {
  if (select && select.options
    && ![...select.options].some((item) => item.value === 'none')) {
    select.appendChild(option('none', 'Nothing'));
  }
}
function normalizePressSettings(target, changedKey) {
  if (!target || typeof target !== 'object') return;
  const section = currentSection();
  if (!section) return;
  const clean = (key) => {
    if (typeof target[key] === 'string') {
      target[key] = target[key].trim();
      if (target[key] === '') delete target[key];
    } else if (target[key] !== undefined && typeof target[key] !== 'string') {
      delete target[key];
    }
  };
  const kindSelect = section.querySelector('[data-setting="press_kind"]');
  if (kindSelect) {
    ['press_kind', 'press_action', 'press_keys'].forEach(clean);
    const hasNothing = kindSelect.options
      && [...kindSelect.options].some((item) => item.value === 'none');
    const disable = () => {
      if (hasNothing) target.press_kind = 'none';
      else delete target.press_kind;
      delete target.press_action;
      delete target.press_keys;
    };
    if (target.press_kind === 'keys') {
      disable();  // legacy keyboard shortcut: neutralised (B3)
    } else if (target.press_kind === 'none') {
      delete target.press_action;
      delete target.press_keys;
      ensureNothingOption(kindSelect);
    } else if (target.press_kind === 'game') {
      delete target.press_keys;
      if (!target.press_action && changedKey === 'press_action') disable();
    } else if (target.press_kind === 'reconnect') {
      delete target.press_action;
      delete target.press_keys;
    } else if (target.press_kind !== undefined) {
      disable();  // unknown kind fires nothing; say so explicitly
    } else {
      // Absent kind (including the user choosing the default):
      // a lone press_action is deleted, never promoted to game.
      disable();
    }
  }
  const turnSelect = section.querySelector('[data-setting="turn_kind"]');
  if (turnSelect) {
    ['turn_kind', 'turn_right_action', 'turn_left_action',
      'turn_right_keys', 'turn_left_keys'].forEach(clean);
    const clearTurnKeys = () => {
      delete target.turn_right_keys;
      delete target.turn_left_keys;
    };
    if (target.turn_kind === 'keys') {
      delete target.turn_kind;
      delete target.turn_right_action;
      delete target.turn_left_action;
      clearTurnKeys();
    } else if (target.turn_kind === 'none') {
      delete target.turn_right_action;
      delete target.turn_left_action;
      clearTurnKeys();
      ensureNothingOption(turnSelect);
    } else if (target.turn_kind === 'game') {
      clearTurnKeys();
      if (!target.turn_right_action && !target.turn_left_action
        && (changedKey === 'turn_right_action' || changedKey === 'turn_left_action')) {
        delete target.turn_kind;
      }
    } else if (target.turn_kind !== undefined) {
      delete target.turn_kind;
      delete target.turn_right_action;
      delete target.turn_left_action;
      clearTurnKeys();
    } else {
      // Absent kind: lone turn actions are deleted, never
      // promoted to a game turn.
      delete target.turn_right_action;
      delete target.turn_left_action;
      clearTurnKeys();
    }
  }
}

// L1: the four dangerous actions always hold to confirm. The
// checkbox shows checked and locked for them; an explicit
// hold_to_confirm false in stored settings cannot unlock it.
const DANGEROUS_ACTIONS = new Set([
  'v_eject', 'v_emergency_exit', 'v_self_destruct', 'v_jettison_volatile_cargo',
]);
function dangerousAction(name) {
  if (!name) return false;
  if (DANGEROUS_ACTIONS.has(name)) return true;
  const entry = (liveActions || []).find((action) => action.name === name)
    || (window.SC_ACTIONS || []).find((action) => action.name === name);
  return Boolean(entry && entry.hold_to_confirm);
}
function updateDangerousHold() {
  const box = document.getElementById('trigger-hold');
  if (!box) return;
  const danger = dangerousAction(settings.action_name);
  if (danger) {
    settings.hold_to_confirm = true;
    box.checked = true;
    box.disabled = true;
  } else {
    box.disabled = false;
  }
  const hint = document.getElementById('trigger-hold-hint');
  if (hint) {
    hint.textContent = danger
      ? 'This action always needs a 1.5 s hold, so a bumped key does nothing.'
      : 'For eject and self destruct, so a bumped key does nothing.';
  }
}

function applySettings() {
  const section = currentSection();
  if (!section) {
    return;
  }
  for (const input of section.querySelectorAll('[data-setting]')) {
    if (input.dataset.colour !== undefined || input.dataset.iconPicker !== undefined) {
      continue;
    }
    const value = settings[input.dataset.setting];
    // Some defaults depend on whether there is a background — a gauge's face starts see-through
    // over one — and the control has to show what the plugin will actually do.
    const fallback =
      settings.background && input.dataset.defaultWithBackground !== undefined
        ? input.dataset.defaultWithBackground
        : input.dataset.default;
    if (input.type === 'checkbox') {
      input.checked = value === undefined ? fallback === 'true' : value === true;
    } else if (input.multiple) {
      const selected = new Set(Array.isArray(value) ? value : []);
      for (const item of input.options) {
        item.selected = selected.has(item.value);
      }
    } else if (value !== undefined) {
      input.value = shownValue(input, String(value));
    } else if (fallback !== undefined) {
      input.value = fallback;
    } else if (hasDefaultOption(input)) {
      // A <select> on its '' option is "the default". A picker without one — the action and
      // field pickers — is left alone, as it always was.
      input.value = '';
    }
  }
  updateOutputs(section);
  updateVisibility(section);
  updateDangerousHold();
  renderColourControls();
  renderIconPickers();
}

// A control lists one option for saved values that mean the same:
// `data-same="saved:shown"`, with `;` between pairs when several
// saved values show as one option (the removed Audimat Mono names
// show as Saira Condensed, the '' option). The saved value itself is
// left untouched until the user picks something else.
function shownValue(input, value) {
  if (input.dataset.same === undefined) {
    return value;
  }
  for (const pair of input.dataset.same.split(';')) {
    const [saved, shown] = pair.split(':');
    if (value === saved) {
      return shown;
    }
  }
  return value;
}

function bindInputs() {
  const section = currentSection();
  if (!section) {
    return;
  }
  for (const input of section.querySelectorAll('[data-setting]')) {
    if (input.dataset.colour !== undefined || input.dataset.iconPicker !== undefined) {
      continue;
    }
    const save = () => {
      dirtyFields.delete(input.dataset.setting);
      const value = readInput(input);
      if (value === undefined) {
        delete settings[input.dataset.setting];
      } else {
        settings[input.dataset.setting] = value;
      }
      // H3/L1 press and dangerous-hold invariants ride the same
      // save that changed them, never a later one.
      normalizePressSettings(settings, input.dataset.setting);
      if (input.dataset.setting === 'action_name' && dangerousAction(settings.action_name)) {
        settings.hold_to_confirm = true;
      }
      if (input.dataset.setting === 'hold_to_confirm' && dangerousAction(settings.action_name)) {
        settings.hold_to_confirm = true;
      }
      if (input.dataset.setting === 'zones' && value === 'custom') {
        prefillZones();
        applySettings();
        restoreDirtyFields();
      }
      updateVisibility(section);
      updateDangerousHold();
      saveSettings();
    };
    input.addEventListener('change', save);
    if (input.type === 'range') {
      // The number beside a slider follows the drag, and the setting
      // saves live (debounced) so the key previews while sliding,
      // not only on release.
      let pending = null;
      input.addEventListener('input', () => {
        updateOutputs(section);
        // Dirty until the debounce fires (H5): an external update
        // in the window must not revert the slider being dragged.
        dirtyFields.set(input.dataset.setting,
          { input, value: readInput(input), rawValue: input.value });
        cancelDebounce(pending);
        pending = debounceSave(save, 200);
      });
    }
    if (['text', 'number', 'search'].includes(input.type)) {
      // Labels and other text save as they are typed (debounced),
      // like the Elgato inspector: waiting for blur/Enter left the
      // key unchanged while the panel showed the new label, which
      // read as "settings don't apply".
      let pending = null;
      input.addEventListener('input', () => {
        dirtyFields.set(input.dataset.setting,
          { input, value: readInput(input), rawValue: input.value });
        cancelDebounce(pending);
        pending = debounceSave(save, 250);
      });
    }
  }

  // The file picker is a helper for the text field beside it, not a setting of its own: what is
  // saved is the path, so a path can also be typed or pasted, and a bundled image named relative
  // to the plugin.
  for (const button of section.querySelectorAll('[data-pick]')) {
    button.addEventListener('click', () => {
      const picker = document.getElementById(button.dataset.pick);
      if (picker && picker.click) {
        picker.click();
      }
    });
  }
  for (const picker of section.querySelectorAll('[data-file-for]')) {
    picker.addEventListener('change', () => {
      const path = pickedPath(picker);
      if (path) {
        dirtyFields.delete(picker.dataset.fileFor);
        settings[picker.dataset.fileFor] = path;
        applySettings();
        restoreDirtyFields();
        saveSettings();
      }
    });
  }
  for (const button of section.querySelectorAll('[data-reset-colours]')) {
    button.addEventListener('click', () => resetColours(button));
  }
  for (const button of section.querySelectorAll('[data-clear]')) {
    button.addEventListener('click', () => {
      dirtyFields.delete(button.dataset.clear);
      delete settings[button.dataset.clear];
      const field = section.querySelector('[data-setting="' + button.dataset.clear + '"]');
      if (field) {
        field.value = '';
      }
      applySettings();
      restoreDirtyFields();
      saveSettings();
    });
  }
}

// What a setting's control holds, as the plugin wants it stored. `undefined` means "remove the
// setting", which is how a control is put back to the plugin's default.
function readInput(input) {
  if (input.dataset.colour !== undefined || input.dataset.iconPicker !== undefined) {
    return settings[input.dataset.setting];
  }
  if (input.type === 'checkbox') {
    return input.checked;
  }
  if (input.multiple) {
    return [...input.selectedOptions].map((item) => item.value);
  }
  if (input.type === 'range') {
    return Number(input.value);
  }
  const value = typeof input.value === 'string' ? input.value.trim() : input.value;
  if (value === '' && input.dataset.setting !== 'action_name' && input.dataset.setting !== 'field_id') {
    return undefined;
  }
  if (input.dataset.type === 'bool') {
    return value === 'true';
  }
  return value;
}

// The Stream Deck app's webview hands back the real path; a plain browser hides it behind
// `C:\fakepath\`, in which case there is nothing useful to save.
function pickedPath(picker) {
  const file = picker.files && picker.files[0];
  const raw = (file && file.path) || picker.value || '';
  let path = raw;
  try {
    path = decodeURIComponent(raw);
  } catch (error) {
    // A literal `%` in a file name is not an escape; keep the path as it came.
  }
  return path.startsWith('C:\\fakepath\\') ? '' : path;
}

function hasDefaultOption(input) {
  return Boolean(input.options) && [...input.options].some((item) => item.value === '');
}

// `<output data-output-for="id">` shows a slider's value.
function updateOutputs(section) {
  for (const output of section.querySelectorAll('[data-output-for]')) {
    const input = document.getElementById(output.dataset.outputFor);
    if (input) {
      output.textContent = input.value + '%';
    }
  }
}

// `data-show-when="visual=line,bars"` shows a row only while that setting holds one of those
// values. An absent setting compares as ''.
// Conditions joined with `&` must all hold: `visual=progress,ring&bar_motion=droop`.
// Rows marked `data-holdable-only` show only while the key's action is one the game lets the
// plugin hold. The live list from the game says so when it has arrived; the build-time snapshot
// otherwise.
function updateHoldable(section) {
  // A trigger's action, or the game action a gauge or lamp has been given as its press.
  const name =
    settings.action_name || (settings.press_kind === 'game' ? settings.press_action : undefined);
  const known = (list) => (list || []).find((action) => (action.name || action.action_name) === name);
  const entry = known(liveActions) || known(window.SC_ACTIONS);
  const holdable = Boolean(entry && entry.holdable);
  for (const row of section.querySelectorAll('[data-holdable-only]')) {
    row.hidden = !holdable;
  }
}

// A gauge's custom thresholds, each with the side and level of the field's own it starts from.
const ZONE_SETTINGS = [
  ['warn_low', 'low', 'warning'],
  ['danger_low', 'low', 'danger'],
  ['crit_low', 'low', 'critical'],
  ['warn_high', 'high', 'warning'],
  ['danger_high', 'high', 'danger'],
  ['crit_high', 'high', 'critical'],
];

function fieldZones() {
  const field = (window.SC_FIELDS || []).find((item) => item.id === settings.field_id);
  return { low: (field && field.low) || {}, high: (field && field.high) || {} };
}

function describeZones(zones) {
  const side = (name, limits) => {
    const parts = ['warning', 'danger', 'critical']
      .filter((level) => limits[level] !== undefined)
      .map((level) => level + ' ' + limits[level]);
    return parts.length ? name + ': ' + parts.join(', ') : '';
  };
  const sides = [side('At or below', zones.low), side('at or above', zones.high)].filter(Boolean);
  return sides.length
    ? 'This field turns ' + sides.join('; ') + '.'
    : 'This field has no thresholds. Choose Custom to set your own.';
}

// Custom starts from the field's own thresholds rather than from nothing.
function prefillZones() {
  if (ZONE_SETTINGS.some(([name]) => settings[name] !== undefined)) {
    return;
  }
  const zones = fieldZones();
  for (const [name, side, level] of ZONE_SETTINGS) {
    if (zones[side][level] !== undefined) {
      settings[name] = String(zones[side][level]);
    }
  }
}

// Which visuals can actually draw a reading, from the render code, not taste:
// - progress/ring/spatter draw a fraction. A fraction exists for Ratio01, Gauge, Bool and
//   Availability fields, or for any numeric field with a valid Range (range_min < range_max).
//   Without one the renderer falls back to the plain number, so the option would do nothing.
// - line/bars/tape/EKG/meters draw a numeric value. Enum and Bool fields have none, so those
//   visuals fall back to plain (or a flat EKG) and are hidden for them.
// Everything else is kept: a visual that draws something, however odd, stays selectable.
// Availability fields are the IFCS tri-states in the proto; keep this list with fields.toml.
const AVAILABILITY_FIELDS = new Set([
  'ifcs_coupled', 'ifcs_esp', 'ifcs_gravity_comp', 'ifcs_g_safe', 'ifcs_cruise',
  'ifcs_speed_limiter', 'ifcs_prox_assist', 'ifcs_prox_assist_landing', 'ifcs_stability',
  'ifcs_core', 'ifcs_command_behaviour', 'ifcs_wind_comp',
]);
const FRACTION_VISUALS = new Set(['progress', 'ring', 'spatter']);
const NUMERIC_VISUALS = new Set(['line', 'bars', 'ekg', 'tape', 'vu', 'led_arc', 'pointer', 'rings']);
let visualFallbackNote = null;
let lastVisualField = null;

function visualWorks(visual, field) {
  if (!visual || visual === 'none' || !field) {
    return true;
  }
  const numeric = ['Scalar', 'Count', 'Ratio01', 'Gauge'].includes(field.kind);
  if (NUMERIC_VISUALS.has(visual)) {
    return numeric;
  }
  if (FRACTION_VISUALS.has(visual)) {
    if (['Ratio01', 'Gauge', 'Bool'].includes(field.kind) || AVAILABILITY_FIELDS.has(field.id)) {
      return true;
    }
    if (!numeric) {
      return false;
    }
    // Parse like the renderer's f64: decimal only, so 0x10 in the
    // Range box cannot unlock a visual the renderer then refuses.
    const parse = (value) => {
      if (typeof value !== 'string' && typeof value !== 'number') return NaN;
      const text = String(value).trim();
      return /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(text) ? Number(text) : NaN;
    };
    const low = parse(settings.range_min);
    const high = parse(settings.range_max);
    return Number.isFinite(low) && Number.isFinite(high) && high > low;
  }
  return true;
}

function updateVisualCompatibility(section) {
  const select = section.querySelector('#gauge-visual');
  if (!select) {
    return;
  }
  const field = (window.SC_FIELDS || []).find((item) => item.id === settings.field_id);
  const hint = document.getElementById('gauge-visual-hint');
  if (!field) {
    for (const item of select.options) {
      item.hidden = false;
    }
    if (hint) hint.hidden = true;
    return;
  }
  const fieldChanged = lastVisualField !== null && lastVisualField !== field.id;
  lastVisualField = field.id;
  if (visualFallbackNote && visualFallbackNote.field !== field.id) {
    visualFallbackNote = null;
  }
  const current = settings.visual || '';
  const currentWorks = visualWorks(current, field);
  if (current && currentWorks) {
    visualFallbackNote = null;
  }
  // Fall back only when the Reading itself changed under a visual
  // that cannot draw it. A transiently invalid Range while typing
  // must not destroy a fraction visual: it stays selected, the hint
  // says it needs a Range, and it draws again once the Range is
  // valid. Opening on an incompatible pair likewise keeps it.
  if (current && !currentWorks && fieldChanged) {
    const label = [...select.options].find((item) => item.value === current);
    visualFallbackNote = {
      field: field.id,
      visual: current,
      text: (label ? label.textContent : current) + ' does not work with '
        + field.long_label + ', so Visual is reset to Default for the field.',
    };
  }
  let hiddenCount = 0;
  for (const item of select.options) {
    item.hidden = !visualWorks(item.value, field)
      && !(item.value === current && !fieldChanged);
    if (item.hidden) hiddenCount += 1;
  }
  // A numeric reading with no fraction of its own can still use the fraction visuals once a
  // Range is set, so the Range row stays reachable even while they are hidden.
  const needsRange = ['Scalar', 'Count'].includes(field.kind)
    && [...FRACTION_VISUALS].some((visual) => !visualWorks(visual, field));
  {
    const rangeInput = section.querySelector('#gauge-min');
    const row = rangeInput && rangeInput.closest('.row');
    if (row) {
      // Range only feeds numeric readings; for Bool/Enum it is a
      // dead control, and for Scalar/Count it must stay reachable.
      if (['Scalar', 'Count'].includes(field.kind)) row.hidden = false;
      else if (['Bool', 'Enum'].includes(field.kind)) row.hidden = true;
    }
  }
  if (visualFallbackNote && visualFallbackNote.visual
      && visualWorks(visualFallbackNote.visual, field)) {
    visualFallbackNote = null;
  }
  if (hint) {
    if (visualFallbackNote) {
      hint.textContent = visualFallbackNote.text;
      hint.hidden = false;
    } else if (needsRange) {
      hint.textContent = 'Progress bar, Progress ring and Blood spatter need a Range for '
        + field.long_label + ' — set Range below and they appear.';
      hint.hidden = false;
    } else if (hiddenCount > 0) {
      hint.textContent = current && !currentWorks
        ? 'The current visual does not work with ' + field.long_label
          + '; it is kept until you choose another.'
        : 'Only visuals that work with ' + field.long_label + ' are listed.';
      hint.hidden = false;
    } else {
      hint.hidden = true;
    }
  }
}

function updateVisibility(section) {
  for (const summary of section.querySelectorAll('[data-zones-summary]')) {
    summary.textContent = describeZones(fieldZones());
  }
  updateHoldable(section);
  for (const row of section.querySelectorAll('[data-show-when]')) {
    row.hidden = !row.dataset.showWhen.split('&').every((condition) => {
      const [name, values] = condition.split('=');
      const current = settings[name] === undefined ? '' : String(settings[name]);
      return values.split(',').includes(current);
    });
  }
  updateVisualCompatibility(section);
  if (repickHiddenOptions(section)) {
    // The fallback changed a setting, so rows keyed to the old value must settle too.
    for (const row of section.querySelectorAll('[data-show-when]')) {
      row.hidden = !row.dataset.showWhen.split('&').every((condition) => {
        const [name, values] = condition.split('=');
        const current = settings[name] === undefined ? '' : String(settings[name]);
        return values.split(',').includes(current);
      });
    }
    updateVisualCompatibility(section);
  }
}

// A select whose chosen option was just hidden moves to a visible option with the same value, or
// else to its first visible one, and saves that: options can belong to one choice of another
// setting, like a Flight Instrument's displays.
function repickHiddenOptions(section) {
  let changed = false;
  for (const select of section.querySelectorAll('select[data-setting]')) {
    const chosen = select.options[select.selectedIndex];
    if (!chosen || !chosen.hidden) {
      continue;
    }
    const visible = [...select.options].filter((item) => !item.hidden);
    const next = visible.find((item) => item.value === chosen.value) || visible[0];
    if (!next) {
      continue;
    }
    select.selectedIndex = next.index;
    if (next.value === chosen.value) {
      continue;
    }
    if (next.value === '') {
      delete settings[select.dataset.setting];
    } else {
      settings[select.dataset.setting] = next.value;
    }
    changed = true;
  }
  if (changed) {
    saveSettings();
  }
  return changed;
}

// `data-global-show-when` is `data-show-when` against the plugin-wide settings, which arrive
// separately. `name=a,b` shows the row while the setting is one of those values (absent reads as
// ''); `name=!a,b` while it is none of them.
function updateGlobalVisibility() {
  for (const row of document.querySelectorAll('[data-global-show-when]')) {
    const [name, spec] = row.dataset.globalShowWhen.split('=');
    const value = globalSettings && globalSettings[name] !== undefined ? String(globalSettings[name]).trim() : '';
    const negate = spec.startsWith('!');
    const listed = (negate ? spec.slice(1) : spec).split(',').includes(value);
    row.hidden = negate ? listed : !listed;
  }
}

function applyGlobalSettings() {
  for (const input of document.querySelectorAll('[data-global]')) {
    if (input.dataset.colour !== undefined) {
      continue;
    }
    input.disabled = false;
    if (input.dataset.type === 'decks') {
      continue;
    }
    showGlobal(input);
  }
  renderDecks();
  updateGlobalVisibility();
  renderPassphraseHints();
  renderThemeControls();
  renderColourControls();
}

function showGlobal(input) {
  if (input.dataset.colour !== undefined) {
    return;
  }
  if (input.dataset.pages !== undefined) {
    const value = pageValue(input);
    fillPageSelect(input, value);
    input.value = value;
    return;
  }
  const stored = globalSettings[input.dataset.global];
  if (input.dataset.global === 'demo_mode') {
    // The globals have arrived, so the mode is known: an absent or
    // unreadable demo_mode is the plugin's default, off (live), as
    // GlobalSettings::parse reads it. Hide the unknown placeholder
    // and show that mode, never the placeholder.
    const unknown = document.getElementById('global-demo-unknown');
    if (unknown) {
      unknown.hidden = true;
    }
    input.value = stored === 'data' || stored === 'deaths' ? stored : 'off';
    return;
  }
  if (input.dataset.global === 'theme_source') {
    const source = trimmedText(stored);
    input.value = ['auto', 'pinned', 'custom'].includes(source) ? source : 'default';
    return;
  }
  if (input.dataset.global === 'theme_pinned') {
    const pinned = trimmedText(stored);
    input.value = MANUFACTURER_THEMES[pinned] ? pinned : 'drake';
    return;
  }
  if (input.dataset.type === 'passphrase') {
    // M1 write-only: the stored value is never retrieved or put in
    // the DOM. Blank keeps it, typing replaces it, and the clear
    // button removes it — there is no Show/reveal path.
    input.type = 'password';
    input.value = '';
    const isSet = Boolean(stored || globalSettings.passphrase_set);
    input.placeholder = isSet
      ? '•••••••• (set — leave blank to keep, type to replace)'
      : 'Not set — type passphrase';
    const clear = document.getElementById('global-passphrase-clear');
    if (clear) clear.disabled = !isSet;
    return;
  }
  if (input.type === 'checkbox') {
    input.checked = stored === undefined ? input.dataset.default === 'true' : stored === true;
    return;
  }
  if (stored !== undefined && stored !== '') {
    input.value = String(stored);
  } else if (input.type === 'number') {
    // The placeholder shows the plugin's default.
    input.value = '';
  }
}

// What a page row stands for, read the way the plugin reads it: trimmed, blank as the row's
// default, and "same" only on a row that has a fallback.
function pageValue(select) {
  const key = select.dataset.global;
  const raw = globalSettings[key];
  const stored = typeof raw === 'string' ? raw.trim() : '';
  const seatRow = key === 'profile_crew_page' || key === 'profile_gunner_page';
  if (stored === '' && seatRow && globalSettings.profile_flight_when === 'seat') {
    // The old Flight when "In any vehicle seat" still applies until the row is set.
    return 'same';
  }
  const crew = globalSettings.profile_crew_page;
  if (stored === '' && key === 'profile_gunner_page' && typeof crew === 'string' && crew.trim() !== '') {
    // A gunner seat followed the crew row before it had a row of its own.
    return 'same';
  }
  if (stored === '' || (stored === 'same' && !select.dataset.pages)) {
    return select.dataset.default;
  }
  return shippedPage(stored) || stored;
}

// The shipped page a stored name means, matched as the plugin matches it: trimmed, ASCII case ignored.
function shippedPage(name) {
  const fold = (text) => text.trim().replace(/[A-Z]/g, (letter) => letter.toLowerCase());
  const wanted = fold(name);
  return PAGE_NAMES.find((page) => fold(page) === wanted) || null;
}

// What the game accepts: printable ASCII, at most 128 characters once trimmed. `null` means fine.
function passphraseProblem(text) {
  if (!/^[\x20-\x7e]*$/.test(text)) {
    return 'Use only letters, digits, spaces and the symbols on a US keyboard.';
  }
  if (text.length > 128) {
    return 'The passphrase can be at most 128 characters.';
  }
  return null;
}

function showPassphraseError(problem) {
  const hint = document.getElementById('global-passphrase-error');
  if (hint) {
    hint.textContent = problem || '';
    hint.hidden = problem === null;
  }
}

// Where the plugin got the passphrase: `{game: channel}`, `"manual"`,
// null (none available), or undefined while no plugin payload has
// arrived — unknown, which is not the same as refused or fine (M5).
let passphraseSourceState = undefined;
let passphraseRefusedState = undefined;
function showPassphraseSource(source) {
  passphraseSourceState = source;
  renderPassphraseHints();
}
function renderPassphraseHints() {
  const refusedHint = document.getElementById('global-passphrase-refused');
  if (refusedHint) refusedHint.hidden = passphraseRefusedState !== true;
  const hint = document.getElementById('global-passphrase-source');
  if (!hint) return;
  const box = document.getElementById('global-passphrase-from-game');
  const fromGame = globalSettings && globalSettings.passphrase_from_game !== undefined
    ? globalSettings.passphrase_from_game === true
    : !(box && !box.checked);
  const manualSet = Boolean(globalSettings
    && (globalSettings.passphrase || globalSettings.passphrase_set));
  const source = passphraseSourceState;
  let text;
  if (source === undefined) {
    text = 'Passphrase source unknown — waiting for the plugin.';
  } else if (source && typeof source === 'object' && typeof source.game === 'string') {
    // M8: say plainly that the manual field below is not in use
    // while Read from the game is on and finding one.
    text = fromGame
      ? 'Using the passphrase from the game (' + source.game
        + '). The passphrase below is not used while Read the passphrase from the game is on.'
      : 'Read the passphrase from the game is off; '
        + (manualSet ? 'using the passphrase below.' : 'no passphrase is set below.');
  } else if (source === 'manual') {
    text = fromGame
      ? 'Game profile not found; using the passphrase below.'
      : 'Using the passphrase below. Read the passphrase from the game is off.';
  } else {
    text = fromGame
      ? 'No passphrase found in the game profile and none is set below.'
      : 'No passphrase is set below. Read the passphrase from the game is off.';
  }
  if (source !== undefined && passphraseRefusedState === undefined) {
    text += ' Passphrase status unknown.';
  }
  hint.textContent = text;
  hint.hidden = false;
}

// The game refused the saved passphrase: say so, and open the plugin
// settings where it is entered. Unknown (no payload field) shows
// neither refused nor fine; the source hint carries the unknown.
function showPassphraseRefused(refused) {
  passphraseRefusedState = refused === true ? true : refused === false ? false : undefined;
  const hint = document.getElementById('global-passphrase-refused');
  if (hint) {
    hint.hidden = passphraseRefusedState !== true;
  }
  const group = document.getElementById('plugin-wide');
  if (passphraseRefusedState === true && group) {
    group.open = true;
  }
  renderPassphraseHints();
}

// A number the plugin would refuse is not saved: the field goes back to what is stored.
function numberInRange(input, text) {
  const number = Number(text);
  if (!Number.isFinite(number)) {
    return null;
  }
  const min = input.min === undefined || input.min === '' ? -Infinity : Number(input.min);
  const max = input.max === undefined || input.max === '' ? Infinity : Number(input.max);
  return number < min || number > max ? null : number;
}

// -------------------------------------------------------------------------------------------
// Plugin-wide settings
// -------------------------------------------------------------------------------------------

// Bound on every inspector, whichever section it shows: these settings move every deck.
function bindGlobals() {
  if (globalSettings === null) {
    // Until the globals arrive the Telemetry mode is unknown: keep
    // the disabled placeholder selected rather than claiming live
    // data (the select itself stays disabled until then too).
    const demo = document.getElementById('global-demo-mode');
    const unknown = document.getElementById('global-demo-unknown');
    if (unknown) {
      unknown.hidden = false;
    }
    if (demo) {
      demo.value = '';
    }
  }
  for (const select of document.querySelectorAll('select[data-pages]')) {
    fillPageSelect(select, select.dataset.default);
    select.value = select.dataset.default;
  }
  for (const input of document.querySelectorAll('[data-global]')) {
    if (input.dataset.type === 'decks' || input.dataset.colour !== undefined) {
      continue;
    }
    input.addEventListener('change', () => {
      if (globalSettings === null) {
        return;
      }
      const key = input.dataset.global;
      const value = typeof input.value === 'string' ? input.value.trim() : input.value;
      if (input.type === 'checkbox') {
        globalSettings[key] = input.checked;
      } else if (input.dataset.type === 'number' && value === '') {
        // An emptied number field goes back to the plugin's default.
        delete globalSettings[key];
      } else if (input.dataset.type === 'number') {
        const number = numberInRange(input, value);
        if (number === null) {
          showGlobal(input);
          return;
        }
        // The plugin reads tenths of a second, so a tenths field saves and shows what it will use.
        globalSettings[key] = input.step === '0.1' ? Math.round(number * 10) / 10 : number;
        input.value = String(globalSettings[key]);
      } else if (input.dataset.type === 'passphrase') {
        if (value === '') {
          // Write-only field left blank: keep the stored passphrase
          // (the clear button is the explicit way to remove it).
          showGlobal(input);
          return;
        }
        const problem = passphraseProblem(value);
        showPassphraseError(problem);
        if (problem !== null) {
          return;
        }
        globalSettings[key] = value;
        input.type = 'password'; input.value = '';
        showGlobal(input);   // clear the typed value from the DOM at once
      } else if (input.dataset.type === 'bool') {
        globalSettings[key] = value === 'true';
      } else {
        globalSettings[key] = value;
      }
      saveGlobalSettings();
      updateGlobalVisibility();
      renderPassphraseHints();
    });
  }

  const clearPassphrase = document.getElementById('global-passphrase-clear');
  if (clearPassphrase) {
    clearPassphrase.addEventListener('click', () => {
      if (globalSettings === null) return;
      // Explicit write-only clear: an empty passphrase in the save
      // removes the stored manual one; nothing is retrieved first.
      globalSettings.passphrase = '';
      globalSettings.passphrase_set = false;
      saveGlobalSettings();
      applyGlobalSettings();
    });
  }
  renderPassphraseHints();

  const reset = document.getElementById('global-profiles-reset');
  if (reset) {
    reset.addEventListener('click', () => {
      if (globalSettings === null) {
        return;
      }
      const defaults = JSON.parse(JSON.stringify(AUTO_SWITCH_DEFAULTS));
      if (globalsOnly) {
        // Hidden in Touch: resetting page choices here must not
        // silently change Elgato-only on-launch/deck opt-outs.
        delete defaults.profile_on_launch;
        delete defaults.profile_decks_off;
      }
      Object.assign(globalSettings, defaults);
      // A key the panel no longer writes; Reset removes it.
      delete globalSettings.profile_flight_when;
      saveGlobalSettings();
      applyGlobalSettings();
    });
  }

  const resetTerrain = document.getElementById('global-terrain-reset');
  if (resetTerrain) {
    resetTerrain.addEventListener('click', () => {
      if (globalSettings === null) {
        return;
      }
      Object.assign(globalSettings, TERRAIN_DEFAULTS);
      saveGlobalSettings();
      applyGlobalSettings();
    });
  }

  bindThemeCustomize();

  const install = document.getElementById('install-profiles');
  if (install) {
    install.addEventListener('click', () => {
      const hint = document.getElementById('install-profiles-hint');
      if (hint) hint.textContent = 'Asked each connected deck to switch to its Voidglass Touch profile. A deck already on it will not visibly change.';
      send({
        event: 'sendToPlugin',
        action: actionUuid,
        context: piUuid,
        payload: { install_profiles: true },
      });
    });
  }
  renderDecks();
}

function saveGlobalSettings() {
  if (!globalSettings) {
    return;
  }
  // Tracked like a settings save, and the shell is told before the
  // send: while the socket is down this queues in the panel, and
  // Done/selection must wait for it instead of destroying the queue.
  // An explicit passphrase in the local copy is a change to
  // settle; an unacknowledged earlier change rides this save too,
  // or coalescing the queued global would destroy it silently.
  // The change lives only in pendingPassphraseChange: the local
  // copy keeps just the set/not-set flag, so no later incidental
  // snapshot can carry the value (audit H2).
  const explicitPassphrase =
    Object.prototype.hasOwnProperty.call(globalSettings, 'passphrase');
  if (explicitPassphrase) {
    pendingPassphraseChange = { value: globalSettings.passphrase };
    globalSettings.passphrase_set = Boolean(globalSettings.passphrase);
    delete globalSettings.passphrase;
  }
  // A carried-over change keeps the base it was built against
  // (M1): rebasing it onto globals that arrived since — an
  // external set->set rotation, say — would stamp this save with
  // the fresh generation and overwrite the newer truth, exactly
  // the flush/retry hole through an incidental save. Only a
  // change made in this save (an explicit passphrase, or a demo
  // value different from the one already in flight) is built
  // against the confirmed globals as they now stand.
  const carriedPassphrase = Boolean(pendingPassphraseChange)
    && !explicitPassphrase && awaitingGlobalBase !== null;
  const previousIntended = awaitingGlobalAck
    ? JSON.parse(awaitingGlobalAck) : {};
  const carriedDemo = hasKey(previousIntended, 'demo_mode')
    && normalizedDemo(globalSettings.demo_mode)
      === normalizedDemo(previousIntended.demo_mode);
  const demoConflict = carriedDemo && globalSaveConflict(
    previousIntended, lastConfirmedGlobals,
    lastConfirmedGlobalsGeneration, false);
  const passphraseConflict = carriedPassphrase && globalSaveConflict(
    {}, lastConfirmedGlobals, lastConfirmedGlobalsGeneration, true);
  // M2: a carried passphrase that was actually sent may itself
  // have caused the generation move (its own write landed, ack
  // lost). Refusing the incidental save whole then reported a
  // false Not saved/unknown and destroyed the wire copy that
  // could prove it. Instead the incidental save goes out
  // stamped with the passphrase's base generation: the deck
  // distinguishes own-landed (fingerprint matches the stored
  // passphrase: Saved) from an external rotation (stripped:
  // Not saved for the passphrase, incidental still saved).
  // Never-sent, or no numeric base stamp to bind the strip,
  // stays a definite/unknown refusal below.
  const sentCarriedPassphrase = carriedPassphrase
    && awaitingGlobalSent && awaitingGlobalWire
    && awaitingGlobalBase
    && typeof awaitingGlobalBase.generation === 'number';
  if (demoConflict || (passphraseConflict && !sentCarriedPassphrase)) {
    // Refuse this save whole, tracked like any other: the shell
    // hears the save, then its bound refusal, and the panel
    // reverts to the confirmed truth. The incidental change in
    // it is not saved either — change it again to retry.
    const wasSent = awaitingGlobalSent && carriedPassphrase;
    const snapshot = buildGlobalSnapshot();
    awaitingGlobalPassphraseChanged = pendingPassphraseChange !== null;
    awaitingGlobalSeq = ++saveSeq;
    awaitingGlobalAck = JSON.stringify(redactedGlobals(snapshot));
    globalAckRetried = false;
    failedGlobalSave = null;
    tellShellGlobal('pi-global-save', JSON.parse(awaitingGlobalAck),
      awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
    // A carried passphrase that was actually sent may itself have
    // caused the generation move: unknown, not a definite
    // refusal (M01). Never-sent stays a definite conflict.
    refuseGlobalSaveConflict(lastConfirmedGlobals,
      JSON.parse(awaitingGlobalAck), wasSent ? 'unknown' : 'refused');
    renderThemeControls();
    renderColourControls();
    return;
  }
  // The confirmed base this save is built against, for the
  // reconnect conflict check: an intentional demo/passphrase
  // change is only applied after a disconnect if the deck's
  // fresh truth has not moved from this base meanwhile. A
  // carried-over passphrase/demo keeps its origin base (above);
  // everything else binds to the globals confirmed right now,
  // generation included.
  awaitingGlobalBase = {
    demo: carriedDemo
      ? awaitingGlobalBase.demo
      : normalizedDemo(lastConfirmedGlobals && lastConfirmedGlobals.demo_mode),
    passphraseSet: carriedPassphrase
      ? awaitingGlobalBase.passphraseSet
      : Boolean(lastConfirmedGlobals
        && lastConfirmedGlobals.passphrase_set === true),
    // The generation binds the passphrase change; a carried demo
    // alone conflicts on its value, not the generation, so an
    // explicit passphrase beside it binds to the fresh stamp.
    generation: carriedPassphrase
      ? awaitingGlobalBase.generation
      : lastConfirmedGlobalsGeneration,
  };
  const snapshot = buildGlobalSnapshot();
  awaitingGlobalPassphraseChanged = pendingPassphraseChange !== null;
  awaitingGlobalSeq = ++saveSeq;
  awaitingGlobalAck = JSON.stringify(redactedGlobals(snapshot));
  const carriedSent = carriedPassphrase && awaitingGlobalSent;
  clearAwaitingGlobalWire();  // this save has not been sent yet
  globalAckRetried = false;
  failedGlobalSave = null;
  if (shellEmbedded) setStatus('Saving…');
  tellShellGlobal('pi-global-save', JSON.parse(awaitingGlobalAck),
    awaitingGlobalSeq, awaitingGlobalPassphraseChanged);
  armGlobalAckTimer();
  // M2: the reconcile stamp is the carried passphrase's base,
  // not the fresh generation — stamping fresh would apply the
  // carried value over an external rotation undetected.
  const stamp = passphraseConflict && sentCarriedPassphrase
    ? awaitingGlobalBase.generation
    : lastConfirmedGlobalsGeneration;
  const payload = {
    event: 'setGlobalSettings', context: piUuid, payload: snapshot,
    voidglass_save_seq: awaitingGlobalSeq,
    voidglass_save_id: saveId(awaitingGlobalSeq),
    ...(stamp === null ? {} : { voidglass_globals_generation: stamp }),
  };
  if (!send(payload) && carriedSent) {
    // Queued offline behind a sent passphrase (M2): keep the
    // reconcile eligibility and the exact incidental payload as
    // the wire copy, so the reconnect flush replays this save
    // (base stamp included) for the deck to distinguish,
    // instead of refusing it or replaying the passphrase alone
    // and losing the incidental change.
    awaitingGlobalWire = JSON.parse(JSON.stringify(payload));
    awaitingGlobalSent = true;
  }
  renderThemeControls();
  renderColourControls();
}

// -------------------------------------------------------------------------------------------
// Colour controls
// -------------------------------------------------------------------------------------------

const COLOUR_ROLES = [
  ['accent', 'Accent'], ['mode', 'Mode'], ['danger', 'Danger'], ['caution', 'Caution'],
  ['active', 'Active'], ['ready', 'Ready'], ['charge', 'Charge'], ['label', 'Label'],
  ['value', 'Value'], ['track', 'Track'], ['face', 'Face'], ['absent', 'Absent'],
];

const HEX_COLOUR = /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i;

function expandHex(hex) {
  return hex.length === 4 ? '#' + hex[1] + hex[1] + hex[2] + hex[2] + hex[3] + hex[3] : hex;
}

// The plugin trims stored text before reading it (ThemeSource::parse,
// the pinned id, Rgb::parse), so " pinned ", " anvil " and " #123456 "
// are pinned/Anvil/that colour on the keys. The panel and shell read
// them trimmed too, or they show Default/Drake/stock for a theme the
// deck is actually drawing.
function trimmedText(value) {
  return typeof value === 'string' ? value.trim() : value;
}
function cleanHex(value) {
  const text = trimmedText(value);
  return typeof text === 'string' && HEX_COLOUR.test(text) ? expandHex(text) : null;
}

// --- Appearance themes ---------------------------------------------------
// Mirrors ThemeConfig::resolve in style.rs so colour previews and the
// Customize inputs show what the deck will draw. Auto's manufacturer is
// only known to the plugin, which reports the resolved theme id; until
// it does, Auto previews as Default rather than guessing a ship.

function themeSource() {
  const held = trimmedText(globalSettings && globalSettings.theme_source);
  return ['auto', 'pinned', 'custom'].includes(held) ? held : 'default';
}

function legacyColour(key) {
  return cleanHex(globalSettings && globalSettings[key]) || THEME_DEFAULTS[key];
}

function themeBasePalette(id) {
  const maker = MANUFACTURER_THEMES[id];
  if (maker) {
    return Object.assign({}, maker);
  }
  if (id === 'custom') {
    // Custom starts from the stock StarDeck palette, never from
    // Default's older per-role colours.
    return {
      name: 'Custom',
      accent: THEME_DEFAULTS.theme_accent,
      bright: THEME_DEFAULTS.theme_mode,
      text: THEME_DEFAULTS.theme_label,
      value: THEME_DEFAULTS.theme_value,
      panel: THEME_DEFAULTS.theme_face,
    };
  }
  // Default draws the legacy per-role colours, so its Customize
  // inputs must show those (Bright is the legacy mode colour;
  // changing it sets mode and charge together), not the stock
  // palette the deck is not drawing.
  return {
    name: 'Default (StarDeck)',
    accent: legacyColour('theme_accent'),
    bright: legacyColour('theme_mode'),
    text: legacyColour('theme_label'),
    value: legacyColour('theme_value'),
    panel: legacyColour('theme_face'),
  };
}

// A theme's five slots with the user's Customize tweaks applied.
function themePalette(id) {
  const palette = themeBasePalette(id);
  const tweaks = globalSettings && globalSettings.theme_custom
    && globalSettings.theme_custom[id];
  if (tweaks && typeof tweaks === 'object') {
    for (const slot of THEME_SLOTS) {
      const tweak = cleanHex(tweaks[slot]);
      if (tweak) {
        palette[slot] = tweak;
      }
    }
  }
  return palette;
}

// The theme id in effect: Auto uses the plugin-reported id when it has
// one (a maker id, or 'default' for no/unknown ship).
function currentThemeId() {
  const source = themeSource();
  if (source === 'pinned') {
    const pinned = trimmedText(globalSettings && globalSettings.theme_pinned);
    return MANUFACTURER_THEMES[pinned] ? pinned : 'drake'; // the plugin's pinned default
  }
  if (source === 'auto') {
    // Only a report made under Auto describes Auto's ship: a payload
    // from before the source changed (pinned Drake, say) must not
    // name the current theme while the fresh report is in flight.
    const reported = pluginTheme && pluginTheme.source === 'auto' && pluginTheme.id;
    return MANUFACTURER_THEMES[reported] ? reported : 'default';
  }
  return source;
}

function mixHex(a, b, amount) {
  const channel = (hex, at) => parseInt(hex.slice(at, at + 2), 16);
  const mixed = [1, 3, 5].map((at) => Math.round(
    channel(a, at) + (channel(b, at) - channel(a, at)) * amount));
  return '#' + mixed.map((value) => value.toString(16).padStart(2, '0')).join('');
}

function currentTheme() {
  const id = currentThemeId();
  if (id === 'default' || id === 'custom') {
    // The legacy per-role colours are the Default theme; Customize
    // tweaks move only the slots actually changed.
    const theme = Object.assign({}, THEME_DEFAULTS);
    if (id === 'default') {
      for (const key of Object.keys(THEME_DEFAULTS)) {
        const held = cleanHex(globalSettings && globalSettings[key]);
        if (held) {
          theme[key] = held;
        }
      }
    }
    const tweaks = globalSettings && globalSettings.theme_custom
      && globalSettings.theme_custom[id];
    if (tweaks && typeof tweaks === 'object') {
      const slot = (name) => cleanHex(tweaks[name]);
      if (slot('accent')) theme.theme_accent = slot('accent');
      if (slot('bright')) theme.theme_mode = theme.theme_charge = slot('bright');
      if (slot('text')) theme.theme_label = slot('text');
      if (slot('value')) theme.theme_value = slot('value');
      if (slot('panel')) {
        theme.theme_face = slot('panel');
        theme.theme_track = mixHex(slot('panel'), theme.theme_accent, 0.25);
      }
    }
    return theme;
  }
  const palette = themePalette(id);
  // Warning roles are invariant: they keep the Default colours in
  // every manufacturer/custom theme.
  return Object.assign({}, THEME_DEFAULTS, {
    theme_accent: palette.accent,
    theme_mode: palette.secondary || palette.bright,
    theme_charge: palette.bright,
    theme_label: palette.text,
    theme_value: palette.value,
    theme_face: palette.panel,
    theme_track: mixHex(palette.panel, palette.accent, 0.25),
    theme_absent: mixHex(palette.text, palette.panel, 0.55),
  });
}

function renderThemeControls() {
  const edit = document.getElementById('global-theme-edit');
  const current = document.getElementById('global-theme-current');
  if (!edit && !current) {
    return;
  }
  const ready = globalSettings !== null;
  if (edit) {
    edit.disabled = !ready;
    if (!edit.value) {
      edit.value = 'default';
    }
    const palette = themePalette(edit.value || 'default');
    for (const input of document.querySelectorAll('[data-theme-slot]')) {
      input.disabled = !ready;
      input.value = palette[input.dataset.themeSlot];
    }
    const hint = document.getElementById('global-theme-customize-hint');
    if (hint) {
      const id = edit.value || 'default';
      if (id === 'default') {
        hint.textContent = 'Default shows your older per-role colours where you set them, '
          + 'with these tweaks on top; warning colours set that way apply in Default only. '
          + 'Bright is the mode colour, and changing it also sets the charge colour. '
          + 'Reset this theme removes the tweaks and all older per-role colours.';
      } else if (id === 'custom') {
        hint.textContent = 'Custom starts from the stock StarDeck palette (not Default\u2019s '
          + 'older colours) and moves only the slots you change; warning colours stay stock. '
          + 'Reset this theme removes its tweaks.';
      } else if (id === 'argo') {
        hint.textContent = 'Changes apply to Argo wherever it is used. Bright is its safety-yellow '
          + 'charge colour; its safety-yellow mode colour stays. Warning colours stay stock in Argo. '
          + 'Reset this theme removes its tweaks.';
      } else if (id === 'mirai') {
        hint.textContent = 'Changes apply to Mirai wherever it is used. Bright is its blue '
          + 'charge colour; its pink mode colour stays. Warning colours stay stock in Mirai. '
          + 'Reset this theme removes its tweaks.';
      } else {
        hint.textContent = 'Changes apply to that theme wherever it is used; warning colours '
          + 'stay stock in manufacturer themes. Reset this theme removes its tweaks. '
          + 'Reset all themes also removes Default\u2019s older per-role colours.';
      }
    }
  }
  if (current) {
    if (!ready) {
      current.hidden = true;
      return;
    }
    const source = themeSource();
    const id = currentThemeId();
    const name = themeBasePalette(id).name;
    let text;
    if (source === 'auto' && (!pluginTheme || pluginTheme.source !== 'auto')) {
      text = 'Current: Auto (ship manufacturer) — waiting for the deck to report the ship.';
    } else if (source === 'auto' && id === 'default') {
      text = 'Current: Default (StarDeck) — Auto found no known manufacturer'
        + (pluginTheme.manufacturer ? ' (' + pluginTheme.manufacturer + ')' : '') + '.';
    } else if (source === 'auto') {
      text = 'Current: ' + name + ' — Auto, from your ship'
        + (pluginTheme.manufacturer ? ' (' + pluginTheme.manufacturer + ')' : '') + '.';
    } else if (source === 'pinned') {
      text = 'Current: ' + name + ' — pinned manufacturer.';
    } else {
      text = 'Current: ' + name + '.';
    }
    current.textContent = text;
    current.hidden = false;
  }
}

function bindThemeCustomize() {
  const edit = document.getElementById('global-theme-edit');
  if (!edit) {
    return;
  }
  edit.addEventListener('change', renderThemeControls);
  // Debounced picks in flight, by theme and slot (pendingThemePicks).
  // A pick captures its theme and value when made: switching Edit
  // theme inside the debounce window must not write the old input's
  // colour into the newly shown theme (phantom), picking the same
  // slot for another theme must not lose the first pick, and a reset
  // inside the window — this panel's or another panel's — must
  // cancel the pick instead of letting it resurrect the tweak the
  // reset just removed.
  const cancelPicks = (id) => cancelThemePicks(
    (pick) => id === null || pick.id === id);
  for (const input of document.querySelectorAll('[data-theme-slot]')) {
    const slot = input.dataset.themeSlot;
    // One pending pick per theme for this slot: a newer pick for the
    // same theme coalesces, a pick for another theme queues beside it.
    const pendingByTheme = new Map();
    const store = (id, value) => {
      const colour = cleanHex(value);
      if (globalSettings === null || !colour) {
        return;
      }
      // Re-picking the colour already shown changes nothing and
      // stores no tweak: for Default, Bright shows the legacy mode
      // colour, and a tweak at that same colour would also move the
      // charge colour onto it, destroying a distinct legacy charge
      // the user never touched.
      if (colour.toLowerCase() === themePalette(id)[slot].toLowerCase()) {
        renderThemeControls();
        return;
      }
      if (!globalSettings.theme_custom
        || typeof globalSettings.theme_custom !== 'object'
        || Array.isArray(globalSettings.theme_custom)) {
        globalSettings.theme_custom = {};
      }
      if (!globalSettings.theme_custom[id]
        || typeof globalSettings.theme_custom[id] !== 'object'
        || Array.isArray(globalSettings.theme_custom[id])) {
        globalSettings.theme_custom[id] = {};
      }
      globalSettings.theme_custom[id][slot] = colour;
      saveGlobalSettings();
      renderThemeControls();
      renderColourControls();
    };
    input.addEventListener('change', () => {
      const id = edit.value || 'default';
      // The pick is settled now; its debounced twin for this theme
      // must not land again afterwards (over a reset or a newer
      // pick). A pending pick for another theme is not this change's
      // twin and still lands.
      cancelThemePicks((pick) => pick.id === id && pick.slot === slot);
      store(id, input.value);
    });
    // Preview live while picking, like the per-button colour picker.
    input.addEventListener('input', () => {
      const id = edit.value || 'default';
      cancelThemePicks((pick) => pick.id === id && pick.slot === slot);
      const value = input.value;
      const pick = { id, slot, entry: null, forget: null };
      pick.forget = () => {
        if (pendingByTheme.get(id) === pick) {
          pendingByTheme.delete(id);
        }
      };
      pick.entry = debounceSave(() => {
        pendingThemePicks.delete(pick);
        pick.forget();
        store(id, value);
      }, 150);
      pendingByTheme.set(id, pick);
      pendingThemePicks.add(pick);
    });
  }
  const resetOne = document.getElementById('global-theme-reset-one');
  if (resetOne) {
    resetOne.addEventListener('click', () => {
      if (globalSettings === null) {
        return;
      }
      const id = edit.value || 'default';
      cancelPicks(id);
      if (!globalSettings.theme_custom
        || typeof globalSettings.theme_custom !== 'object'
        || Array.isArray(globalSettings.theme_custom)) {
        globalSettings.theme_custom = {};
      }
      {
        delete globalSettings.theme_custom[id];
        if (Object.keys(globalSettings.theme_custom).length === 0) {
          // Explicit null is the deletion: an omitted theme_custom
          // is preserved by the deck, so a stale snapshot from
          // another panel can never wipe custom themes by omission.
          globalSettings.theme_custom = null;
        }
      }
      if (id === 'default') {
        // The legacy per-role colours are Default's customization.
        for (const key of Object.keys(THEME_DEFAULTS)) {
          delete globalSettings[key];
        }
      }
      saveGlobalSettings();
      applyGlobalSettings();
    });
  }
  const resetAll = document.getElementById('global-theme-reset-all');
  if (resetAll) {
    resetAll.addEventListener('click', () => {
      if (globalSettings === null) {
        return;
      }
      cancelPicks(null);
      // Explicit null deletes; omission would be preserved.
      globalSettings.theme_custom = null;
      for (const key of Object.keys(THEME_DEFAULTS)) {
        delete globalSettings[key];
      }
      saveGlobalSettings();
      applyGlobalSettings();
    });
  }
}

function resolveShade(value, theme) {
  const text = trimmedText(value);
  if (typeof text === 'string' && text.startsWith('role:')) {
    return theme['theme_' + text.slice(5)] || null;
  }
  return cleanHex(text);
}

function roleName(role) {
  const found = COLOUR_ROLES.find((entry) => entry[0] === role);
  return found ? found[1] : null;
}

function colourKey(control) {
  return control.dataset.setting !== undefined ? control.dataset.setting : control.dataset.global;
}

function colourStore(control) {
  return control.dataset.setting !== undefined ? settings : globalSettings;
}

function buildColourControls(root) {
  for (const control of root.querySelectorAll('[data-colour]')) {
    if (control.colourParts) {
      continue;
    }
    const swatch = document.createElement('span');
    swatch.dataset.swatch = '';
    const select = document.createElement('select');
    // A <label for> cannot name a <span>, so the select takes its row's label as its name.
    const rowLabel = control.closest('.row') && control.closest('.row').querySelector('label');
    if (rowLabel && rowLabel.textContent) {
      select.setAttribute('aria-label', rowLabel.textContent);
    }
    select.appendChild(option('', 'Default'));
    for (const [role, name] of COLOUR_ROLES) {
      select.appendChild(option('role:' + role, name));
    }
    select.appendChild(option('custom', 'Custom…'));
    const picker = document.createElement('input');
    picker.type = 'color';
    picker.hidden = true;
    // Explicit per-colour reset: picking Default in the dropdown
    // worked, but nothing said so. Disabled while already at the
    // theme default, so the button never claims a change it
    // would not make.
    const reset = document.createElement('button');
    reset.type = 'button';
    reset.dataset.colourReset = '';
    reset.textContent = 'Reset';
    reset.title = 'Reset to theme default';
    reset.setAttribute('aria-label', 'Reset to theme default');
    control.colourParts = { swatch, select, picker, reset };
    control.appendChild(swatch);
    control.appendChild(select);
    control.appendChild(picker);
    control.appendChild(reset);
    reset.addEventListener('click', () => {
      if (colourStore(control)) {
        storeColour(control, null);
      }
    });

    select.addEventListener('change', () => chooseColour(control, select.value));
    // Custom colours preview live while picking, not only on close.
    // The pick captures its value: a re-render in the debounce window
    // (an ack adopting globals, an external reset) must not change
    // what the pick stores, and the settled change cancels its twin.
    let pending = null;
    picker.addEventListener('change', () => {
      cancelDebounce(pending);
      pending = null;
      storeColour(control, picker.value);
    });
    picker.addEventListener('input', () => {
      cancelDebounce(pending);
      const value = picker.value;
      pending = debounceSave(() => storeColour(control, value), 150);
    });
  }
}

function chooseColour(control, choice) {
  if (choice === '') {
    storeColour(control, null);
  } else if (choice === 'custom') {
    // The last custom colour picked for this control is remembered
    // across Default/role switches, so returning to Custom restores
    // it instead of forgetting it; a first Custom starts from the
    // colour the key shows now, so opening the picker changes nothing.
    storeColour(control, control.lastCustomColour
      || (HEX_COLOUR.test(control.shownColour) ? control.shownColour : currentTheme().theme_accent));
  } else {
    storeColour(control, choice);
  }
}

function storeColour(control, value) {
  const store = colourStore(control);
  if (!store) {
    return;
  }
  if (value === null) {
    delete store[colourKey(control)];
  } else {
    store[colourKey(control)] = value;
    const hex = cleanHex(value);
    if (hex) {
      control.lastCustomColour = hex;
    }
  }
  if (control.dataset.setting !== undefined) {
    saveSettings();
  } else {
    saveGlobalSettings();
  }
  renderColourControls();
}

function renderColourControls() {
  const theme = currentTheme();
  for (const control of document.querySelectorAll('[data-colour]')) {
    const store = colourStore(control);
    const pageRole = control.dataset.roleSetting && settings ? settings[control.dataset.roleSetting] : undefined;
    const { select, picker, reset } = control.colourParts;
    select.disabled = !store;
    picker.disabled = !store;
    if (reset) {
      reset.disabled = !store || store[colourKey(control)] === undefined;
    }
    renderColour(control, store ? store[colourKey(control)] : undefined, theme, pageRole);
  }
}

function renderColour(control, value, theme, pageRole) {
  const { swatch, select, picker } = control.colourParts;
  // A switch toggle's On colour starts as Ready, not Accent.
  const dataDefault =
    control.dataset.defaultSwitch !== undefined && settings && settings.toggle_style === 'switch'
      ? control.dataset.defaultSwitch
      : control.dataset.default || '';
  const defaultRole = pageRole && roleName(pageRole)
    ? pageRole
    : dataDefault.startsWith('role:') ? dataDefault.slice(5) : null;
  const named = defaultRole && roleName(defaultRole);
  select.options[0].textContent = named ? 'Default (' + named + ')' : 'Default';
  const custom = select.options[select.options.length - 1];

  custom.textContent = 'Custom…';
  let shown;
  const stored = trimmedText(value);
  if (typeof stored === 'string' && stored.startsWith('role:') && roleName(stored.slice(5))) {
    select.value = stored;
    picker.hidden = true;
    shown = resolveShade(stored, theme);
  } else if (cleanHex(stored)) {
    custom.textContent = 'Custom';
    select.value = 'custom';
    shown = cleanHex(stored);
    control.lastCustomColour = shown;
    picker.value = shown;
    picker.hidden = false;
  } else {
    select.value = '';
    picker.hidden = true;
    shown = defaultRole ? resolveShade('role:' + defaultRole, theme) : resolveShade(dataDefault, theme);
  }
  control.shownColour = shown;
  if (control.colourParts.reset) {
    // Disabled whenever resetting would change nothing visible:
    // no stored value, the default role stored by name, a hex
    // equal to the theme default, or an invalid stored value
    // already shown as Default.
    const defaultShown = defaultRole
      ? resolveShade('role:' + defaultRole, theme) : resolveShade(dataDefault, theme);
    const atDefault = value === undefined
      || (typeof stored === 'string' && stored.startsWith('role:')
        && stored.slice(5) === defaultRole)
      || (cleanHex(stored) && defaultShown
        && cleanHex(stored).toLowerCase() === defaultShown.toLowerCase())
      || !(typeof stored === 'string' && stored.startsWith('role:')
        && roleName(stored.slice(5))) && !cleanHex(stored);
    control.colourParts.reset.disabled = Boolean(atDefault);
  }
  swatch.style.background = shown || 'transparent';
}

// Clears every colour setting in the button's group. A page role is not a colour setting here.
function resetColours(button) {
  const group = button.closest('details') || document;
  let local = false;
  let global = false;
  for (const control of group.querySelectorAll('[data-colour]')) {
    const store = colourStore(control);
    if (!store) {
      continue;
    }
    delete store[colourKey(control)];
    if (control.dataset.setting !== undefined) {
      local = true;
    } else {
      global = true;
    }
  }
  if (local) {
    saveSettings();
  }
  if (global) {
    saveGlobalSettings();
  }
  renderColourControls();
}

// -------------------------------------------------------------------------------------------
// Icon pickers
// -------------------------------------------------------------------------------------------

// `<div data-icon-picker data-setting="…">` saves '' (removed: the default), a built-in name,
// `none`, `sc:<id>` from icons.js or `file:<path>`. It saves itself; the generic loops skip it.
const BUILTIN_ICONS = [
  { value: '', name: 'Visor trefoil', id: '11-hazard/radiation__Radiation' },
  { value: 'common', name: 'Common trefoil', id: '11-hazard/radiation__icon_common_radiation' },
  { value: 'ringed', name: 'Ringed trefoil', id: '11-hazard/radiation__icon_common_bio_hazard' },
  { value: 'damage', name: 'Radiation damage', id: '11-hazard/radiation__icon_common_status_widget_radiation_damage' },
  { value: 'suit', name: 'Suited figure', id: '11-hazard/radiation__RadiationMan' },
  { value: 'skull', name: 'Skull', id: '11-hazard/radiation__icon_common_misc_hazard' },
];

function iconPreview(id) {
  return '../imgs/icons/' + id + '.svg';
}

function shippedIcons() {
  return Array.isArray(window.SC_ICONS) ? window.SC_ICONS : [];
}

function buildIconPickers(root) {
  for (const picker of root.querySelectorAll('[data-icon-picker]')) {
    if (picker.iconParts) {
      continue;
    }
    const current = document.createElement('button');
    current.type = 'button';
    current.dataset.iconCurrent = '';
    const currentImage = document.createElement('img');
    currentImage.alt = '';
    const currentName = document.createElement('span');
    current.appendChild(currentImage);
    current.appendChild(currentName);

    const browse = document.createElement('div');
    browse.dataset.iconBrowse = '';
    browse.hidden = true;
    const search = document.createElement('input');
    search.type = 'text';
    search.placeholder = 'Search icons';
    search.dataset.iconSearch = '';
    const grid = document.createElement('div');
    grid.dataset.iconGrid = '';
    const groups = [{ name: 'Hazard (classic)', icons: BUILTIN_ICONS }];
    for (const icon of shippedIcons()) {
      let group = groups.find((entry) => entry.name === icon.group);
      if (!group) {
        group = { name: icon.group, icons: [] };
        groups.push(group);
      }
      group.icons.push({ value: 'sc:' + icon.id, name: icon.name, id: icon.id });
    }
    const buttons = [];
    for (const group of groups) {
      const block = document.createElement('div');
      block.dataset.iconGroup = group.name;
      const heading = document.createElement('div');
      heading.dataset.iconHeading = '';
      heading.textContent = group.name;
      block.appendChild(heading);
      for (const icon of group.icons) {
        const button = document.createElement('button');
        button.type = 'button';
        button.dataset.iconValue = icon.value;
        button.title = icon.name;
        button.setAttribute('aria-label', icon.name);
        button.searchText = [icon.name, group.name, icon.id].join(' ').toLowerCase();
        const image = document.createElement('img');
        image.alt = '';
        image.src = iconPreview(icon.id);
        button.appendChild(image);
        button.addEventListener('click', () => storeIcon(picker, icon.value));
        block.appendChild(button);
        buttons.push(button);
      }
      grid.appendChild(block);
    }

    const actions = document.createElement('span');
    actions.setAttribute('class', 'pair');
    const custom = document.createElement('button');
    custom.type = 'button';
    custom.dataset.iconCustom = '';
    custom.textContent = 'Custom file…';
    const none = document.createElement('button');
    none.type = 'button';
    none.dataset.iconValue = 'none';
    none.textContent = 'None';
    const file = document.createElement('input');
    file.type = 'file';
    file.accept = '.svg,.png,image/svg+xml,image/png';
    file.hidden = true;
    actions.appendChild(custom);
    actions.appendChild(none);
    actions.appendChild(file);

    browse.appendChild(search);
    browse.appendChild(grid);
    browse.appendChild(actions);
    picker.appendChild(current);
    picker.appendChild(browse);
    picker.iconParts = { current, currentImage, currentName, browse, search, grid, buttons, none, file };

    current.addEventListener('click', () => {
      browse.hidden = !browse.hidden;
    });
    search.addEventListener('input', () => filterIcons(picker, search.value));
    none.addEventListener('click', () => storeIcon(picker, 'none'));
    custom.addEventListener('click', () => {
      if (file.click) {
        file.click();
      }
    });
    file.addEventListener('change', () => {
      const path = pickedPath(file);
      if (path) {
        storeIcon(picker, 'file:' + path);
      }
    });
  }
}

// Every word must appear in the icon's name, group or id. A group with no match hides.
function filterIcons(picker, text) {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  const { grid, buttons } = picker.iconParts;
  for (const button of buttons) {
    button.hidden = !words.every((word) => button.searchText.includes(word));
  }
  for (const block of grid.querySelectorAll('[data-icon-group]')) {
    block.hidden = ![...block.querySelectorAll('[data-icon-value]')].some((button) => !button.hidden);
  }
}

function storeIcon(picker, value) {
  if (value === '') {
    delete settings[picker.dataset.setting];
  } else {
    settings[picker.dataset.setting] = value;
  }
  saveSettings();
  renderIconPickers();
}

// What a saved value shows as: its name and, for a built-in or shipped icon, its preview.
function describeIcon(value) {
  const builtin = BUILTIN_ICONS.find((icon) => icon.value === (value || ''));
  if (builtin) {
    return { name: builtin.name, id: builtin.id };
  }
  if (value === 'none') {
    return { name: 'None', id: null };
  }
  if (value.startsWith('sc:')) {
    const id = value.slice(3);
    const shipped = shippedIcons().find((icon) => icon.id === id);
    return { name: shipped ? shipped.name : id, id };
  }
  if (value.startsWith('file:')) {
    const name = value.slice(5).split(/[\\/]/).pop();
    return { name: 'Custom: ' + name, id: null };
  }
  return { name: value + ' (unknown: the default is drawn)', id: null };
}

function renderIconPickers() {
  for (const picker of document.querySelectorAll('[data-icon-picker]')) {
    if (!picker.iconParts) {
      continue;
    }
    const value = settings[picker.dataset.setting];
    const shown = typeof value === 'string' ? value : '';
    const { current, currentImage, currentName, buttons, none } = picker.iconParts;
    const described = describeIcon(shown);
    currentName.textContent = described.name;
    current.title = described.name;
    currentImage.hidden = !described.id;
    currentImage.src = described.id ? iconPreview(described.id) : '';
    for (const button of [...buttons, none]) {
      button.setAttribute('aria-pressed', String(button.dataset.iconValue === shown));
    }
  }
}

// A page row offers the shipped pages, its fallback if it has one, and Don't switch. A stored name
// of the player's own is added as "(custom)", so a <select> cannot silently blank it.
function fillPageSelect(select, value) {
  select.textContent = '';
  for (const name of PAGE_NAMES) {
    select.appendChild(option(name, name));
  }
  if (select.dataset.pages) {
    select.appendChild(option('same', select.dataset.pages));
  }
  select.appendChild(option('none', "Don't switch"));
  const offered = [...select.options].some((item) => item.value === value) || (value && shippedPage(value));
  if (value && !offered) {
    select.appendChild(option(value, value + ' (custom)'));
  }
}

// One tick per deck the app reports, ticked unless its id is in profile_decks_off.
function renderDecks() {
  const box = document.getElementById('global-decks');
  if (!box) {
    return;
  }
  box.textContent = '';
  const devices = (
    registrationInfo && Array.isArray(registrationInfo.devices) ? registrationInfo.devices : []
  ).filter((device) => device && typeof device.id === 'string' && device.id !== '');
  if (devices.length === 0) {
    const none = document.createElement('span');
    none.textContent = 'No deck connected';
    box.appendChild(none);
    return;
  }
  const off = new Set(decksOff());
  for (const device of devices) {
    const row = document.createElement('div');
    row.className = 'checkbox';
    const tick = document.createElement('input');
    tick.type = 'checkbox';
    tick.dataset.device = device.id;
    tick.checked = !off.has(device.id);
    tick.disabled = globalSettings === null;
    tick.addEventListener('change', () => saveDeck(tick));
    const label = document.createElement('span');
    const name = device.name || device.id;
    label.textContent =
      device.type === undefined || device.type === null ? name : name + ' (' + deckKind(device.type) + ')';
    row.appendChild(tick);
    row.appendChild(label);
    box.appendChild(row);
  }
}

function decksOff() {
  const off = globalSettings && globalSettings.profile_decks_off;
  return Array.isArray(off) ? off : [];
}

// Ids of decks that are not connected stay in the list, so an unplugged deck keeps its setting.
function saveDeck(tick) {
  if (globalSettings === null) {
    return;
  }
  const off = new Set(decksOff());
  if (tick.checked) {
    off.delete(tick.dataset.device);
  } else {
    off.add(tick.dataset.device);
  }
  globalSettings.profile_decks_off = [...off];
  saveGlobalSettings();
}

function deckKind(type) {
  return DECK_KINDS[String(type)] || 'device type ' + type;
}
