# Builds the Android app (and its Rust core) and optionally installs it on the connected device.
#   .\scripts\android-build.ps1            -> debug APK
#   .\scripts\android-build.ps1 -Install   -> debug APK + adb install + launch
#   .\scripts\android-build.ps1 -Release   -> release APK
# Gradle does not read HTTPS_PROXY; if it is set, it is passed on as JVM proxy properties.
param([switch]$Install, [switch]$Release)
$ErrorActionPreference = 'Stop'

if (-not $env:JAVA_HOME) {
    $jdk = Get-ChildItem 'C:\Program Files\Java' -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match 'jdk-?(2[1-9]|17)' -or $_.Name -match 'zulu(2[1-9]|17)' } | Sort-Object Name -Descending | Select-Object -First 1
    if ($jdk) { $env:JAVA_HOME = $jdk.FullName }
}

$gradleArgs = @()
$proxy = if ($env:HTTPS_PROXY) { $env:HTTPS_PROXY } elseif ($env:HTTP_PROXY) { $env:HTTP_PROXY } else { $null }
if (-not $proxy) {
    $inet = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings' -ErrorAction SilentlyContinue
    if ($inet -and $inet.ProxyEnable -eq 1 -and $inet.ProxyServer) {
        $ps = ($inet.ProxyServer -split ';' | Where-Object { $_ -notmatch '=' -or $_ -match '^https=' } | Select-Object -First 1) -replace '^https?=' , ''
        if ($ps) { $proxy = if ($ps -match '^https?://') { $ps } else { "http://$ps" } }
    }
}
if ($proxy) {
    $u = [Uri]$proxy
    $gradleArgs += "-Dhttp.proxyHost=$($u.Host)", "-Dhttp.proxyPort=$($u.Port)", "-Dhttps.proxyHost=$($u.Host)", "-Dhttps.proxyPort=$($u.Port)"
}
$task = if ($Release) { 'assembleRelease' } else { 'assembleDebug' }
$gradleArgs += $task, '--console=plain'

Push-Location (Join-Path $PSScriptRoot '..\android')
try {
    # Native tools write progress to stderr; judge success by exit code only.
    $ErrorActionPreference = 'Continue'
    & .\gradlew.bat @gradleArgs 2>&1 | ForEach-Object { "$_" }
    if ($LASTEXITCODE -ne 0) { throw "gradle failed ($LASTEXITCODE)" }
    if ($Install) {
        $variant = if ($Release) { 'release' } else { 'debug' }
        $apk = Get-ChildItem "app\build\outputs\apk\$variant\*.apk" | Select-Object -First 1
        adb install -r $apk.FullName
        adb shell am start -n dev.aside.client/.MainActivity | Out-Null
    }
} finally {
    Pop-Location
}
