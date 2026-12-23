# Native Windows x64 release packager for ConsensFlow 4 (MSVC).
# Produces all three Windows desktop release artifacts + runs live portable smoke verification:
#   - ConsensFlow4-<version>-x64-portable.zip
#   - ConsensFlow4-<version>-x64-portable.exe   (single-file self-extracting portable launcher)
#   - ConsensFlow4-<version>-x64-setup.exe      (per-user NSIS setup installer)
#
# Usage:
#   pwsh -File scripts/package-windows-native.ps1 [-OutDir target/release-packages]
#
# -Mode splits the run so release CI can Authenticode-sign in between (`UPD-28`):
#   All (default)      build, stage, package, write .sha256 files, smoke-test: the whole run, as before.
#   BuildOnly          compile and stage target/windows-native-stage/ConsensFlow4 (with RELEASE-INFO.json); no packages.
#   PackageOnly        from a staged folder (-StageDir, default the one BuildOnly makes; its name must be
#                      ConsensFlow4): rewrite RELEASE-INFO.json from the files in it, then build the portable
#                      .zip, portable .exe and setup .exe in -OutDir. No compiling, no .sha256, no smoke test.
#   ChecksumsAndSmoke  for the three packages already in -OutDir: write their .sha256 files and smoke-test the
#                      portable .exe. Run it only once the packages hold their final (signed) bytes.
param(
    [string]$OutDir = "target/release-packages",
    [string]$HomeFolder = ".consensflow4",
    [string]$ProductName = "ConsensFlow 4",
    [string]$BundleId = "dev.ngvoicu.consensflow4",
    [ValidateSet("All", "BuildOnly", "PackageOnly", "ChecksumsAndSmoke")]
    [string]$Mode = "All",
    [string]$StageDir = ""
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

$WindowsHelperFeatures = @("safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input")
$HelperFiles = @("agent-desktop.exe", "agent-desktop.manifest.json", "THIRD_PARTY_NOTICES.md")
$DoBuild = $Mode -in @("All", "BuildOnly")
$DoPackage = $Mode -in @("All", "PackageOnly")
$DoFinish = $Mode -in @("All", "ChecksumsAndSmoke")

if ($StageDir) {
    # Only PackageOnly reads a staged folder; the build modes always stage into (and first wipe) $AppDir.
    if ($Mode -ne "PackageOnly") { throw "-StageDir is for -Mode PackageOnly only (got -Mode $Mode)" }
    $AppDir = if ([IO.Path]::IsPathRooted($StageDir)) { $StageDir } else { Join-Path $Root $StageDir }
    $AppDir = [IO.Path]::GetFullPath($AppDir).TrimEnd([char[]]@('\', '/'))
}
if ($Mode -eq "PackageOnly") {
    if (-not (Test-Path -LiteralPath $AppDir -PathType Container)) { throw "staged folder not found: $AppDir" }
    # The portable .zip holds the folder itself, so its name is the folder name users unpack.
    if ((Split-Path -Leaf $AppDir) -ne "ConsensFlow4") { throw "staged folder must be named ConsensFlow4: $AppDir" }
}

New-Item -ItemType Directory -Force $OutPkg | Out-Null

$ZipPath = Join-Path $OutPkg "ConsensFlow4-$Version-x64-portable.zip"
$PortableExe = Join-Path $OutPkg "ConsensFlow4-$Version-x64-portable.exe"
$SetupExe = Join-Path $OutPkg "ConsensFlow4-$Version-x64-setup.exe"

if ($DoBuild) {
    New-Item -ItemType Directory -Force $BuildDir, $StageRoot | Out-Null

    Write-Host "Building Windows x64 native MSVC release: $ProductName $Version ($CommitCount, $RevShort) on ~/$HomeFolder"
    $env:CF4_HOME_FOLDER = $HomeFolder

    Write-Host "-- compiling cf-host.exe and cf4.exe (native MSVC)"
    $env:CARGO_TARGET_DIR = Join-Path $BuildDir "host"
    cargo build --locked --release -p cf-host -p cf4 --bin cf-host --bin cf4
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
        cargo build --locked --release --features pages-inside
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
    cargo build --locked -p cf-conpty
    if ($LASTEXITCODE -ne 0) { throw "cargo build cf-conpty failed" }
    & (Join-Path $BuildDir "host/debug/cf-conpty.exe") --cache (Join-Path $Root ".cache/conpty") --into $AppDir
    if ($LASTEXITCODE -ne 0) { throw "cf-conpty failed" }

    # Use Git for Windows explicitly. System32/bash.exe starts WSL.
    $GitBash = Get-Command git.exe -CommandType Application | ForEach-Object {
        Join-Path (Split-Path -Parent (Split-Path -Parent $_.Source)) "bin/bash.exe"
    } | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (-not $GitBash) { throw "Git Bash not found beside git.exe on PATH" }
    & $GitBash scripts/build-agent-desktop.sh --target x86_64-pc-windows-msvc `
        --out (Join-Path $AppDir "agent-desktop.exe") --manifest (Join-Path $AppDir "agent-desktop.manifest.json") `
        --target-dir (Join-Path $BuildDir "agent-desktop")
    if ($LASTEXITCODE -ne 0) { throw "agent-desktop build or version check failed" }
    Copy-Item -LiteralPath (Join-Path $Root "THIRD_PARTY_NOTICES.md") -Destination $AppDir
}

if ($Mode -ne "ChecksumsAndSmoke") {
    foreach ($name in $HelperFiles) {
        if (-not (Test-Path -LiteralPath (Join-Path $AppDir $name) -PathType Leaf)) {
            throw "Missing $name in $AppDir"
        }
    }
    $helperManifest = Get-Content -Raw -LiteralPath (Join-Path $AppDir "agent-desktop.manifest.json") | ConvertFrom-Json
    $helperSha = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $AppDir "agent-desktop.exe")).Hash
    if ($helperManifest.schemaVersion -ne 1 -or $helperManifest.cf4Reviewed -ne $true -or
        $helperManifest.macLegacySweepRemoved -ne $true -or $helperManifest.sha256 -ne $helperSha -or $helperManifest.cf4PatchRevision -ne 5 -or
        $helperManifest.features.Count -ne $WindowsHelperFeatures.Count -or
        ($helperManifest.features -join ",") -cne ($WindowsHelperFeatures -join ",")) {
        throw "Staged agent-desktop.exe does not match the reviewed Windows manifest"
    }

    # Write RELEASE-INFO.json with per-file SHA-256 and sizes, of the bytes about to be packaged (signed ones
    # after a PackageOnly re-run). It never lists itself.
    $files = @()
    foreach ($item in (Get-ChildItem -File $AppDir | Where-Object { $_.Name -ne "RELEASE-INFO.json" } | Sort-Object Name)) {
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
}

if ($DoPackage) {
    # 1. Portable ZIP
    if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
    Compress-Archive -Path $AppDir -DestinationPath $ZipPath -CompressionLevel Optimal

    # Locate makensis (installed in release CI via Chocolatey)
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
    if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$') {
        throw "Could not parse numeric version from '$Version' for Windows PE VIProductVersion"
    }
    $ViBuild = [Math]::Min([Math]::Max([int]$CommitCount, 0), 65535)
    $ViVersion = "$($Matches[1]).$($Matches[2]).$($Matches[3]).$ViBuild"

    # 2. Single-file portable .exe
    if (Test-Path $PortableExe) { Remove-Item -Force $PortableExe }
    Write-Host "-- building single-file portable exe: $PortableExe (VIProductVersion=$ViVersion)"
    & $Makensis /V2 "/DVERSION=$Version" "/DVI_VERSION=$ViVersion" "/DREV_SHORT=$RevShort" "/DSTAGE_DIR=$AppDir" "/DOUT_FILE=$PortableExe" "/DICON_FILE=$IconFile" (Join-Path $Root "scripts/windows-portable.nsi")
    if ($LASTEXITCODE -ne 0) { throw "makensis portable failed" }

    # 3. Per-user NSIS setup installer .exe
    if (Test-Path $SetupExe) { Remove-Item -Force $SetupExe }
    Write-Host "-- building setup installer exe: $SetupExe (VIProductVersion=$ViVersion)"
    & $Makensis /V2 "/DVERSION=$Version" "/DVI_VERSION=$ViVersion" "/DSTAGE_DIR=$AppDir" "/DOUT_FILE=$SetupExe" "/DICON_FILE=$IconFile" (Join-Path $Root "scripts/windows-installer.nsi")
    if ($LASTEXITCODE -ne 0) { throw "makensis installer failed" }
}

if (-not $DoFinish) {
    Write-Host "-Mode ${Mode}: done; no .sha256 files written and no smoke test run"
    exit 0
}

# Write SHA-256 files for all three artifacts
foreach ($artifact in @($ZipPath, $PortableExe, $SetupExe)) {
    if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) { throw "package not found: $artifact" }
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
foreach ($name in $HelperFiles) {
    if ($name -notin $extractedManifest.files.name) { throw "Portable RELEASE-INFO.json missing $name" }
}
foreach ($f in $extractedManifest.files) {
    $fp = Join-Path $ExtractDir $f.name
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $fp).Hash.ToLowerInvariant()
    if ($actual -ne $f.sha256) { throw "SHA-256 mismatch after portable extraction for $($f.name)" }
}
$SmokeHome = Join-Path ([IO.Path]::GetTempPath()) "cf4-portable-smoke-$([Guid]::NewGuid().ToString('N').Substring(0,8))"
New-Item -ItemType Directory -Force $SmokeHome | Out-Null
try {
    $oldHome, $oldTracking = $env:AGENT_DESKTOP_HOME, $env:DO_NOT_TRACK
    try {
        $env:AGENT_DESKTOP_HOME = $SmokeHome
        $env:DO_NOT_TRACK = "1"
        $versionReport = & (Join-Path $ExtractDir "agent-desktop.exe") version | ConvertFrom-Json
    } finally {
        $env:AGENT_DESKTOP_HOME, $env:DO_NOT_TRACK = $oldHome, $oldTracking
    }
    if ($LASTEXITCODE -ne 0 -or $versionReport.ok -ne $true -or $versionReport.data.cf4PatchRevision -ne 5 -or
        $versionReport.data.cf4Features.Count -ne $WindowsHelperFeatures.Count -or
        ($versionReport.data.cf4Features -join ",") -cne ($WindowsHelperFeatures -join ",")) {
        throw "Extracted agent-desktop.exe failed the Windows version check"
    }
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
