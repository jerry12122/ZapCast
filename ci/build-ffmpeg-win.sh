#!/usr/bin/env bash
# Cross-compile a slim LGPL FFmpeg 8.1 for Windows x64 with only what ZapCast uses:
# H.264/HEVC decoders, nvenc/amf/mf encoders, Opus (libopus) encode/decode, swscale, swresample.
# QSV is left out (it needs libvpl); on Intel the Media Foundation encoder uses the same hardware.
set -euo pipefail
OUT=${OUT:-$PWD/ffmpeg-slim}
WORK=${WORK:-$PWD/ffbuild}
HOST=x86_64-w64-mingw32
mkdir -p "$WORK" "$OUT"
cd "$WORK"
PREFIX=$WORK/deps
export PKG_CONFIG_PATH=$PREFIX/lib/pkgconfig PKG_CONFIG_LIBDIR=$PREFIX/lib/pkgconfig

git clone -q --depth 1 -b n13.0.19.0 https://github.com/FFmpeg/nv-codec-headers.git
make -C nv-codec-headers PREFIX="$PREFIX" install >/dev/null

git clone -q --depth 1 https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git amf
mkdir -p "$PREFIX/include/AMF" && cp -r amf/amf/public/include/* "$PREFIX/include/AMF/"

curl -sSL https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz | tar xz
(cd opus-1.5.2 && ./configure -q --host=$HOST --prefix="$PREFIX" --disable-shared --enable-static \
   --disable-doc --disable-extra-programs CFLAGS="-O2 -fno-stack-protector" && make -s -j"$(nproc)" && make -s install)

git clone -q --depth 1 -b n8.1 https://github.com/FFmpeg/FFmpeg.git ffmpeg
cd ffmpeg
./configure --prefix="$OUT" --target-os=mingw32 --arch=x86_64 --cross-prefix=$HOST- \
  --pkg-config=pkg-config --pkg-config-flags=--static \
  --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib -static-libgcc" \
  --enable-shared --disable-static --disable-programs --disable-doc --disable-debug \
  --disable-everything --disable-network --disable-autodetect \
  --disable-avformat --disable-avfilter --disable-avdevice \
  --enable-avcodec --enable-avutil --enable-swscale --enable-swresample \
  --enable-ffnvcodec --enable-nvenc --enable-amf --enable-mediafoundation --enable-d3d11va \
  --enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2 \
  --enable-libopus \
  --enable-decoder=h264,hevc,opus,libopus \
  --enable-encoder=h264_nvenc,hevc_nvenc,h264_amf,hevc_amf,h264_mf,hevc_mf,libopus \
  --enable-parser=h264,hevc,opus
make -s -j"$(nproc)"
make -s install
ls -la "$OUT/bin"
