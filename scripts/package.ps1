#requires -Version 5.1
<#
.SYNOPSIS
Builds the two peekrs release packages: a portable ZIP and a Windows installer.

.DESCRIPTION
Outputs into dist\ by default:
  peekrs-<Version>-win64-portable.zip        portable package (unzip and run peekrs.exe)
  peekrs-<Version>-win64-setup.exe  Inno Setup installer

The installer's default directory is the first usable non-system fixed drive
(D:\Program Files\peekrs on a machine with D:), never C: unless C: is the only
fixed drive. The portable ZIP has the same layout as the installer's {app}
directory.

.PARAMETER DownloadPdfium
If pdfium.dll is not next to the built peekrs.exe, download the pinned
bblanchon/pdfium-binaries build (chromium/8206) into the temp directory.
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$OutputDir,
    [string]$TargetDir,
    [string]$PdfiumDll,
    [switch]$DownloadPdfium,
    [switch]$SkipBuild,
    [string]$InnoSetupDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RepoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))

function Write-Step([string]$Message) {
    Write-Host "==> $Message"
}

function Remove-DirectorySafely([string]$Path, [string]$Parent) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $full = [System.IO.Path]::GetFullPath($Path).TrimEnd('\')
    $fullParent = [System.IO.Path]::GetFullPath($Parent).TrimEnd('\') + '\'
    if (-not $full.StartsWith($fullParent, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "拒绝删除不在预期目录内的路径：$full"
    }
    if ([System.IO.Path]::GetPathRoot($full).TrimEnd('\') -eq $full) {
        throw "拒绝删除磁盘根目录：$full"
    }
    Remove-Item -LiteralPath $full -Recurse -Force
}

if (-not $Version) {
    $cargo = Get-Content -LiteralPath (Join-Path $RepoRoot 'Cargo.toml') -Raw
    if ($cargo -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw '无法从 Cargo.toml 的 [workspace.package] 读取版本号，请用 -Version 指定。'
    }
}

if (-not $OutputDir) { $OutputDir = Join-Path $RepoRoot 'dist' }
$OutputDir = [System.IO.Path]::GetFullPath($OutputDir)
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null

if (-not $TargetDir) {
    if ($env:CARGO_TARGET_DIR) { $TargetDir = $env:CARGO_TARGET_DIR }
    else { $TargetDir = Join-Path $RepoRoot 'target' }
}
$TargetDir = [System.IO.Path]::GetFullPath($TargetDir)
$ReleaseDir = Join-Path $TargetDir 'release'

if (-not $SkipBuild) {
    Write-Step "构建 release 产物（cargo build --release --workspace）"
    Push-Location $RepoRoot
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（exit $LASTEXITCODE）" }
    } finally {
        Pop-Location
    }
}

$exe = Join-Path $ReleaseDir 'peekrs.exe'
$torrent = Join-Path $ReleaseDir 'peekrs_plugin_torrent.dll'
$web = Join-Path $ReleaseDir 'peekrs_plugin_web.dll'
foreach ($required in @($exe, $torrent, $web)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "找不到构建产物：$required（先执行 cargo build --release --workspace，或不要加 -SkipBuild）"
    }
}

function Resolve-PdfiumDll {
    param([string]$Requested, [string]$ReleaseDir, [string]$RepoRoot, [switch]$Download, [string]$CacheDir)
    if ($Requested) {
        if (-not (Test-Path -LiteralPath $Requested -PathType Leaf)) { throw "找不到指定的 pdfium.dll：$Requested" }
        return (Get-Item -LiteralPath $Requested).FullName
    }
    foreach ($candidate in @((Join-Path $ReleaseDir 'pdfium.dll'), (Join-Path $RepoRoot 'pdfium.dll'))) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    if (-not $Download) {
        throw '找不到 pdfium.dll。请用 -PdfiumDll 指定路径，或加 -DownloadPdfium 下载固定版本（chromium/8206）。'
    }
    $url = 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz'
    $tmp = Join-Path $CacheDir 'pdfium-download'
    Remove-DirectorySafely $tmp $CacheDir
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    $tgz = Join-Path $tmp 'pdfium-win-x64.tgz'
    Write-Step "下载 pdfium（chromium/8206）"
    $null = Invoke-WebRequest -Uri $url -OutFile $tgz -UseBasicParsing
    $tar = Get-Command 'tar.exe' -ErrorAction SilentlyContinue
    if (-not $tar) { throw '需要 tar.exe 解压 pdfium 包（Windows 10 1803 及以上自带）' }
    & $tar.Source -xzf $tgz -C $tmp | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "pdfium 包解压失败（exit $LASTEXITCODE）" }
    $found = Get-ChildItem -LiteralPath $tmp -Recurse -Filter 'pdfium.dll' -File | Select-Object -First 1
    if (-not $found) { throw '下载的 pdfium 包里没有 pdfium.dll' }
    return $found.FullName
}

$pdfium = Resolve-PdfiumDll -Requested $PdfiumDll -ReleaseDir $ReleaseDir -RepoRoot $RepoRoot -Download:$DownloadPdfium -CacheDir ([System.IO.Path]::GetTempPath())

$stage = Join-Path $OutputDir 'stage'
Remove-DirectorySafely $stage $OutputDir
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'plugins') | Out-Null

Write-Step "整理发布文件（版本 $Version）"
Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'peekrs.exe') -Force
Copy-Item -LiteralPath $pdfium -Destination (Join-Path $stage 'pdfium.dll') -Force
Copy-Item -LiteralPath $torrent -Destination (Join-Path $stage 'plugins\peekrs_plugin_torrent.dll') -Force
Copy-Item -LiteralPath $web -Destination (Join-Path $stage 'plugins\peekrs_plugin_web.dll') -Force
Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination (Join-Path $stage 'LICENSE') -Force
Copy-Item -LiteralPath (Join-Path $RepoRoot 'licenses\pdfium-LICENSE.txt') -Destination (Join-Path $stage 'pdfium-LICENSE.txt') -Force
Copy-Item -LiteralPath (Join-Path $RepoRoot 'README.md') -Destination (Join-Path $stage 'README.md') -Force

# 可选插件包：随便携包 / 安装器放进 plugin-packages\，用户选中 .peekrs 按空格即可安装。
$packagesDir = Join-Path $stage 'plugin-packages'
New-Item -ItemType Directory -Force -Path $packagesDir | Out-Null
foreach ($pluginName in @('peekrs-plugin-fonts', 'peekrs-plugin-ebook', 'peekrs-plugin-torrent', 'peekrs-plugin-web')) {
    Write-Step "打包插件：$pluginName"
    $packed = & (Join-Path $RepoRoot 'scripts\pack-plugin.ps1') -Name $pluginName -TargetDir $TargetDir
    if (-not $packed -or -not (Test-Path -LiteralPath $packed -PathType Leaf)) {
        throw "插件打包失败：$pluginName"
    }
    Copy-Item -LiteralPath $packed -Destination (Join-Path $packagesDir ([System.IO.Path]::GetFileName($packed))) -Force
}

$zipPath = Join-Path $OutputDir "peekrs-$Version-win64-portable.zip"
if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
Write-Step "打包便携版：$([System.IO.Path]::GetFileName($zipPath))"
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $stage,
    $zipPath,
    [System.IO.Compression.CompressionLevel]::Optimal,
    $false
)

function Find-Iscc {
    param([string]$Hint)
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($Hint) { $candidates.Add((Join-Path $Hint 'ISCC.exe')) }
    if ($env:INNO_SETUP_DIR) { $candidates.Add((Join-Path $env:INNO_SETUP_DIR 'ISCC.exe')) }
    $cmd = Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $programFiles = [Environment]::GetFolderPath('ProgramFiles')
    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    foreach ($base in @($programFiles, $programFilesX86)) {
        if ($base) {
            $candidates.Add((Join-Path $base 'Inno Setup 6\ISCC.exe'))
            $candidates.Add((Join-Path $base 'Inno Setup 7\ISCC.exe'))
        }
    }
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) { return $candidate }
    }
    throw '找不到 Inno Setup 6 的 ISCC.exe。请安装 Inno Setup 6（https://jrsoftware.org/isdl.php），或用 -InnoSetupDir / 环境变量 INNO_SETUP_DIR 指定安装目录。'
}

$iscc = Find-Iscc -Hint $InnoSetupDir
$setupPath = Join-Path $OutputDir "peekrs-$Version-win64-setup.exe"
if (Test-Path -LiteralPath $setupPath) { Remove-Item -LiteralPath $setupPath -Force }
Write-Step "编译安装包：$([System.IO.Path]::GetFileName($setupPath))"
$iss = Join-Path $RepoRoot 'installer\peekrs.iss'
& $iscc "/DAppVersion=$Version" "/DRepoRoot=$RepoRoot" "/DSourceDir=$stage" "/DOutputDir=$OutputDir" "/DOutputBaseFilename=peekrs-$Version-win64-setup" $iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup 编译失败（exit $LASTEXITCODE）" }

Remove-DirectorySafely $stage $OutputDir

foreach ($artifact in @($zipPath, $setupPath)) {
    if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) { throw "打包完成后缺少产物：$artifact" }
}

Write-Step '完成'
foreach ($artifact in @($zipPath, $setupPath)) {
    $item = Get-Item -LiteralPath $artifact
    $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("{0}  {1} bytes  sha256={2}" -f $item.FullName, $item.Length, $hash)
}