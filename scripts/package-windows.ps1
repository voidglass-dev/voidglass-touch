<#
.SYNOPSIS
  Package Voidglass Touch for Windows (x86_64-pc-windows-msvc), natively.

.DESCRIPTION
  Builds voidglass-touch.exe (deckview crate) and sc-streamdeck.exe
  (sc-streamdeck crate) with cargo, stages a clean
  dist\VoidglassTouch-windows\ (launcher, README-FIRST, both binaries, the
  .sdPlugin bundle with its own copy of the plugin exe, licence files and
  SHA256SUMS.txt), zips it to dist\VoidglassTouch-windows.zip with a
  .sha256 sidecar, and inspects the zip before publishing it.

  Fails closed: a missing tool, a missing bundle file, a symlinked or
  non-allowlisted bundle file, a binary older than its sources (unless
  -AllowStale), or a binary that is not a structurally sound PE32+ x86-64
  executable aborts before any new zip is published. A previous zip and
  sidecar are left untouched. On Linux/macOS use package-windows.sh.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
  powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$AllowStale,
    [string]$DistDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$Target = 'x86_64-pc-windows-msvc'
$BundleName = 'com.cloudimperiumgames.stardeck.sdPlugin'
$StageName = 'VoidglassTouch-windows'
$Root = Split-Path -Parent $PSScriptRoot
if (-not $DistDir) { $DistDir = Join-Path $Root 'dist' }
if (-not [System.IO.Path]::IsPathRooted($DistDir)) { $DistDir = Join-Path $Root $DistDir }
$DistDir = [System.IO.Path]::GetFullPath($DistDir)
if ($DistDir.Length -gt 3) { $DistDir = $DistDir.TrimEnd('\', '/') }
$Stage = Join-Path $DistDir $StageName
$ZipPath = Join-Path $DistDir "$StageName.zip"
$Sidecar = "$ZipPath.sha256"
$TmpZip = "$ZipPath.tmp"
$TmpSidecar = "$Sidecar.tmp"
$StageCreated = $false

function Fail([string]$Message) {
    throw $Message
}

function Get-RelativePath([string]$Base, [string]$Path) {
    $baseFull = [System.IO.Path]::GetFullPath($Base)
    if (-not $baseFull.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {
        $baseFull += [System.IO.Path]::DirectorySeparatorChar
    }
    $pathFull = [System.IO.Path]::GetFullPath($Path)
    if (-not $pathFull.StartsWith($baseFull, [System.StringComparison]::OrdinalIgnoreCase)) {
        Fail "path $pathFull is not under $baseFull"
    }
    return $pathFull.Substring($baseFull.Length)
}

function Test-PeX64([string]$Path, [string]$Label, [string[]]$Identity = @()) {
    # Fail closed unless Path is a PE32+ x86-64 executable. A Linux ELF, a
    # 32-bit PE or an ARM64 PE must never ship in this package.
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        Fail "missing binary: $Path (build first, or drop -SkipBuild)"
    }
    if ((Get-Item -LiteralPath $Path).Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        Fail "$Label is a symlink/reparse point, refusing to package it: $Path"
    }
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 65536) {
        Fail "$Label is only $($bytes.Length) bytes; a real build is far larger (stub?): $Path"
    }
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        Fail "$Label is not a Windows PE executable (no MZ header): $Path"
    }
    $peOff = [System.BitConverter]::ToUInt32($bytes, 0x3C)
    if ($peOff + 26 -gt $bytes.Length) {
        Fail "${Label}: PE header offset out of range: $Path"
    }
    if ($bytes[$peOff] -ne 0x50 -or $bytes[$peOff + 1] -ne 0x45 -or
        $bytes[$peOff + 2] -ne 0 -or $bytes[$peOff + 3] -ne 0) {
        Fail "$Label is not a Windows PE executable (no PE signature): $Path"
    }
    $machine = [System.BitConverter]::ToUInt16($bytes, $peOff + 4)
    if ($machine -ne 0x8664) {
        Fail ("{0} machine type is 0x{1:x4}, expected 0x8664 (x86-64): {2}" -f $Label, $machine, $Path)
    }
    $sections = [System.BitConverter]::ToUInt16($bytes, $peOff + 6)
    $optSize = [System.BitConverter]::ToUInt16($bytes, $peOff + 20)
    $opt = $peOff + 24
    if ($optSize -lt 112 -or $opt + $optSize -gt $bytes.Length) {
        Fail "${Label}: optional header size $optSize is not PE32+-sized: $Path"
    }
    $optMagic = [System.BitConverter]::ToUInt16($bytes, $opt)
    if ($optMagic -ne 0x20B) {
        Fail ("{0} optional-header magic is 0x{1:x4}, expected 0x20b (PE32+): {2}" -f $Label, $optMagic, $Path)
    }
    $entryRva = [System.BitConverter]::ToUInt32($bytes, $opt + 16)
    $sizeOfImage = [System.BitConverter]::ToUInt32($bytes, $opt + 56)
    if ($sections -lt 1 -or $sections -gt 96 -or $sizeOfImage -eq 0) {
        Fail "${Label}: implausible section count $sections / image size ${sizeOfImage}: $Path"
    }
    $table = $opt + $optSize
    if ($table + $sections * 40 -gt $bytes.Length) {
        Fail "${Label}: section table runs past the headers: $Path"
    }
    $entryInSection = $false
    for ($i = 0; $i -lt $sections; $i++) {
        $off = $table + $i * 40
        $vsize = [System.BitConverter]::ToUInt32($bytes, $off + 8)
        $vaddr = [System.BitConverter]::ToUInt32($bytes, $off + 12)
        $rawSize = [System.BitConverter]::ToUInt32($bytes, $off + 16)
        $rawPtr = [System.BitConverter]::ToUInt32($bytes, $off + 20)
        if ($rawSize -gt 0 -and ($rawPtr -eq 0 -or [uint64]$rawPtr + $rawSize -gt $bytes.Length)) {
            Fail "${Label}: section $i raw data lies outside the file: $Path"
        }
        if ($entryRva -ge $vaddr -and $entryRva -lt $vaddr + [Math]::Max($vsize, $rawSize)) {
            $entryInSection = $true
        }
    }
    if ($entryRva -eq 0 -or -not $entryInSection) {
        Fail "${Label}: entry point RVA is not inside any section: $Path"
    }
    # Identity: a padded/structurally-valid PE that is not actually this
    # program must not ship under its name. Rust string literals sit in
    # .rdata as plain ASCII, so require this binary's own strings.
    if ($Identity.Count -gt 0) {
        $blob = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
        foreach ($needle in $Identity) {
            if (-not $blob.Contains($needle)) {
                Fail "$Label does not contain its identity string '$needle'; not the expected program (padded stub?): $Path"
            }
        }
    }
    Write-Host ("package-windows: PE check ok: {0} (x86-64 PE32+, {1} sections, {2} bytes)" -f $Label, $sections, $bytes.Length)
}

function Test-Fresh([string]$Exe, [string]$Label, [string[]]$SourceDirs, [string[]]$SourceFiles) {
    # A -SkipBuild binary older than its sources is stale: refuse it
    # unless -AllowStale was given explicitly. Test-only files are not
    # inputs to the binary and never make it stale: anything under a
    # tests\, benches\ or examples\ directory (test harness JS such as
    # crates\sc-streamdeck\tests\pi\save_ack.js lives there), and
    # *_test.* / *_tests.* / *.test.* files. Editing one does not relink
    # the exe on an incremental build, so counting it would false-fail
    # packaging with a stale error no rebuild can clear. Every real
    # source file and the explicit $SourceFiles (Cargo.toml, the
    # bundle-driving .toml inputs) still do. Keep identical to
    # is_test_only/check_fresh in scripts/package-windows.sh.
    $exeTime = (Get-Item -LiteralPath $Exe).LastWriteTimeUtc
    $newest = $null; $newestPath = $null
    foreach ($dir in $SourceDirs) {
        foreach ($file in @(Get-ChildItem -LiteralPath $dir -Recurse -File -ErrorAction SilentlyContinue)) {
            if ($file.FullName -match '\\target\\') { continue }
            $rel = Get-RelativePath $Root $file.FullName
            if ($rel -match '(^|[\\/])(tests|benches|examples)[\\/]') { continue }
            if ($file.Name -match '_tests?\.' -or $file.Name -match '\.test\.') { continue }
            if ($null -eq $newest -or $file.LastWriteTimeUtc -gt $newest) {
                $newest = $file.LastWriteTimeUtc; $newestPath = $file.FullName
            }
        }
    }
    foreach ($path in $SourceFiles) {
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            $t = (Get-Item -LiteralPath $path).LastWriteTimeUtc
            if ($null -eq $newest -or $t -gt $newest) { $newest = $t; $newestPath = $path }
        }
    }
    if ($null -ne $newest -and $exeTime -lt $newest) {
        $rel = Get-RelativePath $Root $newestPath
        if ($AllowStale) {
            Write-Host "package-windows: WARNING: $Label is older than $rel; packaging anyway (-AllowStale)"
        } else {
            Fail "$Label is stale: older than $rel. Rebuild (drop -SkipBuild) or pass -AllowStale to package it anyway"
        }
    }
}

function Test-NoReparse([string]$Base, [string]$Label) {
    foreach ($item in @(Get-ChildItem -LiteralPath $Base -Recurse -Force -ErrorAction SilentlyContinue)) {
        if ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            Fail "$Label contains a symlink/reparse point: $(Get-RelativePath $Root $item.FullName)"
        }
    }
}

function Copy-ToStage([string]$Source, [string]$Relative) {
    $dest = Join-Path $Stage $Relative
    $parent = Split-Path -Parent $dest
    if (-not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    Copy-Item -LiteralPath $Source -Destination $dest -Force
}

try {
    # --- bundle and licence inputs must already exist -----------------------
    # This script never regenerates the bundle: manifest/profiles/art come
    # from `cargo xtask generate` (see the official StarDeck repository build steps), and
    # silently regenerating them here could overwrite reviewed art.
    $Bundle = Join-Path $Root $BundleName
    $required = @(
        (Join-Path $Bundle 'manifest.json'),
        (Join-Path $Bundle 'imgs\plugin.png'),
        (Join-Path $Bundle 'propertyinspector\pi.html'),
        (Join-Path $Root 'packaging\Start-VoidglassTouch.bat'),
        (Join-Path $Root 'packaging\README-FIRST.txt'),
        (Join-Path $Root 'LICENSE'),
        (Join-Path $Root 'NOTICE'),
        (Join-Path $Root 'TRADEMARKS.md'),
        (Join-Path $Root 'THIRD_PARTY_LICENSES.md'),
        (Join-Path $Root 'THIRD_PARTY_NOTICES.txt')
    )
    foreach ($file in $required) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
            Fail "missing required file: $(Get-RelativePath $Root $file) (run the README first-build steps if the bundle is incomplete)"
        }
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Root 'LICENSES') -PathType Container)) {
        Fail 'missing LICENSES\ directory'
    }
    $profiles = @(Get-ChildItem -LiteralPath (Join-Path $Bundle 'profiles') -Filter '*.streamDeckProfile' -File -ErrorAction SilentlyContinue)
    if ($profiles.Count -lt 1) {
        Fail 'no profiles\*.streamDeckProfile in the bundle; run cargo xtask generate'
    }
    $manifest = Get-Content -LiteralPath (Join-Path $Bundle 'manifest.json') -Raw | ConvertFrom-Json
    if ($manifest.CodePathWin -ne 'sc-streamdeck.exe') {
        Fail "manifest CodePathWin is '$($manifest.CodePathWin)', expected 'sc-streamdeck.exe'"
    }
    if ($manifest.Name -ne 'Voidglass Touch') {
        Fail "manifest Name is '$($manifest.Name)', expected 'Voidglass Touch'"
    }

    # --- build --------------------------------------------------------------
    # deckview is a separate workspace (excluded from the root Cargo.toml),
    # so it builds by manifest-path and lands in deckview\target\. The
    # plugin is a root-workspace package and lands in target\.
    $AppExe = Join-Path $Root "deckview\target\$Target\release\voidglass-touch.exe"
    $AppExeAlt = Join-Path $Root "deckview\target\$Target\release\voidglass_touch.exe"
    $PluginExe = Join-Path $Root "target\$Target\release\sc-streamdeck.exe"

    if (-not $SkipBuild) {
        if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
            Fail "cargo not found; install Rust (https://rustup.rs) and: rustup target add $Target"
        }
        if (-not (Get-Command protoc -ErrorAction SilentlyContinue)) {
            Fail 'protoc not found; the telemetry protocol build needs it on PATH (see docs/windows-packaging.md)'
        }
        if (Get-Command rustup -ErrorAction SilentlyContinue) {
            $installed = @(rustup target list --installed)
            if ($installed -notcontains $Target) {
                Fail "Rust target $Target not installed; run: rustup target add $Target"
            }
        }

        # Keep build-machine paths out of the shipped binaries, mirroring
        # xtask/src/package.rs remapped_paths(). The --config rustflags
        # replace (do not merge with) .cargo\config.toml, so +crt-static
        # from that file is repeated here or the plugin would need
        # VCRUNTIME140.dll at runtime. TOML single-quoted strings keep
        # backslashes literal and survive PowerShell native-arg quoting.
        $homeDir = $env:USERPROFILE
        if (-not $homeDir) { $homeDir = $HOME }
        foreach ($p in @($homeDir, $Root)) {
            if ($p -and $p.Contains("'")) {
                Fail "path contains a single quote, cannot build the remap config safely: $p"
            }
        }
        $flags = @("'-C'", "'target-feature=+crt-static'")
        if ($homeDir) { $flags += "'--remap-path-prefix=$homeDir=/build'" }
        $flags += "'--remap-path-prefix=$Root=/stardeck'"
        $config = "target.$Target.rustflags=[" + ($flags -join ',') + ']'

        Write-Host "package-windows: building sc-streamdeck.exe ($Target)"
        & cargo build --release --target $Target -p sc-streamdeck --config $config
        if ($LASTEXITCODE -ne 0) { Fail "cargo build -p sc-streamdeck failed ($LASTEXITCODE)" }
        Write-Host "package-windows: building voidglass-touch.exe ($Target)"
        & cargo build --release --manifest-path (Join-Path $Root 'deckview\Cargo.toml') --target $Target --config $config
        if ($LASTEXITCODE -ne 0) { Fail "cargo build deckview failed ($LASTEXITCODE)" }
    }

    # Cargo preserves the hyphen in the bin name; accept the underscore
    # spelling too, but stage it under the documented name either way.
    if (-not (Test-Path -LiteralPath $AppExe) -and (Test-Path -LiteralPath $AppExeAlt)) {
        $AppExe = $AppExeAlt
    }
    $AppIdentity = @('This PC: http://localhost:', 'Voidglass Touch')
    $PluginIdentity = @('com.cloudimperiumgames.stardeck', 'StarDeck')
    Test-PeX64 $AppExe 'voidglass-touch.exe' $AppIdentity
    # Exe icon: the B2 mark must be embedded (7 PNG icon sizes), or
    # Explorer and user-made shortcuts show the generic executable icon.
    $appBytes = [System.IO.File]::ReadAllBytes($AppExe)
    $pngMagic = [byte[]](0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    $pngCount = 0
    for ($i = 0; $i -le $appBytes.Length - 8; $i++) {
        $match = $true
        for ($j = 0; $j -lt 8; $j++) { if ($appBytes[$i + $j] -ne $pngMagic[$j]) { $match = $false; break } }
        if ($match) { $pngCount++ }
    }
    if ($pngCount -lt 7) {
        Fail "voidglass-touch.exe embeds $pngCount PNG icon sizes, expected at least 7 (run cargo xtask brand-art, then rebuild)"
    }
    Write-Host "package-windows: exe icon ok: $pngCount PNG icon sizes embedded"
    Test-PeX64 $PluginExe 'sc-streamdeck.exe' $PluginIdentity
    Test-Fresh $AppExe 'voidglass-touch.exe' @((Join-Path $Root 'deckview\src'), (Join-Path $Root 'deckview\assets')) @(
        (Join-Path $Root 'deckview\Cargo.toml'), (Join-Path $Root 'deckview\Cargo.lock'),
        (Join-Path $Root 'deckview\build.rs'))
    Test-Fresh $PluginExe 'sc-streamdeck.exe' @((Join-Path $Root 'crates')) @(
        'Cargo.toml', 'Cargo.lock', 'actions.toml', 'assets.toml',
        'assistant.toml', 'presets.toml', 'profiles.toml' |
        ForEach-Object { Join-Path $Root $_ })
    # LICENSES: exact list, nothing else ships.
    $expectedLicenses = @(
        'LICENSES/LicenseRef-CIG-Assets.txt',
        'LICENSES/LicenseRef-StarCitizen-Developer-Terms.txt',
        'LICENSES/OFL-1.1.txt'
    )
    $actualLicenses = @()
    foreach ($file in @(Get-ChildItem -LiteralPath (Join-Path $Root 'LICENSES') -Recurse -File -Force)) {
        if ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            Fail "LICENSES contains a symlink: $(Get-RelativePath $Root $file.FullName)"
        }
        $actualLicenses += (Get-RelativePath $Root $file.FullName) -replace '\\', '/'
    }
    if (@(Compare-Object $expectedLicenses $actualLicenses).Count -gt 0) {
        Fail "LICENSES must contain exactly $($expectedLicenses -join ', '), found $($actualLicenses -join ', ')"
    }
    foreach ($rel in @('packaging\Start-VoidglassTouch.bat', 'packaging\README-FIRST.txt',
                       'LICENSE', 'NOTICE', 'TRADEMARKS.md',
                       'THIRD_PARTY_LICENSES.md', 'THIRD_PARTY_NOTICES.txt')) {
        if ((Get-Item -LiteralPath (Join-Path $Root $rel)).Attributes -band
            [System.IO.FileAttributes]::ReparsePoint) {
            Fail "packaging input is a symlink: $rel"
        }
    }
    # Bundle allowlist: the EXACT expected tree, derived from the manifest
    # (icons, state images, encoder icons/layouts, assistant files,
    # profile names), the generated property-inspector lists (pi.html
    # script srcs, icons.js ids) and a short explicit list of generated
    # files nothing references by name. Extension-based allowance shipped
    # allowed-ext junk; now any extra or missing file fails.
    $expectedBundle = [System.Collections.Generic.HashSet[string]]::new()
    [void]$expectedBundle.Add('manifest.json')
    [void]$expectedBundle.Add('propertyinspector/presets.js')
    [void]$expectedBundle.Add('imgs/key/status.png')
    foreach ($field in @('Icon', 'CategoryIcon')) {
        [void]$expectedBundle.Add("$($manifest.$field).png")
        [void]$expectedBundle.Add("$($manifest.$field)@2x.png")
    }
    foreach ($action in $manifest.Actions) {
        [void]$expectedBundle.Add("$($action.Icon).png")
        [void]$expectedBundle.Add("$($action.Icon)@2x.png")
        [void]$expectedBundle.Add($action.Description)
        [void]$expectedBundle.Add($action.SettingsSchema)
        foreach ($state in @($action.States)) {
            [void]$expectedBundle.Add("$($state.Image).png")
        }
        if ($action.PSObject.Properties['Encoder'] -and $action.Encoder) {
            if ($action.Encoder.Icon) { [void]$expectedBundle.Add("$($action.Encoder.Icon).png") }
            if ($action.Encoder.layout) { [void]$expectedBundle.Add($action.Encoder.layout) }
        }
    }
    [void]$expectedBundle.Add($manifest.PropertyInspectorPath)
    $piHtml = Get-Content -LiteralPath (Join-Path $Bundle 'propertyinspector\pi.html') -Raw
    foreach ($match in [regex]::Matches($piHtml, 'src="([^"]+)"')) {
        [void]$expectedBundle.Add("propertyinspector/$($match.Groups[1].Value)")
    }
    $iconsJs = Get-Content -LiteralPath (Join-Path $Bundle 'propertyinspector\icons.js') -Raw
    foreach ($match in [regex]::Matches($iconsJs, '"id":"([^"]+)"')) {
        [void]$expectedBundle.Add("imgs/icons/$($match.Groups[1].Value).svg")
    }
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
    # Keep this derivation identical to scripts/package-windows.sh.
    $annStates = [ordered]@{
        'off' = @('steady'); 'nominal' = @('steady')
        'caution' = @('steady'); 'warning' = @('steady')
        'flash-minor' = @('on', 'off'); 'flash-major' = @('on', 'off')
    }
    $fieldsToml = Get-Content -LiteralPath (Join-Path $Root 'crates\sc-field-catalog\fields.toml') -Raw
    foreach ($match in [regex]::Matches($fieldsToml, '(?m)^id\s*=\s*"ann_([^"]+)"')) {
        $system = $match.Groups[1].Value
        foreach ($state in $annStates.Keys) {
            foreach ($phase in @($annStates[$state]) + @('stale')) {
                [void]$expectedBundle.Add("imgs/ann/${system}_${state}_${phase}.png")
            }
        }
    }
    $actionsToml = Get-Content -LiteralPath (Join-Path $Root 'actions.toml') -Raw
    foreach ($match in [regex]::Matches($actionsToml, '(?m)^name\s*=\s*"([^"]+)"')) {
        [void]$expectedBundle.Add("imgs/fallback/$($match.Groups[1].Value).png")
    }
    $shapeStates = @{
        'Deployment' = @('unknown', 'off', 'on', 'deploying', 'retracting')
        'Door' = @('unknown', 'off', 'on')
        'Availability' = @('unknown', 'off', 'on')
        'Bool' = @('unknown', 'off', 'on')
    }
    $assetsRs = Get-Content -LiteralPath (Join-Path $Root 'xtask\src\assets.rs') -Raw
    $stateArt = [regex]::Match($assetsRs, '(?s)STATE_ART[^=]*=\s*&\[(.*?)\];').Groups[1].Value
    foreach ($match in [regex]::Matches($stateArt, '\("([^"]+)",\s*Shape::(\w+)\)')) {
        foreach ($state in $shapeStates[$match.Groups[2].Value]) {
            [void]$expectedBundle.Add("imgs/derived/$($match.Groups[1].Value)_${state}.png")
        }
    }
    $glyphSrc = Join-Path $Root 'tools\sc-icons'
    foreach ($file in @(Get-ChildItem -LiteralPath $glyphSrc -Recurse -File -Force)) {
        if ($file.Extension -in @('.svg', '.png')) {
            $rel = (Get-RelativePath $glyphSrc $file.FullName) -replace '\\', '/'
            $stem = $rel.Substring(0, $rel.Length - $file.Extension.Length)
            [void]$expectedBundle.Add("imgs/sc/$stem.png")
        }
    }
    # Stale-bundle check: manifest profiles/actions must match
    # profiles.toml (+ profiles\<id>.toml names) and assistant.toml.
    $profilesToml = Get-Content -LiteralPath (Join-Path $Root 'profiles.toml') -Raw
    $tomlNames = @()
    $deviceBlocks = @($profilesToml -split '(?m)^\[\[device\]\]')
    foreach ($block in $deviceBlocks[1..($deviceBlocks.Count - 1)]) {
        $deviceId = [regex]::Match($block, '(?m)^id\s*=\s*"([^"]+)"').Groups[1].Value
        $twin = [regex]::Match($block, '(?m)^twin_name\s*=\s*"([^"]+)"')
        if ($twin.Success) {
            $tomlNames += $twin.Groups[1].Value
        } else {
            $deckToml = Get-Content -LiteralPath (Join-Path $Root "profiles\$deviceId.toml") -Raw
            $tomlNames += [regex]::Match($deckToml, '(?m)^name\s*=\s*"([^"]+)"').Groups[1].Value
        }
    }
    $manifestNames = @($manifest.Profiles | ForEach-Object { $_.Name -replace '^profiles/', '' })
    if (@(Compare-Object $tomlNames $manifestNames).Count -gt 0) {
        Fail "stale bundle: manifest profiles $($manifestNames -join ', ') != profiles.toml $($tomlNames -join ', '); run cargo xtask generate"
    }
    foreach ($name in $manifestNames) {
        [void]$expectedBundle.Add("profiles/$name.streamDeckProfile")
    }
    $assistantToml = Get-Content -LiteralPath (Join-Path $Root 'assistant.toml') -Raw
    $assistantIds = @([regex]::Matches($assistantToml, '(?m)^id\s*=\s*"([^"]+)"') |
        ForEach-Object { $_.Groups[1].Value })
    $manifestIds = @($manifest.Actions | ForEach-Object { ($_.UUID -split '\.')[-1] })
    if (@(Compare-Object $assistantIds $manifestIds).Count -gt 0) {
        Fail "stale bundle: manifest actions $($manifestIds -join ', ') != assistant.toml $($assistantIds -join ', '); run cargo xtask generate"
    }
    $actualBundle = @{}
    foreach ($file in @(Get-ChildItem -LiteralPath $Bundle -Recurse -File -Force)) {
        $relPosix = (Get-RelativePath $Bundle $file.FullName) -replace '\\', '/'
        if ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
            Fail "bundle contains a symlink, refusing to ship its target: $BundleName/$relPosix"
        }
        if ($relPosix -eq 'sc-streamdeck.exe') { continue }  # replaced with the fresh exe below
        $actualBundle[$relPosix] = $file
    }
    $extraBundle = @($actualBundle.Keys | Where-Object { -not $expectedBundle.Contains($_) } | Sort-Object)
    if ($extraBundle.Count -gt 0) {
        Fail "bundle file is not on the exact allowlist: $BundleName/$($extraBundle[0]) (remove it, or extend the expected tree deliberately)"
    }
    $missingBundle = @($expectedBundle | Where-Object { -not $actualBundle.ContainsKey($_) } | Sort-Object)
    if ($missingBundle.Count -gt 0) {
        Fail "bundle is missing expected file: $BundleName/$($missingBundle[0]) (stale/incomplete bundle; run cargo xtask generate)"
    }
    $allowedBundle = @($expectedBundle | Sort-Object | ForEach-Object { $actualBundle[$_] })
    Test-NoReparse $Bundle 'bundle'

    # --- clean staging --------------------------------------------------------
    # Guarded so a bad -DistDir can never delete elsewhere.
    if ((Split-Path -Leaf $Stage) -ne $StageName -or
        (Split-Path -Parent $Stage) -ne $DistDir -or $DistDir.Length -le 3) {
        Fail "refusing to clean unexpected staging path: $Stage"
    }
    if (-not (Test-Path -LiteralPath $DistDir)) {
        New-Item -ItemType Directory -Path $DistDir -Force | Out-Null
    }
    if (Test-Path -LiteralPath $Stage) {
        Remove-Item -LiteralPath $Stage -Recurse -Force
    }
    New-Item -ItemType Directory -Path $Stage -Force | Out-Null
    $StageCreated = $true

    Copy-ToStage $AppExe 'voidglass-touch.exe'
    Copy-ToStage $PluginExe 'sc-streamdeck.exe'
    Copy-ToStage (Join-Path $Root 'packaging\Start-VoidglassTouch.bat') 'Start-VoidglassTouch.bat'
    Copy-ToStage (Join-Path $Root 'packaging\README-FIRST.txt') 'README-FIRST.txt'
    foreach ($name in @('LICENSE', 'NOTICE', 'TRADEMARKS.md',
                        'THIRD_PARTY_LICENSES.md', 'THIRD_PARTY_NOTICES.txt')) {
        Copy-ToStage (Join-Path $Root $name) $name
    }
    foreach ($rel in $expectedLicenses) {
        Copy-ToStage (Join-Path $Root ($rel -replace '/', '\')) ($rel -replace '/', '\')
    }

    # Bundle via the allowlist above; the fresh plugin exe is then placed
    # where deckview's Windows default and manifest CodePathWin expect it.
    foreach ($file in $allowedBundle) {
        Copy-ToStage $file.FullName (Get-RelativePath $Root $file.FullName)
    }
    Copy-ToStage $PluginExe "$BundleName\sc-streamdeck.exe"

    # Re-verify what actually landed in staging, and that both plugin
    # copies are the identical file.
    Test-PeX64 (Join-Path $Stage 'voidglass-touch.exe') 'staged voidglass-touch.exe' $AppIdentity
    Test-PeX64 (Join-Path $Stage 'sc-streamdeck.exe') 'staged sc-streamdeck.exe' $PluginIdentity
    Test-PeX64 (Join-Path $Stage "$BundleName\sc-streamdeck.exe") 'staged bundle sc-streamdeck.exe' $PluginIdentity
    $hashTop = (Get-FileHash -LiteralPath (Join-Path $Stage 'sc-streamdeck.exe') -Algorithm SHA256).Hash
    $hashBundle = (Get-FileHash -LiteralPath (Join-Path $Stage "$BundleName\sc-streamdeck.exe") -Algorithm SHA256).Hash
    if ($hashTop -ne $hashBundle) {
        Fail 'top-level and bundle copies of sc-streamdeck.exe differ'
    }

    # SHA256SUMS.txt: every staged file except itself, relative POSIX paths.
    $staged = @()
    foreach ($file in @(Get-ChildItem -LiteralPath $Stage -Recurse -File)) {
        $staged += (Get-RelativePath $Stage $file.FullName) -replace '\\', '/'
    }
    [System.Array]::Sort($staged, [System.StringComparer]::Ordinal)
    $lines = @()
    foreach ($rel in $staged) {
        $hash = (Get-FileHash -LiteralPath (Join-Path $Stage ($rel -replace '/', '\')) -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines += "$hash  $rel"
    }
    [System.IO.File]::WriteAllText((Join-Path $Stage 'SHA256SUMS.txt'),
        (($lines -join "`n") + "`n"), [System.Text.Encoding]::ASCII)
    $staged += 'SHA256SUMS.txt'
    [System.Array]::Sort($staged, [System.StringComparer]::Ordinal)

    # Zip to a temp name first; publish only after inspection.
    if (Test-Path -LiteralPath $TmpZip) { Remove-Item -LiteralPath $TmpZip -Force }
    $zipStream = [System.IO.File]::Open($TmpZip, [System.IO.FileMode]::CreateNew)
    try {
        $archive = New-Object System.IO.Compression.ZipArchive(
            $zipStream, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($rel in $staged) {
                $entry = $archive.CreateEntry("$StageName/$rel",
                    [System.IO.Compression.CompressionLevel]::Optimal)
                $entryStream = $entry.Open()
                try {
                    $fileStream = [System.IO.File]::OpenRead(
                        (Join-Path $Stage ($rel -replace '/', '\')))
                    try { $fileStream.CopyTo($entryStream) }
                    finally { $fileStream.Dispose() }
                }
                finally { $entryStream.Dispose() }
            }
        }
        finally { $archive.Dispose() }
    }
    finally { $zipStream.Dispose() }

    $requiredEntries = @(
        "$StageName/Start-VoidglassTouch.bat",
        "$StageName/README-FIRST.txt",
        "$StageName/voidglass-touch.exe",
        "$StageName/sc-streamdeck.exe",
        "$StageName/$BundleName/manifest.json",
        "$StageName/$BundleName/sc-streamdeck.exe",
        "$StageName/$BundleName/propertyinspector/pi.html",
        "$StageName/LICENSE",
        "$StageName/NOTICE",
        "$StageName/TRADEMARKS.md",
        "$StageName/THIRD_PARTY_LICENSES.md",
        "$StageName/THIRD_PARTY_NOTICES.txt",
        "$StageName/SHA256SUMS.txt"
    )
    $readStream = [System.IO.File]::OpenRead($TmpZip)
    try {
        $archive = New-Object System.IO.Compression.ZipArchive(
            $readStream, [System.IO.Compression.ZipArchiveMode]::Read)
        try {
            $names = @($archive.Entries | ForEach-Object { $_.FullName })
            $expectedEntries = @($staged | ForEach-Object { "$StageName/$_" })
            if ($names.Count -ne $expectedEntries.Count -or
                @(Compare-Object $expectedEntries $names).Count -gt 0) {
                Fail 'zip entries do not exactly match the staged tree'
            }
            foreach ($entryName in $requiredEntries) {
                if ($names -notcontains $entryName) {
                    Fail "zip is missing required entry: $entryName"
                }
            }
            if (-not @($names | Where-Object {
                    $_ -like "$StageName/$BundleName/profiles/*.streamDeckProfile" }).Count) {
                Fail 'zip contains no bundle profiles'
            }
            if (-not @($names | Where-Object {
                    $_ -like "$StageName/$BundleName/imgs/*" }).Count) {
                Fail 'zip contains no bundle imgs/'
            }
            foreach ($entryName in $names) {
                $parts = $entryName -split '/'
                if ($entryName.StartsWith('/') -or $parts -contains '..' -or
                    $parts -contains '.git' -or $parts -contains 'target' -or
                    $parts[-1].ToLowerInvariant().EndsWith('.lnk') -or
                    $parts[-1] -eq 'edits.json' -or
                    $parts[-1].EndsWith('.globals.json') -or
                    $parts[-1] -like '*.globals.json.corrupt-*') {
                    Fail "zip contains a forbidden entry: $entryName"
                }
            }
            # The exes inside the zip must be byte-identical to the staged ones.
            foreach ($rel in @('voidglass-touch.exe', 'sc-streamdeck.exe',
                               "$BundleName/sc-streamdeck.exe")) {
                $entry = $archive.GetEntry("$StageName/$rel")
                $entryStream = $entry.Open()
                try {
                    $sha = [System.Security.Cryptography.SHA256]::Create()
                    try {
                        $entryHash = ([System.BitConverter]::ToString(
                            $sha.ComputeHash($entryStream)) -replace '-', '').ToLowerInvariant()
                    }
                    finally { $sha.Dispose() }
                }
                finally { $entryStream.Dispose() }
                $stagedHash = (Get-FileHash -LiteralPath (
                    Join-Path $Stage ($rel -replace '/', '\')) -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($entryHash -ne $stagedHash) {
                    Fail "zip entry $rel does not match the staged file"
                }
            }
            Write-Host "package-windows: zip contents ($($archive.Entries.Count) entries):"
            foreach ($entry in $archive.Entries) {
                Write-Host ("  {0,10}  {1}" -f $entry.Length, $entry.FullName)
            }
        }
        finally { $archive.Dispose() }
    }
    finally { $readStream.Dispose() }

    # Hash and write the sidecar to a temp name BEFORE publishing either
    # file, so a sidecar failure cannot leave a new zip with a stale sidecar.
    $zipHash = (Get-FileHash -LiteralPath $TmpZip -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText($TmpSidecar,
        "$zipHash  $(Split-Path -Leaf $ZipPath)`n", [System.Text.Encoding]::ASCII)
    Move-Item -LiteralPath $TmpZip -Destination $ZipPath -Force
    Move-Item -LiteralPath $TmpSidecar -Destination $Sidecar -Force
    Write-Host "package-windows: staged $Stage ($($staged.Count) files)"
    Write-Host "package-windows: wrote $ZipPath ($((Get-Item -LiteralPath $ZipPath).Length) bytes)"
    Write-Host "package-windows: sha256 $zipHash  $(Split-Path -Leaf $ZipPath)"
    Write-Host "package-windows: sidecar $Sidecar"
}
catch {
    foreach ($tmp in @($TmpZip, $TmpSidecar)) {
        if (Test-Path -LiteralPath $tmp) {
            Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
        }
    }
    if ($StageCreated -and (Test-Path -LiteralPath $Stage)) {
        Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "package-windows: ERROR: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host 'package-windows: no new zip was published; any previous zip and sidecar are unchanged.' -ForegroundColor Red
    exit 1
}
