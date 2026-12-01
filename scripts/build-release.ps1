# Build the Windows x64 NSIS installer and report reproducible artefacts.
#
# Prerequisites (checked by the script):
#   * Rust stable toolchain from rust-toolchain.toml
#   * Node.js + pnpm
#   * Visual Studio Build Tools with the MSVC linker
#
# Usage:
#   powershell -NoProfile -File scripts/build-release.ps1
#   powershell -NoProfile -File scripts/build-release.ps1 -SkipInstall

[CmdletBinding()]
param(
    [switch]$SkipInstall,
    [switch]$SkipFixtures
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
    $env:CARGO_TERM_COLOR = 'never'

    Write-Host '=== toolchain ==='
    & rustc --version
    if ($LASTEXITCODE -ne 0) { throw 'rustc is not available' }
    & node --version
    if ($LASTEXITCODE -ne 0) { throw 'node is not available' }
    & pnpm --version
    if ($LASTEXITCODE -ne 0) { throw 'pnpm is not available' }

    Write-Host '=== native resources ==='
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'fetch-native.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'fetch-native failed' }

    if (-not $SkipFixtures) {
        Write-Host '=== fixtures ==='
        $python = (Get-Command python -ErrorAction SilentlyContinue)
        if ($python) {
            & python (Join-Path $PSScriptRoot 'make-fixtures.py')
        } else {
            Write-Warning 'python not found; skipping fixture generation'
        }
    }

    Write-Host '=== icons ==='
    if (-not (Test-Path (Join-Path $repo 'apps\desktop\src-tauri\icons\icon.ico'))) {
        & python (Join-Path $PSScriptRoot 'make-icons.py')
    }

    Write-Host '=== extraction worker (sidecar) ==='
    & cargo build -p extract-worker --release --bin extract-worker
    if ($LASTEXITCODE -ne 0) { throw 'extract-worker build failed' }
    $binDir = Join-Path $repo 'apps\desktop\src-tauri\binaries'
    New-Item -ItemType Directory -Force $binDir | Out-Null
    $worker = Join-Path $repo 'target\release\extract-worker.exe'
    $workerTarget = Join-Path $binDir 'extract-worker-x86_64-pc-windows-msvc.exe'
    Copy-Item $worker $workerTarget -Force
    Write-Host "sidecar -> $workerTarget"

    Write-Host '=== frontend dependencies ==='
    Push-Location (Join-Path $repo 'apps\desktop')
    try {
        if (-not $SkipInstall) {
            & pnpm install --frozen-lockfile
            if ($LASTEXITCODE -ne 0) { throw 'pnpm install failed' }
        }
        Write-Host '=== typecheck ==='
        & pnpm run typecheck
        if ($LASTEXITCODE -ne 0) { throw 'typecheck failed' }
        Write-Host '=== tauri build (nsis) ==='
        & pnpm tauri build --bundles nsis
        if ($LASTEXITCODE -ne 0) { throw 'tauri build failed' }
    }
    finally {
        Pop-Location
    }

    Write-Host '=== artefacts ==='
    $nsis = Get-ChildItem (Join-Path $repo 'target\release\bundle\nsis') -Filter '*.exe' -ErrorAction SilentlyContinue
    if (-not $nsis) { throw 'NSIS installer not found' }
    foreach ($file in $nsis) {
        $hash = (Get-FileHash $file.FullName -Algorithm SHA256).Hash
        Write-Host ("{0}`n  size   {1} bytes`n  sha256 {2}" -f $file.FullName, $file.Length, $hash)
    }
    $exe = Join-Path $repo 'target\release\localsearch-desktop.exe'
    if (Test-Path $exe) {
        Write-Host ("portable exe: {0}" -f $exe)
    }
}
finally {
    Pop-Location
}
