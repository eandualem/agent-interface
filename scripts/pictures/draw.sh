#!/bin/bash
# Draw the app's views on Linux, from the debug build of this checkout:
#
#   scripts/pictures/draw.sh OUT [PART...]
#
# A part is a script beside this file, or one of its views: shell, held,
# held:handover, held:waits, silent, notices, terms, first, unserved, join, joined, adds, moves, unused, terminal, library,
# code, code:typing, code:undo, code:asking, views:usage, writing:sheets. Without any, all are drawn.
# Only when named: change:library, change:document, change:terminal, change:code and
# change:panel, that view over a change of theme in Settings, from each of THEMES to the
# next and from the last to the first: two or more of dark, nord, light, catppuccin-latte.
# Each part, theme and size is a run of its own, on its own display, in
# OUT/PART-THEME-SIZE/ with its words in run.txt. Settings: THEMES="dark light",
# SIZES="1710x1076", JOBS=2 (runs at once, giving way to other work on the computer).
# A theme is dark, light or the id of a bundled one, a file name in
# crates/app/assets/themes without .json: THEMES="nord github-light".
# Exits 1 when a run fails or draws nothing, or a view kept a colour of the theme before.
set -u
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

if [ "${1:-}" = --one ]; then
  part=$2 theme=$3 size=$4 out=$5/${2/:/-}-$3-$4
  # A picture of an earlier run must not stand in for one this run does not draw.
  rm -rf "$out" && mkdir -p "$out"
  view=-; [ "$part" = "${part%%:*}" ] || view=${part#*:}
  screen=1800x1200; [ "${part%%:*}" != browser ] || screen=3840x2400
  timeout 900 xvfb-run -a -s "-screen 0 ${screen}x24" dbus-run-session \
    python3 -B "$here/${part%%:*}.py" "$root" "$out" "$view" "$theme" "${size%x*}" "${size#*x}" >"$out/run.txt" 2>&1
  code=$?
  drawn=$(find "$out" -name '*.png' ! -name current.png ! -name part.png | wc -l)
  echo "$part $theme $size: exit $code, $drawn pictures, $(grep -c '^missing' "$out/run.txt") missing"
  [ $code = 0 ] && [ "$drawn" -gt 0 ]
  exit
fi

[ $# -gt 0 ] || { sed -n '2,/^set/s/^# \{0,1\}//p' "$0" | sed '$d'; exit 2; }
for theme in ${THEMES:=dark light}; do
  # The app itself draws Dark for a theme it does not know.
  case $theme in dark | light) continue ;; esac
  [ -f "$root/crates/app/assets/themes/$theme.json" ] || { echo "no bundled theme $theme" >&2; exit 2; }
done
mkdir -p "$1" && out=$(cd "$1" && pwd) && shift
if [ $# = 0 ]; then
  set -- shell held held:handover held:waits silent notices terms first unserved join joined adds moves unused terminal library code code:typing code:undo code:asking
  for view in activity interactions access skills policies plans usage team reviews connections github; do set -- "$@" "views:$view"; done
  for view in documents sheets beside short empty menus narrow share decisions; do set -- "$@" "writing:$view"; done
  for view in 1x 2x; do set -- "$@" "browser:$view"; done
fi
export THEMES CLOCK=$(date +%s) OMP_NUM_THREADS=1 MAGICK_THREAD_LIMIT=1
for part in "$@"; do for size in ${SIZES:-1710x1076}; do for theme in $THEMES; do
  echo "$part $theme $size"
done; done; done | nice -n 19 xargs -P "${JOBS:-2}" -I{} bash -c 'exec "$0" --one $1 "$2"' "$here/draw.sh" {} "$out"
code=$?
for part in "$@"; do
  [ "${part%%:*}" = change ] || continue
  for size in ${SIZES:-1710x1076}; do
    nice -n 19 python3 -B "$here/change.py" --compare "$out" "${part#*:}" "$size" $THEMES || code=1
  done
done
exit $code
