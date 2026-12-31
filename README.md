# CHIFI Studio

CHIFI Studio is a desktop HiFi listening and score studio (Rust + egui), version **0.6.20**. It plays local music, keeps a library, converts audio, separates vocals, draws a staff pitch band, and can force-align lyrics onto that staff.

- Windows: WASAPI shared output, optional exclusive PCM / DoP, and optional ASIO 1-bit. Releases do not include an ASIO build. The repository does not contain the Steinberg ASIO SDK. To use ASIO, obtain the SDK from Steinberg yourself, build locally, and follow Steinberg's ASIO SDK agreement. Local build notes: [ASIO-1bit.md](ASIO-1bit.md).
- macOS: Core Audio output. USB-C DAC / headphone-amp dongles can be selected by name; playback follows the file sample rate up to 384 kHz, and files above that cap are downsampled. Optional Core Audio hog mode is exclusive access to the device. DSD is converted to PCM.
- iPhone: a separate player in `ios/`. It reads one or more NAS libraries over SMB, keeps the imported library across launches with folder-tree browsing, and supports USB-C DACs up to 384 kHz, word-timed lyrics and `.iso.wv`. It does not include 拾韵. Build notes: [ios/README.md](ios/README.md).

The library folder stays `HiFiPlayer` (`%APPDATA%\HiFiPlayer` on Windows, `~/Library/Application Support/HiFiPlayer` on macOS), so an existing CHIFI Player library keeps loading.

This repository was split from the private repo [myddgithub/mypy](https://github.com/myddgithub/mypy) (path `音频播放器/hifi-player-windows` on branch `cursor/hifi-player-macos-cfd3`, [PR #3](https://github.com/myddgithub/mypy/pull/3)). It is public so GitHub Actions minutes use the **public-repository allowance**. The rest of mypy (speech and Praat scripts, notes, and the browser prototype `音频播放器/高保真音频播放器.html`) stays in that private repo. The sources are also still there; this repo is the public copy, with the project at the repository root.

## Build

Install Rust from <https://rustup.rs>. Then, in this directory:

```bash
cargo run --release
```

Windows also needs Visual Studio Build Tools (“Desktop development with C++”). macOS needs Xcode Command Line Tools (`xcode-select --install`).

Zip packages (same layout as a local release):

```powershell
# Windows PowerShell
.\packaging\pack-windows.ps1
# dist\CHIFI-Studio-<version>-windows-x64.zip
```

```bash
# macOS: this machine's chip, or both Apple Silicon and Intel
./packaging/pack-macos.sh
./packaging/pack-macos.sh --all
# dist/CHIFI-Studio-<version>-macos-arm64.zip
# dist/CHIFI-Studio-<version>-macos-x86_64.zip
```

Details: `构建说明.txt`. macOS pack and upload steps: `HANDOFF-MACOS.md`.

## Release

Ordinary pushes do not build. Pushing a `chifi-studio-v*` tag runs “CHIFI Studio Build” and publishes the GitHub Release: Windows, macOS arm64, and macOS Intel. That uses this public repo’s Actions minutes. Older `hifi-player-v*` tags still start the same build. The release does not include an ASIO zip.

- **This machine**: `gh auth login`, then `./packaging/release-local.sh` or `.\packaging\release-local.ps1`. That tags `chifi-studio-v<version>` and uploads `dist/CHIFI-*.zip`, skipping any `*-asio.zip`. Pushing that tag also starts the Actions build above. The Cargo package and the built binary are `chifi_studio`; the zip still contains `CHIFI Studio`.
- **Actions, without a new tag**: GitHub → Actions → “CHIFI Studio Build” → Run workflow. Leave “Also publish GitHub Release” off to only keep build artifacts. Turn it on to publish the zips.

License: MIT (`Cargo.toml`).
