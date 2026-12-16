#!/usr/bin/env bash
# Native Wayland smoke check for the GUI.
#
# Starts a private timetrack-service, seeds data via the CLI, and launches
# timetrack-gui on Wayland — either a headless Sway compositor (default when
# `sway` is installed, e.g. CI; advertises `wl_seat` + `xdg_wm_base` for
# gpui_platform_linux) or an active Wayland session when
# `TT_USE_SESSION_WAYLAND=1`. Xvfb/X11/XTest/ImageMagick are never used.
#
# In containers without Sway or a display server, setting
# `TT_ALLOW_HEADLESS=1` still exercises startup, service IPC, live push
# updates across theme modes, and clean shutdown via GPUI's headless backend.
#
# Build first (release or debug):
#   cargo build --release --package timetrack-gui --package timetrack-service --package timetrack-cli
set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
if [ -n "${TT_GUI_BIN_DIR:-}" ]; then
  BIN="$TT_GUI_BIN_DIR"
elif [ -x "$ROOT/target/release/timetrack-gui" ]; then
  BIN="$ROOT/target/release"
elif [ -x "$ROOT/target/debug/timetrack-gui" ]; then
  BIN="$ROOT/target/debug"
else
  echo "missing timetrack-gui in target/release or target/debug -- build timetrack-gui, timetrack-service, and timetrack-cli first" >&2
  exit 2
fi

GUI="$BIN/timetrack-gui"
SVC="$BIN/timetrack-service"
CLI="$BIN/timetrack"

for f in "$GUI" "$SVC" "$CLI"; do
  [ -x "$f" ] || {
    echo "missing $f -- build timetrack-gui, timetrack-service, and timetrack-cli first" >&2
    exit 2
  }
done

WORK=$(mktemp -d "${TMPDIR:-/tmp}/tt-gui-wayland.XXXXXX")
STORE="$WORK/store.json"
GUI_PID=""
SVC_PID=""
COMPOSITOR_PID=""
SWAY_IPC=""

pass=0
fail=0
SWAY_MODE=0
SEED_ENTRIES=2
SEED_TOTAL_MS=4500000
ok()  { pass=$((pass+1)); printf '  ok    %s\n' "$1"; }
bad() { fail=$((fail+1)); printf '  FAIL  %s\n' "$1"; [ $# -gt 1 ] && printf '        %s\n' "$2"; return 0; }
check() { # check <desc> <expected> <actual>
  if [ "$2" = "$3" ]; then ok "$1"; else bad "$1" "expected [$2] got [$3]"; fi
}
contains() { # contains <desc> <needle> <haystack>
  if [ -z "$2" ]; then
    bad "$1" "test bug: an empty needle would pass vacuously"
    return 0
  fi
  case "$3" in *"$2"*) ok "$1";; *) bad "$1" "expected [$2] in [$(printf '%s' "$3" | head -3)]";; esac
}

snapshot_revision() {
  "$CLI" snapshot 2>/dev/null | sed -nE 's/.*"revision":([0-9]+).*/\1/p' | head -1
}

wait_gui_snapshot() { # wait_gui_snapshot <label> <log> <entries> <total_ms>
  local label="$1" log="$2" entries="$3" total_ms="$4" rev
  rev=$(snapshot_revision)
  if [ -z "$rev" ]; then
    bad "$label" "CLI snapshot gave no revision"
    return 0
  fi
  for _ in $(seq 1 60); do
    if grep -qE "^timetrack-gui: snapshot revision=$rev entries=$entries total_entries=$entries week_total_ms=[0-9]+ total_ms=$total_ms projects=[0-9]+$" "$log" 2>/dev/null; then
      ok "$label (revision $rev, $entries entries, ${total_ms}ms)"
      return 0
    fi
    if [ -n "${GUI_PID:-}" ] && ! kill -0 "$GUI_PID" 2>/dev/null; then
      break
    fi
    sleep 0.2
  done
  bad "$label" "no GUI snapshot trace for revision=$rev entries=$entries total_ms=$total_ms; tail: $(tail -5 "$log" 2>/dev/null)"
}

cleanup() {
  [ -n "${GUI_PID:-}" ] && kill "$GUI_PID" 2>/dev/null || true
  [ -n "${SVC_PID:-}" ] && kill "$SVC_PID" 2>/dev/null || true
  [ -n "${COMPOSITOR_PID:-}" ] && kill "$COMPOSITOR_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  if [ "$fail" -gt 0 ] && [ -n "${TT_SMOKE_ARTIFACTS:-}" ]; then
    mkdir -p "$TT_SMOKE_ARTIFACTS"
    cp "$WORK"/*.log "$TT_SMOKE_ARTIFACTS"/ 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

MODE=""
if command -v sway >/dev/null 2>&1 && [ "${TT_USE_SESSION_WAYLAND:-0}" != "1" ]; then
  WL_RUNTIME="$WORK/xdg-runtime"
  mkdir -p -m 0700 "$WL_RUNTIME"
  SWAY_IPC="$WORK/sway-ipc.sock"
  cat >"$WORK/sway.conf" <<'EOF'
output HEADLESS-1 resolution 1280x900
default_border none
EOF

  # Run headless Sway with pixman renderer and no libinput hardware so CI runners
  # get a working wl_seat (`seat0`) and virtual output without a GPU or X11.
  XDG_RUNTIME_DIR="$WL_RUNTIME" \
    WLR_BACKENDS=headless \
    WLR_RENDERER=pixman \
    WLR_LIBINPUT_NO_DEVICES=1 \
    SWAYSOCK="$SWAY_IPC" \
    sway --unsupported-gpu -c "$WORK/sway.conf" >"$WORK/sway.log" 2>&1 &
  COMPOSITOR_PID=$!

  WL_SOCKET=""
  for _ in $(seq 1 30); do
    for sock in "$WL_RUNTIME"/wayland-*; do
      if [ -S "$sock" ]; then
        WL_SOCKET=$(basename "$sock")
        break
      fi
    done
    [ -n "$WL_SOCKET" ] && break
    if ! kill -0 "$COMPOSITOR_PID" 2>/dev/null; then
      break
    fi
    sleep 0.5
  done
  if [ -z "$WL_SOCKET" ]; then
    echo "headless Sway failed to bind Wayland socket:" >&2
    cat "$WORK/sway.log" >&2 || true
    exit 1
  fi
  export XDG_RUNTIME_DIR="$WL_RUNTIME"
  export WAYLAND_DISPLAY="$WL_SOCKET"
  export SWAYSOCK="$SWAY_IPC"
  export XDG_SESSION_TYPE=wayland
  export DISPLAY=""
  unset GPUI_HEADLESS || true
  MODE="wayland"
  SWAY_MODE=1

  if command -v swaymsg >/dev/null 2>&1 && [ -S "$SWAYSOCK" ]; then
    SEATS=$(swaymsg -s "$SWAYSOCK" -t get_seats 2>/dev/null || true)
    contains "headless sway provides wl_seat (seat0)" "seat0" "$SEATS"
    OUTPUTS=$(swaymsg -s "$SWAYSOCK" -t get_outputs 2>/dev/null || true)
    contains "headless sway provides virtual output" "HEADLESS-1" "$OUTPUTS"
  else
    bad "headless sway exposes its IPC socket and swaymsg" "swaymsg missing or $SWAYSOCK absent"
  fi
elif [ -n "${WAYLAND_DISPLAY:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ] && [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
  export XDG_SESSION_TYPE=wayland
  export DISPLAY=""
  unset GPUI_HEADLESS || true
  MODE="wayland"
elif [ "${TT_ALLOW_HEADLESS:-0}" = "1" ]; then
  export GPUI_HEADLESS=1
  export WAYLAND_DISPLAY=""
  export DISPLAY=""
  MODE="headless"
else
  echo "no Wayland compositor available: install sway, run in a Wayland session, or set TT_ALLOW_HEADLESS=1" >&2
  exit 2
fi

if [ -n "${TT_LAVAPIPE_DIR:-}" ]; then
  export VK_DRIVER_FILES="$TT_LAVAPIPE_DIR/share/vulkan/icd.d/lvp_icd.json"
  export LD_LIBRARY_PATH="$TT_LAVAPIPE_DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
if [ "$MODE" = "wayland" ]; then
  export LIBGL_ALWAYS_SOFTWARE="${LIBGL_ALWAYS_SOFTWARE:-1}"
  export GALLIUM_DRIVER="${GALLIUM_DRIVER:-llvmpipe}"
fi

echo "== starting private service ($MODE mode) =="
export TIMETRACK_SOCKET="$WORK/tt.sock"
export TIMETRACK_NO_AUTOSPAWN=1

TZ=UTC "$SVC" "$STORE" >"$WORK/svc.log" 2>&1 &
SVC_PID=$!

svc_ready=0
for _ in $(seq 1 60); do
  if "$CLI" status >/dev/null 2>&1; then
    svc_ready=1
    break
  fi
  if ! kill -0 "$SVC_PID" 2>/dev/null; then
    break
  fi
  sleep 0.5
done
if [ "$svc_ready" != 1 ]; then
  echo "service never became ready:" >&2
  cat "$WORK/svc.log" >&2 || true
  exit 1
fi
ok "service is up"

echo "== seeding workspace via CLI =="
if out=$("$CLI" project "Work" 2>&1); then
  contains "created Work project" "created project Work" "$out"
else
  bad "created Work project" "$out"
fi
if out=$("$CLI" recolour Work 3b9eff 2>&1); then
  contains "recoloured Work project" "#3b9eff" "$out"
else
  bad "recoloured Work project" "$out"
fi
if out=$("$CLI" quick -p Work -m 15 2>&1); then
  contains "seeded 15m quick-add" "added 00:15:00" "$out"
else
  bad "seeded 15m quick-add" "$out"
fi
if out=$("$CLI" add -p Work -S -90 -E -30 -d "wayland smoke" 2>&1); then
  contains "seeded 1h manual entry" "added 01:00:00" "$out"
else
  bad "seeded 1h manual entry" "$out"
fi

write_theme_pref() {
  local theme="$1"
  local conf_dir="$WORK/config/timetrack"
  if [ -z "$theme" ]; then
    rm -f "$conf_dir/gui.conf"
  else
    mkdir -p "$conf_dir"
    printf 'theme=%s\n' "$theme" >"$conf_dir/gui.conf"
  fi
}

stop_gui() {
  local label="$1"
  if [ -z "${GUI_PID:-}" ]; then
    return 0
  fi
  kill "$GUI_PID" 2>/dev/null || true
  local stopped=0
  for _ in $(seq 1 20); do
    if ! kill -0 "$GUI_PID" 2>/dev/null; then
      stopped=1
      break
    fi
    sleep 0.5
  done
  wait "$GUI_PID" 2>/dev/null || true
  GUI_PID=""
  check "$label stopped cleanly" "1" "$stopped"
}

launch_gui_pass() {
  local label="$1"
  local theme="$2"
  local keep_running="${3:-0}"
  local expected_pref="$4"
  local expected_resolved="$5"
  local log="$WORK/gui-$label.log"

  echo "== GUI pass: $label =="
  write_theme_pref "$theme"

  HOME="$WORK" \
    XDG_CONFIG_HOME="$WORK/config" \
    TIMETRACK_NO_UPDATE_CHECK=1 \
    TIMETRACK_GUI_TRACE=1 \
    "$GUI" >"$log" 2>&1 &
  GUI_PID=$!

  local ready=0
  for _ in $(seq 1 120); do
    if ! kill -0 "$GUI_PID" 2>/dev/null; then
      break
    fi
    if grep -q "connected to the service" "$log" 2>/dev/null \
      && grep -q "first frame rendered" "$log" 2>/dev/null \
      && grep -q "timetrack-gui: snapshot revision=" "$log" 2>/dev/null; then
      ready=1
      break
    fi
    sleep 0.5
  done

  local log_text
  log_text=$(cat "$log" 2>/dev/null || true)

  if grep -q "failed to open window" "$log" 2>/dev/null; then
    bad "$label opened window without error" "saw 'failed to open window'"
  else
    ok "$label opened window without error"
  fi

  contains "$label logged its startup session" "backend=" "$log_text"
  contains "$label rendered first frame" "first frame rendered" "$log_text"
  if [ "$MODE" = "wayland" ]; then
    contains "$label selected Wayland backend" "backend=Wayland" "$log_text"
    if [ "$SWAY_MODE" = "1" ]; then
      local tree_ok=0
      for _ in $(seq 1 20); do
        if command -v swaymsg >/dev/null 2>&1 && [ -S "$SWAY_IPC" ]; then
          if command -v python3 >/dev/null 2>&1; then
            if swaymsg -s "$SWAY_IPC" -t get_tree 2>/dev/null | python3 -c '
import json, sys
pid = int(sys.argv[1])
try:
    tree = json.load(sys.stdin)
except Exception as exc:
    print("invalid sway tree: %s" % exc)
    sys.exit(1)
found = []
def walk(node):
    if node.get("name") == "TimeTrack":
        rect = node.get("rect", {})
        found.append((node.get("pid"), node.get("visible", True), rect.get("width", 0), rect.get("height", 0)))
    for kid in list(node.get("nodes", [])) + list(node.get("floating_nodes", [])):
        walk(kid)
walk(tree)
live = [w for (p, v, w, h) in found if w > 0 and h > 0 and v and (p is None or p == pid)]
print("ok" if live else "no live TimeTrack node for pid %d: %r" % (pid, found))
' "$GUI_PID" | grep -qx 'ok'; then
              tree_ok=1
              break
            fi
          elif swaymsg -s "$SWAY_IPC" -t get_tree 2>/dev/null | grep -q '"name": "TimeTrack"'; then
            tree_ok=1
            break
          fi
        fi
        sleep 0.3
      done
      check "$label mapped a live Wayland toplevel in Sway tree" "1" "$tree_ok"
    fi
  elif [ "$MODE" = "headless" ]; then
    contains "$label selected headless backend" "backend=Headless" "$log_text"
  fi

  contains "$label loaded the $expected_pref theme preference" "theme preference=$expected_pref " "$log_text"
  if [ "$expected_resolved" = "any" ]; then
    if printf '%s\n' "$log_text" | grep -qE "theme preference=$expected_pref resolved=(Light|Dark)"; then
      ok "$label resolved the system theme to a concrete palette"
    else
      bad "$label resolved the system theme to a concrete palette" "missing theme line"
    fi
  else
    contains "$label resolved the $expected_resolved theme" "theme preference=$expected_pref resolved=$expected_resolved" "$log_text"
  fi
  contains "$label connected to service" "connected to the service" "$log_text"

  if [ "$ready" = 1 ] && kill -0 "$GUI_PID" 2>/dev/null; then
    ok "$label stayed alive"
  else
    bad "$label stayed alive" "process exited or timed out before ready"
  fi

  wait_gui_snapshot "$label applied the seeded snapshot" "$log" "$SEED_ENTRIES" "$SEED_TOTAL_MS"

  if [ "$keep_running" != "1" ]; then
    stop_gui "$label"
  fi
}

launch_gui_pass "dark" "" 1 "dark" "Dark"

echo "== live IPC updates while GUI runs =="
DARK_LOG="$WORK/gui-dark.log"
QUICK_OUT=$("$CLI" quick -p Work -m 5 2>&1 || true)
contains "CLI quick-add during live GUI" "added 00:05:00" "$QUICK_OUT"
QUICK_ID=$(printf '%s\n' "$QUICK_OUT" | sed -nE 's/.*\(([^)]+)\).*/\1/p' | head -1)
wait_gui_snapshot "live quick-add reached GUI" "$DARK_LOG" 3 4800000
if "$CLI" recolour Work 2ea043 >/dev/null 2>&1; then
  ok "CLI recolour during live GUI"
else
  bad "CLI recolour during live GUI"
fi
wait_gui_snapshot "live recolour reached GUI" "$DARK_LOG" 3 4800000
if [ -n "$QUICK_ID" ]; then
  if "$CLI" undo "$QUICK_ID" >/dev/null 2>&1; then
    ok "CLI undo during live GUI"
  else
    bad "CLI undo during live GUI"
  fi
else
  bad "CLI undo during live GUI" "missing entry id in [$QUICK_OUT]"
fi
wait_gui_snapshot "live undo reached GUI" "$DARK_LOG" 2 4500000
if [ -n "$GUI_PID" ] && kill -0 "$GUI_PID" 2>/dev/null; then
  ok "GUI survived live IPC mutations"
else
  bad "GUI survived live IPC mutations" "GUI exited after mutations"
fi
stop_gui "dark"

launch_gui_pass "light" "light" 0 "light" "Light"
launch_gui_pass "system" "system" 0 "system" "any"

echo
echo "== $pass passed, $fail failed =="
if [ "$fail" != 0 ]; then
  for log in "$WORK"/*.log; do
    [ -f "$log" ] || continue
    echo "--- $(basename "$log") ---" >&2
    cat "$log" >&2
  done
  exit 1
fi
