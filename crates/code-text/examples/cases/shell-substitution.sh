label() {
    printf '%s\n' "$(basename "${input:-"untitled file"}")"
    if test -n "$input"; then return 0; fi
}
