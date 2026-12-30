# Build the native Rust Windows executable and zip it.
#
#   pwsh packaging/build-windows.ps1 -Version 0.1.43
#   pwsh packaging/build-windows.ps1 -Version 0.1.43 -OutputRoot "$env:TEMP\pdftoall-build"
#   powershell -File packaging/build-windows.ps1 -Version 0.1.43 -Triple x86_64-pc-windows-gnu
#
# Requires Rust (cargo/rustc) and Python 3 (for the license text collector).
param(
    [string]$Version = "0.1.1",
    [string]$Arch = "x64",
    [string]$OutputRoot = "",
    [string]$Triple = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
if (-not $OutputRoot) { $OutputRoot = $root }
$OutputRoot = (Resolve-Path -LiteralPath (New-Item -ItemType Directory -Force -Path $OutputRoot)).Path
$buildDir = Join-Path $OutputRoot "build"
$distDir = Join-Path $OutputRoot "dist"
$packageDir = Join-Path $distDir "packages"
$appDir = Join-Path $distDir "pdftoall"
$exe = Join-Path $appDir "pdftoall.exe"

if (-not $Triple) {
    $rustc = Get-Command rustc -ErrorAction Stop
    $Triple = (& $rustc.Source -vV | Select-String '^host:' | ForEach-Object { $_.Line.Split(':')[1].Trim() })
}
$exeSuffix = if ($Triple -match 'windows') { ".exe" } else { "" }

Write-Host "== version $Version, $Arch, $Triple =="
Remove-Item -Recurse -Force $appDir, (Join-Path $buildDir "smoke") -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $packageDir, $appDir | Out-Null

$cargo = Get-Command cargo -ErrorAction Stop
& $cargo.Source build --release --locked -p page2bit-cli --bin pdftoall --target $Triple
if ($LASTEXITCODE -ne 0) { throw "cargo build of pdftoall failed" }

$targetBase = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$artifact = Join-Path (Join-Path (Join-Path $targetBase $Triple) "release") ("pdftoall" + $exeSuffix)
if (-not (Test-Path $artifact)) { throw "cargo did not produce $artifact" }
$artifactExe = Join-Path $appDir ("pdftoall" + $exeSuffix)
Copy-Item $artifact $artifactExe -Force
if ($exeSuffix -ne ".exe") {
    Copy-Item $artifactExe $exe -Force
}

Write-Host "== smoke test =="
$versionText = & $exe --version
if ($LASTEXITCODE -ne 0) { throw "native binary does not start" }
if ($versionText -notmatch [regex]::Escape($Version)) {
    throw "binary version mismatch: got '$versionText', expected $Version"
}
Write-Host $versionText
& $exe info docs/desktop.png | Out-Null
if ($LASTEXITCODE -ne 0) { throw "binary cannot inspect an image" }

$smoke = Join-Path $buildDir "smoke"
New-Item -ItemType Directory -Force -Path $smoke | Out-Null
# `-e native` embeds the image without needing the UniDoc engine pack; PDFs
# and OCR use UniDoc (install the pack in Page2Bit or provide UNIDOC_ENGINE_BIN).
& $exe convert docs/desktop.png -e native -o $smoke
if ($LASTEXITCODE -ne 0) { throw "native binary cannot convert an image" }
foreach ($fmt in @("docx", "pptx", "xlsx", "md")) {
    $produced = Join-Path $smoke "desktop.$fmt"
    if (-not (Test-Path $produced) -or (Get-Item $produced).Length -lt 1000) {
        throw "smoke conversion did not produce $fmt"
    }
}
Write-Host "smoke conversion ok (docx, pptx, xlsx, md)"

Write-Host "== API smoke test =="
$servePort = 18765
$serve = Start-Process -FilePath $exe -ArgumentList @("serve", "--port", "$servePort") -PassThru -WindowStyle Hidden
try {
    $healthy = $false
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        try {
            $health = Invoke-RestMethod -Uri "http://127.0.0.1:$servePort/health" -TimeoutSec 1
            if ($health.status -eq "ok") { $healthy = $true; break }
        } catch { }
        Start-Sleep -Milliseconds 250
    }
    if (-not $healthy) { throw "API server did not answer /health on port $servePort" }
} finally {
    if ($serve -and -not $serve.HasExited) { Stop-Process -Id $serve.Id -Force -ErrorAction SilentlyContinue }
}
Write-Host "API smoke ok (pdftoall serve -> /health)"

Copy-Item (Join-Path $root "packaging/WINDOWS-README.txt") (Join-Path $appDir "README.txt")
Copy-Item (Join-Path $root "LICENSE") (Join-Path $appDir "LICENSE")
& python (Join-Path $root "packaging/collect_rust_licenses.py") --output (Join-Path $appDir "THIRD_PARTY_LICENSES.txt")
if ($LASTEXITCODE -ne 0) { throw "license collection failed" }

Write-Host "== archive =="
$zip = Join-Path $packageDir "pdftoall-$Version-windows-$Arch.zip"
Compress-Archive -Path $appDir -DestinationPath $zip -Force
Get-ChildItem $packageDir | Format-Table Name, Length
