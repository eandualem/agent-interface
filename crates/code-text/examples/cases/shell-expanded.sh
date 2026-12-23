send_note() {
    cat <<MESSAGE
Hello $recipient
Today's total: ${count:-0}
MESSAGE
    return 0
}
