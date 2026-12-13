#!/bin/sh
# Extract the release notes body for a given version/tag (e.g. v0.5.1 or 0.5.1)
# from Keep-a-Changelog formatted CHANGELOG.md.
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "Usage: $0 <version-or-tag> [CHANGELOG.md]" >&2
  exit 1
fi

VER="${1#v}"
CHANGELOG_FILE="${2:-CHANGELOG.md}"

if [ ! -f "$CHANGELOG_FILE" ]; then
  echo "Changelog file not found: $CHANGELOG_FILE" >&2
  exit 1
fi

awk -v ver="$VER" '
  BEGIN {
    header = "## [" ver "]"
    found = 0
    in_section = 0
    count = 0
  }
  index($0, header) == 1 {
    rest = substr($0, length(header) + 1)
    if (rest == "" || substr(rest, 1, 1) == " ") {
      found = 1
      in_section = 1
      next
    }
  }
  in_section && /^## \[/ {
    in_section = 0
  }
  in_section {
    lines[++count] = $0
  }
  END {
    if (!found) {
      exit 2
    }
    start = 1
    while (start <= count && lines[start] ~ /^[[:space:]]*$/) {
      start++
    }
    end = count
    while (end >= start && lines[end] ~ /^[[:space:]]*$/) {
      end--
    }
    for (i = start; i <= end; i++) {
      print lines[i]
    }
  }
' "$CHANGELOG_FILE"
