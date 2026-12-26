param(
    [string]$OutFile
)

# Builds the official plugin catalog (plugins.json) from every manifest under
# plugins/*/package/manifest.txt. The catalog is published with each plugin
# release so the settings page can list whatever the repository currently ships
# without hard-coding a fixed plugin count in the main program.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$manifests = @(Get-ChildItem -Path (Join-Path $root "plugins\*\package\manifest.txt") -File | Sort-Object FullName)
if ($manifests.Count -eq 0) {
    throw "No plugin manifests found under plugins"
}

$entries = @()
foreach ($manifestPath in $manifests) {
    $manifest = @{}
    foreach ($line in Get-Content -LiteralPath $manifestPath.FullName -Encoding UTF8) {
        $trim = $line.Trim()
        if (-not $trim -or $trim.StartsWith("#")) { continue }
        $at = $trim.IndexOf("=")
        if ($at -lt 1) { continue }
        $manifest[$trim.Substring(0, $at).Trim().ToLowerInvariant()] = $trim.Substring($at + 1).Trim()
    }
    foreach ($key in @("id", "version", "entry", "extensions")) {
        if (-not $manifest.ContainsKey($key) -or -not $manifest[$key]) {
            throw "Manifest is missing '$key': $($manifestPath.FullName)"
        }
    }
    $id = $manifest["id"]
    if ($id -notmatch '^[a-z0-9_-]{1,40}$') {
        throw "Invalid plugin id '$id': $($manifestPath.FullName)"
    }
    $extensions = @($manifest["extensions"] -split '[,;\s]+' | Where-Object { $_ } | ForEach-Object {
        $ext = $_.Trim().ToLowerInvariant()
        if ($ext.StartsWith(".")) { $ext } else { ".$ext" }
    })
    if ($extensions.Count -eq 0) {
        throw "Manifest has no extensions: $($manifestPath.FullName)"
    }
    $name = if ($manifest.ContainsKey("name") -and $manifest["name"]) { $manifest["name"] } else { $id }
    $description = if ($manifest.ContainsKey("description")) { $manifest["description"] } else { "" }
    $bundled = $manifest.ContainsKey("bundled") -and $manifest["bundled"] -match '^(true|1|yes)$'
    $order = 1000
    if ($manifest.ContainsKey("catalog_order")) {
        [int]$parsed = 0
        if ([int]::TryParse($manifest["catalog_order"], [ref]$parsed)) { $order = $parsed }
    }
    $entries += [pscustomobject]@{
        sort = $order
        id = $id
        name = $name
        bundled = [bool]$bundled
        formats = ($extensions -join " ")
        description = $description
    }
}

$entries = @($entries | Sort-Object sort, id)
$plugins = @($entries | ForEach-Object {
    [ordered]@{
        id = $_.id
        name = $_.name
        bundled = $_.bundled
        formats = $_.formats
        description = $_.description
    }
})
$catalog = [ordered]@{
    schema = 1
    plugins = $plugins
}
$json = $catalog | ConvertTo-Json -Depth 5
$outPath = if ($OutFile) { $OutFile } else { Join-Path $root "dist\plugins\plugins.json" }
$outDir = Split-Path -Parent $outPath
if ($outDir) { New-Item -ItemType Directory -Force -Path $outDir | Out-Null }
[System.IO.File]::WriteAllText($outPath, $json + "`n", [System.Text.UTF8Encoding]::new($false))
Write-Output $outPath