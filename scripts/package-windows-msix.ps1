# Microsoft Store (MSIX) packager for ConsensFlow 4 (UPD-25).
# Produces, in -OutDir:
#   - ConsensFlow4-<version>-x64.msix          unsigned by default: Partner Center signs what it publishes
#   - ConsensFlow4-<version>-x64.msix.sha256   "<sha256>  <file name>\n", LF, ASCII
#
# Usage:
#   pwsh -File scripts/package-windows-msix.ps1 -StageDir target/windows-native-stage/ConsensFlow4 [-RequireSignedBinaries]
#       Packages a folder staged by `package-windows-native.ps1 -Mode BuildOnly` (or PackageOnly, after
#       Authenticode signing of inner binaries): nothing is compiled. Pass -RequireSignedBinaries to assert every
#       ConsensFlow executable inside the stage carries a Valid, RFC 3161-timestamped Authenticode
#       signature while leaving the outer .msix unsigned for Partner Center. This is what release CI runs.
#   pwsh -File scripts/package-windows-msix.ps1
#       Runs `package-windows-native.ps1 -Mode BuildOnly` first, then packages its stage. -SkipBuild
#       packages that stage as it is, and stops if it lacks a program.
#   pwsh -File scripts/package-windows-msix.ps1 -SignSelfSigned
#       Also signs the package with a self-signed certificate whose subject is -Publisher (made once in
#       Cert:\CurrentUser\My, and exported beside the package as .cer), to install it on a test machine:
#       trust the .cer in Cert:\LocalMachine\TrustedPeople, then Add-AppxPackage. -CertThumbprint signs
#       with a certificate of your own instead. Never upload a signed package to Partner Center.
#   pwsh -File scripts/package-windows-msix.ps1 -DryRunManifestOnly <dir>
#       Writes only <dir>/AppxManifest.xml and <dir>/Assets/*.png: no programs, no makeappx. Any system.
#   pwsh -File scripts/package-windows-msix.ps1 -SelfTest
#       Checks the version mapping, the escaping and the rendered manifest. Any system.
#
# The window is the release build (`--features pages-inside`): a process started from the package has
# its identity, and the window then classifies itself as a Store install (`InstallKind::WinMsixStore`)
# and never looks for an update itself. A build with `--features pages-inside,store-build` does so even
# without the identity; it is not needed for this package.
#
# Identity: -IdentityName, -Publisher and -PublisherDisplayName, or MSIX_IDENTITY_NAME, MSIX_PUBLISHER and
# MSIX_PUBLISHER_DISPLAY_NAME (Partner Center's "Product identity" values), else a development identity
# (dev.ngvoicu.consensflow4.dev) that the Store would refuse.
#
# Version: the package's is <major>.<minor>.<commit count>.0 (4.0.0-alpha.7 at commit 412 is 4.0.412.0):
# an MSIX version is four numbers of at most 65535, and the Store wants the fourth to be 0.
param(
    [string]$StageDir = "",
    [string]$OutDir = "target/release-packages",
    [string]$IdentityName = "",
    [string]$Publisher = "",
    [string]$PublisherDisplayName = "",
    [string]$DisplayName = "ConsensFlow 4",
    [string]$Description = "Coding agents working together on one board, on this computer or on your own machines.",
    [string]$Version = "",
    [string]$MsixVersion = "",
    [switch]$SkipBuild,
    [switch]$SignSelfSigned,
    [string]$CertThumbprint = "",
    [string]$DryRunManifestOnly = "",
    [switch]$RequireStoreIdentity,
    [switch]$RequireSignedBinaries,
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TemplatePath = Join-Path $Root "apps/desktop/msix/AppxManifest.xml.in"
$AssetsDir = Join-Path $Root "apps/desktop/msix/assets"
$StoreListingLogo = Join-Path $Root "apps/desktop/msix/store-listing/StoreListingLogo-300x300.png"

# The programs and files a staged ConsensFlow4 folder holds, each needed in the package.
$RequiredPayload = @(
    "cf-desktop.exe", "cf-host.exe", "cf4.exe", "WebView2Loader.dll",
    "agent-desktop.exe", "agent-desktop.manifest.json", "THIRD_PARTY_NOTICES.md",
    "conpty.dll", "OpenConsole.exe", "OpenConsole-LICENSE.txt"
)
# ConsensFlow-authored executables verified when -RequireSignedBinaries is passed (Microsoft
# runtime components keep their own signatures and are never re-signed by ConsensFlow).
$SignedPayloadBinaries = @("cf-desktop.exe", "cf-host.exe", "cf4.exe", "agent-desktop.exe")
# HiDPI scaled and targetsize tile images indexed into resources.pri by makepri.exe (`REL-08`).
$RequiredAssets = @(
    "StoreLogo.scale-100.png", "StoreLogo.scale-125.png", "StoreLogo.scale-150.png", "StoreLogo.scale-200.png", "StoreLogo.scale-400.png",
    "Square44x44Logo.scale-100.png", "Square44x44Logo.scale-125.png", "Square44x44Logo.scale-150.png", "Square44x44Logo.scale-200.png", "Square44x44Logo.scale-400.png",
    "Square44x44Logo.targetsize-24.png", "Square44x44Logo.targetsize-24_altform-unplated.png",
    "Square44x44Logo.targetsize-32.png", "Square44x44Logo.targetsize-32_altform-unplated.png",
    "Square44x44Logo.targetsize-48.png", "Square44x44Logo.targetsize-48_altform-unplated.png",
    "Square44x44Logo.targetsize-256.png", "Square44x44Logo.targetsize-256_altform-unplated.png",
    "Square150x150Logo.scale-100.png", "Square150x150Logo.scale-125.png", "Square150x150Logo.scale-150.png", "Square150x150Logo.scale-200.png", "Square150x150Logo.scale-400.png",
    "Wide310x150Logo.scale-100.png", "Wide310x150Logo.scale-125.png", "Wide310x150Logo.scale-150.png", "Wide310x150Logo.scale-200.png", "Wide310x150Logo.scale-400.png"
)

$DevIdentityName = "dev.ngvoicu.consensflow4.dev"
$DevPublisher = "CN=dev.ngvoicu.consensflow4.dev"
$DevPublisherDisplayName = "Gabriel Voicu"

# --------------------------------------------------------------------------------------------------
# Pure helpers (checked by -SelfTest)
# --------------------------------------------------------------------------------------------------

# Pure validation for Get-AuthenticodeSignature results: requires Valid status AND an RFC 3161
# timestamp certificate ($null -ne $sig.TimeStamperCertificate).
function Assert-AuthenticodeCheck([string]$Name, [string]$Status, [string]$StatusMessage, [bool]$HasTimestamp) {
    if ($Status -ne "Valid") {
        throw "${Name}: Authenticode status ${Status}: ${StatusMessage}"
    }
    if (-not $HasTimestamp) {
        throw "${Name}: Authenticode signature is missing an RFC 3161 timestamp"
    }
}

# The value of a parameter, else of an environment variable, else the default.
function Resolve-Setting([string]$Given, [string]$EnvName, [string]$Default) {
    if ($Given) { return $Given }
    $fromEnv = [Environment]::GetEnvironmentVariable($EnvName)
    if ($fromEnv) { return $fromEnv }
    return $Default
}

# Resolves the 3 MSIX identity fields together so partial configs (1 or 2 of 3 set) always fail
# closed, and stable tags (-RequireStoreIdentity) refuse falling back to the dev identity (`REL-07`).
function Resolve-PackageIdentity([string]$GivenName, [string]$GivenPub, [string]$GivenDisplay, [bool]$RequireStore) {
    $rawName = if ($GivenName) { $GivenName.Trim() } else { ([string][Environment]::GetEnvironmentVariable("MSIX_IDENTITY_NAME")).Trim() }
    $rawPub = if ($GivenPub) { $GivenPub.Trim() } else { ([string][Environment]::GetEnvironmentVariable("MSIX_PUBLISHER")).Trim() }
    $rawDisplay = if ($GivenDisplay) { $GivenDisplay.Trim() } else { ([string][Environment]::GetEnvironmentVariable("MSIX_PUBLISHER_DISPLAY_NAME")).Trim() }

    $setCount = @($rawName, $rawPub, $rawDisplay | Where-Object { $_ -ne "" }).Count
    if ($setCount -gt 0 -and $setCount -lt 3) {
        $missing = @()
        if (-not $rawName) { $missing += "MSIX_IDENTITY_NAME" }
        if (-not $rawPub) { $missing += "MSIX_PUBLISHER" }
        if (-not $rawDisplay) { $missing += "MSIX_PUBLISHER_DISPLAY_NAME" }
        throw "partial MSIX identity configuration: missing $($missing -join ', ') (set all three for Store, or leave all three empty for dev)"
    }
    if ($setCount -eq 0) {
        if ($RequireStore) {
            throw "stable release requires Partner Center Store identity variables: set MSIX_IDENTITY_NAME, MSIX_PUBLISHER, and MSIX_PUBLISHER_DISPLAY_NAME"
        }
        return @{
            IdentityName         = $DevIdentityName
            Publisher            = $DevPublisher
            PublisherDisplayName = $DevPublisherDisplayName
            IsDev                = $true
        }
    }
    if ($RequireStore -and ($rawName -eq $DevIdentityName -or $rawPub -eq $DevPublisher)) {
        throw "stable release refuses development MSIX identity ($rawName / $rawPub)"
    }
    return @{
        IdentityName         = $rawName
        Publisher            = $rawPub
        PublisherDisplayName = $rawDisplay
        IsDev                = ($rawName -eq $DevIdentityName -or $rawPub -eq $DevPublisher)
    }
}

# Removes <packaging> auto-split nodes from a generated priconfig.xml so makepri.exe writes one
# single resources.pri suitable for a standalone .msix package (`REL-08`).
function ConvertTo-SinglePriConfig([string]$XmlText) {
    [xml]$doc = $XmlText
    $packaging = $doc.SelectNodes("//packaging")
    foreach ($node in @($packaging)) {
        [void]$node.ParentNode.RemoveChild($node)
    }
    return $doc.OuterXml
}

# The package version for release $Version at commit $CommitCount: <major>.<minor>.<CommitCount>.0.
function Get-MsixVersion([string]$Version, [long]$CommitCount) {
    if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$') {
        throw "not a release version: '$Version' (expected <major>.<minor>.<patch>[-pre])"
    }
    $major = [long]$Matches[1]
    $minor = [long]$Matches[2]
    if ($major -gt 65535 -or $minor -gt 65535) { throw "version ${Version}: MSIX takes numbers up to 65535" }
    if ($CommitCount -lt 0 -or $CommitCount -gt 65535) {
        throw "commit count $CommitCount does not fit the MSIX build number (0..65535)"
    }
    return "$major.$minor.$CommitCount.0"
}

# Throws unless $MsixVersion is four numbers of at most 65535, the fourth 0 (the Store's rule).
function Assert-MsixVersion([string]$MsixVersion) {
    if ($MsixVersion -notmatch '^(\d{1,5})\.(\d{1,5})\.(\d{1,5})\.(\d{1,5})$') {
        throw "not an MSIX version: '$MsixVersion' (expected four numbers, like 4.0.412.0)"
    }
    foreach ($part in $Matches[1..4]) {
        if ([long]$part -gt 65535) { throw "MSIX version $MsixVersion has a number over 65535" }
    }
    if ([long]$Matches[4] -ne 0) { throw "MSIX version ${MsixVersion}: the Store wants the fourth number to be 0" }
}

# Throws unless $Name is a package identity name: 3 to 50 letters, digits, '.' or '-'.
function Assert-IdentityName([string]$Name) {
    if ($Name -notmatch '^[A-Za-z0-9.\-]{3,50}$') {
        throw "not a package identity name: '$Name' (3 to 50 letters, digits, '.' or '-')"
    }
}

# $Text with &, <, >, " and ' written as XML entities.
function ConvertTo-XmlText([string]$Text) {
    return [System.Security.SecurityElement]::Escape($Text)
}

# $Template with each {{KEY}} replaced by its value in $Values, XML-escaped. Throws if a name is left.
function Expand-ManifestTemplate([string]$Template, [hashtable]$Values) {
    $text = $Template
    foreach ($key in $Values.Keys) {
        $text = $text.Replace("{{$key}}", (ConvertTo-XmlText ([string]$Values[$key])))
    }
    $left = [regex]::Matches($text, '\{\{[A-Z_]+\}\}') | ForEach-Object { $_.Value } | Select-Object -Unique
    if ($left) { throw "the manifest template names values not given: $($left -join ', ')" }
    return $text
}

# Throws unless $Text is a manifest as this package needs it: runFullTrust and no other capability,
# one Start menu application, with the host and helpers shipped as sibling files.
function Assert-RenderedManifest([string]$Text) {
    [xml]$doc = $Text
    $ns = New-Object System.Xml.XmlNamespaceManager($doc.NameTable)
    $ns.AddNamespace("m", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
    $ns.AddNamespace("uap", "http://schemas.microsoft.com/appx/manifest/uap/windows10")
    $ns.AddNamespace("rescap", "http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities")

    $caps = @($doc.SelectNodes("/m:Package/m:Capabilities/*", $ns) | ForEach-Object { $_.GetAttribute("Name") })
    if (($caps -join ",") -ne "runFullTrust") { throw "capabilities are '$($caps -join ",")', not runFullTrust alone" }
    # Elements and attributes only: the template's own comment names what it leaves out.
    $virtualization = $doc.SelectNodes("//*[contains(local-name(), 'Virtualization')] | //@*[contains(local-name(), 'Virtualization')]")
    if ($virtualization.Count -gt 0) {
        throw "the manifest turns AppData virtualization off: UPD-24 decided against it"
    }
    $apps = @($doc.SelectNodes("/m:Package/m:Applications/m:Application", $ns))
    if ($apps.Count -ne 1) { throw "$($apps.Count) applications, not 1 (Microsoft Store WACK #77 rejects >1 <Application>)" }
    $app = $apps[0]
    $id = $app.GetAttribute("Id")
    if ($id -ne "ConsensFlow4") { throw "unexpected application $id" }
    if ($app.GetAttribute("Executable") -ne "cf-desktop.exe") { throw "application $id runs $($app.GetAttribute("Executable"))" }
    if ($app.GetAttribute("EntryPoint") -ne "Windows.FullTrustApplication") { throw "application $id is not full trust" }
    $visual = $app.SelectSingleNode("uap:VisualElements", $ns)
    if (-not $visual) { throw "application $id has no uap:VisualElements" }
    foreach ($attr in @("DisplayName", "Description", "BackgroundColor", "Square150x150Logo", "Square44x44Logo")) {
        if (-not $visual.GetAttribute($attr)) { throw "application $id has no $attr" }
    }
    if ($visual.GetAttribute("AppListEntry") -eq "none") { throw "the window is hidden from the Start menu" }
}

function Find-SdkTool([string]$Name) {
    $onPath = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) { return $onPath.Source }
    $programFiles = ${env:ProgramFiles(x86)}
    $kits = if ($programFiles) { Join-Path $programFiles "Windows Kits\10\bin" } else { "(no Program Files (x86): not Windows)" }
    if ($programFiles -and (Test-Path -LiteralPath $kits)) {
        $found = Get-ChildItem -LiteralPath $kits -Directory |
            Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName "x64\$Name" } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
        if ($found) { return $found }
    }
    throw "$Name not found on PATH or under $kits (install the Windows 10/11 SDK)"
}

function Write-Manifest([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Copy-Assets([string]$IntoDir) {
    $assetsOut = Join-Path $IntoDir "Assets"
    New-Item -ItemType Directory -Force $assetsOut | Out-Null
    $maxTileBytes = 204800 # Microsoft Store WACK #45 hard limit per tile asset
    foreach ($name in $RequiredAssets) {
        $from = Join-Path $AssetsDir $name
        if (-not (Test-Path -LiteralPath $from -PathType Leaf)) {
            throw "tile image missing: $from (run scripts/build-msix-assets.sh)"
        }
        $len = (Get-Item -LiteralPath $from).Length
        if ($len -eq 0) {
            throw "tile image empty: $from (run scripts/build-msix-assets.sh)"
        }
        if ($len -ge $maxTileBytes) {
            throw "tile image $name is $len bytes (must be < $maxTileBytes for WACK #45; run scripts/build-msix-assets.sh)"
        }
        Copy-Item -LiteralPath $from -Destination (Join-Path $assetsOut $name) -Force
    }
}

# --------------------------------------------------------------------------------------------------
# -SelfTest
# --------------------------------------------------------------------------------------------------

function Invoke-SelfTest {
    $failures = New-Object System.Collections.Generic.List[string]
    function Check([string]$What, [scriptblock]$Test) {
        try {
            if (& $Test) { Write-Host "ok   $What" } else { $failures.Add($What); Write-Host "FAIL $What" }
        } catch {
            $failures.Add("$What ($($_.Exception.Message))"); Write-Host "FAIL $What : $($_.Exception.Message)"
        }
    }
    function Throws([scriptblock]$Block) {
        try { & $Block | Out-Null; return $false } catch { return $true }
    }

    Check "4.0.0-alpha.7 at commit 412 is 4.0.412.0" { (Get-MsixVersion "4.0.0-alpha.7" 412) -eq "4.0.412.0" }
    Check "a release without a pre-release part maps the same way" { (Get-MsixVersion "4.1.3" 9) -eq "4.1.9.0" }
    Check "build metadata is dropped" { (Get-MsixVersion "4.0.0+abc" 1) -eq "4.0.1.0" }
    Check "commit 0 and 65535 fit" { (Get-MsixVersion "4.0.0" 0) -eq "4.0.0.0" -and (Get-MsixVersion "4.0.0" 65535) -eq "4.0.65535.0" }
    Check "commit 65536 is refused" { Throws { Get-MsixVersion "4.0.0" 65536 } }
    Check "a negative commit count is refused" { Throws { Get-MsixVersion "4.0.0" -1 } }
    Check "a version that is not x.y.z is refused" { Throws { Get-MsixVersion "v4" 1 } }
    Check "a major over 65535 is refused" { Throws { Get-MsixVersion "70000.0.0" 1 } }
    Check "the fourth number is always 0" { (Get-MsixVersion "4.0.0-alpha.7" 412).EndsWith(".0") }
    Check "an explicit 4.0.412.0 is taken" { -not (Throws { Assert-MsixVersion "4.0.412.0" }) }
    Check "an explicit fourth number other than 0 is refused" { Throws { Assert-MsixVersion "4.0.412.1" } }
    Check "an explicit number over 65535 is refused" { Throws { Assert-MsixVersion "4.0.70000.0" } }
    Check "an explicit three-part version is refused" { Throws { Assert-MsixVersion "4.0.412" } }
    Check "the development identity name is valid" { -not (Throws { Assert-IdentityName $DevIdentityName }) }
    Check "an identity name with a space is refused" { Throws { Assert-IdentityName "Consens Flow" } }
    Check "XML special characters are escaped" {
        (ConvertTo-XmlText "A & B <c> `"d`" 'e'") -eq "A &amp; B &lt;c&gt; &quot;d&quot; &apos;e&apos;"
    }
    Check "a parameter wins over its environment variable, which wins over the default" {
        $saved = $env:CF4_MSIX_SELFTEST
        try {
            $env:CF4_MSIX_SELFTEST = "from-env"
            $a = Resolve-Setting "given" "CF4_MSIX_SELFTEST" "default"
            $b = Resolve-Setting "" "CF4_MSIX_SELFTEST" "default"
            Remove-Item Env:CF4_MSIX_SELFTEST
            $c = Resolve-Setting "" "CF4_MSIX_SELFTEST" "default"
            $a -eq "given" -and $b -eq "from-env" -and $c -eq "default"
        } finally {
            if ($null -ne $saved) { $env:CF4_MSIX_SELFTEST = $saved }
        }
    }
    Check "a value the template names but is not given is refused" {
        Throws { Expand-ManifestTemplate "<a>{{IDENTITY_NAME}}{{NOT_GIVEN}}</a>" @{ IDENTITY_NAME = "x" } }
    }

    $template = Get-Content -Raw -LiteralPath $TemplatePath
    $values = @{
        IDENTITY_NAME          = $DevIdentityName
        PUBLISHER              = 'CN=Tom & Jerry <Dev>, O="Cats"'
        MSIX_VERSION           = "4.0.412.0"
        DISPLAY_NAME           = "ConsensFlow 4"
        PUBLISHER_DISPLAY_NAME = "Tom & Jerry"
        DESCRIPTION            = "Agents <together> & more"
    }
    Check "the template renders with every name filled in" {
        $script:rendered = Expand-ManifestTemplate $template $values
        $script:rendered -notmatch '\{\{[A-Z_]+\}\}'
    }
    Check "the rendered manifest is XML as this package needs it" { -not (Throws { Assert-RenderedManifest $script:rendered }) }
    Check "escaped values read back as given" {
        [xml]$doc = $script:rendered
        $doc.Package.Identity.Publisher -eq $values.PUBLISHER -and
            $doc.Package.Properties.PublisherDisplayName -eq "Tom & Jerry" -and
            $doc.Package.Identity.Version -eq "4.0.412.0" -and
            $doc.Package.Identity.ProcessorArchitecture -eq "x64"
    }
    Check "the target is Windows 10 2004 and later, tested on 24H2" {
        [xml]$doc = $script:rendered
        $family = $doc.Package.Dependencies.TargetDeviceFamily
        $family.Name -eq "Windows.Desktop" -and $family.MinVersion -eq "10.0.19041.0" -and $family.MaxVersionTested -eq "10.0.26100.0"
    }
    Check "a manifest that turns virtualization off is refused" {
        Throws { Assert-RenderedManifest ($script:rendered.Replace('<rescap:Capability Name="runFullTrust" />', '<rescap:Capability Name="runFullTrust" /><rescap:Capability Name="unvirtualizedResources" />')) }
    }
    Check "a manifest with a desktop6 write-virtualization switch is refused" {
        Throws { Assert-RenderedManifest ($script:rendered.Replace('<Properties>', '<Properties><desktop6:FileSystemWriteVirtualization xmlns:desktop6="http://schemas.microsoft.com/appx/manifest/desktop/windows10/6">disabled</desktop6:FileSystemWriteVirtualization>')) }
    }
    Check "the rendered manifest still names, in its comment only, why virtualization stays on" {
        $script:rendered -match 'DO NOT ADD IT IN A LATER VERSION'
    }
    Check "a manifest with >1 Application entry is refused (WACK #77)" {
        $dup = $script:rendered.Replace('</Applications>', '<Application Id="Cf4Cli" Executable="cf4.exe" EntryPoint="Windows.FullTrustApplication"><uap:VisualElements DisplayName="cli" Description="cli" BackgroundColor="#09090b" Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" AppListEntry="none" /></Application></Applications>')
        Throws { Assert-RenderedManifest $dup }
    }
    Check "every scaled and targetsize tile image exists, is non-empty, and is under 204800 bytes (WACK #45)" {
        @($RequiredAssets | Where-Object {
            $p = Join-Path $AssetsDir $_
            if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return $true }
            $l = (Get-Item -LiteralPath $p).Length
            ($l -eq 0) -or ($l -ge 204800)
        }).Count -eq 0
    }
    Check "no legacy unqualified PNG duplicates sit beside scale-100 tiles" {
        @("StoreLogo.png", "Square44x44Logo.png", "Square150x150Logo.png", "Wide310x150Logo.png" | Where-Object { Test-Path -LiteralPath (Join-Path $AssetsDir $_) }).Count -eq 0
    }
    Check "standalone 300x300 Store listing logo exists and is not empty" {
        (Test-Path -LiteralPath $StoreListingLogo -PathType Leaf) -and (Get-Item -LiteralPath $StoreListingLogo).Length -gt 0
    }
    Check "partial MSIX identity (1 or 2 of 3 set) is refused" {
        $s1 = $env:MSIX_IDENTITY_NAME; $s2 = $env:MSIX_PUBLISHER; $s3 = $env:MSIX_PUBLISHER_DISPLAY_NAME
        try {
            Remove-Item Env:MSIX_IDENTITY_NAME, Env:MSIX_PUBLISHER, Env:MSIX_PUBLISHER_DISPLAY_NAME -ErrorAction SilentlyContinue
            $one = Throws { Resolve-PackageIdentity "Store.App" "" "" $false }
            $two = Throws { Resolve-PackageIdentity "Store.App" "CN=ABC" "" $false }
            $all = (Resolve-PackageIdentity "Store.App" "CN=ABC" "Acme" $true).IdentityName -eq "Store.App"
            $one -and $two -and $all
        } finally {
            if ($null -ne $s1) { $env:MSIX_IDENTITY_NAME = $s1 }
            if ($null -ne $s2) { $env:MSIX_PUBLISHER = $s2 }
            if ($null -ne $s3) { $env:MSIX_PUBLISHER_DISPLAY_NAME = $s3 }
        }
    }
    Check "RequireStoreIdentity refuses unset and dev MSIX identity" {
        $s1 = $env:MSIX_IDENTITY_NAME; $s2 = $env:MSIX_PUBLISHER; $s3 = $env:MSIX_PUBLISHER_DISPLAY_NAME
        try {
            Remove-Item Env:MSIX_IDENTITY_NAME, Env:MSIX_PUBLISHER, Env:MSIX_PUBLISHER_DISPLAY_NAME -ErrorAction SilentlyContinue
            $devOk = (Resolve-PackageIdentity "" "" "" $false).IsDev
            $emptyDenied = Throws { Resolve-PackageIdentity "" "" "" $true }
            $devDenied = Throws { Resolve-PackageIdentity $DevIdentityName $DevPublisher $DevPublisherDisplayName $true }
            $devOk -and $emptyDenied -and $devDenied
        } finally {
            if ($null -ne $s1) { $env:MSIX_IDENTITY_NAME = $s1 }
            if ($null -ne $s2) { $env:MSIX_PUBLISHER = $s2 }
            if ($null -ne $s3) { $env:MSIX_PUBLISHER_DISPLAY_NAME = $s3 }
        }
    }
    Check "ConvertTo-SinglePriConfig strips split-package nodes" {
        $sample = '<resources targetOsVersion="10.0.0"><index root="\"><default><qualifier name="Language" value="en-US"/></default></index><packaging><autoResourcePackage qualifier="Scale"/></packaging></resources>'
        $out = ConvertTo-SinglePriConfig $sample
        ($out -notmatch 'packaging') -and ($out -match 'en-US')
    }
    Check "Assert-AuthenticodeCheck requires both Valid status and an RFC 3161 timestamp" {
        $ok = -not (Throws { Assert-AuthenticodeCheck "cf-host.exe" "Valid" "" $true })
        $badStatus = Throws { Assert-AuthenticodeCheck "cf-host.exe" "NotSigned" "unsigned" $true }
        $missingTs = Throws { Assert-AuthenticodeCheck "cf-host.exe" "Valid" "" $false }
        $ok -and $badStatus -and $missingTs
    }

    if ($failures.Count -gt 0) {
        throw "self-test: $($failures.Count) failed: $($failures -join '; ')"
    }
    Write-Host "self-test: all passed"
}

if ($SelfTest) {
    Invoke-SelfTest
    exit 0
}

# --------------------------------------------------------------------------------------------------
# The package
# --------------------------------------------------------------------------------------------------

Set-Location $Root

$resolvedId = Resolve-PackageIdentity $IdentityName $Publisher $PublisherDisplayName ([bool]$RequireStoreIdentity)
$IdentityName = $resolvedId.IdentityName
$Publisher = $resolvedId.Publisher
$PublisherDisplayName = $resolvedId.PublisherDisplayName
Assert-IdentityName $IdentityName
if ($Publisher -notmatch '^CN=') { throw "-Publisher must be a distinguished name starting with CN= (got '$Publisher')" }

$DefaultStage = Join-Path $Root "target/windows-native-stage/ConsensFlow4"
$AppDir = $null
if (-not $DryRunManifestOnly) {
    if ($StageDir) {
        $AppDir = if ([IO.Path]::IsPathRooted($StageDir)) { $StageDir } else { Join-Path $Root $StageDir }
    } else {
        if (-not $SkipBuild) {
            Write-Host "-- building and staging the release (package-windows-native.ps1 -Mode BuildOnly)"
            & (Join-Path $PSScriptRoot "package-windows-native.ps1") -Mode BuildOnly
            if ($LASTEXITCODE) { throw "package-windows-native.ps1 -Mode BuildOnly failed ($LASTEXITCODE)" }
        }
        $AppDir = $DefaultStage
    }
    $AppDir = [IO.Path]::GetFullPath($AppDir).TrimEnd([char[]]@('\', '/'))
    if (-not (Test-Path -LiteralPath $AppDir -PathType Container)) {
        throw "staged folder not found: $AppDir (run package-windows-native.ps1 -Mode BuildOnly, or pass -StageDir)"
    }
    $missing = @($RequiredPayload | Where-Object { -not (Test-Path -LiteralPath (Join-Path $AppDir $_) -PathType Leaf) })
    if ($missing.Count -gt 0) {
        throw "the staged folder $AppDir lacks $($missing -join ', ')$(if ($SkipBuild) { ' (-SkipBuild packages the stage as it is)' })"
    }
    if ($RequireSignedBinaries) {
        foreach ($bin in $SignedPayloadBinaries) {
            $binPath = Join-Path $AppDir $bin
            $sig = Get-AuthenticodeSignature -LiteralPath $binPath
            Assert-AuthenticodeCheck $bin ([string]$sig.Status) ([string]$sig.StatusMessage) ($null -ne $sig.TimeStamperCertificate)
            Write-Host "verified signed inner binary ${bin}: $($sig.SignerCertificate.Subject) (timestamped by $($sig.TimeStamperCertificate.Subject))"
        }
    }
}

# The release this is: -Version, else the stage's RELEASE-INFO.json, else Cargo.toml; the commit count
# from RELEASE-INFO.json (the commit the stage was built from), else git.
$ReleaseInfo = $null
if ($AppDir -and (Test-Path -LiteralPath (Join-Path $AppDir "RELEASE-INFO.json"))) {
    $ReleaseInfo = Get-Content -Raw -LiteralPath (Join-Path $AppDir "RELEASE-INFO.json") | ConvertFrom-Json
}
if (-not $Version) {
    if ($ReleaseInfo -and $ReleaseInfo.version) {
        $Version = [string]$ReleaseInfo.version
    } else {
        $CargoToml = Get-Content -Raw (Join-Path $Root "Cargo.toml")
        if ($CargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw "Could not determine workspace version from Cargo.toml" }
        $Version = $Matches[1]
    }
}
if (-not $MsixVersion) {
    if ($ReleaseInfo -and $null -ne $ReleaseInfo.commitCount) {
        $CommitCount = [long]$ReleaseInfo.commitCount
    } else {
        $counted = (git rev-list --count HEAD)
        if (-not $? -or -not $counted) { throw "could not count commits (git rev-list --count HEAD); pass -MsixVersion" }
        $CommitCount = [long]$counted.Trim()
    }
    $MsixVersion = Get-MsixVersion $Version $CommitCount
}
Assert-MsixVersion $MsixVersion

$Manifest = Expand-ManifestTemplate (Get-Content -Raw -LiteralPath $TemplatePath) @{
    IDENTITY_NAME          = $IdentityName
    PUBLISHER              = $Publisher
    MSIX_VERSION           = $MsixVersion
    DISPLAY_NAME           = $DisplayName
    PUBLISHER_DISPLAY_NAME = $PublisherDisplayName
    DESCRIPTION            = $Description
}
Assert-RenderedManifest $Manifest

if ($DryRunManifestOnly) {
    $dry = if ([IO.Path]::IsPathRooted($DryRunManifestOnly)) { $DryRunManifestOnly } else { Join-Path $Root $DryRunManifestOnly }
    New-Item -ItemType Directory -Force $dry | Out-Null
    Write-Manifest (Join-Path $dry "AppxManifest.xml") $Manifest
    Copy-Assets $dry
    Write-Host "Manifest only: $(Join-Path $dry 'AppxManifest.xml') ($IdentityName $MsixVersion, release $Version)"
    exit 0
}

if ($Publisher -eq $DevPublisher) {
    Write-Host "Note: the development identity ($IdentityName, $Publisher); set MSIX_IDENTITY_NAME, MSIX_PUBLISHER and MSIX_PUBLISHER_DISPLAY_NAME for the Store."
}

$OutPkg = if ([IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $Root $OutDir }
New-Item -ItemType Directory -Force $OutPkg | Out-Null
$MsixPath = Join-Path $OutPkg "ConsensFlow4-$Version-x64.msix"

# The package's layout: the staged folder as it is, the scaled tile images, manifest, and resources.pri.
foreach ($reserved in @("AppxManifest.xml", "AppxBlockMap.xml", "AppxSignature.p7x", "[Content_Types].xml", "Assets", "resources.pri")) {
    if (Test-Path -LiteralPath (Join-Path $AppDir $reserved)) { throw "the staged folder already holds ${reserved}: $AppDir" }
}
$Layout = Join-Path $Root "target/windows-msix-stage/ConsensFlow4"
if (Test-Path -LiteralPath $Layout) { Remove-Item -Recurse -Force -LiteralPath $Layout }
New-Item -ItemType Directory -Force $Layout | Out-Null
Get-ChildItem -LiteralPath $AppDir -Force | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $Layout -Recurse -Force
}
Copy-Assets $Layout
Write-Manifest (Join-Path $Layout "AppxManifest.xml") $Manifest

$MakePri = Find-SdkTool "makepri.exe"
$PriWork = Join-Path $Root "target/windows-msix-stage/pri-config"
if (Test-Path -LiteralPath $PriWork) { Remove-Item -Recurse -Force -LiteralPath $PriWork }
New-Item -ItemType Directory -Force $PriWork | Out-Null
$PriConfig = Join-Path $PriWork "priconfig.xml"
$PriOut = Join-Path $Layout "resources.pri"
Write-Host "-- indexing scaled MSIX assets into resources.pri with $MakePri"
& $MakePri createconfig /cf $PriConfig /dq en-US /pv 10.0.0 /o
if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed ($LASTEXITCODE)" }
$singlePriXml = ConvertTo-SinglePriConfig (Get-Content -Raw -LiteralPath $PriConfig)
Write-Manifest $PriConfig $singlePriXml
& $MakePri new /pr $Layout /cf $PriConfig /in $IdentityName /mn (Join-Path $Layout "AppxManifest.xml") /of $PriOut /o
if ($LASTEXITCODE -ne 0) { throw "makepri new failed ($LASTEXITCODE)" }
if (-not (Test-Path -LiteralPath $PriOut -PathType Leaf) -or (Get-Item -LiteralPath $PriOut).Length -eq 0) {
    throw "makepri did not produce resources.pri at $PriOut"
}
$splitPris = @(Get-ChildItem -LiteralPath $Layout -Filter "resources.*.pri" -File)
if ($splitPris.Count -gt 0) {
    throw "unexpected split PRI files generated: $($splitPris.Name -join ', ')"
}

$MakeAppx = Find-SdkTool "makeappx.exe"
Write-Host "-- packing $MsixPath ($IdentityName $MsixVersion, release $Version) with $MakeAppx"
if (Test-Path -LiteralPath $MsixPath) { Remove-Item -Force -LiteralPath $MsixPath }
& $MakeAppx pack /o /v /d $Layout /p $MsixPath
if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed ($LASTEXITCODE)" }

if ($SignSelfSigned -or $CertThumbprint) {
    $SignTool = Find-SdkTool "signtool.exe"
    $thumb = $CertThumbprint
    if (-not $thumb) {
        $cert = Get-ChildItem Cert:\CurrentUser\My |
            Where-Object { $_.Subject -eq $Publisher -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date).AddDays(1) } |
            Sort-Object NotAfter -Descending | Select-Object -First 1
        if (-not $cert) {
            Write-Host "-- making a self-signed code-signing certificate for $Publisher in Cert:\CurrentUser\My"
            $cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature `
                -FriendlyName "ConsensFlow 4 MSIX test signing" -CertStoreLocation "Cert:\CurrentUser\My" `
                -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
        }
        $thumb = $cert.Thumbprint
        $cer = Join-Path $OutPkg "ConsensFlow4-$Version-x64.cer"
        Export-Certificate -Cert $cert -FilePath $cer | Out-Null
        Write-Host "Test certificate: $cer (trust it in Cert:\LocalMachine\TrustedPeople before Add-AppxPackage)"
    }
    Write-Host "-- signing with certificate $thumb (for a test machine only; Partner Center takes the unsigned package)"
    & $SignTool sign /fd SHA256 /sha1 $thumb $MsixPath
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed ($LASTEXITCODE): the certificate's subject must be -Publisher exactly" }
}

$sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $MsixPath).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText("$MsixPath.sha256", "$sha  $(Split-Path -Leaf $MsixPath)`n", [System.Text.Encoding]::ASCII)
$sigSummary = if ($SignSelfSigned -or $CertThumbprint) {
    "signed for testing"
} elseif ($RequireSignedBinaries) {
    "outer unsigned, inner binaries signed"
} else {
    "unsigned"
}
Write-Host "Built: $MsixPath (sha256=$sha, $IdentityName $MsixVersion, $sigSummary)"
