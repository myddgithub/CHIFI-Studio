#!/usr/bin/env bash
# Print the section of CHANGELOG.txt for one version (the release notes).
#
#   bash packaging/release-notes.sh 0.6.3 [CHANGELOG.txt]
#
# A section starts at a line holding only the version number and ends before
# the next such line. Exit status 1 when the version has no section.
set -euo pipefail

version="${1:?usage: release-notes.sh <version> [changelog]}"
changelog="${2:-CHANGELOG.txt}"

notes=$(awk -v version="$version" '
    { sub(/\r$/, "") }
    /^[0-9]+\.[0-9]+(\.[0-9]+)?$/ { inside = ($0 == version); next }
    inside && /^-+$/ { next }
    inside { print }
' "$changelog")

# Drop blank lines at both ends.
notes=$(printf '%s\n' "$notes" | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}')

if [ -z "$notes" ]; then
    echo "release-notes: no section for $version in $changelog" >&2
    exit 1
fi
printf '%s\n' "$notes"
