# Trace which process opens WeChat / QQ message databases.
#
# MUST be run from an elevated (Administrator) PowerShell:
#   powershell -ExecutionPolicy Bypass -File scripts\research\trace-chat-db.ps1
#
# The script closes WeChat, starts a Process Monitor capture, waits while you
# start WeChat and click "进入微信", stops the capture and filters the CSV down
# to message-database accesses.

$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$procmon = Join-Path $repo "target\tools\procmon\Procmon64.exe"
$outDir = Join-Path $repo "target\procmon"
$pml = Join-Path $outDir "trace.pml"
$csv = Join-Path $outDir "trace.csv"
$filtered = Join-Path $outDir "db-access.csv"

if (-not (Test-Path $procmon)) {
    throw "Procmon64.exe not found at $procmon; download ProcessMonitor.zip into target\tools first."
}
New-Item -ItemType Directory -Force $outDir | Out-Null

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "This script must run as Administrator (kernel FileIO tracing / Procmon needs elevation)."
}

Write-Host "1/4 关闭微信与 QQ 相关进程…"
Get-Process Weixin, WeChatAppEx -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 3

Write-Host "2/4 启动 Process Monitor 记录（约 80 秒）…"
Get-Process Procmon64 -ErrorAction SilentlyContinue | Stop-Process -Force
if (Test-Path $pml) { Remove-Item $pml -Force }
Start-Process -FilePath $procmon -ArgumentList "/AcceptEula", "/Quiet", "/Minimized", "/BackingFile", "`"$pml`""
Start-Sleep -Seconds 3

Write-Host ""
Write-Host "3/4 请现在启动微信，并在登录界面点「进入微信」。" -ForegroundColor Yellow
Write-Host "    记录将在 80 秒后自动停止，你不需要回到这个窗口操作。" -ForegroundColor Yellow
Write-Host ""
Start-Sleep -Seconds 80

Write-Host "4/4 停止记录并导出 CSV（可能需要一两分钟）…"
Get-Process Procmon64 -ErrorAction SilentlyContinue | ForEach-Object { & $procmon /Terminate | Out-Null }
Start-Sleep -Seconds 5
if (Test-Path $csv) { Remove-Item $csv -Force }
& $procmon /OpenLog "`"$pml`"" /SaveAs "`"$csv`"" | Out-Null
Start-Sleep -Seconds 8

if (-not (Test-Path $csv)) {
    throw "Procmon did not produce $csv"
}

Write-Host "过滤消息库访问记录…"
$patterns = "xwechat_files", "nt_msg.db", "ChatMsg.db", "WeChat Files", "Tencent Files"
$writer = New-Object System.IO.StreamWriter($filtered, $false, [System.Text.UTF8Encoding]::new($false))
try {
    Get-Content $csv -ReadCount 2000 | ForEach-Object {
        foreach ($line in $_) {
            foreach ($pattern in $patterns) {
                if ($line -like "*$pattern*") {
                    $writer.WriteLine($line)
                    break
                }
            }
        }
    }
} finally {
    $writer.Dispose()
}

$count = (Get-Content $filtered | Measure-Object).Count
Write-Host ""
Write-Host "完成：$filtered（$count 行）" -ForegroundColor Green
Write-Host "把该文件路径告诉我，或直接让我读取。" -ForegroundColor Green
