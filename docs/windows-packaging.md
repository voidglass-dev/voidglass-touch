# Windows packaging

How the Voidglass Touch Windows zip is built, what is in it, and how to
verify it. For installing and running it, see
[`packaging/README-FIRST.txt`](../packaging/README-FIRST.txt), which ships
in the zip.

Voidglass Touch is an unofficial fork of StarDeck under the Star Citizen
Developer Terms and Licence in [`LICENSE`](../LICENSE): free,
non-commercial and for Star Citizen only. This project is unofficial
and independent. It is neither endorsed nor supported by Roberts Space
Industries or Cloud Imperium Games. By default, the Windows host connects to the game locally and serves paired devices on the trusted home network. Never forward port 8642.

**Verification status.** Results are recorded by build. A pass on one
build does not carry to the next, and untested items stay open below.

Run 30 at 373c9737 passed packaging. All 1,031 hashes matched. This candidate is withheld. Verify the replacement tag, zip and both programs together. Record Windows first run, pairing, revocation and recorder results against that exact zip.

The launcher passes no `--demo`: the first packaged launch starts on
the real game (demo off), and the Telemetry selector's choice is then
remembered across restarts in `edits.globals.json` beside
`edits.json`, with the other plugin-wide settings. A forwarded
`--demo` overrides the saved mode for that launch only; `deckview.sh`
passes `--demo data` for development. Because the choice is
remembered, a later launch can start in Demo from a saved preference:
check the banner and the selector before recording any result.

## What ships

`dist/VoidglassTouch-windows.zip` contains one top folder,
`VoidglassTouch-windows/`, plus a sidecar
`dist/VoidglassTouch-windows.zip.sha256` next to the zip (not inside it)
holding the zip's SHA-256:

| Path in zip | What it is |
|---|---|
| `voidglass-touch.exe` | Start voidglass-touch.exe without arguments. It loads the bundle copy of sc-streamdeck.exe. No shortcut ships. |
| `README-FIRST.txt` | Install, pairing, firewall, hash and Defender guidance for the user. |
| `Start-VoidglassTouch.bat` | The optional batch launcher specifies the identical top-level copy. Keep both. |
| `sc-streamdeck.exe` | The StarDeck plugin core (`sc-streamdeck` crate), byte-identical to the bundle copy. Keep both. |
| `com.cloudimperiumgames.stardeck.sdPlugin/` | The plugin bundle: `manifest.json`, `profiles/` (`.streamDeckProfile` files), `imgs/`, `propertyinspector/`, `assistant/`, `layouts/`, and a second, byte-identical copy of `sc-streamdeck.exe` inside the bundle — that is where the manifest `CodePathWin` and deckview's Windows default plugin path expect it. |
| `LICENSE`, `NOTICE`, `TRADEMARKS.md`, `THIRD_PARTY_LICENSES.md`, `THIRD_PARTY_NOTICES.txt`, `LICENSES/` | Licence and trademark terms. They travel with every copy. |
| `SHA256SUMS.txt` | SHA-256 of every other file in the package, relative paths, `sha256sum` format. It cannot contain its own hash; the zip sidecar covers the whole archive. |

The bundle directory name and the action UUIDs inside it are unchanged
from upstream StarDeck so upstream updates merge cleanly. They are
internal identifiers, not branding or endorsement; the user-facing name
everywhere is Voidglass Touch (the scripts refuse to package a manifest
whose `Name` is not `Voidglass Touch`).

This zip is the touchscreen build only. It is **not** a
`.streamDeckPlugin` installer for the Stream Deck app — that is still
built separately with `cargo xtask package`, and the Stream Deck app is
not needed to run the touchscreen.

Not shipped: Rust sources and test harnesses, `target/`, `.git/`, `edits.json` /
`edits.globals.json` (user edits and plugin-wide settings, passphrase
included, live in `%LOCALAPPDATA%\VoidglassTouch\`), pairing codes, or any
build-machine absolute paths in `SHA256SUMS.txt`. The zip inspection step
rejects `target/`, `.git/`, `edits.json`, `..` and absolute entries.

## Build

### On GitHub Actions (no manual binary push)

`.github/workflows/windows.yml` builds the zip on `windows-latest` on every
push to `main` (and on manual dispatch) and uploads
`VoidglassTouch-windows.zip` plus its `.sha256` sidecar as the
`VoidglassTouch-windows` artefact (kept 14 days).

The repository was seeded by text-only snapshot pushes, so 145
tracked binary files are not in git: the 6 embedded fonts, 138 golden-test
PNGs and 1 sc-icons PNG. All 145 are byte-identical to upstream StarDeck
v1.0.1, so the workflow restores them first with
`scripts/fetch-upstream-binaries.py`, which downloads the pinned upstream
commit (`8e7c47f9f8834e31eb4363d9aff0d7fbd1ffc78b`), writes only the paths listed in
`scripts/upstream-binaries.sha256`, and aborts before writing anything if
any SHA-256 differs. The 4 Voidglass-branded plugin/category PNGs are
deliberately not in that list — they differ from upstream and are
regenerated from `tools/brand/voidglass_mark.svg` by `cargo xtask
brand-art` in the generate sequence, so CI can never restore CIG branding
over them. The workflow then runs the generation sequence CI actually uses, in
this order:

```powershell
cargo xtask generate        # first run: writes the manifest, then stops on missing art; that failure is expected
cargo xtask placeholder-art
cargo xtask brand-art
cargo xtask ann-art
cargo xtask asset-art
cargo xtask generate        # must pass
cargo test --locked --workspace
cargo test --locked --manifest-path deckview/Cargo.toml
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

A single `cargo xtask generate` on a fresh checkout is not enough: the
art steps between the two `generate` runs create the files the second
run checks for.

Two limits of that CI sequence, stated plainly. The `cargo xtask`
alias in `.cargo/config.toml` is `cargo run -p xtask --` with no
`--locked`, so generation in CI is not a locked build and can update
`Cargo.lock` instead of using it as committed. And the workflow does
not install or check Node: without Node on the runner, the Rust test
wrappers print `SKIPPED` and can still return success, so a green run
alone does not prove the JavaScript tests ran. Check the test logs
for `SKIPPED` before treating a run as a release check. The native
sequence below is the locked, Node-checked form.

One CI step exists purely for a `freetype-sys` build-script bug:
its bundled libpng includes `"zlib.h"`, but the build script hardcodes
a relative include path that does not exist inside the crate and
ignores the include metadata `libz-sys` emits. Linux masks this with
`/usr/include/zlib.h`; MSVC has no system zlib, so the first CI run
failed with `C1083: Cannot open include file: 'zlib.h'`. No vcpkg or
system zlib install is the fix — on MSVC `libz-sys` already builds
its bundled zlib statically and copies `zlib.h`/`zconf.h` into its
`OUT_DIR/include`, so the workflow builds `libz-sys` first and puts
that directory on the `INCLUDE` environment variable (the MSVC
header search path) for the remaining steps, with `VCPKGRS_DISABLE=1`
so a vcpkg tree on the runner image cannot divert `libz-sys` to a
different zlib. The workflow writes `INCLUDE` to `GITHUB_ENV`, which
only affects later runner steps. It does not update a local shell:
a native build must set `INCLUDE` and `VCPKGRS_DISABLE` in the shell
that builds, as in the native sequence below.

CI also runs the recording-backend hold tests
(`crates/sc-streamdeck/tests/holds.rs`): a tap on a destructive action
records no trigger call at the mock game backend, and holding through
the gate records exactly one, so the hold gate is checked by what was
sent, not only by what the deck showed.

CI proves a zip builds and packages. The 24 Dec 2026 zip also ran on a
real Windows PC and iPad with demo data (see verification status above),
but no zip is verified against the real game until the first-run
checklist below passes.

Target is `x86_64-pc-windows-msvc` only (Windows 10+, 64-bit). There is
no ARM64 or 32-bit build.

The two binaries come from two different Cargo workspaces:

- `sc-streamdeck.exe`: root workspace, `cargo build --release -p sc-streamdeck`
  → `target/x86_64-pc-windows-msvc/release/sc-streamdeck.exe`
- `voidglass-touch.exe`: the `deckview` crate is excluded from the root
  workspace, so it builds by manifest path,
  `cargo build --release --manifest-path deckview/Cargo.toml`
  → `deckview/target/x86_64-pc-windows-msvc/release/voidglass-touch.exe`

Both are built with `--remap-path-prefix` flags mirroring
`xtask/src/package.rs` (`$HOME`/`%USERPROFILE%` → `/build`, the checkout
→ `/stardeck`) so build-machine paths and user names do not end up in
the shipped binaries. One deliberate difference from xtask: the
`--config target.…rustflags=[…]` value also repeats
`-C target-feature=+crt-static` from `.cargo/config.toml`, because a
`--config` rustflags value replaces rather than merges with the config
file — without it the binaries would need `VCRUNTIME140.dll` on the
player's PC.

### On Windows (native)

From a fresh clone of the repository, run the whole sequence
in one PowerShell shell, in this order. Environment variables set in
one shell do not carry to the next, so preflight, restore, the zlib
step, generation, tests and packaging all belong in the same shell.
[CONTRIBUTING.md](../CONTRIBUTING.md) carries the same sequence for
contributors.

Prerequisites:

- Rust 1.95 or later, then `rustup target add x86_64-pc-windows-msvc`
- Visual Studio Build Tools, "Desktop development with C++" workload
  (linker + FreeType for key art generation)
- `protoc` on `PATH` (the telemetry protocol build runs it)
- Python 3, for the pinned binary restore
- Node.js on `PATH`, for the JavaScript tests the Rust wrappers run

```powershell
$ErrorActionPreference = 'Stop'

# 1. Preflight, fail closed. Without Node the Rust wrappers print
#    SKIPPED and can still return success, so stop here rather than
#    record a green run that skipped the JavaScript tests.
node --version
if ($LASTEXITCODE -ne 0) { throw 'Node.js is required and must be on PATH' }
protoc --version
if ($LASTEXITCODE -ne 0) { throw 'protoc is required and must be on PATH' }
python --version
if ($LASTEXITCODE -ne 0) { throw 'Python 3 is required and must be on PATH' }
rustc --version
cargo --version

# 2. Restore the pinned upstream binaries, then verify every hash.
python scripts/fetch-upstream-binaries.py
if ($LASTEXITCODE -ne 0) { throw 'pinned binary restore failed' }
python scripts/fetch-upstream-binaries.py --check
if ($LASTEXITCODE -ne 0) { throw 'pinned binary verification failed' }

# 3. Bundled zlib headers in this shell. VCPKGRS_DISABLE must be set
#    before libz-sys builds. GITHUB_ENV in the workflow does not
#    update a local shell, so set INCLUDE here, for this shell only.
$env:VCPKGRS_DISABLE = '1'
cargo build --locked -p libz-sys
if ($LASTEXITCODE -ne 0) { throw 'libz-sys build failed' }
$headers = @(Get-ChildItem -Path 'target\debug\build\libz-sys\*\out\include\zlib.h', 'target\debug\build\libz-sys-*\out\include\zlib.h' -File -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending)
if ($headers.Count -lt 1) { throw 'libz-sys did not produce out\include\zlib.h; freetype-sys would fail with C1083 zlib.h' }
$include = $headers[0].Directory.FullName
if (-not (Test-Path -LiteralPath (Join-Path $include 'zconf.h') -PathType Leaf)) { throw "zconf.h missing next to zlib.h in $include" }
$env:INCLUDE = "$include;$env:INCLUDE"
Write-Host "Bundled zlib headers for this shell: $include"

# 4. Generate, locked. The cargo xtask alias is cargo run -p xtask --
#    with no --locked, so use the locked form for a release check.
#    The first generate stops on missing art; that failure is
#    expected. The last generate must pass.
cargo run --locked -p xtask -- generate
cargo run --locked -p xtask -- placeholder-art
if ($LASTEXITCODE -ne 0) { throw 'placeholder-art failed' }
cargo run --locked -p xtask -- brand-art
if ($LASTEXITCODE -ne 0) { throw 'brand-art failed' }
cargo run --locked -p xtask -- ann-art
if ($LASTEXITCODE -ne 0) { throw 'ann-art failed' }
cargo run --locked -p xtask -- asset-art
if ($LASTEXITCODE -ne 0) { throw 'asset-art failed' }
cargo run --locked -p xtask -- generate
if ($LASTEXITCODE -ne 0) { throw 'final generate failed' }

# 5. Test, locked, with Node present from the preflight. Check the
#    output for SKIPPED: a skipped JavaScript test is a failed
#    release check, not a pass.
cargo test --locked --workspace
if ($LASTEXITCODE -ne 0) { throw 'workspace tests failed' }
cargo test --locked --manifest-path deckview/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw 'deckview tests failed' }
cargo fmt --check
if ($LASTEXITCODE -ne 0) { throw 'cargo fmt check failed' }
cargo clippy --locked --workspace --all-targets
if ($LASTEXITCODE -ne 0) { throw 'clippy failed' }

# 6. Package, still in the same shell.
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
if ($LASTEXITCODE -ne 0) { throw 'packaging failed' }
```

The packaging script builds the release binaries without `--locked`,
so step 6 is not itself a locked build. Check that `Cargo.lock` and
`deckview/Cargo.lock` are unchanged after packaging; a changed
lockfile means the package was not built from the locked
dependencies the tests used. Record the zip SHA-256 the script
prints, and verify the build label against that hash.

### On Linux (cross-compile)

Prerequisites:

- Rust 1.95 or later, then `rustup target add x86_64-pc-windows-msvc`
- `cargo install cargo-xwin`, plus Clang and LLD
  (`sudo apt install build-essential clang lld`)
- `protoc` (`sudo apt install protobuf-compiler`)

```bash
scripts/package-windows.sh
```

`cargo-xwin` downloads the MSVC CRT and Windows SDK import libraries
(`kernel32.lib`, `ws2_32.lib`, …) from Microsoft. That download is under
Microsoft's licence terms, which cargo-xwin asks you to accept; only run
it if you accept those terms. Without those libraries the Rust code
still compiles for the Windows target but linking fails — there is no
supported way to produce the `.exe` files from Linux without them, and
the script fails rather than substituting a Linux binary.

### Options (both scripts)

| PowerShell | Bash | Meaning |
|---|---|---|
| `-SkipBuild` | `--skip-build` | Package the already-built release binaries; still PE-checks them and refuses any older than its sources. |
| `-AllowStale` | `--allow-stale` | Explicitly package a binary older than its sources (warning printed). Without it, a stale binary fails the package. |
| `-DistDir <dir>` | `--dist-dir <dir>` | Output directory instead of `dist/`. |

The scripts never regenerate the bundle. `manifest.json`, profiles and
key art come from the generation sequence above; if the bundle is
incomplete the script fails and says so, rather than silently
regenerating reviewed art.

## What the scripts check (fail closed)

In order; any failure aborts with a non-zero exit and **no new zip is
published** (the zip is written to a `.tmp` name and only renamed over
`VoidglassTouch-windows.zip` after inspection passes; a previous zip and
its sidecar stay untouched and consistent):

1. Required inputs exist: bundle `manifest.json`, `imgs/plugin.png`,
   `propertyinspector/pi.html`, at least one `profiles/*.streamDeckProfile`,
   launcher, README-FIRST, and the licence files. The manifest must say
   `Name: Voidglass Touch` and `CodePathWin: sc-streamdeck.exe`.
2. Build tools present (cargo, protoc, the Windows Rust target, and
   cargo-xwin off Windows) — checked before building, with the install
   command in the error.
3. Both binaries exist, are not symlinks, are newer than their sources
   (or `-AllowStale`/`--allow-stale` was given), and are structurally
   sound PE32+ x86-64 executables: `MZ` header, PE signature, machine
   type `0x8664`, PE32+ optional header, a sane section table with raw
   data inside the file, an entry point inside a section, and at least
   64 KiB (a header-only stub aborts). A Linux ELF, 32-bit PE or ARM64
   PE aborts the package. Each binary must also contain its own identity
   strings (`This PC: http://localhost:` / the plugin UUID), so a
   padded but structurally valid PE that is not this program aborts too.
   This check runs on the build outputs and again on the staged copies.
4. Bundle allowlist + clean staging: the bundle must match the exact
   expected tree derived from `manifest.json` (icons, state images,
   encoder icons/layouts, assistant files, profile names), the generated
   property-inspector lists (`pi.html` script srcs, `icons.js` ids) and a
   short explicit generated-files list; `LICENSES/` must contain exactly
   its four licence files. Manifest profile names must match
   `profiles.toml` and manifest actions must match `assistant.toml`, so a
   stale bundle aborts instead of shipping. A symlink anywhere in the
   bundle or `LICENSES/`, any extra file (allowed-extension junk, nested
   junk, stale notes, `edits.json`), or any missing expected file aborts
   the package. The one known exception is a
   `sc-streamdeck.exe` already in the bundle, which is replaced with the
   fresh plugin exe. `dist/VoidglassTouch-windows/` is deleted and
   rebuilt from scratch (guarded to that exact path), and removed again
   if packaging fails, so stage and zip can never diverge.
5. The top-level and bundle copies of `sc-streamdeck.exe` are
   byte-identical (SHA-256 compared).
6. `SHA256SUMS.txt` is generated over the staged tree, the zip is
   written with sorted entries under the single top folder, then
   re-opened and inspected: required entries present, profiles and
   `imgs/` present, no forbidden entries, and the three `.exe` entries
   hash-identical to the staged files. The full listing (sizes + names)
   is printed.
7. The zip is hashed and the `.sha256` sidecar is written to a temp name
   **before** either file is published; only then are zip and sidecar
   renamed into place, so a sidecar failure cannot leave a new zip with
   a stale sidecar. The script prints the staging path, zip path, size
   and SHA-256.

The zip is not claimed reproducible: entry timestamps are the staged
files' mtimes and the binaries embed build timestamps. Compare hashes
of a specific published zip via its sidecar, not across rebuilds.

## Launcher behaviour

`Start-VoidglassTouch.bat` resolves everything relative to its own
folder (`%~dp0`), so the extracted folder can live anywhere, including a
path with spaces. It checks the four required paths exist, creates
`%LOCALAPPDATA%\VoidglassTouch\` if needed, prints a short
private-network warning, then runs the server in the foreground.
The server prints one concise pairing block: code, This PC link,
Device link and QR code, and the manual fallback. The `Manual:`
address is the LAN address and is for other devices only: opening it
on this PC pairs a restricted deck with no Edit layout or revoke and
still uses up the code. On this PC use the `This PC:` link, or type
the code at `http://localhost:8642/`, which pairs as the local
admin. Plugin and bundle paths print only with `--log debug`, and
adding any argument, `--log debug` included, leaves the
zero-argument packaged defaults, so it must not be used to check
them (see checklist step 2). The recommended device address prefers
a physical LAN interface; VPN and virtual addresses are labelled and
never chosen while a physical one exists. The server opens this PC's
browser itself once it is listening (`--open`, via ShellExecuteW on
Windows so the full `#pair=CODE` link reaches the default browser;
`explorer.exe <url>` opened Documents instead on a real packaged
build and must not be used; a failed start opens no dead tab). The
previous minimised
PowerShell poller vanished without opening anything on a real PC and
was removed. Every printed link (localhost, recommended LAN address,
other candidates) and the auto-open link carry the code in the URL
fragment like the QR code, so clicking pairs with nothing to type;
the plain address plus typed code remains the manual fallback. A valid link consumes its one-use code even for an already paired browser. Use the newest link for the next device. Paired from the PC itself through
`localhost`, it is the local admin (settings, Telemetry selector,
revoke), while LAN pairings, including
the `Manual:` LAN address opened on the PC itself, can press keys and
change only their own device settings. Revoking devices ends
sessions and replaces the code. It keeps your settings.
Each browser is its own deck (own profile/page, remembered per device),
up to 16 at once. The profile name opens a card picker (deck size,
key/dial counts, preview grid; snapshot carries each profile's
columns/rows/dials). Dial scrub sensitivity is a per-device setting
(localStorage, Slow 64 / Normal 44 / Fast 28 px presets plus a 24-72 px
slider, fewer px = faster; remainder preserved, 3 ticks/move cap,
tap-cancel over 14 px unchanged). "Edit layout" is explicit: on the
local-admin PC browser it toggles edit mode (tap selects, nothing
presses); on a LAN device the button is hidden —
settings/assign/inspector authority is unchanged. Edit mode also
drag-swaps tiles within the page (ghost follows finger/mouse, drop on
empty moves, Esc/off-deck cancels, key<->key and dial<->dial only);
the server `swap` message is local-admin + generation-bound, moves the
whole action (settings/states/name) and records both slots in
edits.json, so it survives restart; decks on other profiles/pages are
untouched, decks on the same page re-appear with a bumped generation.
The inspector's flat action dropdown is now a grouped/searchable
picker (Keys/Dials x Flight & ship systems / Instruments & status /
Navigation & mission / Pilot & game / Pages, icon+name+manifest
description, tap-to-place via the existing admin-only assign, clear
slot included). StarDeck's manifest declares 22 action types
(15 Keypad + 7 Encoder); the specific game action, title and icon are
chosen in the Property Inspector, mirroring upstream where the
Elgato app hosts the plugin, its Property Inspector and profiles.
Drag-from-picker onto a slot is the documented remainder; tap-to-place
plus drag-swap cover rearranging. Door lock: the key
mirrors telemetry `vehicle.state.doors.lock_state` (LOCKED = lit,
tested in `state_toggle.rs`); the yellow flash is the press-wait trace,
and not staying lit means telemetry never reported LOCKED, so no state
is faked.

```bat
voidglass-touch.exe --host 0.0.0.0 --port 8642 ^
  --bundle "<folder>\com.cloudimperiumgames.stardeck.sdPlugin" ^
  --plugin "<folder>\sc-streamdeck.exe" ^
  --edits "%LOCALAPPDATA%\VoidglassTouch\edits.json" --open
```

No `--demo` is passed: the first launch starts on the real game,
and the Telemetry selector's choice (`data`/`deaths`/`off`, in the
PC's paired admin browser) persists in `edits.globals.json` beside
the edits file, with the other plugin-wide settings (key intro,
theme, passphrase — plain text in the per-user folder, never sent
to LAN decks). A forwarded `--demo` overrides the saved mode for
that launch only, and incidental settings saves never write the
override over the saved mode. Choosing the mode the override
already shows also leaves the saved mode unchanged (it looks the
same as an incidental save); to save that mode, choose a different
mode first, then choose it again. The Telemetry selector is
hidden on LAN decks;
the banner carries the true demo/plugin state there. Extra arguments are forwarded
(`.\Start-VoidglassTouch.bat --profile "Voidglass Touch XL"` in
PowerShell); a
forwarded `--host`/`--port`/`--plugin`/`--bundle`/`--edits`/`--demo`
overrides the default (last value wins in
deckview's argument parser); the auto-opened browser URL uses the
actual bound port. No administrator rights are needed. Listening on
`0.0.0.0` is what lets a device on the LAN reach it; the pairing code
(10 minutes, one use, printed in the console) plus the session cookie
gate everything, settings/assign/restart stay local-admin only, and
dangerous actions are hold-to-confirm in the plugin (1.5 s hold, ring overlay; the adapter forces hold_to_confirm on for them and cancels in-flight holds on page/globals/settings change or disconnect). That is a
trusted-LAN design, not an internet-facing one: **never port-forward
8642**, and allow the Windows Firewall prompt for Private networks only.
The browser takes the code from the URL fragment, clears the address bar and posts the code to the local pairing endpoint. The QR/code appear only
in the console, the local-admin page (`/pair-qr`, admin session,
no-store), and the auto-open browser launch argument on this PC.

## Unsigned binaries and release

Publish the reviewed zip and matching sidecar with the SHA-256 in Releases. Check every internal hash and the final licence inventory. Follow README-FIRST for warnings. Leave detections quarantined. Test the public Issues route for support, privacy and general security reports. No private support or guaranteed reply, fix or timeline. Apply SECURITY.md and LICENSE sections 4-5.

## First-run checklist on Windows

Run once on a real Windows 10/11 x64 PC before calling a zip verified,
and record the zip SHA-256 it was run against:

1. Build (or copy) the zip + sidecar into one folder; in that folder,
   verify the zip hash in PowerShell
   (`Get-FileHash .\VoidglassTouch-windows.zip -Algorithm SHA256`)
   against the sidecar beside it and the SHA-256 published in the
   release notes. The sidecar alone only proves the two files agree
   with each other; a co-hosted digest cannot independently
   authenticate the publisher. Record the digest checked. Then extract to a fresh folder with
   a space in its path and, inside the extracted
   `VoidglassTouch-windows` folder, verify the whole manifest: every
   file listed in `SHA256SUMS.txt` must match its line, with no extra
   or missing files. Check all three program paths by name:
   `voidglass-touch.exe`, `sc-streamdeck.exe` in the extracted folder,
   and `com.cloudimperiumgames.stardeck.sdPlugin\sc-streamdeck.exe`
   inside the bundle. The two `sc-streamdeck.exe` copies must also
   match each other. The sidecar lives with the zip, outside the
   extracted folder; `SHA256SUMS.txt` lives inside it.
2. Double-click `voidglass-touch.exe` with no arguments. The
   packaged defaults apply only to a zero-argument launch: adding
   any argument, `--log debug` included, changes the test, because
   the program then falls back to loopback-only listening, no
   browser auto-open and a development edits path. Do not add
   `--log debug` to check the packaged launch. Direct start resolves
   the plugin copy inside the bundle
   (`com.cloudimperiumgames.stardeck.sdPlugin\sc-streamdeck.exe`).
   Confirm that from the running child process instead, on the
   unmodified launch: in PowerShell,
   `Get-CimInstance Win32_Process -Filter "Name='sc-streamdeck.exe'" | Select-Object ProcessId, ParentProcessId, ExecutablePath`
   must show the bundle copy, with the extracted
   `voidglass-touch.exe` as its parent. Record both image paths.
   Confirm no `Voidglass Touch.lnk` is in the extracted folder,
   Explorer shows the B2 Voidglass icon on the exe, and the console
   title reads `Voidglass Touch`. On Windows 11 the running taskbar
   button may show the Windows Terminal icon: Terminal owns that
   window, so record
   Explorer, Terminal tab, taskbar and Alt+Tab icons separately and do
   not treat a Terminal taskbar icon as a fault. Record warnings. Stop if the source or file is uncertain. Leave quarantined files alone. Allow firewall access on Private networks only. Confirm the console prints a pairing
   code, the device address and a QR code, and the browser opens by itself and pairs for local-admin
   (code built into the link), printing the next code for the next device.
3. Scan the QR code with a tablet, phone or laptop on the same LAN; confirm it
   opens the printed address and pairs, the deck fills the screen
   (zoom 100%), fullscreen works, and the console prints the next
   code and QR code. Confirm a wrong or reused code is rejected. Set
   the device display settings for play (iPad Auto-Lock Never, or
   Display Auto-Lock inside Guided Access; Android longest screen
   timeout), confirm the screen stays on with those settings, and
   restore the usual timeout afterwards. The browser wake lock
   needs a secure context (HTTPS, or `http://localhost` on this PC);
   the LAN address is plain HTTP and is not a secure context, so the
   silent video alone may still let the screen lock. That is a known
   limit, not a pass.
4. Demo first, then the recorder, then live. In that order, and do
   not return to live before the Demo checks are done.

   a. Record the starting mode before touching anything. The
      Telemetry choice is remembered, so this launch may already
      start in Demo from a saved preference. That is expected, not a
      pass or a fail: record it, then set the PC browser Telemetry
      selector to "Demo data" either way and confirm Demo explicitly
      in both places: the selector on this PC and the demo banner on
      the paired device. No result below counts unless Demo is
      verified that way first.
   b. Record the visible Demo response and elapsed time. Only an attached recorder can establish dispatch counts. With the game closed, point the verified package at an isolated local recording substitute for the documented telemetry service. Prove a harmless live-mode control reaches it. Reset counts, select each Demo mode and confirm zero additional game calls. Switch explicitly to live mode against that same substitute. Confirm tap, interruption and completed hold produce 0, 0 and 1 calls respectively. Repeat the control. If no substitute is connected, mark the packaged count unverified. Never test destructive actions in the game.
5. Make a layout edit and a plugin-wide change (e.g. key intro) from
   the PC browser. Wait for the header to confirm each change is
   saved; saving, not saved or unknown is not confirmation. Then
   restart the launcher, and confirm
   `%LOCALAPPDATA%\VoidglassTouch\edits.json` and
   `edits.globals.json` exist and both changes survived. Confirm the
   paired device sees device settings only, no Edit layout or
   plugin-wide settings.
6. Stop with Ctrl+C; confirm the port is released (restart works) and
   no `voidglass-touch.exe`/`sc-streamdeck.exe` process is left behind.
7. On the same extracted tree, repeat the launch with
   `Start-VoidglassTouch.bat`. The batch file names the root
   `sc-streamdeck.exe` copy as the plugin, where direct start resolves
   the bundle copy; confirm both launch paths pair and show the deck,
   then stop with Ctrl+C again.
8. Replace the folder with a freshly extracted copy and confirm edits
   are still there.

Until this passes in full on the replacement build, the honest status
is the verification status at the top of this file: the run 30
candidate is withheld, and every checklist item not yet run on the
replacement zip is left open.
