# Makes the MSIX package for the Microsoft Store (ADR-0020).
#
# Run it on Windows after the release build, from the root of the repository:
#
#   cargo build --release -p tabellica-mcp
#   ui/node_modules/.bin/tauri build --config src-tauri/tauri.bundle.json
#   pwsh scripts/make-msix.ps1 -OutDir out/msix
#
# The package is not signed. The Store signs it. To install it on a test machine, sign a copy with a
# test certificate (see the -TestCertificate parameter); never publish that copy.

param(
    # The directory for the .msix file.
    [string]$OutDir = "out/msix",
    # Optional: a .pfx test certificate. The script signs the package with it, for a local test only.
    # The subject of the certificate must be the same as the publisher in identity.json.
    [string]$TestCertificate = "",
    [string]$TestCertificatePassword = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$root = Resolve-Path (Join-Path $PSScriptRoot "..")
$msixDir = Join-Path $root "src-tauri/msix"
$release = Join-Path $root "target/release"

# --- Values -----------------------------------------------------------------------------------------

$identity = Get-Content (Join-Path $msixDir "identity.json") -Raw | ConvertFrom-Json
if (-not $identity.name -or -not $identity.publisher -or -not $identity.publisherDisplayName) {
    Write-Host "::warning::src-tauri/msix/identity.json has no product identity yet. No MSIX package was made."
    exit 0
}

$conf = Get-Content (Join-Path $root "src-tauri/tauri.conf.json") -Raw | ConvertFrom-Json
if ($conf.version -notmatch '^\d+\.\d+\.\d+$') {
    throw "The version in tauri.conf.json must be MAJOR.MINOR.PATCH, not '$($conf.version)'."
}
# The Store requires 0 as the fourth part.
$version = "$($conf.version).0"

function Escape-Xml([string]$s) { [System.Security.SecurityElement]::Escape($s) }

# --- Layout -----------------------------------------------------------------------------------------

$layout = Join-Path $root "target/msix-layout"
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $layout "Assets") | Out-Null

foreach ($exe in @("tabellica.exe", "tabellica-mcp.exe")) {
    $src = Join-Path $release $exe
    if (-not (Test-Path $src)) { throw "$src is missing. Build the release first." }
    Copy-Item $src $layout
}

$notices = Join-Path $root "src-tauri/THIRD-PARTY-NOTICES.txt"
if (-not (Test-Path $notices)) { throw "$notices is missing. Run scripts/third-party-notices.mjs first." }
Copy-Item $notices $layout
Copy-Item (Join-Path $root "LICENSE") (Join-Path $layout "LICENSE.txt")

foreach ($logo in @("StoreLogo.png", "Square44x44Logo.png", "Square150x150Logo.png")) {
    Copy-Item (Join-Path $root "src-tauri/icons/$logo") (Join-Path $layout "Assets")
}

$manifest = Get-Content (Join-Path $msixDir "AppxManifest.xml") -Raw
$manifest = $manifest.
    Replace("{{IDENTITY_NAME}}", (Escape-Xml $identity.name)).
    Replace("{{PUBLISHER}}", (Escape-Xml $identity.publisher)).
    Replace("{{PUBLISHER_DISPLAY_NAME}}", (Escape-Xml $identity.publisherDisplayName)).
    Replace("{{VERSION}}", $version)
if ($manifest -match '\{\{[A-Z_]+\}\}') { throw "The manifest has a value that is not filled: $($Matches[0])" }
Set-Content -Path (Join-Path $layout "AppxManifest.xml") -Value $manifest -Encoding utf8NoBOM

# --- Pack -------------------------------------------------------------------------------------------

function Find-SdkTool([string]$name) {
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits/10/bin"
    $tool = Get-ChildItem -Path $kits -Filter $name -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
    if (-not $tool) { throw "$name was not found. Install the Windows SDK." }
    $tool.FullName
}

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$package = Join-Path (Resolve-Path $OutDir) "Tabellica_$($conf.version)_x64.msix"

& (Find-SdkTool "makeappx.exe") pack /d $layout /p $package /o
if ($LASTEXITCODE -ne 0) { throw "makeappx failed ($LASTEXITCODE)." }

if ($TestCertificate) {
    $signArgs = @("sign", "/fd", "SHA256", "/f", $TestCertificate)
    if ($TestCertificatePassword) { $signArgs += @("/p", $TestCertificatePassword) }
    & (Find-SdkTool "signtool.exe") @signArgs $package
    if ($LASTEXITCODE -ne 0) { throw "signtool failed ($LASTEXITCODE)." }
    Write-Host "Signed with the test certificate. Do not publish this file."
}

Write-Host "Made $package"
