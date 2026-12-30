# Build and package Page2Bit for Windows x64.
#
#   powershell -File packaging\build-page2bit.ps1 -Version 0.1.43
#   powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 -Makensis C:\path\to\makensis.exe
#   powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 -Triple x86_64-pc-windows-gnu
#   powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 -OutputRoot "$env:TEMP\page2bit-out"
#
# Produces into -OutputRoot (default: dist\page2bit\):
#   Page2Bit-<ver>-windows-x64.zip        portable archive (4 files at zip root)
#   Page2Bit_<ver>_x64-setup.exe          per-user NSIS installer
#
# Requires: Rust (cargo), Python 3 (for packaging/collect_rust_licenses.py),
# NSIS 3 (makensis on PATH, in the default Program Files location, or -Makensis).
param(
    [string]$Version = "",
    [string]$Triple = "",
    [string]$OutputRoot = "",
    [string]$Makensis = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

if (-not $Version) {
    throw "Version is required: -Version 0.1.43"
}
if (-not $OutputRoot) { $OutputRoot = Join-Path $root "dist\page2bit" }
$OutputRoot = (Resolve-Path -LiteralPath (New-Item -ItemType Directory -Force -Path $OutputRoot)).Path

$pdfiumSha = "d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b"
$pdfiumSize = 7380992
$packUrl = "https://github.com/vkust/unidoc-engine/releases/download/v0.2.8/unidoc-engine-0.2.8-windows-x64.zip"
$packSha = "dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00"

function Get-Sha256([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

Write-Host "== Page2Bit $Version build =="

# 1. Build the release binary.
$cargo = Get-Command cargo -ErrorAction Stop
$cargoArgs = @("build", "--release", "--locked", "-p", "page2bit-viewer", "--bin", "page2bit")
if ($Triple) { $cargoArgs += @("--target", $Triple) }
& $cargo.Source @cargoArgs
if ($LASTEXITCODE -ne 0) { throw "cargo build of page2bit failed" }

$targetBase = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$releaseDir = if ($Triple) {
    Join-Path (Join-Path $targetBase $Triple) "release"
} else {
    Join-Path $targetBase "release"
}
$builtExe = Join-Path $releaseDir "page2bit.exe"
if (-not (Test-Path -LiteralPath $builtExe -PathType Leaf)) {
    throw "cargo did not produce $builtExe"
}
Write-Host "Built: $builtExe"

# 2. Stage directory (the four packaged files).
$stage = Join-Path $OutputRoot "stage"
if (Test-Path -LiteralPath $stage) { Remove-Item -Recurse -Force -LiteralPath $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
$stagedDll = Join-Path $stage "pdfium.dll"

# 3. Locate (or download) the pinned pdfium.dll and verify it in every case.
$pdfium = $null
if ($env:PDFIUM_PATH) {
    $candidate = $env:PDFIUM_PATH.Trim()
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
        $pdfium = (Resolve-Path -LiteralPath $candidate).Path
    } elseif (Test-Path -LiteralPath $candidate -PathType Container) {
        $inDir = Join-Path $candidate "pdfium.dll"
        if (Test-Path -LiteralPath $inDir -PathType Leaf) {
            $pdfium = (Resolve-Path -LiteralPath $inDir).Path
        }
    }
    if (-not $pdfium) {
        Write-Warning "PDFIUM_PATH is set but does not contain pdfium.dll: $candidate"
    }
}
if (-not $pdfium -and $env:LOCALAPPDATA) {
    foreach ($dir in @(
        (Join-Path $env:LOCALAPPDATA "Page2Bit\unidoc"),
        (Join-Path $env:LOCALAPPDATA "PdfToAll\unidoc")
    )) {
        $candidate = Join-Path $dir "pdfium.dll"
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $pdfium = $candidate
            break
        }
    }
}
if (-not $pdfium) {
    Write-Host "pdfium.dll not found locally; downloading UniDoc 0.2.8 pack..."
    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("page2bit-pack-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
    try {
        $zipPath = Join-Path $tmpDir "unidoc-engine-0.2.8-windows-x64.zip"
        $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
        if ($curl) {
            & $curl.Source -fL --retry 3 -o $zipPath $packUrl
            if ($LASTEXITCODE -ne 0) { throw "curl failed to download UniDoc pack" }
        } else {
            Invoke-WebRequest -Uri $packUrl -OutFile $zipPath -UseBasicParsing
        }
        $actualPackSha = Get-Sha256 $zipPath
        if ($actualPackSha -ne $packSha) {
            throw "UniDoc pack SHA-256 mismatch: expected $packSha, got $actualPackSha"
        }
        $tar = Get-Command tar.exe -ErrorAction SilentlyContinue
        if ($tar) {
            & $tar.Source -xf $zipPath -C $tmpDir pdfium.dll
            if ($LASTEXITCODE -ne 0) { throw "tar failed to extract pdfium.dll from UniDoc pack" }
        } else {
            Expand-Archive -LiteralPath $zipPath -DestinationPath $tmpDir -Force
        }
        $extracted = Join-Path $tmpDir "pdfium.dll"
        if (-not (Test-Path -LiteralPath $extracted -PathType Leaf)) {
            throw "pdfium.dll is missing from the downloaded UniDoc pack"
        }
        Copy-Item -LiteralPath $extracted -Destination $stagedDll -Force
        $pdfium = $stagedDll
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $tmpDir -ErrorAction SilentlyContinue
    }
}

$dll = Get-Item -LiteralPath $pdfium
if ($dll.Length -ne $pdfiumSize) {
    throw "pdfium.dll size mismatch: expected $pdfiumSize bytes, got $($dll.Length) ($pdfium)"
}
$actualDllSha = Get-Sha256 $pdfium
if ($actualDllSha -ne $pdfiumSha) {
    throw "pdfium.dll SHA-256 mismatch: expected $pdfiumSha, got $actualDllSha ($pdfium)"
}
Write-Host "pdfium.dll: $pdfium ($pdfiumSize bytes, SHA-256 $actualDllSha)"

# 4. Populate the stage.
Copy-Item -LiteralPath $builtExe -Destination (Join-Path $stage "page2bit.exe") -Force
if ($pdfium -ne $stagedDll) {
    Copy-Item -LiteralPath $pdfium -Destination $stagedDll -Force
}
Copy-Item -LiteralPath (Join-Path $root "LICENSE") -Destination (Join-Path $stage "LICENSE") -Force

$licenses = Join-Path $stage "THIRD_PARTY_LICENSES.txt"
if (Get-Command python -ErrorAction SilentlyContinue) {
    & python (Join-Path $root "packaging\collect_rust_licenses.py") --output $licenses
} elseif (Get-Command py -ErrorAction SilentlyContinue) {
    & py -3 (Join-Path $root "packaging\collect_rust_licenses.py") --output $licenses
} else {
    throw "Python 3 not found on PATH (needed for packaging/collect_rust_licenses.py)"
}
if ($LASTEXITCODE -ne 0) { throw "collect_rust_licenses.py failed" }

# pdfium.dll is not a Cargo crate; append its BSD-3-Clause notice once.
$licenseText = Get-Content -LiteralPath $licenses -Raw -Encoding UTF8
if ($licenseText -notmatch "PDFium \(pdfium\.dll") {
    $pdfiumNotice = @"

================================================================================
PDFium (pdfium.dll, bundled next to page2bit.exe)
License: BSD-3-Clause
Source: https://pdfium.googlesource.com/pdfium/
--------------------------------------------------------------------------------
Copyright 2014 The PDFium Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

 * Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
 * Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
 * Neither the name of Google Inc. nor the names of its contributors may be
   used to endorse or promote products derived from this software without
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
"@
    Add-Content -LiteralPath $licenses -Value $pdfiumNotice -Encoding UTF8
}

# Verify staged DLL matches the verified source.
$stagedDllSha = Get-Sha256 (Join-Path $stage "pdfium.dll")
if ($stagedDllSha -ne $pdfiumSha) { throw "staged pdfium.dll SHA-256 mismatch" }

# 4. Portable zip: exactly four files at the archive root.
$zipPath = Join-Path $OutputRoot "Page2Bit-$Version-windows-x64.zip"
if (Test-Path -LiteralPath $zipPath) { Remove-Item -Force -LiteralPath $zipPath }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zipPath -CompressionLevel Optimal

# 5. NSIS installer.
$makensisExe = $null
if ($Makensis) {
    if (-not (Test-Path -LiteralPath $Makensis -PathType Leaf)) {
        throw "-Makensis was given but not found: $Makensis"
    }
    $makensisExe = (Resolve-Path -LiteralPath $Makensis).Path
} else {
    $fromPath = Get-Command makensis -ErrorAction SilentlyContinue
    if ($fromPath) {
        $makensisExe = $fromPath.Source
    } else {
        foreach ($candidate in @(
            "C:\Program Files (x86)\NSIS\makensis.exe",
            "C:\Program Files\NSIS\makensis.exe"
        )) {
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                $makensisExe = $candidate
                break
            }
        }
    }
}
if (-not $makensisExe) {
    throw "NSIS makensis.exe not found. Install NSIS 3 from https://nsis.sourceforge.io/ or pass -Makensis <path to makensis.exe>."
}

$installer = Join-Path $OutputRoot "Page2Bit_${Version}_x64-setup.exe"
if (Test-Path -LiteralPath $installer) { Remove-Item -Force -LiteralPath $installer }
$nsi = Join-Path $root "packaging\page2bit.nsi"
& $makensisExe "-DVERSION=$Version" "-DSTAGE=$stage" "-DOUTFILE=$installer" $nsi
if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
    throw "makensis did not produce $installer"
}

# 6. Summary.
Write-Host ""
Write-Host "== Outputs =="
foreach ($output in @($zipPath, $installer)) {
    $item = Get-Item -LiteralPath $output
    $sha = Get-Sha256 $output
    Write-Host ("{0}`n  size: {1} bytes`n  sha256: {2}" -f $item.FullName, $item.Length, $sha)
}
Write-Host ("stage: {0}" -f $stage)
