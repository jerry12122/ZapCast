#!/usr/bin/env bash
# Builds libzapcast_android.so (casting from a browser) into app/src/main/jniLibs. The app also builds and
# runs without it, but then has no QR code to scan.
# Needs Rust, `rustup target add` for the targets below, and ANDROID_NDK_HOME.
set -euo pipefail
cd "$(dirname "$0")"
bin=$(ls -d "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin | head -1)
exe= cmd=
if [ -e "$bin/clang.exe" ]; then exe=.exe cmd=.cmd; fi
for t in ${TARGETS:-armv7-linux-androideabi:armeabi-v7a aarch64-linux-android:arm64-v8a x86_64-linux-android:x86_64 i686-linux-android:x86}; do
  rust=${t%:*} abi=${t#*:}
  # minSdk
  cc=$bin/${rust/armv7-/armv7a-}28-clang$cmd
  var=${rust//-/_}
  export "CC_$var=$cc" "AR_$var=$bin/llvm-ar$exe" "CARGO_TARGET_${var^^}_LINKER=$cc"
  # Phones with 16 KB pages refuse a library aligned for less.
  RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C strip=symbols" \
    cargo build --release --locked -p zapcast-android --target "$rust" --manifest-path ../../Cargo.toml
  mkdir -p "app/src/main/jniLibs/$abi"
  cp "${CARGO_TARGET_DIR:-../../target}/$rust/release/libzapcast_android.so" "app/src/main/jniLibs/$abi/"
done
