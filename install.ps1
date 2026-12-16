# yfyt installer for Windows (PowerShell 5.1+ / PowerShell 7+)
# Usage:
#   irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1))) -Version v0.8.1
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/ferdymf/yfyt/main/install.ps1))) -Uninstall

[CmdletBinding()]
param(
    [string]$Version = $env:YFYT_VERSION,
    [string]$Dir = $env:YFYT_INSTALL_DIR,
    [switch]$Uninstall,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Repo = 'ferdymf/yfyt'
$BinName = 'yfyt.exe'
if ([string]::IsNullOrWhiteSpace($Dir)) {
    $baseLocal = if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $env:LOCALAPPDATA
    } else {
        Join-Path $HOME 'AppData\Local'
    }
    $Dir = Join-Path $baseLocal 'Programs\yfyt'
}

function Write-Info([string]$Msg) { Write-Host "  >  $Msg" -ForegroundColor DarkGray }
function Write-Ok([string]$Msg)   { Write-Host "  +  $Msg" -ForegroundColor Green }
function Write-Warn([string]$Msg) { Write-Host "  !  $Msg" -ForegroundColor Yellow }
function Fail([string]$Msg) {
    Write-Host "  x  $Msg" -ForegroundColor Red
    throw $Msg
}

function Show-Usage {
    Write-Host ""
    Write-Host "  yfyt installer - Windows (x86_64)" -ForegroundColor White
    Write-Host ""
    Write-Host "  Usage:"
    Write-Host "    install.ps1 [-Version <tag>] [-Dir <path>] [-Uninstall] [-Help]"
    Write-Host ""
    Write-Host "  Options:"
    Write-Host "    -Version <tag>   Install a specific release tag (e.g. v0.8.1)"
    Write-Host "    -Dir <path>      Install directory (default: %LOCALAPPDATA%\Programs\yfyt)"
    Write-Host "    -Uninstall       Remove installed yfyt.exe from install directory"
    Write-Host "    -Help            Show this help"
    Write-Host ""
    Write-Host "  Environment:"
    Write-Host "    YFYT_VERSION       Same as -Version"
    Write-Host "    YFYT_INSTALL_DIR   Same as -Dir"
    Write-Host ""
}

function Enable-Tls12 {
    try {
        [Net.ServicePointManager]::SecurityProtocol = `
            [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    } catch {
        # PowerShell 7+ on .NET Core manages TLS automatically
    }
}

function Test-CommandExists([string]$Name) {
    return $null -ne (Get-Command $Name -ErrorAction SilentlyContinue)
}

function Resolve-LatestTag {
    $latestUrl = "https://github.com/$Repo/releases/latest"
    $tag = ''

    # Follow redirect without consuming unauthenticated GitHub REST API rate limits
    try {
        $req = [System.Net.HttpWebRequest]::Create($latestUrl)
        $req.AllowAutoRedirect = $true
        $req.UserAgent = 'yfyt-installer'
        $req.Timeout = 15000
        $resp = $req.GetResponse()
        try {
            $effUrl = $resp.ResponseUri.AbsoluteUri
            if ($effUrl -match '/releases/tag/([^/?#]+)') {
                $tag = $Matches[1]
            }
        } finally {
            $resp.Close()
        }
    } catch {
        $tag = ''
    }

    if ([string]::IsNullOrWhiteSpace($tag)) {
        try {
            $apiResp = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" `
                -Headers @{ 'User-Agent' = 'yfyt-installer' } -TimeoutSec 15
            if ($null -ne $apiResp -and -not [string]::IsNullOrWhiteSpace($apiResp.tag_name)) {
                $tag = [string]$apiResp.tag_name
            }
        } catch {
            $tag = ''
        }
    }

    if ([string]::IsNullOrWhiteSpace($tag)) {
        Fail "Could not determine the latest yfyt release. Check your internet connection or pass -Version v0.8.1."
    }
    return $tag
}

function Assert-ValidTag([string]$TagVal) {
    if ([string]::IsNullOrWhiteSpace($TagVal) `
        -or $TagVal.Contains('..') `
        -or $TagVal.Contains('/') `
        -or $TagVal.Contains('\') `
        -or ($TagVal -notmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*$')) {
        Fail "Invalid release tag '$TagVal' (expected format like v0.8.1)."
    }
}

function Add-ToUserPath([string]$InstallDir) {
    $normTarget = $InstallDir.TrimEnd('\')
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $userPath) { $userPath = '' }

    $parts = @($userPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $alreadyInUser = $false
    foreach ($p in $parts) {
        if ($p.TrimEnd('\').Equals($normTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
            $alreadyInUser = $true
            break
        }
    }

    if (-not $alreadyInUser) {
        $newUserPath = if ($parts.Count -gt 0) {
            ($parts + $normTarget) -join ';'
        } else {
            $normTarget
        }
        [Environment]::SetEnvironmentVariable('Path', $newUserPath, 'User')
        Write-Ok "Added $normTarget to your User PATH (restart open terminals to pick it up)"
    }

    $sessionParts = @($env:Path -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $alreadyInSession = $false
    foreach ($p in $sessionParts) {
        if ($p.TrimEnd('\').Equals($normTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
            $alreadyInSession = $true
            break
        }
    }
    if (-not $alreadyInSession) {
        $env:Path = "$normTarget;$env:Path"
    }
}

function Test-RuntimeDeps {
    $missingReq = @()
    foreach ($dep in @('yt-dlp', 'mpv')) {
        if (-not (Test-CommandExists $dep)) {
            $missingReq += $dep
        }
    }

    $missingOpt = @()
    if (-not (Test-CommandExists 'deno') `
        -and -not (Test-CommandExists 'node') `
        -and -not (Test-CommandExists 'qjs') `
        -and -not (Test-CommandExists 'bun')) {
        $missingOpt += 'deno'
    }
    if (-not (Test-CommandExists 'ffmpeg')) {
        $missingOpt += 'ffmpeg'
    }

    if ($missingReq.Count -gt 0 -or $missingOpt.Count -gt 0) {
        Write-Host ""
    }
    if ($missingReq.Count -gt 0) {
        Write-Warn "Missing required dependencies: $($missingReq -join ', ')"
    }
    if ($missingOpt.Count -gt 0) {
        Write-Info "Recommended optional tools: $($missingOpt -join ', ')"
    }
    if ($missingReq.Count -gt 0 -or $missingOpt.Count -gt 0) {
        Write-Info "Install with Scoop:  scoop install yt-dlp mpv ffmpeg deno"
        Write-Info "Or with Winget:      winget install yt-dlp.yt-dlp Gyan.FFmpeg DenoLand.Deno"
    }
}

if ($Help) {
    Show-Usage
    return
}

# Expand leading ~/ or ~\
if ($Dir -eq '~') {
    $Dir = $HOME
} elseif ($Dir.StartsWith('~/') -or $Dir.StartsWith('~\')) {
    $Dir = Join-Path $HOME $Dir.Substring(2)
}
$Dir = $Dir.TrimEnd('\', '/')

if ($Uninstall) {
    $target = Join-Path $Dir $BinName
    Write-Host ""
    if (-not (Test-Path -LiteralPath $target)) {
        Write-Info "No $BinName found at $target"
        return
    }
    Remove-Item -LiteralPath $target -Force
    Write-Ok "Removed $target"
    Write-Info "Config and history files (if any) were preserved."
    Write-Host ""
    return
}

Enable-Tls12

Write-Host ""
Write-Host "  >  Installing yfyt" -ForegroundColor White
Write-Host ""

$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -eq 'ARM64') {
    Write-Info "Detected Windows ARM64 (using windows-x86_64 binary via Windows emulation)"
}
$Asset = 'windows-x86_64'

if ([string]::IsNullOrWhiteSpace($Version)) {
    Write-Info "Checking latest release..."
    $Tag = Resolve-LatestTag
} elseif ($Version.StartsWith('v')) {
    $Tag = $Version
} else {
    $Tag = "v$Version"
}
Assert-ValidTag $Tag

$Pkg = "yfyt-$Tag-$Asset"
$Archive = "$Pkg.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"

Write-Info "Target: $Asset ($Tag)"

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("yfyt-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir 'SHA256SUMS.txt'

    Write-Info "Downloading $Archive..."
    try {
        Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    } catch {
        Fail "Failed to download $BaseUrl/$Archive. Verify that release $Tag includes Windows binaries."
    }

    try {
        Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath -UseBasicParsing
    } catch {
        Fail "Failed to download SHA256SUMS.txt for $Tag."
    }

    $expectedHash = ''
    foreach ($line in Get-Content -LiteralPath $SumsPath) {
        if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') {
            if ($Matches[2] -eq $Archive) {
                $expectedHash = $Matches[1].ToLowerInvariant()
                break
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($expectedHash)) {
        Fail "Checksum entry for $Archive not found in SHA256SUMS.txt."
    }

    $actualHash = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        Fail "SHA-256 checksum mismatch for $Archive! Expected $expectedHash, got $actualHash."
    }
    Write-Ok "Verified SHA-256 checksum"

    $ExtractDir = Join-Path $TmpDir 'extract'
    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $ExtractDir -Force

    $SrcBin = Join-Path (Join-Path $ExtractDir $Pkg) $BinName
    if (-not (Test-Path -LiteralPath $SrcBin)) {
        Fail "Expected binary not found in archive: $Pkg\$BinName"
    }

    if (-not (Test-Path -LiteralPath $Dir)) {
        New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    }

    $DestBin = Join-Path $Dir $BinName
    $StagedBin = Join-Path $Dir (".yfyt.tmp." + [System.Guid]::NewGuid().ToString('N') + ".exe")
    Copy-Item -LiteralPath $SrcBin -Destination $StagedBin -Force
    try {
        Move-Item -LiteralPath $StagedBin -Destination $DestBin -Force
    } catch {
        Remove-Item -LiteralPath $StagedBin -Force -ErrorAction SilentlyContinue
        Fail "Cannot replace $DestBin (is yfyt currently running?). Close yfyt and retry."
    }

    $installedVer = & $DestBin --version 2>$null
    if ([string]::IsNullOrWhiteSpace($installedVer)) {
        $installedVer = "yfyt $Tag"
    }
    Write-Ok "Installed $installedVer -> $DestBin"

    Add-ToUserPath $Dir
    Test-RuntimeDeps

    Write-Host ""
    Write-Info "Run 'yfyt' to start, or 'yfyt --init-config' to create a config.toml."
    Write-Host ""
} finally {
    Remove-Item -LiteralPath $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
