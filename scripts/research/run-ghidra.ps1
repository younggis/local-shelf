# Run Ghidra headless on Weixin.dll and decompile the key_info code paths.
#
# Prerequisites (already downloaded by the research setup):
#   target\tools\jdk21\jdk-21.0.13.1+2
#   target\tools\ghidra\ghidra_12.2_PUBLIC
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\research\run-ghidra.ps1

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$jdkDir = Join-Path $repo "target\tools\jdk25"
$jdk = (Get-ChildItem $jdkDir -Directory | Select-Object -First 1).FullName
$ghidraCandidates = @(
    (Join-Path $repo "target\tools\ghidra"),
    (Join-Path $repo "target\tools\ghidra_12")
)
$ghidraRoot = $null
foreach ($candidate in $ghidraCandidates) {
    if (Test-Path $candidate) {
        $ghidraRoot = Get-ChildItem $candidate -Directory -Filter "ghidra_*_PUBLIC" | Select-Object -First 1
        if ($ghidraRoot) { break }
    }
}
if (-not $ghidraRoot) {
    throw "Ghidra not extracted under target\tools\ghidra"
}

$env:JAVA_HOME = $jdk
$headless = Join-Path $ghidraRoot.FullName "support\analyzeHeadless.bat"
$project = Join-Path $repo "target\ghidra-project"
$dll = "C:\Program Files\Tencent\Weixin\4.2.0.53\Weixin.dll"
$scriptDir = Join-Path $repo "scripts\ghidra"
New-Item -ItemType Directory -Force $project | Out-Null

Write-Host "Ghidra: $($ghidraRoot.FullName)"
Write-Host "JAVA_HOME: $env:JAVA_HOME"
Write-Host "Importing $dll (no analysis)…"

& $headless $project Weixin `
    -import $dll `
    -noanalysis `
    -scriptPath $scriptDir `
    -postScript DecompileTargets.java `
    -deleteProject

$output = Join-Path $env:USERPROFILE "ghidra-decompile.txt"
if (Test-Path $output) {
    Write-Host "decompiled output: $output"
} else {
    Write-Warning "decompiled output not found at $output"
}
