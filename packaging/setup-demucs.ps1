# Create the app-local Demucs environment used by "Settings -> Vocal separation".
#
#   powershell -ExecutionPolicy Bypass -File .\packaging\setup-demucs.ps1
#
# It builds %APPDATA%\HiFiPlayer\venv with --system-site-packages so the existing
# PyTorch install is reused (no 2 GB download) and the global Python is left
# untouched. The player looks for that venv automatically; no path editing needed.
# Version bounds match the in-app installer: demucs>=4.0.1,<5 and
# torch/torchaudio>=2.1,<2.9. A newer release is not installed just because it exists.
$ErrorActionPreference = 'Stop'

$venv = Join-Path $env:APPDATA 'HiFiPlayer\venv'
$python = Join-Path $venv 'Scripts\python.exe'

if (-not (Test-Path $python)) {
    Write-Host "Creating venv: $venv"
    & python -m venv --system-site-packages $venv
}

Write-Host "Checking PyTorch..."
& $python -c "import torch,torchaudio,sys; v=lambda m: tuple(int(p) for p in m.__version__.split('+')[0].split('.')[:2]); sys.exit(0 if (2,1) <= v(torch) < (2,9) and (2,1) <= v(torchaudio) < (2,9) else 1)"
if ($LASTEXITCODE -ne 0) {
    Write-Host "Installing PyTorch within the supported range..."
    & $python -m pip install --disable-pip-version-check "torch>=2.1,<2.9" "torchaudio>=2.1,<2.9"
    if ($LASTEXITCODE -ne 0) {
        throw "pip install torch failed ($LASTEXITCODE)"
    }
}

Write-Host "Installing Demucs into $venv"
& $python -m pip install --disable-pip-version-check "demucs>=4.0.1,<5"
if ($LASTEXITCODE -ne 0) {
    throw "pip install failed ($LASTEXITCODE)"
}

Write-Host "Checking PyTorch..."
& $python -c "import torch; print('torch', torch.__version__, 'cuda', torch.cuda.is_available())"

Write-Host ""
Write-Host "Done. Restart CHIFI Studio; the separation panel should show this environment."
