#!/usr/bin/env bash
# Confirm a slim Windows FFmpeg build still contains the D3D11VA hwaccels.
# `--disable-everything` drops them unless `--enable-hwaccel=...` is set, and then
# avcodec_get_hw_config never reports D3D11VA, so the viewer silently stays on software decode.
set -euo pipefail
ROOT=${1:-${OUT:-$PWD/ffmpeg-slim}}
shopt -s nullglob
dlls=("$ROOT"/bin/avcodec-*.dll "$ROOT"/bin/avcodec.dll)
if [[ ${#dlls[@]} -eq 0 ]]; then
  echo "no avcodec DLL under $ROOT/bin" >&2
  exit 1
fi
dll=${dlls[0]}
missing=0
for name in h264_d3d11va h264_d3d11va2 hevc_d3d11va hevc_d3d11va2; do
  if grep -a -q "$name" "$dll"; then
    echo "found $name in $(basename "$dll")"
  else
    echo "missing hwaccel $name in $dll" >&2
    missing=1
  fi
done
exit "$missing"
