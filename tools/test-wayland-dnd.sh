#!/bin/sh
# End-to-end Wayland drag-and-drop test in a nested, headless KWin with a private D-Bus.
# A probe client starts a real drag (fake-input button press) carrying the given files and
# drops them on the app; the app saves a screenshot once the files have loaded.
# Usage: tools/test-wayland-dnd.sh out.png file...
set -eu
out=$(realpath -m "$1"); shift
[ $# -gt 0 ] || { echo "usage: $0 out.png file..." >&2; exit 2; }
cd "$(dirname "$0")/.."
cargo build --example dnd_probe
cargo build
work=$(mktemp -d -p "${XDG_CACHE_HOME:-$HOME/.cache}" lunatic-dnd.XXXXXX)
[ -n "${KEEP_WORK:-}" ] || trap 'rm -rf "$work"' EXIT
files=""
for f in "$@"; do files="$files '$(realpath "$f")'"; done
cat > "$work/session.sh" <<SESSION
#!/bin/sh
unset DISPLAY
# Software GL (Mesa llvmpipe), matching the compositor.
export WGPU_BACKEND=opengl LIBGL_ALWAYS_SOFTWARE=1 __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json
LUNATIC_SCREENSHOT='$out' LUNATIC_SCREENSHOT_AFTER_LOADS=$# LUNATIC_SCREENSHOT_FRAMES=5 \
  timeout 60 ./target/debug/lunatic-sprites > '$work/app.log' 2>&1 &
app=\$!
sleep 4
timeout 60 ./target/debug/examples/dnd_probe 1600 1000 $files > '$work/probe.log' 2>&1
echo "probe exit \$?" >> '$work/probe.log'
wait \$app
SESSION
chmod +x "$work/session.sh"
# Everything on Mesa's software GL: nested KWin can crash in proprietary GPU drivers.
LIBGL_ALWAYS_SOFTWARE=1 __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json \
  dbus-run-session -- kwin_wayland --virtual --width 1600 --height 1000 \
  --socket "lunatic-dnd-$$" --exit-with-session "$work/session.sh" > "$work/kwin.log" 2>&1 || true
cat "$work/probe.log" "$work/app.log"
grep -q "probe exit 0" "$work/probe.log" && [ -f "$out" ] && echo "PASS: screenshot at $out"
