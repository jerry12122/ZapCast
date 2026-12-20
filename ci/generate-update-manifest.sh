#!/usr/bin/env bash
# Generate update/stable.json or update/prerelease.json from release artifacts
# and SHA256SUMS.txt. The JSON schema matches crates/zapcast-core/src/update.rs.
#
# Usage:
#   ci/generate-update-manifest.sh <stable|prerelease> <version> <artifact-dir> [sha256sums] [output]
#
# Environment:
#   GITHUB_REPOSITORY  owner/repo for download URLs (default jerry12122/ZapCast)
#   PUBLISHED          YYYY-MM-DD (default: today UTC)
#   MIN_PROTO          protocol major the new build requires (default 1)
set -euo pipefail

usage() {
  echo "Usage: $0 <stable|prerelease> <version> <artifact-dir> [sha256sums] [output]" >&2
  exit 2
}

if [[ $# -lt 3 || $# -gt 5 ]]; then
  usage
fi

channel=$1
version=$2
artifact_dir=$3
sums=${4:-"$artifact_dir/SHA256SUMS.txt"}
output=${5:-"update/${channel}.json"}

case "$channel" in
  stable | prerelease) ;;
  *)
    echo "channel must be stable or prerelease, got '$channel'" >&2
    exit 2
    ;;
esac

if [[ ! $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "version must be plain major.minor.patch, got '$version'" >&2
  exit 2
fi

if [[ ! -d $artifact_dir ]]; then
  echo "artifact directory not found: $artifact_dir" >&2
  exit 1
fi
if [[ ! -f $sums ]]; then
  echo "SHA256SUMS file not found: $sums" >&2
  exit 1
fi

repo=${GITHUB_REPOSITORY:-jerry12122/ZapCast}
published=${PUBLISHED:-$(date -u +%Y-%m-%d)}
min_proto=${MIN_PROTO:-1}

if [[ ! $published =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
  echo "PUBLISHED must be YYYY-MM-DD, got '$published'" >&2
  exit 2
fi
if [[ ! $min_proto =~ ^[1-9][0-9]*$ ]]; then
  echo "MIN_PROTO must be a positive integer, got '$min_proto'" >&2
  exit 2
fi

msi="ZapCast-${version}-windows-x64.msi"
linux="ZapCast-${version}-linux-x64.tar.gz"
macos="ZapCast-${version}-macos-arm64.tar.gz"

for name in "$msi" "$linux" "$macos"; do
  if [[ ! -f $artifact_dir/$name ]]; then
    echo "missing release artifact: $artifact_dir/$name" >&2
    exit 1
  fi
done

# Resolve a SHA-256 from SHA256SUMS.txt (sha256sum format: "<hex>  <name>").
hash_from_sums() {
  local want=$1
  local line hash name
  while IFS= read -r line || [[ -n $line ]]; do
    [[ -z $line ]] && continue
    hash=${line%% *}
    name=${line#* }
    name=${name#"${name%%[![:space:]]*}"}
    name=${name#\*}
    if [[ $name == "$want" || $name == *"/$want" ]]; then
      printf '%s\n' "$hash"
      return 0
    fi
  done <"$sums"
  return 1
}

verify_artifact() {
  local name=$1
  local expected actual
  if ! expected=$(hash_from_sums "$name"); then
    echo "SHA256SUMS.txt has no entry for $name" >&2
    exit 1
  fi
  expected=$(printf '%s' "$expected" | tr '[:upper:]' '[:lower:]')
  if [[ ! $expected =~ ^[0-9a-f]{64}$ ]]; then
    echo "invalid SHA-256 for $name: $expected" >&2
    exit 1
  fi
  actual=$(sha256sum "$artifact_dir/$name" | awk '{print $1}')
  if [[ $actual != "$expected" ]]; then
    echo "SHA-256 mismatch for $name: file $actual, SHA256SUMS $expected" >&2
    exit 1
  fi
  printf '%s\n' "$expected"
}

msi_sha=$(verify_artifact "$msi")
linux_sha=$(verify_artifact "$linux")
macos_sha=$(verify_artifact "$macos")
msi_size=$(wc -c <"$artifact_dir/$msi" | tr -d '[:space:]')

notes_url="https://github.com/${repo}/releases/tag/v${version}"
base_url="https://github.com/${repo}/releases/download/v${version}"

mkdir -p "$(dirname "$output")"

# Keep key order stable: the minisign signature covers the exact bytes.
python3 - "$output" "$version" "$published" "$notes_url" "$min_proto" \
  "$base_url/$msi" "$msi_sha" "$msi_size" \
  "$base_url/$linux" "$linux_sha" \
  "$base_url/$macos" "$macos_sha" <<'PY'
import json
import sys

(
    output,
    version,
    published,
    notes_url,
    min_proto,
    msi_url,
    msi_sha,
    msi_size,
    linux_url,
    linux_sha,
    macos_url,
    macos_sha,
) = sys.argv[1:]

manifest = {
    "version": version,
    "published": published,
    "notes_url": notes_url,
    "min_proto": int(min_proto),
    "assets": {
        "windows-x64-msi": {
            "url": msi_url,
            "sha256": msi_sha,
            "size": int(msi_size),
            "min_os": "10.0.18362",
            "installer": "msi",
        },
        "linux-x64-tar": {
            "url": linux_url,
            "sha256": linux_sha,
            "installer": "tar",
        },
        "macos-arm64": {
            "url": macos_url,
            "sha256": macos_sha,
            "min_os": "12.3",
            "installer": "tar",
        },
    },
}

with open(output, "w", encoding="utf-8") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
PY

echo "wrote $output"
