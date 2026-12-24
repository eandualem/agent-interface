#!/bin/sh
# The trial's clips, all made by ffmpeg from its own test pictures and a tone.
# They are encoded at the same time; one that fails fails the whole.
# Usage: clips.sh OUT_DIR
set -eu
out=$1
mkdir -p "$out"

jobs=
# Stop the encoders still running, each only while it is this script's child.
stop() {
  trap - INT TERM HUP
  for job in $jobs; do
    parent=$(ps -o ppid= -p "$job" 2>/dev/null | tr -d ' ') || :
    if [ "$parent" = "$$" ]; then kill "$job" 2>/dev/null || :; fi
  done
  wait
  exit 1
}
trap stop INT TERM HUP

make() { # NAME SIZE FPS SECONDS MBIT FLAGS...
  name=$1 size=$2 fps=$3 seconds=$4 mbit=$5
  shift 5
  # `exec`, so that the job's process is the encoder itself.
  exec ffmpeg -nostdin -hide_banner -loglevel error -y \
    -f lavfi -i "testsrc2=size=$size:rate=$fps:duration=$seconds" \
    -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=$seconds" \
    -c:v libx264 -preset veryfast -profile:v high -pix_fmt yuv420p \
    -b:v "${mbit}M" -minrate "${mbit}M" -maxrate "${mbit}M" -bufsize "$((mbit * 2))M" \
    -x264-params nal-hrd=cbr -g "$((fps * 2))" -c:a aac -b:a 128k "$@" "$out/$name.mp4"
}
make hd30 1920x1080 30 12 8 -movflags +faststart & jobs="$jobs $!"
make hd30-end 1920x1080 30 12 8 & jobs="$jobs $!"                     # index at the end of the file
make uhd60 3840x2160 60 12 40 -movflags +faststart & jobs="$jobs $!"
make long 1920x1080 30 120 5 -movflags +faststart & jobs="$jobs $!"   # seeking far, memory

failed=0
for job in $jobs; do wait "$job" || failed=1; done
ls -l "$out"
exit $failed
