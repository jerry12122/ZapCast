#!/bin/sh
# Checks installer/zapcast-launcher.sh with stand-ins for zapcast-bin:
# it starts the program normally, and explains a missing FFmpeg instead of failing silently.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cp "$root/installer/zapcast-launcher.sh" "$dir/zapcast"
chmod +x "$dir/zapcast"
unset DISPLAY WAYLAND_DISPLAY || true
fail() { echo "FAIL: $*" >&2; exit 1; }

# 1. Libraries present: the launcher hands over to zapcast-bin with the arguments.
cat > "$dir/zapcast-bin" <<'BIN'
#!/bin/sh
[ "${1:-}" = --version ] && { echo "ZapCast test"; exit 0; }
echo "ran $*"
BIN
chmod +x "$dir/zapcast-bin"
out=$(LANG=C "$dir/zapcast" a b) || fail "normal start exited non-zero"
[ "$out" = "ran a b" ] || fail "normal start printed '$out'"

# 2. FFmpeg missing: exit 1 and name the library and the fix, in the system language.
cat > "$dir/zapcast-bin" <<'BIN'
#!/bin/sh
echo "zapcast-bin: error while loading shared libraries: libavcodec.so.60: cannot open shared object file: No such file or directory" >&2
exit 127
BIN
chmod +x "$dir/zapcast-bin"
set +e
err=$(LANG=C "$dir/zapcast" 2>&1 >/dev/null); code=$?
set -e
[ "$code" = 1 ] || fail "missing FFmpeg exited $code"
case "$err" in *"ZapCast needs FFmpeg"*libavcodec.so.60*) ;; *) fail "English message was: $err" ;; esac
err=$(LANG=zh_TW.UTF-8 "$dir/zapcast" 2>&1 >/dev/null || true)
case "$err" in *"ZapCast 需要 FFmpeg"*libavcodec.so.60*) ;; *) fail "zh-TW message was: $err" ;; esac
err=$(LANG=zh_CN.UTF-8 "$dir/zapcast" 2>&1 >/dev/null || true)
case "$err" in *"这台电脑缺少这些库"*) ;; *) fail "zh-CN message was: $err" ;; esac

# 3. Some other failure: no FFmpeg message, the program's own exit code comes through.
cat > "$dir/zapcast-bin" <<'BIN'
#!/bin/sh
echo "boom" >&2
exit 3
BIN
chmod +x "$dir/zapcast-bin"
set +e
err=$(LANG=C "$dir/zapcast" 2>&1 >/dev/null); code=$?
set -e
[ "$code" = 3 ] || fail "other failure exited $code"
case "$err" in *FFmpeg*) fail "other failure mentioned FFmpeg: $err" ;; esac

echo "launcher tests passed"
