#!/usr/bin/env bash
# Package Voidglass Touch for Windows (x86_64-pc-windows-msvc) from Linux/macOS.
#
#   scripts/package-windows.sh [--skip-build] [--allow-stale] [--dist-dir <dir>]
#
# Builds voidglass-touch.exe (deckview crate) and sc-streamdeck.exe
# (sc-streamdeck crate) with cargo-xwin, stages a clean
# dist/VoidglassTouch-windows/ (launcher, README-FIRST, both binaries, the
# .sdPlugin bundle with its own copy of the plugin exe, licence files and
# SHA256SUMS.txt), zips it to dist/VoidglassTouch-windows.zip with a
# .sha256 sidecar, and inspects the zip before publishing it.
#
# Fails closed: a missing tool, a missing bundle file, a symlinked or
# non-allowlisted bundle file, a binary older than its sources (unless
# --allow-stale), or a binary that is not a structurally sound PE32+ x86-64
# executable aborts before any new zip is published. A previous zip and
# sidecar are left untouched and the failure message says so. On Windows
# use scripts/package-windows.ps1.
set -euo pipefail

TARGET="x86_64-pc-windows-msvc"
BUNDLE_NAME="com.cloudimperiumgames.stardeck.sdPlugin"
STAGE_NAME="VoidglassTouch-windows"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT/dist"
SKIP_BUILD=0
ALLOW_STALE=0

die() { echo "package-windows: ERROR: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --allow-stale) ALLOW_STALE=1; shift ;;
    --dist-dir) [ $# -ge 2 ] || die "--dist-dir needs a path"; DIST_DIR="$2"; shift 2 ;;
    -h|--help) sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (try --help)" ;;
  esac
done
case "$DIST_DIR" in /*) ;; *) DIST_DIR="$ROOT/$DIST_DIR" ;; esac
while [ "${#DIST_DIR}" -gt 1 ] && [ "${DIST_DIR%/}" != "$DIST_DIR" ]; do DIST_DIR="${DIST_DIR%/}"; done
STAGE="$DIST_DIR/$STAGE_NAME"
ZIP="$DIST_DIR/$STAGE_NAME.zip"
SIDECAR="$ZIP.sha256"

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) die "on Windows use scripts/package-windows.ps1 instead" ;;
esac
command -v python3 >/dev/null 2>&1 || die "python3 is required (PE check, hashes, zip inspection)"

# --- bundle and licence inputs must already exist ---------------------------
# This script never regenerates the bundle: manifest/profiles/art come from
# `cargo xtask generate` (see the official StarDeck repository build steps), and silently
# regenerating them here could overwrite reviewed art.
BUNDLE="$ROOT/$BUNDLE_NAME"
for required in \
  "$BUNDLE/manifest.json" \
  "$BUNDLE/imgs/plugin.png" \
  "$BUNDLE/propertyinspector/pi.html" \
  "$ROOT/packaging/Start-VoidglassTouch.bat" \
  "$ROOT/packaging/README-FIRST.txt" \
  "$ROOT/LICENSE" "$ROOT/NOTICE" "$ROOT/TRADEMARKS.md" \
  "$ROOT/THIRD_PARTY_LICENSES.md" "$ROOT/THIRD_PARTY_NOTICES.txt"; do
  [ -f "$required" ] || die "missing required file: ${required#"$ROOT"/} (run the README first-build steps if the bundle is incomplete)"
done
[ -d "$ROOT/LICENSES" ] || die "missing LICENSES/ directory"
profile_count="$(find "$BUNDLE/profiles" -maxdepth 1 -name '*.streamDeckProfile' -type f 2>/dev/null | wc -l)"
[ "$profile_count" -ge 1 ] || die "no profiles/*.streamDeckProfile in the bundle; run cargo xtask generate"
python3 - "$BUNDLE/manifest.json" <<'PY' || die "bundle manifest check failed"
import json, sys
with open(sys.argv[1], encoding="utf-8-sig") as f:
    manifest = json.load(f)
if manifest.get("CodePathWin") != "sc-streamdeck.exe":
    sys.exit(f"manifest CodePathWin is {manifest.get('CodePathWin')!r}, expected 'sc-streamdeck.exe'")
if manifest.get("Name") != "Voidglass Touch":
    sys.exit(f"manifest Name is {manifest.get('Name')!r}, expected 'Voidglass Touch'")
PY

# --- build ------------------------------------------------------------------
# deckview is a separate workspace (excluded from the root Cargo.toml), so it
# builds by manifest-path and lands in deckview/target/. The plugin is a
# root-workspace package and lands in target/.
APP_EXE="$ROOT/deckview/target/$TARGET/release/voidglass-touch.exe"
APP_EXE_ALT="$ROOT/deckview/target/$TARGET/release/voidglass_touch.exe"
PLUGIN_EXE="$ROOT/target/$TARGET/release/sc-streamdeck.exe"

if [ "$SKIP_BUILD" -eq 0 ]; then
  command -v cargo >/dev/null 2>&1 || die "cargo not found; install Rust (https://rustup.rs) and: rustup target add $TARGET"
  command -v cargo-xwin >/dev/null 2>&1 || die "cargo-xwin not found; install it with: cargo install cargo-xwin (it downloads the MSVC/Windows SDK import libraries under Microsoft's licence - see docs/windows-packaging.md)"
  command -v protoc >/dev/null 2>&1 || die "protoc not found; the telemetry protocol build needs it (Linux: sudo apt install protobuf-compiler)"
  if command -v rustup >/dev/null 2>&1; then
    rustup target list --installed | grep -qx "$TARGET" \
      || die "Rust target $TARGET not installed; run: rustup target add $TARGET"
  fi

  # Keep build-machine paths out of the shipped binaries, mirroring
  # xtask/src/package.rs remapped_paths(). The --config rustflags replace
  # (do not merge with) .cargo/config.toml, so +crt-static from that file
  # is repeated here or the plugin would need VCRUNTIME140.dll at runtime.
  toml_escape() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
  rustflags="[\"-C\",\"target-feature=+crt-static\""
  if [ -n "${HOME:-}" ]; then
    rustflags="$rustflags,\"--remap-path-prefix=$(toml_escape "$HOME")=/build\""
  fi
  rustflags="$rustflags,\"--remap-path-prefix=$(toml_escape "$ROOT")=/stardeck\"]"
  config="target.$TARGET.rustflags=$rustflags"

  echo "package-windows: building sc-streamdeck.exe ($TARGET, cargo-xwin)"
  (cd "$ROOT" && cargo xwin build --release --target "$TARGET" -p sc-streamdeck --config "$config")
  echo "package-windows: building voidglass-touch.exe ($TARGET, cargo-xwin)"
  (cd "$ROOT" && cargo xwin build --release --manifest-path deckview/Cargo.toml --target "$TARGET" --config "$config")
fi

# Cargo preserves the hyphen in the bin name; accept the underscore spelling
# too, but stage it under the documented name either way.
if [ ! -f "$APP_EXE" ] && [ -f "$APP_EXE_ALT" ]; then APP_EXE="$APP_EXE_ALT"; fi
[ -f "$APP_EXE" ] || die "missing binary: ${APP_EXE#"$ROOT"/} (build first, or drop --skip-build)"
[ -f "$PLUGIN_EXE" ] || die "missing binary: ${PLUGIN_EXE#"$ROOT"/} (build first, or drop --skip-build)"

# --- verify, stage, hash, zip, inspect --------------------------------------
# One python3 pass so the PE check, staging, SHA256SUMS, zip and zip
# inspection cannot drift apart. The zip is written to a temp name and only
# renamed over the published zip after inspection passes.
python3 - "$ROOT" "$DIST_DIR" "$STAGE" "$ZIP" "$SIDECAR" "$APP_EXE" "$PLUGIN_EXE" "$BUNDLE_NAME" "$STAGE_NAME" "$ALLOW_STALE" <<'PY'
import hashlib, json, os, re, shutil, struct, sys, zipfile

root, dist, stage, zip_path, sidecar, app_exe, plugin_exe, bundle_name, stage_name = sys.argv[1:10]
allow_stale = sys.argv[10] == "1"

stage_created = False
def fail(msg):
    # Remove temp outputs and the unpublished stage so stage/zip can
    # never diverge; the previously published zip+sidecar are untouched.
    for tmp in (zip_path + ".tmp", sidecar + ".tmp"):
        try:
            os.remove(tmp)
        except OSError:
            pass
    if stage_created and os.path.isdir(stage):
        shutil.rmtree(stage, ignore_errors=True)
    print(f"package-windows: ERROR: {msg}", file=sys.stderr)
    print("package-windows: no new zip was published; any previous zip and sidecar are unchanged.", file=sys.stderr)
    sys.exit(1)

def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()

def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

def check_pe_x64(path, label, identity=()):
    """Fail closed unless path is a structurally sound PE32+ x86-64
    executable: MZ, PE signature, machine 0x8664, PE32+ optional header,
    a sane section table whose raw data lies inside the file, an entry
    point inside a section, and a size no header-only stub can meet. A
    Linux ELF, a 32-bit/ARM64 PE or a synthetic stub must never ship."""
    if os.path.islink(path):
        fail(f"{label} is a symlink, refusing to package it: {path}")
    size = os.path.getsize(path)
    if size < 65536:
        fail(f"{label} is only {size} bytes; a real build is far larger (stub?): {path}")
    with open(path, "rb") as f:
        head = f.read(min(size, 1 << 20))
    if len(head) < 0x40 or head[0:2] != b"MZ":
        fail(f"{label} is not a Windows PE executable (no MZ header): {path}")
    (pe_off,) = struct.unpack_from("<I", head, 0x3C)
    if pe_off + 24 > len(head):
        fail(f"{label}: PE header offset out of range: {path}")
    if head[pe_off:pe_off + 4] != b"PE\0\0":
        fail(f"{label} is not a Windows PE executable (no PE signature): {path}")
    machine, sections = struct.unpack_from("<HH", head, pe_off + 4)
    if machine != 0x8664:
        fail(f"{label} machine type is 0x{machine:04x}, expected 0x8664 (x86-64): {path}")
    (opt_size,) = struct.unpack_from("<H", head, pe_off + 20)
    opt = pe_off + 24
    if opt_size < 112 or opt + opt_size > len(head):
        fail(f"{label}: optional header size {opt_size} is not PE32+-sized: {path}")
    (opt_magic,) = struct.unpack_from("<H", head, opt)
    if opt_magic != 0x20B:
        fail(f"{label} optional-header magic is 0x{opt_magic:04x}, expected 0x20b (PE32+): {path}")
    (entry_rva,) = struct.unpack_from("<I", head, opt + 16)
    (size_of_image,) = struct.unpack_from("<I", head, opt + 56)
    if not (1 <= sections <= 96) or size_of_image == 0:
        fail(f"{label}: implausible section count {sections} / image size {size_of_image}: {path}")
    table = opt + opt_size
    if table + sections * 40 > len(head):
        fail(f"{label}: section table runs past the headers: {path}")
    entry_in_section = False
    for i in range(sections):
        off = table + i * 40
        vsize, vaddr, raw_size, raw_ptr = struct.unpack_from("<IIII", head, off + 8)
        if raw_size:
            if raw_ptr == 0 or raw_ptr + raw_size > size:
                fail(f"{label}: section {i} raw data [{raw_ptr}, {raw_ptr + raw_size}) lies outside the {size}-byte file: {path}")
        if vaddr <= entry_rva < vaddr + max(vsize, raw_size):
            entry_in_section = True
    if entry_rva == 0 or not entry_in_section:
        fail(f"{label}: entry point RVA 0x{entry_rva:x} is not inside any section: {path}")
    # Identity: a padded/structurally-valid PE that is not actually this
    # program must not ship under its name. Rust string literals sit in
    # .rdata as plain ASCII, so require this binary's own strings.
    if identity:
        with open(path, "rb") as f:
            blob = f.read()
        for needle in identity:
            if needle not in blob:
                fail(f"{label} does not contain its identity string {needle!r}; "
                     f"not the expected program (padded stub?): {path}")
    print(f"package-windows: PE check ok: {label} (x86-64 PE32+, {sections} sections, {size} bytes)")

APP_IDENTITY = (b"This PC: http://localhost:", b"Voidglass Touch")
PLUGIN_IDENTITY = (b"com.cloudimperiumgames.stardeck", b"StarDeck")

def is_test_only(path):
    """Files cargo never links into the release binary: anything under a
    tests/, benches/ or examples/ directory (test harness JS such as
    crates/sc-streamdeck/tests/pi/save_ack.js lives there), and
    *_test.* / *_tests.* / *.test.* files. Editing one does not relink
    the exe on an incremental build, so counting it would false-fail
    packaging with a stale error no rebuild can clear. Keep identical
    to Test-Fresh in scripts/package-windows.ps1."""
    parts = os.path.relpath(path, root).split(os.sep)
    if any(part.lower() in ("tests", "benches", "examples")
           for part in parts[:-1]):
        return True
    name = parts[-1].lower()
    return bool(re.search(r"_tests?\.", name)) or ".test." in name

def check_fresh(exe, label, source_dirs, source_files):
    """A --skip-build binary older than its sources is stale: refuse it
    unless --allow-stale was given explicitly. Test-only files (see
    is_test_only) are not inputs to the binary and never make it stale;
    every real source file and the explicit source_files (Cargo.toml,
    the bundle-driving .toml inputs) still do."""
    exe_mtime = os.path.getmtime(exe)
    newest, newest_path = 0, None
    for base in source_dirs:
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = [d for d in dirnames if d != "target"]
            for name in filenames:
                path = os.path.join(dirpath, name)
                if is_test_only(path):
                    continue
                mtime = os.path.getmtime(path)
                if mtime > newest:
                    newest, newest_path = mtime, path
    for path in source_files:
        if os.path.isfile(path) and os.path.getmtime(path) > newest:
            newest, newest_path = os.path.getmtime(path), path
    if exe_mtime < newest:
        rel = os.path.relpath(newest_path, root) if newest_path else "?"
        if allow_stale:
            print(f"package-windows: WARNING: {label} is older than {rel}; packaging anyway (--allow-stale)")
        else:
            fail(f"{label} is stale: older than {rel}. Rebuild (drop --skip-build) or pass --allow-stale to package it anyway")

# Bundle allowlist: the EXACT expected tree, derived from the manifest
# (icons, state images, encoder icons/layouts, assistant files, profile
# names), the generated property-inspector lists (pi.html script srcs,
# icons.js ids) and a short explicit list of generated files nothing
# references by name. Extension-based allowance shipped allowed-ext
# junk (imgs/actions/junk.png, nested dirs, LICENSES junk); now any
# extra or missing file fails. A symlinked file (whose target contents
# would ship) also fails instead of riding along.
EXPECTED_LICENSES = [
    "LICENSES/LicenseRef-CIG-Assets.txt",
    "LICENSES/LicenseRef-StarCitizen-Developer-Terms.txt",
    "LICENSES/OFL-1.1.txt",
]
# Generated bundle files no manifest/PI entry names: presets.js (xtask
# generate output), imgs/key/status.png (brand-art connected tile).
EXPECTED_BUNDLE_EXTRAS = {
    "propertyinspector/presets.js",
    "imgs/key/status.png",
}

def _read(rel):
    with open(os.path.join(root, rel), encoding="utf-8-sig") as f:
        return f.read()

def expected_bundle_files():
    bundle_src = os.path.join(root, bundle_name)
    with open(os.path.join(bundle_src, "manifest.json"), encoding="utf-8-sig") as f:
        manifest = json.load(f)
    expected = {"manifest.json"} | EXPECTED_BUNDLE_EXTRAS
    for field in ("Icon", "CategoryIcon"):
        expected.add(manifest[field] + ".png")
        expected.add(manifest[field] + "@2x.png")
    for action in manifest["Actions"]:
        expected.add(action["Icon"] + ".png")
        expected.add(action["Icon"] + "@2x.png")
        expected.add(action["Description"])
        expected.add(action["SettingsSchema"])
        for state in action.get("States", []):
            expected.add(state["Image"] + ".png")
        encoder = action.get("Encoder") or {}
        if encoder.get("Icon"):
            expected.add(encoder["Icon"] + ".png")
        if encoder.get("layout"):
            expected.add(encoder["layout"])
    expected.add(manifest["PropertyInspectorPath"])
    pi_html = _read(f"{bundle_name}/propertyinspector/pi.html")
    for src in re.findall(r'src="([^"]+)"', pi_html):
        expected.add(f"propertyinspector/{src}")
    icons_js = _read(f"{bundle_name}/propertyinspector/icons.js")
    for icon_id in re.findall(r'"id":"([^"]+)"', icons_js):
        expected.add(f"imgs/icons/{icon_id}.svg")
    # Runtime art no manifest/PI entry names: the plugin constructs these
    # paths itself (keys/annunciator.rs, state_toggle.rs, trigger.rs,
    # operator_mode.rs, page_nav.rs), so they must ship even though
    # nothing above references them. Each set is derived from the same
    # source xtask generates it from, never from what is on disk:
    # - imgs/ann: xtask/src/ann.rs (ann_* systems in fields.toml x
    #   STATES, each state plus its stale phase)
    # - imgs/fallback: xtask/src/assets.rs fallback_files (one per
    #   actions.toml action)
    # - imgs/derived: xtask/src/assets.rs STATE_ART x Shape::states
    # - imgs/sc: xtask/src/assets.rs render_glyphs (every svg/png under
    #   tools/sc-icons, extension swapped to .png)
    ann_states = {"off": ["steady"], "nominal": ["steady"],
                  "caution": ["steady"], "warning": ["steady"],
                  "flash-minor": ["on", "off"], "flash-major": ["on", "off"]}
    fields_toml = _read("crates/sc-field-catalog/fields.toml")
    for system in re.findall(r'(?m)^id\s*=\s*"ann_([^"]+)"', fields_toml):
        for state, phases in ann_states.items():
            for phase in phases + ["stale"]:
                expected.add(f"imgs/ann/{system}_{state}_{phase}.png")
    for action in re.findall(r'(?m)^name\s*=\s*"([^"]+)"', _read("actions.toml")):
        expected.add(f"imgs/fallback/{action}.png")
    shape_states = {"Deployment": ["unknown", "off", "on", "deploying", "retracting"],
                    "Door": ["unknown", "off", "on"],
                    "Availability": ["unknown", "off", "on"],
                    "Bool": ["unknown", "off", "on"]}
    assets_rs = _read("xtask/src/assets.rs")
    state_art = re.search(r"STATE_ART[^=]*=\s*&\[(.*?)\];", assets_rs, re.S).group(1)
    for field_id, shape in re.findall(r'\("([^"]+)",\s*Shape::(\w+)\)', state_art):
        for state in shape_states[shape]:
            expected.add(f"imgs/derived/{field_id}_{state}.png")
    glyph_src = os.path.join(root, "tools", "sc-icons")
    for dirpath, _dirnames, filenames in os.walk(glyph_src):
        for name in filenames:
            if name.endswith((".svg", ".png")):
                rel = os.path.relpath(os.path.join(dirpath, name), glyph_src)
                expected.add("imgs/sc/" + rel.rsplit(".", 1)[0].replace(os.sep, "/") + ".png")
    # Stale-bundle check: manifest profile names must match profiles.toml
    # (+ each profiles/<id>.toml name / twin_name) exactly, and manifest
    # actions must match assistant.toml ids exactly. A bundle generated
    # before a profile/action change fails here instead of shipping stale.
    toml_names = set()
    for block in re.split(r"(?m)^\[\[device\]\]", _read("profiles.toml"))[1:]:
        device_id = re.search(r'(?m)^id\s*=\s*"([^"]+)"', block).group(1)
        twin = re.search(r'(?m)^twin_name\s*=\s*"([^"]+)"', block)
        if twin:
            toml_names.add(twin.group(1))
        else:
            name = re.search(r'(?m)^name\s*=\s*"([^"]+)"',
                             _read(f"profiles/{device_id}.toml")).group(1)
            toml_names.add(name)
    manifest_names = {p["Name"].removeprefix("profiles/") for p in manifest["Profiles"]}
    if manifest_names != toml_names:
        fail("stale bundle: manifest profiles "
             f"{sorted(manifest_names)} != profiles.toml {sorted(toml_names)}; "
             "run cargo xtask generate")
    for name in manifest_names:
        expected.add(f"profiles/{name}.streamDeckProfile")
    assistant_ids = set(re.findall(r'(?m)^id\s*=\s*"([^"]+)"', _read("assistant.toml")))
    manifest_ids = {a["UUID"].rsplit(".", 1)[-1] for a in manifest["Actions"]}
    if assistant_ids != manifest_ids:
        fail("stale bundle: manifest actions "
             f"{sorted(manifest_ids)} != assistant.toml {sorted(assistant_ids)}; "
             "run cargo xtask generate")
    for rel in expected:
        if rel.startswith("/") or ".." in rel.split("/"):
            fail(f"expected bundle path escapes the bundle: {rel}")
    return expected

def bundle_files():
    bundle_src = os.path.join(root, bundle_name)
    expected = expected_bundle_files()
    actual = {}
    for dirpath, dirnames, filenames in os.walk(bundle_src):
        for name in dirnames:
            if os.path.islink(os.path.join(dirpath, name)):
                fail(f"bundle contains a symlinked directory: {os.path.relpath(os.path.join(dirpath, name), root)}")
        for name in sorted(filenames):
            src = os.path.join(dirpath, name)
            rel = os.path.relpath(src, bundle_src).replace(os.sep, "/")
            if os.path.islink(src):
                fail(f"bundle contains a symlink, refusing to ship its target: {bundle_name}/{rel}")
            if rel == "sc-streamdeck.exe":
                continue  # known: replaced below with the fresh plugin exe
            actual[rel] = src
    extra = sorted(set(actual) - expected)
    if extra:
        fail(f"bundle file is not on the exact allowlist: {bundle_name}/{extra[0]}"
             + (f" (and {len(extra) - 1} more)" if len(extra) > 1 else "")
             + " (remove it, or extend the expected tree deliberately)")
    missing = sorted(expected - set(actual))
    if missing:
        fail(f"bundle is missing expected file: {bundle_name}/{missing[0]}"
             + (f" (and {len(missing) - 1} more)" if len(missing) > 1 else "")
             + " (stale/incomplete bundle; run cargo xtask generate)")
    return [(actual[rel], f"{bundle_name}/{rel}") for rel in sorted(expected)]

def check_licenses_exact():
    actual = set()
    for dirpath, dirnames, filenames in os.walk(os.path.join(root, "LICENSES")):
        for name in dirnames + filenames:
            if os.path.islink(os.path.join(dirpath, name)):
                fail(f"LICENSES contains a symlink: {os.path.relpath(os.path.join(dirpath, name), root)}")
        for name in filenames:
            actual.add(os.path.relpath(os.path.join(dirpath, name), root).replace(os.sep, "/"))
    if actual != set(EXPECTED_LICENSES):
        fail(f"LICENSES must contain exactly {EXPECTED_LICENSES}, found {sorted(actual)}")

check_pe_x64(app_exe, "voidglass-touch.exe", APP_IDENTITY)
# Exe icon: the B2 mark must be embedded (7 PNG icon sizes), or
# Explorer and user-made shortcuts show the generic executable
# icon. Mirrors ps1.
with open(app_exe, "rb") as _f:
    _png_count = _f.read().count(b"\x89PNG\r\n\x1a\n")
if _png_count < 7:
    fail(f"voidglass-touch.exe embeds {_png_count} PNG icon sizes, "
         "expected at least 7 (run cargo xtask brand-art, then rebuild)")
check_pe_x64(plugin_exe, "sc-streamdeck.exe", PLUGIN_IDENTITY)
check_fresh(app_exe, "voidglass-touch.exe",
            [os.path.join(root, "deckview", "src"),
             os.path.join(root, "deckview", "assets")],
            [os.path.join(root, "deckview", "Cargo.toml"),
             os.path.join(root, "deckview", "Cargo.lock"),
             os.path.join(root, "deckview", "build.rs")])
check_fresh(plugin_exe, "sc-streamdeck.exe",
            [os.path.join(root, "crates")],
            [os.path.join(root, name) for name in
             ("Cargo.toml", "Cargo.lock", "actions.toml", "assets.toml",
              "assistant.toml", "presets.toml", "profiles.toml")])
allowed_bundle = bundle_files()
check_licenses_exact()
for rel in ("packaging/Start-VoidglassTouch.bat", "packaging/README-FIRST.txt",
            "LICENSE", "NOTICE", "TRADEMARKS.md",
            "THIRD_PARTY_LICENSES.md", "THIRD_PARTY_NOTICES.txt"):
    if os.path.islink(os.path.join(root, rel)):
        fail(f"packaging input is a symlink: {rel}")

# Clean staging dir, guarded so a bad --dist-dir can never delete elsewhere.
if os.path.basename(stage) != stage_name or os.path.dirname(stage) != dist or dist in ("/", ""):
    fail(f"refusing to clean unexpected staging path: {stage}")
os.makedirs(dist, exist_ok=True)
if os.path.isdir(stage):
    shutil.rmtree(stage)
os.makedirs(stage)
stage_created = True

def copy(src, rel):
    dst = os.path.join(stage, rel)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copy2(src, dst)

copy(app_exe, "voidglass-touch.exe")
copy(plugin_exe, "sc-streamdeck.exe")
copy(os.path.join(root, "packaging", "Start-VoidglassTouch.bat"), "Start-VoidglassTouch.bat")
copy(os.path.join(root, "packaging", "README-FIRST.txt"), "README-FIRST.txt")
for name in ("LICENSE", "NOTICE", "TRADEMARKS.md",
             "THIRD_PARTY_LICENSES.md", "THIRD_PARTY_NOTICES.txt"):
    copy(os.path.join(root, name), name)
for rel in EXPECTED_LICENSES:
    copy(os.path.join(root, rel), rel)

# Bundle via the allowlist above (symlinks/unknown files already refused);
# the fresh plugin exe is then placed where deckview's Windows default and
# the manifest CodePathWin expect it.
for src, rel in allowed_bundle:
    copy(src, rel)
copy(plugin_exe, f"{bundle_name}/sc-streamdeck.exe")

# Re-verify what actually landed in staging, and that both plugin copies are
# the identical file.
check_pe_x64(os.path.join(stage, "voidglass-touch.exe"), "staged voidglass-touch.exe", APP_IDENTITY)
check_pe_x64(os.path.join(stage, "sc-streamdeck.exe"), "staged sc-streamdeck.exe", PLUGIN_IDENTITY)
check_pe_x64(os.path.join(stage, bundle_name, "sc-streamdeck.exe"), "staged bundle sc-streamdeck.exe", PLUGIN_IDENTITY)
if sha256_file(os.path.join(stage, "sc-streamdeck.exe")) != \
        sha256_file(os.path.join(stage, bundle_name, "sc-streamdeck.exe")):
    fail("top-level and bundle copies of sc-streamdeck.exe differ")

# SHA256SUMS.txt: every staged file except itself, relative POSIX paths.
staged = []
for dirpath, _dirnames, filenames in os.walk(stage):
    for name in filenames:
        staged.append(os.path.relpath(os.path.join(dirpath, name), stage).replace(os.sep, "/"))
staged.sort()
with open(os.path.join(stage, "SHA256SUMS.txt"), "w", encoding="ascii", newline="\n") as f:
    for rel in staged:
        f.write(f"{sha256_file(os.path.join(stage, rel))}  {rel}\n")
staged.append("SHA256SUMS.txt")
staged.sort()

# Zip to a temp name first; publish only after inspection.
tmp_zip = zip_path + ".tmp"
if os.path.exists(tmp_zip):
    os.remove(tmp_zip)
with zipfile.ZipFile(tmp_zip, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for rel in staged:
        z.write(os.path.join(stage, rel), f"{stage_name}/{rel}")

required = {
    f"{stage_name}/Start-VoidglassTouch.bat",
    f"{stage_name}/README-FIRST.txt",
    f"{stage_name}/voidglass-touch.exe",
    f"{stage_name}/sc-streamdeck.exe",
    f"{stage_name}/{bundle_name}/manifest.json",
    f"{stage_name}/{bundle_name}/sc-streamdeck.exe",
    f"{stage_name}/{bundle_name}/propertyinspector/pi.html",
    f"{stage_name}/LICENSE",
    f"{stage_name}/NOTICE",
    f"{stage_name}/TRADEMARKS.md",
    f"{stage_name}/THIRD_PARTY_LICENSES.md",
    f"{stage_name}/THIRD_PARTY_NOTICES.txt",
    f"{stage_name}/SHA256SUMS.txt",
}
with zipfile.ZipFile(tmp_zip) as z:
    infos = z.infolist()
    names = [i.filename for i in infos]
    if set(names) != {f"{stage_name}/{rel}" for rel in staged} or len(names) != len(staged):
        fail("zip entries do not exactly match the staged tree")
    missing = sorted(required - set(names))
    if missing:
        fail(f"zip is missing required entries: {', '.join(missing)}")
    if not any(n.startswith(f"{stage_name}/{bundle_name}/profiles/")
               and n.endswith(".streamDeckProfile") for n in names):
        fail("zip contains no bundle profiles")
    if not any(n.startswith(f"{stage_name}/{bundle_name}/imgs/") for n in names):
        fail("zip contains no bundle imgs/")
    for name in names:
        parts = name.split("/")
        if name.startswith("/") or ".." in parts or ".git" in parts or "target" in parts \
                or parts[-1].lower().endswith(".lnk") \
                or parts[-1] == "edits.json" or parts[-1].endswith(".globals.json") \
                or ".globals.json.corrupt-" in parts[-1]:
            fail(f"zip contains a forbidden entry: {name}")
    # The exes inside the zip must be byte-identical to the staged ones.
    for rel in ("voidglass-touch.exe", "sc-streamdeck.exe",
                f"{bundle_name}/sc-streamdeck.exe"):
        if sha256_bytes(z.read(f"{stage_name}/{rel}")) != sha256_file(os.path.join(stage, rel)):
            fail(f"zip entry {rel} does not match the staged file")
    print(f"package-windows: zip contents ({len(infos)} entries):")
    for i in infos:
        print(f"  {i.file_size:>10}  {i.filename}")

# Hash and write the sidecar to a temp name BEFORE publishing either
# file, so a sidecar failure cannot leave a new zip with a stale sidecar
# (or a false "previous zip unchanged" message).
zip_hash = sha256_file(tmp_zip)
tmp_sidecar = sidecar + ".tmp"
with open(tmp_sidecar, "w", encoding="ascii", newline="\n") as f:
    f.write(f"{zip_hash}  {os.path.basename(zip_path)}\n")
os.replace(tmp_zip, zip_path)
os.replace(tmp_sidecar, sidecar)
print(f"package-windows: staged {stage} ({len(staged)} files)")
print(f"package-windows: wrote {zip_path} ({os.path.getsize(zip_path)} bytes)")
print(f"package-windows: sha256 {zip_hash}  {os.path.basename(zip_path)}")
print(f"package-windows: sidecar {sidecar}")
PY
