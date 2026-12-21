#!/usr/bin/env bash
# Create/update a GitHub Release from local dist/*.zip.
# Pushing chifi-studio-v* also starts the public-repo Actions build
# (Windows, macOS arm64 and Intel) and publishes that Release.
# ASIO zips stay local and are not uploaded.
#   ./packaging/pack-macos.sh
#   ./packaging/release-local.sh
#   ./packaging/release-local.sh chifi-studio-v0.6.7

set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

REPO="${REPO:-myddgithub/CHIFI-Studio}"
ver=$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -1)
ver=${ver:-0.0.0}
TAG="${1:-chifi-studio-v${ver}}"

shopt -s nullglob
zips=()
for zip in dist/CHIFI-*.zip dist/HiFiPlayer-*.zip; do
  case "$zip" in
    *-asio.zip) echo "==> skipping $zip; ASIO zips are not published" ;;
    *) zips+=("$zip") ;;
  esac
done
if [[ ${#zips[@]} -eq 0 ]]; then
  echo "No dist/CHIFI-*.zip — run ./packaging/pack-macos.sh (or pack-windows) first" >&2
  exit 1
fi

echo "==> tag $TAG"
if ! git rev-parse "$TAG" >/dev/null 2>&1; then
  git tag -a "$TAG" -m "CHIFI Studio ${ver} (local release)"
fi
git push origin "$TAG" || true

notes_args=(--generate-notes)
if [[ -f CHANGELOG.txt ]]; then
  notes_args=(--notes-file CHANGELOG.txt)
fi

if [[ "$TAG" == chifi-studio-v* ]]; then
  title_ver="${TAG#chifi-studio-v}"
elif [[ "$TAG" == hifi-player-v* ]]; then
  title_ver="${TAG#hifi-player-v}"
else
  title_ver="$ver"
fi
TITLE="CHIFI Studio ${title_ver}"

echo "==> assets: ${zips[*]}"
if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
  echo "==> release exists — uploading / replacing assets"
  gh release upload "$TAG" --repo "$REPO" --clobber "${zips[@]}"
  gh release edit "$TAG" --repo "$REPO" --title "$TITLE"
else
  echo "==> creating release"
  gh release create "$TAG" --repo "$REPO" --title "$TITLE" --verify-tag "${notes_args[@]}" "${zips[@]}"
fi

echo "==> OK  https://github.com/${REPO}/releases/tag/${TAG}"
