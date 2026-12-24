#!/bin/sh
# The whole video trial in one command, on macOS: compile it, make the clips
# in a new temporary folder, run every case, print the table. The folder goes
# at the end, also when something fails or the trial is stopped.
#
# Needs Rust and ffmpeg. Leave the machine alone meanwhile: a window opens in
# front again and again, and what else runs is in the numbers.
set -eu
cd "$(dirname "$0")/../.."
if [ "$(uname)" != Darwin ]; then
  echo "The video trial runs on macOS only." >&2
  exit 1
fi
if ! command -v ffmpeg >/dev/null; then
  echo "The video trial needs ffmpeg for its clips." >&2
  exit 1
fi

cargo build --release --locked -p agent-interface-video-trial

folder=
child=
finish() {
  status=$?
  trap - EXIT
  # A second Ctrl-C must not leave the clips behind.
  trap '' INT TERM HUP
  if [ -n "$child" ]; then
    # Only while it is this script's child: its ID may be another's by now.
    parent=$(ps -o ppid= -p "$child" 2>/dev/null | tr -d ' ') || :
    if [ "$parent" = "$$" ]; then kill "$child" 2>/dev/null || :; fi
    wait "$child" 2>/dev/null || :
  fi
  if [ -n "$folder" ]; then rm -rf -- "$folder"; fi
  exit "$status"
}
trap finish EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# In the background and waited for: a signal then ends the wait at once.
run() {
  "$@" &
  child=$!
  wait "$child"
  child=
}

# Keeps the display on; it ends by itself with this script.
caffeinate -d -i -w $$ &

folder=$(mktemp -d "${TMPDIR:-/tmp}/video-trial.XXXXXX")
run crates/video-trial/clips.sh "$folder"

echo "macOS $(sw_vers -productVersion), $(sysctl -n machdep.cpu.brand_string), $(pmset -g batt | head -n 1)"
echo "revision $(git rev-parse --short HEAD)"
run "${CARGO_TARGET_DIR:-target}/release/video-trial" "$folder"
