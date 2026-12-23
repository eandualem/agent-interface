cat <<'SAMPLE'
Use "$name" and `date` here
# This isn't a shell comment
run() { echo demo; }
SAMPLE
run_demo() { return 0; }
