# Downloads (with explicit user consent + SHA-256 verification) and installs
# VirtualDisplayDriver (MttVDD 25.7.23, signed by SignPath Foundation) for Aside.
#
# Usage:
#   .\install-vdd.ps1                              # interactive download & install (portable zip)
#   .\install-vdd.ps1 -AutoConsent -ZipPath <zip>  # called by the Inno Setup installer
#   .\install-vdd.ps1 -Remove                      # uninstall Root\MttVDD
param(
    [string]$ZipPath,
    [switch]$AutoConsent,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$VddVersion     = '25.7.23'
$VddUrl         = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/25.7.23/VirtualDisplayDriver-x86.Driver.Only.zip'
$VddSha256      = 'e24210692b442b39af763536330ce78b423f19342b7a7792c26de3944e418b3a'
$VddReleasePage = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/25.7.23'
$Hwid           = 'Root\MttVDD'
$ConfDir        = 'C:\VirtualDisplayDriver'

$baseDir = $PSScriptRoot
$tool    = Join-Path $baseDir 'vdisplay-setup.exe'
$cfgSrc  = Join-Path $baseDir 'vdd\vdd_settings.xml'
# Development checkout layout fallback
if (-not (Test-Path $tool)) {
    $repoRoot = Split-Path -Parent $baseDir
    $devTool = Join-Path $repoRoot 'host\target\release\vdisplay-setup.exe'
    if (Test-Path $devTool) { $tool = $devTool }
}
if (-not (Test-Path $cfgSrc)) {
    $devCfg = Join-Path $baseDir 'vdd\vdd_settings.dev.xml'
    if (Test-Path $devCfg) { $cfgSrc = $devCfg }
}

function Test-IsAdmin {
    ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator
    )
}

function Test-VddInstalled {
    $dev = Get-PnpDevice -Class Display -ErrorAction SilentlyContinue |
        Where-Object { $_.InstanceId -match 'MttVDD' -or $_.HardwareID -contains $Hwid }
    return ($null -ne $dev)
}

function Test-ZipHash([string]$Path) {
    if (-not (Test-Path $Path)) { return $false }
    $actual = (Get-FileHash -Algorithm SHA256 $Path).Hash.ToLowerInvariant()
    return ($actual -eq $VddSha256)
}

function Invoke-VddDownload([string]$Dest) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $VddUrl -OutFile $Dest -UseBasicParsing -TimeoutSec 30
    if (-not (Test-ZipHash $Dest)) {
        Remove-Item -Force -ErrorAction SilentlyContinue $Dest
        throw 'Downloaded archive failed SHA-256 verification.'
    }
}

if (-not (Test-Path $tool)) {
    throw "vdisplay-setup.exe not found next to this script ($tool)."
}

if ($Remove) {
    if (-not (Test-IsAdmin)) {
        $p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath, '-Remove'
        )
        exit $p.ExitCode
    }
    & $tool remove $Hwid
    exit $LASTEXITCODE
}

if (-not $AutoConsent) {
    if (Test-VddInstalled) {
        Write-Host 'VirtualDisplayDriver (MttVDD) is already installed.'
        exit 0
    }
    Write-Host "Aside requires VirtualDisplayDriver (MttVDD $VddVersion) to create a virtual display."
    Write-Host "Source: $VddReleasePage"
    $ans = Read-Host 'Download and install VirtualDisplayDriver now? [Y/N]'
    if ($ans -notin @('Y', 'y', 'yes', 'YES')) {
        Write-Host 'Skipped. You can run this script again later or download the driver manually.'
        exit 0
    }
}

$tempDir = Join-Path ([IO.Path]::GetTempPath()) ("aside-vdd-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tempDir | Out-Null

try {
    $localZip = $ZipPath
    if (-not $localZip) {
        $localZip = Join-Path $tempDir 'VirtualDisplayDriver.zip'
        while ($true) {
            try {
                Write-Host "Downloading VirtualDisplayDriver $VddVersion..."
                Invoke-VddDownload $localZip
                break
            } catch {
                Write-Warning "Download failed: $($_.Exception.Message)"
                if ($AutoConsent) { exit 2 }
                $choice = Read-Host '[R] Retry download, [O] Open release page in browser, [C] Cancel'
                if ($choice -in @('R', 'r')) { continue }
                if ($choice -in @('O', 'o')) { Start-Process $VddReleasePage }
                exit 2
            }
        }
    } elseif (-not (Test-ZipHash $localZip)) {
        throw "Driver archive failed SHA-256 verification: $localZip"
    }

    if (-not (Test-IsAdmin)) {
        Write-Host 'Requesting administrator approval to install the virtual display driver...'
        $p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath,
            '-AutoConsent', '-ZipPath', $localZip
        )
        exit $p.ExitCode
    }

    $extractDir = Join-Path $tempDir 'extracted'
    Expand-Archive -Path $localZip -DestinationPath $extractDir -Force
    $inf = Get-ChildItem -Recurse -Path $extractDir -Filter 'MttVDD.inf' | Select-Object -First 1
    if (-not $inf) {
        throw 'MttVDD.inf was not found inside the downloaded archive.'
    }

    New-Item -ItemType Directory -Force $ConfDir | Out-Null
    $cfgTarget = Join-Path $ConfDir 'vdd_settings.xml'
    if (Test-Path $cfgTarget) {
        Copy-Item $cfgTarget "$cfgTarget.bak" -Force
    }
    if (Test-Path $cfgSrc) {
        Copy-Item $cfgSrc $cfgTarget -Force
    } else {
        $fallbackCfg = Join-Path $inf.DirectoryName 'vdd_settings.xml'
        if (Test-Path $fallbackCfg) { Copy-Item $fallbackCfg $cfgTarget -Force }
    }

    & $tool install $inf.FullName $Hwid
    if ($LASTEXITCODE -ne 0) {
        throw "vdisplay-setup exited with code $LASTEXITCODE"
    }
    Write-Host 'VirtualDisplayDriver installed.'
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tempDir
}
