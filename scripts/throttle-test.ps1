# 自适应测试（M4.3）：串流时运行，用 Windows 自带的 QoS 策略给 aside-session.exe 的发送限速，
# 一档一档往下压，最后撤掉限制，观察平板降级、恢复。
#
# 用法（串流开始后运行，会弹管理员确认）：
#   powershell -ExecutionPolicy Bypass -File scripts\throttle-test.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\throttle-test.ps1 -Steps 40,4 -Seconds 40
#
# 策略只放在 ActiveStore（重启后消失），脚本结束或按 Ctrl+C 时也会删掉。

param(
    # 每一档的限速（Mbps），依次执行。默认：先压到 40 看降码率，再压到 4 看降帧率、降分辨率。
    [int[]]$Steps = @(40, 4),
    # 每一档持续的秒数。
    [int]$Seconds = 45,
    # 撤掉限制后再观察多久（秒），看逐级恢复。
    [int]$Recover = 120
)

$ErrorActionPreference = 'Stop'
$PolicyName = 'Aside throttle test'

# QoS 策略要管理员权限：不是管理员就用管理员身份重新运行自己。
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    # -Command (not -File) so "-Steps 40,4" arrives as a list.
    $cmd = "& '$PSCommandPath' -Steps $($Steps -join ',') -Seconds $Seconds -Recover $Recover"
    # One string: Windows PowerShell joins an argument array without quoting.
    Start-Process powershell -Verb RunAs -ArgumentList "-NoExit -ExecutionPolicy Bypass -Command `"$cmd`""
    return
}

function Write-Stage([string]$text) {
    Write-Host ("[{0}] {1}" -f (Get-Date -Format 'HH:mm:ss'), $text) -ForegroundColor Cyan
}

function Remove-Throttle {
    Get-NetQosPolicy -PolicyStore ActiveStore -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq $PolicyName } |
        ForEach-Object { Remove-NetQosPolicy -Name $PolicyName -PolicyStore ActiveStore -Confirm:$false }
}

function Set-Throttle([int]$mbps) {
    Remove-Throttle
    New-NetQosPolicy -Name $PolicyName -PolicyStore ActiveStore -AppPathNameMatchCondition 'aside-session.exe' `
        -ThrottleRateActionBitsPerSecond ([uint64]$mbps * 1000000) | Out-Null
}

if (-not (Get-Process aside-session -ErrorAction SilentlyContinue)) {
    Write-Host '没有在串流（找不到 aside-session.exe）。先在平板上开始串流，再运行这个脚本。' -ForegroundColor Yellow
    return
}

try {
    foreach ($mbps in $Steps) {
        Write-Stage "限速 $mbps Mbps，持续 $Seconds 秒"
        Set-Throttle $mbps
        Start-Sleep -Seconds $Seconds
    }
    Remove-Throttle
    Write-Stage "已撤掉限速，观察 $Recover 秒恢复"
    Start-Sleep -Seconds $Recover
    Write-Stage '结束'
}
finally {
    Remove-Throttle
}
