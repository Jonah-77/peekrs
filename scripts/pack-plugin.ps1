param(
    [string]$Name,
    [string]$Path,
    [string]$Configuration = "release",
    [string]$TargetDir = $env:CARGO_TARGET_DIR
)

# Packs one plugin into a flat .peekrs archive:
#   <plugin>/package/manifest.txt  -> manifest.txt
#   <cargo target>/<config>/<lib>.dll -> entry name from the manifest
#
# Examples:
#   pwsh .\scripts\pack-plugin.ps1 -Name peekrs-plugin-fonts
#   pwsh .\scripts\pack-plugin.ps1 -Path .\templates\plugin-template

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if ($Path) {
    $plugin = (Resolve-Path -LiteralPath $Path).Path
} elseif ($Name) {
    $plugin = Join-Path $root "plugins\$Name"
} else {
    throw "Pass -Name <directory under plugins/> or -Path <plugin directory>"
}
if (-not (Test-Path -LiteralPath $plugin)) {
    throw "Plugin directory not found: $plugin"
}
$manifestPath = Join-Path $plugin "package\manifest.txt"
if (-not (Test-Path -LiteralPath $manifestPath)) {
    throw "Missing package manifest: $manifestPath"
}
$manifest = @{}
foreach ($line in Get-Content -LiteralPath $manifestPath -Encoding UTF8) {
    $trim = $line.Trim()
    if (-not $trim -or $trim.StartsWith("#")) { continue }
    $at = $trim.IndexOf("=")
    if ($at -lt 1) { continue }
    $manifest[$trim.Substring(0, $at).Trim().ToLowerInvariant()] = $trim.Substring($at + 1).Trim()
}
foreach ($key in @("id", "version", "entry")) {
    if (-not $manifest.ContainsKey($key) -or -not $manifest[$key]) {
        throw "Manifest is missing '$key': $manifestPath"
    }
}

$cargo = if ($env:CARGO_HOME) { Join-Path $env:CARGO_HOME "bin\cargo.exe" } else { "cargo" }
Push-Location $root
try {
    & $cargo build --release --manifest-path (Join-Path $plugin "Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $Name" }
} finally {
    Pop-Location
}

if (-not $TargetDir) { $TargetDir = Join-Path $root "target" }
$built = Join-Path $TargetDir "$Configuration\$($manifest['entry'])"
if (-not (Test-Path -LiteralPath $built)) {
    throw "Built library not found: $built (check manifest entry)"
}

$stage = Join-Path ([System.IO.Path]::GetTempPath()) ("peekrs-pack-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $stage "manifest.txt")
    Copy-Item -LiteralPath $built -Destination (Join-Path $stage $manifest["entry"])
    $outDir = Join-Path $root "dist\plugins"
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    $outFile = Join-Path $outDir "$($manifest['id'])-$($manifest['version']).peekrs"
    if (Test-Path -LiteralPath $outFile) { Remove-Item -LiteralPath $outFile -Force }
    $zip = "$outFile.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
    Move-Item -LiteralPath $zip -Destination $outFile
    Write-Output $outFile
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}