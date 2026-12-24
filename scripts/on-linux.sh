#!/bin/bash
# Run a command in a copy of this checkout on a Linux host, uncommitted edits
# included:
#
#   scripts/on-linux.sh HOST FOLDER COMMAND...
#   scripts/on-linux.sh build-host builds/my-change python3 scripts/sweep_target.py
#
# HOST is an SSH destination and FOLDER, under its home, is this run's own: it
# keeps its build between runs, and a second run in it is refused while one
# goes. The host needs the tools CONTRIBUTING.md lists, on its login shell's
# PATH.
set -euo pipefail
[ $# -ge 3 ] || { sed -n '2,/^set/s/^# \{0,1\}//p' "$0" | sed '$d'; exit 2; }
host=$1 folder=${2%/}; shift 2
cd "$(dirname "$0")/.."
ssh "$host" "mkdir -p $(printf %q "$folder")"
# The copy is made under the lock, so it changes no file under a run that goes,
# and names this run, which starts only if no other has copied since.
lock=$(printf %q "$folder.lock") last=$(printf %q "$folder.run") run=$(uname -n)-$$-$(date +%s)
# By content and without times, so what changed is newer than its build. What
# Git ignores is excluded by name: macOS's rsync would take a `:-` filter for
# what it sends alone, and delete the host's build and native sources.
printf -v copy %q "echo $run >$last && exec rsync \"\$@\""
rsync -rlpc --delete --rsync-path "flock -n $lock sh -c $copy rsync" --exclude .git --exclude .tmux/ --exclude-from .gitignore ./ "$host:$folder/" ||
  { echo "nothing was copied: $host can't be reached, or another run is in $folder" >&2; exit 9; }
printf -v command '%q ' "$@"
ssh "$host" bash -l <<REMOTE
exec 9>$lock
flock -n 9 && [ "\$(cat $last)" = $run ] || { echo "another run is in $folder"; exit 9; }
cd $(printf %q "$folder") || exit 9
[ -d .git ] || git init -q .
unset TMUX RUSTC_WRAPPER; mkdir -p .tmux; export TMUX_TMPDIR=\$PWD/.tmux
python3 scripts/prepare-native.py >/dev/null || exit 9
$command
REMOTE
