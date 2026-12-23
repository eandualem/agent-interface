diff -u /dev/fd/3 /dev/fd/4 3<<'EOF' 4<<'EOF'
version: 1
EOF
# New header
version: 2
EOF
finish() { return 0; }
