param(
    [int]$Port = 8765
)

$ErrorActionPreference = "Stop"

$workspaceRoot = Split-Path -Parent $PSScriptRoot
$venvDir = Join-Path $workspaceRoot ".venv-vieneu"
$venvPython = Join-Path $venvDir "Scripts\python.exe"
$serverScript = Join-Path $PSScriptRoot "vieneu-server.py"

function Find-Python {
    # Prefer Python 3.12 / 3.11 / 3.10 first (best wheel compatibility for onnxruntime/vieneu),
    # then fall back to whatever python is on PATH.
    if (Get-Command py -ErrorAction SilentlyContinue) {
        foreach ($ver in @("-3.12", "-3.11", "-3.10", "-3.13")) {
            try {
                $path = & py $ver -c "import sys; print(sys.executable)" 2>$null
                if ($LASTEXITCODE -eq 0 -and $path) {
                    return $path.Trim()
                }
            } catch {}
        }
    }
    $cmd = Get-Command python -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    throw "Python was not found on PATH. Install Python 3.11 or 3.12 and try again."
}

if (-not (Test-Path $venvPython)) {
    $basePython = Find-Python
    Write-Host "Creating isolated VieNeu-TTS virtual environment using $basePython ..." -ForegroundColor Cyan
    & $basePython -m venv $venvDir
    if ($LASTEXITCODE -ne 0) { throw "Failed to create virtual environment." }

    Write-Host "Installing vieneu (VieNeu-TTS v3 Turbo)..." -ForegroundColor Cyan
    & $venvPython -m pip install --upgrade pip
    & $venvPython -m pip install vieneu
    if ($LASTEXITCODE -ne 0) {
        throw "Could not install 'vieneu'. If you are on Python 3.14, install Python 3.12 and re-run Start-VieNeu.cmd."
    }
}

$env:VIENEU_PORT = "$Port"
Write-Host "Starting VieNeu-TTS v3 Turbo local server at http://127.0.0.1:$Port ..." -ForegroundColor Green
& $venvPython $serverScript
exit $LASTEXITCODE
