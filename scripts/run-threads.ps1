param()

$ErrorActionPreference = "Stop"

$workspaceRoot = Split-Path -Parent $PSScriptRoot
$concatSource = Join-Path $workspaceRoot "src"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Rust Cargo is not on PATH. Install Rust 1.93 or newer, then reopen PowerShell."
}

# Close any running Concat instance gracefully first so Concat's safe-start watchdog
# does not mistake a rebuild for a GPU crash and lock itself into CPU software rendering.
$runningConcat = Get-Process -Name "concat" -ErrorAction SilentlyContinue
if ($runningConcat) {
    Write-Host "Closing existing Concat instance before rebuilding..." -ForegroundColor Yellow
    foreach ($proc in $runningConcat) {
        $null = $proc.CloseMainWindow()
    }
    $waited = 0
    while ((Get-Process -Name "concat" -ErrorAction SilentlyContinue) -and $waited -lt 2000) {
        Start-Sleep -Milliseconds 150
        $waited += 150
    }
    $stillRunning = Get-Process -Name "concat" -ErrorAction SilentlyContinue
    if ($stillRunning) {
        $stillRunning | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
    }
}
# Clear any stale startup tripwire file left by an interrupted dev run.
$startupMark = Join-Path $env:LOCALAPPDATA "app.concat.editor\startup"
if (Test-Path $startupMark) {
    Remove-Item -Force -ErrorAction SilentlyContinue $startupMark
}

Write-Host "Launching Concat (standalone Threads scraper + Edge TTS / VieNeu-TTS v3 Turbo + Frames)..." -ForegroundColor Cyan

# Keep rustc/LLVM memory usage well within Windows RAM limits when compiling the large Slint UI crate.
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_QUICK_CODEGEN_UNITS = "16"

Push-Location $concatSource
try {
    & cargo run -p concat --profile quick -j 2
    $runExitCode = $LASTEXITCODE
} finally {
    Pop-Location
}

exit $runExitCode
