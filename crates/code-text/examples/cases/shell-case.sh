choose() {
    case "$mode" in
        quick|fast) return 0 ;;
        *) return 1 ;; # unknown
    esac
}
