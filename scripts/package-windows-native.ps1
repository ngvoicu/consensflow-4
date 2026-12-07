# Native Windows x64 release packager for ConsensFlow 4 (MSVC).
# Produces all three Windows desktop release artifacts + runs live portable smoke verification:
#   - ConsensFlow4-<version>-x64-portable.zip
#   - ConsensFlow4-<version>-x64-portable.exe   (single-file self-extracting portable launcher)
#   - ConsensFlow4-<version>-x64-setup.exe      (per-user NSIS setup installer)
#
# Usage:
#   pwsh -File scripts/package-windows-native.ps1 [-OutDir target/release-packages]
param(
    [string]$OutDir = "target/release-packages",
    [string]$HomeFolder = ".consensflow4",
    [string]$ProductName = "ConsensFlow 4",
    [string]$BundleId = "dev.ngvoicu.consensflow4"
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

$CargoToml = Get-Content -Raw (Join-Path $Root "Cargo.toml")
if ($CargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Could not determine workspace version from Cargo.toml"
}
$Version = $Matches[1]
$Revision = (git rev-parse HEAD).Trim()
$RevShort = (git rev-parse --short HEAD).Trim()
$CommitCount = [int](git rev-list --count HEAD).Trim()

$OutPkg = if ([IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $Root $OutDir }
$BuildDir = Join-Path $Root "target/windows-native-build"
$StageRoot = Join-Path $Root "target/windows-native-stage"
$AppDir = Join-Path $StageRoot "ConsensFlow4"

New-Item -ItemType Directory -Force $OutPkg, $BuildDir, $StageRoot | Out-Null

Write-Host "Building Windows x64 native MSVC release: $ProductName $Version ($CommitCount, $RevShort) on ~/$HomeFolder"
$env:CF4_HOME_FOLDER = $HomeFolder

Write-Host "-- compiling cf-host.exe and cf4.exe (native MSVC)"
$env:CARGO_TARGET_DIR = Join-Path $BuildDir "host"
cargo build --release -p cf-host -p cf4 --bin cf-host --bin cf4
if ($LASTEXITCODE -ne 0) { throw "cargo build host/cf4 failed" }

Write-Host "-- building frontend UI bundle (apps/ui/dist)"
Push-Location (Join-Path $Root "apps/ui")
try {
    pnpm install --frozen-lockfile --silent
    if ($LASTEXITCODE -ne 0) { throw "pnpm install failed" }
    pnpm build
    if ($LASTEXITCODE -ne 0) { throw "pnpm build failed" }
} finally {
    Pop-Location
}

Write-Host "-- compiling cf-desktop.exe (native MSVC, pages-inside, no test-door)"
$tauriConf = Get-Content -Raw (Join-Path $Root "apps/desktop/tauri.conf.json") | ConvertFrom-Json
foreach ($w in $tauriConf.app.windows) {
    $w.title = $ProductName
}
$env:TAURI_CONFIG = (@{
    productName = $ProductName
    identifier  = $BundleId
    app         = @{ windows = $tauriConf.app.windows }
} | ConvertTo-Json -Depth 10 -Compress)

Push-Location (Join-Path $Root "apps/desktop")
try {
    $env:CARGO_TARGET_DIR = Join-Path $BuildDir "desktop"
    cargo build --release --features pages-inside
    if ($LASTEXITCODE -ne 0) { throw "cargo build cf-desktop failed" }
} finally {
    Remove-Item Env:TAURI_CONFIG -ErrorAction SilentlyContinue
    Pop-Location
}

if (Test-Path $AppDir) { Remove-Item -Recurse -Force $AppDir }
New-Item -ItemType Directory -Force $AppDir | Out-Null

$HostRel = Join-Path $BuildDir "host/release"
$DesktopRel = Join-Path $BuildDir "desktop/release"
Copy-Item (Join-Path $DesktopRel "cf-desktop.exe") $AppDir
Copy-Item (Join-Path $HostRel "cf-host.exe") $AppDir
Copy-Item (Join-Path $HostRel "cf4.exe") $AppDir

$WebViewDll = Join-Path $DesktopRel "WebView2Loader.dll"
if (-not (Test-Path $WebViewDll)) {
    $found = Get-ChildItem -Path (Join-Path $DesktopRel "build") -Recurse -Filter "WebView2Loader.dll" |
        Where-Object { $_.FullName -match 'x64' } | Select-Object -First 1
    if ($found) { $WebViewDll = $found.FullName }
}
if (-not (Test-Path $WebViewDll)) {
    throw "WebView2Loader.dll not found under $DesktopRel"
}
Copy-Item $WebViewDll (Join-Path $AppDir "WebView2Loader.dll")

Write-Host "-- bundling pinned ConPTY (SHA-256 verified)"
$env:CARGO_TARGET_DIR = Join-Path $BuildDir "host"
cargo build -p cf-conpty
if ($LASTEXITCODE -ne 0) { throw "cargo build cf-conpty failed" }
& (Join-Path $BuildDir "host/debug/cf-conpty.exe") --cache (Join-Path $Root ".cache/conpty") --into $AppDir
if ($LASTEXITCODE -ne 0) { throw "cf-conpty failed" }

# Write RELEASE-INFO.json with per-file SHA-256 and sizes.
$files = @()
foreach ($item in (Get-ChildItem -File $AppDir | Sort-Object Name)) {
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $item.FullName).Hash.ToLowerInvariant()
    $files += [ordered]@{
        name   = $item.Name
        sha256 = $hash
        size   = $item.Length
    }
}
$manifest = [ordered]@{
    product     = $ProductName
    bundleId    = $BundleId
    version     = $Version
    commitCount = $CommitCount
    revision    = $Revision
    target      = "windows-x64"
    homeFolder  = $HomeFolder
    files       = $files
}
($manifest | ConvertTo-Json -Depth 6) | Set-Content -Encoding UTF8 (Join-Path $AppDir "RELEASE-INFO.json")

# 1. Portable ZIP
$ZipPath = Join-Path $OutPkg "ConsensFlow4-$Version-x64-portable.zip"
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path $AppDir -DestinationPath $ZipPath -CompressionLevel Optimal

# Locate makensis (pre-installed on GitHub windows-latest)
$Makensis = (Get-Command makensis -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $Makensis) {
    foreach ($candidate in @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "${env:ProgramFiles}\NSIS\makensis.exe",
        "C:\ProgramData\chocolatey\bin\makensis.exe"
    )) {
        if (Test-Path $candidate) { $Makensis = $candidate; break }
    }
}
if (-not $Makensis) {
    throw "makensis.exe not found; install NSIS to build Windows portable .exe and setup installer"
}
$IconFile = Join-Path $Root "apps/desktop/icons/icon.ico"

# 2. Single-file portable .exe
$PortableExe = Join-Path $OutPkg "ConsensFlow4-$Version-x64-portable.exe"
if (Test-Path $PortableExe) { Remove-Item -Force $PortableExe }
Write-Host "-- building single-file portable exe: $PortableExe"
& $Makensis /V2 "/DVERSION=$Version" "/DREV_SHORT=$RevShort" "/DSTAGE_DIR=$AppDir" "/DOUT_FILE=$PortableExe" "/DICON_FILE=$IconFile" (Join-Path $Root "scripts/windows-portable.nsi")
if ($LASTEXITCODE -ne 0) { throw "makensis portable failed" }

# 3. Per-user NSIS setup installer .exe
$SetupExe = Join-Path $OutPkg "ConsensFlow4-$Version-x64-setup.exe"
if (Test-Path $SetupExe) { Remove-Item -Force $SetupExe }
Write-Host "-- building setup installer exe: $SetupExe"
& $Makensis /V2 "/DVERSION=$Version" "/DSTAGE_DIR=$AppDir" "/DOUT_FILE=$SetupExe" "/DICON_FILE=$IconFile" (Join-Path $Root "scripts/windows-installer.nsi")
if ($LASTEXITCODE -ne 0) { throw "makensis installer failed" }

# Write SHA-256 files for all three artifacts
foreach ($artifact in @($ZipPath, $PortableExe, $SetupExe)) {
    $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $artifact).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText("$artifact.sha256", "$sha  $(Split-Path -Leaf $artifact)`n", [System.Text.Encoding]::ASCII)
    Write-Host "Built: $artifact (sha256=$sha)"
}

# Smoke-test the single-file portable .exe live on this runner: extract, verify SHA-256, boot cf-host + cf4!
Write-Host "-- smoke-testing single-file portable .exe"
$PortableRoot = Join-Path $env:LOCALAPPDATA "ConsensFlow4\portable"
$ExtractDir = Join-Path $PortableRoot "$Version-$RevShort"
if (Test-Path $ExtractDir) { Remove-Item -Recurse -Force $ExtractDir }
# The launcher prunes earlier extract folders that hold .unpacked, and only those: seed one of each.
$SmokeTag = [Guid]::NewGuid().ToString('N').Substring(0, 8)
$StaleDir = Join-Path $PortableRoot "0.0.0-smoke$SmokeTag"
$ForeignDir = Join-Path $PortableRoot "not-ours-smoke$SmokeTag"
New-Item -ItemType Directory -Force $StaleDir, $ForeignDir | Out-Null
Set-Content -Encoding ASCII -LiteralPath (Join-Path $StaleDir ".unpacked") -Value "0.0.0-smoke$SmokeTag"
Set-Content -Encoding ASCII -LiteralPath (Join-Path $StaleDir "cf-desktop.exe") -Value "stale"
Set-Content -Encoding ASCII -LiteralPath (Join-Path $ForeignDir "keep.txt") -Value "not ours"
$env:CF4_PORTABLE_EXTRACT_ONLY = "1"
try {
    $p = Start-Process -FilePath $PortableExe -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "portable exe extract exited $($p.ExitCode)" }
    if (Test-Path -LiteralPath $StaleDir) { throw "portable exe did not prune stale extract folder $StaleDir" }
    if (Test-Path -LiteralPath "$StaleDir.pruning") { throw "portable exe left $StaleDir.pruning behind" }
    if (-not (Test-Path -LiteralPath (Join-Path $ForeignDir "keep.txt"))) {
        throw "portable exe touched $ForeignDir, a folder without .unpacked"
    }
} finally {
    Remove-Item Env:CF4_PORTABLE_EXTRACT_ONLY -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue -LiteralPath $StaleDir, "$StaleDir.pruning", $ForeignDir
}
if (-not (Test-Path (Join-Path $ExtractDir ".unpacked"))) {
    throw "portable exe did not create .unpacked in $ExtractDir"
}
Write-Host "Portable stale-folder pruning: PASSED"
$extractedManifest = Get-Content -Raw (Join-Path $ExtractDir "RELEASE-INFO.json") | ConvertFrom-Json
foreach ($f in $extractedManifest.files) {
    $fp = Join-Path $ExtractDir $f.name
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $fp).Hash.ToLowerInvariant()
    if ($actual -ne $f.sha256) { throw "SHA-256 mismatch after portable extraction for $($f.name)" }
}
$SmokeHome = Join-Path ([IO.Path]::GetTempPath()) "cf4-portable-smoke-$([Guid]::NewGuid().ToString('N').Substring(0,8))"
New-Item -ItemType Directory -Force $SmokeHome | Out-Null
try {
    $sock = Join-Path $SmokeHome "host.sock"
    $env:CONSENSFLOW4_HOME = $SmokeHome
    $env:CF4_SOCKET = $sock
    $hostProc = Start-Process -FilePath (Join-Path $ExtractDir "cf-host.exe") -ArgumentList @("--socket", $sock) -NoNewWindow -PassThru
    # On Windows host.sock names a named pipe (cf-host wire.rs), never a file: ask the host itself.
    $Cf4Exe = Join-Path $ExtractDir "cf4.exe"
    $hostReady = $false
    for ($i = 0; $i -lt 50; $i++) {
        if ($hostProc.HasExited) { throw "cf-host.exe exited before answering (exit $($hostProc.ExitCode))" }
        # PowerShell 5.1 turns a native command's redirected stderr into a terminating error under "Stop".
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $Cf4Exe project list *> $null
            $probeExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevEap
        }
        if ($probeExit -eq 0) { $hostReady = $true; break }
        Start-Sleep -Milliseconds 100
    }
    if (-not $hostReady) { throw "cf-host.exe did not answer on its pipe within 5 s" }
    & $Cf4Exe project list
    if ($LASTEXITCODE -ne 0) { throw "cf4.exe project list failed ($LASTEXITCODE)" }
    & $Cf4Exe host stop
    if ($LASTEXITCODE -ne 0) { throw "cf4.exe host stop failed ($LASTEXITCODE)" }
    $hostProc.WaitForExit(5000) | Out-Null
    if (-not $hostProc.HasExited) { $hostProc.Kill() }
    Write-Host "Windows single-file portable .exe smoke test: PASSED"
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $SmokeHome
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $ExtractDir
}
