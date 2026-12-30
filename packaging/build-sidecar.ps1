# Build the one-file Rust API sidecar for the Tauri desktop installer.
#
#   pwsh packaging/build-sidecar.ps1 -Triple x86_64-pc-windows-msvc
#   powershell -File packaging/build-sidecar.ps1 -Triple x86_64-pc-windows-gnu
#
# Requires the Rust toolchain (`cargo`/`rustc`). The output name carries the
# Rust target triple so Tauri's `bundle.externalBin` picks it up during
# `tauri build`.
param(
    [string]$Triple = "",
    [string]$OutputRoot = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
if (-not $Triple) {
    $rustc = Get-Command rustc -ErrorAction Stop
    $Triple = (& $rustc.Source -vV | Select-String '^host:' | ForEach-Object { $_.Line.Split(':')[1].Trim() })
}
if ($OutputRoot) {
    $outDir = $OutputRoot
} else {
    $outDir = Join-Path $root "desktop/src-tauri/binaries"
}
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$exeSuffix = if ($Triple -match 'windows') { ".exe" } else { "" }
$version = ""
if (Test-Path (Join-Path $root "Cargo.toml")) {
    $cargoToml = Get-Content (Join-Path $root "Cargo.toml") -Raw
    $match = [regex]::Match($cargoToml, '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
    if ($match.Success) { $version = $match.Groups[1].Value }
}
Write-Host "== sidecar Rust pdftoall $version triple $Triple =="

$cargo = Get-Command cargo -ErrorAction Stop
& $cargo.Source build --release --locked -p page2bit-core --bin pdftoall-api --target $Triple
if ($LASTEXITCODE -ne 0) { throw "cargo build of pdftoall-api failed" }

$targetBase = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$artifact = Join-Path (Join-Path (Join-Path $targetBase $Triple) "release") ("pdftoall-api" + $exeSuffix)
if (-not (Test-Path $artifact)) {
    throw "sidecar executable was not produced at $artifact"
}
$target = Join-Path $outDir ("pdftoall-api-$Triple" + $exeSuffix)
Copy-Item $artifact $target -Force
& $target --version
if ($LASTEXITCODE -ne 0) { throw "sidecar does not start" }
Write-Host "wrote $target ($((Get-Item $target).Length) bytes)"
