// The shell surround follows the Appearance theme from the globals:
// Default/Pinned/Custom resolve in ui.html, Auto follows the
// plugin's resolved-theme report (only the plugin knows the ship),
// and key geometry never changes.
// Run by the deckview Rust tests; `node deckview/tests/shell_theme.js`
// also works.

'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

// CRLF-normalize like banner_telemetry.js (Windows CI checkout).
const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'ui.html'), 'utf8')
  .replace(/\r\n?/g, '\n');

assert.ok(/\.key \{[^}]*border-radius: 14px/.test(html), 'rounded keys keep radius 14');

const start = html.indexOf('const SHELL_THEMES');
const end = html.indexOf('function showGlobals()');
assert.ok(start >= 0 && end > start, 'shell theme block found');
const vars = {};
const context = vm.createContext({
  document: { documentElement: { style: { setProperty: (k, v) => { vars[k] = v; } } } },
});
vm.runInContext(html.slice(start, end), context, { filename: 'ui.html theme block' });

context.applyShellTheme({ theme_source: 'pinned', theme_pinned: 'drake' });
assert.strictEqual(vars['--accent'], '#e4802f');
assert.strictEqual(vars['--text'], '#e7d6c0');
assert.strictEqual(vars['--key'], '#100b06');

context.applyShellTheme({
  theme_source: 'pinned', theme_pinned: 'drake',
  theme_custom: { drake: { accent: '#123456' } },
});
assert.strictEqual(vars['--accent'], '#123456', 'Customize tweak reaches the shell');

context.applyShellTheme({ theme_source: 'custom', theme_custom: { custom: { panel: '#010203' } } });
assert.strictEqual(vars['--key'], '#010203');
assert.strictEqual(vars['--accent'], '#3d9df2', 'Custom starts from the StarDeck palette');

// Auto with no plugin report yet: Default, never a guessed ship.
context.applyShellTheme({ theme_source: 'auto' });
assert.strictEqual(vars['--accent'], '#3d9df2', 'Auto without a report stays Default');

// Auto follows the plugin-resolved manufacturer, tweaks included.
context.applyShellTheme(
  { theme_source: 'auto', theme_custom: { aegis: { accent: '#123456' } } },
  { source: 'auto', id: 'aegis', name: 'Aegis Dynamics', manufacturer: 'Aegis Dynamics' });
assert.strictEqual(vars['--accent'], '#123456', 'Auto tweak on the resolved maker');
assert.strictEqual(vars['--text'], '#c6dee8', 'Auto surround is the ship maker');
assert.strictEqual(vars['--key'], '#070d11');

// A report made under another source is stale for Auto.
context.applyShellTheme({ theme_source: 'auto' },
  { source: 'pinned', id: 'drake', name: 'Drake', manufacturer: 'Aegis Dynamics' });
assert.strictEqual(vars['--accent'], '#3d9df2', 'stale pinned report does not name Auto');

// Auto in an unknown ship resolves Default: legacy colours apply.
context.applyShellTheme(
  { theme_source: 'auto', theme_accent: '#112233' },
  { source: 'auto', id: 'default', name: 'Default (StarDeck)', manufacturer: 'Vanduul' });
assert.strictEqual(vars['--accent'], '#112233', 'Auto unknown maker is legacy Default');

context.applyShellTheme({ theme_accent: '#112233', theme_face: '#000000' });
assert.strictEqual(vars['--accent'], '#112233', 'legacy Default colours still apply');
assert.strictEqual(vars['--key'], '#000000');

// Bogus/absent pinned reads as the plugin's Drake default, in the
// shell exactly as on the keys (not Default).
context.applyShellTheme({ theme_source: 'pinned', theme_pinned: 'bogus' });
assert.strictEqual(vars['--accent'], '#e4802f', 'unknown pinned falls back to Drake');
context.applyShellTheme({ theme_source: 'pinned' });
assert.strictEqual(vars['--accent'], '#e4802f', 'absent pinned falls back to Drake');

// Whitespace-stored values read as the plugin reads them (trimmed):
// " pinned " / " anvil " / " #123456 " are that theme/colour on the
// keys, so the surround must not fall back to Default/Drake/stock.
context.applyShellTheme({
  theme_source: ' pinned ', theme_pinned: ' anvil ',
  theme_custom: { anvil: { accent: ' #123456 ' } },
});
assert.strictEqual(vars['--accent'], '#123456', 'whitespace pinned/tweak reads trimmed');
assert.strictEqual(vars['--text'], '#c4e7df', 'whitespace pinned is Anvil, not Drake');
context.applyShellTheme({ theme_accent: ' #112233 ', theme_face: ' #000000 ' });
assert.strictEqual(vars['--accent'], '#112233', 'whitespace legacy colour reads trimmed');
assert.strictEqual(vars['--key'], '#000000');

console.log('shell theme ok');
