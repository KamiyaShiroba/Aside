# Aside dev: install VirtualDisplayDriver (MttVDD 25.7.23, signed by SignPath Foundation) on this machine.
# Run in an elevated PowerShell:  powershell -ExecutionPolicy Bypass -File scripts\dev-install-vdd.ps1
# Uninstall:                      powershell -ExecutionPolicy Bypass -File scripts\dev-install-vdd.ps1 -Remove
#
# Unlike VDD's own silent installer, this does NOT add the SignPath certificate to TrustedPublisher.
# Windows will ask once whether to install software from "SignPath Foundation" -- that prompt is
# exactly what we want to observe for the M0 driver test.

param([switch]$Remove)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$tool = Join-Path $root 'host\target\release\vdisplay-setup.exe'
$inf  = Join-Path $root '.local\vdd\25.7.23\extracted\VirtualDisplayDriver\MttVDD.inf'
$hwid = 'Root\MttVDD'
$conf = 'C:\VirtualDisplayDriver'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { throw 'Please run this script from an elevated (administrator) PowerShell.' }
if (-not (Test-Path $tool)) { throw "Build the tool first: cd host; cargo build -p vdisplay-setup --release" }

if ($Remove) {
    & $tool remove $hwid
    Write-Host "Config folder $conf was left in place; delete it manually if you no longer need it."
    return
}

if (-not (Test-Path $inf)) { throw "Driver package not found: $inf" }

# 1. Config file the driver reads at start-up.
New-Item -ItemType Directory -Force $conf | Out-Null
$target = Join-Path $conf 'vdd_settings.xml'
if (Test-Path $target) {
    Copy-Item $target "$target.bak" -Force
    Write-Host "Existing $target backed up to vdd_settings.xml.bak"
}
Copy-Item (Join-Path $PSScriptRoot 'vdd\vdd_settings.dev.xml') $target -Force
Write-Host "Wrote $target"

# 2. Device node + driver.
& $tool install $inf $hwid
if ($LASTEXITCODE -ne 0) { throw 'vdisplay-setup failed' }

Write-Host ''
Write-Host 'Done. A new display should appear in Settings > System > Display.'
