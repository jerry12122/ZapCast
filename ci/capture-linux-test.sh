#!/usr/bin/env bash
# Linux capture tests against real servers, the way CI runs them:
#   X11 screen capture on Xvfb,
#   system audio from PulseAudio (a tone on the default output, a silent default input),
#   PipeWire video from a test source node (what the Wayland portal hands us).
# Needs: xvfb, pulseaudio, pulseaudio-utils, pipewire, pipewire-bin,
#        gstreamer1.0-tools, gstreamer1.0-plugins-base, gstreamer1.0-pipewire.
set -euo pipefail

XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_RUNTIME_DIR
chmod 700 "$XDG_RUNTIME_DIR"
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  pulseaudio -k 2>/dev/null || true
}
trap cleanup EXIT
t() { cargo test -p zapcast-media --lib --locked -- --nocapture "$@"; }
cargo test -p zapcast-media --lib --locked --no-run

echo "== X11"
ZAPCAST_X11_TEST=1 xvfb-run -a -s "-screen 0 1280x720x24" cargo test -p zapcast-media --lib --locked -- --nocapture x11::

echo "== PulseAudio monitor"
pulseaudio -D -n --exit-idle-time=-1 --load=module-native-protocol-unix \
  --load="module-null-sink sink_name=out" --load="module-null-sink sink_name=mic"
sleep 1
pactl set-default-sink out
pactl set-default-source mic.monitor # a silent "microphone": the test fails if we record it
ZAPCAST_PULSE_TEST=1 t loopback::
pulseaudio -k

echo "== PipeWire video"
pipewire &
pids+=($!)
sleep 1
gst-launch-1.0 -q videotestsrc is-live=true ! video/x-raw,format=BGRx,width=640,height=360,framerate=30/1 \
  ! pipewiresink mode=provide stream-properties="props,media.class=Video/Source,node.name=zapcast-test-src" &
pids+=($!)
node=""
for _ in $(seq 50); do
  node=$(pw-cli ls Node | awk '/^[[:space:]]*id [0-9]+/{gsub(",","",$2); id=$2} /node.name = "zapcast-test-src"/{print id}' | head -1)
  [ -n "$node" ] && break
  sleep 0.2
done
[ -n "$node" ] || { echo "no PipeWire test source"; exit 1; }
# No session manager here, so link the source to our stream ourselves once it appears.
(
  for _ in $(seq 100); do
    in=$(pw-link -i | grep '^zapcast_media' | head -1 || true)
    out=$(pw-link -o | grep '^zapcast-test-src:' | head -1 || true)
    if [ -n "$in" ] && [ -n "$out" ] && pw-link "$out" "$in"; then exit 0; fi
    sleep 0.1
  done
) &
pids+=($!)
ZAPCAST_PIPEWIRE_NODE=$node t pipewire_video::
