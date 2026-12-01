# Fetch the native binaries the desktop build bundles.
#
# Everything is pinned by version and verified by SHA-256 before it is copied
# into resources/native (which is not committed). The install directory is the
# only place the application loads DLLs from; the current working directory is
# never used as a search path.
#
# Usage:
#   pwsh -File scripts/fetch-native.ps1
#   pwsh -File scripts/fetch-native.ps1 -Force

[CmdletBinding()]
param(
    [string]$Destination,
    [switch]$Force,
    [switch]$SkipOcr
)

if (-not $Destination) {
    $Destination = Join-Path $PSScriptRoot '..\resources\native'
}

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

# PDFium chromium/8193 (verified 2026-12-01 on Windows 11 x64).
$PdfiumVersion = 'chromium/8193'
$PdfiumUrl = 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8193/pdfium-win-x64.tgz'
$PdfiumDllSha256 = 'C77F05E64E9F096BF2F1259CB0223510463C895232E4AA4ECA210A4F5C972341'

# PP-OCRv4 mobile models + PaddleOCR dictionary (verified 2026-12-01).
$OcrBase = 'https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv4'
$OcrFiles = @(
    @{ Name = 'det.onnx'; Url = "$OcrBase/det/ch_PP-OCRv4_det_mobile.onnx"; Sha256 = 'D2A7720D45A54257208B1E13E36A8479894CB74155A5EFE29462512D42F49DA9' },
    @{ Name = 'rec.onnx'; Url = "$OcrBase/rec/ch_PP-OCRv4_rec_mobile.onnx"; Sha256 = '48FC40F24F6D2A207A2B1091D3437EB3CC3EB6B676DC3EF9C37384005483683B' },
    @{ Name = 'keys.txt'; Url = 'https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt'; Sha256 = 'A1C84D9BDB9AB29043C58896224D32941783EB821629618416DCB08F12886492' }
)

function Get-Sha256([string]$Path) {
    (Get-FileHash -Path $Path -Algorithm SHA256).Hash
}

function Download([string]$Url, [string]$Target) {
    Write-Host "download $Url"
    # Release assets and model hosts are occasionally slow from CI networks; retry
    # with backoff and keep the response body for diagnosis when it still fails.
    & curl.exe -sSL --fail --retry 5 --retry-delay 3 --retry-all-errors --connect-timeout 20 --max-time 600 -o $Target $Url
    if ($LASTEXITCODE -ne 0) {
        $preview = ''
        if (Test-Path $Target) {
            $preview = (Get-Content $Target -TotalCount 1 -ErrorAction SilentlyContinue)
            Remove-Item $Target -ErrorAction SilentlyContinue
        }
        throw "download failed ($LASTEXITCODE): $Url :: $preview"
    }
}

New-Item -ItemType Directory -Force $Destination | Out-Null
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("localsearch-native-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null

$manifest = [ordered]@{}

try {
    $dllTarget = Join-Path $Destination 'pdfium.dll'
    $needPdfium = $true
    if ((Test-Path $dllTarget) -and -not $Force) {
        if ((Get-Sha256 $dllTarget) -eq $PdfiumDllSha256) {
            Write-Host "pdfium.dll already present and verified"
            $needPdfium = $false
            $manifest['pdfium'] = [ordered]@{ version = $PdfiumVersion; sha256 = $PdfiumDllSha256 }
        }
    }
    if ($needPdfium) {
        $archive = Join-Path $work 'pdfium.tgz'
        Download $PdfiumUrl $archive
        & tar -xzf $archive -C $work
        if ($LASTEXITCODE -ne 0) { throw 'failed to extract pdfium archive' }
        $source = Join-Path $work 'bin\pdfium.dll'
        if (-not (Test-Path $source)) { throw 'pdfium.dll missing from archive' }
        $actual = Get-Sha256 $source
        if ($actual -ne $PdfiumDllSha256) {
            throw "pdfium.dll checksum mismatch: expected $PdfiumDllSha256, got $actual"
        }
        Copy-Item $source $dllTarget -Force
        $manifest['pdfium'] = [ordered]@{
            version = $PdfiumVersion
            url = $PdfiumUrl
            sha256 = $actual
            license = 'BSD-3-Clause (see resources/native/licenses)'
        }
        Write-Host "pdfium.dll installed and verified"
    }

    $licenseDir = Join-Path $Destination 'licenses'
    New-Item -ItemType Directory -Force $licenseDir | Out-Null
    $licenseSource = Join-Path $work 'licenses\pdfium.txt'
    if (Test-Path $licenseSource) {
        Copy-Item $licenseSource (Join-Path $licenseDir 'pdfium.txt') -Force
    }

    if (-not $SkipOcr) {
        Write-Host '=== OCR model pack ==='
        $ocrDir = Join-Path (Split-Path -Parent $Destination) 'ocr'
        New-Item -ItemType Directory -Force $ocrDir | Out-Null
        foreach ($file in $OcrFiles) {
            $target = Join-Path $ocrDir $file.Name
            if ((Test-Path $target) -and -not $Force) {
                if ((Get-Sha256 $target) -eq $file.Sha256) {
                    Write-Host "$($file.Name) already present and verified"
                    continue
                }
            }
            $download = Join-Path $work $file.Name
            Download $file.Url $download
            $actual = Get-Sha256 $download
            if ($actual -ne $file.Sha256) {
                throw "$($file.Name) checksum mismatch: expected $($file.Sha256), got $actual"
            }
            Copy-Item $download $target -Force
            Write-Host "$($file.Name) installed and verified"
        }
        $manifest['ocr'] = [ordered]@{
            models = 'PP-OCRv4 mobile (det + rec)'
            dictionary = 'ppocr_keys_v1.txt'
            license = 'Apache-2.0 (PaddleOCR)'
            files = $OcrFiles | ForEach-Object { [ordered]@{ name = $_.Name; sha256 = $_.Sha256; url = $_.Url } }
        }
    }

    $manifest['generatedAt'] = (Get-Date).ToUniversalTime().ToString('o')
    $manifestPath = Join-Path $Destination 'manifest.json'
    $manifest | ConvertTo-Json -Depth 5 | Set-Content -Path $manifestPath -Encoding UTF8
    Write-Host "manifest written to $manifestPath"
}
finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
