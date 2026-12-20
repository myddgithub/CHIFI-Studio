# Build and run the native tests of the ASIO DSD path with MSVC.
#
#   pwsh native\tests\run-native-tests.ps1
#
# 1. dsd_queue_stress   the lock-free queue under AddressSanitizer
# 2. shim_fake_driver   asio_dsd_shim.cpp against a simulated driver; needs the
#                       ASIO SDK headers (CPAL_ASIO_DIR). Skipped without them.
#
# Neither needs a DAC. They do not replace a listening test on real hardware.
param(
    # Seconds of simulated playback per sample type.
    [int]$Seconds = 12,
    [string]$AsioSdk = $env:CPAL_ASIO_DIR
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$Out = Join-Path $Root "target\native-tests"
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) { throw "vswhere.exe not found: install the MSVC build tools" }
$vs = & $vswhere -latest -products * -property installationPath
$vcvars = Join-Path $vs "VC\Auxiliary\Build\vcvars64.bat"
if (-not (Test-Path $vcvars)) { throw "vcvars64.bat not found under $vs" }

function Invoke-Msvc([string]$Line) {
    cmd /c "`"$vcvars`" >nul 2>&1 && cd /d `"$Out`" && $Line"
    if ($LASTEXITCODE -ne 0) { throw "failed: $Line" }
}

$native = Join-Path $Root "native"

Write-Host "==> dsd_queue_stress (AddressSanitizer)"
Invoke-Msvc "cl /nologo /std:c++17 /EHsc /O1 /Zi /fsanitize=address /I `"$native`" `"$native\tests\dsd_queue_stress.cpp`" /Fe:dsd_queue_stress.exe >nul"
Invoke-Msvc "dsd_queue_stress.exe"

if (-not $AsioSdk -or -not (Test-Path (Join-Path $AsioSdk "common\asio.h"))) {
    Write-Host "==> shim_fake_driver skipped: set CPAL_ASIO_DIR to the ASIO SDK folder"
    exit 0
}

Write-Host "==> shim_fake_driver"
$flags = "/nologo /std:c++17 /EHsc /O2 /utf-8 /UUNICODE /U_UNICODE /DHIFI_ASIO_NATIVE_SDK /DHIFI_HAS_LOAD_ASIO_DRIVER"
$inc = "/I `"$native`" /I `"$AsioSdk\common`" /I `"$AsioSdk\host`" /I `"$AsioSdk\host\pc`""
Invoke-Msvc "cl $flags $inc `"$native\tests\shim_fake_driver.cpp`" `"$native\asio_dsd_shim.cpp`" /Fe:shim_fake_driver.exe winmm.lib advapi32.lib user32.lib >nul"
Invoke-Msvc "shim_fake_driver.exe all $Seconds"
