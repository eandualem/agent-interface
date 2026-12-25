# Sourced by a walk. $look is the small program, $out the folder for what was seen.
mkdir -p "$out/pictures"; out=$(cd "$out" && pwd)
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
app="$HOME/Applications/Agent Interface.app"
clicks=0; count=0; shot=
# A shell that waits: zsh says runner@machine, bash machine:~ runner$, and first that zsh is the default now.
prompt='runner ?[@$%]|interactive shell is now'
say() { printf '%s  %s\n' "$(date +%H:%M:%S)" "$*"; }
# timeout(1) is not on a Mac.
limit() { perl -e 'alarm shift; exec @ARGV or die' "$@"; }
# What an app opened from the Finder, or a new terminal, starts with.
person() {
    env -i HOME="$HOME" USER="$(id -un)" LOGNAME="$(id -un)" SHELL=/bin/zsh TMPDIR="${TMPDIR:-/tmp}" \
        LANG=en_US.UTF-8 TERM=xterm-256color PATH=/usr/bin:/bin:/usr/sbin:/sbin "$@"
}
# A picture, and beside it the words in it.
see() { # name
    count=$((count + 1)); shot=$out/pictures/$(printf %02d "$count")-$1
    limit 20 screencapture -x "$shot.png" || { say "NO PICTURE ($1)"; return 1; }
    limit 60 "$look" words "$shot.png" > "$shot.txt" || { say "NO WORDS READ ($1)"; return 1; }
}
words() { cut -f 2- "$shot.txt"; }
# Whether the last picture has a button that says so. One letter may be read wrongly, so a button is
# never looked for in the words.
button() { "$look" find "$shot.png" "$1" > /dev/null; }
# Until a line of the screen fits. Each different screen on the way is kept.
wait_for() { # seconds, name, extended regular expression
    local end=$(($(date +%s) + $1)) before=none now
    while :; do
        see "$2" || return 1
        if words | grep -qiE "$3"; then
            say "SEEN ($(basename "$shot")): $(words | grep -iE "$3" | head -3 | tr '\n' '/')"; return 0
        fi
        if [ "$(date +%s)" -ge "$end" ]; then
            say "NOT SEEN within $1 s ($(basename "$shot")): $3"; words | sed 's/^/          | /'; return 1
        fi
        now=$(words)
        if [ "$now" = "$before" ]; then rm -f "$shot.png" "$shot.txt"; count=$((count - 1)); fi
        before=$now
        sleep 1
    done
}
# Whether two places are the same, give or take two points.
same() { echo "$1 $2" | awk '{ x = $1 - $3; y = $2 - $4; exit !(NF == 4 && x * x <= 4 && y * y <= 4) }'; }
# Where a button is, once two pictures in a row have it at the same place: a screen may still grow when it is
# first seen, and a row that comes later moves all that is below it. Fails with 1 if the button is not there,
# with 2 if it does not stand still.
place() { # words
    local before="" at="" now=$out/now.png
    for _ in $(seq 8); do
        limit 20 screencapture -x "$now" || return 1
        at=$(limit 60 "$look" find "$now" "$1") || at=""
        if same "$before" "$at"; then echo "$at"; return 0; fi
        before=$at
    done
    [ -n "$at" ] && return 2
    return 1
}
# A click at a button, then what follows it.
go() { # words, seconds, name, extended regular expression
    local at again button=$1
    at=$(place "$button")
    case $? in
        0) ;;
        2) end "NOT ANSWERED: \"$button\" does not stand still" 1 ;;
        *) say "NOT THERE TO CLICK: $button"; return 1 ;;
    esac
    clicks=$((clicks + 1)); say "CLICK $clicks: \"$button\" at $at"
    "$look" click $at
    shift; wait_for "$@" && return 0
    again=$(place "$button")
    case $? in
        0) ;;
        2) end "NOT ANSWERED: \"$button\" does not stand still" 1 ;;
        *) say "GONE: \"$button\", and what was to follow it is not there"; return 1 ;;
    esac
    if same "$at" "$again"; then
        say "STILL THERE at the same place, $again: the app let a click at \"$button\" go by"
    else
        say "STILL THERE, but moved: \"$button\" was at $at and is at $again"
    fi
    clicks=$((clicks + 1)); say "CLICK $clicks: \"$button\" at $again"
    "$look" click $again
    wait_for "$@"
}
# The screen's words in one line: a sentence may be broken anywhere.
flat() { words | tr -s '\n ' ' '; }
servers() { ps -axww -o pid=,command= | grep -E '[t]mux.* -S ' | cut -c1-200; }
bad=0; wrong() { say "WRONG: $*"; bad=1; }
start() {
    person open -n "$app"
    for _ in $(seq 30); do "$look" windows | grep -q '^Agent Interface |' && break; sleep 1; done
    say "its window: $("$look" windows | grep '^Agent Interface |' || echo none)"
    pid=$(pgrep -n -f 'Agent Interface.app/Contents/MacOS/agent-interface-desktop')
}
# Its own PID alone. The panes' servers stay.
stop() {
    kill "$pid"
    for _ in $(seq 20); do kill -0 "$pid" 2>/dev/null || return 0; sleep 0.5; done
    say "the app did not end"; return 1
}
# Core and the released app, by the install command of the README.
install_released() {
    if ! limit 240 env -i HOME="$HOME" USER="$(id -un)" LOGNAME="$(id -un)" SHELL=/bin/zsh TMPDIR="${TMPDIR:-/tmp}" \
        LANG=en_US.UTF-8 TERM=xterm-256color PATH=/usr/bin:/bin:/usr/sbin:/sbin \
        /bin/zsh -l "$here/install-command.sh" > "$out/install-released.txt" 2>&1 < /dev/null; then
        tail -20 "$out/install-released.txt"; end "NOT ANSWERED: the released installer failed" 1
    fi
}
# The screen of the first profile grows by one line once the computer's Git was asked, and that line moves what is
# below it. Without it the walk goes on: the log says so.
late_line() { wait_for 30 late-line 'Git name and email|Git commits as'; }
# From the first start to a pane that answers a line typed at once. $ours is the tmux the pane is to have.
to_pane() {
    start
    wait_for 90 terms 'Before you start' || end "NOT ANSWERED: no terms on the screen" 1
    go Accept 90 check "to continue|Name your first|isn.{1,3}t installed|can.{1,3}t start yet" || end "WRONG: nothing after the terms" 1
    words | grep -qi 'Install tmux' && end "WRONG: still held at tmux" 1
    if words | grep -qiE "can.{1,3}t start yet"; then
        flat | grep -qiE 'too ?old ?for ?the ?tmux' || wrong "the reason is not on the screen"
        go 'Continue with terminals' 60 workspace 'New ?pane' || end "WRONG: no workspace after the click" 1
    else
        # Nothing made before: the first profile is to be named, and terminals are the way past it.
        late_line
        go 'Skip for now' 60 workspace 'New ?pane' || end "WRONG: no workspace after the first profile" 1
    fi
    # The workspace asks what its first pane is to show, and has a terminal chosen already: Return opens it.
    say "RETURN"; "$look" type ""
    if wait_for 60 pane "$prompt"; then
        opened="$clicks clicks and Return"
    else
        say "RETURN DID NOTHING. Now a click at the terminal"
        go terminal 60 pane "$prompt" || end "WRONG: no pane after a terminal was chosen" 1
        opened="$clicks clicks"
    fi
    say "TO AN OPEN PANE: $opened, that of the terms included"
    sleep 2; "$look" type "uname -sm"
    if ! wait_for 30 typed Darwin; then
        wrong "no answer to the line typed at once. A click into the pane, then once more"
        "$look" click 960 600; "$look" type "uname -sm"; wait_for 30 typed-again Darwin || say "no answer either"
    fi
    say "the tmux: $("$ours" -V 2>&1), $(file -b "$ours" | head -1)"
    say "servers:"; servers
    servers | grep -qF "$ours" || wrong "no server of $ours"
}
# The app ends, its panes with it, and its settings go: what comes next is a first run again.
as_new() {
    stop || end "WRONG: the app did not end" 1
    servers | grep -F "$ours" | sed -n 's/.* -S \([^ ]*\).*/\1/p' | sort -u | while read -r socket; do
        "$ours" -S "$socket" kill-server
    done
    "$HOME/.local/bin/agent-interface" down > "$out/core-down.txt" 2>&1 || say "Core was not up: $(tail -1 "$out/core-down.txt")"
    mv "$HOME/.config/agent-interface/settings.toml" "$out/settings-of-one.toml"
}
# On the screen that asks for the first profile's name: a name, Continue, and the screen after it.
name_first() {
    see named || return 1
    words | grep -qi 'Name your first' || { say "another screen: $(flat)"; return 1; }
    late_line
    "$look" letters example
    see named && say "the name typed: $(flat)"
    flat | grep -qi example || say "NOT READ on the screen: the name that was typed"
    go Continue 120 after-name 'Interface Core|too old|setup stopped|Start your' || return 1
    sleep 2; see after-name
}
# What is left behind for whoever reads this later.
keep() {
    "$look" windows > "$out/windows.txt"
    cp -R "$HOME/Library/Logs/Agent Interface" "$out/log" 2>/dev/null || say "the app left no log"
    mkdir -p "$out/crashes"
    find "$HOME/Library/Logs/DiagnosticReports" -name '*gent*nterface*' -exec cp {} "$out/crashes/" \; 2>/dev/null
    say "crash reports: $(ls "$out/crashes" | grep -c . || true)"
}
end() { keep; say "clicks in all: $clicks. $1"; exit "$2"; }
