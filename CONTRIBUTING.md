# Contributing

Thank you for your interest in Voidglass Touch.

Keep each change to one topic. Describe what it does and how you tested
it. Do not edit generated files: change the source tables and run the
generation sequence below.

## Reports and contributions

Use [GitHub Issues](https://github.com/voidglass-dev/voidglass-touch/issues) for support, privacy questions and general security concerns. Read [SECURITY.md](SECURITY.md) before posting. There is no private support or guaranteed response, fix or timeline. Pull requests may receive no review or reply. Review and merge are never guaranteed. Submit only changes you have the right to share. Keep required notices and identify your changes.

## Build and test on Windows (native)

Run the whole sequence in one PowerShell shell, in this order. Steps
that set environment variables only affect that shell, so a new shell
needs them again. Do not skip the preflight: without Node, the Rust
test wrappers print `SKIPPED` and can still return success, so a green
test run without Node proves nothing about the JavaScript.

Install the prerequisites first:

- Rust 1.95 or later, then `rustup target add x86_64-pc-windows-msvc`
  for the Windows build
- Visual Studio Build Tools with the "Desktop development with C++"
  workload on Windows (linker and FreeType for key art generation)
- `protoc` on `PATH` (the telemetry protocol build runs it)
- Python 3, for the pinned binary restore below
- Node.js on `PATH`, for the JavaScript tests the Rust wrappers run

Then, in that one shell:

```powershell
$ErrorActionPreference = 'Stop'

# 1. Preflight. Stop here if any of these fail. In particular, do not
#    run the tests without Node: the wrappers would skip the
#    JavaScript tests and still report success.
node --version
if ($LASTEXITCODE -ne 0) { throw 'Node.js is required and must be on PATH' }
protoc --version
if ($LASTEXITCODE -ne 0) { throw 'protoc is required and must be on PATH' }
python --version
if ($LASTEXITCODE -ne 0) { throw 'Python 3 is required and must be on PATH' }
rustc --version
cargo --version

# 2. Restore the pinned upstream binaries, then verify them. The
#    repository does not hold 145 tracked binary files
#    (embedded fonts, golden-test PNGs and one sc-icons PNG); this
#    restores them from the pinned upstream commit. The --check run
#    verifies every SHA-256 and must pass before anything is built.
python scripts/fetch-upstream-binaries.py
if ($LASTEXITCODE -ne 0) { throw 'pinned binary restore failed' }
python scripts/fetch-upstream-binaries.py --check
if ($LASTEXITCODE -ne 0) { throw 'pinned binary verification failed' }

# 3. Bundled zlib headers, in this shell. freetype-sys needs zlib.h
#    from the libz-sys build on the INCLUDE path. VCPKGRS_DISABLE
#    must be set before libz-sys builds, so it builds its bundled
#    zlib instead of diverting to a vcpkg tree. The GitHub Actions
#    workflow writes INCLUDE to GITHUB_ENV, which only affects later
#    runner steps; it does not update your local shell, so set both
#    variables here, in the shell that will build.
$env:VCPKGRS_DISABLE = '1'
cargo build --locked -p libz-sys
if ($LASTEXITCODE -ne 0) { throw 'libz-sys build failed' }
$headers = @(Get-ChildItem -Path 'target\debug\build\libz-sys\*\out\include\zlib.h', 'target\debug\build\libz-sys-*\out\include\zlib.h' -File -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending)
if ($headers.Count -lt 1) { throw 'libz-sys did not produce out\include\zlib.h; freetype-sys would fail with C1083 zlib.h' }
$include = $headers[0].Directory.FullName
if (-not (Test-Path -LiteralPath (Join-Path $include 'zconf.h') -PathType Leaf)) { throw "zconf.h missing next to zlib.h in $include" }
$env:INCLUDE = "$include;$env:INCLUDE"
Write-Host "Bundled zlib headers for this shell: $include"
```

Do not install a system or vcpkg zlib for this. The header on
`INCLUDE` must be the one matching the static zlib `libz-sys` links.

Only then generate the bundle and art, in this order, still in the
same shell so `INCLUDE` and `VCPKGRS_DISABLE` stay set. The first
`generate` writes the manifest, then stops on the missing art, so
that first failure is expected. The last `generate` must pass.

Use the locked form below. The `cargo xtask` alias in
`.cargo/config.toml` is `cargo run -p xtask --` with no `--locked`,
so the alias can update `Cargo.lock` instead of building the locked
dependencies. The alias is fine for a quick local run, but it is not
the locked sequence, and CI using the alias does not make it one.

```powershell
cargo run --locked -p xtask -- generate        # expected to stop on missing art, first time only
cargo run --locked -p xtask -- placeholder-art
if ($LASTEXITCODE -ne 0) { throw 'placeholder-art failed' }
cargo run --locked -p xtask -- brand-art
if ($LASTEXITCODE -ne 0) { throw 'brand-art failed' }
cargo run --locked -p xtask -- ann-art
if ($LASTEXITCODE -ne 0) { throw 'ann-art failed' }
cargo run --locked -p xtask -- asset-art
if ($LASTEXITCODE -ne 0) { throw 'asset-art failed' }
cargo run --locked -p xtask -- generate        # must pass
if ($LASTEXITCODE -ne 0) { throw 'final generate failed' }
```

Before you submit, run the tests, including the touchscreen shell,
still in the same shell and with Node present from the preflight:

```powershell
cargo test --locked --workspace
if ($LASTEXITCODE -ne 0) { throw 'workspace tests failed' }
cargo test --locked --manifest-path deckview/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw 'deckview tests failed' }
cargo fmt --check
if ($LASTEXITCODE -ne 0) { throw 'cargo fmt check failed' }
cargo clippy --locked --workspace --all-targets
if ($LASTEXITCODE -ne 0) { throw 'clippy failed' }
```

Check the test output for `SKIPPED`. A skipped JavaScript test is a
failed release check, not a pass. Also check that `Cargo.lock` and
`deckview/Cargo.lock` are unchanged unless your change meant to
update them: the packaging scripts build the release binaries without
`--locked`, so only the sequence above is locked, and a changed
lockfile after packaging means the package was not built from the
locked dependencies you tested.

For press, hold and dangerous-action changes, check what was actually
sent, not only what the deck showed. The tests in
`crates/sc-streamdeck/tests/holds.rs` use a recording mock game backend:
a tap on a destructive action must record no trigger call, and holding
through the gate must record exactly one. Keep that pattern for new
hold behaviour, including release-early and interrupted holds.

Do not submit CIG art, icons, fonts or logos that you did not get from
this repository, third-party material you do not have the rights to
contribute, or secrets, credentials or private player data.

Contributions to Voidglass Touch are under the licence in
[LICENSE](LICENSE). The contributor agreement in [CLA.md](CLA.md)
applies only if you contribute to the official StarDeck repository.
