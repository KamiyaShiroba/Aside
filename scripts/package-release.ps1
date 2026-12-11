# Packages Aside Windows binaries (portable zip + optional Inno Setup installer),
# Android release APK, and SHA256SUMS.txt into dist/.
#
# Usage:
#   .\scripts\package-release.ps1                  # full build + package
#   .\scripts\package-release.ps1 -SkipBuild       # package existing build outputs
#   .\scripts\package-release.ps1 -SkipAndroid     # Windows package only
param(
    [switch]$SkipBuild,
    [switch]$SkipAndroid
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path -Parent $PSScriptRoot
$hostManifest = Join-Path $root 'host\Cargo.toml'
$androidGradle = Join-Path $root 'android\app\build.gradle.kts'

# Read version from host/Cargo.toml [workspace.package]
$cargoText = Get-Content $hostManifest -Raw
if ($cargoText -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Could not read workspace version from $hostManifest"
}
$version = $Matches[1]

# Warn if Android versionName differs
$gradleText = Get-Content $androidGradle -Raw
if ($gradleText -match 'versionName\s*=\s*"([^"]+)"' -and $Matches[1] -ne $version) {
    Write-Warning "Android versionName ($($Matches[1])) differs from host version ($version)"
}

Write-Host "Packaging Aside v$version..."

if (-not $SkipBuild) {
    Write-Host '==> Building settings web UI...'
    npm --prefix (Join-Path $root 'host\apps\aside-settings\ui') run build
    if ($LASTEXITCODE -ne 0) { throw 'UI build failed' }

    Write-Host '==> Building Windows host release binaries...'
    cargo build --release --manifest-path $hostManifest `
        -p aside-daemon -p aside-session -p aside-settings -p vdisplay-setup
    if ($LASTEXITCODE -ne 0) { throw 'Host binary build failed' }

    Write-Host '==> Building Wintab provider DLL...'
    cargo build --release --manifest-path $hostManifest -p aside-wintab --lib
    if ($LASTEXITCODE -ne 0) { throw 'aside-wintab build failed' }

    if (-not $SkipAndroid) {
        Write-Host '==> Building Android release APK...'
        & (Join-Path $PSScriptRoot 'android-build.ps1') -Release
        if ($LASTEXITCODE -ne 0) { throw 'Android build failed' }
    }
}

$distDir = Join-Path $root 'dist'
$stageDir = Join-Path $distDir 'stage-windows'
if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
New-Item -ItemType Directory -Force $stageDir | Out-Null
New-Item -ItemType Directory -Force (Join-Path $stageDir 'vdd') | Out-Null

$releaseDir = Join-Path $root 'host\target\release'
$requiredBins = @(
    'Aside.exe',
    'aside-session.exe',
    'aside-settings.exe',
    'wintab32.dll',
    'vdisplay-setup.exe'
)
foreach ($bin in $requiredBins) {
    $src = Join-Path $releaseDir $bin
    if (-not (Test-Path $src)) {
        throw "Missing release binary: $src (run without -SkipBuild first)"
    }
    Copy-Item $src (Join-Path $stageDir $bin) -Force
}

Copy-Item (Join-Path $root 'scripts\install-vdd.ps1') (Join-Path $stageDir 'install-vdd.ps1') -Force
Copy-Item (Join-Path $root 'scripts\vdd\vdd_settings.dev.xml') (Join-Path $stageDir 'vdd\vdd_settings.xml') -Force
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stageDir 'LICENSE') -Force
Copy-Item (Join-Path $root 'README.md') (Join-Path $stageDir 'README.md') -Force

$artifacts = @()

# 1. Portable Windows zip
$zipPath = Join-Path $distDir "Aside-v$version-windows-x64.zip"
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path (Join-Path $stageDir '*') -DestinationPath $zipPath -CompressionLevel Optimal
$artifacts += $zipPath
Write-Host "Created: $zipPath"

# 2. Optional Inno Setup installer (if Inno Setup 6 is installed)
$iscc = (Get-Command iscc -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $iscc) {
    foreach ($candidate in @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
        'C:\Program Files\Inno Setup 6\ISCC.exe'
    )) {
        if (Test-Path $candidate) { $iscc = $candidate; break }
    }
}
if ($iscc) {
    $iss = Join-Path $PSScriptRoot 'installer\aside.iss'
    Write-Host "==> Building Windows installer with $iscc..."
    & $iscc "/DAppVersion=$version" "/DStageDir=$stageDir" $iss
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup build failed' }
    $setupExe = Join-Path $distDir "Aside-Setup-$version.exe"
    if (Test-Path $setupExe) {
        $artifacts += $setupExe
        Write-Host "Created: $setupExe"
    }
} else {
    Write-Host 'Note: Inno Setup 6 (ISCC.exe) not found; skipped .exe installer (portable .zip created).'
}

# 3. Android APK (if built)
if (-not $SkipAndroid) {
    $apkSrc = Get-ChildItem (Join-Path $root 'android\app\build\outputs\apk\release\*.apk') -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($apkSrc) {
        $apkDst = Join-Path $distDir "aside-$version-arm64.apk"
        Copy-Item $apkSrc.FullName $apkDst -Force
        $artifacts += $apkDst
        Write-Host "Created: $apkDst"
    } else {
        Write-Warning 'No Android release APK found under android/app/build/outputs/apk/release/.'
    }
}

# 4. SHA256SUMS.txt
$sumsPath = Join-Path $distDir 'SHA256SUMS.txt'
$lines = foreach ($a in $artifacts) {
    $hash = (Get-FileHash -Algorithm SHA256 $a).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $a)"
}
Set-Content -Path $sumsPath -Value $lines -Encoding ASCII
Write-Host "Created: $sumsPath"
Get-Content $sumsPath
