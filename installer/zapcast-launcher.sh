#!/bin/sh
# ZapCast launcher for the macOS and Linux packages, shipped as `zapcast` next to
# the real program `zapcast-bin`.
#
# zapcast-bin links FFmpeg's libraries, so without FFmpeg the system refuses to
# start it and nothing appears on screen. This script tries it first and, when the
# libraries are missing, says what to install (a dialog where one is available, and
# always on the terminal) instead of failing silently.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
bin="$here/zapcast-bin"

if err=$("$bin" --version 2>&1 >/dev/null); then
    exec "$bin" "$@"
fi
case "$err" in
    *"Library not loaded"* | *"shared libraries"* | *"cannot open shared object"*) ;;
    *) exec "$bin" "$@" ;; # Not a missing library: let the program report it.
esac

os=$(uname -s)
lang="${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}"
if [ -z "$lang" ] && [ "$os" = Darwin ]; then
    lang=$(defaults read -g AppleLocale 2>/dev/null)
fi
case "$lang" in
    zh_CN* | zh-CN* | zh_SG* | zh-Hans* | zh_Hans*) ui=zh-CN ;;
    zh*) ui=zh-TW ;;
    *) ui=en ;;
esac

if [ "$os" = Darwin ]; then
    cmd="brew install ffmpeg@8"
    case "$ui" in
        zh-TW) title="ZapCast 需要 FFmpeg"
            msg="ZapCast 要用 FFmpeg 8 處理畫面和聲音，這台 Mac 還沒有裝。

請打開「終端機」執行：
$cmd

還沒有 Homebrew 的話，先照 https://brew.sh 首頁的指令安裝。裝好後再打開 ZapCast。"
            copy="複製指令"; ok="好" ;;
        zh-CN) title="ZapCast 需要 FFmpeg"
            msg="ZapCast 要用 FFmpeg 8 处理画面和声音，这台 Mac 还没有装。

请打开“终端”运行：
$cmd

还没有 Homebrew 的话，先按 https://brew.sh 首页的命令安装。装好后再打开 ZapCast。"
            copy="复制命令"; ok="好" ;;
        *) title="ZapCast needs FFmpeg"
            msg="ZapCast uses FFmpeg 8 for picture and sound, and it isn't installed on this Mac.

Open Terminal and run:
$cmd

If you don't have Homebrew yet, install it first with the command on https://brew.sh. Then open ZapCast again."
            copy="Copy command"; ok="OK" ;;
    esac
    printf '%s\n\n%s\n' "$title" "$msg" >&2
    esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
    answer=$(osascript -e "button returned of (display dialog \"$(esc "$msg")\" with title \"$(esc "$title")\" buttons {\"$(esc "$copy")\", \"$(esc "$ok")\"} default button 2 with icon caution)" 2>/dev/null)
    if [ "$answer" = "$copy" ]; then
        printf '%s' "$cmd" | pbcopy
    fi
    exit 1
fi

# Linux: name the libraries the system couldn't find, and the usual install command.
missing=$(ldd "$bin" 2>/dev/null | awk '/not found/ {print $1}' | tr '\n' ' ')
[ -n "$missing" ] || missing=$(printf '%s' "$err" | sed -n 's/.*shared libraries: \([^:]*\):.*/\1/p')
if command -v apt-get >/dev/null 2>&1; then
    cmd="sudo apt install ffmpeg"
elif command -v dnf >/dev/null 2>&1; then
    cmd="sudo dnf install ffmpeg-free"
elif command -v pacman >/dev/null 2>&1; then
    cmd="sudo pacman -S ffmpeg"
else
    cmd=""
fi
case "$ui" in
    zh-TW) title="ZapCast 需要 FFmpeg"
        msg="ZapCast 要用 FFmpeg 處理畫面和聲音，這台電腦缺少這些函式庫：
$missing"
        [ -n "$cmd" ] && msg="$msg

請在終端機執行：
$cmd

裝好後再打開 ZapCast。這個版本是在 Ubuntu 24.04 上編譯的，其他發行版的 FFmpeg 版本不同時可能還是開不起來。" ;;
    zh-CN) title="ZapCast 需要 FFmpeg"
        msg="ZapCast 要用 FFmpeg 处理画面和声音，这台电脑缺少这些库：
$missing"
        [ -n "$cmd" ] && msg="$msg

请在终端运行：
$cmd

装好后再打开 ZapCast。这个版本是在 Ubuntu 24.04 上编译的，其他发行版的 FFmpeg 版本不同时可能还是打不开。" ;;
    *) title="ZapCast needs FFmpeg"
        msg="ZapCast uses FFmpeg for picture and sound, and this computer is missing these libraries:
$missing"
        [ -n "$cmd" ] && msg="$msg

Run this in a terminal:
$cmd

Then open ZapCast again. This build is made on Ubuntu 24.04; other distributions with a different FFmpeg version may still not start it." ;;
esac
printf '%s\n\n%s\n' "$title" "$msg" >&2
if [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title="$title" --text="$msg" --no-markup 2>/dev/null
    elif command -v kdialog >/dev/null 2>&1; then
        kdialog --title "$title" --error "$msg" 2>/dev/null
    elif command -v notify-send >/dev/null 2>&1; then
        notify-send -u critical "$title" "$msg" 2>/dev/null
    elif command -v xmessage >/dev/null 2>&1; then
        printf '%s\n\n%s\n' "$title" "$msg" | xmessage -center -file - 2>/dev/null
    fi
fi
exit 1
