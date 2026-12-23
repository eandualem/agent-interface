stem() {
    local path="${1##*/}"
    printf '%s\n' "${path%.*}" # drop extension
}
